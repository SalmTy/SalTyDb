//! The number a node's data folders keep: what starts on them and what is refused.

use super::founding_tests::wait_long;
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

pub(super) fn started(cfg: &Config) -> Arc<Registry> {
    let registry = Arc::new(Registry::open(cfg).unwrap());
    crate::testkit::once_free(|| registry.start_cluster()).unwrap();
    registry
}

/// Stops a server, and waits until nothing of it is left that writes to its
/// folders (tasks of the consensus runtime end after it has stopped). No
/// group of it may have stopped by itself while it ran.
pub(super) fn stopped(registry: Arc<Registry>) {
    for db in registry.databases() {
        let folder = &db.config().storage.data_directory;
        let told: Vec<String> = serve::WATCHED
            .lock()
            .iter()
            .filter(|(dir, _)| dir.starts_with(folder))
            .filter_map(|w| w.1.clone())
            .collect();
        assert!(told.is_empty(), "{told:?}");
    }
    registry.shutdown();
    let databases: Vec<_> = registry.databases().map(Arc::downgrade).collect();
    let cluster = registry.cluster().map(Arc::downgrade);
    let members: Vec<Weak<()>> =
        registry.cluster().map_or(Vec::new(), |c| c.working.lock().values().cloned().collect());
    drop(registry);
    // (Longer than a request to another node may take that is under way.)
    let left = || {
        let databases: usize = databases.iter().map(Weak::strong_count).sum();
        let members: usize = members.iter().map(Weak::strong_count).sum();
        (databases, members, cluster.iter().map(Weak::strong_count).sum::<usize>())
    };
    wait_long("the end of a node that was stopped", || left() == (0, 0, 0), || format!("{:?}", left()));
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

/// A server of a test starts though the port it had is not free yet: the end
/// of the one before is waited for, or what else has the port. (It failed the
/// test: "cannot bind peer address".)
#[test]
fn a_test_waits_for_a_port_that_is_taken() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config("a", &["a"], &[("P", &dir.path().join("p"))]);
    for node in [true, false] {
        let port = crate::testkit::free_port();
        let taken = crate::testkit::listen(port);
        let mut cfg = cfg.clone();
        cfg.cluster.as_mut().unwrap().listen = Some(format!("127.0.0.1:{port}"));
        let end = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            drop(taken);
        });
        match node {
            true => stopped(started(&cfg)),
            false => drop(crate::testkit::listen(port)),
        }
        end.join().unwrap();
    }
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
    assert_eq!(cluster.me(), 1);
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
    assert_eq!(cluster.me(), 1);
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
        assert_eq!(e.contains("remove its `raft` folder"), cfg.cluster.is_none(), "{e}");
    }
    // (What the server that is no cluster's is told to do keeps the cells.)
    std::fs::remove_dir_all(p.join("raft")).unwrap();
    let registry = started(&alone);
    let read = registry.get("P").unwrap().read_cell("K", &["x".into(), "x".into()]).unwrap();
    assert_eq!(read, CellValue::Number(7.0));
    stopped(registry);
}

/// A node's folder opens as a single server's only once its consensus
/// folder was taken away, with the cells the node had, and goes back into no
/// cluster then: it would bring records no group had. Nor does a single
/// server's into one: that is found once the database is open, and no number
/// or group is written there.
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
    let other = Arc::new(Registry::open(&config("a", &["b", "a"], &[("Q", &q)])).unwrap());
    founded_alone(&other, other.cluster().unwrap());
    assert_eq!(other.cluster().unwrap().me(), 2);
    stopped(other);
    let e = refused(&config("a", &["a", "b"], &[("P", &p), ("Q", &q)]), dir.path());
    assert!(e.contains("'P' and 'Q' are of two nodes: number 1 and number 2"), "{e}");
}

/// Serves node a's connections on a port of its own, as its listener does.
pub(super) fn listening(cluster: &Arc<Cluster>) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let cluster = Arc::downgrade(cluster);
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let (Ok(s), Some(cluster)) = (s, cluster.upgrade()) else { return };
            let handshakes = Arc::new(std::sync::atomic::AtomicUsize::new(1));
            std::thread::spawn(move || serve(s, None, cluster, handshakes, Default::default(), PEER_FRAME_TIMEOUT));
        }
    });
    addr
}

/// A connection of node b's to `addr`, for the node `to`.
fn connected(addr: std::net::SocketAddr, to: Numbered) -> Wire {
    let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    assert!(introduce(&mut s, &handshake_config("b", WIRE_SECRET), to).is_ok());
    s
}

/// What a request is refused with, nothing done of it (the node asking
/// takes this one for unreachable, and sends a write elsewhere).
fn refusal(s: &mut Wire, msg: &Msg) -> String {
    write_msg(s, msg).unwrap();
    match read_msg(s).unwrap() {
        Msg::Error(Error::Cluster { sent: false, message }) => {
            assert!(message.contains("nothing was done with the request"), "{message}");
            message
        }
        other => panic!("answered {other:?}"),
    }
}

/// A node does what is asked of the number it holds, in the cluster it is
/// of, and nothing that is asked of another: not of the number it had
/// before, also on a connection opened then, nor of a node of another
/// cluster with the same secret and names. (Nodes were asked by name: one
/// removed, emptied and added again answered for the number it had been, and
/// gave the vote that number had given to others.)
#[test]
fn a_request_for_another_number_is_not_done() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 2, &["a", "b"], WIRE_SECRET);
    let addr = listening(&cluster);
    let mut right = connected(addr, NODE_A);
    write_msg(&mut right, &Msg::Clock).unwrap();
    assert!(matches!(read_msg(&mut right), Ok(Msg::ClockAt(_))));
    // (No connection is given for another.)
    let refused = |to: Numbered| {
        let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        match introduce(&mut s, &handshake_config("b", WIRE_SECRET), to) {
            Err(Introduced::Refused(Error::Cluster { message, .. })) => message,
            _ => panic!("no refusal of {to:?}"),
        }
    };
    for number in [0, 2, 7] {
        let e = refused(Numbered { number, ..NODE_A });
        assert!(e.contains(&format!("node a is number 1 of its cluster, not number {number}")), "{e}");
    }
    let e = refused(Numbered { cluster: 2, ..NODE_A });
    assert!(e.contains("node a is of another cluster"), "{e}");
    // (Nor is a request done that comes for one all the same.)
    for (to, why) in
        [(Numbered { number: 2, ..NODE_A }, "not number 2"), (Numbered { cluster: 2, ..NODE_A }, "another cluster")]
    {
        let e = cluster.is_for_us(&Caller { node: "b".into(), to, number: 2 }, &Msg::Clock).unwrap_err().to_string();
        assert!(e.contains(why) && e.contains("nothing was done with the request"), "{e}");
    }
    *cluster.held.write() = NO_NUMBER;
    let e = refusal(&mut right, &Msg::Clock);
    assert!(e.contains("node a has no number in a cluster, and is not number 1"), "{e}");
    *cluster.held.write() = NODE_A;
    // The node gets another number: the connection of before is for the old.
    cluster.held.write().number = 7;
    let e = refusal(&mut right, &Msg::Clock);
    assert!(e.contains("node a is number 7 of its cluster, not number 1"), "{e}");
    drop(registry);
}

/// Which node a connection is for is part of the proof of the secret: said
/// otherwise on the way, the connection is refused.
#[test]
fn a_proof_is_for_the_node_it_was_made_for() {
    let reached = Cluster::new(handshake_config("a", WIRE_SECRET));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let let_in = |made: Numbered, said: Numbered| {
        let connecting = std::thread::spawn(move || {
            let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            s.write_all(&opening(WIRE_VERSION)).unwrap();
            let ours = nonce();
            write_hello(&mut s, &Hello::Greet { node: "b".into(), nonce: ours.clone() }).unwrap();
            s.read_exact(&mut [0u8; 8]).unwrap();
            let Ok(Ok(Hello::Prove { nonce: theirs, .. })) = read_hello(&mut s) else { panic!("no proof") };
            let mut side = Vec::new();
            ciborium::into_writer(&Side::default(), &mut side).unwrap();
            let mac = proof(WIRE_SECRET, CLIENT_ROLE, "b", &theirs, &ours, Some(made), &side).as_ref().to_vec();
            write_hello(&mut s, &Hello::Proof { mac, cluster: said.cluster, to: said.number, side }).unwrap();
            read_hello(&mut s).unwrap().unwrap().kind()
        });
        let (s, _) = listener.accept().unwrap();
        let caller = admit(&mut Wire::Plain(s), &reached, Instant::now() + HANDSHAKE_DEADLINE);
        (caller.map(|c| c.to), connecting.join().unwrap())
    };
    let other = Numbered { number: 7, ..NODE_A };
    assert_eq!(let_in(NODE_A, NODE_A), (Some(NODE_A), "Ok"));
    assert_eq!(let_in(NO_NUMBER, NO_NUMBER), (Some(NO_NUMBER), "Ok"), "about numbers");
    for (made, said) in [(other, NODE_A), (Numbered { cluster: 2, ..NODE_A }, NODE_A)] {
        assert_eq!(let_in(made, said), (None, "Error"), "{made:?} said to be {said:?}");
    }
}

/// Two numbers one node was given, one after the other, at one address, are
/// two nodes to the others: what is sent to the first is not answered by the
/// second, and a write sent to it is known not to be made.
#[test]
fn a_node_is_asked_under_the_number_it_is_known_by() {
    let dir = tempfile::tempdir().unwrap();
    let (_registry, reached) = registry(dir.path(), 2, &["a", "b"], WIRE_SECRET);
    reached.held.write().number = 7;
    let addr = listening(&reached);
    let asking = Cluster::new(handshake_config("b", WIRE_SECRET));
    let mut m = asking.membership();
    m.nodes[0].address = addr.to_string();
    asking.apply_membership(&m);
    m.nodes[0].id = 7;
    asking.apply_membership(&m);
    let ask = |number| asking.call(number, &Msg::Clock, false, Wait::For(Duration::from_secs(10)));
    // (Asked again while it does not answer in time: a busy machine.)
    wait_for(|| matches!(ask(7), Ok(Msg::ClockAt(_))));
    for _ in 0..2 {
        wait_for(|| {
            let e = ask(1).expect_err("number 7 answered for number 1");
            assert!(matches!(e, Error::Cluster { sent: false, .. }), "{e}");
            e.to_string().contains("not number 1")
        });
    }
}

/// A consensus message carries the vote of the node that sends it: one with
/// the number of another node is refused, whichever message it is. A number
/// not known here is not: a node added while this one was away may lead, and
/// is to bring this one up to date.
#[test]
fn a_vote_under_another_nodes_number_is_refused() {
    let cluster = Cluster::new(handshake_config("a", WIRE_SECRET));
    let mut m = cluster.membership();
    m.nodes.push(MemberNode { id: 3, name: "c".into(), address: "127.0.0.1:3".into() });
    cluster.apply_membership(&m);
    let (db, group, from_b) = ("P".to_string(), Some(0), Caller { node: "b".into(), to: NODE_A, number: 2 });
    let messages = |id: NodeId| {
        let vote = openraft::Vote::new_committed(5, id);
        let req = VoteRequest::new(openraft::Vote::new(5, id), None);
        let (meta, data) = (SnapshotMeta::default(), crate::raft::Bytes(Vec::new()));
        let end = Some(Box::new(SnapshotEnd { vote, meta, bytes: 0 }));
        [
            Msg::Append {
                db: db.clone(),
                group,
                req: AppendEntriesRequest { vote, prev_log_id: None, entries: Vec::new(), leader_commit: None },
            },
            Msg::Vote { db: db.clone(), group, req: req.clone() },
            Msg::PreVote { db: db.clone(), group, req },
            Msg::TransferLeader { db: db.clone(), group, req: TransferLeaderRequest::new(vote, 1, None) },
            Msg::Snapshot { db: db.clone(), group, id: 1, offset: 0, data, end },
        ]
    };
    for msg in messages(2).into_iter().chain(messages(9)) {
        assert!(cluster.is_for_us(&from_b, &msg).is_ok(), "{}", msg.kind());
    }
    for (id, node) in [(1, "a"), (3, "c")] {
        for msg in messages(id) {
            let e = cluster.is_for_us(&from_b, &msg).expect_err(&msg.kind()).to_string();
            assert!(e.contains(&format!("node b sends a vote of number {id}, which is node {node}")), "{e}");
        }
    }
}

/// The number a consensus message is for is looked at once more where the
/// message starts the group: the node may get another number in between, and
/// the group would vote under that one for a member that counts the first.
#[test]
fn a_group_is_not_started_for_a_number_the_node_no_longer_has() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 2, &["a", "b"], WIRE_SECRET);
    let mine = cluster.membership().shards_of(cluster.me())[0];
    let vote =
        || Msg::Vote { db: "P".into(), group: Some(mine), req: VoteRequest::new(openraft::Vote::new(9, 2), None) };
    // (Between the check of the message and the start.)
    assert!(cluster.is_for_us(&Caller { node: "b".into(), to: NODE_A, number: 2 }, &vote()).is_ok());
    let mut m = cluster.membership();
    m.nodes[0].id = 7;
    m.shards[mine as usize] = vec![7];
    cluster.held.write().number = 7;
    {
        let mut places = cluster.places.lock();
        let place = places.get_mut("P").unwrap();
        (place.number, place.membership) = (7, m.clone());
    }
    *cluster.membership.write() = m;
    let e = handle(&cluster, vote(), 1).unwrap_err();
    assert!(matches!(&e, Error::Cluster { sent: false, .. }) && e.to_string().contains("not number 1"), "{e}");
    assert!(cluster.raft("P", Some(mine)).is_none(), "started for the number of before");
    assert!(handle(&cluster, vote(), 7).is_ok());
    cluster.stop();
    drop(registry);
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
