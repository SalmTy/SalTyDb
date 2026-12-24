//! Which cells a sandbox changed as a query read it, for a reader who asks
//! later: a cellset's `Updateable` says so of each cell (0x10), and most
//! queries show values alone.
//!
//! Working it out goes through every changed cell of the cube, so it is
//! left to the first reader of the property, and the answer is that of the
//! query's moment whatever has been written into the sandbox or the base
//! since. Nothing of the sandbox or of the base is held for that: while
//! the overlay the query read is there it is asked; when it goes, and
//! someone may still ask, what is kept is the difference to the overlay
//! after it (the cells that became changed or stopped being), each state's
//! once however many cellsets are of it. A cell written again to another
//! value makes no difference. Where there is no overlay after it (the
//! sandbox was discarded, published or deleted) the changed cells are
//! listed, their ids alone. With the last cellset that may ask, all of it
//! goes.

use std::sync::{Arc, Weak};

use parking_lot::{Condvar, Mutex};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::cube::Cube;
use crate::dimension::{Dimension, ElementId};
use crate::store::{CellStore, Overlay};

/// Cells of one cube, their ids one after another.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Keys {
    arity: usize,
    ids: Vec<ElementId>,
}

impl Keys {
    pub(crate) fn of<'a>(keys: impl Iterator<Item = &'a [ElementId]>) -> Keys {
        let mut out = Keys::default();
        for k in keys {
            out.arity = k.len();
            out.ids.extend_from_slice(k);
        }
        out.ids.shrink_to_fit();
        out
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &[ElementId]> {
        self.ids.chunks_exact(self.arity.max(1))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// The cells in one of the two and not in the other.
    fn differing(&self, other: &Keys) -> Keys {
        let (a, b): (FxHashSet<&[ElementId]>, FxHashSet<&[ElementId]>) =
            (self.iter().collect(), other.iter().collect());
        Keys::of(a.symmetric_difference(&b).copied())
    }
}

/// The cells `cells`, written over `base`, hold otherwise than it, each
/// once. A cell written back to the base's value is not one (the reference
/// server marks it so), nor one the base has come to hold since it was
/// written.
pub(crate) fn changed(cells: &Overlay, base: &CellStore) -> Keys {
    note_walk();
    let numbers = cells.numbers().filter(|(k, n)| base.get_number(k) != *n).map(|(k, _)| k);
    let texts = cells.texts().filter(|(k, t)| base.get_text(k) != *t).map(|(k, _)| k);
    Keys::of(numbers.chain(texts))
}

/// Whether [`changed`] has the cell at `k`.
fn is_changed(cells: &Overlay, base: &CellStore, k: &[ElementId]) -> bool {
    match cells.is_text(k) {
        true => cells.text(k).is_some_and(|t| base.get_text(k) != t),
        false => cells.number(k).is_some_and(|n| base.get_number(k) != n),
    }
}

/// The cells a sandbox had changed in a cube at one moment.
#[derive(Debug)]
pub struct ChangesAsOf {
    state: Mutex<State>,
    /// Told when `state` can be read again.
    settled: Condvar,
}

#[derive(Debug)]
enum State {
    /// Those of this overlay. (While the last of it goes its cells are
    /// being listed.)
    Overlay(Weak<Cube>),
    /// A write is on its way from this moment to the next.
    Moving,
    /// Those of the moment after it, but for these cells: each is changed
    /// in one of the two.
    Before(Arc<ChangesAsOf>, Keys),
    Listed(Arc<Keys>),
    /// The overlay went and nobody was there who could ask.
    Gone,
}

impl ChangesAsOf {
    /// Those of an overlay cube (being made).
    pub(crate) fn of(cube: Weak<Cube>) -> ChangesAsOf {
        ChangesAsOf { state: Mutex::new(State::Overlay(cube)), settled: Condvar::new() }
    }

    fn set(&self, state: State) {
        // (What was there goes without the lock: it may be the last of a
        // list, or of other moments.)
        let before = std::mem::replace(&mut *self.state.lock(), state);
        self.settled.notify_all();
        drop(before);
    }

    /// An overlay these are of goes: its cells are listed where anyone may
    /// still ask. (`self` is the cube's own hold of them: whoever else has
    /// one took it while the cube was there.)
    pub(crate) fn overlay_goes(self: &Arc<Self>, cube: &Cube) {
        {
            let mut state = self.state.lock();
            if !matches!(&*state, State::Overlay(of) if std::ptr::eq(of.as_ptr(), cube)) {
                return;
            }
            if Arc::strong_count(self) == 1 {
                *state = State::Gone;
                return;
            }
        }
        self.set(State::Listed(Arc::new(cube.sandbox_changes())));
    }

    /// The cells (`None`: nobody could ask any more).
    fn cells(self: &Arc<Self>) -> Option<Arc<Keys>> {
        // (Those changed in one of this moment and the one looked at.)
        let mut other: FxHashSet<Box<[ElementId]>> = FxHashSet::default();
        let mut at = self.clone();
        let there = 'moments: loop {
            let next = {
                let mut state = at.state.lock();
                loop {
                    match &*state {
                        State::Overlay(cube) => {
                            if let Some(cube) = cube.upgrade() {
                                // (Without the lock: this may come to be
                                // the last hold of the cube.)
                                drop(state);
                                break 'moments Arc::new(cube.sandbox_changes());
                            }
                        }
                        State::Moving => {}
                        State::Before(next, keys) => {
                            for k in keys.iter() {
                                if !other.remove(k) {
                                    other.insert(k.into());
                                }
                            }
                            break next.clone();
                        }
                        State::Listed(keys) => break 'moments keys.clone(),
                        State::Gone => return None,
                    }
                    at.settled.wait(&mut state);
                }
            };
            at = next;
        };
        if other.is_empty() {
            return Some(there);
        }
        let mut out = Keys { arity: there.arity, ids: Vec::with_capacity(there.ids.len()) };
        for k in there.iter() {
            if !other.remove(k) {
                out.ids.extend_from_slice(k);
            }
        }
        for k in &other {
            out.arity = k.len();
            out.ids.extend_from_slice(k);
        }
        Some(Arc::new(out))
    }

    /// Marks the cells of a result read at that moment that the sandbox
    /// had changed (see [`crate::mdx::CellView::changed`]), as the
    /// reference server marks them: a cell written there to other than the
    /// base's value, and a consolidation with such a leaf beneath it in
    /// every dimension (a string cell is not a total of others). `dims`
    /// are the cube's dimensions as the query had them.
    pub fn mark(self: &Arc<Self>, dims: &[Arc<Dimension>], cells: &mut crate::mdx::Cells) {
        if let Some(changed) = self.cells() {
            super::mark_changed(dims, &changed, cells);
        }
    }

    /// The cells kept for those who may still ask (tests): of this moment
    /// and of those after it.
    #[cfg(test)]
    fn held(&self) -> usize {
        match &*self.state.lock() {
            State::Before(next, keys) => keys.iter().count() + next.held(),
            State::Listed(keys) => keys.iter().count(),
            _ => 0,
        }
    }
}

impl Drop for ChangesAsOf {
    /// The moments after it that nobody else holds go one after another
    /// (each inside the one before, a long run of writes ran out of stack).
    fn drop(&mut self) {
        let next = |of: &mut ChangesAsOf| match std::mem::replace(of.state.get_mut(), State::Gone) {
            State::Before(next, _) => Some(next),
            _ => None,
        };
        let mut after = next(self);
        while let Some(mut gone) = after.and_then(Arc::into_inner) {
            after = next(&mut gone);
        }
    }
}

/// An overlay's cells and the base they are written over.
#[derive(Clone, Copy)]
pub(super) struct Over<'a> {
    pub(super) cells: &'a Arc<Overlay>,
    pub(super) base: &'a Arc<CellStore>,
}

/// The overlay cube of `new` over the cube `base`, after the moment `last`
/// where anyone may still ask about that: `differ` gives the cells changed
/// in one of the two and not in the other (`None`: they are found by going
/// through both).
pub(super) fn overlay_after(
    last: Option<Arc<ChangesAsOf>>,
    base: &Arc<Cube>,
    new: Over<'_>,
    differ: impl FnOnce() -> Option<Keys>,
) -> Arc<Cube> {
    let make = |of| Cube::sandbox_overlay(base, new.base.clone(), new.cells.clone(), of);
    let Some(last) = last else { return make(None) };
    let Some(keys) = differ().or_else(|| Some(last.cells()?.differing(&changed(new.cells, new.base)))) else {
        return make(None);
    };
    if keys.is_empty() {
        // The same cells are changed: it is the same moment still.
        let cube = make(Some(last.clone()));
        last.set(State::Overlay(Arc::downgrade(&cube)));
        return cube;
    }
    let cube = make(None);
    if let Some(next) = cube.sandbox_state() {
        last.set(State::Before(next.clone(), keys));
    }
    cube
}

/// The cells a change of the base from version `from` to `to` made changed
/// or unchanged under the same sandbox cells, from the cube's list of
/// recent changes (`None`: it does not go back that far, or there are more
/// than the sandbox has).
pub(super) fn moved_with_base(base: &Cube, (from, to): (u64, u64), old: Over<'_>, new: Over<'_>) -> Option<Keys> {
    if !Arc::ptr_eq(old.cells, new.cells) {
        return None;
    }
    let written = base.changed_cells(from, to, old.cells.len())?;
    Some(Keys::of(
        written
            .keys()
            .map(|k| &**k)
            .filter(|k| is_changed(old.cells, old.base, k) != is_changed(new.cells, new.base, k)),
    ))
}

/// A write on its way into a sandbox whose moment before it someone may
/// still ask about.
pub(super) struct Leaving<'a> {
    from: Arc<ChangesAsOf>,
    /// The cells the write names, and whether each was changed before.
    was: FxHashMap<&'a [ElementId], bool>,
}

impl<'a> Leaving<'a> {
    /// Before the cells at `keys` are written over those of `cube`, which
    /// is let go of (so that they are written in place).
    pub(super) fn begin(cube: Arc<Cube>, old: Over<'_>, keys: impl Iterator<Item = &'a [ElementId]>) -> Option<Self> {
        let from = cube.sandbox_state().filter(|s| Arc::strong_count(s) > 1)?.clone();
        let was = keys.map(|k| (k, is_changed(old.cells, old.base, k))).collect();
        from.set(State::Moving);
        Some(Leaving { from, was })
    }

    /// The overlay cube once they are written.
    pub(super) fn arrive(self, base: &Arc<Cube>, new: Over<'_>) -> Arc<Cube> {
        let Leaving { from, was } = self;
        let differ = || {
            Some(Keys::of(was.iter().filter(|(k, was)| is_changed(new.cells, new.base, k) != **was).map(|(k, _)| *k)))
        };
        overlay_after(Some(from), base, new, differ)
    }
}

#[cfg(test)]
thread_local! {
    /// Times every changed cell of a cube was gone through (tests).
    pub(super) static WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline]
fn note_walk() {
    #[cfg(test)]
    WALKS.with(|c| c.set(c.get() + 1));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{CellWrite, LockTarget};
    use crate::{CellValue, Database, DatabaseConfig, ElementType, Op};

    const OWNER: &str = "ann";

    /// Cube Hold of Bay (`n` numbers, bT over the first two) and Tag (a
    /// number, a string), and a sandbox of it.
    fn db(n: usize) -> (tempfile::TempDir, Arc<Database>) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = DatabaseConfig::in_dir("S", dir.path());
        config.storage.sync_mode = crate::config::SyncMode::Never;
        let db = Database::open(config).unwrap();
        let element = |dimension: &str, name: String, element_type| Op::AddElement {
            dimension: dimension.into(),
            hierarchy: String::new(),
            name,
            element_type,
        };
        let mut ops = vec![Op::CreateDimension { name: "Bay".into() }, Op::CreateDimension { name: "Tag".into() }];
        ops.extend((0..n).map(|i| element("Bay", format!("b{i}"), ElementType::Numeric)));
        ops.push(element("Bay", "bT".into(), ElementType::Consolidated));
        for child in ["b0", "b1"] {
            ops.push(Op::AddEdge {
                dimension: "Bay".into(),
                hierarchy: String::new(),
                parent: "bT".into(),
                child: child.into(),
                weight: 1.0,
            });
        }
        ops.push(element("Tag", "load".into(), ElementType::Numeric));
        ops.push(element("Tag", "note".into(), ElementType::String));
        ops.push(Op::CreateCube { name: "Hold".into(), dimensions: vec!["Bay".into(), "Tag".into()] });
        ops.push(Op::CreateSandbox { owner: OWNER.into(), name: "plan".into() });
        db.execute(ops).unwrap();
        (dir, db)
    }

    /// Cell (bay, load) or, of a text, (bay, note).
    fn cell(bay: usize, value: CellValue) -> CellWrite {
        let tag = u32::from(matches!(value, CellValue::String(_)));
        CellWrite { coords: vec![bay as ElementId, tag], value }
    }

    fn number(bay: usize, x: f64) -> CellWrite {
        cell(bay, CellValue::Number(x))
    }

    fn write(db: &Database, cells: Vec<CellWrite>) {
        db.execute(vec![Op::SandboxWrite { owner: OWNER.into(), name: "plan".into(), cube: "Hold".into(), cells }])
            .unwrap();
    }

    fn write_base(db: &Database, cells: Vec<CellWrite>) {
        db.execute(vec![Op::WriteCells { cube: "Hold".into(), cells }]).unwrap();
    }

    /// The cube as a query through the sandbox has it now.
    fn read(db: &Database) -> Arc<Cube> {
        let model = db.model();
        let seen = model.sandbox(OWNER, "plan").unwrap().view(&model);
        seen.cube("Hold").unwrap().clone()
    }

    /// What a cellset of a query run now keeps.
    fn ask_later(db: &Database) -> Arc<ChangesAsOf> {
        read(db).sandbox_state().expect("an overlay").clone()
    }

    fn sorted(keys: &Keys) -> Vec<Vec<ElementId>> {
        let mut out: Vec<Vec<ElementId>> = keys.iter().map(<[ElementId]>::to_vec).collect();
        out.sort_unstable();
        out
    }

    fn walks() -> usize {
        WALKS.with(std::cell::Cell::get)
    }

    /// Whatever is written, discarded, published, locked or edited after a
    /// query, what it kept gives the cells changed as it read them, when
    /// asked at any time later and in any order.
    #[test]
    fn the_cells_changed_are_those_of_the_moment_asked_about() {
        let (_dir, db) = db(12);
        let mut seed = 99u64;
        let mut draw = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % n
        };
        let (mut kept, mut asked): (Vec<(Arc<ChangesAsOf>, Vec<Vec<ElementId>>, usize)>, usize) = (Vec::new(), 0);
        let (mut locked, mut kinds, mut done) = (false, [0usize; 9], 0);
        // (A write at a locked cell or one of a rule is refused.)
        let mut run = |op: Op| done += usize::from(db.execute(vec![op]).is_ok());
        let sandbox = |cells| Op::SandboxWrite { owner: OWNER.into(), name: "plan".into(), cube: "Hold".into(), cells };
        let base = |cells| Op::WriteCells { cube: "Hold".into(), cells };
        for step in 0..1500 {
            let kind = match draw(40) {
                0..=17 => 0,
                18..=25 => 1,
                26..=29 => 2,
                30..=32 => 3,
                33 => 4,
                34 => 5,
                35 | 36 => 6,
                37 => 7,
                _ => 8,
            };
            kinds[kind] += 1;
            let some = |draw: &mut dyn FnMut(usize) -> usize| -> Vec<CellWrite> {
                (0..1 + draw(4)).map(|_| number(draw(12), draw(3) as f64)).collect()
            };
            match kind {
                0 => run(sandbox(some(&mut draw))),
                1 => run(base(some(&mut draw))),
                2 => run(sandbox(vec![cell(draw(12), CellValue::String(["", "x", "y"][draw(3)].into()))])),
                3 => run(base(vec![cell(draw(12), CellValue::String(["", "x", "y"][draw(3)].into()))])),
                4 => {
                    let at_revision = None;
                    run(Op::DiscardSandbox { owner: OWNER.into(), name: "plan".into(), at_revision });
                }
                5 => {
                    let at_revision = None;
                    run(Op::PublishSandbox { owner: OWNER.into(), name: "plan".into(), at_revision });
                }
                6 => {
                    // (A sandbox read in a locked model is fitted to it.)
                    locked = !locked;
                    let target = LockTarget::Element { dimension: "Bay".into(), element: "b3".into() };
                    db.execute(vec![Op::SetLock { target, owner: locked.then(|| "bob".into()) }]).unwrap();
                }
                7 => {
                    // (A rule takes cells out of the sandbox for good.)
                    let rules = draw(2).eq(&0).then(|| "['b5','load'] = N: 4;".to_string());
                    db.execute(vec![Op::SetRules { cube: "Hold".into(), rules }]).unwrap();
                }
                _ => {
                    // One asked now, one that asks no more.
                    if !kept.is_empty() {
                        let (state, want, of) = kept.swap_remove(draw(kept.len()));
                        assert_eq!(sorted(&state.cells().unwrap()), want, "of step {of}, asked at step {step}");
                        asked += 1;
                    }
                    if !kept.is_empty() {
                        kept.swap_remove(draw(kept.len()));
                    }
                }
            }
            if draw(3) > 0 {
                let cube = read(&db);
                if let Some(state) = cube.sandbox_state() {
                    let want = sorted(&cube.sandbox_changes());
                    if draw(2) == 0 {
                        kept.push((state.clone(), want, step));
                    }
                }
            }
        }
        assert!(done > 1000, "{done} changes");
        assert!(kinds.iter().all(|k| *k > 5) && asked > 40 && kept.len() > 50, "{kinds:?} {asked} {}", kept.len());
        drop(db);
        for (state, want, of) in kept {
            assert_eq!(sorted(&state.cells().unwrap()), want, "of step {of}, asked last");
        }
    }

    /// While someone may still ask, neither reads nor writes of the sandbox
    /// nor writes of numbers of the base go through its changed cells, and
    /// what is kept is the cells that came to be changed or stopped being,
    /// not the sandbox: nothing for a changed cell written again.
    #[test]
    fn keeping_the_moment_costs_what_changes_after_it() {
        let (_dir, db) = db(3000);
        write(&db, (0..2000).map(|b| number(b, 5.0)).collect());
        // (The cube's changes are listed once something asked for them.)
        let first = ask_later(&db);
        write_base(&db, vec![number(2999, 1.0)]);
        read(&db);
        drop(first);
        let before = walks();
        let states: Vec<_> = (0..50).map(|_| ask_later(&db)).collect();
        assert_eq!(walks(), before, "reads");
        for round in 0..20 {
            write(&db, (0..100).map(|b| number(b, 6.0 + round as f64)).collect());
            read(&db);
        }
        assert_eq!((walks(), states[0].held()), (before, 0), "changed cells written again");
        for b in 0..30 {
            write(&db, vec![number(2000 + b, 1.0)]);
            write_base(&db, vec![number(b, 5.0), number(2500, b as f64)]);
            read(&db);
        }
        assert_eq!(walks(), before, "writes of the sandbox and the base");
        // (30 cells written; b0 to b29 are 25.0 in the sandbox: as changed.)
        assert_eq!(states[0].held(), 30);
        write_base(&db, vec![number(40, 25.0)]);
        read(&db);
        assert_eq!((walks(), states[0].held()), (before, 31), "one the base came to hold");
        let of_then = states[0].cells().unwrap();
        assert_eq!(sorted(&of_then), (0..2000).map(|b| vec![b, 0]).collect::<Vec<_>>());
        assert_eq!(walks(), before + 1, "the one who asks");
        // Nobody left who may ask: nothing is kept, and nothing listed.
        let watched = Arc::downgrade(&states[0]);
        drop(states);
        assert!(watched.upgrade().is_none());
        let before = walks();
        db.execute(vec![Op::DiscardSandbox { owner: OWNER.into(), name: "plan".into(), at_revision: None }]).unwrap();
        write(&db, vec![number(1, 1.0)]);
        read(&db);
        assert_eq!(walks(), before);
    }

    /// The sandbox's cells are written in place while someone may still
    /// ask what was changed before (no copy of them is held for that).
    #[test]
    fn the_sandbox_is_not_copied_for_who_may_ask() {
        let (_dir, db) = db(64);
        write(&db, (0..20).map(|b| number(b, 5.0)).collect());
        let at = |db: &Database| db.model().sandbox(OWNER, "plan").unwrap().cells_at("Hold");
        let (states, was) = ((0..3).map(|_| ask_later(&db)).collect::<Vec<_>>(), at(&db));
        for b in 20..40 {
            write(&db, vec![number(b, 5.0)]);
        }
        assert_eq!(at(&db), was);
        assert_eq!(states[0].cells().unwrap().iter().count(), 20);
    }

    /// Tens of thousands of writes one after another after a query: their
    /// moments go without running out of stack, and are asked through.
    #[test]
    fn a_long_run_of_writes_after_a_query() {
        const WRITES: usize = 40_000;
        let (_dir, db) = db(WRITES + 1);
        write(&db, vec![number(0, 5.0)]);
        let (asks, drops) = (ask_later(&db), ask_later(&db));
        let model = db.model();
        let (sandbox, cube) = (model.sandbox(OWNER, "plan").unwrap(), model.cube("Hold").unwrap());
        for b in 1..=WRITES {
            sandbox.write(&model, cube, &[(Box::from([b as ElementId, 0]), CellValue::Number(1.0))]);
        }
        assert_eq!(sorted(&asks.cells().unwrap()), [vec![0, 0]]);
        drop(asks);
        drop(drops);
    }

    /// Askers, readers and writers at once: each asker gets the cells of
    /// its own moment, and nobody waits for good.
    #[test]
    fn askers_beside_writers() {
        let (_dir, db) = db(400);
        write(&db, (0..50).map(|b| number(b, 5.0)).collect());
        std::thread::scope(|s| {
            for t in 0..2usize {
                let db = &db;
                s.spawn(move || {
                    for i in 0..300 {
                        write(db, vec![number(50 + (i * 7 + t) % 340, (i % 3) as f64)]);
                        if i % 5 == 0 {
                            write_base(db, vec![number((i * 3 + t) % 390, (i % 4) as f64)]);
                        }
                    }
                });
            }
            for _ in 0..4 {
                let db = &db;
                s.spawn(move || {
                    let mut kept = Vec::new();
                    for i in 0..200 {
                        let cube = read(db);
                        let want = sorted(&cube.sandbox_changes());
                        kept.push((cube.sandbox_state().unwrap().clone(), want));
                        drop(cube);
                        if i % 3 == 0 {
                            let (state, want) = kept.swap_remove(i % kept.len());
                            assert_eq!(sorted(&state.cells().unwrap()), want);
                        }
                    }
                    for (state, want) in kept {
                        assert_eq!(sorted(&state.cells().unwrap()), want);
                    }
                });
            }
        });
    }
}
