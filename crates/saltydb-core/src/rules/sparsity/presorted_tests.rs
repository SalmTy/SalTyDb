//! Seeds widened over free positions in the store's order without a sort
//! (`expand_inner`'s presorted listing) and the dense product of
//! `pred_keys_inner`: the same keys, in the same order, as a plain listing
//! sorted afterwards, over many shapes.

use super::*;

pub(super) fn next(h: &mut u64) -> u64 {
    *h = h.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
    *h >> 33
}

pub(super) fn set_of(ids: impl IntoIterator<Item = ElementId>) -> Option<Arc<FxHashSet<ElementId>>> {
    Some(Arc::new(ids.into_iter().collect()))
}

/// Every source key that passes the checks, with every combination of the
/// region's elements at the positions given (repeats taken once), sorted
/// afterwards: what the listing must give.
pub(super) fn plain(src: &KeySet, positions: &[usize], region: &Region, check: bool) -> KeySet {
    let mut free: Vec<usize> = positions.to_vec();
    free.sort_unstable();
    free.dedup();
    let mut out = Vec::new();
    for k in src.iter() {
        let inside = !check
            || (0..k.len()).filter(|p| !free.contains(p)).all(|p| region[p].as_ref().is_none_or(|r| r.contains(&k[p])));
        if !inside {
            continue;
        }
        let mut keys = vec![k.to_vec()];
        for &p in &free {
            let opts: Vec<ElementId> = region[p].as_ref().unwrap().iter().copied().collect();
            keys = keys
                .into_iter()
                .flat_map(|k| {
                    opts.iter().map(move |e| {
                        let mut k = k.clone();
                        k[p] = *e;
                        k
                    })
                })
                .collect();
        }
        out.extend(keys.into_iter().flatten());
    }
    KeySet::from_flat(region.len(), out)
}

/// The listing through `expand_inner` with a filter of no predicates (so
/// the run-merging listing is not taken), and whether it came presorted.
/// A presorted listing must have come in order: not sorted afterwards.
fn listed(src: &KeySet, positions: &[usize], region: &Region, check: bool, cap: usize) -> (Option<KeySet>, bool) {
    stats::take();
    let mut f = KeyFilter::new(None, cap);
    let out = expand_inner(src, positions, region, check, Some(&mut f));
    let s = stats::take();
    let presorted = s.expand_presorted > 0;
    assert!(!presorted || s.listings_sorted == 0, "a presorted listing out of order: {positions:?}");
    (out, presorted)
}

/// A shape: seeds equal from the lowest free position up (`aligned`), or
/// differing at a free or higher fixed position too; the listing must give
/// what the plain one gives, keys and order alike, and come presorted
/// exactly where the seeds allow it.
fn shape(h: &mut u64, arity: usize, big_ids: bool, check: bool, aligned: bool) -> bool {
    let id_range = if big_ids { 4_000_000 } else { 60 };
    let mut free: Vec<usize> = (0..arity).filter(|_| next(h).is_multiple_of(3)).collect();
    if free.is_empty() {
        free.push(next(h) as usize % arity);
    }
    let min_free = free[0];
    let mut region: Region = vec![None; arity];
    for p in 0..arity {
        if free.contains(&p) {
            let n = 1 + next(h) as usize % 4;
            region[p] = set_of((0..n).map(|_| (next(h) % id_range) as ElementId));
        } else if check && next(h).is_multiple_of(2) {
            region[p] = set_of((0..id_range.min(40)).filter(|e| e % 3 != 0).map(|e| e as ElementId));
        }
    }
    let combos: usize = free.iter().map(|p| region[*p].as_ref().unwrap().len()).product();
    let want_seeds = 2048usize.div_ceil(combos) + next(h) as usize % 700;
    // The fixed part at and above the lowest free position, the same for
    // every aligned seed.
    let top: Vec<ElementId> = (0..arity).map(|_| (next(h) % id_range) as ElementId).collect();
    let mut flat = Vec::new();
    for n in 0..want_seeds {
        let mut k = top.clone();
        let mut x = n as u64 * 2_654_435_761 + next(h) % 7;
        for e in k.iter_mut().take(min_free) {
            *e = (x % id_range) as ElementId;
            x /= 7;
        }
        if !aligned {
            let p = min_free + next(h) as usize % (arity - min_free);
            k[p] = (next(h) % 5) as ElementId;
        }
        flat.extend(k);
    }
    let src = KeySet::from_flat(arity, flat);
    let (out, presorted) = listed(&src, &free, &region, check, usize::MAX);
    let want = plain(&src, &free, &region, check);
    assert_eq!(out.as_ref(), Some(&want), "arity {arity} free {free:?} check {check} aligned {aligned}");
    // (Strictly increasing in the store's order: \`PartialEq\` is by order.)
    let keys: Vec<Vec<ElementId>> = want.iter().map(|k| k.to_vec()).collect();
    assert!(keys.windows(2).all(|w| crate::rules::keyset::key_cmp(&w[0], &w[1]) == std::cmp::Ordering::Less));
    // (One combination a seed is listed plainly: in order anyway.)
    assert!(!presorted || combos > 1, "arity {arity} free {free:?}: presorted for one combination a seed");
    presorted
}

/// Random shapes, arity 1 to 6, small and large ids, checked or not:
/// presorted listings equal the plain ones, and the seeds that keep to the
/// order are listed presorted (where they widen into more than one key).
#[test]
fn presorted_listings_equal_the_sorted_plain_ones() {
    let mut h = 0x2545_f491_4f6c_dd1d;
    let mut taken = 0;
    for trial in 0..240 {
        let arity = 1 + trial % 6;
        let aligned = trial % 5 != 4;
        if shape(&mut h, arity, trial % 2 == 0, trial % 3 == 0, aligned) {
            taken += 1;
            assert!(aligned, "presorted for seeds out of order: trial {trial}");
        }
    }
    assert!(taken >= 30, "the presorted listing was taken {taken} times");
}

/// Seeds that differ at a free position only (two per address below it):
/// listed presorted each would make the same key twice. They are listed
/// once each, in order.
#[test]
fn seeds_differing_at_a_free_position_make_each_key_once() {
    let mut flat = Vec::new();
    for a in 0..1500 {
        flat.extend([a, 0, 7]);
        flat.extend([a, 0, 9]);
    }
    let src = KeySet::from_flat(3, flat);
    let region: Region = vec![None, None, set_of([1, 2, 3])];
    let (out, presorted) = listed(&src, &[2], &region, false, usize::MAX);
    let out = out.unwrap();
    assert_eq!(out.len(), 1500 * 3);
    assert_eq!(out, plain(&src, &[2], &region, false));
    assert!(!presorted, "seeds apart at the free position are not presorted");
    // Seeds apart at a higher fixed position: not presorted, still in order.
    let mut flat = Vec::new();
    for a in 0..1200 {
        flat.extend([a, 0, 0, a % 3]);
    }
    let src = KeySet::from_flat(4, flat);
    let region: Region = vec![None, set_of([4, 5]), None, None];
    let (out, presorted) = listed(&src, &[1], &region, false, usize::MAX);
    assert_eq!(out.unwrap(), plain(&src, &[1], &region, false));
    assert!(!presorted);
}

/// Positions given out of order or twice list what the ascending positions
/// list (the plain way).
#[test]
fn positions_out_of_order_or_repeated_list_the_same_keys() {
    let mut flat = Vec::new();
    for a in 0..3000 {
        flat.extend([a % 50, 0, a / 50, 0]);
    }
    let src = KeySet::from_flat(4, flat);
    let region: Region = vec![None, set_of([1, 2]), None, set_of([3, 8, 9])];
    let up = listed(&src, &[1, 3], &region, false, usize::MAX).0.unwrap();
    assert_eq!(up, plain(&src, &[1, 3], &region, false));
    assert_eq!(listed(&src, &[3, 1], &region, false, usize::MAX).0.unwrap(), up);
    let region: Region = vec![None, None, None, set_of([3, 8, 9])];
    let once = listed(&src, &[3], &region, false, usize::MAX).0.unwrap();
    assert_eq!(listed(&src, &[3, 3], &region, false, usize::MAX).0.unwrap(), once);
}

/// Under a cap: listed when the keys are exactly the cap, refused one
/// below it, presorted or not.
#[test]
fn a_presorted_listing_stops_at_its_cap_as_the_plain_one_does() {
    let mut flat = Vec::new();
    for a in 0..1000 {
        flat.extend([a, 0, 0]);
    }
    let src = KeySet::from_flat(3, flat);
    let region: Region = vec![None, set_of([1, 2]), set_of([5, 6, 7])];
    let n = 1000 * 6;
    let (at_cap, presorted) = listed(&src, &[1, 2], &region, false, n);
    assert!(presorted);
    assert_eq!(at_cap.unwrap(), plain(&src, &[1, 2], &region, false));
    assert!(listed(&src, &[1, 2], &region, false, n - 1).0.is_none());
}

/// Sizes around the presorted listing's threshold (2048 keys) and the
/// packed sets' (PACK_FROM keys of five and six positions), and a packed
/// source: the same keys as the plain listing.
#[test]
fn presorted_listings_around_their_thresholds_equal_the_plain_ones() {
    for (arity, seeds, opts) in [
        (3, 2047, 1),
        (3, 2048, 1),
        (3, 2049, 1),
        (4, 1365, 3),
        (5, 16_383, 2),
        (5, 16_384, 2),
        (6, 10_923, 3),
        (6, 32_768, 1),
        (6, 40_000, 1),
    ] {
        let mut flat = Vec::new();
        for a in 0..seeds as ElementId {
            let mut k = vec![0; arity];
            k[0] = a % 181;
            k[1] = a / 181;
            flat.extend(k);
        }
        let src = KeySet::from_flat(arity, flat);
        let mut region: Region = vec![None; arity];
        let free = arity - 1;
        // (Ids past what the source's packing holds: written flat.)
        region[free] = set_of((0..opts as ElementId).map(|e| 70_000 + e));
        let (out, presorted) = listed(&src, &[free], &region, false, usize::MAX);
        assert_eq!(out.unwrap(), plain(&src, &[free], &region, false), "{arity} {seeds} {opts}");
        assert_eq!(presorted, seeds * opts >= 2048 && opts > 1, "{arity} {seeds} {opts}");
    }
}

/// One combination a seed (one element at each free position, the seeds
/// in order): the plain listing makes the keys in order in one pass, so
/// the presorted one, which passes over the seeds twice and indexes them,
/// is not taken (it made the first read of a rule consolidation over
/// 884,371 stored cells 9% slower); nothing is sorted either way.
#[test]
fn one_combination_a_seed_is_listed_plainly_and_in_order() {
    for (arity, seeds) in [(3, 5000), (4, 40_000), (6, 40_000)] {
        let mut flat = Vec::new();
        for a in 0..seeds as ElementId {
            let mut k = vec![3; arity];
            k[0] = a % 181;
            k[1] = a / 181;
            flat.extend(k);
        }
        let src = KeySet::from_flat(arity, flat);
        let mut region: Region = vec![None; arity];
        let free = arity - 1;
        region[free] = set_of([70_001]);
        stats::take();
        let mut f = KeyFilter::new(None, usize::MAX);
        let out = expand_inner(&src, &[free], &region, false, Some(&mut f));
        let s = stats::take();
        assert_eq!(out.unwrap(), plain(&src, &[free], &region, false), "{arity} {seeds}");
        assert_eq!((s.expand_presorted, s.listings_sorted), (0, 0), "{arity} {seeds}");
    }
}

/// The dense product of lists, in key order, for no list to six, lists of
/// none to four elements: what the plain product sorted gives.
#[test]
fn the_product_of_lists_comes_in_key_order() {
    let mut h = 77;
    for trial in 0..600 {
        let arity = trial % 7;
        let lists: Vec<Vec<ElementId>> = (0..arity)
            .map(|_| {
                let mut l: Vec<ElementId> = (0..next(&mut h) % 5).map(|_| (next(&mut h) % 30) as ElementId).collect();
                l.sort_unstable();
                l.dedup();
                l
            })
            .collect();
        let got = product_in_key_order(&lists);
        let mut plain: Vec<Vec<ElementId>> = vec![vec![]];
        for l in &lists {
            plain = plain.into_iter().flat_map(|k| l.iter().map(move |e| [k.clone(), vec![*e]].concat())).collect();
        }
        if arity == 0 {
            assert!(got.is_empty());
            continue;
        }
        let want = KeySet::from_flat(arity, plain.into_iter().flatten().collect());
        assert_eq!(got, want.flat().into_owned(), "{lists:?}");
    }
}
