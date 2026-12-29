//! A server of several databases for the matrix tests: a target database
//! `b` whose cube `C` every other database queries, and callers with no
//! cube of that name, or one of the same name and other data, rules,
//! picklists or dimensions.

use saltydb_core::config::SyncMode;
use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::config::{Config, DatabaseConfig, SecurityMode};
use saltydb_server::testkit::http::{self, Answered};
use serde_json::{json, Value};

/// The callers, each with its own kind of cube `C` (or none).
pub const CALLERS: [&str; 6] = ["none", "same", "shuffled", "small", "more", "other"];

/// The query every caller runs against `[b].[C]` (and `b` itself against
/// `[C]`): the columns fastest, so ordinal `row * 3 + column`.
pub const QUERY: &str = "SELECT {[M].[M].[v], [M].[M].[w], [M].[M].[p]} ON 0, \
    {[R].[R].[Total], [R].[R].[r1], [R].[R].[r2], [R].[R].[r3]} ON 1 FROM ";

/// The cell properties the matrix compares.
pub const PROPS: &str = "Ordinal,Value,Updateable,RuleDerived,HasPicklist,PicklistValues,Consolidated";

pub struct Server {
    pub base: String,
    secured: bool,
    /// Session cookies by (database, user): a password checked for each
    /// request took most of a test's time.
    cookies: std::sync::Mutex<std::collections::HashMap<(String, String), String>>,
    _dir: tempfile::TempDir,
}

/// `T:C` a total, `s:S` text, `a` numeric; edges `T>a*weight`.
pub fn dimension(name: &str, elements: &str, edges: &str) -> Value {
    let els: Vec<Value> = elements
        .split_whitespace()
        .map(|e| match e.split_once(':') {
            Some((n, "S")) => json!({ "Name": n, "Type": "String" }),
            Some((n, _)) => json!({ "Name": n, "Type": "Consolidated" }),
            None => json!({ "Name": e, "Type": "Numeric" }),
        })
        .collect();
    let edges: Vec<Value> = edges
        .split_whitespace()
        .map(|e| {
            let (p, rest) = e.split_once('>').unwrap();
            let (c, w) = rest.split_once('*').unwrap_or((rest, "1"));
            json!({ "ParentName": p, "ComponentName": c, "Weight": w.parse::<f64>().unwrap() })
        })
        .collect();
    json!({ "Name": name, "Hierarchies": [{ "Name": name, "Elements": els, "Edges": edges }] })
}

impl Server {
    /// Databases without security (every caller is the system in `b`), or
    /// with Basic security where `b` takes every other database's users.
    pub fn start(names: &[&str], secured: bool) -> Server {
        Server::start_with(names, secured, |_| {})
    }

    pub fn start_with(names: &[&str], secured: bool, set: impl Fn(&mut DatabaseConfig)) -> Server {
        let dir = tempfile::tempdir().unwrap();
        let databases = names
            .iter()
            .map(|name| {
                let mut d = DatabaseConfig::in_dir(name, dir.path().join(name));
                d.storage.sync_mode = SyncMode::Never;
                d.security.mode = if secured { SecurityMode::Basic } else { SecurityMode::None };
                d.security.admin_password = "admin-pw".into();
                d.security.password_minimum_length = 0;
                if *name == "b" {
                    d.security.trust_users_of = names.iter().filter(|n| **n != "b").map(|n| n.to_string()).collect();
                }
                set(&mut d);
                d
            })
            .collect();
        let config = Config { databases, ..Config::default() };
        let base = saltydb_server::testkit::serve(&config).origin();
        Server { base, secured, cookies: Default::default(), _dir: dir }
    }

    pub fn call_with(&self, db: &str, auth: &[(&str, &str)], method: &str, path: &str, body: Value) -> (u16, Value) {
        let mut headers = vec![("Content-Type", "application/json")];
        headers.extend_from_slice(auth);
        let body = (!body.is_null()).then(|| body.to_string());
        let r = http::send(
            method,
            &format!("{}/{db}/api/v1/{path}", self.base),
            &headers,
            body.as_deref().map(str::as_bytes),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let status = r.code();
        let text = r.into_string().unwrap_or_default();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    /// A request at `db`: by the administrator where the databases have
    /// security.
    pub fn call(&self, db: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
        match self.secured {
            true => self.by(db, "admin", "admin-pw", method, path, body),
            false => self.call_with(db, &[], method, path, body),
        }
    }

    /// A request at `db` by `user`, in a session of theirs.
    pub fn by(&self, db: &str, user: &str, password: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
        let key = (db.to_string(), user.to_string());
        let known = self.cookies.lock().unwrap().get(&key).cloned();
        let cookie = match known {
            Some(c) => c,
            None => {
                use base64::Engine;
                let basic =
                    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}")));
                let r = http::send(
                    "GET",
                    &format!("{}/{db}/api/v1/Configuration", self.base),
                    &[("Authorization", &basic)],
                    None,
                )
                .unwrap_or_else(|e| panic!("{e}"));
                assert_eq!(r.code(), 200, "{user} at {db}");
                let c = r.header("Set-Cookie").expect("a session").split(';').next().unwrap().to_string();
                self.cookies.lock().unwrap().insert(key, c.clone());
                c
            }
        };
        self.call_with(db, &[("Cookie", &cookie)], method, path, body)
    }

    #[track_caller]
    pub fn ok(&self, db: &str, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.call(db, method, path, body);
        assert!(s < 300, "{db} {method} {path}: {s} {v}");
        v
    }

    pub fn dim(&self, db: &str, name: &str, elements: &str, edges: &str) {
        self.ok(db, "POST", "Dimensions", dimension(name, elements, edges));
    }

    pub fn cube(&self, db: &str, name: &str, dims: &[&str]) {
        let binds: Vec<String> = dims.iter().map(|d| format!("Dimensions('{d}')")).collect();
        self.ok(db, "POST", "Cubes", json!({ "Name": name, "Dimensions@odata.bind": binds }));
    }

    pub fn rules(&self, db: &str, cube: &str, text: &str) {
        self.ok(db, "PATCH", &format!("Cubes('{}')", cube.replace('}', "%7D")), json!({ "Rules": text }));
    }

    /// One cell; `at` names (dimension, element) in the cube's order.
    pub fn put(&self, db: &str, cube: &str, at: &[(&str, &str)], value: Value) {
        let tuple: Vec<String> =
            at.iter().map(|(d, e)| format!("Dimensions('{d}')/Hierarchies('{d}')/Elements('{e}')")).collect();
        self.ok(
            db,
            "POST",
            &format!("Cubes('{}')/{SCHEMA_ALIAS}.Update", cube.replace('}', "%7D")),
            json!({ "Cells": [{ "Tuple@odata.bind": tuple }], "Value": value }),
        );
    }

    /// A picklist on an element of a dimension (its `Picklist` attribute).
    pub fn picklist(&self, db: &str, dim: &str, element: &str, list: &str) {
        let (s, v) = self.call(
            db,
            "POST",
            &format!("Dimensions('{dim}')/Hierarchies('{dim}')/ElementAttributes"),
            json!({ "Name": "Picklist", "Type": "String" }),
        );
        assert!(s < 300 || s == 409 || s == 400, "{s} {v}");
        let attrs = format!("}}ElementAttributes_{dim}");
        self.put(db, &attrs, &[(dim, element), (&attrs, "Picklist")], json!(list));
    }

    /// The cells of a query, run at `db`, with the properties `props`.
    #[track_caller]
    pub fn cells(&self, db: &str, mdx: &str, props: &str) -> (String, Vec<Value>) {
        let v = self.ok(db, "POST", &format!("ExecuteMDX?$expand=Cells($select={props})"), json!({ "MDX": mdx }));
        (v["ID"].as_str().unwrap().to_string(), v["Cells"].as_array().unwrap().clone())
    }

    /// A new cellset of a query at `db`, its cells not shown.
    #[track_caller]
    pub fn cellset(&self, db: &str, mdx: &str) -> String {
        let v = self.ok(db, "POST", "ExecuteMDX?$select=ID", json!({ "MDX": mdx }));
        v["ID"].as_str().unwrap().to_string()
    }

    /// The values of one column of a query at `db`.
    #[track_caller]
    pub fn values(&self, db: &str, mdx: &str) -> Vec<Value> {
        self.cells(db, mdx, "Value").1.into_iter().map(|c| c["Value"].clone()).collect()
    }
}

/// `b`: `C` (R x M), R a total of r1..r3; v = 1, 2, 3; a rule on w
/// (`v * 10`); p a text element with a picklist (`static:Yes:No`).
/// The callers' own `C` (or none), each other than `b`'s:
/// - `none`: no `C`, no R, no M;
/// - `same`: R and M as `b`'s, other values (100, 200, 300), a rule on p
///   and a picklist on w;
/// - `shuffled`: R and M of the same names, their elements in another
///   order with more of them (other ids), other values;
/// - `small`: R of r1 alone, M of v alone (ids that `b`'s run past);
/// - `more`: `C` of three dimensions (R, M, X);
/// - `other`: `C` of two other dimensions (K, L), a rule on every cell.
///
/// Every caller has a cube `Host` (H x HM) of its own, to hang views on.
pub fn matrix(callers: &[&str]) -> Server {
    let mut names = vec!["b"];
    names.extend_from_slice(callers);
    let s = Server::start(&names, false);
    s.dim("b", "R", "Total:C r1 r2 r3", "Total>r1 Total>r2 Total>r3");
    s.dim("b", "M", "v w p:S", "");
    s.cube("b", "C", &["R", "M"]);
    s.rules("b", "C", "['w'] = N: ['v'] * 10;");
    s.picklist("b", "M", "p", "static:Yes:No");
    for (r, v) in [("r1", 1), ("r2", 2), ("r3", 3)] {
        s.put("b", "C", &[("R", r), ("M", "v")], json!(v));
    }
    for db in callers {
        s.dim(db, "H", "h1 h2", "");
        s.dim(db, "HM", "x", "");
        s.cube(db, "Host", &["H", "HM"]);
        match *db {
            "none" => {}
            "same" => {
                s.dim(db, "R", "Total:C r1 r2 r3", "Total>r1 Total>r2 Total>r3");
                s.dim(db, "M", "v w p", "");
                s.cube(db, "C", &["R", "M"]);
                s.rules(db, "C", "['p'] = N: 7;");
                s.picklist(db, "M", "w", "static:A:B");
                for (r, v) in [("r1", 100), ("r2", 200), ("r3", 300)] {
                    s.put(db, "C", &[("R", r), ("M", "v")], json!(v));
                }
            }
            "shuffled" => {
                s.dim(db, "R", "x0 x1 r3 r2 r1 Total:C", "Total>r3 Total>x0");
                s.dim(db, "M", "p w v", "");
                s.cube(db, "C", &["R", "M"]);
                s.rules(db, "C", "['v'] = N: 9;");
                s.picklist(db, "M", "v", "static:Q");
                s.put(db, "C", &[("R", "x0"), ("M", "p")], json!(41));
            }
            "small" => {
                s.dim(db, "R", "r1", "");
                s.dim(db, "M", "v", "");
                s.cube(db, "C", &["R", "M"]);
                s.rules(db, "C", "[] = N: 5;");
            }
            "more" => {
                s.dim(db, "R", "Total:C r1 r2 r3", "Total>r1 Total>r2 Total>r3");
                s.dim(db, "M", "v w p", "");
                s.dim(db, "X", "x1 x2", "");
                s.cube(db, "C", &["R", "M", "X"]);
                s.rules(db, "C", "['w'] = N: 3;");
                s.put(db, "C", &[("R", "r1"), ("M", "v"), ("X", "x2")], json!(8));
            }
            "other" => {
                s.dim(db, "K", "k1 k2 k3 k4 k5 k6 k7 k8", "");
                s.dim(db, "L", "l1", "");
                s.cube(db, "C", &["K", "L"]);
                s.rules(db, "C", "[] = N: 1;");
                s.picklist(db, "L", "l1", "static:Z");
            }
            other => panic!("no such caller {other}"),
        }
    }
    s
}

/// The caller's own `C` as it was made (`None`: no cube `C`): to see that
/// nothing written through a cellset of `b`'s cube lands in it.
pub fn own_cube(s: &Server, db: &str) -> Option<Value> {
    let (status, v) = s.call(db, "GET", "Cubes('C')?$select=Name&$expand=Dimensions($select=Name)", Value::Null);
    if status == 404 {
        return None;
    }
    assert_eq!(status, 200, "{db}: {v}");
    let dims: Vec<String> =
        v["Dimensions"].as_array().unwrap().iter().map(|d| d["Name"].as_str().unwrap().to_string()).collect();
    // All of its cells that hold something.
    let rows = format!("{{[{}].[{}].Members}}", dims[0], dims[0]);
    let cols = format!("{{[{}].[{}].Members}}", dims[1], dims[1]);
    let slicer = dims[2..].iter().map(|d| format!("[{d}].[{d}].Members")).collect::<Vec<_>>();
    let mdx = match slicer.as_slice() {
        [] => format!("SELECT NON EMPTY {cols} ON 0, NON EMPTY {rows} ON 1 FROM [C]"),
        [x] => format!("SELECT NON EMPTY {cols} ON 0, NON EMPTY {rows} * {{{x}}} ON 1 FROM [C]"),
        _ => unreachable!(),
    };
    let v = s.ok(db, "POST", "ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": mdx }));
    Some(json!({ "dims": dims, "cells": bare(&v["Cells"]) }))
}

/// A response without its annotations (`@odata.*`: ids and tags differ
/// from one cellset, and one database, to another).
pub fn bare(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter().filter(|(k, _)| !k.starts_with("@odata.")).map(|(k, v)| (k.clone(), bare(v))).collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(bare).collect()),
        v => v.clone(),
    }
}
