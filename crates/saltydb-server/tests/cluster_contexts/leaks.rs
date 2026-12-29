//! Requests that share the threads of two nodes, and those by which the nodes
//! ask each other: each has its own user, rights, sandbox and transaction on
//! both, whoever's was there before it.

use super::*;

const USERS: [&str; 5] = ["admin", "a1", "b1", "o1", "a2"];
const DBS: [&str; 2] = [E, W];
const CUBES: [&str; 2] = ["C0", "C1"];

struct People {
    cl: Cluster,
    /// By node, database and user.
    cookies: std::collections::HashMap<(usize, &'static str, &'static str), String>,
    agent: ureq::Agent,
}

/// The elements of R a user sees, by number: a1's group r1 and r2 in `east`
/// and b1's r2 and r3, in `west` the other way round; o1's, of its own, r1
/// and r3. (a2 is of a1's group.)
fn seen(db: &str, user: &str) -> &'static [i64] {
    match (user, db) {
        ("admin", _) => &[1, 2, 3],
        ("o1", _) => &[1, 3],
        ("a1" | "a2", E) | ("b1", W) => &[1, 2],
        _ => &[2, 3],
    }
}

/// v of an element, as the user reads it in their sandbox or outside it.
fn value(db: &str, cube: &str, k: i64, user: &str, sandbox: bool) -> i64 {
    match user {
        "a1" | "b1" if sandbox && seen(db, user)[0] == k => {
            if user == "a1" {
                5000
            } else {
                6000
            }
        }
        _ => k * if db == E { 1 } else { 100 } + if cube == "C1" { 10 } else { 0 },
    }
}

/// `model_of`, its requests on so few threads that they share them, with
/// users. The `u` of either cube is twice the `v` of the other, which the
/// other node leads. In sandbox `Plan` of a1 and b1 the first element each
/// sees has another v, in both cubes. A rule hides u of either cube from all but
/// administrators where the v of the other, in the sandbox asked through, is
/// between these: as a1's sandbox has it, and not as b1's.
const SHUT: [i64; 2] = [250, 5500];

fn people(threads: usize) -> People {
    let cl = model_on(Cluster::on(2, true, threads));
    let mut people = People { cookies: Default::default(), agent: http::agent(), cl };
    for db in DBS {
        let a = people.cl.n(0);
        a.ok(db, "POST", "Dimensions('M')/Hierarchies('M')/Elements", json!({ "Name": "u", "Type": "Numeric" }));
        for (cube, other) in [("C0", "C1"), ("C1", "C0")] {
            let rules = format!("['u'] = N: DB('{other}', !R, 'v') * 2;");
            a.ok(db, "PATCH", &format!("Cubes('{cube}')"), json!({ "Rules": rules }));
        }
        let secure = |name: &str, dims: &[&str]| {
            let (st, _) = a.call(db, "GET", &format!("Cubes('{}')", name.replace('}', "%7D")), Value::Null);
            if st == 404 {
                let binds: Vec<String> = dims.iter().map(|d| format!("Dimensions('{d}')")).collect();
                a.ok(db, "POST", "Cubes", json!({ "Name": name, "Dimensions@odata.bind": binds }));
            }
        };
        let give = |cube: &str, at: &[&str], level: &str| {
            let path = format!("Cubes('{}')/{SCHEMA_ALIAS}.Update", cube.replace('}', "%7D"));
            a.ok(db, "POST", &path, json!({ "Cells": [{ "Tuple": at }], "Value": level }));
        };
        let groups: Vec<String> =
            USERS[1..].iter().map(|u| format!("own_{}", if *u == "a2" { "a1" } else { u })).collect();
        for group in &groups[..3] {
            a.ok(db, "POST", "Groups", json!({ "Name": group }));
        }
        secure("}CubeSecurity", &["}Cubes", "}Groups"]);
        secure("}ElementSecurity_R", &["R", "}Groups"]);
        for (cube, other) in [("C0", "C1"), ("C1", "C0")] {
            let name = format!("}}CellSecurity_{cube}");
            secure(&name, &["R", "M", "}Groups"]);
            let rule = format!(
                "['u'] = S: IF(DB('{other}', !R, 'v') > {} & DB('{other}', !R, 'v') < {}, 'NONE', 'READ');",
                SHUT[0], SHUT[1]
            );
            a.ok(db, "PATCH", &format!("Cubes('{}')", name.replace('}', "%7D")), json!({ "Rules": rule }));
        }
        for (user, group) in USERS[1..].iter().zip(&groups) {
            for cube in CUBES {
                give("}CubeSecurity", &[cube, group], "WRITE");
            }
            for k in 1..=3 {
                let level = if seen(db, user).contains(&k) { "WRITE" } else { "NONE" };
                give("}ElementSecurity_R", &[&format!("r{k}"), group], level);
            }
            give("}ElementSecurity_R", &["Tot", group], "NONE");
            let binds = json!([format!("Groups('{group}')")]);
            a.ok(db, "POST", "Users", json!({ "Name": user, "Groups@odata.bind": binds }));
        }
    }
    people.cl.settle();
    let sign_in = |node: usize, db: &str, auth: &str| {
        let url = format!("{}/{db}/api/v1/ActiveUser", people.cl.n(node).origin);
        let r = http::request(&people.agent, "GET", &url, &[("Authorization", auth)], None).unwrap();
        r.header("Set-Cookie").expect("a session").split(';').next().unwrap().to_string()
    };
    let mut cookies = std::collections::HashMap::new();
    for db in DBS {
        for user in USERS {
            let auth = match user {
                "admin" => basic("admin", ADMIN_PASSWORD),
                _ => {
                    // (A token: a password's check takes its time on purpose.)
                    let path = format!("Users('{user}')/saltydb.CreateApiToken");
                    let v = people.cl.n(0).ok(db, "POST", &path, json!({ "Name": "tests" }));
                    people.cl.settle();
                    format!("Bearer {}", v["Token"].as_str().unwrap())
                }
            };
            for node in 0..2 {
                cookies.insert((node, db, user), sign_in(node, db, &auth));
            }
        }
    }
    people.cookies = cookies;
    for db in DBS {
        for user in ["a1", "b1"] {
            people.ok(0, db, user, "POST", "Sandboxes", json!({ "Name": "Plan" }));
            for cube in CUBES {
                let k = seen(db, user)[0];
                let cell =
                    json!({ "Cells": [{ "Tuple": [format!("r{k}"), "v"] }], "Value": value(db, cube, k, user, true) });
                people.ok(0, db, user, "POST", &format!("Cubes('{cube}')/{SCHEMA_ALIAS}.Update?!sandbox=Plan"), cell);
            }
        }
    }
    people.cl.settle();
    people
}

impl People {
    fn by(
        &self,
        node: usize,
        db: &'static str,
        user: &'static str,
        method: &str,
        path: &str,
        body: Value,
    ) -> (u16, Value) {
        let url = format!("{}/{db}/api/v1/{path}", self.cl.n(node).origin);
        let headers = [("Content-Type", "application/json"), ("Cookie", self.cookies[&(node, db, user)].as_str())];
        let text = (!body.is_null()).then(|| body.to_string());
        let r = http::request(&self.agent, method, &url, &headers, text.as_deref().map(str::as_bytes)).unwrap();
        let status = r.code();
        let text = r.into_string().unwrap_or_default();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    #[track_caller]
    fn ok(&self, node: usize, db: &'static str, user: &'static str, method: &str, path: &str, body: Value) -> Value {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let (st, v) = self.by(node, db, user, method, path, body.clone());
            if st < 300 {
                return v;
            }
            assert!(st == 503 && Instant::now() < until, "{user} at {db} of node {node}: {method} {path}: {st} {v}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Asks a query of `cube` through `node`, as `user`: the elements and
    /// their v and u are the user's own.
    #[track_caller]
    fn look(&self, node: usize, db: &'static str, cube: &str, user: &'static str, sandbox: bool, what: &str) {
        let plan = if sandbox { "!sandbox=Plan&" } else { "" };
        let path = format!(
            "ExecuteMDX?{plan}$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Value)"
        );
        let mdx = format!(
            "SELECT {{[M].[M].[v], [M].[M].[u]}} ON 0, {{[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]}} ON 1 FROM [{cube}]"
        );
        // (An element hidden from the user cannot be named: every one there is.)
        let mdx = mdx.replace(
            "{[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]}",
            "FILTER({[R].[R].Members}, [R].[R].CurrentMember.Properties(\"Name\") <> \"Tot\")",
        );
        let v = self.ok(node, db, user, "POST", &path, json!({ "MDX": mdx }));
        let rows: Vec<String> = v["Axes"][1]["Tuples"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["Members"][0]["Name"].as_str().unwrap().to_string())
            .collect();
        let cells: Vec<Value> = v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect();
        let other = if cube == "C0" { "C1" } else { "C0" };
        let mine = seen(db, user);
        let want: Vec<String> = mine.iter().map(|k| format!("r{k}")).collect();
        // (u and the right on it, by the cube of the other node as the sandbox
        // shows it.)
        let shown = |k: i64| {
            let there = value(db, other, k, user, sandbox);
            let u = if user != "admin" && SHUT[0] < there && there < SHUT[1] {
                Value::Null
            } else {
                nums(&[2 * there])[0].clone()
            };
            [nums(&[value(db, cube, k, user, sandbox)])[0].clone(), u]
        };
        let values: Vec<Value> = mine.iter().flat_map(|&k| shown(k)).collect();
        assert_eq!((rows, cells), (want, values), "{user} at {db} of node {node}, {cube}, {sandbox}: {what}");
    }

    /// A change set of the administrator's through `node` that opens and shuts
    /// cells, puts a2 in b1's group, asks by it, and is undone.
    fn undone(&self, node: usize, db: &'static str) {
        let head = json!({ "Content-Type": "application/json" });
        let one = |id: &str, url: String, body: Value| json!({ "id": id, "atomicityGroup": "g", "method": "POST", "url": url, "headers": head, "body": body });
        let put = |id: &str, cube: &str, at: [&str; 2], value: Value| {
            let path = format!("Cubes('{}')/{SCHEMA_ALIAS}.Update", cube.replace('}', "%7D"));
            one(id, path, json!({ "Cells": [{ "Tuple": at }], "Value": value }))
        };
        let mdx = |cube: &str| json!({ "MDX": format!("SELECT {{[M].[M].Members}} ON 0, {{[R].[R].[r1], [R].[R].[r2]}} ON 1 FROM [{cube}]") });
        let requests = [
            put("1", "C1", ["r1", "v"], json!(9999)),
            put("2", "C0", ["r2", "v"], json!(9998)),
            put("3", "}ClientGroups", ["a2", "own_b1"], json!("own_b1")),
            one("4", "ExecuteMDX?$expand=Cells".into(), mdx("C0")),
            one("5", "ExecuteMDX?$expand=Cells".into(), mdx("C1")),
            one("6", "Cubes('Nowhere')/Views".into(), json!({ "Name": "None" })),
        ];
        let (st, v) = self.by(node, db, "admin", "POST", "$batch", json!({ "requests": requests }));
        assert_eq!(st, 200, "{v}");
        let refused = |r: &Value| r["status"].as_u64().unwrap() >= 400;
        assert!(v["responses"].as_array().unwrap().iter().all(refused), "{v}");
    }

    fn has_sandbox(user: &str) -> bool {
        ["a1", "b1"].contains(&user)
    }
}

struct Chance(u64);

impl Chance {
    fn of(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// One user after another, through either node, of cubes led by either: with
/// the threads the nodes answer each other on shared, and with what fails
/// between.
#[test]
fn users_in_turns_through_two_nodes_are_told_their_own() {
    let p = people(3);
    for round in 0..2 {
        for node in 0..2 {
            for cube in CUBES {
                for db in DBS {
                    for user in USERS {
                        p.look(node, db, cube, user, false, &format!("round {round}"));
                        if People::has_sandbox(user) {
                            p.look(node, db, cube, user, true, &format!("round {round}"));
                            p.look(node, db, cube, "o1", false, &format!("after {user}'s sandbox"));
                        }
                        if user == "admin" || user == "b1" {
                            p.undone(node, db);
                            for user in ["a2", "b1"] {
                                p.look(node, db, cube, user, false, "after rights changed and undone");
                            }
                        }
                    }
                }
                // What fails, at the node and at the one it asks.
                let hidden = json!({ "Cells": [{ "Tuple": ["r2", "v"] }], "Value": 1 });
                let update = format!("Cubes('{cube}')/{SCHEMA_ALIAS}.Update");
                assert!(p.by(node, E, "o1", "POST", &update, hidden).0 >= 400);
                let wrong = json!({ "MDX": format!("SELECT {{[M].[M].[none]}} ON 0 FROM [{cube}]") });
                assert_eq!(p.by(node, W, "b1", "POST", "ExecuteMDX", wrong).0, 400);
            }
        }
    }
}

/// All of them at once, by chance, on few threads of both nodes.
#[test]
fn users_at_once_through_two_nodes_are_told_their_own() {
    let p = people(6);
    for seed in [7u64, 8] {
        std::thread::scope(|s| {
            for client in 0..8 {
                let p = &p;
                s.spawn(move || {
                    let mut chance = Chance((seed + 1) * 0x9E37_79B9 + client * 7919);
                    for step in 0..40 {
                        let (node, db, cube) = (chance.of(2), DBS[chance.of(2)], CUBES[chance.of(2)]);
                        let user = USERS[chance.of(USERS.len())];
                        let sandbox = People::has_sandbox(user) && chance.of(2) == 0;
                        if chance.of(8) == 0 {
                            p.undone(chance.of(2), db);
                        }
                        p.look(node, db, cube, user, sandbox, &format!("seed {seed}, client {client}, step {step}"));
                    }
                });
            }
        });
    }
}

/// A write sent on to the node that leads the cube is logged there for who
/// made it, by all nodes alike; runs that fail or are rolled back between
/// them leave neither their user nor their hold on the cube behind.
#[test]
fn writes_sent_on_to_another_node_are_logged_for_who_made_them() {
    let p = people(3);
    let code = "CellPutN(pValue, pCube, pAt, 'v'); IF(pEnds @= 'back'); ProcessRollback; ENDIF; IF(pEnds @= 'error'); ProcessError; ENDIF;";
    let parameter = |name: &str, kind: &str| json!({ "Name": name, "Type": kind, "Value": if kind == "Numeric" { json!(0) } else { json!("") } });
    let parameters = [
        parameter("pValue", "Numeric"),
        parameter("pCube", "String"),
        parameter("pAt", "String"),
        parameter("pEnds", "String"),
    ];
    p.ok(
        0,
        E,
        "admin",
        "POST",
        "Processes",
        json!({ "Name": "Put", "PrologProcedure": code, "Parameters": parameters }),
    );
    p.cl.settle();
    let mut want = Vec::new();
    for round in 0..3 {
        for node in 0..2 {
            for (c, cube) in CUBES.into_iter().enumerate() {
                for (u, (user, at)) in [("a1", "r1"), ("b1", "r3"), ("admin", "r2")].into_iter().enumerate() {
                    let number = 10_000 + round * 1000 + node * 100 + c * 10 + u;
                    let run = |value: usize, ends: &str| {
                        let given = [
                            ("pValue", json!(value)),
                            ("pCube", json!(cube)),
                            ("pAt", json!(at)),
                            ("pEnds", json!(ends)),
                        ]
                        .map(|(n, v)| json!({ "Name": n, "Value": v }));
                        let path = format!("Processes('Put')/{SCHEMA_ALIAS}.ExecuteWithReturn");
                        p.ok(node, E, "admin", "POST", &path, json!({ "Parameters": given }))
                    };
                    // (Of the administrator, undone: 99999 is written by nobody.)
                    run(99_999, if u % 2 == 0 { "back" } else { "error" });
                    let update = format!("Cubes('{cube}')/{SCHEMA_ALIAS}.Update");
                    let cell = json!({ "Cells": [{ "Tuple": [at, "v"] }], "Value": number });
                    p.ok(node, E, user, "POST", &update, cell);
                    want.push((number as u64, if user == "admin" { "Admin" } else { user }.to_string()));
                }
            }
        }
    }
    want.sort();
    p.cl.settle();
    // (Each node tells of the shards it holds.)
    retry("the log of both nodes", || {
        let mut all: Vec<(u64, String)> = Vec::new();
        for node in 0..2 {
            let v = p.ok(node, E, "admin", "GET", "TransactionLogEntries", Value::Null);
            let entries = v["value"].as_array().unwrap().iter();
            let entries =
                entries.filter_map(|e| Some((e["NewValue"].as_f64()? as u64, e["User"].as_str()?.to_string())));
            all.extend(entries.filter(|(v, _)| *v >= 10_000));
        }
        all.sort();
        if all == want {
            Ok(())
        } else {
            Err(format!("{all:?}\nwanted {want:?}"))
        }
    });
}
