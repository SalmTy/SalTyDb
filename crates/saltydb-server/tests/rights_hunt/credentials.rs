//! What a sign-in leaves behind it: the tokens and passwords that outlast
//! it, who sets them, and what is asked for first.

use super::kit::*;
use serde_json::{json, Value};

const MAKE: &str = "ActiveUser/saltydb.CreateApiToken";

fn bearer(s: &Server, token: &str, method: &str, path: &str, body: Value) -> Answer {
    let body = if body.is_null() { String::new() } else { body.to_string() };
    s.plain("db", &[("Authorization", &format!("Bearer {token}"))], method, path, body.as_bytes())
}

/// The token an answer shows, and when it says it ends.
#[track_caller]
fn made(r: &Answer) -> (String, Value) {
    r.ok();
    (r.body["Token"].as_str().unwrap().to_string(), r.body["Expires"].clone())
}

fn signs_in(s: &Server, token: &str) -> bool {
    bearer(s, token, "GET", "ActiveUser", Value::Null).status == 200
}

fn enabled(s: &Server, user: &str) -> Value {
    s.get(ADMIN, &format!("Users('{user}')")).body["Enabled"].clone()
}

// ----- a token made by a token -----

#[test]
fn a_token_made_by_a_token_ends_no_later() {
    let s = started();
    let (first, ends) = made(&s.by("u1", "POST", MAKE, json!({ "Name": "first", "ExpiresInDays": 2 })));
    assert!(ends.is_string(), "{ends}");
    let next = |days: Value| made(&bearer(&s, &first, "POST", MAKE, json!({ "Name": "next", "ExpiresInDays": days })));
    let (endless, got) = next(Value::Null);
    assert_eq!(got, ends, "asked for no end");
    assert_eq!(next(json!(90)).1, ends, "asked for a later one");
    let (_, sooner) = next(json!(1));
    assert!(sooner.as_str() < ends.as_str(), "an earlier one is kept: {sooner} {ends}");
    // (Listed as answered, and the bound goes on from token to token.)
    let list = bearer(&s, &endless, "GET", "ActiveUser/saltydb.ApiTokens", Value::Null);
    assert_eq!(list.body["value"][1]["Expires"], ends, "{}", list.text);
    assert_eq!(made(&bearer(&s, &endless, "POST", MAKE, json!({ "Name": "third" }))).1, ends);
}

#[test]
fn a_session_a_token_opened_makes_no_longer_one_by_its_cookie() {
    let s = started();
    let (first, ends) = made(&s.by("u1", "POST", MAKE, json!({ "Name": "first", "ExpiresInDays": 2 })));
    let cookie = cookie_of(&bearer(&s, &first, "GET", "ActiveUser", Value::Null));
    assert_eq!(made(&s.with(&cookie, "POST", MAKE, json!({ "Name": "next" }))).1, ends);
    let set = s.batch(&cookie, &[("g", "POST", MAKE, json!({ "Name": "in a change set" }))]);
    assert_eq!((set[0].0, &set[0].1["Expires"]), (201, &ends));
    // The password beside the cookie signs in anew: an endless one again.
    let both = [("Cookie", &*cookie), ("Authorization", &basic("u1", "pw"))];
    let body = json!({ "Name": "by password" }).to_string();
    assert_eq!(made(&s.plain("db", &both, "POST", MAKE, body.as_bytes())).1, Value::Null);
}

#[test]
fn a_token_bounds_those_it_makes_for_others_and_as_others() {
    let s = started();
    s.user("sa", &["SecurityAdmin"]);
    let first = |who: &str| made(&s.by(who, "POST", MAKE, json!({ "Name": "first", "ExpiresInDays": 2 })));
    let (security, at) = first("sa");
    let for_u1 = "Users('u1')/saltydb.CreateApiToken";
    assert_eq!(made(&bearer(&s, &security, "POST", for_u1, json!({ "Name": "n" }))).1, at);
    let (admin, at) = first(ADMIN);
    let headers = [("Authorization", &*format!("Bearer {admin}")), (saltydb_server::compat::IMPERSONATE_HEADER, "u1")];
    let body = json!({ "Name": "n" }).to_string();
    assert_eq!(made(&s.plain("db", &headers, "POST", MAKE, body.as_bytes())).1, at);
}

#[test]
fn a_token_without_an_end_makes_any() {
    let s = started();
    let (first, none) = made(&s.by("u1", "POST", MAKE, json!({ "Name": "first" })));
    assert_eq!(none, Value::Null);
    assert_eq!(made(&bearer(&s, &first, "POST", MAKE, json!({ "Name": "next" }))).1, Value::Null);
    let year = made(&bearer(&s, &first, "POST", MAKE, json!({ "Name": "next", "ExpiresInDays": 365 }))).1;
    assert!(year.is_string());
}

// ----- the current password, for a token as for a password -----

fn needing_current(attempts: u32) -> Server {
    started_with(|d| {
        d.security.password_change_needs_current = true;
        d.security.maximum_login_attempts = attempts;
    })
}

#[test]
fn a_token_is_made_with_the_current_password_where_a_password_is_changed_with_it() {
    let s = needing_current(0);
    let make = |body: Value| s.by("u1", "POST", MAKE, body);
    for body in [json!({ "Name": "t" }), json!({ "Name": "t", "CurrentPassword": "wrong" })] {
        make(body.clone()).refused(403, "278");
        s.in_change_set("u1", "POST", MAKE, body).refused(403, "278");
    }
    assert_eq!(s.get("u1", "ActiveUser/saltydb.ApiTokens").body["value"], json!([]));
    let (token, _) = made(&make(json!({ "Name": "t", "CurrentPassword": "pw" })));
    assert!(signs_in(&s, &token));
    // By a token of the user's own too, which is not the password.
    bearer(&s, &token, "POST", MAKE, json!({ "Name": "n" })).refused(403, "278");
    made(&bearer(&s, &token, "POST", MAKE, json!({ "Name": "n", "CurrentPassword": "pw" })));
    // Without the setting it is not asked for.
    made(&started().by("u1", "POST", MAKE, json!({ "Name": "t" })));
}

#[test]
fn a_security_administrator_gives_no_password_for_another_users_token() {
    let s = needing_current(0);
    s.user("sa", &["SecurityAdmin"]);
    let for_u1 = "Users('u1')/saltydb.CreateApiToken";
    let (token, _) = made(&s.by("sa", "POST", for_u1, json!({ "Name": "t" })));
    assert_eq!(bearer(&s, &token, "GET", "ActiveUser", Value::Null).body["Name"], "u1");
    s.by("sa", "POST", MAKE, json!({ "Name": "own" })).refused(403, "278");
}

#[test]
fn a_user_without_a_password_makes_no_token_where_the_current_one_is_asked_for() {
    let s = needing_current(0);
    s.admin("POST", "Users", json!({ "Name": "kim", "Groups@odata.bind": ["Groups('G1')"] }));
    let (token, _) = made(&s.by(ADMIN, "POST", "Users('kim')/saltydb.CreateApiToken", json!({ "Name": "t" })));
    for given in [Value::Null, json!(""), json!("pw")] {
        bearer(&s, &token, "POST", MAKE, json!({ "Name": "n", "CurrentPassword": given })).refused(403, "278");
        // As a password is set: not either.
        bearer(&s, &token, "PATCH", "ActiveUser", json!({ "Password": "mine", "CurrentPassword": given }))
            .refused(403, "278");
    }
    assert!(signs_in(&s, &token));
}

// ----- acting as another user -----

#[test]
fn a_data_administrator_acting_as_a_user_leaves_no_way_in_as_them() {
    let s = started();
    s.user("da", &["DataAdmin"]);
    let as_u1 = |method: &str, path: &str, body: Value| s.acting("da", "u1", method, path, body);
    let password = json!({ "Password": "taken" });
    for path in ["Users('u1')", "ActiveUser"] {
        as_u1("PATCH", path, password.clone()).refused(400, "63");
    }
    as_u1("PATCH", "ActiveUser", json!({ "Password": "taken", "FriendlyName": "Uno" })).refused(400, "63");
    as_u1("POST", MAKE, json!({ "Name": "t" })).refused(400, "63");
    // By the session it opened, and in a change set of it, no more.
    let cookie = cookie_of(&as_u1("GET", "ActiveUser", Value::Null));
    s.with(&cookie, "PATCH", "ActiveUser", password.clone()).refused(400, "63");
    s.with(&cookie, "POST", MAKE, json!({ "Name": "t" })).refused(400, "63");
    for (method, path, body) in [("PATCH", "ActiveUser", password), ("POST", MAKE, json!({ "Name": "t" }))] {
        let r = s.batch(&cookie, &[("g", method, path, body)]);
        assert_eq!((r[0].0, &r[0].1["error"]["code"]), (400, &json!("63")), "{path}");
    }
    assert_eq!((s.sign_in("u1", "pw").status, s.sign_in("u1", "taken").status), (200, 401));
    assert_eq!(s.get("u1", "ActiveUser/saltydb.ApiTokens").body["value"], json!([]));
    // What else is the user's to do it does as them; and the user, and the
    // data administrator for itself, do both.
    as_u1("PATCH", "ActiveUser", json!({ "FriendlyName": "Uno" })).ok();
    s.with(&cookie, "POST", "Sandboxes", json!({ "Name": "mine" })).ok();
    for who in ["u1", "da"] {
        made(&s.by(who, "POST", MAKE, json!({ "Name": "own" })));
        s.by(who, "PATCH", "ActiveUser", json!({ "Password": "mine" })).ok();
        s.sign_in(who, "mine").ok();
    }
}

/// The requests of a `$batch` that signs its session out first, one after
/// another: what the others are answered.
#[track_caller]
fn signed_out_first(s: &Server, who: &str, user: &str, requests: &[(&str, &str, Value)]) -> Vec<(u16, Value)> {
    let close = act("ActiveSession", "Close");
    let all = std::iter::once(("POST", &*close, json!({}))).chain(requests.iter().cloned());
    let of = |(i, (method, url, body)): (usize, (&str, &str, Value))| {
        json!({ "id": i.to_string(), "method": method, "url": url, "headers": { "Content-Type": "application/json" },
            "body": body })
    };
    let all: Vec<Value> = all.enumerate().map(of).collect();
    let r = s.acting(who, user, "POST", "$batch", json!({ "requests": all }));
    let one = |r: &Value| (r["status"].as_u64().unwrap() as u16, r["body"].clone());
    let mut answers: Vec<_> = r.ok().body["responses"].as_array().unwrap().iter().map(one).collect();
    assert_eq!(answers.remove(0).0, 204, "{}", r.text);
    answers
}

#[test]
fn who_acts_as_a_user_is_known_once_the_session_is_closed() {
    let s = needing_current(2);
    s.user("da", &["DataAdmin"]);
    s.attribute("}Clients", "Desk", "String");
    s.rights("}CubeSecurity", "G1", "}ElementAttributes_}Clients:WRITE C:WRITE");
    let password = |given: &str| ("PATCH", "ActiveUser", json!({ "Password": "taken", "CurrentPassword": given }));
    let desk = act(&at_cube("}ElementAttributes_}Clients"), "Update");
    let desk = ("POST", &*desk, json!({ "Cells": [{ "Tuple": ["u1", "Desk"] }], "Value": "theirs" }));
    let token = ("POST", MAKE, json!({ "Name": "t", "CurrentPassword": "pw" }));
    for (status, body) in signed_out_first(&s, "da", "u1", &[password("pw"), token.clone(), desk]) {
        assert_eq!(status, 400, "{body}");
        assert!(["63", "285"].contains(&body["error"]["code"].as_str().unwrap()), "{body}");
    }
    // An administrator's wrong guesses count towards nobody's account.
    for (status, body) in signed_out_first(&s, ADMIN, "u1", &[password("x"), password("x"), password("x")]) {
        assert_eq!((status, &body["error"]["code"]), (403, &json!("278")), "{body}");
    }
    assert_eq!(enabled(&s, "u1"), true);
    assert_eq!((s.sign_in("u1", "pw").status, s.sign_in("u1", "taken").status), (200, 401));
    assert_eq!(s.get(ADMIN, "Users('u1')/saltydb.ApiTokens").body["value"], json!([]));
    // Nobody acting, the user sets it so.
    let answers = signed_out_first(&s, "u1", "", &[token, password("pw")]);
    assert_eq!(answers.iter().map(|a| a.0).collect::<Vec<_>>(), [201, 200], "{answers:?}");
    s.sign_in("u1", "taken").ok();
}

#[test]
fn who_manages_security_sets_a_password_and_a_token_acting_as_the_user() {
    // They set both without acting, too.
    let s = started();
    s.user("both", &["DataAdmin", "SecurityAdmin"]);
    for who in [ADMIN, "both"] {
        let (token, _) = made(&s.acting(who, "u1", "POST", MAKE, json!({ "Name": "t" })));
        assert!(signs_in(&s, &token));
        s.acting(who, "u1", "PATCH", "ActiveUser", json!({ "Password": "pw" })).ok();
    }
    // Taken out of the security administrators, no more: in a session it
    // opened before either.
    let cookie = cookie_of(&s.acting("both", "u1", "GET", "ActiveUser", Value::Null));
    s.admin("PATCH", "Users('both')", json!({ "Groups@odata.bind": ["Groups('DataAdmin')"] }));
    s.with(&cookie, "POST", MAKE, json!({ "Name": "t" })).refused(400, "63");
    s.acting("both", "u1", "POST", MAKE, json!({ "Name": "t" })).refused(400, "63");
    // The other administrators of parts act as nobody.
    s.user("sa", &["SecurityAdmin"]);
    s.user("oa", &["OperationsAdmin"]);
    for who in ["sa", "oa"] {
        assert_eq!(s.acting(who, "u1", "POST", MAKE, json!({ "Name": "t" })).status, 403, "{who}");
    }
}

// ----- tokens and the password they were made under -----

#[test]
fn a_users_tokens_outlive_a_change_of_their_password_until_revoked() {
    let s = started();
    let make = |name: &str| made(&s.by("u1", "POST", MAKE, json!({ "Name": name }))).0;
    let (kept, revoked) = (make("kept"), make("revoked"));
    let other = s.session("u1", "pw");
    s.by("u1", "PATCH", "ActiveUser", json!({ "Password": "new one" })).ok();
    assert_eq!(s.with(&other, "GET", "ActiveUser", Value::Null).status, 401, "another session ends");
    assert!(signs_in(&s, &kept) && signs_in(&s, &revoked));
    s.admin("PATCH", "Users('u1')", json!({ "Password": "set by another" }));
    assert!(signs_in(&s, &kept) && signs_in(&s, &revoked));
    // Revoked one by one, by the user or for them.
    let list = s.get(ADMIN, "Users('u1')/saltydb.ApiTokens");
    let id = list.body["value"].as_array().unwrap().iter().find(|t| t["Name"] == "revoked").unwrap()["ID"].clone();
    s.admin("POST", "Users('u1')/saltydb.RevokeApiToken", json!({ "ID": id }));
    assert!(signs_in(&s, &kept) && !signs_in(&s, &revoked));
}

#[test]
fn a_session_of_a_revoked_token_leaves_no_way_in() {
    let s = started();
    let (first, _) = made(&s.by("u1", "POST", MAKE, json!({ "Name": "first" })));
    let cookie = cookie_of(&bearer(&s, &first, "GET", "ActiveUser", Value::Null));
    made(&s.with(&cookie, "POST", MAKE, json!({ "Name": "while it is there" })));
    let (admins, _) = made(&s.by(ADMIN, "POST", MAKE, json!({ "Name": "first" })));
    let headers = [("Authorization", &*format!("Bearer {admins}")), (saltydb_server::compat::IMPERSONATE_HEADER, "u1")];
    let acting = cookie_of(&s.plain("db", &headers, "GET", "ActiveUser", b""));
    made(&s.with(&acting, "POST", MAKE, json!({ "Name": "while that is there" })));
    let revoke = |user: &str| {
        let list = s.get(ADMIN, &format!("Users('{user}')/saltydb.ApiTokens"));
        let first = list.body["value"].as_array().unwrap().iter().find(|t| t["Name"] == "first").unwrap()["ID"].clone();
        s.admin("POST", &format!("Users('{user}')/saltydb.RevokeApiToken"), json!({ "ID": first }));
    };
    revoke("u1");
    revoke(ADMIN);
    for cookie in [&cookie, &acting] {
        for (method, path, body) in
            [("POST", MAKE, json!({ "Name": "after" })), ("PATCH", "ActiveUser", json!({ "Password": "taken" }))]
        {
            assert_eq!(s.with(cookie, method, path, body).status, 401, "{path}");
        }
    }
    assert_eq!((s.sign_in("u1", "pw").status, s.sign_in("u1", "taken").status), (200, 401));
    // By the password there is one.
    made(&s.by("u1", "POST", MAKE, json!({ "Name": "after" })));
}

/// Revokes the token of a user's that has a name.
fn revoke(s: &Server, user: &str, name: &str) {
    s.admin("POST", &format!("Users('{user}')/saltydb.RevokeApiToken"), json!({ "ID": id_of(s, user, name) }));
}

fn id_of(s: &Server, user: &str, name: &str) -> Value {
    let list = s.get(ADMIN, &format!("Users('{user}')/saltydb.ApiTokens"));
    list.body["value"].as_array().unwrap().iter().find(|t| t["Name"] == name).unwrap()["ID"].clone()
}

#[test]
fn a_session_ends_with_the_token_it_was_opened_by() {
    let s = started();
    s.user("sa", &["SecurityAdmin"]);
    let token = |who: &str| made(&s.by(who, "POST", MAKE, json!({ "Name": "found" }))).0;
    let opened = |token: &str| cookie_of(&bearer(&s, token, "GET", "ActiveUser", Value::Null));
    let (admins, security) = (token(ADMIN), token("sa"));
    let headers = [("Authorization", &*format!("Bearer {admins}")), (saltydb_server::compat::IMPERSONATE_HEADER, "u1")];
    let acting = cookie_of(&s.plain("db", &headers, "GET", "ActiveUser", b""));
    let (admins, security) = (opened(&admins), opened(&security));
    let password = s.session("sa", "pw");
    let make = |cookie: &str, name: &str| s.with(cookie, "POST", "Users", json!({ "Name": name, "Password": "in" }));
    make(&admins, "while1").ok();
    make(&security, "while2").ok();
    revoke(&s, ADMIN, "found");
    revoke(&s, "sa", "found");
    for cookie in [&admins, &security, &acting] {
        assert_eq!(make(cookie, "back").status, 401);
        assert_eq!(s.with(cookie, "GET", "ActiveUser", Value::Null).status, 401);
    }
    let run = json!({ "Process": { "Name": "x", "PrologProcedure": "AssignClientPassword('u1', 'taken');" } });
    assert_eq!(s.with(&admins, "POST", "ExecuteProcessWithReturn", run).status, 401);
    assert_eq!((s.sign_in("back", "in").status, s.sign_in("u1", "pw").status), (401, 200));
    // One opened by the password goes on.
    make(&password, "after").ok();
    // Nor does a token go on whose user is disabled, acting as another.
    s.user("da", &["DataAdmin"]);
    let headers = |token: &str| {
        [("Authorization", format!("Bearer {token}")), (saltydb_server::compat::IMPERSONATE_HEADER, "u1".into())]
    };
    let held = headers(&token("da"));
    let held: Vec<(&str, &str)> = held.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let acting = cookie_of(&s.plain("db", &held, "GET", "ActiveUser", b""));
    s.with(&acting, "GET", "ActiveUser", Value::Null).ok();
    s.admin("PATCH", "Users('da')", json!({ "Enabled": false }));
    assert_eq!(s.with(&acting, "GET", "ActiveUser", Value::Null).status, 401);
}

#[test]
fn a_session_ends_with_the_token_that_has_expired() {
    let s = started();
    let lasts = std::time::Duration::from_secs(8);
    let days = lasts.as_secs_f64() / 86_400.0;
    let (token, _) = made(&s.by("u1", "POST", MAKE, json!({ "Name": "short", "ExpiresInDays": days })));
    let ends = std::time::Instant::now() + lasts;
    let cookie = cookie_of(bearer(&s, &token, "GET", "ActiveUser", Value::Null).ok());
    s.with(&cookie, "GET", "ActiveUser", Value::Null).ok();
    let password = s.session("u1", "pw");
    // (It was made a moment before, and ends that long after.)
    std::thread::sleep(ends.saturating_duration_since(std::time::Instant::now()) + std::time::Duration::from_secs(1));
    for _ in 0..2 {
        assert_eq!(s.with(&cookie, "GET", "ActiveUser", Value::Null).status, 401);
    }
    assert!(!signs_in(&s, &token));
    s.with(&password, "GET", "ActiveUser", Value::Null).ok();
}

/// A session `who` opens with their password, acting as `user`.
#[track_caller]
fn acting_as(s: &Server, who: &str, user: &str) -> String {
    let cookie = cookie_of(s.acting(who, user, "GET", "ActiveUser", Value::Null).ok());
    let r = s.with(&cookie, "GET", "ActiveUser", Value::Null);
    assert_eq!(r.ok().body["Name"], user);
    cookie
}

#[test]
fn a_session_acting_as_a_user_ends_with_the_rights_of_who_acts() {
    let s = started();
    s.user("u2", &["G1"]);
    s.group("G2");
    let groups = |of: &[&str]| -> Value {
        let binds: Vec<String> = of.iter().map(|g| format!("Groups('{g}')")).collect();
        json!({ "Groups@odata.bind": binds })
    };
    let make = |who: &str, group: &str| s.user(who, &[group]);
    let again = json!({ "Name": "sub", "Password": "pw", "Groups@odata.bind": ["Groups('DataAdmin')"] });
    let ends: [(&str, &str, Vec<(&str, &str, Value)>); 7] = [
        ("disabled", "ADMIN", vec![("PATCH", "Users('sub')", json!({ "Enabled": false }))]),
        (
            "disabled and enabled",
            "ADMIN",
            vec![
                ("PATCH", "Users('sub')", json!({ "Enabled": false })),
                ("PATCH", "Users('sub')", json!({ "Enabled": true })),
            ],
        ),
        ("demoted", "ADMIN", vec![("PATCH", "Users('sub')", groups(&["G1", "SecurityAdmin"]))]),
        ("demoted, a data administrator", "DataAdmin", vec![("PATCH", "Users('sub')", groups(&["G1"]))]),
        ("deleted", "ADMIN", vec![("DELETE", "Users('sub')", Value::Null)]),
        (
            "deleted and made again",
            "DataAdmin",
            vec![("DELETE", "Users('sub')", Value::Null), ("POST", "Users", again)],
        ),
        ("given another password", "ADMIN", vec![("PATCH", "Users('sub')", json!({ "Password": "new" }))]),
    ];
    for (what, group, changes) in ends {
        make("sub", group);
        let (cookie, other) = (acting_as(&s, "sub", "u1"), acting_as(&s, ADMIN, "u1"));
        for (method, path, body) in changes {
            s.admin(method, path, body);
        }
        for _ in 0..2 {
            assert_eq!(s.with(&cookie, "GET", "ActiveUser", Value::Null).status, 401, "{what}");
        }
        assert_eq!(s.with(&cookie, "POST", "Sandboxes", json!({ "Name": "mine" })).status, 401, "{what}");
        // The user's own sessions, and another administrator's as them, go on.
        s.with(&other, "GET", "ActiveUser", Value::Null).ok();
        s.get("u1", "ActiveUser").ok();
        if s.get(ADMIN, "Users('sub')").status == 200 {
            s.admin("DELETE", "Users('sub')", Value::Null);
        }
    }
    // An administrator who stays one goes on, whatever else changes.
    make("sub", "ADMIN");
    let cookie = acting_as(&s, "sub", "u2");
    s.admin("PATCH", "Users('sub')", groups(&["DataAdmin", "G2"]));
    s.admin("PATCH", "Users('sub')", json!({ "FriendlyName": "Sub" }));
    s.with(&cookie, "GET", "ActiveUser", Value::Null).ok();
    // But not as a user who has become one nobody, or not they, may act as.
    s.admin("PATCH", "Users('u2')", groups(&["SecurityAdmin"]));
    assert_eq!(s.with(&cookie, "GET", "ActiveUser", Value::Null).status, 401);
    let cookie = acting_as(&s, ADMIN, "u2");
    s.admin("PATCH", "Users('u2')", groups(&["ADMIN"]));
    assert_eq!(s.with(&cookie, "GET", "Users", Value::Null).status, 401);
}

#[test]
fn a_request_let_in_before_who_acts_is_disabled_changes_no_users_after() {
    let s = started();
    s.user("sub", &["ADMIN"]);
    let token = ("POST", MAKE, json!({ "Name": "after" }));
    // (Between two requests of the batch, by a process that the user acted
    // as may run.)
    s.admin(
        "POST",
        "Processes",
        json!({ "Name": "Off", "PrologProcedure": "CellPutN(1, '}ClientProperties', 'sub', 'IsDisabled');",
            "HasSecurityAccess": true }),
    );
    s.rights("}ProcessSecurity", "G1", "Off:READ");
    let off = act("Processes('Off')", "ExecuteWithReturn");
    // (A token of the user's is not taken from them either.)
    let (theirs, _) = made(&s.by("u1", "POST", MAKE, json!({ "Name": "theirs" })));
    let revoke = ("POST", "ActiveUser/saltydb.RevokeApiToken", json!({ "ID": id_of(&s, "u1", "theirs") }));
    let r = signed_out_first(&s, "sub", "u1", &[("POST", &off, json!({})), token.clone(), revoke.clone()]);
    assert_eq!(r[0].1["ProcessExecuteStatusCode"], "CompletedSuccessfully", "{r:?}");
    assert_eq!((enabled(&s, "sub"), r[1].0, r[2].0), (json!(false), 401, 401), "{r:?}");
    assert!(signs_in(&s, &theirs));
    s.admin("PATCH", "Users('sub')", json!({ "Enabled": true }));
    let r = signed_out_first(&s, "sub", "u1", &[token, revoke]);
    assert_eq!((r[0].0, r[1].0, signs_in(&s, &theirs)), (201, 204, false), "{r:?}");
}

/// The user disabled, instead of who acts: also where the request asked
/// before, and was told that it may.
#[test]
fn a_request_let_in_before_the_user_acted_as_is_disabled_changes_no_users_after() {
    let s = started();
    s.user("sub", &["ADMIN"]);
    let code = "CellPutN(1, '}ClientProperties', 'u1', 'IsDisabled');";
    s.admin("POST", "Processes", json!({ "Name": "Off", "PrologProcedure": code, "HasSecurityAccess": true }));
    s.rights("}ProcessSecurity", "G1", "Off:READ");
    let off = act("Processes('Off')", "ExecuteWithReturn");
    let token = |name: &str| ("POST", MAKE, json!({ "Name": name }));
    let (theirs, _) = made(&s.by("u1", "POST", MAKE, json!({ "Name": "theirs" })));
    let revoke = ("POST", "ActiveUser/saltydb.RevokeApiToken", json!({ "ID": id_of(&s, "u1", "theirs") }));
    let r = signed_out_first(&s, "sub", "u1", &[token("a"), ("POST", &off, json!({})), token("b"), revoke]);
    assert_eq!((r[0].0, r[2].0, r[3].0, enabled(&s, "u1")), (201, 401, 401, json!(false)), "{r:?}");
    s.admin("PATCH", "Users('u1')", json!({ "Enabled": true }));
    assert!(signs_in(&s, &theirs));
}

#[test]
fn a_request_let_in_before_its_token_is_revoked_makes_no_way_in_after() {
    let s = started();
    let (token, _) = made(&s.by(ADMIN, "POST", MAKE, json!({ "Name": "found" })));
    let run = json!({ "Process": { "Name": "x", "PrologProcedure": "AssignClientPassword('u1', 'taken');" } });
    let requests = [
        ("ActiveUser/saltydb.RevokeApiToken", json!({ "ID": id_of(&s, ADMIN, "found") })),
        ("Users", json!({ "Name": "back", "Password": "in" })),
        ("ExecuteProcessWithReturn", run),
        (MAKE, json!({ "Name": "after" })),
        ("Groups", json!({ "Name": "Mine" })),
    ];
    let of = |(i, (url, body)): (usize, &(&str, Value))| {
        json!({ "id": i.to_string(), "method": "POST", "url": url, "headers": { "Content-Type": "application/json" },
            "body": body })
    };
    let all: Vec<Value> = requests.iter().enumerate().map(of).collect();
    let r = bearer(&s, &token, "POST", "$batch", json!({ "requests": all }));
    let status: Vec<&Value> = r.ok().body["responses"].as_array().unwrap().iter().map(|r| &r["status"]).collect();
    assert_eq!(status, [204, 401, 401, 401, 401], "{}", r.text);
    assert_eq!((s.sign_in("back", "in").status, s.sign_in("u1", "pw").status), (401, 200));
}

#[test]
fn a_session_a_token_opened_is_no_other_sign_ins() {
    // Everybody who sends the token has its session's cookie.
    let s = started();
    let (token, ends) = made(&s.by("u1", "POST", MAKE, json!({ "Name": "found", "ExpiresInDays": 2 })));
    let cookie = cookie_of(&bearer(&s, &token, "GET", "ActiveUser", Value::Null));
    let beside = |cookie: &str, authorization: &str, acting: &str| {
        let mut headers = vec![("Cookie", cookie), ("Authorization", authorization)];
        if !acting.is_empty() {
            headers.push((saltydb_server::compat::IMPERSONATE_HEADER, acting));
        }
        let r = s.plain("db", &headers, "GET", "ActiveUser", b"");
        assert_eq!(r.ok().body["Name"], "u1");
        r
    };
    let kept_out = || {
        s.with(&cookie, "PATCH", "ActiveUser", json!({ "Password": "taken" })).refused(403, "278");
        assert_eq!(made(&s.with(&cookie, "POST", MAKE, json!({ "Name": "n" }))).1, ends);
    };
    kept_out();
    let own = cookie_of(&beside(&cookie, &basic("u1", "pw"), ""));
    assert_ne!(own, cookie);
    kept_out();
    // Nor another token's, nor an administrator's who acts as the user.
    let (other, _) = made(&s.with(&own, "POST", MAKE, json!({ "Name": "other" })));
    assert_ne!(cookie_of(&beside(&cookie, &format!("Bearer {other}"), "")), cookie);
    kept_out();
    assert_ne!(cookie_of(&beside(&cookie, &basic(ADMIN, "pw"), "u1")), cookie);
    kept_out();
    // The token sent again has the one it opened.
    assert_eq!(beside(&cookie, &format!("Bearer {token}"), "").status, 200);
    assert_eq!(cookie_of(&bearer(&s, &token, "GET", "ActiveUser", Value::Null)), cookie);
    // The password's stays the password's, also with a token or an
    // administrator's beside it.
    beside(&own, &format!("Bearer {token}"), "");
    assert_ne!(cookie_of(&beside(&own, &basic(ADMIN, "pw"), "u1")), own);
    s.with(&own, "PATCH", "ActiveUser", json!({ "Password": "new" })).ok();
    // With that change the token's session ends, and not the one that made it.
    assert_eq!(s.with(&cookie, "GET", "ActiveUser", Value::Null).status, 401);
    s.with(&own, "GET", "ActiveUser", Value::Null).ok();
}

// ----- a password set by a token -----

#[test]
fn a_token_sets_its_users_password_with_the_current_one_alone() {
    let s = started();
    let (token, _) = made(&s.by("u1", "POST", MAKE, json!({ "Name": "t" })));
    let cookie = cookie_of(&bearer(&s, &token, "GET", "ActiveUser", Value::Null));
    let none = json!({ "Password": "taken" });
    let wrong = json!({ "Password": "taken", "CurrentPassword": "taken" });
    // (Three wrong ones: after five in a row the next is held off.)
    for (body, paths) in [(&none, &["ActiveUser", "Users('u1')", "Users('U%201')"][..]), (&wrong, &["ActiveUser"])] {
        for path in paths {
            bearer(&s, &token, "PATCH", path, body.clone()).refused(403, "278");
            s.with(&cookie, "PATCH", path, body.clone()).refused(403, "278");
        }
        let r = s.batch(&cookie, &[("g", "PATCH", "ActiveUser", body.clone())]);
        assert_eq!((r[0].0, &r[0].1["error"]["code"]), (403, &json!("278")));
        s.sign_in("u1", "pw").ok();
    }
    // What else is the user's own it changes, and other tokens it makes.
    bearer(&s, &token, "PATCH", "ActiveUser", json!({ "FriendlyName": "Uno" })).ok();
    made(&bearer(&s, &token, "POST", MAKE, json!({ "Name": "n" })));
    s.with(&cookie, "PATCH", "ActiveUser", json!({ "Password": "second", "CurrentPassword": "pw" })).ok();
    bearer(&s, &token, "PATCH", "ActiveUser", json!({ "Password": "third", "CurrentPassword": "second" })).ok();
    // The password beside the cookie signs in anew; none is asked for then.
    let both = [("Cookie", &*cookie), ("Authorization", &*basic("u1", "third"))];
    s.plain("db", &both, "PATCH", "ActiveUser", json!({ "Password": "fourth" }).to_string().as_bytes()).ok();
    s.sign_in("u1", "fourth").ok();
}

#[test]
fn wrong_current_passwords_given_with_a_token_disable_its_user() {
    let s = started_with(|d| d.security.maximum_login_attempts = 3);
    let (token, _) = made(&s.by("u1", "POST", MAKE, json!({ "Name": "t" })));
    for _ in 0..3 {
        assert_eq!(enabled(&s, "u1"), true);
        bearer(&s, &token, "PATCH", "ActiveUser", json!({ "Password": "taken", "CurrentPassword": "x" }))
            .refused(403, "278");
    }
    assert_eq!(enabled(&s, "u1"), false);
}

#[test]
fn a_token_sets_the_password_of_others_as_its_user_may() {
    let s = started();
    s.admin("POST", "Users", json!({ "Name": "kim", "Groups@odata.bind": ["Groups('G1')"] }));
    let (kims, _) = made(&s.by(ADMIN, "POST", "Users('kim')/saltydb.CreateApiToken", json!({ "Name": "t" })));
    for given in [Value::Null, json!(""), json!("pw")] {
        let body = json!({ "Password": "mine", "CurrentPassword": given });
        bearer(&s, &kims, "PATCH", "ActiveUser", body).refused(403, "278");
    }
    let (token, _) = made(&s.by(ADMIN, "POST", MAKE, json!({ "Name": "t" })));
    let password = |of: &str| json!({ "Password": of });
    bearer(&s, &token, "PATCH", "Users('Admin')", password("taken")).refused(403, "278");
    bearer(&s, &token, "PATCH", "Users('kim')", password("kims")).ok();
    s.sign_in("kim", "kims").ok();
    // Acting as the user, too.
    let headers = [("Authorization", &*format!("Bearer {token}")), (saltydb_server::compat::IMPERSONATE_HEADER, "u1")];
    s.plain("db", &headers, "PATCH", "ActiveUser", password("ones").to_string().as_bytes()).ok();
    s.sign_in("u1", "ones").ok();
}

#[test]
fn nor_does_a_process_or_a_chore_run_with_a_token_set_its_users_password() {
    let s = started();
    s.user("u2", &["G1"]);
    let code = "AssignClientPassword(pUser, 'taken');";
    let parameters = json!([{ "Name": "pUser", "Type": "String", "Value": "u 1" }]);
    let process =
        json!({ "Name": "Set", "PrologProcedure": code, "HasSecurityAccess": true, "Parameters": parameters });
    s.admin("POST", "Processes", process);
    let outer = "ExecuteProcess('Set', 'pUser', 'u1');";
    s.admin("POST", "Processes", json!({ "Name": "Outer", "PrologProcedure": outer }));
    s.rights("}ProcessSecurity", "G1", "Set:READ Outer:READ");
    let (token, _) = made(&s.by("u1", "POST", MAKE, json!({ "Name": "t" })));
    let of = |user: &str| json!({ "Parameters": [{ "Name": "pUser", "Value": user }] });
    let run = act("Processes('Set')", "ExecuteWithReturn");
    let ends = |r: &Answer| r.ok().body["ProcessExecuteStatusCode"] == "CompletedSuccessfully";
    assert!(!ends(&bearer(&s, &token, "POST", &run, of("u1"))));
    assert!(!ends(&bearer(&s, &token, "POST", &run, of("U 1"))));
    bearer(&s, &token, "POST", &act("Processes('Outer')", "ExecuteWithReturn"), Value::Null).ok();
    s.sign_in("u1", "pw").ok();
    // Another user's it sets, as the process may; the user by password both.
    assert!(ends(&bearer(&s, &token, "POST", &run, of("u2"))));
    s.sign_in("u2", "taken").ok();
    assert!(ends(&s.by("u1", "POST", &run, of("u1"))));
    s.sign_in("u1", "taken").ok();
    // An administrator's by code of their own, and by a chore.
    let (token, _) = made(&s.by(ADMIN, "POST", MAKE, json!({ "Name": "t" })));
    let own = json!({ "Process": { "Name": "x", "PrologProcedure": "AssignClientPassword('Admin', 'taken');" } });
    assert!(!ends(&bearer(&s, &token, "POST", "ExecuteProcessWithReturn", own)));
    let chore = json!({ "Name": "Ch", "StartTime": "2020-01-01T00:00Z", "DSTSensitive": false, "Active": false,
        "ExecutionMode": "MultipleCommit", "Frequency": "P01DT00H00M00S", "Tasks": [{ "Step": 0,
        "Process@odata.bind": "Processes('Set')", "Parameters": [{ "Name": "pUser", "Value": "Admin" }] }] });
    s.admin("POST", "Chores", chore);
    bearer(&s, &token, "POST", &act("Chores('Ch')", "Execute"), Value::Null).refused(500, "278");
    s.sign_in(ADMIN, "pw").ok();
}

// ----- a wrong current password is a wrong sign-in -----

/// A password change by a session of `u1`, by the current password given.
fn change(s: &Server, cookie: &str, given: &str) -> Answer {
    s.with(cookie, "PATCH", "ActiveUser", json!({ "Password": "taken", "CurrentPassword": given }))
}

fn token(s: &Server, cookie: &str, given: &str) -> Answer {
    s.with(cookie, "POST", MAKE, json!({ "Name": "t", "CurrentPassword": given }))
}

fn in_a_change_set(s: &Server, cookie: &str, given: &str) -> Answer {
    let body = json!({ "Password": "taken", "CurrentPassword": given });
    let (status, body) = s.batch(cookie, &[("g", "PATCH", "ActiveUser", body)]).remove(0);
    Answer { status, text: body.to_string(), body, headers: vec![] }
}

#[test]
fn wrong_current_passwords_disable_the_user_who_gives_them() {
    let roads: [(&str, fn(&Server, &str, &str) -> Answer); 3] =
        [("a password", change), ("a token", token), ("a change set", in_a_change_set)];
    for (road, guess) in roads {
        let s = needing_current(3);
        let cookie = s.session("u1", "pw");
        guess(&s, &cookie, "wrong").refused(403, "278");
        guess(&s, &cookie, "wrong").refused(403, "278");
        // One left out is no guess, nor one beside another user's password.
        s.with(&cookie, "PATCH", "ActiveUser", json!({ "Password": "taken" })).refused(403, "278");
        s.with(&cookie, "PATCH", "Users('Admin')", json!({ "Password": "x", "CurrentPassword": "wrong" }))
            .refused(404, "278");
        assert_eq!(enabled(&s, "u1"), true, "{road}");
        guess(&s, &cookie, "wrong").refused(403, "278");
        assert_eq!(enabled(&s, "u1"), false, "{road}");
        assert_eq!(s.with(&cookie, "GET", "ActiveUser", Value::Null).status, 401, "{road}");
        assert_eq!(enabled(&s, ADMIN), true);
    }
}

#[test]
fn wrong_current_passwords_and_wrong_sign_ins_count_together_and_a_right_one_ends_the_count() {
    let s = needing_current(3);
    let cookie = s.session("u1", "pw");
    let guess = |given: &str| token(&s, &cookie, given);
    for _ in 0..2 {
        guess("wrong").refused(403, "278");
        assert_eq!(s.sign_in("u1", "wrong").status, 401);
        guess("pw").ok();
    }
    assert_eq!(enabled(&s, "u1"), true);
    guess("wrong").refused(403, "278");
    guess("wrong").refused(403, "278");
    assert_eq!(s.sign_in("u1", "wrong").status, 401);
    assert_eq!(enabled(&s, "u1"), false);
}

#[test]
fn guesses_at_the_current_password_are_held_off_as_sign_ins_are() {
    let s = needing_current(0);
    let cookie = s.session("u1", "pw");
    // The fifth in a row holds off for a second: the right one meanwhile is
    // refused as a wrong one, there and as a sign-in. (Tried again where
    // the machine takes longer than that to ask; one let in begins anew.)
    let held = || {
        for _ in 0..5 {
            change(&s, &cookie, "wrong").refused(403, "278");
        }
        token(&s, &cookie, "pw").status == 403 && s.sign_in("u1", "pw").status == 401
    };
    assert!((0..10).any(|_| held()));
    // Another user is not held off, and nobody is disabled.
    assert_eq!(s.sign_in(ADMIN, "pw").status, 200);
    assert_eq!(enabled(&s, "u1"), true);
}

#[test]
fn nobody_shuts_another_user_out_by_a_wrong_current_password() {
    let s = needing_current(2);
    s.user("u2", &["G1"]);
    s.user("sa", &["SecurityAdmin"]);
    s.user("da", &["DataAdmin"]);
    let body = json!({ "Password": "pw", "CurrentPassword": "wrong" });
    for _ in 0..8 {
        // Another user; one who may set the password, of whom nothing is
        // asked; a data administrator acting as the user, and one who may.
        s.by("u2", "PATCH", "Users('u1')", body.clone()).refused(404, "278");
        s.by("sa", "PATCH", "Users('u1')", body.clone()).ok();
        s.acting("da", "u1", "PATCH", "ActiveUser", body.clone()).refused(400, "63");
        s.acting(ADMIN, "u1", "PATCH", "ActiveUser", body.clone()).refused(403, "278");
    }
    s.sign_in("u1", "pw").ok();
    for user in ["u1", "u2", "sa", "da", ADMIN] {
        assert_eq!(enabled(&s, user), true, "{user}");
    }
}

#[test]
fn the_only_administrator_is_not_disabled_by_wrong_current_passwords() {
    let s = needing_current(2);
    let cookie = s.session(ADMIN, "pw");
    for _ in 0..3 {
        change(&s, &cookie, "wrong").refused(403, "278");
    }
    assert_eq!(enabled(&s, ADMIN), true);
}
