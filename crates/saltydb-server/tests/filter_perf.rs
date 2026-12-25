//! What `$filter`, `$orderby` and `$select` cost when they read cell and
//! element properties that are worked out on demand (whether a rule gives
//! a cell, its picklist, its annotation, its drill-through) or that are
//! looked up through the model (attributes, parents, components).
//! A test binary of its own: it counts the process's allocations.
//!
//! `cargo test --release -p saltydb-server --test filter_perf -- --ignored --nocapture`
//! (`SALTYDB_FILTER_REPEAT`: runs of each case, 5 by default;
//! `SALTYDB_FILTER_ONLY`: only the cases whose label holds this text.)

use saltydb_core::{AttrValue, AttributeKind, CellValue, CellWrite, ElementType, Op};
use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::config::SecurityMode;
use saltydb_server::testkit::{self, http};
use serde_json::{json, Value};
use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
/// Whether the peak is followed (only while a request's memory is
/// measured: the timed runs pay for the live count alone).
static TRACK: AtomicBool = AtomicBool::new(false);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        if TRACK.load(Ordering::Relaxed) {
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        System.dealloc(ptr, layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size >= layout.size() {
            let live = LIVE.fetch_add(new_size - layout.size(), Ordering::Relaxed) + new_size - layout.size();
            if TRACK.load(Ordering::Relaxed) {
                PEAK.fetch_max(live, Ordering::Relaxed);
            }
        } else {
            LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
        }
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const MB: f64 = (1 << 20) as f64;

/// What the process holds once nothing changes it for 100 ms (at most two
/// seconds).
fn settled() -> usize {
    let mut before = LIVE.load(Ordering::Relaxed);
    let mut still = 0;
    for _ in 0..100 {
        if still == 5 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        let now = LIVE.load(Ordering::Relaxed);
        still = if now == before { still + 1 } else { 0 };
        before = now;
    }
    before
}

/// Rows and columns of the grid (1M cells); the 100K grid is its first
/// 200 rows.
const ROWS: usize = 2000;
const COLS: usize = 500;
/// Leaves of the dimension whose elements are listed, under `GROUPS`
/// consolidations of 100.
const ITEMS: usize = 100_000;
const GROUPS: usize = 1000;
const ADMIN_PASSWORD: &str = "admin-pw";
const PLANNER_PASSWORD: &str = "planner-pw-of-some-length";

fn basic(user: &str, pw: &str) -> String {
    use base64::Engine;
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pw}")))
}

/// A request with the caller's credentials: its status and its body read to
/// the end (as JSON when it is short, else only counted).
fn call(base: &str, auth: &str, method: &str, path: &str, body: Option<&Value>) -> (u16, Value, usize) {
    let (k, v) = if auth.starts_with("Basic ") { ("Authorization", auth) } else { ("Cookie", auth) };
    let headers = [("Content-Type", "application/json"), ("Accept-Encoding", "identity"), (k, v)];
    let body = body.map(|b| b.to_string());
    let r = http::send(method, &format!("{base}/{path}"), &headers, body.as_ref().map(|b| b.as_bytes())).unwrap();
    let status = r.status().as_u16();
    let mut reader = r.into_body().into_reader();
    let mut kept = Vec::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut n = 0;
    loop {
        match reader.read(&mut buf).unwrap() {
            0 => break,
            k => {
                if kept.len() < (1 << 20) {
                    kept.extend_from_slice(&buf[..k]);
                }
                n += k;
            }
        }
    }
    let v = if n == kept.len() { serde_json::from_slice(&kept).unwrap_or(Value::Null) } else { Value::Null };
    (status, v, n)
}

fn ok(s: u16, v: &Value, what: &str) {
    assert!(s < 300, "{what}: {s} {v}");
}

/// A session of a user: the cookie of its first request, sent back once (a
/// session whose cookie never came back is let go after a minute idle).
fn session(base: &str, user: &str, pw: &str) -> String {
    let r = http::get(&format!("{base}/Configuration")).header("Authorization", &basic(user, pw)).call().unwrap();
    let cookie = r.headers().get("Set-Cookie").and_then(|v| v.to_str().ok()).expect("a session");
    let cookie = cookie.split(';').next().unwrap().to_string();
    let (s, v, _) = call(base, &cookie, "GET", "Configuration", None);
    ok(s, &v, "a session's first request");
    cookie
}

/// The model: a cube `Big` (`R` 2,000 x `C` 500 leaves, a fifth of its
/// cells written, a tenth of its columns given by rules), picklists from
/// an attribute of `R` (a fifth of the rows: a static list, or a dimension
/// of 20) and from the control cube (column `C3`: a static list), 20
/// annotated cells, drill rules on a column and a row; a dimension `Item`
/// of 100,000 leaves under 1,000 consolidations with three attributes;
/// a user `planner` who may read nine rows of `R` in ten.
fn model(base: &str, registry: &saltydb_server::Registry) {
    let db = registry.get("db").unwrap().clone();
    let leaf = |dimension: &str, name: String, element_type| Op::AddElement {
        dimension: dimension.into(),
        hierarchy: String::new(),
        name,
        element_type,
    };
    let edge = |dimension: &str, parent: String, child: String| Op::AddEdge {
        dimension: dimension.into(),
        hierarchy: String::new(),
        parent,
        child,
        weight: 1.0,
    };
    let mut ops = Vec::new();
    for (d, n) in [("R", ROWS), ("C", COLS), ("Grade", 20)] {
        ops.push(Op::CreateDimension { name: d.into() });
        ops.push(leaf(d, "All".into(), ElementType::Consolidated));
        for i in 0..n {
            ops.push(leaf(d, format!("{d}{i}"), ElementType::Numeric));
            ops.push(edge(d, "All".into(), format!("{d}{i}")));
        }
    }
    ops.push(Op::CreateDimension { name: "}PickList".into() });
    ops.push(leaf("}PickList", "Value".into(), ElementType::String));
    ops.push(Op::CreateCube { name: "Big".into(), dimensions: vec!["R".into(), "C".into()] });
    ops.push(Op::CreateCube {
        name: "}PickList_Big".into(),
        dimensions: vec!["R".into(), "C".into(), "}PickList".into()],
    });
    ops.push(Op::AddAttribute { dimension: "R".into(), name: "Picklist".into(), kind: AttributeKind::String });
    // The element list: 100,000 leaves under 1,000 groups under `All`.
    ops.push(Op::CreateDimension { name: "Item".into() });
    ops.push(leaf("Item", "All".into(), ElementType::Consolidated));
    for g in 0..GROUPS {
        ops.push(leaf("Item", format!("g{g:04}"), ElementType::Consolidated));
        ops.push(edge("Item", "All".into(), format!("g{g:04}")));
    }
    for i in 0..ITEMS {
        ops.push(leaf("Item", format!("i{i:06}"), ElementType::Numeric));
        ops.push(edge("Item", format!("g{:04}", i / (ITEMS / GROUPS)), format!("i{i:06}")));
    }
    for (a, kind) in
        [("Colour", AttributeKind::String), ("Size", AttributeKind::Numeric), ("Note", AttributeKind::String)]
    {
        ops.push(Op::AddAttribute { dimension: "Item".into(), name: a.into(), kind });
    }
    const COLOURS: [&str; 8] = ["red", "green", "blue", "amber", "white", "black", "grey", "teal"];
    for i in 0..ITEMS {
        for (a, v) in [
            ("Colour", AttrValue::Text(COLOURS[i % 8].into())),
            ("Size", AttrValue::Number((i % 997) as f64)),
            ("Note", AttrValue::Text(format!("note of item {i}"))),
        ] {
            ops.push(Op::SetAttribute {
                dimension: "Item".into(),
                hierarchy: String::new(),
                element: format!("i{i:06}"),
                attribute: a.into(),
                value: Some(v),
            });
        }
    }
    let t = Instant::now();
    db.execute(ops).unwrap();
    // Values: a fifth of the cells, some of them below zero.
    let model = db.model();
    let cube = model.cube("Big").unwrap().clone();
    let at = model.resolve(&cube, &["R0".into(), "C0".into()]).unwrap();
    let cells: Vec<CellWrite> = (0..ROWS as u32)
        .flat_map(|r| (0..COLS as u32).filter(move |c| (r * 31 + c * 17) % 5 == 0).map(move |c| (r, c)))
        .map(|(r, c)| CellWrite {
            coords: vec![at[0] + r, at[1] + c],
            value: CellValue::Number(f64::from((r * 7 + c * 3) % 11) - 3.0),
        })
        .collect();
    drop(model);
    db.execute(vec![Op::WriteCells { cube: "Big".into(), cells }]).unwrap();
    // The control cube: column C3 offers a static list.
    let model = db.model();
    let control = model.cube("}PickList_Big").unwrap().clone();
    let at = model.resolve(&control, &["R0".into(), "C3".into(), "Value".into()]).unwrap();
    let cells: Vec<CellWrite> = (0..ROWS as u32)
        .map(|r| CellWrite { coords: vec![at[0] + r, at[1], at[2]], value: CellValue::String("static|Yes|No".into()) })
        .collect();
    drop(model);
    db.execute(vec![Op::WriteCells { cube: "}PickList_Big".into(), cells }]).unwrap();
    println!("model built in {:?}", t.elapsed());

    let admin = basic("Admin", ADMIN_PASSWORD);
    let send = |method: &str, path: &str, body: Value| {
        let (s, v, _) = call(base, &admin, method, path, Some(&body));
        ok(s, &v, path);
    };
    // Rules: 50 columns of 500 (a tenth of the cells).
    let rules: String = (0..50).map(|k| format!("['C{}'] = N: ['C{}'] * 2;\n", 10 + k * 9, 11 + k * 9)).collect();
    send("PATCH", "Cubes('Big')", json!({ "Rules": rules }));
    // Drill rules: a column and a row; their process.
    send("PATCH", "Cubes('Big')", json!({ "DrillthroughRules": "['C2'] = S: 'Detail';\n['R7'] = S: 'Detail';" }));
    let params: Vec<Value> =
        ["cube", "R", "C"].iter().map(|n| json!({ "Name": n, "Value": "", "Type": "String" })).collect();
    send(
        "POST",
        "Processes",
        json!({ "Name": "}Drill_Detail", "Parameters": params, "PrologProcedure": "", "EpilogProcedure": "" }),
    );
    // 20 annotated cells.
    let member = |d: &str, e: String| format!("Dimensions('{d}')/Hierarchies('{d}')/Members('{e}')");
    for k in 0..20 {
        send(
            "POST",
            "Annotations",
            json!({
                "Text": format!("note {k}"),
                "ApplicationContext": [{ "Facet@odata.bind": "ApplicationContextFacets('}Cubes')", "Value": "Big" }],
                "DimensionalContext@odata.bind": [member("R", format!("R{}", k * 97)), member("C", format!("C{}", k * 13))],
            }),
        );
    }
    // The planner: nine rows in ten.
    send("POST", "Groups", json!({ "Name": "planners" }));
    send(
        "POST",
        "Users",
        json!({ "Name": "planner", "Password": PLANNER_PASSWORD, "Groups@odata.bind": ["Groups('planners')"] }),
    );
    send(
        "POST",
        "Cubes",
        json!({ "Name": "}ElementSecurity_R", "Dimensions@odata.bind": ["Dimensions('R')", "Dimensions('}Groups')"] }),
    );
    let rights: Vec<Value> = (0..ROWS)
        .filter(|i| i % 10 != 9)
        .map(|i| json!({ "Tuple": [format!("R{i}"), "planners"], "Value": "READ" }))
        .collect();
    send("POST", &format!("Cubes('%7DElementSecurity_R')/{SCHEMA_ALIAS}.UpdateCells"), json!({ "Updates": rights }));
    // The rows' picklists, set last: the attribute offers its lists in the
    // security cube of `R` too.
    let mut ops = Vec::new();
    for i in (0..ROWS).filter(|i| i % 10 == 0 || i % 10 == 5) {
        let def = if i % 10 == 0 { "static:Low:Mid:High" } else { "dimension:Grade" };
        ops.push(Op::SetAttribute {
            dimension: "R".into(),
            hierarchy: String::new(),
            element: format!("R{i}"),
            attribute: "Picklist".into(),
            value: Some(AttrValue::Text(def.into())),
        });
    }
    db.execute(ops).unwrap();
}

/// Sandboxes `sb0` (nothing changed) and `sb`: 200 leaves of `Big`
/// changed (column C1 of every tenth row: a write into a sandbox through
/// a cellset takes some 0.2 s on this cube, so few are written), through a
/// cellset of `mdx`, the grid of every row (one of the first 200 has no
/// cell of the later ones, and refuses the writes with 400).
fn sandboxes(base: &str, auth: &str, mdx: &str) {
    for name in ["sb0", "sb"] {
        let (s, v, _) = call(base, auth, "POST", "Sandboxes", Some(&json!({ "Name": name })));
        ok(s, &v, "a sandbox");
    }
    let (s, v, _) = call(base, auth, "POST", "ExecuteMDX?$select=ID&!sandbox=sb", Some(&json!({ "MDX": mdx })));
    assert_eq!(s, 201, "{v}");
    let id = v["ID"].as_str().unwrap().to_string();
    let updates: Vec<Value> = (0..ROWS)
        .filter(|r| r % 10 == 1)
        .flat_map(|r| [1].map(|c| json!({ "Ordinal": r * COLS + c, "Value": 1000 + r })))
        .collect();
    assert_eq!(updates.len(), 200);
    let path = format!("Cellsets('{id}')/{SCHEMA_ALIAS}.UpdateCells?!sandbox=sb");
    let (s, v, _) = call(base, auth, "POST", &path, Some(&json!({ "Updates": updates })));
    ok(s, &v, "the sandbox's writes");
    call(base, auth, "DELETE", &format!("Cellsets('{id}')"), None);
}

/// The timings and memory of one case.
#[derive(Default)]
struct Figures {
    times: Vec<Duration>,
    /// The most held while the request ran over what was held before, and
    /// what stayed held after it (the cellset's cells given what the query
    /// left out), in bytes: on the first run.
    peak: Option<usize>,
    kept: Option<isize>,
    matched: Option<u64>,
    bytes: usize,
}

impl Figures {
    fn line(&self, label: &str) -> String {
        let mut t = self.times.clone();
        t.sort();
        let best = t[0];
        let median = t[t.len() / 2];
        let worst = t[t.len() - 1];
        let spread = (worst.as_secs_f64() / best.as_secs_f64().max(1e-9) - 1.0) * 100.0;
        let mut s = format!(
            "{label}: best {:.1}ms, median {:.1}ms, worst {:.1}ms (spread {spread:.0}%, {} runs)",
            best.as_secs_f64() * 1e3,
            median.as_secs_f64() * 1e3,
            worst.as_secs_f64() * 1e3,
            t.len()
        );
        if let Some(p) = self.peak {
            s.push_str(&format!(", peak {:.1} MB", p as f64 / MB));
        }
        if let Some(k) = self.kept {
            s.push_str(&format!(", kept {:.1} MB", k as f64 / MB));
        }
        if let Some(m) = self.matched {
            s.push_str(&format!(", matched {m}"));
        }
        s.push_str(&format!(", body {:.1} MB", self.bytes as f64 / MB));
        s
    }
}

/// Times a request; on `measure`, also the memory it took.
fn timed(base: &str, auth: &str, path: &str, measure: bool, f: &mut Figures) {
    timed_call(base, auth, "GET", path, None, 200, measure, f)
}

/// [`timed`] for any call, answered with `status`.
#[allow(clippy::too_many_arguments)]
fn timed_call(
    base: &str,
    auth: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    status: u16,
    measure: bool,
    f: &mut Figures,
) {
    let before = if measure { settled() } else { 0 };
    if measure {
        PEAK.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
        TRACK.store(true, Ordering::Relaxed);
    }
    let t = Instant::now();
    let (s, v, n) = call(base, auth, method, path, body);
    let took = t.elapsed();
    if measure {
        TRACK.store(false, Ordering::Relaxed);
        f.peak = Some(PEAK.load(Ordering::Relaxed).saturating_sub(before));
        f.kept = Some(settled() as isize - before as isize);
    }
    assert_eq!(s, status, "{path}: {v}");
    f.times.push(took);
    f.bytes = n;
    if let Some(m) = v.get("@odata.count").and_then(Value::as_u64) {
        f.matched = Some(m);
    }
}

/// Cell and element listings filtered, ordered and selected by properties
/// worked out on demand: each case's time (best, median and worst of the
/// runs, interleaved), the memory of its first run, and how many matched.
/// A cellset's case runs on a new cellset (`fresh`: what the query left
/// out of its cells is worked out by this request) and again on the same
/// one (`again`: only the filter's own work).
#[test]
#[ignore = "performance measurement"]
fn filter_property_times() {
    let repeat: usize = std::env::var("SALTYDB_FILTER_REPEAT").ok().and_then(|s| s.parse().ok()).unwrap_or(5);
    let only = std::env::var("SALTYDB_FILTER_ONLY").unwrap_or_default();
    let dir = tempfile::tempdir().unwrap();
    let served = testkit::serve_database("db", dir.path(), |c| {
        c.security.mode = SecurityMode::Basic;
        c.security.admin_password = ADMIN_PASSWORD.into();
    });
    let base = served.api();
    model(&base, &served.registry);
    let users =
        [("admin", session(&base, "Admin", ADMIN_PASSWORD)), ("planner", session(&base, "planner", PLANNER_PASSWORD))];
    let p = saltydb_core::name_prefix!();
    let leaves = |d: &str| format!("{{{p}FILTERBYLEVEL({{{p}SUBSETALL([{d}].[{d}])}}, 0)}}");
    let grids = [
        ("100K", format!("SELECT {} ON 0, {{HEAD({}, 200)}} ON 1 FROM [Big]", leaves("C"), leaves("R"))),
        ("1M", format!("SELECT {} ON 0, {} ON 1 FROM [Big]", leaves("C"), leaves("R"))),
    ];
    let page = "$select=Ordinal&$top=100&$count=true";
    let cell_cases: Vec<(&str, String)> = vec![
        ("a no filter, page", "$select=Ordinal,Value&$top=100&$count=true".into()),
        ("a no filter, all cells", "$select=Ordinal,Value".into()),
        ("b Value gt 0", format!("$filter=Value gt 0&{page}")),
        ("c HasPicklist", format!("$filter=HasPicklist&{page}")),
        ("d RuleDerived", format!("$filter=RuleDerived&{page}")),
        ("e Annotated", format!("$filter=Annotated&{page}")),
        ("f HasDrillthrough", format!("$filter=HasDrillthrough&{page}")),
        ("g orderby Value", "$orderby=Value desc&$select=Ordinal,Value&$top=100".into()),
        ("h select *, page", "$select=*&$top=100".into()),
        ("i Value gt 0 and HasPicklist", format!("$filter=Value gt 0 and HasPicklist&{page}")),
        ("j select Updateable, page", "$select=Ordinal,Value,Updateable&$top=100".into()),
        ("l Updateable eq 266", format!("$filter=Updateable eq 266&{page}")),
    ];
    let elements = "Dimensions('Item')/Hierarchies('Item')/Elements";
    let element_cases: Vec<(&str, String)> = vec![
        ("no filter, page", format!("{elements}?$select=Name&$top=100&$count=true")),
        ("Name eq", format!("{elements}?$filter=Name eq 'i050000'&$select=Name&$count=true")),
        ("Level eq 0", format!("{elements}?$filter=Level eq 0&$select=Name&$top=100&$count=true")),
        ("attribute eq", format!("{elements}?$filter=Attributes/Colour eq 'teal'&$select=Name&$top=100&$count=true")),
        ("orderby attribute", format!("{elements}?$orderby=Attributes/Size desc&$select=Name&$top=100")),
        (
            "Parents/any",
            format!("{elements}?$filter=Parents/any(p: p/Name eq 'g0007')&$select=Name&$top=100&$count=true"),
        ),
        (
            "Components/any",
            format!("{elements}?$filter=Components/any(c: c/Name eq 'i000042')&$select=Name&$top=100&$count=true"),
        ),
    ];
    let mut figures: BTreeMap<String, Figures> = BTreeMap::new();
    let wanted = |label: &str| only.is_empty() || label.contains(&only);
    let sandboxed = |grid: &str, who: &str| format!("cells {grid} {who} m sandbox");
    // (Once: both grids are read through the same two sandboxes.)
    if grids.iter().any(|(grid, _)| wanted(&sandboxed(grid, "admin"))) {
        sandboxes(&base, &users[0].1, &grids[1].1);
    }
    for run in 0..repeat {
        let measure = run == 0;
        for (who, auth) in &users {
            for (grid, mdx) in &grids {
                for (case, query) in &cell_cases {
                    let label = format!("cells {grid} {who} {case}");
                    if !wanted(&label) {
                        continue;
                    }
                    let t = Instant::now();
                    let (s, v, _) = call(&base, auth, "POST", "ExecuteMDX?$select=ID", Some(&json!({ "MDX": mdx })));
                    let made = t.elapsed();
                    assert_eq!(s, 201, "{label}: {v}");
                    figures.entry(format!("cells {grid} {who} ExecuteMDX")).or_default().times.push(made);
                    let id = v["ID"].as_str().unwrap().to_string();
                    let path = format!("Cellsets('{id}')/Cells?{query}");
                    timed(&base, auth, &path, measure, figures.entry(format!("{label} fresh")).or_default());
                    timed(&base, auth, &path, measure, figures.entry(format!("{label} again")).or_default());
                    call(&base, auth, "DELETE", &format!("Cellsets('{id}')"), None);
                }
                // One cell written through a new cellset (a leaf no rule
                // gives and with no picklist: R1, C1), as an administrator.
                let label = format!("cells {grid} {who} k update one cell");
                if *who == "admin" && wanted(&label) {
                    let (s, v, _) = call(&base, auth, "POST", "ExecuteMDX?$select=ID", Some(&json!({ "MDX": mdx })));
                    assert_eq!(s, 201, "{label}: {v}");
                    let id = v["ID"].as_str().unwrap().to_string();
                    let path = format!("Cellsets('{id}')/{SCHEMA_ALIAS}.UpdateCells");
                    let body = json!({ "Updates": [{ "Ordinal": COLS + 1, "Value": run as i64 + 1 }] });
                    let f = figures.entry(format!("{label} fresh")).or_default();
                    timed_call(&base, auth, "POST", &path, Some(&body), 204, measure, f);
                    call(&base, auth, "DELETE", &format!("Cellsets('{id}')"), None);
                }
                // The grid with its rows' and columns' totals read plainly,
                // through a sandbox with nothing changed, and through one
                // with 200 leaves changed (see `sandboxes`): the query
                // and a first page with `Updateable` (0x10 on the changed
                // leaves and their totals), as an administrator.
                let label = sandboxed(grid, who);
                if *who == "admin" && wanted(&label) {
                    let totals = mdx.replacen("SELECT {", "SELECT {[C].[C].[All], ", 1).replacen(
                        "ON 0, {",
                        "ON 0, {[R].[R].[All], ",
                        1,
                    );
                    for (case, sandbox) in
                        [("plain", ""), ("unchanged sandbox", "&!sandbox=sb0"), ("changed sandbox", "&!sandbox=sb")]
                    {
                        let made = figures.entry(format!("{label} {case} ExecuteMDX")).or_default();
                        let t = Instant::now();
                        let (s, v, _) = call(
                            &base,
                            auth,
                            "POST",
                            &format!("ExecuteMDX?$select=ID{sandbox}"),
                            Some(&json!({ "MDX": totals })),
                        );
                        made.times.push(t.elapsed());
                        assert_eq!(s, 201, "{label}: {v}");
                        let id = v["ID"].as_str().unwrap().to_string();
                        let path = format!("Cellsets('{id}')/Cells?$filter=(Updateable div 16) mod 2 eq 1&$select=Ordinal&$top=100&$count=true{sandbox}");
                        let f = figures.entry(format!("{label} {case} changed cells")).or_default();
                        timed(&base, auth, &path, measure, f);
                        // (Each changed leaf shown, the total of its row,
                        // and the totals of C1 and of all.)
                        let marked = match (case, *grid) {
                            ("changed sandbox", "100K") => 20 * 2 + 2,
                            ("changed sandbox", _) => 200 * 2 + 2,
                            _ => 0,
                        };
                        assert_eq!(f.matched, Some(marked), "{label} {case}: cells marked as changed");
                        call(&base, auth, "DELETE", &format!("Cellsets('{id}')"), None);
                    }
                }
            }
            for (case, path) in &element_cases {
                let label = format!("elements 100K {who} {case}");
                if !wanted(&label) {
                    continue;
                }
                timed(&base, auth, path, measure, figures.entry(label).or_default());
            }
        }
    }
    for (label, f) in &figures {
        println!("{}", f.line(label));
    }
}
