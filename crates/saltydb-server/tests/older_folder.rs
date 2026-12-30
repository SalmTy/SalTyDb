//! The data folder of a single server of the last release opens with this
//! version, with its rights as they were written: what is refused of a change
//! now, and done otherwise, is asked where a change comes in, not as a log
//! that has it already is read. (A cluster's folders do not open: see
//! `cluster`.)
//!
//! `data/beta27` was made by the server of 0.9.0-beta.27, killed while it ran:
//! an image of the model, and in the log after it what is refused or done
//! otherwise since: the accounts' cube cleared; a cube deleted without the cell
//! security it had; a cell security over other dimensions than its cube's; a
//! dimension sorted while it was locked; a user deleted as an element; the
//! attributes of the users while `}CubeSecurity` was there; rights and
//! memberships, stored and by a rule; a private subset; a sandbox.

use saltydb_server::config::SecurityMode;
use saltydb_server::testkit::http::{self, Answered};
use saltydb_server::testkit::{serve_database, Served};
use serde_json::{json, Value};
use std::path::Path;

const ADMIN: (&str, &str) = ("admin", "admin-pw");

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let into = to.join(e.file_name());
        match e.file_type().unwrap().is_dir() {
            true => copy(&e.path(), &into),
            false => drop(std::fs::copy(e.path(), into).unwrap()),
        }
    }
}

fn call(s: &Served, (user, password): (&str, &str), method: &str, path: &str, body: Value) -> (u16, Value) {
    use base64::Engine;
    let auth = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
    let auth = format!("Basic {auth}");
    let headers = [("Content-Type", "application/json"), ("Authorization", auth.as_str())];
    let text = (!body.is_null()).then(|| body.to_string());
    let r = http::send(method, &format!("{}/{path}", s.api()), &headers, text.as_deref().map(str::as_bytes)).unwrap();
    let (status, text) = (r.code(), r.into_string().unwrap_or_default());
    (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

/// Pier as a user is shown it, a cell a row listed: `Tot 6, r1 1, r2 -`.
fn pier(s: &Served, user: &str, query: &str) -> String {
    let path =
        format!("ExecuteMDX?{query}$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Value)");
    let mdx = json!({ "MDX": "SELECT {[M].[M].[v]} ON 0, {[R].[R].Members} ON 1 FROM [Pier]" });
    let (status, v) = call(s, (user, if user == ADMIN.0 { ADMIN.1 } else { "pw" }), "POST", &path, mdx);
    assert_eq!(status, 201, "{user}: {v}");
    let rows = v["Axes"][1]["Tuples"].as_array().unwrap().iter().zip(v["Cells"].as_array().unwrap());
    let row = |(t, c): (&Value, &Value)| {
        let value = c["Value"].as_f64().map_or("-".to_string(), |n| n.to_string());
        format!("{} {value}", t["Members"][0]["Name"].as_str().unwrap())
    };
    rows.map(row).collect::<Vec<_>>().join(", ")
}

#[test]
fn a_folder_of_the_last_release_opens_with_its_rights() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("Quay");
    copy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/beta27"), &data);
    let before = saltydb_core::audit::verify(&data.join(saltydb_core::audit::FILE)).unwrap();
    // Opened from the log, after a checkpoint of this version, and again.
    for round in 0..3 {
        let s = serve_database("Quay", &data, |db| {
            db.security.mode = SecurityMode::Basic;
            db.security.admin_password = ADMIN.1.into();
            db.security.password_minimum_length = 0;
        });
        let post = |path: &str, body: Value| {
            let (status, v) = call(&s, ADMIN, "POST", path, body);
            assert!(status < 300, "{path}: {status} {v}");
            v
        };
        let put = |cube: &str, at: &[&str], value: Value| {
            let updates = json!({ "Updates": [{ "Tuple": at, "Value": value }] });
            post(&format!("Cubes('{cube}')/{}.UpdateCells", saltydb_server::compat::SCHEMA_ALIAS), updates);
        };
        let shown = |kim: &str, lee: &str, what: &str| {
            let of = [pier(&s, "kim", ""), pier(&s, "lee", ""), pier(&s, ADMIN.0, "")];
            let what = format!("opened {round}, {what}");
            let all = if what.ends_with("shut") { "Tot 9, r1 1, r2 2, r3 6" } else { "Tot 6, r1 1, r2 2, r3 3" };
            assert_eq!(of, [kim, lee, all], "{what}");
        };
        // r2 hidden from Crew by a stored right, r1 by a rule, r3 by the
        // element's; Kim is in Crew, Lee in Deck.
        let (kim, lee) = ("Tot 6, r1 1, r2 -", "Tot 6, r1 1, r2 2, r3 3");
        shown(kim, lee, "as it was");
        put("Pier", &["r3", "v"], json!(6));
        shown("Tot 9, r1 -, r2 -", "Tot 9, r1 1, r2 2, r3 6", "shut");
        put("Pier", &["r3", "v"], json!(3));
        put("}ClientGroups", &["kim", "Deck"], json!("Deck"));
        shown("Tot 6, r1 1, r2 -, r3 3", lee, "in Deck too");
        put("}ClientGroups", &["kim", "Deck"], json!(""));
        shown(kim, lee, "in Crew alone");
        assert!(pier(&s, "kim", "!sandbox=plan&").contains("r1 9"));
        for (user, status) in [("kim", 200), ("off", 401), ("old", 401)] {
            assert_eq!(call(&s, (user, "pw"), "GET", "Configuration", Value::Null).0, status, "{user}");
        }
        let own = "Dimensions('R')/Hierarchies('R')/PrivateSubsets";
        let (_, subsets) = call(&s, ("kim", "pw"), "GET", own, Value::Null);
        assert_eq!(subsets["value"].as_array().map(Vec::len), Some(1), "{subsets}");
        // The order it was given, though it was locked.
        let model = s.registry.get("Quay").unwrap().model();
        let locked = model.dimension("Lock").unwrap();
        let order: Vec<&str> = locked.default_hierarchy().unwrap().members().map(|e| locked.element_name(e)).collect();
        assert_eq!(order, ["a", "b"]);
        assert!(model.user("old").is_none() || model.dimension("}Clients").unwrap().lookup_default("old").is_none());
        let review = post("saltydb.AccessReview", json!({}));
        let problems = review["Problems"].as_array().unwrap();
        assert!(problems.len() == 1 && problems[0]["Cube"] == "}CellSecurity_Bad", "{review}");
        drop(model);
        if round == 1 {
            post("saltydb.PurgeDeleted", json!({}));
        }
        s.registry.shutdown();
        // Its audit log goes on from the entries of the release before.
        let checked = saltydb_core::audit::verify(&data.join(saltydb_core::audit::FILE));
        assert!(checked.as_ref().is_ok_and(|n| *n > before), "{checked:?}, {before} before");
    }
}
