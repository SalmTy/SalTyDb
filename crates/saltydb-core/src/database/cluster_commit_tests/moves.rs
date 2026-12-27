//! A cube moved to another shard while its old shard gets another leader, or
//! the mover dies: a write is on the cube wherever it is, and no cube stays
//! closed.

use super::super::moves::MOVING;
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
    db.model().cube(&format!("{MOVING_PREFIX}Sales")).is_err()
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
        txid: "gone".into(),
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
    db.resolve_prepared();
    assert!(!closed(&db));
    write(&db, "South", 2.0);
    let late = vec![
        Op::MoveCube { cube: "Sales".into(), staged, pages, made_ms: Some(made_ms) },
        Op::DecideTx { txid: "gone".into(), commit: true, shards: vec![0] },
    ];
    let e = db.execute(late).unwrap_err().to_string();
    assert!(e.contains("already aborted"), "{e}");
    assert_eq!(sales(&db), (0, 1.0, 2.0));
    // (The staging cube it left goes with the next move.)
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
