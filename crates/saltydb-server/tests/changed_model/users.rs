//! What a user had (private subsets and views, sandboxes, those shared
//! with them, session subsets), after the user was deleted and made again
//! under the same name: the user made again is another, and has none of
//! it.

use super::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::type_namespace;
use serde_json::{json, Value};

const H: &str = "Dimensions('R')/Hierarchies('R')";

/// `model`, group G, users u and o (G), who may write C.
fn two_users() -> Server {
    let s = Server::secured();
    model(&s);
    s.ok("POST", "Groups", json!({ "Name": "G" }));
    s.user("u", &["G"]);
    s.user("o", &["G"]);
    s.cube("}CubeSecurity", &["}Cubes", "}Groups"]);
    s.put("}CubeSecurity", &["C", "G"], json!("WRITE"));
    s
}

fn again(s: &Server, user: &str) {
    s.delete(&format!("Users('{user}')"));
    s.user(user, &["G"]);
}

#[track_caller]
fn by_ok(s: &Server, user: &str, method: &str, path: &str, body: Value) -> Value {
    let (st, v) = s.by(user, method, path, body);
    assert!(st < 300, "{user} {method} {path}: {st} {v}");
    v
}

/// (r1, v) as `user` reads it in sandbox `sandbox`: `None` where the
/// read is refused.
fn in_sandbox(s: &Server, user: &str, sandbox: &str) -> Option<Value> {
    let (st, v) = s.by(
        user,
        "POST",
        &format!("ExecuteMDX?!sandbox={sandbox}&$expand=Cells($select=Value)"),
        json!({ "MDX": "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]" }),
    );
    (st == 201).then(|| v["Cells"][0]["Value"].clone())
}

/// A sandbox shared with u, u deleted and made again: the new u does not
/// read or write it, nor list it; the owner still does.
#[test]
fn a_sandbox_shared_with_a_user_made_again() {
    let s = two_users();
    by_ok(&s, "o", "POST", "Sandboxes", json!({ "Name": "P" }));
    by_ok(
        &s,
        "o",
        "POST",
        &format!("Cubes('C')/{SCHEMA_ALIAS}.Update?!sandbox=P"),
        json!({ "Cells": [{ "Tuple": ["r1", "v"] }], "Value": 42 }),
    );
    by_ok(&s, "o", "POST", "Sandboxes('P')/saltydb.Share", json!({ "Users": ["u"] }));
    assert_eq!(in_sandbox(&s, "u", "P"), Some(json!(42)));
    again(&s, "u");
    assert_eq!(in_sandbox(&s, "u", "P"), None, "read by the new u");
    let (st, v) = s.by(
        "u",
        "POST",
        &format!("Cubes('C')/{SCHEMA_ALIAS}.Update?!sandbox=P"),
        json!({ "Cells": [{ "Tuple": ["r1", "v"] }], "Value": 7 }),
    );
    assert!((400..500).contains(&st), "written by the new u: {st} {v}");
    let v = by_ok(&s, "u", "GET", "Sandboxes?$select=Name", Value::Null);
    assert_eq!(v["value"], json!([]), "listed for the new u");
    assert_eq!(in_sandbox(&s, "o", "P"), Some(json!(42)));
    let v = by_ok(&s, "o", "GET", "Sandboxes('P')?$select=Name,SharedWith", Value::Null);
    assert_eq!(v["SharedWith"], json!([]), "{v}");
}

/// u's own sandbox, private subset and private view go with u: the new u
/// has none of them.
#[test]
fn a_users_own_objects_go_with_them() {
    let s = two_users();
    by_ok(&s, "u", "POST", "Sandboxes", json!({ "Name": "Mine" }));
    by_ok(&s, "u", "POST", &format!("{H}/PrivateSubsets"), json!({ "Name": "PS", "Expression": "{[R].[R].[r1]}" }));
    by_ok(
        &s,
        "u",
        "POST",
        "Cubes('C')/PrivateViews",
        json!({ "@odata.type": concat!(type_namespace!(), ".MDXView"),
        "Name": "PV", "MDX": "SELECT {[M].[M].[v]} ON 0 FROM [C]" }),
    );
    again(&s, "u");
    assert_eq!(in_sandbox(&s, "u", "Mine"), None);
    for path in
        [format!("{H}/PrivateSubsets('PS')"), "Cubes('C')/PrivateViews('PV')".to_string(), "Sandboxes('Mine')".into()]
    {
        let (st, v) = s.by("u", "GET", &path, Value::Null);
        assert_eq!(st, 404, "{path}: {v}");
    }
    let (st, v) = s.by(
        "u",
        "POST",
        "ExecuteMDX",
        json!({ "MDX":
        "SELECT {[M].[M].[v]} ON 0, {TM1SubsetToSet([R].[R], \"PS\")} ON 1 FROM [C]" }),
    );
    assert_eq!(st, 400, "{v}");
}

/// A session subset is its session's: the user made again signs in to a
/// session of their own and finds none.
#[test]
fn a_session_subset_of_a_user_made_again() {
    let s = two_users();
    by_ok(
        &s,
        "u",
        "POST",
        &format!("{H}/{SCHEMA_ALIAS}.CreateSessionSubset"),
        json!({ "Subset": { "Name": "SS",
        "Expression": "{[R].[R].[r1]}" } }),
    );
    let v = by_ok(&s, "u", "GET", &format!("{H}/SessionSubsets?$select=Name"), Value::Null);
    assert_eq!(bare(&v["value"]), json!([{ "Name": "SS" }]));
    again(&s, "u");
    let v = by_ok(&s, "u", "GET", &format!("{H}/SessionSubsets?$select=Name"), Value::Null);
    assert_eq!(v["value"], json!([]));
}
