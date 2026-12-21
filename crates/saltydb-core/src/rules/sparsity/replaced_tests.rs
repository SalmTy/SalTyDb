//! Source keys mapped one to one (`expand_inner` with one element at each
//! replaced position, nothing checked, no predicate: `KeySet::replacing`):
//! the same keys as a plain listing sorted afterwards, and what the mapping
//! rests on: a source that holds one element at each replaced position
//! maps to keys in order, each once, so nothing is sorted (the sorts are
//! counted, of packed listings too); a source that does not is sorted like
//! any listing. With predicates the keys are listed one by one, as they
//! were: the mapping tests none.

use super::presorted_tests::{next, plain, set_of};
use super::*;

/// The listing, how many listings were sorted for it, and how many came
/// presorted (the listing of several combinations a seed: never here).
fn listed(
    src: &KeySet,
    positions: &[usize],
    region: &Region,
    check: bool,
    cap: Option<usize>,
) -> (Option<KeySet>, u64) {
    stats::take();
    let mut f = cap.map(|cap| KeyFilter::new(None, cap));
    let out = expand_inner(src, positions, region, check, f.as_mut());
    let s = stats::take();
    assert_eq!(s.expand_presorted, 0, "{positions:?}: one combination a seed, taken as several");
    (out, s.listings_sorted)
}

/// A source of `n` keys over `arity` positions, holding one element at
/// each of `held` (`constant`) or varying there too; `big` ids take up to
/// 22 bits at some positions.
fn source(h: &mut u64, arity: usize, n: usize, held: &[usize], constant: bool, big: bool) -> KeySet {
    let at: Vec<ElementId> = (0..arity).map(|_| (next(h) % 50) as ElementId).collect();
    let ranges: Vec<u64> =
        (0..arity).map(|_| if big && next(h).is_multiple_of(3) { 4_000_000 } else { 3 + next(h) % 40 }).collect();
    let mut flat = Vec::with_capacity(n * arity);
    for _ in 0..n {
        for p in 0..arity {
            flat.push(if constant && held.contains(&p) { at[p] } else { (next(h) % ranges[p]) as ElementId });
        }
    }
    KeySet::from_flat(arity, flat)
}

/// One seeded shape: positions replaced by one element each, over a source
/// that is constant there or not, with and without a filter of no
/// predicates, with and without the other positions checked.
fn shape(h: &mut u64, arity: usize, n: usize, constant: bool) {
    let mut held: Vec<usize> = (0..arity).filter(|_| next(h).is_multiple_of(4)).collect();
    if held.is_empty() {
        held.push(next(h) as usize % arity);
    }
    let big = next(h).is_multiple_of(2);
    let src = source(h, arity, n, &held, constant, big);
    let mut region: Region = vec![None; arity];
    for &p in &held {
        // (Small, like the source's, or beyond what its ids take.)
        let e = if next(h).is_multiple_of(2) { next(h) % 50 } else { next(h) % 3_000_000_000 };
        region[p] = set_of([e as ElementId]);
    }
    // (In any order, and sometimes one named twice, as a rule may.)
    let mut positions = held.clone();
    if next(h).is_multiple_of(2) {
        positions.reverse();
    }
    if next(h).is_multiple_of(5) {
        positions.push(held[0]);
    }
    let what = format!("arity {arity} n {n} constant {constant} positions {positions:?} big {big}");
    let want = plain(&src, &positions, &region, false);
    for cap in [None, Some(usize::MAX), Some(src.len())] {
        let (out, sorted) = listed(&src, &positions, &region, false, cap);
        assert_eq!(out.as_ref(), Some(&want), "{what} cap {cap:?}");
        if constant {
            // What the mapping rests on: as many keys as the source, in
            // order as they were made.
            assert_eq!(want.len(), src.len(), "{what}");
            assert_eq!(sorted, 0, "{what} cap {cap:?}: sorted");
        }
    }
    // More source keys than the cap: not listed (as before the mapping).
    if src.len() > 1 {
        assert!(listed(&src, &positions, &region, false, Some(src.len() - 1)).0.is_none(), "{what}");
    }
    // With the other positions checked the keys are listed one by one: the
    // same set where every source key is inside, fewer where not.
    let mut checked = region.clone();
    for (p, r) in checked.iter_mut().enumerate() {
        if !held.contains(&p) && next(h).is_multiple_of(2) {
            *r = set_of((0..60).filter(|e| e % 4 != 1));
        }
    }
    let (out, _) = listed(&src, &positions, &checked, true, None);
    assert_eq!(out, Some(plain(&src, &positions, &checked, true)), "{what} checked");
}

/// Many small flat shapes of one to nine positions, constant at the
/// replaced positions and not.
#[test]
fn mapped_flat_keys_are_the_plain_listing() {
    let mut h = 0x5eed_0001u64;
    for round in 0..600 {
        let arity = 1 + round % 9;
        let n = [1, 2, 7, 60, 400][round % 5];
        shape(&mut h, arity, n, round % 2 == 0);
    }
}

/// Large shapes of five to twelve positions, whose sources are kept
/// packed: mapped in their own packing, and in a wider one when the
/// element put in takes more bits than its position had.
#[test]
fn mapped_packed_keys_are_the_plain_listing() {
    let mut h = 0x5eed_0002u64;
    for round in 0..28 {
        let arity = 5 + round % 8;
        shape(&mut h, arity, (1 << 15) + 500 * (1 + round % 3), round % 2 == 0);
    }
}

/// What an empty source and a region without an element at the replaced
/// position map to: nothing.
#[test]
fn mapping_nothing_gives_nothing() {
    let region: Region = vec![set_of([4]), None, None];
    assert_eq!(expand(&KeySet::empty(3), &[0], &region, false, None), Some(KeySet::empty(3)));
    let src = KeySet::from_flat(3, vec![1, 2, 3, 1, 5, 6]);
    let none: Region = vec![set_of([]), None, None];
    assert_eq!(expand(&src, &[0], &none, false, None), Some(KeySet::empty(3)));
    // (An open position cannot be listed.)
    assert_eq!(expand(&src, &[1], &region, false, None), None);
    assert_eq!(expand(&src, &[0], &region, false, None), Some(KeySet::from_flat(3, vec![4, 2, 3, 4, 5, 6])));
}

/// With predicates on the cells listed, a source is not mapped whole: the
/// keys where they hold are listed, as before the mapping.
/// `['Value'] = N: IF(DIMIX('Berth', !Berth) > 10, ['Units'], 0)` over 30
/// berths by 12 tides: the units of every berth and tide map to the values
/// of the 20 berths past the tenth.
#[test]
fn a_source_under_predicates_is_listed_where_they_hold() {
    use crate::{Database, DatabaseConfig, ElementSpec, ElementType, Op};
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("Mapped", dir.path());
    c.storage.sync_mode = crate::config::SyncMode::Never;
    let db = Database::open(c).unwrap();
    let add = |d: &str, n: String| Op::AddElement {
        dimension: d.into(),
        hierarchy: String::new(),
        name: n,
        element_type: ElementType::Numeric,
    };
    let mut ops = Vec::new();
    for (d, prefix, n) in [("Berth", "b", 30), ("Tide", "t", 12)] {
        ops.push(Op::CreateDimension { name: d.into() });
        ops.extend((0..n).map(|i| add(d, format!("{prefix}{i}"))));
    }
    ops.push(Op::CreateDimension { name: "Tally".into() });
    ops.extend(["Units", "Value"].map(|n| add("Tally", n.into())));
    ops.push(Op::CreateCube { name: "Wharf".into(), dimensions: vec!["Berth".into(), "Tide".into(), "Tally".into()] });
    ops.push(Op::SetRules {
        cube: "Wharf".into(),
        rules: Some("SKIPCHECK;\n['Value'] = N: IF(DIMIX('Berth', !Berth) > 10, ['Units'], 0);\n".into()),
    });
    db.execute(ops).unwrap();
    let model = db.model();
    let cube = model.cube("Wharf").unwrap();
    let dims = model.cube_dimensions(cube).unwrap();
    let compiled = model.cube_rules(cube).unwrap().compiled(&model, cube);
    let compiled = compiled.as_ref().as_ref().unwrap();
    let Support::Inter(parts) = &compiled.statements[0].support else { panic!("not an intersection") };
    let preds: Vec<Support> = parts.iter().filter(|p| matches!(p, Support::Pred { .. })).cloned().collect();
    assert_eq!(preds.len(), 1, "the condition on the berth");
    let at = |b: usize, t: usize, tally: &str| {
        let names = [format!("b{b}"), format!("t{t}"), tally.to_string()];
        model.resolve(cube, &names.each_ref().map(ElementSpec::new)).unwrap()
    };
    let every = |berths: std::ops::Range<usize>, tally: &str| {
        let keys: Vec<ElementId> =
            berths.flat_map(|b| (0..12).map(move |t| (b, t))).flat_map(|(b, t)| at(b, t, tally)).collect();
        KeySet::from_flat(3, keys)
    };
    let src = every(0..30, "Units");
    assert_eq!(src.len(), 360);
    let region: Region = vec![None, None, set_of([at(0, 0, "Value")[2]])];
    // (The eleventh berth is the first past the tenth.)
    let want = every(10..30, "Value");
    let mut f = KeyFilter::new(Some(PredsHold::new(&model, cube, compiled, &dims, &preds)), usize::MAX);
    assert_eq!(expand_inner(&src, &[2], &region, false, Some(&mut f)).as_ref(), Some(&want));
    // Without them, every source key is mapped.
    let mut f = KeyFilter::new(None, usize::MAX);
    assert_eq!(expand_inner(&src, &[2], &region, false, Some(&mut f)), Some(every(0..30, "Value")));
}
