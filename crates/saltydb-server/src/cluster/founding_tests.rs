//! The founding of a cluster: who founds it, what each node writes down and when, and what a node takes no number for.

use super::founding::new_cluster;
use super::number_tests::{started, stopped};
use super::tests::*;
use super::*;
use crate::config::Config;
use crate::testkit::free_port;
use crate::testkit::http::Answered;
use saltydb_core::ElementType;
use std::path::{Path, PathBuf};

/// Nodes on this machine with one list of them each.
pub(super) struct Nodes {
    pub(super) dir: tempfile::TempDir,
    pub(super) ports: HashMap<&'static str, u16>,
    pub(super) replicas: u32,
    pub(super) election_timeout_ms: u64,
    _turn: Turn,
}

/// The clusters of these tests that run at once: more of them, each of three
/// to five nodes, starve each other's elections on a machine of a few cores.
const AT_ONCE: usize = 3;
static RUNNING: (Mutex<usize>, parking_lot::Condvar) = (Mutex::new(0), parking_lot::Condvar::new());

struct Turn;

impl Turn {
    fn wait() -> Turn {
        let mut running = RUNNING.0.lock();
        RUNNING.1.wait_while(&mut running, |n| *n >= AT_ONCE);
        *running += 1;
        Turn
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        *RUNNING.0.lock() -= 1;
        RUNNING.1.notify_one();
    }
}

impl Nodes {
    pub(super) fn new(names: &[&'static str], replicas: u32) -> Nodes {
        let _turn = Turn::wait();
        let ports = names.iter().map(|n| (*n, free_port())).collect();
        Nodes { dir: tempfile::tempdir().unwrap(), ports, replicas, election_timeout_ms: 250, _turn }
    }

    pub(super) fn folder(&self, me: &str, db: &str) -> PathBuf {
        self.dir.path().join(me).join(db)
    }

    /// Node `me` with this list of nodes, its databases' folders its own.
    pub(super) fn listing(&self, me: &str, list: &[&str], catalog: &str, databases: &[&str]) -> Config {
        let list: Vec<String> =
            list.iter().map(|n| format!(r#"{{"Id":"{n}","Address":"127.0.0.1:{}"}}"#, self.ports[n])).collect();
        let of = |db: &&str| {
            let dir = self.folder(me, db).to_string_lossy().replace('\\', "/");
            format!(r#"{{"Name":"{db}","Storage":{{"DataDirectory":"{dir}","SyncMode":"Never"}}}}"#)
        };
        let databases: Vec<String> = databases.iter().map(of).collect();
        Config::from_json(&format!(
            r#"{{"Cluster":{{"NodeId":"{me}","CatalogNode":"{catalog}","Secret":"{WIRE_SECRET}","Replicas":{},"ElectionTimeoutMs":{},"Nodes":[{}]}},"Databases":[{}]}}"#,
            self.replicas,
            self.election_timeout_ms,
            list.join(","),
            databases.join(",")
        ))
        .unwrap()
    }

    pub(super) fn start(&self, me: &str, list: &[&str]) -> Arc<Registry> {
        started(&self.listing(me, list, "a", &["P"]))
    }
}

pub(super) fn cluster(node: &Arc<Registry>) -> &Arc<Cluster> {
    node.cluster().unwrap()
}

/// Whether each group of a database has a leader among these nodes that has
/// applied an entry of its own.
pub(super) fn led(nodes: &[&Arc<Registry>], db: &str) -> bool {
    let shards = nodes.iter().map(|n| cluster(n).membership().shards.len()).max().unwrap_or(0) as u32;
    let leads = |n: &&Arc<Registry>, group: Group| {
        cluster(n).raft(db, group).is_some_and(|r| cluster(n).is_leader(&r) && cluster(n).leads_now(&r, db, group))
    };
    shards > 0 && [None].into_iter().chain((0..shards).map(Some)).all(|g| nodes.iter().any(|n| leads(n, g)))
}

/// Waits longer than `wait_for`: several nodes and their elections.
pub(super) fn wait_long(what: &str, f: impl Fn() -> bool, seen: impl Fn() -> String) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !f() {
        assert!(Instant::now() < deadline, "not in time: {what}\n{}", seen());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What nodes say of themselves where a wait runs out.
pub(super) fn said(nodes: &[&Arc<Registry>]) -> String {
    let of = |n: &&Arc<Registry>| {
        let c = cluster(n);
        format!("{} {:?} {:?}\n{}", c.config().node_id, c.held(), c.waits.lock(), c.consensus_report("P"))
    };
    nodes.iter().map(of).collect::<Vec<_>>().join("\n")
}

/// Waits until every group of database P is led by one of these nodes.
pub(super) fn wait_led(nodes: &[&Arc<Registry>]) {
    wait_long("a leader of every group", || led(nodes, "P"), || said(nodes));
}

/// Dimensions D and M and cubes K0.. with 7 in the cell of each.
pub(super) fn model(node: &Arc<Registry>, db: &str, cubes: usize) {
    let db = node.get(db).unwrap();
    for d in ["D", "M"] {
        let element = Op::AddElement {
            dimension: d.into(),
            hierarchy: String::new(),
            name: "x".into(),
            element_type: ElementType::Numeric,
        };
        again(|| db.execute(vec![Op::CreateDimension { name: d.into() }, element.clone()]));
    }
    for i in 0..cubes {
        let name = format!("K{i}");
        again(|| db.execute(vec![Op::CreateCube { name: name.clone(), dimensions: vec!["D".into(), "M".into()] }]));
        write(node, db.name(), &name, 7.0);
    }
}

/// Sets the cell of a cube, again where its shard changed its leader
/// meanwhile (a busy machine).
pub(super) fn write(node: &Arc<Registry>, db: &str, cube: &str, value: f64) {
    let db = node.get(db).unwrap();
    again(|| db.write_cell(cube, &["x".into(), "x".into()], value));
}

/// Asks a node for something until it is done: on a busy machine one may not
/// answer in time.
pub(super) fn again<T>(f: impl Fn() -> Result<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match f() {
            Ok(done) => return done,
            Err(e) => assert!(matches!(e, Error::Cluster { .. }) && Instant::now() < deadline, "{e}"),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The cell of a cube as this node's own copy has it.
pub(super) fn own_cell(node: &Arc<Registry>, db: &str, cube: &str) -> Option<CellValue> {
    let model = node.get(db)?.model();
    let c = model.cube(cube).ok()?;
    model.read_many(c, &[&[0, 0]]).ok()?.pop()
}

/// Whether anything of a consensus group is in a node's folder.
pub(super) fn groups_in(folder: &Path) -> bool {
    std::fs::read_dir(folder.join("raft")).is_ok_and(|d| d.flatten().any(|e| e.path().is_dir()))
}

/// The nodes that are there as a node's cluster numbers them.
pub(super) fn numbering(node: &Arc<Registry>) -> Vec<(u64, String)> {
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
        let m = again(|| ca.planned());
        let of = |number: NodeId| Msg::TakeNumber {
            databases: vec!["P".into()],
            number,
            membership: m.clone(),
            founding: true,
        };
        let db = a.get("P").unwrap().clone();
        match stops_after {
            "some" => drop(again(|| ca.ask_unnumbered(&m.nodes[1], &of(2)))),
            "all" => (2..4).for_each(|n| drop(again(|| ca.ask_unnumbered(&m.nodes[n as usize - 1], &of(n))))),
            _ => again(|| ca.found_database(&db, &m)),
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
                let _ = write_msg(
                    &mut s,
                    &Msg::NumberIs(NumberTold {
                        node: "x".into(),
                        held: NO_NUMBER,
                        used: None,
                        without: Vec::new(),
                        founded: Vec::new(),
                        given: Vec::new(),
                    }),
                );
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
    again(|| cluster(&a).remove_node("b"));
    for shard in 0..3 {
        let members = |n: &Arc<Registry>| cluster(n).committed_members("P", Some(shard)).map(|(_, m)| m);
        wait_long("the members", || [&a, &c].iter().all(|n| members(n) == Some(vec![1, 3])), || said(&[&a, &c]));
    }
    [a, c].into_iter().for_each(stopped);
}

/// The shards of a cluster just founded are led by the first of their nodes,
/// and so by one node each. (Were each of a shard's nodes to ask for the
/// others' votes as it sets the shard up, the one with the highest number got
/// them, for every shard, and led them all until the cluster was started
/// again.) Tried a few times: on a busy machine another may be elected.
#[test]
fn the_shards_of_a_new_cluster_are_led_by_a_node_each() {
    let list = ["a", "b", "c"];
    let leads = |n: &Arc<Registry>, s: u32| cluster(n).raft("P", Some(s)).is_some_and(|r| cluster(n).is_leader(&r));
    let founded = |_| {
        let nodes = Nodes::new(&list, 3);
        let running = list.map(|me| nodes.start(me, &list));
        wait_led(&running.iter().collect::<Vec<_>>());
        if (0..3).all(|s| leads(&running[s as usize], s)) {
            return Some((nodes, running));
        }
        running.into_iter().for_each(stopped);
        None
    };
    let (nodes, running) = (0..5).find_map(founded).expect("another node than its first leads a shard");
    model(&running[0], "P", 3);
    // (That each has the model is written down, though nobody asked one for
    // the database: stopped now, it serves it without the others.)
    let all_kept = || list.iter().all(|me| has_model(&nodes.folder(me, "P")));
    wait_long("it to be written down", all_kept, || said(&running.iter().collect::<Vec<_>>()));
    running.into_iter().for_each(stopped);
}

/// Each node that sets a shard's group up has the same first entry for it,
/// that of the first of them, and has given no vote: whichever of them is
/// there elects a leader, and none has more than another. (With an entry each
/// under its own number only the node of the highest got every vote, and the
/// others asked for them in vain, over and over on a busy machine.)
#[test]
fn a_shards_first_entry_is_the_same_on_each_of_its_nodes() {
    let nodes = Nodes::new(&["a", "b"], 2);
    let node = Arc::new(Registry::open(&nodes.listing("b", &["a", "b"], "a", &["P"])).unwrap());
    let b = cluster(&node);
    let _ = b.registry.set(Arc::downgrade(&node));
    let m = b.listed(10);
    assert_eq!(m.shards, [[1, 2], [2, 1]]);
    b.take_number("a", &["P".into()], 2, &m, true).unwrap();
    // (Held: it calls no election.)
    for shard in [0, 1] {
        start_group(b, node.get("P").unwrap(), Some(shard), None).unwrap();
        b.hold("P", Some(shard), true).unwrap();
        let log = b.logs.lock().get(&("P".to_string(), Some(shard))).unwrap().clone();
        let first = u64::from(shard) + 1;
        let entry = LogId { leader_id: crate::raft::leader(0, first), index: 0 };
        assert_eq!(log.log_id_at(0).unwrap(), Some(entry), "shard {shard}");
        let raft = b.raft("P", Some(shard)).unwrap();
        let members = || raft.metrics().borrow_watched().membership_config.membership().voter_ids().collect::<Vec<_>>();
        wait_for(|| members() == [1, 2]);
    }
    stopped(node);
}

/// Whether a database's folder keeps that its node had the model.
pub(super) fn has_model(folder: &Path) -> bool {
    let place: Option<Place> = crate::raft::read_kept(&folder.join("raft").join("node")).unwrap();
    place.is_some_and(|p| p.caught_up)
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
pub(super) fn node_b(dir: &Path) -> (Arc<Registry>, ClusterMembership) {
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
pub(super) fn kept(dir: &Path, db: &str) -> Option<Numbered> {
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
    // Nor does a founding take the place of that: node a lost its folders.
    refused(give("a", &p, 2, &with(|m| m.cluster = 13), true), "it is being added to a cluster that runs");
    assert_eq!((b.held(), kept(dir.path(), "P")), (held(12, 6), Some(held(12, 6))));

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
    let nodes = Nodes::new(&["a", "b", "c", "d"], 3);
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
        // (The founder tells nobody a number: node d, which is new and may
        // be about to be added, among them.)
        let with_new = ["a", "b", "c", "d"];
        let new = (me == "a").then(|| nodes.start("d", &with_new));
        let wiped = nodes.start(me, if me == "a" { &with_new } else { &list });
        std::thread::sleep(Duration::from_millis(1200));
        let refs: Vec<&Arc<Registry>> = running.iter().map(|(_, n)| n).chain([&wiped]).collect();
        assert_eq!(cluster(&wiped).held(), NO_NUMBER, "{}", said(&refs));
        assert_eq!(closed(&wiped, "P"), Some(cluster(&wiped).waiting()));
        assert!(!groups_in(&nodes.folder(me, "P")) && cluster(&wiped).raft("P", None).is_none());
        let why = cluster(&wiped).waiting();
        assert!(why.contains("RemoveNode") && why.contains("AddNode"), "{why}");
        if let Some(new) = new {
            let says = || cluster(&wiped).waiting().contains("of a cluster already");
            wait_long("every node to answer", says, || said(&refs));
            assert_eq!(cluster(&new).held(), NO_NUMBER, "a number of a second cluster");
            stopped(new);
        }
        let through = cluster(&running[0].1);
        again(|| through.remove_node(me));
        again(|| through.add_node(me, &format!("127.0.0.1:{}", nodes.ports[me])));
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
    again(|| cluster(&first[1]).add_node("d", &format!("127.0.0.1:{}", nodes.ports["d"])));
    let numbered: Vec<Numbered> = first.iter().map(|n| cluster(n).held()).collect();
    first.into_iter().for_each(stopped);

    // (Node b is down.)
    let some: Vec<Arc<Registry>> = ["a", "c", "d"].iter().map(|me| start(me, &["Budget", "P"])).collect();
    let refs: Vec<&Arc<Registry>> = some.iter().collect();
    wait_led(&refs);
    // (The others are not to be emptied and added again for it.)
    let why = closed(refs[1], "Budget").unwrap();
    assert!(
        why.contains("node a (Cluster.CatalogNode) founds it once every node") && !why.contains("AddNode"),
        "{why}"
    );
    let m = cluster(refs[1]).membership();
    cluster(refs[1]).membership.write().nodes.retain(|n| n.name != "a");
    let why = closed(refs[1], "Budget").unwrap();
    assert!(why.contains("is none of the cluster's nodes: name one of them as the CatalogNode"), "{why}");
    *cluster(refs[1]).membership.write() = m;
    wait_long("the reason", || cluster(refs[0]).waiting().contains("node b ("), || said(&refs));
    assert!(refs.iter().all(|n| !cluster(n).has_place("Budget")));
    again(|| cluster(refs[1]).remove_node("b"));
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
    let why = closed(refs[0], "Budget").unwrap();
    assert!(why.contains("node a has lost the data folder of database 'Budget'"), "{why}");
    std::thread::sleep(Duration::from_millis(1000));
    assert!(cluster(refs[0]).raft("Budget", None).is_none() && !groups_in(&nodes.folder("a", "Budget")));
    assert_eq!(cluster(refs[0]).held(), numbered[0]);
    write(refs[0], "P", "K0", 8.0);
    for db in ["P", "Budget"] {
        wait_long("the others lead it", || led(&refs, db), || said(&refs));
    }
    some.into_iter().for_each(stopped);
}

/// A node's database, open or not as `Cluster::closed` has it.
pub(super) fn closed(node: &Arc<Registry>, db: &str) -> Option<String> {
    cluster(node).closed(node.get(db).unwrap())
}

/// A database is served by a node once its catalog is as far as its leader's:
/// not by one that only has a number, before the cluster is founded or where
/// it was not added in the end, nor by one that was added and has part of the
/// catalog. From then on it is, at every start, though no other node runs.
#[test]
fn a_database_is_served_once_the_node_has_its_whole_catalog() {
    let nodes = Nodes::new(&["a", "b", "d"], 2);
    let list = ["a", "b"];
    let b = nodes.start("b", &list);
    assert!(closed(&b, "P").unwrap().contains("has no number in the cluster yet"));
    let a = Arc::new(Registry::open(&nodes.listing("a", &list, "a", &["P"])).unwrap());
    let m = again(|| cluster(&a).planned());
    let take = Msg::TakeNumber { databases: vec!["P".into()], number: 2, membership: m.clone(), founding: true };
    again(|| cluster(&a).ask_unnumbered(&m.nodes[1], &take));
    assert!(closed(&b, "P").unwrap().contains("is number 2 of the cluster and has yet to get the model"));
    stopped(a);
    let a = nodes.start("a", &list);
    wait_long("both to serve", || [&a, &b].iter().all(|n| closed(n, "P").is_none()), || said(&[&a, &b]));

    // A catalog that takes a while to follow.
    model(&a, "P", 2);
    let db = a.get("P").unwrap().clone();
    for d in 0..40 {
        let name = format!("Wide{d}");
        let mut ops = vec![Op::CreateDimension { name: name.clone() }];
        ops.extend((0..400).map(|i| Op::AddElement {
            dimension: name.clone(),
            hierarchy: String::new(),
            name: format!("e{i}"),
            element_type: ElementType::Numeric,
        }));
        db.execute(ops).unwrap();
    }
    let whole = db.visible_catalog();
    let d = nodes.start("d", &["a", "b", "d"]);
    let address = format!("127.0.0.1:{}", nodes.ports["d"]);
    let mut m = cluster(&a).membership();
    m.nodes.push(MemberNode { id: 3, name: "d".into(), address: address.clone() });
    m.next = 4;
    again(|| cluster(&a).give_number(&m.nodes[2], &m));
    std::thread::sleep(Duration::from_millis(500));
    assert!(closed(&d, "P").unwrap().contains("is number 3 of the cluster"), "served by a node that was not added");
    std::thread::scope(|s| {
        let adding = s.spawn(|| cluster(&b).add_node("d", &address));
        let (on_d, began) = (d.get("P").unwrap(), Instant::now());
        while closed(&d, "P").is_some() {
            assert!(began.elapsed() < Duration::from_secs(60), "{}", said(&[&a, &b, &d]));
            std::thread::yield_now();
        }
        assert!(on_d.visible_catalog() >= whole, "served with {} of {whole} changes", on_d.visible_catalog());
        adding.join().unwrap().unwrap();
    });
    drop(db);

    let all_kept = || ["a", "b", "d"].iter().all(|me| has_model(&nodes.folder(me, "P")));
    wait_long("it to be written down", all_kept, String::new);
    [a, b, d].into_iter().for_each(stopped);
    let b = nodes.start("b", &list);
    assert_eq!(closed(&b, "P"), None, "not served without the others");
    assert_eq!(own_cell(&b, "P", "K0"), Some(CellValue::Number(7.0)));
    stopped(b);
}

/// A leader just elected does not know how far the one before it had
/// committed: a node that has all it says is committed may lack changes, and
/// serves the database only once the leader has committed an entry of its own.
#[test]
fn the_word_of_a_leader_just_elected_opens_no_database() {
    use openraft::EntryPayload;
    let dir = tempfile::tempdir().unwrap();
    let (registry, m) = node_b(dir.path());
    let b = cluster(&registry);
    b.take_number("a", &["P".into()], 2, &m, true).unwrap();
    let db = registry.get("P").unwrap();
    let id = |term, index| LogId { leader_id: crate::raft::leader(term, 1), index };
    let append = |entries: Vec<crate::raft::Entry>, before: Option<LogId>, committed: LogId| {
        let vote = openraft::Vote::new_committed(5, 1);
        let req = AppendEntriesRequest { vote, prev_log_id: before, entries, leader_commit: Some(committed) };
        let taken = handle(b, Msg::Append { db: "P".into(), group: None, req }, 2);
        assert!(matches!(taken, Ok(Msg::AppendOk(_))), "{taken:?}");
        // (It calls no election, as it hears no more of the leader.)
        b.hold("P", None, true).unwrap();
        wait_for(|| b.raft("P", None).unwrap().metrics().borrow_watched().last_applied == Some(committed));
    };
    let blank = |log_id| crate::raft::Entry { log_id, payload: EntryPayload::Blank };
    let voters: BTreeSet<NodeId> = [1, 2].into();
    let members = openraft::Membership::new_with_defaults(vec![voters.clone()], voters);
    let members = crate::raft::Entry { log_id: id(0, 0), payload: EntryPayload::Membership(members) };
    append(vec![members, blank(id(1, 1)), blank(id(1, 2))], None, id(1, 1));
    std::thread::sleep(Duration::from_millis(50));
    assert!(b.closed(db).is_some(), "open, and change 2 may be committed");
    // (Nor is the cluster changed through it.)
    let e = b.recorded().unwrap_err().to_string();
    assert!(e.contains("not changed through this node") && e.contains("has yet to get the model"), "{e}");
    append(vec![blank(id(5, 3))], Some(id(1, 2)), id(5, 3));
    wait_for(|| b.closed(db).is_none());
    stopped(registry);
}

/// Every request for a database a node does not serve yet is answered 503,
/// before who asks is looked at: the first administrator of the configuration
/// signs in to no empty database. Nobody is told the reason there, which
/// names the other nodes and their addresses: the event log has it.
#[test]
fn requests_for_a_database_not_served_yet_are_refused_before_a_sign_in() {
    use crate::testkit::{http, serve};
    use base64::Engine;
    let nodes = Nodes::new(&["a", "b"], 2);
    let config = |me: &str| {
        let mut cfg = nodes.listing(me, &["a", "b"], "a", &["P"]);
        let security = &mut cfg.databases[0].security;
        security.mode = crate::config::SecurityMode::Basic;
        security.admin_password = "first-password".into();
        cfg
    };
    let auth = base64::engine::general_purpose::STANDARD.encode("admin:first-password");
    let signed = format!("Basic {auth}");
    let ask = |api: &str, method: &str, path: &str, signed: Option<&str>, body: &str| {
        let mut headers = vec![("Content-Type", "application/json")];
        headers.extend(signed.map(|s| ("Authorization", s)));
        let body = (!body.is_empty()).then_some(body.as_bytes());
        let answer = http::send(method, &format!("{api}/{path}"), &headers, body).unwrap();
        (answer.code(), answer.header("set-cookie").is_some(), answer.into_string().unwrap())
    };
    let b = serve(&config("b"));
    crate::testkit::once_free(|| b.registry.start_cluster()).unwrap();
    let refused = |api: &str| {
        for (method, path, signed, body) in [
            ("GET", "Cubes", Some(signed.as_str()), ""),
            ("GET", "Cubes", None, ""),
            ("GET", "ActiveUser", Some(&signed), ""),
            ("POST", "$batch", Some(&signed), r#"{"requests":[{"id":"1","method":"GET","url":"Cubes"}]}"#),
            ("POST", "Dimensions", Some(&signed), r#"{"Name":"Early"}"#),
        ] {
            let (status, cookie, text) = ask(api, method, path, signed, body);
            assert_eq!((status, cookie), (503, false), "{method} {path}: {text}");
            assert!(text.contains("The database 'P' is not served by this node yet"), "{text}");
            assert!(!text.contains("127.0.0.1") && !text.contains("node a"), "{text}");
        }
    };
    refused(&b.api());
    b.registry.shutdown();
    let a = serve(&config("a"));
    crate::testkit::once_free(|| a.registry.start_cluster()).unwrap();
    assert!(closed(&a.registry, "P").unwrap().contains("node b (127.0.0.1:"));
    refused(&a.api());
    let b = serve(&config("b"));
    crate::testkit::once_free(|| b.registry.start_cluster()).unwrap();
    for api in [a.api(), b.api()] {
        let serves = || ask(&api, "GET", "Cubes", Some(&signed), "").0 == 200;
        wait_long("the database served", serves, || said(&[&a.registry, &b.registry]));
        assert_eq!(ask(&api, "GET", "Cubes", None, "").0, 401);
    }
    b.registry.shutdown();
    a.registry.shutdown();
}

/// No chore runs on a node while it does not serve the database: neither when
/// it is due nor those of the start. (A node that was just added again has
/// the chores of a model that is half there.)
#[test]
fn no_chore_runs_while_the_database_is_not_served() {
    use crate::testkit::{http, serve};
    let nodes = Nodes::new(&["a"], 1);
    let mut cfg = nodes.listing("a", &["a"], "a", &["P"]);
    cfg.databases[0].processes.startup_chores = vec!["Often".into()];
    let served = serve(&cfg);
    let node = &served.registry;
    crate::testkit::once_free(|| node.start_cluster()).unwrap();
    wait_led(&[node]);
    model(node, "P", 1);
    let post = |path: &str, body: &str| {
        let url = format!("{}/{path}", served.api());
        let json = [("Content-Type", "application/json")];
        let answer = http::send("POST", &url, &json, Some(body.as_bytes())).unwrap();
        assert!(answer.code() < 300, "{path}: {}", answer.into_string().unwrap());
    };
    post("Processes", r#"{"Name":"Count","PrologProcedure":"CellIncrementN(1, 'K0', 'x', 'x');"}"#);
    post(
        "Chores",
        r#"{"Name":"Often","StartTime":"2026-01-01T00:00:00Z","Frequency":"PT1S","Active":true,"Tasks":[{"Process@odata.bind":"Processes('Count')"}]}"#,
    );
    let count = || match own_cell(node, "P", "K0") {
        Some(CellValue::Number(n)) => n,
        other => panic!("{other:?}"),
    };
    wait_for(|| count() > 7.0);
    // (As on a node whose catalog is still behind.)
    let c = cluster(node);
    let key = ("P".to_string(), None);
    let group = c.groups.write().remove(&key).unwrap();
    c.places.lock().get_mut("P").unwrap().caught_up = false;
    assert!(closed(node, "P").is_some());
    // (One that ran as the database was closed may still end.)
    let still = |_| {
        let before = count();
        std::thread::sleep(Duration::from_millis(2500));
        count() == before
    };
    assert!((0..4).any(still), "chores run");
    let before = count();
    node.run_startup_chores();
    assert_eq!(count(), before, "a chore of the start ran");
    c.groups.write().insert(key, group);
    wait_for(|| count() > before);
    let before = count();
    node.run_startup_chores();
    assert!(count() > before);
    node.shutdown();
}

/// Nor is such a database read through another one of the node's: a query
/// of that one's that names it is refused as a request sent to it would be,
/// also one that another node sent on. (Its cells were read as far as the
/// node had them, with the rights its users had by then.)
#[test]
fn a_database_not_served_yet_is_not_read_through_another() {
    use crate::testkit::{http, serve};
    let nodes = Nodes::new(&["a"], 1);
    let served = serve(&nodes.listing("a", &["a"], "a", &["P", "Q"]));
    let node = &served.registry;
    crate::testkit::once_free(|| node.start_cluster()).unwrap();
    for db in ["P", "Q"] {
        wait_long("a leader of every group", || led(&[node], db), || said(&[node]));
        model(node, db, 1);
    }
    let c = cluster(node);
    let key = ("Q".to_string(), None);
    let group = c.groups.write().remove(&key).unwrap();
    c.places.lock().get_mut("Q").unwrap().caught_up = false;
    let from = "SELECT {[D].[D].[x]} ON 0 FROM [Q].[K0]";
    let tuple =
        "WITH MEMBER [M].[M].[There] AS [Q].[K0].([D].[D].[x],[M].[M].[x]) SELECT {[M].[M].[There]} ON 0 FROM [P].[K0]";
    let ask = |mdx: &str| {
        let body = serde_json::json!({ "MDX": mdx }).to_string();
        let url = format!("{}/ExecuteMDX?$expand=Cells", served.api());
        let json = [("Content-Type", "application/json")];
        let answer = http::send("POST", &url, &json, Some(body.as_bytes())).unwrap();
        (answer.code(), answer.into_string().unwrap())
    };
    let sent_on = |mdx: &str| {
        let msg = Msg::ExecuteMdx {
            db: "P".into(),
            mdx: mdx.into(),
            strict_names: false,
            cell_flags: true,
            identity: None,
            sandbox: None,
            session_subsets: Default::default(),
            catalog: 0,
        };
        handle(c, msg, 1)
    };
    for mdx in [from, tuple] {
        let (status, text) = ask(mdx);
        assert_eq!(status, 503, "{text}");
        assert!(text.contains("The database 'Q' is not served by this node yet"), "{text}");
    }
    let answer = sent_on(tuple);
    assert!(
        matches!(&answer, Ok(Msg::NotServed(why)) if why.contains("'Q' is not served yet by node a, which leads")),
        "{answer:?}"
    );
    c.groups.write().insert(key, group);
    for mdx in [from, tuple] {
        let (status, text) = ask(mdx);
        assert!(status == 201 && text.contains("\"Value\":7"), "{status} {text}");
    }
    assert!(matches!(sent_on(tuple), Ok(Msg::Cellset(_))));
    node.shutdown();
}

/// A query sent on to the node that leads its cube, which does not serve
/// another database the query reads, is refused at once, and the answer names
/// that node. (It was taken for a node that did not answer: sent again for
/// 10 s, and the answer said that the node asked did not serve the database,
/// which it did.)
#[test]
fn a_query_sent_on_is_not_repeated_for_a_database_not_served_there() {
    use crate::testkit::{http, serve};
    let nodes = Nodes::new(&["a", "b"], 1);
    let [a, b] = ["a", "b"].map(|me| serve(&nodes.listing(me, &["a", "b"], "a", &["P", "Q"])));
    [&b, &a].iter().for_each(|n| crate::testkit::once_free(|| n.registry.start_cluster()).unwrap());
    let all = [&a.registry, &b.registry];
    for db in ["P", "Q"] {
        wait_long("a leader of every group", || led(&all, db), || said(&all));
        model(&a.registry, db, 4);
    }
    // (Else node a itself may not serve Q yet as the group of its catalog
    // loses node b.)
    let served = || all.iter().all(|n| ["P", "Q"].iter().all(|db| closed(n, db).is_none()));
    wait_long("both databases served on both nodes", served, || said(&all));
    let (ca, cb) = (cluster(&a.registry), cluster(&b.registry));
    let there = |db: &str, on: &Arc<Cluster>| {
        let model = a.registry.get(db).unwrap().model();
        let m = ca.membership();
        let on = |k: &String| m.shards[model.cube(k).unwrap().shard() as usize] == [on.me()];
        (0..4).map(|k| format!("K{k}")).find(on).unwrap()
    };
    // (The other database's cube is one of node a's.)
    let (cube, read) = (there("P", cb), there("Q", ca));
    let mdx = format!(
        "WITH MEMBER [M].[M].[There] AS [Q].[{read}].([D].[D].[x],[M].[M].[x]) SELECT {{[M].[M].[There]}} ON 0 FROM [P].[{cube}]"
    );
    let ask = || {
        let body = serde_json::json!({ "MDX": mdx }).to_string();
        let url = format!("{}/ExecuteMDX?$expand=Cells", a.api());
        let answer = http::send("POST", &url, &[("Content-Type", "application/json")], Some(body.as_bytes())).unwrap();
        (answer.code(), answer.into_string().unwrap())
    };
    // (As on a node whose catalog of Q is still behind.)
    let key = ("Q".to_string(), None);
    let group = cb.groups.write().remove(&key).unwrap();
    cb.places.lock().get_mut("Q").unwrap().caught_up = false;
    let began = Instant::now();
    let (status, text) = ask();
    assert!(began.elapsed() < ROUTE_TIMEOUT, "asked again and again: {text}");
    assert!(
        status == 503 && text.contains("The database 'Q' is not served yet by node b, which leads"),
        "{status} {text}"
    );
    cb.groups.write().insert(key, group);
    let answered = || {
        let (status, text) = ask();
        status == 201 && text.contains("\"Value\":7")
    };
    wait_long("the query answered once the database is served there", answered, || format!("{:?}", ask()));
    [&b, &a].iter().for_each(|n| n.registry.shutdown());
}
