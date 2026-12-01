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
