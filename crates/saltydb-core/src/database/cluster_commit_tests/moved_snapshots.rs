//! Snapshots of a shard a cube is moved to, given to a node whose catalog is
//! further than they are.

use super::*;

/// A shard's or the catalog's entry (`None`), as every node applies it.
struct Entry {
    shard: Option<u32>,
    lsn: u64,
    /// When it was made: the cubes it makes are known by it.
    at: u64,
    write: ShardWrite,
    ops: Vec<Op>,
}

/// A node's database that leads everything, with the entries it applied.
struct Source {
    db: Arc<Database>,
    entries: Vec<Entry>,
}

/// An image of the catalog, or a snapshot of shard 1 with its files.
struct Taken {
    lsn: u64,
    catalog_lsn: u64,
    image: Vec<u8>,
    dir: std::path::PathBuf,
    /// The entries applied by then.
    after: usize,
}

impl Source {
    fn entry(&mut self, shard: Option<u32>, ops: Vec<Op>) -> u64 {
        let (db, at) = (&self.db, now_ms() * 1000);
        let (lsn, write, ops) = match shard {
            None => {
                let ops = db.prepare_catalog(ops).unwrap();
                let lsn = db.last_lsn() + 1;
                db.apply_catalog_entry(lsn, at, &ops).unwrap().unwrap();
                (lsn, ShardWrite::default(), ops)
            }
            Some(s) => {
                let (write, accepted) = db.prepare_shard(s, &ops, &Holder::default()).unwrap();
                let lsn = db.applied_lsn(Some(s)) + 1;
                db.apply_shard_entry(s, lsn, at, &write, &ops).unwrap().unwrap();
                drop(accepted);
                (lsn, write, ops)
            }
        };
        self.entries.push(Entry { shard, lsn, at, write, ops });
        lsn
    }

    fn write(&mut self, cube: &str, cells: &[(&str, f64)]) -> u64 {
        let model = self.db.model();
        let shard = model.cube(cube).unwrap().shard();
        let cells = cells
            .iter()
            .map(|(r, v)| CellWrite { coords: coords(&model, cube, &[r, "Units"]), value: CellValue::Number(*v) })
            .collect();
        self.entry(Some(shard), vec![Op::WriteCells { cube: cube.into(), cells }])
    }

    /// The steps of a move (see `Database::move_cube`), the copy a record a
    /// cell. `switched`: after the switch, with the staging cube there still.
    fn move_sales(&mut self, to: u32, switched: impl FnOnce(&mut Source), mut between: impl FnMut(&Source)) {
        let staged = format!("{MOVING_PREFIX}Sales");
        let dimensions = vec!["Region".into(), "Measure".into()];
        self.entry(
            None,
            vec![
                Op::CreateCube { name: staged.clone(), dimensions },
                Op::AssignShard { cube: staged.clone(), shard: to },
            ],
        );
        let mut pages = 0;
        for r in REGIONS {
            let v = units(&self.db, r);
            if v != 0.0 {
                pages = self.write(&staged, &[(r, v)]);
                between(self);
            }
        }
        self.entry(None, vec![Op::MoveCube { cube: "Sales".into(), staged: staged.clone(), pages, made_ms: None }]);
        between(self);
        switched(self);
        between(self);
        self.entry(None, vec![Op::DeleteCube { name: staged }]);
        between(self);
    }

    fn snapshot(&self, root: &Path, n: usize) -> Taken {
        let dir = root.join(format!("snapshot{n}"));
        std::fs::create_dir_all(&dir).unwrap();
        let catalog_lsn = self.db.last_lsn();
        let lsn = self.db.write_shard_snapshot(1, &dir.join("manifest"), &dir.join("parts")).unwrap();
        Taken { lsn, catalog_lsn, image: Vec::new(), dir, after: self.entries.len() }
    }

    fn image(&self) -> Taken {
        let (lsn, image) = self.db.write_catalog_image(Vec::new()).unwrap();
        Taken { lsn, catalog_lsn: lsn, image, dir: Default::default(), after: self.entries.len() }
    }
}

/// (Centre is copied first, and never written after.)
const REGIONS: [&str; 5] = ["Centre", "North", "South", "East", "West"];

fn cells(db: &Database) -> [f64; 5] {
    REGIONS.map(|r| units(db, r))
}

/// The database of a node with nothing in it, or as it was closed.
fn node(dir: &Path) -> Arc<Database> {
    let mut c = DatabaseConfig::in_dir("D", dir);
    c.storage.sync_mode = SyncMode::Never;
    c.sharding.shards = 2;
    c.sharding.role = role();
    let db = Database::open(c).unwrap();
    all_here(&db);
    db.set_remote(Arc::new(OneNode { db: parking_lot::Mutex::new(Arc::downgrade(&db)) }));
    db
}

/// A node that is given an image of the catalog and a snapshot of a shard,
/// of whatever two moments, has the shard's cells once it applied the
/// entries after them: also with a snapshot taken as a cube was being moved
/// to the shard, which has the copy's cells under the staging cube's name
/// only, or of an earlier stay of the cube on the shard; with the staging
/// cube still there or gone; and started again in between.
///
/// (The staging cube's cells were dropped where the catalog no longer had
/// it: the node lacked the moved cells for good. Seen in
/// `a_replica_given_a_catalog_image_after_a_missed_move_has_the_moved_cells`
/// as `cells [10.0, 0.0, 0.0, 4.0]`, on a busy machine. And the cells of the
/// earlier stay came back that had been cleared while the cube was away.)
#[test]
fn a_snapshot_from_before_a_move_ended_brings_the_moved_cells() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut s = Source { db: node(&root.join("source")), entries: Vec::new() };
    let mut first = vec![Op::CreateDimension { name: "Region".into() }];
    first.extend(REGIONS.map(|r| add("Region", r)));
    first.extend([Op::CreateDimension { name: "Measure".into() }, add("Measure", "Units")]);
    s.entry(None, first);
    let dimensions = vec!["Region".into(), "Measure".into()];
    s.entry(
        None,
        vec![Op::CreateCube { name: "Sales".into(), dimensions }, Op::AssignShard { cube: "Sales".into(), shard: 1 }],
    );
    let (mut snapshots, mut images): (Vec<Taken>, Vec<Taken>) = Default::default();
    // The first stay on shard 1; on shard 0 South is cleared.
    s.write("Sales", &[("Centre", 4.0), ("North", 1.0), ("South", 2.0), ("West", 6.0)]);
    snapshots.push(s.snapshot(root, 0));
    s.move_sales(0, |_| (), |_| ());
    snapshots.push(s.snapshot(root, 1));
    s.write("Sales", &[("South", 0.0), ("East", 3.0)]);
    // (Started again from a checkpoint after the switch, a node has the staging cube's cells
    // and the cube's apart: a write of then is in the cube's only.)
    let switched = |s: &mut Source| {
        s.db.checkpoint().unwrap();
        let empty = node(&root.join("empty"));
        drop(std::mem::replace(&mut s.db, empty));
        s.db = node(&root.join("source"));
        s.write("Sales", &[("East", 5.0)]);
    };
    s.move_sales(1, switched, |s| {
        snapshots.push(s.snapshot(root, snapshots.len()));
        images.push(s.image());
    });
    s.write("Sales", &[("North", 10.0), ("West", 0.0)]);
    snapshots.push(s.snapshot(root, snapshots.len()));
    s.entry(None, vec![Op::CreateDimension { name: "Last".into() }]);
    images.push(s.image());
    let expected = [4.0, 10.0, 0.0, 5.0, 0.0];
    assert_eq!(cells(&s.db), expected);
    // Four records of the copy, the switch, a write, the removal, a write.
    assert_eq!((snapshots.len(), images.len()), (2 + 7 + 1, 7 + 1));

    let mut wrong = Vec::new();
    for (i, image) in images.iter().enumerate() {
        // (One the leader has: from no later than the image's catalog, or
        // the install waits for it.)
        for (n, snapshot) in snapshots.iter().enumerate().filter(|(_, s)| s.catalog_lsn <= image.lsn) {
            for restarted in [false, true] {
                let at = root.join(format!("replica{i}-{n}-{restarted}"));
                let parts = at.join("received");
                let mut db = node(&at);
                let again = |db: Arc<Database>| match restarted {
                    true => {
                        drop(db);
                        node(&at)
                    }
                    false => db,
                };
                db.install_catalog_image(image.lsn, &image.image[..]).unwrap();
                db = again(db);
                std::fs::create_dir_all(&parts).unwrap();
                for f in std::fs::read_dir(snapshot.dir.join("parts")).into_iter().flatten().flatten() {
                    std::fs::copy(f.path(), parts.join(f.file_name())).unwrap();
                }
                db.install_shard_snapshot(1, snapshot.lsn, &snapshot.dir.join("manifest"), &parts).unwrap();
                db = again(db);
                let from = image.after.min(snapshot.after);
                for e in &s.entries[from..] {
                    let applied = match e.shard {
                        None if e.lsn > image.lsn => db.apply_catalog_entry(e.lsn, e.at, &e.ops),
                        Some(1) if e.lsn > snapshot.lsn => db.apply_shard_entry(1, e.lsn, e.at, &e.write, &e.ops),
                        _ => continue,
                    };
                    applied.unwrap().unwrap();
                }
                db = again(db);
                let got = cells(&db);
                if got != expected {
                    wrong.push(format!(
                        "image {i} (LSN {}), snapshot {n} (LSN {}, catalog {}), restarted {restarted}: {got:?}",
                        image.lsn, snapshot.lsn, snapshot.catalog_lsn
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "cells other than {expected:?}:\n{}", wrong.join("\n"));
}

/// A node that stops at any moment of the install of an image of the catalog
/// (killed, or shut down before the checkpoint after it), as a shard's
/// entries that waited for that catalog are applied, opens again and has
/// every cell once the image is given it anew.
///
/// (The image was in the log's position and in what readers saw before the
/// checkpoint that kept it. A shard's entries applied by then were kept in
/// the shard's log, and the catalog they are of was not: started again, the
/// node had the cube on the shard it had been moved from, with the cells
/// written since. Seen in
/// `a_replica_given_a_catalog_image_after_a_missed_move_has_the_moved_cells`,
/// "left: 0, right: 1". Given the image again, it had none of the cells, and
/// for good: the shard's log had been applied. With a cell of a cube made
/// in what it had missed, it did not open any more.)
#[test]
fn a_node_stopped_as_it_installs_an_image_of_the_catalog_keeps_every_cell() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut wrong = Vec::new();
    // With a cube made and written meanwhile, or without.
    for later in [false, true] {
        let root = root.join(format!("{later}"));
        let mut s = Source { db: node(&root.join("source")), entries: Vec::new() };
        let mut first = vec![Op::CreateDimension { name: "Region".into() }];
        first.extend(REGIONS.map(|r| add("Region", r)));
        first.push(add("Region", "Gone"));
        first.extend([Op::CreateDimension { name: "Measure".into() }, add("Measure", "Units")]);
        s.entry(None, first);
        let made = |cube: &str, shard: u32| {
            let dimensions = vec!["Region".into(), "Measure".into()];
            vec![Op::CreateCube { name: cube.into(), dimensions }, Op::AssignShard { cube: cube.into(), shard }]
        };
        s.entry(None, made("Sales", 0));
        s.write("Sales", &[("Centre", 4.0), ("North", 1.0), ("South", 2.0), ("West", 6.0)]);
        // (A cube that stays where it is, with a cell of an element that goes.)
        s.entry(None, made("Still", 0));
        s.write("Still", &[("North", 8.0), ("Gone", 9.0)]);
        let known = s.entries.len();
        let hierarchy = String::new();
        s.entry(None, vec![Op::DeleteElement { dimension: "Region".into(), hierarchy, name: "Gone".into() }]);
        s.move_sales(1, |_| (), |_| ());
        s.write("Sales", &[("North", 10.0), ("South", 0.0), ("East", 3.0)]);
        if later {
            s.entry(None, made("Later", 1));
            s.write("Later", &[("North", 7.0)]);
        }
        let image = s.image();
        let has = |db: &Database| {
            let model = db.model();
            let later =
                later.then(|| model.read_cell(model.cube("Later")?, &coords(&model, "Later", &["North", "Units"])));
            let still = model.cube("Still").unwrap().stored_cells().0;
            (model.cube("Sales").unwrap().shard(), cells(db), still, later.map(|v| v.unwrap()))
        };
        let expected = (1, [4.0, 10.0, 0.0, 3.0, 6.0], 1, later.then_some(CellValue::Number(7.0)));
        assert_eq!(has(&s.db), expected);

        // What the node had before, then the image, the shard's entries
        // applied beside it as far as they go.
        let data = root.join("replica");
        let db = node(&data);
        let apply = |db: &Database, entries: &[Entry]| {
            for e in entries {
                match e.shard {
                    None => db.apply_catalog_entry(e.lsn, e.at, &e.ops).unwrap().unwrap(),
                    Some(s) => db.apply_shard_entry(s, e.lsn, e.at, &e.write, &e.ops).unwrap().unwrap(),
                };
            }
        };
        apply(&db, &s.entries[..known]);
        assert_eq!(cells(&db), [4.0, 1.0, 2.0, 0.0, 6.0]);
        db.checkpoint().unwrap();
        let of_shard = |s: &Source| s.entries.iter().enumerate().filter(|(_, e)| e.shard == Some(1)).count();
        assert!(of_shard(&s) > 4);
        let applied = std::sync::atomic::AtomicBool::new(false);
        let stops: std::rc::Rc<std::cell::RefCell<Vec<(String, std::path::PathBuf)>>> = Default::default();
        std::thread::scope(|t| {
            t.spawn(|| {
                for e in s.entries[known..].iter().filter(|e| e.shard == Some(1)) {
                    // (The last names the newest catalog of them all: those
                    // before wait for it too, as where one group's log is
                    // read long after the other's.)
                    db.wait_catalog(image.lsn, Duration::from_secs(60)).unwrap();
                    db.apply_shard_entry(1, e.lsn, e.at, &e.write, &e.ops).unwrap().unwrap();
                }
                applied.store(true, Ordering::Release);
            });
            let _unhooked = super::super::storage_state_tests::Unhooked;
            let (seen, data, crashes) = (stops.clone(), data.clone(), root.join("stops"));
            let last = s.entries.iter().rev().find(|e| e.shard == Some(1)).unwrap().lsn;
            let replica = db.clone();
            crate::checkpoint::AT_STEP.with(|h| {
                *h.borrow_mut() = Some(Box::new(move |what: &str| {
                    // (A moment for the entries that can be applied by now.)
                    let until = std::time::Instant::now() + Duration::from_millis(100);
                    while replica.applied_lsn(Some(1)) < last && std::time::Instant::now() < until {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    let to = crashes.join(seen.borrow().len().to_string());
                    super::super::storage_state_tests::copy_dir(&data, &to);
                    seen.borrow_mut().push((what.to_string(), to));
                }));
            });
            db.install_catalog_image(image.lsn, &image.image[..]).unwrap();
        });
        assert!(applied.load(Ordering::Acquire));
        assert_eq!(has(&db), expected);
        stops.borrow_mut().push(("installed".into(), data.clone()));
        drop(db);

        for (what, at) in stops.borrow().iter() {
            let what = format!("later {later}, stopped after {what:?} ({})", at.file_name().unwrap().to_string_lossy());
            let mut c = DatabaseConfig::in_dir("D", at);
            c.sharding.shards = 2;
            c.sharding.role = role();
            if let Err(e) = Database::open(c) {
                wrong.push(format!("{what}: {e}"));
                continue;
            }
            let db = node(at);
            // Whole as it was before, or as the image has it: no cells of
            // one under the catalog of the other.
            let (shard, now) = (db.model().cube("Sales").unwrap().shard(), cells(&db));
            let still = db.model().cube("Still").unwrap().stored_cells().0;
            if (shard == 0 && now != [4.0, 1.0, 2.0, 0.0, 6.0]) || still != 2 - shard as usize {
                wrong.push(format!("{what}: on shard {shard} with {now:?}, {still} cells in the other cube"));
            }
            if db.last_lsn() < image.lsn {
                db.install_catalog_image(image.lsn, &image.image[..]).unwrap();
            }
            let done = db.applied_lsn(Some(1));
            for e in s.entries.iter().filter(|e| e.shard == Some(1) && e.lsn > done) {
                db.apply_shard_entry(1, e.lsn, e.at, &e.write, &e.ops).unwrap().unwrap();
            }
            if has(&db) != expected {
                wrong.push(format!("{what}: {:?} once caught up", has(&db)));
            }
        }
        assert!(stops.borrow().len() > 5, "{:?}", stops.borrow());
    }
    assert!(wrong.is_empty(), "cells lost, or a database that does not open:\n{}", wrong.join("\n"));
}
