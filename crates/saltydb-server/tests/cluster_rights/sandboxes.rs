//! Sandboxes on a cluster: values spread in one, what is told of its cells
//! (traces, drills, `Updateable`), and rules whose conditions read cells of
//! other nodes, at every node as a single server has them.

use super::*;

const V: &str = "[M].[M].[v]";

/// Values spread in a sandbox go by its cells at every node, by every method,
/// over a total of the cube and over a cellset's cells, with cells held and
/// without. Where the node had no copy of the cube they went by the leaves of
/// the base: P160 over 11, 2 and 3 (the first of the sandbox's) made 26.7, 53.3
/// and 80, not 110, 20 and 30.
#[test]
fn values_spread_in_a_sandbox_are_a_single_servers() {
    for replicas in [1, 2] {
        spread_as_a_single_server(replicas);
    }
}

/// A total whose leaves rules work out of cubes of other nodes is spread, outside
/// a sandbox and a change set too, by what those cubes hold: at the node that has
/// the cube they were read from its copies, where there are none.
#[test]
fn values_spread_beside_cells_of_rules_are_a_single_servers() {
    let cl = Cluster::start(1);
    let single = Cluster::beside(&IDS[..1], 1);
    let mut by_rules = 0;
    for c in [&cl, &single] {
        harbor(c);
        // (The cell takes any value.)
        c.put(0, "}Picklist_Quay", &["r2", "v", "Value"], json!(""));
    }
    for value in ["P160", "S30", "P%50", "P%+10", "RP32", "SL1:9"] {
        let run = |c: &Cluster, n: usize| {
            c.put(0, "Quay", &["r2", "v"], json!(6));
            let cell = json!({ "Tuple": ["Tot", "v"], "Value": value });
            let path = format!("Cubes('Quay')/{SCHEMA_ALIAS}.UpdateCells");
            let told = c.nodes[n].call(ADMIN, "POST", &path, &json!({ "Updates": [cell] })).0;
            (told, until("the cells", || c.nodes[n].rows(ADMIN, "Quay")))
        };
        let want = run(&single, 0);
        by_rules += usize::from(want.1[0] != Some(Some(19)));
        for n in 0..3 {
            assert_eq!(run(&cl, n), want, "{value} at {}", IDS[n]);
        }
    }
    assert!(by_rules >= 5, "{by_rules}");
}

/// What a change set has discarded of a sandbox, or deleted with it, it reads as
/// the base has it at every node, also once it has written another cube in the
/// sandbox: a node without a copy of the cube asked for it through the sandbox
/// as it was before the change set, and showed (and spread by) what had been
/// discarded, with no error.
#[test]
fn what_a_change_set_discards_of_a_sandbox_it_does_not_read_again() {
    let within = |path: &str| format!("{path}{}!sandbox=Plan", if path.contains('?') { "&" } else { "?" });
    let post = |path: &str, body: Value| ("POST".to_string(), path.to_string(), body);
    let discard = vec![post(&format!("Sandboxes('Plan')/{SCHEMA_ALIAS}.DiscardChanges"), json!({}))];
    let anew = vec![
        ("DELETE".to_string(), "Sandboxes('Plan')".to_string(), Value::Null),
        post("Sandboxes", json!({ "Name": "Plan" })),
    ];
    let spread = json!({ "Updates": [{ "Tuple": ["Tot", "v"], "Value": "P160" }] });
    let leaves = "[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]";
    let shown = |cube: &str, total: &str| {
        let mdx = format!("SELECT {{{total}{leaves}}} ON 0 FROM [{cube}] WHERE ({V})");
        post("ExecuteMDX?$expand=Cells($select=Value,RuleDerived)", json!({ "MDX": mdx }))
    };
    for replicas in [1, 2] {
        let cl = Cluster::start(replicas);
        let single = Cluster::beside(&IDS[..1], 1);
        for c in [&cl, &single] {
            harbor(c);
            c.make("Sandboxes", json!({ "Name": "Plan" }));
        }
        let (mut wrong, mut right, mut refused) = (Vec::new(), 0, 0);
        for gone in [&discard, &anew] {
            for write in [update("Gate", &[("r3", "v", 6)]), update("Pier", &[("r2", "v", 9)])] {
                let spread = post(&format!("Cubes('Pier')/{SCHEMA_ALIAS}.UpdateCells"), spread.clone());
                for (name, reads) in [
                    ("cells", vec![shown("Pier", "[R].[R].[Tot], ")]),
                    ("cells rules give", vec![shown("Quay", "[R].[R].[Tot], ")]),
                    ("values spread", vec![spread, shown("Pier", "")]),
                ] {
                    let run = |c: &Cluster, n: usize| {
                        c.nodes[0].call(ADMIN, "DELETE", "Sandboxes('Plan')", &Value::Null);
                        c.make("Sandboxes", json!({ "Name": "Plan" }));
                        for (_, path, body) in
                            [update("Pier", &[("r1", "v", 40), ("r3", "v", 0)]), update("Gate", &[("r2", "v", 5)])]
                        {
                            c.nodes[0].ok("POST", &within(&path), body);
                        }
                        c.settle();
                        let all = [gone.clone(), vec![write.clone()], reads.clone()].concat();
                        sent(&c.nodes[n], Sent::Together, ADMIN, "Plan", &all).split_off(gone.len() + 1)
                    };
                    let want = run(&single, 0);
                    assert!(want.iter().all(|(s, _)| *s < 300), "{name}: {}", brief(&want));
                    for n in 0..3 {
                        let got = run(&cl, n);
                        // (Refused: what it reads the change set has changed, and
                        // the node has no copy of it.)
                        if got == want {
                            right += 1;
                        } else if got
                            .iter()
                            .any(|(s, v)| *s == 503 && v.to_string().contains("(saltydb.ClusterStatus says which)"))
                            && (write.1.contains("Pier") || name == "cells rules give")
                            && (0..3).any(|s| !cl.db(n).holds_shard(s))
                        {
                            refused += 1;
                        } else {
                            let what = format!("{replicas}, {} {}, {name} at {}", gone.len(), write.1, IDS[n]);
                            wrong.push(format!("{what}: {}, not {}", brief(&got), brief(&want)));
                        }
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        // (Of Pier nothing is refused after a write of another cube.)
        assert!(right >= refused, "{right} right, {refused} refused");
    }
}

fn spread_as_a_single_server(replicas: u32) {
    let cl = Cluster::start(replicas);
    let single = Cluster::beside(&IDS[..1], 1);
    let within = |path: &str| format!("{path}{}!sandbox=Plan", if path.contains('?') { "&" } else { "?" });
    for c in [&cl, &single] {
        harbor(c);
        c.make("Sandboxes", json!({ "Name": "Plan" }));
        c.settle();
    }
    let at = |cube: &str, row: &str, value: &str| {
        let cell = json!({ "Tuple": [row, "v"], "Value": value });
        ("POST".to_string(), format!("Cubes('{cube}')/{SCHEMA_ALIAS}.UpdateCells"), json!({ "Updates": [cell] }))
    };
    let by = |cube: &str, value: &str| {
        let cell = |row: &str| {
            json!([
                format!("Dimensions('R')/Hierarchies('R')/Elements('{row}')"),
                "Dimensions('M')/Hierarchies('M')/Elements('v')"
            ])
        };
        // (By the leaves of Gate, which the sandbox has changed too.)
        let one = json!({ "Tuple@odata.bind": cell("Tot"), "Value": value,
            "ReferenceCube@odata.bind": "Cubes('Gate')", "ReferenceCell@odata.bind": cell("Tot") });
        ("POST".to_string(), format!("Cubes('{cube}')/{SCHEMA_ALIAS}.UpdateCells"), json!({ "Updates": [one] }))
    };
    let query = |cube: &str| {
        let mdx = format!(
            "SELECT {{{V}}} ON 0, {{[R].[R].[Tot], [R].[R].[r1], [R].[R].[r2], [R].[R].[r3]}} ON 1 FROM [{cube}]"
        );
        ("POST".to_string(), "ExecuteMDX?$select=ID".to_string(), json!({ "MDX": mdx }))
    };
    let through = |ordinal: usize, value: &str| {
        let updates = json!({ "Updates": [{ "Ordinal": ordinal, "Value": value }] });
        ("POST".to_string(), format!("$q/{SCHEMA_ALIAS}.UpdateCells"), updates)
    };
    let mut cases = Vec::new();
    for value in [
        "P160", "P+16", "P~8", "S30", "S+30", "R30", "R~6", "P%50", "P%+10", "C", "LR4", "LR~1", "LS12", "LS+6",
        "RP32", "RP+16", "12", "SL1:9",
    ] {
        cases.push(vec![at("Pier", "Tot", value)]);
        cases.push(vec![query("Pier"), through(0, value)]);
        // (A cube the sandbox has changed nothing of.)
        cases.push(vec![at("Quay", "Tot", value)]);
    }
    for value in ["P160", "RP+16", "P%50"] {
        cases.push(vec![by("Pier", if value == "P%50" { "RP24" } else { value })]);
        cases.push(vec![at("Pier", "r2", "H"), at("Pier", "Tot", value)]);
        cases.push(vec![at("Pier", "Tot", "HC"), at("Pier", "r1", "20")]);
        cases.push(vec![at("Pier", "Tot", "H"), at("Pier", "r2", "RH"), at("Pier", "Tot", value)]);
    }
    for value in ["P|160", "S|30", "R|4", "P+|16", "SL|1:9", "GR|2:10", "C|", "P%|50"] {
        cases.push(vec![query("Pier"), through(1, value)]);
        cases.push(vec![query("Pier"), through(0, value)]);
    }
    let shown = "ExecuteMDX?$expand=Cells($select=Value)";
    let (mut wrong, mut changed) = (Vec::new(), 0);
    for case in &cases {
        for how in [Sent::Apart, Sent::Together] {
            let run = |c: &Cluster, n: usize| {
                let node = &c.nodes[n];
                c.nodes[0].ok("DELETE", "Sandboxes('Plan')", Value::Null);
                c.make("Sandboxes", json!({ "Name": "Plan" }));
                let (_, path, body) = update("Pier", &[("r1", "v", 11)]);
                c.nodes[0].ok("POST", &within(&path), body);
                let (_, path, body) = update("Gate", &[("r1", "v", 5)]);
                c.nodes[0].ok("POST", &within(&path), body);
                c.settle();
                let told = sent(node, how, ADMIN, "Plan", case);
                let cells = ["Pier", "Quay"].map(|cube| {
                    node.ok("POST", &within(shown), query(cube).2)["Cells"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|c| c["Value"].as_f64().map(|v| (v * 1e6).round() / 1e6))
                        .collect::<Vec<_>>()
                });
                let base = node.rows(ADMIN, "Pier").unwrap();
                for held in ["RH", "RC"] {
                    let (_, path, body) = at("Pier", "Tot", held);
                    c.nodes[0].call(ADMIN, "POST", &path, &body);
                }
                (told, cells, base)
            };
            let want = run(&single, 0);
            assert_eq!(want.2, [Some(Some(6)), Some(Some(1)), Some(Some(2)), Some(Some(3))], "the base is as it was");
            changed += usize::from(want.1[0] != [Some(16.0), Some(11.0), Some(2.0), Some(3.0)]);
            for n in 0..3 {
                let got = run(&cl, n);
                if got != want {
                    let what = format!("{how:?} {:?} at {}", case, IDS[n]);
                    wrong.push(format!("{what}: {} {:?}, not {} {:?}", brief(&got.0), got.1, brief(&want.0), want.1));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(changed > cases.len() / 2, "{changed}");
}

/// What is told of a cell read through a sandbox is a single server's at every
/// node: how it is worked out, its drills, whether a rule gives it and whether
/// it may be written, with the mark of a cell the sandbox changed (0x10), as of
/// the query also where the sandbox is written after it. At a node without a
/// copy of the cube every cell written in the sandbox to other than nothing
/// bore the mark, and one written there to nothing had none.
#[test]
fn what_is_told_of_cells_in_a_sandbox_is_a_single_servers() {
    for replicas in [1, 2] {
        let cl = Cluster::start(replicas);
        let single = Cluster::beside(&IDS[..1], 1);
        let rows = ["Tot", "r1", "r2", "r3"];
        let inside = |c: &Cluster, (_, path, body): (String, String, Value)| {
            c.nodes[0].ok("POST", &format!("{path}?!sandbox=Plan"), body);
        };
        for c in [&cl, &single] {
            harbor(c);
            c.make("Sandboxes", json!({ "Name": "Plan" }));
            // (r2 of Pier as the base has it, r3 of it to nothing; Gate gives r2
            // of Quay a rule that the base's Gate does not.)
            inside(c, update("Pier", &[("r1", "v", 40), ("r2", "v", 2), ("r3", "v", 0)]));
            inside(c, update("Gate", &[("r2", "v", 5), ("r3", "v", 0)]));
            c.settle();
        }
        let shown = "$select=Value,RuleDerived,Updateable,HasPicklist,PicklistValues,HasDrillthrough";
        let get = |path: String| ("GET".to_string(), path, Value::Null);
        let mut asks = Vec::new();
        for cube in ["Pier", "Gate", "Berth", "Quay"] {
            for row in rows {
                let trace = format!("Cubes('{cube}')/{SCHEMA_ALIAS}.TraceCellCalculation");
                asks.push(vec![("POST".to_string(), trace, json!({ "Tuple": [row, "v"] }))]);
            }
            let all = "{[R].[R].[Tot], [R].[R].[r1], [R].[R].[r2], [R].[R].[r3]}";
            let (_, _, body) = made(cube, all);
            asks.push(vec![("POST".into(), format!("ExecuteMDX?{CELLS}"), body)]);
            asks.push(vec![made(cube, all), get(format!("$q/Cells?{shown}"))]);
            // (Shown without them first: they are left to the second reader.)
            let (method, _, body) = made(cube, all);
            let values = "ExecuteMDX?$expand=Cells($select=Value)".to_string();
            asks.push(vec![(method, values, body), get(format!("$q/Cells?{shown}"))]);
            for i in 0..rows.len() {
                asks.push(vec![made(cube, all), get(format!("$q/Cells({i})/DrillthroughScripts"))]);
            }
        }
        let (mut wrong, mut marked) = (Vec::new(), 0);
        for ask in &asks {
            for how in [Sent::Apart, Sent::Together] {
                let want = sent(&single.nodes[0], how, ADMIN, "Plan", ask);
                let cells = want.last().unwrap().1["value"].as_array().cloned().unwrap_or_default();
                marked += cells.iter().filter(|c| c["Updateable"].as_u64().unwrap_or(0) & 0x10 != 0).count();
                for node in &cl.nodes {
                    let got = sent(node, how, ADMIN, "Plan", ask);
                    if got != want {
                        wrong.push(format!("{how:?} {ask:?} at {}: {}, not {}", node.id, brief(&got), brief(&want)));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        assert!(marked >= 8, "{marked} cells are marked");
        // The sandbox, written between the query and the first reader of the mark.
        let read = |c: &Cluster, n: usize| {
            inside(c, update("Pier", &[("r1", "v", 40), ("r3", "v", 0)]));
            c.settle();
            let (_, path, body) = made("Pier", "{[R].[R].Members}");
            let made = c.nodes[n].ok("POST", &format!("{path}&!sandbox=Plan"), body);
            inside(c, update("Pier", &[("r1", "v", 1), ("r3", "v", 8)]));
            c.settle();
            let id = made["ID"].as_str().unwrap();
            plain(&c.nodes[n].ok("GET", &format!("Cellsets('{id}')/Cells?$select=Updateable"), Value::Null))
        };
        let want = read(&single, 0);
        for n in 0..3 {
            assert_eq!(read(&cl, n), want, "at {}", IDS[n]);
        }
    }
}

/// A query worked out by the node that has its cube is refused where the
/// picklists of its cells go by a cube of a third node that does not answer: they
/// were left out, and the cells told as without any for as long as the cellset
/// was kept.
#[test]
fn a_query_whose_picklists_another_node_does_not_tell_is_refused() {
    let mut cl = Cluster::start(1);
    cl.cube("Mole", &["R", "M"]);
    cl.settle();
    let to = (cl.shard("Pier") + 1) % 3;
    if cl.shard("Mole") != to {
        cl.move_to("Mole", to);
    }
    cl.make(
        "Dimensions",
        json!({ "Name": "}Picklist", "Hierarchies": [{ "Name": "}Picklist", "Elements": [{ "Name": "Value", "Type": "String" }] }] }),
    );
    cl.cube("}Picklist_Mole", &["R", "M", "}Picklist"]);
    let lists = "[] = S: IF(DB('Pier', 'Tot', !M) > 5, 'static:Crate:Cask', '');";
    cl.nodes[0].ok("PATCH", "Cubes('%7DPicklist_Mole')", json!({ "Rules": lists }));
    cl.settle();
    let (gone, has) = (cl.leader("Pier"), cl.leader("Mole"));
    let asked = (0..3).find(|n| *n != gone && *n != has).unwrap();
    let origin = cl.nodes[asked].origin.clone();
    // (A grid of elements, one with a member made for the query, and one with
    // a member of the query and a cell read by itself.)
    let grids = ["{[R].[R].[r1], [R].[R].[r2]}", "{[R].[R].[r1], [R].[R].[S]}"];
    let ask = |node: &Node, grid: &str| {
        let mdx =
            format!("WITH MEMBER [R].[R].[S] AS [R].[R].[r1] + 1 SELECT {grid} ON 0 FROM [Mole] WHERE ([M].[M].[v])");
        node.call(ADMIN, "POST", "ExecuteMDX?$expand=Cells($select=HasPicklist)", &json!({ "MDX": mdx }))
    };
    for grid in grids {
        let (status, v) = ask(&cl.nodes[asked], grid);
        assert_eq!((status, &v["Cells"][0]["HasPicklist"]), (201, &json!(true)), "{v}");
    }
    cl.lose(gone);
    let node = cl.nodes.iter().find(|n| n.origin == origin).unwrap();
    for grid in grids {
        let (status, v) = ask(node, grid);
        assert!(status >= 500, "{grid}: {status} {v}");
    }
    // One that shows only values rests on none of them: it is answered, and what
    // it left out is refused to who asks for it.
    let mdx = "SELECT {[R].[R].[r1], [R].[R].[r2]} ON 0 FROM [Mole] WHERE ([M].[M].[v])";
    let (status, v) =
        node.call(ADMIN, "POST", "ExecuteMDX?$expand=Cells($select=Value,Ordinal)", &json!({ "MDX": mdx }));
    assert_eq!((status, v["Cells"].as_array().map(Vec::len)), (201, Some(2)), "{v}");
    let lists = format!("Cellsets('{}')/Cells?$select=HasPicklist", v["ID"].as_str().unwrap());
    let (status, v) = node.call(ADMIN, "GET", &lists, &Value::Null);
    assert!(status >= 500, "{status} {v}");
}
