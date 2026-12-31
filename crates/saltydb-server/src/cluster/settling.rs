//! What a node does as it comes to lead a shard, before it takes a write or
//! grants a cube there: it takes up the cube ownerships the leaders before it
//! granted, and has its catalog come as far as the cluster's.
//!
//! A cube moves to another shard by one entry of the catalog, and the mover
//! keeps the cube at the leader of its old shard until that leader has the
//! entry. A leader elected meanwhile knows neither: it would take a write of
//! the cube there, acknowledge it, and lose it to the move. So it has to have
//! every entry of the catalog that was committed before it led. Which those
//! are no single node can tell: the one that committed the last of them may
//! be gone, with the others not told yet. But each is in the logs of a
//! majority of the catalog's voters, so the furthest log of any majority has
//! them all. The new leader asks for the end of the others' logs, not for what
//! they have applied, and waits until it has applied that far itself. Of the
//! shard's own log it waits until it has applied an entry of its own term.
//!
//! Fewer than a majority that answer show nothing: the shard is not settled,
//! and the nodes are asked again.

use super::*;

/// What another node told a new leader: the cubes owned as it knows, and the
/// last entry of its log of the catalog.
struct Told {
    node: NodeId,
    owners: saltydb_core::ShardOwners,
    catalog: Option<LogId>,
}

impl Cluster {
    /// Takes up the cube ownerships of every shard this node has come to
    /// lead (see `settle_owners`): at once, not with the first write.
    pub(super) fn settle_led(&self) {
        let led: Vec<(String, u32)> = self
            .groups
            .read()
            .iter()
            .filter_map(|((db, g), (raft, _))| g.filter(|_| self.is_leader(raft)).map(|s| (db.clone(), s)))
            .collect();
        self.fill_the_gaps();
        for (db, shard) in led {
            // (Asked again in the next round where the catalog is behind.)
            let _ = self.settle_shard(&db, shard, Duration::from_millis(100));
            self.release_cut_off(&db, shard);
        }
    }

    /// See `Remote::settle_owners`: the nodes asked once, and the catalog
    /// waited for `most` at most. An error where the shard is not settled:
    /// nothing is done yet, and it can be asked again. Answered with the lead
    /// it is settled for, and with none where this node does not lead the
    /// shard: what is written goes by that lead (see `propose`), as in a later
    /// term of this node's nothing is settled again.
    pub(super) fn settle_shard(&self, database: &str, shard: u32, most: Duration) -> Result<Option<Lead>> {
        let Some(raft) = self.raft(database, Some(shard)) else { return Ok(None) };
        let term = {
            let m = raft.metrics();
            let m = m.borrow_watched();
            if m.current_leader != Some(self.me()) {
                return Ok(None);
            }
            m.current_term
        };
        let lead = Some(crate::raft::leader(term, self.me()));
        let key = (database.to_string(), shard);
        if self.settled.lock().get(&key) == Some(&term) {
            return Ok(lead);
        }
        let one = self.settling.lock().entry(key.clone()).or_default().clone();
        let _settling = one.lock();
        if self.settled.lock().get(&key) == Some(&term) {
            return Ok(lead);
        }
        let db = self.database(database)?;
        let mut caught_up = Ok(());
        // (Nobody owns a cube of a copy that may lack changes: what the owner
        // read, or a move copied, may be what the copy lacks, and where the
        // cube was written last is told by positions of a log that went another
        // way from there. Its writes and the end of a move are refused, and it
        // is done again.)
        let log = self.logs.lock().get(&(database.to_string(), Some(shard))).cloned();
        let unheld = log.as_ref().is_some_and(LogStore::is_unheld);
        if unheld {
            db.release_owners_of_shard(shard);
            caught_up = self.has_the_catalog(database, &self.ask_owners(database, shard), most);
        } else {
            self.take_up_owners(&db, shard, || {
                let told = self.ask_owners(database, shard);
                caught_up = self.has_the_catalog(database, &told, most);
                told.into_iter().map(|t| t.owners).collect()
            });
        }
        caught_up?;
        let named = db.moves_end(shard).max(db.applied_lsn(Some(shard)));
        self.log_is_past(database, Some(shard), named, most)?;
        self.has_what_was_before(&raft, database, shard, term, most)?;
        if let Some(log) = log.filter(|_| unheld) {
            log.forget_unheld();
        }
        self.settled.lock().insert(key, term);
        Ok(lead)
    }

    /// Waits, for `most` at most, until this node has applied what was
    /// committed in a shard's log before it came to lead it in `term`: it has
    /// once it applied an entry of its own term, the first of which it logs as
    /// it is elected. A cube is granted, and an owner's write is held against
    /// what others wrote (see `Database::prepare_shard`), at the place this node
    /// has come to. (Granted before, the owner was told a place before a write
    /// the last leader had acknowledged, and wrote over it.)
    fn has_what_was_before(&self, raft: &Raft, db: &str, shard: u32, term: u64, most: Duration) -> Result<()> {
        let name = group_name(db, Some(shard));
        let _waiting =
            saltydb_core::cancel::waiting_for(|| format!("{name}: what was written before this node led it"));
        let deadline = Instant::now() + most;
        while raft.metrics().borrow_watched().last_applied.is_none_or(|at| at.leader_id.term < term) {
            if Instant::now() >= deadline || self.stop.load(Ordering::Acquire) {
                return Err(unsent(io_err(format!(
                    "{name}: this node leads it since a moment ago, and has yet to apply what was written before"
                ))));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }

    /// Takes up the cube ownerships of a shard this node has come to lead:
    /// what its own transactions own at the shard's leader, as it is before
    /// the other nodes are asked (one that ends meanwhile gives its cube up
    /// here once this is done: see `unlock_local`), and what the others
    /// tell (`asked`).
    pub(super) fn take_up_owners(
        &self,
        db: &Database,
        shard: u32,
        asked: impl FnOnce() -> Vec<saltydb_core::ShardOwners>,
    ) {
        let mut owners = saltydb_core::ShardOwners { owned: db.owned_at_leader(shard), ended: Vec::new() };
        for told in asked() {
            owners.owned.extend(told.owned);
            owners.ended.extend(told.ended);
        }
        db.adopt_owners(shard, &owners);
    }

    /// What the other nodes tell a new leader of a shard. (One that could
    /// not be reached a moment ago is not asked.) Those the catalog's group
    /// counts are asked too, where the catalog has removed them already: a
    /// majority of these is what tells how far the catalog is. (Of three nodes
    /// one of which was being removed, with another one down, the third heard
    /// of no majority, and the shards it came to lead took no write until
    /// the removal was finished, for which the node that was down is needed.)
    fn ask_owners(&self, database: &str, shard: u32) -> Vec<Told> {
        let counted = self.raft(database, None).map(|raft| raft.metrics().borrow_watched().membership_config.clone());
        let counted = counted.iter().flat_map(|m| m.membership().voter_ids());
        let nodes: BTreeSet<NodeId> = self.members(None).into_iter().chain(counted).collect();
        let others: Vec<NodeId> = nodes.into_iter().filter(|n| *n != self.me()).collect();
        let msg = Msg::ShardOwners { db: database.into(), shard };
        let ask = |node: NodeId| {
            if self.is_down(node) {
                return None;
            }
            match self.call(node, &msg, true, Wait::For(CATALOG_ASK)) {
                Ok(Msg::Owners { owners, catalog }) => Some(Told { node, owners, catalog }),
                _ => None,
            }
        };
        saltydb_core::par::together(others, ask).into_iter().filter_map(|told| told.ok().flatten()).collect()
    }

    /// The last entry of this node's log of the catalog, committed or not.
    /// An error where the node has no part in the catalog (yet): it then
    /// tells nothing of what was committed.
    pub(super) fn catalog_logged(&self, database: &str) -> Result<Option<LogId>> {
        let log = self.logs.lock().get(&(database.to_string(), None)).cloned();
        let log = log.ok_or_else(|| unsent(io_err(format!("{} is not started here", group_name(database, None)))))?;
        Ok(log.last())
    }

    /// Waits, for `most` at most, until this node has applied every entry of
    /// the catalog that was committed before the others were asked: the
    /// furthest log of a majority has them all. An entry that is the last of
    /// a log and was never committed may be gone by then, with one of a later
    /// term applied in its place: that one is further.
    fn has_the_catalog(&self, database: &str, told: &[Told], most: Duration) -> Result<()> {
        let not_yet = |why: String| Err(unsent(io_err(format!("{}: {why}", group_name(database, None)))));
        let Some(raft) = self.raft(database, None) else { return not_yet("not started here".into()) };
        let members = || raft.metrics().borrow_watched().membership_config.clone();
        let before = members();
        let answered = |n: &NodeId| *n == self.me() || told.iter().any(|t| t.node == *n);
        // (Of the members before a change of them, and of those after it.)
        let majority = |voters: &std::collections::BTreeSet<NodeId>| {
            voters.iter().filter(|n| answered(n)).count() * 2 > voters.len()
        };
        if !before.membership().get_joint_config().iter().all(majority) {
            return not_yet("fewer than a majority of its nodes told how far it is".into());
        }
        let furthest = told.iter().map(|t| t.catalog).max().flatten().max(self.catalog_logged(database)?);
        let _waiting = saltydb_core::cancel::waiting_for(|| "this node's catalog to have what was committed".into());
        let deadline = Instant::now() + most;
        while raft.metrics().borrow_watched().last_applied < furthest {
            if Instant::now() >= deadline {
                return not_yet(format!("this node did not reach entry {} in time", furthest.map_or(0, |l| l.index)));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        // (Its members changed in what this node lacked: a majority of the
        // ones before says nothing of what those after them committed.)
        match members().log_id() == before.log_id() {
            true => Ok(()),
            false => not_yet("its nodes changed meanwhile".into()),
        }
    }
}
