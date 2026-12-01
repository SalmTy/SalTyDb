//! Multi-shard storage: placement, per-shard logs, merged recovery and
//! checkpoints.

use saltydb_core::config::{ExecutorMode, SyncMode};
use saltydb_core::{CellWrite, Database, DatabaseConfig, ElementSpec, ElementType, Op};

fn cfg(dir: &std::path::Path, shards: u32) -> DatabaseConfig {
    let mut c = DatabaseConfig::in_dir("Shards", dir);
    c.storage.sync_mode = SyncMode::Never;
    c.sharding.shards = shards;
    // Run shard work on dedicated threads even on single-node machines.
    c.sharding.executors = ExecutorMode::Dedicated;
    c.sharding.threads_per_shard = 2;
    c
}

fn add(dim: &str, name: &str) -> Op {
    Op::AddElement {
        dimension: dim.into(),
        hierarchy: String::new(),
        name: name.into(),
        element_type: ElementType::Numeric,
    }
}

/// Dimensions A(a1..a3) and B(b1..b3); cubes C0..C{n-1} over (A, B).
fn build(db: &Database, cubes: usize) {
    let mut ops = vec![Op::CreateDimension { name: "A".into() }, Op::CreateDimension { name: "B".into() }];
    for i in 1..=3 {
        ops.push(add("A", &format!("a{i}")));
        ops.push(add("B", &format!("b{i}")));
    }
    for c in 0..cubes {
        ops.push(Op::CreateCube { name: format!("C{c}"), dimensions: vec!["A".into(), "B".into()] });
    }
    db.execute(ops).unwrap();
}

fn at(a: &str, b: &str) -> Vec<ElementSpec> {
    vec![a.into(), b.into()]
}

fn get(db: &Database, cube: &str, a: &str, b: &str) -> f64 {
    db.read_cell(cube, &at(a, b)).unwrap().as_number().unwrap()
}

fn shard_of(db: &Database, cube: &str) -> u32 {
    db.model().cube(cube).unwrap().shard()
}

#[test]
fn new_cubes_spread_over_shards() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(cfg(dir.path(), 3)).unwrap();
    assert_eq!(db.shard_count(), 3);
    build(&db, 6);
    let mut per_shard = [0; 3];
    for c in 0..6 {
        per_shard[shard_of(&db, &format!("C{c}")) as usize] += 1;
    }
    assert_eq!(per_shard, [2, 2, 2]);
    let info = db.shard_info();
    assert_eq!(info.len(), 3);
    assert!(info.iter().all(|s| s.cubes.len() == 2));
}

#[test]
fn single_shard_writes_go_to_shard_logs_and_recover() {
    let dir = tempfile::tempdir().unwrap();
    {
        let db = Database::open(cfg(dir.path(), 2)).unwrap();
        build(&db, 2);
        assert_ne!(shard_of(&db, "C0"), shard_of(&db, "C1"));
        db.write_cell("C0", &at("a1", "b1"), 1.0).unwrap();
        db.write_cell("C1", &at("a2", "b2"), 2.0).unwrap();
        db.write_cell("C0", &at("a1", "b1"), 3.0).unwrap();
        let catalog = db.last_lsn();
        assert_eq!(catalog, 1, "cell writes do not touch the catalog log");
        db.shutdown().unwrap();
    }
    assert!(dir.path().join("shards").join("0").is_dir());
    assert!(dir.path().join("shards").join("1").is_dir());
    let db = Database::open(cfg(dir.path(), 2)).unwrap();
    assert_eq!(get(&db, "C0", "a1", "b1"), 3.0);
    assert_eq!(get(&db, "C1", "a2", "b2"), 2.0);
    assert_eq!(shard_of(&db, "C0"), 0);
    assert_eq!(shard_of(&db, "C1"), 1);
}

#[test]
fn cross_shard_transaction_is_atomic_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    {
        let db = Database::open(cfg(dir.path(), 2)).unwrap();
        build(&db, 2);
        let m = db.model();
        let ids = |cube: &str| m.resolve(m.cube(cube).unwrap(), &at("a3", "b3")).unwrap();
        let ops = vec![
            Op::WriteCells { cube: "C0".into(), cells: vec![CellWrite { coords: ids("C0"), value: 5.0.into() }] },
            Op::WriteCells { cube: "C1".into(), cells: vec![CellWrite { coords: ids("C1"), value: 6.0.into() }] },
        ];
        let lsn = db.execute(ops).unwrap();
        assert_eq!(lsn, 2, "cross-shard transactions are catalog records");
        // A failing cross-shard transaction applies nothing.
        let bad = vec![
            Op::WriteCells { cube: "C0".into(), cells: vec![CellWrite { coords: ids("C0"), value: 9.0.into() }] },
            Op::WriteCells { cube: "C1".into(), cells: vec![CellWrite { coords: vec![0], value: 9.0.into() }] },
        ];
        assert!(db.execute(bad).is_err());
        assert_eq!(get(&db, "C0", "a3", "b3"), 5.0);
        db.shutdown().unwrap();
    }
    let db = Database::open(cfg(dir.path(), 2)).unwrap();
    assert_eq!(get(&db, "C0", "a3", "b3"), 5.0);
    assert_eq!(get(&db, "C1", "a3", "b3"), 6.0);
}

#[test]
fn recovery_orders_shard_writes_around_model_changes() {
    // Write, delete the cube, recreate it under the same name, write again:
    // replay must apply the first write before the delete (catalog), and
    // the last write after the re-create.
    let dir = tempfile::tempdir().unwrap();
    {
        let db = Database::open(cfg(dir.path(), 2)).unwrap();
        build(&db, 1);
        db.write_cell("C0", &at("a1", "b1"), 1.0).unwrap();
        db.write_cell("C0", &at("a2", "b1"), 7.0).unwrap();
        db.execute(vec![Op::DeleteCube { name: "C0".into() }]).unwrap();
        db.execute(vec![Op::CreateCube { name: "C0".into(), dimensions: vec!["A".into(), "B".into()] }]).unwrap();
        db.write_cell("C0", &at("a1", "b1"), 2.0).unwrap();
        // Deleting an element purges its cells; a later write re-adds one.
        db.execute(vec![Op::DeleteElement { dimension: "A".into(), hierarchy: String::new(), name: "a3".into() }])
            .unwrap();
        db.execute(vec![add("A", "a3")]).unwrap();
        db.write_cell("C0", &at("a3", "b2"), 4.0).unwrap();
        db.shutdown().unwrap();
    }
    let db = Database::open(cfg(dir.path(), 2)).unwrap();
    assert_eq!(get(&db, "C0", "a1", "b1"), 2.0);
    assert_eq!(get(&db, "C0", "a2", "b1"), 0.0);
    assert_eq!(get(&db, "C0", "a3", "b2"), 4.0);
}

#[test]
fn checkpoint_covers_shards_and_tails_replay() {
    let dir = tempfile::tempdir().unwrap();
    {
        let db = Database::open(cfg(dir.path(), 2)).unwrap();
        build(&db, 2);
        db.write_cell("C0", &at("a1", "b1"), 1.0).unwrap();
        db.write_cell("C1", &at("a1", "b1"), 10.0).unwrap();
        db.checkpoint().unwrap();
        db.write_cell("C0", &at("a2", "b2"), 2.0).unwrap();
        db.write_cell("C1", &at("a1", "b1"), 11.0).unwrap();
        db.execute(vec![Op::CreateCube { name: "C2".into(), dimensions: vec!["A".into(), "B".into()] }]).unwrap();
        db.write_cell("C2", &at("a3", "b3"), 3.0).unwrap();
        db.shutdown().unwrap();
    }
    let db = Database::open(cfg(dir.path(), 2)).unwrap();
    assert_eq!(get(&db, "C0", "a1", "b1"), 1.0);
    assert_eq!(get(&db, "C0", "a2", "b2"), 2.0);
    assert_eq!(get(&db, "C1", "a1", "b1"), 11.0);
    assert_eq!(get(&db, "C2", "a3", "b3"), 3.0);
    let before = (shard_of(&db, "C0"), shard_of(&db, "C1"), shard_of(&db, "C2"));
    // A second checkpoint plus reopen keeps placement and data.
    db.checkpoint().unwrap();
    db.write_cell("C2", &at("a1", "b1"), 5.0).unwrap();
    drop(db);
    let db = Database::open(cfg(dir.path(), 2)).unwrap();
    assert_eq!((shard_of(&db, "C0"), shard_of(&db, "C1"), shard_of(&db, "C2")), before);
    assert_eq!(get(&db, "C2", "a1", "b1"), 5.0);
    assert_eq!(get(&db, "C1", "a1", "b1"), 11.0);
}

#[test]
fn cubes_with_data_cannot_move() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(cfg(dir.path(), 2)).unwrap();
    build(&db, 1);
    let from = shard_of(&db, "C0");
    db.execute(vec![Op::AssignShard { cube: "C0".into(), shard: 1 - from }]).unwrap();
    assert_eq!(shard_of(&db, "C0"), 1 - from, "empty cubes may be re-placed");
    db.write_cell("C0", &at("a1", "b1"), 1.0).unwrap();
    assert!(db.execute(vec![Op::AssignShard { cube: "C0".into(), shard: from }]).is_err());
}

#[test]
fn shard_count_changes_keep_existing_placement() {
    let dir = tempfile::tempdir().unwrap();
    {
        let db = Database::open(cfg(dir.path(), 3)).unwrap();
        build(&db, 3);
        db.write_cell("C2", &at("a1", "b1"), 8.0).unwrap();
        db.shutdown().unwrap();
    }
    let db = Database::open(cfg(dir.path(), 1)).unwrap();
    assert_eq!(shard_of(&db, "C2"), 2, "placement is logged, not recomputed");
    assert_eq!(get(&db, "C2", "a1", "b1"), 8.0);
    db.write_cell("C2", &at("a1", "b1"), 9.0).unwrap();
    db.execute(vec![Op::CreateCube { name: "New".into(), dimensions: vec!["A".into(), "B".into()] }]).unwrap();
    assert_eq!(shard_of(&db, "New"), 0);
}

/// A cube is read for a move page by page: the pages in turn are the
/// cube's cells, each once (numbers, then strings), whatever the page
/// size; a page asked for out of turn is the same page as in turn.
#[test]
fn pages_of_a_cube_are_its_cells_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(cfg(dir.path(), 2)).unwrap();
    let mut ops = vec![Op::CreateDimension { name: "Row".into() }, Op::CreateDimension { name: "Col".into() }];
    for i in 0..40 {
        ops.push(add("Row", &format!("r{i}")));
    }
    for i in 0..5 {
        ops.push(add("Col", &format!("c{i}")));
    }
    ops.push(Op::AddElement {
        dimension: "Col".into(),
        hierarchy: String::new(),
        name: "note".into(),
        element_type: ElementType::String,
    });
    ops.push(Op::CreateCube { name: "Paged".into(), dimensions: vec!["Row".into(), "Col".into()] });
    db.execute(ops).unwrap();
    let mut written = 0usize;
    for r in 0..40 {
        for c in 0..5 {
            if (r * 7 + c) % 3 != 0 {
                db.write_cell("Paged", &at(&format!("r{r}"), &format!("c{c}")), f64::from(r * 10 + c)).unwrap();
                written += 1;
            }
        }
        if r % 4 == 0 {
            db.write_cell("Paged", &at(&format!("r{r}"), "note"), format!("n{r}")).unwrap();
            written += 1;
        }
    }
    let model = db.model();
    let cube = model.cube("Paged").unwrap();
    let all = cube.stored_cells_page(0, 1_000_000).unwrap();
    assert_eq!(all.len(), written);
    assert!(cube.stored_cells_page(all.len(), 1_000_000).unwrap().is_empty());
    let key = |w: &CellWrite| (w.coords.clone(), format!("{:?}", w.value));
    for limit in [1usize, 7, 64, written, written + 1] {
        let (mut got, mut start) = (Vec::new(), 0);
        loop {
            let page = cube.stored_cells_page(start, limit).unwrap();
            if page.is_empty() {
                break;
            }
            assert!(page.len() <= limit);
            start += page.len();
            got.extend(page);
        }
        assert_eq!(
            got.iter().map(key).collect::<Vec<_>>(),
            all.iter().map(key).collect::<Vec<_>>(),
            "pages of {limit}"
        );
    }
    // Out of turn: a page again, a page ahead, and a scan left half read.
    let third = cube.stored_cells_page(14, 7).unwrap();
    assert_eq!(third.iter().map(key).collect::<Vec<_>>(), all[14..21].iter().map(key).collect::<Vec<_>>());
    let again = cube.stored_cells_page(14, 7).unwrap();
    assert_eq!(again.iter().map(key).collect::<Vec<_>>(), all[14..21].iter().map(key).collect::<Vec<_>>());
    let first = cube.stored_cells_page(0, 5).unwrap();
    assert_eq!(first.iter().map(key).collect::<Vec<_>>(), all[..5].iter().map(key).collect::<Vec<_>>());
    assert!(cube.stored_cells_page(written + 10, 5).unwrap().is_empty());
}
