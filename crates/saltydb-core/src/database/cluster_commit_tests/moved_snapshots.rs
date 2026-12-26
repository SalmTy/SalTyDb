//! Snapshots of a shard a cube is moved to, given to a node whose catalog is
//! further than they are.

use super::*;

/// A shard's or the catalog's entry (`None`), as every node applies it.
struct Entry {
    shard: Option<u32>,
    lsn: u64,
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
        let db = &self.db;
        let (lsn, write, ops) = match shard {
            None => {
                let ops = db.prepare_catalog(ops).unwrap();
                let lsn = db.last_lsn() + 1;
                db.apply_catalog_entry(lsn, now_ms() * 1000, &ops).unwrap().unwrap();
                (lsn, ShardWrite::default(), ops)
            }
            Some(s) => {
                let (write, accepted) = db.prepare_shard(s, &ops, &Holder::default()).unwrap();
                let lsn = db.applied_lsn(Some(s)) + 1;
                db.apply_shard_entry(s, lsn, now_ms() * 1000, &write, &ops).unwrap().unwrap();
                drop(accepted);
                (lsn, write, ops)
            }
        };
        self.entries.push(Entry { shard, lsn, write, ops });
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
        self.entry(None, vec![Op::MoveCube { cube: "Sales".into(), staged: staged.clone(), pages }]);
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
                        None if e.lsn > image.lsn => db.apply_catalog_entry(e.lsn, now_ms() * 1000, &e.ops),
                        Some(1) if e.lsn > snapshot.lsn => {
                            db.apply_shard_entry(1, e.lsn, now_ms() * 1000, &e.write, &e.ops)
                        }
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
