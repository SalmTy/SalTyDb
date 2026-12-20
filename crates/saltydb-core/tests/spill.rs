//! Transactions whose cell writes are too many for one log record: the
//! cells go to a file of their own, which the record names. (In a file of
//! its own: the tests lower the number of cells from which that happens,
//! for the whole process.)

use saltydb_core::config::SyncMode;
use saltydb_core::{CellValue, CellWrite, Database, DatabaseConfig, ElementType, Op};

fn cfg(dir: &std::path::Path) -> DatabaseConfig {
    let mut c = DatabaseConfig::in_dir("Spill", dir);
    c.storage.sync_mode = SyncMode::Always;
    c
}

fn spill_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "spill"))
        .collect()
}

fn build(db: &Database) {
    let mut ops = vec![Op::CreateDimension { name: "Row".into() }, Op::CreateDimension { name: "Col".into() }];
    let add = |d: &str, n: String, t| Op::AddElement {
        dimension: d.into(),
        hierarchy: String::new(),
        name: n,
        element_type: t,
    };
    ops.push(add("Row", "All".into(), ElementType::Consolidated));
    for i in 0..200 {
        ops.push(add("Row", format!("r{i}"), ElementType::Numeric));
        ops.push(Op::AddEdge {
            dimension: "Row".into(),
            hierarchy: String::new(),
            parent: "All".into(),
            child: format!("r{i}"),
            weight: 1.0,
        });
    }
    for i in 0..60 {
        ops.push(add("Col", format!("c{i}"), ElementType::Numeric));
    }
    ops.push(add("Col", "note".into(), ElementType::String));
    ops.push(Op::CreateCube { name: "Grid".into(), dimensions: vec!["Row".into(), "Col".into()] });
    ops.push(Op::CreateCube { name: "Side".into(), dimensions: vec!["Row".into(), "Col".into()] });
    db.execute(ops).unwrap();
}

/// A transaction of 12,000 cells in two cubes, with a string and an
/// increment, logged through a file: there after the commit, after a
/// restart (applied from the file), and after a checkpoint, which removes
/// the file; files no record names are removed when the database opens,
/// and a file a record names that is damaged stops it from opening.
#[test]
fn large_transactions_log_their_cells_in_a_file() {
    saltydb_core::database::set_spill_cells(1000);
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(cfg(dir.path())).unwrap();
    build(&db);
    db.write_cell("Side", &["r5".into(), "c5".into()], 40.0).unwrap();
    let model = db.model();
    let id = |cube: &str, r: usize, c: &str| {
        model.resolve(model.cube(cube).unwrap(), &[format!("r{r}").as_str().into(), c.into()]).unwrap()
    };
    let mut txn = db.begin();
    for r in 0..200 {
        let cells = (0..50)
            .map(|c| CellWrite {
                coords: id("Grid", r, &format!("c{c}")),
                value: CellValue::Number((r * 100 + c) as f64 + 0.5),
            })
            .collect();
        txn.execute(vec![Op::WriteCells { cube: "Grid".into(), cells }]).unwrap();
    }
    for r in 0..200 {
        let cells = (50..60)
            .map(|c| CellWrite { coords: id("Side", r, &format!("c{c}")), value: CellValue::Number(1.0) })
            .collect();
        txn.execute(vec![Op::WriteCells {
            cube: "Grid".into(),
            cells: vec![CellWrite { coords: id("Grid", r, "note"), value: CellValue::String(format!("row {r}")) }],
        }])
        .unwrap();
        txn.execute(vec![Op::WriteCells { cube: "Side".into(), cells }]).unwrap();
    }
    // An increment: Side's writes become operations of the record itself.
    txn.execute(vec![Op::IncrementCells {
        cube: "Side".into(),
        cells: vec![CellWrite { coords: id("Side", 5, "c5"), value: CellValue::Number(2.0) }],
    }])
    .unwrap();
    assert!(spill_files(dir.path()).is_empty());
    txn.commit().unwrap();
    drop(model);
    assert_eq!(spill_files(dir.path()).len(), 1);
    let check = |db: &Database| {
        let read = |cube: &str, r: &str, c: &str| db.read_cell(cube, &[r.into(), c.into()]).unwrap();
        assert_eq!(read("Grid", "r0", "c0"), CellValue::Number(0.5));
        assert_eq!(read("Grid", "r199", "c49"), CellValue::Number(19949.5));
        assert_eq!(read("Grid", "r7", "note"), CellValue::String("row 7".into()));
        let want: f64 = (0..200).map(|r| (r * 100) as f64 + 0.5).sum();
        assert_eq!(read("Grid", "All", "c0"), CellValue::Number(want));
        assert_eq!(read("Side", "All", "c55"), CellValue::Number(200.0));
        assert_eq!(read("Side", "r5", "c5"), CellValue::Number(42.0));
        assert_eq!(db.model().cube("Grid").unwrap().stored_cells(), (10_000, 200));
    };
    check(&db);
    drop(db);
    // Applied from the file; a file nothing names goes.
    std::fs::write(dir.path().join("cells-00000000deadbeef.spill"), b"left behind").unwrap();
    let db = Database::open(cfg(dir.path())).unwrap();
    check(&db);
    assert_eq!(spill_files(dir.path()).len(), 1);
    // A checkpoint covers the record: the file goes, the cells stay.
    db.checkpoint().unwrap();
    assert!(spill_files(dir.path()).is_empty());
    check(&db);
    drop(db);
    let db = Database::open(cfg(dir.path())).unwrap();
    check(&db);
    // A second large transaction, then its file damaged: the database says
    // so instead of opening without the cells.
    let model = db.model();
    let cells: Vec<CellWrite> = (0..200)
        .flat_map(|r| (0..10).map(move |c| (r, c)))
        .map(|(r, c)| CellWrite {
            coords: model
                .resolve(
                    model.cube("Side").unwrap(),
                    &[format!("r{r}").as_str().into(), format!("c{c}").as_str().into()],
                )
                .unwrap(),
            value: CellValue::Number(3.0),
        })
        .collect();
    drop(model);
    let mut txn = db.begin();
    txn.execute(vec![Op::WriteCells { cube: "Side".into(), cells }]).unwrap();
    txn.commit().unwrap();
    assert_eq!(db.read_cell("Side", &["All".into(), "c3".into()]).unwrap(), CellValue::Number(600.0));
    drop(db);
    let files = spill_files(dir.path());
    assert_eq!(files.len(), 1);
    let bytes = std::fs::read(&files[0]).unwrap();
    std::fs::write(&files[0], &bytes[..bytes.len() / 2]).unwrap();
    let err = Database::open(cfg(dir.path())).expect_err("a damaged file of cells").to_string();
    assert!(err.contains("spill"), "{err}");
    // Whole again: it opens.
    std::fs::write(&files[0], &bytes).unwrap();
    let db = Database::open(cfg(dir.path())).unwrap();
    assert_eq!(db.read_cell("Side", &["All".into(), "c3".into()]).unwrap(), CellValue::Number(600.0));
}

/// With `Engine.LogOldValues`, a transaction logged through a file has the
/// old values of its cells in the file, beside them (security audit R2).
#[test]
fn spilled_cells_carry_their_old_values() {
    saltydb_core::database::set_spill_cells(1000);
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg(dir.path());
    c.engine.log_old_values = true;
    let db = Database::open(c).unwrap();
    build(&db);
    db.write_cell("Grid", &["r3".into(), "c3".into()], 7.0).unwrap();
    let model = db.model();
    let cube = model.cube("Grid").unwrap();
    let mut txn = db.begin();
    for r in 0..200 {
        let cells = (0..10)
            .map(|c| CellWrite {
                coords: model
                    .resolve(cube, &[format!("r{r}").as_str().into(), format!("c{c}").as_str().into()])
                    .unwrap(),
                value: CellValue::Number(1.0),
            })
            .collect();
        txn.execute(vec![Op::WriteCells { cube: "Grid".into(), cells }]).unwrap();
    }
    txn.commit().unwrap();
    assert_eq!(spill_files(dir.path()).len(), 1);
    let mut olds = std::collections::HashMap::new();
    db.logged_changes(|c| {
        if c.cube == "Grid" && c.value == CellValue::Number(1.0) {
            olds.insert(c.tuple.join("|"), c.old_value);
        }
        true
    })
    .unwrap();
    assert_eq!(olds.len(), 2000);
    assert_eq!(olds["r3|c3"], Some(CellValue::Number(7.0)));
    assert_eq!(olds["r4|c4"], Some(CellValue::Number(0.0)));
}

/// With `Engine.LogOldValues`, a transaction small enough for its record
/// has the old values of the cells it held in its overlays read as the
/// record is encoded (no list of them made first): numbers, a string
/// cell, and the cells of a cube it only incremented; as they read back
/// after a restart too.
#[test]
fn old_values_in_a_record_are_read_as_it_is_encoded() {
    saltydb_core::database::set_spill_cells(1000);
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg(dir.path());
    c.engine.log_old_values = true;
    let db = Database::open(c.clone()).unwrap();
    build(&db);
    db.write_cell("Grid", &["r3".into(), "c3".into()], 7.0).unwrap();
    db.write_cell("Side", &["r1".into(), "c1".into()], 2.5).unwrap();
    db.execute(vec![Op::WriteCells {
        cube: "Grid".into(),
        cells: vec![CellWrite {
            coords: db.model().resolve(db.model().cube("Grid").unwrap(), &["r0".into(), "note".into()]).unwrap(),
            value: CellValue::String("before".into()),
        }],
    }])
    .unwrap();
    let model = db.model();
    let at = |cube: &str, r: &str, c: &str| model.resolve(model.cube(cube).unwrap(), &[r.into(), c.into()]).unwrap();
    let mut txn = db.begin();
    for r in 0..10 {
        let cells = (0..10)
            .map(|c| CellWrite {
                coords: at("Grid", &format!("r{r}"), &format!("c{c}")),
                value: CellValue::Number(1.0),
            })
            .collect();
        txn.execute(vec![Op::WriteCells { cube: "Grid".into(), cells }]).unwrap();
    }
    txn.execute(vec![Op::WriteCells {
        cube: "Grid".into(),
        cells: vec![CellWrite { coords: at("Grid", "r0", "note"), value: CellValue::String("after".into()) }],
    }])
    .unwrap();
    txn.execute(vec![Op::IncrementCells {
        cube: "Side".into(),
        cells: vec![CellWrite { coords: at("Side", "r1", "c1"), value: CellValue::Number(1.0) }],
    }])
    .unwrap();
    let lsn = txn.commit().unwrap();
    assert!(spill_files(dir.path()).is_empty());
    let olds = |db: &Database| {
        let mut olds = std::collections::HashMap::new();
        db.logged_changes(|c| {
            // (The transaction's record alone, in the catalog's log.)
            if c.shard.is_none() && c.lsn == lsn {
                olds.insert(format!("{}|{}", c.cube, c.tuple.join("|")), c.old_value);
            }
            true
        })
        .unwrap();
        olds
    };
    let check = |db: &Database| {
        let olds = olds(db);
        assert_eq!(olds.len(), 102, "{olds:?}");
        assert_eq!(olds["Grid|r3|c3"], Some(CellValue::Number(7.0)));
        assert_eq!(olds["Grid|r4|c4"], Some(CellValue::Number(0.0)));
        assert_eq!(olds["Grid|r0|note"], Some(CellValue::String("before".into())));
        assert_eq!(olds["Side|r1|c1"], Some(CellValue::Number(2.5)));
    };
    check(&db);
    drop((model, db));
    check(&Database::open(c).unwrap());
}

/// The folder and the rows the helper below writes in a process of its own.
const FRESH_DIR: &str = "SALTYDB_TEST_SPILL_DIR";
const FRESH_ROWS: &str = "SALTYDB_TEST_SPILL_ROWS";

/// Writes the rows given (`FRESH_ROWS`, as `first..end`) of `Grid` in one
/// transaction large enough to be logged through a file, in the folder
/// given, and stops: run in a process of its own by
/// `files_of_cells_written_after_a_restart_leave_those_before_them`, where
/// transactions are numbered from the start again.
#[test]
#[ignore = "run in a process of its own by files_of_cells_written_after_a_restart_leave_those_before_them"]
fn spill_rows_in_a_process_of_its_own() {
    let (Ok(dir), Ok(rows)) = (std::env::var(FRESH_DIR), std::env::var(FRESH_ROWS)) else { return };
    let (first, end) = rows.split_once("..").unwrap();
    let (first, end): (usize, usize) = (first.parse().unwrap(), end.parse().unwrap());
    saltydb_core::database::set_spill_cells(1000);
    let db = Database::open(cfg(std::path::Path::new(&dir))).unwrap();
    let model = db.model();
    let cube = model.cube("Grid").unwrap();
    let cells: Vec<CellWrite> = (first..end)
        .flat_map(|r| (0..10).map(move |c| (r, c)))
        .map(|(r, c)| CellWrite {
            coords: model.resolve(cube, &[format!("r{r}").as_str().into(), format!("c{c}").as_str().into()]).unwrap(),
            value: CellValue::Number(first as f64 + 1.0),
        })
        .collect();
    let mut txn = db.begin();
    txn.execute(vec![Op::WriteCells { cube: "Grid".into(), cells }]).unwrap();
    txn.commit().unwrap();
    db.shutdown().unwrap();
}

/// Two large transactions, each in a process of its own and the first
/// in the folder's logs (no checkpoint between them): each is logged
/// through a file of its own, and both are there after the restart. The
/// file was named after the transaction's number, which every process
/// counts from 1: the second wrote over the first's file, which the first
/// record still named, and the restart read the second's cells for both.
#[test]
fn files_of_cells_written_after_a_restart_leave_those_before_them() {
    let dir = tempfile::tempdir().unwrap();
    {
        let db = Database::open(cfg(dir.path())).unwrap();
        build(&db);
        db.shutdown().unwrap();
    }
    for rows in ["0..100", "100..200"] {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "spill_rows_in_a_process_of_its_own", "--ignored", "--test-threads=1", "--quiet"])
            .env(FRESH_DIR, dir.path())
            .env(FRESH_ROWS, rows)
            .status()
            .unwrap();
        assert!(status.success(), "the process writing rows {rows}");
    }
    assert_eq!(spill_files(dir.path()).len(), 2, "a file for each: {:?}", spill_files(dir.path()));
    for _ in 0..2 {
        let db = Database::open(cfg(dir.path())).unwrap();
        let read = |r: &str, c: &str| db.read_cell("Grid", &[r.into(), c.into()]).unwrap();
        assert_eq!(read("r0", "c0"), CellValue::Number(1.0));
        assert_eq!(read("r99", "c9"), CellValue::Number(1.0));
        assert_eq!(read("r100", "c0"), CellValue::Number(101.0));
        assert_eq!(read("All", "c3"), CellValue::Number(100.0 + 100.0 * 101.0));
        assert_eq!(db.model().cube("Grid").unwrap().stored_cells().0, 2000);
        db.shutdown().unwrap();
    }
}

/// A file of spilled cells in every state a stop or damage leaves it in,
/// its record whole in the log: whole, it is applied (and again at the
/// next open); missing, empty, cut short anywhere (at each byte of its
/// first frame's head and around each frame's end, a whole frame short
/// among them, and at seeded places), a byte changed anywhere (each byte
/// of a frame's head, seeded places), or longer (a frame again, bytes
/// after the last), the open is refused, naming the file, and leaves the
/// folder as it was. (Cut at the end of a frame, the file was read as
/// whole and the database opened without the cells of the frames after
/// it: the record gives how many cells the file holds.)
#[test]
fn a_file_of_cells_in_every_state_is_applied_whole_or_refused() {
    saltydb_core::database::set_spill_cells(1000);
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(cfg(dir.path())).unwrap();
    build(&db);
    let model = db.model();
    let id = |cube: &str, r: usize, c: &str| {
        model.resolve(model.cube(cube).unwrap(), &[format!("r{r}").as_str().into(), c.into()]).unwrap()
    };
    let mut txn = db.begin();
    for (cube, cols) in [("Grid", 0..5), ("Side", 5..10)] {
        let cells = (0..200)
            .flat_map(|r| cols.clone().map(move |c| (r, c)))
            .map(|(r, c)| CellWrite { coords: id(cube, r, &format!("c{c}")), value: CellValue::Number(c as f64 + 0.5) })
            .collect();
        txn.execute(vec![Op::WriteCells { cube: cube.into(), cells }]).unwrap();
    }
    txn.execute(vec![Op::WriteCells {
        cube: "Side".into(),
        cells: vec![CellWrite { coords: id("Side", 3, "note"), value: CellValue::String("kept".into()) }],
    }])
    .unwrap();
    txn.commit().unwrap();
    drop(model);
    db.shutdown().unwrap();
    drop(db);
    let file = spill_files(dir.path()).pop().unwrap();
    let whole = std::fs::read(&file).unwrap();
    // Where each frame ends.
    let mut ends = Vec::new();
    let mut at = 0;
    while at < whole.len() {
        at += 8 + u32::from_le_bytes(whole[at..at + 4].try_into().unwrap()) as usize;
        ends.push(at);
    }
    assert_eq!(at, whole.len());
    assert!(ends.len() >= 2, "a frame for each cube: {ends:?}");
    let check = |db: &Database| {
        let read = |cube: &str, r: &str, c: &str| db.read_cell(cube, &[r.into(), c.into()]).unwrap();
        assert_eq!(read("Grid", "All", "c4"), CellValue::Number(200.0 * 4.5));
        assert_eq!(read("Side", "All", "c9"), CellValue::Number(200.0 * 9.5));
        assert_eq!(read("Side", "r3", "note"), CellValue::String("kept".into()));
        assert_eq!(db.model().cube("Grid").unwrap().stored_cells().0, 1000);
        assert_eq!(db.model().cube("Side").unwrap().stored_cells(), (1000, 1));
    };
    for _ in 0..2 {
        let db = Database::open(cfg(dir.path())).unwrap();
        check(&db);
        db.shutdown().unwrap();
    }
    let folder = |dir: &std::path::Path| {
        let mut all: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().is_file() && e.file_name() != "database.lock")
            .map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap()))
            .collect();
        all.sort();
        all
    };
    let mut states: Vec<(String, Option<Vec<u8>>)> = vec![("missing".into(), None)];
    let mut cuts: std::collections::BTreeSet<usize> = (0..=8).collect();
    for &end in &ends {
        cuts.extend(end.saturating_sub(9)..(end + 9).min(whole.len()));
    }
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for _ in 0..24 {
        cuts.insert(next(whole.len()));
    }
    cuts.remove(&whole.len());
    states.extend(cuts.iter().map(|&n| (format!("cut to {n} bytes"), Some(whole[..n].to_vec()))));
    let mut flips: std::collections::BTreeSet<usize> = (0..8).collect();
    for &end in &ends[..ends.len() - 1] {
        flips.extend(end..end + 8);
    }
    for _ in 0..24 {
        flips.insert(next(whole.len()));
    }
    for &i in &flips {
        let mut bad = whole.clone();
        bad[i] ^= 0x10;
        states.push((format!("byte {i} changed"), Some(bad)));
    }
    let mut again = whole.clone();
    again.extend_from_slice(&whole[ends[0]..ends[1]]);
    states.push(("a frame again".into(), Some(again)));
    states.push(("bytes after the last frame".into(), Some([&whole[..], b"left"].concat())));
    for (state, bytes) in states {
        match &bytes {
            Some(b) => std::fs::write(&file, b).unwrap(),
            None => std::fs::remove_file(&file).unwrap(),
        }
        let before = folder(dir.path());
        let Err(e) = Database::open(cfg(dir.path())) else { panic!("a file of cells {state} opened") };
        let e = e.to_string();
        assert!(e.contains(file.file_name().unwrap().to_str().unwrap()), "{state}: {e}");
        assert!(folder(dir.path()) == before, "{state}: the folder is left as it was");
    }
    std::fs::write(&file, &whole).unwrap();
    let db = Database::open(cfg(dir.path())).unwrap();
    check(&db);
}

/// A checkpoint that covers a large transaction's record removes its file
/// of cells once the checkpoint is named; a crash between the two leaves
/// the file: the open removes it (no record after the checkpoint names
/// it) and reads the cells from the checkpoint, at two opens in a row.
#[test]
fn a_file_of_cells_a_checkpoint_covers_and_a_crash_left_is_removed_at_the_open() {
    saltydb_core::database::set_spill_cells(1000);
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(cfg(dir.path())).unwrap();
    build(&db);
    let model = db.model();
    let cube = model.cube("Grid").unwrap();
    let cells: Vec<CellWrite> = (0..200)
        .flat_map(|r| (0..10).map(move |c| (r, c)))
        .map(|(r, c)| CellWrite {
            coords: model.resolve(cube, &[format!("r{r}").as_str().into(), format!("c{c}").as_str().into()]).unwrap(),
            value: CellValue::Number(2.0),
        })
        .collect();
    let mut txn = db.begin();
    txn.execute(vec![Op::WriteCells { cube: "Grid".into(), cells }]).unwrap();
    txn.commit().unwrap();
    drop(model);
    let file = spill_files(dir.path()).pop().unwrap();
    let bytes = std::fs::read(&file).unwrap();
    db.checkpoint().unwrap();
    assert!(spill_files(dir.path()).is_empty());
    db.shutdown().unwrap();
    drop(db);
    std::fs::write(&file, &bytes).unwrap();
    for _ in 0..2 {
        let db = Database::open(cfg(dir.path())).unwrap();
        assert!(spill_files(dir.path()).is_empty(), "the file the checkpoint covers is left");
        assert_eq!(db.read_cell("Grid", &["All".into(), "c3".into()]).unwrap(), CellValue::Number(400.0));
        assert_eq!(db.model().cube("Grid").unwrap().stored_cells().0, 2000);
        db.shutdown().unwrap();
    }
}
