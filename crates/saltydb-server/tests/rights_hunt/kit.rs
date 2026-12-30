//! The model the tests of this program share, and what they ask of it.

use saltydb_core::config::SyncMode;
use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::config::{Config, DatabaseConfig, SecurityMode};
use saltydb_server::testkit::http::{self, Answered};
use saltydb_server::Registry;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub const ADMIN: &str = "Admin";

pub struct Server {
    origin: String,
    /// The database a request goes to when it names none.
    main: String,
    pub registry: Arc<Registry>,
    config: Config,
    _dir: tempfile::TempDir,
    /// Session cookies by user (a password checked for each request took
    /// most of a test's time).
    cookies: Mutex<HashMap<String, String>>,
}

pub struct Answer {
    pub status: u16,
    pub text: String,
    pub body: Value,
    pub headers: Vec<(String, String)>,
}

impl Answer {
    pub fn code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }

    /// Refused with a status and a code of the documentation.
    #[track_caller]
    pub fn refused(&self, status: u16, code: &str) -> &Answer {
        assert_eq!((self.status, self.code()), (status, code), "{}", self.text);
        self
    }

    #[track_caller]
    pub fn ok(&self) -> &Answer {
        assert!(self.status < 300, "{} {}", self.status, self.text);
        self
    }

    /// An answer that names nothing the user may not see.
    #[track_caller]
    pub fn silent_of(&self, hidden: &str) -> &Answer {
        assert!(!self.text.contains(hidden), "the answer names {hidden}: {} {}", self.status, self.text);
        self
    }

    pub fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map_or("", |(_, v)| v)
    }
}

/// The session cookie an answer sets.
#[track_caller]
pub fn cookie_of(r: &Answer) -> String {
    let c = r.header("Set-Cookie").split(';').next().unwrap().to_string();
    assert!(!c.is_empty(), "no session was opened: {} {}", r.status, r.text);
    c
}

pub fn basic(user: &str, password: &str) -> String {
    use base64::Engine;
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}")))
}

/// `a` a number, `s:S` a text, `T:C` a total; edges `T>a T>b*-1`.
pub fn hierarchy(name: &str, elements: &str, edges: &str) -> Value {
    let elements: Vec<Value> = elements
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
            let (p, c) = e.split_once('>').unwrap();
            let (c, w) = c.split_once('*').unwrap_or((c, "1"));
            json!({ "ParentName": p, "ComponentName": c, "Weight": w.parse::<f64>().unwrap() })
        })
        .collect();
    json!({ "Name": name, "Elements": elements, "Edges": edges })
}

/// The address of a cube, its brace as an address has it.
pub fn at_cube(cube: &str) -> String {
    format!("Cubes('{}')", in_address(cube))
}

/// A name as the key of an address: its quotes doubled, its signs and its
/// letters outside ASCII by their codes.
pub fn in_address(name: &str) -> String {
    let coded = |b: u8| match b.is_ascii_alphanumeric() || b"_-'".contains(&b) {
        true => char::from(b).to_string(),
        false => format!("%{b:02X}"),
    };
    name.replace('\'', "''").bytes().map(coded).collect()
}

/// The address of a dimension's own hierarchy.
pub fn hier(dimension: &str) -> String {
    let d = in_address(dimension);
    format!("Dimensions('{d}')/Hierarchies('{d}')")
}

/// The address of an action of the service at `at` (at the root: "").
pub fn act(at: &str, action: &str) -> String {
    match at {
        "" => action.to_string(),
        at => format!("{at}/{SCHEMA_ALIAS}.{action}"),
    }
}

/// References to elements, one of each dimension.
pub fn bind(at: &[(&str, &str)]) -> Value {
    at.iter().map(|(d, e)| format!("Dimensions('{d}')/Hierarchies('{d}')/Elements('{e}')")).collect()
}

/// An annotation of a cell of cube `C`.
pub fn note(text: &str, at: &[(&str, &str)]) -> Value {
    let members: Vec<String> =
        at.iter().map(|(d, e)| format!("Dimensions('{d}')/Hierarchies('{d}')/Members('{e}')")).collect();
    json!({ "Text": text, "DimensionalContext@odata.bind": members, "ApplicationContext":
        [{ "Facet@odata.bind": "ApplicationContextFacets('}Cubes')", "Value": "C" }] })
}

impl Server {
    /// Databases whose users sign in with passwords, each as `tune` has it.
    pub fn start(names: &[&str], tune: impl Fn(&mut DatabaseConfig)) -> Server {
        Server::start_as(names, tune, |_| {})
    }

    /// [`Server::start`], the server itself as `whole` has it.
    pub fn start_as(names: &[&str], tune: impl Fn(&mut DatabaseConfig), whole: impl FnOnce(&mut Config)) -> Server {
        let dir = tempfile::tempdir().unwrap();
        let databases = names
            .iter()
            .map(|name| {
                let mut d = DatabaseConfig::in_dir(name, dir.path().join(name));
                d.storage.sync_mode = SyncMode::Never;
                d.security.mode = SecurityMode::Basic;
                d.security.admin_password = "pw".into();
                d.security.password_minimum_length = 0;
                tune(&mut d);
                d
            })
            .collect();
        let mut config = Config { databases, ..Config::default() };
        whole(&mut config);
        Server::of(dir, config)
    }

    fn of(dir: tempfile::TempDir, config: Config) -> Server {
        let served = saltydb_server::testkit::serve(&config);
        Server {
            origin: served.origin(),
            main: config.databases[0].name.clone(),
            registry: served.registry,
            config,
            _dir: dir,
            cookies: Default::default(),
        }
    }

    /// The same databases, stopped and opened again.
    pub fn restarted(self) -> Server {
        self.restarted_with(|_| {})
    }

    pub fn restarted_with(self, tune: impl Fn(&mut DatabaseConfig)) -> Server {
        self.registry.shutdown();
        let Server { registry, mut config, _dir, .. } = self;
        drop(registry);
        config.databases.iter_mut().for_each(tune);
        std::thread::sleep(std::time::Duration::from_millis(200));
        Server::of(_dir, config)
    }

    /// `ann` of the first database, `ann@b` of another.
    fn place<'a>(&'a self, who: &'a str) -> (&'a str, &'a str) {
        who.split_once('@').unwrap_or((who, &self.main))
    }

    /// A request with the headers given and nothing else to say who asks.
    pub fn plain(&self, db: &str, headers: &[(&str, &str)], method: &str, path: &str, body: &[u8]) -> Answer {
        let mut all = vec![];
        if !body.is_empty() && !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
            all.push(("Content-Type", "application/json"));
        }
        all.extend_from_slice(headers);
        let url = format!("{}/{db}/api/v1/{path}", self.origin);
        let r = http::send(method, &url, &all, (!body.is_empty()).then_some(body)).unwrap_or_else(|e| panic!("{e}"));
        let headers =
            r.headers_names().iter().map(|n| (n.clone(), r.header(n).unwrap_or_default().to_string())).collect();
        let status = r.code();
        let text = r.into_string().unwrap_or_default();
        Answer { status, body: serde_json::from_str(&text).unwrap_or(Value::Null), text, headers }
    }

    /// Signs a user in with a password: the answer to its first request.
    pub fn sign_in(&self, who: &str, password: &str) -> Answer {
        let (user, db) = self.place(who);
        self.plain(db, &[("Authorization", &basic(user, password))], "GET", "Configuration", b"")
    }

    /// A session of its own for a user: its cookie.
    #[track_caller]
    pub fn session(&self, who: &str, password: &str) -> String {
        cookie_of(self.sign_in(who, password).ok())
    }

    /// A request with a cookie alone, of the first database.
    pub fn with(&self, cookie: &str, method: &str, path: &str, body: Value) -> Answer {
        let body = if body.is_null() { String::new() } else { body.to_string() };
        self.plain(&self.main, &[("Cookie", cookie)], method, path, body.as_bytes())
    }

    /// A request of `caller`, by their password, acting as `user`.
    pub fn acting(&self, caller: &str, user: &str, method: &str, path: &str, body: Value) -> Answer {
        let body = if body.is_null() { String::new() } else { body.to_string() };
        let (caller, db) = self.place(caller);
        let headers = [("Authorization", &*basic(caller, "pw")), (saltydb_server::compat::IMPERSONATE_HEADER, user)];
        self.plain(db, &headers, method, path, body.as_bytes())
    }

    /// The requests of `by` for a user are in a new session from now on.
    pub fn sign_out(&self, who: &str) {
        self.cookies.lock().unwrap().remove(who);
    }

    /// Requests in one `$batch`, `group` those of one change set: each
    /// one's status and body.
    #[track_caller]
    pub fn batch(&self, cookie: &str, requests: &[(&str, &str, &str, Value)]) -> Vec<(u16, Value)> {
        let of = |(i, (group, method, url, body)): (usize, &(&str, &str, &str, Value))| {
            let mut r = json!({ "id": i.to_string(), "method": method, "url": url });
            if !group.is_empty() {
                r["atomicityGroup"] = json!(group);
            }
            if !body.is_null() {
                r["headers"] = json!({ "Content-Type": "application/json" });
                r["body"] = body.clone();
            }
            r
        };
        let all: Vec<Value> = requests.iter().enumerate().map(of).collect();
        let r = self.with(cookie, "POST", "$batch", json!({ "requests": all }));
        assert_eq!(r.status, 200, "{}", r.text);
        let one = |r: &Value| (r["status"].as_u64().unwrap() as u16, r["body"].clone());
        r.body["responses"].as_array().unwrap().iter().map(one).collect()
    }

    /// An answer kept for later, once it is there.
    pub fn later(&self, cookie: &str, id: &str) -> Answer {
        for _ in 0..400 {
            let r = self.with(cookie, "GET", id, Value::Null);
            if r.status != 202 {
                return r;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        panic!("no answer for {id}");
    }

    fn cookie(&self, who: &str) -> String {
        if let Some(c) = self.cookies.lock().unwrap().get(who) {
            return c.clone();
        }
        let r = self.sign_in(who, "pw");
        assert_eq!(r.status, 200, "{who} signs in: {}", r.text);
        let c = cookie_of(&r);
        self.cookies.lock().unwrap().insert(who.to_string(), c.clone());
        c
    }

    pub fn raw(&self, who: &str, headers: &[(&str, &str)], method: &str, path: &str, body: &[u8]) -> Answer {
        let cookie = self.cookie(who);
        let mut all = vec![("Cookie", cookie.as_str())];
        all.extend_from_slice(headers);
        self.plain(self.place(who).1, &all, method, path, body)
    }

    /// A request of a user, in a session of theirs.
    pub fn by(&self, who: &str, method: &str, path: &str, body: Value) -> Answer {
        let body = if body.is_null() { String::new() } else { body.to_string() };
        self.raw(who, &[], method, path, body.as_bytes())
    }

    pub fn get(&self, who: &str, path: &str) -> Answer {
        self.by(who, "GET", path, Value::Null)
    }

    /// The audit log's entries, oldest first: the user, the object and what
    /// was done.
    pub fn audited(&self, db: &str) -> Vec<(String, String, String)> {
        let entries = self.registry.get(db).unwrap().audit_log(|_| true);
        entries.into_iter().map(|e| (e.user, e.object_name, e.description)).collect()
    }

    /// The folder of a database.
    pub fn folder(&self, db: &str) -> std::path::PathBuf {
        self.registry.get(db).unwrap().config().storage.data_directory.clone()
    }

    /// The names of a collection as a user reads it.
    #[track_caller]
    pub fn names(&self, who: &str, path: &str) -> Vec<String> {
        let r = self.get(who, path);
        assert_eq!(r.status, 200, "{path}: {}", r.text);
        names(&r.body["value"])
    }

    // ----- the model, by an administrator (`ADMIN`, or `Admin@b`) -----

    #[track_caller]
    pub fn admin(&self, method: &str, path: &str, body: Value) -> Answer {
        let r = self.by(ADMIN, method, path, body);
        assert!(r.status < 300, "{method} {path}: {} {}", r.status, r.text);
        r
    }

    #[track_caller]
    fn made(&self, who: &str, path: &str, body: Value) {
        let r = self.by(who, "POST", path, body);
        assert!(r.status < 300, "{path}: {} {}", r.status, r.text);
    }

    #[track_caller]
    pub fn dim_at(&self, who: &str, name: &str, elements: &str, edges: &str) {
        self.made(who, "Dimensions", json!({ "Name": name, "Hierarchies": [hierarchy(name, elements, edges)] }));
    }

    #[track_caller]
    pub fn dim(&self, name: &str, elements: &str, edges: &str) {
        self.dim_at(ADMIN, name, elements, edges);
    }

    #[track_caller]
    pub fn cube_at(&self, who: &str, name: &str, dims: &[&str]) {
        let binds: Vec<String> = dims.iter().map(|d| format!("Dimensions('{d}')")).collect();
        self.made(who, "Cubes", json!({ "Name": name, "Dimensions@odata.bind": binds }));
    }

    #[track_caller]
    pub fn cube(&self, name: &str, dims: &[&str]) {
        self.cube_at(ADMIN, name, dims);
    }

    #[track_caller]
    pub fn user(&self, who: &str, groups: &[&str]) {
        let (user, db) = self.place(who);
        let binds: Vec<String> = groups.iter().map(|g| format!("Groups('{g}')")).collect();
        let body = json!({ "Name": user, "Password": "pw", "Groups@odata.bind": binds });
        self.made(&format!("{ADMIN}@{db}"), "Users", body);
    }

    #[track_caller]
    pub fn group(&self, name: &str) {
        self.group_at(ADMIN, name);
    }

    #[track_caller]
    pub fn group_at(&self, who: &str, name: &str) {
        self.made(who, "Groups", json!({ "Name": name }));
    }

    /// Writes one cell as a user, by its elements in the cube's order.
    pub fn write(&self, who: &str, cube: &str, at: &[&str], value: impl Into<Value>) -> Answer {
        let body = json!({ "Cells": [{ "Tuple": at }], "Value": value.into() });
        self.by(who, "POST", &act(&at_cube(cube), "Update"), body)
    }

    #[track_caller]
    pub fn put(&self, cube: &str, at: &[&str], value: impl Into<Value>) {
        self.put_at(ADMIN, cube, at, value);
    }

    #[track_caller]
    pub fn put_at(&self, who: &str, cube: &str, at: &[&str], value: impl Into<Value>) {
        let r = self.write(who, cube, at, value);
        assert_eq!(r.status, 204, "{cube} {at:?}: {}", r.text);
    }

    /// A group's rights on a dimension's elements, `a:READ b:WRITE`; those
    /// not named are `NONE` to it (the security cube is made at need).
    #[track_caller]
    pub fn elements(&self, dimension: &str, group: &str, rights: &str) {
        self.elements_at(ADMIN, dimension, group, rights);
    }

    #[track_caller]
    pub fn elements_at(&self, who: &str, dimension: &str, group: &str, rights: &str) {
        let cube = format!("}}ElementSecurity_{dimension}");
        if self.get(who, &at_cube(&cube)).status == 404 {
            self.cube_at(who, &cube, &[dimension, "}Groups"]);
        }
        for (element, level) in rights.split_whitespace().map(|r| r.rsplit_once(':').unwrap()) {
            self.put_at(who, &cube, &[element, group], level);
        }
    }

    /// Shows a group all the users, to write at each (without it an
    /// ordinary user sees themselves alone).
    #[track_caller]
    pub fn users_open_to(&self, group: &str) {
        self.elements("}Clients", group, "");
        self.rules("}ElementSecurity_}Clients", &format!("['{group}'] = S: 'WRITE';"));
    }

    /// A group's rights on objects, `C:READ`, in `}CubeSecurity`,
    /// `}DimensionSecurity`, `}ProcessSecurity` or `}ChoreSecurity`.
    #[track_caller]
    pub fn rights(&self, cube: &str, group: &str, rights: &str) {
        self.rights_at(ADMIN, cube, group, rights);
    }

    #[track_caller]
    pub fn rights_at(&self, who: &str, cube: &str, group: &str, rights: &str) {
        if self.get(who, &at_cube(cube)).status == 404 {
            let kind = cube.trim_end_matches("Security");
            let list = format!("{kind}{}", if kind.ends_with("Process") { "es" } else { "s" });
            self.cube_at(who, cube, &[&list, "}Groups"]);
        }
        for (object, level) in rights.split_whitespace().map(|r| r.rsplit_once(':').unwrap()) {
            self.put_at(who, cube, &[object, group], level);
        }
    }

    /// A group's right on cells of cube `C`, in `}CellSecurity_C`.
    #[track_caller]
    pub fn cells(&self, group: &str, cells: &[(&str, &str, &str)]) {
        let security = "}CellSecurity_C";
        if self.get(ADMIN, &at_cube(security)).status == 404 {
            self.cube(security, &["A", "M", "}Groups"]);
        }
        for (a, m, level) in cells {
            self.put(security, &[a, m, group], *level);
        }
    }

    #[track_caller]
    pub fn attribute(&self, dimension: &str, name: &str, kind: &str) {
        self.made(ADMIN, &format!("{}/ElementAttributes", hier(dimension)), json!({ "Name": name, "Type": kind }));
    }

    #[track_caller]
    pub fn rules(&self, cube: &str, text: &str) {
        self.admin("PATCH", &at_cube(cube), json!({ "Rules": text }));
    }

    /// Runs a process of one procedure as an administrator, to its end.
    #[track_caller]
    pub fn run(&self, prolog: &str) {
        let r = self.unsaved(ADMIN, prolog);
        assert_eq!(r.body["ProcessExecuteStatusCode"], "CompletedSuccessfully", "{prolog}: {}", r.text);
    }

    pub fn unsaved(&self, who: &str, prolog: &str) -> Answer {
        let body = json!({ "Process": { "Name": "t", "PrologProcedure": prolog } });
        self.by(who, "POST", "ExecuteProcessWithReturn", body)
    }

    // ----- what a user reads by queries -----

    pub fn mdx(&self, who: &str, expand: &str, query: &str) -> Answer {
        self.by(who, "POST", &format!("ExecuteMDX?{expand}"), json!({ "MDX": query }))
    }

    /// The values of a query's cells.
    #[track_caller]
    pub fn grid(&self, who: &str, query: &str) -> Vec<Value> {
        let r = self.mdx(who, "$expand=Cells($select=Value)", query);
        assert_eq!(r.status, 201, "{query}: {}", r.text);
        r.body["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect()
    }

    /// A query of cube `C` with one cell, that a formula gives.
    pub fn ask(&self, who: &str, formula: &str) -> Answer {
        let q = format!("WITH MEMBER [M].[M].[f] AS {formula} SELECT {{[M].[M].[f]}} ON 0 FROM [C]");
        self.mdx(who, "$expand=Cells($select=Value)", &q)
    }

    /// The value a formula gives on cube `C`.
    #[track_caller]
    pub fn formula(&self, who: &str, formula: &str) -> Value {
        let r = self.ask(who, formula);
        assert_eq!(r.status, 201, "{formula}: {}", r.text);
        r.body["Cells"][0]["Value"].clone()
    }

    pub fn set_of(&self, who: &str, set: &str) -> Answer {
        let path = "ExecuteMDXSetExpression?$expand=Tuples($expand=Members($select=Name))";
        self.by(who, "POST", path, json!({ "MDX": set }))
    }

    /// The names of a set's members (of one hierarchy).
    #[track_caller]
    pub fn set(&self, who: &str, set: &str) -> Vec<String> {
        let r = self.set_of(who, set);
        assert_eq!(r.status, 201, "{set}: {}", r.text);
        tuples(&r.body)
    }

    /// The names on the rows of cube `C` a set gives there, `v` in the
    /// column.
    #[track_caller]
    pub fn rows(&self, who: &str, set: &str) -> Vec<String> {
        let query = format!("SELECT {{[M].[M].[v]}} ON 0, {set} ON 1 FROM [C]");
        let r = self.mdx(who, "$expand=Axes($expand=Tuples($expand=Members($select=Name)))", &query);
        assert_eq!(r.status, 201, "{query}: {}", r.text);
        tuples(&r.body["Axes"][1])
    }

    /// A cell of cube `C` as it is stored.
    #[track_caller]
    pub fn cell(&self, a: &str, m: &str) -> Value {
        self.cell_of(ADMIN, "C", &[("A", a), ("M", m)])
    }

    /// A cell of a cube as a user reads it.
    #[track_caller]
    pub fn cell_of(&self, who: &str, cube: &str, at: &[(&str, &str)]) -> Value {
        let at: Vec<String> = at.iter().map(|(d, e)| format!("[{d}].[{d}].[{e}]")).collect();
        self.grid(who, &format!("SELECT {{{}}} ON 0 FROM [{cube}] WHERE ({})", at[0], at[1..].join(","))).remove(0)
    }

    /// A cellset of a user's query.
    #[track_caller]
    pub fn cellset(&self, who: &str, query: &str) -> String {
        let r = self.mdx(who, "$select=ID", query);
        assert_eq!(r.status, 201, "{query}: {}", r.text);
        r.body["ID"].as_str().unwrap().to_string()
    }

    /// One request inside a change set of a `$batch`: its own answer.
    pub fn in_change_set(&self, who: &str, method: &str, url: &str, body: Value) -> Answer {
        let batch = json!({ "requests": [{ "id": "1", "atomicityGroup": "g", "method": method, "url": url,
            "headers": { "Content-Type": "application/json" }, "body": body }] });
        let r = self.by(who, "POST", "$batch", batch);
        assert_eq!(r.status, 200, "{}", r.text);
        let one = &r.body["responses"][0];
        let body = one["body"].clone();
        Answer { status: one["status"].as_u64().unwrap() as u16, text: body.to_string(), body, headers: vec![] }
    }
}

pub fn names(list: &Value) -> Vec<String> {
    list.as_array()
        .map(|l| l.iter().map(|x| x["Name"].as_str().unwrap_or_default().to_string()).collect())
        .unwrap_or_default()
}

fn tuples(axis: &Value) -> Vec<String> {
    axis["Tuples"].as_array().unwrap().iter().map(|t| names(&t["Members"]).join("|")).collect()
}

pub fn started_with(tune: impl Fn(&mut DatabaseConfig)) -> Server {
    let s = Server::start(&["db"], tune);
    s.dim("A", "Tot:C a b c", "Tot>a Tot>b Tot>c");
    s.dim("M", "v w x s:S", "");
    s.cube("C", &["A", "M"]);
    s.group("G1");
    s.user("u1", &["G1"]);
    for (a, v) in [("a", 10), ("b", 20), ("c", 40)] {
        s.put("C", &[a, "v"], v);
    }
    s
}

/// Cube `C` of `A` (a total `Tot` of `a`, `b`, `c`) and `M` (`v`, `w`, `x`
/// and the text `s`), v at 10, 20 and 40; user `u1` in the group `G1`, no
/// right restricted yet. (Every user's password is `pw`.)
pub fn started() -> Server {
    started_with(|_| {})
}

/// [`started`], `c` hidden from `G1` and every other element to write.
pub fn c_hidden() -> Server {
    let s = started();
    s.elements("A", "G1", "Tot:WRITE a:WRITE b:WRITE c:NONE");
    s
}

/// [`started`], and a product dimension whose one leaf `u1` does not know
/// of: cube `D` of `P` (`All` of `north` and `Secretum`) and `M`, 5 at v in
/// both.
pub fn secretum() -> Server {
    let s = started();
    s.dim("P", "All:C north Secretum", "All>north All>Secretum");
    s.cube("D", &["P", "M"]);
    for p in ["north", "Secretum"] {
        s.put("D", &[p, "v"], 5);
    }
    s.elements("P", "G1", "All:WRITE north:WRITE Secretum:NONE");
    s
}
