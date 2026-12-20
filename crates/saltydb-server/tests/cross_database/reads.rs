//! A cellset of another database's cube, read by every route, from a
//! database with no cube of that name, or one of the same name and other
//! data, rules, picklists or dimensions: always the other database's
//! answer, as that database gives it to its own callers, never a 500.

use super::kit::*;
use saltydb_server::compat::{SCHEMA_ALIAS, TYPE_NAMESPACE};
use serde_json::{json, Value};

fn own() -> String {
    format!("{QUERY}[C]")
}

fn foreign() -> String {
    format!("{QUERY}[b].[C]")
}

/// The values by hand: rows Total, r1, r2, r3; columns v, w (`v * 10`), p
/// (text, empty).
fn expected_values() -> Vec<Value> {
    let n = json!("");
    vec![
        json!(6),
        json!(60),
        n.clone(),
        json!(1),
        json!(10),
        n.clone(),
        json!(2),
        json!(20),
        n.clone(),
        json!(3),
        json!(30),
        n,
    ]
}

fn ordinals_where(cells: &[Value], p: &str) -> Vec<u64> {
    cells.iter().filter(|c| c[p] == json!(true)).map(|c| c["Ordinal"].as_u64().unwrap()).collect()
}

fn column(cells: &[Value], p: &str) -> Vec<Value> {
    cells.iter().map(|c| c[p].clone()).collect()
}

#[test]
fn the_first_response_is_the_other_databases() {
    let s = matrix(&CALLERS);
    let (_, want) = s.cells("b", &own(), PROPS);
    assert_eq!(column(&want, "Value"), expected_values());
    // (By hand: w is ruled on the leaves; p has the picklist.)
    assert!(ordinals_where(&want, "RuleDerived").ends_with(&[4, 7, 10]), "{want:?}");
    assert!(ordinals_where(&want, "HasPicklist").ends_with(&[5, 8, 11]), "{want:?}");
    for db in CALLERS {
        let (_, got) = s.cells(db, &foreign(), PROPS);
        assert_eq!(got, want, "{db}");
    }
}

#[test]
fn the_cells_read_again_are_the_other_databases() {
    let s = matrix(&CALLERS);
    let (_, want) = s.cells("b", &own(), PROPS);
    for db in CALLERS {
        let id = s.cellset(db, &foreign());
        for path in [
            format!("Cellsets('{id}')/Cells?$select={PROPS}"),
            format!("Cellsets('{id}')?$expand=Cells($select={PROPS})"),
        ] {
            let (status, v) = s.call(db, "GET", &path, Value::Null);
            assert_eq!(status, 200, "{db} {path}: {v}");
            let got = v.get("value").or_else(|| v.get("Cells")).unwrap().as_array().unwrap().clone();
            assert_eq!(got, want, "{db} {path}");
        }
    }
}

#[test]
fn a_cell_read_alone_is_the_other_databases() {
    let s = matrix(&CALLERS);
    let (_, want) = s.cells("b", &own(), PROPS);
    for db in CALLERS {
        let id = s.cellset(db, &foreign());
        for (i, w) in want.iter().enumerate() {
            let (status, v) = s.call(db, "GET", &format!("Cellsets('{id}')/Cells({i})?$select={PROPS}"), Value::Null);
            assert_eq!(status, 200, "{db} {i}: {v}");
            for p in PROPS.split(',') {
                assert_eq!(v[p], w[p], "{db} cell {i} {p}");
            }
        }
    }
}

/// A filter on each cell property picks the cells the other database's
/// cube gives it.
#[test]
fn a_filter_on_each_cell_property_is_the_other_databases() {
    let s = matrix(&CALLERS);
    let (_, all) = s.cells("b", &own(), PROPS);
    let filters = [
        "RuleDerived",
        "not RuleDerived",
        "HasPicklist",
        "Consolidated",
        "Value gt 5",
        "Value eq 2",
        "Value eq null",
        &format!("Updateable eq {}", all[4]["Updateable"]),
        &format!("Updateable eq {}", all[3]["Updateable"]),
    ];
    for f in filters {
        let id = s.cellset("b", &own());
        let (status, v) =
            s.call("b", "GET", &format!("Cellsets('{id}')/Cells?$select=Ordinal&$filter={f}"), Value::Null);
        assert_eq!(status, 200, "b {f}: {v}");
        let want = column(v["value"].as_array().unwrap(), "Ordinal");
        for db in CALLERS {
            let id = s.cellset(db, &foreign());
            let (status, v) =
                s.call(db, "GET", &format!("Cellsets('{id}')/Cells?$select=Ordinal&$filter={f}"), Value::Null);
            assert_eq!(status, 200, "{db} {f}: {v}");
            assert_eq!(column(v["value"].as_array().unwrap(), "Ordinal"), want, "{db} {f}");
        }
    }
    // By hand: the ruled cells and the values over five.
    let id = s.cellset("same", &foreign());
    let (_, v) = s.call(
        "same",
        "GET",
        &format!("Cellsets('{id}')/Cells?$select=Ordinal&$filter=RuleDerived and not Consolidated"),
        Value::Null,
    );
    assert_eq!(column(v["value"].as_array().unwrap(), "Ordinal"), [json!(4), json!(7), json!(10)]);
    let (_, v) =
        s.call("same", "GET", &format!("Cellsets('{id}')/Cells?$select=Ordinal&$filter=Value gt 5"), Value::Null);
    assert_eq!(column(v["value"].as_array().unwrap(), "Ordinal"), [json!(0), json!(1), json!(4), json!(7), json!(10)]);
}

#[test]
fn an_order_and_a_count_of_the_cells_are_the_other_databases() {
    let s = matrix(&CALLERS);
    for q in [
        "$orderby=Value desc&$select=Ordinal,Value",
        "$orderby=RuleDerived,Ordinal desc&$select=Ordinal",
        "$top=2&$skip=3&$select=Ordinal,Value",
        "$count=true&$top=1&$select=Ordinal&$filter=HasPicklist",
    ] {
        let id = s.cellset("b", &own());
        let want = s.ok("b", "GET", &format!("Cellsets('{id}')/Cells?{q}"), Value::Null);
        for db in CALLERS {
            let id = s.cellset(db, &foreign());
            let (status, mut got) = s.call(db, "GET", &format!("Cellsets('{id}')/Cells?{q}"), Value::Null);
            assert_eq!(status, 200, "{db} {q}: {got}");
            got["@odata.context"] = want["@odata.context"].clone();
            assert_eq!(got, want, "{db} {q}");
        }
    }
    for db in CALLERS {
        let id = s.cellset(db, &foreign());
        let (status, v) = s.call(db, "GET", &format!("Cellsets('{id}')/Cells/$count"), Value::Null);
        assert_eq!((status, v), (200, json!(12)), "{db}");
    }
}

#[test]
fn a_partition_of_the_cells_is_the_other_databases() {
    let s = matrix(&CALLERS);
    let (_, all) = s.cells("b", &own(), PROPS);
    for db in CALLERS {
        let id = s.cellset(db, &foreign());
        // The box between (Total, w) and (r3, p): columns w and p of every row.
        let path = format!("Cellsets('{id}')/{SCHEMA_ALIAS}.GetPartition(Begin=1,End=11)?$select={PROPS}");
        let (status, v) = s.call(db, "GET", &path, Value::Null);
        assert_eq!(status, 200, "{db}: {v}");
        let want: Vec<Value> = [1, 2, 4, 5, 7, 8, 10, 11].iter().map(|&i| all[i].clone()).collect();
        assert_eq!(v["value"].as_array().unwrap(), &want, "{db}");
    }
}

/// The members of the axes, their parents and children, and the members
/// of the cells: the other database's.
#[test]
fn the_members_of_the_cellset_are_the_other_databases() {
    let s = matrix(&CALLERS);
    let members = "Axes($expand=Tuples($expand=Members($select=Name,UniqueName,Type,Ordinal,Weight;\
                   $expand=Parent($select=Name),Children($select=Name),Element($select=Name,Type))))";
    let cells = "Cells($select=Ordinal;$expand=Members($select=UniqueName))";
    for expand in [members, cells] {
        let want = s.ok("b", "POST", &format!("ExecuteMDX?$select=ID&$expand={expand}"), json!({ "MDX": own() }));
        let strip = |mut v: Value| {
            v.as_object_mut().unwrap().retain(|k, _| k == "Axes" || k == "Cells");
            v
        };
        let want = strip(want);
        for db in CALLERS {
            let first =
                s.ok(db, "POST", &format!("ExecuteMDX?$select=ID&$expand={expand}"), json!({ "MDX": foreign() }));
            let id = first["ID"].as_str().unwrap().to_string();
            assert_eq!(strip(first), want, "{db} first {expand}");
            let again = s.ok(db, "GET", &format!("Cellsets('{id}')?$select=ID&$expand={expand}"), Value::Null);
            assert_eq!(strip(again), want, "{db} again {expand}");
        }
    }
    // By hand: Total's children, r1's parent.
    let v = s.ok("small", "POST", &format!("ExecuteMDX?$select=ID&$expand={members}"), json!({ "MDX": foreign() }));
    let rows = &v["Axes"][1]["Tuples"];
    let children: Vec<&str> =
        rows[0]["Members"][0]["Children"].as_array().unwrap().iter().map(|c| c["Name"].as_str().unwrap()).collect();
    assert_eq!(children, ["r1", "r2", "r3"]);
    assert_eq!(rows[1]["Members"][0]["Parent"]["Name"], "Total");
}

/// The hierarchies of the axes, and what they lead to, are the other
/// database's.
#[test]
fn the_hierarchies_of_the_cellset_are_the_other_databases() {
    let s = matrix(&CALLERS);
    let expand = "Axes($expand=Hierarchies($select=Name;$expand=Members($select=Name),Elements($select=Name),\
                  DefaultMember($select=Name),Levels($select=Number),Edges($select=ParentName,ComponentName),\
                  Dimension($select=Name)))";
    let path = format!("ExecuteMDX?$select=ID&$expand={expand}");
    let want = s.ok("b", "POST", &path, json!({ "MDX": own() }))["Axes"].clone();
    let names = |axes: &Value, h: usize| -> Vec<String> {
        axes[1]["Hierarchies"][h]["Members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["Name"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(names(&want, 0), ["Total", "r1", "r2", "r3"]);
    for db in CALLERS {
        let first = s.ok(db, "POST", &path, json!({ "MDX": foreign() }));
        let id = first["ID"].as_str().unwrap().to_string();
        assert_eq!(bare(&first["Axes"]), bare(&want), "{db} first");
        let again = s.ok(db, "GET", &format!("Cellsets('{id}')?$select=ID&$expand={expand}"), Value::Null);
        assert_eq!(bare(&again["Axes"]), bare(&want), "{db} again");
        // One axis, one hierarchy, by their keys.
        let (status, v) = s.call(
            db,
            "GET",
            &format!("Cellsets('{id}')/Axes(1)/Hierarchies?$select=Name&$expand=Members($select=Name)"),
            Value::Null,
        );
        assert_eq!(status, 200, "{db}: {v}");
        assert_eq!(
            bare(&v["value"]),
            bare(
                &want[1]["Hierarchies"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|h| json!({ "Name": h["Name"], "Members": h["Members"] }))
                    .collect::<Value>()
            ),
            "{db}"
        );
    }
}

/// What a cell of another database's cube has no answer for here (its
/// cube, its drill-through scripts) is empty, not an error.
#[test]
fn a_cellsets_cube_and_drills_of_another_database_are_no_error() {
    let s = matrix(&CALLERS);
    for db in CALLERS {
        let id = s.cellset(db, &foreign());
        for path in [
            format!("Cellsets('{id}')?$expand=Cube($select=Name)"),
            format!("Cellsets('{id}')/Cells(4)?$select=Ordinal,HasDrillthrough"),
            format!("Cellsets('{id}')/Cells(4)/DrillthroughScripts"),
            format!("Cellsets('{id}')/Cells?$select=HasDrillthrough&$filter=HasDrillthrough"),
        ] {
            let (status, v) = s.call(db, "GET", &path, Value::Null);
            assert!(status == 200 || status == 204, "{db} {path}: {status} {v}");
            // (The caller's cube of the same name is never shown for it.)
            assert_ne!(v["Cube"]["Name"], json!("C"), "{db} {path}: {v}");
        }
        let (status, v) = s.call(db, "GET", &format!("Cellsets('{id}')/Cells(4)?$select=HasDrillthrough"), Value::Null);
        assert_eq!((status, &v["HasDrillthrough"]), (200, &json!(false)), "{db}: {v}");
        let (status, _) = s.call(db, "DELETE", &format!("Cellsets('{id}')"), Value::Null);
        assert_eq!(status, 204, "{db}");
        let (status, _) = s.call(db, "GET", &format!("Cellsets('{id}')/Cells"), Value::Null);
        assert_eq!(status, 404, "{db}");
    }
}

/// A cellset of the other database's cube large enough to be streamed
/// (its cells written as they are sent, later, on another thread).
#[test]
fn a_streamed_cellset_is_the_other_databases() {
    let s = matrix(&CALLERS);
    let rows: Vec<String> = (0..400).map(|i| format!("g{i}")).collect();
    s.dim("b", "G", &rows.join(" "), "");
    s.cube("b", "Big", &["G", "M"]);
    s.rules("b", "Big", "['w'] = N: ['v'] + 1;");
    s.put("b", "Big", &[("G", "g7"), ("M", "v")], json!(4));
    let mdx = |from: &str| {
        format!("SELECT {{[M].[M].[v], [M].[M].[w], [M].[M].[p]}} ON 0, {{[G].[G].Members}} ON 1 FROM {from}")
    };
    let props = "Ordinal,Value,RuleDerived,HasPicklist,Updateable";
    let (_, want) = s.cells("b", &mdx("[Big]"), props);
    assert_eq!(want.len(), 1200);
    assert_eq!((&want[21]["Value"], &want[22]["Value"]), (&json!(4), &json!(5)));
    // The callers with a cube Big of their own, of other dimensions and rules.
    for db in ["same", "other"] {
        s.dim(db, "BigD", "z1 z2", "");
        s.cube(db, "Big", &["BigD", "M"].map(|d| if db == "other" && d == "M" { "L" } else { d }));
        s.rules(db, "Big", "[] = N: 2;");
    }
    for db in CALLERS {
        let (id, got) = s.cells(db, &mdx("[b].[Big]"), props);
        assert_eq!(got, want, "{db} first");
        let v = s.ok(db, "GET", &format!("Cellsets('{id}')/Cells?$select={props}"), Value::Null);
        assert_eq!(v["value"].as_array().unwrap(), &want, "{db} again");
        let v = s.ok(db, "GET", &format!("Cellsets('{id}')/Cells?$select=Ordinal&$filter=RuleDerived"), Value::Null);
        assert_eq!(v["value"].as_array().unwrap().len(), 400, "{db}");
    }
}

/// A view of a caller whose query is of another database's cube runs it
/// there.
#[test]
fn a_view_of_another_databases_cube_runs_there() {
    let s = matrix(&CALLERS);
    let (_, want) = s.cells("b", &own(), PROPS);
    for db in CALLERS {
        s.ok(
            db,
            "POST",
            "Cubes('Host')/Views",
            json!({ "@odata.type": format!("#{TYPE_NAMESPACE}.MDXView"), "Name": "There", "MDX": foreign() }),
        );
        let v = s.ok(
            db,
            "POST",
            &format!("Cubes('Host')/Views('There')/{SCHEMA_ALIAS}.Execute?$expand=Cells($select={PROPS})"),
            Value::Null,
        );
        assert_eq!(v["Cells"].as_array().unwrap(), &want, "{db}");
        let id = v["ID"].as_str().unwrap();
        let again = s.ok(db, "GET", &format!("Cellsets('{id}')/Cells?$select={PROPS}"), Value::Null);
        assert_eq!(again["value"].as_array().unwrap(), &want, "{db} again");
    }
}

/// Calculated members and named sets of a query of another database's
/// cube are worked out there.
#[test]
fn calculated_members_and_sets_of_another_database_are_worked_out_there() {
    let s = matrix(&CALLERS);
    let q = |from: &str| {
        format!(
            "WITH MEMBER [M].[M].[twice] AS [M].[M].[v] * 2 \
             MEMBER [M].[M].[share] AS [M].[M].[w] / ([M].[M].[w], [R].[R].[Total]) \
             SET [leaves] AS {{[R].[R].[Total].Children}} \
             SELECT {{[M].[M].[twice], [M].[M].[share]}} ON 0, \
             {{Filter([leaves], [M].[M].[v] > 1)}} ON 1 FROM {from}"
        )
    };
    let want = s.values("b", &q("[C]"));
    // By hand: r2, r3 (v over 1): 4, 20/60; 6, 30/60.
    assert_eq!(want, [json!(4), json!(20.0 / 60.0), json!(6), json!(0.5)]);
    for db in CALLERS {
        assert_eq!(s.values(db, &q("[b].[C]")), want, "{db}");
        let names = s.ok(
            db,
            "POST",
            "ExecuteMDX?$expand=Axes($expand=Tuples($expand=Members($select=Name)))",
            json!({ "MDX": q("[b].[C]") }),
        );
        let rows: Vec<&str> = names["Axes"][1]["Tuples"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["Members"][0]["Name"].as_str().unwrap())
            .collect();
        assert_eq!(rows, ["r2", "r3"], "{db}");
    }
}

/// `[b].[C].(tuple)` and the caller's own `[C].(tuple)` in one query read
/// each its own cube.
#[test]
fn a_cube_of_the_same_name_here_and_there_in_one_query() {
    let s = matrix(&CALLERS);
    let q = "WITH MEMBER [HM].[HM].[there] AS [b].[C].([R].[R].[r2], [M].[M].[w]) \
             MEMBER [HM].[HM].[here] AS [C].([R].[R].[r1], [M].[M].[v]) \
             MEMBER [HM].[HM].[there again] AS [b].[C].([R].[R].[r1], [M].[M].[v]) \
             SELECT {[HM].[HM].[there], [HM].[HM].[here], [HM].[HM].[there again]} ON 0 FROM [Host] WHERE ([H].[H].[h1])";
    let (status, v) = s.call("same", "POST", "ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": q }));
    assert_eq!(status, 201, "{v}");
    let values: Vec<&Value> = v["Cells"].as_array().unwrap().iter().map(|c| &c["Value"]).collect();
    assert_eq!(values, [&json!(20), &json!(100), &json!(1)]);
    // The caller's own C where it has those members (small: its rule's 5).
    let v = s.values("small", q);
    assert_eq!(v, [json!(20), json!(5), json!(1)]);
    // Where it has no C: an error; where its C has no such dimensions:
    // the member's error as its value; never b's value.
    let (status, v) = s.call("none", "POST", "ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": q }));
    assert!((400..500).contains(&status), "{status} {v}");
    let v = s.values("other", q);
    assert_eq!((&v[0], &v[2]), (&json!(20), &json!(1)));
    assert!(v[1].as_str().is_some_and(|e| e.contains("not found")), "{v:?}");
    // b's alone: every caller.
    let only = "WITH MEMBER [HM].[HM].[there] AS [b].[C].([R].[R].[r2], [M].[M].[w]) \
                SELECT {[HM].[HM].[there]} ON 0 FROM [Host] WHERE ([H].[H].[h1])";
    for db in CALLERS {
        assert_eq!(s.values(db, only), [json!(20)], "{db}");
    }
}

/// Inside a query of another database's cube, a cube named without its
/// database is that database's, and the caller's database is reached by
/// its name, as any other.
#[test]
fn cubes_named_inside_a_query_there_are_looked_up_there() {
    let s = matrix(&["same", "none"]);
    let q = "WITH MEMBER [M].[M].[there] AS [C].([M].[M].[v]) \
             MEMBER [M].[M].[home] AS [same].[C].([M].[M].[v]) \
             MEMBER [M].[M].[b again] AS [b].[C].([M].[M].[w]) \
             SELECT {[M].[M].[there], [M].[M].[home], [M].[M].[b again]} ON 0, \
             {[R].[R].[r1], [R].[R].[r3]} ON 1 FROM [b].[C]";
    for db in ["same", "none"] {
        let v = s.values(db, q);
        // r1: b's 1, same's 100, b's 10; r3: 3, 300, 30.
        assert_eq!(v, [json!(1), json!(100), json!(10), json!(3), json!(300), json!(30)], "{db}");
    }
}

/// The subsets of a hierarchy of a cellset there, public and private, a
/// dynamic one's elements worked out there: the other database's, not
/// those of the caller's dimension of the same name.
#[test]
fn the_subsets_of_a_hierarchy_there_are_its_own() {
    let s = matrix(&["same", "none"]);
    let h = "Dimensions('R')/Hierarchies('R')";
    let bind = |e: &[&str]| -> Vec<String> { e.iter().map(|e| format!("{h}/Elements('{e}')")).collect() };
    for (db, fixed, kept) in [("b", ["r3"], ["r2"]), ("same", ["r1"], ["Total"])] {
        s.ok(db, "POST", &format!("{h}/Subsets"), json!({ "Name": "Pick", "Elements@odata.bind": bind(&fixed) }));
        s.ok(db, "POST", &format!("{h}/PrivateSubsets"), json!({ "Name": "Mine", "Elements@odata.bind": bind(&kept) }));
        s.ok(
            db,
            "POST",
            &format!("{h}/Subsets"),
            json!({ "Name": "Over", "Expression": "{Filter({[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]}, [C].([M].[M].[v]) > 1)}" }),
        );
    }
    let expand = "Axes($expand=Hierarchies($select=Name;$expand=Subsets($select=Name;$expand=Elements($select=Name)),\
                  PrivateSubsets($select=Name;$expand=Elements($select=Name))))";
    let rows = |v: &Value| bare(&v["Axes"][1]["Hierarchies"][0]);
    let want = rows(&s.ok(
        "b",
        "POST",
        &format!("ExecuteMDX?$select=ID&$expand={expand}"),
        json!({ "MDX": format!("{QUERY}[C]") }),
    ));
    // By hand: Pick r3; Over r2, r3 (v over 1); Mine r2.
    assert_eq!(
        want,
        json!({ "Name": "R",
            "Subsets": [{ "Name": "Pick", "Elements": [{ "Name": "r3" }] }, { "Name": "Over", "Elements": [{ "Name": "r2" }, { "Name": "r3" }] }],
            "PrivateSubsets": [{ "Name": "Mine", "Elements": [{ "Name": "r2" }] }] })
    );
    for db in ["same", "none"] {
        let first = s.ok(db, "POST", &format!("ExecuteMDX?$select=ID&$expand={expand}"), json!({ "MDX": foreign() }));
        assert_eq!(rows(&first), want, "{db} first");
        let id = first["ID"].as_str().unwrap();
        let again = s.ok(db, "GET", &format!("Cellsets('{id}')?$select=ID&$expand={expand}"), Value::Null);
        assert_eq!(rows(&again), want, "{db} again");
    }
}

/// The caller's cellsets listed: those of other databases among them.
#[test]
fn the_cellsets_listed_include_those_there() {
    let s = matrix(&["same"]);
    let here = s.cellset("same", &format!("{QUERY}[C]"));
    let there = s.cellset("same", &foreign());
    let v = s.ok("same", "GET", "Cellsets", Value::Null);
    let mut ids: Vec<&str> = v["value"].as_array().unwrap().iter().map(|c| c["ID"].as_str().unwrap()).collect();
    ids.sort();
    let mut want = vec![here.as_str(), there.as_str()];
    want.sort();
    assert_eq!(ids, want);
    assert_eq!(s.call("same", "GET", "Cellsets/$count", Value::Null), (200, json!(2)));
    // b's own listing holds none of them.
    assert_eq!(s.call("b", "GET", "Cellsets/$count", Value::Null), (200, json!(0)));
    assert_eq!(s.call("b", "GET", &format!("Cellsets('{there}')"), Value::Null).0, 404);
}
