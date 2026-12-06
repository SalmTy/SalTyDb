//! Figures over the cells under a total (`ConsolidatedMax` and its kin)
//! asked for one total after another. (Its own test binary: from how long a
//! listing takes on a set is kept for the regions inside its own, a
//! process-wide setting the test lowers.)

use saltydb_core::config::SyncMode;
use saltydb_core::{CellValue, CellWrite, Database, DatabaseConfig, ElementSpec, ElementType, Op};

/// The highest of the rule cells under each of 300 totals, month by month:
/// the cells of a month that can hold something are listed and read once,
/// around the first totals asked for, and the totals after them take theirs
/// from that. (Each listed its own cells and read them one by one: the
/// highest bill of the meters under each of 1,500 substations for the
/// months of a year took 112 s, 9.7 s with the months read around them.)
#[test]
fn figures_of_totals_side_by_side_read_their_cells_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("Figures", dir.path());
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
    let (totals, leaves, months) = (300usize, 10usize, 3usize);
    let mut ops = vec![
        Op::CreateDimension { name: "G".into() },
        Op::CreateDimension { name: "P".into() },
        Op::CreateDimension { name: "M".into() },
        Op::CreateDimension { name: "S".into() },
        Op::CreateDimension { name: "N".into() },
        add("N", "x", ElementType::Numeric),
    ];
    for t in 0..totals {
        ops.push(add("G", &format!("T{t}"), ElementType::Consolidated));
        for l in 0..leaves {
            ops.push(add("G", &format!("m{t}_{l}"), ElementType::Numeric));
            ops.push(edge("G", &format!("T{t}"), &format!("m{t}_{l}")));
        }
        ops.push(add("S", &format!("{t}"), ElementType::Numeric));
    }
    for p in 0..months {
        ops.push(add("P", &format!("p{p}"), ElementType::Numeric));
    }
    for m in ["v", "w", "top"] {
        ops.push(add("M", m, ElementType::Numeric));
    }
    ops.push(Op::CreateCube { name: "A".into(), dimensions: vec!["G".into(), "P".into(), "M".into()] });
    ops.push(Op::CreateCube { name: "R".into(), dimensions: vec!["S".into(), "P".into(), "N".into()] });
    db.execute(ops).unwrap();
    // Two leaves in ten hold something; the higher of them is the figure.
    {
        let model = db.model();
        let cube = model.cube("A").unwrap();
        let mut cells = Vec::new();
        for t in 0..totals {
            for p in 0..months {
                for (l, v) in [(3, t + p + 1), (7, t + p + 5)] {
                    let at = [ElementSpec::new(format!("m{t}_{l}")), ElementSpec::new(format!("p{p}")), "v".into()];
                    cells.push(CellWrite { coords: model.resolve(cube, &at).unwrap(), value: (v as f64).into() });
                }
            }
        }
        db.execute(vec![Op::WriteCells { cube: "A".into(), cells }]).unwrap();
    }
    db.execute(vec![
        Op::SetRules {
            cube: "A".into(),
            rules: Some(
                "['w'] = N: ROUNDP(['v'] * 2.004, 0);\n['top'] = C: ConsolidatedMax(1, '', !G, !P, 'w');".into(),
            ),
        },
        Op::SetRules { cube: "R".into(), rules: Some("['x'] = N: DB('A', 'T' | !S, !P, 'top');".into()) },
    ])
    .unwrap();
    let read = |t: usize, p: usize| {
        let at = [ElementSpec::new(format!("{t}")), ElementSpec::new(format!("p{p}")), ElementSpec::new("x")];
        db.read_cell("R", &at).unwrap()
    };
    // (Every set is kept for the regions inside it, however quickly listed.)
    let _kept = saltydb_core::rules::tuning::hold_time(&saltydb_core::rules::tuning::WIDE_SET_MICROS, 0);
    let _ = saltydb_core::rules::stats::take();
    for p in 0..months {
        for t in 0..totals {
            let want = ((t + p + 5) as f64 * 2.004).round();
            assert_eq!(read(t, p), CellValue::Number(want), "total {t} month {p}");
        }
    }
    let s = saltydb_core::rules::stats::take();
    // 900 figures over 1,800 cells that hold something: a read of each
    // figure and of the cell it is for, and little beside (each figure
    // reading its own cells one by one: 2,700 more, and a list for each).
    assert!(s.reads < 2_400 && s.nonzero_sets < 200, "{s:?}");
}
