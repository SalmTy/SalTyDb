//! Cellsets: stored results of `ExecuteMDX`.
//!
//! Like the reference server, a cellset is a snapshot taken when the query runs; later data
//! changes do not alter it, but the update-cells action on `Cellsets('id')` writes
//! through to the cube *and* updates the stored values. Cellsets are kept
//! until deleted or until they expire.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};
use saltydb_core::mdx::AxisResult;
pub use saltydb_core::mdx::{CellView, Cells, Hold, ValueView};

/// A cell's `Updateable`, a set of bits as the reference server gives it:
///
/// * `0x01` the reading user may not write the cell (cell, element or
///   cube security, a lock, a data reservation); `0x02` they may;
/// * `0x04` a rule or a calculated member gives it;
/// * `0x08` it has a picklist (only a writable leaf: never a
///   consolidation, a rule's cell or a cell the user may not write);
/// * `0x10` it was changed in the sandbox the query read, or is a
///   consolidation with such a leaf beneath (not of a rule's cell: the
///   reference server's mark of a rule's cell whose rule read a changed
///   cell is not followed);
/// * `0x100` the reading user holds nothing there, `0x200` they hold the
///   leaf, `0x800` the consolidation (shown on read-only cells too; the
///   holds as they are when the cell is read: see `Cellset::refresh_holds`);
/// * `0x10000000` the cell takes no writes (read-only or a rule's).
///
/// A calculated member's cell is `0x10000004`: no hold applies to it.
/// (Every reader of the property asks here: a listing, the streamed
/// writer, a filter or an order.)
pub fn updateable(c: &CellView<'_>) -> u32 {
    const READ_ONLY: u32 = 0x01;
    const WRITABLE: u32 = 0x02;
    const RULE: u32 = 0x04;
    const PICKLIST: u32 = 0x08;
    const SANDBOX: u32 = 0x10;
    const NO_WRITES: u32 = 0x1000_0000;
    if c.calculated {
        return NO_WRITES | RULE;
    }
    let hold = match c.hold {
        Hold::None => 0x100,
        Hold::Leaf => 0x200,
        Hold::Consolidated => 0x800,
    };
    let bit = |on: bool, bit: u32| if on { bit } else { 0 };
    let changed = bit(c.changed && !c.rule_derived, SANDBOX);
    if c.restricted || c.rule_derived {
        NO_WRITES | hold | changed | bit(c.rule_derived, RULE) | bit(c.restricted, READ_ONLY)
    } else {
        hold | WRITABLE | changed | bit(c.shown_picklist().is_some(), PICKLIST)
    }
}

/// One stored cellset. Axes never change; cells can be updated.
pub struct Cellset {
    pub id: String,
    /// The user it was made for: only they read it, as on the reference
    /// server (any of their sessions).
    pub owner: String,
    /// Which user of that name (see `Owner`).
    principal: Option<saltydb_core::ElementId>,
    /// Database the queried cube lives in (`None` = the hosting database).
    pub database: Option<String>,
    pub cube: String,
    /// The cube's dimensions as the query had them: a cell's element ids
    /// are of these (a dimension deleted and made again numbers its
    /// elements anew; see `addresses`).
    dimensions: Vec<Arc<saltydb_core::Dimension>>,
    pub axes: Vec<Arc<AxisResult>>,
    pub cells: RwLock<Cells>,
    /// The cell properties shown when a request selects none: those the
    /// query's `CELL PROPERTIES` named, else `Ordinal`, `Value` and
    /// `FormattedValue`.
    pub cell_properties: Vec<&'static str>,
    /// About how much memory the cellset takes (worked out when stored,
    /// and again when its cells are given what the query left out).
    pub bytes: std::sync::atomic::AtomicUsize,
    /// Whether a rule gives each cell, and the cells' picklists, were not
    /// worked out when the query ran (the request did not show them): see
    /// `complete_flags`. Each is worked out by its own first reader.
    rules_pending: std::sync::atomic::AtomicBool,
    picklists_pending: std::sync::atomic::AtomicBool,
    /// Which cells the owner may not write for a reason other than cell
    /// security was not worked out when the query ran (the request showed
    /// nothing that says it): see `complete_writes`. Worked out before
    /// anything else a reader needs, all of which says it.
    writes_pending: std::sync::atomic::AtomicBool,
    /// The cells the sandbox the query read had changed, while the
    /// cellset's are not marked with them (`None`: they are, or it read
    /// through none): see `mark_sandbox`.
    sandbox: Mutex<Option<saltydb_core::sandbox::ChangesAsOf>>,
    /// The cells whose picklists a page worked out while the cellset's
    /// were still to do (a bit a cell; empty until a page does): they keep
    /// them, as every cell keeps what its first reader worked out. Changed
    /// only with the cells' lock held for writing.
    picklists_paged: Mutex<Vec<u64>>,
    /// Held by the reader who works out what the query left out.
    working: Mutex<()>,
    /// The generation of the model the owner's holds were last looked up
    /// in (`u64::MAX`: never), and the holds the cells were marked with,
    /// with the versions of the cube's dimensions then (see
    /// `refresh_holds`).
    holds_at: AtomicU64,
    holds_marked: Mutex<(Option<Arc<saltydb_core::spread::Holds>>, Vec<u64>)>,
}

/// Which of what a query left out of its cells a reader needs (see
/// `Cellset::complete_flags`): whether a rule gives each cell
/// (`Updateable`, `RuleDerived`), the cells' picklists (`Updateable`,
/// `HasPicklist`, `PicklistValues`); the owner's holds as they are now, and
/// the cells the sandbox the query read had changed (`Updateable`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Need {
    pub rules: bool,
    pub picklists: bool,
    pub holds: bool,
    pub sandbox: bool,
}

impl Need {
    pub const NOTHING: Need = Need { rules: false, picklists: false, holds: false, sandbox: false };
    pub const RULES: Need = Need { rules: true, picklists: false, holds: false, sandbox: false };
    pub const PICKLISTS: Need = Need { rules: false, picklists: true, holds: false, sandbox: false };
    pub const ALL: Need = Need { rules: true, picklists: true, holds: true, sandbox: true };

    /// What a reader of cell property `name` (any case) needs.
    pub fn of(name: &str) -> Need {
        Cellset::LAZY_PROPERTIES.iter().find(|(p, _)| p.eq_ignore_ascii_case(name)).map_or(Need::NOTHING, |(_, n)| *n)
    }

    pub fn and(self, other: Need) -> Need {
        Need {
            rules: self.rules || other.rules,
            picklists: self.picklists || other.picklists,
            holds: self.holds || other.holds,
            sandbox: self.sandbox || other.sandbox,
        }
    }
}

impl Cellset {
    /// Whether a cell's element ids, as the query had them, still address
    /// the same cell of `cube` (the cube of the cellset's name, now): the
    /// same dimensions, each element still there under the name it had. A
    /// cube or a dimension deleted and made again in between is another:
    /// its ids are of other elements, or of none (a write through the
    /// cellset went to another cell, or past the end of a dimension).
    pub fn addresses(
        &self,
        model: &saltydb_core::Model,
        cube: &saltydb_core::Cube,
        coords: &[saltydb_core::ElementId],
    ) -> bool {
        self.addressing(model, cube).holds(coords)
    }

    /// Which cells of the cellset `cube` (the cube of its name, now) still
    /// has, as [`Cellset::addresses`] says of each: asked once for a
    /// reader of many cells. What a reader works out of a cube now (whether
    /// a rule gives a cell, its picklist, the holds, its drills) is of the
    /// cells it still has alone: the ids of the others are of other
    /// elements, or past the end of a dimension (a cube made again with
    /// its dimensions in another order showed another cell's rule, or
    /// answered 500).
    pub fn addressing<'s>(&'s self, model: &saltydb_core::Model, cube: &saltydb_core::Cube) -> Address<'s> {
        let Ok(now) = model.cube_dims(cube) else { return Address::None };
        if now.len() != self.dimensions.len() {
            return Address::None;
        }
        let mut all = true;
        for (now, then) in now.iter().zip(&self.dimensions) {
            if Arc::ptr_eq(now, then) {
                continue;
            }
            if saltydb_core::NameKey::new(now.name()) != saltydb_core::NameKey::new(then.name()) {
                return Address::None;
            }
            all = false;
        }
        match all {
            true => Address::All,
            false => Address::Each { now, then: &self.dimensions },
        }
    }

    pub fn bytes(&self) -> usize {
        self.bytes.load(Ordering::Relaxed)
    }

    /// The cell properties that are worked out only when asked for, and
    /// what each needs (see `complete_flags`).
    pub const LAZY_PROPERTIES: [(&'static str, Need); 4] = [
        // (`Updateable` says whether a cell has a picklist, bit 0x08, and
        // the reader's holds.)
        ("Updateable", Need::ALL),
        ("RuleDerived", Need::RULES),
        ("HasPicklist", Need::PICKLISTS),
        ("PicklistValues", Need::PICKLISTS),
    ];

    /// What a selection of cell properties (`None`: the cellset's own)
    /// shows of what is worked out only when asked for.
    pub fn selects_lazy(properties: Option<&[String]>, own: &[&str]) -> Need {
        match properties {
            Some(sel) => sel.iter().fold(Need::NOTHING, |n, s| n.and(if s == "*" { Need::ALL } else { Need::of(s) })),
            None => own.iter().fold(Need::NOTHING, |n, o| n.and(Need::of(o))),
        }
    }

    /// Works out what the query left out of its cells and the reader needs
    /// (whether a rule gives each cell, the cells' picklists), before the
    /// first reader that shows or uses it: each once, with the rules and
    /// the picklists' sources as they are when its first reader comes (a
    /// reader of the rules alone works no picklist out: those of a million
    /// cells took half a second and 80 MB).
    ///
    /// An error where another node did not answer what it goes by: nothing is
    /// kept of it then, and the next reader works it out. (Kept as they came
    /// out, the cells were given by no rule, and had no picklist, for good.)
    pub fn complete_flags(&self, model: &saltydb_core::Model, need: Need) -> saltydb_core::Result<()> {
        // (A rule that leaves some cells as stored, and a picklist's subset,
        // may go by cubes of other nodes.)
        crate::rest::principal().routed(|| self.complete_flags_here(model, need))
    }

    fn complete_flags_here(&self, model: &saltydb_core::Model, mut need: Need) -> saltydb_core::Result<()> {
        if need != Need::NOTHING {
            self.complete_writes(model)?;
        }
        if need.holds {
            self.refresh_holds(model);
        }
        if need.sandbox {
            self.mark_sandbox();
        }
        let pending = |n: Need| Need {
            rules: n.rules && self.rules_pending.load(Ordering::Acquire),
            picklists: n.picklists && self.picklists_pending.load(Ordering::Acquire),
            holds: false,
            sandbox: false,
        };
        if pending(need) == Need::NOTHING {
            return Ok(());
        }
        let Ok(cube) = model.cube(&self.cube) else { return Ok(()) };
        let _working = self.working()?;
        // (A cell a rule gives shows no picklist. Where other nodes are asked
        // which those are, they are asked of all the cells together.)
        need.rules |= need.picklists && self.unknown_rules(model, cube).is_some_and(|r| r.elsewhere());
        let need = pending(need);
        let address = self.addressing(model, cube);
        if need.rules {
            if let Ok(rules) = saltydb_core::mdx::RuleFlags::new(model, cube) {
                let rules = rules.filter(|_| address.any());
                // (Values are read meanwhile.)
                let ruled = rules.as_ref().map(|rules| self.ruled(rules, &address)).transpose()?;
                let mut cells = self.cells.write();
                let before = cells.bytes();
                // (Whoever reads: a cell a rule leaves its value is an
                // input to a reader who may not write it, too.)
                if let (Some(rules), Some(ruled)) = (&rules, ruled) {
                    cells.set_ruled(&ruled);
                    cells.mark_hidden(|coords| address.holds(coords) && rules.covers(coords));
                }
                self.bytes.fetch_add(cells.bytes().saturating_sub(before), Ordering::Relaxed);
                self.rules_pending.store(false, Ordering::Release);
            }
        }
        if !need.picklists {
            return Ok(());
        }
        let mut cells = self.cells.write();
        let before = cells.bytes();
        let mut met = None;
        if need.picklists {
            // (The picklists the reader may see: a list of a dimension or a
            // subset is of the elements the reader may read.)
            let principal = crate::rest::principal();
            let filter = saltydb_core::security::ElementFilter::new(model, &principal);
            // (Not again those a page worked out: see `complete_flags_of`.)
            let paged = std::mem::take(&mut *self.picklists_paged.lock());
            if let Some(sources) = saltydb_core::picklist::Sources::new(model, cube, &filter).filter(|_| address.any())
            {
                let rules = self.unknown_rules(model, cube);
                let list = |coords: &[saltydb_core::ElementId]| {
                    if address.holds(coords) && !saltydb_core::unreached::met() {
                        listed(&sources, rules.as_ref(), coords)
                    } else {
                        None
                    }
                };
                ((), met) = saltydb_core::unreached::heard(|| {
                    if paged.is_empty() {
                        cells.fill_picklists(list);
                    } else {
                        let n = cells.len();
                        cells.fill_picklists_of((0..n).filter(|&i| !bit(&paged, i)), list);
                    }
                });
            }
            match met {
                None => self.picklists_pending.store(false, Ordering::Release),
                Some(_) => *self.picklists_paged.lock() = paged,
            }
        }
        let after = cells.bytes();
        self.bytes.fetch_add(after.saturating_sub(before), Ordering::Relaxed);
        met.map_or(Ok(()), Err)
    }

    /// The turn of the reader who works out what the query left out. One at a
    /// time: the others wait for what it works out, until they are cancelled
    /// (rules are evaluated and other nodes asked meanwhile).
    fn working(&self) -> saltydb_core::Result<parking_lot::MutexGuard<'_, ()>> {
        if let Some(working) = self.working.try_lock() {
            return Ok(working);
        }
        let _waiting =
            saltydb_core::cancel::waiting_for(|| "what another request works out of the same cellset".into());
        loop {
            saltydb_core::cancel::check()?;
            if let Some(working) = self.working.try_lock_for(Duration::from_millis(20)) {
                return Ok(working);
            }
        }
    }

    /// Whether a rule gives each cell; an error where that could not be asked
    /// (a node that does not answer, the request cancelled). A rule that
    /// cannot be worked out for the cell gives none.
    fn ruled(
        &self,
        rules: &saltydb_core::mdx::RuleFlags<'_>,
        address: &Address<'_>,
    ) -> saltydb_core::Result<Vec<bool>> {
        let (ruled, met) = saltydb_core::unreached::heard(|| {
            self.cells.read().ruled(|coords| {
                let there: Vec<&[saltydb_core::ElementId]> =
                    coords.iter().copied().filter(|k| address.holds(k)).collect();
                let mut told = rules.many(&there).into_iter();
                let told = coords.iter().map(|k| match address.holds(k).then(|| told.next()).flatten() {
                    Some(Err(e)) if e.of_the_cluster() || matches!(e, saltydb_core::Error::Cancelled) => Err(e),
                    Some(ruled) => Ok(ruled.unwrap_or(false)),
                    None => Ok(false),
                });
                told.collect()
            })
        });
        met.map_or(ruled, Err)
    }

    /// [`Cellset::complete_flags`] for a reader that shows only `cells` (a
    /// page): while the picklists are not worked out and the page is a
    /// small part of the cells (under a sixteenth), those of the page alone
    /// are, and the cellset's are left to a reader of them all. (A page of
    /// `Updateable`, which says whether a cell has a picklist, worked out
    /// the picklists of a million cells to show a hundred.)
    pub fn complete_flags_of(
        &self,
        model: &saltydb_core::Model,
        need: Need,
        cells: impl ExactSizeIterator<Item = usize>,
    ) -> saltydb_core::Result<()> {
        crate::rest::principal().routed(|| self.complete_flags_of_here(model, need, cells))
    }

    fn complete_flags_of_here(
        &self,
        model: &saltydb_core::Model,
        need: Need,
        cells: impl ExactSizeIterator<Item = usize>,
    ) -> saltydb_core::Result<()> {
        if need != Need::NOTHING {
            self.complete_writes(model)?;
        }
        let all = self.cells.read().len();
        if !need.picklists || !self.picklists_pending.load(Ordering::Acquire) || cells.len().saturating_mul(16) >= all {
            return self.complete_flags(model, need);
        }
        self.complete_flags(model, Need { picklists: false, ..need })?;
        let _working = self.working()?;
        let mut held = self.cells.write();
        if !self.picklists_pending.load(Ordering::Acquire) {
            return Ok(());
        }
        let Ok(cube) = model.cube(&self.cube) else { return Ok(()) };
        // (Each cell's once: a page read again shows what it showed.)
        let mut paged = self.picklists_paged.lock();
        let n = held.len();
        if paged.is_empty() {
            paged.resize(n.div_ceil(64), 0);
            self.bytes.fetch_add(n.div_ceil(64) * 8, Ordering::Relaxed);
        }
        let todo: Vec<usize> = cells.filter(|&i| i < n && !bit(&paged, i)).collect();
        if todo.is_empty() {
            return Ok(());
        }
        for &i in &todo {
            paged[i / 64] |= 1 << (i % 64);
        }
        drop(paged);
        let before = held.bytes();
        let principal = crate::rest::principal();
        let filter = saltydb_core::security::ElementFilter::new(model, &principal);
        let address = self.addressing(model, cube);
        let mut met = None;
        if let Some(sources) = saltydb_core::picklist::Sources::new(model, cube, &filter).filter(|_| address.any()) {
            let rules = self.unknown_rules(model, cube);
            ((), met) = saltydb_core::unreached::heard(|| {
                let mut fill = || {
                    // (What the rules read of other nodes for these cells is
                    // asked for together first, and remembered.)
                    if let Some(rules) = rules.as_ref().filter(|r| r.elsewhere()) {
                        let coords = todo.iter().filter_map(|&i| held.coords(i)).filter(|k| address.holds(k));
                        let _ = rules.many(&coords.collect::<Vec<_>>());
                    }
                    held.fill_picklists_of(todo.iter().copied(), |coords| {
                        if address.holds(coords) && !saltydb_core::unreached::met() {
                            listed(&sources, rules.as_ref(), coords)
                        } else {
                            None
                        }
                    });
                };
                match rules.as_ref().is_some_and(|r| r.elsewhere()) {
                    true => saltydb_core::rules::with_remote_memo(fill),
                    false => fill(),
                }
            });
        }
        if met.is_some() {
            // (Still to be worked out.)
            let mut paged = self.picklists_paged.lock();
            for &i in &todo {
                paged[i / 64] &= !(1 << (i % 64));
            }
        }
        let after = held.bytes();
        self.bytes.fetch_add(after.saturating_sub(before), Ordering::Relaxed);
        met.map_or(Ok(()), Err)
    }
}

impl Cellset {
    /// Marks read-only the cells the owner may not write (`Updateable`
    /// 0x01; see `mdx::restrict_writes`), where the query left it out: by
    /// the first reader of anything that says it (`Updateable`, and
    /// `RuleDerived` and the picklists, which a read-only cell changes),
    /// with the rights as they are then. (Element security asked the
    /// rights of every element of every cell of every query, of requests
    /// that showed values alone.)
    /// An error where a right could not be asked of another node: worked out
    /// again by the next reader (see `complete_flags`).
    pub fn complete_writes(&self, model: &saltydb_core::Model) -> saltydb_core::Result<()> {
        if !self.writes_pending.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut cells = self.cells.write();
        if !self.writes_pending.load(Ordering::Acquire) {
            return Ok(());
        }
        // (No cube of its name any more: nothing is worked out, as of its
        // rules and picklists.)
        if let Ok(cube) = model.cube(&self.cube) {
            let address = self.addressing(model, cube);
            let principal = crate::rest::principal();
            let marks = saltydb_core::rules::is_routed().then(|| cells.marks());
            let ((), met) = saltydb_core::unreached::heard(|| {
                crate::mdx::restrict_writes(model, cube, &mut cells, &principal, |coords| {
                    address.holds(coords) && !saltydb_core::unreached::met()
                });
            });
            if let Some(e) = met {
                cells.set_marks(marks.unwrap_or_default());
                return Err(e);
            }
        }
        self.writes_pending.store(false, Ordering::Release);
        Ok(())
    }

    /// Marks the cells changed in the sandbox the query read (`Updateable`
    /// 0x10), as of the query: by the first reader of the property. (Every
    /// query through a sandbox went through every cell changed there:
    /// repeated totals took 4.6 ms where they take 0.3.)
    fn mark_sandbox(&self) {
        if self.sandbox.lock().is_none() {
            return;
        }
        // (Marked with the cells held: another reader waits here for the
        // marks. What the sandbox had changed is let go of after them.)
        let mut cells = self.cells.write();
        let Some(changes) = self.sandbox.lock().clone() else { return };
        let before = cells.bytes();
        changes.mark(&self.dimensions, &mut cells);
        self.bytes.fetch_add(cells.bytes().saturating_sub(before), Ordering::Relaxed);
        *self.sandbox.lock() = None;
    }

    /// Whether the cells changed in the sandbox the query read are still
    /// to be marked (see `mark_sandbox`).
    pub fn sandbox_pending(&self) -> bool {
        self.sandbox.lock().is_some()
    }

    /// Whether the cells the owner may not write are still to be worked
    /// out (see `complete_writes`).
    pub fn writes_pending(&self) -> bool {
        self.writes_pending.load(Ordering::Acquire)
    }

    /// Marks the cells with the owner's holds as they are in `model`, as
    /// the reference server shows them: a cellset read again after a hold
    /// was set or released shows it so. Looked up once a model (a hold
    /// set or released is a model change), and the cells marked again only
    /// where the holds are other than those they were marked with (most
    /// users hold nothing: nothing to mark).
    ///
    /// Not of another database's cube: a reader has the model of its own
    /// database, not the cube's, so its holds are marked with the cells
    /// (`mark_holds`, when the query runs).
    pub fn refresh_holds(&self, model: &saltydb_core::Model) {
        if self.database.is_some() || self.holds_at.load(Ordering::Acquire) == model.generation {
            return;
        }
        // (Of the cube of the cellset's name now: where it is another, made
        // again since the query, of the cells it still has alone.)
        let cube = model.cube(&self.cube).ok();
        let now = model.holds(&self.owner, &self.cube).filter(|h| !h.is_empty()).cloned();
        // (The same holds over dimensions edited since mark other cells:
        // an element deleted is no cell of the cube any more.)
        let versions: Vec<u64> = match (&now, cube) {
            (Some(_), Some(cube)) => {
                model.cube_dims(cube).map(|d| d.iter().map(|d| d.version()).collect()).unwrap_or_default()
            }
            _ => Vec::new(),
        };
        let mut marked = self.holds_marked.lock();
        let same = match (&marked.0, &now) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) && marked.1 == versions,
            _ => false,
        };
        if !same {
            let mut cells = self.cells.write();
            cells.clear_holds();
            if let (Some(holds), Some(cube)) = (&now, cube) {
                let address = self.addressing(model, cube);
                mark_holds_where(&mut cells, holds, |coords| address.holds(coords));
            }
            *marked = (now, versions);
        }
        self.holds_at.store(model.generation, Ordering::Release);
    }

    /// Whether a rule gives a cell, asked of the cells given a picklist
    /// while the cellset's rule flags are still to be worked out (`None`:
    /// they are, or no rule gives a cell of the cube).
    fn unknown_rules<'m>(
        &self,
        model: &'m saltydb_core::Model,
        cube: &'m saltydb_core::Cube,
    ) -> Option<saltydb_core::mdx::RuleFlags<'m>> {
        if !self.rules_pending.load(Ordering::Acquire) {
            return None;
        }
        saltydb_core::mdx::RuleFlags::new(model, cube).ok().flatten()
    }
}

/// Which cells of a cellset the cube of its name still has (see
/// [`Cellset::addressing`]).
pub enum Address<'s> {
    /// Every cell: the cube's dimensions are the query's.
    All,
    /// None: the cube's dimensions are others (more or fewer, other names
    /// or another order), or there is no such cube.
    None,
    /// Those whose elements are each still there under the name it had,
    /// in the dimensions edited or made again since (`now` and `then`, in
    /// the cube's order).
    Each { now: std::rc::Rc<[Arc<saltydb_core::Dimension>]>, then: &'s [Arc<saltydb_core::Dimension>] },
}

impl Address<'_> {
    /// Whether the cube still has the cell at `coords`, as the query had
    /// them.
    pub fn holds(&self, coords: &[saltydb_core::ElementId]) -> bool {
        match self {
            Address::All => true,
            Address::None => false,
            Address::Each { now, then } => {
                coords.len() == now.len()
                    && now.iter().zip(then.iter()).zip(coords).all(|((now, then), &e)| {
                        Arc::ptr_eq(now, then)
                            || now.element(e).is_some()
                                && then.element(e).is_some()
                                && now.element_name(e) == then.element_name(e)
                    })
            }
        }
    }

    /// Whether it may have any.
    pub fn any(&self) -> bool {
        !matches!(self, Address::None)
    }
}

/// Marks the cells with `holds` (a user's on the cells' cube).
pub fn mark_holds(cells: &mut Cells, holds: &saltydb_core::spread::Holds) {
    mark_holds_where(cells, holds, |_| true);
}

/// [`mark_holds`] of the cells at the ids `keep` says.
fn mark_holds_where(
    cells: &mut Cells,
    holds: &saltydb_core::spread::Holds,
    keep: impl Fn(&[saltydb_core::ElementId]) -> bool,
) {
    for i in 0..cells.len() {
        let Some(k) = cells.coords(i).filter(|k| keep(k)) else { continue };
        let hold = if holds.consolidated.contains(k) {
            Hold::Consolidated
        } else if holds.leaves.contains(k) {
            Hold::Leaf
        } else {
            continue;
        };
        cells.set_hold(i, hold);
    }
}

/// The picklist a cell at `coords` is given: none where a rule gives it
/// (`rules`: asked where the cells' rule flags are not known; see
/// `CellView::shown_picklist`). (Asked of the cells that have a list
/// alone: a fifth of a million cells against the rules of every cell.)
fn listed(
    sources: &saltydb_core::picklist::Sources<'_>,
    rules: Option<&saltydb_core::mdx::RuleFlags<'_>>,
    coords: &[saltydb_core::ElementId],
) -> Option<saltydb_core::picklist::List> {
    // (What another node did not answer is heard of by who asks.)
    sources.at(coords).ok().flatten().filter(|_| rules.is_none_or(|r| !r.at(coords).unwrap_or(false)))
}

/// Whether bit `i` of `bits` is set.
fn bit(bits: &[u64], i: usize) -> bool {
    bits.get(i / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
}

/// About how much memory a result takes: its cells, and the members of its
/// axes with their names.
fn size_of_result(axes: &[AxisResult], cells: &Cells) -> usize {
    cells.bytes() + axes.iter().map(|a| a.tuples.bytes()).sum::<usize>()
}

/// The cell properties shown by default.
pub const DEFAULT_CELL_PROPERTIES: [&str; 3] = ["Ordinal", "Value", "FormattedValue"];

/// The REST cell properties for a query's `CELL PROPERTIES` (the others it
/// may name have no counterpart).
pub fn rest_cell_properties(mdx: Option<&[String]>) -> Vec<&'static str> {
    let Some(mdx) = mdx else { return DEFAULT_CELL_PROPERTIES.to_vec() };
    // (In the order cells list their properties.)
    [
        ("CELL_ORDINAL", "Ordinal"),
        ("VALUE", "Value"),
        ("FORMAT_STRING", "FormatString"),
        ("FORMATTED_VALUE", "FormattedValue"),
        ("UPDATEABLE", "Updateable"),
        ("LANGUAGE", "Language"),
    ]
    .into_iter()
    .filter(|(name, _)| mdx.iter().any(|p| p == name))
    .map(|(_, rest)| rest)
    .collect()
}

pub struct CellsetStore {
    sets: Mutex<Kept>,
    retention: Duration,
    max: usize,
    /// Most bytes the stored cellsets take together (0: no limit).
    max_bytes: usize,

    /// When the store was made, and when the cellsets kept past their time
    /// were last let go (milliseconds after that): see `insert`.
    born: Instant,
    swept: AtomicU64,
}

/// The cellsets kept past their time are let go at most this often.
const SWEEP_EVERY: Duration = Duration::from_secs(1);

/// The characters of a cellset's or an annotation's id.
pub(crate) const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

impl CellsetStore {
    pub fn new(retention: Duration, max: usize, max_bytes: usize) -> Self {
        CellsetStore {
            sets: Mutex::new(Kept::default()),
            retention,
            max,
            max_bytes,

            born: Instant::now(),
            swept: AtomicU64::new(0),
        }
    }

    fn new_id(&self) -> String {
        crate::auth::random_id(16, ALPHABET)
    }

    /// Stores a result and returns it with its new id.
    pub fn insert(
        &self,
        owner: &Owner<'_>,
        database: Option<String>,
        cube: String,
        dimensions: Vec<Arc<saltydb_core::Dimension>>,
        axes: Vec<AxisResult>,
        cells: Cells,
        cell_properties: Option<&[String]>,
        flags_pending: bool,
        writes_pending: bool,
        sandbox: Option<saltydb_core::sandbox::ChangesAsOf>,
    ) -> Arc<Cellset> {
        // (Another database's cube: a later reader has its own database's
        // model, not the cube's, so the query works them out.)
        debug_assert!(!(writes_pending && database.is_some()), "write checks left out of another database's cellset");
        let id = self.new_id();
        let bytes = size_of_result(&axes, &cells);
        let cs = Arc::new(Cellset {
            id: id.clone(),
            owner: owner.user.to_string(),
            principal: owner.principal,
            bytes: std::sync::atomic::AtomicUsize::new(bytes),
            rules_pending: std::sync::atomic::AtomicBool::new(flags_pending),
            picklists_pending: std::sync::atomic::AtomicBool::new(flags_pending),
            writes_pending: std::sync::atomic::AtomicBool::new(writes_pending),
            sandbox: Mutex::new(sandbox),
            picklists_paged: Mutex::new(Vec::new()),
            working: Mutex::new(()),
            holds_at: AtomicU64::new(u64::MAX),
            holds_marked: Mutex::new((None, Vec::new())),
            database,
            cube,
            dimensions,
            axes: axes.into_iter().map(Arc::new).collect(),
            cells: RwLock::new(cells),
            cell_properties: rest_cell_properties(cell_properties),
        });
        let mut kept = self.sets.lock();
        // Those kept past their time go, looked for at most once a second
        // (none is given out meanwhile: see `get`). Every query looked at
        // every stored cellset for it, reading the clock for each, under
        // the lock all queries store their results through: with 10,000
        // cellsets of clients that delete none, a fraction of a millisecond
        // a query. (Micro-optimizations audit 17.)
        let now = Instant::now();
        let since_born = now.duration_since(self.born).as_millis() as u64;
        if since_born.saturating_sub(self.swept.load(Ordering::Relaxed)) >= SWEEP_EVERY.as_millis() as u64 {
            self.swept.store(since_born, Ordering::Relaxed);
            let retention = self.retention;
            let Kept { by_id, order, held, .. } = &mut *kept;
            by_id.retain(|_, (_, t)| now.duration_since(*t) < retention);
            order.retain(|id| by_id.contains_key(id));
            // (Exact again: a cellset's cells completed since it was stored
            // take more than it was counted at.)
            *held = by_id.values().map(|(c, _)| c.bytes()).sum();
        }
        // The oldest cellset goes for the new one, and the oldest make room
        // for it: a client that never deletes its cellsets holds this much,
        // not every result of twenty minutes. (Found at the front of the
        // queue, with the bytes counted as they come and go: the oldest was
        // looked for among every cellset kept, and their bytes added up,
        // for every query, under the lock every query of the database
        // stores its result through: with the 10,000 cellsets of clients
        // that delete none, a millisecond a query, and the database's
        // queries one at a time through it.)
        if kept.by_id.len() >= self.max {
            kept.pop_oldest();
        }
        // (What is kept of the sandboxes for cellsets that are not marked
        // yet counts, too: it grows as the sandboxes are written after the
        // queries, and goes with the cellsets.)
        if let Some(changes) = cs.sandbox.lock().as_ref() {
            kept.sandboxes = changes.kept_bytes();
        }
        if self.max_bytes > 0 {
            while kept.held + kept.sandboxes.get() + bytes > self.max_bytes && kept.pop_oldest() {}
        }
        kept.order.push_back(id.clone());
        kept.held += bytes;
        kept.by_id.insert(id, (cs.clone(), now));
        cs
    }

    /// About how much memory the stored cellsets take, with what is kept
    /// of the sandboxes for them.
    pub fn bytes(&self) -> usize {
        let kept = self.sets.lock();
        kept.by_id.values().map(|(c, _)| c.bytes()).sum::<usize>() + kept.sandboxes.get()
    }

    /// A cellset of `owner` (another's is not there for them).
    pub fn get(&self, id: &str, owner: &Owner<'_>) -> Option<Arc<Cellset>> {
        let kept = self.sets.lock();
        kept.by_id.get(id).filter(|(c, t)| t.elapsed() < self.retention && owner.holds(c)).map(|(c, _)| c.clone())
    }

    /// Cellset `id`, whoever holds it (tests).
    #[cfg(feature = "test-support")]
    pub fn find(&self, id: &str) -> Option<Arc<Cellset>> {
        self.sets.lock().by_id.get(id).map(|(c, _)| c.clone())
    }

    /// The ids of the cellsets `owner` holds, oldest first.
    pub fn ids_of(&self, owner: &Owner<'_>) -> Vec<String> {
        let kept = self.sets.lock();
        let mut mine: Vec<(Instant, &String)> = kept
            .by_id
            .iter()
            .filter(|(_, (c, t))| t.elapsed() < self.retention && owner.holds(c))
            .map(|(id, (_, t))| (*t, id))
            .collect();
        mine.sort();
        mine.into_iter().map(|(_, id)| id.clone()).collect()
    }

    pub fn remove(&self, id: &str) -> bool {
        let mut kept = self.sets.lock();
        match kept.by_id.remove(id) {
            // (Its id leaves the queue when it comes to the front, or at
            // the next sweep.)
            Some((c, _)) => {
                kept.held = kept.held.saturating_sub(c.bytes());
                true
            }
            None => false,
        }
    }
}

/// Whom a cellset is kept for: a user by name, and which user of that
/// name (their element among the database's users, whose id is never
/// given to another; `None`: the database has no users, or none of that
/// name). A user made later under the name of a deleted one does not find
/// the deleted one's cellsets (nor read their values through them, nor
/// write through them), as an asynchronous request's result.
pub struct Owner<'a> {
    pub user: &'a str,
    pub principal: Option<saltydb_core::ElementId>,
}

/// The owner of the cellsets of unit tests.
#[cfg(test)]
pub const TEST_OWNER: Owner<'static> = Owner { user: "u", principal: None };

impl Owner<'_> {
    fn holds(&self, cs: &Cellset) -> bool {
        cs.owner.eq_ignore_ascii_case(self.user) && cs.principal == self.principal
    }
}

/// The cellsets a store keeps.
#[derive(Default)]
struct Kept {
    by_id: HashMap<String, (Arc<Cellset>, Instant)>,
    /// The ids in the order they were stored, the oldest first (stored
    /// under the lock, with the time read under it: in the order of their
    /// times). An id removed otherwise stays until it comes to the front,
    /// or until the next sweep.
    order: std::collections::VecDeque<String>,
    /// About the bytes the cellsets kept take: as counted when they were
    /// stored, made exact at every sweep.
    held: usize,
    /// About the bytes kept of what the database's sandboxes had changed,
    /// for the cellsets not marked with it yet.
    sandboxes: saltydb_core::sandbox::KeptBytes,
}

impl Kept {
    /// Lets the oldest cellset go (false: there is none).
    fn pop_oldest(&mut self) -> bool {
        while let Some(id) = self.order.pop_front() {
            if let Some((c, _)) = self.by_id.remove(&id) {
                self.held = self.held.saturating_sub(c.bytes());
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use saltydb_core::mdx::CellResult;
    use saltydb_core::CellValue;

    fn cells(n: usize) -> Cells {
        (0..n)
            .map(|i| CellResult {
                value: CellValue::Number(i as f64),
                is_null: false,
                coords: None,
                consolidated: false,
                calculated: false,
                rule_derived: false,
                picklist: None,
                format_string: "".into(),
                hidden: false,
                restricted: false,
                annotated: false,
            })
            .collect()
    }

    /// A stored cellset is counted as what its cells take by column, and
    /// counted again when its cells are given what the query left out.
    #[test]
    fn a_stored_cellset_is_counted() {
        let with_coords: Cells = cells(1000)
            .iter()
            .map(|mut c| {
                c.coords = Some(vec![1, 2, 3].into());
                c
            })
            .collect();
        let store = CellsetStore::new(Duration::from_secs(60), 100, 0);
        let cs = store.insert(
            &crate::cellset::TEST_OWNER,
            None,
            "C".into(),
            Vec::new(),
            Vec::new(),
            with_coords,
            None,
            false,
            false,
            None,
        );
        // A numeric cell of three coordinates: 21 bytes.
        assert!(cs.bytes() <= 1000 * 21 + 64, "{}", cs.bytes());
        assert_eq!(store.bytes(), cs.bytes());
        assert_eq!(cs.cells.read().view(5).unwrap().formatted(), "5");
    }

    /// Each part of what a query left out of its cells is worked out by
    /// its own first reader, alone: the rules' leave the picklists as they
    /// were and take no memory; both are then what the query works out when
    /// asked for them, and so is the whole asked for at once.
    #[test]
    fn each_part_left_out_of_the_cells_is_worked_out_alone() {
        use saltydb_core::{AttrValue, AttributeKind, ElementType, Op};
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = saltydb_core::DatabaseConfig::in_dir("P", dir.path().join("data"));
        cfg.storage.sync_mode = saltydb_core::config::SyncMode::Never;
        let db = saltydb_core::Database::open(cfg).unwrap();
        let mut ops = Vec::new();
        for (d, n) in [("R", 10), ("C", 5)] {
            ops.push(Op::CreateDimension { name: d.into() });
            for i in 0..n {
                let name = format!("{}{i}", d.to_lowercase());
                ops.push(Op::AddElement {
                    dimension: d.into(),
                    hierarchy: String::new(),
                    name,
                    element_type: ElementType::Numeric,
                });
            }
        }
        ops.push(Op::CreateCube { name: "K".into(), dimensions: vec!["R".into(), "C".into()] });
        // (Elements of R and of C are numbered alike: a list known by the
        // element alone would be another dimension's.)
        for d in ["R", "C"] {
            ops.push(Op::AddAttribute { dimension: d.into(), name: "Picklist".into(), kind: AttributeKind::String });
        }
        for (d, e, def) in [("R", "r0", "static:A:B"), ("R", "r3", "dimension:C"), ("C", "c4", "static:Z")] {
            ops.push(Op::SetAttribute {
                dimension: d.into(),
                hierarchy: String::new(),
                element: e.into(),
                attribute: "Picklist".into(),
                value: Some(AttrValue::Text(def.into())),
            });
        }
        ops.push(Op::SetRules { cube: "K".into(), rules: Some("['c1'] = N: 1;\n['r7'] = N: 2;".into()) });
        db.execute(ops).unwrap();
        let model = db.model();
        let q =
            saltydb_core::mdx::parse_query("SELECT {[C].[C].Members} ON 0, {[R].[R].Members} ON 1 FROM [K]").unwrap();
        let run = |cell_flags| {
            let opts = saltydb_core::mdx::MdxOptions { cell_flags, ..Default::default() };
            saltydb_core::mdx::execute(&model, &q, opts, &saltydb_core::mdx::AllowAll).unwrap()
        };
        let parts = |cells: &Cells| {
            (0..cells.len()).map(|i| cells.get(i).map(|c| (c.rule_derived, c.picklist))).collect::<Vec<_>>()
        };
        let eager = parts(&run(true).cells);
        assert_eq!(eager.len(), 50);
        let ruled = eager.iter().filter(|c| c.as_ref().unwrap().0).count();
        let listed = eager.iter().filter(|c| c.as_ref().unwrap().1.is_some()).count();
        // (r0, r3 and c4 have lists: none on the rules' cells r0 c1, r3 c1
        // and r7 c4.)
        assert_eq!((ruled, listed), (14, 15));
        // Cells given the same definition share one list.
        let list = |cells: &Cells, i: usize| cells.get(i).unwrap().picklist.unwrap();
        let shared = |cells: &Cells| {
            // r0's row (0..5), r3's (15..20), c4's column of the others.
            for (a, b) in [(0, 4), (15, 19), (9, 49)] {
                assert!(Arc::ptr_eq(&list(cells, a), &list(cells, b)), "{a} {b}");
            }
            assert_eq!((*list(cells, 0)).clone(), ["A", "B"]);
            assert_eq!((*list(cells, 15)).clone(), ["c0", "c1", "c2", "c3", "c4"]);
            assert_eq!((*list(cells, 49)).clone(), ["Z"]);
        };
        shared(&run(true).cells);
        let store = CellsetStore::new(Duration::from_secs(60), 100, 0);
        let lazy = |store: &CellsetStore| {
            let r = run(false);
            assert!(r.flags_pending);
            // (The cube's dimensions as the query had them: see `Cellset::addressing`.)
            let dims = model.cube_dimensions(model.cube("K").unwrap()).unwrap();
            store.insert(&crate::cellset::TEST_OWNER, None, "K".into(), dims, r.axes, r.cells, None, true, false, None)
        };
        let admin = saltydb_core::security::Principal::new("Admin".into(), Vec::new(), true);
        crate::rest::with_principal(admin, || {
            let one = lazy(&store);
            let bytes = one.bytes();
            one.complete_flags(&model, Need::RULES).unwrap();
            let now = parts(&one.cells.read());
            assert!(now.iter().zip(&eager).all(|(n, e)| n.as_ref().unwrap().0 == e.as_ref().unwrap().0));
            assert!(now.iter().all(|n| n.as_ref().unwrap().1.is_none()));
            assert_eq!(one.bytes(), bytes, "the rules take no more memory");
            one.complete_flags(&model, Need::PICKLISTS).unwrap();
            assert_eq!(parts(&one.cells.read()), eager);
            shared(&one.cells.read());
            assert!(one.bytes() > bytes);
            // A part worked out is not worked out again.
            let done = one.bytes();
            one.complete_flags(&model, Need::ALL).unwrap();
            assert_eq!((parts(&one.cells.read()), one.bytes()), (eager.clone(), done));
            let both = lazy(&store);
            both.complete_flags(&model, Need::ALL).unwrap();
            assert_eq!((parts(&both.cells.read()), both.bytes()), (eager.clone(), done));
            // The picklists alone leave the rules.
            let lists = lazy(&store);
            lists.complete_flags(&model, Need::PICKLISTS).unwrap();
            let now = parts(&lists.cells.read());
            assert!(now.iter().zip(&eager).all(|(n, e)| n.as_ref().unwrap().1 == e.as_ref().unwrap().1));
            assert!(now.iter().all(|n| !n.as_ref().unwrap().0));
            // A page (under a sixteenth of the cells) works out its own
            // cells' picklists alone, and the cellset's are still to do.
            let page = lazy(&store);
            page.complete_flags_of(&model, Need::PICKLISTS, [0, 15].into_iter()).unwrap();
            let now = parts(&page.cells.read());
            for (i, (n, e)) in now.iter().zip(&eager).enumerate() {
                let listed = &n.as_ref().unwrap().1;
                if i == 0 || i == 15 {
                    assert_eq!(listed, &e.as_ref().unwrap().1, "{i}");
                    assert!(listed.is_some(), "{i}");
                } else {
                    assert!(listed.is_none(), "{i}");
                }
            }
            page.complete_flags_of(&model, Need::PICKLISTS, 0..50).unwrap();
            assert_eq!(
                parts(&page.cells.read()).iter().map(|n| n.as_ref().unwrap().1.clone()).collect::<Vec<_>>(),
                eager.iter().map(|e| e.as_ref().unwrap().1.clone()).collect::<Vec<_>>()
            );
        });
        // What a selection needs.
        let sel = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(Cellset::selects_lazy(Some(&sel(&["Value", "updateable"])), &[]), Need::ALL);
        assert_eq!(Cellset::selects_lazy(Some(&sel(&["Value", "RuleDerived"])), &[]), Need::RULES);
        assert_eq!(Cellset::selects_lazy(Some(&sel(&["HASPICKLIST"])), &[]), Need::PICKLISTS);
        assert_eq!(
            Cellset::selects_lazy(Some(&sel(&["RuleDerived", "PicklistValues"])), &[]),
            Need { holds: false, sandbox: false, ..Need::ALL }
        );
        assert_eq!(Cellset::selects_lazy(Some(&sel(&["*"])), &[]), Need::ALL);
        assert_eq!(Cellset::selects_lazy(Some(&sel(&["Value", "HasDrillthrough"])), &[]), Need::NOTHING);
        assert_eq!(Cellset::selects_lazy(None, &DEFAULT_CELL_PROPERTIES), Need::NOTHING);
        assert_eq!(Cellset::selects_lazy(None, &["Ordinal", "Updateable"]), Need::ALL);
        assert_eq!(Cellset::selects_lazy(None, &["Ordinal", "RuleDerived"]), Need::RULES);
    }

    /// Who waits for what another reader works out of a cellset stops when
    /// cancelled, and says meanwhile what it waits for: a reader of them all,
    /// and one of a page's picklists alone (that one could not be cancelled).
    #[test]
    fn a_wait_for_another_reader_of_the_cellset_ends_when_cancelled() {
        use saltydb_core::Op;
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = saltydb_core::DatabaseConfig::in_dir("P", dir.path().join("data"));
        cfg.storage.sync_mode = saltydb_core::config::SyncMode::Never;
        let db = saltydb_core::Database::open(cfg).unwrap();
        db.execute(vec![
            Op::CreateDimension { name: "R".into() },
            Op::CreateDimension { name: "C".into() },
            Op::CreateCube { name: "K".into(), dimensions: vec!["R".into(), "C".into()] },
        ])
        .unwrap();
        let model = db.model();
        let dims = model.cube_dimensions(model.cube("K").unwrap()).unwrap();
        let store = CellsetStore::new(Duration::from_secs(60), 100, 0);
        let cs = store.insert(&TEST_OWNER, None, "K".into(), dims, Vec::new(), cells(100), None, true, false, None);
        let readers: [&(dyn Fn() -> saltydb_core::Result<()> + Sync); 2] =
            [&|| cs.complete_flags(&model, Need::PICKLISTS), &|| {
                cs.complete_flags_of(&model, Need::PICKLISTS, [0].into_iter())
            }];
        for (n, read) in readers.into_iter().enumerate() {
            let at_work = cs.working.lock();
            let token = saltydb_core::cancel::Token::new();
            let (tell, told) = std::sync::mpsc::channel();
            std::thread::scope(|s| {
                s.spawn(|| {
                    let _token = saltydb_core::cancel::installed(Some(token.clone()));
                    let admin = saltydb_core::security::Principal::new("Admin".into(), Vec::new(), true);
                    let _ = tell.send(crate::rest::with_principal(admin, read));
                });
                let from = Instant::now();
                while token.waiting().is_none() && from.elapsed() < Duration::from_secs(20) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                let waits = token.waiting().map(|w| w.0);
                token.cancel();
                let got = told.recv_timeout(Duration::from_secs(20));
                // (Let go first: where the reader waits for good, the test fails and does not hang.)
                drop(at_work);
                assert!(matches!(got, Ok(Err(saltydb_core::Error::Cancelled))), "reader {n}: {got:?}");
                assert!(waits.is_some_and(|w| w.contains("cellset")), "reader {n} does not say what it waits for");
            });
        }
    }

    /// The oldest cellsets go when the store passes its byte budget; the
    /// newest stays even when it is larger than the budget by itself.
    #[test]
    fn oldest_cellsets_make_room() {
        let one = size_of_result(&[], &cells(1000));
        let store = CellsetStore::new(Duration::from_secs(60), 100, one * 3 + one / 2);
        let ids: Vec<String> = (0..5)
            .map(|_| {
                store
                    .insert(
                        &crate::cellset::TEST_OWNER,
                        None,
                        "C".into(),
                        Vec::new(),
                        Vec::new(),
                        cells(1000),
                        None,
                        false,
                        false,
                        None,
                    )
                    .id
                    .clone()
            })
            .collect();
        assert_eq!(store.bytes(), one * 3);
        assert!(
            store.get(&ids[0], &crate::cellset::TEST_OWNER).is_none()
                && store.get(&ids[1], &crate::cellset::TEST_OWNER).is_none()
        );
        assert!(ids[2..].iter().all(|id| store.get(id, &crate::cellset::TEST_OWNER).is_some()));
        let large = store.insert(
            &crate::cellset::TEST_OWNER,
            None,
            "C".into(),
            Vec::new(),
            Vec::new(),
            cells(10_000),
            None,
            false,
            false,
            None,
        );
        assert_eq!(store.bytes(), large.bytes());
        assert!(store.get(&large.id, &crate::cellset::TEST_OWNER).is_some());
        // No budget: nothing goes.
        let store = CellsetStore::new(Duration::from_secs(60), 100, 0);
        for _ in 0..5 {
            store.insert(
                &crate::cellset::TEST_OWNER,
                None,
                "C".into(),
                Vec::new(),
                Vec::new(),
                cells(1000),
                None,
                false,
                false,
                None,
            );
        }
        assert_eq!(store.bytes(), one * 5);
    }

    /// The oldest kept goes first, at the most cellsets and past the byte
    /// budget, whatever was deleted in between; a deleted cellset no longer
    /// counts against the budget.
    #[test]
    fn the_oldest_kept_goes_first_after_deletes() {
        let one = size_of_result(&[], &cells(10));
        let put = |store: &CellsetStore| {
            store
                .insert(
                    &crate::cellset::TEST_OWNER,
                    None,
                    "C".into(),
                    Vec::new(),
                    Vec::new(),
                    cells(10),
                    None,
                    false,
                    false,
                    None,
                )
                .id
                .clone()
        };
        let store = CellsetStore::new(Duration::from_secs(60), 3, 0);
        let (a, b, c) = (put(&store), put(&store), put(&store));
        assert!(store.remove(&a) && !store.remove(&a));
        let d = put(&store);
        assert!([&b, &c, &d].iter().all(|id| store.get(id, &crate::cellset::TEST_OWNER).is_some()));
        let e = put(&store);
        assert!(store.get(&b, &crate::cellset::TEST_OWNER).is_none());
        assert!([&c, &d, &e].iter().all(|id| store.get(id, &crate::cellset::TEST_OWNER).is_some()));
        assert_eq!(store.bytes(), one * 3);
        let store = CellsetStore::new(Duration::from_secs(60), 100, one * 2 + one / 2);
        let (a, b) = (put(&store), put(&store));
        store.remove(&a);
        let c = put(&store);
        assert!(
            store.get(&b, &crate::cellset::TEST_OWNER).is_some()
                && store.get(&c, &crate::cellset::TEST_OWNER).is_some()
        );
        let d = put(&store);
        assert!(store.get(&b, &crate::cellset::TEST_OWNER).is_none());
        assert!(
            store.get(&c, &crate::cellset::TEST_OWNER).is_some()
                && store.get(&d, &crate::cellset::TEST_OWNER).is_some()
        );
        assert_eq!(store.bytes(), one * 2);
    }

    /// What is kept of a sandbox for the cellsets not marked with its
    /// changed cells yet grows as the sandbox is written after the queries:
    /// it counts against the byte budget, and the oldest cellsets go with
    /// it.
    #[test]
    fn what_is_kept_of_a_sandbox_counts_with_the_cellsets() {
        use saltydb_core::{CellWrite, Database, DatabaseConfig, ElementType, Op};
        const BAYS: u32 = 2000;
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(DatabaseConfig::in_dir("db", dir.path())).unwrap();
        let mut ops = vec![Op::CreateDimension { name: "Bay".into() }, Op::CreateDimension { name: "Tag".into() }];
        let names = (0..BAYS).map(|i| ("Bay", format!("b{i}"))).chain([("Tag", "load".to_string())]);
        ops.extend(names.map(|(dimension, name)| Op::AddElement {
            dimension: dimension.into(),
            hierarchy: String::new(),
            name,
            element_type: ElementType::Numeric,
        }));
        ops.push(Op::CreateCube { name: "Hold".into(), dimensions: vec!["Bay".into(), "Tag".into()] });
        ops.push(Op::CreateSandbox { owner: "u".into(), name: "sb".into() });
        db.execute(ops).unwrap();
        let write = |x: f64| {
            let cells = (0..BAYS).map(|b| CellWrite { coords: vec![b, 0], value: CellValue::Number(x) }).collect();
            let cube = "Hold".into();
            db.execute(vec![Op::SandboxWrite { owner: "u".into(), name: "sb".into(), cube, cells }]).unwrap();
        };
        let one = size_of_result(&[], &cells(100));
        let store = CellsetStore::new(Duration::from_secs(60), 100, one * 10);
        let put = |sandboxed: bool| {
            let model = db.model();
            let view = model.sandbox("u", "sb").unwrap().view(&model);
            let changes = view.cube("Hold").unwrap().sandbox_state().cloned();
            assert!(changes.is_some());
            store
                .insert(
                    &TEST_OWNER,
                    None,
                    "Hold".into(),
                    Vec::new(),
                    Vec::new(),
                    cells(100),
                    None,
                    false,
                    false,
                    changes.filter(|_| sandboxed),
                )
                .id
                .clone()
        };
        write(1.0);
        let (first, second) = (put(true), put(true));
        assert_eq!(store.bytes(), one * 2);
        // (Every cell is as the base has it: 8 bytes each kept.)
        write(0.0);
        assert!(store.bytes() > one * 2 + 8 * BAYS as usize && store.bytes() < one * 2 + 9 * BAYS as usize);
        assert!(one * 10 < 8 * BAYS as usize);
        let plain = put(false);
        assert!([&first, &second].iter().all(|id| store.get(id, &TEST_OWNER).is_none()));
        assert!(store.get(&plain, &TEST_OWNER).is_some());
        assert_eq!(store.bytes(), one, "what was kept for them went, too");
    }
}
