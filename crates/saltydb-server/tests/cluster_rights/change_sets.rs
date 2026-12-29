//! What is read in a change set (an atomicity group of a `$batch`) on a
//! cluster: at every node, whatever cells it keeps, it is what a single
//! server gives, with the changes made earlier in the change set; or the
//! change set is refused, saying why, where it has changed a cube no cell of
//! which is on the node it was sent to.

use super::*;

/// What a change set changes before it reads.
#[derive(Clone, Copy, PartialEq, Debug)]
enum First {
    Nothing,
    Pier,
    Gate,
    Both,
    Element,
    Rules,
}

const CHANGES: [First; 6] = [First::Nothing, First::Pier, First::Gate, First::Both, First::Element, First::Rules];

const CELLS: &str = "$expand=Cells($select=Value,RuleDerived,Updateable,HasPicklist,PicklistValues),\
    Axes($expand=Tuples($expand=Members($select=Name)))";

fn update(cube: &str, cells: &[(&str, &str, i64)]) -> (String, String, Value) {
    let updates: Vec<Value> = cells.iter().map(|(r, m, v)| json!({ "Tuple": [r, m], "Value": v })).collect();
    ("POST".into(), format!("Cubes('{cube}')/{SCHEMA_ALIAS}.UpdateCells"), json!({ "Updates": updates }))
}

impl First {
    fn requests(self) -> Vec<(String, String, Value)> {
        let pier = || update("Pier", &[("r1", "v", 40), ("r3", "v", 0)]);
        let gate = || update("Gate", &[("r2", "v", 7)]);
        match self {
            First::Nothing => vec![],
            First::Pier => vec![pier()],
            First::Gate => vec![gate()],
            First::Both => vec![pier(), gate()],
            First::Element => vec![
                (
                    "POST".into(),
                    "Dimensions('R')/Hierarchies('R')/Elements".into(),
                    json!({ "Name": "r4", "Type": "Numeric" }),
                ),
                update("Pier", &[("r4", "v", 9)]),
            ],
            First::Rules => {
                let rules = "['v'] = N: DB('Pier', !R, !M) * 100 + DB('Gate', !R, !M);";
                vec![("PATCH".into(), "Cubes('Berth')".into(), json!({ "Rules": rules }))]
            }
        }
    }

    /// Whether a cube is another for it: its cells, its rules or its
    /// elements, or a cube its rules read.
    fn changes(self, cube: &str) -> bool {
        match (self, cube) {
            (First::Nothing, _) => false,
            (First::Element | First::Both, _) => true,
            (First::Pier, _) => cube != "Gate",
            (First::Gate, _) => cube != "Pier",
            (First::Rules, _) => cube == "Berth",
        }
    }
}

/// Berth, whose leaves rules work out of Pier and Gate, and Quay, one of whose
/// leaves is Pier's total and which has a rule where Gate says so, each on a shard of its own where there are
/// some; a view, a subset, a picklist and a drill that read cells.
fn harbor(cl: &Cluster) {
    for cube in ["Berth", "Quay"] {
        cl.cube(cube, &["R", "M"]);
    }
    let rules = |cube: &str, text: &str| cl.nodes[0].ok("PATCH", &format!("Cubes('{cube}')"), json!({ "Rules": text }));
    cl.settle();
    if cl.nodes.len() > 1 {
        let shard = cl.shard("Pier");
        for (cube, to) in [("Gate", 1), ("Berth", 2), ("Quay", 2)] {
            if cl.shard(cube) != (shard + to) % 3 {
                cl.move_to(cube, (shard + to) % 3);
            }
        }
    }
    rules("Berth", "['v'] = N: DB('Pier', !R, !M) * 10 + DB('Gate', !R, !M);");
    rules("Quay", "['v'] = N: IF(DB('Gate', !R, !M) = 5, 7, IF(!R @= 'r1', DB('Pier', 'Tot', !M), STET));");
    cl.put(0, "Quay", &["r2", "v"], json!(6));
    let hot = "{FILTER({[R].[R].Members}, [Pier].([M].[M].[v]) > 1)}";
    cl.make("Dimensions('R')/Hierarchies('R')/Subsets", json!({ "Name": "Hot", "Expression": hot }));
    let kind = format!("#{SCHEMA_ALIAS}.MDXView");
    for (cube, name, mdx) in [
        ("Pier", "W", "SELECT NON EMPTY {[R].[R].Members} ON 0 FROM [Pier] WHERE ([M].[M].[v])".to_string()),
        ("Berth", "W", format!("SELECT {hot} ON 0 FROM [Berth] WHERE ([M].[M].[v])")),
    ] {
        cl.make(&format!("Cubes('{cube}')/Views"), json!({ "@odata.type": kind, "Name": name, "MDX": mdx }));
    }
    let bind = |s: &str| json!({ "Subset@odata.bind": s });
    let native = json!({
        "@odata.type": format!("#{SCHEMA_ALIAS}.NativeView"), "Name": "N",
        "Columns": [{ "Subset": { "Hierarchy@odata.bind": "Dimensions('M')/Hierarchies('M')", "Expression": "{[M].[M].[v]}" } }],
        "Rows": [],
        "Titles": [bind("Dimensions('R')/Hierarchies('R')/Subsets('Hot')")],
    });
    cl.make("Cubes('Berth')/Views", native);
    cl.make(
        "Dimensions",
        json!({ "Name": "}Picklist", "Hierarchies": [{ "Name": "}Picklist", "Elements": [{ "Name": "Value", "Type": "String" }] }] }),
    );
    cl.cube("}Picklist_Quay", &["R", "M", "}Picklist"]);
    cl.put(0, "}Picklist_Quay", &["r2", "v", "Value"], json!("subset:R:Hot"));
    let drills = "[] = S: IF(DB('Pier', !R, !M) > 1, 'Crates', '');";
    cl.nodes[0].ok("PATCH", "Cubes('Berth')", json!({ "DrillthroughRules": drills }));
    cl.make("Processes", json!({ "Name": "}Drill_Crates" }));
    reset(cl, None);
}

/// The model as every change set finds it, where the one before had changed
/// `first` (`None`: as it is first made).
fn reset(cl: &Cluster, first: Option<First>) {
    let after = |f: &[First]| first.is_none_or(|first| f.contains(&first));
    let mut requests = Vec::new();
    if after(&[First::Pier, First::Both]) {
        requests.push(update("Pier", &[("r1", "v", 1), ("r2", "v", 2), ("r3", "v", 3)]));
    }
    if after(&[First::Gate, First::Both]) {
        requests.push(update("Gate", &[("r2", "v", 0), ("r3", "v", 5)]));
    }
    if after(&[First::Rules]) {
        let rules = "['v'] = N: DB('Pier', !R, !M) * 10 + DB('Gate', !R, !M);";
        requests.push(("PATCH".into(), "Cubes('Berth')".into(), json!({ "Rules": rules })));
    }
    if first == Some(First::Element) {
        let r4 = "Dimensions('R')/Hierarchies('R')/Elements('r4')";
        requests.push(("DELETE".into(), r4.into(), Value::Null));
    }
    for (method, path, body) in requests {
        cl.nodes[0].ok(&method, &path, body);
    }
    cl.settle();
}

/// The reads, by name: each the requests of a change set after its changes,
/// `$q` the cellset made by the one before, and the cubes they rest on.
fn reads() -> Vec<(String, Vec<(String, String, Value)>, Vec<&'static str>)> {
    let mdx = |text: String| ("POST".to_string(), format!("ExecuteMDX?{CELLS}"), json!({ "MDX": text }));
    let get = |path: &str| ("GET".to_string(), path.to_string(), Value::Null);
    let rows = "{[R].[R].Members}";
    let v = "[M].[M].[v]";
    let mut all = Vec::new();
    let of = |cube: &str| match cube {
        "Berth" => vec!["Berth", "Pier", "Gate"],
        "Quay" => vec!["Quay", "Pier", "Gate"],
        "Pier" => vec!["Pier"],
        _ => vec!["Gate"],
    };
    for cube in ["Pier", "Gate", "Berth", "Quay"] {
        let from = |axes: &str| mdx(format!("SELECT {axes} FROM [{cube}] WHERE ({v})"));
        let mut add = |name: &str, requests: Vec<(String, String, Value)>| {
            all.push((format!("{cube}: {name}"), requests, of(cube)));
        };
        add("cells", vec![from(&format!("{rows} ON 0"))]);
        add("leaves", vec![from("{[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 0")]);
        add("the total", vec![from("{[R].[R].[Tot]} ON 0")]);
        add("rows not empty", vec![from(&format!("NON EMPTY {rows} ON 0"))]);
        add("leaves not empty", vec![from("NON EMPTY {[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 0")]);
        add("by value", vec![from(&format!("{{FILTER({rows}, [{cube}].({v}) > 2)}} ON 0"))]);
        add("in order", vec![from(&format!("{{ORDER({rows}, [{cube}].({v}), BDESC)}} ON 0"))]);
        add("the top", vec![from(&format!("{{TOPCOUNT({rows}, 2, [{cube}].({v}))}} ON 0"))]);
        add("a set not empty", vec![from(&format!("{{NONEMPTY({rows}, {{{v}}})}} ON 0"))]);
        let with = format!(
            "WITH MEMBER [R].[R].[S] AS SUM({{[R].[R].[r1], [R].[R].[r3]}}) \
             MEMBER [R].[R].[A] AS AGGREGATE({{[R].[R].[r1], [R].[R].[r3]}}) \
             SELECT {{[R].[R].[S], [R].[R].[A]}} ON 0 FROM [{cube}] WHERE ({v})"
        );
        add("members of the query", vec![mdx(with)]);
        let set = format!("{{FILTER({rows}, [{cube}].({v}) > 2)}}");
        add(
            "a set",
            vec![(
                "POST".into(),
                "ExecuteMDXSetExpression?$expand=Tuples($expand=Members($select=Name))".into(),
                json!({ "MDX": set }),
            )],
        );
        for at in ["r1", "r2", "Tot"] {
            let body = json!({ "Tuple": [at, "v"] });
            add(
                &format!("how {at} is worked out"),
                vec![("POST".into(), format!("Cubes('{cube}')/{SCHEMA_ALIAS}.TraceCellCalculation"), body)],
            );
        }
        // (Asked with nothing of them: they are worked out as they are read.)
        let made = |axes: &str| {
            let text = format!("SELECT {axes} ON 0 FROM [{cube}] WHERE ({v})");
            ("POST".to_string(), "ExecuteMDX?$select=ID".to_string(), json!({ "MDX": text }))
        };
        let shown = "$select=Value,RuleDerived,Updateable,PicklistValues,HasDrillthrough";
        add("a cellset read again", vec![made(rows), get(&format!("$q/Cells?{shown}"))]);
        // (Long enough that a page of it is worked out by itself.)
        let long = format!("{{{}}}", vec![rows; 300].join(", "));
        add("a page of a cellset", vec![made(&long), get(&format!("$q/Cells?$top=4&{shown}"))]);
        add(
            "its cells by value",
            vec![from(&format!("{rows} ON 0")), get("$q/Cells?$filter=Value gt 2&$select=Value")],
        );
        add(
            "the drills of its cells",
            vec![from("{[R].[R].[r1], [R].[R].[r2]} ON 0"), get("$q/Cells(0)/DrillthroughScripts")],
        );
    }
    let both = format!(
        "WITH MEMBER [M].[M].[There] AS [Gate].({v}) + [Pier].([R].[R].[Tot], {v}) \
         SELECT {rows} ON 0 FROM [Pier] WHERE ([M].[M].[There])"
    );
    all.push(("cells of two cubes".into(), vec![mdx(both)], vec!["Pier", "Gate"]));
    let run = |cube: &str, view: &str| {
        ("POST".to_string(), format!("Cubes('{cube}')/Views('{view}')/{SCHEMA_ALIAS}.Execute?{CELLS}"), Value::Null)
    };
    all.push(("Pier: a view".into(), vec![run("Pier", "W")], of("Pier")));
    all.push(("Berth: a view".into(), vec![run("Berth", "W")], of("Berth")));
    all.push(("Berth: a view by its title".into(), vec![run("Berth", "N")], of("Berth")));
    all.push((
        "a subset".into(),
        vec![get("Dimensions('R')/Hierarchies('R')/Subsets('Hot')/Elements?$select=Name")],
        of("Pier"),
    ));
    let kept = json!({ "Name": "Kept", "MakePrivate": true, "MakeStatic": true });
    let hot = "Dimensions('R')/Hierarchies('R')";
    all.push((
        "a subset kept".into(),
        vec![
            ("POST".into(), format!("{hot}/Subsets('Hot')/{SCHEMA_ALIAS}.SaveAs"), kept),
            get(&format!("{hot}/PrivateSubsets('Kept')/Elements?$select=Name")),
            ("DELETE".into(), format!("{hot}/PrivateSubsets('Kept')"), Value::Null),
        ],
        of("Pier"),
    ));
    all
}

/// What is told of an answer, without the names it is given.
fn plain(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter().filter(|(k, _)| !k.contains("@odata") && *k != "ID").map(|(k, v)| (k.clone(), plain(v))).collect(),
        ),
        Value::Array(a) => a.iter().map(plain).collect(),
        v => v.clone(),
    }
}

/// How the requests are sent.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Sent {
    /// As one change set.
    Together,
    /// One by one, none in a change set.
    Apart,
}

/// The answers of requests sent by a user, in a sandbox where one is named.
fn sent(
    node: &Node,
    how: Sent,
    who: (&str, &str),
    sandbox: &str,
    requests: &[(String, String, Value)],
) -> Vec<(u64, Value)> {
    let within = |url: &str| match sandbox {
        "" => url.to_string(),
        name => format!("{url}{}!sandbox={name}", if url.contains('?') { "&" } else { "?" }),
    };
    if how == Sent::Apart {
        let mut made = String::new();
        let each = requests.iter().map(|(method, url, body)| {
            let (status, v) =
                until("the request", || match node.call(who, method, &within(&url.replace("$q", &made)), body) {
                    (503, v) => Err(v.to_string()),
                    answer => Ok(answer),
                });
            if url.starts_with("ExecuteMDX?") {
                made = format!("Cellsets('{}')", v["ID"].as_str().unwrap_or_default());
            }
            (u64::from(status), plain(&v))
        });
        return each.collect();
    }
    // (`$q`: the first query of the change set.)
    let query = requests.iter().position(|(_, u, _)| u.starts_with("ExecuteMDX?")).unwrap_or(0);
    let request = |(i, (method, url, body)): (usize, &(String, String, Value))| {
        let mut r = json!({
            "id": format!("q{i}"), "method": method, "atomicityGroup": "g",
            "url": within(&url.replace("$q", &format!("$q{query}"))), "headers": { "Content-Type": "application/json" },
        });
        if !body.is_null() {
            r["body"] = body.clone();
        }
        r
    };
    let list: Vec<Value> = requests.iter().enumerate().map(request).collect();
    let (status, v) = node.call(who, "POST", "$batch", &json!({ "requests": list }));
    assert_eq!(status, 200, "{v}");
    v["responses"].as_array().unwrap().iter().map(|r| (r["status"].as_u64().unwrap(), plain(&r["body"]))).collect()
}

/// The answers without the mark of a cell changed in the sandbox: it is of the
/// base cells on the node, where it has none.
fn unmarked(mut answers: Vec<(u64, Value)>) -> Vec<(u64, Value)> {
    fn cells(v: &mut Value) {
        match v {
            Value::Object(m) => {
                if let Some(u) = m.get_mut("Updateable").filter(|u| u.is_u64()) {
                    *u = json!(u.as_u64().unwrap() & !0x10);
                }
                m.values_mut().for_each(cells);
            }
            Value::Array(a) => a.iter_mut().for_each(cells),
            _ => {}
        }
    }
    answers.iter_mut().for_each(|(_, v)| cells(v));
    answers
}

/// Answers, short enough to compare by eye.
fn brief(answers: &[(u64, Value)]) -> String {
    let text = format!("{:?}", answers.iter().map(|(s, v)| format!("{s} {v}")).collect::<Vec<_>>());
    text.replace("\\\"", "").replace(",HasPicklist:false,PicklistValues:[]", "")
}

/// Whether the change set may be refused at node `n`: it reads a cube that is
/// another for what it changed, and the node has no copy of it.
fn refusable(cl: &Cluster, n: usize, first: First, rests: &[&str]) -> bool {
    rests.iter().any(|c| first.changes(c) && !cl.db(n).holds_shard(cl.shard(c)))
}

/// Every read after every change, at every node, against a single server.
/// (What a change set reads of stored cells alone is never refused.)
#[track_caller]
fn as_a_single_server(replicas: u32, how: Sent, sandbox: &str, changes: &[First]) {
    let cl = Cluster::start(replicas);
    let single = Cluster::beside(&IDS[..1], 1);
    // (What a sandbox holds of the change set before goes with it.)
    let fresh = |c: &Cluster, first: First| {
        if first == First::Nothing {
            return;
        }
        reset(c, Some(first));
        if !sandbox.is_empty() {
            let path = format!("Sandboxes('{sandbox}')");
            c.nodes[0].ok("DELETE", &path, Value::Null);
            c.make("Sandboxes", json!({ "Name": sandbox }));
            c.settle();
        }
    };
    for c in [&cl, &single] {
        harbor(c);
        if !sandbox.is_empty() {
            c.make("Sandboxes", json!({ "Name": sandbox }));
            c.settle();
        }
    }
    let (mut wrong, mut refused, mut right) = (Vec::new(), 0, 0);
    for first in changes.iter().copied() {
        for (name, requests, rests) in reads() {
            let mut all = first.requests();
            let before = all.len();
            all.extend(requests);
            let want = unmarked(sent(&single.nodes[0], how, ADMIN, sandbox, &all).split_off(before));
            fresh(&single, first);
            if name.starts_with("Quay: cells") {
                let lists = want[0].1["Cells"].as_array().unwrap().iter().filter(|c| c["HasPicklist"] == true).count();
                assert_eq!(lists, 1, "a picklist is read: {}", brief(&want));
            }
            for (n, node) in cl.nodes.iter().enumerate() {
                let got = unmarked(sent(node, how, ADMIN, sandbox, &all).split_off(before));
                if !got.iter().any(|(s, _)| *s == 503) {
                    fresh(&cl, first);
                }
                let stored = ["Pier: leaves", "Gate: leaves", "Pier: how r", "Gate: how r"];
                let may = how == Sent::Together
                    && refusable(&cl, n, first, &rests)
                    && !stored.iter().any(|s| name.starts_with(s));
                if got == want {
                    right += 1;
                } else if may
                    && got
                        .iter()
                        .any(|(s, v)| *s == 503 && v.to_string().contains("(saltydb.ClusterStatus says which)"))
                {
                    refused += 1;
                } else {
                    wrong.push(format!("{first:?}, {name} at {}:\n  {}\n  not {}", node.id, brief(&got), brief(&want)));
                }
            }
        }
    }
    eprintln!("{right} right, {refused} refused, {} wrong", wrong.len());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(refused > 0, how == Sent::Together && replicas < 3);
}

/// Grids and sets are narrowed by the cells that can hold something, as large
/// ones are, until it is dropped. (The clusters of this binary take turns.)
struct Narrowed([u64; 2]);

impl Narrowed {
    fn from(cells: u64) -> Narrowed {
        use saltydb_core::mdx::eval::{SPARSE_NON_EMPTY_CELLS, SPARSE_NON_EMPTY_RULE_CELLS};
        Narrowed([&SPARSE_NON_EMPTY_CELLS, &SPARSE_NON_EMPTY_RULE_CELLS].map(|c| c.swap(cells, Ordering::Relaxed)))
    }
}

impl Drop for Narrowed {
    fn drop(&mut self) {
        use saltydb_core::mdx::eval::{SPARSE_NON_EMPTY_CELLS, SPARSE_NON_EMPTY_RULE_CELLS};
        SPARSE_NON_EMPTY_CELLS.store(self.0[0], Ordering::Relaxed);
        SPARSE_NON_EMPTY_RULE_CELLS.store(self.0[1], Ordering::Relaxed);
    }
}

#[test]
fn reads_in_a_change_set_are_a_single_servers_at_every_node() {
    as_a_single_server(1, Sent::Together, "", &CHANGES);
}

#[test]
fn reads_in_a_change_set_are_a_single_servers_where_nodes_keep_copies() {
    as_a_single_server(2, Sent::Together, "", &CHANGES);
}

#[test]
fn reads_in_a_change_set_are_a_single_servers_in_a_sandbox() {
    as_a_single_server(1, Sent::Together, "Plan", &[First::Pier, First::Gate]);
}

#[test]
fn large_grids_in_a_change_set_are_a_single_servers_at_every_node() {
    let _narrowed = Narrowed::from(0);
    as_a_single_server(2, Sent::Together, "", &[First::Nothing, First::Both, First::Element]);
}

#[test]
fn reads_on_their_own_are_a_single_servers_at_every_node() {
    let _narrowed = Narrowed::from(0);
    as_a_single_server(1, Sent::Apart, "", &[First::Nothing, First::Both, First::Element]);
}

#[test]
fn reads_on_their_own_are_a_single_servers_in_a_sandbox() {
    as_a_single_server(1, Sent::Apart, "Plan", &[First::Nothing, First::Rules]);
}

/// Values spread in a change set, over a cube's total and through a cellset,
/// after changes of it and of another, are those of a single server at every
/// node, or the change set is refused and nothing of it is done.
#[test]
fn values_spread_in_a_change_set_are_a_single_servers() {
    let cl = Cluster::start(1);
    let single = Cluster::beside(&IDS[..1], 1);
    harbor(&cl);
    harbor(&single);
    let of = |cube: &str, value: &str| {
        let updates = json!([{ "Tuple": ["Tot", "v"], "Value": value }]);
        ("POST".to_string(), format!("Cubes('{cube}')/{SCHEMA_ALIAS}.UpdateCells"), json!({ "Updates": updates }))
    };
    let query = "SELECT {[R].[R].[Tot], [R].[R].[r1]} ON 0 FROM [Pier] WHERE ([M].[M].[v])";
    let made = ("POST".to_string(), "ExecuteMDX?$select=ID".to_string(), json!({ "MDX": query }));
    let through = |value: &str| {
        let updates = json!({ "Updates": [{ "Ordinal": 0, "Value": value }] });
        ("POST".to_string(), format!("$q/{SCHEMA_ALIAS}.UpdateCells"), updates)
    };
    let cases = [
        vec![of("Pier", "P60")],
        vec![of("Pier", "P%50")],
        vec![of("Pier", "C")],
        vec![made.clone(), through("P60")],
        vec![of("Gate", "S9")],
        // (Another value of a cube its rules give the cells of.)
        vec![of("Berth", "P60")],
    ];
    let mut refused = 0;
    for first in [First::Nothing, First::Pier, First::Gate] {
        for case in &cases {
            let all: Vec<_> = first.requests().into_iter().chain(case.iter().cloned()).collect();
            let run = |c: &Cluster, n: usize| {
                let got = sent(&c.nodes[n], Sent::Together, ADMIN, "", &all);
                let cells = ["Pier", "Gate"].map(|cube| until("the cells", || c.nodes[n].rows(ADMIN, cube)));
                reset(c, Some(First::Both));
                (got, cells)
            };
            let before = ["Pier", "Gate"].map(|cube| single.nodes[0].rows(ADMIN, cube).unwrap());
            let want = run(&single, 0);
            for (n, node) in cl.nodes.iter().enumerate() {
                let got = run(&cl, n);
                let what = format!("{first:?}, {case:?} at {}: {}", node.id, brief(&got.0));
                if got.0.iter().any(|(s, _)| *s == 503) {
                    assert!(first != First::Nothing && refusable(&cl, n, first, &["Pier", "Gate", "Berth"]), "{what}");
                    assert_eq!(got.1, before, "{what}");
                    refused += 1;
                } else {
                    assert!(got == want, "{what}, not {} {:?}", brief(&want.0), want.1);
                }
            }
        }
    }
    assert!(refused > 0);
}

/// A query in a change set that has changed nothing yet is worked out by the
/// node that has the cube, as one on its own is: none of its cells are asked
/// for one after another.
#[test]
fn a_query_before_the_first_change_is_the_other_nodes_work() {
    let cl = Cluster::start(1);
    let query = json!({ "MDX": "SELECT NON EMPTY {[R].[R].Members} ON 0 FROM [Pier] WHERE ([M].[M].[v])" });
    let query = ("POST".to_string(), format!("ExecuteMDX?{CELLS}"), query);
    let (put, n) = (update("Gate", &[("r1", "v", 1)]), (cl.leader("Pier") + 1) % 3);
    let asked = |requests: &[(String, String, Value)]| {
        let before = cl.db(n).remote_read_requests();
        let got = sent(&cl.nodes[n], Sent::Together, ADMIN, "", requests);
        assert!(got.iter().all(|(s, _)| *s < 300), "{}", brief(&got));
        (cl.db(n).remote_read_requests() - before, got[requests.len() - 1].1["Cells"].clone())
    };
    let (alone, cells) = asked(std::slice::from_ref(&query));
    let (after, same) = asked(&[put, query]);
    assert_eq!(cells, same);
    assert!(alone == 0 && after > 0, "asked {alone} times, {after} after a change");
}

/// A right that rests on a total, or on a cell a rule gives, of what the
/// change set has changed is a single server's where the node keeps the
/// cells; elsewhere it is not known, and the write or the query after the
/// change is refused, saying so and not which cube the right rests on.
/// Nothing is done then: no write is taken for want of the right.
#[test]
fn a_right_that_rests_on_a_changed_total_is_known_or_the_change_set_refused() {
    let cl = Cluster::start(1);
    let _ = secured(&cl);
    cl.cube("Hinge", &["R", "M"]);
    cl.nodes[0].ok("PATCH", "Cubes('Hinge')", json!({ "Rules": "['v'] = N: DB('Gate', !R, !M);" }));
    cl.settle();
    let query = json!({ "MDX": "SELECT {[R].[R].[r1]} ON 0 FROM [Pier] WHERE ([M].[M].[v])" });
    let (mut known, mut refused) = (0, 0);
    for (rests, right) in [("Gate", "DB('Gate', 'Tot', !M)"), ("Hinge", "DB('Hinge', !R, !M)")] {
        let rule = format!("['r1'] = S: IF({right} > 0, 'NONE', 'WRITE');");
        cl.nodes[0].ok("PATCH", "Cubes('%7DCellSecurity_Pier')", json!({ "Rules": rule }));
        cl.settle();
        for (n, node) in cl.nodes.iter().enumerate() {
            let here = cl.db(n).holds_shard(cl.shard(rests));
            for (user, gate) in [("kim", 1), ("kim", 0), ("ada", 1), ("ada", 0)] {
                let what = format!("{user} at {}, by {rests}, the gate {gate}", node.id);
                let then = [
                    update("Pier", &[("r1", "v", 5)]),
                    ("POST".to_string(), format!("ExecuteMDX?{CELLS}"), query.clone()),
                ];
                for (reads, then) in then.into_iter().enumerate() {
                    cl.put(0, "Gate", &["r1", "v"], json!(1 - gate));
                    cl.put(0, "Pier", &["r1", "v"], json!(1));
                    let all = [update("Gate", &[("r1", "v", gate)]), then];
                    let got = sent(node, Sent::Together, (user, "pw"), "", &all);
                    let (status, answer) = &got[1];
                    let cell = |cube: &str| cl.nodes[0].rows(ADMIN, cube).unwrap()[1].flatten().unwrap_or(0);
                    if !here {
                        refused += 1;
                        let told = answer.to_string();
                        assert!(
                            *status == 503 && told.contains("(saltydb.ClusterStatus says which)"),
                            "{what}: {told}"
                        );
                        assert!(!told.contains("Gate") && !told.contains("Hinge"), "{what}: {told}");
                        assert_eq!((cell("Gate"), cell("Pier")), (1 - gate, 1), "{what}: nothing is done");
                        continue;
                    }
                    known += 1;
                    match (reads, gate) {
                        (0, 0) => assert_eq!((*status, cell("Gate"), cell("Pier")), (204, 0, 5), "{what}"),
                        (0, _) => assert_eq!((*status, cell("Gate"), cell("Pier")), (400, 0, 1), "{what}: {answer}"),
                        _ => {
                            let want = if gate == 0 { json!(1) } else { Value::Null };
                            assert_eq!((*status, &answer["Cells"][0]["Value"]), (201, &want), "{what}: {answer}");
                        }
                    }
                }
            }
        }
    }
    assert!(known > 0 && refused > 0, "{known} {refused}");
}

/// A subset whose elements go by cells that no node can be asked for is
/// answered `503`, in a change set and outside one: not as one without
/// elements.
#[test]
fn a_subset_by_cells_out_of_reach_is_no_empty_one() {
    let mut cl = Cluster::start(1);
    harbor(&cl);
    let hot = "Dimensions('R')/Hierarchies('R')/Subsets('Hot')/Elements?$select=Name";
    let requests = [("GET".to_string(), hot.to_string(), Value::Null)];
    let leads = cl.leader("Pier");
    let asked = &cl.nodes[(leads + 1) % 3];
    assert_eq!(asked.call(ADMIN, "GET", hot, &Value::Null).1["value"].as_array().map(Vec::len), Some(3));
    let origin = asked.origin.clone();
    cl.lose(leads);
    let asked = cl.nodes.iter().find(|n| n.origin == origin).unwrap();
    assert_eq!(asked.call(ADMIN, "GET", hot, &Value::Null).0, 503);
    assert_eq!(sent(asked, Sent::Together, ADMIN, "", &requests)[0].0, 503);
}
