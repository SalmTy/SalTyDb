//! Two databases of one server with cubes, dimensions, elements,
//! attributes, subsets, views, rules, picklists and processes of the same
//! names and other data, read in turns and edited one at a time: each
//! answer is its own database's, whatever the other read or changed
//! before it.

use super::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use serde_json::{json, Value};

pub const E: &str = "east";
pub const W: &str = "west";
pub const VW: &str =
    "SELECT {[M].[M].[v], [M].[M].[w]} ON 0, {[R].[R].[Tot], [R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 1 FROM [C]";

/// `east` and `west`, each with C (R x M) and Mults (Mk x M):
/// - east: R in the order Tot, r1, r2, r3, Tot = r1 + r2 + r3; v of r_k is
///   k; w = v * Mults (2);
/// - west: R in the order r3, r2, r1, Tot (other ids), Tot = r1 - r2 + r3 * 2;
///   v of r_k is 100 k; w = v * Mults (3); its members in the order Tot,
///   r3, r2, r1.
pub fn twins(secured: bool) -> Server {
    let s = Server::start(&[E, W], secured);
    s.dim(E, "R", "Tot:C r1 r2 r3", "Tot>r1 Tot>r2 Tot>r3");
    s.dim(W, "R", "r3 r2 r1 Tot:C", "Tot>r3*2 Tot>r2*-1 Tot>r1");
    for (db, scale, rate) in [(E, 1, 2), (W, 100, 3)] {
        s.dim(db, "M", "v w p:S", "");
        s.cube(db, "C", &["R", "M"]);
        s.dim(db, "Mk", "rate", "");
        s.cube(db, "Mults", &["Mk", "M"]);
        s.put(db, "Mults", &["rate", "v"], json!(rate));
        s.rules(db, "C", "['w'] = N: ['v'] * DB('Mults', 'rate', 'v');");
        for k in 1..=3 {
            s.put(db, "C", &[&format!("r{k}"), "v"], json!(k * scale));
        }
    }
    s
}

pub fn east_values() -> Vec<Value> {
    // Tot v, w; r1 v, w; r2; r3.
    [6, 12, 1, 2, 2, 4, 3, 6].iter().map(|v| json!(v)).collect()
}

pub fn west_values() -> Vec<Value> {
    // Tot = 100 - 200 + 600 = 500; w = 3 v (Tot of w: 300 - 600 + 1800).
    [500, 1500, 100, 300, 200, 600, 300, 900].iter().map(|v| json!(v)).collect()
}

/// Values, rule values and totals of the cubes of one name: each
/// database's own, in turns.
#[test]
fn values_rules_and_totals_are_each_databases_own_in_turns() {
    let s = twins(false);
    for _ in 0..3 {
        assert_eq!(s.values(E, VW), east_values());
        assert_eq!(s.values(W, VW), west_values());
    }
}

/// A cell written in one database: the other's cell of the same names,
/// its rule and its total stay.
#[test]
fn a_cell_written_in_one_leaves_the_other() {
    let s = twins(false);
    assert_eq!(s.values(W, VW), west_values());
    s.put(E, "C", &["r1", "v"], json!(10));
    let mut want = east_values();
    want[0] = json!(15);
    want[1] = json!(30);
    want[2] = json!(10);
    want[3] = json!(20);
    assert_eq!(s.values(E, VW), want);
    assert_eq!(s.values(W, VW), west_values());
}

/// A lookup cube of the same name written in one database: the rules of
/// that database read the new rate, the other's the old.
#[test]
fn a_lookup_cube_written_in_one_changes_its_rules_alone() {
    let s = twins(false);
    assert_eq!(s.values(E, VW), east_values());
    assert_eq!(s.values(W, VW), west_values());
    s.put(W, "Mults", &["rate", "v"], json!(5));
    assert_eq!(s.values(E, VW), east_values());
    let w = s.values(W, VW);
    assert_eq!((w[1].clone(), w[3].clone()), (json!(2500), json!(500)));
}

/// Rules edited in one database: the other's of the same cube name are
/// as they were.
#[test]
fn rules_edited_in_one_leave_the_other() {
    let s = twins(false);
    assert_eq!(s.values(E, VW), east_values());
    assert_eq!(s.values(W, VW), west_values());
    s.rules(E, "C", "['w'] = N: ['v'] + 1;");
    let e = s.values(E, VW);
    assert_eq!((e[3].clone(), e[1].clone()), (json!(2), json!(9)));
    assert_eq!(s.values(W, VW), west_values());
    s.rules(W, "C", "");
    let w = s.values(W, VW);
    assert_eq!((w[3].clone(), w[1].clone()), (Value::Null, Value::Null), "{w:?}");
    let e = s.values(E, VW);
    assert_eq!((e[3].clone(), e[1].clone()), (json!(2), json!(9)));
}

/// An element added to one database's R: its members are the new ones,
/// the other's as they were.
#[test]
fn an_element_added_in_one_leaves_the_others_members() {
    let s = twins(false);
    let all = "SELECT {[M].[M].[v]} ON 0, {[R].[R].Members} ON 1 FROM [C]";
    assert_eq!(s.rows_as(E, None, all, 1), ["Tot", "r1", "r2", "r3"]);
    assert_eq!(s.rows_as(W, None, all, 1), ["Tot", "r3", "r2", "r1"]);
    s.ok(E, "POST", "Dimensions('R')/Hierarchies('R')/Elements", json!({ "Name": "r4", "Type": "Numeric" }));
    assert_eq!(s.rows_as(E, None, all, 1), ["Tot", "r1", "r2", "r3", "r4"]);
    assert_eq!(s.rows_as(W, None, all, 1), ["Tot", "r3", "r2", "r1"]);
    let v = s.ok(W, "GET", "Dimensions('R')/Hierarchies('R')/Elements?$select=Name", Value::Null);
    assert_eq!(names(&v), ["r3", "r2", "r1", "Tot"]);
    let (st, _) = s.call(W, "GET", "Dimensions('R')/Hierarchies('R')/Elements('r4')", Value::Null);
    assert_eq!(st, 404);
}

/// An element deleted in one database: the other's queries naming it read
/// it as before.
#[test]
fn an_element_deleted_in_one_is_read_in_the_other() {
    let s = twins(false);
    let r2 = "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r2]} ON 1 FROM [C]";
    assert_eq!(s.values(W, r2), [json!(200)]);
    s.ok(E, "DELETE", "Dimensions('R')/Hierarchies('R')/Elements('r2')", Value::Null);
    let (st, _) = s.call(E, "POST", "ExecuteMDX", json!({ "MDX": r2 }));
    assert_eq!(st, 400);
    assert_eq!(s.values(W, r2), [json!(200)]);
    assert_eq!(s.values(W, VW), west_values());
}

/// The members' attributes of the dimensions of one name: each
/// database's own, stored or given by a rule, by the hierarchy, by the
/// query's members and by the query itself.
#[test]
fn attributes_are_each_databases_own() {
    let s = twins(false);
    for db in [E, W] {
        s.attribute(db, "R", "Label");
    }
    s.put(E, "}ElementAttributes_R", &["r1", "Label"], json!("east one"));
    s.put(W, "}ElementAttributes_R", &["r1", "Label"], json!("west one"));
    s.rules(W, "}ElementAttributes_R", "['r2', 'Label'] = S: 'west ruled';");
    let shown = |db: &str| {
        let v = s.ok(db, "GET", "Dimensions('R')/Hierarchies('R')/Elements?$select=Name,Attributes/Label", Value::Null);
        v["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["Name"].as_str().unwrap().to_string(), e["Attributes"]["Label"].clone()))
            .filter(|(_, l)| !l.is_null() && l != "")
            .collect::<Vec<_>>()
    };
    for _ in 0..2 {
        assert_eq!(shown(E), [("r1".to_string(), json!("east one"))]);
        assert_eq!(shown(W), [("r2".to_string(), json!("west ruled")), ("r1".to_string(), json!("west one"))]);
    }
    let mdx = "WITH MEMBER [M].[M].[L] AS [R].[R].CurrentMember.Properties(\"Label\") \
        SELECT {[M].[M].[L]} ON 0, {[R].[R].[r1], [R].[R].[r2]} ON 1 FROM [C]";
    for _ in 0..2 {
        assert_eq!(s.values(E, mdx), [json!("east one"), json!("")]);
        assert_eq!(s.values(W, mdx), [json!("west one"), json!("west ruled")]);
    }
    let path = "ExecuteMDX?$expand=Axes($expand=Tuples($expand=Members($select=Name,Attributes/Label)))";
    let body = json!({ "MDX": "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r2]} ON 1 FROM [C]" });
    let e = s.ok(E, "POST", path, body.clone());
    let w = s.ok(W, "POST", path, body);
    assert_eq!(w["Axes"][1]["Tuples"][0]["Members"][0]["Attributes"]["Label"], json!("west ruled"));
    assert_ne!(e["Axes"][1]["Tuples"][0]["Members"][0]["Attributes"]["Label"], json!("west ruled"));
}

/// Public subsets of one name and other elements: each database's own.
#[test]
fn public_subsets_of_one_name_are_each_databases_own() {
    let s = twins(false);
    s.ok(E, "POST", "Dimensions('R')/Hierarchies('R')/Subsets", json!({ "Name": "S", "Expression": "{[R].[R].[r1]}" }));
    s.ok(
        W,
        "POST",
        "Dimensions('R')/Hierarchies('R')/Subsets",
        json!({ "Name": "S", "Expression": "{[R].[R].[r3], [R].[R].[r2]}" }),
    );
    let mdx = format!("SELECT {{[M].[M].[v]}} ON 0, {} ON 1 FROM [C]", subset_set("R", "S"));
    for _ in 0..2 {
        assert_eq!(s.rows_as(E, None, &mdx, 1), ["r1"]);
        assert_eq!(s.rows_as(W, None, &mdx, 1), ["r3", "r2"]);
    }
    s.ok(E, "DELETE", "Dimensions('R')/Hierarchies('R')/Subsets('S')", Value::Null);
    let (st, _) = s.call(E, "POST", "ExecuteMDX", json!({ "MDX": mdx }));
    assert_eq!(st, 400);
    assert_eq!(s.rows_as(W, None, &mdx, 1), ["r3", "r2"]);
}

/// Public views of one name and other queries: each database runs its
/// own.
#[test]
fn views_of_one_name_are_each_databases_own() {
    let s = twins(false);
    s.ok(E, "POST", "Cubes('C')/Views", mdx_view("V", "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]"));
    s.ok(W, "POST", "Cubes('C')/Views", mdx_view("V", "SELECT {[M].[M].[w]} ON 0, {[R].[R].[r3]} ON 1 FROM [C]"));
    let run = |db: &str| {
        let v = s.ok(
            db,
            "POST",
            &format!("Cubes('C')/Views('V')/{SCHEMA_ALIAS}.Execute?$expand=Cells($select=Value)"),
            Value::Null,
        );
        v["Cells"][0]["Value"].clone()
    };
    for _ in 0..2 {
        assert_eq!(run(E), json!(1));
        assert_eq!(run(W), json!(900));
    }
}

/// Picklists of one element name and other lists: each database's own.
#[test]
fn picklists_of_one_name_are_each_databases_own() {
    let s = twins(false);
    for (db, list) in [(E, "static:Yes:No"), (W, "static:Up:Down:Flat")] {
        s.attribute(db, "M", "Picklist");
        s.put(db, "}ElementAttributes_M", &["p", "Picklist"], json!(list));
    }
    let mdx = "SELECT {[M].[M].[p]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]";
    let list = |db: &str| {
        let v = s.ok(db, "POST", "ExecuteMDX?$expand=Cells($select=PicklistValues)", json!({ "MDX": mdx }));
        v["Cells"][0]["PicklistValues"].clone()
    };
    for _ in 0..2 {
        assert_eq!(list(E), json!(["Yes", "No"]));
        assert_eq!(list(W), json!(["Up", "Down", "Flat"]));
    }
    let id =
        |db: &str| s.ok(db, "POST", "ExecuteMDX?$select=ID", json!({ "MDX": mdx }))["ID"].as_str().unwrap().to_string();
    let (e, w) = (id(E), id(W));
    let write = |db: &str, id: &str, value: &str| {
        s.call(db, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": value }])).0
    };
    assert_eq!(write(E, &e, "Up"), 400, "west's value in east");
    assert_eq!(write(W, &w, "Yes"), 400, "east's value in west");
    assert_eq!(write(E, &e, "Yes"), 204);
    assert_eq!(write(W, &w, "Flat"), 204);
    assert_eq!(s.values(E, mdx), [json!("Yes")]);
    assert_eq!(s.values(W, mdx), [json!("Flat")]);
}

/// A cellset of one database is not found at the other, by any route, nor
/// listed there.
#[test]
fn a_cellset_of_one_database_is_not_found_at_the_other() {
    let s = twins(false);
    let v = s.ok(E, "POST", "ExecuteMDX?$select=ID", json!({ "MDX": VW }));
    let id = v["ID"].as_str().unwrap().to_string();
    for path in [
        format!("Cellsets('{id}')"),
        format!("Cellsets('{id}')/Cells(0)"),
        format!("Cellsets('{id}')/Axes(1)/Tuples"),
        format!("Cellsets('{id}')/Cube"),
    ] {
        let (st, v) = s.call(W, "GET", &path, Value::Null);
        assert_eq!(st, 404, "{path}: {v}");
    }
    let (st, _) = s.call(W, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 2, "Value": 7 }]));
    assert_eq!(st, 404);
    let (st, _) = s.call(W, "DELETE", &format!("Cellsets('{id}')"), Value::Null);
    assert_eq!(st, 404);
    let v = s.ok(W, "GET", "Cellsets?$select=ID", Value::Null);
    assert_eq!(v["value"], json!([]));
    assert_eq!(s.values(W, VW), west_values());
    let v = s.ok(E, "GET", &format!("Cellsets('{id}')/Cells(0)"), Value::Null);
    assert_eq!(v["Value"], json!(6));
}

/// A cellset of one database read again after the other's cell of the
/// same names was written, and written through: its own database's alone.
#[test]
fn a_cellset_of_one_database_writes_and_reads_its_own() {
    let s = twins(false);
    let v = s.ok(E, "POST", "ExecuteMDX?$select=ID", json!({ "MDX": VW }));
    let id = v["ID"].as_str().unwrap().to_string();
    s.put(W, "C", &["r1", "v"], json!(7));
    let v = s.ok(E, "GET", &format!("Cellsets('{id}')/Cells?$select=Value"), Value::Null);
    let got: Vec<Value> = v["value"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect();
    assert_eq!(got, east_values());
    let (st, v) = s.call(E, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 2, "Value": 50 }]));
    assert_eq!(st, 204, "{v}");
    let r1 = "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]";
    assert_eq!(s.values(E, r1), [json!(50)]);
    assert_eq!(s.values(W, r1), [json!(7)]);
}

/// The cube of one name deleted in one database and made again of other
/// dimensions: the other's reads and cellsets are as they were.
#[test]
fn a_cube_made_again_in_one_leaves_the_other() {
    let s = twins(false);
    let props = "Value,Updateable,RuleDerived,Consolidated";
    let v = s.ok(W, "POST", &format!("ExecuteMDX?$expand=Cells($select={props})"), json!({ "MDX": VW }));
    let id = v["ID"].as_str().unwrap().to_string();
    let want = v["Cells"].clone();
    s.ok(E, "DELETE", "Cubes('C')", Value::Null);
    s.dim(E, "K", "k1 k2", "");
    s.cube(E, "C", &["K", "R"]);
    s.put(E, "C", &["k2", "r1"], json!(4));
    assert_eq!(s.values(W, VW), west_values());
    let v = s.ok(W, "GET", &format!("Cellsets('{id}')/Cells?$select={props}"), Value::Null);
    let strip = |v: &Value| -> Vec<Value> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|c| json!([c["Value"], c["Updateable"], c["RuleDerived"], c["Consolidated"]]))
            .collect()
    };
    assert_eq!(strip(&v["value"]), strip(&want));
    let ruled: Vec<bool> = v["value"].as_array().unwrap().iter().map(|c| c["RuleDerived"] == json!(true)).collect();
    assert_eq!(ruled, [false, false, false, true, false, true, false, true], "the rule's leaves");
    let fresh = s.ok(W, "POST", &format!("ExecuteMDX?$expand=Cells($select={props})"), json!({ "MDX": VW }));
    assert_eq!(strip(&fresh["Cells"]), strip(&want));
    assert_eq!(s.values(E, "SELECT {[R].[R].[r1]} ON 0, {[K].[K].[k2]} ON 1 FROM [C]"), [json!(4)]);
}

/// A process of one name in each database writes its own database's
/// cube.
#[test]
fn a_process_of_one_name_runs_in_its_own_database() {
    let s = twins(false);
    for (db, value) in [(E, 41), (W, 42)] {
        s.ok(
            db,
            "POST",
            "Processes",
            json!({ "Name": "Fill", "PrologProcedure": format!("CellPutN({value}, 'C', 'r3', 'v');") }),
        );
    }
    let r3 = "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r3]} ON 1 FROM [C]";
    s.ok(E, "POST", &format!("Processes('Fill')/{SCHEMA_ALIAS}.Execute"), json!({}));
    assert_eq!(s.values(E, r3), [json!(41)]);
    assert_eq!(s.values(W, r3), [json!(300)]);
    s.ok(W, "POST", &format!("Processes('Fill')/{SCHEMA_ALIAS}.Execute"), json!({}));
    assert_eq!(s.values(E, r3), [json!(41)]);
    assert_eq!(s.values(W, r3), [json!(42)]);
}

/// A query of one database reading the other's cube of the same name by a
/// calculated member, run again after the other's cell changed: the
/// value now, beside its own cube's.
#[test]
fn a_calculated_member_of_the_other_database_is_read_anew_each_query() {
    let s = twins(false);
    let mdx = "WITH MEMBER [M].[M].[There] AS [west].[C].([M].[M].[v]) \
        MEMBER [M].[M].[Here] AS [C].([M].[M].[v]) \
        SELECT {[M].[M].[Here], [M].[M].[There]} ON 0, {[R].[R].[r1], [R].[R].[Tot]} ON 1 FROM [C]";
    assert_eq!(s.values(E, mdx), [json!(1), json!(100), json!(6), json!(500)]);
    s.put(W, "C", &["r1", "v"], json!(1000));
    assert_eq!(s.values(E, mdx), [json!(1), json!(1000), json!(6), json!(1400)]);
    s.put(E, "C", &["r1", "v"], json!(5));
    assert_eq!(s.values(E, mdx), [json!(5), json!(1000), json!(10), json!(1400)]);
    // West's own query of its own cube, between.
    assert_eq!(s.values(W, "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]"), [json!(1000)]);
}

/// Each database's own cube, then the other's by name, then its own again:
/// none answers with the cube read before it.
#[test]
fn queries_of_the_cube_here_and_there_in_turns() {
    let s = twins(false);
    let there = VW.replace("FROM [C]", "FROM [west].[C]");
    let back = VW.replace("FROM [C]", "FROM [east].[C]");
    for _ in 0..2 {
        assert_eq!(s.values(E, VW), east_values());
        assert_eq!(s.values(E, &there), west_values());
        assert_eq!(s.values(W, &back), east_values());
        assert_eq!(s.values(W, VW), west_values());
    }
}

/// Sandboxes of one name and one user in both databases: each its own.
#[test]
fn sandboxes_of_one_name_and_user_are_each_databases_own() {
    let s = twins(true);
    for db in [E, W] {
        s.group(db, "G", &["u"]);
        s.grant(db, "}CubeSecurity", &["}Cubes", "}Groups"], &["C", "G"], "WRITE");
        s.grant(db, "}CubeSecurity", &["}Cubes", "}Groups"], &["Mults", "G"], "READ");
        s.ok_by(db, "u", "POST", "Sandboxes", json!({ "Name": "S" }));
    }
    for (db, value) in [(E, 9), (W, 99)] {
        s.ok_by(
            db,
            "u",
            "POST",
            &format!("Cubes('C')/{SCHEMA_ALIAS}.Update?!sandbox=S"),
            json!({ "Cells": [{ "Tuple": ["r2", "v"] }], "Value": value }),
        );
    }
    let r2 = "SELECT {[M].[M].[v], [M].[M].[w]} ON 0, {[R].[R].[r2]} ON 1 FROM [C]";
    for _ in 0..2 {
        assert_eq!(s.values_as(E, Some("u"), "!sandbox=S&", r2), [json!(9), json!(18)]);
        assert_eq!(s.values_as(W, Some("u"), "!sandbox=S&", r2), [json!(99), json!(297)]);
    }
    s.ok_by(W, "u", "DELETE", "Sandboxes('S')", Value::Null);
    assert_eq!(s.values_as(E, Some("u"), "!sandbox=S&", r2), [json!(9), json!(18)]);
    let (st, _) = s.by(W, "u", "POST", "ExecuteMDX?!sandbox=S", json!({ "MDX": r2 }));
    assert!((400..500).contains(&st), "{st}");
}

/// One user name, other groups and other element security in each
/// database: the members shown are each database's for that user.
#[test]
fn one_user_name_sees_each_databases_own_members() {
    let s = twins(true);
    for (db, hidden) in [(E, "r1"), (W, "r3")] {
        s.group(db, "G", &["u"]);
        s.grant(db, "}CubeSecurity", &["}Cubes", "}Groups"], &["C", "G"], "READ");
        s.grant(db, "}CubeSecurity", &["}Cubes", "}Groups"], &["Mults", "G"], "READ");
        for e in ["Tot", "r1", "r2", "r3"] {
            let level = if e == hidden { "NONE" } else { "READ" };
            s.grant(db, "}ElementSecurity_R", &["R", "}Groups"], &[e, "G"], level);
        }
    }
    let all = "SELECT {[M].[M].[v]} ON 0, {[R].[R].Members} ON 1 FROM [C]";
    for _ in 0..2 {
        assert_eq!(s.rows_as(E, Some("u"), all, 1), ["Tot", "r2", "r3"]);
        assert_eq!(s.rows_as(W, Some("u"), all, 1), ["Tot", "r2", "r1"]);
    }
    s.put(E, "}ElementSecurity_R", &["r1", "G"], json!("READ"));
    assert_eq!(s.rows_as(E, Some("u"), all, 1), ["Tot", "r1", "r2", "r3"]);
    assert_eq!(s.rows_as(W, Some("u"), all, 1), ["Tot", "r2", "r1"]);
}

/// Private subsets of one name and one user in both databases, used by a
/// query of the other database's cube: the subset of the database the
/// cube is in.
#[test]
fn a_private_subset_in_a_query_of_the_other_database_is_that_databases() {
    let s = twins(true);
    for db in [E, W] {
        s.group(db, "G", &["u"]);
        for cube in ["C", "Mults"] {
            s.grant(db, "}CubeSecurity", &["}Cubes", "}Groups"], &[cube, "G"], "READ");
        }
    }
    for (db, e) in [(E, "r1"), (W, "r3")] {
        s.ok_by(
            db,
            "u",
            "POST",
            "Dimensions('R')/Hierarchies('R')/PrivateSubsets",
            json!({ "Name": "PS", "Expression": format!("{{[R].[R].[{e}]}}") }),
        );
    }
    let mdx = format!("SELECT {{[M].[M].[v]}} ON 0, {} ON 1 FROM [C]", subset_set("R", "PS"));
    assert_eq!(s.rows_as(E, Some("u"), &mdx, 1), ["r1"]);
    assert_eq!(s.rows_as(W, Some("u"), &mdx, 1), ["r3"]);
}

/// A session subset of one database and a public subset of the same name
/// of the other: a query of the other's cube uses the other's subset.
#[test]
fn a_session_subset_here_is_not_used_by_a_query_there() {
    let s = twins(false);
    s.ok(W, "POST", "Dimensions('R')/Hierarchies('R')/Subsets", json!({ "Name": "X", "Expression": "{[R].[R].[r2]}" }));
    s.ok(
        E,
        "POST",
        &format!("Dimensions('R')/Hierarchies('R')/{SCHEMA_ALIAS}.CreateSessionSubset"),
        json!({ "Subset": { "Name": "X", "Expression": "{[R].[R].[r1]}" } }),
    );
    let here = format!("SELECT {{[M].[M].[v]}} ON 0, {} ON 1 FROM [C]", subset_set("R", "X"));
    assert_eq!(s.rows_as(E, None, &here, 1), ["r1"]);
    let there = here.replace("FROM [C]", "FROM [west].[C]");
    assert_eq!(s.rows_as(E, None, &there, 1), ["r2"]);
    assert_eq!(s.rows_as(W, None, &here, 1), ["r2"]);
}

/// A spreading hold of one database's cell: the other's spread of the same
/// names goes over every leaf.
#[test]
fn a_hold_in_one_database_holds_nothing_in_the_other() {
    let s = twins(false);
    let grid = "SELECT {[M].[M].[v]} ON 0, {[R].[R].[Tot], [R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 1 FROM [C]";
    let id = |db: &str| {
        s.ok(db, "POST", "ExecuteMDX?$select=ID", json!({ "MDX": grid }))["ID"].as_str().unwrap().to_string()
    };
    let patch = |db: &str, id: &str, ordinal: u64, value: Value| {
        let (st, v) =
            s.call(db, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": ordinal, "Value": value }]));
        assert_eq!(st, 204, "{db}: {v}");
    };
    let e = id(E);
    patch(E, &e, 1, json!("H"));
    let leaves = "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 1 FROM [C]";
    // West's Tot is r1 - r2 + 2 r3 = 500: P1000 doubles every leaf.
    let w = id(W);
    patch(W, &w, 0, json!("P1000"));
    assert_eq!(s.values(W, leaves), [json!(200), json!(400), json!(600)]);
    let e = id(E);
    patch(E, &e, 0, json!("P11"));
    assert_eq!(s.values(E, leaves), [json!(1), json!(4), json!(6)]);
}
