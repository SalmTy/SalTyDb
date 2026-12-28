//! Positions of a log that nothing is at any more.
//!
//! The groups of a database name positions of each other's logs: the switch of
//! a cube to another shard says up to where that shard's log has the cube's
//! cells, and a shard's entry which entry of the catalog it was made on. A node
//! applies neither before it has applied the other log that far. All of that was
//! committed, so the other group's leader has it, unless the group went on with
//! a copy that lacked its last entries (see `lost`): then the one waits for what
//! never comes, and the other, which waits for the first with every write, never
//! gets that far by itself.
//!
//! So the group's leader fills its log up with empty entries as far as is waited
//! for. Every node applies them alike, and no later entry is taken for one of
//! before the switch.
//!
//! Nothing waits where this node has the switch already, and had lost the end of
//! the shard's log only: the logs are files of their own, and each keeps what
//! the disk had of it. So a leader looks before it takes the first write that no
//! move names a position its log has yet to come to, nor this node's database
//! one it has applied. (Those writes were acknowledged and left out, until the
//! log was past that position.)

use super::*;

/// How many entries are asked for at once.
const AT_ONCE: u64 = 1000;

impl Cluster {
    /// Fills the logs this node leads up to where this node waits for them.
    pub(super) fn fill_the_gaps(&self) {
        for db in self.serving().iter().flat_map(|r| r.databases()) {
            for (group, upto) in db.applying_waits_for() {
                let Some((raft, _)) = self.group(db.name(), group) else { continue };
                let log = self.logs.lock().get(&(db.name().to_string(), group)).cloned();
                let last = log.and_then(|log| log.last()).map_or(0, |l| l.index);
                let leads = {
                    let m = raft.metrics();
                    let m = m.borrow_watched();
                    m.state == openraft::ServerState::Leader
                        && acknowledged_for(&m, self.me()).is_some_and(|age| age <= CONTACT_FRESH)
                };
                if !leads || last >= upto {
                    continue;
                }
                drop(self.fill_some(&raft, &group_name(db.name(), group), (last, upto)));
            }
        }
    }

    /// Asks for empty entries after `last`, up to `upto` or as many as are asked
    /// for at once.
    fn fill_some(&self, raft: &Raft, name: &str, (last, upto): (u64, u64)) -> Vec<tokio::task::JoinHandle<()>> {
        tracing::warn!(
            group = %name,
            last,
            upto,
            "the entries of a consensus group up to a position that is named elsewhere are gone: empty ones take their places"
        );
        let one = |_| {
            let (raft, empty) = (raft.clone(), crate::raft::write_cmd(now_us(), Vec::new()));
            self.handle.spawn(async move { drop(raft.client_write(empty).await) })
        };
        (last..upto.min(last + AT_ONCE)).map(one).collect()
    }

    /// Has the log of a group this node leads come as far as `upto`, by empty
    /// entries where it ends before that, for `most` at most.
    pub(super) fn log_is_past(&self, db: &str, group: Group, upto: u64, most: Duration) -> Result<()> {
        let log = self.logs.lock().get(&(db.to_string(), group)).cloned();
        let (Some(raft), Some(log)) = (self.raft(db, group), log) else { return Ok(()) };
        let last = || log.last().map_or(0, |l| l.index);
        if last() >= upto {
            return Ok(());
        }
        let (name, deadline) = (group_name(db, group), tokio::time::Instant::now() + most);
        while last() < upto && self.is_leader(&raft) && tokio::time::Instant::now() < deadline {
            let asked = self.fill_some(&raft, &name, (last(), upto));
            let answered = self.run(async move {
                for one in asked {
                    if tokio::time::timeout_at(deadline, one).await.is_err() {
                        return false;
                    }
                }
                true
            })?;
            if !answered {
                break;
            }
        }
        match last() >= upto {
            true => Ok(()),
            false => {
                Err(unsent(io_err(format!("{name}: its log is yet to come to entry {upto}, which is named elsewhere"))))
            }
        }
    }
}
