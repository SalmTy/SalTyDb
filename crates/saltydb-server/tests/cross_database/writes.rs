//! Writing through a cellset of another database's cube, from a database
//! with no cube of that name or one of the same name and other data,
//! rules, picklists or dimensions: the write lands in the other
//! database's cube, is checked against its rules and picklists, and
//! leaves the caller's own cube alone.

use super::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use serde_json::{json, Value};

fn foreign() -> String {
    format!("{QUERY}[b].[C]")
}

/// `b`'s cells v and p of r1..r3.
fn b_cells(s: &Server) -> Vec<Value> {
    s.values("b", "SELECT {[M].[M].[v], [M].[M].[p]} ON 0, {[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 1 FROM [C]")
}

fn patch(s: &Server, db: &str, id: &str, ordinal: u64, value: Value) -> (u16, Value) {
    s.call(db, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": ordinal, "Value": value }]))
}

fn update(s: &Server, db: &str, id: &str, ordinal: u64, value: Value) -> (u16, Value) {
    s.call(
        db,
        "POST",
        &format!("Cellsets('{id}')/{SCHEMA_ALIAS}.UpdateCells"),
        json!({ "Updates": [{ "Ordinal": ordinal, "Value": value }] }),
    )
}

#[test]
fn a_value_written_through_the_cellset_lands_in_the_other_database() {
    let s = matrix(&CALLERS);
    for (n, db) in CALLERS.iter().enumerate() {
        let mine = own_cube(&s, db);
        let id = s.cellset(db, &foreign());
        // (r1, v) by a PATCH, (r2, v) by the action.
        let (status, v) = patch(&s, db, &id, 3, json!(10 + n));
        assert_eq!(status, 204, "{db}: {v}");
        let (status, v) = update(&s, db, &id, 6, json!(20 + n));
        assert_eq!(status, 204, "{db}: {v}");
        let cells = b_cells(&s);
        assert_eq!((&cells[0], &cells[2], &cells[4]), (&json!(10 + n), &json!(20 + n), &json!(3)), "{db}");
        assert_eq!(own_cube(&s, db), mine, "{db}: its own C changed");
        // The rule of b's cube follows: w of r1 is ten times v.
        let w = s.values(db, "SELECT {[M].[M].[w]} ON 0, {[R].[R].[r1]} ON 1 FROM [b].[C]");
        assert_eq!(w, [json!(10 * (10 + n))], "{db}");
    }
}

#[test]
fn a_text_written_through_the_cellset_is_checked_against_the_other_databases_picklist() {
    let s = matrix(&CALLERS);
    for db in CALLERS {
        let mine = own_cube(&s, db);
        let id = s.cellset(db, &foreign());
        // (r1, p): b's list is Yes/No ("same" lists A/B on w, "other" Z).
        for (value, code) in [("Maybe", "243"), ("A", "243"), ("Z", "243"), ("Q", "243")] {
            let (status, v) = patch(&s, db, &id, 5, json!(value));
            assert_eq!((status, v["error"]["code"].as_str()), (400, Some(code)), "{db} {value}: {v}");
            let (status, v) = update(&s, db, &id, 5, json!(value));
            assert_eq!((status, v["error"]["code"].as_str()), (400, Some("278")), "{db} {value}: {v}");
        }
        assert_eq!(b_cells(&s)[1], json!(""), "{db}");
        let (status, v) = patch(&s, db, &id, 5, json!("Yes"));
        assert_eq!(status, 204, "{db}: {v}");
        assert_eq!(b_cells(&s)[1], json!("Yes"), "{db}");
        let (status, v) = update(&s, db, &id, 8, json!("No"));
        assert_eq!(status, 204, "{db}: {v}");
        assert_eq!(b_cells(&s)[3], json!("No"), "{db}");
        for (o, v) in [(5, ""), (8, "")] {
            assert_eq!(patch(&s, db, &id, o, json!(v)).0, 204, "{db}");
        }
        assert_eq!(own_cube(&s, db), mine, "{db}: its own C changed");
    }
}

#[test]
fn a_cell_the_other_databases_rule_gives_is_not_written() {
    let s = matrix(&CALLERS);
    let before = b_cells(&s);
    for db in CALLERS {
        let mine = own_cube(&s, db);
        let id = s.cellset(db, &foreign());
        // (r1, w) and (r3, w): ruled in b, whatever the caller's C says.
        for ordinal in [4, 10] {
            let (status, v) = patch(&s, db, &id, ordinal, json!(5));
            assert!((400..500).contains(&status), "{db} {ordinal}: {status} {v}");
            let (status, v) = update(&s, db, &id, ordinal, json!(5));
            assert!((400..500).contains(&status), "{db} {ordinal}: {status} {v}");
        }
        assert_eq!(b_cells(&s), before, "{db}");
        assert_eq!(own_cube(&s, db), mine, "{db}");
        // (r1, v): not ruled in b ("shuffled" and "small" rule it at home).
        assert_eq!(patch(&s, db, &id, 3, json!(1)).0, 204, "{db}");
    }
}

#[test]
fn a_spread_through_the_cellset_goes_over_the_other_databases_leaves() {
    let s = matrix(&CALLERS);
    for db in CALLERS {
        let mine = own_cube(&s, db);
        let id = s.cellset(db, &foreign());
        // (Total, v) is 6 over 1, 2, 3: proportionally to 60, then back.
        let (status, v) = patch(&s, db, &id, 0, json!("P60"));
        assert_eq!(status, 204, "{db}: {v}");
        let cells = b_cells(&s);
        assert_eq!((&cells[0], &cells[2], &cells[4]), (&json!(10), &json!(20), &json!(30)), "{db}");
        let (status, v) = update(&s, db, &id, 0, json!("P6"));
        assert_eq!(status, 204, "{db}: {v}");
        let cells = b_cells(&s);
        assert_eq!((&cells[0], &cells[2], &cells[4]), (&json!(1), &json!(2), &json!(3)), "{db}");
        // A leaf: repeated to itself.
        assert_eq!(patch(&s, db, &id, 3, json!("R1")).0, 204, "{db}");
        // A ruled total is no spread target ((Total, w)).
        let (status, v) = patch(&s, db, &id, 1, json!("P60"));
        assert!((400..500).contains(&status), "{db}: {status} {v}");
        assert_eq!(own_cube(&s, db), mine, "{db}: its own C changed");
    }
}

/// The caller's holds are kept in the other database: a leaf held through
/// one cellset is left alone by a spread through another, there, and the
/// caller's own cube of the same name holds nothing.
#[test]
fn a_hold_through_the_cellset_holds_the_other_databases_cell() {
    let s = matrix(&CALLERS);
    for db in CALLERS {
        let id = s.cellset(db, &foreign());
        assert_eq!(patch(&s, db, &id, 3, json!("H")).0, 204, "{db}");
        let id = s.cellset(db, &foreign());
        assert_eq!(patch(&s, db, &id, 0, json!("P12")).0, 204, "{db}");
        // r1 held at 1; 11 over r2, r3 in proportion 2:3.
        let cells = b_cells(&s);
        assert_eq!((&cells[0], &cells[2], &cells[4]), (&json!(1), &json!(4.4), &json!(6.6000000000000005)), "{db}");
        // Released, and back to 1, 2, 3.
        assert_eq!(patch(&s, db, &id, 3, json!("RH")).0, 204, "{db}");
        for (o, v) in [(3, 1), (6, 2), (9, 3)] {
            assert_eq!(patch(&s, db, &id, o, json!(v)).0, 204, "{db}");
        }
        // Nothing held of the caller's own C.
        if db == "same" {
            let id = s.cellset(db, &format!("{QUERY}[C]"));
            assert_eq!(patch(&s, db, &id, 0, json!("P60")).0, 204);
            let here =
                s.values(db, "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 1 FROM [C]");
            assert_eq!(here, [json!(10), json!(20), json!(30)]);
        }
    }
}

/// A cellset kept while the other database's cube is deleted and made
/// again, of other elements or dimensions: read again it is what it was;
/// a write through it is refused and changes no cell of the new cube.
#[test]
fn a_cellset_of_a_cube_made_again_there_writes_nothing() {
    for (what, remake) in [
        // R again with as many elements and more (other names, same ids).
        ("R of more elements", &[("R", "n0 n1 n2 n3 n4 n5")][..]),
        // R again with fewer (the old ids run past the new ones).
        ("R of one element", &[("R", "n0")][..]),
    ] {
        let s = matrix(&["same", "none"]);
        let mut ids: Vec<(&str, String)> = ["same", "none"].iter().map(|db| (*db, s.cellset(db, &foreign()))).collect();
        // (And b's own: its writes alike. What its first reader works out of
        // a cube made again is not this test's: values only.)
        ids.push(("b", s.cellset("b", &format!("{QUERY}[C]"))));
        let (_, before) = s.cells("same", &foreign(), PROPS);
        s.ok("b", "DELETE", "Cubes('C')", Value::Null);
        for (d, elements) in remake {
            s.ok("b", "DELETE", &format!("Dimensions('{d}')"), Value::Null);
            s.dim("b", d, elements, "");
        }
        s.cube("b", "C", &["R", "M"]);
        let probe = "SELECT {[M].[M].[v], [M].[M].[w], [M].[M].[p]} ON 0, {[R].[R].Members} ON 1 FROM [C]";
        let fresh = s.values("b", probe);
        for (db, id) in &ids {
            let props = if *db == "b" { "Ordinal,Value" } else { PROPS };
            let (status, v) = s.call(db, "GET", &format!("Cellsets('{id}')/Cells?$select={props}"), Value::Null);
            assert_eq!(status, 200, "{what} {db}: {v}");
            let want: Vec<Value> = before
                .iter()
                .map(|c| {
                    Value::Object(
                        c.as_object()
                            .unwrap()
                            .iter()
                            .filter(|(k, _)| props.split(',').any(|p| p == *k))
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect(),
                    )
                })
                .collect();
            assert_eq!(v["value"].as_array().unwrap(), &want, "{what} {db}");
            for (ordinal, value) in [(3, json!(5)), (6, json!(6)), (9, json!(7)), (0, json!("P60")), (5, json!("Yes"))]
            {
                let (status, v) = patch(&s, db, id, ordinal, value.clone());
                assert!((400..500).contains(&status), "{what} {db} {ordinal} {value}: {status} {v}");
                let (status, v) = update(&s, db, id, ordinal, value.clone());
                assert!((400..500).contains(&status), "{what} {db} {ordinal} {value}: {status} {v}");
            }
            assert_eq!(s.values("b", probe), fresh, "{what} {db}: the new cube was written");
        }
    }
}

/// A write through a cellset of another database's cube inside an atomic
/// group of a `$batch` (a change set of the caller's database), whose
/// other request fails: undone with the group, as a write to the caller's
/// own cube is, or refused; never left in the other database alone.
#[test]
fn a_write_there_in_a_change_set_that_fails_is_not_kept() {
    let s = matrix(&["same"]);
    let there = s.cellset("same", &foreign());
    let here = s.cellset("same", &format!("{QUERY}[C]"));
    let json_header = json!({ "Content-Type": "application/json" });
    let w = |id: &str, cs: &str, ordinal: u64, value: Value| json!({ "id": id, "atomicityGroup": "g", "method": "PATCH", "url": format!("Cellsets('{cs}')/Cells"), "headers": json_header, "body": [{ "Ordinal": ordinal, "Value": value }] });
    let bad = json!({ "id": "bad", "atomicityGroup": "g", "method": "DELETE", "url": "Dimensions('Nope')" });
    let v = s.ok(
        "same",
        "POST",
        "$batch",
        json!({ "requests": [w("1", &there, 3, json!(55)), w("2", &here, 3, json!(66)), bad] }),
    );
    let first = v["responses"].as_array().unwrap().iter().find(|r| r["id"] == "1").unwrap();
    assert!(first["status"].as_i64().unwrap() >= 400, "{v}");
    let here_now = s.values("same", "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]");
    assert_eq!(here_now, [json!(100)], "the caller's own write was undone");
    assert_eq!(b_cells(&s)[0], json!(1), "the write to b was kept: {v}");
    // Alone in its group: refused all the same (it cannot be undone).
    let v = s.ok("same", "POST", "$batch", json!({ "requests": [w("1", &there, 3, json!(55))] }));
    assert_eq!(v["responses"][0]["status"], 400, "{v}");
    assert_eq!(b_cells(&s)[0], json!(1));
    // Outside a group: written.
    let mut alone = w("1", &there, 3, json!(55));
    alone.as_object_mut().unwrap().remove("atomicityGroup");
    let v = s.ok("same", "POST", "$batch", json!({ "requests": [alone] }));
    assert_eq!(v["responses"][0]["status"], 204, "{v}");
    assert_eq!(b_cells(&s)[0], json!(55));
}
