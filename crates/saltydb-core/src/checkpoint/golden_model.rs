//! The model of the golden images (`testdata/`): written by the release
//! that made each fixture and by this one, read by this one. Every store
//! shape an image holds is in it: runs under element orders that positions
//! of one cube share (each written once in its layout frame and referred to
//! after, from the same frame and from later ones), positions left in
//! stored order, several runs, a key filter, recent cells after runs
//! (a zero among them masking a run's value), numbers without runs (of
//! every block kind, and a block of nine places, which goes plain), text only, an empty
//! store and runs under no order.
//! The model beside the stores holds what an image packs: elements of
//! every type, a consolidation a second hierarchy owns, weights of every
//! form, attribute values that are text, numbers and both, a sandbox's
//! numbers and text, and a prepared transaction's writes.

use super::*;
use crate::dimension::{AttrValue, AttributeKind};
use crate::ops::CellWrite;
use crate::store::CellStore;
use crate::value::CellValue;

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

pub(super) fn relaid(s: &mut CellStore, tables: Vec<Vec<ElementId>>) {
    let job = s.relayout_job(tables).expect("a relayout");
    let built = job.run();
    assert!(s.complete_relayout(job, built), "relaid");
}

pub(super) fn as_run(s: &mut CellStore, cells: &[(Vec<ElementId>, f64)]) {
    let refs: Vec<(&[ElementId], f64)> = cells.iter().map(|(k, v)| (&k[..], *v)).collect();
    s.set_numbers_as_run(&refs).expect("packed keys");
}

/// Every cell of a box `dims` wide, its value from `value`.
pub(super) fn grid(dims: &[ElementId], value: impl Fn(usize) -> f64) -> Vec<(Vec<ElementId>, f64)> {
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
    // 7: numbers of more than four places and no runs (one block of
    // plain numbers).
    let mut c7 = CellStore::new(1, &[3]);
    for (i, v) in [0.123456789, -1.000000001, 2.5].iter().enumerate() {
        c7.set_number(&[i as ElementId], *v);
    }
    vec![c0, c1, c2, c3, c4, c5, c6, c7]
}

/// The positions' capacities of the golden stores (each position has a
/// dimension of its own in the header, of that many elements).
pub(super) const CAPS: [&[usize]; 8] = [&[3, 5, 3], &[3, 4], &[40, 3], &[4], &[2], &[4, 4], &[2, 4, 2, 2], &[3]];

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
                // (Weights of every form an image writes: cube 1's.)
                let weights = [1.0, -1.0, 0.5, 0.35, -0.0, 16_777_217.0];
                for e in 0..cap {
                    d.add_edge(&name, "All", &format!("e{e}"), if i == 1 { weights[e % 6] } else { 1.0 }).unwrap();
                }
                // Values that are text (an alias), numbers, and both.
                d.add_attribute("Caption", AttributeKind::Alias).unwrap();
                d.add_attribute("Rate", AttributeKind::Numeric).unwrap();
                d.add_attribute("Note", AttributeKind::String).unwrap();
                for e in 0..cap {
                    let id = d.lookup(&name, &format!("e{e}")).unwrap();
                    let caption = format!("Caption {i} {e} \u{e9}");
                    d.set_attribute(id, "Caption", Some(AttrValue::Text(caption)), false).unwrap();
                    if e % 2 == 0 {
                        let rate = if e == 0 { -0.0 } else { e as f64 * 0.25 - 1.0 };
                        d.set_attribute(id, "Rate", Some(AttrValue::Number(rate)), false).unwrap();
                    }
                    if e == 1 {
                        d.set_attribute(id, "Note", Some(AttrValue::Text(String::new())), false).unwrap();
                    }
                }
            } else if p == 1 {
                // An element of text, and a hierarchy with a consolidation
                // of its own.
                d.add_element(&name, "Remark", crate::dimension::ElementType::String).unwrap();
                d.add_hierarchy("Other").unwrap();
                d.add_element("Other", "Some", crate::dimension::ElementType::Consolidated).unwrap();
                d.add_element("Other", "e0", crate::dimension::ElementType::Numeric).unwrap();
                d.add_edge("Other", "Some", "e0", 2.0).unwrap();
            }
            dimensions.push(Arc::new(d));
            names.push(name);
        }
        cubes.push(CubeSnapshot {
            name: format!("Fixture cube {i}"),
            dimensions: names,
            created_ms: 1_000 + i as u64,
            data_updated_ms: 2_000 + i as u64,
            shard: 0,
            rules: None,
            views: Vec::new(),
            moved: None,
        });
    }
    // A sandbox's cells: numbers (a negative zero among them) and text.
    let number = |coords: &[ElementId], n: f64| CellWrite { coords: coords.to_vec(), value: CellValue::Number(n) };
    let mut sandbox = crate::sandbox::Sandbox::new("fixture user", "Fixture box");
    sandbox.shared_with = vec!["another user".into()];
    sandbox.write_kept("Fixture cube 0", vec![number(&[0, 0, 0], -0.0), number(&[1, 2, 1], 12.5)]);
    sandbox.write_kept(
        "Fixture cube 0",
        vec![CellWrite { coords: vec![2, 4, 2], value: CellValue::String("kept text".into()) }],
    );
    sandbox.write_kept("Fixture cube 3", vec![number(&[3], 0.1)]);
    sandbox.set_revision(7);
    // A transaction a shard has prepared: writes of numbers and a text,
    // and an increment; what an id meant with and without a hierarchy.
    let meant = |id: ElementId, name: &str, hierarchy: Option<&str>| crate::ops::AddressedElement {
        id,
        name: name.into(),
        element_type: crate::dimension::ElementType::Numeric,
        hierarchy: hierarchy.map(str::to_string),
    };
    let set = crate::ops::NamedCells {
        cube: "Fixture cube 1".into(),
        cells: vec![number(&[0, 1], 0.1), CellWrite { coords: vec![2, 3], value: CellValue::String("held".into()) }],
        add: false,
        clear: false,
        closes: false,
        held: false,
        made_ms: None,
        meant: vec![vec![meant(0, "e0", None), meant(2, "e2", None)], vec![meant(1, "e1", None), meant(3, "e3", None)]],
    };
    let add = crate::ops::NamedCells {
        cube: "Fixture cube 3".into(),
        cells: vec![number(&[4], -2.0)],
        add: true,
        clear: false,
        closes: false,
        held: false,
        made_ms: None,
        meant: vec![vec![meant(4, "All", Some("fixture c3 p0"))]],
    };
    let prepared = PreparedTx { shard: 0, writes: vec![set, add], since_ms: 3_000 };
    CheckpointData {
        sandboxes: vec![Arc::new(sandbox)],
        prepared: vec![("tx-prepared".into(), prepared)],
        decisions: vec![("tx-fixture".into(), true)],
        decisions_dropped: 5,
        lsn: 42,
        dimensions,
        cubes,
        shard_lsns: vec![(0, 42)],
        catalog_lsn: 41,
        ..Default::default()
    }
}

/// What the golden model's packed pieces say, bit for bit: every element
/// (name, type, owner, alive), edge (the weight's bits), attribute value
/// and sandbox cell; and its prepared transaction and catalog position.
pub(super) fn golden_said(d: &CheckpointData) -> Vec<String> {
    let mut out = vec![format!("{:?} at {}", d.prepared, d.catalog_lsn)];
    for dim in &d.dimensions {
        dim.pieces(&mut |p| {
            out.push(match p {
                crate::dimension::DimensionPiece::Edges(edges) => {
                    format!("{:?}", edges.iter().map(|e| (e.0, e.1, e.2.to_bits())).collect::<Vec<_>>())
                }
                crate::dimension::DimensionPiece::AttrValues(a, values) => {
                    let bits = |v: &AttrValue| match v {
                        AttrValue::Number(n) => format!("{:x}", n.to_bits()),
                        AttrValue::Text(t) => format!("{t:?}"),
                    };
                    format!("{a} {:?}", values.iter().map(|(id, v)| (*id, bits(v))).collect::<Vec<_>>())
                }
                p => format!("{p:?}"),
            });
            Ok(())
        })
        .unwrap();
    }
    for s in &d.sandboxes {
        s.each_cube_changes(usize::MAX, |cube, cells| {
            let mut cells: Vec<String> = cells
                .iter()
                .map(|c| match &c.value {
                    CellValue::Number(n) => format!("{:?} {:x}", c.coords, n.to_bits()),
                    CellValue::String(t) => format!("{:?} {t:?}", c.coords),
                })
                .collect();
            cells.sort();
            out.push(format!("{} {} {:?} {} {cube} {cells:?}", s.owner, s.name, s.shared_with, s.revision()));
            Ok(())
        })
        .unwrap();
    }
    out
}
