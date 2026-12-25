//! The founding of a cluster: who founds it, what each node writes down and when, and what a node takes no number for.

use super::founding::new_cluster;
use super::number_tests::{started, stopped};
use super::tests::*;
use super::*;
use crate::config::Config;
use crate::testkit::free_port;
use saltydb_core::ElementType;
use std::path::{Path, PathBuf};

/// Nodes on this machine with one list of them each.
struct Nodes {
    dir: tempfile::TempDir,
    ports: HashMap<&'static str, u16>,
    replicas: u32,
}

impl Nodes {
    fn new(names: &[&'static str], replicas: u32) -> Nodes {
        let ports = names.iter().map(|n| (*n, free_port())).collect();
        Nodes { dir: tempfile::tempdir().unwrap(), ports, replicas }
    }

    fn folder(&self, me: &str, db: &str) -> PathBuf {
        self.dir.path().join(me).join(db)
    }

    /// Node `me` with this list of nodes, its databases' folders its own.
    fn listing(&self, me: &str, list: &[&str], catalog: &str, databases: &[&str]) -> Config {
        let list: Vec<String> =
            list.iter().map(|n| format!(r#"{{"Id":"{n}","Address":"127.0.0.1:{}"}}"#, self.ports[n])).collect();
        let of = |db: &&str| {
            let dir = self.folder(me, db).to_string_lossy().replace('\\', "/");
            format!(r#"{{"Name":"{db}","Storage":{{"DataDirectory":"{dir}","SyncMode":"Never"}}}}"#)
        };
        let databases: Vec<String> = databases.iter().map(of).collect();
        Config::from_json(&format!(
            r#"{{"Cluster":{{"NodeId":"{me}","CatalogNode":"{catalog}","Secret":"{WIRE_SECRET}","Replicas":{},"Nodes":[{}]}},"Databases":[{}]}}"#,
            self.replicas,
            list.join(","),
            databases.join(",")
        ))
        .unwrap()
    }

    fn start(&self, me: &str, list: &[&str]) -> Arc<Registry> {
        started(&self.listing(me, list, "a", &["P"]))
    }
}

fn cluster(node: &Arc<Registry>) -> &Arc<Cluster> {
    node.cluster().unwrap()
}

/// Whether each group of a database has a leader among these nodes that has
/// applied an entry of its own.
fn led(nodes: &[&Arc<Registry>], db: &str) -> bool {
    let shards = nodes.iter().map(|n| cluster(n).membership().shards.len()).max().unwrap_or(0) as u32;
    let leads = |n: &&Arc<Registry>, group: Group| {
        cluster(n).raft(db, group).is_some_and(|r| cluster(n).is_leader(&r) && cluster(n).leads_now(&r, db, group))
    };
    shards > 0 && [None].into_iter().chain((0..shards).map(Some)).all(|g| nodes.iter().any(|n| leads(n, g)))
}

/// Waits longer than `wait_for`: several nodes and their elections.
fn wait_long(what: &str, f: impl Fn() -> bool, seen: impl Fn() -> String) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !f() {
        assert!(Instant::now() < deadline, "not in time: {what}\n{}", seen());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What nodes say of themselves where a wait runs out.
fn said(nodes: &[&Arc<Registry>]) -> String {
    let of = |n: &&Arc<Registry>| {
        let c = cluster(n);
        format!("{} {:?} {:?}\n{}", c.config().node_id, c.held(), c.waits.lock(), c.consensus_report("P"))
    };
    nodes.iter().map(of).collect::<Vec<_>>().join("\n")
}

/// Waits until every group of database P is led by one of these nodes.
fn wait_led(nodes: &[&Arc<Registry>]) {
    wait_long("a leader of every group", || led(nodes, "P"), || said(nodes));
}

/// Dimensions D and M and cubes K0.. with 7 in the cell of each.
fn model(node: &Arc<Registry>, db: &str, cubes: usize) {
    let db = node.get(db).unwrap();
    for d in ["D", "M"] {
        let element = Op::AddElement {
            dimension: d.into(),
            hierarchy: String::new(),
            name: "x".into(),
            element_type: ElementType::Numeric,
        };
        db.execute(vec![Op::CreateDimension { name: d.into() }, element]).unwrap();
    }
    for i in 0..cubes {
        let name = format!("K{i}");
        db.execute(vec![Op::CreateCube { name: name.clone(), dimensions: vec!["D".into(), "M".into()] }]).unwrap();
        db.write_cell(&name, &["x".into(), "x".into()], 7.0).unwrap();
    }
}

/// The cell of a cube as this node's own copy has it.
fn own_cell(node: &Arc<Registry>, db: &str, cube: &str) -> Option<CellValue> {
    let model = node.get(db)?.model();
    let c = model.cube(cube).ok()?;
    model.read_many(c, &[&[0, 0]]).ok()?.pop()
}

/// Whether anything of a consensus group is in a node's folder.
fn groups_in(folder: &Path) -> bool {
    std::fs::read_dir(folder.join("raft")).is_ok_and(|d| d.flatten().any(|e| e.path().is_dir()))
}

/// The nodes that are there as a node's cluster numbers them.
fn numbering(node: &Arc<Registry>) -> Vec<(u64, String)> {
    cluster(node).membership().nodes.into_iter().map(|n| (n.id, n.name)).collect()
}

/// Whichever node starts first and in whatever order each lists them, the
/// nodes are numbered once, by the list of the `CatalogNode`, and every
/// group is led, those a single node has too. Until the last of them runs
/// nothing is founded: no group is on any disk, and the node that founds the
/// cluster says which node it waits for.
#[test]
fn a_cluster_is_founded_once_with_the_numbers_of_one_list() {
    let lists = |me: &str| match me {
        "a" => ["c", "a", "b"],
        "b" => ["b", "c", "a"],
        _ => ["a", "b", "c"],
    };
    for order in [["a", "b", "c"], ["a", "c", "b"], ["b", "a", "c"], ["b", "c", "a"], ["c", "a", "b"], ["c", "b", "a"]]
    {
        let nodes = Nodes::new(&["a", "b", "c"], 1);
        let mut running: Vec<Arc<Registry>> = order[..2].iter().map(|me| nodes.start(me, &lists(me))).collect();
        let at = order.iter().position(|me| *me == "a").unwrap();
        let said_so = || {
            let waits = running.get(at).map(|a| cluster(a).waiting());
            waits.is_none_or(|w| w.starts_with(&format!("node {} (", order[2])))
        };
        wait_long("the node waited for", said_so, || said(&running.iter().collect::<Vec<_>>()));
        std::thread::sleep(Duration::from_millis(300));
        for (me, node) in order.iter().zip(&running) {
            assert!(!groups_in(&nodes.folder(me, "P")), "a group on node {me} before node {} runs", order[2]);
            assert!(cluster(node).raft("P", None).is_none());
            let why = cluster(node).waiting();
            assert!(*me == "a" || why.contains("has no number in the cluster yet"), "{why}");
            let change = vec![Op::CreateDimension { name: "Early".into() }];
            let e = node.get("P").unwrap().execute(change).unwrap_err().to_string();
            assert!(e.contains("has no nodes yet"), "{e}");
        }
        running.push(nodes.start(order[2], &lists(order[2])));
        let all: Vec<&Arc<Registry>> = running.iter().collect();
        wait_led(&all);
        let named: Vec<(u64, String)> = [(1, "c"), (2, "a"), (3, "b")].map(|(n, name)| (n, name.into())).to_vec();
        let id = cluster(all[0]).held().cluster;
        for (me, node) in order.iter().zip(&all) {
            assert_eq!(numbering(node), named, "{order:?} on {me}");
            let number = named.iter().find(|n| n.1 == *me).unwrap().0;
            assert_eq!(cluster(node).held(), Numbered { cluster: id, number }, "{order:?} on {me}");
        }
        assert!(id > 1 << 40, "an id of no time: {id}");
        model(all[0], "P", 3);
        running.into_iter().for_each(stopped);
    }
}

/// Every node names the same one as the `CatalogNode`: of two that each take
/// themselves for it none founds the cluster, and both say why.
#[test]
fn two_nodes_that_each_would_found_the_cluster_found_none() {
    let nodes = Nodes::new(&["a", "b"], 2);
    let (a, b) = (nodes.start("a", &["a", "b"]), started(&nodes.listing("b", &["a", "b"], "b", &["P"])));
    for (node, other) in [(&a, "b"), (&b, "a")] {
        let says = || cluster(node).waiting().contains(&format!("node {other} (Cluster.CatalogNode): every node must"));
        wait_long("the reason", says, || said(&[&a, &b]));
    }
    std::thread::sleep(Duration::from_millis(600));
    for (me, node) in [("a", &a), ("b", &b)] {
        assert!(!groups_in(&nodes.folder(me, "P")) && !cluster(node).has_place("P"), "founded by {me}");
    }
    [a, b].into_iter().for_each(stopped);
}

/// A founding that stopped anywhere is finished as the nodes run again: once
/// some of them have a number, once all have and the founder has written none
/// down, once it has, and once a group's log was made and the group not set
/// up. One cluster comes of it, and every group is led.
#[test]
fn a_founding_that_stopped_halfway_is_finished() {
    for stops_after in ["some", "all", "founded", "log made"] {
        let nodes = Nodes::new(&["a", "b", "c"], 3);
        let list = ["a", "b", "c"];
        let (b, c) = (nodes.start("b", &list), nodes.start("c", &list));
        // (Node a serves, and does by hand what it does as it starts.)
        let a = Arc::new(Registry::open(&nodes.listing("a", &list, "a", &["P"])).unwrap());
        let ca = cluster(&a);
        let _ = ca.registry.set(Arc::downgrade(&a));
        let m = ca.planned().unwrap();
        let of = |number: NodeId| Msg::TakeNumber {
            databases: vec!["P".into()],
            number,
            membership: m.clone(),
            founding: true,
        };
        let db = a.get("P").unwrap().clone();
        match stops_after {
            "some" => drop(ca.ask_unnumbered(&m.nodes[1], &of(2)).unwrap()),
            "all" => (2..4).for_each(|n| drop(ca.ask_unnumbered(&m.nodes[n as usize - 1], &of(n)).unwrap())),
            _ => ca.found_database(&db, &m).unwrap(),
        }
        if stops_after == "log made" {
            drop(ca.open_log(&db, None).unwrap());
            drop(ca.open_log(&db, Some(1)).unwrap());
        }
        assert_eq!(cluster(&b).held(), Numbered { cluster: m.cluster, number: 2 });
        assert_eq!(cluster(&c).held().number, if stops_after == "some" { 0 } else { 3 });
        drop(db);
        [a, b].into_iter().for_each(stopped);
        // (Node b keeps the number it was given through its own restart.)
        let b = nodes.start("b", &list);
        assert_eq!(cluster(&b).held(), Numbered { cluster: m.cluster, number: 2 });
        assert!(cluster(&b).raft("P", None).is_none(), "a group before the cluster is founded");
        let a = nodes.start("a", &list);
        let all = [&a, &b, &c];
        wait_led(&all);
        let founded = matches!(stops_after, "founded" | "log made");
        for (n, node) in all.iter().enumerate() {
            assert_eq!(cluster(node).held().number, n as u64 + 1, "stopped after {stops_after}");
            assert_eq!(cluster(node).held().cluster == m.cluster, founded, "stopped after {stops_after}");
        }
        model(&b, "P", 3);
        [a, b, c].into_iter().for_each(stopped);
    }
}

/// Node `me`, which takes the number it is given and dies: nothing it is
/// asked after is answered.
fn takes_its_number_and_dies(nodes: &Nodes, me: &str, list: &[&str]) {
    let node = Cluster::open(nodes.listing(me, list, "a", &["P"]).cluster.unwrap(), HashMap::new());
    let listener = TcpListener::bind(("127.0.0.1", nodes.ports[me])).unwrap();
    std::thread::spawn(move || loop {
        let (s, _) = listener.accept().unwrap();
        let mut s = Wire::Plain(s);
        if admit(&mut s, &node, Instant::now() + HANDSHAKE_DEADLINE).is_none() {
            continue;
        }
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        match read_msg(&mut s) {
            Ok(Msg::Number) => {
                let _ = write_msg(&mut s, &Msg::NumberIs { held: NO_NUMBER, next: 0, without: Vec::new() });
            }
            Ok(Msg::TakeNumber { .. }) => {
                let _ = write_msg(&mut s, &Msg::Ok);
                return;
            }
            _ => {}
        }
    });
}

/// Each first node of a shard sets the shard's group up, all with the same
/// members: one that died before it had spoken to the others does not leave
/// the shard without a leader, whichever of its nodes it was, and is removed.
/// (Only the first of them set the group up. With that one gone nobody led
/// the shard, for good, and neither could the node be removed, as a leader is
/// needed for that, nor another be added.)
#[test]
fn a_shard_is_led_though_its_first_node_died_before_it_spoke() {
    let nodes = Nodes::new(&["a", "b", "c"], 3);
    let list = ["a", "b", "c"];
    takes_its_number_and_dies(&nodes, "b", &list);
    let c = nodes.start("c", &list);
    let a = nodes.start("a", &list);
    assert_eq!(cluster(&a).membership().shards[1], [2, 3, 1], "the shard of which the dead node is the first");
    wait_led(&[&a, &c]);
    model(&c, "P", 3);
    cluster(&a).remove_node("b").unwrap();
    for shard in 0..3 {
        let members = |n: &Arc<Registry>| cluster(n).committed_members("P", Some(shard)).map(|(_, m)| m);
        wait_long("the members", || [&a, &c].iter().all(|n| members(n) == Some(vec![1, 3])), || said(&[&a, &c]));
    }
    [a, c].into_iter().for_each(stopped);
}

/// The shards of a cluster just founded are led by the first of their nodes,
/// and so by one node each. (The node with the highest number got the votes
/// for all of them, each of their nodes having asked for them, and led every
/// shard until the cluster was started again.)
#[test]
fn the_shards_of_a_new_cluster_are_led_by_a_node_each() {
    let nodes = Nodes::new(&["a", "b", "c"], 3);
    let list = ["a", "b", "c"];
    let running = list.map(|me| nodes.start(me, &list));
    let leads = |n: &Arc<Registry>, s: u32| cluster(n).raft("P", Some(s)).is_some_and(|r| cluster(n).is_leader(&r));
    let each = || (0..3).all(|s| leads(&running[s as usize], s));
    wait_long("each node to lead a shard", each, || said(&running.iter().collect::<Vec<_>>()));
    model(&running[0], "P", 3);
    running.into_iter().for_each(stopped);
}

/// A group is set up before a message reaches it: one that comes as the
/// group is started does not keep the node from setting it up. (A vote
/// asked for first made it one that is set up already, with no members.)
#[test]
fn a_message_does_not_keep_a_group_from_being_set_up() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 24, &["a", "b"], WIRE_SECRET);
    let db = registry.get("P").unwrap().clone();
    let starting = AtomicBool::new(true);
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                while starting.load(Ordering::Acquire) {
                    for shard in 0..24 {
                        // (Asked of the group itself, once it is there.)
                        if let Some(raft) = cluster.raft("P", Some(shard)) {
                            let vote = VoteRequest::new(openraft::Vote::new(3, 2), None);
                            let _ = cluster.run(async move { raft.vote(vote).await });
                        }
                    }
                }
            });
        }
        let shards = cluster.membership().shards_of(1);
        shards.iter().for_each(|shard| start_group(&cluster, &db, Some(*shard), None).unwrap());
        starting.store(false, Ordering::Release);
        for shard in shards {
            let raft = cluster.raft("P", Some(shard)).unwrap();
            let members =
                || raft.metrics().borrow_watched().membership_config.membership().voter_ids().collect::<Vec<_>>();
            wait_long("its members", || members() == [1], || cluster.consensus_report("P"));
        }
    });
    drop(db);
    stopped_with(registry, cluster);
}

fn stopped_with(registry: Arc<Registry>, cluster: Arc<Cluster>) {
    drop(cluster);
    stopped(registry);
}

/// Node b of a cluster of a and b with databases P and Q, served and not
/// started, and the cluster 10 it is to be founded in.
fn node_b(dir: &Path) -> (Arc<Registry>, ClusterMembership) {
    let of = |db: &str| {
        let dir = dir.join(db).to_string_lossy().replace('\\', "/");
        format!(r#"{{"Name":"{db}","Storage":{{"DataDirectory":"{dir}","SyncMode":"Never"}}}}"#)
    };
    let cfg = Config::from_json(&format!(
        r#"{{"Cluster":{{"NodeId":"b","CatalogNode":"a","Secret":"{WIRE_SECRET}","Shards":2,"Replicas":1,"Nodes":[{{"Id":"a","Address":"127.0.0.1:1"}},{{"Id":"b","Address":"127.0.0.1:2"}}]}},"Databases":[{},{}]}}"#,
        of("P"),
        of("Q")
    ))
    .unwrap();
    let registry = Arc::new(Registry::open(&cfg).unwrap());
    let _ = cluster(&registry).registry.set(Arc::downgrade(&registry));
    let m = cluster(&registry).listed(10);
    (registry, m)
}

/// The number node b's folder of a database keeps, read as at a start.
fn kept(dir: &Path, db: &str) -> Option<Numbered> {
    let place: Option<Place> = crate::raft::read_kept(&dir.join(db).join("raft").join("node")).unwrap();
    place.map(|p| p.held())
}

/// What a node takes no number for, each refused for its own reason and
/// nothing written: a folder has one number for good once a group ran in it,
/// and a message of an attempt given up comes too late.
#[test]
fn a_number_is_taken_only_where_none_counts() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, m) = node_b(dir.path());
    let b = cluster(&registry).clone();
    let p = ["P".to_string()];
    let give = |from: &str, databases: &[String], number: NodeId, m: &ClusterMembership, founding: bool| {
        b.take_number(from, databases, number, m, founding).map_err(|e| e.to_string())
    };
    let refused = |e: std::result::Result<(), String>, why: &str| {
        let e = e.expect_err(why);
        assert!(e.contains(why), "{e}");
    };
    let with = |change: fn(&mut ClusterMembership)| {
        let mut m = m.clone();
        change(&mut m);
        m
    };
    refused(give("a", &p, 1, &m, true), "number 1 is another node's");
    refused(give("c", &p, 2, &m, true), "every node must name the same one");
    refused(give("a", &["P".into(), "R".into()], 2, &m, true), "it has no database 'R'");
    refused(give("a", &p, 2, &with(|m| m.shards = vec![vec![1]]), true), "its Cluster.Shards is 2");
    refused(give("a", &p, 2, &with(|m| m.next = 2), true), "is no number given before 2");
    assert_eq!((b.held(), kept(dir.path(), "P")), (NO_NUMBER, None), "a refused number was written down");

    // The founding tried again replaces a number, one given up does not.
    let held = |cluster, number| Numbered { cluster, number };
    give("a", &p, 2, &m, true).unwrap();
    assert_eq!((b.held(), kept(dir.path(), "P")), (held(10, 2), Some(held(10, 2))));
    give("a", &["Q".into()], 2, &with(|m| m.cluster = 12), true).unwrap();
    assert_eq!((b.held(), kept(dir.path(), "Q")), (held(12, 2), Some(held(12, 2))));
    assert_eq!(kept(dir.path(), "P"), None, "two numbers in one node's folders");
    give("a", &p, 2, &with(|m| m.cluster = 12), true).unwrap();
    refused(give("a", &p, 2, &with(|m| m.cluster = 11), true), "it was given a later one");
    // Nor does one given to add the node before the last one was.
    let joined = with(|m| (m.cluster, m.next, m.nodes[1].id, m.shards[1]) = (12, 7, 6, vec![6]));
    give("c", &p, 6, &joined, false).unwrap();
    assert_eq!(kept(dir.path(), "Q"), None);
    give("c", &["Q".into()], 6, &joined, false).unwrap();
    let late = with(|m| (m.cluster, m.next, m.nodes[1].id, m.shards[1]) = (12, 6, 5, vec![5]));
    refused(give("c", &p, 5, &late, false), "it was given a later one");

    // Once a group ran in the folder of P the number stays.
    let db = registry.get("P").unwrap().clone();
    start_group(&b, &db, None, Some(6)).unwrap();
    give("c", &p, 6, &joined, false).expect("the same once more");
    refused(give("a", &p, 6, &joined, true), "database 'P' is in a cluster there");
    let mut next = joined.clone();
    (next.next, next.nodes[1].id, next.shards[1]) = (9, 8, vec![8]);
    refused(give("c", &["Q".into()], 8, &next, false), "it is number 6 of a cluster already");
    // A database configured later is founded with the nodes of now only.
    let mut stale = joined.clone();
    stale.next = 8;
    refused(give("a", &["Q".into()], 6, &stale, true), "the cluster's nodes were changed since");
    give("a", &["Q".into()], 6, &joined, true).unwrap();
    assert_eq!((b.held(), kept(dir.path(), "P")), (held(12, 6), Some(held(12, 6))));
    drop(db);
    stopped_with(registry, b);

    // (A cluster founded anew is told from every one before it.)
    assert!(m.cluster < new_cluster(0) && new_cluster(u64::MAX - 7) == u64::MAX - 6);

    // Nor does a database with data in it take one.
    let alone = tempfile::tempdir().unwrap();
    let (registry, _) = node_b(alone.path());
    drop(registry);
    let single = |db: &str| {
        let folder = alone.path().join(db).to_string_lossy().replace('\\', "/");
        Config::from_json(&format!(r#"{{"Databases":[{{"Name":"{db}","Storage":{{"DataDirectory":"{folder}"}}}}]}}"#))
    };
    let own = started(&single("P").unwrap());
    own.get("P").unwrap().execute(vec![Op::CreateDimension { name: "D".into() }]).unwrap();
    stopped(own);
    let (registry, m) = node_b(alone.path());
    let e = cluster(&registry).take_number("a", &p, 2, &m, true).unwrap_err().to_string();
    assert!(e.contains("holds data from before it joined the cluster"), "{e}");
    assert_eq!(kept(alone.path(), "P"), None);
    stopped(registry);
}

/// A node stopped between two of its databases' folders has no number at its
/// next start: nobody counts it, as it was not told to be taken. One whose
/// groups ran keeps the number of those.
#[test]
fn folders_given_two_numbers_are_a_node_without_one() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, m) = node_b(dir.path());
    let both = ["P".to_string(), "Q".to_string()];
    cluster(&registry).take_number("a", &both, 2, &m, true).unwrap();
    let place = cluster(&registry).places.lock().get("Q").unwrap().clone();
    let other = Place { membership: ClusterMembership { cluster: 12, ..m }, ..place };
    other.write(registry.get("Q").unwrap()).unwrap();
    stopped(registry);
    let (registry, _) = node_b(dir.path());
    assert_eq!(cluster(&registry).held(), NO_NUMBER);
    let used = Place { started: [None].into(), ..other };
    used.write(registry.get("Q").unwrap()).unwrap();
    stopped(registry);
    let (registry, _) = node_b(dir.path());
    assert_eq!(cluster(&registry).held(), Numbered { cluster: 12, number: 2 });
    assert!(!cluster(&registry).has_place("P"));
    stopped(registry);
}

/// The shards of a node that was added are set up by none but their nodes of
/// before: started again before their first entries came, it waits for those.
/// (With one copy of each shard it would be the only member of a group, and
/// lead it, empty.)
#[test]
fn a_node_added_sets_up_no_group() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, mut m) = node_b(dir.path());
    (m.next, m.nodes[1].id, m.shards) = (7, 6, vec![vec![1], vec![6]]);
    let b = cluster(&registry);
    b.take_number("a", &["P".into()], 6, &m, false).unwrap();
    let vote = Msg::Vote { db: "P".into(), group: None, req: VoteRequest::new(openraft::Vote::new(0, 1), None) };
    handle(b, vote, 6).unwrap();
    start_group(b, registry.get("P").unwrap(), Some(1), None).unwrap();
    for group in [None, Some(1)] {
        let raft = b.raft("P", group).unwrap();
        let members = raft.metrics().borrow_watched().membership_config.membership().voter_ids().count();
        assert_eq!(members, 0, "{group:?} was set up");
    }
    stopped(registry);
}

/// A node that joins reads in the catalog's log what the cluster was before
/// it had its number, and is in none of it: it stays what it was told it is.
/// (Taken for the cluster's nodes of now, it was a node removed: its member
/// of the catalog's group was to be shut down, and it refused its shards.)
#[test]
fn a_membership_of_before_is_passed_over() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, mut m) = node_b(dir.path());
    (m.next, m.nodes[1].id, m.shards) = (7, 6, vec![vec![1], vec![6]]);
    let b = cluster(&registry);
    b.take_number("a", &["P".into()], 6, &m, false).unwrap();
    let mut before = m.clone();
    (before.next, before.shards) = (6, vec![vec![1], vec![1]]);
    before.nodes.pop();
    b.apply_membership(&before);
    assert_eq!(b.membership(), m, "taken for the cluster's nodes of now");
    before.next = 8;
    b.apply_membership(&before);
    assert_eq!(b.membership(), before);
    stopped(registry);
}

/// A node whose data folder was emptied takes part in nothing and founds
/// nothing, the one that founded the cluster neither: no group, no vote. It
/// says what is to be done, and removed and added again it has everything
/// back, under a number no node had.
#[test]
fn a_node_whose_folder_was_emptied_waits_to_be_added_again() {
    let nodes = Nodes::new(&["a", "b", "c"], 3);
    let list = ["a", "b", "c"];
    let mut running: Vec<(&str, Arc<Registry>)> = list.iter().map(|me| (*me, nodes.start(me, &list))).collect();
    let all = |running: &[(&str, Arc<Registry>)]| {
        wait_led(&running.iter().map(|(_, n)| n).collect::<Vec<_>>());
    };
    all(&running);
    model(&running[1].1, "P", 3);
    let mut given = 3;
    for me in ["c", "a"] {
        let at = running.iter().position(|(n, _)| *n == me).unwrap();
        stopped(running.remove(at).1);
        std::fs::remove_dir_all(nodes.folder(me, "P")).unwrap();
        let wiped = nodes.start(me, &list);
        std::thread::sleep(Duration::from_millis(1200));
        let refs: Vec<&Arc<Registry>> = running.iter().map(|(_, n)| n).chain([&wiped]).collect();
        assert_eq!(cluster(&wiped).held(), NO_NUMBER, "{}", said(&refs));
        assert!(!groups_in(&nodes.folder(me, "P")) && cluster(&wiped).raft("P", None).is_none());
        let why = cluster(&wiped).waiting();
        assert!(why.contains("RemoveNode") && why.contains("AddNode"), "{why}");
        let through = cluster(&running[0].1);
        through.remove_node(me).unwrap();
        through.add_node(me, &format!("127.0.0.1:{}", nodes.ports[me])).unwrap();
        let number = cluster(&wiped).held().number;
        assert!(number > given, "number {number} for a second node");
        given = number;
        let has = || (0..3).all(|k| own_cell(&wiped, "P", &format!("K{k}")) == Some(CellValue::Number(7.0)));
        wait_long("the cells on the node added again", has, || said(&refs));
        running.push((me, wiped));
        all(&running);
    }
    running.into_iter().for_each(|(_, n)| stopped(n));
}

/// A database that is configured later is founded with the nodes the cluster
/// has by then, one added since among them, each under its number. While one
/// of them is down it is not, and that keeps no node from being removed; it
/// is founded without the node then. One node's folder of one database
/// emptied leaves the node out of that database only, on the node that
/// founded it too.
#[test]
fn a_database_configured_later_is_founded_with_the_nodes_of_now() {
    let nodes = Nodes::new(&["a", "b", "c", "d"], 3);
    let lists = |me: &str| if me == "d" { vec!["a", "b", "c", "d"] } else { vec!["a", "b", "c"] };
    let start = |me: &str, dbs: &[&str]| started(&nodes.listing(me, &lists(me), "a", dbs));
    let names = ["a", "b", "c", "d"];
    let first: Vec<Arc<Registry>> = names.iter().map(|me| start(me, &["P"])).collect();
    wait_led(&first.iter().collect::<Vec<_>>());
    cluster(&first[1]).add_node("d", &format!("127.0.0.1:{}", nodes.ports["d"])).unwrap();
    let numbered: Vec<Numbered> = first.iter().map(|n| cluster(n).held()).collect();
    first.into_iter().for_each(stopped);

    // (Node b is down.)
    let some: Vec<Arc<Registry>> = ["a", "c", "d"].iter().map(|me| start(me, &["Budget", "P"])).collect();
    let refs: Vec<&Arc<Registry>> = some.iter().collect();
    wait_led(&refs);
    wait_long("the reason", || cluster(refs[0]).waiting().contains("node b ("), || said(&refs));
    assert!(refs.iter().all(|n| !cluster(n).has_place("Budget")));
    cluster(refs[1]).remove_node("b").unwrap();
    wait_long("the database founded", || led(&refs, "Budget"), || said(&refs));
    model(refs[2], "Budget", 3);
    for (node, number) in refs.iter().zip([numbered[0], numbered[2], numbered[3]]) {
        assert_eq!(cluster(node).held(), number);
        let place = cluster(node).places.lock().get("Budget").unwrap().clone();
        assert_eq!((place.held(), place.membership.nodes.len()), (number, 3));
    }
    model(refs[0], "P", 3);
    drop(refs);

    // Node a loses the folder of one.
    let mut some = some;
    stopped(some.remove(0));
    std::fs::remove_dir_all(nodes.folder("a", "Budget")).unwrap();
    some.insert(0, start("a", &["Budget", "P"]));
    let refs: Vec<&Arc<Registry>> = some.iter().collect();
    let says = || cluster(refs[0]).waiting().contains("database 'Budget' is in a cluster there");
    wait_long("the reason", says, || said(&refs));
    assert!(cluster(refs[0]).raft("Budget", None).is_none() && !groups_in(&nodes.folder("a", "Budget")));
    assert_eq!(cluster(refs[0]).held(), numbered[0]);
    refs[0].get("P").unwrap().write_cell("K0", &["x".into(), "x".into()], 8.0).unwrap();
    for db in ["P", "Budget"] {
        wait_long("the others lead it", || led(&refs, db), || said(&refs));
    }
    some.into_iter().for_each(stopped);
}
