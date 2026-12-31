//! Totals kept from one read to the next, brought up to date after a write:
//! who does it, who waits meanwhile, and what it may cost.
//!
//! No lock is held while a leaf is worked out. A leaf may need totals of any
//! cube, of its own too (what stands in a period rests on all that stood in
//! the one before), so working one out can come back to the very slice it is
//! worked out for. (The slice's lock was held meanwhile: such a query waited
//! for itself, for good, and could not be cancelled.) Who brings a slice up
//! to date says so in it instead ([`KeptSlice`](crate::slice::KeptSlice)),
//! and others may wait for that:
//!
//! - Work under way within an update of a slice waits for nobody: it works
//!   out itself what somebody else is at. So an update always comes to its
//!   end, and who waits for one waits for something that ends.
//! - Work within a flight (totals registered as being worked out, see
//!   [`Flight`]) waits for updates and for no other flight; work within
//!   neither may wait for both. So nobody waits in a ring: from a flight one
//!   gets to an update, and from an update nowhere.
//!
//! What work is within goes with it to the threads that do its parts
//! ([`InHand`], carried by `context::Carried`). Every wait ends when the work
//! that waits is cancelled.
//!
//! An update pays where few leaves changed and what they were is told
//! cheaply. It may take no more than half of what working the totals out
//! afresh took (see [`Upkeep`]); past that they are worked out afresh, and the
//! next few times without trying.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use super::*;
use crate::slice::{SliceEntry, SliceLeaves, Slot};

/// What the work on this thread is within that others may wait for, and
/// where what it takes is counted.
#[derive(Clone, Default)]
pub(crate) struct InHand {
    /// Totals registered as being worked out.
    flying: bool,
    /// The slices being brought up to date, the innermost first.
    updating: Option<Arc<Updating>>,
    /// Takes in the units of work done (see [`metered`]).
    meter: Option<Arc<AtomicU64>>,
    /// What the updates within one request for totals may take together
    /// beyond their own shares (see [`Upkeep`]).
    spare: Option<Arc<Budget>>,
}

struct Updating {
    slot: Slot,
    within: Option<Arc<Updating>>,
}

thread_local! {
    pub(in crate::rules) static IN_HAND: std::cell::RefCell<InHand> = const { std::cell::RefCell::new(InHand { flying: false, updating: None, meter: None, spare: None }) };
}

impl InHand {
    /// The calling thread's, for the threads that do parts of its work.
    pub(crate) fn here() -> InHand {
        IN_HAND.with_borrow(InHand::clone)
    }

    /// Has the thread work as part of this until the guard is dropped.
    pub(crate) fn installed(self) -> crate::ScopedRef<InHand> {
        crate::ScopedRef::set(&IN_HAND, self)
    }

    pub(in crate::rules) fn is_empty(&self) -> bool {
        !self.flying && self.updating.is_none() && self.meter.is_none() && self.spare.is_none()
    }

    /// One of two kinds, for the leak tests: within a flight, or within an
    /// update that is metered and has something to spare.
    #[cfg(test)]
    pub(crate) fn of_kind(n: usize) -> InHand {
        match n {
            0 => InHand { flying: true, ..InHand::default() },
            _ => InHand {
                flying: false,
                updating: Some(Arc::new(Updating { slot: Slot::default(), within: None })),
                meter: Some(Arc::default()),
                spare: Some(Budget::of(1)),
            },
        }
    }

    /// Which of the two kinds it is (`None`: nothing), and no part of the other.
    #[cfg(test)]
    pub(crate) fn kind(&self) -> Option<usize> {
        let second = [self.updating.is_some(), self.meter.is_some(), self.spare.is_some()];
        assert!(
            second == [!self.flying; 3] || second == [false; 3],
            "one work's and another's: {} {second:?}",
            self.flying
        );
        (!self.is_empty()).then_some(usize::from(!self.flying))
    }

    fn updates(&self, slot: &Slot) -> bool {
        std::iter::successors(self.updating.as_ref(), |u| u.within.as_ref()).any(|u| Arc::ptr_eq(&u.slot, slot))
    }
}

/// Has the thread work within an update of `slot` until the guard is dropped.
fn updating(slot: &Slot) -> crate::ScopedRef<InHand> {
    let here = InHand::here();
    let updating = Some(Arc::new(Updating { slot: slot.clone(), within: here.updating }));
    InHand { updating, ..here }.installed()
}

/// Runs `f`, a request for totals, with something to spare for the updates
/// within it, unless it is within another's.
pub(super) fn with_spare<R>(f: impl FnOnce() -> R) -> R {
    if IN_HAND.with_borrow(|h| h.spare.is_some()) {
        return f();
    }
    let _here = InHand { spare: Some(Budget::of(UPKEEP_SPARE)), ..InHand::here() }.installed();
    f()
}

/// Runs `f` and gives with its result the units of work it took, on this
/// thread and those that did parts of it: the rule cells its kernels worked
/// out, the cells they walked for totals, those read one by one, and the sets of
/// cells listed (see `sparsity::follows`). (Work
/// done, not time, which other programs have a part in.)
pub(super) fn metered<R>(f: impl FnOnce() -> R) -> (R, u64) {
    let metering = Metering::begin();
    let out = f();
    (out, metering.end())
}

/// [`metered`], from here until its end.
pub(in crate::rules) struct Metering {
    meter: Arc<AtomicU64>,
    here: crate::ScopedRef<InHand>,
}

impl Metering {
    pub(in crate::rules) fn begin() -> Metering {
        let meter = Arc::new(AtomicU64::new(0));
        Metering { here: InHand { meter: Some(meter.clone()), ..InHand::here() }.installed(), meter }
    }

    /// The units of work done since it began.
    pub(in crate::rules) fn end(self) -> u64 {
        drop(self.here);
        let units = self.meter.load(Relaxed);
        note_work(units);
        units
    }
}

/// Counts units of work done on this thread.
pub(in crate::rules) fn note_work(units: u64) {
    if units > 0 {
        IN_HAND.with_borrow(|h| h.meter.as_ref().map(|m| m.fetch_add(units, Relaxed)));
    }
}

/// Consolidations being worked out, by cube, structure, data stamp and
/// cells: a request for the same ones waits for the first (see
/// `consolidate_many_inner`).
pub(in crate::rules) static FLIGHTS: std::sync::LazyLock<
    parking_lot::Mutex<FxHashMap<(usize, u64, u64, u64), Arc<(parking_lot::Mutex<bool>, parking_lot::Condvar)>>>,
> = std::sync::LazyLock::new(Default::default);

/// A registered computation; dropping it lets the waiting requests go on.
/// What is computed within it neither registers nor waits for another (see
/// the module's note).
pub(in crate::rules) struct Flight((usize, u64, u64, u64), #[allow(dead_code)] crate::ScopedRef<InHand>);

impl Flight {
    /// Registers the computation, or waits for the one registered. Gives
    /// the registration (none after waiting, and none within another) and
    /// whether it waited.
    pub(in crate::rules) fn join(key: (usize, u64, u64, u64)) -> Result<(Option<Flight>, bool)> {
        let here = InHand::here();
        if here.flying || here.updating.is_some() {
            return Ok((None, false));
        }
        let running = {
            let mut flights = FLIGHTS.lock();
            match flights.get(&key) {
                Some(f) => Some(f.clone()),
                None => {
                    flights.insert(key, Arc::new((parking_lot::Mutex::new(false), parking_lot::Condvar::new())));
                    None
                }
            }
        };
        let Some(running) = running else {
            return Ok((Some(Flight(key, InHand { flying: true, ..here }.installed())), false));
        };
        let _waiting = crate::cancel::waiting_for(|| "totals another query is working out".into());
        let mut done = running.0.lock();
        while !*done {
            crate::cancel::check()?;
            running.1.wait_for(&mut done, std::time::Duration::from_millis(20));
        }
        Ok((None, true))
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        // (What the thread is within is put back by the field's guard.)
        if let Some(flight) = FLIGHTS.lock().remove(&self.0) {
            *flight.0.lock() = true;
            flight.1.notify_all();
        }
    }
}

/// What bringing kept totals up to date may cost, kept with them.
///
/// The bound: what an update does beside the work that is needed afresh too
/// (the changed leaves as they are now, and the totals they read, which are
/// kept as they are worked out and found by who works the rest out) is to
/// follow the changes to the leaves they reach, and to work those out as they
/// *were*. That may take half the units the totals
/// took afresh, and what all the updates within one request take beyond that is
/// [`UPKEEP_SPARE`] together (a total may have been cheap to work out as those it
/// reads were kept); an update that would take more is given up, and the totals are worked out afresh, in one and a half times
/// what that takes at most. After the first in vain the next write is not
/// tried at all, after the second in a row the next two, then four, up to
/// [`UPKEEP_RESTS`]: totals that every write changes by a long chain come to
/// cost what they cost afresh, and those that no longer are so are found out.
///
/// Where some cells of a wider kept slice are asked for, that is brought up to
/// date for them within their part of its cost (see [`Part`]), the changed
/// leaves as they are now counted too; more would be paid by who asked for
/// little. Given up for that, it is not in vain for
/// those who ask for all of it.
///
/// Sets of cells listed are brought up to date by the same rule (see
/// `sparsity::kept`), within what listing them took.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Upkeep {
    /// Units of work the totals took afresh (see [`metered`]).
    cost: u32,
    /// Times brought up to date since.
    updates: u16,
    /// Updates given up in a row.
    in_vain: u8,
    /// Times to be worked out afresh without trying.
    rests: u8,
}

/// Units the updates within one request for totals may take beyond half of
/// what each total took: a few milliseconds' work.
const UPKEEP_SPARE: u64 = 1 << 14;
/// Times at most that an update is not tried after some in vain.
const UPKEEP_RESTS: u8 = 32;

impl Upkeep {
    /// After the totals were worked out afresh in `units`.
    pub(super) fn afresh(self, units: u64) -> Upkeep {
        Upkeep { cost: units.min(u64::from(u32::MAX)) as u32, updates: 0, ..self }
    }

    /// Whether totals kept so are to be brought up to date (not worked out
    /// afresh, to be tried again another time).
    pub(in crate::rules) fn tries(self) -> std::result::Result<(), Upkeep> {
        match self {
            Upkeep { rests: 1.., .. } => Err(Upkeep { rests: self.rests - 1, ..self }),
            // (What is added and taken away so often is summed again.)
            _ if u32::from(self.updates) >= crate::cube::LATEST_UPDATES => Err(self),
            _ => Ok(()),
        }
    }

    pub(in crate::rules) fn given_up(self) -> Upkeep {
        let rests = 1u8.checked_shl(self.in_vain.into()).map_or(UPKEEP_RESTS, |n| n.min(UPKEEP_RESTS));
        Upkeep { in_vain: self.in_vain.saturating_add(1).min(8), rests, ..self }
    }

    /// After an update.
    fn updated(self) -> Upkeep {
        Upkeep { updates: self.updates + 1, ..self.came_through() }
    }

    /// After an update that adds no rounding: how many there were is all one.
    pub(in crate::rules) fn came_through(self) -> Upkeep {
        Upkeep { in_vain: 0, rests: 0, ..self }
    }

    /// After a set was listed again in `units`: the most that took counts (a
    /// part of it may have been kept this time).
    pub(in crate::rules) fn listed_again(self, units: u64) -> Upkeep {
        Upkeep { cost: self.cost.max(units.min(u64::from(u32::MAX)) as u32), ..self }
    }

    /// What following the changes to a set of so many cells may take: what
    /// listing it took, or goes through at least.
    pub(in crate::rules) fn set_budget(self, cells: usize) -> Arc<Budget> {
        Budget::for_cells(cells.max(self.cost as usize))
    }

    /// What an update may take, for all the totals or the part asked for.
    fn budget(self, part: Option<Part>) -> Arc<Budget> {
        let half = u64::from(self.cost) / 2;
        Arc::new(Budget {
            left: AtomicU64::new(part.map_or(half, |p| p.of(half))),
            spare: IN_HAND.with_borrow(|h| h.spare.clone()),
            out: AtomicBool::new(false),
        })
    }
}

/// How much of a wider slice is asked for, by the leaves beneath the cells
/// (summed over the cells, as for the slice's own).
#[derive(Debug, Clone, Copy)]
struct Part {
    asked: u128,
    all: u128,
}

impl Part {
    fn of(self, units: u64) -> u64 {
        let part = (u128::from(units)).saturating_mul(self.asked) / self.all.max(1);
        units.min(u64::try_from(part).unwrap_or(u64::MAX))
    }
}

/// Units of work that may still be done for one purpose, by every thread at
/// it.
pub(in crate::rules) struct Budget {
    left: AtomicU64,
    /// Where more is taken from once nothing is left.
    spare: Option<Arc<Budget>>,
    out: AtomicBool,
}

impl Budget {
    fn of(units: u64) -> Arc<Budget> {
        Arc::new(Budget { left: AtomicU64::new(units), spare: None, out: AtomicBool::new(false) })
    }

    /// For what is instead of going through so many cells.
    pub(in crate::rules) fn for_cells(cells: usize) -> Arc<Budget> {
        Budget::of((cells as u64).max(1 << 12))
    }

    /// Takes `units`; `false` once there are not as many left.
    pub(in crate::rules) fn take(&self, units: u64) -> bool {
        let taken = !self.out.load(Relaxed)
            && (self.left.try_update(Relaxed, Relaxed, |n| n.checked_sub(units)).is_ok()
                || self.spare.as_ref().is_some_and(|s| s.take_some(units)));
        if !taken {
            self.out.store(true, Relaxed);
        }
        taken
    }

    /// [`Budget::take`], after which less may still be taken.
    fn take_some(&self, units: u64) -> bool {
        self.left.try_update(Relaxed, Relaxed, |n| n.checked_sub(units)).is_ok()
    }

    /// Whether there are as many units left, none taken.
    fn covers(&self, units: u64) -> bool {
        let of = |b: &Budget| b.left.load(Relaxed);
        of(self).max(self.spare.as_deref().map_or(0, of)) >= units
    }

    /// What was done for the purpose was in vain, whatever is left.
    fn in_vain(&self) {
        self.out.store(true, Relaxed);
    }

    /// What an update that came to nothing says of those after it: nothing,
    /// where the changes could not be followed at all.
    fn verdict(&self, upkeep: Upkeep) -> Upkeep {
        if self.out.load(Relaxed) {
            upkeep.given_up()
        } else {
            upkeep
        }
    }
}

/// The totals asked for as one slice, and what they are read at.
pub(super) struct AskedFor<'a> {
    pub(super) model: &'a Model,
    pub(super) cube: &'a Cube,
    pub(super) compiled: &'a Compiled,
    pub(super) dims: &'a [Arc<Dimension>],
    pub(super) structure: u64,
    pub(super) stamp: u64,
    /// The cube's version as this thread reads it, and those of the cubes
    /// its rules read.
    pub(super) version: u64,
    pub(super) deps: &'a [u64],
}

/// What a kept slice gave.
pub(super) enum Found {
    Values(Vec<f64>),
    /// Nothing: its cells are to be worked out (and kept with this).
    Afresh(Upkeep),
    /// Nothing, after an update was tried.
    InVain(Upkeep),
}

/// An update of a slice under way: the only one of that slice, until it is
/// dropped. Its leaves are here meanwhile.
struct Update<'s> {
    slot: &'s Slot,
    version: u64,
    deps: Vec<u64>,
    leaves: Option<SliceLeaves>,
}

impl Drop for Update<'_> {
    fn drop(&mut self) {
        let mut state = self.slot.lock();
        // (Of the versions the leaves are of: another reader may have put a
        // slice worked out afresh in its place.)
        if let Some(e) = state.entry.as_mut() {
            if e.leaves.is_none() && e.version == self.version && e.deps == self.deps {
                e.leaves = self.leaves.take();
            }
        }
        self.slot.updated(state);
    }
}

/// Whether what is of `(version, deps)` is of an earlier state than `than` in
/// some cube.
fn earlier(version: u64, deps: &[u64], than: (u64, &[u64])) -> bool {
    version < than.0 || deps.iter().zip(than.1).any(|(is, kept)| is < kept)
}

/// The values of the kept slice in `slot` (its cells: `cells`) as this thread
/// reads them: as they are where nothing changed, else brought up to date by
/// this thread, or by another it waits for. `wider`: the slice holds more than
/// is asked for, which is these cells.
pub(super) fn kept_values(
    asked: &AskedFor<'_>,
    slot: &Slot,
    cells: &[&[ElementId]],
    wider: Option<&[&[ElementId]]>,
) -> Result<Found> {
    let AskedFor { cube, version, deps, .. } = *asked;
    let here = InHand::here();
    let (e, mut update) = loop {
        crate::cancel::check()?;
        let mut state = slot.lock();
        let updating = state.updating;
        let Some(e) = state.entry.as_mut() else { return Ok(Found::Afresh(Upkeep::default())) };
        if e.deps == deps && e.version == version {
            stats::bump(|s| s.slices_reused += 1);
            return Ok(Found::Values(e.values()));
        }
        // An update of this slice that came back here for some of its cells:
        // those alone are worked out, afresh. (Its other cells may be what
        // is being worked out.)
        if here.updates(slot) || wider.is_some() && !ACTIVE.with_borrow(FxHashSet::is_empty) {
            return Ok(Found::Afresh(e.upkeep));
        }
        if let Err(upkeep) = e.upkeep.tries() {
            if wider.is_some() {
                e.upkeep = upkeep;
            }
            return Ok(Found::Afresh(upkeep));
        }
        // (For a reader of an earlier version than the slice is kept at it
        // stays as it is: others bring it forward from there. Nobody is
        // waited for then, nor kept waiting.)
        let back = earlier(version, deps, (e.version, &e.deps));
        if updating && !back && here.updating.is_none() {
            stats::bump(|s| s.slices_waited += 1);
            // (Not of which cube: a user reads this of their own work, and it
            // may be one hidden from them that another cube's rules read.)
            let _waiting = crate::cancel::waiting_for(|| "totals another query is bringing up to date".into());
            while state.updating {
                slot.wait(&mut state);
                crate::cancel::check()?;
            }
            continue;
        }
        let kept = SliceEntry {
            deps: e.deps.clone(),
            version: e.version,
            sums: e.sums.clone(),
            leaves: None,
            slice: e.slice.clone(),
            upkeep: e.upkeep,
        };
        let update = (!updating && !back).then(|| Update {
            slot,
            version: e.version,
            deps: e.deps.clone(),
            leaves: e.leaves.take(),
        });
        state.updating |= update.is_some();
        break (kept, update);
    };
    let _within = updating(slot);
    if update.is_some() {
        tuning::pause_in_update();
    }
    let slice = e.slice.clone().unwrap_or_else(|| Arc::new(crate::slice::Slice::new(asked.dims, cells)));
    let part = wider.map(|some| Part {
        asked: crate::slice::combinations(asked.dims, some.iter().copied()),
        all: slice.combinations,
    });
    let brought = brought_forward(asked, &slice, &e, update.as_mut().and_then(|u| u.leaves.as_mut()), part);
    let (new, leaves_too) = match brought? {
        Ok(new) => new,
        Err(upkeep) => {
            // (Who asked for the slice puts another in its place, who asked
            // for some of its cells leaves it as it is: it may pay for those
            // who ask for more of it.)
            let mut state = slot.lock();
            let same = |k: &&mut SliceEntry| wider.is_none() && k.version == e.version && k.deps == e.deps;
            if let Some(kept) = state.entry.as_mut().filter(same) {
                kept.upkeep = upkeep;
            }
            return Ok(Found::InVain(upkeep));
        }
    };
    let values = new.values();
    if let Some(mut update) = update {
        let mut state = slot.lock();
        // (Unless a later one got there first.)
        let latest = state.entry.as_ref().is_none_or(|k| !earlier(new.version, &new.deps, (k.version, &k.deps)));
        if latest {
            let leaves = update.leaves.take().filter(|_| leaves_too);
            state.entry = Some(SliceEntry { leaves, ..new });
        }
        drop(state);
    }
    cube.rule_cache_put_many(asked.structure, asked.stamp, values.iter().zip(cells).map(|(v, t)| (*t, *v)));
    stats::bump(|s| s.slices_updated += 1);
    Ok(Found::Values(values))
}

/// Most cells a slice not kept yet is put together from totals kept one by
/// one.
const GATHERED_MOST: usize = 64;

/// The values of cells no slice is kept of, where each was read by itself
/// before and is kept so: brought up to date one by one, and kept in `slot`
/// from then on. (The totals an allocation reads are read by each leaf worked
/// out alone, and together by leaves worked out together: twenty of them that
/// one write had touched one leaf of were summed from their 1,440 leaves.)
pub(super) fn gathered(asked: &AskedFor<'_>, slot: &Slot, cells: &[&[ElementId]]) -> Result<Option<Vec<f64>>> {
    let AskedFor { model, cube, compiled, dims, structure, stamp, version, deps } = *asked;
    let kept = |c: &[ElementId]| cube.rule_latest_get(c).filter(|k| k.structure == structure);
    let there = cells.len() <= GATHERED_MOST
        && slot.lock().entry.is_none()
        && cells.iter().all(|c| kept(c).is_some_and(|k| k.upkeep.tries().is_ok()));
    if !there {
        return Ok(None);
    }
    let mut values = Vec::with_capacity(cells.len());
    for c in cells {
        let value = match cube.rule_cache_get(structure, stamp, c) {
            Some(v) => v,
            None => match updated_consolidation(model, cube, compiled, dims, c, structure, stamp)? {
                Ok(v) => v,
                Err(_) => return Ok(None),
            },
        };
        values.push(value);
    }
    let now: Vec<_> =
        cells.iter().filter_map(|c| kept(c)).filter(|k| k.version == version && *k.deps == *deps).collect();
    if now.len() == cells.len() {
        let cost = now.iter().map(|k| u64::from(k.upkeep.cost)).sum();
        let entry = SliceEntry {
            deps: deps.to_vec(),
            version,
            sums: Arc::new(now.iter().map(|k| k.sum).collect()),
            leaves: None,
            slice: Some(Arc::new(crate::slice::Slice::new(dims, cells))),
            upkeep: Upkeep::default().afresh(cost),
        };
        slot.lock().entry.get_or_insert(entry);
    }
    Ok(Some(values))
}

/// A kept slice (but for its leaves, which are in `leaves`) brought to what
/// this thread reads, and whether `leaves` came along. `Err`: it is to be
/// worked out afresh.
fn brought_forward(
    asked: &AskedFor<'_>,
    slice: &crate::slice::Slice,
    e: &SliceEntry,
    mut leaves: Option<&mut SliceLeaves>,
    part: Option<Part>,
) -> Result<std::result::Result<(SliceEntry, bool), Upkeep>> {
    let AskedFor { model, cube, compiled, dims, version, deps, .. } = *asked;
    let of = |sums: Vec<crate::value::Sum>, version: u64, deps: Vec<u64>| SliceEntry {
        deps,
        version,
        sums: Arc::new(sums),
        leaves: None,
        slice: e.slice.clone(),
        upkeep: e.upkeep.updated(),
    };
    if !e.sums.iter().all(|v| v.value().is_finite()) {
        return Ok(Err(e.upkeep));
    }
    if let Some(leaves) = leaves.as_deref_mut().filter(|_| e.deps == deps && e.version < version) {
        if let Some(sums) = update_slice(model, cube, compiled, dims, slice, e, leaves, version)? {
            return Ok(Ok((of(sums, version, deps.to_vec()), true)));
        }
    }
    // Otherwise through the dependency sets.
    let region: Region = slice.region().into_iter().map(|s| Some(Arc::new(s))).collect();
    let budget = e.upkeep.budget(part);
    let then = Then {
        version: e.version,
        deps: &e.deps,
        leaves: leaves.as_deref(),
        budget: budget.clone(),
        more: part.is_some(),
    };
    let Some(now) = leaf_differences(model, cube, compiled, dims, &region, &then)? else {
        return Ok(Err(budget.verdict(e.upkeep)));
    };
    let mut sums = slice.moving(&e.sums);
    for (leaf, new, old) in &now.differences {
        if sums.covers(leaf) {
            sums.change(leaf, *new, *old);
        }
    }
    // (A cell left too small to be told from rounding: the slice is summed
    // again.)
    let Some(sums) = sums.finish_moved() else { return Ok(Err(e.upkeep)) };
    if let Some(leaves) = leaves {
        for (leaf, new, _) in &now.differences {
            if slice.covers(leaf) {
                leaves.set(leaf, *new);
            }
        }
    }
    Ok(Ok((of(sums, now.version, now.deps), true)))
}
/// Brings a cached rule slice to `version`: re-evaluates the leaves the
/// changed cells can feed, adds their values as they are and takes away
/// their values as they were. `None` when it cannot (rules, recent changes
/// or size do not allow it, or a cell is left too small to be told from
/// rounding).
pub(super) fn update_slice(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    slice: &crate::slice::Slice,
    entry: &SliceEntry,
    leaves: &mut SliceLeaves,
    version: u64,
) -> Result<Option<Vec<crate::value::Sum>>> {
    let Some(positions) = incremental_positions(model, cube, compiled) else { return Ok(None) };
    let region = slice.region();
    let options: Vec<Vec<ElementId>> = positions.iter().map(|&p| region[p].iter().copied().collect()).collect();
    let fanout = options.iter().fold(1u128, |acc, o| acc.saturating_mul(o.len() as u128));
    if fanout > UPDATE_FANOUT {
        return Ok(None);
    }
    // Each changed cell re-evaluates up to `fanout` leaves.
    let budget = crate::slice::update_budget(leaves.len()) / fanout.max(1) as usize;
    let Some(changed) = cube.changed_cells(entry.version, version, budget.max(1)) else { return Ok(None) };
    let mut candidates: FxHashSet<Box<[ElementId]>> = FxHashSet::default();
    // (Where an element has nothing to take its place, nothing is. The
    // last position turns fastest.)
    let n = options.len();
    if options.iter().all(|o| !o.is_empty()) {
        for k in changed.keys() {
            let _ = for_each_combination(
                n,
                |d| options[n - 1 - d].len(),
                |idx| {
                    let mut leaf: Box<[ElementId]> = k.clone();
                    for (j, (&p, o)) in positions.iter().zip(&options).enumerate() {
                        leaf[p] = o[idx[n - 1 - j]];
                    }
                    candidates.insert(leaf);
                    Ok::<(), ()>(())
                },
            );
        }
    }
    let mut sums = slice.moving(&entry.sums);
    // (The kept leaf values follow only once the slice does: an update
    // given up half way leaves them as the slice's values have them.)
    let mut changed: Vec<(Box<[ElementId]>, f64)> = Vec::new();
    for leaf in candidates {
        if !sums.covers(&leaf) || Cube::classify(dims, &leaf) != CellKind::Numeric {
            continue;
        }
        let new = read(model, cube, compiled, dims, &leaf)?.0.as_number().unwrap_or(0.0);
        let old = leaves.get(&leaf);
        if !new.is_finite() || !old.is_finite() {
            return Ok(None);
        }
        if new != old {
            sums.change(&leaf, new, old);
            changed.push((leaf, new));
        }
    }
    let Some(sums) = sums.finish_moved() else { return Ok(None) };
    for (leaf, new) in changed {
        leaves.set(&leaf, new);
    }
    Ok(Some(sums))
}

/// Most leaves a consolidation is brought up to date through.
pub(in crate::rules) const LATEST_LEAVES: u128 = 1 << 16;

/// The cells of a cube changed between two versions (as a set, with their
/// values as they were), from its change log.
pub(in crate::rules) fn changes_between(
    cube: &Cube,
    from: u64,
    to: u64,
    arity: usize,
) -> Option<(KeySet, Arc<crate::store::Overlay>)> {
    // (From a later version: the cells as they are then, for a reader of
    // an earlier version than what is kept.)
    let changed = if from <= to {
        cube.changed_cells(from, to, crate::cube::LATEST_CHANGES)?
    } else {
        cube.changed_cells_ahead(to, from, crate::cube::LATEST_CHANGES)?
    };
    let mut flat = Vec::with_capacity(changed.len() * arity);
    let mut before = crate::store::Overlay::default();
    for (k, old) in changed {
        flat.extend_from_slice(&k);
        before.insert(k, CellValue::Number(old));
    }
    Some((KeySet::from_flat(arity, flat), Arc::new(before)))
}

/// What leaves are compared with: the versions kept totals are of.
pub(in crate::rules) struct Then<'a> {
    pub(in crate::rules) version: u64,
    /// Of the cubes the rules lead to.
    pub(in crate::rules) deps: &'a [u64],
    /// The leaves as they were, where they are all known.
    pub(in crate::rules) leaves: Option<&'a SliceLeaves>,
    /// What working out the others may take.
    pub(in crate::rules) budget: Arc<Budget>,
    /// Working the leaves out as they are counts too: they are more than is
    /// asked for, and would not all be worked out otherwise.
    pub(in crate::rules) more: bool,
}

/// The leaves that are not as they were (each: now, then), and the versions
/// they are now of.
pub(in crate::rules) struct Now {
    pub(in crate::rules) version: u64,
    pub(in crate::rules) deps: Vec<u64>,
    pub(in crate::rules) differences: Vec<(Box<[ElementId]>, f64, f64)>,
}

/// The leaves of a region whose values may have changed since a version (of
/// the cube) and versions (of the cubes its rules lead to), each with its
/// difference (now minus then): the cells changed since are followed
/// through what the statements read, in every cube they lead to, and the
/// leaves reached are evaluated by kernels as they are and as they were
/// (each leaf with its value now and then).
/// Gives the versions read now. `None` when the changes cannot be
/// followed (logs, limits, a kernel that cannot evaluate a leaf, an error
/// cell on either side), something was written meanwhile, or what the leaves
/// were takes more than `then.budget` to work out.
pub(in crate::rules) fn leaf_differences(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    region: &Region,
    then: &Then<'_>,
) -> Result<Option<Now>> {
    let (then_version, then_deps) = (then.version, then.deps);
    if !reads_here(model, cube, Some(compiled)) {
        return Ok(None);
    }
    let Some(reach) = reach(model, cube, compiled) else { return Ok(None) };
    let deps = dependency_versions(model, cube, compiled);
    // (Then may be later than now, for the cube or a cube its rules read:
    // this thread reads an earlier version than what is kept is of.)
    if then_deps.len() != deps.len() {
        return Ok(None);
    }
    // (Its stamp before any cell is read: see `evaluate_leaves`.)
    let keep = Keeping::new(model, cube, compiled);
    let (version, now) = cube.detached_view_at();
    if now.has_overlay() {
        return Ok(None);
    }
    let mut sources = kernel_sources(model, cube, compiled);
    if dependency_versions(model, cube, compiled) != deps {
        // Written meanwhile: the sources' cells and versions would not match.
        return Ok(None);
    }
    // The cells changed since, per cube, and their values then.
    let mut added: FxHashMap<usize, Arc<KeySet>> = FxHashMap::default();
    let mut before: Arc<crate::store::Overlay> = Arc::default();
    if then_version != version {
        let Some((set, was)) = changes_between(cube, then_version, version, dims.len()) else { return Ok(None) };
        added.insert(cube.instance() as usize, Arc::new(set));
        before = was;
    }
    // Each source's versions then (its own and those of the cubes its
    // rules read, from those this cube's rules lead to): the totals of a
    // source read as they were are taken from what it keeps by them.
    let then_of = |name: &str| reach.cubes.iter().position(|n| names_equal(n, name)).map(|i| then_deps[i]);
    for src in sources.iter_mut() {
        let Some(compiled) = src.compiled.as_deref().and_then(|c| c.as_ref().ok()) else { continue };
        let Some(own) = then_of(src.cube.name()) else { continue };
        let read = super::deps::reach(model, &src.cube, compiled)
            .and_then(|r| r.cubes.iter().map(|n| then_of(n)).collect::<Option<Vec<u64>>>());
        src.then = read.map(|d| (own, d));
    }
    for (name, (was, is)) in reach.cubes.iter().zip(then_deps.iter().zip(&deps)) {
        if was == is {
            continue;
        }
        let Some(src) = sources.iter_mut().find(|s| names_equal(s.cube.name(), name)) else {
            return Ok(None);
        };
        let Some((set, cells)) = changes_between(&src.cube, *was, *is, src.dims.len()) else { return Ok(None) };
        let set = Arc::new(set);
        added.insert(src.cube.instance() as usize, set.clone());
        src.changed = Some(set);
        src.before = Some(cells);
    }
    if added.is_empty() {
        return Ok(Some(Now { version, deps, differences: Vec::new() }));
    }
    let read = Read { model, cube, compiled, dims, region, now: &now, sources: &sources, before: &before };
    let started = std::time::Instant::now();
    let Some(differences) = moved_leaves(&read, added, then, keep.as_ref())? else {
        if stats::tracing() {
            crate::diag!("[update] {}: in vain, {:?}", cube.name(), started.elapsed());
        }
        // (Not where it stopped as the query was cancelled: a kernel that
        // cannot read a total says no more than that. Booked as in vain, the
        // next queries worked totals out afresh for somebody else's.)
        crate::cancel::check()?;
        then.budget.in_vain();
        return Ok(None);
    };
    Ok(Some(Now { version, deps, differences }))
}

/// The last value computed for a consolidation, brought up to date through
/// `leaf_differences`. `Err`: there is no such value, the changes cannot be
/// followed, or that does not pay; the total is to be worked out afresh, and
/// kept with this.
pub(super) fn updated_consolidation(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    coords: &[ElementId],
    structure: u64,
    stamp: u64,
) -> Result<std::result::Result<f64, Upkeep>> {
    use crate::cube::{leaf_weight, RuleLatest};
    let known = cube.rule_latest_get(coords).filter(|k| k.structure == structure);
    let Some(known) = known else { return Ok(Err(Upkeep::default())) };
    if let Err(upkeep) = known.upkeep.tries() {
        return Ok(Err(upkeep));
    }
    if !known.sum.value().is_finite() {
        return Ok(Err(known.upkeep));
    }
    let weights: Vec<crate::dimension::LeafWeights> =
        dims.iter().zip(coords).map(|(d, &c)| d.leaf_weights(c)).collect();
    let region: Region =
        weights.iter().map(|w| Some(Arc::new(w.iter().map(|(e, _)| e).collect::<FxHashSet<_>>()))).collect();
    let budget = known.upkeep.budget(None);
    let then = Then { version: known.version, deps: &known.deps, leaves: None, budget: budget.clone(), more: false };
    let Some(now) = leaf_differences(model, cube, compiled, dims, &region, &then)? else {
        return Ok(Err(budget.verdict(known.upkeep)));
    };
    // Each changed leaf's term as it is now is added and its term as it
    // was taken away (value times weight, as `consolidate_leaves` adds
    // them), not their difference: see `Sums::change`.
    let mut sum = known.sum;
    let mut moved = 0.0;
    for (leaf, new, old) in &now.differences {
        let w = leaf_weight(&weights, leaf).unwrap_or(0.0);
        let (is, was) = (new * w, old * w);
        sum.add(is);
        sum.add(-was);
        moved += is.abs() + was.abs();
    }
    // (Left too small to be told from rounding: summed from the leaves.)
    let Some(value) = sum.settled(moved) else { return Ok(Err(known.upkeep)) };
    stats::bump(|s| s.values_updated += 1);
    cube.rule_cache_put(structure, stamp, coords, value);
    let sum = sum.normalized();
    let (version, deps, upkeep) = (now.version, now.deps.into(), known.upkeep.updated());
    cube.rule_latest_put(coords, RuleLatest { structure, version, deps, sum, upkeep });
    Ok(Ok(value))
}

/// What `leaf_differences` works leaves out from: the cube's cells as they
/// are, those of the cubes its rules lead to, and what was written over since.
struct Read<'a> {
    model: &'a Model,
    cube: &'a Cube,
    compiled: &'a Compiled,
    dims: &'a [Arc<Dimension>],
    region: &'a Region,
    now: &'a crate::store::DetachedView,
    sources: &'a [KernelSource],
    before: &'a Arc<crate::store::Overlay>,
}

/// The part of `leaf_differences` that costs: the leaves the cells `added`
/// lead to, listed and worked out as they were and as they are. `None`: that
/// was in vain.
#[allow(clippy::type_complexity)]
fn moved_leaves(
    read: &Read<'_>,
    added: FxHashMap<usize, Arc<KeySet>>,
    then: &Then<'_>,
    keep: Option<&Keeping>,
) -> Result<Option<Vec<(Box<[ElementId]>, f64, f64)>>> {
    let Read { model, cube, compiled, dims, region, now, sources, before } = *read;
    let started = std::time::Instant::now();
    // The leaves of the region whose values may have changed.
    let (leaves, failed) =
        in_delta(added, true, &then.budget, || nonzero_keys(model, cube, Some(compiled), dims, region, 0, true));
    let Some(leaves) = leaves? else { return Ok(None) };
    if failed || !leaves.boxes().is_empty() || leaves.cells() > LATEST_LEAVES {
        return Ok(None);
    }
    let listed = started.elapsed();
    if leaves.is_empty() {
        return Ok(Some(Vec::new()));
    }
    if then.more && !then.budget.take(leaves.len() as u64) {
        return Ok(None);
    }
    // As they were first: where they were kept, those are gone once one
    // is kept as it is now; and a large total read as it is is brought up
    // to date in what the cube keeps, and the value kept for the version
    // before, which the leaf as it was reads, is gone.
    let mut old = vec![f64::from_bits(VALUE_UNSET); leaves.len()];
    match then.leaves {
        Some(kept) => leaves.iter().zip(&mut old).for_each(|(leaf, old)| *old = kept.get(&leaf)),
        None => {
            let kept = Keeping::of_then(cube, rules_structure(model, cube, compiled), then.version, then.deps);
            if let Some(kept) = kept {
                kept.fill(&leaves, 0..leaves.len(), &|_| true, &mut old);
            }
        }
    }
    let unknown = old.iter().filter(|v| v.to_bits() == VALUE_UNSET).count();
    stats::bump(|s| s.leaves_as_they_were += unknown as u64);
    if !then.budget.covers(unknown as u64) {
        return Ok(None);
    }
    let tables = KernelSet::new(model, cube, compiled, dims, now, sources, None);
    if keep.is_some() {
        tables.tables[0].leaves_kept.store(true, Relaxed);
    }
    let tables_before = KernelSet::new(model, cube, compiled, dims, now, sources, Some(before));
    let tables_before = tables_before.within(&then.budget);
    // (Totals nothing was written under are left for after: see
    // `Kernel::unchanged_total`.)
    let was = Kernels::deferring(&tables_before, true);
    let mut waiting = false;
    if unknown >= tuning::kernel_parallel_cells() {
        let cell = |kernel: &Kernels<'_>, i: usize| kernel.leaf(&leaves.key(i), 0);
        leaf_rounds(compiled, dims, &tables_before, &leaves, 0..leaves.len(), &mut old, &cell);
        if old.iter().any(|v| v.to_bits() == VALUE_NONE) {
            return Ok(None);
        }
        waiting = old.iter().any(|v| v.to_bits() == VALUE_UNSET);
    } else if unknown > 0 {
        for (n, (leaf, old)) in leaves.iter().zip(old.iter_mut()).enumerate() {
            if old.to_bits() != VALUE_UNSET {
                continue;
            }
            crate::cancel::check_every(n, 256)?;
            was.deferred.set(false);
            match was.leaf(&leaf, 0) {
                Some(v) => *old = v,
                None if was.deferred.get() => waiting = true,
                None => return Ok(None),
            }
        }
    }
    let were = started.elapsed();
    // As they are: the totals of other cubes the leaves read are read
    // together, as for a slice summed afresh, and the leaves are kept as
    // that slice's are.
    let mut new = Vec::new();
    let every = 0..leaves.len();
    leaf_values(model, cube, compiled, dims, Some(&tables), &leaves, every, &|_| true, keep, &mut new)?;
    if waiting {
        let now = Kernels { slice_totals: true, ..Kernels::new(&tables) };
        let was = Kernels { now: Some(&now), ..Kernels::new(&tables_before) }.with_totals_of(&was);
        for (leaf, old) in leaves.iter().zip(old.iter_mut()) {
            if old.to_bits() == VALUE_UNSET {
                let Some(v) = was.leaf(&leaf, 0) else { return Ok(None) };
                *old = v;
            }
        }
    }
    if stats::tracing() {
        crate::diag!(
            "[update] {}: {} leaves listed {listed:?}, {unknown} of them as they were {:?}, all {:?}",
            cube.name(),
            leaves.len(),
            were - listed,
            started.elapsed()
        );
    }
    let mut differences = Vec::new();
    for ((leaf, new), old) in leaves.iter().zip(new).zip(old) {
        if !new.is_finite() || !old.is_finite() {
            return Ok(None);
        }
        if new != old {
            differences.push(((*leaf).into(), new, old));
        }
    }
    Ok(Some(differences))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keys no other test's flights have.
    fn key(n: u64) -> (usize, u64, u64, u64) {
        (usize::MAX - 1, 0, 0, n)
    }

    /// The parts of a flight's work on other threads wait for no other flight,
    /// as the thread that has it does not: two flights whose parts need each
    /// other's totals waited for one another.
    #[test]
    fn a_part_of_a_flights_work_waits_for_no_other_flight() {
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            for (mine, other) in [(1, 2), (2, 1)] {
                let start = &start;
                s.spawn(move || {
                    let token = crate::cancel::Token::new();
                    let _token = crate::cancel::installed(Some(token.clone()));
                    let (flight, _) = Flight::join(key(mine)).unwrap();
                    assert!(flight.is_some());
                    start.wait();
                    let (tell, told) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        // (Ends the test where they wait.)
                        if told.recv_timeout(std::time::Duration::from_secs(20)).is_err() {
                            token.cancel();
                        }
                    });
                    let joined = crate::par::scope(|p| {
                        let part =
                            crate::par::spawn(p, || Flight::join(key(other)).map(|(f, waited)| (f.is_some(), waited)));
                        part.join().unwrap()
                    });
                    let _ = tell.send(());
                    assert_eq!(joined.expect("not cancelled as it waited"), (false, false));
                    start.wait();
                });
            }
        });
    }

    /// Work within an update waits for neither a flight nor an update; within
    /// a flight, for no flight. Who waits for a flight stops when cancelled.
    #[test]
    fn who_is_waited_for_waits_for_nobody_and_waits_end_when_cancelled() {
        let (held, _) = Flight::join(key(3)).unwrap();
        assert!(held.is_some());
        let slot = Slot::default();
        std::thread::scope(|s| {
            s.spawn(|| {
                let _within = updating(&slot);
                assert!(InHand::here().updates(&slot) && !InHand::here().updates(&Slot::default()));
                let (flight, waited) = Flight::join(key(3)).unwrap();
                assert!(flight.is_none() && !waited);
            });
            s.spawn(|| {
                let token = crate::cancel::Token::new();
                let _token = crate::cancel::installed(Some(token.clone()));
                s.spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    token.cancel();
                });
                assert!(matches!(Flight::join(key(3)), Err(Error::Cancelled)));
            });
        });
        assert!(IN_HAND.with_borrow(|h| h.flying));
        drop(held);
        assert!(IN_HAND.with_borrow(InHand::is_empty));
    }

    /// Updates in vain are not tried the next time, then twice, four times and
    /// so on; one that comes through is tried again every time.
    #[test]
    fn updates_in_vain_are_tried_ever_more_seldom() {
        let mut kept = Upkeep::default().afresh(1000);
        for rests in [1, 2, 4, 8, 16, 32, 32] {
            assert!(kept.tries().is_ok());
            kept = kept.given_up().afresh(1000);
            for _ in 0..rests {
                kept = kept.tries().unwrap_err().afresh(1000);
            }
        }
        assert!(kept.tries().is_ok());
        let kept = kept.updated().given_up();
        assert_eq!((kept.in_vain, kept.rests, kept.updates), (1, 1, 1));
        let old = Upkeep { updates: crate::cube::LATEST_UPDATES as u16, ..Upkeep::default() };
        assert!(old.tries().is_err());
        assert!(old.tries().unwrap_err().afresh(5).tries().is_ok());
    }

    /// An update may take half of what the totals took, and what the request
    /// has to spare, which its updates have together.
    #[test]
    fn a_budget_is_half_the_cost_and_what_is_spare() {
        with_spare(|| {
            let budget = Upkeep::default().afresh(1000).budget(None);
            assert!(budget.take(500), "half of it");
            assert!(budget.take(UPKEEP_SPARE - 100), "what is spare");
            assert!(!budget.take(200));
            assert!(!budget.take(1), "out is out");
            assert_eq!(budget.verdict(Upkeep::default()).in_vain, 1);
            let next = with_spare(|| Upkeep::default().budget(None));
            assert!(!next.covers(200) && next.take(100) && !next.take(1));
        });
        assert!(IN_HAND.with_borrow(InHand::is_empty));
        assert_eq!(Budget::of(0).verdict(Upkeep::default()).in_vain, 0);
        // (Of a slice, the part of it asked for.)
        let of = |asked, all| Upkeep::default().afresh(1000).budget(Some(Part { asked, all })).left.load(Relaxed);
        assert_eq!((of(1, 100), of(1, 1), of(3, 1), of(5, 0)), (5, 500, 500, 500));
        assert_eq!(Upkeep::default().set_budget(5000).left.load(Relaxed), 5000);
        assert_eq!(Upkeep::default().listed_again(9000).listed_again(10).set_budget(5000).left.load(Relaxed), 9000);
    }
}
