//! Rule statements whose sparsity is unknown: every leaf of their area is
//! evaluated, block by block, within a time budget. (Its own test binary:
//! the budget is a process-wide setting.)

use saltydb_core::config::SyncMode;
use saltydb_core::{CellValue, CellWrite, Database, DatabaseConfig, ElementSpec, ElementType, Op};

#[test]
fn dense_statements_are_evaluated_within_a_time_budget() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("Dense", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let add = |d: &str, n: &str, t| Op::AddElement {
        dimension: d.into(),
        hierarchy: String::new(),
        name: n.into(),
        element_type: t,
    };
    let edge = |d: &str, p: &str, c: &str| Op::AddEdge {
        dimension: d.into(),
        hierarchy: String::new(),
        parent: p.into(),
        child: c.into(),
        weight: 1.0,
    };
    let n = 600usize;
    let mut ops = vec![
        Op::CreateDimension { name: "A".into() },
        Op::CreateDimension { name: "B".into() },
        Op::CreateDimension { name: "M".into() },
        add("A", "TA", ElementType::Consolidated),
        add("A", "Half", ElementType::Consolidated),
        add("B", "TB", ElementType::Consolidated),
    ];
    for i in 0..n {
        ops.push(add("A", &format!("a{i}"), ElementType::Numeric));
        ops.push(edge("A", "TA", &format!("a{i}")));
        if i < n / 2 {
            ops.push(edge("A", "Half", &format!("a{i}")));
        }
        ops.push(add("B", &format!("b{i}"), ElementType::Numeric));
        ops.push(edge("B", "TB", &format!("b{i}")));
    }
    for m in ["Units", "Small", "Either"] {
        ops.push(add("M", m, ElementType::Numeric));
    }
    ops.push(Op::CreateCube { name: "D".into(), dimensions: vec!["A".into(), "B".into(), "M".into()] });
    db.execute(ops).unwrap();
    let write = |a: &str, b: &str, v: f64| {
        let model = db.model();
        let coords = model.resolve(model.cube("D").unwrap(), &[a.into(), b.into(), "Units".into()]).unwrap();
        db.execute(vec![Op::WriteCells { cube: "D".into(), cells: vec![CellWrite { coords, value: v.into() }] }])
            .unwrap();
    };
    write("a1", "b1", 50.0);
    write("a2", "b7", 3.0);
    write("a400", "b3", 12.0);
    // Both are 1 where Units is 0: nothing bounds them, and they are not
    // linear. Their areas overlap nowhere, but both reach the same leaves
    // of Units.
    db.execute(vec![Op::SetRules {
        cube: "D".into(),
        rules: Some(
            "['Small'] = N: IF(['Units'] < 10, 1, 0);\n\
             ['Either'] = N: IF(['Units'] = 0 % ['Units'] > 20, 2, 0);"
                .into(),
        ),
    }])
    .unwrap();
    let read =
        |a: &str, m: &str| db.read_cell("D", &[ElementSpec::new(a), ElementSpec::new("TB"), ElementSpec::new(m)]);
    let cells = (n * n) as f64;
    let _ = saltydb_core::rules::stats::take();
    // Every leaf but the two with 10 units or more.
    assert_eq!(read("TA", "Small").unwrap(), CellValue::Number(cells - 2.0));
    let s = saltydb_core::rules::stats::take();
    assert_eq!(s.dense_cells, (n * n) as u64, "every leaf of the area is evaluated once");
    assert_eq!(read("Half", "Small").unwrap(), CellValue::Number(cells / 2.0 - 1.0));
    // Every leaf but the two with 1 to 20 units.
    assert_eq!(read("TA", "Either").unwrap(), CellValue::Number(2.0 * (cells - 2.0)));
    // Writes show: brought up to date from the changed cells, no leaves walked.
    let _ = saltydb_core::rules::stats::take();
    write("a9", "b9", 11.0);
    write("a2", "b7", 0.0);
    assert_eq!(read("TA", "Small").unwrap(), CellValue::Number(cells - 3.0));
    assert_eq!(read("TA", "Either").unwrap(), CellValue::Number(2.0 * (cells - 2.0)));
    let s = saltydb_core::rules::stats::take();
    assert_eq!((s.dense_cells, s.values_updated), (0, 2));
    // Out of time: an error that names the statement, not a wrong total.
    let no_time = saltydb_core::rules::tuning::hold_time(&saltydb_core::rules::tuning::DENSE_BUDGET_MS, 0);
    write("a9", "b9", 0.0);
    db.execute(vec![Op::SetRules {
        cube: "D".into(),
        rules: Some("['Small'] = N: IF(['Units'] < 10, 1, 0);\n['Either'] = N: IF(['Units'] < 5, 3, 0);".into()),
    }])
    .unwrap();
    let e = read("TA", "Either").unwrap_err().to_string();
    assert!(e.contains("rule on line 2 cannot be consolidated") && e.contains("360000 leaf cells"), "{e}");
    drop(no_time);
    // Two leaves hold 5 units or more (50 and 12).
    assert_eq!(read("TA", "Either").unwrap(), CellValue::Number(3.0 * (cells - 2.0)));
}

/// A statement that is zero where its cube's cells are, as long as a value
/// of another cube keeps its sign (`MAX(0, hours - threshold)`), is known
/// to be: the rest of it is asked once per element the other cube is read
/// by, and again once a value there has changed. (It was non-zero anywhere:
/// a total over 646,704,000,000 leaves was refused.)
#[test]
fn a_statement_zero_where_its_own_cells_are_is_not_dense() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("AtZero", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let add = |d: &str, n: &str, t| Op::AddElement {
        dimension: d.into(),
        hierarchy: String::new(),
        name: n.into(),
        element_type: t,
    };
    let edge = |d: &str, p: &str, c: &str| Op::AddEdge {
        dimension: d.into(),
        hierarchy: String::new(),
        parent: p.into(),
        child: c.into(),
        weight: 1.0,
    };
    let n = 600usize;
    let mut ops = vec![
        Op::CreateDimension { name: "A".into() },
        Op::CreateDimension { name: "B".into() },
        Op::CreateDimension { name: "M".into() },
        Op::CreateDimension { name: "RM".into() },
        add("A", "TA", ElementType::Consolidated),
        add("A", "Again", ElementType::Consolidated),
        add("B", "TB", ElementType::Consolidated),
        add("RM", "Threshold", ElementType::Numeric),
        add("RM", "Floor", ElementType::Numeric),
    ];
    for i in 0..n {
        ops.push(add("A", &format!("a{i}"), ElementType::Numeric));
        ops.push(edge("A", "TA", &format!("a{i}")));
        ops.push(edge("A", "Again", &format!("a{i}")));
        ops.push(add("B", &format!("b{i}"), ElementType::Numeric));
        ops.push(edge("B", "TB", &format!("b{i}")));
    }
    for m in ["Hours", "Over", "Cost", "Short", "Late", "Plain"] {
        ops.push(add("M", m, ElementType::Numeric));
    }
    ops.push(Op::CreateCube { name: "W".into(), dimensions: vec!["A".into(), "B".into(), "M".into()] });
    ops.push(Op::CreateCube { name: "R".into(), dimensions: vec!["B".into(), "RM".into()] });
    db.execute(ops).unwrap();
    let write = |cube: &str, at: &[&str], v: f64| {
        let model = db.model();
        let names: Vec<ElementSpec> = at.iter().map(|s| ElementSpec::new(*s)).collect();
        let coords = model.resolve(model.cube(cube).unwrap(), &names).unwrap();
        db.execute(vec![Op::WriteCells { cube: cube.into(), cells: vec![CellWrite { coords, value: v.into() }] }])
            .unwrap();
    };
    {
        let model = db.model();
        let cells = (0..n)
            .map(|i| CellWrite {
                coords: model
                    .resolve(
                        model.cube("R").unwrap(),
                        &[ElementSpec::new(format!("b{i}")), ElementSpec::new("Threshold")],
                    )
                    .unwrap(),
                value: 8.0.into(),
            })
            .collect();
        db.execute(vec![Op::WriteCells { cube: "R".into(), cells }]).unwrap();
    }
    write("W", &["a1", "b1", "Hours"], 50.0);
    write("W", &["a2", "b7", "Hours"], 3.0);
    write("W", &["a400", "b3", "Hours"], 12.0);
    db.execute(vec![Op::SetRules {
        cube: "W".into(),
        rules: Some(
            "['Over'] = N: MAX(0, ['Hours'] - DB('R', !B, 'Threshold') - 2);\n\
             ['Cost'] = N: ['Hours'] * 10 + ['Over'] * 5;\n\
             ['Short'] = N: MAX(0, ['Hours'] - 20);\n\
             ['Plain'] = N: MAX(0, ['Hours'] - DB('R', !B, 'Threshold'));\n\
             ['Late'] = N: MAX(0, ['Hours'] - DB('R', !B, 'Floor'));"
                .into(),
        ),
    }])
    .unwrap();
    let read =
        |m: &str| db.read_cell("W", &[ElementSpec::new("TA"), ElementSpec::new("TB"), ElementSpec::new(m)]).unwrap();
    let _ = saltydb_core::rules::stats::take();
    // 50 hours over 8 and 2 more; 12 over them; 3 not.
    assert_eq!(read("Over"), CellValue::Number(42.0));
    assert_eq!(read("Cost"), CellValue::Number(650.0 + 210.0));
    // A number alone taken off: no hours, nothing.
    assert_eq!(read("Short"), CellValue::Number(30.0));
    // Nothing but the threshold taken off (non-zero where the other cube is,
    // by its parts: every shift).
    assert_eq!(read("Plain"), CellValue::Number(46.0));
    // No floor anywhere: the hours.
    assert_eq!(read("Late"), CellValue::Number(65.0));
    let s = saltydb_core::rules::stats::take();
    assert_eq!(s.dense_cells, 0, "no leaf without hours is worked out");
    assert!(s.nonzero_keys < 1_000, "nor listed: {} cells", s.nonzero_keys);
    // A threshold gone from one value to another, below zero: every leaf of
    // its element is over it now, the ones without hours too.
    write("R", &["b3", "Threshold"], -5.0);
    // (Asked of a total over the same leaves first, which has no value of
    // its own to bring up to date: the cells kept for those leaves are not
    // the cells any more.)
    let again = db.read_cell("W", &[ElementSpec::new("Again"), ElementSpec::new("TB"), ElementSpec::new("Over")]);
    assert_eq!(again.unwrap(), CellValue::Number(42.0 + 599.0 * 3.0 + 13.0));
    assert_eq!(read("Over"), CellValue::Number(42.0 + 599.0 * 3.0 + 13.0));
    assert_eq!(read("Cost"), CellValue::Number(860.0 + (599.0 * 3.0 + 13.0) * 5.0));
    // And back, and a floor below zero where there was none.
    write("R", &["b3", "Threshold"], 8.0);
    assert_eq!(read("Over"), CellValue::Number(42.0));
    write("R", &["b9", "Floor"], -1.0);
    assert_eq!(read("Late"), CellValue::Number(665.0));
    write("R", &["b9", "Floor"], 4.0);
    write("W", &["a5", "b9", "Hours"], 7.0);
    assert_eq!(read("Late"), CellValue::Number(68.0));
}
