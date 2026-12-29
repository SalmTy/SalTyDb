//! A cluster of two nodes hosting two databases, `east` and `west`, with
//! cubes of the same names led by one node or the other: a query of the
//! other database's cube asked at either node, in the caller's sandbox or
//! with the caller's session subsets, answers as it does where the cube is
//! read on the node asked (its own database's base data and subsets), and
//! a query pushed to the node leading its cube may read the other
//! database's cubes as on one node.

use saltydb_core::config::SyncMode;
use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::config::{ClusterConfig, ClusterNode, Config, DatabaseConfig, SecurityMode};
use saltydb_server::testkit::free_port;
use saltydb_server::testkit::http::{self, Answered};
use saltydb_server::{router, Registry};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "cluster_contexts/leaks.rs"]
mod leaks;

const E: &str = "east";
const W: &str = "west";
const IDS: [&str; 3] = ["a", "b", "c"];
const ADMIN_PASSWORD: &str = "admin-pw";

/// The clusters of this binary take turns: side by side they starve each
/// other's consensus timers into elections.
static TURNS: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Node {
    registry: Arc<Registry>,
    origin: String,
    server: tokio::task::JoinHandle<()>,
    /// The user and password its requests are sent as (none: no
    /// security).
    as_user: std::sync::Mutex<Option<(String, String)>>,
    /// The sessions those opened, by database and user (a password's check
    /// takes its time on purpose).
    sessions: std::sync::Mutex<std::collections::HashMap<(String, String), String>>,
}

struct Cluster {
    _rt: tokio::runtime::Runtime,
    nodes: Vec<Node>,
    _dir: tempfile::TempDir,
    _turn: std::sync::MutexGuard<'static, ()>,
}

fn config(me: usize, dir: &Path, peers: &[u16], secured: bool) -> Config {
    let databases = [E, W]
        .iter()
        .map(|name| {
            let mut db = DatabaseConfig::in_dir(name, dir.join(IDS[me]).join(name));
            db.storage.sync_mode = SyncMode::Never;
            if secured {
                db.security.mode = SecurityMode::Basic;
                db.security.admin_password = ADMIN_PASSWORD.into();
                db.security.password_minimum_length = 0;
                db.security.trust_users_of = vec![if *name == E { W } else { E }.into()];
            }
            db
        })
        .collect();
    let cluster = Some(ClusterConfig {
        node_id: IDS[me].into(),
        catalog_node: "a".into(),
        secret: saltydb_server::testkit::cluster_secret().into(),
        replicas: 1,
        nodes: (0..peers.len())
            .map(|i| ClusterNode {
                id: IDS[i].into(),
                address: format!("127.0.0.1:{}", peers[i]),
                shards: vec![],
                failure_domain: None,
            })
            .collect(),
        ..Default::default()
    });
    Config { databases, cluster, ..Config::default() }
}

fn retry<T>(what: &str, mut f: impl FnMut() -> Result<T, String>) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match f() {
            Ok(v) => return v,
            Err(e) if Instant::now() < deadline => {
                let _ = e;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => panic!("{what}: {e}"),
        }
    }
}

impl Cluster {
    fn start(secured: bool) -> Cluster {
        Cluster::of(2, secured)
    }

    fn of(nodes: usize, secured: bool) -> Cluster {
        Cluster::on(nodes, secured, 512)
    }

    /// `of`, the nodes' requests on `threads` threads together.
    fn on(nodes: usize, secured: bool, threads: usize) -> Cluster {
        let turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .max_blocking_threads(threads)
            .thread_keep_alive(Duration::from_secs(600))
            .enable_all()
            .build()
            .unwrap();
        let peers: Vec<u16> = (0..nodes).map(|_| free_port()).collect();
        let nodes = (0..nodes)
            .map(|me| {
                let registry = Arc::new(Registry::open(&config(me, dir.path(), &peers, secured)).unwrap());
                retry("the cluster node", || registry.start_cluster().map_err(|e| e.to_string()));
                saltydb_server::testkit::node_started(&registry);
                let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
                let port = listener.local_addr().unwrap().port();
                listener.set_nonblocking(true).unwrap();
                let reg = registry.clone();
                let server = rt.spawn(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    axum::serve(listener, router(reg)).await.unwrap();
                });
                let as_user = secured.then(|| ("admin".to_string(), ADMIN_PASSWORD.to_string()));
                Node {
                    registry,
                    origin: format!("http://127.0.0.1:{port}"),
                    server,
                    as_user: as_user.into(),
                    sessions: Default::default(),
                }
            })
            .collect();
        Cluster { _rt: rt, nodes, _dir: dir, _turn: turn }
    }

    fn n(&self, i: usize) -> &Node {
        &self.nodes[i]
    }

    /// The node that leads `cube` of `db`, and the other one.
    fn leader_of(&self, db: &str, cube: &str) -> (usize, usize) {
        let i = retry("a leader of the cube", || {
            (0..2)
                .find(|&i| {
                    let d = self.nodes[i].registry.get(db).unwrap();
                    d.model().cube(cube).is_ok_and(|c| d.serves_reads(c))
                })
                .ok_or_else(|| format!("no node leads {db}.{cube}"))
        });
        (i, 1 - i)
    }

    /// Both nodes at the same catalog position in both databases.
    fn settle(&self) {
        retry("catalog replication", || {
            for db in [E, W] {
                let lsn = |i: usize| self.nodes[i].registry.get(db).unwrap().visible_catalog();
                if lsn(0) != lsn(1) {
                    return Err(format!("{db}: {} and {}", lsn(0), lsn(1)));
                }
            }
            Ok(())
        });
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        for n in self.nodes.drain(..) {
            n.server.abort();
            n.registry.shutdown();
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

impl Node {
    fn call(&self, db: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
        let url = format!("{}/{db}/api/v1/{path}", self.origin);
        let text = (!body.is_null()).then(|| body.to_string());
        let who = self.as_user.lock().unwrap().clone();
        let of = who.as_ref().map(|(u, _)| (db.to_string(), u.clone()));
        let session = of.as_ref().and_then(|of| self.sessions.lock().unwrap().get(of).cloned());
        let auth = who.map(|(u, pw)| basic(&u, &pw));
        let mut headers = vec![("Content-Type", "application/json")];
        match (&session, &auth) {
            (Some(session), _) => headers.push(("Cookie", session)),
            (None, Some(auth)) => headers.push(("Authorization", auth)),
            _ => {}
        }
        let r = http::send(method, &url, &headers, text.as_deref().map(str::as_bytes))
            .unwrap_or_else(|e| panic!("{method} {path}: {e}"));
        let status = r.code();
        if let (Some(of), Some(opened)) = (of, r.header("Set-Cookie").and_then(|c| c.split(';').next())) {
            self.sessions.lock().unwrap().insert(of, opened.to_string());
        }
        let text = r.into_string().unwrap_or_default();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    /// A change, sent again while the catalog or a shard has no leader yet
    /// or did not confirm it (a moment after the nodes started).
    #[track_caller]
    fn ok(&self, db: &str, method: &str, path: &str, body: Value) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let (s, v) = self.call(db, method, path, body.clone());
            if s < 300 {
                return v;
            }
            assert!(s == 503 && Instant::now() < deadline, "{db} {method} {path}: {s} {v}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The values of a query's cells asked at `db`, with a query string
    /// prefix (`!sandbox=S&`).
    #[track_caller]
    fn values(&self, db: &str, query: &str, mdx: &str) -> Vec<Value> {
        let (s, v) =
            self.call(db, "POST", &format!("ExecuteMDX?{query}$expand=Cells($select=Value)"), json!({ "MDX": mdx }));
        assert_eq!(s, 201, "{db} {query}: {mdx}: {v}");
        v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect()
    }

    /// The member names of the rows of a query asked at `db`.
    #[track_caller]
    fn rows(&self, db: &str, mdx: &str) -> Vec<String> {
        let (s, v) = self.call(
            db,
            "POST",
            "ExecuteMDX?$expand=Axes($expand=Tuples($expand=Members($select=Name)))",
            json!({ "MDX": mdx }),
        );
        assert_eq!(s, 201, "{db}: {mdx}: {v}");
        v["Axes"][1]["Tuples"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["Members"][0]["Name"].as_str().unwrap().to_string())
            .collect()
    }
}

fn basic(user: &str, password: &str) -> String {
    use base64::Engine;
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}")))
}

fn dimension(name: &str, leaves: &[&str]) -> Value {
    let mut els: Vec<Value> = leaves.iter().map(|e| json!({ "Name": e, "Type": "Numeric" })).collect();
    els.push(json!({ "Name": "Tot", "Type": "Consolidated" }));
    let edges: Vec<Value> =
        leaves.iter().map(|e| json!({ "ParentName": "Tot", "ComponentName": e, "Weight": 1.0 })).collect();
    json!({ "Name": name, "Hierarchies": [{ "Name": name, "Elements": els, "Edges": edges }] })
}

/// In each database R (r1, r2, r3 under Tot) and M (v), and cubes C0 and
/// C1 of R x M (C0 led by one node, C1 by the other); v of r_k is k in
/// east and 100 k in west, in both cubes, plus 10 in C1.
fn model() -> Cluster {
    model_of(false)
}

fn model_of(secured: bool) -> Cluster {
    model_on(Cluster::start(secured))
}

fn model_on(cl: Cluster) -> Cluster {
    let a = cl.n(0);
    for db in [E, W] {
        a.ok(db, "POST", "Dimensions", dimension("R", &["r1", "r2", "r3"]));
        a.ok(db, "POST", "Dimensions", dimension("M", &["v"]));
        for cube in ["C0", "C1"] {
            a.ok(
                db,
                "POST",
                "Cubes",
                json!({ "Name": cube, "Dimensions@odata.bind": ["Dimensions('R')", "Dimensions('M')"] }),
            );
        }
    }
    cl.settle();
    // (C1 moved to the other shard where both landed on one: with
    // security, the control cubes take shards too.)
    for db in [E, W] {
        let shard = |cube: &str| a.registry.get(db).unwrap().model().cube(cube).unwrap().shard();
        if shard("C0") == shard("C1") {
            a.ok(db, "POST", "Cubes('C1')/saltydb.MoveToShard", json!({ "Shard": 1 - shard("C0") }));
            retry("the move", || {
                let staged = |n: &Node| saltydb_core::staging_of(&n.registry.get(db).unwrap().model(), "C1");
                let moving = cl.nodes.iter().any(|n| !staged(n).is_empty());
                if moving {
                    Err("moving".into())
                } else {
                    Ok(())
                }
            });
        }
    }
    cl.settle();
    for (db, scale) in [(E, 1), (W, 100)] {
        for (cube, plus) in [("C0", 0), ("C1", 10)] {
            for k in 1..=3 {
                put(a, db, cube, &format!("r{k}"), "", json!(k * scale + plus));
            }
        }
    }
    let (e0, _) = cl.leader_of(E, "C0");
    let (e1, _) = cl.leader_of(E, "C1");
    let (w0, _) = cl.leader_of(W, "C0");
    let (w1, _) = cl.leader_of(W, "C1");
    assert!(e0 != e1 && w0 != w1, "C0 and C1 of each database are led by other nodes");
    cl
}

/// Two cubes of east on two shards, led by two nodes: `cube` is moved where
/// it landed on the shard of `beside`.
fn set_apart(cl: &Cluster, cube: &str, beside: &str) {
    let shard = |n: &Node, cube: &str| n.registry.get(E).unwrap().model().cube(cube).map(|c| c.shard()).ok();
    if shard(cl.n(0), cube) == shard(cl.n(0), beside) {
        let to = 1 - shard(cl.n(0), beside).unwrap();
        cl.n(0).ok(E, "POST", &format!("Cubes('{cube}')/saltydb.MoveToShard"), json!({ "Shard": to }));
        retry("the move in every catalog", || {
            cl.nodes.iter().all(|n| shard(n, cube) == Some(to)).then_some(()).ok_or_else(|| "moving".into())
        });
        cl.settle();
    }
}

fn put(n: &Node, db: &str, cube: &str, r: &str, query: &str, value: Value) {
    n.ok(
        db,
        "POST",
        &format!("Cubes('{cube}')/{SCHEMA_ALIAS}.Update{query}"),
        json!({ "Cells": [{ "Tuple": [r, "v"] }], "Value": value }),
    );
}

fn grid(from: &str) -> String {
    format!("SELECT {{[M].[M].[v]}} ON 0, {{[R].[R].[r1], [R].[R].[r2], [R].[R].[Tot]}} ON 1 FROM {from}")
}

fn nums(v: &[i64]) -> Vec<Value> {
    v.iter().map(|v| json!(v)).collect()
}

/// Two changes of the cluster's nodes made at once through two nodes, one of
/// which got into one database's catalog first and the other into the
/// other's, are brought together by asking for one of them again. (Each
/// catalog refuses the other's change, which has the counter of its own.)
#[test]
fn two_changes_that_crossed_in_two_databases_are_brought_together() {
    let cl = Cluster::of(3, false);
    let a = cl.n(0);
    let db = |name: &str| a.registry.get(name).unwrap().clone();
    let mut m = a.registry.cluster().unwrap().membership();
    m.next += 1;
    let mut without_c = m.clone();
    without_c.nodes.retain(|n| n.name != "c");
    without_c.shards.iter_mut().filter(|on| **on == [3]).for_each(|on| *on = vec![1]);
    for (name, m) in [(W, &m), (E, &without_c)] {
        retry("the change", || {
            db(name)
                .execute(vec![saltydb_core::Op::SetClusterMembership { membership: m.clone() }])
                .map_err(|e| e.to_string())
        });
    }
    let (s, body) = a.call(E, "POST", "saltydb.RemoveNode", json!({ "Id": "c" }));
    assert_eq!(s, 204, "{body}");
    let left = [E, W].map(|name| db(name).model().cluster.clone().unwrap());
    assert_eq!(left[0], left[1]);
    assert_eq!(left[0].nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["a", "b"]);
}

/// A change of the cluster's nodes that was recorded in one database's
/// catalog and not in the other's (the node asked died, or the other's had no
/// leader) does not keep the next one from being made. (The second database
/// was two steps behind the change then, and refused it for good: no node
/// could be added or removed any more.)
#[test]
fn a_node_is_removed_after_a_change_that_one_database_has_only() {
    let cl = Cluster::of(3, false);
    let a = cl.n(0);
    let db = |name: &str| a.registry.get(name).unwrap().clone();
    let record = |name: &str, m: &saltydb_core::config::ClusterMembership| {
        retry("the change", || {
            db(name)
                .execute(vec![saltydb_core::Op::SetClusterMembership { membership: m.clone() }])
                .map_err(|e| e.to_string())
        });
    };
    let mut m = a.registry.cluster().unwrap().membership();
    m.next += 1;
    for name in [E, W] {
        record(name, &m);
    }
    let mut without_c = m.clone();
    without_c.next += 1;
    without_c.nodes.retain(|n| n.name != "c");
    without_c.shards.iter_mut().filter(|on| **on == [3]).for_each(|on| *on = vec![1]);
    record(E, &without_c);
    let (s, body) = a.call(E, "POST", "saltydb.RemoveNode", json!({ "Id": "b" }));
    assert_eq!(s, 204, "{body}");
    for name in [E, W] {
        let left = db(name).model().cluster.clone().unwrap();
        assert_eq!(left.nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["a"], "{name}");
        a.ok(name, "POST", "Dimensions", dimension("After", &["x"]));
    }
}

/// West's cubes, asked at east on each node, by a query the node runs
/// itself and one it pushes to the other node: west's values every time,
/// and east's own cubes east's.
#[test]
fn the_other_databases_cubes_read_at_either_node_are_its_own() {
    let cl = model();
    for i in 0..2 {
        let n = cl.n(i);
        for _ in 0..2 {
            assert_eq!(n.values(E, "", &grid("[west].[C0]")), nums(&[100, 200, 600]), "node {}", IDS[i]);
            assert_eq!(n.values(E, "", &grid("[west].[C1]")), nums(&[110, 210, 630]), "node {}", IDS[i]);
            assert_eq!(n.values(E, "", &grid("[C0]")), nums(&[1, 2, 6]), "node {}", IDS[i]);
            assert_eq!(n.values(E, "", &grid("[C1]")), nums(&[11, 12, 36]), "node {}", IDS[i]);
            assert_eq!(n.values(W, "", &grid("[east].[C1]")), nums(&[11, 12, 36]), "node {}", IDS[i]);
        }
    }
    // Written in west through the node that does not lead the cube: read
    // so at once from east on both nodes.
    let (_, other) = cl.leader_of(W, "C1");
    put(cl.n(other), W, "C1", "r1", "", json!(1000));
    for i in 0..2 {
        assert_eq!(cl.n(i).values(E, "", &grid("[west].[C1]")), nums(&[1000, 210, 1520]), "node {}", IDS[i]);
    }
}

/// West's cubes asked in a change set of east that has changed east's cubes of
/// the same names are west's at every node, by whichever node they are led:
/// their values, a cell of theirs in a formula, and which of their cells a
/// rule gives, where that goes by another cube.
#[test]
fn a_change_set_reads_the_other_databases_cubes_as_they_are() {
    let cl = model();
    let rule = "['r1'] = N: IF(DB('C0', 'r2', !M) = 200, STET, 1);";
    cl.n(0).ok(W, "PATCH", "Cubes('C1')", json!({ "Rules": rule }));
    cl.settle();
    let write = |cube: &str, v: i64| {
        let updates = json!([{ "Tuple": ["r1", "v"], "Value": v }, { "Tuple": ["r2", "v"], "Value": v }]);
        (format!("Cubes('{cube}')/{SCHEMA_ALIAS}.UpdateCells"), json!({ "Updates": updates }))
    };
    let ask = |mdx: String| ("ExecuteMDX?$expand=Cells($select=Value,RuleDerived)".to_string(), json!({ "MDX": mdx }));
    let there = "WITH MEMBER [M].[M].[There] AS [west].[C1].([M].[M].[v]) \
         SELECT {[M].[M].[There]} ON 0, {[R].[R].[r1], [R].[R].[Tot]} ON 1 FROM [C0]";
    for (i, n) in cl.nodes.iter().enumerate() {
        let sent =
            [write("C0", 7), write("C1", 8), ask(grid("[west].[C0]")), ask(grid("[west].[C1]")), ask(there.into())];
        let requests: Vec<Value> = sent
            .into_iter()
            .enumerate()
            .map(|(k, (url, body))| {
                json!({
                    "id": k.to_string(), "method": "POST", "atomicityGroup": "g", "url": url, "body": body,
                    "headers": { "Content-Type": "application/json" },
                })
            })
            .collect();
        let v = n.ok(E, "POST", "$batch", json!({ "requests": requests }));
        let cells = |k: usize, what: &str| -> Vec<Value> {
            let of = &v["responses"][k];
            assert_eq!(of["status"], 201, "node {}: {of}", IDS[i]);
            of["body"]["Cells"].as_array().unwrap().iter().map(|c| c[what].clone()).collect()
        };
        assert_eq!(cells(2, "Value"), nums(&[100, 200, 600]), "node {}", IDS[i]);
        assert_eq!(cells(3, "Value"), nums(&[110, 210, 630]), "node {}", IDS[i]);
        assert!(cells(3, "RuleDerived").iter().all(|r| *r == false), "node {}", IDS[i]);
        assert_eq!(cells(4, "Value"), nums(&[110, 630]), "node {}", IDS[i]);
    }
}

/// A sandbox of the same name in both databases, with other values: a
/// query of west's cube asked at east in east's sandbox reads west's base
/// data, on whichever node leads the cube (as a query of another
/// database's cube on one node does); east's own cube reads east's
/// sandbox.
#[test]
fn a_query_of_the_other_databases_cube_in_a_sandbox_reads_its_base_data_on_every_node() {
    let cl = model();
    let a = cl.n(0);
    for db in [E, W] {
        a.ok(db, "POST", "Sandboxes", json!({ "Name": "S" }));
    }
    cl.settle();
    for (db, value) in [(E, 7), (W, 7000)] {
        for cube in ["C0", "C1"] {
            put(a, db, cube, "r2", "?!sandbox=S", json!(value));
        }
    }
    for i in 0..2 {
        let n = cl.n(i);
        for cube in ["C0", "C1"] {
            let plus = if cube == "C1" { 10 } else { 0 };
            assert_eq!(
                n.values(E, "!sandbox=S&", &grid(&format!("[west].[{cube}]"))),
                nums(&[100 + plus, 200 + plus, 600 + 3 * plus]),
                "west's {cube} from east's sandbox at node {}",
                IDS[i]
            );
            assert_eq!(
                n.values(E, "!sandbox=S&", &grid(&format!("[{cube}]"))),
                nums(&[1 + plus, 7, 7 + 3 + 1 + 2 * plus]),
                "east's {cube} in its sandbox at node {}",
                IDS[i]
            );
            assert_eq!(
                n.values(W, "!sandbox=S&", &grid(&format!("[{cube}]"))),
                nums(&[100 + plus, 7000, 7000 + 300 + 100 + 2 * plus]),
                "west's {cube} in its sandbox at node {}",
                IDS[i]
            );
        }
    }
}

/// A session subset of east and a public subset of the same name of west:
/// a query of west's cube asked at east uses west's subset on every node,
/// whichever node leads the cube.
#[test]
fn a_session_subset_is_not_used_by_a_query_of_the_other_databases_cube_on_any_node() {
    let cl = model();
    let a = cl.n(0);
    a.ok(W, "POST", "Dimensions('R')/Hierarchies('R')/Subsets", json!({ "Name": "X", "Expression": "{[R].[R].[r2]}" }));
    cl.settle();
    let set = format!("{{{}([R].[R], \"X\")}}", saltydb_core::compat::SUBSET_TO_SET);
    for i in 0..2 {
        let n = cl.n(i);
        // (A request without a session: the subset is the caller's, at this node.)
        n.ok(
            E,
            "POST",
            &format!("Dimensions('R')/Hierarchies('R')/{SCHEMA_ALIAS}.CreateSessionSubset"),
            json!({ "Subset": { "Name": "X", "Expression": "{[R].[R].[r1]}" } }),
        );
        for cube in ["C0", "C1"] {
            let here = format!("SELECT {{[M].[M].[v]}} ON 0, {set} ON 1 FROM [{cube}]");
            assert_eq!(n.rows(E, &here), ["r1"], "east's {cube} at node {}", IDS[i]);
            let there = here.replace(&format!("[{cube}]"), &format!("[west].[{cube}]"));
            assert_eq!(n.rows(E, &there), ["r2"], "west's {cube} from east at node {}", IDS[i]);
            assert_eq!(n.rows(W, &here), ["r2"], "west's {cube} at node {}", IDS[i]);
        }
    }
}

/// A query of east's cube, led by either node, whose calculated member
/// reads west's cube of the same name and another one: the answer on both
/// nodes is that of one node (the node leading east's cube reads west's
/// cubes, wherever they are led).
#[test]
fn a_query_pushed_to_another_node_reads_the_other_databases_cubes() {
    let cl = model();
    for cube in ["C0", "C1"] {
        let mdx = format!(
            "WITH MEMBER [M].[M].[There] AS [west].[{cube}].([M].[M].[v]) \
             MEMBER [M].[M].[Other] AS [west].[{}].([M].[M].[v]) \
             SELECT {{[M].[M].[v], [M].[M].[There], [M].[M].[Other]}} ON 0, \
             {{[R].[R].[r1], [R].[R].[Tot]}} ON 1 FROM [{cube}]",
            if cube == "C0" { "C1" } else { "C0" }
        );
        let (p, q) = if cube == "C0" { (0, 10) } else { (10, 0) };
        let want = nums(&[1 + p, 100 + p, 100 + q, 6 + 3 * p, 600 + 3 * p, 600 + 3 * q]);
        for i in 0..2 {
            for _ in 0..2 {
                assert_eq!(cl.n(i).values(E, "", &mdx), want, "east's {cube} at node {}", IDS[i]);
            }
        }
    }
}

/// East's and west's cubes of one name read in turns at both nodes, each
/// after the other was written: no answer is the other database's, or
/// the answer before the write.
#[test]
fn cubes_of_one_name_in_both_databases_read_in_turns_after_writes() {
    let cl = model();
    for round in 1..=3i64 {
        let (w, _) = cl.leader_of(W, "C1");
        put(cl.n(1 - w), W, "C1", "r3", "", json!(round * 1000));
        let (e, _) = cl.leader_of(E, "C1");
        put(cl.n(e), E, "C1", "r3", "", json!(round));
        for i in 0..2 {
            let n = cl.n(i);
            assert_eq!(n.values(E, "", &grid("[C1]")), nums(&[11, 12, 23 + round]), "round {round} node {}", IDS[i]);
            assert_eq!(
                n.values(W, "", &grid("[C1]")),
                nums(&[110, 210, 320 + round * 1000]),
                "round {round} node {}",
                IDS[i]
            );
            assert_eq!(
                n.values(E, "", &grid("[west].[C1]")),
                nums(&[110, 210, 320 + round * 1000]),
                "round {round} node {}",
                IDS[i]
            );
            assert_eq!(
                n.values(W, "", &grid("[east].[C1]")),
                nums(&[11, 12, 23 + round]),
                "round {round} node {}",
                IDS[i]
            );
        }
    }
}

/// With security, user u of both databases (west trusts east's users), of
/// group G given READ on east's cubes and on west's C1 alone: a query of
/// east's cube whose calculated member reads west's C1, and one reading
/// west's C0, answer alike at both nodes, whichever node leads east's cube:
/// west's C1 read as u, west's C0 refused; west's C1 refused once u's
/// right there is taken back.
#[test]
fn a_query_pushed_to_another_node_reads_the_other_databases_cubes_as_its_user_there() {
    let cl = model_of(true);
    let a = cl.n(0);
    for db in [E, W] {
        a.ok(db, "POST", "Groups", json!({ "Name": "G" }));
        a.ok(db, "POST", "Users", json!({ "Name": "u", "Password": "pw", "Groups@odata.bind": ["Groups('G')"] }));
        a.ok(db, "POST", "Cubes", json!({ "Name": "}CubeSecurity", "Dimensions@odata.bind": ["Dimensions('}Cubes')", "Dimensions('}Groups')"] }));
    }
    let grant = |db: &str, cube: &str, level: &str| {
        a.ok(
            db,
            "POST",
            &format!("Cubes('%7DCubeSecurity')/{SCHEMA_ALIAS}.Update"),
            json!({ "Cells": [{ "Tuple": [cube, "G"] }], "Value": level }),
        );
    };
    grant(E, "C0", "READ");
    grant(E, "C1", "READ");
    grant(W, "C1", "READ");
    cl.settle();
    for n in &cl.nodes {
        *n.as_user.lock().unwrap() = Some(("u".into(), "pw".into()));
    }
    let query = |cube: &str, there: &str| {
        format!(
            "WITH MEMBER [M].[M].[There] AS [west].[{there}].([M].[M].[v]) \
             SELECT {{[M].[M].[v], [M].[M].[There]}} ON 0, {{[R].[R].[r2]}} ON 1 FROM [{cube}]"
        )
    };
    for cube in ["C0", "C1"] {
        let plus = if cube == "C1" { 10 } else { 0 };
        for i in 0..2 {
            let n = cl.n(i);
            assert_eq!(n.values(E, "", &query(cube, "C1")), nums(&[2 + plus, 210]), "east's {cube} at node {}", IDS[i]);
            let (s, v) = n.call(E, "POST", "ExecuteMDX", json!({ "MDX": query(cube, "C0") }));
            assert_eq!(s, 400, "west's C0 for u, from east's {cube} at node {}: {v}", IDS[i]);
        }
    }
    *a.as_user.lock().unwrap() = Some(("admin".into(), ADMIN_PASSWORD.into()));
    grant(W, "C1", "NONE");
    cl.settle();
    *a.as_user.lock().unwrap() = Some(("u".into(), "pw".into()));
    for cube in ["C0", "C1"] {
        for i in 0..2 {
            let (s, v) = cl.n(i).call(E, "POST", "ExecuteMDX", json!({ "MDX": query(cube, "C1") }));
            assert_eq!(s, 400, "west's C1 taken back, from east's {cube} at node {}: {v}", IDS[i]);
        }
    }
}

/// The ID of a cellset of `mdx` made at `db` on `n`.
fn cellset(n: &Node, db: &str, mdx: &str) -> String {
    n.ok(db, "POST", "ExecuteMDX?$select=ID", json!({ "MDX": mdx }))["ID"].as_str().unwrap().to_string()
}

/// Cellsets of east's and west's C1 made at east on both nodes (by a query
/// the node runs itself or one it pushes to the other node), written
/// through at the node that made them: each value lands in its own
/// database's cube and is read so at both nodes; the other database's
/// cube of the name is left as it was.
#[test]
fn values_written_through_cellsets_of_either_database_land_in_its_cube_on_every_node() {
    let cl = model();
    let rows = "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1], [R].[R].[r2]} ON 1 FROM ";
    // r2 of east's and of west's C1.
    let (mut east, mut west) = (12, 210);
    for (i, (from, value)) in
        [(0, ("[C1]", 50)), (0, ("[west].[C1]", 5000)), (1, ("[C1]", 60)), (1, ("[west].[C1]", 6000))]
    {
        let n = cl.n(i);
        let id = cellset(n, E, &format!("{rows}{from}"));
        let (s, v) = n.call(E, "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 1, "Value": value }]));
        assert_eq!(s, 204, "{from} at node {}: {v}", IDS[i]);
        if from == "[C1]" {
            east = value;
        } else {
            west = value;
        }
        for j in 0..2 {
            assert_eq!(
                cl.n(j).values(E, "", &format!("{rows}[C1]")),
                nums(&[11, east]),
                "after {from} at node {}",
                IDS[i]
            );
            assert_eq!(
                cl.n(j).values(W, "", &format!("{rows}[C1]")),
                nums(&[110, west]),
                "after {from} at node {}",
                IDS[i]
            );
        }
    }
}

/// A cellset of west's C1 made at east, read again at the node that made
/// it with its members' attributes, parents and children: west's, at
/// both nodes (one ran the query, the other pushed it), and again after
/// east's dimension of the name was given other attribute values.
#[test]
fn members_of_a_cellset_of_the_other_databases_cube_are_its_own_on_every_node() {
    let cl = model();
    let a = cl.n(0);
    for (db, label) in [(E, "east"), (W, "west")] {
        a.ok(
            db,
            "POST",
            "Dimensions('R')/Hierarchies('R')/ElementAttributes",
            json!({ "Name": "Label", "Type": "String" }),
        );
        cl.settle();
        for r in ["r1", "r2"] {
            a.ok(
                db,
                "POST",
                &format!("Cubes('%7DElementAttributes_R')/{SCHEMA_ALIAS}.Update"),
                json!({ "Cells": [{ "Tuple": [r, "Label"] }], "Value": format!("{label} {r}") }),
            );
        }
    }
    let mdx = "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1], [R].[R].[r2]} ON 1 FROM [west].[C1]";
    let expand = "Axes($expand=Tuples($expand=Members($select=Name,Attributes/Label;$expand=Parent($select=Name))))";
    let read = |n: &Node, id: &str| -> Vec<String> {
        let v = n.ok(E, "GET", &format!("Cellsets('{id}')?$expand={expand}"), Value::Null);
        v["Axes"][1]["Tuples"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                let m = &t["Members"][0];
                format!("{}|{}|{}", m["Name"].as_str().unwrap(), m["Attributes"]["Label"], m["Parent"]["Name"])
            })
            .collect()
    };
    let want = ["r1|\"west r1\"|\"Tot\"", "r2|\"west r2\"|\"Tot\""];
    for i in 0..2 {
        let n = cl.n(i);
        let id = cellset(n, E, mdx);
        assert_eq!(read(n, &id), want, "node {}", IDS[i]);
        a.ok(
            E,
            "POST",
            &format!("Cubes('%7DElementAttributes_R')/{SCHEMA_ALIAS}.Update"),
            json!({ "Cells": [{ "Tuple": ["r1", "Label"] }], "Value": format!("east again {i}") }),
        );
        cl.settle();
        assert_eq!(read(n, &id), want, "node {} after east's attribute changed", IDS[i]);
    }
}

/// A cell of a cube led by another node where members of two hierarchies
/// meet, and an aggregate a rule reads there: that cube's rules apply to the
/// total, as on one node. (The leaves' ruled cells were added up, or this
/// node's own copy of the cube, which holds nothing, was read.) So the same
/// query answers alike on every node, wherever the cubes are.
#[test]
fn totals_made_for_a_query_in_a_cube_led_by_another_node() {
    let cl = Cluster::start(false);
    let nodes = &cl.nodes;
    // P: T(X(a b) Y(c d)) and, in hierarchy Alt, N(a b c d).
    let hierarchy = |name: &str, totals: &[(&str, &[&str])]| {
        let leaves = ["a", "b", "c", "d"].map(|l| json!({ "Name": l }));
        let above = totals.iter().map(|(t, _)| json!({ "Name": t, "Type": "Consolidated" }));
        let edge = |t: &str, c: &str| json!({ "ParentName": t, "ComponentName": c });
        let edges: Vec<Value> = totals.iter().flat_map(|(t, kids)| kids.iter().map(|k| edge(t, k))).collect();
        json!({ "Name": name, "Elements": above.chain(leaves).collect::<Vec<_>>(), "Edges": edges })
    };
    let p = hierarchy("P", &[("T", &["X", "Y"]), ("X", &["a", "b"]), ("Y", &["c", "d"])]);
    let alt = hierarchy("Alt", &[("N", &["a", "b", "c", "d"])]);
    // And in Dif, Net(a -b 2c).
    let edge = |c: &str, w: f64| json!({ "ParentName": "Net", "ComponentName": c, "Weight": w });
    let mut dif = hierarchy("Dif", &[("Net", &[])]);
    dif["Edges"] = json!([edge("a", 1.0), edge("b", -1.0), edge("c", 2.0)]);
    nodes[0].ok(E, "POST", "Dimensions", json!({ "Name": "P", "Hierarchies": [p, alt, dif] }));
    nodes[0].ok(E, "POST", "Dimensions", dimension("K", &["p", "q", "r", "z"]));
    // E reads R; R has a ratio; U is as R and has no rules.
    for name in ["E", "R", "U"] {
        let of = json!({ "Name": name, "Dimensions@odata.bind": ["Dimensions('P')", "Dimensions('K')"] });
        nodes[0].ok(E, "POST", "Cubes", of);
    }
    nodes[0].ok(E, "PATCH", "Cubes('R')", json!({ "Rules": "['r'] = ['p'] \\ ['q'];" }));
    nodes[0].ok(
        E,
        "PATCH",
        "Cubes('E')",
        json!({ "Rules": "['z'] = C: DB('R', !P, 'r');\n['p'] = C: DB('U', !P, 'p');" }),
    );
    let cell = |p: &str, k: &str, v: f64| json!({ "Tuple@odata.bind": [format!("Dimensions('P')/Hierarchies('P')/Elements('{p}')"), format!("Dimensions('K')/Hierarchies('K')/Elements('{k}')")], "Value": v });
    let mut updates = Vec::new();
    for (e, p, q) in [("a", 1.0, 1.0), ("b", 5.0, 2.0), ("c", 9.0, 3.0), ("d", 6.0, 1.0)] {
        updates.extend([cell(e, "p", p), cell(e, "q", q)]);
    }
    for name in ["R", "U"] {
        let path = format!("Cubes('{name}')/{}.UpdateCells", SCHEMA_ALIAS);
        nodes[0].ok(E, "POST", &path, json!({ "Updates": updates }));
    }
    // E on another shard than the two it reads.
    let shard = |c: &str| nodes[0].registry.get(E).unwrap().model().cube(c).unwrap().shard();
    let e = shard("E");
    let other = (e + 1) % nodes[0].registry.get(E).unwrap().shard_count();
    for name in ["R", "U"] {
        if shard(name) == e {
            nodes[0].ok(E, "POST", &format!("Cubes('{name}')/saltydb.MoveToShard"), json!({ "Shard": other }));
        }
    }
    retry("the cubes on other shards in every catalog", || {
        let there = |n: &Node| {
            let model = n.registry.get(E).unwrap().model();
            ["R", "U"].iter().all(|c| model.cube(c).is_ok_and(|c| c.shard() != e))
        };
        nodes.iter().all(there).then_some(()).ok_or_else(|| "moving".into())
    });
    cl.settle();
    // X and N: 6 to 3 (the leaves' ratios add up to 3.5); Y and N: 15 to 4
    // (to 9).
    let rows = "{([P].[P].[X],[P].[Alt].[N]),([P].[P].[Y],[P].[Alt].[N])}";
    for n in nodes {
        for (x, want) in [
            ("[R].([K].[K].[r])", [json!(2), json!(3.75)]),
            ("[U].([K].[K].[p])", [json!(6), json!(15)]),
            ("[K].[K].[z] + 0", [json!(2), json!(3.75)]),
            ("[K].[K].[p] + 0", [json!(6), json!(15)]),
        ] {
            let q = format!("WITH MEMBER [K].[K].[x] AS {x} SELECT {{[K].[K].[x]}} ON 0, {rows} ON 1 FROM [E]");
            assert_eq!(n.values(E, "", &q), want, "{} {q}", n.origin);
        }
        let own = format!("SELECT {{[K].[K].[r]}} ON 0, {rows} ON 1 FROM [R]");
        assert_eq!(n.values(E, "", &own), [json!(2), json!(3.75)], "{}", n.origin);
        // By weights: a and -b, -4 to -1 (the leaves' ratios give 1 - 2.5);
        // 2c, 18 to 6; b itself at -1, -5 to -2, a leaf's cell, which the
        // rules of E for totals do not give.
        let rows = "{([P].[P].[X],[P].[Dif].[Net]),([P].[P].[Y],[P].[Dif].[Net]),([P].[P].[b],[P].[Dif].[Net])}";
        for (x, want) in [
            ("[R].([K].[K].[r])", [json!(4), json!(3), json!(2.5)]),
            ("[U].([K].[K].[p])", [json!(-4), json!(18), json!(-5)]),
            ("[K].[K].[z] + 0", [json!(4), json!(3), Value::Null]),
            ("[K].[K].[p] + 0", [json!(-4), json!(18), Value::Null]),
        ] {
            let q = format!("WITH MEMBER [K].[K].[x] AS {x} SELECT {{[K].[K].[x]}} ON 0, {rows} ON 1 FROM [E]");
            assert_eq!(n.values(E, "", &q), want, "{} {q}", n.origin);
        }
        let own = format!("SELECT {{[K].[K].[r]}} ON 0, {rows} ON 1 FROM [R]");
        assert_eq!(n.values(E, "", &own), [json!(4), json!(3), json!(2.5)], "{}", n.origin);
        // An aggregate made for the query, read by E's rule.
        let q = "WITH MEMBER [P].[P].[both] AS Aggregate({[P].[P].[a],[P].[P].[b]}) SELECT {[K].[K].[z]} ON 0, {[P].[P].[both]} ON 1 FROM [E]";
        assert_eq!(n.values(E, "", q), [json!(2)], "{}", n.origin);
        // By itself, on a node that may lead none of them.
        let set = "Filter({[P].[P].[X],[P].[P].[Y]}, [R].([P].[Alt].[N],[K].[K].[r]) = 2)";
        let v = n.ok(
            E,
            "POST",
            "ExecuteMDXSetExpression?$expand=Tuples($expand=Members($select=Name))",
            json!({ "MDX": set }),
        );
        let names: Vec<&Value> = v["Tuples"].as_array().unwrap().iter().map(|t| &t["Members"][0]["Name"]).collect();
        assert_eq!(names, ["X"], "{}", n.origin);
    }
}

/// Cell security given by a rule that reads a cube the other node leads:
/// the cells are hidden and refused at both nodes as the rule says, not as
/// a node's empty copy of that cube would have it.
#[test]
fn cell_security_that_reads_a_cube_of_another_node_is_the_same_at_every_node() {
    let cl = model_of(true);
    let a = cl.n(0);
    a.ok(E, "POST", "Groups", json!({ "Name": "G" }));
    a.ok(E, "POST", "Users", json!({ "Name": "u", "Password": "pw", "Groups@odata.bind": ["Groups('G')"] }));
    for (cube, other) in [("C0", "C1"), ("C1", "C0")] {
        let sec = format!("CellSecurity_{cube}");
        a.ok(E, "POST", "Cubes", json!({ "Name": format!("}}{sec}"), "Dimensions@odata.bind": ["Dimensions('R')", "Dimensions('}Groups')"] }));
        let rule = format!("['r2'] = S: IF(DB('{other}', !R, 'v') > 0, 'NONE', '');");
        a.ok(E, "PATCH", &format!("Cubes('%7D{sec}')"), json!({ "Rules": rule }));
    }
    cl.settle();
    for n in &cl.nodes {
        *n.as_user.lock().unwrap() = Some(("u".into(), "pw".into()));
    }
    for (cube, plus) in [("C0", 0), ("C1", 10)] {
        for i in 0..2 {
            let n = cl.n(i);
            assert_eq!(
                n.values(E, "", &grid(&format!("[{cube}]"))),
                [json!(1 + plus), Value::Null, json!(6 + 3 * plus)],
                "{cube} at node {}",
                IDS[i]
            );
            let (s, v) = n.call(
                E,
                "POST",
                &format!("Cubes('{cube}')/{SCHEMA_ALIAS}.Update"),
                json!({ "Cells": [{ "Tuple": ["r2", "v"] }], "Value": 7 }),
            );
            assert_eq!(s, 400, "{cube} written at node {}: {v}", IDS[i]);
        }
    }
}

/// The rights of a grid's cells, given by a rule that reads a cube of the
/// other node, are asked for together: a few round trips, not one a cell.
#[test]
fn cell_security_that_reads_another_node_asks_it_once_for_a_grid() {
    let cl = model_of(true);
    let a = cl.n(0);
    let days: Vec<String> = (0..300).map(|i| format!("d{i}")).collect();
    a.ok(E, "POST", "Dimensions", dimension("Day", &days.iter().map(String::as_str).collect::<Vec<_>>()));
    a.ok(
        E,
        "POST",
        "Cubes",
        json!({ "Name": "Log", "Dimensions@odata.bind": ["Dimensions('Day')", "Dimensions('M')"] }),
    );
    a.ok(E, "POST", "Groups", json!({ "Name": "G" }));
    a.ok(E, "POST", "Users", json!({ "Name": "u", "Password": "pw", "Groups@odata.bind": ["Groups('G')"] }));
    a.ok(
        E,
        "POST",
        "Cubes",
        json!({ "Name": "Closed", "Dimensions@odata.bind": ["Dimensions('Day')", "Dimensions('M')"] }),
    );
    // (The node asked leads Log, and works the query out itself.)
    cl.settle();
    set_apart(&cl, "Closed", "Log");
    let sec = "}CellSecurity_Log";
    a.ok(
        E,
        "POST",
        "Cubes",
        json!({ "Name": sec, "Dimensions@odata.bind": ["Dimensions('Day')", "Dimensions('}Groups')"] }),
    );
    a.ok(
        E,
        "PATCH",
        "Cubes('%7DCellSecurity_Log')",
        json!({ "Rules": "[] = S: IF(DB('Closed', !Day, 'v') > 0, 'NONE', '');" }),
    );
    cl.settle();
    for (cube, every) in [("Log", 1), ("Closed", 3)] {
        for d in days.iter().step_by(every * 30) {
            put(a, E, cube, d, "", json!(1));
        }
    }
    let (_, other) = cl.leader_of(E, "Closed");
    let n = cl.n(other);
    *n.as_user.lock().unwrap() = Some(("u".into(), "pw".into()));
    let trips = || -> u64 { cl.nodes.iter().map(|n| n.registry.get(E).unwrap().remote_read_requests()).sum() };
    let before = trips();
    let mdx = "SELECT {[M].[M].[v]} ON 0, {[Day].[Day].Members} ON 1 FROM [Log]";
    let shown = n.values(E, "", mdx).iter().filter(|v| !v.is_null()).count();
    // (Ten days are written, four of them closed, and the total with them.)
    assert_eq!(shown, 6);
    let made = trips() - before;
    assert!((1..=6).contains(&made), "{made} round trips for a grid of 301 cells");
    // Formulas over those cells ask for the rights on them together too.
    let before = trips();
    let mdx = "WITH MEMBER [M].[M].[twice] AS [M].[M].[v] * 2 \
               SELECT {[M].[M].[v], [M].[M].[twice]} ON 0, {[Day].[Day].Members} ON 1 FROM [Log]";
    let shown = n.values(E, "", mdx).iter().filter(|v| !v.is_null()).count();
    assert_eq!(shown, 12);
    let made = trips() - before;
    assert!((1..=12).contains(&made), "{made} round trips for a grid of 602 cells");
    // Nor do the rights to write them, one by one or with a spreading code
    // each: d90 is closed.
    let write = |from: usize, to: usize, value: Value| {
        let one = |d: usize| json!({ "Tuple": [format!("d{d}"), "v"], "Value": value });
        let updates: Vec<Value> = (from..to).map(one).collect();
        let before = trips();
        let path = format!("Cubes('Log')/{SCHEMA_ALIAS}.UpdateCells");
        let (status, v) = n.call(E, "POST", &path, json!({ "Updates": updates }));
        assert!(status == 204 || status == 400, "{status}: {v}");
        (status, trips() - before)
    };
    for value in [json!(1), json!("P1")] {
        let (open, some_closed) = (write(1, 90, value.clone()), write(60, 120, value.clone()));
        assert_eq!((open.0, some_closed.0), (204, 400), "{value}");
        assert!(open.1 <= 8 && some_closed.1 <= 8, "{value}: {open:?} and {some_closed:?} round trips");
    }
    // Nor do those written through a cellset, by the action or a `PATCH`.
    let mdx = "SELECT {[M].[M].[v]} ON 0, {[Day].[Day].[d1] : [Day].[Day].[d89]} ON 1 FROM [Log]";
    let v = n.ok(E, "POST", "ExecuteMDX?$select=ID", json!({ "MDX": mdx }));
    let id = v["ID"].as_str().unwrap();
    let updates: Vec<Value> = (0..89).map(|i| json!({ "Ordinal": i, "Value": "P2" })).collect();
    for (method, path, body) in [
        ("POST", format!("Cellsets('{id}')/{SCHEMA_ALIAS}.UpdateCells"), json!({ "Updates": updates })),
        ("PATCH", format!("Cellsets('{id}')/Cells"), json!(updates)),
    ] {
        let before = trips();
        n.ok(E, method, &path, body);
        let made = trips() - before;
        assert!(made <= 8, "{method}: {made} round trips");
    }
    // Nor does a spread against a reference those on the leaves beneath it.
    let hierarchy = "Dimensions('Day')/Hierarchies('Day')";
    a.ok(E, "POST", &format!("{hierarchy}/Elements"), json!({ "Name": "Open", "Type": "Consolidated" }));
    for d in 1..50 {
        let edge = json!({ "ParentName": "Open", "ComponentName": format!("d{d}"), "Weight": 1.0 });
        a.ok(E, "POST", &format!("{hierarchy}/Edges"), edge);
    }
    cl.settle();
    let at = [format!("{hierarchy}/Elements('Open')"), "Dimensions('M')/Hierarchies('M')/Elements('v')".into()];
    let update = json!({ "Tuple@odata.bind": at, "Value": "RP490", "ReferenceCell@odata.bind": at });
    let before = trips();
    n.ok(E, "POST", &format!("Cubes('Log')/{SCHEMA_ALIAS}.UpdateCells"), json!({ "Updates": [update] }));
    let made = trips() - before;
    assert!(made <= 8, "a relative spread: {made} round trips");
    let mdx = "SELECT {[M].[M].[v]} ON 0, {[Day].[Day].[Open], [Day].[Day].[d7]} ON 1 FROM [Log]";
    assert_eq!(n.values(E, "", mdx), nums(&[490, 10]));
    let clear: Vec<Value> =
        (1..90).filter(|d| d % 30 > 0).map(|d| json!({ "Tuple": [format!("d{d}"), "v"], "Value": 0 })).collect();
    n.ok(E, "POST", &format!("Cubes('Log')/{SCHEMA_ALIAS}.UpdateCells"), json!({ "Updates": clear }));
    // One right that cannot be told (it rests on a circle) is none, and the
    // others are asked for together all the same.
    a.ok(E, "PATCH", "Cubes('Closed')", json!({ "Rules": "['d30'] = N: ['d30', 'v'] + 1;" }));
    cl.settle();
    *n.as_user.lock().unwrap() = Some(("u".into(), "pw".into()));
    let before = trips();
    let mdx = "SELECT {[M].[M].[v]} ON 0, {[Day].[Day].Members} ON 1 FROM [Log]";
    let shown = n.values(E, "", mdx).iter().filter(|v| !v.is_null()).count();
    assert_eq!(shown, 5);
    let made = trips() - before;
    assert!((1..=8).contains(&made), "{made} round trips for a grid of 301 cells, one right not to be told");
    // Nor do rights on elements.
    let sec = "}ElementSecurity_Day";
    a.ok(
        E,
        "POST",
        "Cubes",
        json!({ "Name": sec, "Dimensions@odata.bind": ["Dimensions('Day')", "Dimensions('}Groups')"] }),
    );
    let rule = "[] = S: IF(DB('Closed', !Day, 'v') > 0, 'NONE', 'READ');";
    a.ok(E, "PATCH", "Cubes('%7DElementSecurity_Day')", json!({ "Rules": rule }));
    cl.settle();
    *n.as_user.lock().unwrap() = Some(("u".into(), "pw".into()));
    let before = trips();
    let mdx = "SELECT {[M].[M].[v]} ON 0, {[Day].[Day].Members} ON 1 FROM [Log]";
    // (Four closed, the one not told, and the total of them all.)
    let listed = n.values(E, "", mdx).len();
    assert_eq!(listed, 301 - 6);
    let made = trips() - before;
    assert!(made <= 100, "{made} round trips for the rights on 301 elements");
}

/// Rights that read a cube the other node leads where a cell without a
/// value is beneath what they read, though a number is shown: a leaf worked
/// out from a circular cell, a total over one, a total of another cube over
/// that. None at every node, asked first or later, in a grid and one by
/// one; the right that reads beside them is as its number says.
#[test]
fn rights_that_rest_on_a_circular_cell_of_another_node_are_none_at_every_node() {
    let cl = model_of(true);
    let a = cl.n(0);
    let post = |path: &str, body: Value| a.ok(E, "POST", path, body);
    post(
        "Dimensions",
        json!({ "Name": "P", "Hierarchies": [{ "Name": "P",
            "Elements": [
                { "Name": "All", "Type": "Consolidated" }, { "Name": "Rest", "Type": "Consolidated" },
                { "Name": "p1", "Type": "Numeric" }, { "Name": "p2", "Type": "Numeric" }, { "Name": "p3", "Type": "Numeric" }],
            "Edges": [
                { "ParentName": "All", "ComponentName": "p1", "Weight": 1 }, { "ParentName": "All", "ComponentName": "p2", "Weight": 1 },
                { "ParentName": "Rest", "ComponentName": "p2", "Weight": 1 }, { "ParentName": "Rest", "ComponentName": "p3", "Weight": 1 }] }] }),
    );
    post("Dimensions", dimension("K", &["loop", "hide", "far", "near"]));
    for cube in ["F0", "F1"] {
        post("Cubes", json!({ "Name": cube, "Dimensions@odata.bind": ["Dimensions('P')", "Dimensions('K')"] }));
    }
    let shard = |cube: &str| a.registry.get(E).unwrap().model().cube(cube).unwrap().shard();
    if shard("F0") == shard("F1") {
        post("Cubes('F1')/saltydb.MoveToShard", json!({ "Shard": 1 - shard("F0") }));
        let staging = format!("{}F1", saltydb_core::MOVING_PREFIX);
        retry("the move", || {
            let moving = cl.nodes.iter().any(|n| n.registry.get(E).unwrap().model().cube(&staging).is_ok());
            if moving {
                Err("moving".into())
            } else {
                Ok(())
            }
        });
    }
    // (Each reads its own cells, and totals of the other's. One of C0 and
    // C1 is led by the node that leads F0, the other is not.)
    for (cube, other) in [("F0", "F1"), ("F1", "F0")] {
        let text = format!(
            "['p1', 'loop'] = N: ['loop'] + 1; ['hide'] = N: IF(['loop'] > 0, 9, 5); \
             ['far'] = N: DB('{other}', 'All', 'hide'); ['near'] = N: DB('{other}', 'Rest', 'hide');"
        );
        a.ok(E, "PATCH", &format!("Cubes('{cube}')"), json!({ "Rules": text }));
    }
    post("Groups", json!({ "Name": "G" }));
    post("Users", json!({ "Name": "u", "Password": "pw", "Groups@odata.bind": ["Groups('G')"] }));
    for cube in ["C0", "C1"] {
        let sec = format!("}}CellSecurity_{cube}");
        post("Cubes", json!({ "Name": sec, "Dimensions@odata.bind": ["Dimensions('R')", "Dimensions('}Groups')"] }));
    }
    cl.settle();
    let set = |i: usize, user: &str, pw: &str| *cl.n(i).as_user.lock().unwrap() = Some((user.into(), pw.into()));
    let grid = |cube: &str| {
        format!("SELECT {{[M].[M].[v]}} ON 0, {{[R].[R].[r1], [R].[R].[r2], [R].[R].[r3]}} ON 1 FROM [{cube}]")
    };
    for (closed, open) in [
        (("p1", "hide"), ("p2", "hide")),
        (("All", "hide"), ("Rest", "hide")),
        (("Rest", "far"), ("All", "near")),
        (("p3", "far"), ("p1", "near")),
    ] {
        set(0, "admin", ADMIN_PASSWORD);
        let right = |(p, k): (&str, &str)| format!("S: IF(DB('F0', '{p}', '{k}') > 100, 'NONE', 'WRITE');");
        for cube in ["C0", "C1"] {
            let text = format!("['r1'] = {0} ['r2'] = {0} ['r3'] = {1}", right(closed), right(open));
            a.ok(E, "PATCH", &format!("Cubes('%7DCellSecurity_{cube}')"), json!({ "Rules": text }));
        }
        cl.settle();
        set(0, "u", "pw");
        set(1, "u", "pw");
        for asked in 0..2 {
            for (cube, plus) in [("C0", 0), ("C1", 10)] {
                for i in 0..2 {
                    let at = format!("{closed:?}: {cube} at node {}, asked {asked}", IDS[i]);
                    let n = cl.n(i);
                    let want = [Value::Null, Value::Null, json!(3 + plus)];
                    assert_eq!(n.values(E, "", &grid(cube)), want, "{at}");
                    let (r, status) = [("r1", 400), ("r3", 204)][asked];
                    let body = json!({ "Cells": [{ "Tuple": [r, "v"] }], "Value": 3 + plus });
                    let (s, v) = n.call(E, "POST", &format!("Cubes('{cube}')/{SCHEMA_ALIAS}.Update"), body);
                    assert_eq!(s, status, "{at}: {r}: {v}");
                }
            }
        }
    }
}

/// Rights whose rule reads a cell where members of two hierarchies meet, in
/// a cube that reads one the other node leads there: a cell round in a
/// circle beneath the total closes them at every node. The formulas of a
/// query over such a cell, alone or in a function over a set, give nothing,
/// and those beside it everybody's value; and the user's rights are those
/// of the groups they are in at each query, a right of another group's
/// among them.
#[test]
fn formulas_over_rights_that_rest_on_members_that_meet_at_every_node() {
    let cl = model_of(true);
    let a = cl.n(0);
    let post = |path: &str, body: Value| a.ok(E, "POST", path, body);
    let hierarchy = |name: &str, totals: &[(&str, &[&str])]| {
        let above = totals.iter().map(|(t, _)| json!({ "Name": t, "Type": "Consolidated" }));
        let leaves = ["p1", "p2", "p3", "p4"].map(|l| json!({ "Name": l }));
        let edge = |t: &str, c: &str| json!({ "ParentName": t, "ComponentName": c });
        let edges: Vec<Value> = totals.iter().flat_map(|(t, kids)| kids.iter().map(|k| edge(t, k))).collect();
        json!({ "Name": name, "Elements": above.chain(leaves).collect::<Vec<_>>(), "Edges": edges })
    };
    let own = hierarchy("P", &[("X", &["p1", "p2"]), ("Y", &["p3", "p4"])]);
    let alt = hierarchy("Alt", &[("Both", &["p1", "p2", "p3", "p4"])]);
    post("Dimensions", json!({ "Name": "P", "Hierarchies": [own, alt] }));
    post("Dimensions", dimension("K", &["loop", "hide", "pass", "sum"]));
    for cube in ["Far", "Near"] {
        post("Cubes", json!({ "Name": cube, "Dimensions@odata.bind": ["Dimensions('P')", "Dimensions('K')"] }));
    }
    cl.settle();
    set_apart(&cl, "Far", "Near");
    let circle = "['p1', 'loop'] = N: ['loop'] + 1; ['hide'] = N: IF(['loop'] > 0, 9, 5);";
    a.ok(E, "PATCH", "Cubes('Far')", json!({ "Rules": circle }));
    let met = "['pass'] = C: DB('Far', !P, 'hide'); ['sum'] = C: ['P':'Alt':'Both', 'pass'];";
    a.ok(E, "PATCH", "Cubes('Near')", json!({ "Rules": met }));
    post("Groups", json!({ "Name": "G" }));
    post("Groups", json!({ "Name": "H" }));
    post("Users", json!({ "Name": "u", "Password": "pw", "Groups@odata.bind": ["Groups('G')"] }));
    for cube in ["C0", "C1"] {
        let sec = format!("}}CellSecurity_{cube}");
        post("Cubes", json!({ "Name": sec, "Dimensions@odata.bind": ["Dimensions('R')", "Dimensions('}Groups')"] }));
        let right = |x: &str| {
            format!("S: IF(!}}Groups @= 'G', IF(DB('Near', '{x}', 'sum') > 100, 'NONE', 'WRITE'), IF(!}}Groups @= 'H', 'READ', ''));")
        };
        let text = format!("['r1'] = {} ['r3'] = {}", right("X"), right("Y"));
        a.ok(E, "PATCH", &format!("Cubes('%7D{}')", &sec[1..]), json!({ "Rules": text }));
    }
    cl.settle();
    let set = |i: usize, user: &str, pw: &str| *cl.n(i).as_user.lock().unwrap() = Some((user.into(), pw.into()));
    // The other node's cells are asked for as the total they meet at.
    let mdx = |cube: &str| {
        format!(
            "WITH MEMBER [M].[M].[twice] AS [M].[M].[v] * 2 \
             MEMBER [M].[M].[both] AS Sum({{[R].[R].[r1], [R].[R].[r3]}}, [M].[M].[v]) \
             MEMBER [M].[M].[one] AS Sum({{[R].[R].[r3]}}, [M].[M].[v]) \
             SELECT {{[M].[M].[v], [M].[M].[twice], [M].[M].[both], [M].[M].[one]}} ON 0, \
             {{[R].[R].[r1], [R].[R].[r3], [R].[R].[Tot]}} ON 1 FROM [{cube}]"
        )
    };
    for (groups, closed) in [(&["G"][..], true), (&["G", "H"], false), (&["G"], true), (&["H"], false)] {
        set(0, "admin", ADMIN_PASSWORD);
        let bind: Vec<String> = groups.iter().map(|g| format!("Groups('{g}')")).collect();
        a.ok(E, "PATCH", "Users('u')", json!({ "Groups@odata.bind": bind }));
        cl.settle();
        set(0, "u", "pw");
        set(1, "u", "pw");
        for (cube, plus) in [("C0", 0), ("C1", 10)] {
            let (one, three) = (1 + plus, 3 + plus);
            let total = 6 + 3 * plus;
            let shown = |v: i64| if closed { Value::Null } else { json!(v) };
            let mut want = vec![shown(one), shown(2 * one), shown(one + three), json!(three)];
            want.extend([json!(three), json!(2 * three), shown(one + three), json!(three)]);
            want.extend([json!(total), json!(2 * total), shown(one + three), json!(three)]);
            for i in [0, 1, 0, 1] {
                assert_eq!(cl.n(i).values(E, "", &mdx(cube)), want, "{groups:?}: {cube} at node {}", IDS[i]);
            }
        }
    }
}

/// Another user's rights that an administrator's review shows, or that a
/// sandbox copied to them needs, given by rules that read a cube the other
/// node leads: the same at both nodes, as those cells have it.
#[test]
fn another_users_rights_read_the_cubes_of_another_node_too() {
    let cl = model_of(true);
    let a = cl.n(0);
    let post = |path: &str, body: Value| a.ok(E, "POST", path, body);
    post("Groups", json!({ "Name": "G" }));
    post("Users", json!({ "Name": "u", "Password": "pw", "Groups@odata.bind": ["Groups('G')"] }));
    if cl.n(0).registry.get(E).unwrap().model().cube("}CubeSecurity").is_err() {
        let dimensions = json!(["Dimensions('%7DCubes')", "Dimensions('}Groups')"]);
        post("Cubes", json!({ "Name": "}CubeSecurity", "Dimensions@odata.bind": dimensions }));
    }
    let closed = |cube: &str, other: &str| format!("['{cube}'] = S: IF(DB('{other}', 'r2', 'v') > 0, 'NONE', 'READ');");
    let text = format!("{} {}", closed("C0", "C1"), closed("C1", "C0"));
    a.ok(E, "PATCH", "Cubes('%7DCubeSecurity')", json!({ "Rules": text }));
    // (Who copies has the capability as nothing says otherwise.)
    post("Users", json!({ "Name": "w", "Password": "pw" }));
    let text = "['UseSandbox', 'G'] = S: IF(DB('C0', 'r2', 'v') + 0 * DB('C1', 'r2', 'v') > 0, 'DENY', 'GRANT');";
    a.ok(E, "PATCH", "Cubes('%7DCapabilities')", json!({ "Rules": text }));
    cl.settle();
    let set = |user: &str, pw: &str| {
        cl.nodes.iter().for_each(|n| *n.as_user.lock().unwrap() = Some((user.into(), pw.into())));
    };
    set("w", "pw");
    a.ok(E, "POST", "Sandboxes", json!({ "Name": "plan" }));
    cl.settle();
    for i in 0..2 {
        set("admin", ADMIN_PASSWORD);
        let n = cl.n(i);
        let review = n.ok(E, "POST", "saltydb.AccessReview", json!({}));
        let of = |v: &Value| v["Users"].as_array().unwrap().iter().find(|u| u["Name"] == "u").cloned();
        let rights = of(&review).or_else(|| of(&review["value"])).unwrap();
        for cube in ["C0", "C1"] {
            assert_eq!(rights["Cubes"].get(cube), None, "{cube} at node {}: {rights}", IDS[i]);
        }
        set("w", "pw");
        let (s, v) =
            n.call(E, "POST", "Sandboxes('plan')/saltydb.CopyTo", json!({ "User": "u", "Name": format!("p{i}") }));
        assert_eq!(s, 400, "at node {}: {v}", IDS[i]);
    }
}

/// What a user sees of the users, at either node and of cubes either node
/// leads: themselves alone while no right is written, also in a query that
/// is sent to the other node; then what the rule of `}ElementSecurity_}Clients`
/// gives, which reads the cubes of both, a right that cannot be told being
/// none, on oneself too.
#[test]
fn the_users_a_user_sees_are_the_same_at_every_node() {
    let cl = model_of(true);
    let a = cl.n(0);
    let post = |path: &str, body: Value| a.ok(E, "POST", path, body);
    post("Groups", json!({ "Name": "G" }));
    for user in ["u", "w"] {
        post("Users", json!({ "Name": user, "Password": "pw", "Groups@odata.bind": ["Groups('G')"] }));
    }
    for cube in ["S0", "S1"] {
        let dimensions = json!(["Dimensions('%7DClients')", "Dimensions('M')"]);
        post("Cubes", json!({ "Name": cube, "Dimensions@odata.bind": dimensions }));
    }
    cl.settle();
    set_apart(&cl, "S0", "S1");
    let rule = |text: &str| json!({ "Rules": text });
    for (cube, plus) in [("S0", 0), ("S1", 10)] {
        let text = format!("['u', 'v'] = N: {}; ['w', 'v'] = N: {};", 1 + plus, 2 + plus);
        a.ok(E, "PATCH", &format!("Cubes('{cube}')"), rule(&text));
    }
    // (An attribute of the users: its cube gives no group a right, as each
    // node works it out.)
    let attributes = "Dimensions('%7DClients')/Hierarchies('%7DClients')/ElementAttributes";
    if cl.n(0).registry.get(E).unwrap().model().cube("}CubeSecurity").is_err() {
        let dimensions = json!(["Dimensions('%7DCubes')", "Dimensions('}Groups')"]);
        post("Cubes", json!({ "Name": "}CubeSecurity", "Dimensions@odata.bind": dimensions }));
    }
    a.ok(E, "PATCH", "Cubes('%7DCubeSecurity')", rule("['S0', 'G'] = S: 'READ'; ['S1', 'G'] = S: 'READ';"));
    post(attributes, json!({ "Name": "Desk", "Type": "String" }));
    cl.settle();
    for (i, n) in cl.nodes.iter().enumerate() {
        let model = n.registry.get(E).unwrap().model();
        let (cube, groups) = (model.cube("}CubeSecurity").unwrap(), model.dimension("}Groups").unwrap());
        let row = model.dimension("}Cubes").unwrap().lookup_default("}ElementAttributes_}Clients").unwrap();
        let right = model.read_cell(cube, &[row, groups.lookup_default("G").unwrap()]).unwrap();
        assert!(matches!(&right, saltydb_core::CellValue::String(r) if r.is_empty()), "node {}: {right:?}", IDS[i]);
    }
    let set = |user: &str, pw: &str| {
        cl.nodes.iter().for_each(|n| *n.as_user.lock().unwrap() = Some((user.into(), pw.into())));
    };
    // (The users on rows, their value and that of all the user may see.)
    let mdx = |cube: &str| {
        format!(
            "WITH MEMBER [M].[M].[all] AS Sum({{[}}Clients].[}}Clients].Members}}, [M].[M].[v]) \
             MEMBER [M].[M].[w] AS ([}}Clients].[}}Clients].[w], [M].[M].[v]) + 0 \
             SELECT {{[M].[M].[v], [M].[M].[all], [M].[M].[w]}} ON 0, \
             {{[}}Clients].[}}Clients].[u], [}}Clients].[}}Clients].[w]}} ON 1 FROM [{cube}]"
        )
    };
    let asked = |want: &dyn Fn(i64) -> Vec<Value>, what: &str| {
        for (cube, plus) in [("S0", 0), ("S1", 10)] {
            for i in [0, 1, 0, 1] {
                let got = cl.n(i).values(E, "", &mdx(cube));
                assert_eq!(got, want(plus), "{what}: {cube} at node {}", IDS[i]);
            }
        }
    };
    let alone = |plus: i64| vec![json!(1 + plus), json!(1 + plus), Value::Null];
    let both = |plus: i64| {
        let (all, w) = (json!(3 + 2 * plus), json!(2 + plus));
        vec![json!(1 + plus), all.clone(), w.clone(), w.clone(), all, w]
    };
    set("u", "pw");
    asked(&alone, "no right written");
    set("admin", ADMIN_PASSWORD);
    let dimensions = json!(["Dimensions('%7DClients')", "Dimensions('}Groups')"]);
    post("Cubes", json!({ "Name": "}ElementSecurity_}Clients", "Dimensions@odata.bind": dimensions }));
    let security = "Cubes('%7DElementSecurity_%7DClients')";
    // By the cells of both cubes: whoever's is 2 and 12 at the most.
    let by = |most: i64| {
        rule(&format!(
            "['G'] = S: IF(DB('S0', !}}Clients, 'v') + DB('S1', !}}Clients, 'v') <= {most}, 'READ', 'NONE');"
        ))
    };
    a.ok(E, "PATCH", security, by(14));
    cl.settle();
    set("u", "pw");
    asked(&both, "a rule that gives both");
    set("admin", ADMIN_PASSWORD);
    a.ok(E, "PATCH", security, by(12));
    cl.settle();
    set("u", "pw");
    asked(&alone, "a rule that gives one");
    // One that reads a circle gives nobody a right, on themselves either.
    set("admin", ADMIN_PASSWORD);
    a.ok(E, "PATCH", security, rule("['G'] = S: IF(DB('S1', !}Clients, 'v') > 0, 'READ', 'READ');"));
    a.ok(E, "PATCH", "Cubes('S1')", rule("['v'] = N: ['v'] + 1;"));
    cl.settle();
    let listed = |i: usize| {
        let v = cl.n(i).ok(E, "GET", "Dimensions('%7DClients')/Hierarchies('%7DClients')/Elements", Value::Null);
        v["value"].as_array().unwrap().len()
    };
    assert_eq!([listed(0), listed(1)], [3, 3], "an administrator sees them all");
    set("u", "pw");
    assert_eq!([listed(0), listed(1), listed(0)], [0; 3], "a right that cannot be told is none");
}

/// A membership and a right given or taken away count at the next request
/// at either node once its catalog has them, by a session, a password and
/// an application token, whatever each node kept of what it was asked
/// before.
#[test]
fn a_membership_or_a_right_taken_away_counts_at_every_node() {
    let cl = model_of(true);
    let post = |path: &str, body: Value| cl.n(0).ok(E, "POST", path, body);
    let over = |cube: &str, dimensions: &[&str]| {
        let binds: Vec<String> = dimensions.iter().map(|d| format!("Dimensions('{d}')")).collect();
        post("Cubes", json!({ "Name": cube, "Dimensions@odata.bind": binds }));
    };
    for g in ["G", "H"] {
        post("Groups", json!({ "Name": g }));
    }
    post("Users", json!({ "Name": "u", "Password": "pw", "Groups@odata.bind": ["Groups('G')", "Groups('H')"] }));
    over("}ElementSecurity_R", &["R", "}Groups"]);
    over("}CellSecurity_C0", &["R", "M", "}Groups"]);
    let write = |n: usize, cube: &str, at: &[&str], value: &str| {
        let updates = json!({ "Updates": [{ "Tuple": at, "Value": value }] });
        cl.n(n).ok(E, "POST", &format!("Cubes('{cube}')/{SCHEMA_ALIAS}.UpdateCells"), updates);
        cl.settle();
    };
    for r in ["Tot", "r1", "r2"] {
        write(0, "}ElementSecurity_R", &[r, "G"], "READ");
    }
    write(0, "}ElementSecurity_R", &["r3", "H"], "READ");
    cl.nodes.iter().for_each(|n| *n.as_user.lock().unwrap() = Some(("u".into(), "pw".into())));
    let token = cl.n(0).ok(E, "POST", "ActiveUser/saltydb.CreateApiToken", json!({ "Name": "t" }));
    let token = format!("Bearer {}", token["Token"].as_str().unwrap());
    cl.settle();
    let password = basic("u", "pw");
    // (A session is a node's own.)
    let cookies: Vec<String> = cl
        .nodes
        .iter()
        .map(|n| {
            let url = format!("{}/{E}/api/v1/Configuration", n.origin);
            let r = http::send("GET", &url, &[("Authorization", &password)], None).unwrap();
            r.header("Set-Cookie").unwrap().split(';').next().unwrap().to_string()
        })
        .collect();
    let asked = |want: &[(&str, Option<i64>)], what: &str| {
        for (i, n) in cl.nodes.iter().enumerate() {
            let url = format!(
                "{}/{E}/api/v1/ExecuteMDX?$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Value)",
                n.origin
            );
            let body = json!({ "MDX": "SELECT {[M].[M].[v]} ON 0, {[R].[R].Members} ON 1 FROM [C0]" }).to_string();
            let (cookie, token) = (("Cookie", &cookies[i]), ("Authorization", &token));
            let roads = [cookie, token, cookie, token, cookie, ("Authorization", &password)];
            for (k, (header, value)) in roads.iter().enumerate() {
                let headers = [("Content-Type", "application/json"), (*header, value.as_str())];
                let r = http::send("POST", &url, &headers, Some(body.as_bytes())).unwrap();
                let v: Value = serde_json::from_str(&r.into_string().unwrap()).unwrap();
                let rows = v["Axes"][1]["Tuples"].as_array().unwrap_or_else(|| panic!("{what}: {v}"));
                let rows = rows.iter().map(|t| t["Members"][0]["Name"].as_str().unwrap());
                let cells = v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].as_f64().map(|n| n as i64));
                let mut got: Vec<(&str, Option<i64>)> = rows.zip(cells).collect();
                got.sort_unstable();
                assert_eq!(got, want, "{what}: node {}, request {k}", IDS[i]);
            }
        }
    };
    let all = |r3: bool, hidden: &str| {
        let mut rows = vec![("Tot", Some(6)), ("r1", Some(1)), ("r2", Some(2)), ("r3", Some(3))];
        rows.retain(|(r, _)| r3 || *r != "r3");
        rows.iter_mut().filter(|(r, _)| *r == hidden).for_each(|(_, v)| *v = None);
        rows
    };
    asked(&all(true, ""), "in both groups");
    let as_admin = |f: &dyn Fn()| {
        let set = |who: (&str, &str)| {
            cl.nodes.iter().for_each(|n| *n.as_user.lock().unwrap() = Some((who.0.into(), who.1.into())));
        };
        set(("admin", ADMIN_PASSWORD));
        f();
        set(("u", "pw"));
    };
    for n in [0, 1] {
        as_admin(&|| write(n, "}ClientGroups", &["u", "H"], ""));
        asked(&all(false, ""), "out of H");
        as_admin(&|| write(n, "}CellSecurity_C0", &["r2", "v", "G"], "NONE"));
        asked(&all(false, "r2"), "a cell taken away");
        as_admin(&|| write(1 - n, "}ClientGroups", &["u", "H"], "H"));
        asked(&all(true, "r2"), "in H again");
        as_admin(&|| write(1 - n, "}CellSecurity_C0", &["r2", "v", "H"], "READ"));
        asked(&all(true, ""), "the cell given by H");
        as_admin(&|| {
            write(n, "}CellSecurity_C0", &["r2", "v", "G"], "");
            write(n, "}CellSecurity_C0", &["r2", "v", "H"], "");
        });
        asked(&all(true, ""), "nothing said of it");
    }
}
