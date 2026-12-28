//! The entries of the catalog and of the shards applied by each node in an
//! order of its own: a node may have the catalog's long before a shard's, or
//! a shard's as soon as the catalog they name is there. Every node ends with
//! the same cells, also where it is started again on the way.

use super::*;

/// An entry of a group, as every node applies it.
#[derive(Clone)]
pub(super) struct Entry {
    pub(super) shard: Option<u32>,
    pub(super) lsn: u64,
    at: u64,
    write: ShardWrite,
    ops: Vec<Op>,
}

/// The other nodes as the node that leads everything sees them: what it
/// proposes is applied by it at once, and kept for the others.
#[derive(Default)]
pub(super) struct Keeps {
    db: parking_lot::Mutex<Weak<Database>>,
    entries: parking_lot::Mutex<Vec<Entry>>,
}

impl Keeps {
    pub(super) fn entries(&self) -> Vec<Entry> {
        self.entries.lock().clone()
    }

    /// The node leads on, started again.
    pub(super) fn goes_on_with(&self, db: &Arc<Database>) {
        *self.db.lock() = Arc::downgrade(db);
    }
}

impl Remote for Keeps {
    fn execute_as(&self, _: &str, shard: Option<u32>, ops: Vec<Op>, holder: &Holder) -> Result<RemoteExecuted> {
        let db = self.db.lock().upgrade().unwrap();
        let (write, accepted, ops) = match shard {
            Some(s) => {
                let (write, accepted) = db.prepare_shard(s, &ops, holder)?;
                (write, Some(accepted), ops)
            }
            None => (ShardWrite::default(), None, db.prepare_catalog(ops)?),
        };
        // (One at a time, as a group's log takes them.)
        let mut entries = self.entries.lock();
        let (lsn, at) = (db.applied_lsn(shard) + 1, now_ms() * 1000);
        entries.push(Entry { shard, lsn, at, write: write.clone(), ops: ops.clone() });
        let applied = match shard {
            Some(s) => db.apply_shard_entry(s, lsn, at, &write, &ops)?,
            None => db.apply_catalog_entry(lsn, at, &ops)?,
        };
        drop(accepted);
        applied.map(|lsn| RemoteExecuted { lsn, catalog_lsn: if shard.is_some() { write.catalog_lsn } else { lsn } })
    }
    lone_node!();
}

/// A node with every shard, or as it was closed.
pub(super) fn node(dir: &Path) -> Arc<Database> {
    let mut c = DatabaseConfig::in_dir("D", dir);
    // (A hold that a test takes away is taken away: none runs out for a machine
    // that stands still for longer than a lease.)
    c.engine.lock_lease_seconds = 600;
    c.storage.sync_mode = SyncMode::Never;
    c.sharding.shards = 2;
    c.sharding.role = role();
    let db = Database::open(c).unwrap();
    all_here(&db);
    db
}

/// The node that leads everything, with cubes Sales (shard 0) and Costs
/// (shard 1) of Region (North, South, East) and Measure (Units).
pub(super) fn leader(dir: &Path) -> (Arc<Database>, Arc<Keeps>) {
    let db = node(dir);
    let keeps = Arc::new(Keeps { db: parking_lot::Mutex::new(Arc::downgrade(&db)), ..Default::default() });
    db.set_remote(keeps.clone());
    let mut first = vec![Op::CreateDimension { name: "Region".into() }];
    first.extend(["North", "South", "East"].map(|r| add("Region", r)));
    first.extend([Op::CreateDimension { name: "Measure".into() }, add("Measure", "Units")]);
    db.execute(first).unwrap();
    for (cube, shard) in [("Sales", 0), ("Costs", 1)] {
        let dimensions = vec!["Region".into(), "Measure".into()];
        db.execute(vec![
            Op::CreateCube { name: cube.into(), dimensions },
            Op::AssignShard { cube: cube.into(), shard },
        ])
        .unwrap();
    }
    (db, keeps)
}

pub(super) fn cell(db: &Database, cube: &str, region: &str, v: f64) -> Op {
    let coords = coords(&db.model(), cube, &[region, "Units"]);
    Op::WriteCells { cube: cube.into(), cells: vec![CellWrite { coords, value: CellValue::Number(v) }] }
}

/// What a node holds of every cube: its shard and stored cells, and the
/// transactions prepared.
pub(super) fn held(db: &Database) -> String {
    let model = db.model();
    let mut out = Vec::new();
    for c in model.cubes().filter(|c| !c.is_control()) {
        let mut cells: Vec<String> = c
            .stored_cells_page(0, 1000)
            .unwrap()
            .into_iter()
            .filter(|w| w.value != CellValue::Number(0.0))
            .map(|w| format!("{:?}={:?}", w.coords, w.value))
            .collect();
        cells.sort();
        out.push(format!("{} on {}: {}", c.name(), c.shard(), cells.join(" ")));
    }
    out.push(format!("prepared {:?}", model.prepared.keys().collect::<Vec<_>>()));
    out.join("; ")
}

/// The orders a node may apply the entries in, by which of the groups goes
/// ahead where it can: the catalog, the shards, or one drawn each time.
#[derive(Debug, Clone, Copy)]
pub(super) enum Ahead {
    Catalog,
    Shards,
    /// One shard is applied last.
    Behind(u32),
    Drawn(u64),
}

/// A node given the entries in an order of its own, started again after
/// every `restarts` entries (0: never); what it holds at the end.
pub(super) fn applied(dir: &Path, entries: &[Entry], ahead: Ahead, restarts: usize) -> String {
    let mut db = node(dir);
    let mut left: Vec<Vec<&Entry>> =
        [None, Some(0), Some(1)].map(|g| entries.iter().rev().filter(|e| e.shard == g).collect()).into();
    let mut drawn = match ahead {
        Ahead::Drawn(seed) => seed,
        _ => 0,
    };
    let mut n = 0;
    while left.iter().any(|g| !g.is_empty()) {
        let can = |g: usize| -> bool {
            let Some(e) = left[g].last() else { return false };
            match e.shard {
                Some(_) => e.write.catalog_lsn <= db.last_lsn(),
                // (A move waits for the copy.)
                None => e.ops.iter().all(|op| match op {
                    Op::MoveCube { staged, pages, .. } => {
                        db.model().cube(staged).map_or(true, |s| db.applied_lsn(Some(s.shard())) >= *pages)
                    }
                    _ => true,
                }),
            }
        };
        let open: Vec<usize> = (0..3).filter(|g| can(*g)).collect();
        let g = match ahead {
            Ahead::Catalog => open[0],
            Ahead::Shards => open[open.len() - 1],
            Ahead::Behind(s) => *open.iter().find(|g| **g != s as usize + 1).unwrap_or(&open[0]),
            Ahead::Drawn(_) => {
                drawn = drawn.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                open[(drawn >> 33) as usize % open.len()]
            }
        };
        let e = left[g].pop().unwrap();
        // (Refused by one node, an entry is refused by all: compared by what they hold.)
        let _ = match e.shard {
            Some(s) => db.apply_shard_entry(s, e.lsn, e.at, &e.write, &e.ops).unwrap(),
            None => db.apply_catalog_entry(e.lsn, e.at, &e.ops).unwrap(),
        };
        n += 1;
        if restarts > 0 && n % restarts == 0 {
            if n % (2 * restarts) == 0 {
                db.checkpoint().unwrap();
            }
            drop(db);
            db = node(dir);
        }
    }
    held(&db)
}

/// Every node that applies what `script` had a cluster commit ends as the
/// node that led it, in whatever order.
pub(super) fn alike(script: impl FnOnce(&Arc<Database>)) -> String {
    let dir = tempfile::tempdir().unwrap();
    let (db, keeps) = leader(&dir.path().join("leader"));
    script(&db);
    let (want, entries) = (held(&db), keeps.entries());
    let mut wrong = Vec::new();
    let orders = [Ahead::Catalog, Ahead::Shards, Ahead::Behind(0), Ahead::Behind(1)]
        .into_iter()
        .chain((1..=12).map(Ahead::Drawn));
    for (i, ahead) in orders.enumerate() {
        for restarts in [0, 1, 3] {
            let got = applied(&dir.path().join(format!("{i}-{restarts}")), &entries, ahead, restarts);
            if got != want {
                wrong.push(format!("{ahead:?}, started again after {restarts}: {got}"));
            }
        }
    }
    assert!(wrong.is_empty(), "the leader holds {want}\n{}", wrong.join("\n"));
    want
}

/// A cube cleared by a run ends alike on every node, whichever of the
/// catalog's and the shard's entries a node applies first: the cells written
/// before the clear are gone, those written after it stay.
///
/// (The clear was an entry of the catalog, and the cells of the shard's log:
/// a node whose catalog was further than its copy of the shard applied the
/// clear first and then a write from before it. That node kept a cell the
/// others had cleared, for good, and answered with it once it led the shard.
/// Seen once in `runs_clearing_a_cube_while_a_cube_of_another_shard_is_written`.)
#[test]
fn a_cube_cleared_by_a_run_ends_alike_in_every_order() {
    let clear = |cube: &str| Op::ClearCube { cube: cube.into() };
    // The clear alone, with cells of its cube, with another shard's, with a
    // change of the model, and of a cube the run writes before it.
    let last = alike(|db| {
        let run = |ops: Vec<Op>| {
            let mut t = db.begin();
            ops.into_iter().for_each(|op| t.execute(vec![op]).unwrap());
            t.commit().unwrap();
        };
        db.execute(vec![cell(db, "Sales", "East", 5.0)]).unwrap();
        run(vec![clear("Sales")]);
        db.execute(vec![cell(db, "Sales", "North", 1.0)]).unwrap();
        db.execute(vec![cell(db, "Costs", "North", 1.0)]).unwrap();
        run(vec![clear("Sales"), cell(db, "Sales", "South", 2.0)]);
        db.execute(vec![cell(db, "Sales", "East", 3.0)]).unwrap();
        run(vec![cell(db, "Sales", "North", 9.0), clear("Sales"), cell(db, "Costs", "South", 4.0)]);
        db.execute(vec![cell(db, "Costs", "East", 6.0)]).unwrap();
        run(vec![clear("Costs"), add("Region", "West"), cell(db, "Sales", "South", 7.0)]);
        db.execute(vec![cell(db, "Costs", "East", 8.0)]).unwrap();
    });
    assert!(last.contains("Sales on 0: [1, 0]=Number(7.0); Costs on 1: [2, 0]=Number(8.0)"), "{last}");
}

/// A write of several cells, one at a leaf another writer makes a
/// consolidation right after it, or under a lock set right after it: a node
/// that has the change before the write takes the others' cells all the same.
#[test]
fn a_write_before_a_change_of_its_elements_ends_alike_in_every_order() {
    let two = |db: &Database, v: f64| {
        let (mut a, b) = (cell(db, "Sales", "North", v), cell(db, "Sales", "South", v));
        if let (Op::WriteCells { cells, .. }, Op::WriteCells { cells: more, .. }) = (&mut a, b) {
            cells.extend(more);
        }
        a
    };
    let last = alike(|db| {
        db.execute(vec![two(db, 1.0)]).unwrap();
        db.execute(vec![edge("Region", "North", "East")]).unwrap();
        db.execute(vec![cell(db, "Costs", "South", 2.0)]).unwrap();
        db.execute(vec![Op::SetLock {
            target: crate::ops::LockTarget::Cube("Costs".into()),
            owner: Some("ann".into()),
        }])
        .unwrap();
    });
    assert!(last.contains("Sales on 0: [1, 0]=Number(1.0); Costs on 1: [1, 0]=Number(2.0)"), "{last}");
}

/// A run that writes a cube another writer deleted while it ran commits the
/// rest of what it did as one: the cells of the other cubes are prepared at
/// their shards before the catalog takes the change of the model, and go with
/// it. (The catalog's part was committed first, by itself, and then the cells
/// of each shard: where a shard was not reached after that, the run's elements
/// were there without their cells.)
#[test]
fn a_run_beside_the_deletion_of_a_cube_it_wrote_is_committed_as_one() {
    let dir = tempfile::tempdir().unwrap();
    let (db, keeps) = leader(dir.path());
    let mut run = db.begin();
    run.execute(vec![cell(&db, "Sales", "North", 1.0)]).unwrap();
    run.execute(vec![cell(&db, "Costs", "North", 2.0)]).unwrap();
    run.execute(vec![add("Region", "West")]).unwrap();
    // (By a writer that did not wait for the run, as its hold had lapsed.)
    let before = keeps.entries().len();
    db.execute(vec![Op::DeleteCube { name: "Costs".into() }]).unwrap();
    run.commit().unwrap();
    assert_eq!((units(&db, "North"), db.model().cube("Costs").is_ok()), (1.0, false));
    let kinds: Vec<String> = keeps.entries()[before + 1..]
        .iter()
        .map(|e| format!("{:?} {}", e.shard, e.ops.iter().map(|o| format!("{o:?}")).collect::<String>()))
        .collect();
    assert!(
        kinds.len() == 3
            && kinds[0].starts_with("Some(0) PrepareTx")
            && kinds[1].contains("West")
            && kinds[1].contains("DecideTx")
            && kinds[2].starts_with("Some(0) CommitTx"),
        "{kinds:#?}"
    );
}
