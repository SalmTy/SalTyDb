//! The leaves of a consolidation evaluated by kernels: in blocks, each in
//! rounds, a large block on several threads, split so that the cells of one
//! chain (a balance carried forward) stay with one thread where the rules
//! say how they fall into series (see `compile::Series`). How the leaves are
//! split decides only which kernel works a cell out, never its value: each
//! is summed afterwards in key order whatever thread gave it.

use super::*;

/// The blocks a consolidation's leaves are evaluated in: `block` keys each,
/// a block whose last series goes on past its end taking the rest of that
/// series in, up to twice `block` (only where the stepped position is the
/// first, so a series is a run of consecutive keys: the last position is
/// the most significant in the store's order). Contiguous, in order, none
/// empty, covering `0..keys.len()`.
pub(in crate::rules) fn leaf_blocks(
    keys: &KeySet,
    series: Option<Series>,
    block: usize,
) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    let block = block.max(1);
    let mut start = 0;
    std::iter::from_fn(move || {
        if start >= keys.len() {
            return None;
        }
        let mut end = keys.len().min(start + block);
        if let Some(s) = series.filter(|s| s.pos == 0) {
            end = series_end(keys, 0, s.skip, end, keys.len(), start + block * 2);
        }
        let range = start..end;
        start = end;
        Some(range)
    })
}

/// Where the series of the key at `offset + end - 1` ends: `end` moved on
/// past the keys after it of the same series (`Series::skip`), up to
/// `total` and `most` (where the stepped position is the first, the keys
/// of a series are consecutive). `end` itself at 0 or `total`.
pub(in crate::rules) fn series_end(
    keys: &KeySet,
    offset: usize,
    skip: u64,
    mut end: usize,
    total: usize,
    most: usize,
) -> usize {
    if end > 0 && end < total {
        let h = keys.series_hash(offset + end - 1, skip);
        while end < total.min(most) && keys.series_hash(offset + end, skip) == h {
            end += 1;
        }
    }
    end
}

/// Lets the kernels of a consolidation of more than one block share the
/// chained cells they work out (`KernelTables::run_chain`): a later block
/// reads the chains of the series an earlier one went through. As many as
/// the leaves times the chained statements (a cell of each at each leaf's
/// place): where a consolidation's leaves are a few places of long series
/// (the last period alone), every series lies in one block and there is
/// nothing to share; where they hold whole series, room for each.
pub(in crate::rules) fn share_chains(tables: Option<&KernelSet<'_>>, compiled: &Compiled, keys: &KeySet) {
    if let (Some(t), Some(s)) = (tables, compiled.series()) {
        if s.pos > 0 && keys.cells() > tuning::kernel_block() as u128 {
            let chained = compiled.statements.iter().filter(|s| s.chained).count();
            let room = usize::try_from(keys.cells()).unwrap_or(usize::MAX).saturating_mul(chained);
            t.tables[0].run_chain_room.store(room, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// How `kernel_rounds_split` hands the slots of a block to its threads.
pub(in crate::rules) enum KernelSplit<'f> {
    /// Equal contiguous chunks of the slots.
    Contiguous,
    /// Contiguous chunks, each end moved on by `align(end, len)` (past the
    /// rest of a series: where the stepped position is the first, a series
    /// is a run of consecutive slots).
    Aligned(&'f (dyn Fn(usize, usize) -> usize + Sync)),
    /// Contiguous chunks for the slots no chain can hold (`series(i)`
    /// `None`: the store's order, which the reads of stored cells follow);
    /// the others, gathered there with their series' hash, in buckets by it
    /// afterwards, several a thread, which the threads take one at a time as
    /// they finish one (largest first), each bucket's in their order (the
    /// store's order, so within a series the stepped position's elements by
    /// id: not necessarily the chain's order, which costs depth, not
    /// values). Where one bucket would hold more than twice a thread's share
    /// (every chained slot of the block in few series), those slots in even
    /// chunks first, each a limited way down a chain (see
    /// `chunks_of_chains`), and only the rest by series. The same where the
    /// series are few and long and the first slot of every chunk shows
    /// their chains cut short (see `first_slots_depth`).
    Series(&'f (dyn Fn(usize) -> Option<usize> + Sync)),
}

/// Ranges of `0..total` for `threads` threads, each end moved on by
/// `align`: contiguous, in order, none empty, at most `threads` of them,
/// the last ending at `total`, whatever `align` gives (less than its
/// argument included).
pub(in crate::rules) fn aligned_ranges(
    total: usize,
    threads: usize,
    align: &dyn Fn(usize, usize) -> usize,
) -> Vec<(usize, usize)> {
    let threads = threads.max(1);
    let per = total.div_ceil(threads);
    let mut ranges = Vec::with_capacity(threads);
    let mut cur = 0;
    while cur < total {
        let next = if ranges.len() + 1 == threads {
            total
        } else {
            align((cur + per).min(total), total).max(cur + 1).min(total)
        };
        ranges.push((cur, next - cur));
        cur = next;
    }
    ranges
}

/// Buckets of `series_buckets` a thread: with one a thread, a few series
/// (130 series of one size over 12 threads, spread by the hash of the
/// test below) left the fullest thread 1.2 times its share; taken by the threads as they finish one, a thread's load is its
/// share and part of a bucket.
pub(in crate::rules) const BUCKETS_PER_THREAD: usize = 8;

/// A slot a chain can hold: its series' hash and its place in the block.
/// (Eight bytes: a block has 262,144 slots or a few more, and they are
/// listed twice.)
type Chained = (u32, u32);

/// Chained slots, in slot order, in buckets by their hash,
/// `BUCKETS_PER_THREAD` a thread, each in slot order, the empty ones left
/// out and the largest first (the order the threads take them in).
fn series_buckets(chained: &[Chained], threads: usize) -> Vec<Vec<u32>> {
    let count = threads.max(1) * BUCKETS_PER_THREAD;
    let mut sizes = vec![0; count];
    for &(hash, _) in chained {
        sizes[hash as usize % count] += 1;
    }
    let mut buckets: Vec<Vec<u32>> = sizes.into_iter().map(Vec::with_capacity).collect();
    for &(hash, i) in chained {
        buckets[hash as usize % count].push(i);
    }
    buckets.retain(|b| !b.is_empty());
    buckets.sort_by_key(|b| std::cmp::Reverse(b.len()));
    buckets
}

/// Whether the largest of `series_buckets` of so many slots holds more than
/// twice a thread's even share (and 64 more): one thread would do the work
/// of many.
fn too_few_series(buckets: &[Vec<u32>], slots: usize, threads: usize) -> bool {
    buckets.first().is_some_and(|b| b.len() > 2 * slots.div_ceil(threads.max(1)) + 64)
}

/// How many cells down a chain a chunk of `slots` chained slots goes, the
/// longest series `longest` of them (see `chunks_of_chains`): as many as
/// the chunk has (two a slot: a period's opening and its closing), and no
/// more than leaves the chunk, going down the chains of every series, at
/// half of what the longest costs one thread. (Down five series of 16,000
/// periods as far as the chunk is long, it cost more than that series.)
fn chunk_depth(longest: usize, slots: usize, threads: usize) -> u32 {
    let per = slots.div_ceil(threads.max(1));
    let shared = longest as u64 * longest as u64 / slots.max(1) as u64;
    (2 * per as u64).min(shared).clamp(64, u64::from(tuning::kernel_depth()).max(64)) as u32
}

/// The slots of the longest series among `chained`, counted (a bucket of
/// `series_buckets` may hold two).
fn longest_series(chained: &[Chained]) -> usize {
    let mut sizes: rustc_hash::FxHashMap<u32, usize> = rustc_hash::FxHashMap::default();
    for &(hash, _) in chained {
        *sizes.entry(hash).or_default() += 1;
    }
    sizes.into_values().max().unwrap_or(0)
}

/// The shortest chain worth trying the first slots of the chunks for (see
/// `first_slots_depth`), in cells: a year of months.
const FIRST_SLOTS_LEAST: u64 = 24;

/// Whether series that are not too few (`too_few_series`) may still be
/// few and long: the largest bucket, as if it were one series, at least
/// `FIRST_SLOTS_LEAST` times as many slots as there are series of its
/// length. (Many short series, 3,000 of 12 periods or 130 of 400, are not:
/// nothing is counted or tried for them.)
fn few_long_series(buckets: &[Vec<u32>], slots: usize) -> bool {
    buckets.first().is_some_and(|b| b.len() as u64 * b.len() as u64 / slots.max(1) as u64 >= FIRST_SLOTS_LEAST)
}

/// How many cells down a chain the first slot of each even chunk of
/// `slots` chained slots is tried, the longest series `longest` of them,
/// to see whether stored values cut the chains short: a sixteenth of a
/// chunk's slots (what a first slot out of reach costs its thread: 3% of
/// its share. A quarter of a series down, one series of 3,000 periods on
/// two threads cost half as much again), and no more than `chunk_depth`
/// goes for several series. `None` under `FIRST_SLOTS_LEAST`: by series.
fn first_slots_depth(longest: usize, slots: usize, threads: usize) -> Option<u32> {
    let per = slots.div_ceil(threads.max(1)) as u64;
    let shared = longest as u64 * longest as u64 / slots.max(1) as u64;
    let depth = (per / 16).min(shared).min(u64::from(tuning::kernel_depth()));
    (depth >= FIRST_SLOTS_LEAST).then_some(depth as u32)
}

/// Chained slots of too few series, in even chunks, one a thread, each as
/// far as the first cell whose chain goes further down than `chunk_depth`.
/// Fills the slots worked out and gives those left, with the rule cells
/// worked out in all and by the chunk that worked out most; what the
/// chunks remembered of the chains is left to those who take the rest
/// (`Kernels::hand_over`), which then go on from there and not from the
/// first period. (With no limit the threads did each other's work again,
/// 170,833 cells for the 79,998 of two series of 20,000 periods on 12
/// threads, and past `KERNEL_DEPTH` the total was an error. By series
/// alone, one thread a series, 40,000 leaves whose chains stored balances
/// cut every 12 periods took up to four times as long as in chunks.)
fn chunks_of_chains<'a>(
    tables: &'a KernelSet<'a>,
    defer: bool,
    chained: &[Chained],
    threads: usize,
    most_depth: u32,
    one: &(dyn Fn(&Kernels<'a>, usize) -> f64 + Sync),
    slots: &mut [f64],
) -> (Vec<Chained>, u64, u64) {
    let per = chained.len().div_ceil(threads);
    let chunks: Vec<_> = crate::par::scope(|s| {
        let workers: Vec<_> = chained
            .chunks(per)
            .map(|chunk| {
                crate::par::spawn(s, move || {
                    let kernel = Kernels { slice_totals: true, most_depth, ..Kernels::deferring(tables, defer) };
                    let mut out = Vec::with_capacity(chunk.len());
                    for &(_, i) in chunk {
                        let v = one(&kernel, i as usize);
                        // (Given up: `v` is no answer, nor is any after it.)
                        if kernel.gave_up() {
                            break;
                        }
                        out.push(v);
                    }
                    (out, kernel.reads(), kernel.hand_over())
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().expect("kernel thread")).collect()
    });
    let (mut left, mut reads, mut most, mut chains) = (Vec::new(), 0, 0, Vec::new());
    for (chunk, (out, n, chain)) in chained.chunks(per).zip(chunks) {
        left.extend_from_slice(&chunk[out.len()..]);
        for (&(_, i), v) in chunk.iter().zip(out) {
            slots[i as usize] = v;
        }
        reads += n;
        most = most.max(n);
        chains.push(chain);
    }
    if !left.is_empty() {
        let handed: usize = chains.iter().map(CellMap::len).sum();
        stats::bump(|s| s.kernel_series_handed += handed as u64);
        for chain in chains {
            tables.tables[0].take_over(chain);
        }
    }
    (left, reads, most)
}

/// What the fullest of `threads` threads holds of `loads` (the buckets'
/// cells, in the order they are taken) when each goes to the thread with
/// the least so far.
fn fullest_thread(loads: &[u64], threads: usize) -> u64 {
    let mut held = vec![0u64; threads.max(1)];
    for load in loads {
        *held.iter_mut().min().expect("a thread") += load;
    }
    held.into_iter().max().unwrap_or(0)
}

/// The leaves that can be cells of a chain: at every position the chained
/// statements all pin to leaves (the measure, the desk a balance is carried
/// on), one of the elements they pin. The others are no chain's, whatever
/// their series' hash (which leaves the measure out): grouped by
/// it, every stored leaf of a unit under a total went to one thread, out of
/// the store's order: a balance carried forward over two months (260
/// cells, 12 threads) took 21.1 ms against 18.0 ms in even chunks, 17.4
/// before the split by series. A hint for the work split alone.
pub(in crate::rules) struct ChainPins(Vec<(usize, Vec<ElementId>)>);

impl ChainPins {
    pub(in crate::rules) fn of(compiled: &Compiled, dims: &[Arc<Dimension>]) -> ChainPins {
        let Some(series) = compiled.series() else { return ChainPins(Vec::new()) };
        let chained: Vec<_> = compiled
            .statements
            .iter()
            .filter(|s| s.chained && matches!(s.qualifier, Qualifier::Any | Qualifier::Leaf))
            .collect();
        let mut pins = Vec::new();
        for (p, d) in dims.iter().enumerate().take(64) {
            if p == series.pos || chained.is_empty() {
                continue;
            }
            let mut ids = Vec::new();
            let leaves = chained.iter().all(|s| match s.area.iter().find(|(q, _)| *q == p) {
                Some((_, x)) if x.iter().all(|id| d.element(*id).is_some_and(|e| e.etype.is_leaf())) => {
                    ids.extend_from_slice(x);
                    true
                }
                _ => false,
            });
            if leaves {
                ids.sort_unstable();
                ids.dedup();
                pins.push((p, ids));
            }
        }
        ChainPins(pins)
    }

    /// Whether a chain can hold the leaf at `key`.
    pub(in crate::rules) fn holds(&self, key: &[ElementId]) -> bool {
        self.0.iter().all(|(p, ids)| key.get(*p).is_some_and(|e| ids.binary_search(e).is_ok()))
    }
}

/// Fills the slots still unset with what `cell` gives for their places,
/// evaluated by kernels, large blocks on several threads (split as `split`
/// says), in rounds: the totals of other cubes the cells read that are too
/// large to walk are asked for in one round, read together (see
/// `KernelSet::fetch`), and the cells that waited for them evaluated in the
/// next. A round that asks for nothing ends them, and the last reads what
/// is still missing one by one. A cell a kernel cannot work out is left as
/// `VALUE_NONE` (not tried again), one still waiting as `VALUE_UNSET`.
///
/// Totals the cells read are summed together between rounds from the cells
/// that can be non-zero (`slice_totals`): walked combination by
/// combination, a balance carried forward month by month over the net
/// income of every cost center, 55,000 combinations each, took 20 s for
/// 258 totals of a ledger; a margin over 16,695 item-partner rows read 33
/// million rule cells, 39 s.
pub(in crate::rules) fn kernel_rounds_split<'a>(
    tables: &'a KernelSet<'a>,
    slots: &mut [f64],
    split: KernelSplit<'_>,
    cell: &(dyn Fn(&Kernels<'a>, usize) -> Option<f64> + Sync),
) {
    let mut last_read = 0;
    for round in 0..KERNEL_FETCH_MOST {
        let defer = defers(round, last_read);
        stats::bump(|s| s.kernel_rounds += 1);
        let one = |kernel: &Kernels<'a>, i: usize| {
            kernel.deferred.set(false);
            match cell(kernel, i) {
                Some(v) => v,
                None if kernel.deferred.get() => f64::from_bits(VALUE_UNSET),
                None => f64::from_bits(VALUE_NONE),
            }
        };
        let part = |from: usize, slots: &mut [f64]| {
            let kernel = Kernels { slice_totals: true, ..Kernels::deferring(tables, defer) };
            for (n, slot) in slots.iter_mut().enumerate() {
                if slot.to_bits() == VALUE_UNSET {
                    *slot = one(&kernel, from + n);
                }
            }
            kernel.reads()
        };
        {
            // The cores other scans and kernels leave free (see
            // cube::take_threads), given back while the totals are read.
            let busy = (slots.len() >= tuning::kernel_parallel_cells()).then(crate::cube::take_threads);
            let threads = busy.as_ref().map_or(1, |b| {
                tuning::kernel_threads().unwrap_or(b.0).min(slots.len() / tuning::kernel_thread_cells()).max(1)
            });
            if let (KernelSplit::Series(series), true) = (&split, threads > 1) {
                // The slots no chain holds in even chunks, the chained ones
                // gathered with their series' hash.
                let mut chained: Vec<Chained> = crate::par::scope(|s| {
                    let mut rest = &mut *slots;
                    let mut workers = Vec::with_capacity(threads);
                    for (from, len) in aligned_ranges(rest.len(), threads, &|end, _| end) {
                        let (chunk, after) = rest.split_at_mut(len);
                        rest = after;
                        let one = &one;
                        workers.push(crate::par::spawn(s, move || {
                            let kernel = Kernels { slice_totals: true, ..Kernels::deferring(tables, defer) };
                            let mut chained = Vec::new();
                            for (n, slot) in chunk.iter_mut().enumerate() {
                                if slot.to_bits() == VALUE_UNSET {
                                    match series(from + n) {
                                        Some(hash) => chained.push((hash as u32, (from + n) as u32)),
                                        None => *slot = one(&kernel, from + n),
                                    }
                                }
                            }
                            chained
                        }));
                    }
                    workers.into_iter().flat_map(|w| w.join().expect("kernel thread")).collect()
                });
                let mut buckets = series_buckets(&chained, threads);
                stats::bump(|s| s.kernel_series_cells += chained.len() as u64);
                // (Again while they get half of the slots done: a chunk left
                // because the one before it was not done yet is a step from
                // it now. Else the chains are long, and a thread takes one.)
                let mut half = true;
                // Series enough for the threads, but few and long: by series
                // every thread walks every period from the first at once (and
                // each works out what the rules need of a period, where the
                // even chunks meet each period once), and two series fall to
                // one thread. Where stored balances cut the chains short the
                // even chunks do better (12 listed items of 4,000 periods cut
                // every 12, twelve threads: 386 ms against 660): the first
                // slot of each chunk says so, a short way down. All within
                // reach: the chunks, that far down; else by series as before.
                let mut short = None;
                if !too_few_series(&buckets, chained.len(), threads) && few_long_series(&buckets, chained.len()) {
                    if let Some(depth) = first_slots_depth(longest_series(&chained), chained.len(), threads) {
                        let per = chained.len().div_ceil(threads);
                        let firsts: Vec<Chained> = chained.iter().step_by(per).copied().collect();
                        let (left, reads, most) =
                            chunks_of_chains(tables, defer, &firsts, firsts.len(), depth, &one, slots);
                        short = left.is_empty().then_some(depth);
                        stats::bump(|s| {
                            s.kernel_series_firsts += 1;
                            s.kernel_series_reads += reads;
                            s.kernel_series_busiest += most;
                        });
                    }
                }
                while half
                    && !chained.is_empty()
                    && (short.is_some() || too_few_series(&buckets, chained.len(), threads))
                {
                    let depth = short.unwrap_or_else(|| chunk_depth(buckets[0].len(), chained.len(), threads));
                    drop(std::mem::take(&mut buckets));
                    let (left, reads, most) = chunks_of_chains(tables, defer, &chained, threads, depth, &one, slots);
                    half = left.len() * 2 <= chained.len();
                    chained = left;
                    buckets = series_buckets(&chained, threads);
                    stats::bump(|s| {
                        s.kernel_series_uneven += 1;
                        s.kernel_series_reads += reads;
                        s.kernel_series_busiest += most;
                    });
                }
                drop(chained);
                if !buckets.is_empty() {
                    stats::bump(|s| s.kernel_series_splits += 1);
                    // (Each thread takes the next bucket as it finishes one.)
                    let taken = std::sync::atomic::AtomicUsize::new(0);
                    let results: Vec<Vec<(usize, Vec<f64>, u64)>> = crate::par::scope(|s| {
                        let workers: Vec<_> = (0..threads.min(buckets.len()))
                            .map(|_| {
                                let (one, buckets, taken) = (&one, &buckets, &taken);
                                crate::par::spawn(s, move || {
                                    let kernel = Kernels { slice_totals: true, ..Kernels::deferring(tables, defer) };
                                    let mut out = Vec::new();
                                    loop {
                                        let b = taken.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                        let Some(bucket) = buckets.get(b) else { break };
                                        let before = kernel.reads();
                                        let values = bucket.iter().map(|&i| one(&kernel, i as usize)).collect();
                                        out.push((b, values, kernel.reads() - before));
                                    }
                                    out
                                })
                            })
                            .collect();
                        workers.into_iter().map(|w| w.join().expect("kernel thread")).collect()
                    });
                    let mut loads = vec![0; buckets.len()];
                    for (b, values, reads) in results.into_iter().flatten() {
                        loads[b] = reads;
                        for (&i, v) in buckets[b].iter().zip(values) {
                            slots[i as usize] = v;
                        }
                    }
                    stats::bump(|s| {
                        s.kernel_series_reads += loads.iter().sum::<u64>();
                        s.kernel_series_busiest += fullest_thread(&loads, threads);
                    });
                }
            } else if threads > 1 {
                let ranges = match &split {
                    KernelSplit::Aligned(align) => aligned_ranges(slots.len(), threads, align),
                    _ => aligned_ranges(slots.len(), threads, &|end, _| end),
                };
                let reads: Vec<u64> = crate::par::scope(|s| {
                    let mut rest = &mut *slots;
                    let mut workers = Vec::with_capacity(ranges.len());
                    for (from, len) in ranges {
                        let (chunk, after) = rest.split_at_mut(len);
                        rest = after;
                        let part = &part;
                        workers.push(crate::par::spawn(s, move || part(from, chunk)));
                    }
                    workers.into_iter().map(|w| w.join().expect("kernel thread")).collect()
                });
                // (Runs of whole series, a thread each: counted as the
                // series gathered by their hash are.)
                if let KernelSplit::Aligned(_) = &split {
                    stats::bump(|s| {
                        s.kernel_series_splits += 1;
                        s.kernel_series_reads += reads.iter().sum::<u64>();
                        s.kernel_series_busiest += reads.iter().copied().max().unwrap_or(0);
                    });
                }
            } else {
                part(0, slots);
            }
        }
        if !defer {
            break;
        }
        last_read = tables.fetch();
        if last_read == 0 {
            break;
        }
    }
}

pub(in crate::rules) fn kernel_rounds<'a>(
    tables: &'a KernelSet<'a>,
    slots: &mut [f64],
    cell: &(dyn Fn(&Kernels<'a>, usize) -> Option<f64> + Sync),
) {
    kernel_rounds_split(tables, slots, KernelSplit::Contiguous, cell);
}

/// The values of a block of rule leaves (`0` for those not `wanted`). With
/// a detached view, kernels evaluate what they can, large blocks on several
/// threads; the other leaves are read the usual way.
pub(in crate::rules) fn leaf_values(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    tables: Option<&KernelSet<'_>>,
    keys: &KeySet,
    block: std::ops::Range<usize>,
    wanted: &(dyn Fn(&[ElementId]) -> bool + Sync),
    keep: Option<&Keeping>,
    out: &mut Vec<f64>,
) -> Result<()> {
    crate::cancel::check()?;
    out.clear();
    // A NaN payload no computation produces: still to be read.
    out.resize(block.len(), f64::from_bits(VALUE_UNSET));
    // Leaves earlier consolidations worked out (of any shape) as they are.
    let found = keep.map(|k| k.fill(keys, block.clone(), wanted, out)).unwrap_or_default();
    let started = std::time::Instant::now();
    if let Some(tables) = tables.filter(|_| !found.iter().all(|f| *f) || found.is_empty()) {
        let cell = |kernel: &Kernels<'_>, i: usize| {
            let k = keys.key(block.start + i);
            if wanted(&k) {
                kernel.leaf(&k, 0)
            } else {
                Some(0.0)
            }
        };
        // The cells of one series to one thread (see `compile::Series`),
        // where a chain can hold them.
        let pins = ChainPins::of(compiled, dims);
        let series = |i: usize| {
            let s = compiled.series()?;
            pins.holds(&keys.key(block.start + i)).then(|| keys.series_hash(block.start + i, s.skip) as usize)
        };
        let align = |end: usize, total: usize| {
            compiled.series().map_or(end, |s| series_end(keys, block.start, s.skip, end, total, total))
        };
        // (Every position left out: one series in all, the period first or
        // not. As one run it would be one thread's however short its chains.)
        let one_series = |s: Series| (0..dims.len()).all(|p| s.skip & (1 << p) != 0);
        let split = match compiled.series() {
            Some(s) if s.pos > 0 || one_series(s) => KernelSplit::Series(&series),
            Some(_) => KernelSplit::Aligned(&align),
            None => KernelSplit::Contiguous,
        };
        kernel_rounds_split(tables, out, split, &cell);
        for slot in out.iter_mut() {
            if slot.to_bits() == VALUE_NONE {
                *slot = f64::from_bits(VALUE_UNSET);
            }
        }
    }
    for (i, slot) in out.iter_mut().enumerate() {
        if slot.to_bits() == VALUE_UNSET {
            crate::cancel::check_every(i, 4096)?;
            let k = keys.key(block.start + i);
            *slot = match wanted(&k).then(|| read(model, cube, compiled, dims, &k)).transpose()? {
                Some((CellValue::Number(v), _)) => v,
                _ => 0.0,
            };
        }
    }
    if let Some(k) = keep {
        k.keep(model, cube, compiled, keys, block, out, &found, wanted, started.elapsed());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(h: &mut u64) -> u64 {
        *h = h.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        *h >> 33
    }

    /// Ranges for threads tile the slots: contiguous, in order, none empty,
    /// no more than the threads, the last ending at the end, whatever the
    /// alignment gives (its argument, the end, a jump forward or back).
    #[test]
    fn aligned_ranges_tile_the_slots_whatever_the_alignment() {
        let mut h = 5;
        for case in 0..20_000 {
            let total = 1 + next(&mut h) as usize % 5000;
            let threads = 1 + next(&mut h) as usize % 64;
            let kind = case % 4;
            let jump = next(&mut h) as usize % 300;
            let align = move |end: usize, total: usize| match kind {
                0 => end,
                1 => total,
                2 => end + jump,
                _ => end.saturating_sub(jump),
            };
            let ranges = aligned_ranges(total, threads, &align);
            assert!(!ranges.is_empty() && ranges.len() <= threads, "{total} {threads} {kind}: {ranges:?}");
            let mut at = 0;
            for (from, len) in &ranges {
                assert_eq!(*from, at, "{total} {threads} {kind}");
                assert!(*len > 0);
                at += len;
            }
            assert_eq!(at, total);
        }
        // Without alignment: even chunks, as the plain split makes them.
        assert_eq!(aligned_ranges(10, 3, &|e, _| e), vec![(0, 4), (4, 4), (8, 2)]);
        assert_eq!(aligned_ranges(10, 1, &|e, _| e), vec![(0, 10)]);
    }

    /// Buckets by hash hold each chained slot once, in slot order; slots
    /// that hash alike share a bucket; and one that would take more than
    /// twice a thread's share is told.
    #[test]
    fn buckets_hold_each_chained_slot_once_and_too_few_series_are_told() {
        // Ten slots a series, the series spread by a hash; every seventh
        // slot no chain's (not gathered).
        let hash = |i: usize| (i / 10).wrapping_mul(0x9e37_79b9);
        let chained: Vec<Chained> = (0..1000).filter(|i| i % 7 != 0).map(|i| (hash(i) as u32, i as u32)).collect();
        let buckets = series_buckets(&chained, 4);
        assert!(!too_few_series(&buckets, chained.len(), 4));
        assert!(buckets.len() > 4 && buckets.len() <= 4 * BUCKETS_PER_THREAD);
        for b in &buckets {
            assert!(b.windows(2).all(|w| w[0] < w[1]), "in slot order");
            let home = hash(b[0] as usize) as u32 as usize % (4 * BUCKETS_PER_THREAD);
            assert!(
                b.iter().all(|j| hash(*j as usize) as u32 as usize % (4 * BUCKETS_PER_THREAD) == home),
                "one bucket a hash"
            );
        }
        let mut seen: Vec<u32> = buckets.iter().flatten().copied().collect();
        seen.sort_unstable();
        let want: Vec<u32> = (0..1000).filter(|i| i % 7 != 0).collect();
        assert_eq!(seen, want);
        // Every slot of one series: one thread would do it all.
        let one: Vec<Chained> = (0..1000).map(|i| (3, i)).collect();
        let buckets = series_buckets(&one, 4);
        assert_eq!(buckets, vec![(0..1000).collect::<Vec<_>>()]);
        assert!(too_few_series(&buckets, 1000, 4));
        // Two series for eight threads: no more than twice a share and 64.
        let two = |n: usize| {
            let chained: Vec<Chained> = (0..n as u32).map(|i| (i % 2, i)).collect();
            too_few_series(&series_buckets(&chained, 8), n, 8)
        };
        assert!(two(4096));
        assert!(!two(100), "small blocks: within the 64");
        assert!(!too_few_series(&series_buckets(&[], 8), 0, 8), "no slot");
    }

    /// How far down a chain the chunks go: as many cells as a chunk has (two
    /// a slot), less where that for every series is more than half of what
    /// the longest costs; 64 at least, what a kernel follows at most.
    #[test]
    fn a_chunk_goes_no_further_down_than_pays() {
        // A year of days (730 cells) in one series or two of ten years.
        assert_eq!(chunk_depth(3_650, 3_650, 8), 914);
        assert_eq!(chunk_depth(3_650, 7_300, 12), 1_218);
        assert_eq!(chunk_depth(40_000, 40_000, 12), 6_668);
        // Five series of 16,000: 3,200 down each are 16,000 of its 32,000.
        assert_eq!(chunk_depth(16_000, 80_000, 12), 3_200);
        assert_eq!(chunk_depth(70, 70, 12), 64);
        assert_eq!(chunk_depth(200_000, 200_000, 4), KERNEL_DEPTH);
        assert_eq!(chunk_depth(0, 0, 0), 64);
    }

    /// How far down the first slot of each chunk is tried: a sixteenth of a
    /// chunk's slots, no further than going down every series pays (the
    /// longest squared over the slots), not at all under a year of months
    /// in cells, and what a kernel follows at most.
    #[test]
    fn the_first_slots_are_tried_a_sixteenth_of_a_chunk_down_at_most() {
        // 12 series of 4,000 on 11 threads: 4,364 slots a chunk.
        assert_eq!(first_slots_depth(4_000, 48_000, 11), Some(272));
        // On 4 threads the series bound it: 4,000 squared over 48,000.
        assert_eq!(first_slots_depth(4_000, 48_000, 4), Some(333));
        assert_eq!(first_slots_depth(1_000, 12_000, 8), Some(83));
        assert_eq!(first_slots_depth(1_000, 12_000, 12), Some(62));
        // One series of 3,000 on two threads: 93 cells, not a quarter of it.
        assert_eq!(first_slots_depth(3_000, 3_000, 2), Some(93));
        // 40 series of 4,000: 100 cells, so chains cut every 100 periods
        // (200 cells) stay by series.
        assert_eq!(first_slots_depth(4_000, 160_000, 12), Some(100));
        // The floor, from either bound.
        assert_eq!(first_slots_depth(760, 24_000, 12), Some(24));
        assert_eq!(first_slots_depth(750, 24_000, 12), None);
        assert_eq!(first_slots_depth(4_000, 4_608, 12), Some(24));
        assert_eq!(first_slots_depth(4_000, 4_596, 12), None);
        // Many short series, and none.
        assert_eq!(first_slots_depth(12, 36_000, 12), None);
        assert_eq!(first_slots_depth(400, 52_000, 12), None);
        assert_eq!(first_slots_depth(0, 0, 0), None);
        assert_eq!(first_slots_depth(600_000, 600_000, 2), Some(KERNEL_DEPTH));
    }

    /// The longest series is counted by its hash, whatever bucket it shares
    /// (two of twelve series in one bucket say twice its length), and few
    /// long series are told from many short ones by the largest bucket.
    #[test]
    fn the_longest_series_is_counted_and_few_long_series_are_told() {
        // Hashes 0..12 and 96 on 12 threads: 0 and 96 share a bucket.
        let series = |n: u32, len: u32, hash: fn(u32) -> u32| -> Vec<Chained> {
            (0..n * len).map(|i| (hash(i % n), i)).collect()
        };
        let chained = series(13, 1_000, |s| if s == 12 { 96 } else { s });
        let buckets = series_buckets(&chained, 12);
        assert_eq!((buckets.len(), buckets[0].len()), (12, 2_000));
        assert_eq!(longest_series(&chained), 1_000);
        assert!(!too_few_series(&buckets, chained.len(), 12));
        assert!(few_long_series(&buckets, chained.len()));
        // Series of unequal length: the longest.
        let uneven: Vec<Chained> = (0..900).map(|i| (u32::from(i % 3 == 0), i)).collect();
        assert_eq!(longest_series(&uneven), 600);
        assert_eq!(longest_series(&[]), 0);
        // 3,000 series of a year, 130 of 400 periods, 200 of 300: short.
        for (n, len) in [(3_000, 12), (130, 400), (200, 300)] {
            let chained = series(n, len, |s| s.wrapping_mul(0x9e37_79b9));
            let buckets = series_buckets(&chained, 12);
            assert!(!few_long_series(&buckets, chained.len()), "{n} series of {len}: {}", buckets[0].len());
        }
        // 24 slots of the largest bucket's square a slot: the least.
        let buckets = vec![vec![0u32; 240]];
        assert!(few_long_series(&buckets, 2_400));
        assert!(!few_long_series(&buckets, 2_401));
        assert!(!few_long_series(&[], 0));
    }

    /// A few series of one size (130 units of a balance carried forward,
    /// the period second, so their keys interleave) over 12 threads: taken
    /// a bucket at a time, largest first, by whichever thread is least
    /// loaded (equal cost a slot), no thread holds much more than its share.
    /// (One bucket a thread: the fullest had 1.2 times its share.)
    #[test]
    fn buckets_taken_as_threads_finish_leave_none_much_over_its_share() {
        for (series, per, threads) in [(130usize, 677usize, 12usize), (130, 50, 12), (40, 300, 8), (500, 20, 12)] {
            let hash = |i: usize| {
                let h = ((i % series) as u64).wrapping_add(0x517c_c1b7_2722_0a95).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                (h ^ (h >> 32)) as usize
            };
            let chained: Vec<Chained> = (0..series * per).map(|i| (hash(i) as u32, i as u32)).collect();
            let buckets = series_buckets(&chained, threads);
            assert!(buckets.windows(2).all(|w| w[0].len() >= w[1].len()), "largest first");
            assert!(buckets.iter().all(|b| !b.is_empty()));
            let mut loads = vec![0usize; threads];
            for b in &buckets {
                *loads.iter_mut().min().unwrap() += b.len();
            }
            let share = (series * per).div_ceil(threads);
            let most = *loads.iter().max().unwrap();
            assert!(
                most * 100 <= share * 115,
                "{series} series of {per} over {threads}: {most} against a share of {share}"
            );
        }
    }

    /// Blocks of a consolidation's leaves: contiguous, in order, none
    /// empty, covering every key; at most twice the block where the period
    /// is the first position, its last series then whole in it (the next
    /// block starts with another series, unless the block is full).
    #[test]
    fn blocks_cover_every_key_and_take_the_rest_of_a_series_in() {
        // Keys (period, item, measure): series by item and measure, the
        // period first, so a series is a run of `periods` keys.
        for (periods, items, block) in [(5, 7, 3), (12, 4, 12), (12, 4, 13), (3, 50, 1), (40, 3, 7), (1, 9, 4)] {
            let mut flat = Vec::new();
            for m in 0..2u32 {
                for i in 0..items as u32 {
                    for p in 0..periods as u32 {
                        flat.extend([p, i, m]);
                    }
                }
            }
            let keys = KeySet::from_flat(3, flat);
            let series = Series { pos: 0, skip: 0b101 };
            for s in [None, Some(series), Some(Series { pos: 1, skip: 0b110 })] {
                let blocks: Vec<_> = leaf_blocks(&keys, s, block).collect();
                let mut at = 0;
                for b in &blocks {
                    assert_eq!(b.start, at);
                    assert!(!b.is_empty() && b.len() <= 2 * block);
                    at = b.end;
                }
                assert_eq!(at, keys.len(), "{periods} {items} {block} {s:?}");
                match s {
                    Some(Series { pos: 0, .. }) => {
                        for b in &blocks[..blocks.len() - 1] {
                            let h = |i: usize| keys.series_hash(i, series.skip);
                            assert!(b.len() == 2 * block || h(b.end - 1) != h(b.end), "{periods} {block}: {b:?}");
                        }
                    }
                    _ => assert!(blocks.iter().all(|b| b.len() <= block)),
                }
            }
        }
    }

    /// Where a series ends: past the keys after `end - 1` of its series,
    /// no further than `total` and `most`; `end` itself at either end.
    #[test]
    fn a_series_ends_past_its_last_key() {
        // (period, item): five periods of each of four items.
        let flat: Vec<ElementId> = (0..4).flat_map(|i| (0..5).flat_map(move |p| [p, i])).collect();
        let keys = KeySet::from_flat(2, flat);
        let skip = 0b01;
        assert_eq!(series_end(&keys, 0, skip, 3, 20, 20), 5);
        assert_eq!(series_end(&keys, 0, skip, 5, 20, 20), 5, "at a series' end already");
        assert_eq!(series_end(&keys, 0, skip, 6, 20, 20), 10);
        assert_eq!(series_end(&keys, 0, skip, 6, 20, 8), 8, "no further than most");
        assert_eq!(series_end(&keys, 0, skip, 6, 7, 20), 7, "no further than total");
        assert_eq!(series_end(&keys, 0, skip, 0, 20, 20), 0);
        assert_eq!(series_end(&keys, 0, skip, 20, 20, 20), 20);
        // From an offset: the slots of a block starting at key 10.
        assert_eq!(series_end(&keys, 10, skip, 2, 10, 10), 5);
        // The item skipped instead: every key a series of five periods? No:
        // keys equal but for the item are periods apart, not consecutive.
        assert_eq!(series_end(&keys, 0, 0b10, 3, 20, 20), 3);
    }
}
