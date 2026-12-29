//! A cellset of another database's cube, made and read by a user who is
//! a user of both databases, in other groups in each, where both have a
//! dimension of the same name with other element security and other
//! attribute rules: the members shown, their attributes and what a write
//! is checked against are as the other database has them for that user,
//! when the query runs and whenever its cellset is read again.

use super::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use serde_json::{json, Value};

const U: (&str, &str) = ("u", "p");

/// `b`: C (R x M), R a total of r1..r3, where u (group Gb) may not see r2;
/// a `Label` attribute of R, stored for r1 and r2, given by a rule for r3;
/// a picklist on the text element p: the elements of R u may see.
/// `a`: R of the same name, its elements in another order with one more
/// (other ids), where u (group Ga) may not see r1, its `Label` given by a
/// rule for every element. `n`: no R at all.
fn secured() -> Server {
    let s = Server::start(&["b", "a", "n"], true);
    for (db, group) in [("b", "Gb"), ("a", "Ga"), ("n", "Gn")] {
        s.ok(db, "POST", "Groups", json!({ "Name": group }));
        s.ok(
            db,
            "POST",
            "Users",
            json!({ "Name": "u", "Password": "p", "Groups@odata.bind": [format!("Groups('{group}')")] }),
        );
    }
    s.dim("b", "R", "Total:C r1 r2 r3", "Total>r1 Total>r2 Total>r3");
    s.dim("b", "M", "v w p:S", "");
    s.cube("b", "C", &["R", "M"]);
    s.rules("b", "C", "['w'] = N: ['v'] * 10;");
    for (r, v) in [("r1", 1), ("r2", 2), ("r3", 3)] {
        s.put("b", "C", &[("R", r), ("M", "v")], json!(v));
    }
    s.picklist("b", "M", "p", "dimension:R");
    s.dim("a", "R", "x9 r3 r2 r1 Total:C", "Total>r1 Total>r2 Total>r3 Total>x9");
    for db in ["b", "a"] {
        s.ok(
            db,
            "POST",
            "Dimensions('R')/Hierarchies('R')/ElementAttributes",
            json!({ "Name": "Label", "Type": "String" }),
        );
    }
    s.put("b", "}ElementAttributes_R", &[("R", "r1"), ("}ElementAttributes_R", "Label")], json!("b one"));
    s.put("b", "}ElementAttributes_R", &[("R", "r2"), ("}ElementAttributes_R", "Label")], json!("b two"));
    s.rules("b", "}ElementAttributes_R", "['r3', 'Label'] = S: 'b three';");
    s.rules("a", "}ElementAttributes_R", "['Label'] = S: 'a ruled';");
    // Element security: b hides r2 from Gb, a hides r1 from Ga.
    for (db, group, hidden) in [("b", "Gb", "r2"), ("a", "Ga", "r1")] {
        s.cube(db, "}ElementSecurity_R", &["R", "}Groups"]);
        for e in ["Total", "r1", "r2", "r3"] {
            let level = if e == hidden { "NONE" } else { "WRITE" };
            s.put(db, "}ElementSecurity_R", &[("R", e), ("}Groups", group)], json!(level));
        }
    }
    {
        s.put("a", "}ElementSecurity_R", &[("R", "x9"), ("}Groups", "Ga")], json!("WRITE"));
    }
    s
}

const MDX: &str = "SELECT {[M].[M].[v], [M].[M].[p]} ON 0, {[R].[R].Members} ON 1 FROM ";

fn by_u(s: &Server, db: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    s.by(db, U.0, U.1, method, path, body)
}

#[track_caller]
fn ok_u(s: &Server, db: &str, method: &str, path: &str, body: Value) -> Value {
    let (status, v) = by_u(s, db, method, path, body);
    assert!(status < 300, "u {db} {method} {path}: {status} {v}");
    v
}

/// What u is shown of the cellset at `db` (b's own query at b), when the
/// query runs and when its cellset is read again.
fn shown(s: &Server, db: &str, expand: &str) -> (Value, Value) {
    let from = if db == "b" { "[C]" } else { "[b].[C]" };
    let first = ok_u(
        s,
        db,
        "POST",
        &format!("ExecuteMDX?$select=ID&$expand={expand}"),
        json!({ "MDX": format!("{MDX}{from}") }),
    );
    let id = first["ID"].as_str().unwrap().to_string();
    let again = ok_u(s, db, "GET", &format!("Cellsets('{id}')?$select=ID&$expand={expand}"), Value::Null);
    let strip = |v: &Value| {
        let mut v = bare(v);
        v.as_object_mut().unwrap().remove("ID");
        v
    };
    (strip(&first), strip(&again))
}

fn names(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|m| m["Name"].as_str().unwrap().to_string()).collect()
}

/// The members of the rows: those u may see in b.
#[test]
fn the_members_shown_are_those_the_user_may_see_there() {
    let s = secured();
    let expand = "Axes($expand=Tuples($expand=Members($select=Name)))";
    let (want, again) = shown(&s, "b", expand);
    assert_eq!(want, again);
    let rows: Vec<&str> = want["Axes"][1]["Tuples"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["Members"][0]["Name"].as_str().unwrap())
        .collect();
    assert_eq!(rows, ["Total", "r1", "r3"]);
    for db in ["a", "n"] {
        let (first, again) = shown(&s, db, expand);
        assert_eq!(first, want, "{db} first");
        assert_eq!(again, want, "{db} again");
    }
}

/// A member's parent and children: those u may see in b.
#[test]
fn a_members_parent_and_children_are_those_the_user_may_see_there() {
    let s = secured();
    let expand =
        "Axes($expand=Tuples($expand=Members($select=Name;$expand=Parent($select=Name),Children($select=Name))))";
    let (want, again) = shown(&s, "b", expand);
    assert_eq!(want, again);
    let total = &want["Axes"][1]["Tuples"][0]["Members"][0];
    assert_eq!(names(&total["Children"]), ["r1", "r3"]);
    assert_eq!(want["Axes"][1]["Tuples"][2]["Members"][0]["Parent"]["Name"], "Total");
    for db in ["a", "n"] {
        let (first, again) = shown(&s, db, expand);
        assert_eq!(first, want, "{db} first");
        assert_eq!(again, want, "{db} again");
    }
}

/// The axes' hierarchies and their members, elements and edges: those u
/// may see in b.
#[test]
fn the_hierarchies_shown_are_as_the_user_may_see_them_there() {
    let s = secured();
    let expand = "Axes($expand=Hierarchies($select=Name;$expand=Members($select=Name),Elements($select=Name),\
                  Edges($select=ParentName,ComponentName),DefaultMember($select=Name)))";
    let (want, again) = shown(&s, "b", expand);
    assert_eq!(want, again);
    let rows = &want["Axes"][1]["Hierarchies"][0];
    assert_eq!(names(&rows["Members"]), ["Total", "r1", "r3"]);
    assert_eq!(names(&rows["Elements"]), ["Total", "r1", "r3"]);
    for db in ["a", "n"] {
        let (first, again) = shown(&s, db, expand);
        assert_eq!(first, want, "{db} first");
        assert_eq!(again, want, "{db} again");
    }
}

/// The members' attributes: b's, stored and given by b's rules, not the
/// rule a's attribute cube of the same name has.
#[test]
fn the_members_attributes_are_those_there() {
    let s = secured();
    for expand in [
        "Axes($expand=Tuples($expand=Members($select=Name,Attributes)))",
        "Axes($expand=Tuples($expand=Members($select=Name,Attributes/Label)))",
        "Axes($expand=Tuples($expand=Members($select=Name;$expand=Element($select=Name,Attributes))))",
        "Cells($select=Ordinal;$expand=Members($select=Name,Attributes/Label))",
    ] {
        let (want, again) = shown(&s, "b", expand);
        assert_eq!(want, again, "{expand}");
        for db in ["a", "n"] {
            let (first, again) = shown(&s, db, expand);
            assert_eq!(first, want, "{db} first {expand}");
            assert_eq!(again, want, "{db} again {expand}");
        }
    }
    // By hand: r1 stored, r3 by b's rule.
    let (v, _) = shown(&s, "a", "Axes($expand=Tuples($expand=Members($select=Name,Attributes/Label)))");
    let labels: Vec<&Value> =
        v["Axes"][1]["Tuples"].as_array().unwrap().iter().map(|t| &t["Members"][0]["Attributes"]["Label"]).collect();
    assert_eq!(labels, [&Value::Null, &json!("b one"), &json!("b three")]);
}

/// A text written through the cellset is checked against the picklist
/// as b gives it to u (the elements of R u may see there).
#[test]
fn a_picklist_write_is_checked_as_the_user_may_see_the_list_there() {
    let s = secured();
    // As b shows it to u: Total, r1, r3.
    let (_, cells) = {
        let v = ok_u(
            &s,
            "b",
            "POST",
            "ExecuteMDX?$expand=Cells($select=PicklistValues)",
            json!({ "MDX": format!("{MDX}[C]") }),
        );
        (v["ID"].clone(), v["Cells"].clone())
    };
    let list = cells[3]["PicklistValues"].clone();
    assert_eq!(list, json!(["Total", "r1", "r3"]));
    for db in ["b", "a", "n"] {
        let from = if db == "b" { "[C]" } else { "[b].[C]" };
        let v = ok_u(
            &s,
            db,
            "POST",
            "ExecuteMDX?$expand=Cells($select=Ordinal,PicklistValues)",
            json!({ "MDX": format!("{MDX}{from}") }),
        );
        assert_eq!(v["Cells"][3]["PicklistValues"], list, "{db}");
        let id = v["ID"].as_str().unwrap().to_string();
        // (r1, p) is ordinal 3; r2 is not in u's list there, r1 and r3 are.
        let path = format!("Cellsets('{id}')/{SCHEMA_ALIAS}.UpdateCells");
        let (status, v) = by_u(&s, db, "POST", &path, json!({ "Updates": [{ "Ordinal": 3, "Value": "r2" }] }));
        assert_eq!(status, 400, "{db}: {v}");
        for value in ["r1", "r3", ""] {
            let (status, v) = by_u(&s, db, "POST", &path, json!({ "Updates": [{ "Ordinal": 3, "Value": value }] }));
            assert_eq!(status, 204, "{db} {value}: {v}");
        }
    }
}

/// A large cellset, written as it is sent (later, on another thread): its
/// members and attributes as u may see them in b.
#[test]
fn a_streamed_cellset_shows_the_members_as_the_user_may_see_them_there() {
    let s = secured();
    let rows: Vec<String> = (0..600).map(|i| format!("s{i}")).collect();
    for db in ["b", "a"] {
        s.dim(db, "S", &rows.join(" "), "");
    }
    s.cube("b", "Big", &["S", "M"]);
    // b hides s1 from u, a hides s2; a's attribute rule names every S.
    for (db, group, hidden) in [("b", "Gb", "s1"), ("a", "Ga", "s2")] {
        s.cube(db, "}ElementSecurity_S", &["S", "}Groups"]);
        for e in &rows {
            let level = if e == hidden { "NONE" } else { "READ" };
            s.put(db, "}ElementSecurity_S", &[("S", e), ("}Groups", group)], json!(level));
        }
    }
    s.ok("a", "POST", "Dimensions('S')/Hierarchies('S')/ElementAttributes", json!({ "Name": "Tag", "Type": "String" }));
    s.ok("b", "POST", "Dimensions('S')/Hierarchies('S')/ElementAttributes", json!({ "Name": "Tag", "Type": "String" }));
    s.rules("a", "}ElementAttributes_S", "['Tag'] = S: 'a';");
    s.put("b", "}ElementAttributes_S", &[("S", "s3"), ("}ElementAttributes_S", "Tag")], json!("b"));
    let expand = "Cells($select=Ordinal,Value;$expand=Members($select=Name,Attributes/Tag))";
    let mdx = |from: &str| format!("SELECT {{[M].[M].[v], [M].[M].[w]}} ON 0, {{[S].[S].Members}} ON 1 FROM {from}");
    let first = |db: &str, from: &str| {
        let v = ok_u(&s, db, "POST", &format!("ExecuteMDX?$select=ID&$expand={expand}"), json!({ "MDX": mdx(from) }));
        let id = v["ID"].as_str().unwrap().to_string();
        let again = ok_u(
            &s,
            db,
            "GET",
            &format!("Cellsets('{id}')/Cells?$select=Ordinal,Value&$expand=Members($select=Name,Attributes/Tag)"),
            Value::Null,
        );
        (bare(&v["Cells"]), bare(&again["value"]))
    };
    let (want, again) = first("b", "[Big]");
    assert_eq!(want, again);
    let cells = want.as_array().unwrap();
    assert_eq!(cells.len(), 1198);
    // (s0 then s2: s1 hidden. s3's tag b's.)
    assert_eq!(cells[2]["Members"][0]["Name"], "s2");
    assert_eq!(cells[4]["Members"][0]["Attributes"]["Tag"], "b");
    let (got, again) = first("a", "[b].[Big]");
    assert_eq!(got, want, "first");
    assert_eq!(again, want, "again");
}

/// A cellset of another database's cube is read again only while the
/// user is a user there; deleted whenever.
#[test]
fn a_cellset_there_is_read_while_the_user_is_known_there() {
    let s = secured();
    let v = ok_u(&s, "a", "POST", "ExecuteMDX?$select=ID", json!({ "MDX": format!("{MDX}[b].[C]") }));
    let id = v["ID"].as_str().unwrap().to_string();
    let cells = format!("Cellsets('{id}')/Cells?$select=Value");
    let v = ok_u(&s, "a", "GET", &cells, Value::Null);
    assert_eq!(v["value"].as_array().unwrap().len(), 6);
    s.ok("b", "DELETE", "Users('u')", Value::Null);
    for path in [cells.clone(), format!("Cellsets('{id}')?$expand=Axes($expand=Tuples($expand=Members($select=Name)))")]
    {
        let (status, v) = by_u(&s, "a", "GET", &path, Value::Null);
        assert_eq!((status, v["error"]["code"].as_str()), (400, Some("65")), "{path}: {v}");
    }
    let (status, v) = by_u(&s, "a", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": 1 }]));
    assert_eq!((status, v["error"]["code"].as_str()), (400, Some("65")), "{v}");
    let (status, v) = by_u(&s, "a", "DELETE", &format!("Cellsets('{id}')"), Value::Null);
    assert_eq!(status, 204, "{v}");
    assert_eq!(by_u(&s, "a", "GET", &cells, Value::Null).0, 404);
}

/// Cell and element security of the other database's cube: the cells u
/// may not read there are empty, those u may not write there read-only
/// and refused, whatever the caller's database's cube of the same name
/// has.
#[test]
fn cell_and_element_security_are_those_there() {
    let s = secured();
    s.dim("a", "M", "v w p:S", "");
    s.cube("a", "C", &["R", "M"]);
    // b: (r1, v) hidden from Gb, (r3, v) to read only; Total to read only.
    // a: (r3, v) hidden from Ga.
    for (db, group, cells) in [("b", "Gb", &[("r1", "NONE"), ("r3", "READ")][..]), ("a", "Ga", &[("r3", "NONE")][..])] {
        s.cube(db, "}CellSecurity_C", &["R", "M", "}Groups"]);
        for (r, level) in cells {
            s.put(db, "}CellSecurity_C", &[("R", r), ("M", "v"), ("}Groups", group)], json!(level));
        }
    }
    s.put("b", "}ElementSecurity_R", &[("R", "Total"), ("}Groups", "Gb")], json!("READ"));
    let props = "Ordinal,Value,Updateable";
    let want = ok_u(
        &s,
        "b",
        "POST",
        &format!("ExecuteMDX?$expand=Cells($select={props})"),
        json!({ "MDX": format!("{MDX}[C]") }),
    );
    let want = bare(&want["Cells"]);
    // Rows Total, r1, r3 (r2 hidden); columns v, p.
    let values: Vec<&Value> = want.as_array().unwrap().iter().map(|c| &c["Value"]).collect();
    assert_eq!(values, [&json!(6), &json!(""), &Value::Null, &json!(""), &json!(3), &json!("")]);
    let read_only = want[4]["Updateable"].clone();
    assert_ne!(read_only, want[3]["Updateable"]);
    for db in ["a", "n"] {
        let v = ok_u(
            &s,
            db,
            "POST",
            &format!("ExecuteMDX?$expand=Cells($select={props})"),
            json!({ "MDX": format!("{MDX}[b].[C]") }),
        );
        assert_eq!(bare(&v["Cells"]), want, "{db} first");
        let id = v["ID"].as_str().unwrap().to_string();
        let again = ok_u(&s, db, "GET", &format!("Cellsets('{id}')/Cells?$select={props}"), Value::Null);
        assert_eq!(bare(&again["value"]), want, "{db} again");
        let patch = |ordinal: u64, value: Value| {
            by_u(&s, db, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": ordinal, "Value": value }]))
        };
        // (r3, v) to read only; (r1, v) hidden; Total to read only.
        for (ordinal, value) in [(4, json!(9)), (2, json!(9)), (0, json!("P60"))] {
            let (status, v) = patch(ordinal, value);
            assert!((400..500).contains(&status), "{db} {ordinal}: {status} {v}");
        }
        // (r1, p): written.
        assert_eq!(patch(3, json!("r3")).0, 204, "{db}");
        assert_eq!(patch(3, json!("")).0, 204, "{db}");
    }
    let v = s.values("b", &format!("{MDX}[C]"));
    assert_eq!((&v[2], &v[6]), (&json!(1), &json!(3)), "{v:?}");
}

/// A cell of another database's cube named in a query's expression shows
/// no value to a security administrator there, whose values that cube
/// masks, as a query of the cube there shows none.
#[test]
fn a_cube_masked_there_shows_no_value_to_an_expression_here() {
    let s = Server::start(&["b", "a"], true);
    s.ok(
        "b",
        "POST",
        "Users",
        json!({ "Name": "u", "Password": "p", "Groups@odata.bind": ["Groups('SecurityAdmin')"] }),
    );
    s.ok("a", "POST", "Groups", json!({ "Name": "Ga" }));
    s.ok("a", "POST", "Users", json!({ "Name": "u", "Password": "p", "Groups@odata.bind": ["Groups('Ga')"] }));
    for db in ["b", "a"] {
        s.dim(db, "R", "r1", "");
        s.dim(db, "M", "v", "");
    }
    s.cube("b", "C", &["R", "M"]);
    s.put("b", "C", &[("R", "r1"), ("M", "v")], json!(7));
    // (Values masked where there is cube security.)
    s.cube("b", "}CubeSecurity", &["}Cubes", "}Groups"]);
    s.cube("a", "K", &["R", "M"]);
    let mdx = "WITH MEMBER [M].[M].[f] AS [b].[C].([R].[R].[r1], [M].[M].[v]) SELECT {[M].[M].[f]} ON 0, {[R].[R].[r1]} ON 1 FROM [K]";
    let v = ok_u(&s, "a", "POST", "ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": mdx }));
    assert_eq!(v["Cells"][0]["Value"], Value::Null, "{v}");
    // (Another user there reads it.)
    s.ok("b", "POST", "Groups", json!({ "Name": "Gb" }));
    s.put("b", "}CubeSecurity", &[("}Cubes", "C"), ("}Groups", "Gb")], json!("READ"));
    s.ok("b", "PATCH", "Users('u')", json!({ "Groups@odata.bind": ["Groups('Gb')"] }));
    let v = ok_u(&s, "a", "POST", "ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": mdx }));
    assert_eq!(v["Cells"][0]["Value"], json!(7), "{v}");
}

/// Attributes a query asks for itself (`DIMENSION PROPERTIES`), and an
/// element's localized attributes: the other database's.
#[test]
fn dimension_properties_and_localized_attributes_are_those_there() {
    let s = secured();
    let props = "SELECT {[M].[M].[v]} ON 0, {[R].[R].Members} DIMENSION PROPERTIES [R].[R].[Label] ON 1 FROM ";
    let expand = "Axes($expand=Tuples($expand=Members($select=Name,Attributes;$expand=Element($select=Name;$expand=LocalizedAttributes))))";
    let run = |db: &str, from: &str| {
        let first = ok_u(
            &s,
            db,
            "POST",
            &format!("ExecuteMDX?$select=ID&$expand={expand}"),
            json!({ "MDX": format!("{props}{from}") }),
        );
        let id = first["ID"].as_str().unwrap().to_string();
        let again = ok_u(&s, db, "GET", &format!("Cellsets('{id}')?$select=ID&$expand={expand}"), Value::Null);
        (bare(&first["Axes"]), bare(&again["Axes"]))
    };
    let (want, again) = run("b", "[C]");
    assert_eq!(want, again);
    let r3 = &want[1]["Tuples"][2]["Members"][0];
    assert_eq!((&r3["Name"], &r3["Attributes"]["Label"]), (&json!("r3"), &json!("b three")), "{want}");
    for db in ["a", "n"] {
        let (first, again) = run(db, "[b].[C]");
        assert_eq!(first, want, "{db} first");
        assert_eq!(again, want, "{db} again");
    }
}

/// `b` and `a`, each with C of P and M: P is `T(X(a b) Y(c d))` and, in
/// hierarchy Alt, `N(S(a c) Q(b d))`; v of a to d is 1, 2, 4, 8 in b. u is
/// in Gb there and in Ga here.
fn of_two_hierarchies(conceal: bool) -> Server {
    let s = Server::start_with(&["b", "a"], true, |d| d.security.hide_unknown_members = conceal);
    for (db, group) in [("b", "Gb"), ("a", "Ga")] {
        s.ok(db, "POST", "Groups", json!({ "Name": group }));
        let user = json!({ "Name": "u", "Password": "p", "Groups@odata.bind": [format!("Groups('{group}')")] });
        s.ok(db, "POST", "Users", user);
        let h = |v: Value| v["Hierarchies"][0].clone();
        let mut alt = h(dimension("Alt", "N:C S:C Q:C a b c d", "N>S N>Q S>a S>c Q>b Q>d"));
        alt["Name"] = json!("Alt");
        // (Other places for the same names in each.)
        let main = if db == "b" { "T:C X:C Y:C a b c d" } else { "d c T:C Y:C X:C b a" };
        let own = h(dimension("P", main, "T>X T>Y X>a X>b Y>c Y>d"));
        s.ok(db, "POST", "Dimensions", json!({ "Name": "P", "Hierarchies": [own, alt] }));
        s.dim(db, "M", "v", "");
        s.cube(db, "C", &["P", "M"]);
    }
    for (e, n) in [("a", 1), ("b", 2), ("c", 4), ("d", 8)] {
        s.put("b", "C", &[("P", e), ("M", "v")], json!(n));
    }
    s
}

/// Members of two hierarchies of one dimension meet in a cell of another
/// database's cube as in one of the query's own, whether the row has them
/// or the tuple names them, and by the rights the user has there: the cell
/// of one leaf hidden there is empty, a total includes it.
#[test]
fn members_meet_in_a_cube_there_by_the_rights_there() {
    let s = of_two_hierarchies(false);
    s.cube("b", "}CellSecurity_C", &["P", "M", "}Groups"]);
    s.put("b", "}CellSecurity_C", &[("P", "c"), ("M", "v"), ("}Groups", "Gb")], json!("NONE"));
    // Y and S meet at c, X and Q at b, Y and N at c and d.
    let rows = "{([P].[P].[Y],[P].[Alt].[S]),([P].[P].[X],[P].[Alt].[Q]),([P].[P].[Y],[P].[Alt].[N])}";
    let row =
        format!("WITH MEMBER [M].[M].[x] AS [b].[C].([M].[M].[v]) SELECT {{[M].[M].[x]}} ON 0, {rows} ON 1 FROM [C]");
    let named = "WITH MEMBER [M].[M].[x] AS [b].[C].([P].[P].[Y],[P].[Alt].[S],[M].[M].[v])
                 MEMBER [M].[M].[y] AS [b].[C].([P].[Alt].[Q],[P].[P].[X],[M].[M].[v])
                 MEMBER [M].[M].[z] AS [b].[C].([P].[Alt].[N],[P].[P].[Y],[M].[M].[v])
                 SELECT {[M].[M].[x],[M].[M].[y],[M].[M].[z]} ON 0 FROM [C]";
    let read = |v: Value| -> Vec<Value> { v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect() };
    for q in [row.as_str(), named] {
        let path = "ExecuteMDX?$expand=Cells($select=Value)";
        assert_eq!(read(ok_u(&s, "a", "POST", path, json!({ "MDX": q }))), [Value::Null, json!(2), json!(12)], "{q}");
        assert_eq!(read(s.ok("a", "POST", path, json!({ "MDX": q }))), [json!(4), json!(2), json!(12)], "{q}");
    }
    // An attribute is the named element's own, beside any row.
    let attribute = json!({ "Name": "Size", "Type": "Numeric" });
    s.ok("b", "POST", "Dimensions('P')/Hierarchies('P')/ElementAttributes", attribute);
    s.put("b", "}ElementAttributes_P", &[("P", "Y"), ("}ElementAttributes_P", "Size")], json!(7));
    let q = "WITH MEMBER [M].[M].[x] AS [b].[}ElementAttributes_P].([P].[P].[Y],[}ElementAttributes_P].[}ElementAttributes_P].[Size])
             SELECT {[M].[M].[x]} ON 0, {[P].[Alt].[S],[P].[Alt].[Q]} ON 1 FROM [C]";
    let path = "ExecuteMDX?$expand=Cells($select=Value)";
    assert_eq!(read(s.ok("a", "POST", path, json!({ "MDX": q }))), [json!(7), json!(7)]);
    // A query of the cube there itself.
    let there = format!("SELECT {{[M].[M].[v]}} ON 0, {rows} ON 1 FROM [b].[C]");
    let path = "ExecuteMDX?$expand=Cells($select=Value)";
    assert_eq!(read(ok_u(&s, "a", "POST", path, json!({ "MDX": there }))), [Value::Null, json!(2), json!(12)]);
    // Over a set the cell of c leaves nothing, be it its member's own or
    // another's.
    let read = |x: &str, user: bool| {
        let q =
            format!("WITH {SETS} MEMBER [M].[M].[x] AS {x} SELECT {{[M].[M].[x]}} ON 0, {{[P].[P].[Y]}} ON 1 FROM [C]");
        let (path, body) = ("ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": q }));
        let got = if user { ok_u(&s, "a", "POST", path, body) } else { s.ok("a", "POST", path, body) };
        cells_read(got)[0].as_f64()
    };
    let [c, d] = ["c", "d"].map(|e| read(&format!("[b].[C].([P].[P].[{e}],[M].[M].[v])"), false).unwrap());
    let set = "{[P].[P].[c],[P].[P].[d]}";
    let own = format!("Sum({set}, [b].[C].([M].[M].[v]))");
    assert_eq!((read(&own, false), read(&own, true)), (Some(c + d), None));
    let named = format!("Sum({set}, IIF([P].[P].CurrentMember.Name = \"d\", [b].[C].([P].[P].[c],[M].[M].[v]), 7))");
    assert_eq!((read(&named, false), read(&named, true)), (Some(c + 7.0), None));
    // So does one that chooses, there or here, the member that is read.
    for x in [
        "[b].[C].(TopCount({s}, 1, [M].[M].[v]).Item(0).Item(0),[M].[M].[v])",
        "Sum(TopCount({s}, 1, [b].[C].([M].[M].[v])), [b].[C].([M].[M].[v]))",
    ] {
        let x = x.replace("{s}", set);
        assert_eq!((read(&x, false), read(&x, true)), (Some(d), None), "{x}");
    }
    // Every function over a set: everybody's figure or none. (c is in each
    // but the last two, which give everybody's.)
    let there = "[b].[C].([M].[M].[v])";
    let sets = [
        set,
        "{[P].[P].[X],[P].[P].[c]}",
        "[Over]",
        "[Chosen]",
        "[Met]",
        "{[P].[P].[a],[P].[P].[d]}",
        "{[P].[P].[X],[P].[P].[Y]}",
    ];
    for (i, set) in sets.iter().enumerate() {
        for x in [
            "Sum({s}, {v})",
            "Aggregate({s}, {v})",
            "Avg({s}, {v})",
            "Min({s}, {v})",
            "Max({s}, {v})",
            "Median({s}, {v})",
            "Stdevp({s}, {v})",
            "Varp({s}, {v}) + 1",
            "Covariance({s}, {v}, {v}) + 1",
            "Rank([P].[P].[c], {s}, {v}) + 1",
            "Count(Filter({s}, {v} < 99)) + 1",
            "Count(TopSum({s}, 99, {v})) + 1",
            "Count(Order({s}, {v}, BDESC)) + 1",
            "Len(Generate({s}, CStr({v}), \",\"))",
            "100 - Sum({s}, {v} * 2)",
        ] {
            let x = x.replace("{s}", set).replace("{v}", there);
            let (all, own) = (read(&x, false), read(&x, true));
            assert!(all.is_some(), "{x}");
            assert_eq!(own, all.filter(|_| i > 4), "{x}");
        }
    }
    // (No cell is read of these. An axis has the user's own set.)
    for (x, want) in [("Count({[P].[P].[c],[P].[P].[d]})", Some(2.0)), ("Count([Over])", None), ("Count([Met])", None)]
    {
        assert_eq!(read(x, true), want, "{x}");
    }
    let q = format!("WITH {SETS} SELECT {{[M].[M].[v]}} ON 0, {{[Over]}} ON 1 FROM [C]");
    let path = "ExecuteMDX?$expand=Cells($select=Value)";
    assert_eq!(cells_read(ok_u(&s, "a", "POST", path, json!({ "MDX": q }))).len(), 1);
    // Whatever the hidden cell holds: an empty one is not told.
    s.put("b", "C", &[("P", "c"), ("M", "v")], json!(0));
    for x in ["Count([Over]) + 1", "Count([Met]) + 1"] {
        assert_eq!((read(x, false).is_some(), read(x, true)), (true, None), "{x}");
    }
}

/// Sets made by cells of `b`, one of which is hidden: c's alone, chosen
/// there, and where two members meet.
const SETS: &str = "SET [Over] AS Filter({[P].[P].[c],[P].[P].[d]}, [b].[C].([M].[M].[v]) > 3) \
    SET [Chosen] AS Filter({[P].[P].[c],[P].[P].[d]}, [b].[C].(TopCount({[P].[P].[c],[P].[P].[d]}, 1, [M].[M].[v]).Item(0),[M].[M].[v]) > 3) \
    SET [Met] AS Filter({[P].[P].[c],[P].[P].[d]}, [b].[C].([P].[P].[Y],[P].[Alt].[S],[M].[M].[v]) > 3)";

/// Nor does a cube whose values are masked there show one where members
/// meet, a leaf's or a total's.
#[test]
fn members_that_meet_in_a_cube_masked_there_show_no_value() {
    let s = of_two_hierarchies(false);
    let rows = "{([P].[P].[Y],[P].[Alt].[S]),([P].[P].[Y],[P].[Alt].[N])}";
    let q =
        format!("WITH MEMBER [M].[M].[x] AS [b].[C].([M].[M].[v]) SELECT {{[M].[M].[x]}} ON 0, {rows} ON 1 FROM [C]");
    let read =
        || cells_read(ok_u(&s, "a", "POST", "ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": q.as_str() })));
    assert_eq!(read(), [json!(4), json!(12)]);
    // (Values masked where there is cube security.)
    s.cube("b", "}CubeSecurity", &["}Cubes", "}Groups"]);
    s.ok("b", "PATCH", "Users('u')", json!({ "Groups@odata.bind": ["Groups('SecurityAdmin')"] }));
    assert_eq!(read(), [Value::Null, Value::Null]);
}

fn cells_read(v: Value) -> Vec<Value> {
    v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect()
}

/// The query's current member is an element hidden from the user in the
/// other database: no cell there is read at it, by whatever the tuple says,
/// but where the tuple names another member itself. (The hidden element's
/// cell was shown, and conditions within the tuple read its attributes.)
#[test]
fn a_row_hidden_from_the_user_there_reads_nothing_there() {
    for conceal in [false, true] {
        let s = of_two_hierarchies(conceal);
        let attribute = json!({ "Name": "Size", "Type": "Numeric" });
        s.ok("b", "POST", "Dimensions('P')/Hierarchies('P')/ElementAttributes", attribute);
        for (e, n) in [("a", 5), ("c", 7), ("T", 9)] {
            s.put("b", "}ElementAttributes_P", &[("P", e), ("}ElementAttributes_P", "Size")], json!(n));
        }
        s.cube("b", "}ElementSecurity_P", &["P", "}Groups"]);
        for (e, level) in [
            ("T", "READ"),
            ("X", "READ"),
            ("Y", "READ"),
            ("a", "READ"),
            ("b", "READ"),
            ("d", "READ"),
            ("c", "NONE"),
            ("Alt:N", "READ"),
            ("Alt:S", "NONE"),
            ("Alt:Q", "READ"),
        ] {
            let right = json!({ "Cells": [{ "Tuple": [e, "Gb"] }], "Value": level });
            s.ok("b", "POST", &format!("Cubes('%7DElementSecurity_P')/{SCHEMA_ALIAS}.Update"), right);
        }
        // e is an element here and none there.
        let e = json!({ "Name": "e", "Type": "Numeric" });
        s.ok("a", "POST", "Dimensions('P')/Hierarchies('P')/Elements", e);
        // c hidden there, a, e (none there: the default member T, 15, but
        // where names that are none are answered as hidden ones), Y and N
        // (c and d: a total), X and S (S hidden there), Y and Q (d).
        let rows = "{([P].[P].[c],[P].[Alt].[N]),([P].[P].[a],[P].[Alt].[N]),([P].[P].[e],[P].[Alt].[N]),\
                     ([P].[P].[Y],[P].[Alt].[N]),([P].[P].[X],[P].[Alt].[S]),([P].[P].[Y],[P].[Alt].[Q])}";
        let plain = "{[P].[P].[c],[P].[P].[a],[P].[P].[e],[P].[P].[Y]}";
        let q = |x: &str, rows: &str| {
            format!("WITH MEMBER [M].[M].[x] AS [b].[C].({x}) SELECT {{[M].[M].[x]}} ON 0, {rows} ON 1 FROM [C]")
        };
        let read = |x: &str, rows: &str| {
            let body = json!({ "MDX": q(x, rows) });
            let path = "ExecuteMDX?$expand=Cells($select=Value)";
            (cells_read(ok_u(&s, "a", "POST", path, body.clone())), cells_read(s.ok("a", "POST", path, body)))
        };
        let null = Value::Null;
        let v = "[M].[M].[v]";
        let e = if conceal { null.clone() } else { json!(15) };
        let (u, admin) = read(v, plain);
        assert_eq!(u, [null.clone(), json!(1), e.clone(), json!(12)]);
        assert_eq!(admin, [json!(4), json!(1), json!(15), json!(12)]);
        let (u, admin) = read(v, rows);
        assert_eq!(u[0], null);
        assert_eq!((&u[1], &u[3], &u[4], &u[5]), (&json!(1), &json!(12), &null, &json!(8)));
        assert_eq!((&admin[0], &admin[4], &admin[5]), (&json!(4), &json!(1), &json!(8)));
        // The current member itself, and what is reached from it.
        for at in ["[P].[P].CurrentMember", "[P].[P].CurrentMember.Parent", "[P].[P].CurrentMember.PrevMember"] {
            let (u, admin) = read(&format!("{at},{v}"), plain);
            assert_eq!(u[0], null, "{at}");
            assert_ne!(admin[0], null, "{at}");
        }
        // A formula over such a cell gives nothing, not what is left of it,
        // also where the tuple asks something of the row's member. (a: 1,
        // under X with 3; the user's rows but c are everybody's.)
        let here = "[P].[P].CurrentMember";
        for (x, of_c, of_a) in [
            (format!("100 + [b].[C].({here},{v})"), 104, 101),
            (format!("100 + [b].[C].({here}.Parent,{v})"), 112, 103),
            (format!("100 + [b].[C].({{{here}}},{v})"), 104, 101),
            (format!("IIF([b].[C].({here},{v}) > 0, 1, 2)"), 1, 1),
            (format!("IIF([b].[C].({here}.PrevMember,{v}) > 0, 1, 2)"), 1, 2),
            (format!("100 + [b].[C].(IIF({here}.Name = \"c\", [P].[P].[a], [P].[P].[b]),{v})"), 101, 102),
            (
                format!("100 + [b].[C].(IIF({here}.Properties(\"Size\") = \"\", [P].[P].[b], [P].[P].[a]),{v})"),
                101,
                101,
            ),
            (format!("100 + [b].[C].(IIF({here} IS NULL, [P].[P].[b], [P].[P].[a]),{v})"), 101, 101),
        ] {
            let q = format!("WITH MEMBER [M].[M].[x] AS {x} SELECT {{[M].[M].[x]}} ON 0, {plain} ON 1 FROM [C]");
            let (path, body) = ("ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": q }));
            let admin = cells_read(s.ok("a", "POST", path, body.clone()));
            assert_eq!(admin[..2], [json!(of_c), json!(of_a)], "{x}");
            let u = cells_read(ok_u(&s, "a", "POST", path, body));
            assert_eq!((&u[0], &u[1], &u[3]), (&null, &admin[1], &admin[3]), "{x}");
        }
        // So over a set of which one member is hidden there, by whatever
        // the tuple names of it.
        for (x, all) in [
            (format!("[b].[C].({v})"), 5),
            (format!("[b].[C].({here},{v})"), 5),
            (format!("[b].[C].({here}.Parent,{v})"), 15),
        ] {
            let q = format!(
                "WITH MEMBER [M].[M].[x] AS Sum({{[P].[P].[a],[P].[P].[c]}}, {x}) \
                 SELECT {{[M].[M].[x]}} ON 0, {{[P].[P].[Y]}} ON 1 FROM [C]"
            );
            let (path, body) = ("ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": q }));
            assert_eq!(cells_read(s.ok("a", "POST", path, body.clone())), [json!(all)], "{x}");
            assert_eq!(cells_read(ok_u(&s, "a", "POST", path, body)), [Value::Null], "{x}");
        }
        // A member the tuple names stands, whatever the row; what a
        // condition beside it asks of the row's is asked of none.
        let (u, admin) = read(&format!("[P].[P].[a],{v}"), plain);
        assert_eq!((u, admin), (vec![json!(1); 4], vec![json!(1); 4]));
        for asked in [
            "[P].[P].[Size] = 7",
            "[P].[P].CurrentMember.Properties(\"Size\", TYPED) = 7",
            "[P].[P].CurrentMember.Name = \"c\"",
        ] {
            let x = format!("[P].[P].[a],Filter({{{v}}}, {asked}).Item(0)");
            let (u, admin) = read(&x, plain);
            assert_eq!((&u[0], &admin[0]), (&null, &json!(1)), "{asked}");
        }
        // (The same of a row the user may see there.)
        let (u, _) = read(&format!("[P].[P].[b],Filter({{{v}}}, [P].[P].[Size] = 5).Item(0)"), plain);
        assert_eq!((&u[0], &u[1]), (&null, &json!(2)));
    }
}

/// An expression within the tuple of another database's cube reads no
/// other cube there that the user may not read, as a query there reads
/// none; and it knows who asks.
#[test]
fn a_tuple_there_reads_no_cube_the_user_may_not_read_there() {
    let s = of_two_hierarchies(false);
    s.cube("b", "Secret", &["P", "M"]);
    s.put("b", "Secret", &[("P", "b"), ("M", "v")], json!(5));
    s.cube("b", "}CubeSecurity", &["}Cubes", "}Groups"]);
    s.put("b", "}CubeSecurity", &[("}Cubes", "C"), ("}Groups", "Gb")], json!("READ"));
    let inner = "Filter({[P].[P].[a],[P].[P].[b]}, [Secret].([M].[M].[v]) = 5).Item(0).Item(0)";
    let there = format!("SELECT {{{inner}}} ON 0 FROM [C] WHERE ([M].[M].[v])");
    let here = format!("WITH MEMBER [M].[M].[x] AS [b].[C].({inner},[M].[M].[v]) SELECT {{[M].[M].[x]}} ON 0 FROM [C]");
    let path = "ExecuteMDX?$expand=Cells($select=Value)";
    let (status, refused) = by_u(&s, "b", "POST", path, json!({ "MDX": there }));
    assert_eq!((status, &refused["error"]["code"]), (400, &json!("65")), "{refused}");
    let (status, v) = by_u(&s, "a", "POST", path, json!({ "MDX": here }));
    assert_eq!((status, &v["error"]), (400, &refused["error"]), "{v}");
    assert_eq!(cells_read(s.ok("a", "POST", path, json!({ "MDX": here }))), [json!(2)]);
    // One who may read it there.
    s.put("b", "}CubeSecurity", &[("}Cubes", "Secret"), ("}Groups", "Gb")], json!("READ"));
    assert_eq!(cells_read(ok_u(&s, "a", "POST", path, json!({ "MDX": here }))), [json!(2)]);
    let who = "WITH MEMBER [M].[M].[x] AS [b].[C].([P].[P].[b],Filter({[M].[M].[v]}, USERNAME = \"u\").Item(0))
               SELECT {[M].[M].[x]} ON 0 FROM [C]";
    assert_eq!(cells_read(ok_u(&s, "a", "POST", path, json!({ "MDX": who }))), [json!(2)]);
}

/// A dimension the query has not and the tuple leaves out stands at the
/// other database's default member, everybody's: where the user may not see
/// it there the cell is empty, not that of the first member they may.
/// (The sum of a and b, X, was shown in place of all four's.) And an
/// attribute summed there over leaves of which one is hidden is empty.
#[test]
fn a_default_member_hidden_from_the_user_there_is_no_other_cell() {
    let s = of_two_hierarchies(false);
    s.dim("a", "K", "k", "");
    s.cube("a", "E", &["K", "M"]);
    let attribute = json!({ "Name": "Size", "Type": "Numeric" });
    s.ok("b", "POST", "Dimensions('P')/Hierarchies('P')/ElementAttributes", attribute);
    for (e, n) in [("a", 5), ("b", 6), ("c", 7), ("d", 8), ("T", 9), ("X", 3)] {
        s.put("b", "}ElementAttributes_P", &[("P", e), ("}ElementAttributes_P", "Size")], json!(n));
    }
    let size = "[}ElementAttributes_P].[}ElementAttributes_P].[Size]";
    let q = |from: &str, rows: &str, x: &str| {
        format!("WITH MEMBER [M].[M].[x] AS [b].{x} SELECT {{[M].[M].[x]}} ON 0, {{{rows}}} ON 1 FROM [{from}]")
    };
    let path = "ExecuteMDX?$expand=Cells($select=Value)";
    let read = |q: &str| {
        let body = json!({ "MDX": q });
        (cells_read(ok_u(&s, "a", "POST", path, body.clone())), cells_read(s.ok("a", "POST", path, body)))
    };
    let (value, attribute) = ("[C].([M].[M].[v])".to_string(), format!("[}}ElementAttributes_P].({size})"));
    let lookup = q("E", "[K].[K].[k]", &value);
    let looked_up = q("E", "[K].[K].[k]", &attribute);
    assert_eq!(read(&lookup), (vec![json!(15)], vec![json!(15)]));
    s.cube("b", "}ElementSecurity_P", &["P", "}Groups"]);
    for e in ["T", "X", "Y", "a", "b", "c", "d", "Alt:N", "Alt:S", "Alt:Q"] {
        let level = if ["T", "c"].contains(&e) { "NONE" } else { "READ" };
        let right = json!({ "Cells": [{ "Tuple": [e, "Gb"] }], "Value": level });
        s.ok("b", "POST", &format!("Cubes('%7DElementSecurity_P')/{SCHEMA_ALIAS}.Update"), right);
    }
    assert_eq!(read(&lookup), (vec![Value::Null], vec![json!(15)]));
    assert_eq!(read(&looked_up), (vec![Value::Null], vec![json!(9)]));
    // A formula that reads such a cell, or one of an element hidden there,
    // gives nothing either: not 100.
    for (x, want) in [
        ("[C].([M].[M].[v]) + 100", 115),
        ("[C].([P].[P].[c],[M].[M].[v]) + 100", 104),
        ("[C].({[P].[P].[c]},[M].[M].[v]) + 100", 104),
        ("[C].(IIF([P].[P].[c].Parent IS [P].[P].[Y],[P].[P].[a],[P].[P].[b]),[M].[M].[v]) + 100", 101),
    ] {
        assert_eq!(read(&q("E", "[K].[K].[k]", x)), (vec![Value::Null], vec![json!(want)]), "{x}");
    }
    // A member named takes the place of none.
    assert_eq!(read(&q("E", "[K].[K].[k]", "[C].([P].[P].[X],[M].[M].[v])")), (vec![json!(3)], vec![json!(3)]));
    // X and N: a and b, 11; Y and N: c and d, 15, or none.
    let rows = "([P].[P].[X],[P].[Alt].[N]),([P].[P].[Y],[P].[Alt].[N])";
    assert_eq!(read(&q("C", rows, &attribute)), (vec![json!(11), Value::Null], vec![json!(11), json!(15)]));
}

/// A row's member hidden from the user in the other database gives nothing
/// there also beside members of an earlier dimension that meet at several
/// leaves: a formula that reads such a cell is no sum of the rest. (It was
/// taken for a cell that is empty for everybody: 10, for 10 and 5.)
#[test]
fn a_hidden_row_beside_members_that_meet_there_gives_a_formula_nothing() {
    let s = of_two_hierarchies(false);
    for db in ["b", "a"] {
        s.dim(db, "K", "k l", "");
        s.cube(db, "R", &["P", "K", "M"]);
    }
    for k in ["k", "l"] {
        s.put("a", "R", &[("P", "d"), ("K", k), ("M", "v")], json!(10));
        for (e, n) in [("c", 2), ("d", 3)] {
            s.put("b", "R", &[("P", e), ("K", k), ("M", "v")], json!(n));
        }
    }
    s.cube("b", "}ElementSecurity_K", &["K", "}Groups"]);
    for (e, level) in [("k", "NONE"), ("l", "READ")] {
        s.put("b", "}ElementSecurity_K", &[("K", e), ("}Groups", "Gb")], json!(level));
    }
    // Y and N are c and d there: 2 + 3. In this database d holds 10.
    let rows = "{[P].[P].[Y]} * {[P].[Alt].[N]} * {[K].[K].[k],[K].[K].[l]}";
    for x in ["[M].[M].[v] + [b].[R].([M].[M].[v])", "[M].[M].[v] + [b].[R].([P].[P].[Y],[P].[Alt].[N],[M].[M].[v])"] {
        let q = format!("WITH MEMBER [M].[M].[x] AS {x} SELECT {{[M].[M].[x]}} ON 0, {rows} ON 1 FROM [R]");
        let (path, body) = ("ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": q }));
        assert_eq!(cells_read(s.ok("a", "POST", path, body.clone())), [json!(15), json!(15)], "{x}");
        assert_eq!(cells_read(ok_u(&s, "a", "POST", path, body)), [Value::Null, json!(15)], "{x}");
    }
    // Over a set, its own member hidden there gives nothing, as one named
    // beside the set's.
    for (x, all, own) in [
        ("Sum({[K].[K].[k],[K].[K].[l]}, [b].[R].([M].[M].[v]))", 10, Value::Null),
        ("Sum({[K].[K].[k],[K].[K].[l]}, [b].[R].([K].[K].[k],[M].[M].[v]))", 10, Value::Null),
        ("Sum({[K].[K].[k],[K].[K].[l]}, [b].[R].([K].[K].[l],[M].[M].[v]))", 10, json!(10)),
        (
            "Sum({[K].[K].[k],[K].[K].[l]}, IIF([K].[K].CurrentMember.Name = \"l\", [b].[R].([K].[K].[k],[M].[M].[v]), 7))",
            12,
            Value::Null,
        ),
        ("Count(Filter({[K].[K].[k],[K].[K].[l]}, [b].[R].([M].[M].[v]) > 1))", 2, Value::Null),
        ("Count(Filter({[K].[K].[k],[K].[K].[l]}, [b].[R].([K].[K].[k],[M].[M].[v]) > 1))", 2, Value::Null),
    ] {
        let rows = "{[P].[P].[Y]} * {[P].[Alt].[N]}";
        let q = format!("WITH MEMBER [M].[M].[x] AS {x} SELECT {{[M].[M].[x]}} ON 0, {rows} ON 1 FROM [R]");
        let (path, body) = ("ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": q }));
        assert_eq!(cells_read(s.ok("a", "POST", path, body.clone())), [json!(all)], "{x}");
        assert_eq!(cells_read(ok_u(&s, "a", "POST", path, body)), [own], "{x}");
    }
}

/// A cell of another database named in a query (`[b].[C].(tuple)`): which
/// elements are hidden is asked of that database's model, not of the one
/// the query runs in. (`n` has no element security cube at all, `b` has
/// one, then none, then one again.)
#[test]
fn a_cell_there_is_hidden_as_that_databases_element_security_has_it() {
    let s = secured();
    s.dim("n", "H", "h1", "");
    s.dim("n", "HM", "x", "");
    s.cube("n", "Own", &["H", "HM"]);
    let mdx = "WITH MEMBER [HM].[HM].[one] AS [b].[C].([R].[R].[r1], [M].[M].[v]) \
               MEMBER [HM].[HM].[two] AS [b].[C].([R].[R].[r2], [M].[M].[v]) \
               SELECT {[HM].[HM].[one], [HM].[HM].[two]} ON 0, {[H].[H].[h1]} ON 1 FROM [Own]";
    let values = || {
        let v = ok_u(&s, "n", "POST", "ExecuteMDX?$select=ID&$expand=Cells($select=Value)", json!({ "MDX": mdx }));
        v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(values(), [json!(1), Value::Null]);
    s.ok("b", "DELETE", "Cubes('%7DElementSecurity_R')", Value::Null);
    assert_eq!(values(), [json!(1), json!(2)]);
    s.cube("b", "}ElementSecurity_R", &["R", "}Groups"]);
    s.put("b", "}ElementSecurity_R", &[("R", "r2"), ("}Groups", "Gb")], json!("READ"));
    assert_eq!(values(), [Value::Null, json!(2)]);
}

/// What a value written through a cellset there needs is asked of the rights
/// the user has there, none of those they have here: the right on the cube
/// and on the total a value is spread from, the capability to spread, and
/// the elements a picklist offers. `u` is in other groups here, `boss` is an
/// administrator here alone.
#[test]
fn a_spread_through_the_cellset_goes_by_the_rights_there() {
    let s = Server::start(&["b", "a"], true);
    let user = |db: &str, name: &str, group: &str| {
        let groups = [format!("Groups('{group}')")];
        s.ok(db, "POST", "Users", json!({ "Name": name, "Password": "p", "Groups@odata.bind": groups }));
    };
    for (db, group) in [("b", "Gb"), ("a", "Ga")] {
        s.ok(db, "POST", "Groups", json!({ "Name": group }));
        user(db, "u", group);
    }
    user("a", "boss", "ADMIN");
    user("b", "boss", "Gb");
    s.dim("b", "R", "Total:C r1 r2", "Total>r1 Total>r2");
    s.dim("b", "M", "v p:S", "");
    s.cube("b", "C", &["R", "M"]);
    s.picklist("b", "M", "p", "dimension:R");
    s.cube("b", "}CubeSecurity", &["}Cubes", "}Groups"]);
    s.put("b", "}CubeSecurity", &[("}Cubes", "C"), ("}Groups", "Gb")], json!("WRITE"));
    let fill = |v: i32| ["r1", "r2"].iter().for_each(|r| s.put("b", "C", &[("R", r), ("M", "v")], json!(v)));
    let total = || s.values("b", "SELECT {[M].[M].[v]} ON 0, {[R].[R].[Total]} ON 1 FROM [C]")[0].clone();
    let write = |who: &str, action: bool, ordinal: u64, value: Value| {
        let query = json!({ "MDX": "SELECT {[M].[M].[v], [M].[M].[p]} ON 0, {[R].[R].Members} ON 1 FROM [b].[C]" });
        let (status, v) = s.by("a", who, "p", "POST", "ExecuteMDX?$select=ID", query);
        assert_eq!(status, 201, "{who}: {v}");
        let id = v["ID"].as_str().unwrap();
        let updates = json!([{ "Ordinal": ordinal, "Value": value }]);
        match action {
            true => {
                let path = format!("Cellsets('{id}')/{SCHEMA_ALIAS}.UpdateCells");
                s.by("a", who, "p", "POST", &path, json!({ "Updates": updates }))
            }
            false => s.by("a", who, "p", "PATCH", &format!("Cellsets('{id}')/Cells"), updates),
        }
    };
    let every = [("u", true), ("u", false), ("boss", true), ("boss", false)];
    for (who, action) in every {
        fill(1);
        let (status, v) = write(who, action, 0, json!("P60"));
        assert_eq!((status, total()), (204, json!(60)), "{who} {action}: {v}");
    }
    // The capability is asked of Gb there.
    let capability = |to: &str, value: &str| {
        let at = [("}Features", "Allow Spreading"), ("}Permissions", "EXECUTE"), ("}Groups", to)];
        s.put(if to == "Ga" { "a" } else { "b" }, "}Capabilities", &at, json!(value));
    };
    capability("Ga", "DENY");
    fill(1);
    assert_eq!(write("u", true, 0, json!("P60")).0, 204);
    capability("Gb", "DENY");
    for (who, action) in every {
        let (status, v) = write(who, action, 0, json!("P70"));
        assert_eq!((status, total()), (403, json!(60)), "{who} {action}: {v}");
    }
    capability("Gb", "GRANT");
    // The total is read-only to Gb there, its leaves are not.
    s.cube("b", "}CellSecurity_C", &["R", "M", "}Groups"]);
    s.put("b", "}CellSecurity_C", &[("R", "Total"), ("M", "v"), ("}Groups", "Gb")], json!("READ"));
    for (who, action) in every {
        let (status, v) = write(who, action, 0, json!("P70"));
        assert_eq!((status, total()), (400, json!(60)), "{who} {action}: {v}");
    }
    // An element hidden from Gb there is none of the picklist's.
    s.cube("b", "}ElementSecurity_R", &["R", "}Groups"]);
    for r in ["Total", "r1"] {
        s.put("b", "}ElementSecurity_R", &[("R", r), ("}Groups", "Gb")], json!("WRITE"));
    }
    for (who, action) in every {
        assert_eq!(write(who, action, 3, json!("r1")).0, 204, "{who} {action}");
        let (status, v) = write(who, action, 3, json!("r2"));
        assert_eq!(status, 400, "{who} {action}: {v}");
    }
}
