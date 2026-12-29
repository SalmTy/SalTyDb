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

/// The node of a transaction is gone between the prepare and the decision, and
/// so many others are committed that the catalog has let go of some made since:
/// the shard's leader ends the transaction all the same, and its cubes take
/// writes. A commit would name the shard, and be kept until the shard has the
/// transaction no more. (It was left prepared, as one that may have been
/// committed: a cube it owned took no write any more, for good, also after a
/// restart, and none came to own any of its cubes.)
#[test]
fn a_transaction_without_a_decision_ends_among_many_decisions() {
    /// (A node that ends what it finds prepared when the test has it do so.)
    struct Asked {
        node: Arc<super::orders::Keeps>,
    }
    impl Remote for Asked {
        fn serves_reads(&self, _: &str, _: u32) -> bool {
            std::thread::current().name() != Some("saltydb-resolve")
        }
        forward!(node: execute_as lock_cube unlock_cube renew_cube cube_cells cube_cell_count shard_applied_everywhere read_cells leader_committed leaf_cells);
    }
    for owned in [true, false] {
        let began = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() - 60_000_000_000;
        let gone = format!("S-{began:x}-0");
        let dir = tempfile::tempdir().unwrap();
        let (mut db, keeps) = leader(dir.path());
        db.execute(vec![cell(&db, "Sales", "North", 1.0)]).unwrap();
        let Op::WriteCells { cells, .. } = cell(&db, "Sales", "North", 11.0) else { unreachable!() };
        let mut writes = vec![super::super::twophase::named(&db.model(), "Sales", &cells, false).unwrap()];
        writes[0].held = owned;
        // (Forty seconds ago, by a node nobody asks for anything, so that
        // nothing is resolved yet.)
        drop(db);
        db = node(dir.path());
        let (lsn, at) = (db.applied_lsn(Some(0)) + 1, ShardWrite { catalog_lsn: db.last_lsn(), incarnations: vec![] });
        let prepare = Op::PrepareTx { txid: gone.clone(), shard: 0, writes };
        db.apply_shard_entry(0, lsn, (now_ms() - 40_000) * 1000, &at, &[prepare]).unwrap().unwrap();
        keeps.goes_on_with(&db);
        db.set_remote(Arc::new(Asked { node: keeps }));
        super::moves::decisions_let_go(&db);
        assert_eq!((db.prepared_transactions(), db.transaction_decision(&gone)), (1, None));
        db.resolve_prepared();
        assert_eq!((db.prepared_transactions(), db.transaction_decision(&gone)), (0, Some(false)), "owned: {owned}");
        db.execute(vec![cell(&db, "Sales", "North", 2.0)]).unwrap();
        let mut t = db.begin();
        t.lock_cube("Sales").unwrap();
        drop(t);
        // The node comes back with its commit.
        let late = Op::DecideTx { txid: gone, commit: true, shards: vec![0], uncommitted: false };
        assert!(db.execute(vec![late]).unwrap_err().to_string().contains("already aborted"));
        assert_eq!(units(&db, "North"), 2.0);
    }
}

/// A transaction fails as the answer to its prepare is lost, and nobody leads
/// the catalog as it is to be aborted: that is asked for again until there is a
/// leader, and nothing stays prepared. (It was asked for once: the writers of
/// its cubes waited until the shard's leader gave the transaction up, 30 s
/// later.)
#[test]
fn an_abort_nobody_answered_is_asked_for_again() {
    struct Leaderless {
        node: Arc<super::orders::Keeps>,
        prepared: AtomicBool,
        asked: AtomicU64,
    }
    impl Remote for Leaderless {
        fn execute_as(&self, d: &str, s: Option<u32>, ops: Vec<Op>, h: &Holder) -> Result<RemoteExecuted> {
            let none = |sent| Err(Error::Cluster { sent, message: "no leader".into() });
            if s.is_none() && self.prepared.load(Ordering::Acquire) && self.asked.fetch_add(1, Ordering::AcqRel) < 3 {
                return none(false);
            }
            let prepares = matches!(ops[0], Op::PrepareTx { .. });
            let done = self.node.execute_as(d, s, ops, h);
            if prepares && !self.prepared.swap(true, Ordering::AcqRel) {
                return none(true);
            }
            done
        }
        // (Nothing is ended by the shards' leader.)
        fn serves_reads(&self, _: &str, _: u32) -> bool {
            std::thread::current().name() != Some("saltydb-resolve")
        }
        forward!(node: lock_cube unlock_cube renew_cube cube_cells cube_cell_count shard_applied_everywhere read_cells leader_committed leaf_cells);
    }
    let dir = tempfile::tempdir().unwrap();
    let (db, keeps) = leader(dir.path());
    let remote = Arc::new(Leaderless { node: keeps, prepared: AtomicBool::new(false), asked: AtomicU64::new(0) });
    db.set_remote(remote.clone());
    let both = |v: f64| vec![cell(&db, "Sales", "North", v), cell(&db, "Costs", "North", v)];
    let e = db.execute(both(1.0)).unwrap_err().to_string();
    assert!(e.contains("nothing of the transaction is committed"), "{e}");
    let until = std::time::Instant::now() + Duration::from_secs(60);
    while db.prepared_transactions() > 0 {
        assert!(std::time::Instant::now() < until, "asked {} times", remote.asked.load(Ordering::Acquire));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(remote.asked.load(Ordering::Acquire) >= 4);
    db.execute(both(2.0)).unwrap();
    assert_eq!((units(&db, "North"), db.prepared_transactions()), (2.0, 0));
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
