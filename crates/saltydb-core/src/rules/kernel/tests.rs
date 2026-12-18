//! Unit tests of the kernels.

use super::*;

/// Totals asked for together are read in boxes they about fill: a
/// month's totals of every material and plant, and the few a later
/// month asked for, are two boxes, not one of both months.
#[test]
fn what_is_asked_for_is_read_in_boxes_it_fills() {
    let mut cells: Vec<Vec<ElementId>> = Vec::new();
    for material in 0..100 {
        for plant in 0..12 {
            cells.push(vec![7, material, plant, 5]);
        }
    }
    for material in 0..70 {
        cells.push(vec![7, material, 3, 9]);
    }
    let all: Vec<&[ElementId]> = cells.iter().map(|c| &c[..]).collect();
    let groups = boxes(all.clone(), 0);
    let mut sizes: Vec<usize> = groups.iter().map(Vec::len).collect();
    sizes.sort_unstable();
    assert_eq!(sizes, [70, 1_200]);
    assert!(groups.iter().all(|g| g.iter().all(|c| c[3] == g[0][3])), "a month a box");
    // Every cell once, in one group or another.
    let mut seen: Vec<&[ElementId]> = groups.into_iter().flatten().collect();
    seen.sort_unstable();
    let mut want = all;
    want.sort_unstable();
    assert_eq!(seen, want);
    // A box that is full, or a handful of cells, is left as it is.
    let full: Vec<&[ElementId]> = cells[..1_200].iter().map(|c| &c[..]).collect();
    assert_eq!(boxes(full, 0).len(), 1);
    let few: Vec<&[ElementId]> = [&cells[0][..], &cells[1_250][..]].to_vec();
    assert_eq!(boxes(few, 0).len(), 1);
    assert!(boxes(Vec::new(), 0).is_empty());
}

/// Cells asked for in one box are read in parts of at most
/// `FETCH_CELLS`, in order, every cell once (8.3 million band totals
/// in one read held 2.3 GB of tables of them at once).
#[test]
fn what_is_asked_for_is_read_in_parts_of_at_most_fetch_cells() {
    let n = FETCH_CELLS + FETCH_CELLS / 2;
    let cells: Vec<[ElementId; 2]> = (0..n as u32).map(|i| [i % 1000, i / 1000]).collect();
    let all: Vec<&[ElementId]> = cells.iter().map(|c| &c[..]).collect();
    let groups = fetch_groups(all.clone());
    let sizes: Vec<usize> = groups.iter().map(Vec::len).collect();
    assert_eq!(sizes, [FETCH_CELLS, FETCH_CELLS / 2]);
    let back: Vec<&[ElementId]> = groups.into_iter().flatten().collect();
    assert_eq!(back, all, "in order, every cell once");
    let few: Vec<&[ElementId]> = all[..10].to_vec();
    assert_eq!(fetch_groups(few).len(), 1);
    // A read's tables are of a quarter of a million cells at most (in
    // parts of a million, a year of balances peaked 90 MB higher).
    assert!(FETCH_CELLS <= 1 << 18 && !keeps_slices(FETCH_CELLS));
    assert!(keeps_slices(10) && keeps_slices(FETCH_KEPT_CELLS) && !keeps_slices(FETCH_KEPT_CELLS + 1));
}

/// A balance carried forward, asked for at one month and then at the
/// next: the second finds every item's opening of the months before
/// kept, though the first worked out more cells than a cube keeps (it
/// left nothing then, and the second walked every item's chain back
/// to the first month again).
#[test]
fn the_cells_of_a_chain_are_kept_when_the_others_are_too_many() {
    use crate::{CellWrite, Database, DatabaseConfig, ElementSpec, ElementType, Op};
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("Chain", dir.path());
    c.storage.sync_mode = crate::config::SyncMode::Never;
    let db = Database::open(c).unwrap();
    let add = |d: &str, n: &str, t| Op::AddElement {
        dimension: d.into(),
        hierarchy: String::new(),
        name: n.into(),
        element_type: t,
    };
    let (items, months) = (400usize, 12usize);
    let mut ops = vec![
        Op::CreateDimension { name: "Item".into() },
        Op::CreateDimension { name: "Month".into() },
        Op::CreateDimension { name: "Figure".into() },
        add("Item", "All", ElementType::Consolidated),
    ];
    for i in 0..items {
        ops.push(add("Item", &format!("i{i}"), ElementType::Numeric));
        ops.push(Op::AddEdge {
            dimension: "Item".into(),
            hierarchy: String::new(),
            parent: "All".into(),
            child: format!("i{i}"),
            weight: 1.0,
        });
    }
    for m in 1..=months {
        ops.push(add("Month", &format!("m{m}"), ElementType::Numeric));
    }
    for f in ["add", "open", "close"] {
        ops.push(add("Figure", f, ElementType::Numeric));
    }
    ops.push(Op::CreateCube { name: "Stock".into(), dimensions: vec!["Item".into(), "Month".into(), "Figure".into()] });
    db.execute(ops).unwrap();
    {
        let model = db.model();
        let cube = model.cube("Stock").unwrap();
        let mut cells = Vec::new();
        for i in 0..items {
            for m in 1..=months {
                let at = [ElementSpec::new(format!("i{i}")), ElementSpec::new(format!("m{m}")), "add".into()];
                cells.push(CellWrite { coords: model.resolve(cube, &at).unwrap(), value: ((i + m) as f64).into() });
            }
        }
        db.execute(vec![Op::WriteCells { cube: "Stock".into(), cells }]).unwrap();
    }
    db.execute(vec![Op::SetRules {
        cube: "Stock".into(),
        rules: Some(
            "['open'] = N: IF(DIMIX('Month', !Month) = 1, 0, DB('Stock', !Item, DIMNM('Month', DIMIX('Month', !Month) - 1), 'close'));\n\
             ['close'] = N: ROUNDP(['open'] + ['add'], 2);"
                .into(),
        ),
    }])
    .unwrap();
    // (A query: read at a snapshot, which is when a cube keeps cells.)
    let close = |m: usize| {
        let q = format!("SELECT {{[Figure].[Figure].[close]}} ON 0 FROM [Stock] WHERE ([Item].[Item].[All], [Month].[Month].[m{m}])");
        let q = crate::mdx::parse_query(&q).unwrap();
        let r = crate::mdx::execute(&db.model(), &q, crate::mdx::MdxOptions::default(), &crate::mdx::AllowAll).unwrap();
        match r.cells.at(0).value {
            crate::CellValue::Number(n) => n,
            ref other => panic!("{other:?}"),
        }
    };
    let through = |m: usize| (0..items).map(|i| (1..=m).map(|k| (i + k) as f64).sum::<f64>()).sum::<f64>();
    // Eleven months of 400 items: 8,800 cells worked out, of the 1,024 kept here.
    assert_eq!(close(11), through(11));
    let _ = stats::take();
    assert_eq!(close(12), through(12));
    let s = stats::take();
    assert!(s.kernel_kept_hits >= items as u64, "{s:?}");
    // Kept by addresses packed into 64 bits (the cube's ids fit them).
    let model = db.model();
    let (packed, wide) = model.cube("Stock").unwrap().with_kernel_cells(|slot| {
        let kept = slot.as_ref().and_then(|c| c.downcast_ref::<Arc<KeptCells>>()).unwrap();
        let count = |f: fn(&CellMap<f64>) -> usize| kept.chain.0.iter().map(|m| f(&m.read())).sum::<usize>();
        (count(|m| m.packed.len()), count(|m| m.wide.len()))
    });
    assert!(packed >= items && wide == 0, "{packed} packed, {wide} not");
}

/// A closing balance that adds the month's movements to its opening,
/// which reads the closing of the month before by name, is a link of the
/// chain as the opening is: both are kept apart. What only reads the
/// chain (a flag on the closing) or what the chain only reads (a bill,
/// read by name a month later) is not.
#[test]
fn the_statements_on_the_way_round_a_chain_are_chained() {
    use crate::{Database, DatabaseConfig, ElementType, Op};
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("Chained", dir.path());
    c.storage.sync_mode = crate::config::SyncMode::Never;
    let db = Database::open(c).unwrap();
    let add = |d: &str, n: &str| Op::AddElement {
        dimension: d.into(),
        hierarchy: String::new(),
        name: n.into(),
        element_type: ElementType::Numeric,
    };
    let mut ops = vec![
        Op::CreateDimension { name: "Item".into() },
        Op::CreateDimension { name: "Month".into() },
        Op::CreateDimension { name: "Figure".into() },
        add("Item", "i0"),
    ];
    for m in ["m1", "m2", "m3"] {
        ops.push(add("Month", m));
    }
    for f in ["open", "add", "bill", "paid", "close", "flag"] {
        ops.push(add("Figure", f));
    }
    ops.push(Op::CreateCube {
        name: "Ledger".into(),
        dimensions: vec!["Item".into(), "Month".into(), "Figure".into()],
    });
    db.execute(ops).unwrap();
    let model = db.model();
    let cube = model.cube("Ledger").unwrap();
    let rules = "['open'] = N: IF(DIMIX('Month', !Month) = 1, 0, DB('Ledger', !Item, DIMNM('Month', DIMIX('Month', !Month) - 1), 'close'));
                 ['bill'] = N: ['add'] * 2;
                 ['paid'] = N: IF(DIMIX('Month', !Month) = 1, 0, DB('Ledger', !Item, DIMNM('Month', DIMIX('Month', !Month) - 1), 'bill'));
                 ['close'] = N: ['open'] + ['bill'] - ['paid'];
                 ['flag'] = N: IF(['close'] > 10, 1, 0);";
    let compiled = crate::rules::compile(rules, &model, cube).unwrap();
    let chained: Vec<bool> = compiled.statements.iter().map(|s| s.chained).collect();
    assert_eq!(chained, [true, false, true, true, false], "open, bill, paid, close, flag");
}

/// Packed addresses and the others are kept apart and found again.
#[test]
fn cell_maps_keep_packed_and_wide_addresses_apart() {
    let mut m: CellMap<f64> = CellMap::default();
    m.insert(CellKey::Packed(7), 1.0);
    m.insert(CellKey::Wide(MemoKey::of(&[7])), 2.0);
    m.insert(CellKey::Wide(MemoKey::of(&[1, 2, 3, 4, 5, 6, 7])), 3.0);
    assert_eq!(m.len(), 3);
    assert_eq!(m.get(&CellKey::Packed(7)), Some(1.0));
    assert_eq!(m.get(&CellKey::Wide(MemoKey::of(&[7]))), Some(2.0));
    assert!(m.contains(&CellKey::Wide(MemoKey::of(&[1, 2, 3, 4, 5, 6, 7]))));
    assert!(!m.contains(&CellKey::Packed(8)));
    m.insert(CellKey::Packed(7), 4.0);
    assert_eq!((m.len(), m.get(&CellKey::Packed(7))), (3, Some(4.0)));
    let shards = kept::Shards::new();
    shards.extend(m.clone().into_entries());
    assert_eq!(shards.get(&CellKey::Packed(7)), Some(4.0));
    assert_eq!(shards.get(&CellKey::Wide(MemoKey::of(&[1, 2, 3, 4, 5, 6, 7]))), Some(3.0));
    assert_eq!(shards.0.iter().map(|s| s.read().len()).sum::<usize>(), 3);
    assert!(m.bytes(7) > m.bytes(1), "a key of seven positions is on the heap");
    m.clear();
    assert!(m.is_empty() && m.get(&CellKey::Packed(7)).is_none());
}
