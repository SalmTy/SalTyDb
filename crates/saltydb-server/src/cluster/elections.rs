//! Elections that take longer than their time.
//!
//! The consensus library draws the time after which a member calls an
//! election from the same two limits every time (250 to 500 ms), and asks
//! for votes anew with each. An election needs a vote written to disk on two
//! nodes and a message there and back: where that takes longer (a disk or a
//! processor with too much to do), every election was ended by the next, and
//! each added its writes, connections and threads to those the ones before
//! still waited for. The group had no leader for as long as that lasted, and
//! what the elections had piled up kept it going after its cause was over.
//!
//! So a member waits longer after each election that brought no leader
//! (`space_elections`), and asks a node for one vote of a group at a time
//! (`VoteTurns`).
//!
//! Nor does it call one it cannot win: it asks the others first whether they
//! would vote for it (the library's pre-vote), which writes nothing and
//! raises no term, and they would not while they hear from a leader. (A
//! member cut off from the others raised its term with every election it
//! called in vain. Back in touch, it refused its leader's messages for their
//! lower term, and the healthy leader stepped down.)

use super::*;

/// The longest wait after an election that brought no leader, in election
/// timeouts (2 to 4 seconds by default). The wait ends once every node had
/// the time to answer; a group whose majority was away is without a leader
/// for up to this long after it is back.
const LONGEST: u32 = 8;
/// The wait on a slow disk, in times the last vote took to be written. (An
/// election writes one on the node that asks, then one on each that gives
/// it, then the leader's, one after the other; and the waits of three
/// members have to be further apart than that.)
const SAVES: u32 = 8;
/// The longest wait for a slow disk (up to twice that).
const SLOWEST: Duration = Duration::from_secs(20);

/// The longest wait after an election for a member whose last vote took
/// `saved` to be written.
fn longest(timeout: Duration, saved: Duration) -> Duration {
    (timeout * LONGEST).max((saved * SAVES).min(SLOWEST))
}

/// How long a node's answer to a vote is waited for: the vote counts for as
/// long as its election lasts, the longest wait before another.
pub(super) fn vote_for(timeout: Duration, saved: Duration) -> Duration {
    longest(timeout, saved) * 2
}

/// For this long without a leader, in election timeouts (4 seconds by
/// default), and again after as long, a member asks the others whether it is
/// one of the group still (see `Cluster::retire_if_removed`).
const IN_VAIN: u32 = 16;

/// How long after a leader last wrote to a member it is still taken for the
/// group's, in election timeouts (1 second by default: the member has looked
/// for another by then).
const KNOWN_FOR: u32 = 4;

pub(super) fn known_for(timeout: Duration) -> Duration {
    timeout * KNOWN_FOR
}

/// The leader a member of a group knows of: itself where it leads, or the one
/// it heard from lately. (The library names the one it heard from last until
/// it gives a vote to another: a member that cannot win an election calls
/// none, and would name a node that has long stopped.)
pub(super) fn known_leader(m: &openraft::RaftMetrics<TypeConfig>, timeout: Duration) -> Option<NodeId> {
    use openraft::Instant as _;
    let leader = m.current_leader?;
    let heard = || m.last_leader_contact.is_some_and(|at| at.elapsed() < known_for(timeout));
    (leader == m.id || heard()).then_some(leader)
}

/// How often a disk is timed while a wait goes by how slow it is, at most.
const TIMED_EVERY: Duration = Duration::from_millis(500);

/// How long each database's disk took to write a vote as it was last timed,
/// and when (its groups' folders are on one disk: one times it for all).
#[derive(Default)]
pub(super) struct Disks(Mutex<HashMap<String, Arc<tokio::sync::Mutex<Option<(Instant, Duration)>>>>>);

/// Times the disk a group's folder is on after a while, the longer the
/// slower it was (`saved`), unless another group of the database just did.
async fn time_the_disk(cluster: Weak<Cluster>, log: LogStore, db: String, saved: Duration) -> Duration {
    tokio::time::sleep(saved.clamp(TIMED_EVERY, SLOWEST)).await;
    let Some(turn) = cluster.upgrade().map(|c| c.disks.0.lock().entry(db).or_default().clone()) else { return saved };
    let mut last = turn.lock().await;
    if let Some((_, took)) = last.filter(|(at, took)| at.elapsed() < (*took).max(TIMED_EVERY)) {
        return took;
    }
    let took = crate::kept_threads::blocking(move || log.time_a_write()).await.unwrap_or(saved);
    *last = Some((Instant::now(), took));
    took
}

/// A wait before the next election a member calls itself.
struct Wait {
    since: tokio::time::Instant,
    /// The elections in a row that brought no leader (none: a leader is
    /// there, and the wait is for it to stay).
    failed: Option<u32>,
    /// See `pause`.
    at: f64,
}

impl Wait {
    fn until(&self, timeout: Duration, saved: Duration) -> tokio::time::Instant {
        self.since
            + match self.failed {
                Some(failed) => pause(failed, timeout, saved, self.at),
                None => longest(timeout, saved),
            }
    }
}

/// How long a member waits before it may call another election, after
/// `failed` terms in a row without a leader that stayed: nothing after the
/// first (two members called one at once: the library's own time is enough,
/// but for a slow disk), then doubled each time. `at`: where between the wait
/// and twice the wait (0 to 1), so that two members do not go on calling
/// theirs at once. `saved`: how long the member's last vote took to be
/// written.
pub(super) fn pause(failed: u32, timeout: Duration, saved: Duration, at: f64) -> Duration {
    let doubled = if failed < 2 { Duration::ZERO } else { timeout * (1 << (failed - 1).min(16)) };
    let writes = saved * SAVES;
    // (A disk that is not slow asks for no wait of its own.)
    let writes = if writes < timeout { Duration::ZERO } else { writes };
    doubled.max(writes).min(longest(timeout, saved)).mul_f64(1.0 + at)
}

/// A number from 0 to 1.
pub(super) fn anywhere() -> f64 {
    use std::hash::{BuildHasher, Hasher};
    // (Seeded at random, each one another way.)
    let random = std::collections::hash_map::RandomState::new().build_hasher().finish();
    random as f64 / u64::MAX as f64
}

/// What the member of a group that calls its elections is told of.
#[derive(Default)]
pub(super) struct Campaign {
    /// Another node refused it its vote for a vote of its own, and has less
    /// of the log: that one cannot be elected, and this one can.
    pub(super) ahead: tokio::sync::Notify,
    /// It is to call no elections (see `Cluster::hold`).
    pub(super) held: AtomicBool,
    /// Nor is it here: the catalog has placed the group elsewhere, and a
    /// leader was heard a moment ago (see `Cluster::retire_if_removed`).
    pub(super) leaves: AtomicBool,
    /// Whether the member is known to have all it once acknowledged (see
    /// `lost`).
    pub(super) level: Arc<lost::Level>,
}

impl Campaign {
    /// Whether the member is to call no elections for now.
    pub(super) fn calls_none(&self) -> bool {
        self.held.load(Ordering::Acquire) || self.leaves.load(Ordering::Acquire)
    }

    /// Has the library call the member's elections, unless it is to call
    /// none.
    pub(super) fn let_library_call(&self, raft: &Raft) {
        raft.runtime_config().elect(!self.calls_none());
        // (Told to call none in between.)
        if self.calls_none() {
            raft.runtime_config().elect(false);
        }
    }
}

/// Whether a vote was refused so that the member that asked for it is the
/// one to ask again (see `Campaign::ahead`).
pub(super) fn is_ahead(asked: &VoteRequest<TypeConfig>, answer: &VoteResponse<TypeConfig>) -> bool {
    !answer.vote_granted
        && !answer.vote.is_committed()
        && answer.vote.leader_id.term >= asked.vote.leader_id.term
        && answer.last_log_id < asked.last_log_id
}

/// Has a member of a group wait after each election without a leader, its
/// own or another's: the votes asked for last still count as they come
/// while it waits. Ends with the group.
///
/// From the first wait on until a leader stays the member calls its
/// elections from here, one at the end of each wait, and the library calls
/// none: its own time runs from before a vote is written, and where that
/// takes longer the next election began the moment the last one's vote, or
/// the one given to another, was on disk. One the others would not vote in is
/// not held (see the module), and is asked about again soon: that costs a
/// message.
///
/// A wait that is long for a slow disk ends as if the disk had been fast once
/// it is: it is timed meanwhile. (The wait went by the last vote alone. One
/// that took 2.5 s, on a disk that was well again at once, kept a member from
/// calling an election for 20 to 40 s, and the group without a leader where
/// that happened to two of three.)
///
/// A member that is told it is ahead waits no longer than the library would.
/// (One with less of the log asks for a term it cannot win, by which it
/// refuses the other's vote for the same term; the other then has to ask
/// twice before it asks again, and with waits alike the two went from term
/// to term without a leader.)
pub(super) async fn space_elections(
    cluster: Weak<Cluster>,
    raft: Raft,
    log: LogStore,
    campaign: Arc<Campaign>,
    timeout: Duration,
    (db, group): (String, Group),
) {
    use tokio::time::Instant;
    let mut metrics = raft.metrics();
    let mut term = metrics.borrow_watched().current_term;
    let mut failed = 0;
    // (Since when there is a leader.)
    let mut led_since: Option<Instant> = None;
    // (When the next election is called here; none: by the library.)
    let mut next: Option<Instant> = None;
    // (What that goes by, and the disk being timed for it.)
    let mut wait: Option<Wait> = None;
    let mut timed: Option<tokio::task::JoinHandle<Duration>> = None;
    // (Told it is ahead since it called one: its term may be seen here after
    // the answers to it.)
    let mut ahead = false;
    let soon = || Instant::now() + timeout.mul_f64(anywhere());
    let mut look = Instant::now() + timeout * IN_VAIN;
    loop {
        // (Timed for as long as the wait is longer for the disk.)
        let saved = log.vote_saved_in();
        let by_disk = wait.as_ref().is_some_and(|w| w.until(timeout, saved) > w.until(timeout, Duration::ZERO));
        if by_disk && timed.is_none() {
            timed = Some(tokio::spawn(time_the_disk(cluster.clone(), log.clone(), db.clone(), saved)));
        }
        let changing = async {
            match next {
                Some(at) => tokio::time::timeout_at(at, metrics.changed()).await.ok(),
                None => Some(metrics.changed().await),
            }
        };
        let timing = async {
            match timed.as_mut() {
                Some(disk) => disk.await,
                None => std::future::pending().await,
            }
        };
        let changed = tokio::select! {
            changed = changing => changed,
            () = campaign.ahead.notified() => {
                ahead = true;
                if led_since.is_none() {
                    next = next.map(|at| at.min(soon()));
                }
                continue;
            }
            took = timing => {
                timed = None;
                if let (Ok(took), Some(wait)) = (took, &wait) {
                    next = next.map(|at| at.min(wait.until(timeout, took)));
                }
                continue;
            }
            () = tokio::time::sleep_until(look) => {
                look = Instant::now() + timeout * IN_VAIN;
                if let Some(cluster) = cluster.upgrade().filter(|c| c.calls_in_vain(&raft)) {
                    cluster.retire_later(&db, group);
                }
                continue;
            }
        };
        match changed {
            Some(Err(_)) => return,
            Some(Ok(())) => {
                let (now, led) = {
                    let m = metrics.borrow_watched();
                    (m.current_term, known_leader(&m, timeout).is_some())
                };
                if led {
                    if led_since.is_none() {
                        led_since = Some(Instant::now());
                        // (The library's turn again once the leader stayed:
                        // another's election may still be under way.)
                        wait = next.map(|_| Wait { since: Instant::now(), failed: None, at: 0.0 });
                        next = wait.as_ref().map(|w| w.until(timeout, log.vote_saved_in()));
                    }
                } else if now > term {
                    let saved = log.vote_saved_in();
                    // (A leader that is lost again at once, while the others
                    // still write its votes down, is no end of it.)
                    if led_since.take().is_some_and(|at| at.elapsed() >= longest(timeout, saved)) {
                        failed = 0;
                    }
                    failed += 1;
                    let after = Wait { since: Instant::now(), failed: Some(failed), at: anywhere() };
                    let until = after.until(timeout, saved);
                    // (Not one that is to call no election.)
                    if next.is_some() || (until > after.since && !campaign.calls_none()) {
                        raft.runtime_config().elect(false);
                        let told = std::mem::take(&mut ahead);
                        next = Some(if told { soon() } else { until });
                        wait = (!told).then_some(after);
                    }
                }
                term = now;
            }
            // (By none until it is let go: that has the library call them.)
            None if campaign.calls_none() => (next, wait) = (None, None),
            None if led_since.is_some() => {
                campaign.let_library_call(&raft);
                (next, wait) = (None, None);
            }
            None => {
                ahead = false;
                if raft.trigger().elect(true).await.is_err() {
                    return;
                }
                // (Again, should the others not vote for it. One they do vote
                // in raises the term, and is waited for as it does.)
                (next, wait) = (Some(Instant::now() + timeout.mul_f64(1.0 + anywhere())), None);
            }
        }
    }
}

/// The votes asked of each node for each group: one at a time.
#[derive(Default)]
pub(super) struct VoteTurns(Mutex<HashMap<(String, Group, NodeId), Arc<VoteTurn>>>);

#[derive(Default)]
struct VoteTurn {
    newest: std::sync::atomic::AtomicU64,
    asking: tokio::sync::Mutex<()>,
}

impl VoteTurns {
    /// Runs `ask` once the vote asked of the node before has been answered
    /// or given up. `None`: a later election asks by then, and this one is
    /// over.
    pub(super) fn one<T, F: std::future::Future<Output = T>>(
        &self,
        of: (String, Group, NodeId),
        ask: F,
    ) -> impl std::future::Future<Output = Option<T>> + use<T, F> {
        let turn = self.0.lock().entry(of).or_default().clone();
        let mine = turn.newest.fetch_add(1, Ordering::AcqRel) + 1;
        async move {
            let _asking = turn.asking.lock().await;
            if turn.newest.load(Ordering::Acquire) != mine {
                return None;
            }
            Some(ask.await)
        }
    }
}
