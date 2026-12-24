//! Which cells a sandbox changed as a query read it, for a reader who asks
//! later: a cellset's `Updateable` says so of each cell (0x10), and most
//! queries show values alone.
//!
//! Working it out goes through every changed cell of the cube, so it is
//! left to the first reader of the property, and the answer is that of the
//! query's moment whatever has been written into the sandbox or the base
//! since. Nothing of the sandbox or of the base is held for that: while
//! the overlay the query read is there it is asked; when another takes its
//! place, and someone may still ask, what is kept is the difference between
//! the two (the cells that became changed or stopped being). A cell written
//! again to another value makes no difference, and one changed and changed
//! back leaves nothing: the differences between two moments someone may ask
//! about are added up as they come, however many writes there were. Where
//! there is no overlay after it (the sandbox was discarded, published or
//! deleted) the changed cells are listed, their ids alone. With the last
//! cellset that may ask, all of it goes.
//!
//! What is kept is counted (see [`KeptBytes`]): the cellsets it is kept for
//! are held to a limit together with it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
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
            out.push(k);
        }
        out.ids.shrink_to_fit();
        out
    }

    fn push(&mut self, k: &[ElementId]) {
        self.arity = k.len();
        self.ids.extend_from_slice(k);
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &[ElementId]> {
        self.ids.chunks_exact(self.arity.max(1))
    }

    pub(crate) fn len(&self) -> usize {
        self.ids.len() / self.arity.max(1)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// The cells in one of the two and not in the other.
    fn differing(&self, other: &Keys) -> Keys {
        let mut left: FxHashSet<&[ElementId]> = self.iter().collect();
        let only: Vec<&[ElementId]> = other.iter().filter(|k| !left.remove(k)).collect();
        Keys::of(left.into_iter().chain(only))
    }
}

/// About the bytes kept of what the sandboxes of a database had changed,
/// for who may still ask (the count is the database's: every model of it
/// and every [`ChangesAsOf`] of its sandboxes has the same).
#[derive(Debug, Clone, Default)]
pub struct KeptBytes(Arc<AtomicUsize>);

impl KeptBytes {
    pub fn get(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

/// Cells kept for who may ask, counted while they are.
#[derive(Debug)]
struct Kept {
    keys: Arc<Keys>,
    bytes: usize,
    count: KeptBytes,
}

impl Kept {
    fn new(keys: Keys, count: &KeptBytes) -> Kept {
        let bytes = std::mem::size_of::<Kept>() + std::mem::size_of::<Keys>() + std::mem::size_of_val(&keys.ids[..]);
        count.0.fetch_add(bytes, Ordering::Relaxed);
        Kept { keys: Arc::new(keys), bytes, count: count.clone() }
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.count.0.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

/// An overlay's cells and the base they are written over.
#[derive(Clone, Copy)]
pub(super) struct Over<'a> {
    pub(super) cells: &'a Arc<Overlay>,
    pub(super) base: &'a Arc<CellStore>,
}

impl Over<'_> {
    /// Whether [`changed`] has the cell at `k`.
    fn is_changed(&self, k: &[ElementId]) -> bool {
        match self.cells.is_text(k) {
            true => self.cells.text(k).is_some_and(|t| self.base.get_text(k) != t),
            false => self.cells.number(k).is_some_and(|n| self.base.get_number(k) != n),
        }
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

/// The cells changed in one of `old` and `new` and not in the other: both
/// of the cube `base`, as it was at each of the versions.
pub(super) fn differing(base: &Cube, versions: (u64, u64), old: Over<'_>, new: Over<'_>) -> Keys {
    if Arc::ptr_eq(old.cells, new.cells) {
        if Arc::ptr_eq(old.base, new.base) {
            return Keys::default();
        }
        if let Some(keys) = moved_with_base(base, versions, old, new) {
            return keys;
        }
        // The base changed by more than it lists: the cells gone through
        // once, each asked of both.
        note_walk();
        let (was, now) = (old.base, new.base);
        let numbers = new.cells.numbers().filter(|&(k, n)| (was.get_number(k) != n) != (now.get_number(k) != n));
        let texts = new.cells.texts().filter(|&(k, t)| (was.get_text(k) != t) != (now.get_text(k) != t));
        return Keys::of(numbers.map(|(k, _)| k).chain(texts.map(|(k, _)| k)));
    }
    // Other cells (some were left out for a lock or a rule): both gone
    // through side by side. The numbers are in the order they were written
    // into the sandbox, the same in both but for those left out, so nearly
    // every cell stands beside itself and is looked for nowhere.
    note_walk();
    let same_base = Arc::ptr_eq(old.base, new.base);
    let mut out = Keys::default();
    let mut before = old.cells.numbers().peekable();
    for (k, n) in new.cells.numbers() {
        // (Those of the earlier the later has not.)
        while let Some((gone, _)) = before.next_if(|(o, _)| *o != k && !new.cells.contains_key(o)) {
            if old.is_changed(gone) {
                out.push(gone);
            }
        }
        let was = match before.next_if(|(o, _)| *o == k) {
            Some((_, was)) if same_base && was == n => continue,
            Some((_, was)) => old.base.get_number(k) != was,
            None => old.is_changed(k),
        };
        if was != (new.base.get_number(k) != n) {
            out.push(k);
        }
    }
    let later = |k: &&[ElementId]| !new.cells.contains_key(k) && old.is_changed(k);
    before.map(|(k, _)| k).chain(old.cells.texts().map(|(k, _)| k)).filter(later).for_each(|k| out.push(k));
    for (k, _) in new.cells.texts().filter(|(k, _)| old.is_changed(k) != new.is_changed(k)) {
        out.push(k);
    }
    out
}

/// [`differing`] for the same cells over a base that changed, from the
/// cube's list of recent changes and the cells that are texts, few in most
/// sandboxes (`None`: the list does not go back that far, or has more than
/// the sandbox).
fn moved_with_base(base: &Cube, (from, to): (u64, u64), old: Over<'_>, new: Over<'_>) -> Option<Keys> {
    let (written, texts) = base.numbers_changed(from, to, old.cells.len())?;
    let numbers = written.keys().map(|k| &**k).filter(|k| !new.cells.is_text(k));
    let numbers = numbers.filter(|k| old.is_changed(k) != new.is_changed(k));
    // (Which texts the base was given is not listed.)
    let texts = new.cells.texts().filter(|_| texts);
    let texts = texts.filter(|(k, t)| (old.base.get_text(k) != *t) != (new.base.get_text(k) != *t));
    Some(Keys::of(numbers.chain(texts.map(|(k, _)| k))))
}

/// The moments of a sandbox's changes to one cube that someone may ask
/// about, from an overlay on, for as long as what changed between one
/// overlay and the next is known.
#[derive(Debug)]
struct Line {
    state: Mutex<Moments>,
    /// Told when `Moments::now` can be read again.
    settled: Condvar,
    kept: KeptBytes,
}

#[derive(Debug)]
struct Moments {
    /// By number, in order; the last is the present one. The others have a
    /// holder each.
    at: BTreeMap<u64, Moment>,
    /// Holders of all of them.
    holders: usize,
    /// What is changed at the present one.
    now: Now,
    /// Moments whose `after` is to be added up (see [`Line::add_up`]).
    untidy: Vec<u64>,
}

#[derive(Debug, Default)]
struct Moment {
    /// Who may ask: cellsets, and the overlay cube of the moment while it
    /// is there (whoever reads it may come to ask).
    holders: usize,
    /// The cells changed in one of this moment and the one after it in
    /// `at`, in parts: those in an odd number of them.
    after: Vec<Arc<Kept>>,
}

#[derive(Debug)]
enum Now {
    /// The cells of this overlay. (While the last of it goes they are
    /// about to be listed.)
    Overlay(Weak<Cube>),
    /// The next overlay is being made, or the last one's cells listed.
    Moving,
    Listed(Arc<Kept>),
    /// The overlay went and nobody was there who could ask.
    Gone,
}

impl Moments {
    /// Lets a holder of moment `id` go. What is kept of a moment nobody
    /// may ask about is of the one before it from then on.
    fn let_go(&mut self, id: u64) {
        self.holders -= 1;
        if let Some(m) = self.at.get_mut(&id) {
            m.holders -= 1;
        }
        self.pass_on(id);
        if self.holders == 0 && !matches!(self.now, Now::Moving) {
            self.at.clear();
            self.untidy.clear();
            self.now = Now::Gone;
        }
    }

    fn pass_on(&mut self, id: u64) {
        let present = self.at.last_key_value().is_none_or(|(last, _)| *last == id);
        if present || self.at.get(&id).is_none_or(|m| m.holders > 0) {
            return;
        }
        let Some(gone) = self.at.remove(&id) else { return };
        if let Some((before, m)) = self.at.range_mut(..id).next_back() {
            m.after.extend(gone.after);
            // (Added up at the next write: a cellset is let go of under
            // locks others wait for.)
            self.untidy.push(*before);
        }
    }
}

/// The cells a sandbox had changed in a cube at one moment, held by who may
/// ask for them.
#[derive(Debug)]
pub struct ChangesAsOf {
    line: Arc<Line>,
    id: u64,
}

impl Clone for ChangesAsOf {
    fn clone(&self) -> Self {
        let mut m = self.line.state.lock();
        m.holders += 1;
        if let Some(at) = m.at.get_mut(&self.id) {
            at.holders += 1;
        }
        ChangesAsOf { line: self.line.clone(), id: self.id }
    }
}

impl Drop for ChangesAsOf {
    fn drop(&mut self) {
        self.line.state.lock().let_go(self.id);
    }
}

/// From how many changed cells on they are listed on a thread of their own
/// when their overlay goes: it goes under locks others wait for (a sandbox
/// is discarded with the writers of the database held off).
const LISTED_APART: usize = 1 << 14;

impl ChangesAsOf {
    /// The first moment of a line, its overlay still to come (see
    /// [`overlay`]).
    fn first(kept: &KeptBytes) -> ChangesAsOf {
        let at = BTreeMap::from([(0, Moment { holders: 1, after: Vec::new() })]);
        let state = Moments { at, holders: 1, now: Now::Moving, untidy: Vec::new() };
        let line = Line { state: Mutex::new(state), settled: Condvar::new(), kept: kept.clone() };
        ChangesAsOf { line: Arc::new(line), id: 0 }
    }

    /// About the bytes kept for who may ask, of all the sandboxes of the
    /// database.
    pub fn kept_bytes(&self) -> KeptBytes {
        self.line.kept.clone()
    }

    /// Whether anyone but the overlay cube this is of may ask.
    pub(super) fn others(&self) -> bool {
        let others = self.line.state.lock().holders > 1;
        #[cfg(test)]
        if let Some(meanwhile) = AFTER_OTHERS.with(|h| h.borrow_mut().take()) {
            meanwhile();
        }
        others
    }

    /// The overlay cube these are of goes: its cells are listed where
    /// anyone may still ask.
    pub(crate) fn overlay_goes(&self, cube: &Cube) {
        {
            let mut m = self.line.state.lock();
            if !matches!(&m.now, Now::Overlay(of) if std::ptr::eq(of.as_ptr(), cube)) {
                return;
            }
            if m.holders == 1 {
                m.now = Now::Gone;
                return;
            }
            m.now = Now::Moving;
        }
        let Some((cells, base)) = cube.sandbox_cells() else { return self.line.list(Keys::default) };
        if cells.len() >= LISTED_APART {
            let (line, of) = (self.line.clone(), (cells.clone(), base.clone()));
            let list = move || line.list(|| changed(&of.0, &of.1));
            if std::thread::Builder::new().name("sandbox-changes".into()).spawn(list).is_ok() {
                return;
            }
        }
        self.line.list(|| changed(&cells, &base));
    }

    /// The cells (`None`: nobody could ask any more).
    fn cells(&self) -> Option<Arc<Keys>> {
        let (parts, there) = {
            let mut m = self.line.state.lock();
            let there = loop {
                match &m.now {
                    Now::Overlay(cube) => {
                        if let Some(cube) = cube.upgrade() {
                            break Ok(cube);
                        }
                    }
                    Now::Moving => {}
                    Now::Listed(kept) => break Err(kept.keys.clone()),
                    Now::Gone => return None,
                }
                self.line.settled.wait(&mut m);
            };
            let parts: Vec<Arc<Kept>> = m.at.range(self.id..).flat_map(|(_, m)| m.after.iter().cloned()).collect();
            (parts, there)
        };
        // (Without the lock: this may come to be the last hold of the cube.)
        let there = there.map_or_else(|listed| listed, |cube| Arc::new(cube.sandbox_changes()));
        // Those changed in one of this moment and the present one.
        let mut other: FxHashSet<&[ElementId]> = FxHashSet::default();
        for k in parts.iter().flat_map(|p| p.keys.iter()) {
            if !other.remove(k) {
                other.insert(k);
            }
        }
        if other.is_empty() {
            return Some(there);
        }
        let mut out = Keys { arity: there.arity, ids: Vec::with_capacity(there.ids.len()) };
        for k in there.iter().filter(|k| !other.remove(k)) {
            out.ids.extend_from_slice(k);
        }
        for k in &other {
            out.push(k);
        }
        Some(Arc::new(out))
    }

    /// Marks the cells of a result read at that moment that the sandbox
    /// had changed (see [`crate::mdx::CellView::changed`]), as the
    /// reference server marks them: a cell written there to other than the
    /// base's value, and a consolidation with such a leaf beneath it in
    /// every dimension (a string cell is not a total of others). `dims`
    /// are the cube's dimensions as the query had them.
    pub fn mark(&self, dims: &[Arc<Dimension>], cells: &mut crate::mdx::Cells) {
        if let Some(changed) = self.cells() {
            super::mark_changed(dims, &changed, cells);
        }
    }

    /// The cells kept from this moment on (tests).
    #[cfg(test)]
    pub(super) fn held(&self) -> usize {
        let m = self.line.state.lock();
        let listed = if let Now::Listed(kept) = &m.now { kept.keys.len() } else { 0 };
        listed + m.at.range(self.id..).flat_map(|(_, m)| &m.after).map(|p| p.keys.len()).sum::<usize>()
    }
}

impl Line {
    /// Takes in the cells of the last overlay, which went.
    fn list(&self, keys: impl FnOnce() -> Keys) {
        let asked = || self.state.lock().holders > 0;
        let listed = asked().then(|| Arc::new(Kept::new(keys(), &self.kept)));
        let mut m = self.state.lock();
        m.now = match listed.filter(|_| m.holders > 0) {
            Some(listed) => Now::Listed(listed),
            None => {
                m.at.clear();
                Now::Gone
            }
        };
        drop(m);
        self.settled.notify_all();
    }

    /// The moment after the present one, `keys` changed in one of the two:
    /// the same one still where there are none. Its overlay is still to
    /// come.
    fn advance(self: &Arc<Self>, keys: Keys) -> ChangesAsOf {
        let kept = (!keys.is_empty()).then(|| Arc::new(Kept::new(keys, &self.kept)));
        let id = {
            let mut m = self.state.lock();
            m.now = Now::Moving;
            m.holders += 1;
            let last = m.at.last_key_value().map_or(0, |(id, _)| *id);
            let id = last + u64::from(kept.is_some());
            if let (Some(kept), Some(present)) = (kept, m.at.get_mut(&last)) {
                present.after.push(kept);
                m.untidy.push(last);
            }
            m.at.entry(id).or_default().holders += 1;
            m.pass_on(last);
            id
        };
        self.add_up();
        ChangesAsOf { line: self.clone(), id }
    }

    /// Adds up what is kept between two moments where parts of it are not
    /// much smaller than those before them: a cell in two of them is in
    /// neither, and what is kept is at most twice the first part, each cell
    /// gone through a few times however many parts come. (Without the
    /// lock: a cellset let go of meanwhile only adds parts at the end.)
    fn add_up(&self) {
        loop {
            let (id, was) = {
                let mut m = self.state.lock();
                let Some(id) = m.untidy.pop() else { return };
                // (Those of a moment that is no more went to one that is
                // on the list, too.)
                let Some(at) = m.at.get(&id) else { continue };
                (id, at.after.clone())
            };
            let mut parts: Vec<Arc<Kept>> = Vec::with_capacity(was.len());
            for part in &was {
                let mut part = part.clone();
                while let Some(before) = parts.pop_if(|before| before.keys.len() <= 2 * part.keys.len()) {
                    part = Arc::new(Kept::new(before.keys.differing(&part.keys), &self.kept));
                }
                if !part.keys.is_empty() {
                    parts.push(part);
                }
            }
            let mut m = self.state.lock();
            if let Some(at) = m.at.get_mut(&id) {
                if at.after.len() >= was.len() && at.after.iter().zip(&was).all(|(a, b)| Arc::ptr_eq(a, b)) {
                    at.after.splice(..was.len(), parts);
                }
            }
        }
    }
}

/// The overlay cube of `new` over the cube `base`, of the moment `state`,
/// the present one of its line.
fn overlay(base: &Arc<Cube>, new: Over<'_>, state: ChangesAsOf) -> Arc<Cube> {
    let line = state.line.clone();
    let cube = Cube::sandbox_overlay(base, new.base.clone(), new.cells.clone(), state);
    line.state.lock().now = Now::Overlay(Arc::downgrade(&cube));
    line.settled.notify_all();
    cube
}

/// The overlay cube of `new` over the cube `base` for a reader: `differ`
/// gives the cells changed in one of it and `old`, the overlay cube before
/// it, and not in the other. It is asked only where someone may still ask
/// about `old` or one before it.
pub(super) fn overlay_after(
    old: Option<&Arc<Cube>>,
    base: &Arc<Cube>,
    new: Over<'_>,
    kept: &KeptBytes,
    differ: impl FnOnce(&Cube) -> Option<Keys>,
) -> Arc<Cube> {
    let old = old.and_then(|cube| Some((cube, cube.sandbox_state()?))).filter(|(_, state)| state.others());
    // (Where it is not known, or no more, the cells of `old` are listed as
    // it goes.)
    let next = old.and_then(|(cube, state)| Some(state.line.advance(differ(cube)?)));
    overlay(base, new, next.unwrap_or_else(|| ChangesAsOf::first(kept)))
}

/// A write on its way into a sandbox whose moment before it someone may
/// still ask about.
pub(super) struct Leaving<'a> {
    line: Arc<Line>,
    /// The cells the write names, and whether each was changed before.
    was: FxHashMap<&'a [ElementId], bool>,
}

impl<'a> Leaving<'a> {
    /// Before the cells at `keys` are written over those of `cube`, which
    /// is let go of (so that they are written in place).
    pub(super) fn begin(cube: Arc<Cube>, old: Over<'_>, keys: impl Iterator<Item = &'a [ElementId]>) -> Option<Self> {
        let state = cube.sandbox_state().filter(|s| s.others())?;
        let was = keys.map(|k| (k, old.is_changed(k))).collect();
        let line = state.line.clone();
        line.state.lock().now = Now::Moving;
        Some(Leaving { line, was })
    }

    /// The overlay cube once they are written.
    pub(super) fn arrive(self, base: &Arc<Cube>, new: Over<'_>) -> Arc<Cube> {
        let Leaving { line, was } = self;
        let keys = Keys::of(was.iter().filter(|(k, was)| new.is_changed(k) != **was).map(|(k, _)| *k));
        overlay(base, new, line.advance(keys))
    }
}

#[cfg(test)]
thread_local! {
    /// Times every changed cell of a cube was gone through (tests).
    pub(super) static WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Run once, right after it was looked whether anyone may ask (tests).
    static AFTER_OTHERS: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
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
    fn ask_later(db: &Database) -> ChangesAsOf {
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
        let (mut kept, mut asked): (Vec<(ChangesAsOf, Vec<Vec<ElementId>>, usize)>, usize) = (Vec::new(), 0);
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
        let bytes = kept[0].0.kept_bytes();
        for (state, want, of) in kept {
            assert_eq!(sorted(&state.cells().unwrap()), want, "of step {of}, asked last");
        }
        assert_eq!(bytes.get(), 0, "with the last who may ask");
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
        let bytes = states[0].kept_bytes();
        assert!(bytes.get() >= 31 * 8, "{}", bytes.get());
        drop(states);
        assert_eq!(bytes.get(), 0);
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

    /// Tens of thousands of writes one after another after a query: what
    /// they changed is kept once, packed, and is asked through.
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
        let bytes = asks.kept_bytes();
        assert_eq!(asks.held(), WRITES);
        assert!(bytes.get() < WRITES * 8 + 5000, "{}", bytes.get());
        drop(asks);
        drop(drops);
        assert_eq!(bytes.get(), 0);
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

    /// A query that ends while a write is on its way, right after the write
    /// found nobody who may ask, is told the cells changed as it read them:
    /// also where the overlay it read had left a locked cell out.
    #[test]
    fn a_query_that_ends_as_a_write_begins() {
        for locked in [true, false] {
            let (_dir, db) = db(12);
            write(&db, vec![number(3, 5.0), number(4, 5.0)]);
            if locked {
                let target = LockTarget::Element { dimension: "Bay".into(), element: "b3".into() };
                db.execute(vec![Op::SetLock { target, owner: Some("bob".into()) }]).unwrap();
            }
            let cube = read(&db);
            let want = sorted(&cube.sandbox_changes());
            assert_eq!(want.len(), if locked { 1 } else { 2 });
            let ended = std::rc::Rc::new(std::cell::RefCell::new(None));
            let to = ended.clone();
            AFTER_OTHERS.with(|h| {
                *h.borrow_mut() = Some(Box::new(move || *to.borrow_mut() = cube.sandbox_state().cloned()));
            });
            write(&db, vec![number(6, 5.0)]);
            let state = ended.borrow_mut().take().expect("asked for during the write");
            assert_eq!(sorted(&state.cells().unwrap()), want, "locked {locked}, after the write");
            read(&db);
            write(&db, vec![number(7, 5.0)]);
            assert_eq!(sorted(&state.cells().unwrap()), want, "locked {locked}, later");
        }
    }

    /// The sandboxes of a node given a catalog image go with the model
    /// before, and what is then kept for the cellsets read through them is
    /// in the count the sandboxes of the new model have.
    #[test]
    fn a_catalog_image_keeps_the_count() {
        let (_dir, db) = db(600);
        write(&db, (0..500).map(|b| number(b, 5.0)).collect());
        let before = ask_later(&db);
        let (lsn, image) = db.write_catalog_image(Vec::new()).unwrap();
        db.install_catalog_image(lsn, &image[..]).unwrap();
        let after = ask_later(&db);
        assert_eq!(before.cells().unwrap().len(), 500);
        assert!(before.held() == 500 && after.kept_bytes().get() >= 500 * 8, "{}", after.kept_bytes().get());
        drop(before);
        assert_eq!(after.kept_bytes().get(), 0);
    }

    /// What is kept for one query while the same cells are changed and
    /// changed back, over and over, is what differs now, not what was
    /// written: whatever queries come and go meanwhile, and in one cell a
    /// write or in all of them.
    #[test]
    fn changes_taken_back_leave_nothing_behind() {
        let (_dir, db) = db(600);
        write(&db, (0..500).map(|b| number(b, 5.0)).collect());
        let first = ask_later(&db);
        let want = sorted(&first.cells().unwrap());
        let bytes = first.kept_bytes();
        assert_eq!((first.held(), bytes.get()), (0, 0));
        // (A cell changed by one write and as it was by the next.)
        for i in 0..400 {
            write(&db, vec![number(550, f64::from(i % 2))]);
            if i % 3 == 0 {
                // (A query whose cellset is let go of after the write.)
                let asked = ask_later(&db);
                write(&db, vec![number(551, f64::from(i % 2))]);
                drop(asked);
            }
        }
        write(&db, vec![number(550, 0.0), number(551, 0.0)]);
        assert!(first.held() <= 3 && bytes.get() < 1000, "{} cells, {} bytes", first.held(), bytes.get());
        for _ in 0..10 {
            for x in [0.0, 6.0] {
                write(&db, (0..500).map(|b| number(b, x)).collect());
                assert!(first.held() <= 3 * 503, "{}", first.held());
            }
        }
        assert!(first.held() <= 3 && bytes.get() < 1000, "{} cells, {} bytes", first.held(), bytes.get());
        // The base's changes too, seen by queries.
        for i in 0..100 {
            write_base(&db, vec![number(i % 7, if i % 2 == 0 { 6.0 } else { 0.0 })]);
            read(&db);
        }
        assert!(first.held() <= 20, "{}", first.held());
        assert_eq!(sorted(&first.cells().unwrap()), want);
        drop(first);
        assert_eq!(bytes.get(), 0, "with the last who may ask");
    }

    /// A lock somewhere, or texts written into the base, or more numbers
    /// than its list of changes holds, make neither a write go through the
    /// sandbox's changed cells nor a query go through them twice.
    #[test]
    fn locks_texts_and_loads_cost_no_more() {
        let (_dir, db) = db(3000);
        write(&db, (0..2000).map(|b| number(b, 5.0)).collect());
        write(&db, vec![cell(3, CellValue::String("mine".into())), cell(4, CellValue::String("base's".into()))]);
        let mut kept: Vec<(ChangesAsOf, Vec<Vec<ElementId>>)> = Vec::new();
        let mut ask = |walked: usize, what: &str| {
            let before = walks();
            let state = ask_later(&db);
            assert_eq!(walks() - before, walked, "{what}");
            let want = sorted(&read(&db).sandbox_changes());
            kept.push((state, want));
        };
        let unwalked = |what: &str, cells: Vec<CellWrite>| {
            let before = walks();
            write(&db, cells);
            assert_eq!(walks(), before, "{what}");
        };
        ask(0, "the first");
        write_base(&db, vec![number(2999, 1.0)]);
        ask(0, "a number of the base");
        for text in ["other", "base's", "more"] {
            write_base(&db, vec![cell(4, CellValue::String(text.into())), number(7, 5.0)]);
            ask(0, "texts");
        }
        write_base(&db, (0..2500).map(|b| number(b, 2.0)).collect());
        ask(1, "a load");
        let lock = |bay: &str| {
            let target = LockTarget::Element { dimension: "Bay".into(), element: bay.into() };
            db.execute(vec![Op::SetLock { target, owner: Some("bob".into()) }]).unwrap();
        };
        lock("b2990");
        ask(0, "a lock elsewhere");
        for b in 0..5 {
            unwalked("a write beside a lock", vec![number(2100 + b, 1.0)]);
            ask(0, "a query beside a lock");
        }
        // (Its cell is not shown through the sandbox, and is there still.)
        lock("b9");
        ask(1, "a lock of a changed cell");
        for b in 0..5 {
            unwalked("a write with a changed cell locked", vec![number(2200 + b, 1.0), number(b, 2.0)]);
            unwalked("another", vec![number(2300 + b, 1.0)]);
            ask(1, "a query with a changed cell locked");
        }
        let before = walks();
        for (i, (state, want)) in kept.iter().enumerate() {
            assert_eq!(sorted(&state.cells().unwrap()), *want, "query {i}");
        }
        assert_eq!(walks() - before, kept.len());
    }

    /// What differs between two overlays gone through side by side is what
    /// their changed cells say, whatever each has and the other has not, in
    /// whatever order, numbers and texts, over one base or two.
    #[test]
    fn overlays_side_by_side_differ_as_their_changed_cells_do() {
        let (_dir, db) = db(2);
        let model = db.model();
        let cube = model.cube("Hold").unwrap();
        let mut seed = 7u64;
        let mut draw = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let mut some = 0;
        for round in 0..3000 {
            let mut bases = [CellStore::new(2, &[64, 64]), CellStore::new(2, &[64, 64])];
            let mut overlays = [Overlay::default(), Overlay::default()];
            for _ in 0..draw(24) {
                let k = [draw(10) as ElementId, 0];
                let (side, x) = (draw(3) as usize, draw(3));
                let v = if draw(5) == 0 { CellValue::String(x.to_string()) } else { CellValue::Number(x as f64) };
                for to in (0..2).filter(|to| side == 2 || side == *to) {
                    overlays[to].put(&k, &v);
                }
            }
            for base in &mut bases {
                for b in 0..10 {
                    base.set_number(&[b, 0], draw(3) as f64);
                }
            }
            let [a, b] = bases.map(Arc::new);
            let [old, new] = overlays.map(Arc::new);
            let b = if draw(2) == 0 { a.clone() } else { b };
            let (was, now) = (changed(&old, &a), changed(&new, &b));
            // (No list of the cube's says anything of these versions.)
            let got = differing(cube, (0, u64::MAX), Over { cells: &old, base: &a }, Over { cells: &new, base: &b });
            let want: std::collections::BTreeSet<_> = sorted(&was).into_iter().collect();
            let now: std::collections::BTreeSet<_> = sorted(&now).into_iter().collect();
            let want: Vec<_> = want.symmetric_difference(&now).cloned().collect();
            some += usize::from(!want.is_empty());
            assert_eq!(sorted(&got), want, "round {round}");
        }
        assert!(some > 1000);
    }

    /// The changed cells of a large sandbox are not gone through by who
    /// discards it (the database's writers are held off meanwhile).
    #[test]
    fn a_large_sandbox_is_listed_apart_when_it_goes() {
        let (_dir, db) = db(LISTED_APART + 1);
        write(&db, (0..LISTED_APART).map(|b| number(b, 5.0)).collect());
        let (first, second) = (ask_later(&db), ask_later(&db));
        let overlay = Arc::downgrade(&read(&db));
        let before = walks();
        db.execute(vec![Op::DiscardSandbox { owner: OWNER.into(), name: "plan".into(), at_revision: None }]).unwrap();
        assert!(overlay.upgrade().is_none());
        assert_eq!(first.cells().unwrap().len(), LISTED_APART);
        assert_eq!(walks(), before);
        let bytes = first.kept_bytes();
        assert!(bytes.get() >= LISTED_APART * 8, "{}", bytes.get());
        drop(first);
        assert_eq!(second.cells().unwrap().len(), LISTED_APART);
        drop(second);
        assert_eq!(bytes.get(), 0);
    }
}
