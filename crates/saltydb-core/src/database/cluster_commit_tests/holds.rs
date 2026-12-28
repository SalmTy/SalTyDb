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
    let db = region_with(dir, true, |c| c.engine.lock_wait_seconds = 1);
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
