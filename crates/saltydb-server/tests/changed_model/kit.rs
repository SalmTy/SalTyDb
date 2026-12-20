//! A one-database server and the model the tests change under their
//! cellsets.

use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::testkit::http::{self, Answered};
use serde_json::{json, Value};

pub struct Server {
    pub base: String,
    agent: ureq::Agent,
    secured: bool,
    /// Session cookies by user: a password checked for each request took
    /// most of a test's time.
    cookies: std::sync::Mutex<std::collections::HashMap<String, String>>,
    _dir: tempfile::TempDir,
}

pub const ADMIN_PASSWORD: &str = "admin-pw";

pub fn basic(user: &str, password: &str) -> String {
    use base64::Engine;
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}")))
}

impl Server {
    /// A database without security (every request is the system's).
    pub fn open() -> Server {
        Server::with(false)
    }

    /// A database whose users sign in; the requests of `call` are the
    /// administrator's.
    pub fn secured() -> Server {
        Server::with(true)
    }

    fn with(secured: bool) -> Server {
        let dir = tempfile::tempdir().unwrap();
        let served = saltydb_server::testkit::serve_database("db", dir.path(), |c| {
            c.security.admin_password = ADMIN_PASSWORD.into();
            c.security.password_minimum_length = 0;
            if secured {
                c.security.mode = saltydb_server::config::SecurityMode::Basic;
            }
        });
        Server { base: served.api(), agent: http::agent(), secured, cookies: Default::default(), _dir: dir }
    }

    /// A session cookie of `user` (signed in once).
    fn cookie(&self, user: &str, password: &str) -> String {
        if let Some(c) = self.cookies.lock().unwrap().get(user) {
            return c.clone();
        }
        let auth = basic(user, password);
        let url = format!("{}/Configuration", self.base);
        let r = http::request(&self.agent, "GET", &url, &[("Authorization", &auth)], None)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.code(), 200, "{user} signs in");
        let c = r.header("Set-Cookie").expect("a session").split(';').next().unwrap().to_string();
        self.cookies.lock().unwrap().insert(user.to_string(), c.clone());
        c
    }

    /// A request with these headers (the administrator's sign-in added
    /// where none is given and the database has security).
    pub fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &Value) -> (u16, Value) {
        let mut all = vec![("Content-Type", "application/json")];
        let admin;
        if self.secured && !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("authorization") || k == &"Cookie") {
            admin = self.cookie("Admin", ADMIN_PASSWORD);
            all.push(("Cookie", admin.as_str()));
        }
        all.extend_from_slice(headers);
        let text = (!body.is_null()).then(|| body.to_string());
        let url = format!("{}/{path}", self.base);
        let r = http::request(&self.agent, method, &url, &all, text.as_deref().map(str::as_bytes))
            .unwrap_or_else(|e| panic!("{e}"));
        let status = r.code();
        let text = r.into_string().unwrap_or_default();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    pub fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        self.send(method, path, &[], &body)
    }

    /// A request by `user` (password `pw`).
    pub fn by(&self, user: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
        let cookie = self.cookie(user, "pw");
        self.send(method, path, &[("Cookie", &cookie)], &body)
    }

    #[track_caller]
    pub fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.call(method, path, body);
        assert!(s < 300, "{method} {path}: {s} {v}");
        v
    }

    #[track_caller]
    pub fn get(&self, path: &str) -> Value {
        self.ok("GET", path, Value::Null)
    }

    pub fn dim(&self, name: &str, elements: &str, edges: &str) {
        self.ok("POST", "Dimensions", dimension(name, elements, edges));
    }

    pub fn cube(&self, name: &str, dims: &[&str]) {
        let binds: Vec<String> = dims.iter().map(|d| format!("Dimensions('{d}')")).collect();
        self.ok("POST", "Cubes", json!({ "Name": name, "Dimensions@odata.bind": binds }));
    }

    pub fn rules(&self, cube: &str, text: &str) {
        self.ok("PATCH", &format!("Cubes('{}')", esc(cube)), json!({ "Rules": text }));
    }

    /// One cell; `at` names its elements in the cube's order.
    pub fn put(&self, cube: &str, at: &[&str], value: Value) {
        self.ok(
            "POST",
            &format!("Cubes('{}')/{SCHEMA_ALIAS}.Update", esc(cube)),
            json!({ "Cells": [{ "Tuple": at }], "Value": value }),
        );
    }

    /// A picklist on an element of a dimension (its `Picklist` attribute).
    pub fn picklist(&self, dim: &str, element: &str, list: &str) {
        let (s, v) = self.call(
            "POST",
            &format!("Dimensions('{dim}')/Hierarchies('{dim}')/ElementAttributes"),
            json!({ "Name": "Picklist", "Type": "String" }),
        );
        assert!(s < 300 || s == 409 || s == 400, "{s} {v}");
        let attrs = format!("}}ElementAttributes_{dim}");
        // (The element's own list, where it has one, holds its attribute's
        // cell too: emptied first.)
        self.put(&attrs, &[element, "Picklist"], json!(""));
        self.put(&attrs, &[element, "Picklist"], json!(list));
    }

    pub fn delete(&self, path: &str) {
        self.ok("DELETE", path, Value::Null);
    }

    /// A new cellset of `mdx`, its cells not shown (what a reader needs of
    /// them is worked out by the first reader).
    #[track_caller]
    pub fn cellset(&self, mdx: &str) -> String {
        let v = self.ok("POST", "ExecuteMDX?$select=ID", json!({ "MDX": mdx }));
        v["ID"].as_str().unwrap().to_string()
    }

    /// A new cellset of `mdx` and its cells with `props`.
    #[track_caller]
    pub fn query(&self, mdx: &str, props: &str) -> (String, Vec<Value>) {
        let v = self.ok("POST", &format!("ExecuteMDX?$expand=Cells($select={props})"), json!({ "MDX": mdx }));
        (v["ID"].as_str().unwrap().to_string(), v["Cells"].as_array().unwrap().clone())
    }

    /// The cells of a stored cellset with `props`, by `GET .../Cells`.
    #[track_caller]
    pub fn cells(&self, id: &str, props: &str) -> Vec<Value> {
        let v = self.get(&format!("Cellsets('{id}')/Cells?$select={props}"));
        v["value"].as_array().unwrap().clone()
    }
}

/// The set of a subset of R by the subset function (its name as the
/// engine knows it).
pub fn subset_of_r(name: &str) -> String {
    format!("{{{}([R].[R], \"{name}\")}}", saltydb_core::compat::SUBSET_TO_SET)
}

/// `}` escaped for a path.
pub fn esc(name: &str) -> String {
    name.replace('}', "%7D")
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

/// The query of every cellset test: rows Tot, r1..r5; columns v, w, p (the
/// columns fastest: ordinal `row * 3 + column`; 18 cells, so a page of one
/// is under a sixteenth of them).
pub const QUERY: &str = "SELECT {[M].[M].[v], [M].[M].[w], [M].[M].[p]} ON 0, \
    {[R].[R].[Tot], [R].[R].[r1], [R].[R].[r2], [R].[R].[r3], [R].[R].[r4], [R].[R].[r5]} ON 1 FROM [C]";

/// The cell properties the tests compare.
pub const PROPS: &str = "Ordinal,Value,Updateable,RuleDerived,HasPicklist,PicklistValues,Consolidated";

/// Cube `C` of R (Tot = r1 + .. + r5) and M (v, w, p text): v of r_k is
/// k; a rule on w (`v * 10`); p has a picklist (`static:Yes:No`).
pub fn model(s: &Server) {
    s.dim("R", "Tot:C r1 r2 r3 r4 r5", "Tot>r1 Tot>r2 Tot>r3 Tot>r4 Tot>r5");
    s.dim("M", "v w p:S", "");
    s.cube("C", &["R", "M"]);
    s.rules("C", "['w'] = N: ['v'] * 10;");
    s.picklist("M", "p", "static:Yes:No");
    for k in 1..=5 {
        s.put("C", &[&format!("r{k}"), "v"], json!(k));
    }
}

/// Updateable: a writable leaf, one with a picklist, a rule's cell, a
/// consolidation (writable, spreading).
pub const PLAIN: u64 = 0x102;
pub const LIST: u64 = 0x10A;
pub const RULE: u64 = 0x1000_0104;

/// One property of every cell.
pub fn column(cells: &[Value], prop: &str) -> Vec<Value> {
    cells.iter().map(|c| c[prop].clone()).collect()
}

/// A response without its annotations (`@odata.*`).
pub fn bare(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter().filter(|(k, _)| !k.starts_with("@odata.")).map(|(k, v)| (k.clone(), bare(v))).collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(bare).collect()),
        v => v.clone(),
    }
}

impl Server {
    /// A user of `groups`, password `pw`.
    pub fn user(&self, name: &str, groups: &[&str]) {
        let binds: Vec<String> = groups.iter().map(|g| format!("Groups('{g}')")).collect();
        self.ok("POST", "Users", json!({ "Name": name, "Password": "pw", "Groups@odata.bind": binds }));
        // (A user of that name made before is another: signed in anew.)
        self.cookies.lock().unwrap().remove(name);
    }
}
