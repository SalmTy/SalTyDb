//! Cube rules (the reference server rule language), evaluated **without feeders**.
//!
//! A cell takes the value of the first statement whose area and qualifier
//! match it (`STET` falls back to the stored or consolidated value,
//! `CONTINUE` tries the next statement). Consolidated cells are summed from
//! their leaves *including rule-calculated leaves*, as in the reference server with complete
//! feeders. Instead of feeders, each leaf statement is analysed for sparsity:
//! `['Rev'] = N: ['Units'] * ['Price']` can only be non-zero where `Units`
//! is, so a consolidation of `Rev` visits the stored `Units` cells (and,
//! recursively, rule-calculated sources). Statements that cannot be bounded
//! this way (a constant, a function of unknown sparsity) are evaluated over
//! every leaf in their area within the consolidation.
//!
//! Compiled rules are cached by the structure they depend on (`rules_structure`:
//! the rules text and the dimensions they read), not per model generation, and
//! outlast changes of it that give no name they ask for another meaning;
//! consolidations of ruled cubes are cached per cube and updated as the cells
//! they read change (incrementally, where a change can be followed).

mod keyset;
pub mod parser;

pub(crate) use keyset::Packing;
pub(crate) use keyset::{IdBits, KeySet};

use std::cell::Cell;
use std::sync::Arc;

use parking_lot::RwLock;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::cube::{CellKind, Cube};
use crate::dimension::{AttrValue, AttributeKind, Dimension, ElementId, ElementType};
use crate::model::Model;
use crate::name::NameKey;
use crate::scalar::number_text;
use crate::value::CellValue;
use crate::{Error, Result};

use parser::{ElemRef, Op, Qualifier, RExpr};
pub use parser::{RuleError, Statement};

/// Most nested rule evaluations (cell references, `DB`) before a cell is
/// reported as recursive.
const MAX_DEPTH: u32 = 5_000;
/// Largest number of leaf cells listed for a statement whose candidates
/// come from dimension predicates.
const DENSE_LIMIT: u128 = 20_000_000;
/// Most keys a set of non-zero cells is widened to (see `expand_inner`).
const EXPAND_LIMIT: usize = 1 << 25;
/// Keys of an intersection's most selective part above which the next part
/// is listed too and intersected with it.
const INTERSECT_ABOVE: usize = 1 << 14;
/// Most keys a part of an intersection may list on the first try (see
/// `support_keys_with`).
const INTERSECT_CAP: usize = 1 << 16;
/// Areas of statements of unknown sparsity up to this many leaf cells are
/// listed with the other candidates; larger ones are walked block by block
/// when the consolidation is evaluated (see `keyset::DenseBox`).
const DENSE_LISTED: u128 = 1 << 18;

/// Per-thread counters of rule work (for profiling; see `stats::take`).
pub mod stats {
    use std::cell::RefCell;

    #[derive(Debug, Default, Clone)]
    pub struct Stats {
        /// Rule cells evaluated (`read`).
        pub reads: u64,
        /// Consolidations computed (cache misses).
        pub consolidations: u64,
        /// Consolidation cache hits.
        pub consolidation_hits: u64,
        /// Sparsity sets computed (cache misses) and their total size.
        pub nonzero_sets: u64,
        pub nonzero_keys: u64,
        pub nonzero_hits: u64,
        /// Sparsity sets taken from a kept set of a region around theirs.
        pub nonzero_within_hits: u64,
        /// A statement's cells in a region taken from those listed for it
        /// before (in a region of other measures around the same area).
        pub statement_hits: u64,
        /// Rule leaves consolidations worked out (not found kept: see
        /// `leaves`), and those they found kept.
        pub rule_leaves_computed: u64,
        pub rule_leaves_reused: u64,
        /// Time (ns) spent looking for leaves kept, and keeping them.
        pub ns_kept_leaves: u64,
        /// Rule cells and totals a kernel found among those earlier kernels
        /// of the cube left with it.
        pub kernel_kept_hits: u64,
        /// Chained cells kernels left to the later blocks of their
        /// consolidation, and those found there (see
        /// `KernelTables::run_chain`).
        pub kernel_run_chain_cells: u64,
        pub kernel_run_chain_hits: u64,
        /// Totals kernels held in their sums when they were done (a total
        /// fetched for them is read where the fetch keeps it, not copied).
        pub kernel_sums: u64,
        /// Rounds kernels went through the leaves of a block in, the totals
        /// they asked for read between them.
        pub kernel_rounds: u64,
        /// Blocks whose leaves were split between threads by series (see
        /// `consolidate::KernelSplit`), and those whose series were too
        /// few to share out evenly: worked out in even chunks first (once
        /// for each time), and only what is left split by series.
        pub kernel_series_splits: u64,
        pub kernel_series_uneven: u64,
        /// Blocks of few long series of each of which a slot was tried, to
        /// see whether their chains are cut short (see
        /// `consolidate::rounds`: `a_slot_of_each`).
        pub kernel_series_tried: u64,
        /// Leaves of those blocks a chain can hold (the others are split
        /// in even chunks: see `consolidate::ChainPins`).
        pub kernel_series_cells: u64,
        /// Rule cells of the cube worked out for those leaves: more than
        /// their chains hold where threads repeat each other's work.
        pub kernel_series_reads: u64,
        /// Of those, the most one thread had to work out: for each pass
        /// over the chained leaves of a block (a slot of each series, the
        /// even chunks each time, the split by series) the cells of its
        /// fullest thread, added up. A chunk is a thread's; of the split by
        /// series, whose buckets the threads take as they finish one, what
        /// the fullest holds when each bucket in turn goes to the thread
        /// with the least so far (what it comes to on idle processors).
        pub kernel_series_busiest: u64,
        /// Chained cells the even chunks handed over to the threads that
        /// took what they left (`consolidate::rounds`: `chunks_of_chains`).
        pub kernel_series_handed: u64,
        /// Sub-expressions kernels had the general evaluation work out
        /// (`Kernel::foreign`).
        pub kernel_foreign: u64,
        /// Names of `DB` arguments kernels had the general evaluation work
        /// out (`DbArgPlan::Named`), each looked up once.
        pub kernel_named: u64,
        /// Sparsity sets brought up to date from the cells changed since
        /// they were computed.
        pub nonzero_updates: u64,
        /// Times that was given up: the set was listed again after it.
        pub nonzero_in_vain: u64,
        /// Of those, sets that had cells added in place: no reader held
        /// the set of the version before (it was copied).
        pub nonzero_updates_in_place: u64,
        /// Slices computed in full, brought up to date, and reused as is.
        pub slices_computed: u64,
        pub slices_updated: u64,
        pub slices_reused: u64,
        /// Leaves worked out as they were before a write, to bring kept
        /// totals up to date (not found kept).
        pub leaves_as_they_were: u64,
        /// Times a query waited for another to have brought a slice up to
        /// date.
        pub slices_waited: u64,
        /// Slices answered from a kept slice whose cells include theirs.
        pub slices_contained: u64,
        /// Single consolidations brought up to date from the cells changed
        /// since they were computed.
        pub values_updated: u64,
        /// Leaf combinations kernels walked one by one for the totals of
        /// cubes with rules that rule cells read.
        pub kernel_walked: u64,
        /// Leaf combinations kernels walked for the totals of cubes without
        /// rules that rule cells read (stored cells alone).
        pub kernel_stored_walked: u64,
        /// Consolidations answered in closed form (no leaves visited).
        pub closed_forms: u64,
        /// Leaf cells enumerated densely.
        pub dense_cells: u64,
        /// Leaf cells visited by consolidations.
        pub consolidated_cells: u64,
        /// Stored cells scanned to find non-zero cells of a region.
        pub stored_scanned: u64,
        /// Scans started, and the ids of the regions they were asked for.
        pub stored_scans: u64,
        pub stored_region_ids: u64,
        /// Time (ns) in stored scans, region fingerprints, key expansion and
        /// cache copies.
        pub ns_stored: u64,
        pub ns_fingerprint: u64,
        pub ns_expand: u64,
        /// Listings of seeds widened over free positions that came in the
        /// store's order as they were made (no sort: see `expand_inner`).
        pub expand_presorted: u64,
        /// Listings of keys that had to be sorted (not made in order).
        pub listings_sorted: u64,
        pub ns_cache: u64,
        /// Rules compiled (not found kept, nor taken over).
        pub rules_compiled: u64,
        /// What a cube's rules lead to found out (`deps::reach`), and the
        /// cubes gone through for it.
        pub reaches_found: u64,
        pub reach_cubes: u64,
        /// The structure rules depend on put together (`rules_structure`),
        /// and the dimensions looked at for it.
        pub structures_found: u64,
        pub structure_dims: u64,
        /// Times the elements a source stands at were gone through for the
        /// totals among them (see `sparsity::totals`).
        pub totals_looked_for: u64,
        pub ns_pred: u64,
        pub pred_evals: u64,
        /// Dense cells per (cube, rule line).
        pub dense_by_rule: std::collections::BTreeMap<(String, usize), u64>,
        /// Totals gone through for a right, to tell whether a cell under
        /// them has no value, and the leaves worked out for it (see
        /// `undefined`).
        pub undefined_asked: u64,
        pub undefined_leaves: u64,
        /// Region shapes scanned with their trailing pinned positions open,
        /// and scans answered from them.
        pub open_scans: u64,
        pub open_hits: u64,
    }

    thread_local! {
        pub(super) static STATS: RefCell<Stats> = RefCell::new(Stats::default());
    }

    pub(crate) fn bump(f: impl FnOnce(&mut Stats)) {
        STATS.with(|s| f(&mut s.borrow_mut()));
    }

    pub(super) fn tracing() -> bool {
        crate::diagnostics::on(crate::diagnostics::Switch::RuleTrace)
    }

    /// With `SALTYDB_RULE_TRACE` set, prints the counters every 100k rule
    /// cells (to watch long evaluations).
    pub(super) fn trace() {
        if tracing() {
            STATS.with(|s| {
                let s = s.borrow();
                if s.reads % 100_000 == 0 {
                    crate::diag!("[rules] reads {} consolidations {} (hits {}) sets {} (hits {}, keys {}) dense {} pred evals {} consolidated cells {}",
                        s.reads, s.consolidations, s.consolidation_hits, s.nonzero_sets, s.nonzero_hits, s.nonzero_keys,
                        s.dense_cells, s.pred_evals, s.consolidated_cells);
                }
            });
        }
    }

    /// Returns and resets this thread's counters.
    pub fn take() -> Stats {
        STATS.with(|s| std::mem::take(&mut *s.borrow_mut()))
    }
}

/// Cells remembered per generation during one evaluation: when a
/// generation is full it becomes the previous one and the one before is
/// dropped, so the most recent cells (the ones a roll-forward reads back)
/// stay known.
const MEMO_CELLS: usize = 1 << 21;
/// Most per-element values remembered during one evaluation.
const ELEMENT_VALUES: usize = 1 << 22;

/// Values of rule cells per cube (by address), and whether a rule gave them.
/// (A cell keyed as the kernels' memo is: an address of up to six elements
/// in the key itself, not boxed: memory audit 10.)
type Memo = FxHashMap<usize, FxHashMap<kernel::MemoKey, (f64, bool, Rests)>>;

/// Whether a value that is kept was worked out from a cell without a value
/// (see `undefined_read`): the value does not show it, and who takes it
/// where it is kept has read such a cell as who worked it out did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Rests {
    OnValues,
    OnUndefined,
    /// Not known: worked out in a block, whose kernels do not tell, or from
    /// a figure (see `figure`).
    Unknown,
}

/// Counts of this thread, to tell what a value worked out since rests on.
fn rests_from() -> (u64, u64) {
    (UNDEFINED.with(Cell::get), UNTOLD.with(Cell::get))
}

fn rests_since(from: (u64, u64)) -> Rests {
    let now = rests_from();
    match (now.0 != from.0, now.1 != from.1) {
        (true, _) => Rests::OnUndefined,
        (_, true) => Rests::Unknown,
        _ => Rests::OnValues,
    }
}

/// Whether a value kept with `rests` may be taken by the evaluation in
/// progress, which rests on what it rests on from then on. One of which it
/// is not known is worked out again for a right (see `for_a_right`).
fn may_take(rests: Rests) -> bool {
    match rests {
        Rests::OnValues => true,
        Rests::OnUndefined => {
            note_undefined();
            true
        }
        Rests::Unknown if FOR_A_RIGHT.with(Cell::get) => false,
        Rests::Unknown => {
            UNTOLD.with(|n| n.set(n.get() + 1));
            true
        }
    }
}

/// Reads a cell (or several) that says a right: `undefined_read` tells
/// afterwards whether what was read rests on a cell without a value.
pub(crate) fn for_a_right<R>(f: impl FnOnce() -> R) -> R {
    crate::scoped(&FOR_A_RIGHT, true, f)
}

/// Works out a figure over many cells (a total, a `Consolidated...`
/// function). It is worked out in blocks and kept for every reader, and
/// neither tells whether a cell under it has no value where the figure does
/// not show it (a leaf's condition over a circular cell): for a right
/// `rests` is asked, and for all else it is not known. (What was met on the
/// way counts for nothing: it did for the first who asked, whose right was
/// none, and not for the next, who found the figure kept.)
fn figure<R>(rests: impl FnOnce(&R) -> Result<bool>, f: impl FnOnce() -> Result<R>) -> Result<R> {
    let (undefined, untold) = rests_from();
    let out = crate::scoped(&FOR_A_RIGHT, false, f);
    UNDEFINED.with(|n| n.set(undefined));
    // (Nor while the cells of other nodes are only noted.)
    if !FOR_A_RIGHT.with(Cell::get) || collecting() {
        UNTOLD.with(|n| n.set(untold + 1));
        return out;
    }
    UNTOLD.with(|n| n.set(untold));
    let out = out?;
    if rests(&out)? {
        note_undefined();
    }
    Ok(out)
}

/// What the evaluation in progress on a thread has worked out so far.
#[derive(Default)]
struct Scratch {
    /// Rule cells that read other rule cells (current and previous
    /// generation).
    cells: [Memo; 2],
    cells_len: usize,
    /// Values of dimension-only expressions per element (by expression id).
    elements: FxHashMap<(u64, ElementId), (RV, Rests)>,
    /// Elements such expressions name in a `DB` argument's dimension.
    targets: FxHashMap<(u64, ElementId), (Option<ElementId>, Rests)>,
    /// What the cells of a cube read at a snapshot are remembered under
    /// (see `snapshot_read`), by the cube's own number and the snapshot's
    /// version; `None`: its reads are not remembered. The same for as long
    /// as the evaluation lasts: the data does not change under it.
    snapshot_keys: Vec<(u64, u64, Option<u64>)>,
}

impl Scratch {
    fn is_empty(&self) -> bool {
        self.cells.iter().all(FxHashMap::is_empty)
            && self.elements.is_empty()
            && self.targets.is_empty()
            && self.snapshot_keys.is_empty()
    }

    /// Keeps a cell's value (and whether a rule gave it) for the cells of
    /// the evaluation that read it next, the older generation let go when
    /// the newer is full.
    fn keep_cell(&mut self, address: usize, coords: &[ElementId], v: f64, ruled: bool, rests: Rests) {
        if self.cells_len >= MEMO_CELLS {
            self.cells.swap(0, 1);
            self.cells[0].clear();
            self.cells_len = 0;
        }
        self.cells[0].entry(address).or_default().insert(kernel::MemoKey::of(coords), (v, ruled, rests));
        self.cells_len += 1;
    }
}

/// Changes what this thread's evaluation has worked out (see `SCRATCH`).
fn scratch_mut<R>(f: impl FnOnce(&mut Scratch) -> R) -> R {
    let out = SCRATCH.with(|s| f(&mut s.borrow_mut()));
    SCRATCH_USED.with(|u| u.set(true));
    out
}

/// What this thread's evaluation has worked out put aside until this is
/// dropped, for work amid it that must not take or leave any of it. That work
/// reads the cells of other nodes, also where the evaluation only notes them
/// (see `prefetch_remote`): its result is kept.
struct Apart {
    _collecting: crate::ScopedRef<Option<FxHashMap<String, Vec<Vec<ElementId>>>>>,
    _scratch: crate::ScopedRef<Scratch>,
    _used: crate::Scoped<bool>,
}

impl Apart {
    fn begin() -> Apart {
        Apart {
            _collecting: crate::ScopedRef::set(&COLLECTING, None),
            _scratch: crate::ScopedRef::set(&SCRATCH, Scratch::default()),
            _used: crate::Scoped::set(&SCRATCH_USED, false),
        }
    }
}

/// Calls `f` with every combination of `n` indexes, the one at `d` below
/// `len(d)`, the first turning fastest (once, all at 0, where there are
/// none or one has nothing to turn through); stops at the first error.
#[inline]
pub(super) fn for_each_combination<E>(
    n: usize,
    len: impl Fn(usize) -> usize,
    mut f: impl FnMut(&[usize]) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    let mut idx: smallvec::SmallVec<[usize; 16]> = smallvec::smallvec![0; n];
    'combos: loop {
        f(&idx)?;
        for d in 0..n {
            idx[d] += 1;
            if idx[d] < len(d) {
                continue 'combos;
            }
            idx[d] = 0;
        }
        return Ok(());
    }
}

/// Ids of per-element expressions (unique per compilation).
static NEXT_ELEMENT_EXPR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    /// Rule cells read on this thread (a clock: a cell that read others is
    /// remembered).
    static READS: Cell<u64> = const { Cell::new(0) };
    /// Cells being evaluated on this thread (by cube address and address):
    /// a cell reached again while it is being evaluated is a circular
    /// reference, an error cell as on the reference server.
    static ACTIVE: std::cell::RefCell<FxHashSet<(usize, Box<[ElementId]>)>> = std::cell::RefCell::new(FxHashSet::default());
    /// Values found by the evaluation in progress on this thread (one cell
    /// read, or one batch): cells that chains of rules lead back to, such
    /// as last period's closing balance, and dimension functions per
    /// element are evaluated once. Emptied when the evaluation ends, so it
    /// never outlives the data it was read from.
    static SCRATCH: std::cell::RefCell<Scratch> = std::cell::RefCell::new(Scratch::default());
    /// Whether `SCRATCH` holds anything.
    static SCRATCH_USED: Cell<bool> = const { Cell::new(false) };
    /// Cells without a value (a circular reference, a chain too deep) that
    /// rules read on this thread (see `undefined_read`).
    static UNDEFINED: Cell<u64> = const { Cell::new(0) };
    /// Values taken on this thread of which it is not known whether they
    /// rest on such a cell (see `Rests`).
    static UNTOLD: Cell<u64> = const { Cell::new(0) };
    /// A right is being worked out (see `for_a_right`).
    static FOR_A_RIGHT: Cell<bool> = const { Cell::new(false) };
    static ROUTER: Cell<Option<*const (dyn CellRouter + 'static)>> = const { Cell::new(None) };
    /// Where this thread's work stands to a router (see `remote::Hop`).
    static HOP: Cell<remote::Hop> = const { Cell::new(remote::Hop::Here) };
    /// Under this thread's router, some cube's reads were found to be all
    /// on this node (`reads_here`).
    static CHECKED_HERE: Cell<bool> = const { Cell::new(false) };
}

/// As `UNDEFINED`, on every thread together.
static UNDEFINED_ANYWHERE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A rule read a cell that has no value.
#[cold]
fn note_undefined() {
    UNDEFINED.with(|n| n.set(n.get() + 1));
    UNDEFINED_ANYWHERE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// How many cells without a value rules have read so far, on this thread
/// and on every thread: a text that a rule makes of one does not show it
/// (`IF(DB(...) @= 'NONE', ...)` round itself is as if the cell were
/// empty), and what is decided by such a text has to know (see
/// `security::read_right`).
pub(crate) fn undefined_read() -> (u64, u64) {
    (UNDEFINED.with(Cell::get), UNDEFINED_ANYWHERE.load(std::sync::atomic::Ordering::Relaxed))
}

/// What an evaluation has on its thread while it runs (see `kept_threads`).
pub(crate) static LOCALS: &[crate::kept_threads::Local] = {
    use crate::kept_threads::Local;
    &[
        Local { name: "saltydb-core/src/rules/compile/given.rs ASKED", empty: || !ASKED.get() },
        Local { name: "saltydb-core/src/rules/consolidate.rs SPLITTING", empty: || !SPLITTING.get() },
        Local {
            name: "saltydb-core/src/rules/consolidate/upkeep.rs IN_HAND",
            empty: || IN_HAND.with_borrow(InHand::is_empty),
        },
        Local { name: "saltydb-core/src/rules/eval.rs CHAIN", empty: || CHAIN.with_borrow(Vec::is_empty) },
        Local {
            name: "saltydb-core/src/rules/eval.rs ACTIVE_TOTALS",
            empty: || eval::ACTIVE_TOTALS.with_borrow(Vec::is_empty),
        },
        Local { name: "saltydb-core/src/rules/mod.rs DEPTH", empty: || DEPTH.get() == 0 },
        Local { name: "saltydb-core/src/rules/mod.rs ACTIVE", empty: || ACTIVE.with_borrow(FxHashSet::is_empty) },
        Local { name: "saltydb-core/src/rules/mod.rs SCRATCH", empty: || SCRATCH.with_borrow(Scratch::is_empty) },
        Local { name: "saltydb-core/src/rules/mod.rs SCRATCH_USED", empty: || !SCRATCH_USED.get() },
        Local { name: "saltydb-core/src/rules/mod.rs FOR_A_RIGHT", empty: || !FOR_A_RIGHT.get() },
        Local { name: "saltydb-core/src/rules/mod.rs ROUTER", empty: || ROUTER.get().is_none() },
        Local { name: "saltydb-core/src/rules/mod.rs HOP", empty: || HOP.get() == Hop::Here },
        Local { name: "saltydb-core/src/rules/mod.rs CHECKED_HERE", empty: || !CHECKED_HERE.get() },
        Local {
            name: "saltydb-core/src/rules/remote.rs REMOTE_MEMO",
            empty: || REMOTE_MEMO.with_borrow(Option::is_none),
        },
        Local { name: "saltydb-core/src/rules/remote.rs COLLECTING", empty: || !collecting() },
        Local { name: "saltydb-core/src/rules/sparsity/kept.rs DELTA", empty: || !sparsity::delta_mode() },
        Local {
            name: "saltydb-core/src/rules/sparsity/kept.rs IN_PROGRESS",
            empty: || sparsity::IN_PROGRESS.with_borrow(Vec::is_empty),
        },
        Local {
            name: "saltydb-core/src/rules/sparsity/kept.rs CHOICES",
            empty: || sparsity::CHOICES.with_borrow(FxHashMap::is_empty),
        },
        Local {
            name: "saltydb-core/src/rules/sparsity/kept.rs FRAMES_USED",
            empty: || sparsity::FRAMES_USED.with_borrow(Vec::is_empty),
        },
        Local {
            name: "saltydb-core/src/rules/sparsity/support.rs SEEN_SEEDS",
            empty: || sparsity::SEEN_SEEDS.with_borrow(FxHashMap::is_empty),
        },
        Local { name: "saltydb-core/src/rules/undefined/beneath.rs FOLLOWED", empty: || !undefined::doubting() },
        Local {
            name: "saltydb-core/src/rules/undefined/beneath.rs ASKING",
            empty: || undefined::ASKING.with_borrow(Vec::is_empty),
        },
    ]
};

#[cfg(test)]
pub(crate) mod left_tests;
#[cfg(test)]
mod upkeep_tests;

mod remote;
pub use remote::*;

mod compile;
pub use compile::*;

mod facts;
use facts::*;

mod eval;
pub use eval::*;

mod consolidate;
pub use consolidate::*;
pub(crate) use consolidate::{InHand, Upkeep};

/// Thresholds of the leaf kernels (tests lower them to exercise kernels and
/// their threads on small models).
#[doc(hidden)]
pub mod tuning {
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Consolidations over at least this many leaves evaluate them with a
    /// kernel.
    pub static KERNEL_MIN_CELLS: AtomicUsize = AtomicUsize::new(256);
    /// Blocks of at least this many leaves are evaluated on several threads.
    pub static KERNEL_PARALLEL_CELLS: AtomicUsize = AtomicUsize::new(1 << 15);

    /// Time (ms) a consolidation may spend evaluating every leaf of areas
    /// whose sparsity is unknown.
    pub static DENSE_BUDGET_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(10_000);

    pub(super) fn dense_budget() -> std::time::Duration {
        std::time::Duration::from_millis(DENSE_BUDGET_MS.load(Ordering::Relaxed))
    }

    /// Time (µs) a non-zero set takes to list from which it is kept for the
    /// regions inside its own. 0: every set is, and is used for every region
    /// inside it whatever that costs (for tests).
    pub static WIDE_SET_MICROS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(2_000);

    pub(super) fn wide_set() -> std::time::Duration {
        std::time::Duration::from_micros(WIDE_SET_MICROS.load(Ordering::Relaxed))
    }

    /// Time (ns) a leaf under small totals of a cube takes on average from
    /// which, most of them empty, such totals are read together (see
    /// `Kernel::walk_pays`). 0: whatever they take (for tests).
    pub static WALKED_LEAF_NANOS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1_000);

    pub(super) fn walked_leaf_nanos() -> u64 {
        WALKED_LEAF_NANOS.load(Ordering::Relaxed)
    }

    pub(super) fn kernel_min_cells() -> usize {
        KERNEL_MIN_CELLS.load(Ordering::Relaxed)
    }

    pub(super) fn kernel_parallel_cells() -> usize {
        KERNEL_PARALLEL_CELLS.load(Ordering::Relaxed)
    }

    /// Leaves of a consolidation evaluated together, a block at a time
    /// (`KERNEL_BLOCK`; tests lower it so small models cross blocks).
    pub static KERNEL_BLOCK_CELLS: AtomicUsize = AtomicUsize::new(super::KERNEL_BLOCK);

    pub(super) fn kernel_block() -> usize {
        KERNEL_BLOCK_CELLS.load(Ordering::Relaxed).max(1)
    }

    /// Leaves each thread of a block takes at least (fewer threads for a
    /// smaller block; tests lower it to run small blocks on several).
    pub static KERNEL_THREAD_CELLS: AtomicUsize = AtomicUsize::new(4096);

    pub(super) fn kernel_thread_cells() -> usize {
        KERNEL_THREAD_CELLS.load(Ordering::Relaxed).max(1)
    }

    /// Threads a block's leaves are split between at most, whatever the
    /// machine's processors and however busy they are (for tests: the split
    /// a machine of that many makes, on any machine). 0: those
    /// `cube::take_threads` gives.
    pub static KERNEL_THREADS: AtomicUsize = AtomicUsize::new(0);

    pub(super) fn kernel_threads() -> Option<usize> {
        Some(KERNEL_THREADS.load(Ordering::Relaxed)).filter(|n| *n > 0)
    }

    /// Rule cells a kernel follows through other rule cells before it gives
    /// up (`KERNEL_DEPTH`; tests lower it so that series of a few thousand
    /// periods are as deep to a kernel as those of tens of thousands).
    pub static KERNEL_DEPTH_CELLS: AtomicUsize = AtomicUsize::new(super::kernel::KERNEL_DEPTH as usize);

    pub(super) fn kernel_depth() -> u32 {
        KERNEL_DEPTH_CELLS.load(Ordering::Relaxed).min(super::kernel::KERNEL_DEPTH as usize) as u32
    }

    /// Leaves from which kernels leave the cells they worked out to the
    /// kernels of the same consolidation alone, not with the cube
    /// (`KEEP_GIVEN_BELOW`, see `KernelSet::giving`).
    pub static KEEP_GIVEN_CELLS: AtomicUsize = AtomicUsize::new(super::KEEP_GIVEN_BELOW);

    pub(super) fn keep_given_below() -> usize {
        KEEP_GIVEN_CELLS.load(Ordering::Relaxed)
    }

    /// Every non-zero set a consolidation asks for (at the top) taken as not
    /// bounded, as a fixpoint not settled in its rounds or time, or a cube
    /// led by another node, leaves it (for tests of what is done then).
    pub static UNBOUNDED_SETS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    pub(super) fn unbounded_sets() -> bool {
        UNBOUNDED_SETS.load(Ordering::Relaxed)
    }

    /// Memory (bytes) the non-zero sets of every cube are kept in
    /// (`Server.RuleSetCacheMb`): process-wide, a constant of 256 MB until
    /// a machine with far more memory, and one with far less, wanted
    /// another (architecture B6).
    pub static NZ_CACHE_BYTES: AtomicUsize = AtomicUsize::new(256 << 20);
    /// Memory (bytes) the statement sets are kept in
    /// (`Server.StatementSetCacheMb`).
    pub static STATEMENT_SETS_BYTES: AtomicUsize = AtomicUsize::new(128 << 20);

    pub(super) fn nz_cache_bytes() -> usize {
        NZ_CACHE_BYTES.load(Ordering::Relaxed)
    }

    pub(super) fn statement_sets_bytes() -> usize {
        STATEMENT_SETS_BYTES.load(Ordering::Relaxed)
    }

    /// Memory (bytes) the rule leaves consolidations worked out are kept
    /// in for later ones, every cube's together (`Server.RuleLeafCacheMb`;
    /// see `leaves`). 0: none are kept.
    pub static KEPT_LEAVES_BYTES: AtomicUsize = AtomicUsize::new(64 << 20);

    pub(super) fn kept_leaves_bytes() -> usize {
        KEPT_LEAVES_BYTES.load(Ordering::Relaxed)
    }

    /// Time (ns) a rule leaf takes to work out, on average over a block of
    /// a consolidation, from which the block's leaves are kept (see
    /// `leaves`): those cheaper are worked out again about as fast as
    /// they are kept and looked up. 0: every leaf is (for tests).
    pub static KEPT_LEAF_NANOS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(250);

    pub(super) fn kept_leaf_nanos() -> u64 {
        KEPT_LEAF_NANOS.load(Ordering::Relaxed)
    }

    /// Time (µs) a consolidation of a slice waits once it has the cells it
    /// works its leaves out from, before it does (for tests of a write
    /// meanwhile). 0: none.
    #[doc(hidden)]
    pub static PAUSE_AFTER_DETACHING_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    /// Time (µs) an update of kept totals waits once it is under way, before
    /// any leaf is worked out (for tests of who comes meanwhile). 0: none.
    #[doc(hidden)]
    pub static PAUSE_IN_UPDATE_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    pub(super) fn pause_in_update() {
        let us = PAUSE_IN_UPDATE_US.load(Ordering::Relaxed);
        if us > 0 {
            std::thread::sleep(std::time::Duration::from_micros(us));
        }
    }

    pub(super) fn pause_after_detaching() {
        let us = PAUSE_AFTER_DETACHING_US.load(Ordering::Relaxed);
        if us > 0 {
            std::thread::sleep(std::time::Duration::from_micros(us));
        }
    }

    /// Whether rules of many statements are compiled with an index of them
    /// (`false`: every cell is tested against each, to measure what the
    /// index saves).
    pub static STATEMENT_INDEX: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

    /// A setting changed for as long as this is held, and put back when it
    /// is dropped (a test that panics leaves nothing changed for the tests
    /// after it).
    #[must_use = "the setting is put back when this is dropped"]
    pub struct Held(Was);

    enum Was {
        Count(&'static AtomicUsize, usize),
        Time(&'static std::sync::atomic::AtomicU64, u64),
        Flag(&'static std::sync::atomic::AtomicBool, bool),
    }

    /// Sets a count for as long as the result is held.
    pub fn hold(setting: &'static AtomicUsize, value: usize) -> Held {
        Held(Was::Count(setting, setting.swap(value, Ordering::Relaxed)))
    }

    /// Sets a time for as long as the result is held.
    pub fn hold_time(setting: &'static std::sync::atomic::AtomicU64, value: u64) -> Held {
        Held(Was::Time(setting, setting.swap(value, Ordering::Relaxed)))
    }

    /// Sets a flag for as long as the result is held.
    pub fn hold_flag(setting: &'static std::sync::atomic::AtomicBool, value: bool) -> Held {
        Held(Was::Flag(setting, setting.swap(value, Ordering::Relaxed)))
    }

    impl Drop for Held {
        fn drop(&mut self) {
            match self.0 {
                Was::Count(setting, was) => setting.store(was, Ordering::Relaxed),
                Was::Time(setting, was) => setting.store(was, Ordering::Relaxed),
                Was::Flag(setting, was) => setting.store(was, Ordering::Relaxed),
            }
        }
    }
}

mod undefined;
use undefined::*;

mod kernel;
pub use kernel::kernel_kept_cells;
pub(crate) use kernel::{kept_cells_bytes, KeptCells};

mod leaves;
use kernel::*;
use leaves::Keeping;
pub(crate) use leaves::{drop_kept_leaves, kept_leaves_bytes};
pub use leaves::{kept_leaves, kept_leaves_held};

mod deps;
pub use deps::*;

mod sparsity;
pub(crate) use sparsity::kept::{cube_dropped, forget_cubes, forget_dropped};
pub use sparsity::stored::gives_leaves;
use sparsity::*;
