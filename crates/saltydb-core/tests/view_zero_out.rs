//! `ViewZeroOut`: a native view of every cell a cube without rules can
//! hold clears the cube at once (as `CubeClearData` does); any other view
//! has the cells it holds written empty in one write, all of them or none.
//! Each case is run twice on the same model: in a database that may take
//! the cube clear, and in one where it cannot (`Engine.LogOldValues` on,
//! which writes the cells one by one), and both must leave the same cells.
//! Which way a run went shows in the write-ahead log: the cube clear logs
//! no cell, the write logs every cell it emptied.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use saltydb_core::config::SyncMode;
use saltydb_core::ops::LockTarget;
use saltydb_core::{Database, DatabaseConfig, ElementSpec, ElementType, Op};
use saltydb_ti::{self as ti, Process, Status};

/// The cube clear may be taken (`true`), or may not (`false`).
const BOTH: [bool; 2] = [true, false];

fn config(dir: &Path, clear: bool) -> DatabaseConfig {
    let mut c = DatabaseConfig::in_dir("Z", dir);
    c.storage.sync_mode = SyncMode::Never;
    c.engine.log_old_values = !clear;
    c
}

fn element(d: &str, h: &str, n: &str, t: ElementType) -> Op {
    Op::AddElement { dimension: d.into(), hierarchy: h.into(), name: n.into(), element_type: t }
}

fn edge(d: &str, parent: &str, child: &str) -> Op {
    Op::AddEdge {
        dimension: d.into(),
        hierarchy: String::new(),
        parent: parent.into(),
        child: child.into(),
        weight: 1.0,
    }
}

/// `Shop`: Total { k1, k2, k3 }, k4 (outside Total); `Line`: qty, calc
/// (numbers), memo (text). `Sales` of both: qty 1, 2, 3, 4 at k1..k4,
/// memo "a" at k1, "t" at Total, calc 5 at k2.
fn open(dir: &Path, clear: bool) -> Arc<Database> {
    let db = Database::open(config(dir, clear)).unwrap();
    let mut ops =
        vec![Op::CreateDimension { name: "Shop".into() }, element("Shop", "", "Total", ElementType::Consolidated)];
    for k in ["k1", "k2", "k3", "k4"] {
        ops.push(element("Shop", "", k, ElementType::Numeric));
    }
    for k in ["k1", "k2", "k3"] {
        ops.push(edge("Shop", "Total", k));
    }
    ops.push(Op::CreateDimension { name: "Line".into() });
    ops.push(element("Line", "", "qty", ElementType::Numeric));
    ops.push(element("Line", "", "calc", ElementType::Numeric));
    ops.push(element("Line", "", "memo", ElementType::String));
    ops.push(Op::CreateCube { name: "Sales".into(), dimensions: vec!["Shop".into(), "Line".into()] });
    db.execute(ops).unwrap();
    for (k, v) in [("k1", 1.0), ("k2", 2.0), ("k3", 3.0), ("k4", 4.0)] {
        db.write_cell("Sales", &[ElementSpec::new(k), ElementSpec::new("qty")], v).unwrap();
    }
    db.write_cell("Sales", &[ElementSpec::new("k2"), ElementSpec::new("calc")], 5.0).unwrap();
    db.write_cell("Sales", &[ElementSpec::new("k1"), ElementSpec::new("memo")], "a").unwrap();
    db.write_cell("Sales", &[ElementSpec::new("Total"), ElementSpec::new("memo")], "t").unwrap();
    db
}

fn env(dir: &Path, user: &str) -> ti::Env {
    ti::Env {
        file_root: dir.to_path_buf(),
        user: user.into(),
        max_depth: 16,
        security_access: true,
        acting: None,
        hash_password: None,
        verify_password: None,
        sandbox: None,
        hooks: None,
        allow_commands: false,
        commands_inherit_environment: true,
        files_anywhere: false,
        refuse: None,
    }
}

fn prolog(code: &str) -> Process {
    let mut p = Process::new("zZero");
    p.prolog = code.into();
    p
}

#[track_caller]
fn run_as(db: &Database, dir: &Path, user: &str, code: &str) -> ti::Outcome {
    ti::execute_definition(db, &prolog(code), &[], &env(dir, user)).unwrap()
}

#[track_caller]
fn ok(db: &Database, dir: &Path, code: &str) {
    let o = run_as(db, dir, "admin", code);
    assert_eq!(o.status, Status::CompletedSuccessfully, "{code}: {:?}", o.log);
}

/// Every stored cell of the cubes that are not control cubes, by names.
fn stored(db: &Database) -> BTreeMap<String, String> {
    let model = db.model();
    let mut out = BTreeMap::new();
    for c in model.cubes().filter(|c| !c.name().starts_with('}')) {
        let dims = model.cube_dimensions(c).unwrap();
        let names = |k: &[saltydb_core::ElementId]| {
            let at: Vec<&str> = k.iter().zip(&dims).map(|(e, d)| d.element_name(*e)).collect();
            format!("{} {}", c.name(), at.join("|"))
        };
        c.with_store(|s| {
            s.for_each_number(|k, v| {
                if v != 0.0 {
                    out.insert(names(k), v.to_string());
                }
            });
            s.for_each_text(|k, v| {
                if !v.is_empty() {
                    out.insert(names(k), format!("{v:?}"));
                }
            });
        });
    }
    out
}

/// The cell changes of `Sales` in the write-ahead log, without their
/// times.
fn logged(db: &Database) -> Vec<String> {
    let mut seen = Vec::new();
    db.logged_changes(|c| {
        if c.cube == "Sales" {
            seen.push(format!("{} = {:?}", c.tuple.join("|"), c.value));
        }
        true
    })
    .unwrap();
    seen
}

/// Runs `setup` then `code` (as `user`) in both databases; gives, for each
/// (cube clear allowed first), the run's outcome, the stored cells after
/// it and the number of cells it logged.
fn both(
    setup: impl Fn(&Database, &Path),
    user: &str,
    code: &str,
) -> Vec<(ti::Outcome, BTreeMap<String, String>, usize)> {
    BOTH.iter()
        .map(|&clear| {
            let dir = tempfile::tempdir().unwrap();
            let db = open(dir.path(), clear);
            setup(&db, dir.path());
            let before = logged(&db).len();
            let o = run_as(&db, dir.path(), user, code);
            let after = logged(&db).len();
            (o, stored(&db), after - before)
        })
        .collect()
}

fn cells(list: &[(&str, &str)]) -> BTreeMap<String, String> {
    list.iter().map(|(k, v)| (format!("Sales {k}"), v.to_string())).collect()
}

/// A view of every cell of a cube of numbers and strings (at a leaf and
/// at a total): the cube is cleared at once, logged as `CubeClearData`
/// logs it (no cell), and both ways leave the same: nothing.
#[test]
fn a_view_of_the_whole_cube_clears_it_as_cube_clear_data_does() {
    let runs = both(|_, _| {}, "admin", "ViewCreate('Sales', 'zAll'); ViewZeroOut('Sales', 'zAll');");
    for (o, cells, _) in &runs {
        assert_eq!(o.status, Status::CompletedSuccessfully, "{:?}", o.log);
        assert!(cells.is_empty(), "{cells:?}");
    }
    assert_eq!(runs[0].2, 0, "the cube clear logs no cell");
    assert_eq!(runs[1].2, 7, "one cell written at a time where the clear is not taken");

    // The transaction log shows it as it shows `CubeClearData`.
    let shown = |code: &str| {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path(), true);
        ok(&db, dir.path(), code);
        (logged(&db), stored(&db))
    };
    assert_eq!(shown("ViewCreate('Sales', 'zAll'); ViewZeroOut('Sales', 'zAll');"), shown("CubeClearData('Sales');"));
}

/// A view whose `All` subset is gone (made with every element, assigned,
/// then destroyed) has no members on that dimension: nothing is cleared,
/// either way.
#[test]
fn a_view_of_a_missing_subset_clears_nothing() {
    let setup = |db: &Database, dir: &Path| {
        ok(
            db,
            dir,
            "SubsetCreate('Shop', 'All'); SubsetElementInsert('Shop', 'All', 'Total', 1); SubsetElementInsert('Shop', 'All', 'k1', 2);\n\
             SubsetElementInsert('Shop', 'All', 'k2', 3); SubsetElementInsert('Shop', 'All', 'k3', 4); SubsetElementInsert('Shop', 'All', 'k4', 5);\n\
             ViewCreate('Sales', 'zV'); ViewSubsetAssign('Sales', 'zV', 'Shop', 'All');",
        );
        ok(db, dir, "SubsetDestroy('Shop', 'All');");
    };
    let runs = both(setup, "admin", "ViewZeroOut('Sales', 'zV');");
    let seed = cells(&[
        ("k1|qty", "1"),
        ("k2|qty", "2"),
        ("k3|qty", "3"),
        ("k4|qty", "4"),
        ("k2|calc", "5"),
        ("k1|memo", "\"a\""),
        ("Total|memo", "\"t\""),
    ]);
    for (o, cells, logged) in &runs {
        assert_eq!(o.status, Status::CompletedSuccessfully, "{:?}", o.log);
        assert_eq!(cells, &seed);
        assert_eq!(*logged, 0);
    }
}

/// A leaf of another hierarchy alone holds a cell no view of the default
/// hierarchy shows: the cube is not cleared at once, and that cell stays.
#[test]
fn a_leaf_outside_the_default_hierarchy_keeps_its_cell() {
    let setup = |db: &Database, _: &Path| {
        db.execute(vec![
            Op::CreateHierarchy { dimension: "Shop".into(), name: "Alt".into() },
            element("Shop", "Alt", "x9", ElementType::Numeric),
        ])
        .unwrap();
        db.write_cell("Sales", &[ElementSpec::in_hierarchy("Alt", "x9"), ElementSpec::new("qty")], 9.0).unwrap();
    };
    let runs = both(setup, "admin", "ViewCreate('Sales', 'zAll'); ViewZeroOut('Sales', 'zAll');");
    for (o, cells, logged) in &runs {
        assert_eq!(o.status, Status::CompletedSuccessfully, "{:?}", o.log);
        assert_eq!(cells, &self::cells(&[("x9|qty", "9")]));
        assert_eq!(*logged, 7, "written cell by cell");
    }
}

/// A rule on the cube: the cells it calculates keep what is stored under
/// them (a stored value at a ruled cell is no value of the view's), so the
/// cube is not cleared at once.
#[test]
fn a_cube_with_a_rule_is_not_cleared_at_once() {
    let setup = |db: &Database, _: &Path| {
        db.execute(vec![Op::SetRules { cube: "Sales".into(), rules: Some("['calc'] = N: 7;".into()) }]).unwrap();
    };
    let runs = both(setup, "admin", "ViewCreate('Sales', 'zAll'); ViewZeroOut('Sales', 'zAll');");
    for (o, cells, logged) in &runs {
        assert_eq!(o.status, Status::CompletedSuccessfully, "{:?}", o.log);
        assert_eq!(cells, &self::cells(&[("k2|calc", "5")]));
        assert_eq!(*logged, 6);
    }
}

/// In a sandbox the base data stays, and the sandbox reads the view empty.
#[test]
fn a_sandbox_keeps_the_base_data() {
    let setup = |db: &Database, _: &Path| {
        db.execute(vec![Op::CreateSandbox { owner: "admin".into(), name: "Plan".into() }]).unwrap();
    };
    let runs = both(
        setup,
        "admin",
        "ServerActiveSandboxSet('Plan'); SetUseActiveSandboxProperty(1);\n\
         ViewCreate('Sales', 'zAll'); ViewZeroOut('Sales', 'zAll');\n\
         IF(CellGetN('Sales', 'k4', 'qty') <> 0 % CellGetS('Sales', 'k1', 'memo') @<> ''); ProcessError; ENDIF;",
    );
    let seed = cells(&[
        ("k1|qty", "1"),
        ("k2|qty", "2"),
        ("k3|qty", "3"),
        ("k4|qty", "4"),
        ("k2|calc", "5"),
        ("k1|memo", "\"a\""),
        ("Total|memo", "\"t\""),
    ]);
    for (o, cells, _) in &runs {
        assert_eq!(o.status, Status::CompletedSuccessfully, "{:?}", o.log);
        assert_eq!(cells, &seed);
    }
}

/// A locked element in the middle of a view, of part of the cube or of
/// all of it: the whole zero-out is refused (a refused write ends the
/// run) and nothing of the view is emptied, k1 and k3 included; the cube
/// is not cleared at once past the lock.
#[test]
fn a_locked_cell_refuses_the_whole_zero_out() {
    let setup = |db: &Database, _: &Path| {
        let target = LockTarget::Element { dimension: "Shop".into(), element: "k2".into() };
        db.execute(vec![Op::SetLock { target, owner: Some("someone".into()) }]).unwrap();
    };
    let part = "SubsetCreate('Shop', 'Three'); SubsetElementInsert('Shop', 'Three', 'k1', 1);\n\
                SubsetElementInsert('Shop', 'Three', 'k2', 2); SubsetElementInsert('Shop', 'Three', 'k3', 3);\n\
                ViewCreate('Sales', 'zV'); ViewSubsetAssign('Sales', 'zV', 'Shop', 'Three'); ViewZeroOut('Sales', 'zV');";
    let all = "ViewCreate('Sales', 'zAll'); ViewZeroOut('Sales', 'zAll');";
    let seed = cells(&[
        ("k1|qty", "1"),
        ("k2|qty", "2"),
        ("k3|qty", "3"),
        ("k4|qty", "4"),
        ("k2|calc", "5"),
        ("k1|memo", "\"a\""),
        ("Total|memo", "\"t\""),
    ]);
    for code in [part, all] {
        for (o, cells, logged) in &both(setup, "admin", code) {
            assert_eq!(o.status, Status::Aborted, "{code}: {:?}", o.log);
            assert_eq!(cells, &seed, "{code}");
            assert_eq!(*logged, 0, "{code}");
        }
    }
}

/// A user with element and cell security against some cells: rights are
/// not checked inside a run, so the view is emptied whole either way, and
/// the cube is cleared at once where it may be.
#[test]
fn a_restricted_user_empties_the_whole_view() {
    let setup = |db: &Database, dir: &Path| {
        ok(db, dir, "AddGroup('Crew'); AddClient('clerk'); AssignClientToGroup('clerk', 'Crew');");
        ok(db, dir, "ElementSecurityPut('READ', 'Shop', 'k2', 'Crew'); x = CellSecurityCubeCreate('Sales', '1:0');");
        ok(db, dir, "CellSecurityPut('NONE', 'Sales', 'k3', 'Crew');");
    };
    let code = "IF(ElementSecurityGet('Shop', 'k2', 'Crew') @<> 'READ' % CellSecurityGet('Sales', 'k3', 'Crew') @<> 'NONE');\n\
                ProcessError; ENDIF;\nViewCreate('Sales', 'zAll'); ViewZeroOut('Sales', 'zAll');";
    let runs = both(setup, "clerk", code);
    for (o, cells, _) in &runs {
        assert_eq!(o.status, Status::CompletedSuccessfully, "{:?}", o.log);
        assert!(cells.is_empty(), "{cells:?}");
    }
    assert_eq!((runs[0].2, runs[1].2), (0, 7));
}

/// After a restart the write-ahead log gives the cube as the zero-out left
/// it, both ways.
#[test]
fn a_restart_gives_the_cube_as_it_was_left() {
    let mut left = Vec::new();
    for clear in BOTH {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path(), clear);
        ok(
            &db,
            dir.path(),
            "CellPutN(8, 'Sales', 'k4', 'calc'); ViewCreate('Sales', 'zAll'); ViewZeroOut('Sales', 'zAll');",
        );
        ok(&db, dir.path(), "CellPutN(6, 'Sales', 'k3', 'qty');");
        let before = stored(&db);
        db.shutdown().unwrap();
        drop(db);
        let db = Database::open(config(dir.path(), clear)).unwrap();
        assert_eq!(stored(&db), before);
        left.push(before);
    }
    assert_eq!(left[0], cells(&[("k3|qty", "6")]));
    assert_eq!(left[0], left[1]);
}

/// A view of more than one block of cells (65,536) of a cube the same
/// process wrote first: the zero-out finishes and leaves only what is
/// outside the view, both for a view of part of the cube and of all of it.
#[test]
fn a_large_view_of_cells_the_run_wrote_is_emptied() {
    const SIDE: usize = 300;
    let setup = |db: &Database| {
        let mut ops = vec![Op::CreateDimension { name: "Row".into() }, Op::CreateDimension { name: "Col".into() }];
        for i in 1..=SIDE {
            ops.push(element("Row", "", &format!("r{i}"), ElementType::Numeric));
            ops.push(element("Col", "", &format!("c{i}"), ElementType::Numeric));
        }
        ops.push(Op::CreateCube { name: "Big".into(), dimensions: vec!["Row".into(), "Col".into()] });
        db.execute(ops).unwrap();
    };
    let write = format!(
        "i = 1; WHILE(i <= {SIDE}); j = 1; WHILE(j <= {SIDE});\n\
         CellPutN(i * 1000 + j, 'Big', 'r' | NumberToString(i), 'c' | NumberToString(j)); j = j + 1; END; i = i + 1; END;\n"
    );
    let part = format!(
        "{write}SubsetCreate('Row', 'Most'); i = 1; WHILE(i < {SIDE}); SubsetElementInsert('Row', 'Most', 'r' | NumberToString(i), i); i = i + 1; END;\n\
         ViewCreate('Big', 'zV'); ViewSubsetAssign('Big', 'zV', 'Row', 'Most'); ViewZeroOut('Big', 'zV');"
    );
    let all = format!("{write}ViewCreate('Big', 'zAll'); ViewZeroOut('Big', 'zAll');");
    for (code, left) in [(part, SIDE), (all, 0)] {
        let mut results = Vec::new();
        for clear in BOTH {
            let dir = tempfile::tempdir().unwrap();
            let db = open(dir.path(), clear);
            setup(&db);
            let (tx, rx) = std::sync::mpsc::channel();
            let (db2, path, code2) = (db.clone(), dir.path().to_path_buf(), code.clone());
            std::thread::spawn(move || {
                let o = run_as(&db2, &path, "admin", &code2);
                let _ = tx.send(o);
            });
            let o = rx.recv_timeout(std::time::Duration::from_secs(600)).expect("the zero-out never finished");
            assert_eq!(o.status, Status::CompletedSuccessfully, "{:?}", o.log);
            let big: BTreeMap<String, String> =
                stored(&db).into_iter().filter(|(k, _)| k.starts_with("Big ")).collect();
            assert_eq!(big.len(), left);
            assert!(big.iter().all(|(k, _)| k.starts_with(&format!("Big r{SIDE}|"))), "{big:?}");
            results.push(big);
        }
        assert_eq!(results[0], results[1]);
    }
}
