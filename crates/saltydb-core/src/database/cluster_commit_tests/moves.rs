//! A cube moved to another shard while its old shard gets another leader, or
//! the mover dies: a write is on the cube wherever it is, and no cube stays
//! closed.

use super::super::moves::{MOVING, PAGE};
use super::orders::{alike, applied, cell, held, leader, node, Ahead};
use super::*;

/// Runs `then` once, at a step of the next move of this thread.
fn at_step(step: &'static str, then: impl FnOnce(&Database) + 'static) {
    let mut then = Some(then);
    MOVING.with(|h| {
        *h.borrow_mut() = Some(Box::new(move |db: &Database, at: &str| {
            if at == step {
                if let Some(then) = then.take() {
                    then(db)
                }
            }
        }))
    });
}

/// The move's hold on Sales gone at the leader of its shard, as where the
/// shard has another leader that this node does not reach: the lease ran out.
fn hold_lost(db: &Database) {
    let c = db.model().cube("Sales").unwrap().clone();
    let (tx, _) = c.owner_lease().expect("owned by the move");
    c.release_owner(tx);
}

fn sales(db: &Database) -> (u32, f64, f64) {
    (db.model().cube("Sales").unwrap().shard(), units(db, "North"), units(db, "South"))
}

fn write(db: &Database, region: &str, v: f64) {
    db.execute(vec![cell(db, "Sales", region, v)]).unwrap();
}

fn staging_gone(db: &Database) -> bool {
    staging_of(&db.model(), "Sales").is_empty()
}

/// A write of the cube that a new leader of its old shard took, once the
/// move's hold had run out there unknown to the mover, is not lost: the move
/// is refused, and moves nothing. (The switch was made, by a node that still
/// took the cube for its own, and the cells were those copied before the
/// write.)
#[test]
fn a_move_whose_hold_ran_out_at_a_new_leader_loses_no_write() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = leader(dir.path());
    write(&db, "North", 1.0);
    at_step("copied", |db| {
        hold_lost(db);
        write(db, "South", 2.0);
    });
    let e = db.move_cube("Sales", 1).unwrap_err();
    assert!(matches!(&e, Error::Cluster { sent: false, message } if message.contains("was not moved")), "{e}");
    assert_eq!((sales(&db), db.prepared_transactions()), ((0, 1.0, 2.0), 0));
    assert!(staging_gone(&db));
    db.move_cube("Sales", 1).unwrap();
    write(&db, "South", 3.0);
    assert_eq!((sales(&db), db.prepared_transactions()), ((1, 1.0, 3.0), 0));
}

/// A node that comes to lead the shard during the move is told that the move
/// holds the cube, by the node that moves it: the leader that granted the hold
/// may be gone. The move goes on.
#[test]
fn a_new_leader_of_the_shard_takes_up_a_moves_hold() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = leader(dir.path());
    write(&db, "North", 1.0);
    at_step("copied", |db| {
        let c = db.model().cube("Sales").unwrap().clone();
        let holder = c.owner();
        hold_lost(db);
        db.adopt_owners(0, &db.owners_of_shard(0));
        assert_eq!(c.owner(), holder);
    });
    db.move_cube("Sales", 1).unwrap();
    assert_eq!((sales(&db), db.owned_at_leader(0).len()), ((1, 1.0, 0.0), 0));
}

/// A write that a leader of the old shard took after it had let go of the
/// move's hold (it had lost touch with the mover) is not lost where the next
/// leader is told by the mover that it holds the cube, and takes the close
/// from it. (It was: the switch went over to the copy made before the write.)
#[test]
fn a_hold_taken_up_again_after_a_write_moves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = leader(dir.path());
    write(&db, "North", 1.0);
    at_step("copied", |db| {
        hold_lost(db);
        write(db, "South", 2.0);
        db.adopt_owners(0, &db.owners_of_shard(0));
        assert_ne!(db.model().cube("Sales").unwrap().owner(), 0, "the hold taken up");
    });
    let e = db.move_cube("Sales", 1).unwrap_err();
    assert!(matches!(&e, Error::Cluster { sent: false, message } if message.contains("was not moved")), "{e}");
    assert_eq!((sales(&db), db.prepared_transactions()), ((0, 1.0, 2.0), 0));
    assert!(staging_gone(&db));
    db.move_cube("Sales", 1).unwrap();
    assert_eq!(sales(&db), (1, 1.0, 2.0));
}

/// A move of many pages whose cube's shard gets another leader after the
/// first copies every cell: the new leader has its own order of the cells, and
/// the copy begins again there. (The next page was counted off in the new
/// leader's order: a cell came twice and another never, and was gone.)
#[test]
fn a_new_leader_amid_the_copy_gives_every_cell() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = leader(dir.path());
    let names: Vec<String> = (0..1200).map(|i| format!("R{i}")).collect();
    db.execute(names.iter().map(|n| add("Region", n)).collect()).unwrap();
    let cells = names.iter().map(|n| match cell(&db, "Sales", n, 1.0) {
        Op::WriteCells { mut cells, .. } => cells.pop().unwrap(),
        _ => unreachable!(),
    });
    db.execute(vec![Op::WriteCells { cube: "Sales".into(), cells: cells.collect() }]).unwrap();
    let c = db.model().cube("Sales").unwrap().clone();
    PAGE.with(|p| p.set(700));
    // (In the order they were hashed in until then, sorted from then on.)
    at_step("page", move |_| {
        c.forget_scan();
        c.freeze_now();
    });
    let moved = db.move_cube("Sales", 1);
    PAGE.with(|p| p.set(MOVE_PAGE));
    moved.unwrap();
    let lost: Vec<&String> = names.iter().filter(|n| units(&db, n) != 1.0).collect();
    assert!(lost.is_empty() && sales(&db).0 == 1, "{} cells are gone", lost.len());
}

/// A page is given again when it is asked for again (its answer lost), and a
/// page of a scan begun elsewhere is not given.
#[test]
fn pages_are_of_the_scan_they_are_asked_of() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = leader(dir.path());
    for (region, v) in [("North", 1.0), ("South", 2.0), ("East", 3.0)] {
        write(&db, region, v);
    }
    let c = db.model().cube("Sales").unwrap().clone();
    let page = |scan: u64, at: usize| c.cells_page_of(scan, at, 2).unwrap();
    let first = page(7, 0).unwrap();
    assert_eq!((first.len(), page(7, 0).unwrap() == first), (2, true));
    let second = page(7, 2).unwrap();
    assert_eq!((second.len(), page(7, 2).unwrap() == second), (1, true));
    assert!(page(7, 0).is_some() && !first.contains(&second[0]));
    assert!(page(8, 2).is_none(), "another scan");
    page(8, 0).unwrap();
    assert!(page(7, 2).is_none(), "the scan another took the place of");
    page(8, 2).unwrap();
    assert_eq!((page(8, 3).unwrap().len(), page(8, 3).unwrap().len()), (0, 0), "the end, as often as asked");
}

/// A move through the node that leads the cube's shard waits for the writes of
/// a transaction in two phases that are prepared there and not committed yet,
/// as one through another node does: the copy has them. (It was made without
/// them, and they were gone with the switch.)
#[test]
fn a_move_waits_for_prepared_writes_of_its_cube() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = leader(dir.path());
    write(&db, "North", 1.0);
    let Op::WriteCells { cells, .. } = cell(&db, "Sales", "South", 2.0) else { unreachable!() };
    let txid = db.prepare_without_decision("Sales", &cells).unwrap();
    let (shared, id) = (db.clone(), txid.clone());
    let commits = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        let decide = Op::DecideTx { txid: id.clone(), commit: true, shards: vec![0], uncommitted: false };
        shared.execute(vec![decide]).unwrap();
        let remote = shared.remote.read().clone().unwrap();
        remote.execute("S", Some(0), vec![Op::CommitTx { txid: id, shard: 0 }]).map(|_| ())
    });
    db.move_cube("Sales", 1).unwrap();
    // (Finished by the move's own node as well: sent twice, it does nothing.)
    commits.join().unwrap().unwrap();
    assert_eq!((sales(&db), db.prepared_transactions()), ((1, 1.0, 2.0), 0));
}

/// So many decisions made, commits and aborts, that the catalog has let go of
/// some of either of the last hour.
pub(super) fn decisions_let_go(db: &Database) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let decided = (0..2 * super::super::twophase::KEEP_DECISIONS + 2).map(|n| Op::DecideTx {
        txid: format!("B-{now:x}-{n}"),
        commit: n % 2 == 0,
        shards: vec![],
        uncommitted: n % 2 == 1,
    });
    // (No more at once than an entry of the log takes.)
    for some in decided.collect::<Vec<_>>().chunks(50_000) {
        db.execute(some.to_vec()).unwrap();
    }
    assert!(db.model().decisions_dropped > 0);
}

/// A move whose switch is refused opens its cube again at once, also where the
/// catalog has let go of decisions made since it began. (Its abort was refused
/// as one of a transaction that may have been committed, and so was the shard's
/// leader's: the cube took no write any more, for good.)
#[test]
fn a_refused_switch_opens_the_cube_among_many_decisions() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = leader(dir.path());
    write(&db, "North", 1.0);
    decisions_let_go(&db);
    at_step("closed", |db| {
        let staged = staging_of(&db.model(), "Sales").pop().unwrap();
        db.execute(vec![Op::DeleteCube { name: staged }]).unwrap();
    });
    db.move_cube("Sales", 1).unwrap_err();
    assert_eq!(db.prepared_transactions(), 0);
    write(&db, "South", 2.0);
    assert_eq!(sales(&db), (0, 1.0, 2.0));
}

/// Where a cube was written last is known from this node's start on, and is
/// not said to be earlier than it may be.
#[test]
fn where_a_cube_was_written_last_is_never_said_too_early() {
    let dir = tempfile::tempdir().unwrap();
    let (db, keeps) = leader(&dir.path().join("leader"));
    write(&db, "North", 1.0);
    let at = db.applied_lsn(Some(0));
    db.execute(vec![cell(&db, "Costs", "North", 1.0)]).unwrap();
    let of = |db: &Database, cube: &str| db.cube_written(0, cube, 0);
    write(&db, "South", 1.0);
    assert!(of(&db, "Sales") > at && db.cube_written(0, "Sales", u64::MAX - 1) == u64::MAX);
    // (Written by a commit in two phases as well: past the place it was
    // prepared at. A commit that takes long may be told to the shard twice.)
    let before = db.applied_lsn(Some(0));
    let mut t = db.begin();
    t.execute(vec![cell(&db, "Sales", "South", 1.0)]).unwrap();
    t.execute(vec![cell(&db, "Costs", "South", 1.0)]).unwrap();
    t.commit().unwrap();
    assert!(of(&db, "Sales") > before + 1, "{} after {before}", of(&db, "Sales"));
    let applied = db.applied_lsn(Some(0));
    drop(db);
    let db = node(&dir.path().join("leader"));
    assert_eq!(of(&db, "Sales"), applied, "not known any more");
    keeps.goes_on_with(&db);
    db.set_remote(keeps.clone());
    db.move_cube("Sales", 1).unwrap();
    assert_eq!(sales(&db), (1, 1.0, 1.0));
}

/// Once the cube is closed no write of it is taken on its old shard, though
/// nobody holds it there any more: one that comes waits, and is written where
/// the cube goes; one that a leader had let through before it knew is refused
/// at its place in the log, on every node.
#[test]
fn a_write_of_a_closed_cube_is_written_where_it_goes() {
    let dir = tempfile::tempdir().unwrap();
    let (db, keeps) = leader(&dir.path().join("leader"));
    write(&db, "North", 1.0);
    let writer: Arc<parking_lot::Mutex<Option<std::thread::JoinHandle<()>>>> = Default::default();
    let (shared, spawned) = (db.clone(), writer.clone());
    at_step("closed", move |db| {
        hold_lost(db);
        // (As taken by a leader that has yet to apply what closes the cube.)
        let lsn = db.applied_lsn(Some(0)) + 1;
        let taken = ShardWrite {
            catalog_lsn: db.last_lsn(),
            incarnations: vec![("Sales".into(), db.model().cube("Sales").unwrap().created_ms())],
        };
        let late = db.apply_shard_entry(0, lsn, now_ms() * 1000, &taken, &[cell(db, "Sales", "South", 9.0)]);
        assert!(late.unwrap().unwrap_err().to_string().contains(MOVED));
        *spawned.lock() = Some(std::thread::spawn(move || write(&shared, "South", 2.0)));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(units(db, "South"), 0.0, "written on the shard the cube leaves");
    });
    db.move_cube("Sales", 1).unwrap();
    writer.lock().take().unwrap().join().unwrap();
    assert_eq!((sales(&db), db.prepared_transactions()), ((1, 1.0, 2.0), 0));
    drop(keeps);
}

/// A mover that dies once it has closed the cube leaves it closed for no
/// longer than the leader of the shard takes to have the catalog decide that
/// it is not moved: also where the node was started again meanwhile. The
/// mover's switch, should it come after that, moves nothing.
#[test]
fn a_cube_whose_mover_died_takes_writes_again() {
    // (Also where the catalog has let go of decisions made since then: the
    // cube stayed closed for good; and since the abort itself: the switch was
    // made then, over what had been written meanwhile.)
    [None, Some(false), Some(true)].into_iter().for_each(a_mover_dies);
}

/// (`let_go_after`: decisions are let go of, before the abort or after it.)
fn a_mover_dies(let_go_after: Option<bool>) {
    let began = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() - 60_000_000_000;
    let gone = format!("S-{began:x}-0");
    let dir = tempfile::tempdir().unwrap();
    let (mut db, keeps) = leader(&dir.path().join("leader"));
    write(&db, "North", 1.0);
    // (All a mover does up to its death, by hand: forty seconds ago.)
    let staged = format!("{MOVING_PREFIX}Sales");
    let dimensions = vec!["Region".into(), "Measure".into()];
    db.execute(vec![
        Op::CreateCube { name: staged.clone(), dimensions },
        Op::AssignShard { cube: staged.clone(), shard: 1 },
    ])
    .unwrap();
    db.execute(vec![cell(&db, &staged, "North", 1.0)]).unwrap();
    let made = |cube: &str| db.model().cube(cube).unwrap().created_ms();
    let made_ms = (made("Sales"), made(&staged));
    let close = Op::PrepareTx {
        txid: gone.clone(),
        shard: 0,
        writes: vec![crate::ops::NamedCells::closing("Sales", made("Sales"))],
    };
    let pages = db.applied_lsn(Some(1));
    // (By a node nobody asks for anything, so that nothing is resolved yet.)
    drop(db);
    db = node(&dir.path().join("leader"));
    let lsn = db.applied_lsn(Some(0)) + 1;
    let at = ShardWrite { catalog_lsn: db.last_lsn(), incarnations: Vec::new() };
    db.apply_shard_entry(0, lsn, (now_ms() - 40_000) * 1000, &at, &[close]).unwrap().unwrap();
    drop(db);
    db = node(&dir.path().join("leader"));
    let closed = |db: &Database| super::super::twophase::closed(&db.model(), 0, "Sales", Some(made_ms.0));
    assert!(closed(&db), "closed still, once started again");
    keeps.goes_on_with(&db);
    db.set_remote(keeps.clone());
    if let_go_after == Some(false) {
        decisions_let_go(&db);
    }
    db.resolve_prepared();
    assert!(!closed(&db) && staging_gone(&db));
    write(&db, "South", 2.0);
    if let_go_after == Some(true) {
        // (Acknowledged by the shard first.)
        db.resolve_prepared();
        decisions_let_go(&db);
        assert_eq!(db.transaction_decision(&gone), None);
    }
    let late = vec![
        Op::MoveCube { cube: "Sales".into(), staged, pages, made_ms: Some(made_ms) },
        Op::DecideTx { txid: gone, commit: true, shards: vec![0], uncommitted: false },
    ];
    let e = db.execute(late).unwrap_err().to_string();
    assert!(e.contains("does not exist"), "{e}");
    assert_eq!(sales(&db), (0, 1.0, 2.0));
    db.move_cube("Sales", 1).unwrap();
    assert!(sales(&db) == (1, 1.0, 2.0) && staging_gone(&db));
}

/// A cube deleted, or deleted and made again, while it was being moved: the
/// move moves nothing, and gives the new cube none of the old one's cells.
#[test]
fn a_cube_deleted_or_made_again_during_its_move_gets_no_cells() {
    for again in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (db, _) = leader(dir.path());
        write(&db, "North", 1.0);
        at_step("closed", move |db| {
            std::thread::sleep(Duration::from_millis(3));
            db.execute(vec![Op::DeleteCube { name: "Sales".into() }]).unwrap();
            if again {
                let dimensions = vec!["Region".into(), "Measure".into()];
                db.execute(vec![
                    Op::CreateCube { name: "Sales".into(), dimensions },
                    Op::AssignShard { cube: "Sales".into(), shard: 0 },
                ])
                .unwrap();
            }
        });
        let e = db.move_cube("Sales", 1).unwrap_err().to_string();
        assert!(e.contains("was not moved") || e.contains("does not exist"), "{e}");
        assert!(db.prepared_transactions() == 0 && staging_gone(&db));
        if again {
            assert_eq!(sales(&db), (0, 0.0, 0.0));
            write(&db, "North", 4.0);
            db.move_cube("Sales", 1).unwrap();
            assert_eq!(sales(&db), (1, 4.0, 0.0));
        }
    }
}

/// A transaction over two shards, one of whose cubes is moved as it commits,
/// is written once and whole, each cube's cells where the cube is: also where
/// its writes were prepared before the move began. (They were taken by the
/// shard the cube had left, and gone.)
#[test]
fn a_transaction_over_two_shards_beside_a_move_is_whole() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = leader(dir.path());
    let adds = |cube: &str| {
        let Op::WriteCells { cube, cells } = cell(&db, cube, "North", 1.0) else { unreachable!() };
        Op::IncrementCells { cube, cells }
    };
    let both = vec![adds("Sales"), adds("Costs")];
    // (Moved between the look at the cubes and the prepares.)
    before_prepare(|db| db.move_cube("Sales", 1).unwrap());
    db.execute(both.clone()).unwrap();
    assert_eq!((sales(&db), db.prepared_transactions()), ((1, 1.0, 0.0), 0));
    db.move_cube("Sales", 0).unwrap();
    // (Closed as they are prepared: refused at that place, and sent again.)
    db.execute(both).unwrap();
    let of = |db: &Database, c: &str| db.read_cell(c, &["North".into(), "Units".into()]).unwrap();
    assert_eq!((of(&db, "Sales"), of(&db, "Costs")), (CellValue::Number(2.0), CellValue::Number(2.0)));
}

/// Moves there and back, and writes and commits in two phases around them, end
/// alike on every node, whichever group's entries it applies first; and so
/// does a move that is given up.
#[test]
fn moves_beside_writes_end_alike_in_every_order() {
    // (A commit in two phases applied by a node that has the move after it
    // already: its cells came with the move's copy, and are not added again.)
    let last = alike(|db| {
        let mut t = db.begin();
        for cube in ["Sales", "Costs"] {
            let Op::WriteCells { cube, cells } = cell(db, cube, "South", 1.0) else { unreachable!() };
            t.execute(vec![Op::IncrementCells { cube, cells }]).unwrap();
        }
        t.commit().unwrap();
        db.move_cube("Sales", 1).unwrap();
        write(db, "North", 2.0);
    });
    assert!(last.contains("Sales on 1: [0, 0]=Number(2.0) [1, 0]=Number(1.0)"), "{last}");
    let last = alike(|db| {
        let both = |v: f64| {
            let mut t = db.begin();
            t.execute(vec![cell(db, "Sales", "South", v)]).unwrap();
            t.execute(vec![cell(db, "Costs", "South", v)]).unwrap();
            t.commit().unwrap();
        };
        write(db, "North", 1.0);
        both(1.0);
        db.move_cube("Sales", 1).unwrap();
        write(db, "East", 2.0);
        db.move_cube("Costs", 0).unwrap();
        both(3.0);
        db.move_cube("Sales", 0).unwrap();
        write(db, "North", 4.0);
        at_step("copied", |db| {
            hold_lost(db);
            write(db, "East", 5.0);
        });
        db.move_cube("Sales", 1).unwrap_err();
        db.execute(vec![Op::ClearCube { cube: "Costs".into() }]).unwrap();
        db.move_cube("Sales", 1).unwrap();
        both(6.0);
    });
    let want = "Sales on 1: [0, 0]=Number(4.0) [1, 0]=Number(6.0) [2, 0]=Number(5.0); Costs on 0: [1, 0]=Number(6.0)";
    assert!(last.contains(want), "{last}");
}

/// A cube emptied where it was moved to, and moved back without a cell: a node
/// whose copy of the shard is behind has none of its cells of before either.
/// (The record of the move named no place in the shard's log, as no cell was
/// copied, and such a node took the writes of the earlier stay for the
/// cube's.)
#[test]
fn an_empty_cube_moved_back_gets_no_cell_of_before() {
    let last = alike(|db| {
        write(db, "North", 1.0);
        let mut t = db.begin();
        t.execute(vec![cell(db, "Sales", "South", 2.0)]).unwrap();
        t.execute(vec![cell(db, "Costs", "South", 2.0)]).unwrap();
        t.commit().unwrap();
        db.move_cube("Sales", 1).unwrap();
        db.execute(vec![Op::ClearCube { cube: "Sales".into() }]).unwrap();
        db.move_cube("Sales", 0).unwrap();
        write(db, "East", 3.0);
    });
    assert!(last.contains("Sales on 0: [2, 0]=Number(3.0);"), "{last}");
}

/// A move that lost its hold unawares, and stood still with a page of the
/// cube's cells in hand while the next move copied the cube, puts nothing into
/// that one's copy, nor takes it away. (The page went into it, by its name, and
/// a write made between the two was gone with the switch.)
#[test]
fn a_late_page_of_a_move_does_not_reach_the_next_one() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = leader(dir.path());
    write(&db, "North", 1.0);
    let next: Arc<parking_lot::Mutex<Option<std::thread::JoinHandle<Result<()>>>>> = Default::default();
    let (goes_on, waits) = std::sync::mpsc::channel::<()>();
    let (shared, begun, wake) = (db.clone(), next.clone(), goes_on.clone());
    let mut waits = Some(waits);
    MOVING.with(|h| {
        *h.borrow_mut() = Some(Box::new(move |db: &Database, at: &str| {
            if let Some(waits) = waits.take_if(|_| at == "fetched") {
                hold_lost(db);
                write(db, "North", 2.0);
                let (shared, (copied, is_copied)) = (shared.clone(), std::sync::mpsc::channel());
                *begun.lock() = Some(std::thread::spawn(move || {
                    at_step("copied", move |_| {
                        copied.send(()).unwrap();
                        waits.recv().unwrap();
                    });
                    shared.move_cube("Sales", 1)
                }));
                is_copied.recv().unwrap();
            } else if at == "page" {
                wake.send(()).unwrap();
                begun.lock().take().unwrap().join().unwrap().unwrap();
            }
        }))
    });
    let e = db.move_cube("Sales", 1).unwrap_err();
    MOVING.with(|h| *h.borrow_mut() = None);
    let _ = goes_on.send(());
    if let Some(next) = next.lock().take() {
        next.join().unwrap().unwrap();
    }
    assert_eq!(sales(&db), (1, 2.0, 0.0), "{e}");
    assert!(staging_gone(&db));
}

/// On a server on its own, a move that waited for another of the same cube
/// holds the cube as it is after that one: a write waits, and is there where
/// the cube goes. (It held the cube of before, which nobody asks any more: the
/// write was acknowledged, and gone.)
#[test]
fn a_move_that_waited_for_another_holds_the_cube() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("D", dir.path());
    c.engine.lock_lease_seconds = 600; // (As in `node`.)
    c.storage.sync_mode = SyncMode::Never;
    c.sharding.shards = 3;
    let db = Database::open(c).unwrap();
    db.execute(vec![
        Op::CreateDimension { name: "Region".into() },
        add("Region", "North"),
        Op::CreateDimension { name: "Measure".into() },
        add("Measure", "Units"),
    ])
    .unwrap();
    db.execute(vec![
        Op::CreateCube { name: "Sales".into(), dimensions: vec!["Region".into(), "Measure".into()] },
        Op::AssignShard { cube: "Sales".into(), shard: 0 },
    ])
    .unwrap();
    write(&db, "North", 1.0);
    let second: Arc<parking_lot::Mutex<Option<std::thread::JoinHandle<()>>>> = Default::default();
    let (shared, begun) = (db.clone(), second.clone());
    at_step("copied", move |_| {
        *begun.lock() = Some(std::thread::spawn(move || {
            let (writes, to) = (shared.clone(), Arc::new(parking_lot::Mutex::new(None)));
            let writer = to.clone();
            at_step("copied", move |_| {
                *writer.lock() = Some(std::thread::spawn(move || write(&writes, "North", 2.0)));
                std::thread::sleep(Duration::from_millis(300));
            });
            shared.move_cube("Sales", 2).unwrap();
            to.lock().take().unwrap().join().unwrap();
        }));
        std::thread::sleep(Duration::from_millis(300));
    });
    db.move_cube("Sales", 1).unwrap();
    second.lock().take().unwrap().join().unwrap();
    let model = db.model();
    assert_eq!((model.cube("Sales").unwrap().shard(), units(&db, "North")), (2, 2.0));
    assert!(staging_gone(&db));
}

/// A cube of the longest name there is can be moved, and the staging cubes of
/// a cube are not taken for those of another with a name that is alike.
#[test]
fn staging_cubes_are_known_by_their_cube() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = leader(dir.path());
    let long = "é".repeat(127);
    let dimensions = || vec!["Region".to_string(), "Measure".to_string()];
    for name in [long.as_str(), "Sales~0123456789abcdef"] {
        db.execute(vec![
            Op::CreateCube { name: name.into(), dimensions: dimensions() },
            Op::AssignShard { cube: name.into(), shard: 0 },
        ])
        .unwrap();
        let of = name.to_string();
        at_step("copied", move |db| {
            assert_eq!(staging_of(&db.model(), &of).len(), 1);
            assert!(staging_gone(db), "taken for another cube's");
        });
        db.move_cube(name, 1).unwrap();
        assert_eq!(db.model().cube(name).unwrap().shard(), 1);
    }
}

/// Two cubes whose long names begin alike are moved at the same time, neither
/// taking the other's staging cube away. (The second deleted the first one's,
/// whose move then failed.)
#[test]
fn moves_of_cubes_whose_long_names_begin_alike_leave_each_other_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = leader(dir.path());
    let [one, other] = ["a", "b"].map(|end| format!("{}{end}", "é".repeat(126)));
    for name in [&one, &other] {
        db.execute(vec![
            Op::CreateCube { name: name.clone(), dimensions: vec!["Region".into(), "Measure".into()] },
            Op::AssignShard { cube: name.clone(), shard: 0 },
        ])
        .unwrap();
    }
    let then = other.clone();
    at_step("copied", move |db| {
        assert!(staging_of(&db.model(), &then).is_empty());
        db.move_cube(&then, 1).unwrap();
    });
    db.move_cube(&one, 1).unwrap();
    let model = db.model();
    assert_eq!([&one, &other].map(|c| model.cube(c).unwrap().shard()), [1, 1]);
    assert!(model.cubes().all(|c| !c.name().starts_with(MOVING_PREFIX)));
}

/// A node given a snapshot of the shard from while the cube was closed has it
/// closed too, applies what follows, and ends as the others.
#[test]
fn a_snapshot_of_a_shard_holds_what_closes_a_cube() {
    let dir = tempfile::tempdir().unwrap();
    let (db, keeps) = leader(&dir.path().join("leader"));
    write(&db, "North", 1.0);
    let taken = dir.path().join("taken");
    std::fs::create_dir_all(&taken).unwrap();
    let (to, kept, at) = (taken.clone(), keeps.clone(), Arc::new(parking_lot::Mutex::new((0, 0))));
    let said = at.clone();
    at_step("closed", move |db| {
        let lsn = db.write_shard_snapshot(0, &to.join("manifest"), &to.join("parts")).unwrap();
        *said.lock() = (lsn, kept.entries().len());
    });
    db.move_cube("Sales", 1).unwrap();
    write(&db, "South", 2.0);
    let (lsn, after) = *at.lock();
    let entries = keeps.entries();
    // A node that has the catalog and the other shard as of then, and none of shard 0.
    let to = dir.path().join("replica");
    let before: Vec<_> = entries[..after].iter().filter(|e| e.shard != Some(0)).cloned().collect();
    applied(&to, &before, Ahead::Shards, 0);
    let db2 = node(&to);
    db2.install_shard_snapshot(0, lsn, &taken.join("manifest"), &taken.join("parts")).unwrap();
    assert_eq!((db2.prepared_transactions(), units(&db2, "North")), (1, 1.0));
    drop(db2);
    let rest: Vec<_> = entries[after..].to_vec();
    assert_eq!(applied(&to, &rest, Ahead::Shards, 1), held(&db));
}

/// At one place of a shard's log a cube is closed or has writes prepared, not
/// both: whichever comes later is refused, by every node (a leader asks first,
/// but one that has just been elected may not know of the other yet).
#[test]
fn a_cube_is_not_closed_over_prepared_writes_nor_prepared_once_closed() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = leader(dir.path());
    let model = db.model();
    let made = model.cube("Sales").unwrap().created_ms();
    let Op::WriteCells { cells, .. } = cell(&db, "Sales", "North", 1.0) else { unreachable!() };
    let writes = super::super::twophase::named(&model, "Sales", &cells, false).unwrap();
    let closes = crate::ops::NamedCells::closing("Sales", made);
    let mut lsn = db.applied_lsn(Some(0));
    let mut entry = |op: Op| {
        lsn += 1;
        let at = ShardWrite { catalog_lsn: db.last_lsn(), incarnations: Vec::new() };
        db.apply_shard_entry(0, lsn, now_ms() * 1000, &at, &[op]).unwrap().map_err(|e| e.to_string())
    };
    let prepare =
        |txid: &str, w: &crate::ops::NamedCells| Op::PrepareTx { txid: txid.into(), shard: 0, writes: vec![w.clone()] };
    let end = |txid: &str| Op::AbortTx { txid: txid.into(), shard: 0 };
    entry(prepare("t", &writes)).unwrap();
    let e = entry(prepare("m", &closes)).unwrap_err();
    assert!(e.contains("still to be committed"), "{e}");
    entry(end("t")).unwrap();
    entry(prepare("m", &closes)).unwrap();
    let e = entry(prepare("t2", &writes)).unwrap_err();
    assert!(e.contains(MOVED), "{e}");
    // (Another cube made under the name is another cube.)
    entry(prepare("t3", &crate::ops::NamedCells { made_ms: Some(made + 1), ..writes.clone() })).unwrap();
    entry(end("m")).unwrap();
    entry(prepare("t4", &writes)).unwrap();
}
