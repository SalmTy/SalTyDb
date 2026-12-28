//! What a node's own copy of a group holds, looked at without changing it:
//! what tells whether the group can go on with that copy alone (see
//! `cluster::lost`).

use super::*;
use saltydb_core::ClusterMembership;

/// Notes in a group's folder that the end of its log was damaged and cut away
/// as it was opened. Nearly always that is an entry never acknowledged, but a
/// failing disk looks the same. The note goes once the copy is known to have
/// all it ever acknowledged.
const CUT_FILE: &str = "cut";
/// Notes that entries of a group's log were acknowledged before they were on
/// disk (`SyncMode: Never`). It is there before the first of them, and stays
/// whatever the mode is later: what a power cut took is gone then too.
const UNSYNCED_FILE: &str = "unsynced";
/// Notes that a shard goes on alone with this copy, which may lack changes, and
/// that nobody who owned a cube of it before does any more. It goes once the
/// node leads the shard and has let go of them.
const UNHELD_FILE: &str = "unheld";
/// How many entries are looked at for the last change (the others at a log's
/// end are of elections and members).
const LOOKED_AT: u64 = 200;

pub(super) fn note_cut(dir: &Path) -> std::io::Result<()> {
    write_atomic(dir, CUT_FILE, b"the end of the log was damaged and cut away\n")
}

/// Notes how the log is written from now on: whether an earlier start wrote it
/// unsynced, and it is not known to be whole since.
pub(super) fn note_sync(dir: &Path, sync: bool, log: &File) -> std::io::Result<bool> {
    let was = dir.join(UNSYNCED_FILE).exists();
    match (was, sync) {
        (false, false) => write_atomic(dir, UNSYNCED_FILE, b"entries were acknowledged before they were on disk\n")?,
        // (What the system has yet to write of them, before the note may go.)
        (true, true) => log.sync_all()?,
        _ => {}
    }
    Ok(was)
}

fn removed(dir: &Path, name: &str) {
    if let Err(e) = std::fs::remove_file(dir.join(name)) {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(dir = %dir.display(), file = name, error = %e, "a note on the copy of a consensus group is not removed");
        }
    }
}

/// A copy as its files have it, of a group that does not run here.
pub struct Kept {
    pub last: Option<LogId>,
    pub members: openraft::Membership<NodeId, BasicNode>,
    pub changed_us: Option<u64>,
    pub cut: bool,
    /// Written under `SyncMode: Never`.
    pub unsynced: bool,
}

/// When the change an entry holds was made.
fn made_us(e: &Entry) -> Option<u64> {
    match &e.payload {
        EntryPayload::Normal(cmd) => Some(cmd.timestamp_us()),
        _ => None,
    }
}

/// Reads the copy in a group's folder (`None`: nothing of a group is there).
/// The files are left as they are: a damaged end counts as cut away.
pub fn read_copy(dir: &Path) -> std::io::Result<Option<Kept>> {
    if !format_of(dir)? {
        return Ok(None);
    }
    let path = dir.join(LOG_FILE);
    let stored: StoredMembership = read_kept(&dir.join(MEMBERSHIP_FILE))?.unwrap_or_default();
    let purged: Option<LogId> = read_kept(&dir.join(PURGED_FILE))?;
    let mut kept = Kept {
        last: purged,
        members: stored.membership().clone(),
        changed_us: None,
        cut: dir.join(CUT_FILE).exists(),
        unsynced: dir.join(UNSYNCED_FILE).exists(),
    };
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Some(kept)),
        Err(e) => return Err(e),
    };
    let len = file.metadata()?.len();
    let (mut reader, mut buf, mut pos) = (BufReader::new(file), Vec::new(), 0u64);
    while read_frame(&mut reader, &mut buf, |n| Ok(pos + 8 + n <= len))? == Frame::Whole {
        let e = entry_of(&buf).map_err(|e| unreadable(&path, pos, &e))?;
        pos += 8 + buf.len() as u64;
        kept.changed_us = made_us(&e).or(kept.changed_us);
        if let EntryPayload::Membership(m) = &e.payload {
            if Some(e.log_id) > *stored.log_id() {
                kept.members = m.clone();
            }
        }
        kept.last = kept.last.max(Some(e.log_id));
    }
    kept.cut |= pos < len;
    Ok(Some(kept))
}

impl LogStore {
    /// Whether the end of the log was cut away, and what it had acknowledged
    /// is not known to be there since.
    pub fn was_cut(&self) -> bool {
        self.dir.join(CUT_FILE).exists()
    }

    /// Whether an earlier start wrote it under `SyncMode: Never`, as it was
    /// opened: what it had acknowledged may be gone with the machine's power.
    pub fn was_unsynced(&self) -> bool {
        self.unsynced_before
    }

    /// The copy is known to have all it ever acknowledged. (Where it is
    /// written unsynced still, the next start is in doubt again.)
    pub fn forget_doubt(&self) {
        removed(&self.dir, CUT_FILE);
        if self.inner.lock().sync {
            removed(&self.dir, UNSYNCED_FILE);
        }
    }

    /// See `UNHELD_FILE`.
    pub fn note_unheld(&self) -> std::io::Result<()> {
        write_atomic(&self.dir, UNHELD_FILE, b"the shard goes on alone with a copy that may lack changes\n")
    }

    pub fn is_unheld(&self) -> bool {
        self.dir.join(UNHELD_FILE).exists()
    }

    pub fn forget_unheld(&self) {
        removed(&self.dir, UNHELD_FILE);
    }

    /// Whether a snapshot is being installed, or what follows one is held.
    pub fn installs(&self) -> bool {
        let purging = self.purging.lock();
        purging.installing || purging.deferred.is_some() || !purging.held.is_empty()
    }

    /// When the last change in the log was made, looked for near its end.
    pub fn changed_us(&self) -> std::io::Result<Option<u64>> {
        let Some(last) = self.last() else { return Ok(None) };
        for index in (last.index.saturating_sub(LOOKED_AT)..=last.index).rev() {
            if let Some(at) = self.read_range(index, index + 1)?.first().and_then(made_us) {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }

    /// The last record of the cluster's nodes after entry `after` of a
    /// catalog's log, committed or not.
    pub fn nodes_after(&self, after: u64) -> std::io::Result<Option<ClusterMembership>> {
        Ok(self.nodes_between(after, u64::MAX)?.pop())
    }

    /// The records of the cluster's nodes after entry `after` of a catalog's
    /// log and up to `upto`, in their order. (Any of them may be one the
    /// catalog refuses as it applies it.)
    pub fn nodes_between(&self, after: u64, upto: u64) -> std::io::Result<Vec<ClusterMembership>> {
        let last = self.last().map_or(0, |l| l.index).min(upto);
        let mut found = Vec::new();
        for index in after + 1..=last {
            for e in self.read_range(index, index + 1)? {
                let EntryPayload::Normal(Cmd::Write(change)) = e.payload else { continue };
                for op in change.ops {
                    if let Op::SetClusterMembership { membership } = op {
                        found.push(membership);
                    }
                }
            }
        }
        Ok(found)
    }
}
