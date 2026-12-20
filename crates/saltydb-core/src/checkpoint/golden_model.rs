//! The model of the golden images (`testdata/`): written by the release
//! that made each fixture and by this one, read by this one. Every store
//! shape an image holds is in it: runs under element orders that positions
//! of one cube share (each written once in its layout frame and referred to
//! after, from the same frame and from later ones), positions left in
//! stored order, several runs, a key filter, recent cells after runs
//! (a zero among them masking a run's value), numbers without runs, text
//! only, an empty store and runs under no order.
//! (The same file was built into the release that wrote the fixtures, so
//! it uses nothing that release did not have.)

use super::*;
use crate::store::CellStore;

/// The cells of cube `c`'s stores as they read: numbers and texts by
/// coordinates, in key order.
pub(super) type Cells = (Vec<(Vec<ElementId>, u64)>, Vec<(Vec<ElementId>, String)>);

pub(super) fn cells_of(s: &CellStore) -> Cells {
    let mut numbers = Vec::new();
    s.for_each_number(|k, v| numbers.push((k.to_vec(), v.to_bits())));
    numbers.sort();
    let mut texts = Vec::new();
    s.for_each_text(|k, v| texts.push((k.to_vec(), v.to_string())));
    texts.sort();
    (numbers, texts)
}

fn relaid(s: &mut CellStore, tables: Vec<Vec<ElementId>>) {
    let job = s.relayout_job(tables).expect("a relayout");
    let built = job.run();
    assert!(s.complete_relayout(job, built), "relaid");
}

fn as_run(s: &mut CellStore, cells: &[(Vec<ElementId>, f64)]) {
    let refs: Vec<(&[ElementId], f64)> = cells.iter().map(|(k, v)| (&k[..], *v)).collect();
    s.set_numbers_as_run(&refs).expect("packed keys");
}

/// Every cell of a box `dims` wide, its value from `value`.
fn grid(dims: &[ElementId], value: impl Fn(usize) -> f64) -> Vec<(Vec<ElementId>, f64)> {
    let total: usize = dims.iter().map(|&d| d as usize).product();
    (0..total)
        .map(|mut i| {
            let n = i;
            let k = dims
                .iter()
                .map(|&d| {
                    let x = (i % d as usize) as ElementId;
                    i /= d as usize;
                    x
                })
                .collect();
            (k, value(n))
        })
        .collect()
}

pub(super) fn golden_stores() -> Vec<CellStore> {
    // 0: a run under positions 0 and 2 sharing one order, position 1 in
    // stored order; recent cells after it (a zero masking a run's value)
    // and texts.
    let mut c0 = CellStore::new(3, &[3, 5, 3]);
    as_run(&mut c0, &grid(&[3, 5, 3], |i| (i + 1) as f64 * 0.5));
    relaid(&mut c0, vec![vec![2, 0, 1], vec![], vec![2, 0, 1]]);
    c0.set_number(&[1, 1, 1], 0.0);
    c0.set_number(&[0, 4, 2], 2.25);
    c0.set_number(&[2, 3, 0], 1e300);
    c0.set_text(&[2, 2, 2], "zwei");
    c0.set_text(&[0, 0, 0], "");
    // 1: the order of cube 0 again and stored order (both written by cube
    // 0's frame), two runs and a key filter.
    let mut c1 = CellStore::new(2, &[3, 4]);
    as_run(&mut c1, &grid(&[3, 4], |i| i as f64 + 1.0));
    relaid(&mut c1, vec![vec![2, 0, 1], vec![]]);
    as_run(&mut c1, &[(vec![0, 0], 7.0), (vec![2, 3], 0.0), (vec![1, 2], -3.125)]);
    // 2: numbers only, no runs (values of every block kind).
    let mut c2 = CellStore::new(2, &[40, 3]);
    for (i, v) in [1.0, 0.25, 0.001, 12345.6789, f64::NAN, -0.5, 1e-310, f64::INFINITY].iter().enumerate() {
        c2.set_number(&[i as ElementId * 5, (i % 3) as ElementId], *v);
    }
    // 3: texts only.
    let mut c3 = CellStore::new(1, &[4]);
    c3.set_text(&[3], "drei");
    c3.set_text(&[1], "\u{e9}t\u{e9}");
    // 4: empty.
    let c4 = CellStore::new(1, &[2]);
    // 5: a run under no element order.
    let mut c5 = CellStore::new(2, &[4, 4]);
    as_run(&mut c5, &grid(&[4, 4], |i| i as f64 * 10.0));
    // 6: a new order, cube 0's first order referred to twice ahead of
    // the new one, the new one referred to from the same frame, and
    // stored order (cube 0's).
    let mut c6 = CellStore::new(4, &[2, 4, 2, 2]);
    as_run(&mut c6, &grid(&[2, 4, 2, 2], |i| (i % 7) as f64 + 0.75));
    relaid(&mut c6, vec![vec![1, 0], vec![3, 1, 0, 2], vec![1, 0], vec![]]);
    vec![c0, c1, c2, c3, c4, c5, c6]
}

/// The positions' capacities of the golden stores (each position has a
/// dimension of its own in the header, of that many elements).
pub(super) const CAPS: [&[usize]; 7] = [&[3, 5, 3], &[3, 4], &[40, 3], &[4], &[2], &[4, 4], &[2, 4, 2, 2]];

/// The header of the golden images: a fixed model (no clock in it) whose
/// cubes' dimensions hold every element their cells name, so that a
/// database opens on it.
pub(super) fn golden_header(stores: &[CellStore]) -> CheckpointData {
    let mut dimensions = Vec::new();
    let mut cubes = Vec::new();
    for (i, s) in stores.iter().enumerate() {
        assert_eq!(s.arity(), CAPS[i].len());
        let mut names = Vec::new();
        for (p, &cap) in CAPS[i].iter().enumerate() {
            let name = format!("Fixture c{i} p{p}");
            let mut d = Dimension::new(&name).unwrap();
            for e in 0..cap {
                d.add_element(&name, &format!("e{e}"), crate::dimension::ElementType::Numeric).unwrap();
            }
            if p == 0 {
                d.add_element(&name, "All", crate::dimension::ElementType::Consolidated).unwrap();
                for e in 0..cap {
                    d.add_edge(&name, "All", &format!("e{e}"), 1.0).unwrap();
                }
            }
            dimensions.push(Arc::new(d));
            names.push(name);
        }
        cubes.push(CubeSnapshot {
            name: format!("Fixture cube {i}"),
            dimensions: names,
            numeric_coords: Vec::new(),
            numeric_values: Vec::new(),
            text_coords: Vec::new(),
            text_values: Vec::new(),
            created_ms: 1_000 + i as u64,
            data_updated_ms: 2_000 + i as u64,
            shard: 0,
            rules: None,
            views: Vec::new(),
            moved: None,
        });
    }
    CheckpointData {
        users: Vec::new(),
        annotations: Vec::new(),
        sandboxes: Vec::new(),
        private_views: Vec::new(),
        private_subsets: Vec::new(),
        holds: Vec::new(),
        processes: Vec::new(),
        chores: Vec::new(),
        locks: Vec::new(),
        reservations: Vec::new(),
        prepared: Vec::new(),
        decisions: vec![("tx-fixture".into(), true)],
        awaiting: Vec::new(),
        decisions_dropped: 5,
        cluster: None,
        lsn: 42,
        dimensions,
        cubes,
        attribute_cubes: Vec::new(),
        shard_lsns: vec![(0, 42)],
        catalog_lsn: 0,
    }
}
