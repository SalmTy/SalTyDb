//! A user's request of another database's cube (`FROM [b].[C]`), and an
//! administrator's request as another user: what it reads (private
//! subsets, rights) and what it keeps (cellsets, private and session
//! subsets) are the user's in the database the cube is in, or the user's
//! acted as, not the caller's.

use super::kit::*;
use saltydb_server::compat::{IMPERSONATE_HEADER, SCHEMA_ALIAS};
use serde_json::{json, Value};

const H: &str = "Dimensions('R')/Hierarchies('R')";

/// `a` and `b`, b taking a's users for its own: b's C (R x M), Tot = r1 +
/// r2 + r3, v of r_k is k; in b, u1 (G1) sees Tot, r1, r2 and u2 (G2)
/// sees Tot, r2, r3. In a both are of GA, which sees every element of a's
/// R of the same names; a has a cube Host to hang views on.
fn two_databases() -> Server {
    let s = Server::start_trusting(&["a", "b"], true, None, &[("b", "a")]);
    for db in ["a", "b"] {
        s.dim(db, "R", "Tot:C r1 r2 r3", "Tot>r1 Tot>r2 Tot>r3");
        s.dim(db, "M", "v", "");
    }
    s.cube("b", "C", &["R", "M"]);
    for k in 1..=3 {
        s.put("b", "C", &[&format!("r{k}"), "v"], json!(k));
    }
    s.dim("a", "H", "h1", "");
    s.cube("a", "Host", &["H", "M"]);
    s.group("a", "GA", &["u1", "u2"]);
    s.group("b", "G1", &["u1"]);
    s.group("b", "G2", &["u2"]);
    for (group, seen) in [("G1", ["Tot", "r1", "r2"]), ("G2", ["Tot", "r2", "r3"])] {
        for e in ["Tot", "r1", "r2", "r3"] {
            let level = if seen.contains(&e) { "READ" } else { "NONE" };
            s.grant("b", "}ElementSecurity_R", &["R", "}Groups"], &[e, group], level);
        }
    }
    s
}

const THERE: &str = "SELECT {[M].[M].[v]} ON 0, {[R].[R].Members} ON 1 FROM [b].[C]";

/// A private subset in a query of the other database's cube is the
/// user's private subset of that name there, not theirs here.
#[test]
fn a_private_subset_in_a_query_there_is_the_users_subset_there() {
    let s = two_databases();
    for (db, e) in [("a", "r1"), ("b", "r3")] {
        s.ok_by(
            db,
            "u2",
            "POST",
            &format!("{H}/PrivateSubsets"),
            json!({ "Name": "PS", "Expression": format!("{{[R].[R].[{e}]}}") }),
        );
    }
    let mdx = format!("SELECT {{[M].[M].[v]}} ON 0, {} ON 1 FROM [b].[C]", subset_set("R", "PS"));
    for _ in 0..2 {
        assert_eq!(s.rows_as("a", Some("u2"), &mdx, 1), ["r3"]);
        assert_eq!(s.values_as("a", Some("u2"), "", &mdx), [json!(3)]);
    }
    // u1 has none there (nor here): refused.
    let (st, _) = s.by("a", "u1", "POST", "ExecuteMDX", json!({ "MDX": mdx }));
    assert_eq!(st, 400);
}

/// One public view of the other database's cube, run by two users of
/// other rights there: each is shown what they may see there, in turns.
#[test]
fn a_view_of_the_cube_there_runs_with_each_users_rights_there() {
    let s = two_databases();
    s.ok("a", "POST", "Cubes('Host')/Views", mdx_view("There", THERE));
    let run = |user: &str| {
        let v = s.ok_by(
            "a",
            user,
            "POST",
            &format!(
                "Cubes('Host')/Views('There')/{SCHEMA_ALIAS}.Execute?$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Value)"
            ),
            Value::Null,
        );
        let id = v["ID"].as_str().unwrap().to_string();
        let again = s.ok_by(
            "a",
            user,
            "GET",
            &format!("Cellsets('{id}')/Axes(1)?$expand=Tuples($expand=Members($select=Name))"),
            Value::Null,
        );
        let values: Vec<Value> = v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect();
        (tuple_names(&v["Axes"][1]), tuple_names(&again), values)
    };
    let u1 = || (vec!["Tot".to_string(), "r1".into(), "r2".into()], vec!["Tot".to_string(), "r1".into(), "r2".into()]);
    let u2 = || (vec!["Tot".to_string(), "r2".into(), "r3".into()], vec!["Tot".to_string(), "r2".into(), "r3".into()]);
    for _ in 0..2 {
        let (rows, again, values) = run("u1");
        assert_eq!((rows, again), u1());
        assert_eq!(values, [json!(6), json!(1), json!(2)]);
        let (rows, again, values) = run("u2");
        assert_eq!((rows, again), u2());
        assert_eq!(values, [json!(6), json!(2), json!(3)]);
    }
    // The administrator here is b's user of that name (b takes a's
    // users): b's administrator, who sees every member.
    let path = format!(
        "Cubes('Host')/Views('There')/{SCHEMA_ALIAS}.Execute?$expand=Axes($expand=Tuples($expand=Members($select=Name)))"
    );
    let v = s.ok("a", "POST", &path, Value::Null);
    assert_eq!(tuple_names(&v["Axes"][1]), ["Tot", "r1", "r2", "r3"]);
}

/// A cellset of the cube there is its user's alone: another user of the
/// same database does not find it, and the database there keeps none.
#[test]
fn a_cellset_of_the_cube_there_is_its_users_alone() {
    let s = two_databases();
    let v = s.ok_by("a", "u1", "POST", "ExecuteMDX?$select=ID", json!({ "MDX": THERE }));
    let id = v["ID"].as_str().unwrap().to_string();
    for path in [format!("Cellsets('{id}')"), format!("Cellsets('{id}')/Cells(1)")] {
        let (st, _) = s.by("a", "u2", "GET", &path, Value::Null);
        assert_eq!(st, 404, "u2 {path}");
        let (st, _) = s.by("b", "u1", "GET", &path, Value::Null);
        assert_eq!(st, 404, "u1 at b {path}");
    }
    let v = s.ok_by("a", "u1", "GET", &format!("Cellsets('{id}')/Cells(1)"), Value::Null);
    assert_eq!(v["Value"], json!(1));
    let v = s.ok_by("a", "u2", "GET", "Cellsets?$select=ID", Value::Null);
    assert_eq!(v["value"], json!([]));
}

/// The cellset there read again after the user's rights there changed:
/// its members are those of the query; a new query shows the rights now.
#[test]
fn a_query_there_after_the_rights_there_changed() {
    let s = two_databases();
    assert_eq!(s.rows_as("a", Some("u1"), THERE, 1), ["Tot", "r1", "r2"]);
    s.put("b", "}ElementSecurity_R", &["r3", "G1"], json!("READ"));
    assert_eq!(s.rows_as("a", Some("u1"), THERE, 1), ["Tot", "r1", "r2", "r3"]);
    assert_eq!(s.rows_as("a", Some("u2"), THERE, 1), ["Tot", "r2", "r3"]);
    // u1 moved to G2 there: G2's members.
    s.ok("b", "PATCH", "Users('u1')", json!({ "Groups@odata.bind": ["Groups('G2')"] }));
    assert_eq!(s.rows_as("a", Some("u1"), THERE, 1), ["Tot", "r2", "r3"]);
}

/// The administrator's password with the header of acting as `user`.
fn as_user(user: &str) -> Vec<(String, String)> {
    vec![("Authorization".into(), basic("admin", ADMIN_PASSWORD)), (IMPERSONATE_HEADER.into(), user.into())]
}

fn acting(s: &Server, user: Option<&str>, method: &str, path: &str, body: Value) -> (u16, Value) {
    let headers = match user {
        Some(u) => as_user(u),
        None => vec![("Authorization".into(), basic("admin", ADMIN_PASSWORD))],
    };
    let refs: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    s.raw("b", &refs, method, path, &body)
}

/// What an administrator makes acting as a user is that user's: their
/// private subset and their cellset, found in the user's own session and
/// not in the administrator's.
#[test]
fn what_is_made_acting_as_a_user_is_theirs() {
    let s = two_databases();
    let (st, v) = acting(
        &s,
        Some("u1"),
        "POST",
        &format!("{H}/PrivateSubsets"),
        json!({ "Name": "Mine", "Expression": "{[R].[R].[r1]}" }),
    );
    assert_eq!(st, 201, "{v}");
    let (st, v) = acting(
        &s,
        Some("u1"),
        "POST",
        "ExecuteMDX?$select=ID",
        json!({ "MDX": "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r2]} ON 1 FROM [C]" }),
    );
    assert_eq!(st, 201, "{v}");
    let id = v["ID"].as_str().unwrap().to_string();
    let v = s.ok_by("b", "u1", "GET", &format!("{H}/PrivateSubsets?$select=Name"), Value::Null);
    assert_eq!(names(&v), ["Mine"]);
    let v = s.ok_by("b", "u1", "GET", &format!("Cellsets('{id}')/Cells(0)"), Value::Null);
    assert_eq!(v["Value"], json!(2));
    let (st, v) = acting(&s, None, "GET", &format!("{H}/PrivateSubsets?$select=Name"), Value::Null);
    assert_eq!((st, names(&v)), (200, Vec::<String>::new()));
    let (st, _) = acting(&s, None, "GET", &format!("Cellsets('{id}')"), Value::Null);
    assert_eq!(st, 404, "the administrator's own");
    let (st, _) = s.by("b", "u2", "GET", &format!("Cellsets('{id}')"), Value::Null);
    assert_eq!(st, 404);
}

/// Session subsets made by an administrator acting as users, in turns
/// with one password (each request a session of its own, of the user it
/// acts as): none is found in the users' own sessions, nor in the
/// administrator's, nor by the next request acting as the same user.
#[test]
fn session_subsets_made_acting_as_users_stay_in_their_requests() {
    let s = two_databases();
    for (user, e) in [(Some("u1"), "r1"), (Some("u2"), "r2"), (None, "r3")] {
        let (st, v) = acting(
            &s,
            user,
            "POST",
            &format!("{H}/{SCHEMA_ALIAS}.CreateSessionSubset"),
            json!({ "Subset": { "Name": "SS", "Expression": format!("{{[R].[R].[{e}]}}") } }),
        );
        assert_eq!(st, 201, "{user:?}: {v}");
    }
    let listed = |v: &Value| names(v);
    for user in [Some("u1"), Some("u2"), None] {
        let (st, v) = acting(&s, user, "GET", &format!("{H}/SessionSubsets?$select=Name"), Value::Null);
        assert_eq!((st, listed(&v)), (200, Vec::<String>::new()), "{user:?}");
    }
    for user in ["u1", "u2", "admin"] {
        let v = s.ok_by("b", user, "GET", &format!("{H}/SessionSubsets?$select=Name"), Value::Null);
        assert_eq!(listed(&v), Vec::<String>::new(), "{user}'s own session");
    }
}
