//! Spreads, holds and writes of many cells: what a user may not read or
//! write is neither read nor written on the way.

use super::kit::*;
use serde_json::{json, Value};

fn update_cells(s: &Server, who: &str, updates: Value) -> Answer {
    s.by(who, "POST", &act("Cubes('C')", "UpdateCells"), json!({ "Updates": updates }))
}

/// `RP100` at (Tot, w), in proportion to the cells beneath a reference.
fn relative(s: &Server, who: &str, cube: Option<&str>, reference: &[(&str, &str)]) -> Answer {
    let mut u = json!({ "Tuple": ["Tot", "w"], "Value": "RP100", "ReferenceCell@odata.bind": bind(reference) });
    if let Some(c) = cube {
        u["ReferenceCube@odata.bind"] = format!("Cubes('{c}')").into();
    }
    update_cells(s, who, json!([u]))
}

/// The three leaves of a column of cube `C`.
fn leaves(s: &Server, m: &str) -> Vec<Value> {
    ["a", "b", "c"].iter().map(|a| s.cell(a, m)).collect()
}

fn unchanged() -> Vec<Value> {
    vec![json!(10), json!(20), json!(40)]
}

fn nulls() -> Vec<Value> {
    vec![Value::Null; 3]
}

#[test]
fn a_relative_spread_reads_no_reference_at_a_hidden_element() {
    let s = started();
    s.elements("M", "G1", "v:NONE w:WRITE x:READ");
    s.put("C", &["a", "x"], 1);
    s.put("C", &["b", "x"], 3);
    relative(&s, "u1", None, &[("A", "Tot"), ("M", "v")]).refused(404, "278");
    assert_eq!(leaves(&s, "w"), nulls(), "nothing is written in proportion to what u1 may not see");
    // One it reads is spread from.
    relative(&s, "u1", None, &[("A", "Tot"), ("M", "x")]).ok();
    assert_eq!(leaves(&s, "w"), [json!(25), json!(75), Value::Null]);
}

#[test]
fn a_relative_spread_reads_no_reference_cell_hidden_by_cell_security() {
    let s = started();
    s.cells("G1", &[("Tot", "v", "NONE")]);
    relative(&s, "u1", None, &[("A", "Tot"), ("M", "v")]).refused(400, "149");
    assert_eq!(leaves(&s, "w"), nulls());
    s.cells("G1", &[("Tot", "v", "READ")]);
    relative(&s, "u1", None, &[("A", "Tot"), ("M", "v")]).ok();
    assert_eq!(s.cell("Tot", "w").as_f64().unwrap().round(), 100.0);
}

#[test]
fn a_relative_spread_reads_no_hidden_leaf_beneath_its_reference() {
    // The total is u1's to read, one leaf beneath it is not: the spread
    // would write that leaf's own share where u1 reads it.
    let s = started();
    s.cells("G1", &[("a", "v", "NONE")]);
    relative(&s, "u1", None, &[("A", "Tot"), ("M", "v")]).refused(400, "149");
    assert_eq!(leaves(&s, "w"), nulls());
    // (A leaf to read and not to write is no hindrance: it is only read.)
    s.cells("G1", &[("a", "v", "READ")]);
    relative(&s, "u1", None, &[("A", "Tot"), ("M", "v")]).ok();
    assert_ne!(leaves(&s, "w"), nulls());
}

#[test]
fn a_relative_spread_finds_a_hidden_reference_cube_no_more_than_a_missing_one() {
    let s = started();
    s.cube("Pay", &["A", "M"]);
    s.put("Pay", &["b", "v"], 5);
    s.rights("}CubeSecurity", "G1", "C:WRITE");
    let hidden = relative(&s, "u1", Some("Pay"), &[("A", "Tot"), ("M", "v")]);
    let missing = relative(&s, "u1", Some("Nope"), &[("A", "Tot"), ("M", "v")]);
    hidden.refused(404, "278");
    assert_eq!(hidden.text.replace("Pay", "Nope"), missing.text);
    s.rights("}CubeSecurity", "G1", "Pay:READ");
    relative(&s, "u1", Some("Pay"), &[("A", "Tot"), ("M", "v")]).ok();
    assert_eq!(leaves(&s, "w"), [Value::Null, json!(100), Value::Null]);
}

#[test]
fn a_relative_spread_by_a_cellset_reads_no_hidden_reference() {
    let s = started();
    s.elements("M", "G1", "v:NONE w:WRITE x:READ");
    s.put("C", &["b", "x"], 3);
    let id = s.cellset("u1", "SELECT {[M].[M].[w]} ON 0, {[A].[A].[Tot]} ON 1 FROM [C]");
    let path = act(&format!("Cellsets('{id}')"), "Update");
    let from = |m: &str| json!({ "BeginOrdinal": 0, "Value": "RP100", "ReferenceCell@odata.bind": bind(&[("A", "Tot"), ("M", m)]) });
    s.by("u1", "POST", &path, from("v")).refused(404, "278");
    assert_eq!(leaves(&s, "w"), nulls());
    s.by("u1", "POST", &path, from("x")).ok();
    assert_eq!(leaves(&s, "w"), [Value::Null, json!(100), Value::Null]);
}

#[test]
fn a_spread_into_a_total_to_read_is_refused() {
    let s = started();
    s.elements("A", "G1", "Tot:READ a:WRITE b:WRITE c:WRITE");
    s.write("u1", "C", &["Tot", "v"], "P140").refused(400, "149");
    assert_eq!(leaves(&s, "v"), unchanged());
    s.write("u1", "C", &["a", "v"], 11).ok();
    s.elements("A", "G1", "Tot:WRITE");
    s.write("u1", "C", &["Tot", "v"], "P142").ok();
    assert_eq!(s.cell("a", "v"), 22);
}

#[test]
fn a_spread_into_a_hidden_total_finds_no_element() {
    let s = started();
    s.elements("A", "G1", "Tot:NONE a:WRITE b:WRITE c:WRITE");
    update_cells(&s, "u1", json!([{ "Tuple": ["Tot", "v"], "Value": "P140" }])).refused(404, "278");
    assert_eq!(leaves(&s, "v"), unchanged());
    update_cells(&s, "u1", json!([{ "Tuple": ["a", "v"], "Value": "P14" }])).ok();
    assert_eq!(s.cell("a", "v"), 14);
}

#[test]
fn a_spread_into_a_total_cell_security_gives_to_read_is_refused() {
    let s = started();
    s.cells("G1", &[("Tot", "v", "READ")]);
    s.write("u1", "C", &["Tot", "v"], "P140").refused(400, "149");
    assert_eq!(leaves(&s, "v"), unchanged());
    s.write("u1", "C", &["Tot", "w"], "P30").ok();
    assert_eq!(s.cell("Tot", "w"), 30);
}

#[test]
fn a_cellset_spreads_into_no_cell_it_shows_read_only() {
    let s = started();
    s.cells("G1", &[("Tot", "v", "READ")]);
    let q = "SELECT {[M].[M].[v], [M].[M].[w]} ON 0, {[A].[A].[Tot]} ON 1 FROM [C]";
    let id = s.cellset("u1", q);
    let shown = s.get("u1", &format!("Cellsets('{id}')/Cells?$select=Ordinal,Updateable"));
    assert_eq!(shown.body["value"][0]["Updateable"], 268435713, "{}", shown.text);
    let write =
        |n: u32| s.by("u1", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": n, "Value": "P30" }]));
    write(0).refused(400, "149");
    assert_eq!(leaves(&s, "v"), unchanged());
    write(1).ok();
    assert_eq!(s.cell("Tot", "w"), 30);
}

#[test]
fn a_locked_total_takes_no_spread_from_anyone() {
    // Locks hold administrators too; the leaf beneath is not locked.
    let s = started();
    s.admin("POST", &act(&format!("{}/Elements('Tot')", hier("A")), "Lock"), Value::Null);
    for who in ["u1", ADMIN] {
        s.write(who, "C", &["Tot", "v"], "P140").refused(400, "149");
    }
    s.write("u1", "C", &["a", "v"], 11).ok();
    assert_eq!(leaves(&s, "v"), [json!(11), json!(20), json!(40)]);
}

#[test]
fn an_overlay_on_a_total_holds_users_and_not_administrators() {
    let s = started();
    s.run("SecurityOverlayCreateGlobalDefault('C','1:1'); SecurityOverlayGlobalLockCell(1,'C','Tot','v');");
    s.write("u1", "C", &["Tot", "v"], "P140").refused(400, "149");
    s.write("u1", "C", &["a", "v"], 11).ok();
    s.write(ADMIN, "C", &["Tot", "v"], "P142").ok();
    assert_eq!(s.cell("a", "v"), 22);
}

#[test]
fn a_spread_over_a_leaf_to_read_writes_none_of_the_others() {
    // The compatibility table: a leaf at READ or NONE under the total
    // refuses the spread (400, 149), all of it.
    let s = started();
    s.elements("A", "G1", "Tot:WRITE a:READ b:WRITE c:WRITE");
    s.write("u1", "C", &["Tot", "v"], "P140").refused(400, "149");
    assert_eq!(leaves(&s, "v"), unchanged());
    s.write("u1", "C", &["b", "v"], "P21").ok();
    assert_eq!(s.cell("b", "v"), 21);
}

#[test]
fn a_spread_over_a_hidden_leaf_is_refused_without_its_name() {
    let s = secretum();
    for code in ["P20", "S20", "C", "P%50"] {
        s.write("u1", "D", &["All", "v"], code).silent_of("Secretum").refused(400, "149");
    }
    let stored = |p: &str| s.cell_of(ADMIN, "D", &[("P", p), ("M", "v")]);
    assert_eq!((stored("north"), stored("Secretum")), (json!(5), json!(5)));
    s.write("u1", "D", &["north", "v"], "P20").ok();
    assert_eq!(stored("north"), 20);
}

#[test]
fn a_spread_reaches_a_hidden_leaf_only_where_it_would_write_it() {
    // A scaled total writes its populated leaves alone: a hidden leaf that
    // holds nothing is not written, and does not refuse it.
    let s = c_hidden();
    s.put("C", &["a", "w"], 5);
    s.write("u1", "C", &["Tot", "w"], "P20").ok();
    assert_eq!(leaves(&s, "w"), [json!(20), Value::Null, Value::Null]);
    // Where every leaf is empty it would go to all of them.
    s.write("u1", "C", &["Tot", "x"], "P30").refused(400, "149");
    assert_eq!(leaves(&s, "x"), nulls());
}

#[test]
fn a_held_total_moves_no_change_to_a_hidden_leaf() {
    // A leaf written under a held total is made up for by the others, a
    // hidden one among them: refused, without its name.
    let s = secretum();
    s.write("u1", "D", &["All", "v"], "HC").ok();
    s.write("u1", "D", &["north", "v"], 7).silent_of("Secretum").refused(400, "149");
    s.write("u1", "D", &["All", "v"], "RC").ok();
    s.write("u1", "D", &["north", "v"], 7).ok();
}

#[test]
fn a_list_of_writes_is_made_whole_or_not_at_all() {
    let s = started();
    s.elements("A", "G1", "Tot:WRITE a:WRITE b:READ c:WRITE");
    let list = |b: &str| json!([{ "Tuple": ["a", "v"], "Value": 1 }, { "Tuple": [b, "v"], "Value": 2 }]);
    update_cells(&s, "u1", list("b")).refused(400, "149");
    assert_eq!(leaves(&s, "v"), unchanged());
    update_cells(&s, "u1", list("c")).ok();
    assert_eq!(leaves(&s, "v"), [json!(1), json!(20), json!(2)]);
}

const LEAVES: &str = "SELECT {[A].[A].[a], [A].[A].[b], [A].[A].[c]} ON 0 FROM [C]";

/// The hold `Updateable` shows on (a, v): 0x100 none, 0x200 a leaf's.
fn hold_on_a(s: &Server) -> u64 {
    let r = s.mdx("u1", "$expand=Cells($select=Updateable)", LEAVES);
    r.body["Cells"][0]["Updateable"].as_u64().unwrap() & 0xF00
}

#[test]
fn a_hold_sent_with_a_refused_write_is_not_kept() {
    let s = started();
    s.elements("A", "G1", "Tot:WRITE a:WRITE b:READ c:WRITE");
    let send = |b: &str| {
        update_cells(&s, "u1", json!([{ "Tuple": ["a", "v"], "Value": "H" }, { "Tuple": [b, "v"], "Value": 5 }]))
    };
    send("b").refused(400, "149");
    assert_eq!(hold_on_a(&s), 0x100, "none of the updates is made");
    send("c").ok();
    assert_eq!(hold_on_a(&s), 0x200);
}

#[test]
fn a_cellsets_hold_sent_with_a_refused_write_is_not_kept() {
    let s = started();
    s.elements("A", "G1", "Tot:WRITE a:WRITE b:READ c:WRITE");
    let id = s.cellset("u1", LEAVES);
    let send = |n: u32| {
        let two = json!({ "Updates": [{ "Ordinal": 0, "Value": "H" }, { "Ordinal": n, "Value": 5 }] });
        s.by("u1", "POST", &act(&format!("Cellsets('{id}')"), "UpdateCells"), two)
    };
    send(1).refused(400, "149");
    assert_eq!(hold_on_a(&s), 0x100, "none of the updates is made");
    send(2).ok();
    assert_eq!(hold_on_a(&s), 0x200);
}

#[test]
fn a_hidden_element_is_held_no_more_than_a_missing_one() {
    let s = c_hidden();
    let hidden = s.write("u1", "C", &["c", "v"], "H");
    let missing = s.write("u1", "C", &["nope", "v"], "H");
    hidden.refused(404, "278");
    assert_eq!(hidden.text.replace("'c'", "'nope'"), missing.text);
    s.write("u1", "C", &["a", "v"], "H").ok();
    assert_eq!(hold_on_a(&s), 0x200);
}

#[test]
fn a_spread_that_would_write_nothing_is_refused_as_any_write() {
    // `C` on an empty total writes no cell: a refusal only where there is
    // something to clear tells which cells hold something.
    let s = started();
    s.rights("}CubeSecurity", "G1", "C:READ");
    for m in ["v", "w"] {
        s.write("u1", "C", &["Tot", m], "C").refused(400, "144");
    }
    s.rights("}CubeSecurity", "G1", "C:WRITE");
    s.write("u1", "C", &["Tot", "w"], "C").ok();
    s.put("}ClientProperties", &["u1", "ReadOnlyUser"], 1);
    for m in ["v", "w"] {
        s.write("u1", "C", &["Tot", m], "C").refused(400, "179");
    }
}

#[test]
fn a_hidden_total_does_not_tell_whether_it_holds_anything() {
    let s = started();
    s.elements("A", "G1", "Tot:NONE a:WRITE b:WRITE c:WRITE");
    // (v holds values, w none: the code needs a populated leaf.)
    let full = s.write("u1", "C", &["Tot", "v"], "LS9");
    let empty = s.write("u1", "C", &["Tot", "w"], "LS9");
    full.refused(404, "278");
    assert_eq!(full.text, empty.text);
    s.write("u1", "C", &["a", "v"], "P9").ok();
    assert_eq!(s.cell("a", "v"), 9);
}

#[test]
fn a_value_outside_the_picklist_of_a_hidden_element_finds_no_element() {
    let s = c_hidden();
    s.attribute("A", "Picklist", "String");
    for e in ["a", "c"] {
        s.put("}ElementAttributes_A", &[e, "Picklist"], "static:x:y");
    }
    for value in ["x", "other"] {
        s.write("u1", "C", &["c", "s"], value).refused(404, "278");
    }
    s.write("u1", "C", &["a", "s"], "other").refused(400, "285");
    s.write("u1", "C", &["a", "s"], "x").ok();
}

fn capability(s: &Server, feature: &str, group: &str, what: &str) {
    s.put("}Capabilities", &[feature, "EXECUTE", group], what);
}

#[test]
fn a_cellset_spreads_only_with_the_capability() {
    let s = started();
    capability(&s, "Allow Spreading", "G1", "DENY");
    let id = s.cellset("u1", LEAVES);
    let by = |method: &str, path: String, body: Value| s.by("u1", method, &path, body);
    for code in ["P100", "R>5"] {
        let one = json!({ "Ordinal": 0, "Value": code });
        let answers = [
            by("POST", act(&format!("Cellsets('{id}')"), "UpdateCells"), json!({ "Updates": [one] })),
            by("PATCH", format!("Cellsets('{id}')/Cells"), json!([one])),
            by("PATCH", format!("Cellsets('{id}')/Cells(0)"), json!({ "Value": code })),
        ];
        for r in answers {
            r.refused(403, "63");
            assert!(r.text.contains("CapabilityDenied: Allow Spreading"), "{}", r.text);
        }
    }
    assert_eq!(leaves(&s, "v"), unchanged());
    by("PATCH", format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": 11 }])).ok();
    assert_eq!(s.cell("a", "v"), 11);
}

#[test]
fn a_spreading_code_into_a_total_needs_allow_spreading() {
    let s = started();
    capability(&s, "Allow Spreading", "G1", "DENY");
    for code in ["P140", "C"] {
        s.write("u1", "C", &["Tot", "v"], code).refused(403, "63");
    }
    assert_eq!(leaves(&s, "v"), unchanged());
    s.write("u1", "C", &["a", "v"], 11).ok();
    capability(&s, "Allow Spreading", "G1", "GRANT");
    s.write("u1", "C", &["Tot", "v"], "P142").ok();
}

#[test]
fn a_leaf_is_cleared_without_the_capability_to_spread() {
    // An empty value is no spreading code.
    let s = started();
    capability(&s, "Allow Spreading", "G1", "DENY");
    s.write("u1", "C", &["a", "v"], "P5").refused(403, "63");
    s.write("u1", "C", &["a", "v"], Value::Null).ok();
    assert_eq!(leaves(&s, "v"), [Value::Null, json!(20), json!(40)]);
}

#[test]
fn a_groups_grant_gives_what_anothers_deny_takes_away() {
    let s = started();
    capability(&s, "Allow Spreading", "G1", "DENY");
    s.group("G2");
    s.user("both", &["G1", "G2"]);
    s.write("both", "C", &["a", "v"], "P5").refused(403, "63");
    capability(&s, "Allow Spreading", "G2", "GRANT");
    s.write("both", "C", &["a", "v"], "P5").ok();
    s.write("u1", "C", &["a", "v"], "P6").refused(403, "63");
    assert_eq!(s.cell("a", "v"), 5);
}

/// The body of `saltydb.LoadCells`: numbers at (A, M).
pub fn load(cells: &[(&str, &str, f64)]) -> Vec<u8> {
    let mut out = b"SDLC\x01".to_vec();
    out.extend(2u32.to_le_bytes());
    for d in 0..2 {
        out.extend((cells.len() as u32).to_le_bytes());
        for c in cells {
            let n = if d == 0 { c.0 } else { c.1 };
            out.extend((n.len() as u32).to_le_bytes());
            out.extend(n.as_bytes());
        }
    }
    out.extend((cells.len() as u32).to_le_bytes());
    for (i, c) in cells.iter().enumerate() {
        out.extend((i as u32).to_le_bytes());
        out.extend((i as u32).to_le_bytes());
        out.push(0);
        out.extend(c.2.to_le_bytes());
    }
    out
}

fn load_by(s: &Server, who: &str, cells: &[(&str, &str, f64)]) -> Answer {
    let octets = [("Content-Type", "application/octet-stream")];
    s.raw(who, &octets, "POST", "Cubes('C')/saltydb.LoadCells", &load(cells))
}

#[test]
fn cells_loaded_at_once_follow_the_rights_of_each() {
    let s = started();
    s.elements("A", "G1", "Tot:WRITE a:WRITE b:READ c:NONE");
    load_by(&s, "u1", &[("a", "v", 1.0), ("c", "v", 2.0)]).refused(404, "278");
    load_by(&s, "u1", &[("a", "v", 1.0), ("b", "v", 2.0)]).refused(400, "149");
    assert_eq!(leaves(&s, "v"), unchanged());
    load_by(&s, "u1", &[("a", "v", 1.0), ("a", "w", 2.0)]).ok();
    assert_eq!((s.cell("a", "v"), s.cell("a", "w")), (json!(1), json!(2)));
    s.rights("}CubeSecurity", "G1", "C:READ");
    load_by(&s, "u1", &[("a", "v", 3.0)]).refused(400, "144");
}

/// Values loaded at once are not held to picklists, as those of a process are
/// not (docs/rest-api.md says so); a cube's update is.
#[test]
fn cells_loaded_at_once_are_not_held_to_picklists() {
    let s = started();
    s.admin("POST", &format!("{}/ElementAttributes", hier("M")), json!({ "Name": "Picklist", "Type": "String" }));
    s.put("}ElementAttributes_M", &["v", "Picklist"], "static:5:7");
    s.write("u1", "C", &["a", "v"], 6).refused(400, "243");
    assert_eq!(leaves(&s, "v"), unchanged());
    load_by(&s, "u1", &[("a", "v", 6.0)]).ok();
    assert_eq!(s.cell("a", "v"), 6);
}

#[test]
fn a_read_only_user_writes_by_no_route() {
    let s = started();
    s.by("u1", "POST", "Sandboxes", json!({ "Name": "mine" })).ok();
    let id = s.cellset("u1", LEAVES);
    let update = json!({ "Cells": [{ "Tuple": ["a", "v"] }], "Value": 1 });
    let try_all = || {
        vec![
            s.write("u1", "C", &["a", "v"], 1),
            s.by("u1", "POST", &format!("{}?!sandbox=mine", act("Cubes('C')", "Update")), update.clone()),
            s.by("u1", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": 1 }])),
            load_by(&s, "u1", &[("a", "v", 1.0)]),
            s.by("u1", "POST", "Annotations", note("n", &[("A", "a"), ("M", "v")])),
        ]
    };
    s.put("}ClientProperties", &["u1", "ReadOnlyUser"], 1);
    for (i, r) in try_all().iter().enumerate() {
        assert_eq!((r.status, r.code()), (400, "179"), "route {i}: {}", r.text);
    }
    assert_eq!(s.cell("a", "v"), 10);
    s.put("}ClientProperties", &["u1", "ReadOnlyUser"], 0);
    for (i, r) in try_all().iter().enumerate() {
        assert!(r.status < 300, "route {i}: {} {}", r.status, r.text);
    }
}
