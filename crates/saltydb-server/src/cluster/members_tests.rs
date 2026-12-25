//! Nodes added and removed: what is asked of the other nodes, and what is answered to them.

use super::members::Settled;
use super::tests::*;
use super::*;

/// What another node says the members of a group are, by entry `index`.
fn members_at(index: u64, members: &[NodeId]) -> Msg {
    Msg::MembersAt(Some((LogId { leader_id: crate::raft::leader(1, 2), index }, members.to_vec())))
}

/// The membership of two nodes with node b at `address`.
fn with_b_at(cluster: &Cluster, address: &str) -> ClusterMembership {
    let mut m = cluster.membership();
    m.nodes.iter_mut().find(|n| n.name == "b").unwrap().address = address.into();
    cluster.apply_membership(&m);
    m
}

/// The groups of the shards node b holds, changed last by entry `index`.
fn settled_on_b(cluster: &Cluster, index: u64) -> Settled {
    let at = LogId { leader_id: crate::raft::leader(1, 2), index };
    let on_b = cluster.membership().shards_of(2);
    Settled { groups: on_b.into_iter().map(|s| ("P".to_string(), Some(s), at)).collect(), changed: false }
}

/// A node is added only once every member of a group has applied the
/// members the group has now, without the node removed before, whose number
/// the new one gets: a member that was behind made it vote for it, with its
/// empty log, and led the group without what the others had committed. A
/// member has not, that counts the node removed; that has members it has not
/// applied yet (a snapshot of before the removal being installed: passed
/// over after 15 seconds); that names members of before the node was added,
/// which do not have it either (taken for one that knew of the removal);
/// or that is asked and gives no answer in time (taken for one that is
/// down). One that cannot be reached is not waited for.
#[test]
fn a_node_is_added_once_the_one_removed_before_it_is_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 2, &["a", "b"], WIRE_SECRET);
    let mine = cluster.config().local_shards()[0];
    start_group(&cluster, registry.get("P").unwrap(), Some(mine), None).unwrap();
    let says = Arc::new(Mutex::new("heard"));
    let told = says.clone();
    let answering = node_b_answering(move |asked| {
        let says = *told.lock();
        match (asked, says) {
            (Msg::GroupMembers { .. }, "counts it") => members_at(9, &[1, 2, 3]),
            (Msg::GroupMembers { .. }, "has not applied") => Msg::MembersAt(None),
            (Msg::GroupMembers { .. }, "of before") => members_at(3, &[1, 2]),
            (Msg::GroupMembers { .. }, "is busy") => {
                std::thread::sleep(Duration::from_millis(3000));
                members_at(9, &[1, 2, 3])
            }
            (Msg::GroupMembers { .. }, _) => members_at(9, &[1, 2]),
            (Msg::ChangeGroup { .. }, _) => {
                let at = LogId { leader_id: crate::raft::leader(1, 2), index: 9 };
                Msg::Members { at, changed: false }
            }
            _ => Msg::Ok,
        }
    });
    let m = with_b_at(&cluster, &answering.peers.read().get(&2).unwrap().address.clone());
    let settled = settled_on_b(&cluster, 9);
    assert_eq!(settled.groups.len(), 1);
    assert_eq!(cluster.forgotten(3, &m, &settled), None);
    for behind in ["counts it", "has not applied", "of before", "is busy"] {
        *says.lock() = behind;
        std::thread::scope(|s| {
            let waiting = s.spawn(|| cluster.forgotten(3, &m, &settled));
            std::thread::sleep(Duration::from_millis(if behind == "is busy" { 5500 } else { 700 }));
            assert!(!waiting.is_finished(), "not waited for: a member that {behind}");
            *says.lock() = "heard";
            assert_eq!(waiting.join().unwrap(), None, "{behind}");
        });
    }
    // One that does not come to know: said, and the node is not added.
    *says.lock() = "has not applied";
    let behind = cluster.forgotten(3, &m, &settled).expect("passed over");
    assert!(behind.contains("on node b"), "{behind}");
    let e = cluster.add_node("d", "127.0.0.1:3").unwrap_err().to_string();
    assert!(e.contains("may still count node 3"), "{e}");
    assert_eq!(cluster.membership().nodes.len(), 2);
    // One that is down is passed over.
    let m = with_b_at(&cluster, "127.0.0.1:1");
    let began = Instant::now();
    assert_eq!(cluster.forgotten(3, &m, &settled), None);
    assert!(began.elapsed() < Duration::from_secs(8), "waited {:?}", began.elapsed());
    drop(registry);
}

/// A node that accepts connections and does not answer (its machine
/// suspended) costs a change of the cluster's nodes one wait, however many
/// groups it is a member of. (Each was a wait of three seconds for the
/// handshake: a minute and a half with 32 groups, where 15 seconds are the
/// most said.)
#[test]
fn a_frozen_node_is_waited_for_once_and_not_for_each_of_its_groups() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 16, &["a", "b"], WIRE_SECRET);
    // (Connections are taken by the system and never by a program.)
    let frozen = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let m = with_b_at(&cluster, &frozen.local_addr().unwrap().to_string());
    let settled = settled_on_b(&cluster, 9);
    assert_eq!(settled.groups.len(), 8);
    let began = Instant::now();
    assert_eq!(cluster.forgotten(3, &m, &settled), None);
    assert!(began.elapsed() < Duration::from_secs(10), "waited {:?}", began.elapsed());
    drop(registry);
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
    let started = node_b_answering(|asked| match asked {
        Msg::Leaving => Msg::LeavingNodes(vec![MemberNode { id: 3, name: "d".into(), address: "127.0.0.1:33".into() }]),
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
/// group has, it answers with the entry that made them so.
#[test]
fn a_groups_members_are_changed_to_what_the_catalog_has_only() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster, db) = one_node_with_a_cube(dir.path());
    let m = cluster.membership();
    let raft = cluster.raft("P", Some(0)).unwrap();
    let at = raft.metrics().borrow_watched().membership_config.log_id().unwrap();
    let same = cluster.change_group_local("P", Some(0), &m.nodes, false, db.last_lsn()).unwrap();
    assert!(matches!(same, Msg::Members { at: told, changed: false } if told == at), "{same:?}");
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
    let Msg::Members { at: later, changed: true } = made else { panic!("{made:?}") };
    assert!(later > at && nodes() == 1);
    let same = cluster.change_group_local("P", Some(0), &m.nodes, false, db.last_lsn()).unwrap();
    assert!(matches!(same, Msg::Members { at: told, changed: false } if told == later), "{same:?}");
    drop(registry);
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
        cluster.catch_up_catalog(&db);
        assert_eq!(db.visible_catalog(), next);
        assert!(db.model().dimension(&name).is_ok());
    }
    assert!(behind > 0, "every change was applied before it was looked for: nothing was tested");
    drop(registry);
}

/// A node added again reads in the log it is brought up to date with that
/// it was removed once: its member of the group is kept while the leader
/// writes to it, and while a member that is ahead has it among the group's
/// (the entry that takes it in is still to come here). (It was shut down on
/// reading so. The catalog's was then never started again, as the catalog it
/// had stopped at had no such node, and `AddNode` answered that the node did
/// not catch up: about one time in ten where the node was added at once
/// after its removal.) So it is while nobody can be asked: cut off from the
/// others for a few seconds in between, it was shut down too. Left out for
/// good, it is shut down.
#[test]
fn a_node_added_again_that_reads_of_its_removal_is_not_shut_down() {
    use openraft::EntryPayload;
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 2, &["a", "b"], WIRE_SECRET);
    let mine = cluster.config().local_shards()[0];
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
    *says.lock() = vec![1, 2];
    std::thread::sleep(Duration::from_millis(3000));
    assert!(raft().is_some(), "shut down while it is being taken in");
    with_b_at(&cluster, "127.0.0.1:1");
    std::thread::sleep(Duration::from_millis(3000));
    assert!(raft().is_some(), "shut down while it is cut off");
    with_b_at(&cluster, &address);
    *says.lock() = vec![2];
    wait_for(|| raft().is_none());
    drop(registry);
}
