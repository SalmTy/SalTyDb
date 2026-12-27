//! Sessions, tokens and what they keep (session subsets) after their user
//! changed: deleted, made again under the same name, disabled; and the
//! default service root against the databases' own.

use super::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::testkit::http::{self, Answered};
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
/// in (`IsActive`) by the session the deleted user left: the sessions of a
/// user end where the user is deleted, and are listed no longer. (They
/// ended with their next request, and the new user read as active from
/// the moment they were made.) Signed in themselves, they are.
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
    let sessions = s.ok(D, "GET", "Sessions?$expand=User($select=Name)", Value::Null);
    assert!(!sessions.to_string().contains("\"u\""), "the deleted u's session is listed: {sessions}");
    let fresh = s.sign_in(D, "u", "pw");
    assert_eq!(active(), json!(true));
    assert_eq!(who(&s, D, &[("Cookie", &cookie)]).0, 401);
    assert_eq!(active(), json!(true), "the new session is theirs still");
    assert_eq!(who(&s, D, &[("Cookie", &fresh)]), (200, json!("u")));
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

/// An application token of `user` (the administrator's own password is
/// theirs), and its record.
fn application_token(s: &Server, user: &str, days: Value) -> (String, Value) {
    let auth = basic(user, if user == "admin" { ADMIN_PASSWORD } else { "pw" });
    let mut body = json!({ "Name": "t" });
    if !days.is_null() {
        body["ExpiresInDays"] = days;
    }
    let (st, v) = s.raw(D, &[("Authorization", &auth)], "POST", "ActiveUser/saltydb.CreateApiToken", &body);
    assert_eq!(st, 201, "{v}");
    (format!("Bearer {}", v["Token"].as_str().unwrap()), v)
}

/// The cookie of the session a request with these headers opens.
fn opened_with(s: &Server, headers: &[(&str, &str)]) -> String {
    cookie_given(s, headers).expect("a session")
}

/// The cookie a request with these headers is answered with, if it gets one.
fn cookie_given(s: &Server, headers: &[(&str, &str)]) -> Option<String> {
    let url = format!("{}/{D}/api/v1/Configuration", s.origin);
    let r = http::request(&http::agent(), "GET", &url, headers, None).unwrap();
    assert_eq!(r.code(), 200);
    Some(r.header("Set-Cookie")?.split(';').next().unwrap().to_string())
}

/// A session opened by an application token and gone on with by its cookie
/// alone has the groups its user has at each request.
#[test]
fn a_tokens_session_loses_the_groups_its_user_loses() {
    let s = model();
    s.group(D, "G2", &[]);
    let (bearer, _) = application_token(&s, "u", Value::Null);
    let cookie = opened_with(&s, &[("Authorization", &bearer)]);
    assert_eq!(groups_of(&s, &[("Cookie", &cookie)]), ["G"]);
    s.ok(D, "PATCH", "Users('u')", json!({ "Groups@odata.bind": ["Groups('G2')"] }));
    assert_eq!(groups_of(&s, &[("Cookie", &cookie)]), ["G2"], "by the cookie alone");
    assert_eq!(groups_of(&s, &[("Authorization", &bearer)]), ["G2"]);
    // An administrator's, taken out of ADMIN.
    s.user(D, "a", &["ADMIN"]);
    let (bearer, _) = application_token(&s, "a", Value::Null);
    let cookie = opened_with(&s, &[("Authorization", &bearer)]);
    let make = |name: &str| s.raw(D, &[("Cookie", &cookie)], "POST", "Groups", &json!({ "Name": name })).0;
    assert_eq!(make("G3"), 201);
    s.ok(D, "PATCH", "Users('a')", json!({ "Groups@odata.bind": ["Groups('G')"] }));
    assert!(make("G4") >= 400, "still an administrator by the cookie");
}

/// The session of an application token revoked, or past its end, ends at
/// its next request; a session of the same user opened by another
/// credential goes on.
#[test]
fn a_session_ends_with_its_application_token() {
    let s = model();
    let own = s.sign_in(D, "u", "pw");
    let (bearer, made) = application_token(&s, "u", Value::Null);
    let (other, _) = application_token(&s, "u", Value::Null);
    let cookie = opened_with(&s, &[("Authorization", &bearer)]);
    let others = opened_with(&s, &[("Authorization", &other)]);
    let status = |cookie: &str| who(&s, D, &[("Cookie", cookie)]).0;
    assert_eq!((status(&cookie), status(&others)), (200, 200));
    s.ok(D, "POST", "Users('u')/saltydb.RevokeApiToken", json!({ "ID": made["ID"] }));
    assert_eq!(who(&s, D, &[("Authorization", &bearer)]).0, 401);
    assert_eq!(status(&cookie), 401, "the session outlives its revoked token");
    assert_eq!((status(&others), status(&own)), (200, 200));
    // The cookie sent with the user's password: a session of its own, and
    // the token's stays the token's (whoever has the token has its cookie).
    let auth = basic("u", "pw");
    let by_password = opened_with(&s, &[("Cookie", &others), ("Authorization", &auth)]);
    assert_ne!(by_password, others);
    for t in s.ok(D, "GET", "Users('u')/saltydb.ApiTokens", Value::Null)["value"].as_array().unwrap() {
        s.ok(D, "POST", "Users('u')/saltydb.RevokeApiToken", json!({ "ID": t["ID"] }));
    }
    assert_eq!((status(&others), status(&by_password)), (401, 200), "each ends with what it was opened by");

    let (brief, _) = application_token(&s, "u", json!(5.0 / 86_400.0));
    let cookie = opened_with(&s, &[("Authorization", &brief)]);
    while who(&s, D, &[("Authorization", &brief)]).0 == 200 {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(status(&cookie), 401, "the session outlives its expired token");
}

/// A session a token opened ends as any other when its user is disabled,
/// deleted, or given another password, before its cookie was ever sent
/// alone too.
#[test]
fn a_tokens_session_ends_with_its_user() {
    let s = model();
    let (bearer, _) = application_token(&s, "u", Value::Null);
    let session = || opened_with(&s, &[("Authorization", &bearer)]);
    let status = |cookie: &str| who(&s, D, &[("Cookie", cookie)]).0;
    let cookie = session();
    s.ok(D, "PATCH", "Users('u')", json!({ "Password": "pw2" }));
    assert_eq!(status(&cookie), 401, "the password changed");
    let cookie = session();
    assert_eq!(status(&cookie), 200);
    s.ok(D, "PATCH", "Users('u')", json!({ "Enabled": false }));
    assert_eq!(status(&cookie), 401, "disabled");
    s.ok(D, "PATCH", "Users('u')", json!({ "Enabled": true }));
    let cookie = session();
    s.ok(D, "DELETE", "Users('u')", Value::Null);
    s.user(D, "u", &["ADMIN"]);
    assert_eq!(status(&cookie), 401, "deleted and made again");
}

/// A session of an administrator acting as another user is worth what the
/// administrator is: it ends once they may not act as that user any more,
/// are disabled, or have another password.
#[test]
fn a_session_acting_as_another_ends_with_who_acts() {
    let s = model();
    let header = saltydb_server::compat::IMPERSONATE_HEADER;
    let acting = |by: &str| opened_with(&s, &[("Authorization", by), (header, "u")]);
    let me = |cookie: &str| who(&s, D, &[("Cookie", cookie)]);
    for what in ["groups", "disabled", "password", "deleted", "token", "promoted"] {
        s.user(D, "a", &["DataAdmin"]);
        let (bearer, made) = application_token(&s, "a", Value::Null);
        let password = acting(&basic("a", "pw"));
        let token = acting(&bearer);
        assert_eq!((me(&password), me(&token)), ((200, json!("u")), (200, json!("u"))), "{what}");
        match what {
            "groups" => s.ok(D, "PATCH", "Users('a')", json!({ "Groups@odata.bind": ["Groups('G')"] })),
            "disabled" => s.ok(D, "PATCH", "Users('a')", json!({ "Enabled": false })),
            "password" => s.ok(D, "PATCH", "Users('a')", json!({ "Password": "pw2" })),
            "deleted" => s.ok(D, "DELETE", "Users('a')", Value::Null),
            "token" => s.ok(D, "POST", "Users('a')/saltydb.RevokeApiToken", json!({ "ID": made["ID"] })),
            _ => s.ok(D, "PATCH", "Users('u')", json!({ "Groups@odata.bind": ["Groups('ADMIN')"] })),
        };
        assert_eq!(me(&password).0, if what == "token" { 200 } else { 401 }, "{what}: by a password");
        assert_eq!(me(&token).0, 401, "{what}: by a token");
        if what != "deleted" {
            s.ok(D, "DELETE", "Users('a')", Value::Null);
        }
    }
}

/// A session of an administrator acting as a user, from before the
/// administrator's password changed, does not go on where its cookie comes
/// with what they sign in with now: whoever else has the cookie would go on
/// in it. One of the same password and one of the same token do go on.
#[test]
fn a_session_acting_as_another_does_not_go_on_past_the_password_of_who_acts() {
    let s = model();
    let header = saltydb_server::compat::IMPERSONATE_HEADER;
    let status = |cookie: &str| who(&s, D, &[("Cookie", cookie)]).0;
    s.user(D, "a", &["DataAdmin"]);
    let (bearer, _) = application_token(&s, "a", Value::Null);
    for (password, new_password) in [("pw", "pw2"), ("pw2", "pw3")] {
        let by_token = password == "pw2";
        let auth = |password: &str| if by_token { bearer.clone() } else { basic("a", password) };
        let old = opened_with(&s, &[("Authorization", &auth(password)), (header, "u")]);
        let beside = |auth: &str| {
            let sent = [("Cookie", old.as_str()), ("Authorization", auth), (header, "u")];
            cookie_given(&s, &sent)
        };
        assert_eq!(beside(&auth(password)), None, "the same session");
        s.ok(D, "PATCH", "Users('a')", json!({ "Password": new_password }));
        let new = beside(&auth(new_password)).expect("a session of its own");
        assert_ne!(new, old);
        assert_eq!((status(&new), status(&old)), (200, 401), "by a token: {by_token}");
    }
}

/// The cube of memberships deleted, made again and written as often as the
/// first: a session open meanwhile has the groups the new one gives.
#[test]
fn a_session_has_the_groups_of_a_memberships_cube_made_again() {
    let s = model();
    s.user(D, "a", &["ADMIN"]);
    let cookie = s.sign_in(D, "a", "pw");
    let cube = saltydb_core::security::CLIENT_GROUPS;
    let version = || s.registry.get(D).unwrap().model().cube(cube).unwrap().data_version();
    let make = |name: &str| s.raw(D, &[("Cookie", &cookie)], "POST", "Groups", &json!({ "Name": name })).0;
    assert_eq!(make("Before"), 201);
    // (Seen with the group just made: nothing but the cube changes after.)
    assert_eq!(who(&s, D, &[("Cookie", &cookie)]).0, 200);
    let administrator = s.cookie(D, "admin");
    let before = version();
    let by_admin = |method: &str, path: &str, body: Value| {
        let (st, v) = s.raw(D, &[("Cookie", &administrator)], method, path, &body);
        assert!(st < 300, "{method} {path}: {st} {v}");
    };
    by_admin("DELETE", &format!("Cubes('{}')", esc(cube)), Value::Null);
    s.cube(D, cube, &["}Clients", "}Groups"]);
    assert!(version() < before);
    for value in ["G", ""].iter().cycle().take_while(|_| version() < before) {
        s.put(D, cube, &["u", "G"], json!(value));
    }
    assert_eq!(version(), before, "as many writes as the first cube had");
    assert!(make("After") >= 400, "still in ADMIN by the cube deleted");
}

/// A session of before its user's password changed ends, also where its
/// cookie comes with the new password or with a token: what is given then is
/// the cookie of a new session, which goes on by its cookie alone.
#[test]
fn a_session_of_an_earlier_password_does_not_go_on_with_the_new_one() {
    let s = model();
    let status = |cookie: &str| who(&s, D, &[("Cookie", cookie)]).0;
    let (bearer, _) = application_token(&s, "u", Value::Null);
    for (password, by_token) in [("pw2", false), ("pw3", true)] {
        let old = if by_token { opened_with(&s, &[("Authorization", &bearer)]) } else { s.sign_in(D, "u", "pw") };
        assert_eq!(status(&old), 200);
        s.ok(D, "PATCH", "Users('u')", json!({ "Password": password }));
        let auth = if by_token { bearer.clone() } else { basic("u", password) };
        let new = opened_with(&s, &[("Cookie", &old), ("Authorization", &auth)]);
        assert_ne!(new, old);
        assert_eq!((status(&new), status(&old)), (200, 401), "{password}");
        // The token sent alone, from now on, has that session too.
        if by_token {
            assert_eq!(opened_with(&s, &[("Authorization", &auth)]), new);
            assert_eq!(status(&new), 200);
        }
    }
}
