//! Elections that take longer than their time.

use super::elections::{anywhere, pause};
use super::founding_tests::{cluster, led, said, wait_led, Nodes};
use super::number_tests::stopped;
use super::tests::*;
use super::*;
use std::sync::atomic::AtomicUsize;

#[test]
fn elections_without_a_leader_come_at_longer_and_longer_times() {
    let timeout = Duration::from_millis(250);
    let ms = |failed, at| pause(failed, timeout, Duration::from_millis(5), at).as_millis();
    let least: Vec<u128> = (0..7).map(|failed| ms(failed, 0.0)).collect();
    assert_eq!(least, [0, 0, 500, 1000, 2000, 2000, 2000]);
    assert_eq!((ms(2, 1.0), ms(3, 0.5), ms(60, 1.0)), (1000, 1500, 4000));
    // On a slow disk by how long a vote takes to be written, not without end.
    let slow = |failed, saved| pause(failed, timeout, Duration::from_secs(saved), 0.0).as_secs();
    assert_eq!((slow(1, 2), slow(2, 2), slow(9, 2), slow(9, 60)), (16, 16, 16, 20));
    let drawn: Vec<f64> = (0..100).map(|_| anywhere()).collect();
    assert!(drawn.iter().any(|x| *x < 0.4) && drawn.iter().any(|x| *x > 0.6), "{drawn:?}");
}

/// Nodes that take longer to give a vote than a member waits before it calls
/// the next election (a disk or a processor with too much to do) elect a
/// leader of every group all the same. (Each election was ended by the next
/// before its votes were there: no group had a leader for as long as the
/// nodes were slow.)
#[test]
fn groups_whose_votes_come_late_have_leaders() {
    let nodes = Nodes::new(&["a", "b", "c"], 3);
    let started = || ["a", "b", "c"].map(|n| nodes.start(n, &["a", "b", "c"]));
    let running = started();
    wait_led(&running.each_ref());
    running.into_iter().for_each(stopped);
    let running = started();
    // (Longer than the longest time between two elections, 500 ms.)
    running.iter().for_each(|n| cluster(n).answer_votes_after(Duration::from_millis(700)));
    wait_led(&running.each_ref());
    running.into_iter().for_each(stopped);
}

/// The same where it is the nodes' disks that are slow: a vote is written on
/// the node that asks and then on the one that gives it, for longer than any
/// wait that goes by the election timeout alone.
#[test]
fn groups_whose_votes_are_written_slowly_have_leaders() {
    let mut nodes = Nodes::new(&["a", "b", "c"], 3);
    nodes.election_timeout_ms = 150;
    let started = || ["a", "b", "c"].map(|n| nodes.start(n, &["a", "b", "c"]));
    let running = started();
    wait_led(&running.each_ref());
    running.into_iter().for_each(stopped);
    let running = started();
    // (An election takes 3 s, the longest wait that goes by timeouts of 150 ms
    // 1.2 to 2.4 s: in 8 runs of 8 no leaders in 150 s. By the disk it is 8 to
    // 16 s: every group was led after 5 to 94 s in 24 runs, 19 s at the
    // median, by how often two members' waits ended together.)
    running.iter().for_each(|n| cluster(n).save_votes_after(Duration::from_millis(1000)));
    let began = Instant::now();
    while !led(&running.each_ref(), "P") {
        assert!(began.elapsed() < Duration::from_secs(240), "no leaders:\n{}", said(&running.each_ref()));
        std::thread::sleep(Duration::from_millis(20));
    }
    running.iter().for_each(|n| cluster(n).save_votes_after(Duration::ZERO));
    running.into_iter().for_each(stopped);
}

/// A node that is late with its votes is asked for one of a group at a time,
/// over one connection, and the answer to the last is waited for. (Each
/// election asked anew, twice, over new connections, whatever was still
/// unanswered: a node with too much to do got more to do with every one, and
/// with that a group stayed without a leader.)
#[test]
fn a_node_late_with_its_votes_is_asked_for_one_at_a_time() {
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    static AT_ONCE: AtomicUsize = AtomicUsize::new(0);
    static MOST: AtomicUsize = AtomicUsize::new(0);
    let a = node_b_answering(|asked| {
        let Msg::Vote { req, .. } = asked else { return Msg::Ok };
        ASKED.fetch_add(1, Ordering::SeqCst);
        MOST.fetch_max(AT_ONCE.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(900));
        AT_ONCE.fetch_sub(1, Ordering::SeqCst);
        Msg::VoteOk(VoteResponse { vote: req.vote, vote_granted: true, last_log_id: None })
    });
    let mut factory = NetFactory { cluster: Arc::downgrade(&a), db: "P".into(), group: None };
    // Ten elections, 50 ms apart: the first is answered though it is late,
    // and of those that came meanwhile the last alone is asked for.
    let elections: Vec<_> = (1..=10)
        .map(|term| {
            let mut net = a.handle.block_on(factory.new_client(2, &BasicNode::default()));
            let req = VoteRequest { vote: Vote::new(term, 1), last_log_id: None, leadership_transfer_from: None };
            let option = RPCOption::new(Duration::from_millis(250));
            let asked = a.handle.spawn(async move { net.vote(req, option).await });
            std::thread::sleep(Duration::from_millis(50));
            asked
        })
        .collect();
    let answered: Vec<bool> = elections.into_iter().map(|e| a.handle.block_on(e).unwrap().is_ok()).collect();
    assert_eq!((answered[0], answered[9]), (true, true), "{answered:?}");
    assert_eq!(answered.iter().filter(|ok| **ok).count(), 2, "{answered:?}");
    assert_eq!((ASKED.load(Ordering::SeqCst), MOST.load(Ordering::SeqCst)), (2, 1));
    let open = a.peer(2).unwrap().pool.lock().len();
    assert_eq!(open, 1, "connections kept");
}

/// A node late with its answer to a heartbeat has the answer waited for, over
/// the connection it has; and one that is given up is not asked the same
/// again on another connection. (Given up after 200 ms and asked again at
/// once, each heartbeat to a busy node cost it two connections and a thread
/// for each.)
#[test]
fn a_node_late_with_an_answer_is_not_asked_again_over_another_connection() {
    static HEARTBEATS: AtomicUsize = AtomicUsize::new(0);
    static CLOCKS: AtomicUsize = AtomicUsize::new(0);
    let a = node_b_answering(|asked| {
        std::thread::sleep(Duration::from_millis(500));
        match asked {
            Msg::Append { .. } => {
                HEARTBEATS.fetch_add(1, Ordering::SeqCst);
                Msg::AppendOk(net::Appended::Upto(None))
            }
            _ => {
                CLOCKS.fetch_add(1, Ordering::SeqCst);
                Msg::ClockAt(1)
            }
        }
    });
    let mut factory = NetFactory { cluster: Arc::downgrade(&a), db: "P".into(), group: None };
    let mut net = a.handle.block_on(factory.new_client(2, &BasicNode::default()));
    let vote = Vote::new_committed(1, 1);
    let heartbeat = AppendEntriesRequest { vote, prev_log_id: None, entries: Vec::new(), leader_commit: None };
    let answer = a.handle.block_on(net.append_entries(heartbeat, RPCOption::new(Duration::from_millis(100))));
    assert!(matches!(answer, Ok(Ok(None))), "{answer:?}");
    assert_eq!((HEARTBEATS.load(Ordering::SeqCst), a.peer(2).unwrap().pool.lock().len()), (1, 1));
    let given_up = a.call(2, &Msg::Clock, true, Wait::For(Duration::from_millis(200)));
    assert!(given_up.is_err(), "{given_up:?}");
    std::thread::sleep(Duration::from_millis(900));
    assert_eq!(CLOCKS.load(Ordering::SeqCst), 1);
}

/// A member whose vote another refuses only because it asked for one itself,
/// with less of the log, asks again soon: it is the only one of the two that
/// can be elected. (Both waiting alike, the other asked for the next term
/// first each time: the group had no leader for 40 s and more.)
#[test]
fn a_member_with_more_of_the_log_asks_again_soon() {
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    // Node b, of an empty log, has voted for itself in each term by then.
    let b = node_b_answering(|asked| {
        let Msg::Vote { req, .. } = asked else { return Msg::Ok };
        ASKED.fetch_add(1, Ordering::SeqCst);
        let vote = Vote::new(req.vote.leader_id.term, 2);
        Msg::VoteOk(VoteResponse { vote, vote_granted: false, last_log_id: None })
    });
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 1, &["a", "b"], WIRE_SECRET);
    let mut m = cluster.membership();
    m.nodes.iter_mut().find(|n| n.name == "b").unwrap().address = b.peer(2).unwrap().address.clone();
    cluster.apply_membership(&m);
    start_group(&cluster, registry.get("P").unwrap(), None, None).unwrap();
    wait_for(|| ASKED.load(Ordering::SeqCst) > 3);
    let (before, term) =
        (ASKED.load(Ordering::SeqCst), || cluster.raft("P", None).unwrap().metrics().borrow_watched().current_term);
    let was = term();
    std::thread::sleep(Duration::from_secs(8));
    // (Waiting 2 to 4 s each time, it asked two to four times.)
    let asked = ASKED.load(Ordering::SeqCst) - before;
    assert!(asked >= 10, "asked {asked} times in 8 s, term {was} to {}", term());
    // One that is to call no elections calls none, however many failed.
    cluster.hold("P", None, true).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let held = ASKED.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(ASKED.load(Ordering::SeqCst), held, "a member held asked for votes");
    cluster.hold("P", None, false).unwrap();
    wait_for(|| ASKED.load(Ordering::SeqCst) > held);
    registry.shutdown();
}
