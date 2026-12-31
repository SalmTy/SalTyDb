//! What a new leader of a shard waits for before it takes a write.

use super::members_tests::with_b_at;
use super::serve::{handle, start_group};
use super::tests::*;
use super::*;
use crate::raft::{leader, Entry};
use openraft::EntryPayload;

/// A shard is not settled while the other nodes do not say how far their logs
/// of the catalog are, where this node is no majority of the catalog's
/// voters without them: it is asked again, in the same term. It is once one
/// answers and this node has applied as far. The last entry of a log that no
/// leader committed is not waited for once one of a later term is applied.
/// Where what this node lacked changed the catalog's voters, those are asked.
/// (A node that did not answer in time counted as one whose catalog was not
/// ahead, and nobody was asked again in that term: a write of a cube moved
/// away was acknowledged and lost.)
#[test]
fn a_shard_is_settled_once_a_majority_told_how_far_the_catalog_is() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 2, &["a", "b"], WIRE_SECRET);
    let db = registry.get("P").unwrap().clone();
    let mine = cluster.membership().shards_of(cluster.me())[0];
    // What node b tells (nothing: an error).
    let says = Arc::new(Mutex::new(None::<Option<LogId>>));
    let asked_for = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (told, count) = (says.clone(), asked_for.clone());
    let answering = node_b_answering(move |asked| match asked {
        Msg::ShardOwners { .. } => {
            count.fetch_add(1, Ordering::SeqCst);
            match *told.lock() {
                Some(catalog) => Msg::Owners { owners: Default::default(), catalog },
                None => Msg::Error(io_err("not now")),
            }
        }
        _ => Msg::Error(io_err("only asked for the cubes owned")),
    });
    let address = answering.peers.read().get(&2).unwrap().address.clone();
    with_b_at(&cluster, &address);
    [None, Some(mine)].into_iter().for_each(|g| start_group(&cluster, &db, g, None).unwrap());
    wait_for(|| cluster.raft("P", Some(mine)).is_some_and(|raft| cluster.is_leader(&raft)));
    // Node b leads the catalog: an entry it sends, committed.
    let entry = |term: u64, index: u64| LogId::new(leader(term, 2), index);
    let send = |term: u64, index: u64, of_voters: bool| {
        let voters = openraft::Membership::new_with_defaults(vec![[1, 2].into()], [1, 2]);
        let payload = if of_voters { EntryPayload::Membership(voters) } else { EntryPayload::Blank };
        let req = AppendEntriesRequest {
            vote: openraft::Vote::new_committed(term, 2),
            prev_log_id: cluster.catalog_logged("P").unwrap(),
            entries: vec![Entry { log_id: entry(term, index), payload }],
            leader_commit: Some(entry(term, index)),
        };
        let sent = handle(&cluster, Msg::Append { db: "P".into(), group: None, req }, cluster.me());
        assert!(matches!(sent, Ok(Msg::AppendOk(_))), "{sent:?}");
    };
    let next = || cluster.catalog_logged("P").unwrap().map_or(0, |l| l.index + 1);
    let first = next();
    send(5, first, false);
    let settled = || cluster.settled.lock().contains_key(&("P".to_string(), mine));
    let settle = || cluster.settle_shard("P", mine, Duration::from_millis(300));
    let refused = |why: &str| {
        let before = asked_for.load(Ordering::SeqCst);
        let e = settle().expect_err(why);
        assert!(matches!(&e, Error::Cluster { sent: false, message } if message.contains(why)), "{e:?}");
        assert!(!settled(), "settled, though {why}");
        asked_for.load(Ordering::SeqCst) - before
    };
    // It answers with an error; it could not be reached a moment ago.
    assert_eq!(refused("fewer than a majority"), 1);
    *says.lock() = Some(Some(entry(5, first)));
    // (For longer than the second a node is taken to be down for: that ran out
    // on a busy machine before the shard was asked about, and node b answered.)
    let down = |until: Option<Instant>| *cluster.peer(2).unwrap().down_until.lock() = until;
    down(Some(Instant::now() + Duration::from_secs(600)));
    assert_eq!(refused("fewer than a majority"), 0);
    down(None);
    // It has entries this node lacks: the last of its log is waited for.
    *says.lock() = Some(Some(entry(5, first + 3)));
    assert_eq!(refused("did not reach entry"), 1);
    // (The entry waited for changes the voters.)
    *says.lock() = Some(Some(entry(5, first + 1)));
    std::thread::scope(|s| {
        s.spawn(|| {
            wait_for(|| asked_for.load(Ordering::SeqCst) == 3);
            // (Its answer is taken, and the entry waited for.)
            std::thread::sleep(Duration::from_secs(1));
            send(5, first + 1, true);
        });
        let e = cluster.settle_shard("P", mine, Duration::from_secs(20)).expect_err("asked of the voters before");
        assert!(e.to_string().contains("changed meanwhile"), "{e:?}");
    });
    assert!(!settled());
    // (Never committed: another leader's entry is in the place of the first
    // of those after it.)
    send(6, first + 2, false);
    // A cube taken or a write waits for node b to answer again.
    *says.lock() = None;
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(500));
            *says.lock() = Some(Some(entry(5, first + 3)));
        });
        cluster.settle_owners("P", mine).unwrap();
    });
    assert!(settled());
    // Settled: nobody is asked again in this term.
    *says.lock() = None;
    let before = asked_for.load(Ordering::SeqCst);
    settle().unwrap();
    assert_eq!(asked_for.load(Ordering::SeqCst), before);
    registry.shutdown();
}
