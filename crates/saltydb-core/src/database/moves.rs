//! Cubes moved between shards, and the plan that balances the shards.

use super::*;
use crate::ops::NamedCells;

#[cfg(test)]
type AtStep = Box<dyn FnMut(&Database, &str)>;
#[cfg(test)]
thread_local! {
    /// Run by a move of this thread at the steps of its switch (the tests:
    /// what others do in that moment, a mover that dies there).
    pub(super) static MOVING: std::cell::RefCell<Option<AtStep>> = const { std::cell::RefCell::new(None) };
    /// Cells a page of a move of this thread (the tests: a move of many pages).
    pub(super) static PAGE: std::cell::Cell<usize> = const { std::cell::Cell::new(MOVE_PAGE) };
}

/// How often a move begins the copy of its cube again, the shard's leader
/// having changed meanwhile, before it gives up.
const COPIES: u32 = 10;

/// A number for a scan of a cube's cells (see [`Cube::cells_page_of`]) that no
/// other scan of any node has.
fn new_scan() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    h.finish()
}

fn cells_a_page() -> usize {
    #[cfg(test)]
    return PAGE.with(|p| p.get());
    #[cfg(not(test))]
    MOVE_PAGE
}

#[cfg(test)]
fn moving(db: &Database, step: &str) {
    let hook = MOVING.with(|h| h.borrow_mut().take());
    if let Some(mut hook) = hook {
        hook(db, step);
        MOVING.with(|h| *h.borrow_mut() = Some(hook));
    }
}

/// The staging cubes in `model` of moves of a cube, by its name: of the one
/// under way, and of any that stopped.
pub fn staging_of(model: &Model, cube: &str) -> Vec<String> {
    let whole = format!("{MOVING_PREFIX}{cube}");
    let stem = staging_stem(cube);
    let of = |name: &str| {
        // (A name alone, without what tells the moves apart: 0.9.0-beta.27.)
        crate::name::names_equal(name, &whole)
            || name
                .len()
                .checked_sub(STAGING_ENDS)
                .and_then(|at| name.split_at_checked(at))
                .is_some_and(|(of, ends)| ends.starts_with('~') && crate::name::names_equal(of, &stem))
    };
    model.cubes().map(|c| c.name()).filter(|n| n.starts_with(MOVING_PREFIX) && of(n)).map(String::from).collect()
}

/// Whether a cube of this name is a staging cube: a copy of another's cells on
/// their way, which has none of that one's rights (its cell security names the
/// cube) and is nobody's to read or write but an administrator's.
pub(crate) fn is_staging(name: &str) -> bool {
    let end = name.len().checked_sub(STAGING_ENDS).and_then(|at| name.get(at..));
    let numbered = |end: &str| end.strip_prefix('~').is_some_and(|n| n.bytes().all(|b| b.is_ascii_hexdigit()));
    name.get(..MOVING_PREFIX.len()).is_some_and(|p| p.eq_ignore_ascii_case(MOVING_PREFIX)) && end.is_some_and(numbered)
}

/// How long the end of a staging cube's name is: `~` and a number of the move's
/// own.
const STAGING_ENDS: usize = 17;
/// The longest name a cube can have.
const LONGEST_NAME: usize = 255;

/// What the names of the staging cubes of a cube begin with. Where the cube's
/// name is too long for them, the end of it is told by a number made of the
/// whole, the same on every node. (It was cut off: of two cubes whose names
/// begin alike, the move of one took away the staging cube of the other's.)
fn staging_stem(cube: &str) -> String {
    let mut stem = format!("{MOVING_PREFIX}{cube}");
    let room = LONGEST_NAME - STAGING_ENDS;
    if stem.len() <= room {
        return stem;
    }
    // (FNV-1a, of the name as names are compared.)
    let fnv = |h: u64, b: &u8| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
    let whole = NameKey::new(cube).as_str().as_bytes().iter().fold(0xcbf2_9ce4_8422_2325, fnv);
    let mut most = room - STAGING_ENDS;
    while !stem.is_char_boundary(most) {
        most -= 1;
    }
    stem.truncate(most);
    format!("{stem}~{whole:016x}")
}

/// A name for the staging cube of a move, which no other move's has: a page or
/// an end of one that lost its hold unawares, and comes late, finds no cube.
/// (All moves of a cube had one name for it: the late page went into the copy
/// of the next move, and the write it lacked was gone with the switch.)
fn new_staging(cube: &str) -> String {
    format!("{}~{:016x}", staging_stem(cube), new_scan())
}

impl Database {
    /// Moves a cube to another shard while it stays readable: its cells are
    /// copied into a staging cube on that shard through the shard's own log
    /// (the cube is owned meanwhile, so writers wait), and one record of
    /// the catalog ([`Op::MoveCube`]) gives the cube the staging cube's
    /// shard and cells on every node. Until that record the cube is where
    /// it was, whole; from it, where it goes, whole: a move that stops
    /// anywhere has moved the cube or has not. The staging cube is removed
    /// after it; one left by a move that stopped (hidden by its name) is
    /// cleared by the next move of the cube.
    pub fn move_cube(&self, cube: &str, to: u32) -> Result<()> {
        while !self.move_cube_from(cube, to)? {}
        Ok(())
    }

    /// Moves a cube from where it is now. `false`: another move had it as this
    /// one came, and it is elsewhere since: nothing is done yet.
    fn move_cube_from(&self, cube: &str, to: u32) -> Result<bool> {
        let model = self.model();
        let c = model.cube(cube)?.clone();
        if c.is_control() {
            return Err(Error::invalid("control cubes are kept by every node and cannot move"));
        }
        if to >= self.shard_count() {
            return Err(Error::invalid(format!("shard {to} does not exist ({} shards)", self.shard_count())));
        }
        let from = c.shard();
        if from == to {
            return Ok(true);
        }
        let remote = self.remote.read().clone();
        let wait = self.config.engine.lock_wait();
        let lease = self.config.engine.lock_lease();
        let holder = self.next_transaction_id();
        // Own the cube where it is: nothing changes it while it is copied.
        // (Gives where the shard's log stood: the cells read from here on have
        // all that was written up to there. The writes of a transaction in two
        // phases that are prepared are waited for: see `own_settled`.)
        // (A move that was waited for has put another in this one's place, which
        // is the one that writers ask for its owner: with the old one owned,
        // they wrote the cube while it was copied, and that was gone.)
        let moved = AtomicBool::new(false);
        let still_there = |db: &Database| match db.model().cube(cube) {
            Ok(now) if Arc::ptr_eq(now, &c) => Ok(()),
            _ => {
                c.release_owner(holder);
                moved.store(true, Ordering::Release);
                Err(Error::invalid(format!("cube '{cube}' {MOVED} while it was waited for")))
            }
        };
        let lock = |db: &Database| -> Result<u64> {
            match &remote {
                Some(r) if !r.serves_reads(db.name(), from) => r.lock_cube(db.name(), from, cube, holder, wait, lease),
                Some(r) => {
                    r.settle_owners(db.name(), from)?;
                    db.own_cube(&c, holder, wait, Some(lease))?;
                    still_there(db)?;
                    Ok(db.visible_lsn(from))
                }
                None => {
                    c.acquire_owner(holder, wait, Some(lease), None)?;
                    still_there(db)?;
                    Ok(0)
                }
            }
        };
        // Kept from then on: this fails once the cube is not the move's any
        // more (see `Remote::renew_cube`).
        // (`false`: the leader of the shard has the cube on another shard.)
        let renew = |db: &Database| -> Result<bool> {
            match &remote {
                Some(r) if !r.serves_reads(db.name(), from) => r.renew_cube(db.name(), from, cube, holder, lease),
                _ => match db.model().cube(cube) {
                    Ok(now) if now.shard() != from => Ok(false),
                    _ => db.renew_cube(&c, holder, lease).map(|()| true),
                },
            }
        };
        if let Err(e) = lock(self) {
            return if moved.load(Ordering::Acquire) { Ok(false) } else { Err(e) };
        }
        // (Told to a node that comes to lead the shard meanwhile, which takes
        // the hold up: with the leader gone that had granted it nobody told
        // of it, and the move was given up. Gone with the guard.)
        struct Told<'a>(&'a Database, u64);
        impl Drop for Told<'_> {
            fn drop(&mut self) {
                self.0.owned_elsewhere.lock().retain(|(tx, _, _)| *tx != self.1);
                self.0.owner_ended(self.1);
            }
        }
        let _told = remote.as_ref().map(|_| {
            self.owned_elsewhere.lock().push((holder, c.name().to_string(), from));
            Told(self, holder)
        });
        let unsure = std::cell::Cell::new(false);
        let result = self.move_cube_owned(&c, to, holder, &lock, &renew, &remote, &unsure);
        // A completed move replaced the cube everywhere: the owned object is
        // out of the catalog, and the writers waiting on it find the cube
        // moved and go to its new shard. A move that failed gives it back,
        // unless it is not known whether its switch was made: then the cube
        // stays held until the hold lapses (see `move_cube_held`).
        if result.is_ok() || !unsure.get() {
            if let Some(r) = remote.as_ref().filter(|r| result.is_err() && !r.serves_reads(self.name(), from)) {
                let _ = r.unlock_cube(self.name(), from, cube, holder);
            }
            c.release_owner(holder);
        }
        result.map(|()| true)
    }

    fn move_cube_owned(
        &self,
        c: &Arc<Cube>,
        to: u32,
        holder: u64,
        lock: &MoveStep<'_, u64>,
        renew: &MoveStep<'_, bool>,
        remote: &Option<Arc<dyn Remote>>,
        unsure: &std::cell::Cell<bool>,
    ) -> Result<()> {
        let cube = c.name().to_string();
        for name in staging_of(&self.model(), &cube) {
            // Left over from a move that did not complete.
            self.execute(vec![Op::DeleteCube { name }])?;
        }
        let staged = new_staging(&cube);
        let made = self.execute(vec![
            Op::CreateCube { name: staged.clone(), dimensions: c.dimensions().to_vec() },
            Op::AssignShard { cube: staged.clone(), shard: to },
        ]);
        // A move that fails takes its staging cube away again (a copy of
        // every cell, which stayed until the cube was moved again), unless
        // it is not known whether its switch was made. The answer of the
        // creation may have been lost with the cube made all the same:
        // looked for then too.
        let result = made.and_then(|_| self.move_cube_copied(c, holder, lock, renew, remote, &staged, unsure));
        if result.is_err() && !unsure.get() {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while self.model().cube(&staged).is_ok() {
                if self.execute(vec![Op::DeleteCube { name: staged.clone() }]).is_ok() {
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    tracing::warn!(cube, staged, "a move failed; its staging cube stays until the cube is moved again");
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        result
    }

    /// The rest of `move_cube_owned`, once its staging cube is made: the
    /// move itself, with the cube kept for it meanwhile.
    ///
    /// The cube is owned for a lease at a time (its owner may be on another
    /// node, and gone). It is taken again here, before the first cell is
    /// read: what was written to it if the lease lapsed while the staging
    /// cube was made is copied with the rest. From here a thread of its own
    /// keeps it, a third of a lease apart, for as long as the move takes,
    /// whatever holds the move up; and the move stops, with nothing moved,
    /// once the cube is not kept. (That is as this node knows, and a leader
    /// may have let writers in meanwhile and the next one have taken the hold
    /// up again: what holds is what `move_cube_switched` asks.) (The
    /// hold was renewed every 30 seconds, of a lease of 15, by taking the
    /// cube again, which succeeds without a word after a lapse: a move held
    /// up for longer than the lease copied the cube and switched it over
    /// with writers writing to it, and their writes were gone with the
    /// cube's old shard.)
    fn move_cube_copied(
        &self,
        c: &Arc<Cube>,
        holder: u64,
        lock: &MoveStep<'_, u64>,
        renew: &MoveStep<'_, bool>,
        remote: &Option<Arc<dyn Remote>>,
        staged: &str,
        unsure: &std::cell::Cell<bool>,
    ) -> Result<()> {
        let lease = self.config.engine.lock_lease();
        let losses = owners::losses(&self.model());
        let at = lock(self)?;
        let owner = Holder { tx: holder, owns: vec![Owned { cube: c.name().to_string(), at }], losses };
        let hold = MoveHold {
            lease,
            renewed: Mutex::new(std::time::Instant::now()),
            lost: Mutex::new(None),
            done: AtomicBool::new(false),
        };
        std::thread::scope(|s| {
            s.spawn(|| {
                let pause = (lease / 3).max(Duration::from_millis(20));
                loop {
                    let next = std::time::Instant::now() + pause;
                    while std::time::Instant::now() < next {
                        if hold.done.load(Ordering::Acquire) {
                            return;
                        }
                        std::thread::sleep(pause.min(Duration::from_millis(20)));
                    }
                    let at = std::time::Instant::now();
                    match renew(self) {
                        Ok(true) => *hold.renewed.lock() = at,
                        // (The shard's leader has the move: nothing to keep.)
                        Ok(false) => return,
                        // (No answer: asked again, while the lease lasts.)
                        Err(Error::Cluster { .. }) => {}
                        Err(e) => {
                            *hold.lost.lock() = Some(e.to_string());
                            return;
                        }
                    }
                }
            });
            let result = self.move_cube_held(c, &owner, remote, staged, unsure, &hold);
            hold.done.store(true, Ordering::Release);
            result
        })
    }

    /// The move, under its hold on the cube, which began where the shard's log
    /// stood as `owner` says (see `move_cube_copied`;
    /// `unsure`: the switch was asked for and it is not known whether it
    /// was made).
    fn move_cube_held(
        &self,
        c: &Arc<Cube>,
        owner: &Holder,
        remote: &Option<Arc<dyn Remote>>,
        staged: &str,
        unsure: &std::cell::Cell<bool>,
        hold: &MoveHold,
    ) -> Result<()> {
        let (cube, from, staged) = (c.name().to_string(), c.shard(), staged.to_string());
        // The cells, page by page, through the target shard's log (`pages`:
        // its position after the last of them). All of one scan, by one node:
        // where another has come to lead the shard, the copy begins again,
        // over what is copied. (Those are cells of the cube as well: it is
        // not switched over if it has changed since the first scan.)
        let (mut start, mut pages) = (0usize, 0u64);
        let (mut scan, mut copies) = (new_scan(), 1);
        loop {
            let of = (start, cells_a_page());
            let page = match remote {
                Some(r) if !r.serves_reads(self.name(), from) => r.cube_cells(self.name(), from, &cube, scan, of)?,
                _ => {
                    let now = self.model().cube(&cube)?.clone();
                    if now.created_ms() != c.created_ms() {
                        return Err(Error::invalid(format!("cube '{cube}' was made again while it was being moved")));
                    }
                    now.cells_page_of(scan, of.0, of.1)?
                }
            };
            let Some(page) = page else {
                if copies == COPIES {
                    return Err(Error::Cluster {
                        sent: false,
                        message: format!(
                            "cube '{cube}' was not moved: the node that leads its shard changed {copies} times \
                             while its cells were copied; move it again"
                        ),
                    });
                }
                tracing::info!(
                    cube,
                    copied = start,
                    "another node leads the shard of a cube being moved; its cells are copied again"
                );
                (start, scan, copies) = (0, new_scan(), copies + 1);
                hold.kept(&cube)?;
                continue;
            };
            if page.is_empty() {
                break;
            }
            start += page.len();
            #[cfg(test)]
            moving(self, "fetched");
            pages = self.execute(vec![Op::WriteCells { cube: staged.clone(), cells: page }])?;
            hold.kept(&cube)?;
            #[cfg(test)]
            moving(self, "page");
        }
        // (A cube without cells has none to write, and the place its copy ends at
        // is named all the same: what the log has for the cube before it is of
        // an earlier stay on that shard. Named by nothing, a copy of the shard
        // that was behind wrote those cells into the cube, for good.)
        if pages == 0 && remote.is_some() {
            pages = self.execute(vec![Op::ClearCube { cube: staged.clone() }])?;
        }
        hold.kept(&cube)?;
        #[cfg(test)]
        moving(self, "copied");
        // The switch: one record of the catalog, which every node applies
        // (see `Op::MoveCube`). Refused, nothing is moved.
        // (By their creation times on a cluster, whose nodes have the same
        // ones. Of a database on its own they are not in its log as they
        // were, and the cube is owned in its memory: nobody else changes it.)
        let staging = self.model().cube(&staged).ok().map(|s| s.created_ms());
        let made_ms = remote.as_ref().and(staging).map(|staging| (c.created_ms(), staging));
        let switch = Op::MoveCube { cube: cube.clone(), staged: staged.clone(), pages, made_ms };
        match remote {
            None => self.execute(vec![switch]).map(|_| ())?,
            Some(r) => self.move_cube_switched(r, &cube, (from, c.created_ms()), owner, switch, unsure)?,
        }
        // The staging cube goes: every node that has the switch has the
        // cells, and one that has not applies the switch before this.
        if let Err(e) = self.execute(vec![Op::DeleteCube { name: staged.clone() }]) {
            tracing::warn!(cube, staged, error = %e, "cube moved; its staging cube stays until the cube is moved again");
        }
        Ok(())
    }

    /// The switch of a cube on a cluster, as a transaction in two phases: what
    /// its old shard prepares is that the cube is closed, and what the catalog
    /// decides is the move.
    ///
    /// The move's hold on the cube is a lease, which the leader of the shard
    /// keeps in its memory. Where the shard got another leader, and this node
    /// is cut off from that one and not from the catalog's, the lease lapses
    /// there without this node knowing: a write of the cube was taken,
    /// acknowledged, and gone with the switch. So the cube is closed in the
    /// shard's log first. The leader takes that only from who owns the cube
    /// still, and from there on no write of the cube is applied at any place of
    /// that log, whoever leads it. It is opened again by the end of the
    /// transaction, as every prepared one is ended: by this node; or, where it
    /// is gone, by the shard's leader, which first has the catalog decide that
    /// the move is not made. The first decision stands, so a switch that comes
    /// later than that is refused whole, and moves nothing.
    ///
    /// That the leader takes the close from the move does not say that nobody
    /// else had the cube since its cells were copied: a leader that lost touch
    /// with this node lets go of the cube, takes a write, and the next leader
    /// is told by this node that the move holds it. So the shard's leader is
    /// asked, once the cube is closed, how far its log had come as it last
    /// changed the cube: past where the move came to own it, the copy may lack
    /// a write, and the move is given up. Nothing changes the cube there after
    /// it is closed, so the answer stays true.
    fn move_cube_switched(
        &self,
        remote: &Arc<dyn Remote>,
        cube: &str,
        (from, made_ms): (u32, u64),
        owner: &Holder,
        switch: Op,
        unsure: &std::cell::Cell<bool>,
    ) -> Result<()> {
        let nothing_moved = |e: Error| match e {
            Error::Cluster { message, .. } => {
                Error::Cluster { sent: false, message: format!("cube '{cube}' was not moved: {message}") }
            }
            e => Error::invalid(format!("cube '{cube}' was not moved, move it again: {e}")),
        };
        let txid = twophase::new_txid(self.name());
        let close = Op::PrepareTx { txid: txid.clone(), shard: from, writes: vec![NamedCells::closing(cube, made_ms)] };
        let closed = remote.execute_as(self.name(), Some(from), vec![close], owner);
        if let Err(e) = closed {
            // (Closed all the same, perhaps, where the answer was lost: ended
            // as a transaction's prepare that got none is.)
            if e.of_the_cluster() {
                self.abort_two_phase(remote, &txid, &[], &[from], false);
            }
            // (Refused, as the hold ran out: the cluster's doing too, and not
            // of what was asked. It can be asked again.)
            let message = match e {
                Error::Cluster { message, .. } => message,
                e => format!("{e} Move it again"),
            };
            return Err(nothing_moved(Error::Cluster { sent: false, message }));
        }
        let at = closed.map_or(0, |r| r.lsn);
        #[cfg(test)]
        moving(self, "closed");
        let written = match remote.serves_reads(self.name(), from) {
            true => Ok(self.cube_written(from, cube, at)),
            false => remote.cube_written(self.name(), from, cube, at),
        };
        let unchanged = written.and_then(|at| match owner.owns(cube).is_some_and(|owned_at| at <= owned_at) {
            true => Ok(()),
            false => Err(Error::Cluster {
                sent: false,
                message: "the cube may have been written since its cells were copied. Move it again".into(),
            }),
        });
        if let Err(e) = unchanged {
            self.abort_two_phase(remote, &txid, &[from], &[], false);
            return Err(nothing_moved(e));
        }
        // Not answered, the switch is asked for again (it changes nothing
        // where it is made already) until the catalog says what became of it.
        // A move that has to give up without knowing leaves its staging cube,
        // which the switch needs if it is made yet; the cube stays closed
        // until the shard's leader has had it decided.
        let decide = Op::DecideTx { txid: txid.clone(), commit: true, shards: vec![from], uncommitted: false };
        let began = std::time::Instant::now();
        // (Whether one of the requests may have been taken.)
        let mut perhaps_made = false;
        while let Err(e) = self.execute(vec![switch.clone(), decide.clone()]) {
            let unknown = e.of_the_cluster();
            perhaps_made |= unknown;
            let look_for = if unknown { twophase::DECISION_READ_BACK / 4 } else { Duration::ZERO };
            match self.decision_within(&txid, look_for) {
                Some(true) => break,
                // (By the leader of the old shard, which heard nothing of the
                // move for too long.)
                Some(false) => {
                    let message = "it took too long, and was ended by the leader of the cube's shard. Move it again";
                    return Err(nothing_moved(Error::Cluster { sent: false, message: message.into() }));
                }
                None if unknown && began.elapsed() < MOVE_SWITCH_FOR => {
                    tracing::warn!(cube, error = %e, "a cube's switch to its new shard is not confirmed; asked for again");
                    std::thread::sleep(Duration::from_millis(500));
                }
                None => match self.abort_two_phase(remote, &txid, &[from], &[], perhaps_made) {
                    twophase::Ended::Committed => break,
                    twophase::Ended::Aborted => return Err(nothing_moved(e)),
                    twophase::Ended::Unknown => {
                        unsure.set(true);
                        tracing::error!(cube, error = %e, "a cube's move to another shard is not known to be made or not: its staging cube stays, and the cube takes no writes until the catalog has decided. Move the cube again once the catalog takes changes");
                        return Err(e);
                    }
                },
            }
        }
        // The leader of the old shard is told, which looks that its catalog has
        // the switch first: until then it would take writes for the cube.
        if let Err(e) = remote.execute(self.name(), Some(from), vec![Op::CommitTx { txid, shard: from }]) {
            tracing::warn!(cube, error = %e, "cube moved; the leader of its old shard is told by the catalog");
        }
        Ok(())
    }

    /// The last position of a shard's log that a move of a cube to the shard
    /// names as the end of its copy: a write of the cube up to there is taken
    /// for one of an earlier stay (see [`crate::cube::Moved`]).
    pub fn moves_end(&self, shard: u32) -> u64 {
        let model = self.model();
        let ends = model.cubes().filter_map(|c| c.moved()).filter(|m| m.shard == shard).map(|m| m.pages);
        ends.max().unwrap_or(0)
    }

    pub fn rebalance_plan(&self) -> Vec<CubeMove> {
        let model = self.model();
        let shards = self.shard_count() as usize;
        if shards < 2 {
            return Vec::new();
        }
        let cubes: Vec<&Arc<Cube>> =
            model.cubes().filter(|c| !c.is_control() && !c.name().starts_with(MOVING_PREFIX)).collect();
        let n = cubes.len();
        let index: HashMap<NameKey, usize> =
            cubes.iter().enumerate().map(|(i, c)| (NameKey::new(c.name()), i)).collect();
        // Cells as the shard leaders count them (this node holds only its
        // own shards).
        let remote = self.remote.read().clone();
        let weight: Vec<f64> = cubes
            .iter()
            .map(|c| {
                let local = remote.as_ref().is_none_or(|r| r.serves_reads(self.name(), c.shard()));
                let count = if local {
                    let (n, t) = c.stored_cells();
                    (n + t) as u64
                } else {
                    remote.as_ref().and_then(|r| r.cube_cell_count(self.name(), c.shard(), c.name()).ok()).unwrap_or(0)
                };
                count as f64 + 1.0
            })
            .collect();
        let current: Vec<usize> = cubes.iter().map(|c| c.shard() as usize).collect();
        // Rule references between cubes, as symmetric edge weights.
        let mut edges: Vec<HashMap<usize, f64>> = vec![HashMap::new(); n];
        for (i, c) in cubes.iter().enumerate() {
            for dep in crate::rules::direct_dependencies(&model, c).unwrap_or_default() {
                if let Some(&j) = index.get(&NameKey::new(&dep)) {
                    if j != i {
                        *edges[i].entry(j).or_default() += 1.0;
                        *edges[j].entry(i).or_default() += 1.0;
                    }
                }
            }
        }
        // Observed traffic: cells read across nodes between two cubes make
        // their edge heavier (by the order of magnitude), and make an edge
        // where the rules name the cube only at run time.
        for i in 0..n {
            for j in i + 1..n {
                let seen =
                    crate::rules::cross_reads(cubes[i], cubes[j]) + crate::rules::cross_reads(cubes[j], cubes[i]);
                if seen > 0 {
                    let extra = (1.0 + seen as f64).log10();
                    *edges[i].entry(j).or_default() += extra;
                    *edges[j].entry(i).or_default() += extra;
                }
            }
        }
        let total: f64 = weight.iter().sum();
        let target = total / shards as f64;
        let cap = target * 1.25;
        // Connected components, heaviest first.
        let mut comp = vec![usize::MAX; n];
        let mut components: Vec<Vec<usize>> = Vec::new();
        for start in 0..n {
            if comp[start] != usize::MAX {
                continue;
            }
            let id = components.len();
            let mut stack = vec![start];
            let mut members = Vec::new();
            comp[start] = id;
            while let Some(i) = stack.pop() {
                members.push(i);
                for &j in edges[i].keys() {
                    if comp[j] == usize::MAX {
                        comp[j] = id;
                        stack.push(j);
                    }
                }
            }
            members.sort_by(|a, b| {
                weight[*b].partial_cmp(&weight[*a]).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(b))
            });
            components.push(members);
        }
        components.sort_by(|a, b| {
            let (wa, wb): (f64, f64) = (a.iter().map(|i| weight[*i]).sum(), b.iter().map(|i| weight[*i]).sum());
            wb.partial_cmp(&wa).unwrap_or(std::cmp::Ordering::Equal).then(a[0].cmp(&b[0]))
        });
        let mut load = vec![0.0f64; shards];
        let mut placed = vec![usize::MAX; n];
        let cut_cost = |i: usize, s: usize, placed: &[usize]| -> f64 {
            edges[i]
                .iter()
                .filter(|(j, _)| placed[**j] != usize::MAX && placed[**j] != s)
                .map(|(_, w)| w * target * 0.1)
                .sum()
        };
        for members in &components {
            let w: f64 = members.iter().map(|i| weight[*i]).sum();
            if w <= cap {
                // Whole, on the shard that holds most of it already among
                // those it fits on; else the least loaded.
                let resident = |s: usize| members.iter().filter(|i| current[**i] == s).map(|i| weight[*i]).sum::<f64>();
                let fits: Vec<usize> = (0..shards).filter(|s| load[*s] + w <= cap).collect();
                let s = fits
                    .iter()
                    .copied()
                    .max_by(|a, b| resident(*a).total_cmp(&resident(*b)).then(load[*b].total_cmp(&load[*a])))
                    .unwrap_or_else(|| (0..shards).min_by(|a, b| load[*a].total_cmp(&load[*b])).unwrap_or(0));
                for &i in members {
                    placed[i] = s;
                }
                load[s] += w;
            } else {
                // Too big for one shard: cube by cube, each where it costs
                // least in load and cut edges (its current shard preferred).
                for &i in members {
                    let cost = |s: usize| {
                        (load[s] + weight[i]) / target
                            + cut_cost(i, s, &placed) / target
                            + if current[i] == s { 0.0 } else { 0.01 }
                    };
                    let s = (0..shards).min_by(|a, b| cost(*a).partial_cmp(&cost(*b)).unwrap()).unwrap();
                    placed[i] = s;
                    load[s] += weight[i];
                }
            }
        }
        // Refinement: single moves that lower imbalance plus cut.
        let objective = |placed: &[usize], load: &[f64]| -> f64 {
            let imbalance: f64 = load.iter().map(|l| (l - target).powi(2)).sum::<f64>() / target.max(1.0).powi(2);
            let cut: f64 = (0..n).map(|i| cut_cost(i, placed[i], placed)).sum::<f64>() / target.max(1.0);
            imbalance + cut
        };
        for _ in 0..8 {
            let mut improved = false;
            for i in 0..n {
                let from = placed[i];
                let before = objective(&placed, &load);
                let mut best: Option<(usize, f64)> = None;
                for s in 0..shards {
                    if s == from || load[s] + weight[i] > cap {
                        continue;
                    }
                    placed[i] = s;
                    load[from] -= weight[i];
                    load[s] += weight[i];
                    let after = objective(&placed, &load);
                    placed[i] = from;
                    load[from] += weight[i];
                    load[s] -= weight[i];
                    if after < before - 1e-9 && best.is_none_or(|(_, b)| after < b) {
                        best = Some((s, after));
                    }
                }
                if let Some((s, _)) = best {
                    load[from] -= weight[i];
                    load[s] += weight[i];
                    placed[i] = s;
                    improved = true;
                }
            }
            if !improved {
                break;
            }
        }
        (0..n)
            .filter(|i| placed[*i] != current[*i])
            .map(|i| CubeMove {
                cube: cubes[i].name().to_string(),
                from: current[i] as u32,
                to: placed[i] as u32,
                cells: weight[i] as u64 - 1,
            })
            .collect()
    }

    /// Plans and, when `apply`, carries out a rebalancing (each move as
    /// [`Self::move_cube`]). Returns the plan.
    pub fn rebalance(&self, apply: bool) -> Result<Vec<CubeMove>> {
        let plan = self.rebalance_plan();
        if apply {
            for m in &plan {
                self.move_cube(&m.cube, m.to)?;
            }
        }
        Ok(plan)
    }
}
