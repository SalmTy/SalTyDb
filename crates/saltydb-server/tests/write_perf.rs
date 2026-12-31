//! What a write of cells takes from 1, 8 and 32 writers at once: on a single
//! server, through the leader of the cube's shard and through another node of a
//! cluster of three (in one process, over the loopback), beside cells that are
//! prepared and not decided, and beside transactions over two shards that write
//! the same cube. A line a case, best read of several runs of two builds in
//! turn. `WRITE_MS`: how long a case writes (1500). Ignored (performance measurement):
//! `cargo test --release -p saltydb-server --test write_perf -- --ignored --nocapture`.

/// The server binary's allocator.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use saltydb_core::config::SyncMode;
use saltydb_core::{CellValue, CellWrite, Database, ElementType, Op};
use saltydb_server::config::{ClusterConfig, ClusterNode, Config, DatabaseConfig};
use saltydb_server::testkit::{cluster_secret, free_port, node_started, once_free};
use saltydb_server::Registry;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const ELEMENTS: u32 = 200;
/// How long each case writes, in milliseconds, unless `WRITE_MS` says.
const EACH: u64 = 1500;
const WRITERS: [u32; 3] = [1, 8, 32];
const IDS: [&str; 3] = ["a", "b", "c"];

fn each() -> Duration {
    Duration::from_millis(std::env::var("WRITE_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(EACH))
}

/// `writers` at once for a while, `cells` a write: the writes made a second,
/// and what the median one took, in microseconds.
fn written(db: &Arc<Database>, cube: &str, writers: u32, cells: u32) -> (f64, f64) {
    let (began, until) = (Instant::now(), Instant::now() + each());
    let writer = |w: u32| {
        let mut took = Vec::new();
        while Instant::now() < until {
            let n = took.len() as u32;
            let one = |i: u32| CellWrite {
                coords: vec![(w * 5 + i) % ELEMENTS, 1 + i / ELEMENTS],
                value: CellValue::Number(f64::from(n + i + 1)),
            };
            let cells = (0..cells).map(one).collect();
            let sent = Instant::now();
            db.execute(vec![Op::WriteCells { cube: cube.into(), cells }]).unwrap();
            took.push(sent.elapsed().as_secs_f64() * 1e6);
        }
        took
    };
    let mut us: Vec<f64> = std::thread::scope(|s| {
        let writers: Vec<_> = (0..writers).map(|w| s.spawn(move || writer(w))).collect();
        writers.into_iter().flat_map(|w| w.join().unwrap()).collect()
    });
    let seconds = began.elapsed().as_secs_f64();
    us.sort_by(f64::total_cmp);
    (us.len() as f64 / seconds, us[us.len() / 2])
}

fn rows(what: &str, db: &Arc<Database>, cube: &str, writers: &[u32]) {
    for (of, cells) in [("a cell", 1), ("100 cells", 100)] {
        for w in writers {
            let (a_second, median) = written(db, cube, *w, cells);
            println!("| {what} | {of} | {w} | {a_second:.0} writes/s | {median:.1} us each |");
        }
    }
}

/// `f` until it is done: a cluster just founded may have no leader yet.
fn soon<T>(f: impl Fn() -> saltydb_core::Result<T>) -> T {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        match f() {
            Ok(done) => return done,
            Err(e) => assert!(Instant::now() < until, "{e}"),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Dimensions D and M, and cubes K0 to K2.
fn model(db: &Arc<Database>) {
    for d in ["D", "M"] {
        let element = |i| Op::AddElement {
            dimension: d.into(),
            hierarchy: String::new(),
            name: format!("e{i}"),
            element_type: ElementType::Numeric,
        };
        let mut made = vec![Op::CreateDimension { name: d.into() }];
        made.extend((0..ELEMENTS).map(element));
        soon(|| db.execute(made.clone()));
    }
    for k in 0..3 {
        let dimensions = vec!["D".to_string(), "M".to_string()];
        soon(|| db.execute(vec![Op::CreateCube { name: format!("K{k}"), dimensions: dimensions.clone() }]));
    }
}

fn node(me: usize, dir: &std::path::Path, ports: &[u16]) -> Arc<Registry> {
    let mut db = DatabaseConfig::in_dir("P", dir.join(IDS[me]));
    db.storage.sync_mode = SyncMode::Never;
    let at = |i: usize| ClusterNode {
        id: IDS[i].into(),
        address: format!("127.0.0.1:{}", ports[i]),
        shards: vec![],
        failure_domain: None,
    };
    let cluster = ClusterConfig {
        node_id: IDS[me].into(),
        catalog_node: "a".into(),
        secret: cluster_secret().into(),
        replicas: 3,
        nodes: (0..3).map(at).collect(),
        ..Default::default()
    };
    let registry = Registry::open(&Config { databases: vec![db], cluster: Some(cluster), ..Config::default() });
    let registry = Arc::new(registry.unwrap());
    once_free(|| registry.start_cluster()).unwrap();
    node_started(&registry);
    registry
}

/// Which node leads a group.
fn leads(nodes: &[Arc<Registry>], group: Option<u32>) -> usize {
    let led = |n: &Arc<Registry>| {
        let status = n.cluster().unwrap().status("P");
        let groups = status["Groups"].as_array().cloned().unwrap_or_default();
        groups.iter().any(|g| g["Shard"] == json!(group) && g["LedHere"] == json!(true))
    };
    soon(|| nodes.iter().position(led).ok_or_else(|| saltydb_core::Error::invalid("nobody leads")))
}

#[test]
#[ignore = "a measurement, for a release build"]
fn what_a_write_costs() {
    println!("| where | write | writers | a second | median |\n| --- | --- | --- | --- | --- |");
    let dir = tempfile::tempdir().unwrap();
    let mut c = saltydb_core::DatabaseConfig::in_dir("W", dir.path().join("single"));
    c.storage.sync_mode = SyncMode::Never;
    let single = Database::open(c).unwrap();
    model(&single);
    rows("a single server", &single, "K0", &WRITERS);

    let ports: Vec<u16> = (0..3).map(|_| free_port()).collect();
    let nodes: Vec<Arc<Registry>> = (0..3).map(|me| node(me, dir.path(), &ports)).collect();
    let db = |n: usize| nodes[n].get("P").unwrap().clone();
    model(&db(0));
    let shard = |k: &str| db(0).model().cube(k).unwrap().shard();
    // (A cube whose shard another node leads than the catalog: that one asks.)
    let catalog = leads(&nodes, None);
    let cubes = ["K0", "K1", "K2"];
    let cube = *cubes.iter().find(|k| leads(&nodes, Some(shard(k))) != catalog).expect("a shard led elsewhere");
    let other = *cubes.iter().find(|k| shard(k) != shard(cube)).unwrap();
    let leader = leads(&nodes, Some(shard(cube)));
    // (Always the node that leads neither: what a transaction takes depends on
    // it.)
    let beside = 3 - leader - catalog;
    rows("the shard's leader", &db(leader), cube, &WRITERS);
    rows("another node", &db(beside), cube, &WRITERS);

    // (What is prepared and not decided is given up after 30 seconds: made anew
    // for each number of writers.)
    let to = |v: f64| vec![CellWrite { coords: vec![0, 0], value: CellValue::Number(v) }];
    for (what, of) in [("cells prepared of another cube", other), ("cells prepared of the cube", cube)] {
        for w in WRITERS {
            for _ in 0..4 {
                soon(|| db(leader).prepare_without_decision(of, &to(1.0)));
            }
            rows(what, &db(leader), cube, &[w]);
        }
        soon(|| match db(leader).prepared_transactions() {
            0 => Ok(()),
            n => Err(saltydb_core::Error::invalid(format!("{n} prepared still"))),
        });
    }

    // Transactions over two shards write the cube all the time.
    for (from, through) in [("a node that leads nothing", beside), ("the catalog's leader", catalog)] {
        let (stop, made) = (AtomicBool::new(false), AtomicU32::new(0));
        std::thread::scope(|s| {
            for n in 0..2 {
                let (stop, made, db, to) = (&stop, &made, db(through), &to);
                s.spawn(move || {
                    while !stop.load(Ordering::Acquire) {
                        let write = |cube: &str| Op::WriteCells { cube: cube.into(), cells: to(f64::from(n)) };
                        let done = db.execute(vec![write(cube), write(other)]);
                        made.fetch_add(u32::from(done.is_ok()), Ordering::Relaxed);
                    }
                });
            }
            for w in WRITERS {
                let before = (made.load(Ordering::Relaxed), Instant::now());
                rows(&format!("beside transactions of the cube through {from}"), &db(leader), cube, &[w]);
                let a_second = f64::from(made.load(Ordering::Relaxed) - before.0) / before.1.elapsed().as_secs_f64();
                println!("| the transactions through {from} | two cells | 2 beside {w} | {a_second:.0} writes/s | |");
            }
            stop.store(true, Ordering::Release);
        });
    }
    nodes.iter().for_each(|n| n.shutdown());
}
