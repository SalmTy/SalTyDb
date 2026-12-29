//! A transaction's hold on a cube that ran out at the leader of the cube's
//! shard and is taken up again by the next one, told of it by the
//! transaction's node: what it read of the cube may have changed between.

use super::*;
use crate::config::{ClusterMembership, LostNode, MemberNode};

/// The transaction's hold on Sales gone at the leader of its shard: its lease
/// ran out there, unknown to its node.
fn hold_lost(db: &Database, tx: u64) {
    assert_eq!(owner_of(db, "Sales"), Some(tx));
    db.model().cube("Sales").unwrap().release_owner(tx);
}

/// Another node comes to lead the shard, and is told who owns its cubes.
fn led_anew(db: &Database, tx: u64) {
    db.adopt_owners(0, &db.owners_of_shard(0));
    assert_eq!(owner_of(db, "Sales"), Some(tx), "the hold is not taken up");
}

fn set(db: &Database, region: &str, v: f64) {
    db.write_cell("Sales", &[region.into(), "Units".into()], v).unwrap();
}

/// A database whose shard another node leads (as this node sees it).
fn held_elsewhere(dir: &Path) -> (Arc<Database>, Arc<Led>) {
    let db = region(dir, true);
    let led = Led::of(&db, false);
    (db, led)
}

/// What a transaction read of a cube it owns, and one more.
fn one_more(t: &mut Transaction<'_>, db: &Database, region: &str) {
    let coords = at(t, "Sales", &[region, "Units"]);
    let read =
        db.model().read_many(db.model().cube("Sales").unwrap(), &[&coords[..]]).unwrap()[0].as_number().unwrap_or(0.0);
    t.write_one("Sales", coords, CellValue::Number(read + 1.0), false).unwrap();
}

#[track_caller]
fn refused(done: Result<u64>) {
    let e = done.unwrap_err().to_string();
    assert!(e.contains("may have been written by others") && e.contains("do it again"), "{e}");
}

/// The write another transaction made of a cube, and was told is made, after
/// the hold of a first one had run out, is not written over by the first one
/// where a new leader has taken its hold up again. Of a write of one shard as
/// of a commit in two phases. (It was: 11 for what was 10, then 20.)
#[test]
fn a_hold_taken_up_again_after_a_write_writes_nothing() {
    for two_phases in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (db, led) = held_elsewhere(dir.path());
        set(&db, "North", 10.0);
        let mut t = db.begin();
        t.lock_cube("Sales").unwrap();
        if two_phases {
            t.execute(vec![add("Region", "Mid")]).unwrap();
        }
        one_more(&mut t, &db, "North");
        hold_lost(&db, t.id());
        set(&db, "North", 20.0);
        led_anew(&db, t.id());
        let done = t.commit();
        led.leads.store(true, Ordering::Release);
        assert_eq!(units(&db, "North"), 20.0, "an acknowledged write is lost ({done:?})");
        refused(done);
        assert_eq!((db.prepared_transactions(), owner_of(&db, "Sales")), (0, None));
        assert!(db.model().dimension("Region").unwrap().lookup("Region", "Mid").is_err());
    }
}

/// So with a write that was prepared while nobody held the cube, and is
/// committed after the hold is taken up again: it is waited for.
#[test]
fn a_write_prepared_between_two_leaders_is_waited_for() {
    let dir = tempfile::tempdir().unwrap();
    let (db, led) = held_elsewhere(dir.path());
    set(&db, "North", 10.0);
    let mut t = db.begin();
    t.lock_cube("Sales").unwrap();
    one_more(&mut t, &db, "North");
    hold_lost(&db, t.id());
    let coords = at(&t, "Sales", &["North", "Units"]);
    let txid = db.prepare_without_decision("Sales", &[CellWrite { coords, value: CellValue::Number(20.0) }]).unwrap();
    led_anew(&db, t.id());
    let decide = Op::DecideTx { txid: txid.clone(), commit: true, shards: vec![0], uncommitted: false };
    db.execute(vec![decide]).unwrap();
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(200));
            led.execute(db.name(), Some(0), vec![Op::CommitTx { txid, shard: 0 }]).unwrap();
        });
        refused(t.commit());
    });
    led.leads.store(true, Ordering::Release);
    assert_eq!((units(&db, "North"), db.prepared_transactions()), (20.0, 0));
}

/// A hold taken up by a new leader with nobody else's write between goes on:
/// also where other cubes were written, and where its own work wrote the cube
/// and committed in its middle, in one shard's log or in two phases. Once
/// another has written the cube, the next commit is refused, and what was
/// committed before stays.
#[test]
fn a_hold_goes_on_over_leaders_and_commits_until_another_writes() {
    for (elsewhere, two_phases) in [(true, false), (true, true), (false, false), (false, true)] {
        let dir = tempfile::tempdir().unwrap();
        let (db, led) = held_elsewhere(dir.path());
        led.leads.store(!elsewhere, Ordering::Release);
        let dimensions = vec!["Region".into(), "Measure".into()];
        db.execute(vec![Op::CreateCube { name: "Costs".into(), dimensions }]).unwrap();
        set(&db, "North", 10.0);
        let mut t = db.begin();
        t.lock_cube("Sales").unwrap();
        for n in 0..3 {
            let coords = at(&t, "Sales", &["North", "Units"]);
            db.write_cell("Costs", &["North".into(), "Units".into()], f64::from(n)).unwrap();
            let tx = t.id();
            hold_lost(&db, tx);
            db.adopt_owners(0, &ShardOwners { owned: vec![("Sales".into(), tx, 15_000)], ended: vec![] });
            if two_phases {
                t.execute(vec![add("Region", &format!("Mid{n}"))]).unwrap();
            }
            t.write_one("Sales", coords, CellValue::Number(11.0 + f64::from(n)), false).unwrap();
            t.commit_and_continue().unwrap_or_else(|e| panic!("{elsewhere} {two_phases} {n}: {e}"));
        }
        let tx = t.id();
        hold_lost(&db, tx);
        set(&db, "North", 20.0);
        db.adopt_owners(0, &ShardOwners { owned: vec![("Sales".into(), tx, 15_000)], ended: vec![] });
        let coords = at(&t, "Sales", &["North", "Units"]);
        t.write_one("Sales", coords, CellValue::Number(14.0), false).unwrap();
        refused(t.commit());
        led.leads.store(true, Ordering::Release);
        assert_eq!(units(&db, "North"), 20.0, "{elsewhere} {two_phases}");
    }
}

/// Nor does a hold end because another cube was written in two phases since: on
/// a leader whose shard nothing was written to yet, and on one started again
/// after the last write there, which does not know which cubes its log changed
/// before.
#[test]
fn a_hold_outlasts_what_another_cube_has_prepared() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = None;
    let first = region_with(dir.path(), true, |c| {
        c.engine.lock_wait_seconds = 1;
        config = Some(c.clone());
    });
    let dimensions = vec!["Region".into(), "Measure".into()];
    first.execute(vec![Op::CreateCube { name: "Costs".into(), dimensions }]).unwrap();
    let mut first = Some(first);
    for start in 0..2 {
        let db = first.take().unwrap_or_else(|| {
            let db = Database::open(config.clone().unwrap()).unwrap();
            all_here(&db);
            db
        });
        let led = Led::of(&db, false);
        let mut t = db.begin();
        t.lock_cube("Sales").unwrap();
        one_more(&mut t, &db, "North");
        let coords = at(&t, "Costs", &["North", "Units"]);
        let write = [CellWrite { coords, value: CellValue::Number(5.0) }];
        let txid = db.prepare_without_decision("Costs", &write).unwrap();
        let decide = Op::DecideTx { txid: txid.clone(), commit: true, shards: vec![0], uncommitted: false };
        db.execute(vec![decide]).unwrap();
        led.execute(db.name(), Some(0), vec![Op::CommitTx { txid, shard: 0 }]).unwrap();
        t.commit().unwrap_or_else(|e| panic!("start {start}: {e}"));
        assert_eq!(units(&db, "North"), f64::from(start) + 1.0);
        led.leads.store(true, Ordering::Release);
    }
}

/// A hold of before a node was declared lost counts no more, wherever in the
/// log the cube was written last: the shard may have gone on with a copy that
/// lacks what the owner read, and its log has other entries in those places.
/// One of after it does.
#[test]
fn a_hold_of_before_a_node_was_lost_counts_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _led) = held_elsewhere(dir.path());
    set(&db, "North", 10.0);
    let node = |id: u64| MemberNode { id, name: format!("n{id}"), address: format!("127.0.0.1:{id}") };
    let both = ClusterMembership {
        cluster: 7,
        next: 3,
        nodes: vec![node(1), node(2)],
        shards: vec![vec![1, 2]],
        lost: Vec::new(),
    };
    db.execute(vec![Op::SetClusterMembership { membership: both.clone() }]).unwrap();
    let mut t = db.begin();
    t.lock_cube("Sales").unwrap();
    one_more(&mut t, &db, "North");
    let gone = LostNode {
        id: 2,
        name: "n2".into(),
        address: "127.0.0.1:2".into(),
        declared_ms: 1,
        by: "admin".into(),
        mark: 5,
    };
    let one = ClusterMembership { next: 4, nodes: vec![node(1)], shards: vec![vec![1]], lost: vec![gone], ..both };
    db.execute(vec![Op::SetClusterMembership { membership: one }]).unwrap();
    refused(t.commit());
    let mut t = db.begin();
    t.lock_cube("Sales").unwrap();
    one_more(&mut t, &db, "North");
    t.commit().unwrap();
}

/// What was written to the cube while it was on another shard is in that
/// shard's log: a hold of before the cube was moved there and back writes
/// nothing. One taken since goes on. (The hold was taken up with the cube back
/// where it was, whose log had nothing newer, and 11 went over the 20.)
#[test]
fn a_hold_of_before_the_cube_was_moved_away_and_back_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let db = region_with(dir.path(), true, |c| {
        c.engine.lock_wait_seconds = 1;
        c.sharding.shards = 2;
    });
    let led = Led::of(&db, false);
    db.execute(vec![Op::AssignShard { cube: "Sales".into(), shard: 0 }]).unwrap();
    set(&db, "North", 10.0);
    let mut t = db.begin();
    t.lock_cube("Sales").unwrap();
    one_more(&mut t, &db, "North");
    hold_lost(&db, t.id());
    led.leads.store(true, Ordering::Release);
    db.move_cube("Sales", 1).unwrap();
    set(&db, "North", 20.0);
    db.move_cube("Sales", 0).unwrap();
    led.leads.store(false, Ordering::Release);
    led_anew(&db, t.id());
    refused(t.commit());
    let mut t = db.begin();
    t.lock_cube("Sales").unwrap();
    one_more(&mut t, &db, "North");
    t.commit().unwrap();
    led.leads.store(true, Ordering::Release);
    assert_eq!(units(&db, "North"), 21.0);
}

fn decide(db: &Database, txid: &str) {
    let op = Op::DecideTx { txid: txid.into(), commit: true, shards: vec![0], uncommitted: false };
    db.execute(vec![op]).unwrap();
}

fn to_north(db: &Database, v: f64) -> Vec<CellWrite> {
    vec![CellWrite { coords: coords(&db.model(), "Sales", &["North", "Units"]), value: CellValue::Number(v) }]
}

/// What a transaction prepared that is committed, and answered, before the
/// shard had its commit (its leader was not reached), goes in before a write
/// that comes after it: a plain one, an increment and one of another commit in
/// two phases. (They were taken, acknowledged, and written over by the older
/// 11 as the shard was told of the commit.) So where the shard's leader is
/// behind the catalog, and hears of the decision only once it asks.
#[test]
fn a_write_comes_after_what_was_committed_before_it() {
    struct Late {
        led: Arc<Led>,
        decided: parking_lot::Mutex<Option<String>>,
        asked: std::sync::atomic::AtomicU32,
    }
    impl Remote for Late {
        fn execute_as(&self, d: &str, s: Option<u32>, ops: Vec<Op>, h: &Holder) -> Result<RemoteExecuted> {
            self.led.execute_as(d, s, ops, h)
        }
        // (Its resolver ends nothing it finds prepared, as it does after five
        // seconds: the write that waits has it done.)
        fn serves_reads(&self, _: &str, _: u32) -> bool {
            std::thread::current().name() != Some("saltydb-resolve")
        }
        fn confirm_catalog(&self, _: &str) -> Result<()> {
            // (The first time it is not known how far the catalog is: asked
            // again.)
            if self.asked.fetch_add(1, Ordering::AcqRel) == 0 {
                return Err(Error::Cluster { sent: false, message: "no node tells".into() });
            }
            if let Some(txid) = self.decided.lock().take() {
                decide(&self.led.db(), &txid);
            }
            Ok(())
        }
        forward!(led: lock_cube unlock_cube renew_cube cube_cells cube_cell_count shard_applied_everywhere read_cells leader_committed leaf_cells);
    }
    for behind in [false, true] {
        for (how, then) in [("plain", 20.0), ("increment", 16.0), ("two phases", 20.0)] {
            let dir = tempfile::tempdir().unwrap();
            let db = region_with(dir.path(), true, |c| c.engine.lock_wait_seconds = 20);
            let txid = db.prepare_without_decision("Sales", &to_north(&db, 11.0)).unwrap();
            if !behind {
                decide(&db, &txid);
            }
            let late = Arc::new(Late {
                led: Led::of(&db, true),
                decided: parking_lot::Mutex::new(behind.then_some(txid)),
                asked: Default::default(),
            });
            db.set_remote(late.clone());
            match how {
                "plain" => set(&db, "North", 20.0),
                "increment" => {
                    db.execute(vec![Op::IncrementCells { cube: "Sales".into(), cells: to_north(&db, 5.0) }]).unwrap();
                }
                _ => {
                    db.execute(vec![
                        add("Region", "Mid"),
                        Op::WriteCells { cube: "Sales".into(), cells: to_north(&db, 20.0) },
                    ])
                    .unwrap();
                }
            }
            assert_eq!((units(&db, "North"), db.prepared_transactions()), (then, 0), "{how}, behind: {behind}");
        }
    }
}

/// Writes that ask together how far the catalog is are answered by one question,
/// and by none that began before they came: what was decided since is not in its
/// answer. Where it gets none, none of them is told that it is known.
#[test]
fn writes_that_ask_together_are_answered_by_a_question_begun_after_them() {
    #[derive(Default)]
    struct Slow {
        led: Option<Arc<Led>>,
        begun: std::sync::atomic::AtomicU32,
        held: std::sync::atomic::AtomicBool,
        fails: std::sync::atomic::AtomicBool,
    }
    impl Remote for Slow {
        fn confirm_catalog(&self, _: &str) -> Result<()> {
            self.begun.fetch_add(1, Ordering::AcqRel);
            while self.held.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(1));
            }
            match self.fails.load(Ordering::Acquire) {
                true => Err(Error::Cluster { sent: false, message: "no node tells".into() }),
                false => Ok(()),
            }
        }
        fn execute_as(&self, d: &str, s: Option<u32>, ops: Vec<Op>, h: &Holder) -> Result<RemoteExecuted> {
            self.led.as_ref().unwrap().execute_as(d, s, ops, h)
        }
        lone_node!();
    }
    const WRITERS: u32 = 16;
    let dir = tempfile::tempdir().unwrap();
    let db = region(dir.path(), true);
    let slow = Arc::new(Slow { led: Some(Led::of(&db, true)), ..Default::default() });
    db.set_remote(slow.clone());
    for fails in [false, true] {
        slow.fails.store(fails, Ordering::Release);
        slow.held.store(true, Ordering::Release);
        slow.begun.store(0, Ordering::Release);
        let come = std::sync::Barrier::new(WRITERS as usize + 1);
        let ask = || {
            come.wait();
            let done = db.catalog_now();
            (done, slow.begun.load(Ordering::Acquire))
        };
        std::thread::scope(|s| {
            let first = s.spawn(|| db.catalog_now());
            while slow.begun.load(Ordering::Acquire) == 0 {
                std::thread::yield_now();
            }
            let others: Vec<_> = (0..WRITERS).map(|_| s.spawn(ask)).collect();
            come.wait();
            std::thread::sleep(Duration::from_millis(50));
            slow.held.store(false, Ordering::Release);
            assert_eq!(first.join().unwrap().is_err(), fails);
            for (done, begun) in others.into_iter().map(|o| o.join().unwrap()) {
                assert!(done.is_err() == fails && begun > 1, "{done:?} after {begun} questions");
            }
        });
        let begun = slow.begun.load(Ordering::Acquire);
        assert!(begun < WRITERS, "{begun} questions for {WRITERS} writes together");
    }
}

/// A write waits for nothing a transaction has prepared that owns no cube and
/// is not decided: two that each prepared a cube the other writes too would
/// wait for each other.
#[test]
fn a_write_does_not_wait_for_what_is_not_decided() {
    let dir = tempfile::tempdir().unwrap();
    let db = region_with(dir.path(), true, |c| c.engine.lock_wait_seconds = 1);
    db.prepare_without_decision("Sales", &to_north(&db, 11.0)).unwrap();
    set(&db, "North", 20.0);
    db.execute(vec![add("Region", "Mid"), Op::WriteCells { cube: "Sales".into(), cells: to_north(&db, 21.0) }])
        .unwrap();
    assert_eq!((units(&db, "North"), db.prepared_transactions()), (21.0, 1));
}

/// The hold of a transaction runs out between what it prepared and its
/// commit: a write that comes then waits for the commit, and goes over it.
/// (It was taken at once, acknowledged, and written over by the 11, made of
/// the 10 the transaction had read.)
#[test]
fn a_write_waits_for_what_an_owner_has_prepared() {
    struct Between {
        led: Arc<Led>,
        writer: parking_lot::Mutex<Option<std::thread::JoinHandle<()>>>,
    }
    impl Remote for Between {
        fn execute_as(&self, d: &str, s: Option<u32>, ops: Vec<Op>, h: &Holder) -> Result<RemoteExecuted> {
            if ops.iter().any(|o| matches!(o, Op::DecideTx { .. })) {
                let db = self.led.db();
                hold_lost(&db, owner_of(&db, "Sales").unwrap());
                *self.writer.lock() = Some(std::thread::spawn(move || set(&db, "North", 20.0)));
                std::thread::sleep(Duration::from_millis(300));
            }
            self.led.execute_as(d, s, ops, h)
        }
        forward!(led: lock_cube unlock_cube renew_cube cube_cells cube_cell_count shard_applied_everywhere read_cells serves_reads leader_committed leaf_cells);
    }
    let dir = tempfile::tempdir().unwrap();
    let db = region(dir.path(), true);
    let led = Led::of(&db, false);
    set(&db, "North", 10.0);
    let between = Arc::new(Between { led: led.clone(), writer: Default::default() });
    db.set_remote(between.clone());
    let mut t = db.begin();
    t.lock_cube("Sales").unwrap();
    t.execute(vec![add("Region", "Mid")]).unwrap();
    one_more(&mut t, &db, "North");
    t.commit().unwrap();
    between.writer.lock().take().unwrap().join().unwrap();
    led.leads.store(true, Ordering::Release);
    assert_eq!((units(&db, "North"), db.prepared_transactions()), (20.0, 0));
}

/// Nor is a write taken while one of an owner is on its way whose hold has run
/// out since it was taken; and an owner whose prepare is sent again, its answer
/// lost, does not wait for the first one.
#[test]
fn a_write_waits_for_an_owners_on_its_way() {
    let dir = tempfile::tempdir().unwrap();
    let db = region_with(dir.path(), true, |c| c.engine.lock_wait_seconds = 1);
    let sales = db.model().cube("Sales").unwrap().clone();
    db.own_cube(&sales, 7, Duration::from_secs(1), None).unwrap();
    let at = db.applied_lsn(Some(0));
    let holder = Holder { tx: 7, owns: vec![Owned { cube: "Sales".into(), at }], losses: 0 };
    let write = |v| vec![Op::WriteCells { cube: "Sales".into(), cells: to_north(&db, v) }];
    let (_, on_its_way) = db.prepare_shard(0, &write(11.0), &holder).unwrap();
    db.release_cube(&sales, 7);
    let taken = db.prepare_shard(0, &write(20.0), &Holder::default()).map(|_| ());
    assert!(matches!(taken, Err(Error::LockTimeout(_))), "{taken:?}");
    drop(on_its_way);
    db.prepare_shard(0, &write(20.0), &Holder::default()).unwrap();

    db.own_cube(&sales, 7, Duration::from_secs(1), None).unwrap();
    let node = OneNode { db: parking_lot::Mutex::new(Arc::downgrade(&db)) };
    let writes = vec![twophase::named(&db.model(), "Sales", &to_north(&db, 11.0), false).unwrap()];
    for _ in 0..2 {
        let prepare = Op::PrepareTx { txid: "D-1-1".into(), shard: 0, writes: writes.clone() };
        node.execute_as("D", Some(0), vec![prepare], &holder).unwrap();
    }
}

/// The leases of a transaction over many cubes of a shard are renewed a few at
/// a time, and one that is answered late holds up those behind it no longer
/// than there are places: each eight waited for the last of the eight before
/// them. (Seven here are not answered until every other cube was renewed.)
#[test]
fn leases_answered_late_hold_up_none_behind_them() {
    struct Silent {
        led: Arc<Led>,
        renewed: parking_lot::Mutex<std::collections::BTreeSet<String>>,
        now: std::sync::atomic::AtomicUsize,
        most: std::sync::atomic::AtomicUsize,
    }
    impl Remote for Silent {
        fn execute_as(&self, d: &str, s: Option<u32>, ops: Vec<Op>, h: &Holder) -> Result<RemoteExecuted> {
            self.led.execute_as(d, s, ops, h)
        }
        fn renew_cube(&self, _: &str, _: u32, cube: &str, _: u64, _: Duration) -> Result<bool> {
            self.most.fetch_max(self.now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            let until = std::time::Instant::now() + Duration::from_secs(20);
            while cube.starts_with("silent") && self.renewed.lock().len() < 33 && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            if !cube.starts_with("silent") {
                self.renewed.lock().insert(cube.to_string());
            }
            self.now.fetch_sub(1, Ordering::SeqCst);
            Ok(true)
        }
        fn serves_reads(&self, _: &str, _: u32) -> bool {
            true
        }
        forward!(led: lock_cube unlock_cube cube_cells cube_cell_count shard_applied_everywhere read_cells leader_committed leaf_cells);
    }
    let dir = tempfile::tempdir().unwrap();
    let db = region_with(dir.path(), true, |_| ());
    let silent = Arc::new(Silent {
        led: Led::of(&db, true),
        renewed: Default::default(),
        now: Default::default(),
        most: Default::default(),
    });
    let cube = |i: usize| if i < 7 { format!("silent{i}") } else { format!("c{i}") };
    let remote: Arc<dyn Remote> = silent.clone();
    let began = std::time::Instant::now();
    db.renew_each(&remote, (0..40).map(|i| (1, cube(i), 0)).collect());
    assert!(began.elapsed() < Duration::from_secs(15), "the silent ones held up the others");
    assert_eq!((silent.renewed.lock().len(), silent.most.load(Ordering::SeqCst) <= 8), (33, true));
}

/// A leader that does not answer holds up the renewals of its own shard alone,
/// round after round, however many cubes are owned there. (The next round began
/// once every renewal of the last was over: the leases at the other leaders ran
/// out while one was waited for.)
#[test]
fn a_leader_that_does_not_answer_holds_up_no_other_shards_leases() {
    struct Frozen {
        led: Arc<Led>,
        thaws: AtomicBool,
        asked: [std::sync::atomic::AtomicUsize; 3],
        answered: std::sync::atomic::AtomicUsize,
    }
    impl Remote for Frozen {
        fn execute_as(&self, d: &str, s: Option<u32>, ops: Vec<Op>, h: &Holder) -> Result<RemoteExecuted> {
            self.led.execute_as(d, s, ops, h)
        }
        fn renew_cube(&self, _: &str, shard: u32, _: &str, _: u64, _: Duration) -> Result<bool> {
            self.asked[shard as usize].fetch_add(1, Ordering::SeqCst);
            let until = std::time::Instant::now() + Duration::from_secs(60);
            while shard == 1 && !self.thaws.load(Ordering::SeqCst) && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.answered.fetch_add(usize::from(shard == 1), Ordering::SeqCst);
            Ok(true)
        }
        fn serves_reads(&self, _: &str, _: u32) -> bool {
            true
        }
        forward!(led: lock_cube unlock_cube cube_cells cube_cell_count shard_applied_everywhere read_cells leader_committed leaf_cells);
    }
    let dir = tempfile::tempdir().unwrap();
    let db = region_with(dir.path(), true, |_| ());
    let frozen = Arc::new(Frozen {
        led: Led::of(&db, true),
        thaws: AtomicBool::new(false),
        asked: Default::default(),
        answered: Default::default(),
    });
    let wait = |what: &str, there: &dyn Fn() -> bool| {
        let until = std::time::Instant::now() + Duration::from_secs(30);
        while !there() {
            assert!(std::time::Instant::now() < until, "{what}: asked {:?}", frozen.asked);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let asked = |shard: usize| frozen.asked[shard].load(Ordering::SeqCst);
    // (Twenty at the leader that is silent, before the others.)
    db.owned_elsewhere
        .lock()
        .extend((0..22).map(|i| (1, format!("c{i}"), [1, 0, 2][usize::from(i > 19) * (i % 2 + 1)])));
    db.set_remote(frozen.clone());
    for _ in 0..5 {
        let before = [asked(0), asked(2)];
        db.renew_leases();
        wait("a shard's leases wait for another's", &|| asked(0) > before[0] && asked(2) > before[1]);
        wait("a round goes on", &|| db.renewing.lock().iter().eq([&1]));
    }
    // (Those that wait are not asked for once more by each round.)
    wait("the silent one is asked", &|| asked(1) == 8);
    frozen.thaws.store(true, Ordering::SeqCst);
    wait("the silent one's, once it answers", &|| frozen.answered.load(Ordering::SeqCst) >= 20);
    wait("the rounds end", &|| db.renewing.lock().is_empty());
    let before = asked(1);
    db.renew_leases();
    wait("the next round is all of them", &|| asked(1) >= before + 20);
    db.owned_elsewhere.lock().clear();
}
