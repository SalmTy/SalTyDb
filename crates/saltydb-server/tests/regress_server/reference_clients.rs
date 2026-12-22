//! `Server.ReferenceClients`: what clients written for the reference server
//! read at connect (its form of a version, its name of the session cookie),
//! and that a server not told so answers with its own.

use saltydb_server::auth::SESSION_COOKIE;
use saltydb_server::compat::{API_LEVEL, REFERENCE_SESSION_COOKIE};
use saltydb_server::config::{Config, SecurityMode};

use crate::*;

/// A server whose users sign in, with the setting as given.
fn server(reference_clients: bool) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let mut db = database(dir.path(), "db");
    db.security.mode = SecurityMode::Basic;
    db.security.admin_password = ADMIN_PASSWORD.into();
    let mut config = Config { databases: vec![db], ..Config::default() };
    config.server.reference_clients = reference_clients;
    serve_config(dir, &config)
}

/// The name and the value of the session cookie an answer sets.
fn session(a: &Answer) -> (String, String) {
    let cookie = a.header("Set-Cookie").expect("a session").split(';').next().unwrap();
    let (name, value) = cookie.split_once('=').unwrap();
    (name.to_string(), value.to_string())
}

/// Whether a request carrying only this cookie is its user's.
fn signed_in(s: &Server, name: &str, value: &str) -> u16 {
    s.send("GET", "ActiveUser?$select=Name", &[("Cookie", &format!("{name}={value}"))], &Value::Null).status
}

/// Off unless set: the version is the server's own under both names, the
/// cookie has the server's name, and a session sent back under the
/// reference server's name is no session.
#[test]
fn a_server_not_told_so_answers_with_its_own_version_and_cookie() {
    assert!(!Config::default().server.reference_clients);
    let s = server(false);
    let own = env!("CARGO_PKG_VERSION");
    let a = admin(&s, "GET", "Configuration", Value::Null);
    assert_eq!((&a.body["ProductVersion"], &a.body["SalTyDBVersion"]), (&json!(own), &json!(own)), "{}", a.text);
    assert_eq!(admin(&s, "GET", "Configuration/ProductVersion/$value", Value::Null).text, own);
    assert_eq!(admin(&s, "GET", "Server", Value::Null).body["ProductVersion"], json!(own));
    let (name, value) = session(&a);
    assert_eq!(name, "SalTyDBSessionToken");
    assert_eq!(name, SESSION_COOKIE);
    assert_eq!(signed_in(&s, &name, &value), 200);
    assert_eq!(signed_in(&s, REFERENCE_SESSION_COOKIE, &value), 401);
    let a = admin(&s, "GET", "ActiveConfiguration/Server/ReferenceClients", Value::Null);
    assert_eq!(a.body["value"], json!(false), "{}", a.text);
}

/// Set: `ProductVersion` is the level of the reference server's REST API in
/// its form (wherever a client reads it), the server's own version stays
/// readable beside it, and the session is set, and read, under the reference
/// server's cookie name alone.
#[test]
fn a_server_told_so_answers_with_the_reference_version_and_cookie() {
    let s = server(true);
    let own = env!("CARGO_PKG_VERSION");
    assert_ne!(API_LEVEL, own);
    let a = admin(&s, "GET", "Configuration", Value::Null);
    assert_eq!((&a.body["ProductVersion"], &a.body["SalTyDBVersion"]), (&json!(API_LEVEL), &json!(own)), "{}", a.text);
    assert_eq!(admin(&s, "GET", "Configuration/ProductVersion/$value", Value::Null).text, API_LEVEL);
    assert_eq!(admin(&s, "GET", "Configuration/ProductVersion", Value::Null).body["value"], json!(API_LEVEL));
    assert_eq!(admin(&s, "GET", "Configuration/SalTyDBVersion/$value", Value::Null).text, own);
    let server = admin(&s, "GET", "Server", Value::Null);
    assert_eq!((&server.body["ProductVersion"], &server.body["SalTyDBVersion"]), (&json!(API_LEVEL), &json!(own)));
    let (name, value) = session(&a);
    assert_eq!(name, REFERENCE_SESSION_COOKIE);
    assert_eq!(signed_in(&s, &name, &value), 200);
    assert_eq!(signed_in(&s, SESSION_COOKIE, &value), 401);
    // The session is one: it is the one the cookie's request is in, and closing it ends it.
    let cookie = format!("{name}={value}");
    let active = s.send("GET", "ActiveSession", &[("Cookie", &cookie)], &Value::Null);
    assert_eq!(active.status, 200, "{}", active.text);
    assert!(active.header("Set-Cookie").is_none(), "a session in use is not opened again");
    let path = format!("ActiveSession/{}.Close", saltydb_server::compat::SCHEMA_ALIAS);
    assert!(s.send("POST", &path, &[("Cookie", &cookie)], &json!({})).status < 300);
    assert_eq!(signed_in(&s, &name, &value), 401);
    // The setting shows where the settings show.
    for resource in ["StaticConfiguration", "ActiveConfiguration"] {
        let a = admin(&s, "GET", &format!("{resource}/Server/ReferenceClients"), Value::Null);
        assert_eq!(a.body["value"], json!(true), "{resource}: {}", a.text);
    }
    // It is the file's: not changed while the server runs.
    let a = s.by("Admin", "PATCH", "ActiveConfiguration", json!({ "Server": { "ReferenceClients": false } }));
    assert_eq!(a.status, 400, "{}", a.text);
    assert_eq!(admin(&s, "GET", "Configuration/ProductVersion/$value", Value::Null).text, API_LEVEL);
}
