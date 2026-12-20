//! What a kept cellset shows as the model changes after its query: its
//! members and values are the query's; whether a rule gives a cell and
//! its picklist are worked out once, by the first reader that needs
//! them; holds as they are at each read; writes checked as the model is
//! at the write.

use super::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::type_namespace;
use serde_json::{json, Value};

fn flagged(cells: &[Value], prop: &str) -> Vec<u64> {
    cells.iter().filter(|c| c[prop] == json!(true)).map(|c| c["Ordinal"].as_u64().unwrap()).collect()
}

/// The members of the cellset's axes, by every route that shows them,
/// are those of the query, whatever happened to their dimension since:
/// names, attributes, parents and children, the hierarchies' elements.
#[test]
fn members_are_the_querys() {
    type Change = fn(&Server);
    let changes: Vec<(&str, Change)> = vec![
        ("an attribute changed", |s| s.put("}ElementAttributes_R", &["r1", "Label"], json!("new"))),
        ("r2 deleted", |s| s.delete("Dimensions('R')/Hierarchies('R')/Elements('r2')")),
        ("R made again, other elements", |s| {
            s.delete("Cubes('C')");
            s.delete("Dimensions('R')");
            s.dim("R", "z0 z1 z2 z3 z4 z5 z6 z7", "z0>z7");
            s.ok(
                "POST",
                "Dimensions('R')/Hierarchies('R')/ElementAttributes",
                json!({ "Name": "Label", "Type": "String" }),
            );
            s.put("}ElementAttributes_R", &["z1", "Label"], json!("Z1"));
        }),
        ("R made again, one element", |s| {
            s.delete("Cubes('C')");
            s.delete("Dimensions('R')");
            s.dim("R", "z0", "");
        }),
    ];
    for (name, change) in changes {
        let s = Server::open();
        model(&s);
        s.ok(
            "POST",
            "Dimensions('R')/Hierarchies('R')/ElementAttributes",
            json!({ "Name": "Label", "Type": "String" }),
        );
        for k in 1..=5 {
            s.put("}ElementAttributes_R", &[&format!("r{k}"), "Label"], json!(format!("L{k}")));
        }
        let id = s.cellset(QUERY);
        let paths = [
            format!("Cellsets('{id}')/Axes(1)/Tuples?$expand=Members($select=Name,UniqueName,Attributes/Label,Type,Weight)"),
            format!("Cellsets('{id}')/Axes(1)/Tuples?$expand=Members($select=Name;$expand=Parent($select=Name),Children($select=Name),Element($select=Name,Attributes))"),
            format!("Cellsets('{id}')/Axes(1)?$expand=Hierarchies($select=Name;$expand=Elements($select=Name),DefaultMember($select=Name))"),
            format!("Cellsets('{id}')?$expand=Cells($select=Value;$expand=Members($select=Name,Attributes/Label))"),
        ];
        let before: Vec<Value> = paths.iter().map(|p| bare(&s.get(p))).collect();
        // (By hand: r1's label, its parent.)
        assert_eq!(before[0]["value"][1]["Members"][0]["Attributes"]["Label"], json!("L1"));
        assert_eq!(before[1]["value"][1]["Members"][0]["Parent"]["Name"], json!("Tot"));
        change(&s);
        for (path, before) in paths.iter().zip(&before) {
            assert_eq!(&bare(&s.get(path)), before, "{name}: {path}");
        }
    }
}

/// Whether a rule gives each cell is worked out once, by its first
/// reader, with the rules as they are then; later rules leave it.
#[test]
fn rules_are_worked_out_once() {
    let s = Server::open();
    model(&s);
    let id = s.cellset(QUERY);
    s.rules("C", "['v'] = N: 5;");
    let first = s.cells(&id, "Ordinal,RuleDerived");
    assert_eq!(flagged(&first, "RuleDerived"), [3, 6, 9, 12, 15]);
    s.rules("C", "['w'] = N: 1;");
    assert_eq!(flagged(&s.cells(&id, "Ordinal,RuleDerived"), "RuleDerived"), [3, 6, 9, 12, 15]);
    // A new cellset has the rules now.
    let (_, cells) = s.query(QUERY, "Ordinal,RuleDerived");
    assert_eq!(flagged(&cells, "RuleDerived"), [4, 7, 10, 13, 16]);
}

/// The picklists are worked out apart from the rules: a reader of the
/// rules alone leaves them to a later reader, who sees the lists as they
/// are then.
#[test]
fn picklists_are_worked_out_by_their_own_first_reader() {
    let s = Server::open();
    model(&s);
    let id = s.cellset(QUERY);
    assert_eq!(flagged(&s.cells(&id, "Ordinal,RuleDerived"), "RuleDerived"), [4, 7, 10, 13, 16]);
    s.picklist("M", "v", "static:Lo:Hi");
    let cells = s.cells(&id, "Ordinal,HasPicklist,PicklistValues");
    assert_eq!(flagged(&cells, "HasPicklist"), [2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17]);
    assert_eq!(cells[3]["PicklistValues"], json!(["Lo", "Hi"]));
    assert_eq!(cells[5]["PicklistValues"], json!(["Yes", "No"]));
    // Once worked out, they stay.
    s.picklist("M", "v", "static:Other");
    assert_eq!(s.cells(&id, "Ordinal,PicklistValues")[3]["PicklistValues"], json!(["Lo", "Hi"]));
}

/// A picklist of a dimension's elements: worked out later, the elements
/// the dimension has then; shown by the query, those it had.
#[test]
fn a_picklist_of_a_dimension_that_changed() {
    let s = Server::open();
    model(&s);
    s.dim("K", "k1 k2", "");
    s.picklist("M", "p", "dimension:K");
    let lazy = s.cellset(QUERY);
    let (eager, first) = s.query(QUERY, "Ordinal,PicklistValues");
    assert_eq!(first[5]["PicklistValues"], json!(["k1", "k2"]));
    s.ok("POST", "Dimensions('K')/Hierarchies('K')/Elements", json!({ "Name": "k3", "Type": "Numeric" }));
    s.delete("Dimensions('K')/Hierarchies('K')/Elements('k1')");
    assert_eq!(s.cells(&lazy, "Ordinal,PicklistValues")[5]["PicklistValues"], json!(["k2", "k3"]));
    assert_eq!(s.cells(&eager, "Ordinal,PicklistValues")[5]["PicklistValues"], json!(["k1", "k2"]));
}

/// A text written through a cellset is checked against the cell's
/// picklist as it is at the write, whatever the cellset shows.
#[test]
fn a_text_written_through_a_cellset_meets_the_picklist_now() {
    let s = Server::open();
    model(&s);
    let (id, first) = s.query(QUERY, "Ordinal,PicklistValues");
    assert_eq!(first[5]["PicklistValues"], json!(["Yes", "No"]));
    s.picklist("M", "p", "static:Hi:Lo");
    let write = |v: &str| s.call("PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 5, "Value": v }]));
    let (st, v) = write("Yes");
    assert_eq!((st, v["error"]["code"].as_str()), (400, Some("243")), "{v}");
    let (st, v) = write("Hi");
    assert_eq!(st, 204, "{v}");
    let v = s.ok(
        "POST",
        "ExecuteMDX?$expand=Cells($select=Value)",
        json!({ "MDX":
        "SELECT {[M].[M].[p]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]" }),
    );
    assert_eq!(v["Cells"][0]["Value"], json!("Hi"));
}

/// A cellset made by a view's Execute is one like any other: its cube
/// made again with its dimensions swapped, it reads with no rule and no
/// picklist at the cells the cube no longer has, and takes no write.
#[test]
fn a_cellset_of_a_view_after_its_cube_changed() {
    let s = Server::open();
    model(&s);
    s.ok(
        "POST",
        "Cubes('C')/Views",
        json!({ "@odata.type": concat!(type_namespace!(), ".MDXView"), "Name": "V",
        "MDX": QUERY }),
    );
    let v = s.ok("POST", &format!("Cubes('C')/Views('V')/{SCHEMA_ALIAS}.Execute?$select=ID"), Value::Null);
    let id = v["ID"].as_str().unwrap().to_string();
    s.delete("Cubes('C')");
    s.cube("C", &["M", "R"]);
    s.rules("C", "[] = N: 1;");
    let cells = s.cells(&id, PROPS);
    assert_eq!(cells.len(), 18);
    assert!(flagged(&cells, "RuleDerived").is_empty() && flagged(&cells, "HasPicklist").is_empty(), "{cells:?}");
    assert_eq!(cells[3]["Value"], json!(1));
    let (st, v) = s.call("PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 3, "Value": 9 }]));
    assert_eq!(st, 400, "{v}");
}

/// A calculated member's cells stay a calculation's (no writes, no hold),
/// whatever happened to the cube.
#[test]
fn calculated_members_after_the_cube_changed() {
    let mdx = "WITH MEMBER [M].[M].[x] AS [M].[M].[v] * 2 \
        SELECT {[M].[M].[v], [M].[M].[x]} ON 0, {[R].[R].[r1], [R].[R].[r2]} ON 1 FROM [C]";
    for swapped in [false, true] {
        let s = Server::open();
        model(&s);
        let id = s.cellset(mdx);
        s.delete("Cubes('C')");
        s.cube("C", if swapped { &["M", "R"] } else { &["R", "M"] });
        s.rules("C", "[] = N: 7;");
        let cells = s.cells(&id, "Ordinal,Value,Updateable,RuleDerived");
        let values: Vec<Value> = column(&cells, "Value");
        assert_eq!(values, [json!(1), json!(2), json!(2), json!(4)], "{swapped}");
        let updateable: Vec<u64> = cells.iter().map(|c| c["Updateable"].as_u64().unwrap()).collect();
        let leaf = if swapped { PLAIN } else { RULE };
        assert_eq!(updateable, [leaf, 0x1000_0004, leaf, 0x1000_0004], "{swapped}");
        let (st, v) = s.call("PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 1, "Value": 9 }]));
        assert_eq!(st, 400, "{swapped}: {v}");
    }
}

/// A hold on a cell whose element is deleted since: the cellset reads,
/// and shows no hold at the cell its cube no longer has.
#[test]
fn a_held_cell_whose_element_is_deleted() {
    let s = Server::open();
    model(&s);
    let id = s.cellset(QUERY);
    let (st, v) = s.call(
        "PATCH",
        &format!("Cellsets('{id}')/Cells"),
        json!([{ "Ordinal": 6, "Value": "H" }, { "Ordinal": 9, "Value": "H" }]),
    );
    assert_eq!(st, 204, "{v}");
    let held = |s: &Server| -> Vec<u64> {
        s.cells(&id, "Ordinal,Updateable")
            .iter()
            .filter(|c| c["Updateable"].as_u64().unwrap() & 0xF00 == 0x200)
            .map(|c| c["Ordinal"].as_u64().unwrap())
            .collect()
    };
    assert_eq!(held(&s), [6, 9]);
    s.delete("Dimensions('R')/Hierarchies('R')/Elements('r2')");
    assert_eq!(held(&s), [9]);
    // Released through the cellset (r3 still there).
    let (st, v) = s.call("PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 9, "Value": "RH" }]));
    assert_eq!(st, 204, "{v}");
    assert_eq!(held(&s), Vec::<u64>::new());
}

/// A cellset read in sandbox S keeps what it read (its values, the cells
/// S changed) after S is written again or deleted; a write through it
/// naming S, once S is deleted, is refused and writes nothing.
#[test]
fn a_cellset_read_in_a_sandbox_that_changed() {
    for deleted in [false, true] {
        let s = Server::open();
        model(&s);
        s.ok("POST", "Sandboxes", json!({ "Name": "S" }));
        let put = |v: i64| {
            s.ok(
                "POST",
                &format!("Cubes('C')/{SCHEMA_ALIAS}.Update?!sandbox=S"),
                json!({ "Cells": [{ "Tuple": ["r1", "v"] }], "Value": v }),
            )
        };
        put(50);
        let v = s.ok("POST", "ExecuteMDX?!sandbox=S&$select=ID", json!({ "MDX": QUERY }));
        let id = v["ID"].as_str().unwrap().to_string();
        let read = |s: &Server| s.cells(&id, "Ordinal,Value,Updateable");
        let before = read(&s);
        assert_eq!((before[3]["Value"].clone(), before[3]["Updateable"].as_u64()), (json!(50), Some(0x112)));
        assert_eq!(before[0]["Value"], json!(64), "Tot of v in S");
        match deleted {
            false => {
                put(60);
            }
            true => s.delete("Sandboxes('S')"),
        }
        assert_eq!(read(&s), before, "deleted {deleted}");
        if deleted {
            let (st, v) =
                s.call("PATCH", &format!("Cellsets('{id}')/Cells?!sandbox=S"), json!([{ "Ordinal": 3, "Value": 7 }]));
            assert!((400..500).contains(&st), "{st} {v}");
            let v = s.ok(
                "POST",
                "ExecuteMDX?$expand=Cells($select=Value)",
                json!({ "MDX":
                "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]" }),
            );
            assert_eq!(v["Cells"][0]["Value"], json!(1), "the base data");
        }
    }
}

/// Counting, paging and deleting a cellset whose cube is gone: the
/// cellset's own cells, then gone for good.
#[test]
fn a_cellset_whose_cube_is_gone_is_counted_paged_and_deleted() {
    let s = Server::open();
    model(&s);
    let id = s.cellset(QUERY);
    s.delete("Cubes('C')");
    s.delete("Dimensions('R')");
    let (st, v) = s.call("GET", &format!("Cellsets('{id}')/Cells/$count"), Value::Null);
    assert_eq!((st, v), (200, json!(18)));
    let page = s.get(&format!("Cellsets('{id}')/Cells?$top=2&$skip=16&$select=Ordinal,Value"));
    assert_eq!(bare(&page["value"]), json!([{ "Ordinal": 16, "Value": 50 }, { "Ordinal": 17, "Value": "" }]));
    let page = s.get(&format!("Cellsets('{id}')/Cells?$skip=18&$select=Ordinal"));
    assert_eq!(page["value"], json!([]));
    let (st, v) = s.call("GET", &format!("Cellsets('{id}')/Cells(18)"), Value::Null);
    assert_eq!(st, 404, "{v}");
    let (st, _) = s.call("DELETE", &format!("Cellsets('{id}')"), Value::Null);
    assert_eq!(st, 204);
    let (st, _) = s.call("GET", &format!("Cellsets('{id}')/Cells"), Value::Null);
    assert_eq!(st, 404);
}

/// Two cellsets, one made before the cube was made again and one after:
/// each reads as its own query had the cube, side by side, and each
/// writes to the cube now only where it still has the cell.
#[test]
fn cellsets_made_before_and_after_the_cube_was_made_again() {
    let s = Server::open();
    model(&s);
    let old = s.cellset(QUERY);
    s.delete("Cubes('C')");
    s.delete("Dimensions('R')");
    s.dim("R", "r9 r5 r4 r3 r2 r1 Tot:C", "Tot>r1 Tot>r2");
    s.cube("C", &["R", "M"]);
    s.rules("C", "['r1', 'v'] = N: 3;");
    let new = s.cellset(QUERY);
    let old_cells = s.cells(&old, PROPS);
    let new_cells = s.cells(&new, PROPS);
    assert!(flagged(&old_cells, "RuleDerived").is_empty());
    assert_eq!(flagged(&new_cells, "RuleDerived"), [3]);
    assert_eq!(old_cells[3]["Value"], json!(1));
    assert_eq!(new_cells[3]["Value"], json!(3));
    assert_eq!(new_cells[0]["Value"], json!(3), "Tot = r1 + r2");
    let (st, _) = s.call("PATCH", &format!("Cellsets('{old}')/Cells"), json!([{ "Ordinal": 6, "Value": 9 }]));
    assert_eq!(st, 400);
    let (st, v) = s.call("PATCH", &format!("Cellsets('{new}')/Cells"), json!([{ "Ordinal": 6, "Value": 9 }]));
    assert_eq!(st, 204, "{v}");
    let (_, cells) = s.query(QUERY, "Value");
    assert_eq!((cells[0]["Value"].clone(), cells[6]["Value"].clone()), (json!(12), json!(9)));
}
