//! A member of a group of two that is made its only one: by itself, on a real
//! log, with the other one written by hand.

use super::tests::*;
use super::*;

const DB: &str = "P";

type Payload = openraft::EntryPayload<Cmd, openraft::Membership<NodeId, BasicNode>>;

/// Node a's member of the catalog, which it and node b hold and node b led in
/// term 1: entries 0 and 1 committed. Node b is not there.
fn one_of_two_members(dir: &std::path::Path) -> (Arc<Registry>, Arc<Cluster>) {
    let (registry, cluster) = registry(dir, 1, &["a", "b"], WIRE_SECRET);
    cluster.places.lock().get_mut(DB).unwrap().founds.clear();
    cluster.places.lock().get_mut(DB).unwrap().caught_up = true;
    let both = openraft::Membership::new_with_defaults(vec![BTreeSet::from([1, 2])], [1, 2]);
    let members = |index| entry(1, index, openraft::EntryPayload::Membership(both.clone()));
    assert_eq!(append(&cluster, 1, None, vec![members(0), members(1)], Some(1)), Some(1));
    (registry, cluster)
}

fn entry(term: u64, index: u64, payload: Payload) -> crate::raft::Entry {
    crate::raft::Entry { log_id: id(term, index), payload }
}

fn id(term: u64, index: u64) -> LogId {
    LogId { leader_id: crate::raft::leader(term, 2), index }
}

/// Sends node a's member of the catalog entries of node b, the leader of
/// `term`: how far it says it has them (`None`: it does not take them).
fn append(
    cluster: &Cluster,
    term: u64,
    prev: Option<LogId>,
    entries: Vec<crate::raft::Entry>,
    committed: Option<u64>,
) -> Option<u64> {
    let vote = Vote::new_committed(term, 2);
    let req = AppendEntriesRequest {
        vote,
        prev_log_id: prev,
        entries,
        leader_commit: committed.map(|index| id(term, index)),
    };
    match handle(cluster, Msg::Append { db: DB.into(), group: None, req }, 1).unwrap() {
        Msg::AppendOk(net::Appended::Upto(at)) => at.map(|l| l.index),
        Msg::AppendOk(_) => None,
        other => panic!("{other:?}"),
    }
}

fn asks_for_a_vote(cluster: &Cluster, term: u64, last: LogId) -> bool {
    let req = VoteRequest::new(openraft::Vote::new(term, 2), Some(last));
    match handle(cluster, Msg::Vote { db: DB.into(), group: None, req }, 1).unwrap() {
        Msg::VoteOk(answer) => answer.vote_granted,
        other => panic!("{other:?}"),
    }
}

fn lost_b() -> LostNode {
    LostNode { id: 2, name: "b".into(), address: "127.0.0.1:2".into(), declared_ms: 1, by: "admin".into(), mark: 7 }
}

fn log_of(cluster: &Cluster) -> LogStore {
    cluster.logs.lock().get(&(DB.to_string(), None)).unwrap().clone()
}

/// What node b sends to the very last, and node a's member has said that it
/// has, stays in its log and is applied, whenever it came: the member follows
/// another leader from before its log's end is looked at until its own entry is
/// behind that. (Not so, an entry that came in between, acknowledged and with
/// that committed, was cut away again.)
#[test]
fn nothing_acknowledged_to_the_last_moment_is_lost() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = one_of_two_members(dir.path());
    let over = AtomicBool::new(false);
    let sent = std::sync::atomic::AtomicU64::new(1);
    let acknowledged = std::thread::scope(|s| {
        let sends = s.spawn(|| {
            let mut last = 1;
            while !over.load(Ordering::Acquire) {
                let next = entry(1, last + 1, openraft::EntryPayload::Blank);
                if append(&cluster, 1, Some(id(1, last)), vec![next], Some(last)) != Some(last + 1) {
                    break;
                }
                last += 1;
                sent.store(last, Ordering::Release);
                std::thread::sleep(Duration::from_millis(1));
            }
            last
        });
        // (However long a busy machine takes for the first ones.)
        wait_for(|| sent.load(Ordering::Acquire) > 10);
        let went = cluster.go_on_alone(DB, None, &lost_b(), (false, &[]), "admin");
        over.store(true, Ordering::Release);
        let went = went.unwrap();
        let acknowledged = sends.join().unwrap();
        // (The last one was not known to be committed. It is now.)
        assert!(went.entry >= acknowledged + 2 && went.not_known <= 1, "{went:?}, {acknowledged} acknowledged");
        acknowledged
    });
    assert!(acknowledged > 5, "nothing was sent meanwhile: {acknowledged}");
    let log = log_of(&cluster);
    for index in 0..=acknowledged {
        assert_eq!(log.log_id_at(index).unwrap(), Some(id(1, index)), "entry {index} of {acknowledged}");
    }
    let own = log.log_id_at(acknowledged + 1).unwrap().unwrap();
    assert_eq!((own.leader_id.term, own.leader_id.node_id), (2, (1 << 32) + 1), "whose entry it is");
    assert!(registry.get(DB).unwrap().last_lsn() > acknowledged, "not applied");
    assert!(cluster.is_lost(2) && cluster.leading(DB, None).is_ok());
    registry.shutdown();
}

/// Node b was only cut off and asks for votes: one that came as the member had
/// begun to go on alone is given, and it goes on from the later term when
/// asked again; none is given after, whatever term it is for, by what is in
/// the logs alone. What the member has is there once it was started again.
#[test]
fn a_member_alone_gives_the_other_no_vote() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = one_of_two_members(dir.path());
    cluster.stop_before(Some(LossStep::Write));
    assert!(cluster.go_on_alone(DB, None, &lost_b(), (false, &[]), "admin").is_err());
    cluster.stop_before(None);
    let raft = cluster.raft(DB, None).unwrap();
    let members = || raft.metrics().borrow_watched().membership_config.membership().get_joint_config().clone();
    assert_eq!(members(), [BTreeSet::from([1, 2])]);
    wait_for(|| asks_for_a_vote(&cluster, 9, id(1, 1)));
    cluster.go_on_alone(DB, None, &lost_b(), (false, &[]), "admin").unwrap();
    let own = log_of(&cluster).log_id_at(2).unwrap().unwrap();
    assert_eq!((members(), own.leader_id.term), (vec![BTreeSet::from([1])], 10));
    // (Once more: nothing is written again.)
    let last = log_of(&cluster).last();
    cluster.go_on_alone(DB, None, &lost_b(), (false, &[]), "admin").unwrap();
    assert_eq!(log_of(&cluster).last(), last);
    // (A later vote is noted, and not given.)
    let until = Instant::now() + Duration::from_millis(1200);
    while Instant::now() < until {
        assert!(!asks_for_a_vote(&cluster, 50, id(1, 1)) && !asks_for_a_vote(&cluster, 60, id(9, 1)));
        assert_eq!(append(&cluster, 1, Some(id(1, 1)), vec![], Some(1)), None, "it follows a leader of before");
        std::thread::sleep(Duration::from_millis(50));
    }
    let applied = registry.get(DB).unwrap().last_lsn();
    drop(raft);
    drop(cluster);
    super::number_tests::stopped(registry);
    let registry = Arc::new(Registry::open(&config_of(dir.path(), 1, &["a", "b"], WIRE_SECRET)).unwrap());
    let cluster = registry.cluster().unwrap().clone();
    assert!(cluster.is_lost(2), "the bar is forgotten");
    let _ = cluster.registry.set(Arc::downgrade(&registry));
    start_group(&cluster, registry.get(DB).unwrap(), None, None).unwrap();
    wait_for(|| cluster.leading(DB, None).is_ok());
    assert!(registry.get(DB).unwrap().last_lsn() >= applied);
    assert!(log_of(&cluster).log_id_at(2).unwrap() == Some(own), "its own entry is gone");
    registry.shutdown();
}

/// A record of a loss that is committed and yet to be applied counts as the
/// catalog will take it: one that another change of the nodes came before is
/// refused as it is applied, and says nothing of a node.
#[test]
fn a_record_the_catalog_will_refuse_declares_nobody_lost() {
    let node = |id: u64| MemberNode { id, name: format!("n{id}"), address: format!("x:{id}") };
    let of = |next, ids: &[u64], lost: &[LostNode]| ClusterMembership {
        cluster: 9,
        next,
        nodes: ids.iter().map(|id| node(*id)).collect(),
        shards: vec![vec![1]],
        lost: lost.to_vec(),
    };
    let now = of(4, &[1, 2, 3], &[]);
    let (loss, other) = (of(5, &[1, 3], &[lost_b()]), of(5, &[1, 2], &[]));
    let then = |logged: &[&ClusterMembership]| {
        alone::once_applied(Some(now.clone()), logged.iter().map(|m| (*m).clone()).collect()).unwrap()
    };
    assert_eq!(then(&[]), now);
    assert_eq!(then(&[&loss]), loss);
    assert_eq!(then(&[&loss, &other]), loss);
    assert_eq!(then(&[&other, &loss]), other, "a record that is refused was taken for made");
}
