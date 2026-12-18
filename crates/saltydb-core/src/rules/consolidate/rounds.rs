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
    /// The slots by `hash(i)` modulo the threads, each thread's in their
    /// order (the store's order, so within a series the stepped position's
    /// elements by id: not necessarily the chain's order, which costs depth,
    /// not values). Where one bucket would hold more than twice its share
    /// (every slot of the block in few series), contiguous chunks instead.
    Hashed(&'f (dyn Fn(usize) -> usize + Sync)),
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

/// The slots still unset (`VALUE_UNSET`) in buckets by `hash`, one per
/// thread, each in slot order. `None` when the largest would hold more than
/// twice an even share (and 64 more): one thread would do the work of many.
pub(in crate::rules) fn hashed_buckets(
    slots: &[f64],
    threads: usize,
    hash: &dyn Fn(usize) -> usize,
) -> Option<Vec<Vec<usize>>> {
    let threads = threads.max(1);
    let mut buckets: Vec<Vec<usize>> = (0..threads).map(|_| Vec::new()).collect();
    let mut unset = 0usize;
    for (i, slot) in slots.iter().enumerate() {
        if slot.to_bits() == VALUE_UNSET {
            buckets[hash(i) % threads].push(i);
            unset += 1;
        }
    }
    let largest = buckets.iter().map(Vec::len).max().unwrap_or(0);
    (largest <= 2 * unset.div_ceil(threads) + 64).then_some(buckets)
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
        };
        {
            // The cores other scans and kernels leave free (see
            // cube::take_threads), given back while the totals are read.
            let busy = (slots.len() >= tuning::kernel_parallel_cells()).then(crate::cube::take_threads);
            let threads = busy.as_ref().map_or(1, |b| b.0.min(slots.len() / tuning::kernel_thread_cells()).max(1));
            let buckets = match &split {
                KernelSplit::Hashed(hash) if threads > 1 => {
                    let b = hashed_buckets(slots, threads, hash);
                    stats::bump(|s| match b {
                        Some(_) => s.kernel_series_splits += 1,
                        None => s.kernel_series_uneven += 1,
                    });
                    b
                }
                KernelSplit::Aligned(_) if threads > 1 => {
                    stats::bump(|s| s.kernel_series_splits += 1);
                    None
                }
                _ => None,
            };
            if let Some(buckets) = buckets {
                let results: Vec<Vec<(usize, f64)>> = crate::par::scope(|s| {
                    let workers: Vec<_> = buckets
                        .into_iter()
                        .map(|indices| {
                            let one = &one;
                            crate::par::spawn(s, move || {
                                let kernel = Kernels { slice_totals: true, ..Kernels::deferring(tables, defer) };
                                indices.into_iter().map(|i| (i, one(&kernel, i))).collect()
                            })
                        })
                        .collect();
                    workers.into_iter().map(|w| w.join().expect("kernel thread")).collect()
                });
                for (i, v) in results.into_iter().flatten() {
                    slots[i] = v;
                }
            } else if threads > 1 {
                let ranges = match &split {
                    KernelSplit::Aligned(align) => aligned_ranges(slots.len(), threads, align),
                    _ => aligned_ranges(slots.len(), threads, &|end, _| end),
                };
                crate::par::scope(|s| {
                    let mut rest = &mut *slots;
                    for (from, len) in ranges {
                        let (chunk, after) = rest.split_at_mut(len);
                        rest = after;
                        let part = &part;
                        crate::par::spawn(s, move || part(from, chunk));
                    }
                });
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
        // The cells of one series to one thread (see `compile::Series`).
        let hash = |i: usize| compiled.series().map_or(0, |s| keys.series_hash(block.start + i, s.skip)) as usize;
        let align = |end: usize, total: usize| {
            compiled.series().map_or(end, |s| series_end(keys, block.start, s.skip, end, total, total))
        };
        let split = match compiled.series() {
            Some(s) if s.pos > 0 => KernelSplit::Hashed(&hash),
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

    /// Buckets by hash hold each unset slot once, in slot order, the set
    /// ones none; slots that hash alike share a bucket; and a split where
    /// one bucket would take more than twice its share is refused.
    #[test]
    fn buckets_hold_each_unset_slot_once_and_are_refused_when_uneven() {
        let unset = f64::from_bits(VALUE_UNSET);
        let mut slots = vec![unset; 1000];
        for i in (0..1000).step_by(7) {
            slots[i] = 1.0;
        }
        // Ten slots a series, the series spread by a hash.
        let hash = |i: usize| (i / 10).wrapping_mul(0x9e37_79b9);
        let buckets = hashed_buckets(&slots, 4, &hash).expect("even enough");
        assert_eq!(buckets.len(), 4);
        let mut seen: Vec<usize> = buckets.iter().flatten().copied().collect();
        for b in &buckets {
            assert!(b.windows(2).all(|w| w[0] < w[1]), "in slot order");
        }
        seen.sort_unstable();
        let want: Vec<usize> = (0..1000).filter(|i| i % 7 != 0).collect();
        assert_eq!(seen, want);
        for b in &buckets {
            for i in b {
                let home = hash(*i) % 4;
                assert!(buckets[home].contains(i));
            }
        }
        // Every slot of one series: one thread would do it all.
        assert!(hashed_buckets(&slots, 4, &|_| 3).is_none());
        // Two series for eight threads: no more than twice a share and 64.
        assert!(hashed_buckets(&vec![unset; 4096], 8, &|i| i % 2).is_none());
        assert!(hashed_buckets(&vec![unset; 100], 8, &|i| i % 2).is_some(), "small blocks: within the 64");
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
