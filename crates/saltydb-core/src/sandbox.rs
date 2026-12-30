//! Sandboxes: a user's what-if changes to cells, kept as a layer over the
//! cubes' data.
//!
//! Making a sandbox copies nothing. It holds the cells written into it;
//! a read through it sees those cells over the base data as that data is
//! at the moment of the read (consolidations and rules included), through
//! an overlay cube that shares the base cube's cells. Publishing writes the
//! changed cells to the base data and empties the sandbox
//! ([`crate::Op::PublishSandbox`]).
//!
//! A changed cell that a rule calculates (a conditional rule whose
//! condition has come to hold for it since it was written) is not shown
//! through the sandbox: a read shows the rule's value. Publishing leaves
//! such a cell out and empties the sandbox of it with the rest, so the base
//! shows what the sandbox showed. Which cells those are is decided as the
//! publish commits, on the base data before the publish's own cells (on a
//! cluster: by the node that takes it, as it sends it on, and no cell is
//! written that a rule calculates as each shard's leader prepares the
//! writes: such a cell refuses them, and the publish is worked out again),
//! and the log holds the cells that were written: replay and every node of
//! a cluster write the same. A merge into another sandbox leaves the same
//! cells out. A lock on a cell, a cell that has become a total or a value
//! the cell cannot take still refuse a publish whole.
//!
//! The changed cells of a cube are kept once, packed as an overlay's cells
//! are (36 bytes a cell of three dimensions, measured); the overlay cube a
//! read goes through shares them. (They were kept twice: as the writes were
//! made, 62 bytes a cell, and in the overlay built from them, 97 bytes a
//! cell together: memory audit 15.) A cell is kept as it was written once
//! checked: a write the cube refuses is refused inside too. A cell that no longer fits the cube once
//! a model change is published (its element is gone or a total now, a rule
//! now calculates it whatever the data) is dropped from the sandbox for good: it does not come
//! back when the rule or the total goes. (A lock does not drop it: a read
//! leaves a locked cell out while the lock lasts.)
//!
//! A sandbox belongs to one user, who may share it with others: they read
//! and write the same sandbox. It can be copied to another user.
//!
//! What is written into a sandbox is kept under the sandbox's own lock, not
//! in the model: a write into one changes nothing else, so it takes the
//! database's gate shared, as a cell write does, and the writers of other
//! sandboxes and of the cubes go on meanwhile. (A write into a sandbox was
//! a model change: it took the gate alone and copied the model, and with a
//! fourth of 64 writers writing into sandboxes the database committed 26%
//! fewer changes a second.) The model holds which sandboxes there are, who
//! owns them and whom they are shared with; those change as model changes.

use std::sync::Arc;

use indexmap::IndexMap;
use rustc_hash::FxBuildHasher;

use crate::cube::{CellKind, Cube};
use crate::dimension::{Dimension, ElementId};
use crate::model::{Model, SandboxAt};
use crate::name::NameKey;
use crate::ops::CellWrite;
use crate::store::{CellStore, Overlay};
use crate::value::CellValue;

mod changes;
#[cfg(test)]
mod freed_tests;
pub(crate) use changes::{changed, Keys};
pub use changes::{ChangesAsOf, KeptBytes};

/// One user's sandbox.
#[derive(Debug, Default)]
pub struct Sandbox {
    pub name: String,
    pub owner: String,
    /// Users the owner shares the sandbox with.
    pub shared_with: Vec<String>,
    /// What was written into it (see the module's notes).
    state: parking_lot::Mutex<State>,
    /// The model as seen through the sandbox, for the base model and the
    /// overlays it was built from.
    seen: Arc<parking_lot::Mutex<Option<Seen>>>,
    /// Which sandbox it is, unique in the process and kept by its changes
    /// (not stored: a sandbox read from disk is given one anew). A sandbox
    /// deleted and made again under its name is another (see
    /// `Sandbox::instance`).
    instance: u64,
    /// The entry of the catalog that made it is after the first of these and
    /// no later than the second: known where this process applied it, else
    /// as of the image it was read from. (Not stored.)
    made: (u64, u64),
}

/// The next sandbox's `instance`.
static INSTANCES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// What was written into a sandbox. Cheap to copy: the cells are shared.
#[derive(Debug, Clone, Default)]
struct State {
    /// Counts the sandbox's changes (the same on every node of a cluster:
    /// a node that has not applied a change yet shows a lower count).
    revision: u64,
    /// The cells written per cube.
    cubes: IndexMap<NameKey, SandboxCube, FxBuildHasher>,
}

impl Clone for Sandbox {
    /// A copy of the sandbox as it is now, with caches of its own: the
    /// copy is changed apart from the original from here on (a model change
    /// staged on a copy of the model), and an overlay or a view built for
    /// one would be wrong for the other. The cells are shared until either
    /// is written.
    fn clone(&self) -> Sandbox {
        let state = self.detached_state();
        Sandbox {
            name: self.name.clone(),
            owner: self.owner.clone(),
            shared_with: self.shared_with.clone(),
            state: parking_lot::Mutex::new(state),
            seen: Arc::default(),
            instance: self.instance,
            made: self.made,
        }
    }
}

#[derive(Debug)]
struct Seen {
    base_generation: u64,
    overlays: u64,
    /// The cubes whose overlays are read at their leaders (see
    /// [`Sandbox::view_over`]).
    behind: Vec<NameKey>,
    /// (It holds no sandbox: the sandbox it is kept in would hold itself.)
    model: Arc<Model>,
}

/// The cells written to one cube.
#[derive(Debug, Clone, Default)]
struct SandboxCube {
    cube: String,
    /// Each changed cell once, with its latest value (zero and the empty
    /// text stand for cells cleared inside): the only copy.
    cells: Arc<Overlay>,
    /// Counts the writes into `cells` (and what a model change took out).
    written: u64,
    /// The cube's rules and dimensions the cells were last checked against
    /// (`None`: not known).
    checked: Option<Checked>,
    /// The overlay built over a base cube. Model snapshots share it: it is
    /// brought up to date by whoever reads through it next.
    built: Arc<parking_lot::Mutex<Option<Built>>>,
}

#[derive(Debug, Clone)]
struct Checked {
    rules: Option<Arc<crate::rules::CubeRules>>,
    /// The versions of the cube's dimensions.
    dims: Vec<u64>,
    /// The aliases that rules give the names in its rules (see
    /// `rules::aliases_behind`); `None`: not the same on every node of the
    /// cluster, so the cells are not checked against the rules (see
    /// `fitted`).
    aliases: Option<u64>,
}

impl Checked {
    fn of(model: &Model, cube: &Cube) -> Option<Checked> {
        let dims = model.cube_dims(cube).ok()?;
        Some(Checked {
            rules: model.cube_rules(cube).cloned(),
            dims: dims.iter().map(|d| d.version()).collect(),
            aliases: crate::rules::aliases_settled(model, cube).then(|| crate::rules::aliases_behind(model, cube)),
        })
    }

    fn same(&self, other: &Checked) -> bool {
        let rules = match (&self.rules, &other.rules) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        rules && self.dims == other.dims && self.aliases == other.aliases
    }
}

#[derive(Debug)]
struct Built {
    base: Arc<Cube>,
    base_version: u64,
    /// The base's cells as of `base_version`, which the overlay reads
    /// under the sandbox's.
    frozen: Arc<CellStore>,
    /// The overlay cube: built from the cells as of `written`, fitted to
    /// the model of generation `fitted` (`None`: the cells as they are).
    cube: Option<(u64, Option<u64>, Arc<Cube>)>,
    /// Changes whenever the overlay cube does.
    stamp: u64,
}

impl Built {
    fn over<'a>(&'a self, cells: &'a Arc<Overlay>) -> changes::Over<'a> {
        changes::Over { cells, base: &self.frozen }
    }

    /// Takes in the overlay cube of the cells as of `written`.
    fn take_in(&mut self, written: u64, fitted: Option<u64>, cube: &Arc<Cube>) {
        self.cube = Some((written, fitted, cube.clone()));
        self.stamp = crate::database::scratch_generation();
    }
}

impl Sandbox {
    pub fn new(owner: &str, name: &str) -> Sandbox {
        Sandbox {
            name: name.to_string(),
            owner: owner.to_string(),
            instance: INSTANCES.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            ..Default::default()
        }
    }

    /// Which sandbox this is: the same through its changes, another for a
    /// sandbox deleted and made again under its name. (A run working in a
    /// sandbox wrote into the one made again under its name.)
    pub fn instance(&self) -> u64 {
        self.instance
    }

    /// The sandbox, made by entry `lsn` of the catalog.
    pub(crate) fn made_by(mut self, lsn: u64) -> Sandbox {
        self.made = (lsn.saturating_sub(1), lsn);
        self
    }

    /// The sandbox, read from an image of the catalog as of entry `lsn`.
    pub(crate) fn there_at(mut self, lsn: u64) -> Sandbox {
        self.made = (0, lsn);
        self
    }

    /// The sandbox as another node is told it.
    pub fn at(&self) -> SandboxAt {
        self.at_revision(self.revision())
    }

    fn at_revision(&self, revision: u64) -> SandboxAt {
        SandboxAt { owner: self.owner.clone(), name: self.name.clone(), revision, there_at: self.made.1 }
    }

    /// Whether it was made after another node saw the sandbox of its name
    /// that it tells of: the two are not the same. (Where this node read it
    /// from an image that is not known, and it is taken for the same.)
    pub fn made_after(&self, seen: &SandboxAt) -> bool {
        seen.there_at > 0 && self.made.0 >= seen.there_at
    }

    /// Whether `user` may read and write the sandbox.
    pub fn open_to(&self, user: &str) -> bool {
        let key = NameKey::new(user);
        NameKey::new(&self.owner) == key || self.shared_with.iter().any(|u| NameKey::new(u) == key)
    }

    /// Counts the sandbox's changes.
    pub fn revision(&self) -> u64 {
        self.state.lock().revision
    }

    pub(crate) fn set_revision(&mut self, revision: u64) {
        self.state.get_mut().revision = revision;
    }

    /// What was written so far (the lock is held only to copy it).
    fn contents(&self) -> State {
        self.state.lock().clone()
    }

    /// [`Self::contents`] without what was built for reads of it: for a
    /// copy changed apart from here on.
    fn detached_state(&self) -> State {
        let mut state = self.contents();
        for c in state.cubes.values_mut() {
            c.built = Arc::default();
        }
        state
    }

    /// The number of changed cells (a cell written twice counts once).
    pub fn changed_cells(&self) -> usize {
        self.state.lock().cubes.values().map(|c| c.cells.len()).sum()
    }

    /// The changed cells per cube: each cell once, with its latest value
    /// (the numbers in the order they were first written, then the texts).
    pub fn changes(&self) -> Vec<(String, Vec<CellWrite>)> {
        Self::changes_in(&self.contents())
    }

    /// [`Self::changes`] that still have a place in `model`: those of a
    /// cube that is gone, or at an element that is gone, are left out.
    pub fn current_changes(&self, model: &Model) -> Vec<(String, Vec<CellWrite>)> {
        self.changes()
            .into_iter()
            .filter_map(|(cube, cells)| {
                let dims = model.cube(&cube).and_then(|c| model.cube_dimensions(c)).ok()?;
                let cells: Vec<_> = cells
                    .into_iter()
                    .filter(|w| {
                        w.coords.len() == dims.len() && w.coords.iter().zip(&dims).all(|(e, d)| d.element(*e).is_some())
                    })
                    .collect();
                (!cells.is_empty()).then_some((cube, cells))
            })
            .collect()
    }

    fn changes_in(state: &State) -> Vec<(String, Vec<CellWrite>)> {
        state
            .cubes
            .values()
            .map(|c| (c.cube.clone(), CellWrite::of_overlay(&c.cells).collect::<Vec<_>>()))
            .filter(|(_, cells)| !cells.is_empty())
            .collect()
    }

    /// The changed cells, a cube at a time and at most `chunk` at a time:
    /// each cell once, with its latest value. (A list of every cell was
    /// made for every cube at every checkpoint: memory audit 18.)
    pub(crate) fn each_cube_changes(
        &self,
        chunk: usize,
        mut each: impl FnMut(&str, &[CellWrite]) -> crate::Result<()>,
    ) -> crate::Result<()> {
        let chunk = chunk.max(1);
        for c in self.contents().cubes.values() {
            let mut out: Vec<CellWrite> = Vec::with_capacity(chunk.min(c.cells.len()));
            for w in CellWrite::of_overlay(&c.cells) {
                out.push(w);
                if out.len() == chunk {
                    each(&c.cube, &out)?;
                    out.clear();
                }
            }
            if !out.is_empty() {
                each(&c.cube, &out)?;
            }
        }
        Ok(())
    }

    /// A copy for another user (or under another name): the same changes,
    /// shared with nobody. The cells are shared until either is written.
    pub(crate) fn copy_for(&self, owner: &str, name: &str) -> Sandbox {
        let mut state = self.detached_state();
        // (A change a cube, as when the copy was written a cube at a time.)
        state.revision = state.cubes.len() as u64;
        let copy = Sandbox::new(owner, name);
        *copy.state.lock() = state;
        copy
    }

    /// Writes checked cells into the sandbox, in place (readers that
    /// copied what was written before go on with that).
    pub(crate) fn write(&self, model: &Model, cube: &Cube, cells: &[(Box<[ElementId]>, CellValue)]) {
        self.writer().write(model, cube, cells);
    }

    /// Takes in cells kept before (a checkpoint's image, a snapshot): they
    /// were checked when they were written.
    pub(crate) fn write_kept(&self, cube: &str, cells: Vec<CellWrite>) {
        let mut w = self.writer();
        let entry = w.entry(cube, None);
        entry.let_go();
        let kept = Arc::make_mut(&mut entry.cells);
        for c in cells {
            kept.insert(c.coords.into_boxed_slice(), c.value);
        }
    }

    /// The sandbox held for writes: its writers take turns, so what they
    /// log is written in the order it was logged in.
    pub(crate) fn writer(&self) -> Writer<'_> {
        Writer { state: self.state.lock(), seen: &self.seen }
    }

    /// Where the cells the sandbox holds of a cube are (tests: whether a
    /// write copied them).
    #[cfg(test)]
    pub(crate) fn cells_at(&self, cube: &str) -> Option<*const Overlay> {
        self.state.lock().cubes.get(&NameKey::new(cube)).map(|c| Arc::as_ptr(&c.cells))
    }

    /// The changed cells, where no writer holds the sandbox (tests: what a
    /// reader may see while an entry is applied).
    #[cfg(test)]
    pub(crate) fn try_changed_cells(&self) -> Option<usize> {
        self.state.try_lock().map(|s| s.cubes.values().map(|c| c.cells.len()).sum())
    }

    /// Whether the sandbox holds changes to a cube.
    pub(crate) fn has_cube(&self, cube: &str) -> bool {
        self.state.lock().cubes.contains_key(&NameKey::new(cube))
    }

    /// How many of `cells` the sandbox does not hold for the cube yet (a
    /// cell named twice counts once). `at_most`: once the count passes it,
    /// any count past it will do.
    pub(crate) fn new_cells(&self, cube: &str, cells: &[(Box<[ElementId]>, CellValue)], at_most: usize) -> usize {
        self.new_at(cube, || cells.iter().map(|(k, _)| &**k), at_most)
    }

    /// [`Self::new_cells`] of cells by their places.
    fn new_at<'a, I: Iterator<Item = &'a [ElementId]>>(
        &self,
        cube: &str,
        keys: impl Fn() -> I,
        at_most: usize,
    ) -> usize {
        let state = self.state.lock();
        let held = state.cubes.get(&NameKey::new(cube)).map(|c| &c.cells);
        let fresh = |k: &[ElementId]| held.is_none_or(|h| !h.contains_key(k));
        let upper = keys().filter(|k| fresh(k)).count();
        if upper <= at_most {
            return upper;
        }
        // (Each cell once: only where it decides.)
        let distinct: rustc_hash::FxHashSet<&[ElementId]> = keys().filter(|k| fresh(k)).collect();
        distinct.len()
    }

    /// Notes the model the cells fit (a database opened from its image:
    /// they were checked against it).
    pub(crate) fn fits(&self, model: &Model) {
        let mut state = self.state.lock();
        for c in state.cubes.values_mut() {
            c.checked = model.cube(&c.cube).ok().and_then(|cube| Checked::of(model, cube));
        }
    }

    /// Drops the cells that no longer fit the cubes as `model` has them (a
    /// model change is published): their element is gone or a total now,
    /// a rule now calculates them. For good: they do not come back when
    /// what took them out goes. Only cubes whose rules or dimensions
    /// changed since their cells were checked are looked at.
    pub(crate) fn recheck(&self, model: &Model) {
        let mut state = self.state.lock();
        let mut dropped = false;
        for c in state.cubes.values_mut() {
            let Ok(cube) = model.cube(&c.cube) else { continue };
            let Some(now) = Checked::of(model, cube) else { continue };
            if c.checked.as_ref().is_some_and(|then| then.same(&now)) {
                continue;
            }
            c.checked = Some(now);
            if let Some(kept) = fitted(model, cube, &c.cells, false) {
                dropped |= kept.len() != c.cells.len();
                c.cells = Arc::new(kept);
                c.let_go();
            }
        }
        if dropped {
            state.revision += 1;
            state.cubes.retain(|_, c| !c.cells.is_empty());
            *self.seen.lock() = None;
        }
    }

    /// Forgets every change.
    pub(crate) fn discard(&mut self) {
        let state = self.state.get_mut();
        state.revision += 1;
        state.cubes.clear();
        self.seen = Arc::default();
    }

    /// Forgets the changes to a cube (the cube is gone).
    pub(crate) fn forget_cube(&mut self, cube: &str) {
        self.state.get_mut().cubes.shift_remove(&NameKey::new(cube));
    }

    /// The names of the cubes the sandbox has changed.
    pub fn cubes(&self) -> Vec<String> {
        self.state.lock().cubes.values().map(|c| c.cube.clone()).collect()
    }

    /// The model as seen through the sandbox: the cubes it has changed are
    /// overlays over the model's cubes; everything else is the model's.
    /// Changes that do not fit the model read through (an older one, one a
    /// transaction stages) and cells locked are left out of what it shows
    /// (and stay in the sandbox). The model given has no sandboxes: who
    /// looks one up asks the model read through.
    pub fn view(&self, model: &Arc<Model>) -> Arc<Model> {
        self.view_over(model, |_| false)
    }

    /// [`Self::view`] on a node of a cluster: `behind` says of a cube, before
    /// its cells are looked at, that this node has not all of them. What is
    /// read of its overlay is then read at the cube's leader for as long as
    /// the view is used, also once the copy here has come up: the overlay
    /// lies over what the copy was.
    pub(crate) fn view_over(&self, model: &Arc<Model>, behind: impl Fn(&Cube) -> bool) -> Arc<Model> {
        // (The overlays are brought up to date without the sandbox's lock:
        // its writers do not wait for a reader's overlay.)
        let state = self.contents();
        if state.cubes.is_empty() {
            return model.clone();
        }
        let mut overlays = Vec::with_capacity(state.cubes.len());
        let mut stamp = 0u64;
        let mut late: Vec<NameKey> = Vec::new();
        for (key, changed) in &state.cubes {
            let Some(base) = model.cubes.get(key) else { continue };
            if behind(base) {
                late.push(key.clone());
            }
            let (cube, s) = changed.overlay_over(base, model);
            stamp = stamp.max(s);
            overlays.push((key.clone(), cube));
        }
        // (Let go of before a writer may want the cells alone.)
        let revision = state.revision;
        drop(state);
        let mut seen = self.seen.lock();
        if let Some(s) = seen.as_ref() {
            if s.base_generation == model.generation && s.overlays == stamp && s.behind == late {
                return s.model.clone();
            }
        }
        let mut m = (**model).clone();
        m.generation = crate::database::scratch_generation();
        for (key, cube) in overlays {
            let elsewhere = late.contains(&key).then(|| cube.read_at_its_leader()).flatten();
            m.cubes.insert(key, elsewhere.unwrap_or(cube));
        }
        // (The model is kept in this sandbox: with the sandboxes in it, each
        // one read held itself, and stayed with its cells and a whole model
        // once it was discarded, published or deleted.)
        m.sandboxes = Arc::default();
        // (Its rules may read cubes of other nodes: those read them through
        // the sandbox too.)
        m.through = Some(Arc::new(self.at_revision(revision)));
        let m = Arc::new(m);
        *seen = Some(Seen { base_generation: model.generation, overlays: stamp, behind: late, model: m.clone() });
        m
    }
}

/// Drops the cells of every sandbox of `model` that no longer fit it (see
/// [`Sandbox::recheck`]): when a model is published, and after each
/// record of model changes a recovery replays.
///
/// The sandboxes are checked side by side where they hold many cells: the
/// gate is held alone meanwhile (five sandboxes of a million cells each
/// held every writer off for 870 ms at a rule set one after another, 272
/// ms side by side).
pub(crate) fn recheck_all(model: &Model) {
    let all: Vec<&Arc<Sandbox>> = model.sandboxes.values().collect();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(all.len());
    let many = || all.iter().map(|s| s.changed_cells()).sum::<usize>() >= 1 << 17;
    if threads <= 1 || !many() {
        for s in all {
            s.recheck(model);
        }
        return;
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(s) = all.get(i) else { break };
                s.recheck(model);
            });
        }
    });
}

/// The changed cells the sandboxes `owner` owns hold together.
pub(crate) fn held_cells(model: &Model, owner: &str) -> usize {
    let key = NameKey::new(owner);
    model.sandboxes.iter().filter(|((o, _), _)| *o == key).map(|(_, s)| s.changed_cells()).sum()
}

/// How many cells more an owner who holds `held` may take (`usize::MAX`:
/// no limit).
pub(crate) fn room(model: &Model, held: usize) -> usize {
    match model.sandbox_cells_per_user {
        0 => usize::MAX,
        most => most.saturating_sub(held),
    }
}

/// Refuses `adding` cells more to `owner`'s sandboxes, which hold `held`,
/// where that passes the most one user's may hold together. (Not while the
/// log is replayed: what it holds was taken.)
pub(crate) fn check_share(model: &Model, owner: &str, held: usize, adding: usize) -> crate::Result<()> {
    let most = model.sandbox_cells_per_user;
    if most == 0 || model.replaying || adding == 0 || held.saturating_add(adding) <= most {
        return Ok(());
    }
    Err(crate::Error::SandboxFull(format!(
        "the sandboxes of '{owner}' hold {held} changed cells, {adding} more would pass the {most} one user's may hold \
         together (Server.MaxSandboxCellsPerUser): publish or discard changes first"
    )))
}

/// Refuses `ops` where the writes and copies into sandboxes among them
/// would take an owner's sandboxes past the changed cells they may hold
/// together (see [`check_share`]), counted against `model`'s sandboxes.
/// On a cluster this is asked where the change is proposed, not where it
/// is applied: each node has its own setting, and a check as each applied
/// the entry refused it on some of them only. (Writes proposed at once are
/// each counted without the others: they may pass the limit by what they
/// add together.)
pub(crate) fn check_shares(model: &Model, ops: &[crate::ops::Op]) -> crate::Result<()> {
    use crate::ops::Op;
    if model.sandbox_cells_per_user == 0 {
        return Ok(());
    }
    let mut adding: Vec<(NameKey, String, usize)> = Vec::new();
    let mut add = |owner: &str, n: usize| {
        let key = NameKey::new(owner);
        match adding.iter_mut().find(|(k, ..)| *k == key) {
            Some(a) => a.2 = a.2.saturating_add(n),
            None => adding.push((key, owner.to_string(), n)),
        }
    };
    for op in ops {
        let op = match op {
            Op::Addressed { op, .. } => &**op,
            op => op,
        };
        match op {
            Op::SandboxWrite { owner, name, cube, cells } => {
                let keys = || cells.iter().map(|c| c.coords.as_slice());
                // (Each cell once where it decides: a load that names a
                // cell twice was refused as holding it twice.)
                let room = room(model, held_cells(model, owner));
                let n = match model.sandboxes.get(&(NameKey::new(owner), NameKey::new(name))) {
                    Some(s) => s.new_at(cube, keys, room),
                    None => keys().collect::<rustc_hash::FxHashSet<_>>().len(),
                };
                add(owner, n);
            }
            Op::CopySandbox { owner, name, to_owner, .. } => {
                if let Some(s) = model.sandboxes.get(&(NameKey::new(owner), NameKey::new(name))) {
                    add(to_owner, s.changed_cells());
                }
            }
            _ => {}
        }
    }
    for (_, owner, n) in adding {
        check_share(model, &owner, held_cells(model, &owner), n)?;
    }
    Ok(())
}

/// What a kept cell is in the cube as `model` has it: `None` where it no
/// longer fits (an element gone or a total, a rule calculates it); the
/// value it is written as otherwise (as a write of it would be: an element
/// that changed between number and text takes the value as such a write
/// takes it). A rule calculates it only where it does whatever the data: what
/// a rule's condition says depends on the data as it is at the moment asked,
/// which a node that replays the change, or another replica, can see
/// otherwise; such a cell is kept, and a read through the sandbox gives the
/// rule's value while the condition holds. (A view for reads asked the
/// conditions where a lock was held anywhere: a cell at a time, of other nodes
/// too, and the cell was left out for as long as the view was kept where one
/// did not answer.)
fn fit(
    cube: &Cube,
    dims: &[Arc<Dimension>],
    rules: Option<&crate::rules::Compiled>,
    coords: &[ElementId],
    value: &CellValue,
) -> Option<Option<CellValue>> {
    if coords.len() != dims.len() || dims.iter().zip(coords).any(|(d, &c)| d.element(c).is_none()) {
        return None;
    }
    let as_written = match (Cube::classify(dims, coords), value) {
        (CellKind::ConsolidatedNumeric, _) => return None,
        (CellKind::Numeric, CellValue::Number(_)) | (CellKind::String, CellValue::String(_)) => None,
        (CellKind::Numeric, CellValue::String(s)) if s.trim().is_empty() => Some(CellValue::Number(0.0)),
        (CellKind::Numeric, CellValue::String(s)) => {
            Some(CellValue::Number(s.trim().parse::<f64>().ok().filter(|n| n.is_finite())?))
        }
        (CellKind::String, CellValue::Number(n)) => Some(CellValue::String(crate::scalar::number_text(*n))),
    };
    if rules.is_some_and(|rules| crate::rules::always_applies(cube, rules, dims, coords)) {
        return None;
    }
    Some(as_written)
}

/// The cells of `cells` that fit `cube` as `model` has it (see [`fit`];
/// `locks`: and that no lock holds, for a read; the cells kept otherwise):
/// `None` where every one does as it is.
fn fitted(model: &Model, cube: &Cube, cells: &Overlay, locks: bool) -> Option<Overlay> {
    let Ok(dims) = model.cube_dims(cube) else { return Some(Overlay::default()) };
    // (Which cells rules calculate goes by the aliases they name. Where those
    // come from cells, the nodes of a cluster see them at other times or not
    // at all: every cell is kept, as where a rule has a condition.)
    let compiled = crate::rules::aliases_settled(model, cube).then(|| model.compiled_rules(cube)).flatten();
    let rules = compiled.as_deref().and_then(|c| c.as_ref().ok());
    // Where locks hold: the cube's, or its elements' (by place).
    let mut locked: Vec<(usize, ElementId)> = Vec::new();
    if locks && model.has_locks() {
        if model.lock_owner(&crate::ops::LockTarget::Cube(cube.name().to_string())).is_some() {
            return (!cells.is_empty()).then(Overlay::default);
        }
        locked = crate::database::locked_elements(model, cube, &dims);
    }
    let check = |k: &[ElementId], v: &CellValue| -> Option<Option<CellValue>> {
        if locked.iter().any(|&(i, e)| k.get(i) == Some(&e)) {
            return None;
        }
        fit(cube, &dims, rules, k, v)
    };
    let all = || {
        let texts = cells.texts().map(|(k, s)| (k, CellValue::String(s.to_string())));
        cells.numbers().map(|(k, n)| (k, CellValue::Number(n))).chain(texts)
    };
    // Each cell checked once: the cells are copied from the first that
    // does not fit as it is (those before it as they are).
    let mut out: Option<Overlay> = None;
    for (i, (k, v)) in all().enumerate() {
        let fits = check(k, &v);
        if out.is_none() {
            if matches!(fits, Some(None)) {
                continue;
            }
            let mut before = Overlay::default();
            for (k, v) in all().take(i) {
                before.put(k, &v);
            }
            out = Some(before);
        }
        if let (Some(kept), Some(as_written)) = (out.as_mut(), fits) {
            kept.put(k, as_written.as_ref().unwrap_or(&v));
        }
    }
    out
}

/// A sandbox held for writes (see [`Sandbox::writer`]).
pub(crate) struct Writer<'a> {
    state: parking_lot::MutexGuard<'a, State>,
    seen: &'a parking_lot::Mutex<Option<Seen>>,
}

impl Writer<'_> {
    /// Writes checked cells of `cube` (as `model` has it).
    pub(crate) fn write(&mut self, model: &Model, cube: &Cube, cells: &[(Box<[ElementId]>, CellValue)]) {
        self.state.revision += 1;
        if cells.is_empty() {
            return;
        }
        let entry = self.entry(cube.name(), Checked::of(model, cube));
        // (Held from before the write to after it only where someone may
        // still ask what was changed before it.)
        let built = entry.built.clone();
        let mut slot = built.lock();
        let leaving = slot.as_mut().and_then(|b| b.leave(&entry.cells, cells));
        entry.written += 1;
        let slot = leaving.map(|l| (l, slot));
        let kept = Arc::make_mut(&mut entry.cells);
        for (k, v) in cells {
            kept.put(k, v);
        }
        if let Some((leaving, mut slot)) = slot {
            if let Some(b) = slot.as_mut() {
                let cube = leaving.arrive(&b.base, b.over(&entry.cells));
                b.take_in(entry.written, None, &cube);
            }
        }
    }

    /// The cube's cells, to be written: what reads were given of them is to
    /// be let go of first (`SandboxCube::let_go`, `Built::leave`), so that
    /// they are written in place (no reader holding them). `checked`: what
    /// a cube the sandbox has not changed before was checked against.
    fn entry(&mut self, cube: &str, checked: Option<Checked>) -> &mut SandboxCube {
        *self.seen.lock() = None;
        self.state.cubes.entry(NameKey::new(cube)).or_insert_with(|| SandboxCube {
            cube: cube.to_string(),
            checked,
            ..Default::default()
        })
    }
}

impl Built {
    /// Lets go of the overlay cube before `cells` are written over
    /// `kept`: what the write makes of who may still ask about the cells
    /// changed before it (`None`: nobody, or the overlay is of cells of
    /// its own, some of `kept` left out for a lock or a rule. It then
    /// stays for the next read to say what became of it: a write would
    /// have to go through every cell for that).
    fn leave<'a>(
        &mut self,
        kept: &Arc<Overlay>,
        cells: &'a [(Box<[ElementId]>, CellValue)],
    ) -> Option<changes::Leaving<'a>> {
        let (.., cube) = self.cube.as_ref()?;
        if !Arc::ptr_eq(&cube.overlay_cells(), kept) {
            // (Not carried on from, whoever comes to ask from here on: a
            // query that has read the overlay may do so at any time, and
            // is told by the overlay, or by what is listed as it goes.)
            if !cube.sandbox_state().is_some_and(ChangesAsOf::others) {
                self.cube = None;
            }
            return None;
        }
        let (.., cube) = self.cube.take()?;
        changes::Leaving::begin(cube, self.over(kept), cells.iter().map(|(k, _)| &**k))
    }
}

impl SandboxCube {
    /// Lets go of what reads were given of the cells, which change.
    fn let_go(&mut self) {
        self.written += 1;
        if let Some(b) = self.built.lock().as_mut() {
            b.cube = None;
        }
    }

    /// The overlay over `base`, and its stamp.
    fn overlay_over(&self, base: &Arc<Cube>, model: &Model) -> (Arc<Cube>, u64) {
        let mut slot = self.built.lock();
        // The cells as they are, where they were checked against this
        // model's rules and dimensions and no lock holds any; fitted to
        // the model read through otherwise.
        let as_is = !model.has_locks()
            && self.checked.as_ref().zip(Checked::of(model, base)).is_some_and(|(then, now)| then.same(&now));
        let fitted = (!as_is).then_some(model.generation);
        let current =
            slot.as_ref().is_some_and(|b| Arc::ptr_eq(&b.base, base) && b.base_version == base.data_version());
        // The base changed (or this is the first read): its cells as they
        // are now.
        let before = if current {
            None
        } else {
            let (frozen, base_version) = Cube::frozen_cells(base);
            slot.replace(Built { base: base.clone(), base_version, frozen, cube: None, stamp: 0 })
        };
        let built = slot.as_mut().expect("built above");
        if let Some((written, f, cube)) = &built.cube {
            if *written == self.written && *f == fitted {
                return (cube.clone(), built.stamp);
            }
        }
        // (A new cube: readers of the one before may be in the middle of a
        // query.)
        let cells = match fitted {
            None => self.cells.clone(),
            Some(_) => fitted_cells(model, base, &self.cells),
        };
        // Who may still ask about the cells changed as of the overlay before
        // is told what they are to the ones changed now.
        let from = before.as_ref().unwrap_or(built);
        let old = from.cube.as_ref().map(|(.., cube)| cube.clone());
        let new = built.over(&cells);
        let cube = changes::overlay_after(old.as_ref(), base, new, &model.sandbox_kept, |old| {
            // (Another cube of the name: its cells are told apart from this
            // one's by nothing.)
            let same = Arc::ptr_eq(&from.base, base);
            let versions = (from.base_version, built.base_version);
            same.then(|| changes::differing(base, versions, from.over(&old.overlay_cells()), new))
        });
        built.take_in(self.written, fitted, &cube);
        (cube, built.stamp)
    }
}

/// The cells that fit `cube` as `model` has it and no lock holds (shared
/// where every one does).
fn fitted_cells(model: &Model, cube: &Cube, cells: &Arc<Overlay>) -> Arc<Overlay> {
    match fitted(model, cube, cells, true) {
        Some(kept) => Arc::new(kept),
        None => cells.clone(),
    }
}

/// Marks the cells of a result that `changed`, the cells a sandbox changed,
/// makes changed (see [`ChangesAsOf::mark`]).
///
/// Above each changed element once a dimension the consolidations the
/// cells have there are found; each position's element (a leaf: the changed
/// cells at it; a consolidation: those beneath it) then gives a list of
/// changed cells, and a consolidated cell looks only at the shortest of its
/// lists, each changed cell there found in every other list (beneath one of
/// its elements in each dimension apart is not enough: the changed cell
/// must be beneath all of them at once), not at every changed cell.
fn mark_changed(dims: &[Arc<Dimension>], changed: &Keys, cells: &mut crate::mdx::Cells) {
    use rustc_hash::{FxHashMap, FxHashSet};
    if changed.is_empty() {
        return;
    }
    let n = dims.len();
    let leaf = |d: usize, e: ElementId| dims[d].element_type(e).is_leaf();
    let written: FxHashSet<&[ElementId]> = changed.iter().collect();
    // The consolidations the cells have at each position.
    let mut totals: Vec<FxHashSet<ElementId>> = vec![FxHashSet::default(); n];
    for i in 0..cells.len() {
        let Some(k) = cells.coords(i).filter(|k| k.len() == n) else { continue };
        for (d, &e) in k.iter().enumerate() {
            if !leaf(d, e) {
                totals[d].insert(e);
            }
        }
    }
    // Per position, the changed cells at each leaf and beneath each of
    // those consolidations (their places in `changed`, in order): of the
    // numbers alone (a string is no part of a total).
    let numeric = |k: &[ElementId]| {
        k.len() == n && k.iter().enumerate().all(|(d, &e)| dims[d].element_type(e) == crate::ElementType::Numeric)
    };
    let mut beneath: Vec<FxHashMap<ElementId, Vec<u32>>> = vec![FxHashMap::default(); n];
    for (d, beneath) in beneath.iter_mut().enumerate() {
        let mut above: FxHashMap<ElementId, Vec<ElementId>> = FxHashMap::default();
        for (j, k) in changed.iter().enumerate().filter(|(_, k)| numeric(k)) {
            let e = k[d];
            beneath.entry(e).or_default().push(j as u32);
            if totals[d].is_empty() {
                continue;
            }
            let ups = above.entry(e).or_insert_with(|| totals_above(&dims[d], e, &totals[d]));
            for &t in ups.iter() {
                beneath.entry(t).or_default().push(j as u32);
            }
        }
    }
    for i in 0..cells.len() {
        let Some(k) = cells.coords(i).filter(|k| k.len() == n) else { continue };
        if written.contains(k) {
            cells.mark_changed(i);
            continue;
        }
        if cells.is_string(i) || k.iter().enumerate().all(|(d, &e)| leaf(d, e)) {
            continue;
        }
        let Some(lists) =
            k.iter().enumerate().map(|(d, e)| beneath[d].get(e).map(Vec::as_slice)).collect::<Option<Vec<&[u32]>>>()
        else {
            continue;
        };
        let Some(fewest) = (0..n).min_by_key(|&l| lists[l].len()) else { continue };
        let found = lists[fewest]
            .iter()
            .any(|j| lists.iter().enumerate().all(|(l, list)| l == fewest || list.binary_search(j).is_ok()));
        if found {
            cells.mark_changed(i);
        }
    }
}

/// The consolidations of `totals` above element `e` of a dimension, each
/// in the hierarchy that owns it (as its total is worked out).
fn totals_above(dim: &Dimension, e: ElementId, totals: &rustc_hash::FxHashSet<ElementId>) -> Vec<ElementId> {
    let mut out = Vec::new();
    for h in dim.hierarchies() {
        let mut seen: rustc_hash::FxHashSet<ElementId> = rustc_hash::FxHashSet::default();
        let mut stack = vec![e];
        while let Some(x) = stack.pop() {
            for &p in h.parents(x) {
                if seen.insert(p) {
                    stack.push(p);
                    if totals.contains(&p)
                        && !out.contains(&p)
                        && dim.owning_hierarchy(p).is_some_and(|o| std::ptr::eq(o, h))
                    {
                        out.push(p);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(coords: &[u32], v: f64) -> CellWrite {
        CellWrite { coords: coords.iter().map(|c| ElementId::from(*c)).collect(), value: CellValue::Number(v) }
    }

    fn sandbox(writes: &[&[CellWrite]]) -> Sandbox {
        let s = Sandbox::new("ann", "plan");
        for cells in writes {
            s.write_kept("c", cells.to_vec());
        }
        s
    }

    #[test]
    fn a_later_write_of_a_cell_wins() {
        let s = sandbox(&[&[w(&[1, 2], 1.0), w(&[1, 3], 2.0)], &[w(&[1, 2], 5.0)]]);
        let changes = s.changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].1, vec![w(&[1, 2], 5.0), w(&[1, 3], 2.0)]);
        assert_eq!(s.changed_cells(), 2);
        let back = Sandbox::new("ann", "plan");
        for (cube, cells) in s.changes() {
            back.write_kept(&cube, cells);
        }
        assert_eq!(back.changes(), s.changes());
    }

    /// The changes a checkpoint writes: each cell once with its latest
    /// value, in chunks (memory audit 18).
    #[test]
    fn each_cell_is_given_once_with_its_latest_value() {
        let s = sandbox(&[
            &[w(&[1, 1], 1.0), w(&[1, 2], 2.0), w(&[1, 3], 3.0)],
            &[w(&[1, 2], 20.0), w(&[1, 4], 4.0), w(&[1, 2], 21.0)],
            &[w(&[1, 4], 40.0)],
        ]);
        s.write_kept("d", vec![w(&[2], 9.0), w(&[2], 10.0)]);
        let mut got: Vec<(String, CellWrite)> = Vec::new();
        let mut chunks = 0;
        s.each_cube_changes(2, |cube, cells| {
            assert!(!cells.is_empty() && cells.len() <= 2);
            chunks += 1;
            got.extend(cells.iter().map(|c| (cube.to_string(), c.clone())));
            Ok(())
        })
        .unwrap();
        let want = vec![
            ("c".to_string(), w(&[1, 1], 1.0)),
            ("c".to_string(), w(&[1, 2], 21.0)),
            ("c".to_string(), w(&[1, 3], 3.0)),
            ("c".to_string(), w(&[1, 4], 40.0)),
            ("d".to_string(), w(&[2], 10.0)),
        ];
        assert_eq!(got, want);
        assert_eq!(chunks, 3);
    }

    /// A cell kept is held once, as an overlay holds it (not as the write
    /// made it beside that): a cell written as a number and then as text is
    /// text.
    #[test]
    fn a_cell_is_held_once() {
        let s = sandbox(&[&[w(&[1, 1], 1.0)]]);
        s.write_kept("c", vec![CellWrite { coords: vec![1, 1], value: CellValue::String("x".into()) }]);
        assert_eq!(s.changed_cells(), 1);
        assert_eq!(s.changes()[0].1, vec![CellWrite { coords: vec![1, 1], value: CellValue::String("x".into()) }]);
    }

    #[test]
    fn copies_share_their_cells_until_written() {
        let s = sandbox(&[&[w(&[1, 1], 1.0)]]);
        let copy = s.copy_for("bob", "plan");
        let cells = |s: &Sandbox| s.state.lock().cubes[0].cells.clone();
        assert!(Arc::ptr_eq(&cells(&s), &cells(&copy)));
        copy.write_kept("c", vec![w(&[1, 2], 2.0)]);
        assert!(!Arc::ptr_eq(&cells(&s), &cells(&copy)));
        assert_eq!((s.changed_cells(), copy.changed_cells()), (1, 2));
        // The other way round: the original written after a copy was made.
        let other = s.copy_for("cy", "plan");
        s.write_kept("c", vec![w(&[1, 1], 9.0), w(&[1, 3], 3.0)]);
        assert_eq!(other.changes(), vec![("c".to_string(), vec![w(&[1, 1], 1.0)])]);
        assert_eq!(s.changes(), vec![("c".to_string(), vec![w(&[1, 1], 9.0), w(&[1, 3], 3.0)])]);
    }

    #[test]
    fn shared_users_may_use_it() {
        let mut s = Sandbox::new("Ann", "plan");
        s.shared_with.push("bob".into());
        assert!(s.open_to("ann") && s.open_to("BOB") && !s.open_to("cy"));
        let copy = s.copy_for("cy", "plan");
        assert!(copy.open_to("cy") && !copy.open_to("bob"));
    }
}
