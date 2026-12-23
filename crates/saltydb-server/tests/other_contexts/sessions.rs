//! Sessions, tokens and what they keep (session subsets) after their user
//! changed: deleted, made again under the same name, disabled; and the
//! default service root against the databases' own.

use super::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use serde_json::{json, Value};

const D: &str = "d";
const H: &str = "Dimensions('R')/Hierarchies('R')";

fn model() -> Server {
    let s = Server::start(&[D], true);
    s.dim(D, "R", "r1 r2", "");
    s.group(D, "G", &["u"]);
    s
}

fn who(s: &Server, db: &str, headers: &[(&str, &str)]) -> (u16, Value) {
    let (st, v) = s.raw(db, headers, "GET", "ActiveUser?$select=Name", &Value::Null);
    (st, v["Name"].clone())
}

fn groups_of(s: &Server, headers: &[(&str, &str)]) -> Vec<String> {
    let (st, v) = s.raw(D, headers, "GET", "ActiveUser/Groups?$select=Name", &Value::Null);
    assert_eq!(st, 200, "{v}");
    names(&v)
}

/// A session of a user deleted ends; the user made again under the same
/// name, with the same password, does not take it over.
#[test]
fn a_session_of_a_user_deleted_and_made_again_ends() {
    let s = model();
    let cookie = s.sign_in(D, "u", "pw");
    assert_eq!(who(&s, D, &[("Cookie", &cookie)]), (200, json!("u")));
    s.ok(D, "DELETE", "Users('u')", Value::Null);
    s.user(D, "u", &["ADMIN"]);
    let (st, v) = who(&s, D, &[("Cookie", &cookie)]);
    assert_eq!(st, 401, "the old session goes on as the new u: {v}");
    // (Signed in again, they are the new u.)
    let fresh = s.sign_in(D, "u", "pw");
    assert_eq!(groups_of(&s, &[("Cookie", &fresh)]), ["ADMIN"]);
}

/// A user made again under the name of one deleted is not shown as signed
/// in (`IsActive`) by the session the deleted user left: that session ends
/// with its next request, and until then it is no session of the new user.
/// (The new user read as active from the moment they were made.) Signed in
/// themselves, they are; and a session whose password an administrator has
/// changed is none of the user's either.
#[test]
fn a_user_made_again_is_not_active_by_the_session_of_the_one_deleted() {
    let s = model();
    let active = || s.ok(D, "GET", "Users('u')?$select=IsActive", Value::Null)["IsActive"].clone();
    assert_eq!(active(), json!(false));
    let cookie = s.sign_in(D, "u", "pw");
    assert_eq!(active(), json!(true));
    s.ok(D, "DELETE", "Users('u')", Value::Null);
    s.user(D, "u", &["G"]);
    assert_eq!(active(), json!(false), "active by the session of the deleted u");
    let listed = s.ok(D, "GET", "Users?$select=Name&$filter=IsActive eq true", Value::Null);
    assert!(!names(&listed).contains(&"u".to_string()), "{listed}");
    let fresh = s.sign_in(D, "u", "pw");
    assert_eq!(active(), json!(true));
    assert_eq!(who(&s, D, &[("Cookie", &cookie)]).0, 401);
    assert_eq!(active(), json!(true), "the new session is theirs still");
    // Another changes the password: the session ends with its next request, and is none before.
    s.ok(D, "PATCH", "Users('u')", json!({ "Password": "another-pw" }));
    assert_eq!(active(), json!(false));
    assert_eq!(who(&s, D, &[("Cookie", &fresh)]).0, 401);
}

/// The same, where the user was deleted and made again between two
/// requests of the session, with no request of it in between (nothing saw
/// the user gone).
#[test]
fn a_session_of_a_user_made_again_between_its_requests_ends() {
    let s = model();
    let cookie = s.sign_in(D, "u", "pw");
    assert_eq!(groups_of(&s, &[("Cookie", &cookie)]), ["G"]);
    s.ok(D, "DELETE", "Users('u')", Value::Null);
    s.user(D, "u", &["ADMIN"]);
    let (st, v) = s.raw(D, &[("Cookie", &cookie)], "GET", "ActiveUser/Groups?$select=Name", &Value::Null);
    assert_eq!(st, 401, "{v}");
}

/// A session of a user disabled ends, and stays ended once they are
/// enabled again; they sign in anew.
#[test]
fn a_session_of_a_user_disabled_ends() {
    let s = model();
    let cookie = s.sign_in(D, "u", "pw");
    s.ok(D, "PATCH", "Users('u')", json!({ "Enabled": false }));
    assert_eq!(who(&s, D, &[("Cookie", &cookie)]).0, 401);
    s.ok(D, "PATCH", "Users('u')", json!({ "Enabled": true }));
    assert_eq!(who(&s, D, &[("Cookie", &cookie)]).0, 401);
    let fresh = s.sign_in(D, "u", "pw");
    assert_eq!(who(&s, D, &[("Cookie", &fresh)]), (200, json!("u")));
}

/// A token's session subsets (a request without a session): the user
/// deleted and made again, with a token of their own, finds none of them.
#[test]
fn a_tokens_session_subsets_are_not_a_user_made_agains() {
    let s = model();
    let token = |s: &Server| {
        let auth = basic("u", "pw");
        let (st, v) =
            s.raw(D, &[("Authorization", &auth)], "POST", "ActiveUser/saltydb.CreateApiToken", &json!({ "Name": "t" }));
        assert_eq!(st, 201, "{v}");
        format!("Bearer {}", v["Token"].as_str().unwrap())
    };
    let old = token(&s);
    let (st, v) = s.raw(
        D,
        &[("Authorization", &old)],
        "POST",
        &format!("{H}/{SCHEMA_ALIAS}.CreateSessionSubset"),
        &json!({ "Subset": { "Name": "SS", "Expression": "{[R].[R].[r1]}" } }),
    );
    assert_eq!(st, 201, "{v}");
    let listed = |auth: &str| {
        let (st, v) =
            s.raw(D, &[("Authorization", auth)], "GET", &format!("{H}/SessionSubsets?$select=Name"), &Value::Null);
        assert_eq!(st, 200, "{v}");
        names(&v)
    };
    assert_eq!(listed(&old), ["SS"]);
    s.ok(D, "DELETE", "Users('u')", Value::Null);
    assert_eq!(who(&s, D, &[("Authorization", &old)]).0, 401, "the deleted user's token");
    s.user(D, "u", &["G"]);
    assert_eq!(who(&s, D, &[("Authorization", &old)]).0, 401, "the deleted user's token, for the new u");
    let new = token(&s);
    assert_eq!(listed(&new), Vec::<String>::new(), "the deleted u's session subsets");
}

/// Two users' tokens each have their own session subsets.
#[test]
fn two_users_tokens_have_their_own_session_subsets() {
    let s = model();
    s.user(D, "o", &["G"]);
    let mut tokens = vec![];
    for (user, e) in [("u", "r1"), ("o", "r2")] {
        let auth = basic(user, "pw");
        let (st, v) =
            s.raw(D, &[("Authorization", &auth)], "POST", "ActiveUser/saltydb.CreateApiToken", &json!({ "Name": "t" }));
        assert_eq!(st, 201, "{v}");
        let bearer = format!("Bearer {}", v["Token"].as_str().unwrap());
        let (st, v) = s.raw(
            D,
            &[("Authorization", &bearer)],
            "POST",
            &format!("{H}/{SCHEMA_ALIAS}.CreateSessionSubset"),
            &json!({ "Subset": { "Name": "SS", "Expression": format!("{{[R].[R].[{e}]}}") } }),
        );
        assert_eq!(st, 201, "{v}");
        tokens.push((bearer, e));
    }
    for (bearer, e) in &tokens {
        let (st, v) = s.raw(
            D,
            &[("Authorization", bearer)],
            "GET",
            &format!("{H}/SessionSubsets('SS')?$expand=Elements($select=Name)"),
            &Value::Null,
        );
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["Elements"][0]["Name"], json!(e));
    }
}

/// A session closed: its session subsets are not the next session's.
#[test]
fn a_closed_sessions_subsets_are_not_the_next_sessions() {
    let s = model();
    let one = s.sign_in(D, "u", "pw");
    let (st, v) = s.raw(
        D,
        &[("Cookie", &one)],
        "POST",
        &format!("{H}/{SCHEMA_ALIAS}.CreateSessionSubset"),
        &json!({ "Subset": { "Name": "SS", "Expression": "{[R].[R].[r1]}" } }),
    );
    assert_eq!(st, 201, "{v}");
    let (st, _) = s.raw(D, &[("Cookie", &one)], "POST", &format!("ActiveSession/{SCHEMA_ALIAS}.Close"), &json!({}));
    assert!(st < 300, "{st}");
    let two = s.sign_in(D, "u", "pw");
    let (st, v) = s.raw(D, &[("Cookie", &two)], "GET", &format!("{H}/SessionSubsets?$select=Name"), &Value::Null);
    assert_eq!((st, names(&v)), (200, Vec::<String>::new()));
}

/// The default service root is the default database's: a session opened
/// there is that database's alone, as one opened at its own root.
#[test]
fn the_default_root_is_the_default_databases() {
    let s = Server::start_with(&["first", "second"], true, Some("second"));
    for db in ["first", "second"] {
        s.dim(db, "Only", &format!("in_{db}"), "");
    }
    let listed = |db: &str, cookie: &str| {
        let (st, v) = s.raw(
            db,
            &[("Cookie", cookie)],
            "GET",
            "Dimensions('Only')/Hierarchies('Only')/Elements?$select=Name",
            &Value::Null,
        );
        (st, if st == 200 { names(&v) } else { vec![] })
    };
    let at_root = s.sign_in("", "admin", ADMIN_PASSWORD);
    assert_eq!(listed("", &at_root), (200, vec!["in_second".to_string()]));
    assert_eq!(listed("second", &at_root), (200, vec!["in_second".to_string()]));
    assert_eq!(listed("first", &at_root).0, 401, "a session of the default database at another");
    let at_first = s.sign_in("first", "admin", ADMIN_PASSWORD);
    assert_eq!(listed("first", &at_first), (200, vec!["in_first".to_string()]));
    assert_eq!(listed("", &at_first).0, 401, "a session of another database at the default root");
}

/// One user name in two databases, signed in at each: each session is its
/// own database's user, with its groups there, and is refused at the
/// other.
#[test]
fn one_user_name_has_a_session_of_each_database() {
    let s = Server::start(&["a", "b"], true);
    s.group("a", "GA", &["u"]);
    s.group("b", "GB", &["u"]);
    let at_a = s.sign_in("a", "u", "pw");
    let at_b = s.sign_in("b", "u", "pw");
    let groups = |db: &str, cookie: &str| {
        let (st, v) = s.raw(db, &[("Cookie", cookie)], "GET", "ActiveUser/Groups?$select=Name", &Value::Null);
        (st, if st == 200 { names(&v) } else { vec![] })
    };
    for _ in 0..2 {
        assert_eq!(groups("a", &at_a), (200, vec!["GA".to_string()]));
        assert_eq!(groups("b", &at_b), (200, vec!["GB".to_string()]));
    }
    assert_eq!(groups("b", &at_a).0, 401);
    assert_eq!(groups("a", &at_b).0, 401);
    // u deleted in a: b's session goes on.
    s.ok("a", "DELETE", "Users('u')", Value::Null);
    assert_eq!(groups("a", &at_a).0, 401);
    assert_eq!(groups("b", &at_b), (200, vec!["GB".to_string()]));
}
