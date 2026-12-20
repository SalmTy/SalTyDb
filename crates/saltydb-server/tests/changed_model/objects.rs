//! Subsets, views and sandboxes made, the model changed under them, read
//! again by every route: each lists the elements its dimension has now,
//! by name, or is gone with its dimension or cube (404), never another
//! object's.

use super::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::type_namespace;
use serde_json::{json, Value};

const H: &str = "Dimensions('R')/Hierarchies('R')";

fn element(name: &str) -> String {
    format!("{H}/Elements('{name}')")
}

/// The names of an axis's tuples' first members.
fn names(axis: &Value) -> Vec<String> {
    axis["Tuples"].as_array().unwrap().iter().map(|t| t["Members"][0]["Name"].as_str().unwrap().to_string()).collect()
}

/// A query's rows (axis 1) by name and its cells' values.
fn query(s: &Server, path: &str, mdx: &str) -> (u16, Vec<String>, Vec<Value>) {
    let sep = if path.contains('?') { '&' } else { '?' };
    let path = format!("{path}{sep}$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Value)");
    let (st, v) = s.call("POST", &path, if mdx.is_empty() { Value::Null } else { json!({ "MDX": mdx }) });
    if st != 201 {
        return (st, Vec::new(), Vec::new());
    }
    let cells = v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect();
    (st, names(&v["Axes"][1]), cells)
}

/// The element names a subset lists (`None`: no such subset).
fn listed(s: &Server, path: &str) -> Option<Vec<String>> {
    let (st, v) = s.call("GET", &format!("{path}?$expand=Elements($select=Name)"), Value::Null);
    if st == 404 {
        return None;
    }
    assert_eq!(st, 200, "{path}: {v}");
    Some(v["Elements"].as_array().unwrap().iter().map(|e| e["Name"].as_str().unwrap().to_string()).collect())
}

type Change = fn(&Server);

/// The changes made to R (and C) under the objects, and the elements of
/// r1, r2, r3 left under their names.
fn changes() -> Vec<(&'static str, Change, &'static [&'static str])> {
    vec![
        ("nothing", |_| {}, &["r1", "r2", "r3"]),
        ("r2 deleted", |s| s.delete(&element("r2")), &["r1", "r3"]),
        (
            "r2 deleted and added again",
            |s| {
                s.delete(&element("r2"));
                s.ok("POST", &format!("{H}/Elements"), json!({ "Name": "r2", "Type": "Numeric" }));
            },
            &["r1", "r2", "r3"],
        ),
        (
            "r4 added before r1",
            |s| {
                s.ok("POST", &format!("{H}/Elements"), json!({ "Name": "r0", "Type": "Numeric" }));
            },
            &["r1", "r2", "r3"],
        ),
        (
            "C made again, swapped",
            |s| {
                s.delete("Cubes('C')");
                s.cube("C", &["M", "R"]);
            },
            &["r1", "r2", "r3"],
        ),
    ]
}

/// A static public subset of r1, r2, r3, its dimension changed: its
/// listing, a query of it and a native view of it name the same elements,
/// those still there (an element deleted and added again is in it again).
#[test]
fn a_static_subset_after_its_dimension_changed() {
    for (name, change, left) in changes() {
        let s = Server::open();
        model(&s);
        s.ok(
            "POST",
            &format!("{H}/Subsets"),
            json!({ "Name": "S", "Elements@odata.bind": [
            element("r1"), element("r2"), element("r3")] }),
        );
        change(&s);
        let left: Vec<String> = left.iter().map(|e| e.to_string()).collect();
        assert_eq!(listed(&s, &format!("{H}/Subsets('S')")), Some(left.clone()), "{name}");
        let cube_rows = |rows: &str| match name {
            "C made again, swapped" => format!("SELECT {rows} ON 0, {{[M].[M].[v]}} ON 1 FROM [C]"),
            _ => format!("SELECT {{[M].[M].[v]}} ON 0, {rows} ON 1 FROM [C]"),
        };
        let (st, rows, _) = query(&s, "ExecuteMDX", &cube_rows("{TM1SubsetToSet([R].[R], \"S\")}"));
        if name != "C made again, swapped" {
            assert_eq!((st, rows), (201, left.clone()), "{name}: TM1SubsetToSet");
            let (st, rows, _) = query(&s, "ExecuteMDX", &cube_rows("{[R].[R].[S]}"));
            assert_eq!((st, rows), (201, left.clone()), "{name}: by its name");
        }
    }
}

/// A native view of the subset, the dimension changed under it: executed,
/// its rows are the subset's elements now and their values; a view of a
/// cube deleted (or made again) is gone with it.
#[test]
fn a_native_view_after_its_cube_or_dimension_changed() {
    for (name, change, left) in changes() {
        let s = Server::open();
        model(&s);
        s.ok(
            "POST",
            &format!("{H}/Subsets"),
            json!({ "Name": "S", "Elements@odata.bind": [
            element("r1"), element("r2"), element("r3")] }),
        );
        s.ok("POST", "Cubes('C')/Views", json!({
            "@odata.type": concat!(type_namespace!(), ".NativeView"), "Name": "V",
            "Columns": [{ "Subset": { "Hierarchy@odata.bind": "Dimensions('M')/Hierarchies('M')", "Expression": "{[M].[M].[v]}" } }],
            "Rows": [{ "Subset@odata.bind": format!("{H}/Subsets('S')") }] }));
        change(&s);
        let (st, rows, cells) = query(&s, &format!("Cubes('C')/Views('V')/{SCHEMA_ALIAS}.Execute"), "");
        if name == "C made again, swapped" {
            assert_eq!(st, 404, "{name}: the view went with its cube");
            continue;
        }
        let left: Vec<String> = left.iter().map(|e| e.to_string()).collect();
        assert_eq!((st, &rows), (201, &left), "{name}");
        // v of r_k is k; r2 added again holds nothing.
        let want: Vec<Value> = left
            .iter()
            .map(|r| match (name, r.as_str()) {
                ("r2 deleted and added again", "r2") => Value::Null,
                (_, r) => json!(r[1..].parse::<u64>().unwrap()),
            })
            .collect();
        assert_eq!(cells, want, "{name}");
    }
}

/// An MDX view naming r2, r2 deleted: refused (400, the member named is
/// not there), not a 500; r2 added again, the view runs again, r2 empty.
#[test]
fn an_mdx_view_naming_an_element_deleted() {
    let s = Server::open();
    model(&s);
    s.ok(
        "POST",
        "Cubes('C')/Views",
        json!({ "@odata.type": concat!(type_namespace!(), ".MDXView"), "Name": "V",
        "MDX": "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 1 FROM [C]" }),
    );
    let run = |s: &Server| query(s, &format!("Cubes('C')/Views('V')/{SCHEMA_ALIAS}.Execute"), "");
    assert_eq!(run(&s), (201, vec!["r1".into(), "r2".into(), "r3".into()], vec![json!(1), json!(2), json!(3)]));
    s.delete(&element("r2"));
    let (st, v) = s.call("POST", &format!("Cubes('C')/Views('V')/{SCHEMA_ALIAS}.Execute"), Value::Null);
    assert_eq!((st, v["error"]["code"].as_str()), (400, Some("501")), "{v}");
    s.ok("POST", &format!("{H}/Elements"), json!({ "Name": "r2", "Type": "Numeric" }));
    assert_eq!(run(&s), (201, vec!["r1".into(), "r2".into(), "r3".into()], vec![json!(1), Value::Null, json!(3)]));
}

/// Views and subsets do not come back with a cube or dimension made
/// again under their name: they went with it.
#[test]
fn views_and_subsets_go_with_their_cube_and_dimension() {
    let s = Server::open();
    model(&s);
    s.ok("POST", &format!("{H}/Subsets"), json!({ "Name": "S", "Expression": "{[R].[R].[r1]}" }));
    s.ok(
        "POST",
        "Cubes('C')/Views",
        json!({ "@odata.type": concat!(type_namespace!(), ".MDXView"), "Name": "V",
        "MDX": "SELECT {[M].[M].[v]} ON 0 FROM [C]" }),
    );
    s.delete("Cubes('C')");
    s.delete("Dimensions('R')");
    s.dim("R", "r3 r2 r1", "");
    s.cube("C", &["R", "M"]);
    assert_eq!(listed(&s, &format!("{H}/Subsets('S')")), None);
    let (st, v) = s.call("GET", &format!("{H}/Subsets"), Value::Null);
    assert_eq!((st, v["value"].clone()), (200, json!([])), "{v}");
    let (st, _) = s.call("GET", "Cubes('C')/Views('V')", Value::Null);
    assert_eq!(st, 404);
    let (st, v) = s.call("POST", &format!("Cubes('C')/Views('V')/{SCHEMA_ALIAS}.Execute"), Value::Null);
    assert_eq!(st, 404, "{v}");
    let (st, v) = s.call("GET", "Cubes('C')/Views", Value::Null);
    assert_eq!((st, v["value"].clone()), (200, json!([])), "{v}");
    let (st, _, _) =
        query(&s, "ExecuteMDX", "SELECT {[M].[M].[v]} ON 0, {TM1SubsetToSet([R].[R], \"S\")} ON 1 FROM [C]");
    assert_eq!(st, 400);
}

/// A session subset keeps its elements by name: listed and queried, the
/// elements of those names in its dimension now, the dimension made again
/// too (where the names are in another order and at other ids).
#[test]
fn a_session_subset_after_its_dimension_changed() {
    let mut cases = changes();
    cases.push((
        "R and C made again, the elements in another order",
        |s| {
            s.delete("Cubes('C')");
            s.delete("Dimensions('R')");
            s.dim("R", "r3 r2 r1 r9", "");
            s.cube("C", &["R", "M"]);
            s.put("C", &["r2", "v"], json!(20));
        },
        &["r1", "r2", "r3"],
    ));
    for (name, change, left) in cases {
        let s = Server::open();
        model(&s);
        s.ok(
            "POST",
            &format!("{H}/{SCHEMA_ALIAS}.CreateSessionSubset"),
            json!({ "Subset": { "Name": "S",
            "Elements@odata.bind": [element("r1"), element("r2"), element("r3")] } }),
        );
        change(&s);
        let left: Vec<String> = left.iter().map(|e| e.to_string()).collect();
        assert_eq!(listed(&s, &format!("{H}/SessionSubsets('S')")), Some(left.clone()), "{name}");
        if name == "C made again, swapped" {
            continue;
        }
        let (st, rows, cells) =
            query(&s, "ExecuteMDX", "SELECT {[M].[M].[v]} ON 0, {TM1SubsetToSet([R].[R], \"S\")} ON 1 FROM [C]");
        assert_eq!((st, &rows), (201, &left), "{name}");
        let want: Vec<Value> = left
            .iter()
            .map(|r| match (name, r.as_str()) {
                ("r2 deleted and added again", "r2") => Value::Null,
                ("R and C made again, the elements in another order", "r2") => json!(20),
                ("R and C made again, the elements in another order", _) => Value::Null,
                (_, r) => json!(r[1..].parse::<u64>().unwrap()),
            })
            .collect();
        assert_eq!(cells, want, "{name}");
    }
}

/// What a sandbox holds, read after the model changed under it: nothing
/// at an element deleted and added again, nor in a cube made again under
/// the name of its cube (in either shape), the base data elsewhere.
#[test]
fn a_sandbox_after_the_model_changed_under_it() {
    let read = "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 1 FROM [C]";
    let cases: Vec<(&str, Change, Vec<Value>)> = vec![
        ("nothing", |_| {}, vec![json!(11), json!(22), json!(3)]),
        (
            "r2 deleted and added again",
            |s| {
                s.delete(&element("r2"));
                s.ok("POST", &format!("{H}/Elements"), json!({ "Name": "r2", "Type": "Numeric" }));
            },
            vec![json!(11), Value::Null, json!(3)],
        ),
        (
            "C made again",
            |s| {
                s.delete("Cubes('C')");
                s.cube("C", &["R", "M"]);
                s.put("C", &["r3", "v"], json!(33));
            },
            vec![Value::Null, Value::Null, json!(33)],
        ),
        (
            "C made again, swapped",
            |s| {
                s.delete("Cubes('C')");
                s.cube("C", &["M", "R"]);
            },
            vec![Value::Null, Value::Null, Value::Null],
        ),
        (
            "R and C made again",
            |s| {
                s.delete("Cubes('C')");
                s.delete("Dimensions('R')");
                s.dim("R", "r3 r2 r1", "");
                s.cube("C", &["R", "M"]);
            },
            vec![Value::Null, Value::Null, Value::Null],
        ),
    ];
    for (name, change, want) in cases {
        let s = Server::open();
        model(&s);
        s.ok("POST", "Sandboxes", json!({ "Name": "S" }));
        for (r, v) in [("r1", 11), ("r2", 22)] {
            s.ok(
                "POST",
                &format!("Cubes('C')/{SCHEMA_ALIAS}.Update?!sandbox=S"),
                json!({ "Cells": [{ "Tuple": [r, "v"] }], "Value": v }),
            );
        }
        change(&s);
        let mdx = match name {
            "C made again, swapped" => {
                "SELECT {[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 0, {[M].[M].[v]} ON 1 FROM [C]".to_string()
            }
            _ => read.to_string(),
        };
        let (st, _, cells) = query(&s, "ExecuteMDX?!sandbox=S", &mdx);
        assert_eq!((st, &cells), (201, &want), "{name}");
    }
}
