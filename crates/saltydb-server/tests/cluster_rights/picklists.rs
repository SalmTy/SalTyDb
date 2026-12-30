//! Picklists on a cluster: a value is held to its cell's list also where the
//! list goes by cells another node has, by whatever request it is written, and
//! one that cannot be checked is not written.

use super::*;

/// How many elements D has.
const MANY: usize = 200;

/// Long (D x M), whose lists a rule of its control cube gives by the cell of
/// Far at the same place, and Quill (D x N), whose list is a subset that goes
/// by a cell of Far; Far leads on another node than both. Each list there is
/// has 5 and 7, but that of d1.
fn quay(cl: &Cluster) {
    let numbers = |names: Vec<String>| -> Vec<Value> {
        names.into_iter().map(|n| json!({ "Name": n, "Type": "Numeric" })).collect()
    };
    let dimension = |name: &str, elements: Vec<Value>| {
        cl.make("Dimensions", json!({ "Name": name, "Hierarchies": [{ "Name": name, "Elements": elements }] }));
    };
    dimension("D", numbers((0..MANY).map(|i| format!("d{i}")).collect()));
    dimension("N", numbers(vec!["n".into()]));
    dimension("P", numbers(["5", "7", "9"].map(String::from).into()));
    dimension("}Picklist", vec![json!({ "Name": "Value", "Type": "String" })]);
    cl.cube("Far", &["D", "M"]);
    cl.cube("Long", &["D", "M"]);
    cl.cube("Quill", &["D", "N"]);
    cl.settle();
    for (cube, to) in [("Far", 0), ("Long", 1), ("Quill", 1)] {
        if cl.shard(cube) != to {
            cl.move_to(cube, to);
        }
    }
    cl.cube("}Picklist_Long", &["D", "M", "}Picklist"]);
    let lists = "[] = S: IF(DB('Far', !D, !M) > 0, 'static:5:7', '');";
    cl.nodes[0].ok("PATCH", "Cubes('%7DPicklist_Long')", json!({ "Rules": lists }));
    let some = format!("FILTER({{[P].[P].[5], [P].[P].[7]}}, [Far].([D].[D].[d2], {V}) > 0)");
    cl.make("Dimensions('P')/Hierarchies('P')/Subsets", json!({ "Name": "Some", "Expression": some }));
    cl.make("Dimensions('N')/Hierarchies('N')/ElementAttributes", json!({ "Name": "Picklist", "Type": "String" }));
    cl.put(0, "}ElementAttributes_N", &["n", "Picklist"], json!("subset:P:Some"));
    let ones: Vec<Value> =
        (0..MANY).filter(|i| *i != 1).map(|i| json!({ "Tuple": [format!("d{i}"), "v"], "Value": 1 })).collect();
    cl.nodes[0].ok("POST", &format!("Cubes('Far')/{SCHEMA_ALIAS}.UpdateCells"), json!({ "Updates": ones }));
    cl.make("Sandboxes", json!({ "Name": "Plan" }));
    cl.settle();
}

const V: &str = "[M].[M].[v]";

/// The requests that write a value to the cell of `cube` at `d`, by name, and
/// what refuses one that is not in its list. (`$q`: a cellset of the cell.)
fn ways(cube: &str, d: &str, value: &Value) -> Vec<(&'static str, String, String, Value, [&'static str; 2])> {
    let item = if cube == "Quill" { "n" } else { "v" };
    let post = |name, path: String, body: Value, code| (name, "POST".to_string(), path, body, code);
    let cell = json!({ "Cells": [{ "Tuple": [d, item] }], "Value": value });
    let list = json!({ "Updates": [{ "Tuple": [d, item], "Value": value }] });
    let own = ["243", "285"];
    vec![
        post("update", format!("Cubes('{cube}')/{SCHEMA_ALIAS}.Update"), cell.clone(), own),
        post("update cells", format!("Cubes('{cube}')/{SCHEMA_ALIAS}.UpdateCells"), list, own),
        post("in a sandbox", format!("Cubes('{cube}')/{SCHEMA_ALIAS}.Update?!sandbox=Plan"), cell, own),
        post("a cellset", format!("$q/{SCHEMA_ALIAS}.Update"), json!({ "BeginOrdinal": 0, "Value": value }), own),
        post(
            "a cellset's cells",
            format!("$q/{SCHEMA_ALIAS}.UpdateCells"),
            json!({ "Updates": [{ "Ordinal": 0, "Value": value }] }),
            ["278", "278"],
        ),
        (
            "a cellset's patch",
            "PATCH".into(),
            "$q/Cells".into(),
            json!([{ "Ordinal": 0, "Value": value }]),
            ["243", "243"],
        ),
    ]
}

/// Sends one of `ways`, on its own or in a change set.
fn sends(node: &Node, cube: &str, d: &str, way: &(&str, String, String, Value, [&str; 2]), how: Sent) -> (u16, Value) {
    let (_, method, path, body, _) = way;
    let item = if cube == "Quill" { "[N].[N].[n]" } else { V };
    let mdx = json!({ "MDX": format!("SELECT {{[D].[D].[{d}]}} ON 0 FROM [{cube}] WHERE ({item})") });
    let (status, v) = node.call(ADMIN, "POST", "ExecuteMDX?$expand=Cells($select=Ordinal)", &mdx);
    assert_eq!(status, 201, "{v}");
    let path = path.replace("$q", &format!("Cellsets('{}')", v["ID"].as_str().unwrap()));
    match how {
        Sent::Apart => node.call(ADMIN, method, &path, body),
        Sent::Together => {
            let (status, v) = sent(node, how, ADMIN, "", &[(method.clone(), path, body.clone())]).remove(0);
            (status as u16, v)
        }
    }
}

/// What the cells of a cube hold, as its leader has them.
fn held(cl: &Cluster, cube: &str) -> Vec<Value> {
    let item = if cube == "Quill" { "[N].[N].[n]" } else { V };
    let mdx = json!({ "MDX": format!("SELECT {{[D].[D].Members}} ON 0 FROM [{cube}] WHERE ({item})") });
    let v = cl.nodes[0].ok("POST", "ExecuteMDX?$expand=Cells($select=Value)", mdx);
    v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect()
}

/// By every request, on its own and in a change set, at every node: a value in
/// the list is taken, one that is not is refused, an empty one is taken, and any
/// where the cell has no list; once the node whose cells the lists go by does not
/// answer, all but an empty one are refused with 503, and nothing is written.
/// (Outside a change set the node read its own copy of those cells, where there
/// are none, and took any value.)
#[test]
fn a_value_is_held_to_a_list_that_goes_by_another_nodes_cells() {
    let mut cl = Cluster::start(1);
    quay(&cl);
    let both = [Sent::Apart, Sent::Together];
    let mut wrong = Vec::new();
    for node in &cl.nodes {
        for how in both {
            for (cube, d, value, taken) in [
                ("Long", "d2", json!(6), false),
                ("Long", "d2", json!(5), true),
                ("Long", "d2", json!("+1"), false),
                ("Long", "d2", json!(0), true),
                ("Long", "d1", json!(6), true),
                ("Quill", "d2", json!(6), false),
                ("Quill", "d2", json!(7), true),
                ("Quill", "d2", json!(0), true),
            ] {
                for way in ways(cube, d, &value) {
                    let (status, v) = sends(node, cube, d, &way, how);
                    let code = v["error"]["code"].as_str().unwrap_or_default();
                    // ("+1" of the cell as it is: 1 where it was empty, a number too.)
                    let right = if taken { status < 300 } else { status == 400 && way.4.contains(&code) };
                    if !right {
                        wrong.push(format!("{how:?} {cube} {d} {value}, {} at {}: {status} {v}", way.0, node.id));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let gone = cl.leader("Far");
    assert_ne!(gone, cl.leader("Long"));
    cl.lose(gone);
    let before = ["Long", "Quill"].map(|c| held(&cl, c));
    // (Each takes its time: one of the two nodes in each way.)
    for (node, how) in cl.nodes.iter().zip(both) {
        // (At once: each waits for the node that is gone for its time.)
        std::thread::scope(|s| {
            let asked: Vec<_> = [("Long", 5), ("Long", 6), ("Quill", 7)]
                .into_iter()
                .flat_map(|(cube, value)| ways(cube, "d3", &json!(value)).into_iter().map(move |w| (cube, value, w)))
                .map(|(cube, value, way)| {
                    s.spawn(move || {
                        let (status, v) = sends(node, cube, "d3", &way, how);
                        (status != 503)
                            .then(|| format!("{how:?} {cube} {value}, {} at {}: {status} {v}", way.0, node.id))
                    })
                })
                .collect();
            wrong.extend(asked.into_iter().filter_map(|a| a.join().unwrap()));
        });
        for way in ways("Long", "d3", &json!(0)) {
            let (status, v) = sends(node, "Long", "d3", &way, how);
            if status >= 300 {
                wrong.push(format!("{how:?} an empty value, {} at {}: {status} {v}", way.0, node.id));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(["Long", "Quill"].map(|c| held(&cl, c)), before);
}

/// Where the node that has the cells a list goes by answers with an error of
/// its own (a rule there names a cube that is not there), every value but an
/// empty one is refused by every request, and nothing is written. (Any value
/// was taken: that node had answered.)
#[test]
fn a_value_whose_list_fails_at_another_node_is_refused() {
    let cl = Cluster::start(1);
    quay(&cl);
    let fails = "['d3'] = N: DB('No' | 'where', !D, !M);";
    cl.nodes[0].ok("PATCH", "Cubes('Far')", json!({ "Rules": fails }));
    cl.settle();
    let before = held(&cl, "Long");
    let mut wrong = Vec::new();
    for node in &cl.nodes {
        for how in [Sent::Apart, Sent::Together] {
            for (d, value, right) in [("d3", 6, 400), ("d3", 5, 400), ("d3", 0, 204), ("d2", 0, 204)] {
                for way in ways("Long", d, &json!(value)) {
                    let (status, v) = sends(node, "Long", d, &way, how);
                    let why = v["error"]["message"].as_str().unwrap_or_default();
                    let ok =
                        if right < 300 { status < 300 } else { status == right && why.contains("cannot be checked") };
                    if !ok {
                        wrong.push(format!("{how:?} {d} {value}, {} at {}: {status} {v}", way.0, node.id));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(held(&cl, "Long"), before);
}

/// The lists of many cells written at once are asked for together, by the
/// cube's updates and by a cellset's.
#[test]
fn the_lists_of_many_values_are_asked_for_together() {
    let cl = Cluster::start(1);
    quay(&cl);
    let has = cl.leader("Far");
    for n in (0..3).filter(|n| *n != has) {
        let node = &cl.nodes[n];
        let mdx = json!({ "MDX": format!("SELECT {{[D].[D].Members}} ON 0 FROM [Long] WHERE ({V})") });
        let v = node.ok("POST", "ExecuteMDX?$expand=Cells($select=Ordinal)", mdx);
        let cellset = format!("Cellsets('{}')/{SCHEMA_ALIAS}.UpdateCells", v["ID"].as_str().unwrap());
        let cells = |last: i64| -> [(String, Value); 2] {
            let value = |i: usize| if i + 1 == MANY { last } else { 5 };
            let named = (0..MANY).map(|i| json!({ "Tuple": [format!("d{i}"), "v"], "Value": value(i) }));
            let placed = (0..MANY).map(|i| json!({ "Ordinal": i, "Value": value(i) }));
            [
                (format!("Cubes('Long')/{SCHEMA_ALIAS}.UpdateCells"), json!({ "Updates": named.collect::<Vec<_>>() })),
                (cellset.clone(), json!({ "Updates": placed.collect::<Vec<_>>() })),
            ]
        };
        for (last, taken) in [(7, true), (6, false)] {
            for (path, body) in cells(last) {
                let before = cl.db(n).remote_read_requests();
                let (status, v) = node.call(ADMIN, "POST", &path, &body);
                let trips = cl.db(n).remote_read_requests() - before;
                assert_eq!((status < 300, status >= 500), (taken, false), "{path} at {}: {status} {v}", node.id);
                assert!((1..=8).contains(&trips), "{path} at {}: {trips} round trips", node.id);
            }
        }
    }
}
