//! What users' rights cost in a model of many users, over HTTP: listings
//! of users and groups, a token's request, the sessions' first requests
//! after a membership changed, elements and cells under security, and one
//! user after another. The same measurements on two models built by one
//! helper: every user in a group of their own (nothing of a user's rights
//! is another's too) and the users in ten sets of groups; as many rights
//! are stored in the one as in the other. (And in a third, each user in
//! thirty of forty groups, by ten sets; in a fourth, each in a group of
//! their own and all in one with rights on nearly every cell.)
//!
//! Beside each time is what was counted (`security::work`): passes over a
//! cube's texts and the texts they went over, rights read one by one, the
//! elements and the cells asked about. The counts do not depend on how
//! busy the machine is: a change is judged by them first.
//!
//! `cargo test --release -p saltydb-server --test rights_perf -- --ignored --nocapture --test-threads=1`
//!
//! Sizes: `SALTYDB_RIGHTS_USERS` (5,000), `SALTYDB_RIGHTS_SESSIONS` (500
//! of them signed in), `SALTYDB_RIGHTS_ELEMENTS` (20,000),
//! `SALTYDB_RIGHTS_EXPANDED` (2: the groups `Groups?$expand=Users` is
//! asked for; at 0.7 to 2 s a group when this was written, all 5,000 of
//! the first model would have taken an hour or more), `SALTYDB_RIGHTS_WRITES` (40: rights
//! written, and memberships, with one request after each).

use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

use saltydb_core::mdx::{self, AllowAll, MdxOptions};
use saltydb_core::security::{work, ElementFilter, Level, Principal};
use saltydb_core::{CellValue, CellWrite, Database, ElementType, Op};
use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::config::{OAuthConfig, SecurityMode};
use saltydb_server::testkit::{self, http, Served};
use serde_json::{json, Value};

/// The server binary's allocator, counting the bytes asked for: what was
/// copied shows whatever the time says.
struct Counting;

static ALLOCATED: AtomicU64 = AtomicU64::new(0);
/// The bytes given back.
static FREED: AtomicU64 = AtomicU64::new(0);

/// The bytes held now.
fn held() -> i64 {
    ALLOCATED.load(Relaxed) as i64 - FREED.load(Relaxed) as i64
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATED.fetch_add(layout.size() as u64, Relaxed);
        mimalloc::MiMalloc.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        FREED.fetch_add(layout.size() as u64, Relaxed);
        mimalloc::MiMalloc.dealloc(ptr, layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATED.fetch_add(new_size.saturating_sub(layout.size()) as u64, Relaxed);
        FREED.fetch_add(layout.size().saturating_sub(new_size) as u64, Relaxed);
        mimalloc::MiMalloc.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const PASSWORD: &str = "rights-pw";
/// Private subsets a user has, and the names in each.
const SUBSETS: usize = 3;
const SUBSET_NAMES: usize = 20;
/// The months of the cube `Sales`.
const MONTHS: usize = 12;
/// Sets of groups in the model that has few.
const SETS: usize = 10;
/// Groups in the model whose users are in many, and those each is in.
const BROAD: (usize, usize) = (40, 30);

fn size(variable: &str, default: usize) -> usize {
    std::env::var(variable).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

struct Sizes {
    users: usize,
    sessions: usize,
    elements: usize,
    expanded: usize,
    writes: usize,
}

impl Sizes {
    fn read() -> Sizes {
        let users = size("SALTYDB_RIGHTS_USERS", 5000).max(SETS);
        Sizes {
            users,
            sessions: size("SALTYDB_RIGHTS_SESSIONS", 500).min(users),
            elements: size("SALTYDB_RIGHTS_ELEMENTS", 20_000).max(1000),
            expanded: size("SALTYDB_RIGHTS_EXPANDED", 2),
            writes: size("SALTYDB_RIGHTS_WRITES", 40),
        }
    }
}

/// How the users of a model are grouped.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    /// Each in a group of their own, and in `everyone`.
    Own,
    /// Each in one of ten groups, and in `everyone`.
    Sets,
    /// Each in thirty groups of forty, and in `everyone`: ten sets.
    Broad,
    /// As `Own`, and `everyone` has a right on nine cells in ten too.
    Large,
}

impl Shape {
    fn groups(self, users: usize) -> usize {
        match self {
            Shape::Own | Shape::Large => users,
            Shape::Sets => SETS,
            Shape::Broad => BROAD.0,
        }
    }

    /// The groups of a user but `everyone`, of `groups`.
    fn of(self, user: usize, groups: usize) -> Vec<usize> {
        match self {
            Shape::Own | Shape::Sets | Shape::Large => vec![user % groups],
            Shape::Broad => (0..BROAD.1).map(|n| (user % SETS * 3 + n) % groups).collect(),
        }
    }
}

/// A hash that takes no time to check: the measurements are of rights, and
/// hundreds of sign-ins would be most of the run.
fn cheap_hash(password: &str) -> String {
    use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
    let params = Params::new(8, 1, 1, None).unwrap();
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params).hash_password(password.as_bytes()).unwrap().to_string()
}

fn texts(db: &Database, cube: &str, cells: Vec<(Vec<u32>, &str)>) {
    let cells = cells
        .into_iter()
        .map(|(coords, v)| CellWrite { coords, value: CellValue::String(v.into()) })
        .collect::<Vec<_>>();
    db.execute(vec![Op::WriteCells { cube: cube.into(), cells }]).unwrap();
}

/// A dimension's elements by name.
fn ids(db: &Database, dimension: &str, names: impl Iterator<Item = String>) -> Vec<u32> {
    let model = db.model();
    let d = model.dimension(dimension).unwrap();
    let h = d.default_hierarchy().unwrap();
    names.map(|n| d.lookup_in(h, &n).unwrap()).collect()
}

/// The users and their groups, three private subsets each, and the cube
/// `Sales` (`Item` x `Month`, every cell written). `secured`: with rights
/// on the elements of `Item` (`everyone` reads nine in ten; every group
/// ten elements more, 50,000 rights between the groups with 5,000 users)
/// and on the cells of `Sales` (14 for each user, half of them `NONE`),
/// and a drill process on the cells of one month.
fn fill(db: &Database, shape: Shape, s: &Sizes, secured: bool) {
    let leaf = |dimension: &str, name: String, element_type| Op::AddElement {
        dimension: dimension.into(),
        hierarchy: String::new(),
        name,
        element_type,
    };
    let mut ops = Vec::new();
    for (d, prefix, n) in [("Item", "i", s.elements), ("Month", "m", MONTHS)] {
        ops.push(Op::CreateDimension { name: d.into() });
        ops.extend((0..n).map(|i| leaf(d, format!("{prefix}{i}"), ElementType::Numeric)));
    }
    ops.push(Op::CreateCube { name: "Sales".into(), dimensions: vec!["Item".into(), "Month".into()] });
    ops.push(Op::CreateGroup { name: "everyone".into() });
    ops.extend((0..shape.groups(s.users)).map(|g| Op::CreateGroup { name: format!("g{g}") }));
    let hash = cheap_hash(PASSWORD);
    ops.extend((0..s.users).map(|u| Op::CreateUser {
        name: format!("u{u}"),
        friendly_name: None,
        password_hash: Some(hash.clone()),
        enabled: true,
    }));
    db.execute(ops).unwrap();
    let ops = (0..s.users * SUBSETS)
        .map(|k| Op::CreatePrivateSubset {
            user: format!("u{}", k / SUBSETS),
            dimension: "Item".into(),
            hierarchy: String::new(),
            name: format!("mine{}", k % SUBSETS),
            expression: None,
            elements: (0..SUBSET_NAMES).map(|e| format!("i{}", (k * 7 + e) % s.elements)).collect(),
        })
        .collect();
    db.execute(ops).unwrap();
    let items = ids(db, "Item", (0..s.elements).map(|i| format!("i{i}")));
    let months = ids(db, "Month", (0..MONTHS).map(|m| format!("m{m}")));
    let cells = items
        .iter()
        .enumerate()
        .flat_map(|(i, &e)| months.iter().map(move |&m| (i, e, m)))
        .map(|(i, e, m)| CellWrite { coords: vec![e, m], value: CellValue::Number(((i * 7) % 1000) as f64 - 9.0) })
        .collect();
    db.execute(vec![Op::WriteCells { cube: "Sales".into(), cells }]).unwrap();
    let users = ids(db, "}Clients", (0..s.users).map(|u| format!("u{u}")));
    let groups = ids(db, "}Groups", (0..shape.groups(s.users)).map(|g| format!("g{g}")));
    let everyone = ids(db, "}Groups", ["everyone".to_string()].into_iter())[0];
    let names: Vec<String> = (0..groups.len()).map(|g| format!("g{g}")).collect();
    let memberships = users
        .iter()
        .enumerate()
        .flat_map(|(u, &id)| {
            let own = shape.of(u, groups.len()).into_iter().map(|g| (vec![id, groups[g]], names[g].as_str()));
            std::iter::once((vec![id, everyone], "everyone")).chain(own.collect::<Vec<_>>())
        })
        .collect();
    texts(db, "}ClientGroups", memberships);
    if !secured {
        return;
    }
    let drill = saltydb_ti::Process::new("}Drill_Detail");
    let cube = |name: &str, dimensions: &[&str]| Op::CreateCube {
        name: name.into(),
        dimensions: dimensions.iter().map(|d| d.to_string()).collect(),
    };
    db.execute(vec![
        Op::SetProcess { process: drill },
        cube("}ProcessSecurity", &["}Processes", "}Groups"]),
        cube("}ElementSecurity_Item", &["Item", "}Groups"]),
        cube("}CellSecurity_Sales", &["Item", "Month", "}Groups"]),
    ])
    .unwrap();
    let process = ids(db, "}Processes", ["}Drill_Detail".to_string()].into_iter())[0];
    texts(db, "}ProcessSecurity", vec![(vec![process, everyone], "READ")]);
    // (Every tenth element is nobody's by `everyone`. Each user's worth of
    // rights goes to the user's group, on elements and cells the group has
    // none on yet: as many are stored whatever the groups.)
    let mut rights: Vec<(Vec<u32>, &str)> =
        items.iter().enumerate().filter(|(i, _)| i % 10 != 9).map(|(_, &e)| (vec![e, everyone], "READ")).collect();
    for k in 0..s.users * 10 {
        let (g, nth) = ((k / 10) % groups.len(), (k / 10) / groups.len() * 10 + k % 10);
        rights.push((vec![items[(nth * 3 + g * 7) % s.elements], groups[g]], "WRITE"));
    }
    texts(db, "}ElementSecurity_Item", rights);
    let of_all = (0..s.elements * MONTHS).filter(|c| shape == Shape::Large && c / MONTHS % 10 != 9);
    let of_all = of_all.map(|c| (vec![items[c / MONTHS], months[c % MONTHS], everyone], "READ"));
    let cells = (0..s.users * 14)
        .map(|k| {
            let (g, nth) = ((k / 14) % groups.len(), (k / 14) / groups.len() * 14 + k % 14);
            let cell = (nth * 7 + g * 11) % (1000 * MONTHS);
            (vec![items[cell / MONTHS], months[cell % MONTHS], groups[g]], if k % 2 == 0 { "NONE" } else { "READ" })
        })
        .chain(of_all)
        .collect();
    texts(db, "}CellSecurity_Sales", cells);
}

fn send(base: &str, auth: (&str, &str), method: &str, path: &str, body: Option<&Value>) -> (u16, Vec<u8>) {
    let headers = [("Content-Type", "application/json"), ("Accept-Encoding", "identity"), auth];
    let body = body.map(|b| b.to_string());
    let r = http::send(method, &format!("{base}/{path}"), &headers, body.as_ref().map(|b| b.as_bytes())).unwrap();
    let status = r.status().as_u16();
    (status, r.into_body().with_config().limit(1 << 30).read_to_vec().unwrap())
}

/// A session of a user: its cookie, sent back once.
fn session(base: &str, user: &str) -> String {
    use base64::Engine;
    let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{PASSWORD}")));
    let r = http::get(&format!("{base}/Configuration")).header("Authorization", &basic).call().unwrap();
    let cookie = r.headers().get("Set-Cookie").and_then(|v| v.to_str().ok()).expect("a session");
    let cookie = cookie.split(';').next().unwrap().to_string();
    assert_eq!(send(base, ("Cookie", &cookie), "GET", "Configuration", None).0, 200);
    cookie
}

/// What is counted now, once nothing adds to it (a request's principal
/// goes a moment after its answer was read).
fn counted() -> (work::Work, u64) {
    let mut last = (work::taken(), ALLOCATED.load(Relaxed));
    loop {
        std::thread::sleep(Duration::from_millis(15));
        let now = (work::taken(), ALLOCATED.load(Relaxed));
        if now.0 == last.0 {
            return now;
        }
        last = now;
    }
}

/// Runs `f` `runs` times and prints the best time, and the bytes the last
/// run asked for and what it counted (what only a first run does is a
/// measurement of its own, of one run).
fn measure(label: &str, runs: usize, mut f: impl FnMut()) -> work::Work {
    let mut best = Duration::MAX;
    let mut done = (work::Work::default(), 0);
    for _ in 0..runs {
        let (before, allocated) = counted();
        let t = Instant::now();
        f();
        best = best.min(t.elapsed());
        let (after, now) = counted();
        done = (after.since(before), now - allocated);
    }
    let w = done.0;
    println!("{label}: {:.3}ms, {:.1} KB allocated", best.as_secs_f64() * 1e3, done.1 as f64 / 1e3);
    println!(
        "{label}: Stats {{ passes: {}, entries: {}, reads: {}, elements: {}, cells: {}, gathered: {} }}",
        w.passes, w.entries, w.reads, w.elements, w.cells, w.gathered
    );
    w
}

fn serve(shape: Shape, s: &Sizes, secured: bool) -> (tempfile::TempDir, Served, Arc<Database>) {
    let dir = tempfile::tempdir().unwrap();
    let mut jwk: Value = serde_json::from_str(include_str!("data/sso/authority-rsa.jwk.json")).unwrap();
    jwk["kid"] = json!("sig");
    jwk["use"] = json!("sig");
    let keys = dir.path().join("keys.json");
    std::fs::write(&keys, json!({ "keys": [jwk] }).to_string()).unwrap();
    let served = testkit::serve_database("db", dir.path(), |c| {
        c.security.mode = SecurityMode::Mixed;
        c.security.admin_password = PASSWORD.into();
        c.security.oauth = Some(OAuthConfig {
            issuer: "https://id.example".into(),
            audience: "cubes".into(),
            jwks_file: Some(keys),
            ..Default::default()
        });
    });
    let db = served.registry.get("db").unwrap().clone();
    let t = Instant::now();
    fill(&db, shape, s, secured);
    eprintln!("(model built in {:?})", t.elapsed());
    (dir, served, db)
}

/// An identity provider's token of a user.
fn provider_token(user: &str) -> String {
    saltydb_server::jwt::install();
    let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
    header.kid = Some("sig".into());
    let key = jsonwebtoken::EncodingKey::from_rsa_pem(include_bytes!("data/sso/authority-rsa.pem")).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let claims = json!({ "iss": "https://id.example", "aud": "cubes", "sub": user, "iat": now, "exp": now + 7200 });
    format!("Bearer {}", jsonwebtoken::encode(&header, &claims, &key).unwrap())
}

/// A request's worth of rights of each of `users`, without the server
/// around it: whether cells of `Sales` are hidden, the rights on 6,000 of
/// them and on every element of `Item`.
fn rights_asked(db: &Database, users: std::ops::Range<usize>) -> usize {
    let model = db.model();
    let sales = model.cube("Sales").unwrap();
    let items: Vec<u32> = model.dimension("Item").unwrap().default_hierarchy().unwrap().members().collect();
    let months: Vec<u32> = model.dimension("Month").unwrap().default_hierarchy().unwrap().members().collect();
    let mut seen = 0;
    for u in users {
        let p = Principal::for_user(&model, &format!("u{u}")).unwrap();
        let cells = p.cell_security(&model, sales).unwrap();
        cells.restricts(Level::Read);
        for i in &items[..500] {
            seen += months.iter().filter(|m| cells.allows(&[*i, **m], Level::Read)).count();
        }
        seen += items.iter().filter(|i| p.element_allows(&model, "Item", **i, Level::Read)).count();
    }
    seen
}

/// The measurements of rights on one model.
fn rights_of(shape: Shape) {
    let s = Sizes::read();
    let (_dir, served, db) = serve(shape, &s, true);
    let base = served.api();
    let admin = session(&base, "Admin");
    let ask = |cookie: &str, method: &str, path: &str, body: Option<&Value>| {
        let (status, body) = send(&base, ("Cookie", cookie), method, path, body);
        assert!(status < 300, "{path}: {status} {}", String::from_utf8_lossy(&body));
        body
    };
    let get = |cookie: &str, path: &str| ask(cookie, "GET", path, None);

    // Who is in what: administrators' listings.
    measure("Users of the model, with their groups", 1, || {
        let v: Value = serde_json::from_slice(&get(&admin, "Users?$select=Name&$expand=Groups")).unwrap();
        assert_eq!(v["value"].as_array().unwrap().len(), s.users + 1);
    });
    measure("Groups with their users, the first few", 1, || {
        get(&admin, &format!("Groups?$top={}&$expand=Users($select=Name)", s.expanded));
    });

    measure("the users of one group", 1, || {
        get(&admin, "Groups('g7')/Users?$select=Name");
    });
    measure("the access review", 1, || {
        ask(&admin, "POST", "saltydb.AccessReview", Some(&json!({})));
    });

    // A request with an application token.
    let (secret, token) = saltydb_server::auth::new_api_token("batch", None);
    db.execute(vec![Op::CreateApiToken { user: "u1".into(), token }]).unwrap();
    let bearer = format!("Bearer {secret}");
    let by_token = || assert_eq!(send(&base, ("Authorization", &bearer), "GET", "Configuration", None).0, 200);
    by_token();
    measure("a request with an application token", 5, by_token);
    // (A user of a provider's has no password here.)
    db.execute(vec![
        Op::CreateUser { name: "sso".into(), friendly_name: None, password_hash: None, enabled: true },
        Op::SetUserGroups { user: "sso".into(), groups: vec!["everyone".into(), "g2".into()] },
    ])
    .unwrap();
    let provided = provider_token("sso");
    let by_provider = || assert_eq!(send(&base, ("Authorization", &provided), "GET", "Configuration", None).0, 200);
    by_provider();
    measure("a request with a provider's token", 5, by_provider);
    let hundred = |auth: &str| {
        for _ in 0..100 {
            assert_eq!(send(&base, ("Authorization", auth), "GET", "Configuration", None).0, 200);
        }
    };
    measure("a hundred requests with an application token", 3, || hundred(&bearer));
    measure("a hundred requests with a provider's token", 3, || hundred(&provided));
    let member = |more: bool| {
        let own = shape.of(s.users - 2, shape.groups(s.users)).into_iter().map(|g| format!("g{g}"));
        let more = more.then(|| "OperationsAdmin".to_string());
        let groups = std::iter::once("everyone".to_string()).chain(own).chain(more).collect();
        db.execute(vec![Op::SetUserGroups { user: format!("u{}", s.users - 2), groups }]).unwrap();
    };
    measure("requests with an application token, a membership written before each", 1, || {
        for n in 0..s.writes {
            member(n % 2 == 0);
            by_token();
        }
    });

    // Many sessions, and one membership that changes.
    let sessions: Vec<String> = (0..s.sessions).map(|u| session(&base, &format!("u{u}"))).collect();
    let everybody_asks = || {
        for c in &sessions {
            get(c, "Configuration");
        }
    };
    everybody_asks();
    measure("a request of every session, nothing changed", 1, everybody_asks);
    db.execute(vec![Op::SetUserGroups {
        user: format!("u{}", s.users - 1),
        groups: vec!["everyone".into(), "g0".into(), "g1".into()],
    }])
    .unwrap();
    measure("the first request of every session after one membership changed", 1, everybody_asks);

    // Elements under security.
    let one = &sessions[1];
    let listing = "Dimensions('Item')/Hierarchies('Item')/Elements?$select=Name";
    measure("a listing of the secured elements", 3, || {
        get(one, listing);
    });
    let grid = |cookie: &str, mdx: &str| {
        let v = ask(cookie, "POST", "ExecuteMDX?$select=ID&$expand=Cells($select=Value)", Some(&json!({ "MDX": mdx })));
        let v: Value = serde_json::from_slice(&v).unwrap();
        let id = v["ID"].as_str().unwrap();
        ask(cookie, "DELETE", &format!("Cellsets('{id}')"), None);
        v["Cells"].as_array().unwrap().len()
    };

    // Cells under security: 500 elements by twelve months. (Before anything
    // else asks for the rights on cells of the cube, the filter below too.)
    let first: String = (0..500).map(|i| format!("[Item].[Item].[i{i}]")).collect::<Vec<_>>().join(", ");
    let secured = format!("SELECT [Month].[Month].Members ON 0, {{{first}}} ON 1 FROM [Sales]");
    let cold = measure("a grid of secured cells, for the first time", 1, || assert!(grid(one, &secured) > 0));
    let warm = measure("a grid of secured cells, again", 3, || assert!(grid(one, &secured) > 0));
    // (Of the many rights of the fourth model a grid reads those of its cells,
    // the second as the first.)
    assert!(cold != warm || shape == Shape::Large, "the first grid found the rights on its cells made already");
    let filter = "SELECT {FILTER([Item].[Item].Members, [Sales].([Month].[Month].[m0]) > 900)} ON 0 FROM [Sales] \
                  WHERE ([Month].[Month].[m0])";
    measure("a filter of the secured dimension", 3, || assert!(grid(one, filter) > 0));

    let right = |value: &str| {
        let item = ids(&db, "Item", ["i900".to_string()].into_iter())[0];
        let month = ids(&db, "Month", ["m0".to_string()].into_iter())[0];
        let group = ids(&db, "}Groups", ["everyone".to_string()].into_iter())[0];
        texts(&db, "}CellSecurity_Sales", vec![(vec![item, month, group], value)]);
        texts(&db, "}ElementSecurity_Item", vec![(vec![item, group], value)]);
    };
    right("READ");
    measure("a grid of secured cells, after one right was written", 1, || assert!(grid(one, &secured) > 0));
    // (Everybody once: first with nothing known of anybody.)
    right("WRITE");
    let in_turn = || {
        for c in &sessions {
            grid(c, &secured);
        }
    };
    measure("a grid of secured cells, every session in turn after one right was written", 1, in_turn);
    measure("a grid of secured cells, every session in turn again", 1, in_turn);
    let single = "SELECT {[Month].[Month].[m0]} ON 0, {[Item].[Item].[i900]} ON 1 FROM [Sales]";
    let one_cell_each = || {
        for c in &sessions {
            assert_eq!(grid(c, single), 1);
        }
    };
    measure("one secured cell, every session in turn", 3, one_cell_each);
    right("READ");
    grid(one, &secured);
    measure("one secured cell, every session in turn after one right was written and a grid", 1, one_cell_each);
    right("WRITE");
    let mut last = false;
    measure("a grid of secured cells and a listing of the elements, one right written before each", 1, || {
        for c in sessions.iter().cycle().take(s.writes) {
            last = !last;
            right(if last { "READ" } else { "WRITE" });
            grid(c, &secured);
            right(if last { "WRITE" } else { "READ" });
            get(c, listing);
        }
    });

    // Without the server: what is kept is what is held after it that was
    // not before.
    right("READ");
    let each = s.sessions;
    let before = held();
    measure("a request's rights, one user after another once a right was written, in process", 1, || {
        assert!(rights_asked(&db, 0..each) > 0);
    });
    println!("rights of those users kept: {:.1} KB", (held() - before) as f64 / 1e3);
    measure("a request's rights, one user after another again, in process", 3, || {
        assert!(rights_asked(&db, 0..each) > 0);
    });
    measure("a request's rights, one user again and again, in process", 3, || {
        for _ in 0..each {
            assert!(rights_asked(&db, 3..4) > 0);
        }
    });
    measure("a request's rights, one right written before each, in process", 3, || {
        for u in 0..s.writes {
            last = !last;
            right(if last { "READ" } else { "WRITE" });
            assert!(rights_asked(&db, u..u + 1) > 0);
        }
    });
    measure("a request's rights, one right written before every two, in process", 3, || {
        for u in 0..s.writes {
            last = !last;
            right(if last { "READ" } else { "WRITE" });
            assert!(rights_asked(&db, u..u + 2) > 0);
        }
    });

    let few = "Dimensions('Item')/Hierarchies('Item')/Elements?$select=Name&$filter=Name eq 'i7'";
    measure("the secured elements filtered, every session in turn", 1, || {
        for c in &sessions {
            get(c, few);
        }
    });

    // Whether each cell has a drill-through: the right on its process.
    let rules = json!({ "DrillthroughRules": "['m0'] = S: 'Detail';" });
    ask(&admin, "PATCH", "Cubes('Sales')", Some(&rules));
    let open = "SELECT {[Month].[Month].[m0]} ON 0, {FILTER([Item].[Item].Members, 1 = 1)} ON 1 FROM [Sales]";
    measure("whether each cell of a column has a drill-through", 2, || {
        let v = ask(
            one,
            "POST",
            "ExecuteMDX?$select=ID&$expand=Cells($select=HasDrillthrough)",
            Some(&json!({ "MDX": open })),
        );
        let v: Value = serde_json::from_slice(&v).unwrap();
        assert!(v["Cells"].as_array().unwrap().iter().any(|c| c["HasDrillthrough"] == json!(true)));
        ask(one, "DELETE", &format!("Cellsets('{}')", v["ID"].as_str().unwrap()), None);
    });

    // Subsets of a user's own.
    let mut more = 100;
    measure("one user's private subset edited", 5, || {
        more += 1;
        db.execute(vec![Op::AddPrivateSubsetElements {
            user: "u1".into(),
            dimension: "Item".into(),
            hierarchy: String::new(),
            name: "mine0".into(),
            elements: vec![format!("i{more}")],
        }])
        .unwrap();
    });
    let names: Vec<String> = (0..s.elements)
        .filter(|i| i % 10 != 9)
        .take(10_000)
        .map(|i| format!("Dimensions('Item')/Hierarchies('Item')/Elements('i{i}')"))
        .collect();
    let subset = json!({ "Subset": { "Name": "Large", "Elements@odata.bind": names } });
    ask(
        one,
        "POST",
        &format!("Dimensions('Item')/Hierarchies('Item')/{SCHEMA_ALIAS}.CreateSessionSubset?$select=Name"),
        Some(&subset),
    );
    measure("a request of a session with a large subset of its own", 5, || {
        get(one, "Configuration");
    });
}

/// 5,000 users, each in a group of their own.
#[test]
#[ignore = "performance measurement"]
fn rights_with_a_group_per_user() {
    rights_of(Shape::Own);
}

/// 5,000 users in ten sets of groups.
#[test]
#[ignore = "performance measurement"]
fn rights_with_ten_sets_of_groups() {
    rights_of(Shape::Sets);
}

/// 5,000 users in thirty groups each.
#[test]
#[ignore = "performance measurement"]
fn rights_with_users_of_many_groups() {
    rights_of(Shape::Broad);
}

/// 5,000 users, each in a group of their own and all in one that has rights
/// on nearly every cell.
#[test]
#[ignore = "performance measurement"]
fn rights_with_a_large_group_of_everybody() {
    rights_of(Shape::Large);
}

/// Queries of which the first tuples are asked for, in a model without
/// element security: as an administrator, and as a user of two groups.
#[test]
#[ignore = "performance measurement"]
fn first_tuples_without_element_security() {
    let s = Sizes {
        users: SETS,
        sessions: 0,
        elements: size("SALTYDB_RIGHTS_ELEMENTS", 20_000).max(1000),
        expanded: 0,
        writes: 0,
    };
    let dir = tempfile::tempdir().unwrap();
    let mut c = saltydb_core::DatabaseConfig::in_dir("open", dir.path());
    c.storage.sync_mode = saltydb_core::config::SyncMode::Never;
    let db = Database::open(c).unwrap();
    fill(&db, Shape::Sets, &s, false);
    let model = db.model();
    let all = "[Item].[Item].Members";
    let at = "[Sales].([Month].[Month].[m0])";
    let queries = [
        ("the first 10 of a filter by value", format!("SELECT {{HEAD(FILTER({all}, {at} > 0), 10)}} ON 0 FROM [Sales]")),
        ("the first 10 of a set less another", format!("SELECT {{HEAD(EXCEPT({all}, {{[Item].[Item].[i3]}}), 10)}} ON 0 FROM [Sales]")),
        ("whether a filter gives any, in 12 cells", format!("WITH MEMBER [Item].[Item].[any] AS IIF(COUNT(FILTER({all}, {at} > 0)) > 0, 1, 0) SELECT [Month].[Month].Members ON 0, {{[Item].[Item].[any]}} ON 1 FROM [Sales]")),
        ("the first of a filter, in 12 cells", format!("WITH MEMBER [Item].[Item].[first] AS FILTER({all}, {at} > 100).Item(0).Item(0).Name SELECT [Month].[Month].Members ON 0, {{[Item].[Item].[first]}} ON 1 FROM [Sales]")),
        ("the top 10 of the dimension", format!("SELECT {{TOPCOUNT({all}, 10, {at})}} ON 0 FROM [Sales]")),
        ("every member", format!("SELECT {{{all}}} ON 0 FROM [Sales] WHERE ([Month].[Month].[m0])")),
    ];
    for (label, text) in &queries {
        let q = mdx::parse_query(text).unwrap();
        let mut answers = Vec::new();
        for who in ["administrator", "user"] {
            measure(&format!("{label}, {who}"), 5, || {
                let p = Principal::for_user(&model, "u1").unwrap();
                let own = ElementFilter::new(&model, &p);
                let filter: &dyn mdx::MemberFilter = if who == "administrator" { &AllowAll } else { &own };
                answers.push(mdx::execute(&model, &q, MdxOptions::default(), filter).unwrap().cells.len());
            });
        }
        assert!(answers.iter().all(|n| *n == answers[0] && *n > 0), "{label}: {answers:?}");
    }
}
