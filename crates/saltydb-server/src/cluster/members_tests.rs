//! Nodes added and removed: what is asked of the other nodes, and what is answered to them.

use super::tests::*;
use super::*;

/// What another node says the members of a group are, by entry `index`.
fn members_at(index: u64, members: &[NodeId]) -> Msg {
    Msg::MembersAt(Some((LogId { leader_id: crate::raft::leader(1, 2), index }, members.to_vec())))
}

/// The membership of two nodes with node b at `address`.
pub(super) fn with_b_at(cluster: &Cluster, address: &str) -> ClusterMembership {
    let mut m = cluster.membership();
    m.nodes.iter_mut().find(|n| n.name == "b").unwrap().address = address.into();
    cluster.apply_membership(&m);
    m
}

/// Connects to `reached` as node `name`, which knows the secret: whether it
/// is let in.
fn let_in(reached: &Arc<Cluster>, name: &str) -> bool {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let reached = reached.clone();
    let t = std::thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        admit(&mut Wire::Plain(s), &reached, Instant::now() + HANDSHAKE_DEADLINE)
    });
    let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut from = handshake_config("b", WIRE_SECRET);
    from.node_id = name.into();
    let introduced = introduce(&mut s, &from, NODE_A).is_ok();
    assert_eq!(t.join().unwrap().map(|c| c.node).as_deref(), introduced.then_some(name));
    introduced
}

/// A node the catalog has left out of the cluster is still let in by the
/// others: it leads its groups until each has committed the change, and
/// brings the nodes that take its shards over up to date first. (Refused
/// from the moment the catalog had the change, a leader that had no
/// connection open to such a node could not open one, and `RemoveNode`
/// gave up with "did not catch up".) Once it has left every group it is one
/// of the cluster no more (see `a_node_removed_is_a_stranger` in the
/// cluster's tests), until it is added again. A node that was never of the
/// cluster is refused, with the secret too.
#[test]
fn a_node_on_its_way_out_is_let_in_until_it_is_gone() {
    let reached = Cluster::new(handshake_config("a", WIRE_SECRET));
    assert!(!let_in(&reached, "d") && !reached.counted("d"), "a node the cluster never had");
    let without = reached.membership();
    let mut with = without.clone();
    with.nodes.push(MemberNode { id: 3, name: "d".into(), address: "127.0.0.1:3".into() });
    reached.apply_membership(&with);
    assert!(let_in(&reached, "d") && reached.counted("d"));
    reached.gone_for_good(3);
    assert!(reached.counted("d"), "a member is not gone");
    reached.apply_membership(&without);
    assert!(let_in(&reached, "d") && reached.counted("d"), "a node on its way out is refused");
    assert!(!let_in(&reached, "e"));
    assert!(reached.peers.read().contains_key(&3), "a node on its way out is still spoken to");
    reached.gone_for_good(3);
    assert!(!reached.counted("d"), "a node that has left is one of the cluster");
    assert!(!reached.peers.read().contains_key(&3), "a node that has left is still asked its time");
    assert!(reached.counted("b"));
    reached.apply_membership(&with);
    assert!(reached.counted("d") && reached.peers.read().contains_key(&3), "added again");
    reached.apply_membership(&without);
    assert!(reached.counted("d"), "on its way out again");
}

/// A node that started while another was on its way out, which it finds
/// neither in its configuration nor in the catalog, asks the others, and
/// lets that one in: it may lead a shard's group, and is to bring this node
/// up to date with the shard. (Refused, it could not, and the removal could
/// not be made while it led.) It can be reached too. One the others do not
/// know either is refused.
#[test]
fn a_node_that_started_meanwhile_learns_who_is_on_its_way_out() {
    let number = Arc::new(std::sync::atomic::AtomicU64::new(3));
    let known = number.clone();
    let started = node_b_answering(move |asked| match asked {
        Msg::Nodes => {
            let id = known.load(Ordering::Acquire);
            Msg::NodesAre(vec![MemberNode { id, name: "d".into(), address: "127.0.0.1:33".into() }])
        }
        _ => Msg::MembersAt(None),
    });
    assert!(!started.counted("d"));
    // (Each is refused at first, and tries again, as a leader does.)
    wait_for(|| let_in(&started, "d"));
    let began = Instant::now();
    while began.elapsed() < Duration::from_millis(2500) {
        assert!(!let_in(&started, "e"), "nobody knows it");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(started.counted("d"));
    assert_eq!(started.node_name(3).as_deref(), Some("d"));
    assert_eq!(started.peers.read().get(&3).map(|p| p.address.clone()).as_deref(), Some("127.0.0.1:33"));
    // Gone, it is refused, though another node has yet to see it go, until it
    // is one of the cluster's again, under another number.
    started.gone_for_good(3);
    let asks = || started.is_for_us(&Caller { node: "d".into(), to: started.held(), number: 0 }, &Msg::Clock).is_ok();
    let began = Instant::now();
    while began.elapsed() < Duration::from_millis(2500) {
        assert!(!asks(), "a node that has left");
        std::thread::sleep(Duration::from_millis(100));
    }
    number.store(6, Ordering::Release);
    wait_for(asks);
    assert_eq!(started.node_name(6).as_deref(), Some("d"));
}

/// A node that takes connections and does not answer is named where a request
/// fails for it. (An `AddNode` that failed said "the node", and not which.)
#[test]
fn a_node_that_does_not_answer_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 2, &["a", "b"], WIRE_SECRET);
    // (Connections are taken by the system and never by a program.)
    let frozen = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = frozen.local_addr().unwrap().to_string();
    with_b_at(&cluster, &address);
    let e = cluster.call(2, &Msg::Clock, true, Wait::For(CLOCK_ASK)).unwrap_err().to_string();
    assert!(e.contains(&format!("node b ({address}): the node accepted the connection")), "{e}");
    drop(registry);
}

/// The shards a node's databases have are those of the cluster's membership,
/// however many its own configuration says: new cubes are placed on them
/// only. (A node added whose list was longer than the cluster's placed cubes,
/// once it led the catalog, on shards no node had.)
#[test]
fn a_databases_shards_are_the_memberships() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 5, &["a", "b"], WIRE_SECRET);
    let db = registry.get("P").unwrap();
    assert_eq!((db.shard_count(), db.holds_shard(0), db.holds_shard(1)), (5, true, false));
    let mut m = cluster.membership();
    m.shards = vec![vec![2], vec![1, 2]];
    cluster.apply_membership(&m);
    assert_eq!((db.shard_count(), db.holds_shard(1)), (2, true));
}

/// A group's leader changes its members to those its catalog has, and to
/// no others: a change asked for by a node whose membership was replaced
/// meanwhile would put the members of before back (a node removed since,
/// and stopped, was a voter of the group again). Asked for the members the
/// group has, it says that nothing was changed.
#[test]
fn a_groups_members_are_changed_to_what_the_catalog_has_only() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster, db) = one_node_with_a_cube(dir.path());
    let m = cluster.membership();
    let raft = cluster.raft("P", Some(0)).unwrap();
    let same = cluster.change_group_local("P", Some(0), &m.nodes, false, db.last_lsn()).unwrap();
    assert!(matches!(same, Msg::Members { changed: false }), "{same:?}");
    let mut before = m.nodes.clone();
    before.push(MemberNode { id: 2, name: "gone".into(), address: "127.0.0.1:2".into() });
    let e = cluster.change_group_local("P", Some(0), &before, false, db.last_lsn()).unwrap_err().to_string();
    assert!(e.contains("changed again meanwhile"), "{e}");
    let nodes = || raft.metrics().borrow_watched().membership_config.membership().nodes().count();
    assert_eq!(nodes(), 1, "a learner");
    // A learner left by a node added that did not catch up, and removed
    // since, goes. (It was written to for good.)
    let r = raft.clone();
    cluster.run(async move { r.add_learner(9, BasicNode::default(), false).await }).unwrap().unwrap();
    assert_eq!(nodes(), 2);
    let made = cluster.change_group_local("P", Some(0), &m.nodes, false, db.last_lsn()).unwrap();
    assert!(matches!(made, Msg::Members { changed: true }), "{made:?}");
    wait_for(|| nodes() == 1);
    let same = cluster.change_group_local("P", Some(0), &m.nodes, false, db.last_lsn()).unwrap();
    assert!(matches!(same, Msg::Members { changed: false }), "{same:?}");
    drop(registry);
}

/// A node is taken into a group once the change of its members before that is
/// committed, as every other change is made. (Refused at once, `AddNode` and
/// `RemoveNode` answered `503` where a group had changed its leader a moment
/// before: "membership change is blocked".)
#[test]
fn a_node_joins_a_group_once_the_change_before_is_committed() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 1, &["a"], WIRE_SECRET);
    let db = registry.get("P").unwrap().clone();
    [None, Some(0)].into_iter().for_each(|group| start_group(&cluster, &db, group, None).unwrap());
    wait_for(|| [None, Some(0)].iter().all(|g| cluster.raft("P", *g).is_some_and(|raft| cluster.is_leader(&raft))));
    let raft = cluster.raft("P", Some(0)).unwrap();
    // Node b, which hears its leader and does not take the entries it sends
    // until it is let go.
    static TAKES: AtomicBool = AtomicBool::new(false);
    let b = node_b_answering(|asked| match asked {
        Msg::Append { req, .. } => {
            while !req.entries.is_empty() && !TAKES.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Msg::AppendOk(net::Appended::Upto(req.entries.last().map(|e| e.log_id).or(req.prev_log_id)))
        }
        _ => Msg::Ok,
    });
    // The shard placed on it, then on node c too (which is not there).
    let mut m = cluster.membership();
    for (name, address) in [("b", b.peer(2).unwrap().address.clone()), ("c", "127.0.0.1:2".into())] {
        let id = m.next;
        m.next += 1;
        m.nodes.push(MemberNode { id, name: name.into(), address });
        m.shards[0].push(id);
        db.execute(vec![Op::SetClusterMembership { membership: m.clone() }]).unwrap();
    }
    assert_eq!(m.shards[0], [1, 2, 3]);
    let r = raft.clone();
    cluster.run(async move { r.add_learner(2, BasicNode::default(), false).await }).unwrap().unwrap();
    let r = raft.clone();
    cluster.handle.spawn(async move { r.change_membership(BTreeSet::from([1, 2]), false).await });
    let voters = || raft.metrics().borrow_watched().membership_config.membership().voter_ids().count();
    wait_for(|| voters() == 2 && acknowledged_for(&raft.metrics().borrow_watched(), 1).is_some());
    std::thread::scope(|s| {
        let joins = s.spawn(|| cluster.change_group_local("P", Some(0), &m.nodes, true, db.last_lsn()));
        std::thread::sleep(Duration::from_millis(700));
        let early = joins.is_finished();
        TAKES.store(true, Ordering::SeqCst);
        let nodes = || raft.metrics().borrow_watched().membership_config.membership().nodes().count();
        // (Taken in once the change before is made.)
        if !early {
            wait_for(|| nodes() == 3);
        }
        registry.shutdown();
        let answer = joins.join().unwrap();
        assert!(!early, "not waited for: {answer:?}");
    });
}

/// The leader of the catalog that has yet to apply what it committed waits
/// for that where a node catches up with the catalog, and tells the others
/// that position: another node may have applied the change before. (It took
/// itself for caught up: a run whose cells were refused for the change
/// failed whole.)
#[test]
fn the_catalogs_leader_catches_up_with_what_it_committed() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster, db) = one_node_with_a_cube(dir.path());
    let raft = cluster.raft("P", None).unwrap();
    let mut behind = 0;
    for round in 0..5 {
        // (Many elements: it takes a while to apply.)
        let name = format!("Late{round}");
        let mut ops = vec![Op::CreateDimension { name: name.clone() }];
        ops.extend((0..5000).map(|i| Op::AddElement {
            dimension: name.clone(),
            hierarchy: String::new(),
            name: format!("e{i}"),
            element_type: saltydb_core::ElementType::Numeric,
        }));
        let next = db.last_lsn() + 1;
        let (r, change) = (raft.clone(), Change { timestamp_us: 1, ops, shard: None, user: None });
        cluster.handle.spawn(async move {
            let _ = r.client_write(Cmd::Write(change)).await;
        });
        wait_for(|| raft.metrics().borrow_watched().local_committed.is_some_and(|at| at.index >= next));
        behind += u32::from(db.visible_catalog() < next);
        assert_eq!(cluster.catalog_reached(&db), next);
        cluster.catch_up_catalog(&db).unwrap();
        assert_eq!(db.visible_catalog(), next);
        assert!(db.model().dimension(&name).is_ok());
    }
    assert!(behind > 0, "every change was applied before it was looked for: nothing was tested");
    drop(registry);
}

/// A node a shard is placed on again reads in the logs it is brought up to
/// date with that it gave it up once: its member of the group is kept while the leader
/// writes to it, and while a member that is ahead has it among the group's
/// (the entry that takes it in is still to come here). (It was shut down on
/// reading so, as was the catalog's on a node added again, which had its
/// number of before then: `AddNode` answered that the node did not catch up,
/// about one time in ten where it was added at once after its removal.) So it is while nobody can be asked: cut off from the
/// others for a few seconds in between, it was shut down too. Left out for
/// good, it is shut down.
#[test]
fn a_member_placed_here_again_that_reads_of_its_removal_is_not_shut_down() {
    use openraft::EntryPayload;
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 2, &["a", "b"], WIRE_SECRET);
    let mine = cluster.membership().shards_of(cluster.me())[0];
    let says = Arc::new(Mutex::new(Vec::<NodeId>::new()));
    let told = says.clone();
    let answering = node_b_answering(move |asked| match asked {
        Msg::GroupMembers { .. } if !told.lock().is_empty() => members_at(5, &told.lock()),
        _ => Msg::MembersAt(None),
    });
    let address = answering.peers.read().get(&2).unwrap().address.clone();
    // (The shard's group is another node's, which sends its first entries.)
    {
        let mut places = cluster.places.lock();
        let place = places.get_mut("P").unwrap();
        place.founds.clear();
        place.started.insert(None);
    }
    let mut m = with_b_at(&cluster, &address);
    let raft = || cluster.raft("P", Some(mine));
    wait_for(|| raft().is_some());
    m.shards[mine as usize] = vec![2];
    cluster.apply_membership(&m);

    let leader = crate::raft::leader(1, 2);
    let members = |index: u64, ids: &[NodeId]| crate::raft::Entry {
        log_id: LogId { leader_id: leader, index },
        payload: EntryPayload::Membership(openraft::Membership::new_with_defaults(
            vec![ids.iter().copied().collect()],
            ids.to_vec(),
        )),
    };
    let write = |entries: Vec<crate::raft::Entry>| {
        let last = LogId { leader_id: leader, index: 1 };
        let req = AppendEntriesRequest {
            vote: openraft::Vote::new_committed(1, 2),
            prev_log_id: entries.is_empty().then_some(last),
            entries,
            leader_commit: Some(last),
        };
        let sent = handle(&cluster, Msg::Append { db: "P".into(), group: Some(mine), req }, 1);
        assert!(matches!(sent, Ok(Msg::AppendOk(_))), "{sent:?}");
    };
    write(vec![members(0, &[1, 2]), members(1, &[2])]);
    wait_for(|| raft().is_some_and(|r| cluster.left_out(&r).is_some()));
    for _ in 0..30 {
        write(Vec::new());
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(raft().is_some(), "shut down while its leader writes to it");
    // (Nor does it call elections on its way out; it does again where the
    // others still count on it and there is no leader.)
    let calls_none = || cluster.campaigns.lock().get(&("P".to_string(), Some(mine))).unwrap().calls_none();
    assert!(calls_none(), "calls elections on its way out");
    *says.lock() = vec![1, 2];
    std::thread::sleep(Duration::from_millis(3000));
    assert!(raft().is_some(), "shut down while it is being taken in");
    assert!(!calls_none(), "calls no election though the group may need it");
    with_b_at(&cluster, "127.0.0.1:1");
    std::thread::sleep(Duration::from_millis(3000));
    assert!(raft().is_some(), "shut down while it is cut off");
    with_b_at(&cluster, &address);
    *says.lock() = vec![2];
    wait_for(|| raft().is_none());
    drop(registry);
}

/// Node a's member of the catalog and of a shard it and b hold, with b
/// answering what the members of a group are (asked for `Group`): a voter
/// of each that calls no election and knows no leader.
fn alone_with_b(
    dir: &std::path::Path,
    told: impl Fn(Group) -> Msg + Send + Sync + 'static,
) -> (Arc<Registry>, Arc<Cluster>, u32) {
    let (registry, cluster) = registry(dir, 1, &["a", "b"], WIRE_SECRET);
    // (The groups are b's, which sends their first entries and is gone.)
    cluster.places.lock().get_mut("P").unwrap().founds.clear();
    let answering = node_b_answering(move |asked| match asked {
        Msg::GroupMembers { group, .. } => told(*group),
        _ => Msg::Ok,
    });
    let address = answering.peers.read().get(&2).unwrap().address.clone();
    let mut m = with_b_at(&cluster, &address);
    m.shards[0] = vec![1, 2];
    cluster.apply_membership(&m);
    for group in [None, Some(0)] {
        let at = |index| LogId { leader_id: crate::raft::leader(1, 2), index };
        let entries = [0, 1].map(|index| {
            let both = openraft::Membership::new_with_defaults(vec![BTreeSet::from([1, 2])], [1, 2]);
            crate::raft::Entry { log_id: at(index), payload: openraft::EntryPayload::Membership(both) }
        });
        let vote = Vote::new_committed(1, 2);
        let req =
            AppendEntriesRequest { vote, prev_log_id: None, entries: entries.to_vec(), leader_commit: Some(at(1)) };
        let sent = handle(&cluster, Msg::Append { db: "P".into(), group, req }, 1);
        assert!(matches!(sent, Ok(Msg::AppendOk(_))), "{sent:?}");
        let raft = cluster.raft("P", group).unwrap();
        // (Not heard from b for a while, it knows no leader.)
        wait_for(|| cluster.calls_in_vain(&raft));
        cluster.hold("P", group, true).unwrap();
        assert!(cluster.left_out(&raft).is_none());
    }
    (registry, cluster, 0)
}

/// A node left out of a shard's group whose catalog has it hold the shard is
/// told that its member is shut down, and nothing about its folders: it may
/// be one of the cluster's still, with the shard given to another node and
/// back to it while it was cut off, and the group yet to be changed again.
/// (It was told to empty its data folders, a good copy of every shard it
/// held among them.) One left out of the catalog's group is out of the
/// cluster, and is told so, and what comes before its folders are emptied.
#[test]
fn only_a_node_out_of_the_cluster_is_told_to_empty_its_folders() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster, shard) = alone_with_b(dir.path(), |_| members_at(5, &[2, 3]));
    let (done, said) = logged(|| cluster.retire_if_removed("P", Some(shard)));
    assert!(done && cluster.raft("P", Some(shard)).is_none(), "{said}");
    assert!(said.contains("until they take it in again") && !said.to_lowercase().contains("empty"), "{said}");
    let (done, said) = logged(|| cluster.retire_if_removed("P", None));
    assert!(done && cluster.raft("P", None).is_none(), "{said}");
    let (removal, empty) = (said.find("RemoveNode"), said.find("empty all its data folders"));
    assert!(said.contains("removed from the cluster") && removal.is_some() && removal < empty, "{said}");
    drop(registry);
}

/// A group placed elsewhere while its member here asks the others whether it
/// is left out, which it does where no election brings a leader though the
/// group is placed here, is retired for that too. (The request was passed
/// over, as the group was being asked about, and what came of the asking was
/// of before: the member went on, its elections raising its term, until its
/// next four failed.)
#[test]
fn a_group_placed_elsewhere_while_it_is_asked_about_is_retired() {
    static ASKED: AtomicBool = AtomicBool::new(false);
    static MOVED: AtomicBool = AtomicBool::new(false);
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster, shard) = alone_with_b(dir.path(), |_| {
        if MOVED.load(Ordering::SeqCst) {
            return members_at(5, &[2, 3]);
        }
        ASKED.store(true, Ordering::SeqCst);
        wait_for(|| MOVED.load(Ordering::SeqCst));
        // (As it was before: this one is one of them.)
        members_at(5, &[1, 2])
    });
    cluster.retire_later("P", Some(shard));
    wait_for(|| ASKED.load(Ordering::SeqCst));
    let mut m = cluster.membership();
    m.shards[shard as usize] = vec![2];
    cluster.apply_membership(&m);
    MOVED.store(true, Ordering::SeqCst);
    // (It calls no elections here, whose failing has it ask again.)
    wait_for(|| cluster.raft("P", Some(shard)).is_none());
    wait_for(|| cluster.retiring.lock().is_empty());
    drop(registry);
}

/// Which changes of the nodes are kept from being made by nodes that run
/// without a database: those that would leave a group with no majority that
/// has it, or give one of them a group it never catches up with. None that
/// takes such a node out.
#[test]
fn a_change_is_kept_by_a_node_without_the_database_only_where_a_group_needs_it() {
    use super::members::{kept_by, without_node};
    let of = |nodes: u64, shards: &[&[u64]]| ClusterMembership {
        lost: Vec::new(),
        cluster: 1,
        next: nodes + 1,
        nodes: (1..=nodes).map(|id| MemberNode { id, name: format!("n{id}"), address: String::new() }).collect(),
        shards: shards.iter().map(|s| s.to_vec()).collect(),
    };
    let three = of(3, &[&[1, 2, 3]]);
    assert_eq!(kept_by(&[], &three, &without_node(&three, 3)), None);
    assert_eq!(kept_by(&[1], &three, &without_node(&three, 3)), Some((1, None)));
    assert_eq!(kept_by(&[1], &three, &without_node(&three, 1)), None);
    assert_eq!(kept_by(&[1], &three, &three), None, "two of three have it");
    assert_eq!(kept_by(&[1, 2], &three, &three), Some((1, None)));
    // The catalog keeps its majority, and a shard does not.
    let four = of(4, &[&[2, 3, 4], &[1, 4], &[1, 2]]);
    assert_eq!(kept_by(&[1], &four, &four), Some((1, Some(1))));
    let four = of(4, &[&[2, 3, 4]]);
    assert_eq!(kept_by(&[1], &four, &four), None);
    // (Node 1 is the one to take the copy of node 4 over.)
    assert_eq!(kept_by(&[1], &four, &without_node(&four, 4)), Some((1, Some(0))));
    // Two of five lack it: either is taken out, and none of the others.
    let five = of(5, &[&[1, 2, 3, 4, 5]]);
    for (id, kept) in [(1, None), (2, None), (3, Some((1, None))), (5, Some((1, None)))] {
        assert_eq!(kept_by(&[1, 2], &five, &without_node(&five, id)), kept, "without {id}");
    }
    // (Each is to take a copy of the other's over: were both kept in for it,
    // neither could ever be taken out.)
    let five = of(5, &[&[1, 3, 4], &[2, 3, 4]]);
    for id in [1, 2] {
        assert_eq!(kept_by(&[1, 2], &five, &without_node(&five, id)), None, "without {id}");
    }
}

/// Which changes of the nodes are kept from being made by nodes that do not
/// answer: those after which a group that has a majority without them has none.
/// None that takes such a node out, and none for a group that is not changed,
/// or stands still already.
#[test]
fn a_change_is_kept_by_a_silent_node_only_where_a_group_loses_its_majority() {
    use super::members::{stopped_by, without_node};
    let of = |nodes: u64, shards: &[&[u64]]| ClusterMembership {
        lost: Vec::new(),
        cluster: 1,
        next: nodes + 1,
        nodes: (1..=nodes).map(|id| MemberNode { id, name: format!("n{id}"), address: String::new() }).collect(),
        shards: shards.iter().map(|s| s.to_vec()).collect(),
    };
    let three = of(3, &[&[1, 2, 3]]);
    assert_eq!(stopped_by(&[], &three, &without_node(&three, 3)), None);
    assert_eq!(stopped_by(&[1], &three, &without_node(&three, 3)), Some((1, None)));
    assert_eq!(stopped_by(&[1], &three, &without_node(&three, 1)), None);
    assert_eq!(stopped_by(&[1, 2], &three, &three), None, "nothing is changed");
    // (The silent node takes a copy over beside two that answer.)
    let four = of(4, &[&[2, 3, 4]]);
    assert_eq!(stopped_by(&[1], &four, &without_node(&four, 4)), None);
    // Two copies: the shard goes from two that answer to one of two.
    let four = of(4, &[&[1, 2], &[3, 4]]);
    assert_eq!(stopped_by(&[1], &four, &without_node(&four, 4)), Some((1, Some(1))));
    // One that has no majority as it is keeps nothing.
    let four = of(4, &[&[1, 4]]);
    assert_eq!(stopped_by(&[1], &four, &without_node(&four, 4)), None);
    let five = of(5, &[]);
    assert_eq!(stopped_by(&[1, 2], &five, &without_node(&five, 3)), Some((1, None)));
    assert_eq!(stopped_by(&[1, 2], &five, &without_node(&five, 2)), None);
}
