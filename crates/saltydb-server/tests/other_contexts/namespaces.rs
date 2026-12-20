//! The same name in two users' namespaces of one database: private
//! subsets and views, sandboxes, session subsets and spreading holds, made
//! by each with other contents and read in turns. Each user reads their
//! own; another's of the same name is never found in its place.

use super::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use serde_json::{json, Value};

const D: &str = "d";
const H: &str = "Dimensions('R')/Hierarchies('R')";

/// `d`: C (R x M), Tot = r1 + r2 + r3; v of r_k is k, w = v * 10 by a
/// rule. Users u, o, o2 of group G, who may write C.
pub fn model() -> Server {
    let s = Server::start(&[D], true);
    s.dim(D, "R", "Tot:C r1 r2 r3", "Tot>r1 Tot>r2 Tot>r3");
    s.dim(D, "M", "v w", "");
    s.cube(D, "C", &["R", "M"]);
    s.rules(D, "C", "['w'] = N: ['v'] * 10;");
    for k in 1..=3 {
        s.put(D, "C", &[&format!("r{k}"), "v"], json!(k));
    }
    s.group(D, "G", &["u", "o", "o2"]);
    s.grant(D, "}CubeSecurity", &["}Cubes", "}Groups"], &["C", "G"], "WRITE");
    s
}

/// The rows of a query of a subset of R, as `user` (`None`: the
/// administrator) reads it.
fn subset_rows(s: &Server, user: Option<&str>, name: &str) -> Vec<String> {
    s.rows_as(D, user, &format!("SELECT {{[M].[M].[v]}} ON 0, {} ON 1 FROM [C]", subset_set("R", name)), 1)
}

/// The status of a query of a subset of R by `user`.
fn subset_status(s: &Server, user: &str, name: &str) -> u16 {
    let mdx = format!("SELECT {{[M].[M].[v]}} ON 0, {} ON 1 FROM [C]", subset_set("R", name));
    s.by(D, user, "POST", "ExecuteMDX?$select=ID", json!({ "MDX": mdx })).0
}

fn private_subset(s: &Server, user: &str, name: &str, expression: &str) {
    s.ok_by(D, user, "POST", &format!("{H}/PrivateSubsets"), json!({ "Name": name, "Expression": expression }));
}

fn session_subset(s: &Server, user: &str, name: &str, expression: &str) {
    s.ok_by(
        D,
        user,
        "POST",
        &format!("{H}/{SCHEMA_ALIAS}.CreateSessionSubset"),
        json!({ "Subset": { "Name": name, "Expression": expression } }),
    );
}

/// The element names of a subset as a route shows them.
fn subset_elements(s: &Server, user: &str, path: &str) -> (u16, Vec<String>) {
    let (st, v) = s.by(D, user, "GET", &format!("{path}?$expand=Elements($select=Name)"), Value::Null);
    if st != 200 {
        return (st, vec![]);
    }
    let names = v["Elements"].as_array().unwrap().iter().map(|e| e["Name"].as_str().unwrap().to_string()).collect();
    (st, names)
}

/// (r1, v) as `user` reads it in sandbox `name` (`None`: refused).
fn r1_in(s: &Server, user: &str, name: &str) -> Option<Value> {
    let (st, v) = s.by(
        D,
        user,
        "POST",
        &format!("ExecuteMDX?!sandbox={name}&$expand=Cells($select=Value)"),
        json!({ "MDX": "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]" }),
    );
    (st == 201).then(|| v["Cells"][0]["Value"].clone())
}

fn write_r1_in(s: &Server, user: &str, sandbox: &str, value: i64) -> u16 {
    s.by(
        D,
        user,
        "POST",
        &format!("Cubes('C')/{SCHEMA_ALIAS}.Update?!sandbox={sandbox}"),
        json!({ "Cells": [{ "Tuple": ["r1", "v"] }], "Value": value }),
    )
    .0
}

fn base_r1(s: &Server) -> Value {
    s.values(D, "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]")[0].clone()
}

/// Two users' private subsets of one name and other elements: each
/// user's query, and each user's read of the subset, is their own, in
/// turns; the administrator has none of that name.
#[test]
fn private_subsets_of_one_name_are_each_users_own() {
    let s = model();
    private_subset(&s, "u", "PS", "{[R].[R].[r1]}");
    private_subset(&s, "o", "PS", "{[R].[R].[r2], [R].[R].[r3]}");
    for _ in 0..2 {
        assert_eq!(subset_rows(&s, Some("u"), "PS"), ["r1"]);
        assert_eq!(subset_rows(&s, Some("o"), "PS"), ["r2", "r3"]);
    }
    assert_eq!(subset_elements(&s, "u", &format!("{H}/PrivateSubsets('PS')")), (200, vec!["r1".into()]));
    assert_eq!(subset_elements(&s, "o", &format!("{H}/PrivateSubsets('PS')")), (200, vec!["r2".into(), "r3".into()]));
    let (st, v) = s.call(D, "GET", &format!("{H}/PrivateSubsets?$select=Name"), Value::Null);
    assert_eq!((st, names(&v)), (200, Vec::<String>::new()), "the administrator's own");
    let (st, _) = s.call(D, "GET", &format!("{H}/PrivateSubsets('PS')"), Value::Null);
    assert_eq!(st, 404);
}

/// A user's private subset comes before the public one of the same name
/// for that user alone; deleted, the public one is theirs again.
#[test]
fn a_private_subset_comes_before_the_public_one_for_its_user_alone() {
    let s = model();
    s.ok(D, "POST", &format!("{H}/Subsets"), json!({ "Name": "PS", "Expression": "{[R].[R].[r3]}" }));
    private_subset(&s, "u", "PS", "{[R].[R].[r1]}");
    assert_eq!(subset_rows(&s, Some("u"), "PS"), ["r1"]);
    assert_eq!(subset_rows(&s, Some("o"), "PS"), ["r3"]);
    assert_eq!(subset_rows(&s, None, "PS"), ["r3"]);
    assert_eq!(subset_elements(&s, "u", &format!("{H}/Subsets('PS')")), (200, vec!["r3".into()]));
    s.ok_by(D, "u", "DELETE", &format!("{H}/PrivateSubsets('PS')"), Value::Null);
    assert_eq!(subset_rows(&s, Some("u"), "PS"), ["r3"]);
}

/// One user's private subset deleted: the other's of that name stays, and
/// the one who deleted theirs finds none.
#[test]
fn a_private_subset_deleted_leaves_the_others_of_its_name() {
    let s = model();
    private_subset(&s, "u", "PS", "{[R].[R].[r1]}");
    private_subset(&s, "o", "PS", "{[R].[R].[r2]}");
    s.ok_by(D, "u", "DELETE", &format!("{H}/PrivateSubsets('PS')"), Value::Null);
    assert_eq!(subset_status(&s, "u", "PS"), 400);
    assert_eq!(subset_rows(&s, Some("o"), "PS"), ["r2"]);
    let (st, _) = s.by(D, "u", "DELETE", &format!("{H}/PrivateSubsets('PS')"), Value::Null);
    assert_eq!(st, 404, "deleted twice");
    assert_eq!(subset_rows(&s, Some("o"), "PS"), ["r2"]);
}

/// A private subset edited by its user: the other user's of the same name
/// is not.
#[test]
fn a_private_subset_edited_leaves_the_others_of_its_name() {
    let s = model();
    private_subset(&s, "u", "PS", "{[R].[R].[r1]}");
    private_subset(&s, "o", "PS", "{[R].[R].[r2]}");
    s.ok_by(D, "u", "PATCH", &format!("{H}/PrivateSubsets('PS')"), json!({ "Expression": "{[R].[R].[r3]}" }));
    assert_eq!(subset_rows(&s, Some("u"), "PS"), ["r3"]);
    assert_eq!(subset_rows(&s, Some("o"), "PS"), ["r2"]);
}

/// Two users' private views of one name and other queries: each runs
/// their own, in turns; neither finds the other's.
#[test]
fn private_views_of_one_name_are_each_users_own() {
    let s = model();
    for (user, row) in [("u", "r1"), ("o", "r2")] {
        s.ok_by(
            D,
            user,
            "POST",
            "Cubes('C')/PrivateViews",
            mdx_view("PV", &format!("SELECT {{[M].[M].[v], [M].[M].[w]}} ON 0, {{[R].[R].[{row}]}} ON 1 FROM [C]")),
        );
    }
    let run = |user: &str| {
        let v = s.ok_by(
            D,
            user,
            "POST",
            &format!("Cubes('C')/PrivateViews('PV')/{SCHEMA_ALIAS}.Execute?$expand=Cells($select=Value)"),
            Value::Null,
        );
        v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect::<Vec<_>>()
    };
    for _ in 0..2 {
        assert_eq!(run("u"), [json!(1), json!(10)]);
        assert_eq!(run("o"), [json!(2), json!(20)]);
    }
    let v = s.ok_by(D, "u", "GET", "Cubes('C')/PrivateViews('PV')?$select=Name,MDX", Value::Null);
    assert!(v["MDX"].as_str().unwrap().contains("[r1]"), "{v}");
    let (st, _) = s.call(D, "GET", "Cubes('C')/PrivateViews('PV')", Value::Null);
    assert_eq!(st, 404, "the administrator has none");
    s.ok_by(D, "o", "DELETE", "Cubes('C')/PrivateViews('PV')", Value::Null);
    assert_eq!(run("u"), [json!(1), json!(10)]);
    let (st, _) = s.by(D, "o", "GET", "Cubes('C')/PrivateViews('PV')", Value::Null);
    assert_eq!(st, 404);
}

/// A public view and a user's private view of one name: each route runs
/// its own, for every user.
#[test]
fn a_public_and_a_private_view_of_one_name_each_run_their_own() {
    let s = model();
    s.ok(D, "POST", "Cubes('C')/Views", mdx_view("V", "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r3]} ON 1 FROM [C]"));
    s.ok_by(
        D,
        "u",
        "POST",
        "Cubes('C')/PrivateViews",
        mdx_view("V", "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]"),
    );
    let run = |user: &str, kind: &str| {
        let (st, v) = s.by(
            D,
            user,
            "POST",
            &format!("Cubes('C')/{kind}('V')/{SCHEMA_ALIAS}.Execute?$expand=Cells($select=Value)"),
            Value::Null,
        );
        (st, v["Cells"][0]["Value"].clone())
    };
    assert_eq!(run("u", "PrivateViews"), (201, json!(1)));
    assert_eq!(run("u", "Views"), (201, json!(3)));
    assert_eq!(run("o", "Views"), (201, json!(3)));
    assert_eq!(run("o", "PrivateViews").0, 404);
}

/// Two users' sandboxes of one name: each reads and writes their own, the
/// base data stays, each lists their own alone.
#[test]
fn sandboxes_of_one_name_are_each_users_own() {
    let s = model();
    for (user, value) in [("u", 100), ("o", 200)] {
        s.ok_by(D, user, "POST", "Sandboxes", json!({ "Name": "S" }));
        assert_eq!(write_r1_in(&s, user, "S", value), 204, "{user}");
    }
    for _ in 0..2 {
        assert_eq!(r1_in(&s, "u", "S"), Some(json!(100)));
        assert_eq!(r1_in(&s, "o", "S"), Some(json!(200)));
    }
    assert_eq!(base_r1(&s), json!(1));
    for user in ["u", "o"] {
        let v = s.ok_by(D, user, "GET", "Sandboxes?$select=Name", Value::Null);
        assert_eq!(names(&v), ["S"], "{user}");
    }
    // The rule reads the sandbox's own v.
    let (st, v) = s.by(
        D,
        "o",
        "POST",
        "ExecuteMDX?!sandbox=S&$expand=Cells($select=Value)",
        json!({ "MDX": "SELECT {[M].[M].[w]} ON 0, {[R].[R].[r1], [R].[R].[Tot]} ON 1 FROM [C]" }),
    );
    assert_eq!(st, 201, "{v}");
    assert_eq!(v["Cells"][0]["Value"], json!(2000));
    assert_eq!(v["Cells"][1]["Value"], json!(2050));
    // One deleted, the other stays.
    s.ok_by(D, "u", "DELETE", "Sandboxes('S')", Value::Null);
    assert_eq!(r1_in(&s, "u", "S"), None);
    assert_eq!(r1_in(&s, "o", "S"), Some(json!(200)));
}

/// A user's own sandbox comes before one of the same name shared with
/// them; their own deleted, they read and write the shared one.
#[test]
fn a_users_own_sandbox_comes_before_one_shared_with_them() {
    let s = model();
    s.ok_by(D, "o", "POST", "Sandboxes", json!({ "Name": "S" }));
    assert_eq!(write_r1_in(&s, "o", "S", 200), 204);
    s.ok_by(D, "o", "POST", "Sandboxes('S')/saltydb.Share", json!({ "Users": ["u"] }));
    s.ok_by(D, "u", "POST", "Sandboxes", json!({ "Name": "S" }));
    assert_eq!(write_r1_in(&s, "u", "S", 100), 204);
    assert_eq!(r1_in(&s, "u", "S"), Some(json!(100)));
    assert_eq!(r1_in(&s, "o", "S"), Some(json!(200)));
    s.ok_by(D, "u", "DELETE", "Sandboxes('S')", Value::Null);
    assert_eq!(r1_in(&s, "u", "S"), Some(json!(200)));
    assert_eq!(write_r1_in(&s, "u", "S", 300), 204);
    assert_eq!(r1_in(&s, "o", "S"), Some(json!(300)));
    assert_eq!(base_r1(&s), json!(1));
}

/// Two owners share sandboxes of one name with one user: the user reads
/// and writes one and the same of them, every time (the other owner's
/// stays as it was); the one they use deleted, they use the other.
#[test]
fn sandboxes_of_one_name_shared_by_two_owners() {
    let s = model();
    for (owner, value) in [("o", 11), ("o2", 22)] {
        s.ok_by(D, owner, "POST", "Sandboxes", json!({ "Name": "P" }));
        assert_eq!(write_r1_in(&s, owner, "P", value), 204);
        s.ok_by(D, owner, "POST", "Sandboxes('P')/saltydb.Share", json!({ "Users": ["u"] }));
    }
    let first = r1_in(&s, "u", "P").expect("a shared sandbox");
    assert!(first == json!(11) || first == json!(22), "{first}");
    for _ in 0..3 {
        assert_eq!(r1_in(&s, "u", "P"), Some(first.clone()));
    }
    assert_eq!(write_r1_in(&s, "u", "P", 33), 204);
    assert_eq!(r1_in(&s, "u", "P"), Some(json!(33)));
    let (used, other, other_value) = if first == json!(11) { ("o", "o2", 22) } else { ("o2", "o", 11) };
    assert_eq!(r1_in(&s, used, "P"), Some(json!(33)), "written to the one read");
    assert_eq!(r1_in(&s, other, "P"), Some(json!(other_value)), "the other untouched");
    s.ok_by(D, used, "DELETE", "Sandboxes('P')", Value::Null);
    assert_eq!(r1_in(&s, "u", "P"), Some(json!(other_value)));
}

/// A sandbox shared with u is not shared with o; o's own of that name is
/// o's.
#[test]
fn a_sandbox_shared_with_one_user_is_not_anothers() {
    let s = model();
    s.ok_by(D, "o2", "POST", "Sandboxes", json!({ "Name": "P" }));
    assert_eq!(write_r1_in(&s, "o2", "P", 22), 204);
    s.ok_by(D, "o2", "POST", "Sandboxes('P')/saltydb.Share", json!({ "Users": ["u"] }));
    assert_eq!(r1_in(&s, "u", "P"), Some(json!(22)));
    assert_eq!(r1_in(&s, "o", "P"), None);
    assert!((400..500).contains(&write_r1_in(&s, "o", "P", 5)));
    s.ok_by(D, "o", "POST", "Sandboxes", json!({ "Name": "P" }));
    assert_eq!(r1_in(&s, "o", "P"), Some(json!(1)), "o's own, empty");
    assert_eq!(r1_in(&s, "o2", "P"), Some(json!(22)));
}

/// Two users' session subsets of one name: each their own, in turns, and
/// listed for their own sessions alone.
#[test]
fn session_subsets_of_one_name_are_each_sessions_own() {
    let s = model();
    session_subset(&s, "u", "SS", "{[R].[R].[r1]}");
    session_subset(&s, "o", "SS", "{[R].[R].[r2]}");
    for _ in 0..2 {
        assert_eq!(subset_rows(&s, Some("u"), "SS"), ["r1"]);
        assert_eq!(subset_rows(&s, Some("o"), "SS"), ["r2"]);
    }
    for (user, want) in [("u", "r1"), ("o", "r2")] {
        let v = s.ok_by(D, user, "GET", &format!("{H}/SessionSubsets?$select=Name"), Value::Null);
        assert_eq!(names(&v), ["SS"]);
        assert_eq!(subset_elements(&s, user, &format!("{H}/SessionSubsets('SS')")), (200, vec![want.to_string()]));
    }
    let v = s.ok(D, "GET", &format!("{H}/SessionSubsets?$select=Name"), Value::Null);
    assert_eq!(names(&v), Vec::<String>::new(), "the administrator's session has none");
}

/// A session subset comes before the user's private subset and the
/// public one of the same name, for its session alone.
#[test]
fn a_session_subset_comes_before_the_private_and_public_ones() {
    let s = model();
    s.ok(D, "POST", &format!("{H}/Subsets"), json!({ "Name": "X", "Expression": "{[R].[R].[r3]}" }));
    private_subset(&s, "u", "X", "{[R].[R].[r2]}");
    private_subset(&s, "o", "X", "{[R].[R].[Tot]}");
    session_subset(&s, "u", "X", "{[R].[R].[r1]}");
    assert_eq!(subset_rows(&s, Some("u"), "X"), ["r1"]);
    assert_eq!(subset_rows(&s, Some("o"), "X"), ["Tot"]);
    assert_eq!(subset_rows(&s, None, "X"), ["r3"]);
    // Another session of u: no session subset; u's private one.
    let other = s.sign_in(D, "u", "pw");
    let (st, v) = s.raw(
        D,
        &[("Cookie", &other)],
        "POST",
        "ExecuteMDX?$expand=Axes($expand=Tuples($expand=Members($select=Name)))",
        &json!({ "MDX": format!("SELECT {{[M].[M].[v]}} ON 0, {} ON 1 FROM [C]", subset_set("R", "X")) }),
    );
    assert_eq!(st, 201, "{v}");
    assert_eq!(tuple_names(&v["Axes"][1]), ["r2"]);
}

/// Two sessions of one user each have their own session subsets.
#[test]
fn two_sessions_of_one_user_have_their_own_session_subsets() {
    let s = model();
    let one = s.sign_in(D, "u", "pw");
    let two = s.sign_in(D, "u", "pw");
    assert_ne!(one, two);
    for (cookie, e) in [(&one, "r1"), (&two, "r3")] {
        let (st, v) = s.raw(
            D,
            &[("Cookie", cookie)],
            "POST",
            &format!("{H}/{SCHEMA_ALIAS}.CreateSessionSubset"),
            &json!({ "Subset": { "Name": "SS", "Expression": format!("{{[R].[R].[{e}]}}") } }),
        );
        assert_eq!(st, 201, "{v}");
    }
    for (cookie, e) in [(&one, "r1"), (&two, "r3"), (&one, "r1")] {
        let (st, v) = s.raw(
            D,
            &[("Cookie", cookie)],
            "POST",
            "ExecuteMDX?$expand=Axes($expand=Tuples($expand=Members($select=Name)))",
            &json!({ "MDX": format!("SELECT {{[M].[M].[v]}} ON 0, {} ON 1 FROM [C]", subset_set("R", "SS")) }),
        );
        assert_eq!(st, 201, "{v}");
        assert_eq!(tuple_names(&v["Axes"][1]), [e]);
    }
}

/// A user's cellset is theirs in every session of theirs, and by their
/// password sent with the request.
#[test]
fn a_cellset_is_its_users_in_every_session_of_theirs() {
    let s = model();
    let v = s.ok_by(
        D,
        "u",
        "POST",
        "ExecuteMDX?$select=ID",
        json!({ "MDX": "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r2]} ON 1 FROM [C]" }),
    );
    let id = v["ID"].as_str().unwrap().to_string();
    let other = s.sign_in(D, "u", "pw");
    let (st, v) = s.raw(D, &[("Cookie", &other)], "GET", &format!("Cellsets('{id}')/Cells(0)"), &Value::Null);
    assert_eq!((st, v["Value"].clone()), (200, json!(2)), "{v}");
    let auth = basic("u", "pw");
    let (st, v) = s.raw(D, &[("Authorization", &auth)], "GET", &format!("Cellsets('{id}')/Cells(0)"), &Value::Null);
    assert_eq!((st, v["Value"].clone()), (200, json!(2)), "{v}");
    let auth = basic("o", "pw");
    let (st, _) = s.raw(D, &[("Authorization", &auth)], "GET", &format!("Cellsets('{id}')/Cells(0)"), &Value::Null);
    assert_eq!(st, 404, "another user's");
}

/// A cellset of the rows `Tot, r1, r2, r3` and the column v made by
/// `user` (ordinals 0..3).
fn grid_of(s: &Server, user: &str) -> String {
    let v = s.ok_by(
        D,
        user,
        "POST",
        "ExecuteMDX?$select=ID",
        json!({ "MDX": "SELECT {[M].[M].[v]} ON 0, {[R].[R].[Tot], [R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 1 FROM [C]" }),
    );
    v["ID"].as_str().unwrap().to_string()
}

fn patch_cell(s: &Server, user: &str, id: &str, ordinal: u64, value: Value) {
    let (st, v) =
        s.by(D, user, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": ordinal, "Value": value }]));
    assert_eq!(st, 204, "{user} {ordinal}: {v}");
}

fn leaves(s: &Server) -> Vec<Value> {
    s.values(D, "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 1 FROM [C]")
}

/// A spreading hold is its user's: another user's spread over the total
/// goes over the cell held, the holder's own goes around it.
#[test]
fn a_hold_is_its_users_alone() {
    let s = model();
    let mine = grid_of(&s, "u");
    patch_cell(&s, "u", &mine, 1, json!("H"));
    let theirs = grid_of(&s, "o");
    patch_cell(&s, "o", &theirs, 0, json!("P60"));
    assert_eq!(leaves(&s), [json!(10), json!(20), json!(30)], "o's spread ignores u's hold");
    let mine = grid_of(&s, "u");
    patch_cell(&s, "u", &mine, 0, json!("P90"));
    assert_eq!(leaves(&s), [json!(10), json!(32), json!(48)], "u's spread keeps r1");
    // o's cellset shows no hold; u's does.
    let consolidated = |user: &str| {
        let id = grid_of(&s, user);
        let v =
            s.ok_by(D, user, "GET", &format!("Cellsets('{id}')/Cells?$select=Ordinal,Value,Updateable"), Value::Null);
        v["value"].as_array().unwrap().iter().map(|c| c["Updateable"].clone()).collect::<Vec<_>>()
    };
    let u_flags = consolidated("u");
    let o_flags = consolidated("o");
    assert_ne!(u_flags[1], o_flags[1], "u's r1 held, o's not: {u_flags:?} {o_flags:?}");
    assert_eq!(u_flags[2], o_flags[2]);
}

/// The rows of a view, run by `user` (`None`: the administrator).
fn view_rows(s: &Server, user: Option<&str>, kind: &str, view: &str) -> (u16, Vec<String>) {
    let path = format!(
        "Cubes('C')/{kind}('{view}')/{SCHEMA_ALIAS}.Execute?$expand=Axes($expand=Tuples($expand=Members($select=Name)))"
    );
    let (st, v) = match user {
        Some(u) => s.by(D, u, "POST", &path, Value::Null),
        None => s.call(D, "POST", &path, Value::Null),
    };
    (st, if st == 201 { tuple_names(&v["Axes"][1]) } else { vec![format!("{v}")] })
}

fn native_view(rows: &str) -> Value {
    json!({
        "@odata.type": format!("#{}.NativeView", saltydb_server::compat::TYPE_NAMESPACE),
        "Name": "NV",
        "Columns": [{ "Subset": { "Hierarchy@odata.bind": "Dimensions('M')/Hierarchies('M')", "Expression": "{[M].[M].[v]}" } }],
        "Rows": [{ "Subset@odata.bind": rows }],
    })
}

/// A public native view whose rows are bound to a public subset: every
/// user runs that subset, whatever private or session subset of its name
/// they have (as the view's definition shows it).
#[test]
fn a_public_native_view_runs_its_public_subset_for_every_user() {
    let s = model();
    s.ok(D, "POST", &format!("{H}/Subsets"), json!({ "Name": "PS", "Expression": "{[R].[R].[r3]}" }));
    s.ok(D, "POST", "Cubes('C')/Views", native_view(&format!("{H}/Subsets('PS')")));
    private_subset(&s, "u", "PS", "{[R].[R].[r1]}");
    session_subset(&s, "o", "PS", "{[R].[R].[r2]}");
    for user in [Some("u"), Some("o"), Some("o2"), None] {
        assert_eq!(view_rows(&s, user, "Views", "NV"), (201, vec!["r3".to_string()]), "{user:?}");
    }
    let v = s.ok_by(
        D,
        "u",
        "GET",
        "Cubes('C')/Views('NV')?$expand=Rows/Subset($select=Name;$expand=Elements($select=Name))",
        Value::Null,
    );
    let shown: Vec<&str> = v["Rows"][0]["Subset"]["Elements"]
        .as_array()
        .map(|a| a.iter().map(|e| e["Name"].as_str().unwrap()).collect())
        .unwrap_or_default();
    assert_eq!(shown, ["r3"], "{v}");
}

/// An MDX view naming a subset by the subset function: run by each user,
/// as their own query of it would be (their session subset, then their
/// private one, then the public one).
#[test]
fn an_mdx_views_subset_is_its_runners() {
    let s = model();
    s.ok(D, "POST", &format!("{H}/Subsets"), json!({ "Name": "PS", "Expression": "{[R].[R].[r3]}" }));
    s.ok(
        D,
        "POST",
        "Cubes('C')/Views",
        mdx_view("MV", &format!("SELECT {{[M].[M].[v]}} ON 0, {} ON 1 FROM [C]", subset_set("R", "PS"))),
    );
    private_subset(&s, "u", "PS", "{[R].[R].[r1]}");
    session_subset(&s, "o", "PS", "{[R].[R].[r2]}");
    for _ in 0..2 {
        assert_eq!(view_rows(&s, Some("u"), "Views", "MV"), (201, vec!["r1".to_string()]));
        assert_eq!(view_rows(&s, Some("o"), "Views", "MV"), (201, vec!["r2".to_string()]));
        assert_eq!(view_rows(&s, Some("o2"), "Views", "MV"), (201, vec!["r3".to_string()]));
    }
}

/// A private native view of u bound to u's private subset: u runs it; the
/// public subset of the same name stays the public view's.
#[test]
fn a_private_native_view_bound_to_a_private_subset() {
    let s = model();
    s.ok(D, "POST", &format!("{H}/Subsets"), json!({ "Name": "PS", "Expression": "{[R].[R].[r3]}" }));
    private_subset(&s, "u", "PS", "{[R].[R].[r1]}");
    let (st, v) = s.by(D, "u", "POST", "Cubes('C')/PrivateViews", native_view(&format!("{H}/PrivateSubsets('PS')")));
    assert_eq!(st, 201, "{v}");
    assert_eq!(view_rows(&s, Some("u"), "PrivateViews", "NV"), (201, vec!["r1".to_string()]));
    s.ok(D, "POST", "Cubes('C')/Views", native_view(&format!("{H}/Subsets('PS')")));
    assert_eq!(view_rows(&s, Some("u"), "Views", "NV"), (201, vec!["r3".to_string()]));
    assert_eq!(view_rows(&s, Some("u"), "PrivateViews", "NV"), (201, vec!["r1".to_string()]));
}

/// The subset function's scope argument: "PUBLIC" takes the public subset
/// of the name, before the user's private or session subset; without it
/// (or with "PRIVATE") theirs comes first.
#[test]
fn the_subset_functions_public_scope_takes_the_public_subset() {
    let s = model();
    s.ok(D, "POST", &format!("{H}/Subsets"), json!({ "Name": "PS", "Expression": "{[R].[R].[r3]}" }));
    private_subset(&s, "u", "PS", "{[R].[R].[r1]}");
    session_subset(&s, "o", "PS", "{[R].[R].[r2]}");
    let f = saltydb_core::compat::SUBSET_TO_SET;
    let query = |scope: &str| format!("SELECT {{[M].[M].[v]}} ON 0, {{{f}([R].[R], \"PS\"{scope})}} ON 1 FROM [C]");
    for (user, own) in [("u", "r1"), ("o", "r2"), ("o2", "r3")] {
        assert_eq!(s.rows_as(D, Some(user), &query(", \"PUBLIC\""), 1), ["r3"], "{user}");
        assert_eq!(s.rows_as(D, Some(user), &query(", \"public\""), 1), ["r3"], "{user}");
        assert_eq!(s.rows_as(D, Some(user), &query(""), 1), [own], "{user}");
        assert_eq!(s.rows_as(D, Some(user), &query(", \"PRIVATE\""), 1), [own], "{user}");
    }
    // No public subset of the name: refused, whatever the user has.
    s.ok(D, "DELETE", &format!("{H}/Subsets('PS')"), Value::Null);
    let (st, _) = s.by(D, "u", "POST", "ExecuteMDX", json!({ "MDX": query(", \"PUBLIC\"") }));
    assert_eq!(st, 400);
}
