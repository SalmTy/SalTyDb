//! One query read by users of other rights, one after another and again
//! after one group's rights changed: the members, cells, flags, picklists
//! and listings each is shown are their own, whoever read before them.

use super::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use serde_json::{json, Value};

pub const D: &str = "d";
pub const ROWS: &str = "SELECT {[M].[M].[v]} ON 0, {[R].[R].Members} ON 1 FROM [C]";

/// `d`: C (R x M), Tot = r1 + r2 + r3, v of r_k is k, w = v * 10 by a
/// rule, p a text element whose picklist is R's elements. Users a1 (group
/// GA: sees Tot, r1, r2; writes C) and b1 (group GB: sees Tot, r2, r3;
/// reads C).
pub fn model() -> Server {
    let s = Server::start(&[D], true);
    s.dim(D, "R", "Tot:C r1 r2 r3", "Tot>r1 Tot>r2 Tot>r3");
    s.dim(D, "M", "v w p:S", "");
    s.cube(D, "C", &["R", "M"]);
    s.rules(D, "C", "['w'] = N: ['v'] * 10;");
    for k in 1..=3 {
        s.put(D, "C", &[&format!("r{k}"), "v"], json!(k));
    }
    s.attribute(D, "M", "Picklist");
    s.put(D, "}ElementAttributes_M", &["p", "Picklist"], json!("dimension:R"));
    s.attribute(D, "R", "Label");
    for (e, l) in [("r1", "one"), ("r2", "two"), ("r3", "three")] {
        s.put(D, "}ElementAttributes_R", &[e, "Label"], json!(l));
    }
    s.group(D, "GA", &["a1"]);
    s.group(D, "GB", &["b1"]);
    let cubes = ["}Cubes", "}Groups"];
    s.grant(D, "}CubeSecurity", &cubes, &["C", "GA"], "WRITE");
    s.grant(D, "}CubeSecurity", &cubes, &["C", "GB"], "READ");
    let es = ["R", "}Groups"];
    for (group, seen) in [("GA", ["Tot", "r1", "r2"]), ("GB", ["Tot", "r2", "r3"])] {
        for e in ["Tot", "r1", "r2", "r3"] {
            let level = if seen.contains(&e) { "WRITE" } else { "NONE" };
            s.grant(D, "}ElementSecurity_R", &es, &[e, group], level);
        }
    }
    s
}

pub fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// The members of R each user is shown, in turns, by a query and by the
/// hierarchy's listing.
#[test]
fn the_members_shown_are_each_readers_own_in_turns() {
    let s = model();
    for _ in 0..2 {
        assert_eq!(s.rows_as(D, Some("a1"), ROWS, 1), strs(&["Tot", "r1", "r2"]));
        assert_eq!(s.rows_as(D, Some("b1"), ROWS, 1), strs(&["Tot", "r2", "r3"]));
        assert_eq!(s.rows_as(D, None, ROWS, 1), strs(&["Tot", "r1", "r2", "r3"]));
    }
    for (user, want) in [("a1", ["Tot", "r1", "r2"]), ("b1", ["Tot", "r2", "r3"]), ("a1", ["Tot", "r1", "r2"])] {
        let v = s.ok_by(D, user, "GET", "Dimensions('R')/Hierarchies('R')/Members?$select=Name", Value::Null);
        assert_eq!(names(&v), strs(&want), "{user}");
        let v = s.ok_by(D, user, "GET", "Dimensions('R')/Hierarchies('R')/Elements?$select=Name", Value::Null);
        assert_eq!(names(&v), strs(&want), "{user}");
    }
}

/// A total's children are those each user may see; the total's value is
/// the same for both (all of its leaves).
#[test]
fn a_totals_children_are_each_readers_own() {
    let s = model();
    let mdx = "SELECT {[M].[M].[v]} ON 0, {[R].[R].[Tot].Children} ON 1 FROM [C]";
    for _ in 0..2 {
        assert_eq!(s.rows_as(D, Some("a1"), mdx, 1), strs(&["r1", "r2"]));
        assert_eq!(s.rows_as(D, Some("b1"), mdx, 1), strs(&["r2", "r3"]));
    }
    let tot = "SELECT {[M].[M].[v]} ON 0, {[R].[R].[Tot]} ON 1 FROM [C]";
    let a = s.values_as(D, Some("a1"), "", tot);
    let b = s.values_as(D, Some("b1"), "", tot);
    assert_eq!(a, b);
    assert_eq!(a, s.values(D, tot));
    let path = "Dimensions('R')/Hierarchies('R')/Members('Tot')?$select=Name&$expand=Children($select=Name)";
    for (user, want) in [("a1", ["r1", "r2"]), ("b1", ["r2", "r3"])] {
        let v = s.ok_by(D, user, "GET", path, Value::Null);
        let got: Vec<&str> = v["Children"].as_array().unwrap().iter().map(|c| c["Name"].as_str().unwrap()).collect();
        assert_eq!(got, want, "{user}");
    }
}

/// One public view run by each user: its rows are each one's own.
#[test]
fn a_public_view_run_by_each_reader_is_their_own() {
    let s = model();
    s.ok(D, "POST", "Cubes('C')/Views", mdx_view("All", ROWS));
    let run = |user: &str| {
        let v = s.ok_by(
            D,
            user,
            "POST",
            &format!(
                "Cubes('C')/Views('All')/{SCHEMA_ALIAS}.Execute?$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Value)"
            ),
            Value::Null,
        );
        let values: Vec<Value> = v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect();
        (tuple_names(&v["Axes"][1]), values)
    };
    for _ in 0..2 {
        assert_eq!(run("a1"), (strs(&["Tot", "r1", "r2"]), vec![json!(6), json!(1), json!(2)]));
        assert_eq!(run("b1"), (strs(&["Tot", "r2", "r3"]), vec![json!(6), json!(2), json!(3)]));
    }
}

/// One group's element security changed between reads: that group's user
/// is shown the new members at once; the other's are as they were.
#[test]
fn rights_changed_for_one_group_change_its_readers_alone() {
    let s = model();
    assert_eq!(s.rows_as(D, Some("a1"), ROWS, 1), strs(&["Tot", "r1", "r2"]));
    assert_eq!(s.rows_as(D, Some("b1"), ROWS, 1), strs(&["Tot", "r2", "r3"]));
    s.put(D, "}ElementSecurity_R", &["r3", "GA"], json!("READ"));
    s.put(D, "}ElementSecurity_R", &["r1", "GA"], json!("NONE"));
    assert_eq!(s.rows_as(D, Some("a1"), ROWS, 1), strs(&["Tot", "r2", "r3"]));
    assert_eq!(s.rows_as(D, Some("b1"), ROWS, 1), strs(&["Tot", "r2", "r3"]));
    s.put(D, "}ElementSecurity_R", &["r1", "GB"], json!("READ"));
    assert_eq!(s.rows_as(D, Some("b1"), ROWS, 1), strs(&["Tot", "r1", "r2", "r3"]));
    assert_eq!(s.rows_as(D, Some("a1"), ROWS, 1), strs(&["Tot", "r2", "r3"]));
}

/// A user moved to the other group is shown that group's members at their
/// next request, in the same session.
#[test]
fn a_reader_moved_to_another_group_is_shown_its_members_at_once() {
    let s = model();
    assert_eq!(s.rows_as(D, Some("a1"), ROWS, 1), strs(&["Tot", "r1", "r2"]));
    s.ok(D, "PATCH", "Users('a1')", json!({ "Groups@odata.bind": ["Groups('GB')"] }));
    assert_eq!(s.rows_as(D, Some("a1"), ROWS, 1), strs(&["Tot", "r2", "r3"]));
    assert_eq!(s.rows_as(D, Some("b1"), ROWS, 1), strs(&["Tot", "r2", "r3"]));
    s.ok(D, "PATCH", "Users('a1')", json!({ "Groups@odata.bind": ["Groups('GA')"] }));
    assert_eq!(s.rows_as(D, Some("a1"), ROWS, 1), strs(&["Tot", "r1", "r2"]));
}

/// The picklist of R's elements each user is given is the elements they
/// may see, in turns, by the query and by its cellset read again (both
/// may write C).
#[test]
fn a_picklist_of_a_dimension_is_each_readers_own() {
    let s = model();
    let mdx = "SELECT {[M].[M].[p]} ON 0, {[R].[R].[r2]} ON 1 FROM [C]";
    let lists = |user: &str| {
        let v = s.ok_by(D, user, "POST", "ExecuteMDX?$expand=Cells($select=PicklistValues)", json!({ "MDX": mdx }));
        let id = v["ID"].as_str().unwrap().to_string();
        let again = s.ok_by(D, user, "GET", &format!("Cellsets('{id}')/Cells?$select=PicklistValues"), Value::Null);
        (v["Cells"][0]["PicklistValues"].clone(), again["value"][0]["PicklistValues"].clone())
    };
    // (No list on a cell the reader may not write: b1 reads C.)
    assert_eq!(lists("b1"), (json!([]), json!([])));
    s.put(D, "}CubeSecurity", &["C", "GB"], json!("WRITE"));
    for _ in 0..2 {
        let a = json!(["Tot", "r1", "r2"]);
        let b = json!(["Tot", "r2", "r3"]);
        assert_eq!(lists("a1"), (a.clone(), a));
        assert_eq!(lists("b1"), (b.clone(), b));
    }
}

/// Updateable of one query differs by each reader's rights to the cube:
/// a1 writes, b1 reads; in turns.
#[test]
fn updateable_is_each_readers_own() {
    let s = model();
    let mdx = "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r2]} ON 1 FROM [C]";
    let flag = |user: &str| {
        let v = s.ok_by(D, user, "POST", "ExecuteMDX?$expand=Cells($select=Updateable)", json!({ "MDX": mdx }));
        v["Cells"][0]["Updateable"].as_u64().unwrap()
    };
    let a = flag("a1");
    let b = flag("b1");
    assert_ne!(a, b);
    for _ in 0..2 {
        assert_eq!(flag("a1"), a);
        assert_eq!(flag("b1"), b);
    }
    // a1 writes through a cellset; b1 does not.
    for (user, ok) in [("a1", true), ("b1", false)] {
        let v = s.ok_by(D, user, "POST", "ExecuteMDX?$select=ID", json!({ "MDX": mdx }));
        let id = v["ID"].as_str().unwrap();
        let (st, v) = s.by(D, user, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": 9 }]));
        assert_eq!(st < 300, ok, "{user}: {st} {v}");
    }
    assert_eq!(s.values(D, mdx), [json!(9)]);
}

/// Cell security of one group hides a cell from its user alone; the other
/// reads it, in turns.
#[test]
fn cell_security_hides_a_cell_from_its_group_alone() {
    let s = model();
    s.grant(D, "}CellSecurity_C", &["R", "M", "}Groups"], &["r2", "v", "GA"], "NONE");
    let mdx = "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r2]} ON 1 FROM [C]";
    let read = |user: &str| {
        let v = s.ok_by(D, user, "POST", "ExecuteMDX?$expand=Cells($select=Value,Updateable)", json!({ "MDX": mdx }));
        v["Cells"][0]["Value"].clone()
    };
    let hidden = read("a1");
    assert_ne!(hidden, json!(2), "a1 may not read (r2, v)");
    for _ in 0..2 {
        assert_eq!(read("b1"), json!(2));
        assert_eq!(read("a1"), hidden);
    }
}

/// The cubes each user is listed: C for those who may read it alone.
#[test]
fn the_cubes_listed_are_each_readers_own() {
    let s = model();
    s.put(D, "}CubeSecurity", &["C", "GB"], json!("NONE"));
    let listed = |user: &str| {
        let v = s.ok_by(D, user, "GET", "Cubes?$select=Name", Value::Null);
        names(&v).contains(&"C".to_string())
    };
    for _ in 0..2 {
        assert!(listed("a1"));
        assert!(!listed("b1"));
    }
    let (st, _) = s.by(D, "b1", "POST", "ExecuteMDX", json!({ "MDX": ROWS }));
    assert!((400..500).contains(&st), "{st}");
    assert_eq!(s.rows_as(D, Some("a1"), ROWS, 1), strs(&["Tot", "r1", "r2"]));
}

/// A filter on an attribute keeps the members each user may see.
#[test]
fn a_filter_on_an_attribute_keeps_each_readers_own() {
    let s = model();
    let mdx = "SELECT {[M].[M].[v]} ON 0, \
        FILTER({[R].[R].Members}, [R].[R].CurrentMember.Properties(\"Label\") <> \"\") ON 1 FROM [C]";
    for _ in 0..2 {
        assert_eq!(s.rows_as(D, Some("a1"), mdx, 1), strs(&["r1", "r2"]));
        assert_eq!(s.rows_as(D, Some("b1"), mdx, 1), strs(&["r2", "r3"]));
    }
}

/// NON EMPTY over members each user may see: their own, in turns.
#[test]
fn non_empty_rows_are_each_readers_own() {
    let s = model();
    s.put(D, "C", &["r1", "v"], json!(0));
    let mdx = "SELECT {[M].[M].[v]} ON 0, NON EMPTY {[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 1 FROM [C]";
    for _ in 0..2 {
        assert_eq!(s.rows_as(D, Some("a1"), mdx, 1), strs(&["r2"]));
        assert_eq!(s.rows_as(D, Some("b1"), mdx, 1), strs(&["r2", "r3"]));
        assert_eq!(s.rows_as(D, None, mdx, 1), strs(&["r2", "r3"]));
    }
}

/// Each user lists their own cellsets alone.
#[test]
fn each_reader_lists_their_own_cellsets() {
    let s = model();
    let mine = |user: &str, n: usize| -> Vec<String> {
        (0..n)
            .map(|_| {
                let v = s.ok_by(D, user, "POST", "ExecuteMDX?$select=ID", json!({ "MDX": ROWS }));
                v["ID"].as_str().unwrap().to_string()
            })
            .collect()
    };
    let a = mine("a1", 2);
    let b = mine("b1", 1);
    let listed = |user: &str| {
        let v = s.ok_by(D, user, "GET", "Cellsets?$select=ID", Value::Null);
        let mut ids: Vec<String> =
            v["value"].as_array().unwrap().iter().map(|c| c["ID"].as_str().unwrap().to_string()).collect();
        ids.sort();
        ids
    };
    let mut a_sorted = a.clone();
    a_sorted.sort();
    assert_eq!(listed("a1"), a_sorted);
    assert_eq!(listed("b1"), b);
    // b1's cellset read again shows b1's members, after a1 read theirs.
    let rows = |user: &str, id: &str| {
        let v = s.ok_by(
            D,
            user,
            "GET",
            &format!("Cellsets('{id}')/Axes(1)?$expand=Tuples($expand=Members($select=Name))"),
            Value::Null,
        );
        tuple_names(&v)
    };
    assert_eq!(rows("a1", &a[0]), strs(&["Tot", "r1", "r2"]));
    assert_eq!(rows("b1", &b[0]), strs(&["Tot", "r2", "r3"]));
}

/// A group deleted and made again under its name is another group: its
/// users (put back in it) have none of the rights the deleted one had, in
/// the session they had, until rights are given to the new one.
#[test]
fn a_group_made_again_has_none_of_the_deleted_groups_rights() {
    let s = model();
    assert_eq!(s.rows_as(D, Some("a1"), ROWS, 1), strs(&["Tot", "r1", "r2"]));
    s.ok(D, "DELETE", "Groups('GA')", Value::Null);
    s.ok(D, "POST", "Groups", json!({ "Name": "GA" }));
    s.ok(D, "PATCH", "Users('a1')", json!({ "Groups@odata.bind": ["Groups('GA')"] }));
    let (st, v) = s.by(D, "a1", "POST", "ExecuteMDX", json!({ "MDX": ROWS }));
    assert!((400..500).contains(&st), "the deleted group's right on C: {st} {v}");
    // Given C, the new group sees no element of R yet (the deleted one's
    // element rights went with it).
    s.put(D, "}CubeSecurity", &["C", "GA"], json!("READ"));
    let v = s.ok_by(D, "a1", "GET", "Dimensions('R')/Hierarchies('R')/Elements?$select=Name", Value::Null);
    assert_eq!(names(&v), Vec::<String>::new());
    s.put(D, "}ElementSecurity_R", &["r3", "GA"], json!("READ"));
    assert_eq!(s.rows_as(D, Some("a1"), ROWS, 1), strs(&["r3"]));
    assert_eq!(s.rows_as(D, Some("b1"), ROWS, 1), strs(&["Tot", "r2", "r3"]));
}

/// A cube deleted and made again under its name: the groups' rights on
/// the deleted one are not the new one's.
#[test]
fn a_cube_made_again_has_none_of_the_deleted_cubes_rights() {
    let s = model();
    assert_eq!(s.rows_as(D, Some("a1"), ROWS, 1), strs(&["Tot", "r1", "r2"]));
    s.ok(D, "DELETE", "Cubes('C')", Value::Null);
    s.cube(D, "C", &["R", "M"]);
    let (st, v) = s.by(D, "a1", "POST", "ExecuteMDX", json!({ "MDX": ROWS }));
    assert!((400..500).contains(&st), "the deleted cube's rights: {st} {v}");
    let listed = s.ok_by(D, "a1", "GET", "Cubes?$select=Name", Value::Null);
    assert!(!names(&listed).contains(&"C".to_string()));
    s.put(D, "}CubeSecurity", &["C", "GA"], json!("READ"));
    assert_eq!(s.rows_as(D, Some("a1"), ROWS, 1), strs(&["Tot", "r1", "r2"]));
}
