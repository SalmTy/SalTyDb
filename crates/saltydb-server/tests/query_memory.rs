//! What one user's queries hold together is bounded (`UserQueriesMemoryMb`,
//! security audit M7) in a database with security; a database without
//! has no users to tell apart. A test binary of its own: the bound is the
//! process's.

use saltydb_core::config::SyncMode;
use saltydb_server::config::Config;
use saltydb_server::config::{DatabaseConfig, SecurityMode};
use saltydb_server::testkit::http::{self, Answered};
use serde_json::{json, Value};

const ADMIN: &str = "Basic YWRtaW46YWRtaW4tcHc="; // admin:admin-pw

fn call(base: &str, db: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let headers = [("Content-Type", "application/json"), ("Authorization", ADMIN)];
    let r =
        http::send(method, &format!("{base}/{db}/api/v1/{path}"), &headers, Some(body.to_string().as_bytes())).unwrap();
    (r.code(), serde_json::from_str(&r.into_string().unwrap_or_default()).unwrap_or(Value::Null))
}

/// A cube of 300 x 300 cells: a grid of all of them is estimated at about
/// 3.6 MB.
fn model(base: &str, db: &str) {
    for d in ["A", "B"] {
        let elements: Vec<Value> = (0..300).map(|i| json!({ "Name": format!("{d}{i}") })).collect();
        let body = json!({ "Name": d, "Hierarchies": [{ "Name": d, "Elements": elements }] });
        assert_eq!(call(base, db, "POST", "Dimensions", body).0, 201);
    }
    let cube = json!({ "Name": "C", "Dimensions@odata.bind": ["Dimensions('A')", "Dimensions('B')"] });
    assert_eq!(call(base, db, "POST", "Cubes", cube).0, 201);
}

/// (The gauge is the process's: one test at a time.)
static GAUGE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A value for a cell whose picklist is a dynamic subset is refused, not
/// written unchecked, while the queries running leave the subset's query no
/// memory. (The query was taken for one that fails for everybody: no list.)
#[test]
fn a_value_is_refused_while_its_picklists_query_gets_no_memory() {
    let _alone = GAUGE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    let mut d = DatabaseConfig::in_dir("open", dir.path());
    d.storage.sync_mode = SyncMode::Never;
    d.security.mode = SecurityMode::None;
    config.databases = vec![d];
    let base = saltydb_server::testkit::serve(&config).origin();
    model(&base, "open");
    let ask = |method: &str, path: &str, body: Value| call(&base, "open", method, path, body);
    let numbers = json!([{ "Name": "5" }, { "Name": "7" }]);
    let body = json!({ "Name": "P", "Hierarchies": [{ "Name": "P", "Elements": numbers }] });
    assert_eq!(ask("POST", "Dimensions", body).0, 201);
    let some = "FILTER([P].[P].Members, COUNT(CROSSJOIN({[A].[A].[A1], [A].[A].[A2]}, {[P].[P].CurrentMember})) > 1)";
    let subset = json!({ "Name": "Some", "Expression": some });
    assert_eq!(ask("POST", "Dimensions('P')/Hierarchies('P')/Subsets", subset).0, 201);
    let attribute = json!({ "Name": "Picklist", "Type": "String" });
    assert_eq!(ask("POST", "Dimensions('B')/Hierarchies('B')/ElementAttributes", attribute).0, 201);
    let put = |cube: &str, at: [&str; 2], value: Value| {
        let path = format!("Cubes('{cube}')/{}.Update", saltydb_server::compat::SCHEMA_ALIAS);
        let (status, v) = ask("POST", &path, json!({ "Cells": [{ "Tuple": at }], "Value": value }));
        (status, v["error"]["code"].as_str().unwrap_or_default().to_string())
    };
    assert_eq!(put("}ElementAttributes_B", ["B1", "Picklist"], json!("subset:P:Some")).0, 204);
    let (taken, refused) = ((204, String::new()), |status, code: &str| (status, code.to_string()));
    assert_eq!(put("C", ["A1", "B1"], json!(5)), taken);
    assert_eq!(put("C", ["A1", "B1"], json!(6)), refused(400, "243"));
    // As if the others held all there may be.
    let gauge = saltydb_core::mdx::query_memory();
    gauge.set_limits(0, 1);
    let meanwhile = [6, 7, 0].map(|v| put("C", ["A1", "B1"], json!(v)));
    let without = put("C", ["A1", "B2"], json!(6));
    gauge.set_limits(0, 0);
    assert_eq!(meanwhile, [refused(500, "88"), refused(500, "88"), taken.clone()]);
    assert_eq!(without, taken);
    assert_eq!(put("C", ["A1", "B1"], json!(6)), refused(400, "243"));
    assert_eq!(put("C", ["A1", "B1"], json!(7)), taken);
}

#[test]
fn a_users_queries_are_held_to_their_share_of_memory() {
    let _alone = GAUGE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.server.user_queries_memory_mb = 1;
    let db = |name: &str, mode: SecurityMode| {
        let mut d = DatabaseConfig::in_dir(name, dir.path().join(name));
        d.storage.sync_mode = SyncMode::Never;
        d.security.mode = mode;
        d.security.admin_password = "admin-pw".into();
        d
    };
    config.databases = vec![db("secured", SecurityMode::Basic), db("open", SecurityMode::None)];
    let base = saltydb_server::testkit::serve(&config).origin();
    let grid = json!({ "MDX": "SELECT {[A].[A].Members} ON 0, {[B].[B].Members} ON 1 FROM [C]" });
    for name in ["secured", "open"] {
        model(&base, name);
    }
    let (s, v) = call(&base, "secured", "POST", "ExecuteMDX", grid.clone());
    assert_eq!(s, 500, "{v}");
    assert_eq!(v["error"]["code"], "88", "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("one user's may hold 1 MB"), "{v}");
    // A smaller query of the same user is answered: what was refused is
    // not held.
    let row = json!({ "MDX": "SELECT {[A].[A].Members} ON 0, {[B].[B].[B0]} ON 1 FROM [C]" });
    assert_eq!(call(&base, "secured", "POST", "ExecuteMDX", row).0, 201);
    // Without security the bound does not apply.
    let (s, v) = call(&base, "open", "POST", "ExecuteMDX", grid);
    assert_eq!(s, 201, "{v}");
    assert_eq!(saltydb_core::mdx::query_memory().held(), 0, "every query gave back what it held");
}
