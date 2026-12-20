//! What a query of another database's cube names is looked up there and
//! nowhere else; and a cellset of it kept while that database changes.

use super::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use serde_json::{json, Value};

fn foreign() -> String {
    format!("{QUERY}[b].[C]")
}

fn error_code(s: &Server, db: &str, mdx: &str) -> (u16, Value) {
    let (status, v) = s.call(db, "POST", "ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": mdx }));
    (status, v["error"]["code"].clone())
}

/// A cube, a dimension or a member the caller's database has and the
/// other one has not: not found, never the caller's.
#[test]
fn what_only_the_caller_has_is_not_found_there() {
    let s = matrix(&CALLERS);
    for db in CALLERS {
        for (mdx, status) in [
            // (Every caller has a cube Host; b has none.)
            ("SELECT {[H].[H].[h1]} ON 0 FROM [b].[Host]", 400),
            ("SELECT {[H].[H].[h1]} ON 0 FROM [b].[C]", 400),
            ("SELECT {[R].[R].[x0]} ON 0 FROM [b].[C]", 400),
            ("SELECT {[K].[K].[k1]} ON 0 FROM [b].[C]", 400),
            ("SELECT {[R].[R].[r1]} ON 0 FROM [nowhere].[C]", 404),
        ] {
            let (got, code) = error_code(&s, db, mdx);
            assert_eq!(got, status, "{db} {mdx}: {code}");
        }
    }
}

/// The names of the database and the cube in any case; the caller's own
/// database named is the caller's own cube.
#[test]
fn the_database_and_cube_are_named_in_any_case() {
    let s = matrix(&["same", "none"]);
    let (_, want) = s.cells("b", &format!("{QUERY}[C]"), PROPS);
    for db in ["same", "none"] {
        for from in ["[B].[c]", "[b].[C]", "[B].[C]"] {
            let (id, got) = s.cells(db, &format!("{QUERY}{from}"), PROPS);
            assert_eq!(got, want, "{db} {from}");
            let again = s.ok(db, "GET", &format!("Cellsets('{id}')/Cells?$select={PROPS}"), Value::Null);
            assert_eq!(again["value"].as_array().unwrap(), &want, "{db} {from} again");
        }
    }
    // "same" naming itself: its own C (v = 100, 200, 300), written there.
    for from in ["[same].[C]", "[SAME].[c]"] {
        let (id, cells) = s.cells("same", &format!("{QUERY}{from}"), "Value");
        assert_eq!(cells[3]["Value"], json!(100), "{from}");
        let (status, v) =
            s.call("same", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 3, "Value": 101 }]));
        assert_eq!(status, 204, "{v}");
        let here = s.values("same", "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]");
        assert_eq!(here, [json!(101)]);
        s.call("same", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 3, "Value": 100 }]));
    }
    let b = s.values("b", "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]");
    assert_eq!(b, [json!(1)]);
}

/// A member's tuple paths of a cellset of another database: each tuple
/// and its members by their keys.
#[test]
fn the_tuples_of_a_cellset_there_by_their_keys() {
    let s = matrix(&CALLERS);
    for db in CALLERS {
        let id = s.cellset(db, &foreign());
        for (path, want) in [
            (format!("Cellsets('{id}')/Axes(1)/Tuples(2)/Members?$select=Name"), json!([{ "Name": "r2" }])),
            (
                format!("Cellsets('{id}')/Axes(0)/Tuples(1)/Members?$select=Name,UniqueName"),
                json!([{ "Name": "w", "UniqueName": "[M].[M].[w]" }]),
            ),
            (
                format!("Cellsets('{id}')/Axes(1)/Tuples(0)/Members?$select=Name&$expand=Children($select=Name)"),
                json!([{ "Name": "Total", "Children": [{ "Name": "r1" }, { "Name": "r2" }, { "Name": "r3" }] }]),
            ),
            (format!("Cellsets('{id}')/Cells(7)/Members?$select=Name"), json!([{ "Name": "r2" }, { "Name": "w" }])),
        ] {
            let (status, v) = s.call(db, "GET", &path, Value::Null);
            assert_eq!(status, 200, "{db} {path}: {v}");
            assert_eq!(bare(&v["value"]), want, "{db} {path}");
        }
    }
}

/// The other database's cube deleted after the query: the cellset reads
/// as it was; a write through it is refused, and nothing is written to the
/// caller's cube of the same name.
#[test]
fn a_cellset_of_a_cube_deleted_there_writes_nowhere() {
    let s = matrix(&CALLERS);
    let ids: Vec<(&str, String)> = CALLERS.iter().map(|db| (*db, s.cellset(db, &foreign()))).collect();
    let (_, want) = s.cells("same", &foreign(), PROPS);
    let mine: Vec<Option<Value>> = CALLERS.iter().map(|db| own_cube(&s, db)).collect();
    s.ok("b", "DELETE", "Cubes('C')", Value::Null);
    for ((db, id), mine) in ids.iter().zip(mine) {
        let v = s.ok(db, "GET", &format!("Cellsets('{id}')/Cells?$select={PROPS}"), Value::Null);
        assert_eq!(v["value"].as_array().unwrap(), &want, "{db}");
        for (ordinal, value) in [(3, json!(5)), (0, json!("P60")), (5, json!("Yes"))] {
            let (status, v) = s.call(
                db,
                "PATCH",
                &format!("Cellsets('{id}')/Cells"),
                json!([{ "Ordinal": ordinal, "Value": value }]),
            );
            assert!((400..500).contains(&status), "{db} {ordinal}: {status} {v}");
        }
        assert_eq!(own_cube(&s, db), mine, "{db}");
        // A new query: the cube is not there.
        let (status, _) = error_code(&s, db, &foreign());
        assert_eq!(status, 400, "{db}");
    }
}

/// The other database's dimension changed after the query, its elements
/// kept: an element added changes nothing of the cells; one deleted takes
/// no more writes, the others still do.
#[test]
fn a_cellset_there_keeps_writing_while_its_elements_stay() {
    let s = matrix(&["same", "small"]);
    let ids: Vec<(&str, String)> = ["same", "small"].iter().map(|db| (*db, s.cellset(db, &foreign()))).collect();
    s.ok("b", "POST", "Dimensions('R')/Hierarchies('R')/Elements", json!({ "Name": "r4", "Type": "Numeric" }));
    s.ok("b", "POST", "Dimensions('M')/Hierarchies('M')/Elements", json!({ "Name": "u", "Type": "Numeric" }));
    for (n, (db, id)) in ids.iter().enumerate() {
        let (status, v) =
            s.call(db, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 3, "Value": 40 + n }]));
        assert_eq!(status, 204, "{db}: {v}");
        let r1 = s.values("b", "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]");
        assert_eq!(r1, [json!(40 + n)], "{db}");
        // Spread equally over the total's leaves (r4 is none of them).
        let (status, v) =
            s.call(db, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": "LS15" }]));
        assert_eq!(status, 204, "{db}: {v}");
        let leaves =
            s.values("b", "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 1 FROM [C]");
        assert_eq!(leaves, [json!(5), json!(5), json!(5)], "{db}");
    }
    s.ok("b", "DELETE", "Dimensions('R')/Hierarchies('R')/Elements('r2')", Value::Null);
    for (db, id) in &ids {
        let (status, v) =
            s.call(db, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 6, "Value": 9 }]));
        assert!((400..500).contains(&status), "{db}: {status} {v}");
        let (status, v) =
            s.call(db, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 9, "Value": 9 }]));
        assert_eq!(status, 204, "{db}: {v}");
    }
    let r3 = s.values("b", "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r3]} ON 1 FROM [C]");
    assert_eq!(r3, [json!(9)]);
}

/// A rule or a picklist of the other database's cube changed after the
/// query: a write is checked against them as they are now.
#[test]
fn a_write_there_is_checked_against_the_rules_and_picklists_as_they_are_now() {
    let s = matrix(&["same", "other"]);
    let ids: Vec<(&str, String)> = ["same", "other"].iter().map(|db| (*db, s.cellset(db, &foreign()))).collect();
    s.rules("b", "C", "['w'] = N: ['v'] * 10; ['r2', 'v'] = N: 0;");
    // (Emptied first: the attribute's own cell is under the list it holds.)
    s.put("b", "}ElementAttributes_M", &[("M", "p"), ("}ElementAttributes_M", "Picklist")], json!(""));
    s.put("b", "}ElementAttributes_M", &[("M", "p"), ("}ElementAttributes_M", "Picklist")], json!("static:Maybe"));
    for (db, id) in &ids {
        let patch = |ordinal: u64, value: Value| {
            s.call(db, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": ordinal, "Value": value }]))
        };
        // (r2, v) is ruled now; (r1, v) is not.
        assert!((400..500).contains(&patch(6, json!(3)).0), "{db}");
        assert_eq!(patch(3, json!(3)).0, 204, "{db}");
        // (r1, p): Maybe now, not Yes.
        let (status, v) = patch(5, json!("Yes"));
        assert_eq!((status, v["error"]["code"].as_str()), (400, Some("243")), "{db}: {v}");
        assert_eq!(patch(5, json!("Maybe")).0, 204, "{db}");
    }
}

/// A query of another database's cube in a sandbox of the caller's
/// database: the sandbox is the caller's database's, not the other's;
/// the answer is the other database's cells, its own sandbox of the same
/// name left out. (Whether such a query should read a sandbox of the
/// other database is for the reference server to decide.)
#[test]
fn a_query_there_from_a_sandbox_here_reads_neither_sandbox() {
    let s = matrix(&["same"]);
    for db in ["same", "b"] {
        s.ok(db, "POST", "Sandboxes", json!({ "Name": "S", "IncludeInSandboxDimension": false }));
    }
    let r1 = |v: i64| json!({ "Cells": [{ "Tuple@odata.bind": ["Dimensions('R')/Hierarchies('R')/Elements('r1')", "Dimensions('M')/Hierarchies('M')/Elements('v')"] }], "Value": v });
    s.ok("b", "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update?!sandbox=S"), r1(77));
    s.ok("same", "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update?!sandbox=S"), r1(88));
    let in_s = "ExecuteMDX?!sandbox=S&$expand=Cells($select=Ordinal,Value,Updateable)";
    let v = s.ok("same", "POST", in_s, json!({ "MDX": foreign() }));
    let (_, plain) = s.cells("same", &foreign(), "Ordinal,Value,Updateable");
    assert_eq!(v["Cells"].as_array().unwrap(), &plain);
    assert_eq!(plain[3]["Value"], json!(1));
    // The caller's own C in its sandbox: its 88.
    let own = s.ok("same", "POST", in_s, json!({ "MDX": format!("{QUERY}[C]") }));
    assert_eq!(own["Cells"][3]["Value"], json!(88));
    // Read again in the sandbox: as it was.
    let id = v["ID"].as_str().unwrap();
    let again = s.ok(
        "same",
        "GET",
        &format!("Cellsets('{id}')/Cells?!sandbox=S&$select=Ordinal,Value,Updateable"),
        Value::Null,
    );
    assert_eq!(again["value"].as_array().unwrap(), &plain);
}

/// A cellset of another database read in a `$batch`: as read alone.
#[test]
fn a_cellset_there_read_in_a_batch() {
    let s = matrix(&["same", "none"]);
    let (_, want) = s.cells("b", &format!("{QUERY}[C]"), PROPS);
    for db in ["same", "none"] {
        let id = s.cellset(db, &foreign());
        let batch = json!({ "requests": [
            { "id": "1", "method": "GET", "url": format!("Cellsets('{id}')/Cells?$select={PROPS}") },
            { "id": "2", "method": "PATCH", "url": format!("Cellsets('{id}')/Cells"), "headers": { "Content-Type": "application/json" }, "body": [{ "Ordinal": 3, "Value": 1 }] },
        ] });
        let v = s.ok(db, "POST", "$batch", batch);
        let responses = v["responses"].as_array().unwrap();
        let first = responses.iter().find(|r| r["id"] == "1").unwrap();
        assert_eq!(first["status"], 200, "{db}: {first}");
        assert_eq!(first["body"]["value"].as_array().unwrap(), &want, "{db}");
        let second = responses.iter().find(|r| r["id"] == "2").unwrap();
        assert_eq!(second["status"], 204, "{db}: {second}");
    }
}
