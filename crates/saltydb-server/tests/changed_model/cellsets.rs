//! A cellset made, its cube changed, the cellset read and written again.
//!
//! What the query worked out (the values; whatever a reader of the
//! response asked for) is the cellset's for good. What it left out
//! (whether a rule gives each cell, the cells' picklists) its first reader
//! works out, with the cube as it is then: the cube of the cellset's name,
//! where it still has the cell, each of the cell's elements there under
//! the name it had. A cell it no longer has (the cube made again with
//! other dimensions, or in another order, a dimension made again, an
//! element deleted) has no rule, no picklist, no hold and no drill, and
//! takes no write.

use super::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use serde_json::{json, Value};

/// The values of `QUERY` on `model`.
fn snapshot() -> Vec<Value> {
    let mut v = Vec::new();
    v.extend([json!(15), json!(150), json!("")]);
    for k in 1..=5 {
        v.extend([json!(k), json!(10 * k), json!("")]);
    }
    v
}

/// The ordinals of the v, w and p cells of r1..r5 (and p of Tot).
const V: [u64; 5] = [3, 6, 9, 12, 15];
const W: [u64; 5] = [4, 7, 10, 13, 16];
const P: [u64; 6] = [2, 5, 8, 11, 14, 17];

struct Case {
    name: &'static str,
    change: fn(&Server),
    /// The cells a rule gives, and those with a picklist, as a first
    /// reader after the change sees them.
    ruled: Vec<u64>,
    listed: Vec<u64>,
    /// What a write through the cellset of 9 at (r1, v) answers.
    write: u16,
}

fn without(all: &[u64], gone: &[u64]) -> Vec<u64> {
    all.iter().copied().filter(|o| !gone.contains(o)).collect()
}

fn cases() -> Vec<Case> {
    let case = |name, change: fn(&Server), ruled: &[u64], listed: &[u64], write| Case {
        name,
        change,
        ruled: ruled.to_vec(),
        listed: listed.to_vec(),
        write,
    };
    vec![
        case("nothing", |_| {}, &W, &P, 204),
        case("cube deleted", |s| s.delete("Cubes('C')"), &[], &[], 404),
        case(
            "cube made again, same dimensions, other rules",
            |s| {
                s.delete("Cubes('C')");
                s.cube("C", &["R", "M"]);
                s.rules("C", "['v'] = N: 5;");
            },
            &V,
            &P,
            400,
        ),
        case(
            "cube made again, same dimensions, no rules",
            |s| {
                s.delete("Cubes('C')");
                s.cube("C", &["R", "M"]);
            },
            &[],
            &P,
            204,
        ),
        case(
            "cube made again, dimensions swapped",
            |s| {
                s.delete("Cubes('C')");
                s.cube("C", &["M", "R"]);
                s.rules("C", "[] = N: 1;");
            },
            &[],
            &[],
            400,
        ),
        case(
            "cube made again, a third dimension",
            |s| {
                s.delete("Cubes('C')");
                s.dim("X", "x1 x2", "");
                s.cube("C", &["R", "M", "X"]);
                s.rules("C", "[] = N: 1;");
            },
            &[],
            &[],
            400,
        ),
        case(
            "cube made again, other dimensions",
            |s| {
                s.delete("Cubes('C')");
                s.dim("K", "k1 k2 k3 k4 k5 k6 k7 k8", "");
                s.dim("L", "l1 l2 l3", "");
                s.cube("C", &["K", "L"]);
                s.rules("C", "[] = N: 1;");
                s.picklist("L", "l1", "static:Z");
            },
            &[],
            &[],
            400,
        ),
        case(
            "R made again smaller",
            |s| {
                s.delete("Cubes('C')");
                s.delete("Dimensions('R')");
                s.dim("R", "r1", "");
                s.cube("C", &["R", "M"]);
                s.rules("C", "[] = N: 1;");
            },
            &[],
            &[],
            400,
        ),
        case(
            "R made again as large, other names",
            |s| {
                s.delete("Cubes('C')");
                s.delete("Dimensions('R')");
                s.dim("R", "q0 q1 q2 q3 q4 q5 q6", "");
                s.cube("C", &["R", "M"]);
                s.rules("C", "['q1'] = N: 1;");
            },
            &[],
            &[],
            400,
        ),
        case(
            "R made again, its elements in another order",
            |s| {
                s.delete("Cubes('C')");
                s.delete("Dimensions('R')");
                s.dim("R", "r5 r4 r3 r2 r1 Tot:C", "Tot>r1");
                s.cube("C", &["R", "M"]);
                s.rules("C", "['r5'] = N: 1;");
            },
            &[],
            &[],
            400,
        ),
        case(
            "R made again, the same elements",
            |s| {
                s.delete("Cubes('C')");
                s.delete("Dimensions('R')");
                s.dim("R", "Tot:C r1 r2 r3 r4 r5", "Tot>r1");
                s.cube("C", &["R", "M"]);
                s.rules("C", "['r2', 'v'] = N: 1;");
            },
            // (Every element where it was, under its name: the same cells.)
            &[6],
            &P,
            204,
        ),
        case(
            "M made again, p numeric with a rule",
            |s| {
                s.delete("Cubes('C')");
                s.delete("Dimensions('M')");
                s.dim("M", "p w v", "");
                s.cube("C", &["R", "M"]);
                s.rules("C", "['p'] = N: 1;");
            },
            // (w is where it was; v and p are not.)
            &[],
            &[],
            400,
        ),
        case("rules edited", |s| s.rules("C", "['v'] = N: 5;"), &V, &P, 400),
        case("rules removed", |s| s.rules("C", ""), &[], &P, 204),
        case(
            "r2 deleted",
            |s| s.delete("Dimensions('R')/Hierarchies('R')/Elements('r2')"),
            &without(&W, &[7]),
            &without(&P, &[8]),
            204,
        ),
        case(
            "r2 deleted and added again",
            |s| {
                s.delete("Dimensions('R')/Hierarchies('R')/Elements('r2')");
                s.ok("POST", "Dimensions('R')/Hierarchies('R')/Elements", json!({ "Name": "r2", "Type": "Numeric" }));
            },
            &without(&W, &[7]),
            &without(&P, &[8]),
            204,
        ),
        case(
            "r6 added",
            |s| {
                s.ok("POST", "Dimensions('R')/Hierarchies('R')/Elements", json!({ "Name": "r6", "Type": "Numeric" }));
            },
            &W,
            &P,
            204,
        ),
        case("a picklist on w (a rule's)", |s| s.picklist("M", "w", "static:Hi:Lo"), &W, &P, 204),
        case("cells written", |s| s.put("C", &["r1", "v"], json!(100)), &W, &P, 204),
    ]
}

fn ordinals(v: &Value) -> Vec<u64> {
    v["value"].as_array().unwrap().iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect()
}

/// The cells `cs` shows by every route that shows them all, each the
/// same: a listing, the cells expanded, the streamed writer, pages of one.
#[track_caller]
fn every_route(s: &Server, name: &str, id: &str) -> Vec<Value> {
    let listing = bare(&s.get(&format!("Cellsets('{id}')/Cells?$select={PROPS}"))["value"]);
    let expanded = bare(&s.get(&format!("Cellsets('{id}')?$expand=Cells($select={PROPS})"))["Cells"]);
    assert_eq!(expanded, listing, "{name}: expanded");
    let streamed =
        bare(&s.get(&format!("Cellsets('{id}')/{SCHEMA_ALIAS}.GetPartition(Begin=0,End=17)?$select={PROPS}"))["value"]);
    assert_eq!(streamed, listing, "{name}: streamed");
    let cells = listing.as_array().unwrap().clone();
    for k in [0usize, 4, 8, 17] {
        let one = bare(&s.get(&format!("Cellsets('{id}')/Cells({k})?$select={PROPS}")));
        assert_eq!(one, cells[k], "{name}: cell {k}");
        let page = bare(&s.get(&format!("Cellsets('{id}')/Cells?$top=1&$skip={k}&$select={PROPS}"))["value"]);
        assert_eq!(page, json!([cells[k]]), "{name}: page {k}");
    }
    cells
}

/// The cells of the cube `C` now (`None`: no cube C), whatever its
/// dimensions: to see that a refused write changed nothing.
fn cube_now(s: &Server) -> Option<Value> {
    let (status, v) = s.call("GET", "Cubes('C')?$expand=Dimensions($select=Name)", Value::Null);
    if status == 404 {
        return None;
    }
    let dims: Vec<String> =
        v["Dimensions"].as_array().unwrap().iter().map(|d| d["Name"].as_str().unwrap().to_string()).collect();
    let sets: Vec<String> = dims.iter().map(|d| format!("{{[{d}].[{d}].Members}}")).collect();
    let mdx = match sets.as_slice() {
        [a] => format!("SELECT {a} ON 0 FROM [C]"),
        [a, b] => format!("SELECT {a} ON 0, {b} ON 1 FROM [C]"),
        [a, b, c] => format!("SELECT {a} ON 0, {b} * {c} ON 1 FROM [C]"),
        _ => unreachable!(),
    };
    Some(bare(&s.ok("POST", "ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": mdx }))["Cells"]))
}

/// A cellset whose rules and picklists no reader asked for, read again
/// after its cube changed: by every route the same cells, the query's
/// values, and the rules and picklists of the cube now where it still
/// has the cell, none where it has not (the cube made again with its
/// dimensions in another order answered 500, past the end of one; one of
/// the same shape showed other cells' rules).
#[test]
fn rules_and_picklists_worked_out_after_the_cube_changed() {
    for c in cases() {
        let s = Server::open();
        model(&s);
        let id = s.cellset(QUERY);
        (c.change)(&s);
        let cells = every_route(&s, c.name, &id);
        assert_eq!(column(&cells, "Value"), snapshot(), "{}", c.name);
        let flagged =
            |prop: &str| -> Vec<u64> { (0..18u64).filter(|&o| cells[o as usize][prop] == json!(true)).collect() };
        assert_eq!(flagged("RuleDerived"), c.ruled, "{}: RuleDerived", c.name);
        assert_eq!(flagged("HasPicklist"), c.listed, "{}: HasPicklist", c.name);
        for (o, cell) in cells.iter().enumerate() {
            let o = o as u64;
            let want = if c.ruled.contains(&o) {
                RULE
            } else if c.listed.contains(&o) {
                LIST
            } else {
                PLAIN
            };
            assert_eq!(cell["Updateable"].as_u64(), Some(want), "{}: Updateable of {o}", c.name);
            let values = if c.listed.contains(&o) { json!(["Yes", "No"]) } else { json!([]) };
            assert_eq!(cell["PicklistValues"], values, "{}: PicklistValues of {o}", c.name);
        }
        // The filters and orders over them say the same.
        let filtered = |f: &str| ordinals(&s.get(&format!("Cellsets('{id}')/Cells?$filter={f}&$select=Ordinal")));
        assert_eq!(filtered("RuleDerived eq true"), c.ruled, "{}", c.name);
        assert_eq!(filtered("HasPicklist eq true"), c.listed, "{}", c.name);
        assert_eq!(filtered(&format!("Updateable eq {RULE}")), c.ruled, "{}", c.name);
        let ordered = s.get(&format!("Cellsets('{id}')/Cells?$orderby=Updateable desc&$select=Ordinal"));
        let mut by_flags = c.ruled.clone();
        by_flags.extend(c.listed.iter().copied());
        by_flags.extend((0..18).filter(|o| !c.ruled.contains(o) && !c.listed.contains(o)));
        assert_eq!(ordinals(&ordered), by_flags, "{}: ordered", c.name);
    }
}

/// The same, the rules and picklists worked out by a reader that showed
/// one page of the cells (a page under a sixteenth works out its own
/// picklists alone): the page, then the rest, then all again.
#[test]
fn a_page_read_first_after_the_cube_changed() {
    for c in cases() {
        let s = Server::open();
        model(&s);
        let id = s.cellset(QUERY);
        (c.change)(&s);
        let page = s.get(&format!("Cellsets('{id}')/Cells?$top=1&$skip=5&$select=Ordinal,HasPicklist,Updateable"));
        let listed = c.listed.contains(&5);
        assert_eq!(page["value"][0]["HasPicklist"], json!(listed), "{}", c.name);
        let cells = every_route(&s, c.name, &id);
        let flagged: Vec<u64> = (0..18u64).filter(|&o| cells[o as usize]["HasPicklist"] == json!(true)).collect();
        assert_eq!(flagged, c.listed, "{}", c.name);
    }
}

/// What a reader of the query's response asked for is the cellset's: its
/// rules and picklists as the query saw them, whatever changed since.
#[test]
fn rules_and_picklists_the_query_showed_stay() {
    for c in cases() {
        let s = Server::open();
        model(&s);
        let (id, first) = s.query(QUERY, PROPS);
        (c.change)(&s);
        let cells = every_route(&s, c.name, &id);
        assert_eq!(json!(cells), bare(&json!(first)), "{}", c.name);
    }
}

/// A write of 9 at (r1, v) through the cellset after the change, by a
/// PATCH and by the action: written where the cube still has the cell,
/// refused (and nothing written) where it has not.
#[test]
fn a_write_through_the_cellset_after_the_cube_changed() {
    for c in cases() {
        for action in [false, true] {
            let s = Server::open();
            model(&s);
            let id = s.cellset(QUERY);
            (c.change)(&s);
            let before = cube_now(&s);
            let (status, v) = match action {
                false => s.call("PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 3, "Value": 9 }])),
                true => s.call(
                    "POST",
                    &format!("Cellsets('{id}')/{SCHEMA_ALIAS}.UpdateCells"),
                    json!({ "Updates": [{ "Ordinal": 3, "Value": 9 }] }),
                ),
            };
            let want = if c.write == 404 && action { 404 } else { c.write };
            assert_eq!(status, want, "{} (action {action}): {v}", c.name);
            if status == 204 {
                let now = s.ok(
                    "POST",
                    "ExecuteMDX?$expand=Cells($select=Value)",
                    json!({ "MDX":
                    "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]" }),
                );
                assert_eq!(now["Cells"][0]["Value"], json!(9), "{}", c.name);
            } else {
                assert_eq!(cube_now(&s), before, "{}: written though refused", c.name);
            }
        }
    }
}

/// A total written through the cellset (spread over its leaves) after the
/// cube changed: spread where the cube still has every cell of it, refused
/// where it has not, never a 500.
#[test]
fn a_spread_through_the_cellset_after_the_cube_changed() {
    for c in cases() {
        let s = Server::open();
        model(&s);
        let id = s.cellset(QUERY);
        (c.change)(&s);
        let before = cube_now(&s);
        let (status, v) = s.call("PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": 150 }]));
        assert!(status == 204 || (400..500).contains(&status), "{}: {status} {v}", c.name);
        if status != 204 {
            assert_eq!(cube_now(&s), before, "{}: written though refused", c.name);
        }
    }
}

/// The holds shown are the reader's on the cube now, where the cube still
/// has the cell: a hold set on a cube made again in another shape, at the
/// ids of a cell of the cellset, is another cell's.
#[test]
fn holds_on_a_cube_made_again() {
    for (name, dims, held, shown) in
        [("same dimensions", ["R", "M"], ["r1", "v"], true), ("dimensions swapped", ["M", "R"], ["w", "Tot"], false)]
    {
        let s = Server::open();
        model(&s);
        let id = s.cellset(QUERY);
        s.delete("Cubes('C')");
        s.cube("C", &dims);
        // (Held through a cellset of the cube now: "H" at a leaf.)
        let mdx = format!(
            "SELECT {{[{a}].[{a}].[{x}]}} ON 0, {{[{b}].[{b}].[{y}]}} ON 1 FROM [C]",
            a = dims[1],
            b = dims[0],
            x = held[1],
            y = held[0]
        );
        let other = s.cellset(&mdx);
        let (st, v) = s.call("PATCH", &format!("Cellsets('{other}')/Cells"), json!([{ "Ordinal": 0, "Value": "H" }]));
        assert_eq!(st, 204, "{name}: {v}");
        // (r1, v) is ordinal 3; (w, Tot) has the ids (1, 0) that (r1, v)
        // has in the cellset's.
        let held: Vec<u64> = (0..18u64).filter(|&o| o == 3 && shown).collect();
        for path in [
            format!("Cellsets('{id}')/Cells?$select=Ordinal,Updateable"),
            format!("Cellsets('{id}')/{SCHEMA_ALIAS}.GetPartition(Begin=0,End=17)?$select=Ordinal,Updateable"),
        ] {
            let cells = s.get(&path)["value"].as_array().unwrap().clone();
            let got: Vec<u64> =
                (0..18u64).filter(|&o| cells[o as usize]["Updateable"].as_u64().unwrap() & 0xF00 == 0x200).collect();
            assert_eq!(got, held, "{name}: {path}");
            assert!(cells.iter().all(|c| c["Updateable"].as_u64().unwrap() & 0xF00 != 0x800), "{name}: {path}");
        }
        let filtered = s.get(&format!("Cellsets('{id}')/Cells?$filter=Updateable eq 514&$select=Ordinal"));
        assert_eq!(ordinals(&filtered), held, "{name}: filtered");
    }
}

/// A drill of the cube now, where it still has the cell: none of a cube
/// made again with its dimensions in another order.
#[test]
fn drills_of_a_cube_made_again() {
    for (name, dims, rule, shown) in [
        ("same dimensions", ["R", "M"], "['v'] = S: 'Detail';", true),
        ("dimensions swapped", ["M", "R"], "['w', 'Tot'] = S: 'Detail';", false),
    ] {
        let s = Server::open();
        model(&s);
        s.ok(
            "POST",
            "Processes",
            json!({
                "Name": "}Drill_Detail",
                "Parameters": [
                    { "Name": "cube", "Value": "", "Type": "String" },
                    { "Name": "R", "Value": "", "Type": "String" },
                    { "Name": "M", "Value": "", "Type": "String" }
                ],
                "PrologProcedure": "IF(ViewExists('C', 'dv') = 1); ViewDestroy('C', 'dv'); ENDIF; ViewCreate('C', 'dv');",
                "EpilogProcedure": "ReturnViewHandle('C', 'dv');"
            }),
        );
        let id = s.cellset(QUERY);
        s.delete("Cubes('C')");
        s.cube("C", &dims);
        s.ok("PATCH", "Cubes('C')", json!({ "DrillthroughRules": rule }));
        let cells = s.cells(&id, "Ordinal,HasDrillthrough");
        let has: Vec<u64> = (0..18u64).filter(|&o| cells[o as usize]["HasDrillthrough"] == json!(true)).collect();
        // (The rule is of v at every R: Tot's too.)
        assert_eq!(has, if shown { vec![0, 3, 6, 9, 12, 15] } else { vec![] }, "{name}");
        let (st, v) = s.call("GET", &format!("Cellsets('{id}')/Cells(3)/DrillthroughScripts"), Value::Null);
        match shown {
            true => assert_eq!((st, v["value"][0]["Name"].as_str()), (200, Some("Detail")), "{name}: {v}"),
            false => assert_eq!(st, 204, "{name}: {v}"),
        }
        let (st, v) = s.call(
            "POST",
            &format!("Cellsets('{id}')/Cells(3)/DrillthroughScripts('Detail')/{SCHEMA_ALIAS}.Execute"),
            Value::Null,
        );
        match shown {
            true => assert!(st < 300, "{name}: {st} {v}"),
            false => assert_eq!(st, 400, "{name}: {v}"),
        }
    }
}

/// The cellset's own axes are as the query had them, whatever happened to
/// the dimensions since; its `Cube` is the cube of its name now, and none
/// once it is gone.
#[test]
fn axes_stay_and_the_cube_is_the_one_now() {
    for c in cases() {
        let s = Server::open();
        model(&s);
        let id = s.cellset(QUERY);
        let path = format!("Cellsets('{id}')?$expand=Axes($expand=Tuples($expand=Members($select=Name,UniqueName)))");
        let axes = bare(&s.get(&path));
        (c.change)(&s);
        assert_eq!(bare(&s.get(&path)), axes, "{}", c.name);
        let (st, v) = s.call("GET", &format!("Cellsets('{id}')/Cube?$select=Name"), Value::Null);
        match c.name {
            "cube deleted" => assert_eq!(st, 404, "{}: {v}", c.name),
            _ => assert_eq!((st, v["Name"].as_str()), (200, Some("C")), "{}: {v}", c.name),
        }
    }
}
