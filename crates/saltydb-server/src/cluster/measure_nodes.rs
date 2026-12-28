//! What reads and moves that cross nodes cost, end to end (three real
//! nodes in one process, over the loopback). Figures only: the test does
//! nothing unless `SALTYDB_WIRE_SIZES` is set.

use crate::config::{ClusterConfig, ClusterNode, Config, DatabaseConfig};
use crate::schema_alias;
use crate::testkit::free_port;
use crate::testkit::http::{self, Answered};
use crate::{router, Registry};
use saltydb_core::config::SyncMode;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const IDS: [&str; 3] = ["a", "b", "c"];
const REGIONS: usize = 20_000;

struct Node {
    registry: Arc<Registry>,
    http: String,
    server: tokio::task::JoinHandle<()>,
}

fn config(me: usize, dir: &Path, peer_ports: &[u16]) -> Config {
    let mut cfg = Config::default();
    let mut db = DatabaseConfig::in_dir("SalTyDB", dir.join(IDS[me]));
    db.storage.sync_mode = SyncMode::Never;
    cfg.databases = vec![db];
    cfg.cluster = Some(ClusterConfig {
        node_id: IDS[me].into(),
        catalog_node: "a".into(),
        secret: crate::testkit::cluster_secret().into(),
        secret_file: None,
        shards: 0,
        // (One copy of every shard: the two cubes are led by different nodes.)
        replicas: 1,
        snapshot_every_entries: 0,
        snapshot_after_log_mb: 64,
        log_entries_to_keep: 1000,
        listen: None,
        follower_reads: true,
        election_timeout_ms: 250,
        allow_unencrypted: false,
        tls: None,
        nodes: (0..IDS.len())
            .map(|i| ClusterNode {
                id: IDS[i].into(),
                address: format!("127.0.0.1:{}", peer_ports[i]),
                shards: vec![],
                failure_domain: None,
            })
            .collect(),
    });
    cfg
}

fn start(rt: &tokio::runtime::Runtime, me: usize, dir: &Path, peer_ports: &[u16]) -> Node {
    let registry = Arc::new(Registry::open(&config(me, dir, peer_ports)).unwrap());
    crate::testkit::once_free(|| registry.start_cluster()).unwrap();
    crate::testkit::node_started(&registry);
    let listener = std::net::TcpListener::bind(("127.0.0.1", free_port())).unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let reg = registry.clone();
    let server = rt.spawn(async move {
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        axum::serve(listener, router(reg)).await.unwrap();
    });
    Node { registry, http: format!("http://127.0.0.1:{port}/api/v1"), server }
}

impl Node {
    fn call(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let url = format!("{}{}", self.http, path);
        let sent = http::send(method, &url, &[("Content-Type", "application/json")], Some(body.to_string().as_bytes()));
        let resp = sent.unwrap_or_else(|e| panic!("{method} {path}: {e}"));
        let status = resp.code();
        (status, serde_json::from_str(&resp.into_string().unwrap()).unwrap_or(Value::Null))
    }

    fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let (s, v) = self.call(method, path, &body);
            if s < 300 {
                return v;
            }
            assert!(s == 503 && Instant::now() < deadline, "{method} {path} on {}: {s} {v}", self.http);
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn db(&self) -> Arc<saltydb_core::Database> {
        self.registry.default_db().clone()
    }

    fn cells(&self, q: &str) -> usize {
        let v = self.ok("POST", "/ExecuteMDX?$expand=Cells($select=Value)", json!({ "MDX": q }));
        v["Cells"].as_array().unwrap().len()
    }
}

fn tuple(region: &str, measure: &str) -> Value {
    json!([
        format!("Dimensions('Region')/Hierarchies('Region')/Elements('{region}')"),
        format!("Dimensions('Measure')/Hierarchies('Measure')/Elements('{measure}')")
    ])
}

fn best(runs: usize, mut f: impl FnMut()) -> Duration {
    let mut best = Duration::MAX;
    for _ in 0..runs {
        let started = Instant::now();
        f();
        best = best.min(started.elapsed());
    }
    best
}

#[test]
fn what_a_read_and_a_move_across_nodes_cost() {
    // (In every run of the tests: the nodes' configuration is one a node
    // starts with.)
    let dir = tempfile::tempdir().unwrap();
    for me in 0..IDS.len() {
        config(me, dir.path(), &[7101, 7102, 7103]).validate().expect("the nodes' configuration");
    }
    if std::env::var_os("SALTYDB_WIRE_SIZES").is_none() {
        return;
    }
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
    let peer_ports: Vec<u16> = (0..3).map(|_| free_port()).collect();
    let nodes: Vec<Node> = (0..3).map(|i| start(&rt, i, dir.path(), &peer_ports)).collect();
    let regions: Vec<String> = (0..REGIONS).map(|i| format!("R{i}")).collect();
    let mut elements: Vec<Value> = regions.iter().map(|l| json!({ "Name": l })).collect();
    elements.push(json!({ "Name": "Total", "Type": "Consolidated" }));
    let edges: Vec<Value> = regions.iter().map(|l| json!({ "ParentName": "Total", "ComponentName": l })).collect();
    nodes[0].ok(
        "POST",
        "/Dimensions",
        json!({ "Name": "Region", "Hierarchies": [{ "Name": "Region", "Elements": elements, "Edges": edges }] }),
    );
    nodes[0].ok(
        "POST",
        "/Dimensions",
        json!({ "Name": "Measure", "Hierarchies": [{ "Name": "Measure", "Elements": [{ "Name": "Sales" }, { "Name": "Units" }] }] }),
    );
    for name in ["Source", "Derived"] {
        nodes[0].ok(
            "POST",
            "/Cubes",
            json!({ "Name": name, "Dimensions@odata.bind": ["Dimensions('Region')", "Dimensions('Measure')"] }),
        );
    }
    nodes[0].ok(
        "PATCH",
        "/Cubes('Derived')",
        json!({ "Rules": "['Sales'] = N: DB('Source', !Region, 'Sales') * 2;\n" }),
    );
    let updates: Vec<Value> = regions
        .iter()
        .enumerate()
        .map(|(i, r)| json!({ "Tuple@odata.bind": tuple(r, "Sales"), "Value": ((i * 7919) % 10_000_000) as f64 / 100.0 }))
        .collect();
    let update_cells = concat!("/Cubes('Source')/", schema_alias!(), ".UpdateCells");
    nodes[0].ok("POST", update_cells, json!({ "Updates": updates }));
    let deadline = Instant::now() + Duration::from_secs(60);
    while !nodes.iter().all(|n| n.db().visible_catalog() == nodes[0].db().visible_catalog()) {
        assert!(Instant::now() < deadline, "the catalog on every node");
        std::thread::sleep(Duration::from_millis(25));
    }
    let model = nodes[0].db().model();
    assert_ne!(model.cube("Source").unwrap().shard(), model.cube("Derived").unwrap().shard());
    let rule = "SELECT {[Region].[Region].Members} ON 0 FROM [Derived] WHERE ([Measure].[Measure].[Sales])";
    let stored = "SELECT {[Region].[Region].Members} ON 0 FROM [Source] WHERE ([Measure].[Measure].[Sales])";
    let trips = || nodes.iter().map(|n| n.db().remote_read_requests()).sum::<u64>();
    println!("read of {} cells through each node\tbest of 7, ms\tround trips between nodes", REGIONS + 1);
    for (what, q) in [("cells a rule reads of a cube led by another node", rule), ("stored cells", stored)] {
        for (i, n) in nodes.iter().enumerate() {
            let mut round = 0;
            let before = trips();
            let took = best(7, || {
                // (A cell of the source written first: nothing kept of the
                // read before answers this one.)
                round += 1;
                nodes[0].ok(
                    "POST",
                    update_cells,
                    json!({ "Updates": [{ "Tuple@odata.bind": tuple("R0", "Sales"), "Value": round }] }),
                );
                assert_eq!(n.cells(q), REGIONS + 1);
            });
            println!("{what}, node {}\t{:.2}\t{}", IDS[i], took.as_secs_f64() * 1e3, (trips() - before) / 7);
        }
    }
    let from = nodes[0].db().model().cube("Source").unwrap().shard();
    let mut at = from;
    let moved = best(4, || {
        at = (at + 1) % 3;
        nodes[1].ok("POST", "/Cubes('Source')/saltydb.MoveToShard", json!({ "Shard": at }));
    });
    println!("a cube of {REGIONS} cells moved to another shard\t{:.2}", moved.as_secs_f64() * 1e3);
    assert_eq!(nodes[2].cells(stored), REGIONS + 1);
    for n in &nodes {
        n.server.abort();
    }
    for n in &nodes {
        n.registry.shutdown();
    }
}
