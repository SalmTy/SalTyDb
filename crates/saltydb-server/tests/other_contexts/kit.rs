//! A server of one or more databases, with or without security, its
//! requests by the administrator, by a user in a session of theirs, by a
//! user sending their password with each request, or by a token.

use saltydb_core::config::SyncMode;
use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::config::{Config, DatabaseConfig, SecurityMode};
use saltydb_server::testkit::http::{self, Answered};
use serde_json::{json, Value};

pub const ADMIN_PASSWORD: &str = "admin-pw";

pub struct Server {
    pub origin: String,
    pub registry: std::sync::Arc<saltydb_server::Registry>,
    secured: bool,
    agent: ureq::Agent,
    /// Session cookies by (database, user).
    cookies: std::sync::Mutex<std::collections::HashMap<(String, String), String>>,
    _dir: tempfile::TempDir,
}

pub fn basic(user: &str, password: &str) -> String {
    use base64::Engine;
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}")))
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

/// `}` escaped for a path.
pub fn esc(name: &str) -> String {
    name.replace('}', "%7D")
}

impl Server {
    /// Databases `names` (the first the default one, unless `default`
    /// names another), with Basic security or none.
    pub fn start(names: &[&str], secured: bool) -> Server {
        Server::start_with(names, secured, None)
    }

    pub fn start_with(names: &[&str], secured: bool, default: Option<&str>) -> Server {
        Server::start_trusting(names, secured, default, &[])
    }

    /// As `start_with`, where each `(target, caller)` of `trust` has the
    /// target database take the caller database's users for its own.
    pub fn start_trusting(names: &[&str], secured: bool, default: Option<&str>, trust: &[(&str, &str)]) -> Server {
        Server::start_on(names, secured, default, trust, saltydb_server::testkit::RequestThreads::Any)
    }

    /// As `start_trusting`, the requests on these threads.
    pub fn start_on(
        names: &[&str],
        secured: bool,
        default: Option<&str>,
        trust: &[(&str, &str)],
        threads: saltydb_server::testkit::RequestThreads,
    ) -> Server {
        let dir = tempfile::tempdir().unwrap();
        let databases = names
            .iter()
            .map(|name| {
                let mut d = DatabaseConfig::in_dir(name, dir.path().join(name));
                d.storage.sync_mode = SyncMode::Never;
                d.security.mode = if secured { SecurityMode::Basic } else { SecurityMode::None };
                d.security.admin_password = ADMIN_PASSWORD.into();
                d.security.password_minimum_length = 0;
                d.engine.audit_log = true;
                d.security.trust_users_of =
                    trust.iter().filter(|(t, _)| t == name).map(|(_, c)| c.to_string()).collect();
                d
            })
            .collect();
        let mut config = Config { databases, ..Config::default() };
        config.server.default_database = default.map(str::to_string);
        let served = saltydb_server::testkit::serve_on(&config, threads);
        Server {
            origin: served.origin(),
            registry: served.registry,
            secured,
            agent: http::agent(),
            cookies: Default::default(),
            _dir: dir,
        }
    }

    /// A request at `db` (`""`: the default service root) with these
    /// headers alone.
    pub fn raw(&self, db: &str, headers: &[(&str, &str)], method: &str, path: &str, body: &Value) -> (u16, Value) {
        let mut all = vec![("Content-Type", "application/json")];
        all.extend_from_slice(headers);
        let text = (!body.is_null()).then(|| body.to_string());
        let root = if db.is_empty() { String::new() } else { format!("/{db}") };
        let url = format!("{}{root}/api/v1/{path}", self.origin);
        let r = http::request(&self.agent, method, &url, &all, text.as_deref().map(str::as_bytes))
            .unwrap_or_else(|e| panic!("{e}"));
        let status = r.code();
        let text = r.into_string().unwrap_or_default();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    /// Signs `user` in at `db` (`""`: the default root): a new session's
    /// cookie.
    pub fn sign_in(&self, db: &str, user: &str, password: &str) -> String {
        let root = if db.is_empty() { String::new() } else { format!("/{db}") };
        let url = format!("{}{root}/api/v1/Configuration", self.origin);
        let r = http::request(&self.agent, "GET", &url, &[("Authorization", &basic(user, password))], None)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.code(), 200, "{user} signs in at {db}");
        r.header("Set-Cookie").expect("a session").split(';').next().unwrap().to_string()
    }

    /// `user`'s session at `db` (signed in once; password `pw`, the
    /// administrator's their own).
    pub fn cookie(&self, db: &str, user: &str) -> String {
        let key = (db.to_string(), user.to_lowercase());
        if let Some(c) = self.cookies.lock().unwrap().get(&key) {
            return c.clone();
        }
        let pw = if user.eq_ignore_ascii_case("admin") { ADMIN_PASSWORD } else { "pw" };
        let c = self.sign_in(db, user, pw);
        self.cookies.lock().unwrap().insert(key, c.clone());
        c
    }

    /// A request at `db` by the administrator (by no one where the
    /// databases have no security).
    pub fn call(&self, db: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
        if self.secured {
            self.by(db, "admin", method, path, body)
        } else {
            self.raw(db, &[], method, path, &body)
        }
    }

    /// A request at `db` by `user`, in their session.
    pub fn by(&self, db: &str, user: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
        let c = self.cookie(db, user);
        self.raw(db, &[("Cookie", &c)], method, path, &body)
    }

    #[track_caller]
    pub fn ok(&self, db: &str, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.call(db, method, path, body);
        assert!(s < 300, "{db} {method} {path}: {s} {v}");
        v
    }

    #[track_caller]
    pub fn ok_by(&self, db: &str, user: &str, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.by(db, user, method, path, body);
        assert!(s < 300, "{user} at {db} {method} {path}: {s} {v}");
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
        self.ok(db, "PATCH", &format!("Cubes('{}')", esc(cube)), json!({ "Rules": text }));
    }

    /// One cell; `at` names its elements in the cube's order.
    pub fn put(&self, db: &str, cube: &str, at: &[&str], value: Value) {
        self.ok(
            db,
            "POST",
            &format!("Cubes('{}')/{SCHEMA_ALIAS}.Update", esc(cube)),
            json!({ "Cells": [{ "Tuple": at }], "Value": value }),
        );
    }

    /// A string attribute of a dimension.
    pub fn attribute(&self, db: &str, dim: &str, name: &str) {
        self.ok(
            db,
            "POST",
            &format!("Dimensions('{dim}')/Hierarchies('{dim}')/ElementAttributes"),
            json!({ "Name": name, "Type": "String" }),
        );
    }

    /// A user of `group` at `db` without a password, in a session opened by a
    /// token (a password's check takes its time on purpose).
    #[allow(dead_code)]
    pub fn user_by_token(&self, db: &str, name: &str, group: &str) {
        self.ok(db, "POST", "Users", json!({ "Name": name, "Groups@odata.bind": [format!("Groups('{group}')")] }));
        let v = self.ok(db, "POST", &format!("Users('{name}')/saltydb.CreateApiToken"), json!({ "Name": "tests" }));
        let bearer = format!("Bearer {}", v["Token"].as_str().unwrap());
        let url = format!("{}/{db}/api/v1/ActiveUser", self.origin);
        let r = http::request(&self.agent, "GET", &url, &[("Authorization", &bearer)], None).unwrap();
        let cookie = r.header("Set-Cookie").expect("a session").split(';').next().unwrap().to_string();
        self.cookies.lock().unwrap().insert((db.to_string(), name.to_lowercase()), cookie);
    }

    /// A group and users of it at `db` (password `pw`).
    pub fn group(&self, db: &str, group: &str, users: &[&str]) {
        let (s, v) = self.call(db, "POST", "Groups", json!({ "Name": group }));
        assert!(s < 300 || s == 409, "{s} {v}");
        for u in users {
            self.user(db, u, &[group]);
        }
    }

    /// A user of `groups` at `db`, password `pw`.
    pub fn user(&self, db: &str, name: &str, groups: &[&str]) {
        let binds: Vec<String> = groups.iter().map(|g| format!("Groups('{g}')")).collect();
        self.ok(db, "POST", "Users", json!({ "Name": name, "Password": "pw", "Groups@odata.bind": binds }));
        self.cookies.lock().unwrap().remove(&(db.to_string(), name.to_lowercase()));
    }

    /// The security cube of `of` (`}CubeSecurity`, `}ElementSecurity_R`
    /// ...) made where it is not yet, and one level written.
    pub fn grant(&self, db: &str, cube: &str, dims: &[&str], at: &[&str], level: &str) {
        let (s, _) = self.call(db, "GET", &format!("Cubes('{}')?$select=Name", esc(cube)), Value::Null);
        if s == 404 {
            self.cube(db, cube, dims);
        }
        self.put(db, cube, at, json!(level));
    }

    /// The values of a query's cells, as `user` (`None`: the
    /// administrator) reads them at `db`, with a path suffix (`!sandbox=`
    /// ...).
    #[track_caller]
    pub fn values_as(&self, db: &str, user: Option<&str>, query: &str, mdx: &str) -> Vec<Value> {
        let path = format!("ExecuteMDX?{query}$expand=Cells($select=Value)");
        let body = json!({ "MDX": mdx });
        let (s, v) = match user {
            Some(u) => self.by(db, u, "POST", &path, body),
            None => self.call(db, "POST", &path, body),
        };
        assert_eq!(s, 201, "{user:?} at {db}: {mdx}: {v}");
        v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect()
    }

    #[track_caller]
    pub fn values(&self, db: &str, mdx: &str) -> Vec<Value> {
        self.values_as(db, None, "", mdx)
    }

    /// The member names of each tuple of one axis of a query, as `user`
    /// reads it.
    #[track_caller]
    pub fn rows_as(&self, db: &str, user: Option<&str>, mdx: &str, axis: usize) -> Vec<String> {
        let path = "ExecuteMDX?$expand=Axes($expand=Tuples($expand=Members($select=Name)))";
        let body = json!({ "MDX": mdx });
        let (s, v) = match user {
            Some(u) => self.by(db, u, "POST", path, body),
            None => self.call(db, "POST", path, body),
        };
        assert_eq!(s, 201, "{user:?} at {db}: {mdx}: {v}");
        tuple_names(&v["Axes"][axis])
    }
}

/// The names of the members of each tuple of an axis, joined by `*`.
pub fn tuple_names(axis: &Value) -> Vec<String> {
    axis["Tuples"]
        .as_array()
        .map(|ts| {
            ts.iter()
                .map(|t| {
                    t["Members"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|m| m["Name"].as_str().unwrap().to_string())
                        .collect::<Vec<_>>()
                        .join("*")
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The `Name` of each entity of a listing.
pub fn names(v: &Value) -> Vec<String> {
    v["value"].as_array().unwrap().iter().map(|e| e["Name"].as_str().unwrap().to_string()).collect()
}

/// The set of a subset of a hierarchy, by the subset function.
pub fn subset_set(dim: &str, name: &str) -> String {
    format!("{{{}([{dim}].[{dim}], \"{name}\")}}", saltydb_core::compat::SUBSET_TO_SET)
}

/// An MDX view body.
pub fn mdx_view(name: &str, mdx: &str) -> Value {
    json!({ "@odata.type": format!("#{}.MDXView", saltydb_server::compat::TYPE_NAMESPACE), "Name": name, "MDX": mdx })
}
