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
                tracing::warn!(
                    group = %group_name(db.name(), group),
                    last,
                    upto,
                    "the entries of a consensus group up to a position that is waited for are gone with a lost node: empty ones take their places"
                );
                for _ in last..upto.min(last + AT_ONCE) {
                    let (raft, empty) = (raft.clone(), crate::raft::write_cmd(now_us(), Vec::new()));
                    self.handle.spawn(async move { raft.client_write(empty).await.map(drop) });
                }
            }
        }
    }
}
