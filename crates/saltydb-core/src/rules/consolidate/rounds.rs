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
    /// series are few and long and a slot of each shows their chains cut
    /// short (see `a_slot_of_each`).
    Series(&'f (dyn Fn(usize) -> Option<usize> + Sync)),
    /// The same where a series is a run of consecutive slots (the stepped
    /// position is the first): `end(i, most)` is where the run slot `i` is
    /// in ends, or `most` if it goes on past it. Where the runs are short
    /// against a thread's share, contiguous chunks of whole runs, with
    /// nothing gathered (see `ranges_of_runs`).
    Runs(&'f (dyn Fn(usize) -> Option<usize> + Sync), &'f (dyn Fn(usize, usize) -> usize + Sync)),
}

/// `0..total` in even ranges for `threads` threads, as (start, length):
/// contiguous, in order, none empty, at most `threads` of them.
fn even_ranges(total: usize, threads: usize) -> Vec<(usize, usize)> {
    let per = total.div_ceil(threads.max(1)).max(1);
    (0..total).step_by(per).map(|from| (from, per.min(total - from))).collect()
}

/// `even_ranges` with each end moved on past the run it falls in (`end` of
/// `KernelSplit::Runs`), so that every run is one thread's. `None` where
/// one of those runs goes on for more than a quarter of a share: too few
/// for the threads to have about the same. (Gathered by series like the
/// others, 3,000 runs of a year took an eighth longer, 200 of 3,000 periods
/// a tenth.)
fn ranges_of_runs(
    total: usize,
    threads: usize,
    end: &(dyn Fn(usize, usize) -> usize + Sync),
) -> Option<Vec<(usize, usize)>> {
    let mut ranges = even_ranges(total, threads);
    let most = ranges.first()?.1 / 4;
    let mut from = 0;
    for range in &mut ranges {
        let mut to = range.0 + range.1;
        if to < total {
            let past = (to + most).min(total);
            let run = end(to, past);
            if run == past {
                return None;
            }
            // (Between two runs already: it stays there.)
            if end(to - 1, past) != to {
                to = run;
            }
        }
        *range = (from, to - from);
        from = to;
    }
    Some(ranges)
}

/// Buckets of `series_buckets` a thread: with one a thread, a few series
/// (130 series of one size over 12 threads, spread by the hash of the
/// test below) left the fullest thread 1.2 times its share; taken by the
/// threads as they finish one, a thread's load is its share and part of a
/// bucket.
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

/// The series among `chained`: the slots of each by its hash, counted (a
/// bucket of `series_buckets` may hold two).
fn series_sizes(chained: &[Chained]) -> rustc_hash::FxHashMap<u32, usize> {
    let mut sizes: rustc_hash::FxHashMap<u32, usize> = rustc_hash::FxHashMap::default();
    for &(hash, _) in chained {
        *sizes.entry(hash).or_default() += 1;
    }
    sizes
}

/// Where the even chunks of `chained` start in each series (`series_sizes`),
/// one slot a series, in slot order: from the start of every chunk but the
/// first (which starts where the chains do) the next slots of series not
/// taken yet, as many a chunk as gives each series one. There the chunks go
/// down the chains, and further on in a chunk a leaf reads what the ones
/// before it left. Where the period is first among the dimensions, a series
/// a run of slots, those no chunk starts in are not looked for. (The first
/// slot of every chunk alone was the same series' each time where the
/// threads divide the periods: that one cut short, of twenty-four, had one
/// thread of two do all the work.)
fn a_slot_of_each(chained: &[Chained], threads: usize, mut sizes: rustc_hash::FxHashMap<u32, usize>) -> Vec<Chained> {
    let per = chained.len().div_ceil(threads.max(1)).max(1);
    let later = chained.chunks(per).len().saturating_sub(1).max(1);
    let each = sizes.len().div_ceil(later);
    let mut found = Vec::with_capacity(sizes.len());
    for chunk in chained.chunks(per).skip(1) {
        found.extend(chunk.iter().filter(|slot| sizes.remove(&slot.0).is_some()).take(each));
    }
    found
}

/// How many cells down a chain a slot of each series among `slots` chained
/// slots is tried, the longest series `longest` of them, to see whether
/// stored values cut the chains short: a thread's share of the longest, a
/// twelfth of it at most. One out of reach costs a twenty-fourth of what its
/// series holds (two cells a slot); all within reach, the chunks, which go
/// back to the cut before their start in every series, work out a quarter
/// over again at most. Less far down where the series are many (three times
/// the longest over their number): by series they are then shared out
/// evenly, and what the rules need of a period is worked out for several at
/// once. `None` under a year of months (24 cells): by series.
fn tried_depth(longest: usize, slots: usize, threads: usize) -> Option<u32> {
    let shared = 3 * longest as u64 * longest as u64 / slots.max(1) as u64;
    let depth = (longest as u64 / threads.max(12) as u64).min(shared).min(u64::from(tuning::kernel_depth()));
    (depth >= 24).then_some(depth as u32)
}

/// The kernels of one thread for a round: large totals are read together,
/// and asked for first where the round defers them.
fn round_kernels<'a>(tables: &'a KernelSet<'a>, defer: bool) -> Kernels<'a> {
    Kernels { slice_totals: true, ..Kernels::deferring(tables, defer) }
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
                    let kernel = Kernels { most_depth, ..round_kernels(tables, defer) };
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
        let handed: usize = chains.iter().flatten().map(CellMap::len).sum();
        stats::bump(|s| s.kernel_series_handed += handed as u64);
        for chain in chains {
            tables.take_over(chain);
        }
    }
    (left, reads, most)
}

/// The slots of `series_buckets` worked out by `threads` threads, each
/// taking the next bucket as it finishes one, with one kernel for all it
/// takes (what the rules need of a period is remembered from one series to
/// the next). The rule cells worked out for each bucket.
fn buckets_of_series<'a>(
    tables: &'a KernelSet<'a>,
    defer: bool,
    buckets: &[Vec<u32>],
    threads: usize,
    each: &(dyn Fn(&Kernels<'a>, usize) -> f64 + Sync),
    slots: &mut [f64],
) -> Vec<u64> {
    let taken = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<Vec<(usize, Vec<f64>, u64)>> = crate::par::scope(|s| {
        let workers: Vec<_> = (0..threads.min(buckets.len()))
            .map(|_| {
                let taken = &taken;
                crate::par::spawn(s, move || {
                    let kernel = round_kernels(tables, defer);
                    let mut out = Vec::new();
                    loop {
                        let b = taken.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(bucket) = buckets.get(b) else { break };
                        let before = kernel.reads();
                        let values = bucket.iter().map(|&i| each(&kernel, i as usize)).collect();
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
    loads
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
        if chained.is_empty() {
            return ChainPins(Vec::new());
        }
        let mut pins = Vec::new();
        for (p, d) in dims.iter().enumerate().take(64) {
            if p == series.pos {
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
        // (Given up at a leaf: the next is worked out all the same.)
        let each = |kernel: &Kernels<'a>, i: usize| {
            let v = one(kernel, i);
            if matches!(v.to_bits(), VALUE_NONE | VALUE_UNSET) {
                kernel.go_on();
            }
            v
        };
        let part = |from: usize, slots: &mut [f64]| {
            let kernel = round_kernels(tables, defer);
            for (n, slot) in slots.iter_mut().enumerate() {
                if slot.to_bits() == VALUE_UNSET {
                    *slot = each(&kernel, from + n);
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
            let runs = match split {
                KernelSplit::Runs(_, end) if threads > 1 => ranges_of_runs(slots.len(), threads, end),
                _ => None,
            };
            if let (KernelSplit::Series(series) | KernelSplit::Runs(series, _), true, None) =
                (&split, threads > 1, &runs)
            {
                // The slots no chain holds in even chunks, the chained ones
                // gathered with their series' hash.
                let mut chained: Vec<Chained> = crate::par::scope(|s| {
                    let mut rest = &mut *slots;
                    let mut workers = Vec::with_capacity(threads);
                    for (from, len) in even_ranges(rest.len(), threads) {
                        let (chunk, after) = rest.split_at_mut(len);
                        rest = after;
                        let each = &each;
                        workers.push(crate::par::spawn(s, move || {
                            let kernel = round_kernels(tables, defer);
                            let mut chained = Vec::new();
                            for (n, slot) in chunk.iter_mut().enumerate() {
                                if slot.to_bits() == VALUE_UNSET {
                                    match series(from + n) {
                                        Some(hash) => chained.push((hash as u32, (from + n) as u32)),
                                        None => *slot = each(&kernel, from + n),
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
                // (Again while the chunks after the first get half of their
                // slots done: one left because the one before it was not
                // done yet is a step from it now. Else the chains are long,
                // and a thread takes one. The first, which starts at the
                // first period, is done whatever the chains: with it
                // counted two threads halved the rest again and again, one
                // of them idle.)
                let mut again = true;
                // Series enough for the threads, but few and long: by series
                // every thread walks every period from the first at once (and
                // each works out what the rules need of a period, where the
                // even chunks meet each period once), and two series fall to
                // one thread. Where stored balances cut the chains short the
                // even chunks do better (12 listed items of 4,000 periods cut
                // every 12, twelve threads: 386 ms against 660): a slot of
                // each series where a chunk starts says so, a short way
                // down. All within reach: the chunks, that far down; else
                // by series.
                let mut short = None;
                // (Told from the largest bucket first, as if it were one series:
                // nothing is counted for many short ones.)
                let depth_of = |longest: usize| tried_depth(longest, chained.len(), threads);
                let largest = buckets.first().map_or(0, Vec::len);
                if !too_few_series(&buckets, chained.len(), threads) && depth_of(largest).is_some() {
                    let sizes = series_sizes(&chained);
                    let longest = sizes.values().copied().max().unwrap_or(0);
                    if let Some(depth) = depth_of(longest) {
                        let tried = a_slot_of_each(&chained, threads, sizes);
                        let (left, reads, most) = chunks_of_chains(tables, defer, &tried, threads, depth, &one, slots);
                        short = left.is_empty().then_some(depth);
                        stats::bump(|s| {
                            s.kernel_series_tried += 1;
                            s.kernel_series_reads += reads;
                            s.kernel_series_busiest += most;
                        });
                    }
                }
                while again
                    && !chained.is_empty()
                    && (short.is_some() || too_few_series(&buckets, chained.len(), threads))
                {
                    let depth = short.unwrap_or_else(|| chunk_depth(buckets[0].len(), chained.len(), threads));
                    drop(std::mem::take(&mut buckets));
                    let (left, reads, most) = chunks_of_chains(tables, defer, &chained, threads, depth, &one, slots);
                    again = left.len() * 2 <= chained.len() - chained.len().div_ceil(threads);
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
                    let loads = buckets_of_series(tables, defer, &buckets, threads, &each, slots);
                    stats::bump(|s| {
                        s.kernel_series_reads += loads.iter().sum::<u64>();
                        s.kernel_series_busiest += fullest_thread(&loads, threads);
                    });
                }
            } else if threads > 1 {
                let whole_runs = runs.is_some();
                let ranges = runs.unwrap_or_else(|| even_ranges(slots.len(), threads));
                let loads: Vec<u64> = crate::par::scope(|s| {
                    let mut rest = &mut *slots;
                    let mut workers = Vec::with_capacity(threads);
                    for (from, len) in ranges {
                        let (chunk, after) = rest.split_at_mut(len);
                        rest = after;
                        let part = &part;
                        workers.push(crate::par::spawn(s, move || part(from, chunk)));
                    }
                    workers.into_iter().map(|w| w.join().expect("kernel thread")).collect()
                });
                if whole_runs {
                    stats::bump(|s| {
                        s.kernel_series_splits += 1;
                        s.kernel_series_reads += loads.iter().sum::<u64>();
                        s.kernel_series_busiest += loads.iter().max().copied().unwrap_or(0);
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

/// [`kernel_rounds_split`] of the leaves of a block of `keys`: the cells of
/// one series to one thread (see `compile::Series`), where a chain can hold
/// them.
pub(in crate::rules) fn leaf_rounds<'a>(
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    tables: &'a KernelSet<'a>,
    keys: &KeySet,
    block: std::ops::Range<usize>,
    slots: &mut [f64],
    cell: &(dyn Fn(&Kernels<'a>, usize) -> Option<f64> + Sync),
) {
    let pins = ChainPins::of(compiled, dims);
    let skip = compiled.series().map_or(0, |s| s.skip);
    let series =
        |i: usize| pins.holds(&keys.key(block.start + i)).then(|| keys.series_hash(block.start + i, skip) as usize);
    let run_end = |i: usize, most: usize| series_end(keys, block.start, skip, i + 1, block.len(), most);
    let split = match compiled.series() {
        Some(s) if s.pos == 0 => KernelSplit::Runs(&series, &run_end),
        Some(_) => KernelSplit::Series(&series),
        None => KernelSplit::Contiguous,
    };
    kernel_rounds_split(tables, slots, split, cell);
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
        leaf_rounds(compiled, dims, tables, keys, block.clone(), out, &cell);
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
            *slot = match wanted(&k) {
                true => read(model, cube, compiled, dims, &k)?.0.as_number().unwrap_or(0.0),
                false => 0.0,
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

    /// Threads that are to be at work at the same time: each waits for the
    /// others at its first slot, for half a second.
    #[derive(Default)]
    struct Meeting {
        here: parking_lot::Mutex<std::collections::HashSet<std::thread::ThreadId>>,
        more: parking_lot::Condvar,
        /// A thread waited and the others did not come while it did.
        alone: std::sync::atomic::AtomicBool,
        /// Kernels seen that had worked nothing out yet.
        fresh: std::sync::atomic::AtomicUsize,
    }

    impl Meeting {
        fn slot(&self, kernel: &Kernels<'_>, threads: usize) {
            assert!(kernel.defer && kernel.slice_totals, "large totals are asked for, and read together");
            let reads = &kernel.kernels[0].reads;
            if reads.replace(reads.get() + 1) == 0 {
                self.fresh.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            let mut here = self.here.lock();
            if here.insert(std::thread::current().id()) {
                self.more.notify_all();
                let until = std::time::Instant::now() + std::time::Duration::from_millis(500);
                while here.len() < threads {
                    if self.more.wait_until(&mut here, until).timed_out() {
                        self.alone.store(true, std::sync::atomic::Ordering::Relaxed);
                        break;
                    }
                }
            }
        }

        /// Whether so many threads met, a kernel each.
        fn met(&self, threads: usize) -> bool {
            let relaxed = std::sync::atomic::Ordering::Relaxed;
            self.here.lock().len() == threads && !self.alone.load(relaxed) && self.fresh.load(relaxed) == threads
        }
    }

    /// The even chunks are worked out at the same time, a thread each, and
    /// so are the buckets of series, with one kernel a thread for all the
    /// buckets it takes: four threads meet at their first slots. (The
    /// cells counted are the same with one thread after another, or with a
    /// kernel started afresh for every bucket, which works out again what
    /// the rules need of a period.) Tried a few times: the threads are the
    /// process's, and other tests may have them all for a moment.
    #[test]
    fn chunks_and_buckets_are_worked_out_by_threads_at_the_same_time() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = crate::DatabaseConfig::in_dir("Meet", dir.path());
        c.storage.sync_mode = crate::config::SyncMode::Never;
        let db = crate::Database::open(c).unwrap();
        let add = |dimension: &str, name: &str| crate::Op::AddElement {
            dimension: dimension.into(),
            hierarchy: String::new(),
            name: name.into(),
            element_type: crate::ElementType::Numeric,
        };
        db.execute(vec![
            crate::Op::CreateDimension { name: "Gauge".into() },
            crate::Op::CreateDimension { name: "Hour".into() },
            add("Gauge", "level"),
            add("Hour", "h1"),
            crate::Op::CreateCube { name: "Tank".into(), dimensions: vec!["Gauge".into(), "Hour".into()] },
            crate::Op::SetRules { cube: "Tank".into(), rules: Some("['level'] = N: 1;".into()) },
        ])
        .unwrap();
        let model = db.model();
        let cube = model.cube("Tank").unwrap();
        let compiled = model.compiled_rules(cube).unwrap();
        let compiled = compiled.as_ref().as_ref().unwrap();
        let dims = model.cube_dimensions(cube).unwrap();
        let detached = cube.detached_view();
        let tables = KernelSet::new(&model, cube, compiled, &dims, &detached, &[], None);
        const THREADS: usize = 4;
        let chained: Vec<Chained> = (0..960).map(|i| (i % 24, i)).collect();
        let want: Vec<f64> = (0..960).map(f64::from).collect();
        let meets = |work: &dyn Fn(&Meeting, &mut [f64])| {
            (0..40).any(|_| {
                let (meeting, mut slots) = (Meeting::default(), vec![0.0; 960]);
                work(&meeting, &mut slots);
                assert_eq!(slots, want, "each slot its own value");
                meeting.met(THREADS)
            })
        };
        assert!(meets(&|meeting, slots| {
            let one = |kernel: &Kernels<'_>, i: usize| {
                meeting.slot(kernel, THREADS);
                i as f64
            };
            let (left, reads, most) = chunks_of_chains(&tables, true, &chained, THREADS, 100, &one, slots);
            assert_eq!((left.len(), reads, most), (0, 960, 240));
        }));
        let buckets = series_buckets(&chained, THREADS);
        assert_eq!(buckets.len(), 24);
        assert!(meets(&|meeting, slots| {
            let each = |kernel: &Kernels<'_>, i: usize| {
                meeting.slot(kernel, THREADS);
                i as f64
            };
            assert_eq!(buckets_of_series(&tables, true, &buckets, THREADS, &each, slots), vec![40; 24]);
        }));
    }

    /// Ranges for threads tile the slots: contiguous, in order, none empty,
    /// no more than the threads, all of one length but the last.
    #[test]
    fn even_ranges_tile_the_slots() {
        for total in 0..400 {
            for threads in 0..40 {
                let ranges = even_ranges(total, threads);
                assert!(ranges.len() <= threads.max(1), "{total} {threads}: {ranges:?}");
                let mut at = 0;
                for (from, len) in &ranges {
                    assert_eq!(*from, at, "{total} {threads}");
                    assert!(*len > 0 && *len <= ranges[0].1);
                    at += len;
                }
                assert_eq!(at, total);
            }
        }
        assert_eq!(even_ranges(10, 3), vec![(0, 4), (4, 4), (8, 2)]);
        assert_eq!(even_ranges(10, 1), vec![(0, 10)]);
    }

    /// Whole runs for threads: the ranges tile the slots, each ends where a
    /// run does and none is a quarter over a share; and where the runs are
    /// long against a share (one of a few series, also where every even end
    /// falls between two of them) there are none.
    #[test]
    fn ranges_of_runs_hold_whole_runs_or_are_none() {
        for (runs, len, threads, some) in [
            (3_000, 12, 12, true),
            (200, 3_000, 12, true),
            (200, 300, 8, true),
            (50, 100, 12, true),
            (40, 100, 12, false),
            (24, 4_000, 12, false),
            (13, 3_000, 12, false),
            (1, 40_000, 2, false),
            (2, 100, 2, false),
        ] {
            let total = runs * len;
            let end = |i: usize, most: usize| ((i / len + 1) * len).min(total).min(most);
            let ranges = ranges_of_runs(total, threads, &end);
            assert_eq!(ranges.is_some(), some, "{runs} of {len} on {threads}: {ranges:?}");
            let share = total.div_ceil(threads);
            let mut at = 0;
            for (from, n) in ranges.unwrap_or_default() {
                assert_eq!(from, at);
                at += n;
                assert!(at % len == 0 && n > 0 && 4 * n <= 5 * share, "{runs} of {len} on {threads}: {n}");
            }
            assert!(at == total || !some);
        }
        assert_eq!(ranges_of_runs(0, 4, &|i, _| i), None);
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

    /// How far down a slot of each series is tried: a thread's share of the
    /// longest, a twelfth of it at most, less for many series, and what a
    /// kernel follows at most; not at all under a year of months in cells.
    #[test]
    fn a_slot_of_each_series_is_tried_a_threads_share_of_the_longest_down() {
        // 12 series of 4,000 on 11 threads, on 4 and on 16.
        assert_eq!(tried_depth(4_000, 48_000, 11), Some(333));
        assert_eq!(tried_depth(4_000, 48_000, 4), Some(333));
        assert_eq!(tried_depth(4_000, 48_000, 16), Some(250));
        // One series of 3,000 on two threads: a twelfth, not half of it.
        assert_eq!(tried_depth(3_000, 3_000, 2), Some(250));
        // 40 series of 4,000 (chains cut every 100 periods are 200 cells),
        // and less far the more there are.
        assert_eq!(tried_depth(4_000, 160_000, 12), Some(300));
        assert_eq!(tried_depth(4_000, 400_000, 12), Some(120));
        assert_eq!(tried_depth(4_000, 2_000_000, 12), Some(24));
        assert_eq!(tried_depth(4_000, 2_004_000, 12), None);
        // The least.
        assert_eq!(tried_depth(288, 3_456, 12), Some(24));
        assert_eq!(tried_depth(287, 3_444, 12), None);
        // Many short series, and none.
        assert_eq!(tried_depth(12, 36_000, 12), None);
        assert_eq!(tried_depth(400, 52_000, 12), None);
        assert_eq!(tried_depth(0, 0, 0), None);
        assert_eq!(tried_depth(600_000, 600_000, 2), Some(KERNEL_DEPTH));
    }

    /// The longest series is counted by its hash, whatever bucket it shares
    /// (two of twelve series in one bucket say twice its length), and many
    /// short series are told by the largest bucket, without counting.
    #[test]
    fn the_longest_series_is_counted_and_many_short_ones_are_told() {
        let longest = |chained: &[Chained]| series_sizes(chained).into_values().max().unwrap_or(0);
        // Hashes 0..12 and 96 on 12 threads: 0 and 96 share a bucket.
        let series = |n: u32, len: u32, hash: fn(u32) -> u32| -> Vec<Chained> {
            (0..n * len).map(|i| (hash(i % n), i)).collect()
        };
        let chained = series(13, 1_000, |s| if s == 12 { 96 } else { s });
        let buckets = series_buckets(&chained, 12);
        assert_eq!((buckets.len(), buckets[0].len()), (12, 2_000));
        assert_eq!(longest(&chained), 1_000);
        assert!(!too_few_series(&buckets, chained.len(), 12));
        assert!(tried_depth(buckets[0].len(), chained.len(), 12).is_some());
        // Series of unequal length: the longest.
        let uneven: Vec<Chained> = (0..900).map(|i| (u32::from(i % 3 == 0), i)).collect();
        assert_eq!(longest(&uneven), 600);
        assert_eq!(longest(&[]), 0);
        // 3,000 series of a year, 400 of 100 periods, 1,000 of 24: short.
        for (n, len) in [(3_000, 12), (400, 100), (1_000, 24)] {
            let chained = series(n, len, |s| s.wrapping_mul(0x9e37_79b9));
            assert_eq!(tried_depth(longest(&chained), chained.len(), 12), None, "{n} series of {len}");
        }
    }

    /// A slot of every series is tried, each where a chunk but the first
    /// starts, in slot order, and shared out among those chunks: also where
    /// the threads divide the periods and every chunk starts with the same
    /// series (24 of 4,000 periods on two threads). Where a series is a run
    /// of slots, the series a chunk starts in, there, and what follows it.
    #[test]
    fn a_slot_of_each_series_is_tried_where_the_chunks_start() {
        for (series, periods, threads) in [
            (2u32, 20_000u32, 2usize),
            (12, 4_000, 11),
            (13, 3_000, 12),
            (24, 4_000, 2),
            (24, 3_600, 4),
            (40, 3_600, 12),
        ] {
            let hash = |s: u32| s.wrapping_mul(0x9e37_79b9);
            let per = (series * periods).div_ceil(threads as u32);
            let chained: Vec<Chained> = (0..series * periods).map(|i| (hash(i % series), i)).collect();
            let tried = a_slot_of_each(&chained, threads, series_sizes(&chained));
            assert!(tried.windows(2).all(|w| w[0].1 < w[1].1), "in slot order");
            assert!(tried.iter().all(|t| chained[t.1 as usize] == *t));
            let mut of: Vec<u32> = tried.iter().map(|t| t.1 % series).collect();
            of.sort_unstable();
            assert!(of.into_iter().eq(0..series), "each once: {series} of {periods} on {threads}");
            for (_, i) in &tried {
                assert!(*i >= per && i % per < series, "{series} of {periods} on {threads}: {i}, {per} a chunk");
            }
            let most = series.div_ceil(threads as u32 - 1) as usize;
            let of = |k: u32| tried.iter().filter(|t| t.1 / per == k).count();
            assert!((0..threads as u32).all(|k| of(k) <= most), "shared out: {tried:?}");
            // The same series as runs of slots.
            let runs: Vec<Chained> = (0..series * periods).map(|i| (hash(i / periods), i)).collect();
            let tried = a_slot_of_each(&runs, threads, series_sizes(&runs));
            assert!(tried.len() <= series as usize && tried.windows(2).all(|w| w[0].1 < w[1].1));
            // (In the middle of a run only at a chunk's start.)
            assert!(tried.iter().all(|t| t.1 % per == 0 || t.1 % periods == 0), "{tried:?}");
            assert!(tried.iter().any(|t| t.1 % per == 0));
        }
        assert_eq!(a_slot_of_each(&[], 4, series_sizes(&[])), vec![]);
        assert_eq!(a_slot_of_each(&[(7, 0)], 4, series_sizes(&[(7, 0)])), vec![], "one chunk");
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
