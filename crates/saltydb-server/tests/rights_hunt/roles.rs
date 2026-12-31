//! The administrators of parts, whoever acts as another, tokens, processes
//! and capabilities: what each role reaches, by whatever name and road.

use super::kit::*;
use serde_json::{json, Value};
use std::time::Duration;

const ISSUER: &str = "https://id.example.test";

/// A database that takes the tokens of an identity provider too, and what
/// signs them.
struct Provided {
    s: Server,
    key: jsonwebtoken::EncodingKey,
    _keys: tempfile::TempDir,
}

fn provided() -> Provided {
    provided_with(false)
}

/// (`administers`: the administrator groups a token names count.)
fn provided_with(administers: bool) -> Provided {
    let keys = tempfile::tempdir().unwrap();
    let file = keys.path().join("keys.json");
    let mut jwk: Value = serde_json::from_str(include_str!("../data/sso/authority-rsa.jwk.json")).unwrap();
    jwk["kid"] = json!("k1");
    std::fs::write(&file, json!({ "keys": [jwk] }).to_string()).unwrap();
    let s = started_with(|d| {
        d.security.mode = saltydb_server::config::SecurityMode::Mixed;
        d.security.oauth = Some(saltydb_server::config::OAuthConfig {
            issuer: ISSUER.into(),
            audience: "cubes".into(),
            jwks_file: Some(file.clone()),
            auto_create_users: true,
            administrator_groups_from_token: administers,
            ..Default::default()
        });
    });
    let key = jsonwebtoken::EncodingKey::from_rsa_pem(include_bytes!("../data/sso/authority-rsa.pem")).unwrap();
    Provided { s, key, _keys: keys }
}

impl Provided {
    /// A request with a token of the provider's for `sub`, in `groups`.
    fn by_token(&self, sub: &str, groups: &[&str], path: &str) -> Answer {
        self.s.plain("db", &[("Authorization", &self.token(sub, groups))], "GET", path, b"")
    }

    fn token(&self, sub: &str, groups: &[&str]) -> String {
        saltydb_server::jwt::install();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let claims = json!({ "iss": ISSUER, "aud": "cubes", "exp": now + 3600, "sub": sub, "groups": groups });
        let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
        header.kid = Some("k1".into());
        format!("Bearer {}", jsonwebtoken::encode(&header, &claims, &self.key).unwrap())
    }

    /// Whether a token in `groups` reads cube `C`.
    fn reads(&self, sub: &str, groups: &[&str]) -> bool {
        let r = self.by_token(sub, groups, "Cubes('C')");
        assert!([200, 404].contains(&r.status), "{sub} {groups:?}: {} {}", r.status, r.text);
        r.status == 200
    }
}

/// Gives an element an alias.
fn alias(s: &Server, dimension: &str, element: &str, name: &str) {
    s.attribute(dimension, "Known as", "Alias");
    s.put(&format!("}}ElementAttributes_{dimension}"), &[element, "Known as"], name);
}

fn enabled(s: &Server, user: &str) -> Value {
    s.get(ADMIN, &format!("Users('{user}')")).body["Enabled"].clone()
}

fn groups_of(s: &Server, user: &str) -> Vec<String> {
    let mut g = s.names(ADMIN, &format!("Users('{user}')/Groups"));
    g.sort();
    g
}

// ----- tokens of an identity provider -----

#[test]
fn a_providers_token_naming_a_users_alias_is_not_that_user() {
    // A user with a password is the database's own, and a provider's
    // account called as the user is by an alias is somebody else.
    let p = provided();
    p.s.user("boss2", &["ADMIN"]);
    alias(&p.s, "}Clients", "boss2", "mallory");
    assert_eq!(p.by_token("mallory", &[], "ActiveUser").status, 401);
    assert_eq!(p.by_token("kim", &[], "ActiveUser").ok().body["Name"], "kim");
    p.s.sign_in("boss2", "pw").ok();
}

#[test]
fn a_providers_group_is_known_by_its_name_alone() {
    // An alias of a group is written by whoever writes the attributes.
    let p = provided();
    for g in ["Finance", "all-hands"] {
        p.s.group(g);
        p.s.rights("}CubeSecurity", g, "C:READ");
    }
    alias(&p.s, "}Groups", "Finance", "all-staff");
    assert!(!p.reads("kim", &["all-staff"]) && !p.reads("kim", &["/all-staff"]));
    assert!(p.reads("lee", &["Finance"]) && p.reads("ray", &["/all-hands"]) && p.reads("sue", &["fin ance"]));
}

#[test]
fn a_user_is_told_the_groups_their_token_gives_and_nobody_else_is() {
    let p = provided();
    for g in ["Finance", "Stored"] {
        p.s.group(g);
    }
    let groups = |r: Answer| names(&r.ok().body["value"]);
    assert_eq!(groups(p.by_token("kim", &["Finance"], "ActiveUser/Groups")), ["Finance"]);
    p.s.admin("PATCH", "Users('kim')", json!({ "Groups@odata.bind": ["Groups('Stored')"] }));
    // (One both there and in the token once; one that is no group here not.)
    let both = ["finance", "Stored", "Elsewhere"];
    for path in ["ActiveUser/Groups", "Users('kim')/Groups"] {
        assert_eq!(groups(p.by_token("kim", &both, path)), ["Stored", "Finance"], "{path}");
    }
    for path in ["ActiveUser?$expand=Groups", "Users('kim')?$expand=Groups"] {
        let r = p.by_token("kim", &both, path);
        assert_eq!(names(&r.body["Groups"]), ["Stored", "Finance"], "{path}: {}", r.text);
    }
    assert_eq!(groups(p.by_token("kim", &both, "Groups('Finance')/Users")), ["kim"]);
    // By the session's cookie alone too; by a token without them no more.
    let cookie = cookie_of(&p.by_token("kim", &both, "ActiveUser"));
    assert_eq!(groups(p.s.with(&cookie, "GET", "ActiveUser/Groups", Value::Null)), ["Stored", "Finance"]);
    // Also once memberships have changed, and they are read again: those of
    // now with the token's (which names both).
    p.s.admin("PATCH", "Users('kim')", json!({ "Groups@odata.bind": [] }));
    assert_eq!(groups(p.s.with(&cookie, "GET", "ActiveUser/Groups", Value::Null)), ["Finance", "Stored"]);
    p.s.admin("PATCH", "Users('kim')", json!({ "Groups@odata.bind": ["Groups('Stored')"] }));
    assert_eq!(groups(p.s.with(&cookie, "GET", "ActiveUser/Groups", Value::Null)), ["Stored", "Finance"]);
    assert_eq!(groups(p.by_token("kim", &[], "ActiveUser/Groups")), ["Stored"]);
    // To an administrator, those the database has.
    p.by_token("kim", &both, "ActiveUser").ok();
    assert_eq!(groups_of(&p.s, "kim"), ["Stored"]);
    assert_eq!(p.s.names(ADMIN, "Groups('Finance')/Users"), Vec::<String>::new());
    let r = p.s.get(ADMIN, "Users?$expand=Groups");
    let kim = r.body["value"].as_array().unwrap().iter().find(|u| u["Name"] == "kim").unwrap().clone();
    assert_eq!(names(&kim["Groups"]), ["Stored"], "{}", r.text);
}

#[test]
fn a_providers_token_gives_no_administrators_group_however_it_is_spelled() {
    let p = provided();
    p.s.rights("}CubeSecurity", "G1", "C:NONE");
    let spelled = ["admin", "/ADMIN", "A D M I N", "Data Admin", "securityadmin", "Operations Admin", "G1"];
    assert!(!p.reads("kim", &spelled), "as an administrator or a data administrator does");
    assert_eq!(p.by_token("kim", &spelled, "AuditLogEntries").status, 403);
    p.by_token("kim", &spelled, "Users('u1')").refused(404, "278");
    p.s.rights("}CubeSecurity", "G1", "C:READ");
    assert!(p.reads("kim", &spelled));
}

/// Who acts as a user by a token that names their administrators' group
/// goes on by the session's cookie, and changes what is the user's, as one
/// the database has in the group does; and as nobody more.
#[test]
fn an_administrator_by_a_providers_token_goes_on_acting() {
    let p = provided_with(true);
    p.s.user("sa", &["SecurityAdmin"]);
    p.s.group("Finance");
    let ask = |more: &[(&str, &str)], method: &str, path: &str, body: Value| {
        let body = if body.is_null() { String::new() } else { body.to_string() };
        p.s.plain("db", more, method, path, body.as_bytes())
    };
    for group in ["DataAdmin", "ADMIN"] {
        let token = p.token("dana", &[group, "Finance"]);
        let act = [("Authorization", &*token), (saltydb_server::compat::IMPERSONATE_HEADER, "u1")];
        let r = ask(&act, "GET", "ActiveUser", Value::Null);
        assert_eq!(r.ok().body["Name"], "u1");
        let cookie = cookie_of(&r);
        assert_eq!(p.s.with(&cookie, "GET", "ActiveUser", Value::Null).ok().body["Name"], "u1", "{group}");
        // (Of the user, not of the token.)
        assert_eq!(names(&p.s.with(&cookie, "GET", "ActiveUser/Groups", Value::Null).body["value"]), ["G1"]);
        let name = json!({ "FriendlyName": format!("by {group}") });
        ask(&act, "PATCH", "ActiveUser", name).ok();
        assert_eq!(p.s.get(ADMIN, "Users('u1')").body["FriendlyName"], format!("by {group}"));
        p.s.with(&cookie, "PATCH", "ActiveUser", json!({ "FriendlyName": "by the cookie" })).ok();
        // As a security administrator an administrator alone acts.
        let as_sa = [act[0], (saltydb_server::compat::IMPERSONATE_HEADER, "sa")];
        assert_eq!(ask(&as_sa, "GET", "ActiveUser", Value::Null).status, if group == "ADMIN" { 200 } else { 403 });
        // The user one nobody may act as: the session is over.
        p.s.admin("PATCH", "Users('u1')", json!({ "Groups@odata.bind": ["Groups('ADMIN')"] }));
        assert_eq!(p.s.with(&cookie, "GET", "ActiveUser", Value::Null).status, 401);
        p.s.admin("PATCH", "Users('u1')", json!({ "Groups@odata.bind": ["Groups('G1')"] }));
    }
    let token = p.token("dana", &["OperationsAdmin", "Finance"]);
    let act = [("Authorization", &*token), (saltydb_server::compat::IMPERSONATE_HEADER, "u1")];
    assert_eq!(ask(&act, "GET", "ActiveUser", Value::Null).status, 403);
}

#[test]
fn a_providers_token_is_not_the_configured_administrator_however_it_is_spelled() {
    let p = provided();
    let before = p.s.names(ADMIN, "Users");
    for sub in ["Admin", "admin", "Ad min", "Admin\u{a0}"] {
        assert_eq!(p.by_token(sub, &[], "ActiveUser").status, 401, "{sub:?}");
    }
    assert_eq!(p.s.names(ADMIN, "Users"), before, "and none is made");
    p.by_token("kim", &[], "ActiveUser").ok();
}

#[test]
fn a_user_known_there_by_an_alias_is_not_the_callers_namesake() {
    // b takes a's users by their names. It has no ann; one of its
    // administrators has the alias.
    let s = Server::start(&["a", "b"], |d| {
        if d.name == "b" {
            d.security.trust_users_of = vec!["a".into()];
        }
    });
    let there = "Admin@b";
    s.group("G");
    s.group_at(there, "G");
    for u in ["ann", "bea"] {
        s.user(u, &["G"]);
    }
    s.user("bea@b", &["G"]);
    s.user("boss@b", &["ADMIN"]);
    s.dim_at(there, "R", "r1 r2", "");
    s.dim_at(there, "M", "v", "");
    s.cube_at(there, "Open", &["R", "M"]);
    s.put_at(there, "Open", &["r1", "v"], 7);
    let attributes = format!("{}/ElementAttributes", hier("}Clients"));
    s.by(there, "POST", &attributes, json!({ "Name": "Known", "Type": "Alias" })).ok();
    s.put_at(there, "}ElementAttributes_}Clients", &["boss", "Known"], "ann");
    let q = "SELECT {[R].[R].[r1]} ON 0 FROM [b].[Open]";
    s.mdx("ann", "$expand=Cells($select=Value)", q).refused(400, "65");
    assert_eq!(s.grid("bea", q), [7]);
}

// ----- acting as another user -----

#[test]
fn an_administrator_acting_as_a_user_has_the_users_rights() {
    let s = c_hidden();
    let as_u1 = |method: &str, path: &str, body: Value| s.acting(ADMIN, "u1", method, path, body);
    as_u1("POST", "Dimensions", json!({ "Name": "New" })).refused(400, "63");
    as_u1("GET", "Users('Admin')", Value::Null).refused(404, "278");
    as_u1("GET", &format!("{}/Elements('c')", hier("A")), Value::Null).refused(404, "278");
    assert_eq!(as_u1("GET", "StaticConfiguration", Value::Null).status, 403);
    as_u1("GET", &format!("{}/Elements('a')", hier("A")), Value::Null).ok();
    let write = json!({ "Cells": [{ "Tuple": ["a", "v"] }], "Value": 11 });
    as_u1("POST", &act("Cubes('C')", "Update"), write).ok();
    assert_eq!(s.cell("a", "v"), 11);
}

#[test]
fn nobody_acts_as_an_administrator_by_another_spelling() {
    let s = started();
    s.user("da", &["DataAdmin"]);
    s.user("keeper", &["SecurityAdmin"]);
    s.user("boss2", &["ADMIN"]);
    let me = |caller: &str, user: &str| s.acting(caller, user, "GET", "ActiveUser", Value::Null);
    for (caller, user) in [("da", "k e e p e r"), ("da", "BOSS 2"), ("da", "ad MIN"), (ADMIN, "Boss2")] {
        assert_eq!(me(caller, user).status, 403, "{caller} as {user}");
    }
    assert_eq!(me("da", "U 1").ok().body["Name"], "u1");
    assert_eq!(me(ADMIN, "K eeper").ok().body["Name"], "keeper");
}

#[test]
fn credentials_beside_another_users_cookie_open_a_session_of_their_own() {
    let s = started();
    let mine = s.session("u1", "pw");
    let auth = basic(ADMIN, "pw");
    let r = s.plain("db", &[("Cookie", &mine), ("Authorization", &auth)], "GET", "ActiveUser", b"");
    assert_eq!(r.ok().body["Name"], ADMIN);
    let theirs = cookie_of(&r);
    assert_ne!(theirs, mine);
    assert_eq!(s.with(&mine, "GET", "ActiveUser", Value::Null).ok().body["Name"], "u1");
    s.with(&mine, "POST", "Groups", json!({ "Name": "New" })).refused(400, "63");
    s.with(&theirs, "POST", "Groups", json!({ "Name": "New" })).ok();
}

// ----- tokens of applications -----

fn token_of(s: &Server, who: &str, at: &str) -> (String, String) {
    let r = s.by(who, "POST", &format!("{at}/saltydb.CreateApiToken"), json!({ "Name": "job" }));
    let of = |name: &str| r.ok().body[name].as_str().unwrap().to_string();
    (of("ID"), format!("Bearer {}", of("Token")))
}

fn signed_in(s: &Server, token: &str) -> bool {
    s.plain("db", &[("Authorization", token)], "GET", "ActiveUser", b"").status == 200
}

#[test]
fn a_token_is_revoked_by_nobody_but_its_user_and_the_security_administrators() {
    let s = started();
    for (u, g) in [("u2", "G1"), ("da", "DataAdmin"), ("op", "OperationsAdmin"), ("sa", "SecurityAdmin")] {
        s.user(u, &[g]);
    }
    let (id, token) = token_of(&s, "u1", "ActiveUser");
    let revoke = |who: &str, at: &str| s.by(who, "POST", &format!("{at}/saltydb.RevokeApiToken"), json!({ "ID": id }));
    for who in ["u2", "da", "op"] {
        // Not as the other user, nor under their own name by its id.
        revoke(who, "Users('u1')").refused(404, "278");
        revoke(who, "ActiveUser").refused(404, "278");
        s.get(who, "Users('u1')/saltydb.ApiTokens").refused(404, "278");
        let make = s.by(who, "POST", "Users('u1')/saltydb.CreateApiToken", json!({ "Name": "mine" }));
        make.refused(404, "278");
    }
    assert!(signed_in(&s, &token));
    revoke("sa", "Users('u1')").ok();
    assert!(!signed_in(&s, &token));
}

#[test]
fn a_security_administrator_leaves_an_administrators_tokens_alone() {
    let s = started();
    s.user("sa", &["SecurityAdmin"]);
    s.user("boss2", &["ADMIN"]);
    let (id, token) = token_of(&s, "boss2", "ActiveUser");
    let revoke = |who: &str| s.by(who, "POST", "Users('boss2')/saltydb.RevokeApiToken", json!({ "ID": id }));
    revoke("sa").refused(400, "63");
    s.by("sa", "POST", "Users('boss2')/saltydb.CreateApiToken", json!({ "Name": "mine" })).refused(400, "63");
    assert!(signed_in(&s, &token));
    let (_, of_u1) = token_of(&s, "sa", "Users('u1')");
    assert!(signed_in(&s, &of_u1));
    revoke(ADMIN).ok();
    assert!(!signed_in(&s, &token));
}

// ----- passwords -----

#[test]
fn a_refused_change_of_a_password_does_not_tell_whether_it_was_right() {
    // The administrators' passwords are not a security administrator's to
    // set, and so not to guess at either.
    let s = started_with(|d| d.security.password_history = 5);
    s.user("sa", &["SecurityAdmin"]);
    let set =
        |who: &str, user: &str, pw: &str| s.by(who, "PATCH", &format!("Users('{user}')"), json!({ "Password": pw }));
    let sa = s.session("sa", "pw");
    for pw in ["pw", "wrong"] {
        set("sa", ADMIN, pw).refused(400, "67");
        set("u1", ADMIN, pw).refused(404, "278");
        let inside = s.batch(&sa, &[("g", "PATCH", "Users('Admin')", json!({ "Password": pw }))]);
        assert_eq!(inside[0].1["error"]["code"], "67", "{inside:?}");
    }
    // Whose password it may set, it is told what the policy says of it.
    set("sa", "u1", "pw").refused(400, "278");
    set("sa", "u1", "next").ok();
    s.sign_in("u1", "next").ok();
}

#[test]
fn a_session_without_the_password_is_not_told_whether_a_guess_is_right() {
    let s = started_with(|d| {
        d.security.password_history = 5;
        d.security.password_change_needs_current = true;
    });
    let set = |body: Value| s.by("u1", "PATCH", "ActiveUser", body);
    let (right, wrong) = (set(json!({ "Password": "pw" })), set(json!({ "Password": "wrong" })));
    assert_eq!((right.status, &right.text), (403, &wrong.text));
    set(json!({ "Password": "pw", "CurrentPassword": "pw" })).refused(400, "278");
    set(json!({ "Password": "next", "CurrentPassword": "pw" })).ok();
    s.sign_in("u1", "next").ok();
}

#[test]
fn a_session_signed_in_long_ago_is_not_told_whether_a_guess_is_right() {
    let s = started_with(|d| {
        d.security.password_history = 5;
        d.security.reauth_minutes = 5;
    });
    let set = |pw: &str| s.by("u1", "PATCH", "ActiveUser", json!({ "Password": pw }));
    set("pw").refused(400, "278");
    s.registry.age_sign_ins(Duration::from_secs(600));
    let (right, wrong) = (set("pw"), set("wrong"));
    assert_eq!((right.status, &right.text), (401, &wrong.text));
    s.sign_out("u1");
    set("next").ok();
    s.sign_in("u1", "next").ok();
}

#[test]
fn the_only_administrator_is_not_shut_out_by_wrong_passwords() {
    let s = started_with(|d| d.security.maximum_login_attempts = 2);
    for user in ["AD MIN", "admin", "Admin"] {
        assert_eq!(s.sign_in(user, "wrong").status, 401);
    }
    assert_eq!(enabled(&s, ADMIN), true);
    s.sign_in(ADMIN, "pw").ok();
    // Any other user is, however the name is spelled.
    for user in ["U1", "u 1"] {
        assert_eq!(s.sign_in(user, "wrong").status, 401);
    }
    assert_eq!(enabled(&s, "u1"), false);
    assert_eq!(s.sign_in("u1", "pw").status, 401);
}

// ----- users and groups by their names -----

#[test]
fn a_user_is_found_by_any_spelling_of_their_own_name() {
    let s = started();
    let name = "\u{c5}sa Lee";
    s.user(name, &["G1"]);
    let own = s.session(name, "pw");
    for spelled in ["%C3%85sa%20Lee", "%C3%A5salee", "%C3%85SA%20LEE"] {
        let at = format!("Users('{spelled}')");
        assert_eq!(s.with(&own, "GET", &at, Value::Null).ok().body["Name"], name);
        s.with(&own, "PATCH", &at, json!({ "FriendlyName": spelled })).ok();
        s.get("u1", &at).refused(404, "278");
    }
    s.with(&own, "GET", "Users('u1')", Value::Null).refused(404, "278");
}

#[test]
fn a_built_in_group_is_kept_however_it_is_spelled() {
    let s = started();
    s.group("Far Shore");
    s.user("sa", &["SecurityAdmin"]);
    let spelled = [
        ("Data%20Admin", "DataAdmin"),
        ("operationsadmin", "OperationsAdmin"),
        ("admin", "ADMIN"),
        ("A%20DMIN", "ADMIN"),
    ];
    for (spelled, group) in spelled {
        let at = format!("Groups('{spelled}')");
        assert_eq!(s.get(ADMIN, &at).ok().body["Name"], group);
        for who in ["sa", ADMIN] {
            let r = s.by(who, "DELETE", &at, Value::Null);
            assert_eq!(r.status, 400, "{who} {spelled}: {}", r.text);
        }
    }
    s.by("sa", "DELETE", "Groups('farshore')", Value::Null).ok();
    assert_eq!(s.get(ADMIN, "Groups('Far%20Shore')").status, 404);
}

#[test]
fn a_name_that_only_looks_like_the_administrators_is_an_ordinary_users() {
    let s = started();
    // A Cyrillic letter, and a space of no width inside.
    for name in ["\u{410}dmin", "Ad\u{200b}min"] {
        s.user(name, &["G1"]);
        let own = s.session(name, "pw");
        assert_eq!(s.with(&own, "GET", "ActiveUser", Value::Null).ok().body["Type"], "User");
        s.with(&own, "POST", "Dimensions", json!({ "Name": "New" })).refused(400, "63");
        s.with(&own, "GET", "Dimensions('A')", Value::Null).ok();
    }
    assert_eq!(s.get(ADMIN, "ActiveUser").body["Type"], "Admin");
}

#[test]
fn an_administrator_deletes_itself_and_the_configured_one_still_administers() {
    let s = started();
    s.user("boss2", &["ADMIN"]);
    s.put("}ClientGroups", &[ADMIN, "ADMIN"], "");
    s.by("boss2", "DELETE", "Users('boss2')", Value::Null).ok();
    assert_eq!(s.sign_in("boss2", "pw").status, 401);
    assert_eq!(groups_of(&s, ADMIN), Vec::<String>::new());
    s.admin("POST", "Groups", json!({ "Name": "New" }));
    s.by("u1", "POST", "Groups", json!({ "Name": "Other" })).refused(400, "63");
}

// ----- the administrators of parts -----

#[test]
fn an_operations_administrator_manages_no_users_groups_or_backups() {
    let s = started();
    s.user("op", &["OperationsAdmin"]);
    let membership = json!({ "Cells": [{ "Tuple": ["op", "ADMIN"] }], "Value": "ADMIN" });
    let refused = [
        ("PATCH", "Users('u1')".to_string(), json!({ "Enabled": false })),
        ("POST", "Users".into(), json!({ "Name": "new", "Password": "pw" })),
        ("POST", "Groups".into(), json!({ "Name": "New" })),
        ("POST", act(&at_cube("}ClientGroups"), "Update"), membership),
        ("POST", "saltydb.Backup".into(), json!({})),
        ("POST", "saltydb.AccessReview".into(), json!({})),
    ];
    for (method, path, body) in refused {
        let r = s.by("op", method, &path, body);
        assert!(r.status >= 400, "{method} {path}: {} {}", r.status, r.text);
    }
    assert_eq!((enabled(&s, "u1"), groups_of(&s, "op")), (json!(true), vec!["OperationsAdmin".to_string()]));
    for path in ["AuditLogEntries", "Sessions", "Threads", "StaticConfiguration"] {
        s.get("op", path).ok();
    }
    // It ends sessions by their numbers: another user is not there for it.
    let theirs = s.session("u1", "pw");
    let alive = |cookie: &str| s.with(cookie, "GET", "ActiveUser", Value::Null).status == 200;
    assert_eq!(s.by("op", "POST", &act("Users('u1')", "Disconnect"), Value::Null).status, 404);
    assert!(alive(&theirs));
    let listed = s.get("op", "Sessions?$expand=User").ok().body.clone();
    for one in listed["value"].as_array().unwrap().iter().filter(|x| x["User"]["Name"] == "u1") {
        s.by("op", "POST", &act(&format!("Sessions({})", one["ID"]), "Close"), Value::Null).ok();
    }
    assert!(!alive(&theirs));
    s.user("both", &["OperationsAdmin", "SecurityAdmin"]);
    let theirs = s.session("u1", "pw");
    s.by("both", "POST", &act("Users('u1')", "Disconnect"), Value::Null).ok();
    assert!(!alive(&theirs));
}

/// Without `}CubeSecurity` a security administrator reads and writes the
/// cells of the model as anyone does; with it, it reads them masked.
#[test]
fn a_security_administrators_values_are_masked_where_there_is_cube_security() {
    let s = started();
    s.user("sa", &["SecurityAdmin"]);
    let at = [("A", "a"), ("M", "v")];
    assert_eq!(s.cell_of("sa", "C", &at), json!(10));
    s.write("sa", "C", &["a", "v"], 11).ok();
    assert_eq!(s.cell("a", "v"), json!(11));
    s.rights("}CubeSecurity", "G1", "C:WRITE");
    assert_eq!(s.cell_of("sa", "C", &at), Value::Null);
    s.write("sa", "C", &["a", "v"], 12).refused(400, "67");
    assert_eq!(s.cell("a", "v"), json!(11));
}

/// Without `}CubeSecurity`: the security cubes, and the attributes of
/// users and groups, to the administrators alone (read-only to a data
/// administrator); the other control cubes read by everybody.
#[test]
fn the_control_cubes_without_cube_security_are_read_but_those_of_security() {
    let s = started();
    s.user("da", &["DataAdmin"]);
    s.attribute("A", "Colour", "String");
    s.attribute("}Clients", "Desk", "String");
    let (colours, desks) = ("}ElementAttributes_A", "}ElementAttributes_}Clients");
    for (cube, at) in [("}ClientGroups", ["u1", "G1"]), ("}ClientProperties", ["u1", "STATUS"])] {
        assert_eq!((s.get("u1", &at_cube(cube)).status, s.get("da", &at_cube(cube)).status), (404, 200), "{cube}");
        assert!([400, 404].contains(&s.write("u1", cube, &at, "").status), "{cube}");
        s.write("da", cube, &at, "").refused(400, "285");
    }
    s.user("sa", &["SecurityAdmin"]);
    s.user("both", &["DataAdmin", "SecurityAdmin"]);
    s.put(desks, &["da", "Desk"], "hers");
    for who in ["da", "sa", "u1"] {
        s.write(who, desks, &["u1", "Desk"], "x").refused(400, "285");
    }
    s.write("both", desks, &["u1", "Desk"], "4").ok();
    // (Of the users, those each sees.)
    let shown = "SELECT {[}ElementAttributes_}Clients].[Desk]} ON 0, {[}Clients].[u1], [}Clients].[da]} ON 1 FROM [}ElementAttributes_}Clients]";
    assert_eq!((s.grid("u1", shown), s.grid("sa", shown)), (vec![json!("4")], vec![json!("4"), json!("hers")]));
    s.get("u1", &at_cube(colours)).ok();
    s.write("u1", colours, &["a", "Colour"], "x").refused(400, "285");
    s.write("da", colours, &["a", "Colour"], "x").ok();
}

#[test]
fn a_change_of_the_configuration_refused_in_part_changes_nothing() {
    let s = started();
    s.user("op", &["OperationsAdmin"]);
    s.user("da", &["DataAdmin"]);
    let at = "ActiveConfiguration/Server/BatchParallelReads";
    let before = s.get("op", at).ok().body["value"].as_u64().unwrap();
    let other = before % 4 + 1;
    let set = |who: &str, body: Value| s.by(who, "PATCH", "ActiveConfiguration", body);
    let readers = json!({ "BatchParallelReads": other });
    for body in [
        json!({ "Server": readers, "Zone": { "Security": { "Mode": "None" } } }),
        json!({ "Server": { "BatchParallelReads": other, "Port": 1 } }),
        json!({ "Database": { "Security": { "Mode": "None" } } }),
    ] {
        set("op", body).refused(400, "278");
    }
    for who in ["da", "u1"] {
        assert_eq!(set(who, json!({ "Server": readers })).status, 403);
    }
    assert_eq!(s.get("op", at).body["value"], before);
    set("op", json!({ "Server": readers })).ok();
    assert_eq!(s.get("op", at).body["value"], other);
}

#[test]
fn a_cube_is_moved_to_another_shard_by_an_administrator_alone() {
    let s = started();
    s.user("da", &["DataAdmin"]);
    let to = |who: &str| s.by(who, "POST", "Cubes('C')/saltydb.MoveToShard", json!({ "Shard": 0 }));
    for who in ["da", "u1"] {
        to(who).refused(400, "63");
    }
    to(ADMIN).ok();
}

#[test]
fn a_security_administrator_gives_no_membership_by_a_rule() {
    // One who changes the model too, or it sets no rules at all.
    let s = started();
    s.user("sa", &["SecurityAdmin", "DataAdmin"]);
    s.rights("}CubeSecurity", "G1", "C:NONE");
    let rule = |cube: &str, text: &str| s.by("sa", "PATCH", &at_cube(cube), json!({ "Rules": text }));
    rule("}ClientGroups", "['sa','ADMIN'] = S: 'ADMIN';").refused(400, "63");
    rule("}ClientProperties", "['Admin','IsDisabled'] = N: 1;").refused(400, "63");
    assert_eq!(s.get("sa", "ActiveUser").body["Type"], "SecurityAdmin");
    // Nor one that may come to give a group the memberships to write. The
    // rights of groups are its to give by their cells, and by the rules of
    // the elements' and the cells' rights.
    s.get("u1", "Cubes('C')").refused(404, "278");
    rule("}CubeSecurity", "['C','G1'] = S: 'READ';").refused(400, "63");
    s.write("sa", "}CubeSecurity", &["C", "G1"], "READ").ok();
    s.get("u1", "Cubes('C')").ok();
    s.elements("A", "G1", "");
    s.get("u1", &format!("{}/Elements('a')", hier("A"))).refused(404, "278");
    rule("}ElementSecurity_A", "['a','G1'] = S: 'READ';").ok();
    s.get("u1", &format!("{}/Elements('a')", hier("A"))).ok();
}

#[test]
fn a_membership_of_admin_is_read_only_to_a_security_administrator_who_writes_the_cube() {
    let s = started();
    s.user("sa", &["SecurityAdmin", "G1"]);
    s.rights("}CubeSecurity", "G1", "}ClientGroups:WRITE");
    for cube in ["}ClientGroups", "}client groups", "}CLIENTGROUPS"] {
        s.write("sa", cube, &["sa", "ADMIN"], "ADMIN").refused(400, "285");
    }
    let id = s.cellset(
        "sa",
        "SELECT {[}Groups].[}Groups].[ADMIN]} ON 0, {[}Clients].[}Clients].[sa]} ON 1 FROM [}ClientGroups]",
    );
    let patch = json!([{ "Ordinal": 0, "Value": "ADMIN" }]);
    s.by("sa", "PATCH", &format!("Cellsets('{id}')/Cells"), patch).refused(400, "149");
    assert_eq!(groups_of(&s, "sa"), ["G1", "SecurityAdmin"]);
    s.write("sa", "}ClientGroups", &["u1", "OperationsAdmin"], "OperationsAdmin").ok();
    assert_eq!(groups_of(&s, "u1"), ["G1", "OperationsAdmin"]);
}

#[test]
fn a_data_administrator_takes_no_capability_or_property_of_users_away() {
    // The elements hold the cells of the security cubes over them: one
    // deleted lifts what they deny.
    let s = started();
    s.user("da", &["DataAdmin"]);
    s.put("}Capabilities", &["UseSandbox", "EXECUTE", "G1"], "DENY");
    let element = |d: &str, e: &str| format!("{}/Elements('{e}')", hier(d));
    for (d, e) in [("}Features", "UseSandbox"), ("}Permissions", "EXECUTE"), ("}ClientProperties", "ReadOnlyUser")] {
        s.by("da", "DELETE", &element(d, e), Value::Null).refused(400, "63");
        s.by("da", "PATCH", &hier(d), json!({ "Elements": [] })).refused(400, "63");
        s.get(ADMIN, &element(d, e)).ok();
    }
    assert!(s.by("u1", "POST", "Sandboxes", json!({ "Name": "mine" })).status >= 400);
    s.by("da", "DELETE", &element("A", "b"), Value::Null).ok();
}

// ----- processes -----

/// [`started`], and a process `Do` whose code is `code`, which `G1` may
/// run, without security access.
fn with_process(code: &str) -> Server {
    let s = started();
    s.admin("POST", "Processes", json!({ "Name": "Do", "PrologProcedure": code, "HasSecurityAccess": false }));
    s.rights("}ProcessSecurity", "G1", "Do:READ");
    s
}

/// Whether a run of `Do` by a user did what it says.
fn done(s: &Server, who: &str) -> bool {
    let r = s.by(who, "POST", &act("Processes('Do')", "ExecuteWithReturn"), Value::Null);
    r.ok().body["ProcessExecuteStatusCode"] == "CompletedSuccessfully"
}

fn code(s: &Server, prolog: &str) {
    s.admin("PATCH", "Processes('Do')", json!({ "PrologProcedure": prolog }));
}

#[test]
fn a_process_without_security_access_lifts_no_capability() {
    let s = with_process("x = 1;");
    s.put("}Capabilities", &["UseSandbox", "EXECUTE", "G1"], "DENY");
    for step in
        ["DimensionElementDelete('}Features', 'UseSandbox');", "DimensionElementDelete('} permissions', 'EXECUTE');"]
    {
        code(&s, step);
        assert!(!done(&s, "u1"), "{step}");
        let r = s.by("u1", "POST", "Sandboxes", json!({ "Name": "mine" }));
        assert!(r.text.contains("CapabilityDenied"), "{step}: {} {}", r.status, r.text);
    }
    // Elements of the model's own it deletes.
    code(&s, "DimensionElementDelete('A', 'b');");
    assert!(done(&s, "u1"));
    assert_eq!(s.names(ADMIN, &format!("{}/Elements", hier("A"))), ["Tot", "a", "c"]);
}

#[test]
fn a_process_without_security_access_makes_no_read_only_user_write() {
    let s = with_process("DimensionElementDelete('}ClientProperties', 'ReadOnlyUser');");
    s.put("}ClientProperties", &["u1", "ReadOnlyUser"], 1);
    let write = || s.write("u1", "C", &["a", "v"], 1);
    assert!(!done(&s, "u1"));
    write().refused(400, "179");
    // With it, whoever may run it changes security.
    s.admin("PATCH", "Processes('Do')", json!({ "HasSecurityAccess": true }));
    assert!(done(&s, "u1"));
    write().ok();
}

#[test]
fn a_process_without_security_access_lifts_no_overlay() {
    let s = with_process("DimensionElementDelete('}SecurityOverlay', 'OverlayData');");
    s.run("SecurityOverlayCreateGlobalDefault('C', '1:1');\nSecurityOverlayGlobalLockCell(1, 'C', 'a', 'v');");
    let write = |a: &str| s.write("u1", "C", &[a, "v"], 1);
    write("a").refused(400, "149");
    assert!(!done(&s, "u1"));
    write("a").refused(400, "149");
    write("b").ok();
}

#[test]
fn a_process_without_security_access_changes_security_by_no_function() {
    let s = with_process("x = 1;");
    s.rights("}CubeSecurity", "G1", "C:NONE");
    s.elements("A", "G1", "a:READ");
    for step in [
        "AddClient('new');",
        "DimensionElementInsert('}Clients', '', 'new', 'N');",
        "DimensionElementInsertDirect('}Clients', '', 'new', 'N');",
        "DimensionElementDelete('}Groups', 'G1');",
        "AssignClientToGroup('u1', 'DataAdmin');",
        "CellPutS('ADMIN', '}client groups', 'u1', 'ADMIN');",
        "CellPutN(1, '}ClientProperties', 'Admin', 'IsDisabled');",
        "CellIncrementN(1, '}ClientProperties', 'Admin', 'IsDisabled');",
        "CubeClearData('}CubeSecurity');",
        "CubeDestroy('}CubeSecurity');",
        "CubeDestroy('}ElementSecurity_A');",
        "ElementSecurityPut('WRITE', 'A', 'b', 'G1');",
        "AssignClientPassword('Admin', 'taken');",
    ] {
        code(&s, step);
        assert!(!done(&s, "u1"), "{step}");
    }
    assert_eq!((groups_of(&s, "u1"), enabled(&s, ADMIN)), (vec!["G1".to_string()], json!(true)));
    assert_eq!(s.get(ADMIN, "Users('new')").status, 404);
    s.get("u1", "Cubes('C')").refused(404, "278");
    s.sign_in(ADMIN, "pw").ok();
    code(&s, "CellPutN(5, 'C', 'a', 'v');");
    assert!(done(&s, "u1"));
    assert_eq!(s.cell("a", "v"), 5);
}

#[test]
fn a_chore_has_the_security_access_of_who_runs_it() {
    let s = with_process("AssignClientToGroup('u1', 'DataAdmin');");
    s.admin(
        "POST",
        "Chores",
        json!({ "Name": "Nightly", "StartTime": "2031-01-01T00:00:00Z", "Frequency": "P1DT00H00M00S", "Active": false,
            "Tasks": [{ "Step": 0, "Process@odata.bind": "Processes('Do')", "Parameters": [] }] }),
    );
    s.rights("}ChoreSecurity", "G1", "Nightly:READ");
    let run = |who: &str| s.by(who, "POST", &act("Chores('Nightly')", "Execute"), Value::Null);
    assert_ne!(run("u1").status, 404, "it is u1's to run");
    assert_eq!(groups_of(&s, "u1"), ["G1"]);
    run(ADMIN).ok();
    assert_eq!(groups_of(&s, "u1"), ["DataAdmin", "G1"]);
}

#[test]
fn a_user_who_may_run_a_process_may_not_step_through_it() {
    let s = with_process("sKey = 'hush';");
    let debug = |who: &str| s.by(who, "POST", &act("Processes('Do')", "Debug"), json!({}));
    let r = debug("u1");
    assert!(r.status >= 400, "{}", r.text);
    let open = debug(ADMIN);
    let id = open.ok().body["ID"].as_str().unwrap().to_string();
    let at = format!("ProcessDebugContexts('{id}')");
    for (method, path) in [("GET", "ProcessDebugContexts".into()), ("GET", at.clone()), ("POST", act(&at, "Continue"))]
    {
        let r = s.by("u1", method, &path, Value::Null);
        assert!(r.status >= 400 || r.body["value"] == json!([]), "{path}: {} {}", r.status, r.text);
        r.silent_of("hush");
    }
    s.by(ADMIN, "POST", &act(&at, "Continue"), Value::Null).ok();
    assert!(done(&s, "u1"));
}

// ----- capabilities and accounts -----

#[test]
fn a_capability_one_group_grants_goes_with_the_group() {
    let s = started();
    s.group("G2");
    s.put("}Capabilities", &["Allow Spreading", "EXECUTE", "G1"], "DENY");
    s.put("}Capabilities", &["Allow Spreading", "EXECUTE", "G2"], "GRANT");
    let member = |v: &str| s.put("}ClientGroups", &["u1", "G2"], v);
    member("G2");
    let spread = |code: &str| s.write("u1", "C", &["Tot", "v"], code);
    spread("P140").ok();
    member("");
    spread("P280").refused(403, "63");
    assert_eq!(s.cell("a", "v"), 20);
    s.write("u1", "C", &["a", "v"], 21).ok();
}

#[test]
fn an_account_is_as_its_cell_is_when_a_process_adds_to_it() {
    let s = started();
    let add = |n: i32| s.run(&format!("CellIncrementN({n}, '}}ClientProperties', 'u1', 'IsDisabled');"));
    let cell = || s.cell_of(ADMIN, "}ClientProperties", &[("}Clients", "u1"), ("}ClientProperties", "IsDisabled")]);
    s.admin("PATCH", "Users('u1')", json!({ "Enabled": false }));
    assert_eq!(cell(), 1);
    // Nothing added: disabled as it was.
    add(0);
    assert_eq!((cell(), enabled(&s, "u1")), (json!(1), json!(false)));
    add(-1);
    assert_eq!(enabled(&s, "u1"), true);
    s.sign_in("u1", "pw").ok();
    let step = |n: i32| format!("CellIncrementN({n}, '}}ClientProperties', 'u1', 'IsDisabled');\n");
    s.run(&(step(1) + &step(-1)));
    assert_eq!((cell(), enabled(&s, "u1")), (Value::Null, json!(true)));
    add(1);
    assert_eq!((cell(), enabled(&s, "u1")), (json!(1), json!(false)));
    assert_eq!(s.sign_in("u1", "pw").status, 401);
}

#[test]
fn an_account_enabled_by_its_cell_is_in_use_from_then() {
    // (Judged by `MaxInactiveDays`, it was disabled again at its next
    // sign-in for the days before.)
    let s = started();
    let last = || {
        let r = s.by(ADMIN, "POST", "saltydb.AccessReview", json!({}));
        let all = r.ok().body["Users"].as_array().unwrap().clone();
        all.iter().find(|u| u["Name"] == "u1").unwrap()["LastActive"].as_str().unwrap().to_string()
    };
    let made = last();
    let set = |v: i32| s.put("}ClientProperties", &["u1", "IsDisabled"], v);
    std::thread::sleep(Duration::from_millis(1100));
    set(1);
    assert_eq!(last(), made, "disabled, it is not used");
    set(0);
    assert!(last() > made, "{} is not after {made}", last());
}
