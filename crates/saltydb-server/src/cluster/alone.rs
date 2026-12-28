//! A group goes on with the copy of one node alone, once the other node of the
//! two it had is lost for good (see `lost`).
//!
//! The consensus library changes a group's members through its leader only,
//! and a leader needs the majority that is gone. But a node takes what a
//! leader sends it, and writes it down before it answers. So this node sends
//! its own member what a leader would: one entry, "the members are this node".
//! No file is written but by the library, and what is on disk is what a history
//! of the group could have left.
//!
//! The leader it is sent by has a number no node has, `NOBODY` and this node's:
//! not this node's own, whose member would take itself for the leader at once;
//! not the lost one's, which may have asked for votes in that very term; and
//! another one on each node, so that no two such entries, each on a side of a
//! cluster that came apart, ever pass for one.

use super::copies::{may_go_on, Now, Stuck, Why};
use super::lost::LossStep;
use super::*;

/// Above every number a node can have.
const NOBODY: NodeId = 1 << 32;
/// How long a member that is the only one left is waited for to lead.
const LEAD_WAIT: Duration = Duration::from_secs(15);
/// How long this node waits to hear from its catalog that the node is lost,
/// and for a member it has yet to start.
const PLACE_WAIT: Duration = Duration::from_secs(10);

/// What became of a group that went on alone (see `Msg::GoOn`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct WentOn {
    /// Its last entry, and how many before it were not known to be committed.
    pub(super) entry: u64,
    pub(super) not_known: u64,
}

/// The cluster's nodes once a catalog that has `now` has applied these records:
/// it refuses one that another change came before.
pub(super) fn once_applied(
    now: Option<ClusterMembership>,
    logged: Vec<ClusterMembership>,
) -> Option<ClusterMembership> {
    logged.into_iter().fold(now, |now, next| match next.may_follow(now.as_ref()) {
        Ok(()) => Some(next),
        Err(_) => now,
    })
}

/// How a group is to go on alone.
struct Asked<'a> {
    lost: &'a LostNode,
    /// Also where the copy may lack the last changes it acknowledged.
    may_lack: bool,
    /// The shards for which that is so (of a catalog).
    doubted: &'a [u32],
    by: &'a str,
}

impl Cluster {
    /// See `go_on`.
    pub(super) fn go_on_alone(
        &self,
        db: &str,
        group: Group,
        lost: &LostNode,
        (may_lack, doubted): (bool, &[u32]),
        by: &str,
    ) -> Result<WentOn> {
        self.go_on(db, group, &Asked { lost, may_lack, doubted, by })
    }

    /// Has a group go on with this node's copy alone. `may_lack`: also where
    /// that may lack the last changes it acknowledged. Asked for again, it
    /// passes over what was done; so it does where the group does not count the
    /// lost node any more. (The same request, sent through two nodes at once,
    /// has it told so late: the group had a new second copy by then, and was
    /// made to drop it.)
    ///
    /// Before the entry is written the member follows the leader that sends
    /// it: nobody can append to its log between the look at its end and the
    /// entry after it. (Sent with an end that is not the log's, the library
    /// would cut the log to it.)
    ///
    /// A catalog that goes on and waits, at the move of a cube, for the cells of
    /// it in this node's copy of a shard has that shard go on too: the lost node
    /// had them committed, and the copy was not told.
    fn go_on(&self, db: &str, group: Group, asked: &Asked<'_>) -> Result<WentOn> {
        let Asked { lost, may_lack, by, .. } = *asked;
        let name = group_name(db, group);
        let database = self.database(db)?;
        if group.is_some() {
            self.told_that_it_is_lost(&database, lost)?;
        }
        let raft = self.placed_here(&database, group)?;
        let one = self.changing.lock().entry((db.to_string(), group)).or_default().clone();
        let _changing = one.lock();
        let not = |why: &str| {
            Err(io_err(format!("{name} does not go on with the copy on node {}: {why}", self.config.node_id)))
        };
        let alone = [BTreeSet::from([self.me()])];
        let mut not_known = 0;
        let mut tries = 0;
        // The vote of the leader the member follows here.
        let mut follows: Option<Vote> = None;
        loop {
            let now = self.now_of(&raft)?;
            if now.voters == alone {
                break;
            }
            if now.voters.iter().all(|set| !set.contains(&lost.id)) {
                return Ok(WentOn { entry: now.last.map_or(0, |l| l.index), not_known: 0 });
            }
            if let Err(why) = self.may_go_on_here(&database, group, &now) {
                return not(&why);
            }
            if self.doubt_of(db, group).is_some() && !may_lack {
                return not("it may lack the last changes that were acknowledged");
            }
            let Some(leader) = follows.filter(|leader| now.vote == *leader) else {
                tries += 1;
                if tries > 10 {
                    return not("its member here goes on hearing of later terms");
                }
                // The member follows; all of the above is looked at once more.
                let leader = Vote::new_committed(now.vote.leader_id.term + 1, NOBODY + self.me());
                follows = self.sent_as_a_leader(&raft, leader, None, None)?.then_some(leader);
                continue;
            };
            // The number is barred before the group goes on: with that this
            // node, without which the lost one can do nothing, is through with
            // it. (A shard's was barred by the catalog.)
            if group.is_none() && !self.is_lost(lost.id) {
                self.before(LossStep::Bar)?;
                let at = self.addresses_of(lost.id, &lost.name, Some(&lost.address));
                if let Some(found) = self.look_for(lost.id, &lost.name, &at, Duration::ZERO) {
                    return not(&format!("node {} is there ({found:?})", lost.name));
                }
                self.bar(lost)?;
            }
            if group.is_some() && self.doubt_of(db, group).is_some() {
                // (On disk: the node may stop before it has settled the shard.)
                let log = self.logs.lock().get(&(db.to_string(), group)).cloned();
                log.map_or(Ok(()), |log| log.note_unheld()).map_err(io_err)?;
            }
            self.before(LossStep::Write)?;
            let members = openraft::EntryPayload::Membership(crate::raft::members(&[self.me()]).into());
            let index = now.last.map_or(0, |l| l.index + 1);
            let entry = crate::raft::Entry {
                log_id: LogId {
                    leader_id: crate::raft::leader(leader.leader_id.term, leader.leader_id.node_id),
                    index,
                },
                payload: members,
            };
            if self.sent_as_a_leader(&raft, leader, now.last, Some(entry))? {
                not_known = now.last.map_or(0, |l| l.index).saturating_sub(now.committed.map_or(0, |l| l.index));
                tracing::warn!(
                    group = %name,
                    without = %format!("{} (number {})", lost.name, lost.id),
                    entry = index,
                    term = leader.leader_id.term,
                    not_known_committed = not_known,
                    may_lack_acknowledged = self.doubt_of(db, group).is_some(),
                    asked_by = by,
                    "a consensus group goes on with the copy here alone"
                );
                break;
            }
        }
        self.before(LossStep::Lead)?;
        self.leads_alone(&raft, &name, || self.go_on_with_what_it_waits_for(&database, group, asked))?;
        let entry = raft.metrics().borrow_watched().last_log_index.unwrap_or(0);
        Ok(WentOn { entry, not_known })
    }

    /// Why the group cannot go on with the copy here alone, if it cannot.
    fn may_go_on_here(&self, db: &Database, group: Group, now: &Now) -> std::result::Result<(), String> {
        may_go_on(self.me(), &now.voters).map_err(|why| match why {
            Why::MostGone(n) => format!("it had {n} copies"),
            _ => "its members were changed".to_string(),
        })?;
        let log = self.logs.lock().get(&(db.name().to_string(), group)).cloned();
        let log = log.ok_or("it does not run here")?;
        match self.stuck_with(db, group, Some((&log, now.last))) {
            None => Ok(()),
            Some(Stuck::NotWhole) => Err("the copy is not complete".into()),
            Some(Stuck::Stopped(e) | Stuck::Damaged(e)) => Err(e),
            Some(Stuck::Leaves) => Err("this node was being removed from the cluster".into()),
        }
    }

    /// Sends this node's member what a leader sends: whether it was taken
    /// (not where it knows of a later vote).
    fn sent_as_a_leader(
        &self,
        raft: &Raft,
        vote: Vote,
        prev_log_id: Option<LogId>,
        entry: Option<crate::raft::Entry>,
    ) -> Result<bool> {
        let req = AppendEntriesRequest { vote, prev_log_id, entries: entry.into_iter().collect(), leader_commit: None };
        let r = raft.clone();
        let sent = self.run(async move { tokio::time::timeout(WRITE_TIMEOUT, r.append_entries(req)).await })?;
        match sent.map_err(|_| io_err("its consensus does not answer"))?.map_err(io_err)? {
            Ok(_) => Ok(true),
            Err(AppendError::HigherVote(_)) => Ok(false),
            // (Never tried again: the library has cut the log. It cannot be,
            // as nobody appends to the log of a member that follows this.)
            Err(AppendError::Conflict { log_id, .. }) => Err(io_err(format!(
                "the member here had not entry {} at the end of its log any more: nothing more is done with this copy",
                log_id.index
            ))),
        }
    }

    /// See `go_on`.
    fn go_on_with_what_it_waits_for(&self, db: &Database, group: Group, asked: &Asked<'_>) -> Result<()> {
        if group.is_some() {
            return Ok(());
        }
        for (shard, _) in db.applying_waits_for() {
            let Some(s) = shard else { continue };
            let counts =
                |raft: Raft| Ok::<_, Error>(self.now_of(&raft)?.voters.iter().any(|v| v.contains(&asked.lost.id)));
            if self.raft(db.name(), shard).map_or(Ok(false), counts)? {
                self.go_on(db.name(), shard, &Asked { may_lack: asked.doubted.contains(&s), doubted: &[], ..*asked })?;
            }
        }
        Ok(())
    }

    /// Waits until this node's member, the only one its group has, leads it
    /// and has applied what was before it. `meanwhile`: done again and again
    /// once it leads.
    fn leads_alone(&self, raft: &Raft, name: &str, meanwhile: impl Fn() -> Result<()>) -> Result<()> {
        let deadline = Instant::now() + LEAD_WAIT;
        let mut called: Option<Instant> = None;
        loop {
            let leads = {
                let m = raft.metrics();
                let m = m.borrow_watched();
                m.state == openraft::ServerState::Leader
                    && m.last_applied.is_some_and(|at| at.leader_id.term == m.current_term)
            };
            if leads {
                return Ok(());
            }
            if Instant::now() >= deadline || self.stop.load(Ordering::Acquire) {
                return Err(io_err(format!(
                    "the member of {name} on node {} does not lead it yet",
                    self.config.node_id
                )));
            }
            if !self.is_leader(raft) && called.is_none_or(|at| at.elapsed() > Duration::from_secs(2)) {
                called = Some(Instant::now());
                let r = raft.clone();
                self.run(async move { r.trigger().elect(false).await })?.map_err(io_err)?;
            }
            if self.is_leader(raft) {
                meanwhile()?;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Waits until this node's own catalog says that a node is lost. (A shard
    /// goes on alone by the catalog's word only: a majority of the nodes has
    /// it, or the one node that is left.)
    ///
    /// Its word is what is committed in its log, applied or not: it may be
    /// waiting, at the move of a cube, for the very shard that is to go on. And
    /// where this node is the only one the catalog has, it is what bars the
    /// number in this node's folder.
    fn told_that_it_is_lost(&self, db: &Database, lost: &LostNode) -> Result<()> {
        let deadline = Instant::now() + PLACE_WAIT;
        while !self.says_it_is_lost(db, lost)? {
            if Instant::now() >= deadline || self.stop.load(Ordering::Acquire) {
                return Err(io_err(format!(
                    "the catalog on node {} does not say yet that node {} is lost",
                    self.config.node_id, lost.name
                )));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    fn says_it_is_lost(&self, db: &Database, lost: &LostNode) -> Result<bool> {
        let has = |m: &ClusterMembership| m.lost.iter().any(|l| l.id == lost.id);
        if db.model().cluster.as_ref().is_some_and(has) {
            return Ok(true);
        }
        let log = self.logs.lock().get(&(db.name().to_string(), None)).cloned();
        let (Some(raft), Some(log)) = (self.raft(db.name(), None), log) else { return Ok(false) };
        let now = self.now_of(&raft)?;
        if now.voters == [BTreeSet::from([self.me()])] && self.is_lost(lost.id) {
            return Ok(true);
        }
        let committed = now.committed.map_or(0, |l| l.index);
        let logged = log.nodes_between(db.last_lsn(), committed).map_err(io_err)?;
        Ok(once_applied(db.model().cluster.clone(), logged).as_ref().is_some_and(has))
    }

    /// This node's member of a group. (One that was not running is started by
    /// the record that places the shard here.)
    fn placed_here(&self, db: &Arc<Database>, group: Group) -> Result<Raft> {
        let deadline = Instant::now() + PLACE_WAIT;
        loop {
            if let Some(raft) = self.raft(db.name(), group) {
                return Ok(raft);
            }
            let this = self.this.upgrade().ok_or_else(|| io_err("the node stops"))?;
            match start_group(&this, db, group, None) {
                Err(e) if Instant::now() >= deadline || self.stop.load(Ordering::Acquire) => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
                Ok(()) => {}
            }
        }
    }

    /// Where a lost node may be reached: the address the cluster has for it
    /// (`recorded`), and the one in this node's own list.
    pub(super) fn addresses_of(&self, number: NodeId, name: &str, recorded: Option<&str>) -> Vec<String> {
        let listed = self.config.node(name).map(|n| n.address.clone());
        // (Not where another node is by now.)
        let taken = |a: &String| self.membership.read().nodes.iter().any(|n| n.address == *a && n.id != number);
        let all: BTreeSet<String> = [recorded.map(String::from), listed].into_iter().flatten().collect();
        all.into_iter().filter(|a| !a.is_empty() && !taken(a)).collect()
    }
}
