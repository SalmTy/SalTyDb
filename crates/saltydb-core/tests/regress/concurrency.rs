//! Writers at once: the log holds a cube's writes in the order memory
//! took them, though each record is written to the file after its cube is
//! let go; a model change that writes cells is seen whole by queries,
//! while writers of other cubes go on beside it; a restart has what memory
//! had.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use saltydb_core::{CellWrite, Op};

use crate::*;

/// Sets the flag when dropped.
struct StopOnDrop<'a>(&'a AtomicBool);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn two_cubes() -> Db {
    let db = open();
    dim(&db, "A", "a b c d", "");
    dim(&db, "M", "v w", "");
    cube(&db, "C", &["A", "M"]);
    cube(&db, "D", &["A", "M"]);
    db
}

const AT: [[&str; 2]; 4] = [["a", "v"], ["b", "v"], ["c", "v"], ["a", "w"]];

/// Sixteen writers set the same four cells of one cube over and over: what
/// a restart reads is, cell by cell, what memory held when they stopped
/// (the record of the write applied last is the last in the log).
#[test]
fn writes_of_one_cube_replay_in_the_order_they_were_applied() {
    let db = two_cubes();
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        for w in 0..16u64 {
            let (db, stop) = (&db, &stop);
            s.spawn(move || {
                let mut n = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    n += 1;
                    let at = AT[(n % 4) as usize];
                    let cells = vec![CellWrite {
                        coords: ids(db, "C", &at[..]),
                        value: CellValue::Number((w * 1_000_000 + n) as f64),
                    }];
                    db.execute(vec![Op::WriteCells { cube: "C".into(), cells }]).unwrap();
                }
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(400));
        stop.store(true, Ordering::Relaxed);
    });
    let held: Vec<f64> = AT.iter().map(|at| num(&db, "C", &at[..])).collect();
    assert!(held.iter().all(|v| *v > 0.0), "{held:?}");
    let db = db.reopen();
    let replayed: Vec<f64> = AT.iter().map(|at| num(&db, "C", &at[..])).collect();
    assert_eq!(replayed, held);
}

/// Model changes that add an element and write two cells of cube C as one
/// transaction, with writers of cube D and queries of C beside them: every
/// query sees both cells of one change, the writers of D are not held off
/// for good, and a restart has what memory had.
#[test]
fn a_model_change_with_cells_is_seen_whole_beside_other_writers() {
    let db = two_cubes();
    let stop = AtomicBool::new(false);
    let changes = AtomicU64::new(0);
    let d_writes = AtomicU64::new(0);
    std::thread::scope(|s| {
        // The model changes.
        s.spawn(|| {
            let (a, b) = (ids(&db, "C", &["a", "v"]), ids(&db, "C", &["b", "v"]));
            let mut i = 0u64;
            while !stop.load(Ordering::Relaxed) {
                i += 1;
                let mut ops = vec![add("A", "A", &format!("x{i}"), ElementType::Numeric)];
                if i > 1 {
                    ops.push(delete("A", "A", &format!("x{}", i - 1)));
                }
                let v = CellValue::Number(i as f64);
                ops.push(Op::WriteCells {
                    cube: "C".into(),
                    cells: vec![
                        CellWrite { coords: a.clone(), value: v.clone() },
                        CellWrite { coords: b.clone(), value: v },
                    ],
                });
                db.execute(ops).unwrap();
                changes.store(i, Ordering::Relaxed);
            }
        });
        // The writers of D.
        for w in 0..4u64 {
            let (db, stop, d_writes) = (&db, &stop, &d_writes);
            s.spawn(move || {
                let at = AT[w as usize];
                let mut n = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    n += 1;
                    let cells = vec![CellWrite { coords: ids(db, "D", &at[..]), value: CellValue::Number(n as f64) }];
                    db.execute(vec![Op::WriteCells { cube: "D".into(), cells }]).unwrap();
                    d_writes.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        // The queries. (The others stop however this ends: a panic here
        // left them running and the scope waiting for them.)
        let _stop = StopOnDrop(&stop);
        let mut seen = 0;
        let t = std::time::Instant::now();
        while t.elapsed() < std::time::Duration::from_millis(600) {
            let got = values(&db, "SELECT {[A].[A].[a], [A].[A].[b]} ON 0 FROM [C] WHERE ([M].[M].[v])");
            let parts: Vec<&str> = got.split(' ').collect();
            assert_eq!(parts[0], parts[1], "a query saw part of a model change: {got}");
            seen += 1;
        }
        stop.store(true, Ordering::Relaxed);
        assert!(seen > 0);
    });
    assert!(changes.load(Ordering::Relaxed) > 2 && d_writes.load(Ordering::Relaxed) > 10);
    let held: Vec<(f64, f64)> = AT.iter().map(|at| (num(&db, "C", &at[..]), num(&db, "D", &at[..]))).collect();
    let db = db.reopen();
    let replayed: Vec<(f64, f64)> = AT.iter().map(|at| (num(&db, "C", &at[..]), num(&db, "D", &at[..]))).collect();
    assert_eq!(replayed, held);
}

/// The latest changes, and every change, are read from the logs while a
/// writer fills segment after segment and checkpoints take them away: a
/// segment that goes while it is read, or between being listed and being
/// read, ends the way back and is no error. (The reader of the latest
/// changes looked a segment up again by the LSN before its first: one a
/// checkpoint had taken meanwhile left it at a later segment, and whoever
/// asked got an error of a gap in the log.)
#[test]
fn changes_are_read_while_checkpoints_take_segments() {
    let db = open_with(|c| c.storage.log_segment_bytes = 4096);
    dim(&db, "A", "a b c", "");
    dim(&db, "M", "v w", "");
    cube(&db, "C", &["A", "M"]);
    let stop = AtomicBool::new(false);
    let failed: parking_lot::Mutex<Option<String>> = parking_lot::Mutex::new(None);
    let reads = AtomicU64::new(0);
    std::thread::scope(|s| {
        let _stop = StopOnDrop(&stop);
        s.spawn(|| {
            let mut n = 0u64;
            while !stop.load(Ordering::Relaxed) {
                n += 1;
                put(&db, "C", &[["a", "b", "c"][(n % 3) as usize], "v"], n as f64);
                if n.is_multiple_of(150) {
                    db.checkpoint().unwrap();
                }
            }
        });
        for by_time in [true, false] {
            let (db, stop, failed, reads) = (&db, &stop, &failed, &reads);
            s.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let mut seen = Vec::new();
                    let read = db.logged_changes_latest(5, by_time, |c| {
                        seen.push(c.lsn);
                        true
                    });
                    let all = db.logged_changes(|_| true);
                    if let Some(e) = read.err().or(all.err()) {
                        *failed.lock() = Some(e.to_string());
                        return;
                    }
                    // (Oldest first within a log.)
                    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
                    reads.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        let until = std::time::Instant::now() + std::time::Duration::from_millis(1500);
        while std::time::Instant::now() < until && failed.lock().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    });
    assert_eq!(*failed.lock(), None);
    assert!(reads.load(Ordering::Relaxed) > 20, "{} reads", reads.load(Ordering::Relaxed));
}
