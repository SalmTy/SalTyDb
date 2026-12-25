//! The number a node's data folders keep: what starts on them and what is refused.

use super::tests::*;
use super::*;
use crate::config::Config;
use crate::server::Registry;
use saltydb_core::{ElementType, Op};
use std::path::Path;

/// Databases, each a name and its folder, on node `me` of a cluster of
/// `nodes` with two shards, one replica each (`""`: a server on its own).
fn config(me: &str, nodes: &[&str], databases: &[(&str, &Path)]) -> Config {
    let of = |(name, dir): &(&str, &Path)| {
        let dir = dir.to_string_lossy().replace('\\', "/");
        format!(r#"{{"Name":"{name}","Storage":{{"DataDirectory":"{dir}","SyncMode":"Never"}}}}"#)
    };
    let databases: Vec<String> = databases.iter().map(of).collect();
    let listed: Vec<String> =
        nodes.iter().enumerate().map(|(i, n)| format!(r#"{{"Id":"{n}","Address":"127.0.0.1:{}"}}"#, i + 1)).collect();
    let cluster = format!(
        r#""Cluster":{{"NodeId":"{me}","CatalogNode":"a","Secret":"{WIRE_SECRET}","Shards":2,"Replicas":1,"Listen":"127.0.0.1:0","Nodes":[{}]}},"#,
        listed.join(",")
    );
    let cluster = if me.is_empty() { "" } else { &cluster };
    Config::from_json(&format!(r#"{{{cluster}"Databases":[{}]}}"#, databases.join(","))).unwrap()
}

/// Every file beneath a folder with its bytes.
fn files(dir: &Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        match e.path().is_dir() {
            true => out.extend(files(&e.path())),
            false => out.push((e.path(), std::fs::read(e.path()).unwrap())),
        }
    }
    out.sort();
    out
}

/// What a server of this configuration does not start for, every folder of
/// `dir` left as it is.
fn refused(cfg: &Config, dir: &Path) -> String {
    let before = files(dir);
    let e = match Registry::open(cfg) {
        Err(e) => e,
        Ok(registry) => {
            let started = Arc::new(registry).start_cluster();
            started.expect_err("the server started")
        }
    };
    assert!(files(dir) == before, "a refused folder is changed: {e}");
    e.to_string()
}

fn started(cfg: &Config) -> Arc<Registry> {
    let registry = Arc::new(Registry::open(cfg).unwrap());
    registry.start_cluster().unwrap();
    registry
}

fn stopped(registry: Arc<Registry>) {
    registry.shutdown();
    drop(registry);
}

/// The folder `p` of database P of node a, a cluster of its own, with a cell
/// (7) in cube K, stopped.
fn one_nodes_folder(dir: &Path) -> std::path::PathBuf {
    let p = dir.join("p");
    let registry = started(&config("a", &["a"], &[("P", &p)]));
    let db = registry.get("P").unwrap().clone();
    let cluster = registry.cluster().unwrap().clone();
    wait_for(|| [None, Some(0), Some(1)].iter().all(|g| cluster.raft("P", *g).is_some_and(|r| cluster.is_leader(&r))));
    let element = |dimension: &str| Op::AddElement {
        dimension: dimension.into(),
        hierarchy: String::new(),
        name: "x".into(),
        element_type: ElementType::Numeric,
    };
    for d in ["D", "M"] {
        db.execute(vec![Op::CreateDimension { name: d.into() }, element(d)]).unwrap();
    }
    db.execute(vec![Op::CreateCube { name: "K".into(), dimensions: vec!["D".into(), "M".into()] }]).unwrap();
    db.write_cell("K", &["x".into(), "x".into()], 7.0).unwrap();
    drop((db, cluster));
    stopped(registry);
    p
}

/// A node's number is the one its folders keep, whatever its list is by now.
/// (It was the node's place in the list: with a node taken off it, or its
/// order changed, the node voted as another one.)
#[test]
fn a_node_keeps_its_number_whatever_its_list_is() {
    let dir = tempfile::tempdir().unwrap();
    let p = one_nodes_folder(dir.path());
    let registry = started(&config("a", &["b", "c", "a"], &[("P", &p)]));
    let cluster = registry.cluster().unwrap();
    assert_eq!(cluster.me, 1);
    assert_eq!(cluster.membership().nodes.iter().map(|n| (n.id, n.name.as_str())).collect::<Vec<_>>(), [(1, "a")]);
    wait_for(|| cluster.raft("P", None).is_some_and(|r| cluster.is_leader(&r)));
    let begun = registry.get("P").unwrap().begin().id();
    assert_eq!(begun >> 48, 1, "a transaction's id begins with the node's number");
    // A database configured later: the same number, and groups of its own.
    // (Its shards were placed by the list: the first entry of a group
    // stopped it, "stored on another node".)
    stopped(registry);
    let q = dir.path().join("q");
    let registry = started(&config("a", &["b", "a"], &[("Q", &q), ("P", &p)]));
    let cluster = registry.cluster().unwrap();
    assert_eq!(cluster.me, 1);
    for db in ["P", "Q"] {
        wait_for(|| {
            [None, Some(0), Some(1)].iter().all(|g| cluster.raft(db, *g).is_some_and(|r| cluster.is_leader(&r)))
        });
    }
    stopped(registry);
}

/// The folder of a cluster's node made by a release before the nodes'
/// numbers were kept is refused, with a cluster configured and without, both
/// formats named, and left as it is; so are groups whose number is gone, and
/// a number that cannot be read (which is not none).
#[test]
fn a_nodes_folder_without_a_number_to_read_is_refused_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let p = one_nodes_folder(dir.path());
    let (node, mark) = (p.join("raft").join("node"), p.join("raft").join("shard-1").join("format"));
    let (clustered, alone) = (config("a", &["a"], &[("P", &p)]), config("", &[], &[("P", &p)]));
    let whole = std::fs::read(&node).unwrap();
    std::fs::write(&node, &whole[..whole.len() / 2]).unwrap();
    for cfg in [&clustered, &alone] {
        let e = refused(cfg, dir.path());
        assert!(e.contains("node: the file cannot be read"), "{e}");
    }
    std::fs::remove_file(&node).unwrap();
    let e = refused(&clustered, dir.path());
    assert!(e.contains("which number they were counted under is gone") && e.contains("AddNode"), "{e}");
    let e = refused(&alone, dir.path());
    assert!(e.contains("the data folder of a node of a cluster"), "{e}");
    // (As the release before wrote it.)
    std::fs::write(&mark, "6\n").unwrap();
    for cfg in [&clustered, &alone] {
        let e = refused(cfg, dir.path());
        assert!(e.contains("is of format 6 and this version reads format 7"), "{e}");
    }
}

/// A node's folder opens as a single server's only once its consensus
/// folder was taken away, with the cells the node had, and goes back into no
/// cluster then: it would bring records no group had. Nor does a single
/// server's into one. Nothing is written to a folder refused.
#[test]
fn a_nodes_folder_is_no_single_servers_and_none_goes_back() {
    let dir = tempfile::tempdir().unwrap();
    let p = one_nodes_folder(dir.path());
    let (clustered, alone) = (config("a", &["a"], &[("P", &p)]), config("", &[], &[("P", &p)]));
    let e = refused(&alone, dir.path());
    assert!(e.contains("the data folder of node a of a cluster") && e.contains("remove its `raft` folder"), "{e}");
    assert!(e.contains("the last writes, acknowledged ones too, may then be missing"), "{e}");
    std::fs::remove_dir_all(p.join("raft")).unwrap();
    let registry = started(&alone);
    let read = registry.get("P").unwrap().read_cell("K", &["x".into(), "x".into()]).unwrap();
    assert_eq!(read, CellValue::Number(7.0));
    stopped(registry);
    let registry = Arc::new(Registry::open(&clustered).unwrap());
    let e = registry.start_cluster().expect_err("started on another history").to_string();
    assert!(e.contains("holds data from before it joined the cluster"), "{e}");
    stopped(registry);
    assert!(!p.join("raft").exists(), "a number for a single server's folder");
    stopped(started(&alone));
}

/// A folder is started on by the node it is of only, and the databases of a
/// node are all of that node.
#[test]
fn another_nodes_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let p = one_nodes_folder(dir.path());
    let e = refused(&config("b", &["a", "b"], &[("P", &p)]), dir.path());
    assert!(e.contains("node a of a cluster, and not of node b"), "{e}");
    // A folder of a node a that was number 2.
    let q = dir.path().join("q");
    let other = started(&config("a", &["b", "a"], &[("Q", &q)]));
    assert_eq!(other.cluster().unwrap().me, 2);
    stopped(other);
    let e = refused(&config("a", &["a", "b"], &[("P", &p), ("Q", &q)]), dir.path());
    assert!(e.contains("'P' and 'Q' are of two nodes: number 1 and number 2"), "{e}");
}

/// A group that ran in a node's folder and is gone from it is not begun
/// again: the node would give the votes it gave once more, to others.
#[test]
fn a_group_gone_from_a_nodes_folder_is_not_begun_again() {
    let dir = tempfile::tempdir().unwrap();
    let p = one_nodes_folder(dir.path());
    let gone = p.join("raft").join("shard-1");
    std::fs::remove_dir_all(&gone).unwrap();
    let registry = Arc::new(Registry::open(&config("a", &["a"], &[("P", &p)])).unwrap());
    let e = registry.start_cluster().expect_err("begun again").to_string();
    assert!(e.contains("the state of P/shard 1 is gone") && e.contains("RemoveNode"), "{e}");
    stopped(registry);
    assert!(!gone.exists());
}
