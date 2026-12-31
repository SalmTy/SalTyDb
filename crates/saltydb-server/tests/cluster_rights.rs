//! Rights on a cluster, over HTTP: what a user sees and may write is the
//! same at every node and follows a change made through any of them, also
//! once a shard's leader is lost, while a cube is on its way to another
//! shard and after it, and where another node finishes the commit that
//! changed the rights; and who may change the cluster itself.

use saltydb_core::config::SyncMode;
use saltydb_core::{CellValue, CellWrite, Database, Op};
use saltydb_server::compat::{IMPERSONATE_HEADER, SCHEMA_ALIAS};
use saltydb_server::config::{ClusterConfig, ClusterNode, Config, DatabaseConfig, SecurityMode};
use saltydb_server::testkit::http::{self, Answered};
use saltydb_server::testkit::{cluster_report, free_port};
use saltydb_server::{router, Registry};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "cluster_rights/change_sets.rs"]
mod change_sets;

const DB: &str = "harbor";
const IDS: [&str; 3] = ["a", "b", "c"];
const ADMIN: (&str, &str) = ("admin", "admin-pw");

/// The clusters of this binary take turns (see `cluster_contexts`).
static TURNS: Mutex<()> = Mutex::new(());

struct Node {
    id: &'static str,
    registry: Arc<Registry>,
    origin: String,
    server: tokio::task::JoinHandle<()>,
    /// The session of each user at this node (a password checked for each
    /// request took most of a test's time): the memberships of an open one
    /// change with the others'.
    cookies: Mutex<HashMap<String, String>>,
}

struct Cluster {
    _rt: tokio::runtime::Runtime,
    nodes: Vec<Node>,
    _dir: tempfile::TempDir,
    _turn: Option<std::sync::MutexGuard<'static, ()>>,
}

fn config(me: usize, dir: &Path, peers: &[u16], replicas: u32) -> Config {
    let mut db = DatabaseConfig::in_dir(DB, dir.join(IDS[me]));
    db.storage.sync_mode = SyncMode::Never;
    db.security.mode = SecurityMode::Basic;
    db.security.admin_password = ADMIN.1.into();
    db.security.password_minimum_length = 0;
    let node = |i: usize| ClusterNode {
        id: IDS[i].into(),
        address: format!("127.0.0.1:{}", peers[i]),
        shards: vec![],
        failure_domain: None,
    };
    let cluster = Some(ClusterConfig {
        node_id: IDS[me].into(),
        catalog_node: "a".into(),
        secret: saltydb_server::testkit::cluster_secret().into(),
        replicas,
        nodes: (0..peers.len()).map(node).collect(),
        ..Default::default()
    });
    Config { databases: vec![db], cluster, ..Config::default() }
}

/// Asks again until it is so, for a minute at most.
#[track_caller]
fn until<T>(what: &str, mut f: impl FnMut() -> Result<T, String>) -> T {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match f() {
            Ok(v) => return v,
            Err(e) if Instant::now() >= deadline => panic!("{what}: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn basic((user, password): (&str, &str)) -> String {
    use base64::Engine;
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}")))
}

impl Cluster {
    fn start(replicas: u32) -> Cluster {
        let turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let mut cl = Cluster::beside(&IDS, replicas);
        cl._turn = Some(turn);
        cl
    }

    /// A cluster of these nodes, or a single server, beside one that has the
    /// turn.
    fn beside(ids: &[&'static str], replicas: u32) -> Cluster {
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
        let peers: Vec<u16> = ids.iter().map(|_| free_port()).collect();
        let start = |me: usize| {
            let mut config = config(me, dir.path(), &peers, replicas);
            if ids.len() == 1 {
                config.cluster = None;
            }
            let registry = Arc::new(Registry::open(&config).unwrap());
            if ids.len() > 1 {
                until("the cluster node", || registry.start_cluster().map_err(|e| e.to_string()));
                saltydb_server::testkit::node_started(&registry);
            }
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let served = registry.clone();
            let server = rt.spawn(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                axum::serve(listener, router(served)).await.unwrap();
            });
            Node {
                id: ids[me],
                registry,
                origin: format!("http://127.0.0.1:{port}"),
                server,
                cookies: Mutex::default(),
            }
        };
        let nodes = (0..ids.len()).map(start).collect();
        let cl = Cluster { _rt: rt, nodes, _dir: dir, _turn: None };
        cl.model();
        cl
    }

    /// Dimensions R (Tot over r1 to r3) and M (v); cubes Pier (1, 2, 3) and
    /// Gate (empty) of them, on two shards.
    fn model(&self) {
        let elements =
            |names: &[&str]| -> Vec<Value> { names.iter().map(|n| json!({ "Name": n, "Type": "Numeric" })).collect() };
        let mut rows = elements(&["r1", "r2", "r3"]);
        rows.push(json!({ "Name": "Tot", "Type": "Consolidated" }));
        let edges: Vec<Value> = ["r1", "r2", "r3"]
            .iter()
            .map(|r| json!({ "ParentName": "Tot", "ComponentName": r, "Weight": 1 }))
            .collect();
        self.make(
            "Dimensions",
            json!({ "Name": "R", "Hierarchies": [{ "Name": "R", "Elements": rows, "Edges": edges }] }),
        );
        self.make("Dimensions", json!({ "Name": "M", "Hierarchies": [{ "Name": "M", "Elements": elements(&["v"]) }] }));
        for cube in ["Pier", "Gate"] {
            self.cube(cube, &["R", "M"]);
        }
        self.settle();
        let shard = self.shard("Pier");
        if self.nodes.len() > 1 && self.shard("Gate") == shard {
            self.move_to("Gate", (shard + 1) % 3);
        }
        for (r, v) in [("r1", 1), ("r2", 2), ("r3", 3)] {
            self.put(0, "Pier", &[r, "v"], json!(v));
        }
    }

    fn make(&self, path: &str, body: Value) {
        self.nodes[0].ok("POST", path, body);
    }

    fn cube(&self, name: &str, dimensions: &[&str]) {
        let binds: Vec<String> = dimensions.iter().map(|d| format!("Dimensions('{d}')")).collect();
        self.make("Cubes", json!({ "Name": name, "Dimensions@odata.bind": binds }));
    }

    /// A cell written by an administrator through node `n` of those that run.
    #[track_caller]
    fn put(&self, n: usize, cube: &str, at: &[&str], value: Value) {
        let body = json!({ "Updates": [{ "Tuple": at, "Value": value }] });
        self.nodes[n].ok("POST", &format!("Cubes('{cube}')/{SCHEMA_ALIAS}.UpdateCells"), body);
    }

    /// The gate shut (1) or opened (0) through node `n`, and every node's
    /// copy of it so: a copy answers with what its node has heard of, and the
    /// writer is told once most of the copies have it, not all. (A right that
    /// rests on it was looked at at a node that had not heard yet.)
    #[track_caller]
    fn gate(&self, n: usize, shut: i64) {
        self.put(n, "Gate", &["r1", "v"], json!(shut));
        for node in &self.nodes {
            until(&format!("the gate at node {}", node.id), || match node.rows(ADMIN, "Gate")?[1] {
                Some(v) if v.unwrap_or(0) == shut => Ok(()),
                v => Err(format!("{v:?}, not {shut}")),
            });
        }
    }

    fn move_to(&self, cube: &str, shard: u32) {
        self.nodes[0].ok("POST", &format!("Cubes('{cube}')/saltydb.MoveToShard"), json!({ "Shard": shard }));
        self.settle();
    }

    fn db(&self, n: usize) -> &Arc<Database> {
        self.nodes[n].registry.get(DB).unwrap()
    }

    fn shard(&self, cube: &str) -> u32 {
        self.db(0).model().cube(cube).unwrap().shard()
    }

    /// The node that leads a cube's shard.
    fn leader(&self, cube: &str) -> usize {
        until("a leader of the cube", || {
            let leads = |i: &usize| self.db(*i).model().cube(cube).is_ok_and(|c| self.db(*i).serves_reads(c));
            (0..self.nodes.len()).find(leads).ok_or_else(|| format!("no node leads {cube}"))
        })
    }

    /// Every node that runs at the same position of the catalog.
    fn settle(&self) {
        until("catalog replication", || {
            let at: Vec<u64> = (0..self.nodes.len()).map(|i| self.db(i).visible_catalog()).collect();
            if at.iter().all(|l| *l == at[0]) {
                Ok(())
            } else {
                Err(format!("{at:?}"))
            }
        });
    }

    /// A node stops for good, at once.
    fn lose(&mut self, n: usize) {
        let node = self.nodes.remove(n);
        node.server.abort();
        node.registry.shutdown();
    }

    /// What a user is shown at every node is `want`, of Tot, r1, r2 and r3
    /// (`None`: the row is not listed; `Some(None)`: the cell is hidden), and
    /// each may write r1 and r3 where `writes` says so. Where a node cannot
    /// say yet (503, or a right that rests on a cube without a leader is
    /// none), it is asked again: more than `want` is shown at no time.
    #[track_caller]
    fn sees(&self, user: &str, want: [Option<Option<i64>>; 4], writes: [bool; 2], what: &str) {
        for node in &self.nodes {
            let what = format!("{what}: {user} at node {}", node.id);
            until(&what, || {
                let got = node.rows((user, "pw"), "Pier")?;
                for (got, want) in got.iter().zip(&want) {
                    assert!(got == want || matches!(got, None | Some(None)), "{what}: {got:?}, not {want:?}");
                }
                if got == want {
                    Ok(())
                } else {
                    Err(format!("{got:?}, not {want:?}"))
                }
            });
            for ((r, v), may) in [("r1", 1), ("r3", 3)].into_iter().zip(writes) {
                let body = json!({ "Updates": [{ "Tuple": [r, "v"], "Value": v }] });
                let path = format!("Cubes('Pier')/{SCHEMA_ALIAS}.UpdateCells");
                let (status, text) = until(&what, || match node.call((user, "pw"), "POST", &path, &body) {
                    (503, text) => Err(text.to_string()),
                    answer => Ok(answer),
                });
                assert_eq!(status < 300, may, "{what}: writes {r}: {status} {text}");
            }
        }
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{}", cluster_report(self.nodes.iter().map(|n| (n.id, &*n.registry))));
        }
        for n in self.nodes.drain(..) {
            n.server.abort();
            n.registry.shutdown();
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

impl Node {
    fn send(&self, headers: &[(&str, &str)], method: &str, path: &str, body: &Value) -> (u16, Value, Option<String>) {
        let url = format!("{}/{DB}/api/v1/{path}", self.origin);
        let text = (!body.is_null()).then(|| body.to_string());
        let mut all = vec![("Content-Type", "application/json")];
        all.extend_from_slice(headers);
        let r = http::send(method, &url, &all, text.as_deref().map(str::as_bytes))
            .unwrap_or_else(|e| panic!("{method} {path}: {e}"));
        let cookie = r.header("Set-Cookie").and_then(|c| c.split(';').next()).map(str::to_string);
        let (status, text) = (r.code(), r.into_string().unwrap_or_default());
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)), cookie)
    }

    fn call(&self, who: (&str, &str), method: &str, path: &str, body: &Value) -> (u16, Value) {
        let held = self.cookies.lock().unwrap().get(who.0).cloned();
        if let Some(cookie) = held {
            let (status, answer, _) = self.send(&[("Cookie", &cookie)], method, path, body);
            if status != 401 {
                return (status, answer);
            }
        }
        let (status, answer, cookie) = self.send(&[("Authorization", &basic(who))], method, path, body);
        if let Some(cookie) = cookie {
            self.cookies.lock().unwrap().insert(who.0.into(), cookie);
        }
        (status, answer)
    }

    /// A change by the administrator, sent again while a group has no leader.
    #[track_caller]
    fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        until(&format!("{method} {path}"), || match self.call(ADMIN, method, path, &body) {
            (s, v) if s < 300 => Ok(v),
            (503, v) => Err(v.to_string()),
            (s, v) => panic!("{method} {path}: {s} {v}"),
        })
    }

    /// The cells of Tot, r1, r2 and r3 of a cube, as `sees` has them.
    fn rows(&self, who: (&str, &str), cube: &str) -> Result<[Option<Option<i64>>; 4], String> {
        let path = "ExecuteMDX?$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Value)";
        let mdx = json!({ "MDX": format!("SELECT {{[M].[M].[v]}} ON 0, {{[R].[R].Members}} ON 1 FROM [{cube}]") });
        let (status, v) = self.call(who, "POST", path, &mdx);
        if status == 503 {
            return Err(v.to_string());
        }
        assert_eq!(status, 201, "{} {cube}: {v}", self.id);
        let mut rows = [None; 4];
        for (t, c) in v["Axes"][1]["Tuples"].as_array().unwrap().iter().zip(v["Cells"].as_array().unwrap()) {
            let name = t["Members"][0]["Name"].as_str().unwrap();
            let at = ["Tot", "r1", "r2", "r3"].iter().position(|r| *r == name).unwrap();
            rows[at] = Some(c["Value"].as_f64().map(|n| n as i64));
        }
        Ok(rows)
    }
}

/// The users of a test, each with the groups `base` and `extra` it has or is
/// given: two who share them with each other, two with groups of their own.
struct Who {
    user: &'static str,
    base: String,
    extra: String,
}

/// Element security of R (r3 for the extra group alone, the rest for the
/// base group), cell security of Pier: r2 is hidden from every base group,
/// and r1 from everybody while Gate has more than 0 there.
fn secured(cl: &Cluster) -> Vec<Who> {
    let who = |user: &'static str, base: &str, extra: &str| Who { user, base: base.into(), extra: extra.into() };
    let all = vec![
        who("kim", "Crew", "Deck"),
        who("lee", "Crew", "Deck"),
        who("ada", "g-ada", "x-ada"),
        who("ben", "g-ben", "x-ben"),
    ];
    let mut groups: Vec<&str> = all.iter().flat_map(|w| [w.base.as_str(), &w.extra]).collect();
    groups.sort_unstable();
    groups.dedup();
    for g in &groups {
        cl.make("Groups", json!({ "Name": g }));
    }
    for w in &all {
        let bind = [format!("Groups('{}')", w.base)];
        cl.make("Users", json!({ "Name": w.user, "Password": "pw", "Groups@odata.bind": bind }));
    }
    cl.cube("}ElementSecurity_R", &["R", "}Groups"]);
    cl.cube("}CellSecurity_Pier", &["R", "M", "}Groups"]);
    let rule = "['r1'] = S: IF(DB('Gate', !R, !M) > 0, 'NONE', 'WRITE');";
    cl.nodes[0].ok("PATCH", "Cubes('%7DCellSecurity_Pier')", json!({ "Rules": rule }));
    for g in groups.iter().filter(|g| **g == "Crew" || g.starts_with("g-")) {
        for r in ["Tot", "r1", "r2"] {
            cl.put(0, "}ElementSecurity_R", &[r, g], json!("WRITE"));
        }
        cl.put(0, "}CellSecurity_Pier", &["r2", "v", g], json!("NONE"));
    }
    for g in groups.iter().filter(|g| **g == "Deck" || g.starts_with("x-")) {
        cl.put(0, "}ElementSecurity_R", &["r3", g], json!("WRITE"));
    }
    cl.settle();
    all
}

/// What a user is shown: r3 where they are in the extra group, r1 where the
/// gate is open; the total is everybody's, whatever is hidden beneath it.
fn shown(extra: bool, open: bool) -> ([Option<Option<i64>>; 4], [bool; 2]) {
    let rows = [Some(Some(6)), Some(open.then_some(1)), Some(None), extra.then_some(Some(3))];
    (rows, [open, extra])
}

/// A membership and a right changed through one node decide at the next
/// request at every node what a user sees and may write, once its catalog has
/// them: also after the leader of the shard is lost that has the cells a
/// right is given by, and after those cells, and the cube the rights are on,
/// are moved to another shard; for groups that users share and for groups of
/// one user each. The security cube itself is every node's and moves nowhere.
#[test]
fn rights_changed_through_one_node_count_at_every_node_after_a_loss_and_a_move() {
    let mut cl = Cluster::start(3);
    let all = secured(&cl);
    // One of each pair is taken in and out of the extra group.
    let round = |cl: &Cluster, open: bool, what: &str| {
        let look = |changed: bool, what: &str| {
            for (i, w) in all.iter().enumerate() {
                let (rows, writes) = shown(changed && i % 2 == 0, open);
                cl.sees(w.user, rows, writes, what);
            }
        };
        look(false, what);
        for (n, given) in [(1, true), (0, false)] {
            for w in all.iter().step_by(2) {
                let value = if given { w.extra.as_str() } else { "" };
                cl.put(n, "}ClientGroups", &[w.user, &w.extra], json!(value));
            }
            cl.settle();
            look(given, &format!("{what}, in the extra group: {given}"));
        }
        // A right on a cell, given and taken away.
        for (n, level) in [(0, "READ"), (1, "NONE")] {
            for w in all.iter().step_by(2) {
                cl.put(n, "}CellSecurity_Pier", &["r2", "v", &w.base], json!(level));
            }
            cl.settle();
            for (i, w) in all.iter().enumerate() {
                let (mut rows, writes) = shown(false, open);
                // (Kim and Lee share the group it is written for.)
                if level == "READ" && i != 3 {
                    rows[2] = Some(Some(2));
                }
                cl.sees(w.user, rows, writes, &format!("{what}, r2 at {level}"));
            }
        }
    };
    round(&cl, true, "as made");
    cl.gate(1, 1);
    round(&cl, false, "the gate shut");
    let gone = cl.leader("Gate");
    cl.lose(gone);
    round(&cl, false, "after the gate's leader was lost");
    cl.gate(0, 0);
    round(&cl, true, "the gate opened under another leader");
    for cube in ["Gate", "Pier"] {
        let to = (cl.shard(cube) + 1) % 3;
        cl.move_to(cube, to);
        assert_eq!(cl.shard(cube), to);
    }
    round(&cl, true, "moved");
    cl.gate(1, 1);
    round(&cl, false, "the gate shut on its new shard");
    let path = "Cubes('%7DCellSecurity_Pier')/saltydb.MoveToShard";
    let (status, text) = cl.nodes[0].call(ADMIN, "POST", path, &json!({ "Shard": 1 }));
    assert!(status == 400 && text.to_string().contains("kept by every node"), "{status} {text}");
}

/// Rights, memberships and changes of the model made through a node are in
/// that node's audit log, by the user who made them: as operations, as cells,
/// and by a run that commits over several groups. (None was: the log of a
/// cluster's node held sign-ins alone.)
#[test]
fn what_changes_rights_is_in_the_audit_log_of_the_node_asked() {
    let cl = Cluster::start(3);
    let (a, b) = (&cl.nodes[0], &cl.nodes[1]);
    let dimension = |name: &str, elements: &[&str]| {
        let elements: Vec<Value> = elements.iter().map(|e| json!({ "Name": e, "Type": "Numeric" })).collect();
        json!({ "Name": name, "Hierarchies": [{ "Name": name, "Elements": elements }] })
    };
    b.ok("POST", "Groups", json!({ "Name": "Gang" }));
    b.ok("POST", "Users", json!({ "Name": "ola", "Password": "pw", "Groups@odata.bind": ["Groups('Gang')"] }));
    b.ok("POST", "Dimensions", dimension("Reef", &["r1"]));
    cl.settle();
    let entries = |n: usize| -> Vec<(String, String, String)> {
        let of = |e: saltydb_core::audit::AuditEntry| (e.user, e.object_name, e.description);
        cl.db(n).audit_log(|e| e.object_type != "Server").into_iter().map(of).collect()
    };
    let said = |n: usize, object: &str, what: &str| {
        entries(n).iter().filter(|(u, o, d)| u.eq_ignore_ascii_case(ADMIN.0) && o == object && d.contains(what)).count()
    };
    assert_eq!((said(1, "Gang", "Group created"), said(1, "Reef", "Dimension created")), (1, 1), "{:?}", entries(1));
    // A membership as a cell, by a request, and by a run that also writes
    // cells of a cube (two groups of the cluster commit together).
    let give = |value: &str| json!({ "Updates": [{ "Tuple": ["ola", "DataAdmin"], "Value": value }] });
    b.ok("POST", &format!("Cubes('%7DClientGroups')/{SCHEMA_ALIAS}.UpdateCells"), give("DataAdmin"));
    assert_eq!(said(1, "}ClientGroups", "Cells written: ('ola', 'DataAdmin') = 'DataAdmin'"), 1, "{:?}", entries(1));
    b.ok("POST", "Dimensions", dimension("Mark", &["v"]));
    b.ok(
        "POST",
        "Cubes",
        json!({ "Name": "Mole", "Dimensions@odata.bind": ["Dimensions('Reef')", "Dimensions('Mark')"] }),
    );
    let prolog = "CellPutN(4, 'Mole', 'r1', 'v'); CellPutS('', '}ClientGroups', 'ola', 'DataAdmin'); DimensionElementInsertDirect('Reef', '', 'r2', 'N');";
    let run = json!({ "Process": { "Name": "t", "PrologProcedure": prolog } });
    let v = b.ok("POST", "ExecuteProcessWithReturn", run);
    assert_eq!(v["ProcessExecuteStatusCode"], "CompletedSuccessfully", "{v}");
    assert_eq!(said(1, "}ClientGroups", "('ola', 'DataAdmin') = ''"), 1, "{:?}", entries(1));
    assert_eq!(said(1, "Reef", "Element 'r2' added"), 1, "{:?}", entries(1));
    // Once, at the node that was asked.
    cl.settle();
    assert_eq!(said(0, "}ClientGroups", "Cells written") + said(0, "Gang", "Group created"), 0, "{:?}", entries(0));
    a.ok("DELETE", "Users('ola')", Value::Null);
    assert_eq!((said(0, "ola", "User deleted"), said(1, "ola", "User deleted")), (1, 0));
}

/// A cell hidden from a user stays hidden, a formula that reads it shows
/// nothing, and the total over it is everybody's, at every node, while the
/// cube, and the cube its rights are read from, are moved from shard to shard
/// (each node holds a copy of one shard only) and after it.
#[test]
fn a_hidden_cell_stays_hidden_while_its_cube_is_moved() {
    let cl = Cluster::start(1);
    let _ = secured(&cl);
    cl.put(0, "Gate", &["r1", "v"], json!(1));
    let mdx = "WITH MEMBER [M].[M].[near] AS [M].[M].[v] * 2 \
               MEMBER [M].[M].[all] AS Sum({[R].[R].[r1], [R].[R].[r2]}, [M].[M].[v]) \
               SELECT {[M].[M].[v], [M].[M].[near], [M].[M].[all]} ON 0, \
               {[R].[R].[Tot], [R].[R].[r1], [R].[R].[r2]} ON 1 FROM [Pier]";
    let (done, answered) = (AtomicBool::new(false), AtomicUsize::new(0));
    let look = |node: &Node, user: &str| {
        let body = json!({ "MDX": mdx });
        let (status, v) = node.call((user, "pw"), "POST", "ExecuteMDX?$expand=Cells($select=Value)", &body);
        if status == 503 {
            return;
        }
        assert_eq!(status, 201, "{user} at {}: {v}", node.id);
        let got: Vec<Value> = v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect();
        let mut want = vec![Value::Null; 9];
        (want[0], want[1]) = (json!(6), json!(12));
        assert_eq!(got, want, "{user} at {}", node.id);
        answered.fetch_add(1, Ordering::Relaxed);
    };
    std::thread::scope(|s| {
        struct End<'a>(&'a AtomicBool);
        impl Drop for End<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        for node in &cl.nodes {
            for user in ["kim", "ada"] {
                let (done, look) = (&done, &look);
                s.spawn(move || {
                    let _end = End(done);
                    while !done.load(Ordering::Relaxed) {
                        look(node, user);
                    }
                });
            }
        }
        let _end = End(&done);
        for (round, cube) in ["Pier", "Gate", "Pier", "Gate", "Pier", "Pier"].iter().enumerate() {
            if done.load(Ordering::Relaxed) {
                break;
            }
            let node = &cl.nodes[round % 3];
            let to = (cl.shard(cube) + 1) % 3;
            node.ok("POST", &format!("Cubes('{cube}')/saltydb.MoveToShard"), json!({ "Shard": to }));
        }
    });
    cl.settle();
    let before = answered.load(Ordering::Relaxed);
    assert!(before > 0);
    for node in &cl.nodes {
        look(node, "kim");
        look(node, "ben");
    }
    assert_eq!(answered.load(Ordering::Relaxed), before + 6);
    // The gate opened: a right that is read from a cube of another node, which
    // this one has no copy of, is that of the cube's cell.
    cl.put(0, "Gate", &["r1", "v"], json!(0));
    let (rows, writes) = shown(false, true);
    for user in ["kim", "ben"] {
        cl.sees(user, rows, writes, "the gate opened");
    }
}

/// The rights stored for many elements and cells, which each node keeps by
/// group with the version of their cube, are those of now at every node after
/// a change of one of them, of a membership, the loss of the node that founded
/// the cluster and led the catalog, and a clear of all of them.
#[test]
fn many_rights_kept_at_every_node_follow_each_change() {
    let mut cl = Cluster::start(3);
    let all = secured(&cl);
    let change = |cl: &Cluster, n: usize, ops: &dyn Fn(&Database) -> Vec<Op>| {
        until("the change", || cl.db(n).execute(ops(cl.db(n))).map_err(|e| e.to_string()));
        cl.settle();
    };
    let name = |b: usize| format!("b{b:03}");
    change(&cl, 0, &|_| {
        let mut ops = vec![Op::CreateDimension { name: "Berth".into() }];
        ops.extend((0..300).map(|b| Op::AddElement {
            dimension: "Berth".into(),
            hierarchy: String::new(),
            name: name(b),
            element_type: saltydb_core::ElementType::Numeric,
        }));
        let of = |dims: &[&str]| dims.iter().map(|d| d.to_string()).collect();
        ops.push(Op::CreateCube { name: "Yard".into(), dimensions: of(&["Berth", "M"]) });
        ops.push(Op::CreateCube { name: "}ElementSecurity_Berth".into(), dimensions: of(&["Berth", "}Groups"]) });
        ops.push(Op::CreateCube { name: "}CellSecurity_Yard".into(), dimensions: of(&["Berth", "M", "}Groups"]) });
        ops
    });
    let write = |db: &Database, cube: &str, cells: Vec<(Vec<String>, CellValue)>| {
        let model = db.model();
        let of = model.cube(cube).unwrap();
        let at = |names: Vec<String>| {
            let names: Vec<_> = names.iter().map(|n| n.as_str().into()).collect();
            model.resolve(of, &names).unwrap()
        };
        let cells = cells.into_iter().map(|(names, value)| CellWrite { coords: at(names), value }).collect();
        Op::WriteCells { cube: cube.into(), cells }
    };
    let text = |level: &str| CellValue::String(level.into());
    let mut groups: Vec<(&str, &str)> = all.iter().map(|w| (w.base.as_str(), w.extra.as_str())).collect();
    groups.dedup();
    change(&cl, 0, &|db| {
        let cells = (0..300).map(|b| (vec![name(b), "v".into()], CellValue::Number(1.0))).collect();
        vec![write(db, "Yard", cells)]
    });
    change(&cl, 0, &|db| {
        let (mut elements, mut cells) = (Vec::new(), Vec::new());
        for (base, extra) in &groups {
            elements.extend((0..300).map(|b| {
                let group = if b < 200 { base } else { extra };
                (vec![name(b), group.to_string()], text("READ"))
            }));
            cells.extend((0..100).map(|b| (vec![name(b), "v".into(), base.to_string()], text("NONE"))));
        }
        vec![write(db, "}ElementSecurity_Berth", elements), write(db, "}CellSecurity_Yard", cells)]
    });
    // How many berths each user is listed, and how many without their value.
    let look = |cl: &Cluster, want: &dyn Fn(usize) -> (usize, usize), what: &str| {
        let path = "ExecuteMDX?$expand=Cells($select=Value)";
        let mdx = json!({ "MDX": "SELECT {[M].[M].[v]} ON 0, {[Berth].[Berth].Members} ON 1 FROM [Yard]" });
        for node in &cl.nodes {
            for _ in 0..2 {
                for (i, w) in all.iter().enumerate() {
                    let what = format!("{what}: {} at node {}", w.user, node.id);
                    let v = until(&what, || match node.call((w.user, "pw"), "POST", path, &mdx) {
                        (201, v) => Ok(v),
                        (503, v) => Err(v.to_string()),
                        (s, v) => panic!("{what}: {s} {v}"),
                    });
                    let cells = v["Cells"].as_array().unwrap();
                    let hidden = cells.iter().filter(|c| c["Value"].is_null()).count();
                    assert_eq!((cells.len(), hidden), want(i), "{what}");
                }
            }
        }
    };
    // (Kim and Lee share the group changed, Ada has one, Ben's stays.)
    let one = |cube: &'static str, at: usize, level: &'static str| {
        let all = &all;
        move |db: &Database| {
            let changed = ["Crew", all[2].base.as_str()].into_iter().map(|g| {
                let mut names = vec![name(at), g.to_string()];
                if cube == "}CellSecurity_Yard" {
                    names.insert(1, "v".into());
                }
                (names, text(level))
            });
            vec![write(db, cube, changed.collect())]
        }
    };
    look(&cl, &|_| (200, 100), "as made");
    change(&cl, 1, &one("}CellSecurity_Yard", 0, "READ"));
    look(&cl, &|i| (200, if i == 3 { 100 } else { 99 }), "a cell shown");
    change(&cl, 2, &one("}ElementSecurity_Berth", 1, "NONE"));
    look(&cl, &|i| if i == 3 { (200, 100) } else { (199, 98) }, "an element hidden");
    for w in all.iter().step_by(2) {
        cl.put(1, "}ClientGroups", &[w.user, &w.extra], json!(w.extra));
    }
    cl.settle();
    let more = |i: usize| if i.is_multiple_of(2) { 100 } else { 0 };
    look(&cl, &|i| if i == 3 { (200, 100) } else { (199 + more(i), 98) }, "in the extra group");
    cl.lose(0);
    change(&cl, 0, &one("}ElementSecurity_Berth", 1, "READ"));
    change(&cl, 1, &one("}CellSecurity_Yard", 0, "NONE"));
    look(&cl, &|i| (200 + more(i), 100), "changed back after a loss");
    change(&cl, 1, &|_| vec![Op::ClearCube { cube: "}CellSecurity_Yard".into() }]);
    look(&cl, &|i| (200 + more(i), 0), "cleared");
}

/// The copy of a cube on its way to another shard has none of the cube's
/// rights: it is shown to administrators alone, and nobody else reads,
/// writes or lists it, at any node.
#[test]
fn the_copy_of_a_cube_that_is_moved_is_nobodys_to_read() {
    let cl = Cluster::start(1);
    let _ = secured(&cl);
    cl.make("Users", json!({ "Name": "dan", "Password": "pw", "Groups@odata.bind": ["Groups('DataAdmin')"] }));
    // (The second as 0.9.0-beta.27 named it: one may be left in a folder.)
    let copies = ["Moving_~Pier~0123456789abcdef", "Moving_~Pier"];
    for copy in copies {
        let made = Op::CreateCube { name: copy.into(), dimensions: vec!["R".into(), "M".into()] };
        cl.db(0).execute(vec![made]).unwrap();
        let write = || cl.db(0).write_cell(copy, &["r2".into(), "v".into()], 2.0).map_err(|e| e.to_string());
        until("the copy's cells", write);
    }
    cl.settle();
    let mdx = |of: &str| json!({ "MDX": format!("SELECT {{[R].[R].[r2]}} ON 0 FROM [{of}]") });
    let update = json!({ "Updates": [{ "Tuple": ["r2", "v"], "Value": 7 }] });
    for node in &cl.nodes {
        for user in ["kim", "ada", "dan"] {
            let as_user = |method: &str, path: &str, body: &Value| node.call((user, "pw"), method, path, body);
            for of in [copies[0], copies[1], "MOVING_~pier~0123456789ABCDEF", "moving_~PIER"] {
                let (status, text) = as_user("POST", "ExecuteMDX?$expand=Cells", &mdx(of));
                assert!((400..500).contains(&status), "{user} at {}: {status} {text}", node.id);
            }
            for copy in copies {
                let path = format!("Cubes('{copy}')/{SCHEMA_ALIAS}.UpdateCells");
                let (status, text) = as_user("POST", &path, &update);
                assert!((400..500).contains(&status), "{user} at {}: {status} {text}", node.id);
            }
            let (status, listed) = as_user("GET", "Cubes?$select=Name", &Value::Null);
            assert!(status == 200 && !listed.to_string().contains("Moving_"), "{user}: {listed}");
        }
        for copy in copies {
            assert_eq!(node.call(ADMIN, "POST", "ExecuteMDX", &mdx(copy)).0, 201);
        }
    }
}

/// A right given by a rule that reads a cube of another node goes, in a change
/// set, by the change set's own changes of that cube, through whichever node it
/// is sent: the gate shut in it refuses the write after it, and one opened in
/// it lets the write through. What it has not changed goes by the cells there.
#[test]
fn a_right_in_a_change_set_goes_by_what_the_change_set_changed() {
    let cl = Cluster::start(1);
    let _ = secured(&cl);
    let update = |cube: &str, (r, v): (&str, i64)| {
        let updates = json!([{ "Tuple": [r, "v"], "Value": v }]);
        json!({
            "id": cube, "method": "POST", "atomicityGroup": "g", "headers": { "Content-Type": "application/json" },
            "url": format!("Cubes('{cube}')/{SCHEMA_ALIAS}.UpdateCells"), "body": { "Updates": updates },
        })
    };
    let cell = |cube: &str| {
        let holder = cl.db(cl.leader(cube));
        let model = holder.model();
        let c = model.cube(cube).unwrap();
        model.read_cell(c, &model.resolve(c, &["r1".into(), "v".into()]).unwrap()).unwrap()
    };
    for (n, node) in cl.nodes.iter().enumerate() {
        for user in ["kim", "ada"] {
            let send = |gate: (&str, i64), pier: i64| {
                let requests = [update("Gate", gate), update("Pier", ("r1", pier))];
                let body = json!({ "requests": requests });
                until("the change set", || {
                    let (status, v) = node.call((user, "pw"), "POST", "$batch", &body);
                    assert_eq!(status, 200, "{v}");
                    let of = |i: usize| v["responses"][i]["status"].as_u64().unwrap();
                    if of(0) == 503 || of(1) == 503 {
                        Err(v.to_string())
                    } else {
                        Ok(([of(0), of(1)], v))
                    }
                })
            };
            let what = format!("{user} at {}", node.id);
            cl.put(n, "Gate", &["r1", "v"], json!(0));
            cl.put(n, "Pier", &["r1", "v"], json!(1));
            let (status, text) = send(("r1", 1), 5);
            assert_eq!(status, [424, 400], "{what} shuts the gate: {text}");
            assert_eq!([cell("Gate"), cell("Pier")], [0.0.into(), 1.0.into()], "{what}: nothing is done");
            cl.put(n, "Gate", &["r1", "v"], json!(1));
            // (Shut before the change set, which changes another cell of the
            // gate's cube: known where that cube is led alone.)
            let (status, text) = send(("r2", 0), 5);
            assert_eq!(status, [424, 400], "{what} finds the gate shut: {text}");
            assert_eq!(cell("Pier"), 1.0.into(), "{what}: nothing is done");
            let (status, text) = send(("r1", 0), 5);
            assert!(status.iter().all(|s| *s < 300), "{what} opens the gate: {text}");
            assert_eq!([cell("Gate"), cell("Pier")], [0.0.into(), 5.0.into()], "{what}: both are done");
        }
    }
}

/// A commit in two phases that was decided and whose node then died is
/// finished by another one: the membership and the right it wrote, and the
/// cells its shard held that another right is read from, count at the nodes
/// left, whatever they kept of the rights before.
#[test]
fn rights_changed_by_a_commit_another_node_finishes_count() {
    let mut cl = Cluster::start(3);
    let all = secured(&cl);
    for w in &all {
        let (rows, writes) = shown(false, true);
        // (Twice: what is asked again is kept.)
        for _ in 0..2 {
            cl.sees(w.user, rows, writes, "before");
        }
    }
    let db = cl.db(0).clone();
    let at = |cube: &str, names: &[&str]| {
        let model = db.model();
        let names: Vec<_> = names.iter().map(|n| (*n).into()).collect();
        model.resolve(model.cube(cube).unwrap(), &names).unwrap()
    };
    let shut = CellWrite { coords: at("Gate", &["r1", "v"]), value: 1.0.into() };
    let shard = cl.shard("Gate");
    let txid = db.prepare_without_decision("Gate", &[shut]).unwrap();
    let text = |cube: &str, names: &[&str], value: &str| Op::WriteCells {
        cube: cube.into(),
        cells: vec![CellWrite { coords: at(cube, names), value: CellValue::String(value.into()) }],
    };
    let mut ops = Vec::new();
    for w in all.iter().step_by(2) {
        ops.push(text("}ClientGroups", &[w.user, &w.extra], &w.extra));
        ops.push(text("}CellSecurity_Pier", &["r2", "v", &w.base], "READ"));
    }
    ops.push(Op::DecideTx { txid, commit: true, shards: vec![shard], uncommitted: false });
    db.execute(ops).unwrap();
    drop(db);
    cl.settle();
    assert!(cl.db(1).prepared_transactions() > 0, "it was finished before its node died");
    cl.lose(0);
    until("the commit to be finished", || match cl.db(0).prepared_transactions() + cl.db(1).prepared_transactions() {
        0 => Ok(()),
        n => Err(format!("{n} prepared")),
    });
    for (i, w) in all.iter().enumerate() {
        let (mut rows, writes) = shown(i % 2 == 0, false);
        if i != 3 {
            rows[2] = Some(Some(2));
        }
        cl.sees(w.user, rows, writes, "after");
    }
}

/// The nodes of the cluster, and where cubes lie, are changed by full
/// administrators alone: by no other administrator, no user, no session of
/// one, no application token of one, and no administrator who acts as one;
/// nor by an administrator's token once it is revoked. (Each is refused before
/// anything of the request is looked at.)
#[test]
fn the_cluster_is_changed_by_full_administrators_alone() {
    let cl = Cluster::start(3);
    let node = &cl.nodes[1];
    let made = [("dan", "DataAdmin"), ("sue", "SecurityAdmin"), ("oto", "OperationsAdmin")];
    for (user, group) in made {
        let bind = [format!("Groups('{group}')")];
        cl.make("Users", json!({ "Name": user, "Password": "pw", "Groups@odata.bind": bind }));
    }
    cl.make("Users", json!({ "Name": "kim", "Password": "pw" }));
    cl.settle();
    let actions = [
        ("saltydb.DeclareNodeLost", json!({ "Id": "c", "Preview": true })),
        ("saltydb.DeclareNodeLost", json!({ "Id": "c", "Number": 3, "Confirm": "c is lost for good" })),
        ("saltydb.DeclareNodeLost", json!({})),
        ("saltydb.AddNode", json!({ "Id": "d", "Address": "127.0.0.1:1" })),
        ("saltydb.RemoveNode", json!({ "Id": "c" })),
        ("saltydb.Rebalance", json!({ "Apply": true })),
        ("Cubes('Pier')/saltydb.MoveToShard", json!({ "Shard": (cl.shard("Pier") + 1) % 3 })),
    ];
    let before = (cl.shard("Pier"), cl.db(1).visible_catalog());
    let refused = |headers: &[(&str, &str)], who: &str| {
        for (path, body) in &actions {
            let (status, text, _) = node.send(headers, "POST", path, body);
            let code = text["error"]["code"].as_str().unwrap_or_default().to_string();
            assert!((status, code.as_str()) == (400, "63"), "{who}: {path}: {status} {text}");
        }
    };
    let token = |headers: &[(&str, &str)]| {
        let (status, made, _) =
            node.send(headers, "POST", "ActiveUser/saltydb.CreateApiToken", &json!({ "Name": "t" }));
        assert_eq!(status, 201, "{made}");
        (format!("Bearer {}", made["Token"].as_str().unwrap()), made["ID"].as_str().unwrap_or_default().to_string())
    };
    let boss = basic(ADMIN);
    for user in ["dan", "sue", "oto", "kim"] {
        let own = basic((user, "pw"));
        refused(&[("Authorization", &own)], user);
        let (bearer, _) = token(&[("Authorization", &own)]);
        refused(&[("Authorization", &bearer)], &format!("{user}, by a token"));
        let (_, _, cookie) = node.send(&[("Authorization", &bearer)], "GET", "Configuration", &Value::Null);
        refused(&[("Cookie", &cookie.unwrap())], &format!("{user}, in a token's session"));
        let act = [("Authorization", boss.as_str()), (IMPERSONATE_HEADER, user)];
        let (status, _, cookie) = node.send(&act, "GET", "Configuration", &Value::Null);
        assert_eq!(status, 200);
        refused(&[("Cookie", &cookie.unwrap())], &format!("an administrator acting as {user}, in the session"));
        refused(&act, &format!("an administrator acting as {user}"));
    }
    assert_eq!((cl.shard("Pier"), cl.db(1).model().cube("Pier").unwrap().shard()), (before.0, before.0));
    // The administrator's own token does it, and nothing once it is revoked.
    let (bearer, id) = token(&[("Authorization", &boss)]);
    let preview = &actions[0];
    let (status, told, cookie) = node.send(&[("Authorization", &bearer)], "POST", preview.0, &preview.1);
    assert!(told["error"]["code"].as_str() != Some("63") && status != 401, "{status} {told}");
    cl.move_to("Pier", (before.0 + 1) % 3);
    assert_ne!(cl.shard("Pier"), before.0);
    let (status, text, _) =
        node.send(&[("Authorization", &boss)], "POST", "ActiveUser/saltydb.RevokeApiToken", &json!({ "ID": id }));
    assert!(status < 300, "{status} {text}");
    let cookie = cookie.unwrap();
    for with in [("Authorization", bearer.as_str()), ("Cookie", cookie.as_str())] {
        for (path, body) in &actions {
            assert_eq!(node.send(&[with], "POST", path, body).0, 401, "{path}");
        }
    }
    // (The status is an operations administrator's to read.)
    let status = |user: &str| node.call((user, "pw"), "POST", "saltydb.ClusterStatus", &json!({})).0;
    assert_eq!([status("oto"), status("dan"), status("kim")], [200, 400, 400]);
}

/// Whichever node is asked, one that leads the cube's shard or not: the text
/// of its rules is for administrators and data administrators, the log of
/// the cells written for administrators, and a security administrator puts
/// nobody into `DataAdmin`, nor signs in as one who is in it.
#[test]
fn rules_logs_and_data_administrators_are_held_alike_at_every_node() {
    let cl = Cluster::start(2);
    let made = [("dan", "DataAdmin"), ("sue", "SecurityAdmin"), ("oto", "OperationsAdmin")];
    for (user, group) in made {
        let bind = [format!("Groups('{group}')")];
        cl.make("Users", json!({ "Name": user, "Password": "pw", "Groups@odata.bind": bind }));
    }
    cl.make("Users", json!({ "Name": "kim", "Password": "pw" }));
    cl.nodes[0].ok("PATCH", "Cubes('Pier')", json!({ "Rules": "['r2'] = N: 40 + 2;" }));
    cl.settle();
    let into = json!({ "Groups@odata.bind": ["Groups('DataAdmin')"] });
    for node in &cl.nodes {
        // (Asked again while the shard has no leader the node knows of.)
        let ask = |user: &str, method: &str, path: &str, body: &Value| {
            until(&format!("{method} {path}"), || match node.call((user, "pw"), method, path, body) {
                (503, v) => Err(v.to_string()),
                answer => Ok(answer),
            })
        };
        let trace = json!({ "Tuple": ["r2", "v"] });
        let trace_at = format!("Cubes('Pier')/{SCHEMA_ALIAS}.TraceCellCalculation");
        for (user, shown) in [("dan", true), ("sue", false), ("oto", false), ("kim", false)] {
            let at = format!("{user} at {}", node.id);
            let (status, cube) = ask(user, "GET", "Cubes('Pier')?$select=Name,Rules", &Value::Null);
            assert_eq!((status, cube["Rules"].is_string()), (200, shown), "{at}: {cube}");
            let (_, found) = ask(user, "GET", "ModelCubes()?$filter=contains(Rules,'40')", &Value::Null);
            assert_eq!(found["value"].as_array().unwrap().len(), usize::from(shown), "{at}: {found}");
            let (status, traced) = ask(user, "POST", &trace_at, &trace);
            assert_eq!(
                (status, &traced["Type"], &traced["Value"]),
                (201, &json!("Rule"), &json!(42)),
                "{at}: {traced}"
            );
            assert_eq!(traced["Statements"].as_array().unwrap().len(), usize::from(shown), "{at}: {traced}");
            let (status, log) = ask(user, "GET", "TransactionLogEntries", &Value::Null);
            assert_eq!((status, &log["error"]["code"]), (403, &json!("63")), "{at}: {log}");
        }
        assert_eq!(ask("oto", "GET", "AuditLogEntries?$top=1", &Value::Null).0, 200);
        let (status, refused) = ask("sue", "PATCH", "Users('kim')", &into);
        assert_eq!((status, &refused["error"]["code"]), (400, &json!("63")), "{}: {refused}", node.id);
        let (status, refused) = ask("sue", "PATCH", "Users('dan')", &json!({ "Password": "known" }));
        assert_eq!((status, &refused["error"]["code"]), (400, &json!("67")), "{}: {refused}", node.id);
    }
}

/// Whichever node is asked: a security administrator gives no group the
/// memberships to write, nor a process that changes security to run, and puts
/// nobody into a group that an administrator let write them.
#[test]
fn what_leads_to_the_administrators_is_an_administrators_to_give_at_every_node() {
    let cl = Cluster::start(2);
    cl.make("Groups", json!({ "Name": "Crew" }));
    cl.make("Users", json!({ "Name": "kim", "Password": "pw" }));
    let sue = json!({ "Name": "sue", "Password": "pw", "Groups@odata.bind": ["Groups('SecurityAdmin')"] });
    cl.make("Users", sue);
    let grants = json!({ "Name": "grants", "HasSecurityAccess": true, "PrologProcedure": "nX = 1;" });
    cl.make("Processes", grants);
    cl.make("Processes", json!({ "Name": "calls", "PrologProcedure": "ExecuteProcess('grants');" }));
    cl.cube("}CubeSecurity", &["}Cubes", "}Groups"]);
    cl.cube("}ProcessSecurity", &["}Processes", "}Groups"]);
    cl.settle();
    let write = |node: &Node, cube: &str, object: &str, value: &str| {
        let path = format!("Cubes('%7D{cube}')/{SCHEMA_ALIAS}.UpdateCells");
        let body = json!({ "Updates": [{ "Tuple": [object, "Crew"], "Value": value }] });
        let (status, said) = node.call(("sue", "pw"), "POST", &path, &body);
        (status, said["error"]["code"].as_str().unwrap_or_default().to_string())
    };
    let no = (400, "285".to_string());
    for node in &cl.nodes {
        assert_eq!(write(node, "CubeSecurity", "}ClientGroups", "WRITE"), no, "{}", node.id);
        assert_eq!(write(node, "CubeSecurity", "}ClientGroups", "READ").0, 204, "{}", node.id);
        for process in ["grants", "calls"] {
            assert_eq!(write(node, "ProcessSecurity", process, "READ"), no, "{} {process}", node.id);
        }
    }
    cl.put(1, "%7DCubeSecurity", &["}ClientGroups", "Crew"], json!("WRITE"));
    cl.settle();
    let into = json!({ "Groups@odata.bind": ["Groups('Crew')"] });
    for node in &cl.nodes {
        // (Every node has the right once it has the change of the model.)
        let (status, said) = node.call(("sue", "pw"), "PATCH", "Users('kim')", &into);
        assert_eq!((status, &said["error"]["code"]), (400, &json!("63")), "{}: {said}", node.id);
    }
}
