//! What a writer was told is written, is: beside changes of the model that
//! make its cube anew, checkpoints, transactions, a sandbox being published,
//! and in a copy of the data folder taken while the writers write (what a
//! crash leaves). Each writer sets its own cell to a rising count, or adds
//! one to a cell: the last count it was told of is what the cell holds, and
//! a cell added to holds as many as were acknowledged.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use saltydb_core::{CellWrite, Op};

use crate::*;

const CELLS: [[&str; 2]; 4] = [["a", "v"], ["b", "v"], ["c", "v"], ["a", "w"]];

fn set(db: &Database, at: &[&str], v: f64) -> Op {
    Op::WriteCells {
        cube: "C".into(),
        cells: vec![CellWrite { coords: ids(db, "C", at), value: CellValue::Number(v) }],
    }
}

/// Runs `write(writer, count)` from a thread per cell of `CELLS`, with
/// rising counts, until `beside` returns; the last count each was told was
/// written.
fn writers(
    db: &Database,
    write: impl Fn(usize, u64) -> saltydb_core::Result<()> + Sync,
    beside: impl FnOnce(&AtomicBool),
) -> Vec<u64> {
    let _ = db;
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        let running: Vec<_> = (0..CELLS.len())
            .map(|w| {
                let (write, stop) = (&write, &stop);
                s.spawn(move || {
                    let (mut n, mut last) = (0u64, 0u64);
                    while !stop.load(Ordering::Relaxed) {
                        n += 1;
                        if write(w, n).is_ok() {
                            last = n;
                        }
                    }
                    last
                })
            })
            .collect();
        beside(&stop);
        stop.store(true, Ordering::Relaxed);
        running.into_iter().map(|r| r.join().unwrap()).collect()
    })
}

/// Changes of the model that make cube `C` anew or change what it reads,
/// for `ms`: elements come and go in both its dimensions, a weight changes,
/// rules are set and taken away, and checkpoints are written between them.
fn churn(db: &Database, ms: u64) {
    let began = std::time::Instant::now();
    let mut i = 0u32;
    while began.elapsed() < Duration::from_millis(ms) {
        i += 1;
        let x = format!("x{i}");
        db.execute(vec![add("A", "", &x, ElementType::Numeric), edge("A", "", "Tot", &x, 1.0)]).unwrap();
        db.execute(vec![add("M", "", &x, ElementType::Numeric)]).unwrap();
        if i.is_multiple_of(3) {
            db.execute(vec![Op::SetRules { cube: "C".into(), rules: Some(format!("['{x}'] = N: ['v'] * 2;")) }])
                .unwrap();
        }
        if i.is_multiple_of(4) {
            db.checkpoint().unwrap();
        }
        db.execute(vec![Op::UpdateEdge {
            dimension: "A".into(),
            hierarchy: "A".into(),
            parent: "Tot".into(),
            child: "b".into(),
            weight: f64::from(i % 5 + 1),
        }])
        .unwrap();
        if i.is_multiple_of(3) {
            db.execute(vec![Op::SetRules { cube: "C".into(), rules: None }]).unwrap();
        }
        db.execute(vec![delete("A", "", &x), delete("M", "", &x)]).unwrap();
    }
    assert!(i >= 5, "{i} rounds of changes");
}

#[track_caller]
fn holds(db: &Database, last: &[u64]) {
    for (at, n) in CELLS.iter().zip(last) {
        assert!(*n > 0, "no write of {at:?} was acknowledged");
        assert_eq!(num(db, "C", &at[..]), *n as f64, "{at:?}");
    }
}

/// Reopened from its logs, and again from a checkpoint.
fn holds_through_restarts(db: Db, check: impl Fn(&Db)) {
    check(&db);
    let db = db.reopen();
    check(&db);
    db.checkpoint().unwrap();
    check(&db.reopen());
}

/// Cells written beside changes that make their cube anew, and beside
/// checkpoints.
#[test]
fn writes_beside_model_changes_and_checkpoints() {
    let db = small();
    let last =
        writers(&db, |w, n| db.execute(vec![set(&db, &CELLS[w][..], n as f64)]).map(|_| ()), |_| churn(&db, 1500));
    holds_through_restarts(db, |db| holds(db, &last));
}

/// The same for increments: a cell holds as many as were acknowledged, not
/// one fewer (lost) and not one more (applied again from a log a
/// checkpoint already covers).
#[test]
fn increments_beside_model_changes_and_checkpoints() {
    let db = small();
    let add_one = |w: usize| Op::IncrementCells {
        cube: "C".into(),
        cells: vec![CellWrite { coords: ids(&db, "C", &CELLS[w % 2][..]), value: CellValue::Number(1.0) }],
    };
    let last = writers(&db, |w, _| db.execute(vec![add_one(w)]).map(|_| ()), |_| churn(&db, 1500));
    // (Two writers a cell: every attempt was acknowledged.)
    let sums = [(last[0] + last[2]) as f64, (last[1] + last[3]) as f64];
    holds_through_restarts(db, |db| {
        assert_eq!(num(db, "C", &["a", "v"]), sums[0]);
        assert_eq!(num(db, "C", &["b", "v"]), sums[1]);
    });
}

/// Cells written in transactions, each followed by a transaction that
/// writes another value and is dropped: the committed value stays.
#[test]
fn transactions_beside_model_changes_keep_what_they_committed() {
    let db = small();
    let last = writers(
        &db,
        |w, n| {
            let mut tx = db.begin();
            tx.execute(vec![set(&db, &CELLS[w][..], n as f64)])?;
            tx.commit()?;
            let mut dropped = db.begin();
            dropped.execute(vec![set(&db, &CELLS[w][..], -1.0)])?;
            drop(dropped);
            Ok(())
        },
        |_| churn(&db, 1500),
    );
    holds_through_restarts(db, |db| holds(db, &last));
}

/// A transaction of several cells is there whole or not at all, whatever
/// is read beside it, and after a restart.
#[test]
fn a_transaction_of_several_cells_is_seen_whole() {
    let db = small();
    let torn = AtomicU64::new(0);
    let last = writers(
        &db,
        |w, n| {
            if w > 0 {
                // Readers, as a query reads (every cell at one moment):
                // the three cells of one transaction are the same.
                let model = db.model();
                let q = mdx::parse_query(
                    "SELECT {[A].[A].[a], [A].[A].[b], [A].[A].[c]} ON 0 FROM [C] WHERE ([M].[M].[v])",
                )
                .unwrap();
                let r = mdx::execute(&model, &q, MdxOptions::default(), &AllowAll).unwrap();
                let read: Vec<CellValue> = r.cells.iter().map(|c| c.value.clone()).collect();
                if read.len() != 3 || read[0] != read[1] || read[1] != read[2] {
                    torn.fetch_add(1, Ordering::Relaxed);
                }
                return Ok(());
            }
            let v = n as f64;
            db.execute(vec![set(&db, &["a", "v"], v), set(&db, &["b", "v"], v), set(&db, &["c", "v"], v)]).map(|_| ())
        },
        |_| churn(&db, 1200),
    );
    assert_eq!(torn.load(Ordering::Relaxed), 0, "transactions were read in part");
    holds_through_restarts(db, |db| {
        for at in [["a", "v"], ["b", "v"], ["c", "v"]] {
            assert_eq!(num(db, "C", &at[..]), last[0] as f64);
        }
    });
}

/// Cells written into a sandbox while it is published again and again:
/// what a writer was last told is in the base data after the last publish,
/// which found nothing written since it read the sandbox.
#[test]
fn a_sandbox_published_under_writers_loses_nothing() {
    let db = small();
    db.execute(vec![Op::CreateSandbox { owner: "ann".into(), name: "S".into() }]).unwrap();
    let inside = |at: &[&str], v: f64| Op::SandboxWrite {
        owner: "ann".into(),
        name: "S".into(),
        cube: "C".into(),
        cells: vec![CellWrite { coords: ids(&db, "C", at), value: CellValue::Number(v) }],
    };
    // What the sandbox holds, written to the base data and forgotten, if
    // nothing was written into it since it was read.
    let publish = || {
        let s = saltydb_core::sandbox::Sandbox::clone(db.model().sandbox("ann", "S").unwrap());
        let mut ops: Vec<Op> = s.changes().into_iter().map(|(cube, cells)| Op::WriteCells { cube, cells }).collect();
        ops.push(Op::DiscardSandbox { owner: "ann".into(), name: "S".into(), at_revision: Some(s.revision()) });
        db.execute(ops)
    };
    let published = AtomicU64::new(0);
    let last = writers(
        &db,
        |w, n| db.execute(vec![inside(&CELLS[w][..], n as f64)]).map(|_| ()),
        |_| {
            let began = std::time::Instant::now();
            while began.elapsed() < Duration::from_millis(1200) {
                if publish().is_ok() {
                    published.fetch_add(1, Ordering::Relaxed);
                }
            }
        },
    );
    assert!(published.load(Ordering::Relaxed) > 0, "nothing was published under the writers");
    publish().unwrap();
    assert!(db.model().sandbox("ann", "S").unwrap().changes().is_empty());
    holds_through_restarts(db, |db| holds(db, &last));
}

/// Run in a process of its own by the test below, which kills it: writes
/// for ever beside changes of the model and checkpoints, and says each
/// count it was told was written, on a line of its own.
#[test]
#[ignore = "run by a_server_killed_under_writers_keeps_what_it_acknowledged"]
fn killed_under_writers() {
    let Ok(dir) = std::env::var("SALTYDB_KILLED_DIR") else { return };
    let mut c = config(Path::new(&dir));
    if std::env::var("SALTYDB_KILLED_SYNC").is_ok() {
        c.storage.sync_mode = SyncMode::Always;
    }
    let db = Database::open(c).unwrap();
    dim(&db, "A", "Tot:C a b c", "Tot>a Tot>b Tot>c*-1");
    dim(&db, "M", "v w s:S vw:C", "vw>v vw>w");
    cube(&db, "C", &["A", "M"]);
    println!("ready");
    writers(
        &db,
        |w, n| {
            db.execute(vec![set(&db, &CELLS[w][..], n as f64)])?;
            println!("{w} {n}");
            Ok(())
        },
        |_| churn(&db, 3_600_000),
    );
}

/// A server killed while writers write, with checkpoints and changes of
/// the model going on, opens again with every cell at the last count its
/// writer was told, or the one after it (written, the writer not yet told).
/// With every commit synced, and with none.
#[test]
fn a_server_killed_under_writers_keeps_what_it_acknowledged() {
    use std::io::BufRead;
    use std::sync::Mutex;
    for round in 0..4u64 {
        let dir = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "write_integrity::killed_under_writers",
                "--ignored",
                "--nocapture",
                "--test-threads",
                "1",
            ])
            .env("SALTYDB_KILLED_DIR", dir.path())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        if round % 2 == 0 {
            child.env("SALTYDB_KILLED_SYNC", "1");
        }
        let mut child = child.spawn().unwrap();
        let told: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(vec![0; CELLS.len()]));
        let lines = std::io::BufReader::new(child.stdout.take().unwrap());
        let heard = told.clone();
        let listener = std::thread::spawn(move || {
            for line in lines.lines().map_while(Result::ok) {
                // (Whole lines of two numbers: the rest is the test runner's.)
                let mut parts = line.split(' ').map(str::parse::<u64>);
                if let (Some(Ok(w)), Some(Ok(n)), None) = (parts.next(), parts.next(), parts.next()) {
                    if let Some(t) = heard.lock().unwrap().get_mut(w as usize) {
                        *t = n;
                    }
                }
            }
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while told.lock().unwrap().iter().any(|n| *n < 30) {
            assert!(std::time::Instant::now() < deadline, "round {round}: the writers did not get going");
            assert!(child.try_wait().unwrap().is_none(), "round {round}: the writing process ended by itself");
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(40 + 90 * round));
        child.kill().unwrap();
        child.wait().unwrap();
        listener.join().unwrap();
        let told = told.lock().unwrap().clone();
        let mut c = config(dir.path());
        c.storage.sync_mode = SyncMode::Always;
        let db = Database::open(c).unwrap_or_else(|e| panic!("round {round}: the folder does not open: {e}"));
        for (at, told) in CELLS.iter().zip(&told) {
            let has = num(&db, "C", &at[..]) as u64;
            assert!(
                has == *told || has == told + 1,
                "round {round}: {at:?} holds {has}; its writer was last told {told}"
            );
        }
        // It takes writes again, and keeps them through a checkpoint and
        // another start.
        put(&db, "C", &["a", "v"], -5.0);
        db.checkpoint().unwrap();
        db.shutdown().unwrap();
        drop(db);
        let mut c = config(dir.path());
        c.storage.sync_mode = SyncMode::Always;
        let db = Database::open(c).unwrap();
        assert_eq!(num(&db, "C", &["a", "v"]), -5.0);
        assert!(num(&db, "C", &["b", "v"]) as u64 >= told[1]);
    }
}
