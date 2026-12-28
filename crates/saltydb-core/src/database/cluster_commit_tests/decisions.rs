//! The decisions the catalog keeps on transactions committed in two phases.

use super::super::twophase::KEEP_DECISIONS;
use super::orders::{cell, leader, node};
use super::*;

/// Decisions on `n` transactions that began now, `commit` or not.
fn decided(db: &Database, n: usize, commit: bool) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let of = |i: usize| Op::DecideTx { txid: format!("D-{now:x}-{i}"), commit, shards: Vec::new(), uncommitted: false };
    db.execute((0..n).map(of).collect()).unwrap();
}

/// A commit in two phases costs the same however many decisions are kept: the
/// model it makes shares all but the newest of them with the one before, also
/// once it lets the oldest go for each. (The whole list was copied for every
/// commit, and shifted: 10 ms beside 100,000 of them, for 0.6 beside none.)
#[test]
fn a_commit_copies_only_the_newest_of_the_decisions_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = leader(dir.path());
    decided(&db, KEEP_DECISIONS - 5, true);
    for n in 0..10 {
        let before = db.model();
        db.execute(vec![cell(&db, "Sales", "North", f64::from(n)), cell(&db, "Costs", "North", 1.0)]).unwrap();
        db.resolve_prepared();
        let copied = db.model().decisions.copied_since(&before.decisions);
        assert!(copied <= 1000, "{copied} of the decisions copied");
    }
    let model = db.model();
    assert_eq!((model.decisions.len(), db.decisions_awaiting()), (KEEP_DECISIONS, 0));
    assert!(model.decisions_dropped > 0);
}

/// A transaction that was aborted for want of a decision, and whose coordinator
/// comes back with its commit once the catalog has let go of all the commits
/// of that time, is refused: its shards have dropped its writes. (The abort was
/// let go of with them, and the commit made: the model's part of the
/// transaction alone, answered as committed.) Known after a restart too.
#[test]
fn an_abort_is_known_however_many_commits_came_after() {
    let dir = tempfile::tempdir().unwrap();
    let (db, keeps) = leader(dir.path());
    let txid = "D-1-1".to_string();
    let decide = |commit| Op::DecideTx { txid: txid.clone(), commit, shards: Vec::new(), uncommitted: false };
    db.execute(vec![decide(false)]).unwrap();
    decided(&db, KEEP_DECISIONS + 1, true);
    assert!(db.model().decisions_dropped > 0);
    let late = |db: &Database| db.execute(vec![add("Region", "Late"), decide(true)]).unwrap_err().to_string();
    assert!(late(&db).contains("already aborted"));
    db.checkpoint().unwrap();
    drop(db);
    let db = node(dir.path());
    keeps.goes_on_with(&db);
    db.set_remote(keeps);
    assert!(late(&db).contains("already aborted"));
    assert!(db.model().dimension("Region").unwrap().lookup("Region", "Late").is_err());
}

/// What a commit in two phases costs beside few decisions kept and beside as
/// many as are kept: `cargo test --release -p saltydb-core --lib -- --ignored
/// --nocapture what_a_commit_costs_beside_the_decisions_kept`.
#[test]
#[ignore = "a measurement, for a release build"]
fn what_a_commit_costs_beside_the_decisions_kept() {
    for kept in [0, KEEP_DECISIONS, 0, KEEP_DECISIONS] {
        let dir = tempfile::tempdir().unwrap();
        let (db, _) = leader(dir.path());
        decided(&db, kept, true);
        let mut took: Vec<u128> = Vec::new();
        for n in 0..2000 {
            let v = f64::from(n);
            let ops = vec![cell(&db, "Sales", "North", v), cell(&db, "Costs", "North", v)];
            let began = std::time::Instant::now();
            db.execute(ops).unwrap();
            took.push(began.elapsed().as_micros());
            if n % 50 == 49 {
                db.resolve_prepared();
            }
        }
        let all: u128 = took.iter().sum();
        took.sort_unstable();
        println!("{kept} kept: {} us a commit on average, {} median", all / 2000, took[1000]);
    }
}
