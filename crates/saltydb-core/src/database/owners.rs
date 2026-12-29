//! Cube ownership across the nodes of a cluster: what a node tells a new
//! leader of a shard of the cubes owned there, and what that leader takes
//! up of it (see [`super::Remote::settle_owners`]).

use crate::name::names_equal;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::{Database, Model, Op, WritesAccepted, MOVED};
use crate::checkpoint::PreparedTx;
use crate::cube::Cube;
use crate::error::{Error, Result};
use crate::name::NameKey;
use std::sync::Arc;

/// How long a cube's new owner waits for decided two-phase writes to it
/// before it finishes them itself (see [`Database::own_settled`]): their
/// coordinator sends the decision at once, and is given the time to.
const FINISH_DECIDED_AFTER: Duration = Duration::from_millis(250);

thread_local! {
    /// Where in its shard's log each cube was written that this thread wrote
    /// through the cluster, while that is asked for (see `noting_writes`).
    pub(crate) static WRITTEN_AT: std::cell::RefCell<Option<HashMap<NameKey, u64>>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f`, and says where in their shards' logs it wrote which cubes
/// through the cluster (see `Transaction::commit_and_continue`).
pub(crate) fn noting_writes<R>(f: impl FnOnce() -> R) -> (R, HashMap<NameKey, u64>) {
    let _noting = crate::ScopedRef::set(&WRITTEN_AT, Some(HashMap::new()));
    let done = f();
    (done, WRITTEN_AT.take().unwrap_or_default())
}

/// Notes writes made through the cluster, where that is asked for.
pub(super) fn note_written(cubes: impl IntoIterator<Item = (NameKey, u64)>) {
    WRITTEN_AT.with_borrow_mut(|w| {
        if let Some(w) = w {
            w.extend(cubes);
        }
    });
}

/// The questions how far the catalog is, by number: one at a time.
#[derive(Debug, Default)]
pub(super) struct Asked {
    begun: u64,
    done: u64,
    /// The last that was answered.
    known: u64,
}

/// The question under way, over as this goes (also where it ends in a panic:
/// the others would wait for it for good).
struct Answer<'a> {
    of: &'a (parking_lot::Mutex<Asked>, parking_lot::Condvar),
    known: bool,
}

impl Drop for Answer<'_> {
    fn drop(&mut self) {
        let mut asked = self.of.0.lock();
        asked.done = asked.begun;
        if self.known {
            asked.known = asked.done;
        }
        self.of.1.notify_all();
    }
}

/// `d` in whole milliseconds, as a lease is told.
fn ms(d: Duration) -> u64 {
    d.as_millis().min(u128::from(u64::MAX)) as u64
}

/// What a node knows of the cube ownerships of a shard, as it tells a new
/// leader of the shard (see [`Database::owners_of_shard`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShardOwners {
    /// Cube, owning transaction, and the milliseconds left of its lease.
    pub owned: Vec<(String, u64, u64)>,
    /// The transactions of the node told that owned cubes at the leaders of
    /// their shards and ended within the last two leases.
    pub ended: Vec<u64>,
}

/// The transaction a shard write is made for (see [`super::Remote::execute_as`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Holder {
    /// The transaction's number (0: none).
    pub tx: u64,
    /// The cubes it owns (it read them for its writes): the leader of
    /// their shard takes its writes to them only while it owns them there
    /// still. (One that had lost a cube, its lease run out or the leader
    /// not told of it, had its write taken on top of what it read before
    /// another writer changed the cube.)
    pub owns: Vec<Owned>,
    /// How many nodes had been declared lost as it came to own the first of
    /// them, as its node knew: a shard that goes on without a lost node may
    /// lack what the transaction read, and the places of its log are others.
    pub losses: usize,
}

/// A cube a transaction owns.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Owned {
    pub cube: String,
    /// How far the log of the cube's shard was as the transaction came to
    /// own it, or wrote it last: nothing after has changed the cube, if the
    /// transaction has owned it all along (`u64::MAX`: it is no shard's).
    pub at: u64,
}

impl Holder {
    /// Since where in the log of its shard the transaction owns `cube`, if it
    /// does (and a write of it must find it owned by the transaction at the
    /// leader).
    pub(super) fn owns(&self, cube: &str) -> Option<u64> {
        self.owns.iter().find(|o| self.tx != 0 && names_equal(&o.cube, cube)).map(|o| o.at)
    }
}

/// How many nodes a model has recorded as declared lost.
pub(super) fn losses(model: &Model) -> usize {
    model.cluster.as_ref().map_or(0, |m| m.lost.len())
}

impl Database {
    /// Takes a write of data cube `cube` of `shard` on the shard's leader
    /// for `holder` (see [`Database::prepare_shard`]): the holder's own
    /// cube only while it owns it here still; another while no other
    /// transaction owns it, waited for until `deadline`, nor has writes of it
    /// prepared that this one must come after (see [`Self::comes_after`]).
    /// Counted in `accepted` as on its way; `model` is the model it was taken
    /// on. `txid`: the transaction in two phases that prepares the write.
    pub(super) fn admit_write(
        &self,
        (shard, txid): (u32, Option<&str>),
        cube: &str,
        holder: &Holder,
        deadline: Instant,
        model: &mut Arc<Model>,
        accepted: &mut WritesAccepted,
    ) -> Result<Arc<Cube>> {
        if let Some(at) = holder.owns(cube) {
            // The holder's own cube: taken only while it owns it here still
            // (nobody else wrote it since it was read).
            *model = self.model();
            let c = model.cube(cube)?.clone();
            if c.shard() != shard {
                return Err(Error::invalid(format!("cube '{cube}' {MOVED}")));
            }
            if !c.accept(holder.tx, true) {
                return Err(Error::invalid(format!(
                    "cube '{cube}' is no longer held for the work that writes it (its lease ran out, or the node \
                     that leads the cube's shard since was not told of it); nothing of the work is written: do it \
                     again"
                )));
            }
            accepted.0.push((c.clone(), true));
            self.unchanged_since((shard, txid), &c, at, holder.losses, deadline)?;
            return Ok(c);
        }
        // Owned: wait in slices, and look the cube up again after every
        // wait, the one that found it released too (a move replaces it, on
        // another shard, and lets go of the one it owned when it is done).
        // (A wait that ended with the cube released went on with the model
        // read before it: a write that had waited for a move was taken for
        // the shard the cube had left, dropped when it was applied, and
        // acknowledged.)
        let mut c = model.cube(cube)?.clone();
        let mut before = None;
        let mut finish_at = Instant::now() + FINISH_DECIDED_AFTER;
        loop {
            let slice = (Instant::now() + Duration::from_millis(200)).min(deadline);
            let released = match c.wait_released_for(holder.tx, slice) {
                Ok(()) => true,
                Err(Error::LockTimeout(_)) if Instant::now() < deadline => false,
                Err(e) => return Err(e),
            };
            *model = self.model();
            let now = model.cube(cube)?.clone();
            if now.shard() != shard {
                return Err(Error::invalid(format!("cube '{cube}' {MOVED}")));
            }
            // (Closed by a move whose hold may be gone: the move or its end
            // is waited for, as its owner is.)
            if super::twophase::closed(model, shard, cube, Some(now.created_ms())) {
                if Instant::now() >= deadline {
                    return Err(Error::LockTimeout(cube.to_string()));
                }
                std::thread::sleep(Duration::from_millis(10));
                c = now;
                continue;
            }
            // (Asked again once the write is taken: from there on no owner's
            // writes come to be prepared before it.)
            if released && Arc::ptr_eq(&now, &c) {
                let mut waits = self.comes_after(shard, txid, cube, &mut before);
                let _waiting = matches!(waits, Ok(true))
                    .then(|| crate::cancel::waiting_for(|| format!("the prepared writes to cube '{cube}'")));
                // (Taken with the cube still unowned: an owner may have come
                // between the wait and here.)
                if matches!(waits, Ok(false)) && c.accept(holder.tx, false) {
                    waits = self.comes_after(shard, txid, cube, &mut before);
                    if matches!(waits, Ok(false)) {
                        accepted.0.push((c.clone(), false));
                        return Ok(c);
                    }
                    c.write_done(false);
                }
                if !matches!(waits, Ok(false)) {
                    crate::cancel::check()?;
                    if Instant::now() >= deadline {
                        return Err(waits.err().unwrap_or_else(|| Error::LockTimeout(cube.to_string())));
                    }
                    if Instant::now() >= finish_at {
                        self.finish_decided(cube);
                        finish_at = Instant::now() + FINISH_DECIDED_AFTER;
                    }
                    self.while_prepared(|| {
                        before.is_none() || !matches!(self.comes_after(shard, txid, cube, &mut before), Ok(false))
                    });
                }
            }
            c = now;
        }
    }

    /// Whether a write of `cube` that no owner makes has to wait for writes of
    /// the cube prepared on this node, the leader of `shard`, by another
    /// transaction than `txid`:
    ///
    /// - those of the cube's owner, until they are in or given up. Its hold may
    ///   have run out since they were taken; they are of what it read.
    /// - those of a transaction that was committed as this write came
    ///   (`before`: which these are, looked for the first time). It may have
    ///   been answered: its coordinator does not wait for a shard whose leader
    ///   it does not reach.
    ///
    /// (Asked of nothing, the write was taken, acknowledged, and written over
    /// as the older ones were committed at last.) Not others: they are of a
    /// transaction that goes on beside this write, and two that each prepared a
    /// cube the other writes too would wait for each other.
    ///
    /// An error where the catalog does not say what is decided: nothing is
    /// known then, and it is to be asked again. (Taken for not decided, the
    /// write was taken while this node's catalog stood still, and written over
    /// once it went on.)
    fn comes_after(
        &self,
        shard: u32,
        txid: Option<&str>,
        cube: &str,
        before: &mut Option<Vec<String>>,
    ) -> Result<bool> {
        let of = |id: &str, p: &PreparedTx| {
            p.shard == shard && Some(id) != txid && p.writes.iter().any(|w| !w.closes && names_equal(&w.cube, cube))
        };
        let mut model = self.model();
        if model.prepared.is_empty() {
            before.get_or_insert_default();
            return Ok(false);
        }
        if before.is_none() {
            // (This node's catalog may be behind the decision.)
            let mut prepared = model.prepared.iter().filter(|((id, _), p)| of(id, p));
            if prepared.any(|((id, _), _)| model.decisions.get(id).is_none()) {
                self.catalog_now()?;
                model = self.model();
            }
        }
        let before = before.get_or_insert_with(|| {
            let prepared = model.prepared.iter().filter(|((id, _), p)| of(id, p)).map(|((id, _), _)| id);
            prepared.filter(|id| model.decisions.get(id) == Some(true)).cloned().collect()
        });
        Ok(model.prepared.iter().filter(|((id, _), p)| of(id, p)).any(|((id, _), p)| {
            before.contains(id)
                || (model.decisions.get(id) != Some(false)
                    && p.writes.iter().any(|w| w.held && names_equal(&w.cube, cube)))
        }))
    }

    /// Brings this node's catalog as far as it was committed when this was
    /// called. Those that ask while one of them is asked for are answered
    /// together by the next, which began after they came. (Each asked for
    /// itself: 32 writers of a cube had as many questions under way.)
    pub(super) fn catalog_now(&self) -> Result<()> {
        let Some(remote) = self.remote.read().clone() else { return Ok(()) };
        let (asked, told) = &self.catalog_asked;
        let mut a = asked.lock();
        let mine = a.begun + 1;
        while a.done < mine {
            if a.done == a.begun {
                a.begun += 1;
                drop(a);
                let mut answer = Answer { of: &self.catalog_asked, known: false };
                let done = remote.confirm_catalog(self.name());
                answer.known = done.is_ok();
                return done;
            }
            told.wait_for(&mut a, Duration::from_millis(20));
            crate::cancel::check()?;
        }
        match a.known >= mine {
            true => Ok(()),
            false => Err(Error::Cluster { sent: false, message: "no leader tells how far the catalog is".into() }),
        }
    }

    /// Waits a moment, where `still` says that there is something prepared to
    /// wait for: until the next transaction of a shard here is prepared,
    /// committed or aborted, or 20 ms. (Looked for every 2 ms, a write waited
    /// as long for a commit that takes a fraction of one.)
    fn while_prepared(&self, mut still: impl FnMut() -> bool) {
        let mut told = self.prepared_signal.0.lock();
        if still() {
            self.prepared_signal.1.wait_for(&mut told, Duration::from_millis(20));
        }
    }

    /// Refuses the write of a cube's owner where the cube may have been
    /// written since the owner came to own it, at `at` in the shard's log: it
    /// owns the cube here, and may not have all along. (Its lease ran out at
    /// a leader that had lost touch with it, which took another's write; the
    /// next leader was told of the hold by the owner's node, which knew of
    /// nothing, and took it up. The owner's write, on what it had read, went
    /// over the other one, which was acknowledged.)
    ///
    /// Asked of the shard's log as this node, its leader, has applied it: all
    /// of it that was committed before the node led (see `settle_shard` of
    /// the server), and since then nobody but the owner has written the cube.
    /// Writes of the cube still prepared, by others than `txid`, are waited for.
    /// What was written while the cube was on another shard is in that one's
    /// log: a cube that a move brought here since then may have changed there.
    fn unchanged_since(
        &self,
        (shard, txid): (u32, Option<&str>),
        c: &Cube,
        at: u64,
        losses: usize,
        deadline: Instant,
    ) -> Result<()> {
        let may_have_changed = || {
            Err(Error::invalid(format!(
                "cube '{}' may have been written by others since the work that writes it came to hold it (its lease \
                 ran out meanwhile, or the cube's shard went on without a node that was lost); nothing of the work \
                 is written: do it again",
                c.name()
            )))
        };
        if self::losses(&self.model()) > losses {
            return may_have_changed();
        }
        if at == u64::MAX {
            return Ok(());
        }
        if c.moved().is_some_and(|m| m.shard == shard && m.pages > at) {
            return may_have_changed();
        }
        while self.has_prepared_writes(c.name(), txid) {
            crate::cancel::check()?;
            if Instant::now() >= deadline {
                return Err(Error::LockTimeout(c.name().to_string()));
            }
            self.while_prepared(|| self.has_prepared_writes(c.name(), txid));
        }
        match self.shards.last_written(shard, c.name(), self.applied_lsn(Some(shard))) <= at {
            true => Ok(()),
            false => may_have_changed(),
        }
    }

    /// The cubes of a shard this node knows to be owned, by whom and for
    /// how much longer: those its transactions own at the shard's leader
    /// (renewed for a lease at a time), and those owned in its own copy (as
    /// the shard's leader, or once its leader, it granted them). Asked by a
    /// new leader of the shard (see [`super::Remote::settle_owners`]). With them,
    /// the transactions of this node that have ended (see
    /// [`Self::adopt_owners`]).
    pub fn owners_of_shard(&self, shard: u32) -> ShardOwners {
        let lease = self.config.engine.lock_lease();
        let mut owned = self.owned_at_leader(shard);
        for c in self.model().cubes().filter(|c| c.shard() == shard) {
            if let Some((tx, left)) = c.owner_lease() {
                owned.push((c.name().to_string(), tx, ms(left.unwrap_or(lease).min(lease))));
            }
        }
        ShardOwners { owned, ended: self.ended_owners() }
    }

    /// The cubes of a shard this node's transactions own at the shard's
    /// leader, each for a lease from now (they are renewed several times a
    /// lease): what a node that has come to lead the shard takes up of its
    /// own. Not what its own copy has owned: that is held there already,
    /// and an owner that let go of its cube while the other nodes were
    /// asked got it back for a lease (every writer of the cube then waited
    /// for a transaction that had ended).
    pub fn owned_at_leader(&self, shard: u32) -> Vec<(String, u64, u64)> {
        let lease = ms(self.config.engine.lock_lease());
        let owned = self.owned_elsewhere.lock();
        owned.iter().filter(|(_, _, s)| *s == shard).map(|(tx, cube, _)| (cube.clone(), *tx, lease)).collect()
    }

    /// A transaction of this node that owned cubes at the leaders of their
    /// shards has ended (see [`Self::ended_owners`]). Those ended longer
    /// ago are forgotten here too: they were forgotten only when a node
    /// came to lead a shard, and a node that ran transactions for days
    /// without one kept each of them.
    pub(super) fn owner_ended(&self, tx: u64) {
        let mut ended = self.ended_elsewhere.lock();
        self.forget_ended(&mut ended);
        ended.push_back((Instant::now(), tx));
    }

    /// Forgets the ended transactions told for two leases already.
    fn forget_ended(&self, ended: &mut std::collections::VecDeque<(Instant, u64)>) {
        let keep = self.config.engine.lock_lease() * 2;
        while ended.front().is_some_and(|(at, _)| at.elapsed() > keep) {
            ended.pop_front();
        }
    }

    /// The transactions of this node that owned cubes at the leaders of
    /// their shards and ended within the last two leases. An owner gives
    /// its cube up at the shard's leader only: a node that led the shard
    /// before still has the ownership in its copy until the lease runs
    /// out, and tells it to the next node that comes to lead. Told with it
    /// that the transaction has ended, that leader does not take it up
    /// (see [`Self::adopt_owners`]). No ownership of an ended transaction
    /// outlasts a lease, so none is left once these are forgotten.
    fn ended_owners(&self) -> Vec<u64> {
        let mut ended = self.ended_elsewhere.lock();
        self.forget_ended(&mut ended);
        ended.iter().map(|(_, tx)| *tx).collect()
    }

    /// Takes up ownerships of cubes of a shard that another leader of it
    /// granted (see [`Self::owners_of_shard`]): each owner holds its cube
    /// for what is left of its lease, unless the cube has an owner here.
    /// Not those of a transaction that has ended (told by its node, or one
    /// of this node's own): they are not taken up, and let go where this
    /// node's copy has them from when it led the shard before. (Taken up,
    /// they were held for the rest of their leases, and every writer of the
    /// cube waited for a transaction that had ended.) Only the transaction's
    /// own node tells that it has ended: an ownership told with no time
    /// left is one whose lease is running out, and its transaction may live
    /// on (taken for ended, the cubes its node told owned at the leader were
    /// not taken up, and another writer got them while it still wrote).
    pub fn adopt_owners(&self, shard: u32, owners: &ShardOwners) {
        let model = self.model();
        let mut ended: rustc_hash::FxHashSet<u64> = owners.ended.iter().copied().collect();
        ended.extend(self.ended_owners());
        if !ended.is_empty() {
            for c in model.cubes().filter(|c| c.shard() == shard) {
                if let Some((tx, _)) = c.owner_lease().filter(|(tx, _)| ended.contains(tx)) {
                    c.release_owner(tx);
                }
            }
        }
        for (cube, tx, ms) in &owners.owned {
            if let Ok(c) = model.cube(cube) {
                if c.shard() == shard && *ms > 0 && !ended.contains(tx) {
                    c.adopt_owner(*tx, Duration::from_millis(*ms));
                }
            }
        }
    }

    /// One round of `spawn_lease_renewal`: renews the cubes this node's
    /// transactions own at the leaders of their shards, and those taken in
    /// this node's copy of a shard another node leads by now.
    ///
    /// Each shard's beside the others', and none is waited for: a shard whose
    /// leader does not answer is left out of the next rounds until it has, or
    /// was given up, and holds up its own cubes alone. (All were one round:
    /// with one leader silent the next round, for the cubes at every other
    /// leader too, began only once it was given up, and their leases ran out
    /// meanwhile.)
    pub(super) fn renew_leases(self: &Arc<Self>) {
        let mut owned = self.owned_elsewhere.lock().clone();
        let here = self.owned_here.lock().clone();
        let Some(r) = self.remote.read().clone().filter(|_| !owned.is_empty() || !here.is_empty()) else { return };
        owned.extend(here.into_iter().filter(|(_, _, shard)| !r.leads_shard(self.name(), *shard)));
        let mut of_shard: rustc_hash::FxHashMap<u32, Vec<_>> = Default::default();
        owned.into_iter().for_each(|cube| of_shard.entry(cube.2).or_default().push(cube));
        for (shard, owned) in of_shard {
            /// A shard's renewals under way, however they end.
            struct Renewing(Arc<Database>, u32);
            impl Drop for Renewing {
                fn drop(&mut self) {
                    self.0.renewing.lock().remove(&self.1);
                }
            }
            if !self.renewing.lock().insert(shard) {
                continue;
            }
            let (round, r) = (Renewing(self.clone(), shard), r.clone());
            crate::par::beside(move || round.0.renew_each(&r, owned));
        }
    }

    /// Renews each of these (transaction, cube, shard) at its shard's leader.
    pub(super) fn renew_each(&self, r: &Arc<dyn super::Remote>, owned: Vec<(u64, String, u32)>) {
        let lease = self.config.engine.lock_lease();
        // (Another owner by now, or no leader: nothing to renew.) A few at
        // a time: each renewal is a round trip to the cube's leader, and a
        // transaction over many cubes of other nodes must have them all
        // renewed well within a lease.
        // (On threads that are kept: a new one for each began late on a machine
        // with more to do than processors. Eight at a time, each eight once the
        // last of those before it was answered, the later ones waited for the
        // slowest.)
        crate::par::together_at_most(8, owned, |(tx, cube, shard)| {
            // (Not taken again where the leader has no owner for it: its lease
            // ran out, or a new leader was not told of it. Another writer may
            // have had the cube meanwhile, and the transaction's write on what
            // it read before is refused; see [`Database::prepare_shard`]. Taken
            // again, the write was taken, and the other writer's lost.)
            let _ = r.renew_cube(self.name(), shard, &cube, tx, lease);
        });
    }

    /// Makes transaction `holder` (on another node) the owner of a cube here,
    /// the leader of its shard (see [`super::Remote::lock_cube`]).
    pub fn own_cube(&self, cube: &Cube, holder: u64, wait: Duration, lease: Option<Duration>) -> Result<()> {
        self.own_settled(cube, holder, wait, lease, None)
    }

    /// Makes transaction `tx` the owner of `cube` here (see
    /// [`Cube::acquire_owner`]), and then waits, within the same
    /// `wait`, until no writes of a two-phase transaction to the cube stay
    /// prepared on this node: what the owner reads of the cube has them.
    /// (They counted as on their way only until the prepare was applied: an
    /// owner read the cube without them, their commit put them in, and the
    /// owner's write on what it had read took them out again.) Not had in
    /// time: given up again, and refused with `LockTimeout`.
    ///
    /// Those the catalog has decided and that stay prepared a moment on are
    /// finished from here, as the decision says (see
    /// [`Self::finish_decided`]): their coordinator lost the shard's answer
    /// (its leader stopped), and the shard's leader finishes them on its own
    /// only once they are five seconds old. (Waited for, every transaction
    /// that came to own the cube meanwhile took that long, or gave up.)
    pub(super) fn own_settled(
        &self,
        cube: &Cube,
        tx: u64,
        wait: Duration,
        lease: Option<Duration>,
        waits: Option<&crate::deadlock::Waits>,
    ) -> Result<()> {
        let deadline = Instant::now() + wait;
        let had = cube.owner() == tx;
        cube.acquire_owner(tx, wait, lease, waits)?;
        if had {
            return Ok(());
        }
        let _waiting = crate::cancel::waiting_for(|| format!("the prepared writes to cube '{}'", cube.name()));
        let mut finish_at = Instant::now() + FINISH_DECIDED_AFTER;
        while self.has_prepared_writes(cube.name(), None) {
            let cancelled = crate::cancel::check();
            if cancelled.is_err() || Instant::now() >= deadline {
                cube.release_owner(tx);
                cancelled?;
                return Err(Error::LockTimeout(cube.name().to_string()));
            }
            if Instant::now() >= finish_at {
                self.finish_decided(cube.name());
                finish_at = Instant::now() + FINISH_DECIDED_AFTER;
            }
            self.while_prepared(|| self.has_prepared_writes(cube.name(), None));
        }
        Ok(())
    }

    /// Sends the decision on each two-phase transaction with writes to cube
    /// `name` prepared here that the catalog has decided to the leader of
    /// its shard (`CommitTx` or `AbortTx`; one already finished does
    /// nothing). Those without a decision are left to their coordinator and
    /// the resolver. Sent from a thread of its own, one at a time per
    /// transaction: the owner's wait stays bounded by its own deadline
    /// however long the shard's leader takes to answer.
    fn finish_decided(&self, name: &str) {
        /// The transactions being finished (database, transaction, shard).
        static FINISHING: parking_lot::Mutex<Vec<(String, String, u32)>> = parking_lot::Mutex::new(Vec::new());
        let Some(remote) = self.remote.read().clone() else { return };
        let key = NameKey::new(name);
        let model = self.model();
        for ((txid, _), p) in model.prepared.iter() {
            if !p.writes.iter().any(|w| NameKey::new(&w.cube) == key) {
                continue;
            }
            let op = match model.decisions.get(txid) {
                Some(true) => Op::CommitTx { txid: txid.clone(), shard: p.shard },
                Some(false) => Op::AbortTx { txid: txid.clone(), shard: p.shard },
                None => continue,
            };
            let at = (self.name().to_string(), txid.clone(), p.shard);
            {
                let mut finishing = FINISHING.lock();
                if finishing.contains(&at) {
                    continue;
                }
                finishing.push(at.clone());
            }
            tracing::info!(%txid, shard = p.shard, ?op, cube = name, "two-phase commit: finishing a decided transaction for a cube's owner");
            let remote = remote.clone();
            let send = at.clone();
            let started = std::thread::Builder::new().name("saltydb-finish-decided".into()).spawn(move || {
                let (db, txid, shard) = &send;
                if let Err(e) = remote.execute(db, Some(*shard), vec![op]) {
                    tracing::warn!(%txid, error = %e, "two-phase commit: cannot finish yet");
                }
                FINISHING.lock().retain(|f| f != &send);
            });
            if started.is_err() {
                FINISHING.lock().retain(|f| f != &at);
            }
        }
    }

    /// Whether writes to cube `name` of a two-phase transaction other than
    /// `but` are prepared on this node and not yet committed or aborted.
    fn has_prepared_writes(&self, name: &str, but: Option<&str>) -> bool {
        let key = NameKey::new(name);
        let of = |p: &PreparedTx| p.writes.iter().any(|w| NameKey::new(&w.cube) == key);
        self.model().prepared.iter().any(|((id, _), p)| Some(id.as_str()) != but && of(p))
    }

    /// Keeps a cube for the transaction that owns it here (see
    /// [`super::Remote::renew_cube`]).
    pub fn renew_cube(&self, cube: &Cube, holder: u64, lease: Duration) -> Result<()> {
        match cube.renew_owner(holder, Some(lease)) {
            true => Ok(()),
            false => Err(Error::invalid(format!(
                "cube '{}' is no longer held for the work that asks to keep it",
                cube.name()
            ))),
        }
    }

    /// Passes a cube transaction `from` owns here, the leader of its shard,
    /// to transaction `to` (see [`super::Remote::transfer_cube`]).
    pub fn transfer_cube(&self, cube: &Cube, from: u64, to: u64, lease: Duration) -> Result<()> {
        match cube.pass_owner(from, to, Some(lease)) {
            true => Ok(()),
            false => {
                Err(Error::invalid(format!("cube '{}' is no longer held for the work that passes it on", cube.name())))
            }
        }
    }

    /// The position in the log of `shard` up to which its entries may have
    /// changed the cells of `cube`: none after it has (see
    /// [`super::Remote::cube_written`]). Asked of the shard's leader, once
    /// it has applied the log to `at`.
    pub fn cube_written(&self, shard: u32, cube: &str, at: u64) -> u64 {
        let applied = self.visible_lsn(shard);
        if applied < at {
            return u64::MAX;
        }
        self.shards.last_written(shard, cube, applied)
    }

    /// Gives up the ownership of a cube taken with [`Self::own_cube`].
    pub fn release_cube(&self, cube: &Cube, holder: u64) {
        cube.release_owner(holder);
    }

    /// Lets go, here, of every cube of `shard` that a transaction owns.
    pub fn release_owners_of_shard(&self, shard: u32) {
        for c in self.model().cubes().filter(|c| c.shard() == shard) {
            if let Some((tx, _)) = c.owner_lease() {
                c.release_owner(tx);
            }
        }
    }

    /// Lets go, here (the leader of `shard`), of the cubes of the shard
    /// that transactions begun on cluster node `node` own for a lease: the
    /// node is cut off from this leader, and its transactions can neither
    /// renew them nor have a write taken here. Their writers waited for the
    /// rest of the lease (15 s) instead. Safe as a lapsed lease is: a write
    /// of such a transaction that comes later is refused (see
    /// [`Database::admit_write`]), and its renewal does not take the cube
    /// again. Returns the cubes let go of.
    pub fn release_owners_of_node(&self, shard: u32, node: u64) -> Vec<String> {
        let mut released = Vec::new();
        for c in self.model().cubes().filter(|c| c.shard() == shard) {
            if let Some((tx, Some(_))) = c.owner_lease() {
                if tx >> 48 == node {
                    c.release_owner(tx);
                    released.push(c.name().to_string());
                }
            }
        }
        released
    }
}
