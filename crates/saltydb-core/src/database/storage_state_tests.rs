//! The data folder in the states a stop, a crash or damage leaves it in,
//! opened: a crash after every step of writing a checkpoint, a backup or
//! a shard snapshot, and of installing one (the files copied as they
//! stand at each step, files being written also cut short as a power cut
//! leaves them); every combination of checkpoints, run files and the list
//! of run files no checkpoint names; a checkpoint's run and filter files
//! and a shard snapshot's manifest and parts damaged; the backup folder
//! after a crash; two-phase transactions at every step with a checkpoint
//! after any of them. Each opens as the last durable
//! state, at two opens in a row, and goes on (a write and a checkpoint
//! after it are there at the next open); or it is refused, the folder left
//! as it was. The cube `Shared` keys its runs under element orders two of
//! its positions share and two left in stored order (one table each,
//! written once in its layout frame and referred to from the same frame:
//! the shape 0.9.0-beta.24 and beta.25 wrote and their reader refused).

use super::*;
use crate::ops::NamedCells;
use std::cell::RefCell;
use std::rc::Rc;

fn config(dir: &Path) -> DatabaseConfig {
    let mut c = DatabaseConfig::in_dir("States", dir);
    c.storage.sync_mode = SyncMode::Never;
    c.storage.checkpoint_after_log_bytes = 0;
    c.sharding.shards = 2;
    c.sharding.executors = ExecutorMode::Inline;
    c
}

/// Leaves a dimension of `A`, `B` and `C` has (under `All`).
const SIDE: usize = 40;

/// Dimensions A, B, C (40 leaves under All each) and D (three leaves and
/// a text element `note`); cubes Shared (A, B, C, D) and Plain (A, B).
fn build(db: &Database) {
    let mut ops = Vec::new();
    let add = |d: &str, name: String, element_type| Op::AddElement {
        dimension: d.into(),
        hierarchy: String::new(),
        name,
        element_type,
    };
    for d in ["A", "B", "C"] {
        ops.push(Op::CreateDimension { name: d.into() });
        ops.push(add(d, "All".into(), ElementType::Consolidated));
        for i in 0..SIDE {
            ops.push(add(d, format!("{}{i}", d.to_lowercase()), ElementType::Numeric));
            ops.push(Op::AddEdge {
                dimension: d.into(),
                hierarchy: String::new(),
                parent: "All".into(),
                child: format!("{}{i}", d.to_lowercase()),
                weight: 1.0,
            });
        }
    }
    ops.push(Op::CreateDimension { name: "D".into() });
    for i in 0..3 {
        ops.push(add("D", format!("d{i}"), ElementType::Numeric));
    }
    ops.push(add("D", "note".into(), ElementType::String));
    ops.push(Op::CreateCube {
        name: "Shared".into(),
        dimensions: vec!["A".into(), "B".into(), "C".into(), "D".into()],
    });
    ops.push(Op::CreateCube { name: "Plain".into(), dimensions: vec!["A".into(), "B".into()] });
    db.execute(ops).unwrap();
}

/// A seeded generator (xorshift).
struct Gen(u64);

impl Gen {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

fn ids(db: &Database, cube: &str, names: &[String]) -> Vec<ElementId> {
    let model = db.model();
    let specs: Vec<ElementSpec> = names.iter().map(|n| n.as_str().into()).collect();
    model.resolve(model.cube(cube).unwrap(), &specs).unwrap()
}

fn write(db: &Database, cube: &str, cells: Vec<(Vec<String>, CellValue)>) {
    let cells = cells.into_iter().map(|(names, value)| CellWrite { coords: ids(db, cube, &names), value }).collect();
    db.execute(vec![Op::WriteCells { cube: cube.into(), cells }]).unwrap();
}

/// `n` numbers of Shared at seeded places, `value` plus a part of each.
fn shared_cells(g: &mut Gen, n: usize, value: f64) -> Vec<(Vec<String>, CellValue)> {
    (0..n)
        .map(|i| {
            let names =
                vec![format!("a{}", g.below(SIDE)), format!("b{}", g.below(SIDE)), format!("c{}", g.below(SIDE)), {
                    format!("d{}", g.below(3))
                }];
            (names, CellValue::Number(value + i as f64 / 4.0))
        })
        .collect()
}

/// The writes a shard keeps of a transaction over shards, of every form:
/// numbers of Shared (one no scale holds, one a single holds, a zero), a
/// text at its text element, and an increment as a second list.
fn prepared_writes(db: &Database) -> Vec<NamedCells> {
    let at = |names: [&str; 4]| ids(db, "Shared", &names.map(String::from));
    let cell = |names: [&str; 4], value: CellValue| CellWrite { coords: at(names), value };
    let set = [
        cell(["a1", "b1", "c1", "d0"], CellValue::Number(1.0 / 3.0)),
        cell(["a2", "b1", "c39", "d2"], CellValue::Number(0.5)),
        cell(["a3", "b0", "c0", "d1"], CellValue::Number(0.0)),
        cell(["a1", "b2", "c3", "note"], CellValue::String("kept".into())),
    ];
    let add = [cell(["a39", "b39", "c39", "d2"], CellValue::Number(-2.25))];
    let model = db.model();
    vec![
        twophase::named(&model, "Shared", &set, false).unwrap(),
        twophase::named(&model, "Shared", &add, true).unwrap(),
    ]
}

/// A database with no checkpoint whose Shared cube holds two runs keyed
/// under positions 0 and 2 sharing one order and 1 and 3 left in stored
/// order, a key filter, recent cells after them (a zero masking a run's
/// value) and texts; and Plain a run and recent cells.
fn loaded(dir: &Path) -> Arc<Database> {
    let db = Database::open(config(dir)).unwrap();
    build(&db);
    let mut g = Gen(0x9e37_79b9_7f4a_7c15);
    let first = shared_cells(&mut g, 1100, 1.0);
    let masked = first[0].0.clone();
    write(&db, "Shared", first);
    let model = db.model();
    let shared = model.cube("Shared").unwrap().clone();
    shared.freeze_now();
    let order =
        |d: &str| -> Vec<ElementId> { (0..model.dimension(d).unwrap().id_capacity() as ElementId).rev().collect() };
    assert!(shared.relay_now(vec![order("A"), Vec::new(), order("A"), Vec::new()]), "the store takes the orders");
    write(&db, "Shared", shared_cells(&mut g, 1100, 1000.0));
    shared.freeze_now();
    let layout = shared.clone_store().layout().cloned().expect("a layout");
    let tables = layout.tables();
    assert!(Arc::ptr_eq(&tables[0], &tables[2]) || tables[0] == tables[2]);
    assert!(tables[1].is_empty() && tables[3].is_empty(), "two positions in stored order");
    assert!(shared.clone_store().run_lengths().len() >= 2, "two runs");
    let mut recent = shared_cells(&mut g, 50, -5.0);
    recent.push((masked, CellValue::Number(0.0)));
    recent.push((vec!["a1".into(), "b2".into(), "c3".into(), "note".into()], CellValue::String("text".into())));
    recent.push((vec!["a4".into(), "b5".into(), "c6".into(), "note".into()], CellValue::String(String::new())));
    write(&db, "Shared", recent);
    let plain: Vec<(Vec<String>, CellValue)> = (0..1100)
        .map(|i| (vec![format!("a{}", i % SIDE), format!("b{}", i / SIDE % SIDE)], CellValue::Number(i as f64 + 0.5)))
        .collect();
    write(&db, "Plain", plain);
    model.cube("Plain").unwrap().freeze_now();
    write(&db, "Plain", vec![(vec!["a0".into(), "b0".into()], CellValue::Number(-1.0))]);
    drop(model);
    db
}

/// What a database holds: every cube's stored cells, and its two-phase
/// transactions (prepared, by id and shard with all a shard keeps of
/// one: its writes' cubes, cells by id with their values, whether they
/// add, what each id meant, and when it was prepared; the decisions;
/// those awaiting shards' acknowledgements; how many were let go).
#[derive(Debug, PartialEq, Clone)]
struct State {
    cells: BTreeMap<String, Vec<(Vec<ElementId>, String)>>,
    prepared: Vec<(String, u32, String)>,
    decisions: Vec<(String, bool)>,
    awaiting: Vec<(String, Vec<u32>)>,
    dropped: u64,
}

impl State {
    fn of(db: &Database) -> State {
        let model = db.model();
        let cells = model
            .cubes()
            .filter(|c| !c.name().starts_with('}'))
            .map(|c| {
                let mut all: Vec<(Vec<ElementId>, String)> = c
                    .stored_cells_page(0, 10_000_000)
                    .unwrap()
                    .into_iter()
                    .map(|w| (w.coords, format!("{:?}", w.value)))
                    .collect();
                all.sort();
                (c.name().to_string(), all)
            })
            .collect();
        let mut decisions: Vec<(String, bool)> = model.decisions.iter().map(|(t, d)| (t.to_string(), d)).collect();
        decisions.sort();
        State {
            cells,
            prepared: model.prepared.iter().map(|((t, s), p)| (t.clone(), *s, format!("{p:?}"))).collect(),
            decisions,
            awaiting: model.awaiting.iter().map(|(t, s)| (t.clone(), s.clone())).collect(),
            dropped: model.decisions_dropped,
        }
    }

    /// How two states differ, in short.
    fn diff(&self, other: &State) -> String {
        let mut out = Vec::new();
        for (cube, cells) in &self.cells {
            match other.cells.get(cube) {
                None => out.push(format!("{cube}: not in the other")),
                Some(o) if o != cells => {
                    let first = cells.iter().zip(o).find(|(a, b)| a != b);
                    out.push(format!("{cube}: {} cells, the other {}; first apart: {first:?}", cells.len(), o.len()))
                }
                _ => {}
            }
        }
        for cube in other.cells.keys().filter(|c| !self.cells.contains_key(*c)) {
            out.push(format!("{cube}: only in the other"));
        }
        if (&self.prepared, &self.decisions, &self.awaiting, self.dropped)
            != (&other.prepared, &other.decisions, &other.awaiting, other.dropped)
        {
            out.push(format!(
                "two-phase: {:?} {:?} {:?} {}, the other {:?} {:?} {:?} {}",
                self.prepared,
                self.decisions,
                self.awaiting,
                self.dropped,
                other.prepared,
                other.decisions,
                other.awaiting,
                other.dropped
            ));
        }
        out.join("; ")
    }
}

/// Opens the folder twice in a row: each time it holds `want`.
fn opens_as(dir: &Path, want: &State, what: &str) {
    for n in 1..=2 {
        let db = Database::open(config(dir)).unwrap_or_else(|e| panic!("{what}: open {n} refused: {e}"));
        let got = State::of(&db);
        assert!(got == *want, "{what}: open {n}: {}", got.diff(want));
        for e in fs::read_dir(dir).unwrap().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            assert!(!name.ends_with(".tmp") && !name.starts_with(backup::STAGING_PREFIX), "{what}: {name} left");
        }
        db.shutdown().unwrap();
    }
}

/// Opens the folder, writes a cell and writes a checkpoint: at the next
/// open it holds `want` and the cell, and its run files are the ones the
/// checkpoint names (nothing being written, no list of files no
/// checkpoint names).
fn goes_on(dir: &Path, want: &State, what: &str) {
    let db = Database::open(config(dir)).unwrap_or_else(|e| panic!("{what}: refused: {e}"));
    write(&db, "Plain", vec![(vec!["a39".into(), "b39".into()], CellValue::Number(4321.5))]);
    let at = ids(&db, "Plain", &["a39".into(), "b39".into()]);
    db.checkpoint().unwrap_or_else(|e| panic!("{what}: checkpoint: {e}"));
    db.shutdown().unwrap();
    drop(db);
    let mut want = want.clone();
    let plain = want.cells.get_mut("Plain").expect("Plain");
    plain.retain(|(k, _)| *k != at);
    plain.push((at, format!("{:?}", CellValue::Number(4321.5))));
    plain.sort();
    opens_as(dir, &want, &format!("{what}, written on and checkpointed"));
    assert!(!dir.join("runs.unnamed").exists(), "{what}: the list of files no checkpoint names is left");
    for e in fs::read_dir(checkpoint::runs_dir(dir)).into_iter().flatten().flatten() {
        assert!(checkpoint::is_run_file(&e.path()), "{what}: {} left among the run files", e.path().display());
    }
}

/// Copies a folder (but its lock file).
pub(super) fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        let (path, name) = (e.path(), e.file_name());
        if path.is_dir() {
            copy_dir(&path, &to.join(&name));
        } else if name != "database.lock" {
            fs::copy(&path, to.join(&name)).unwrap();
        }
    }
}

/// Every file under `dir` with its bytes (but the lock file).
fn files_of(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = e.path();
        if path.is_dir() {
            out.extend(files_of(&path));
        } else if e.file_name() != "database.lock" {
            out.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
    out
}

/// Clears the step hook however the test ends.
pub(super) struct Unhooked;

impl Drop for Unhooked {
    fn drop(&mut self) {
        checkpoint::AT_STEP.with(|s| *s.borrow_mut() = None);
    }
}

/// Runs `act`, copying the data folder `data` into a folder of its own
/// under `out` at every step of writing files it takes: the folders as a
/// crash after each step leaves them, with the step's name.
fn crash_states<T>(data: &Path, out: &Path, act: impl FnOnce() -> T) -> (T, Vec<(String, PathBuf)>) {
    let states: Rc<RefCell<Vec<(String, PathBuf)>>> = Rc::default();
    let seen = states.clone();
    let (data, out) = (data.to_path_buf(), out.to_path_buf());
    checkpoint::AT_STEP.with(|s| {
        *s.borrow_mut() = Some(Box::new(move |what: &str| {
            let mut seen = seen.borrow_mut();
            let to = out.join(format!("{:03}", seen.len()));
            copy_dir(&data, &to);
            seen.push((what.to_string(), to));
        }))
    });
    let unhooked = Unhooked;
    let done = act();
    drop(unhooked);
    let states = states.borrow().clone();
    (done, states)
}

/// The folder as it is and, for each file being written (`.tmp`), as a
/// power cut leaves it: that file empty, or half written.
fn with_cut_writes(dir: &Path, what: &str) -> Vec<(String, PathBuf)> {
    let mut out = vec![(what.to_string(), dir.to_path_buf())];
    let tmps: Vec<PathBuf> = files_of(dir).into_keys().filter(|p| p.extension().is_some_and(|x| x == "tmp")).collect();
    for (i, tmp) in tmps.iter().enumerate() {
        let len = fs::metadata(tmp).unwrap().len();
        for (j, cut) in [0, len / 2].into_iter().enumerate() {
            if cut == len && j > 0 {
                continue;
            }
            let to = dir.with_extension(format!("cut{i}-{j}"));
            copy_dir(dir, &to);
            let rel = tmp.strip_prefix(dir).unwrap();
            fs::OpenOptions::new().write(true).open(to.join(rel)).unwrap().set_len(cut).unwrap();
            out.push((format!("{what}, {} cut to {cut} of {len} bytes", rel.display()), to));
        }
    }
    out
}

/// Runs `check` on every item, on four threads (the rest of the suite runs
/// beside them).
fn on_threads<T: Sync>(items: &[T], check: impl Fn(&T) + Sync) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(i) else { break };
                check(item);
            });
        }
    });
}

/// Every crash state of `states` (and its power-cut variants) opens as
/// `want(step index)` twice and goes on.
fn every_state_opens(states: &[(String, PathBuf)], want: impl Fn(usize) -> State + Sync) {
    let mut all = Vec::new();
    for (i, (what, dir)) in states.iter().enumerate() {
        for (j, (what, dir)) in
            with_cut_writes(dir, &format!("a crash after step {i} ({what})")).into_iter().enumerate()
        {
            all.push((i, j, what, dir));
        }
    }
    on_threads(&all, |(i, j, what, dir)| {
        let want = want(*i);
        opens_as(dir, &want, what);
        if *j == 0 {
            goes_on(dir, &want, what);
        }
    });
}

fn steps(states: &[(String, PathBuf)]) -> Vec<&str> {
    states.iter().map(|(s, _)| s.as_str()).collect()
}

/// A crash at every step of the first checkpoint (logs, run and filter
/// files listed and written, the image written and named, the list
/// removed, the logs it covers removed), each file being written also cut
/// short: every state opens as the database before the checkpoint.
#[test]
fn a_crash_at_every_step_of_the_first_checkpoint_opens_as_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let db = loaded(&data);
    let want = State::of(&db);
    let (written, states) = crash_states(&data, &dir.path().join("crashes"), || db.checkpoint());
    written.unwrap();
    let steps = steps(&states);
    for step in [
        "log rotated",
        "unnamed files listed",
        "run file created",
        "run file written",
        "run file named",
        "filter file created",
        "filter file named",
        "image created",
        "image written",
        "image named",
        "unnamed list removed",
        "log segment removed",
    ] {
        assert!(steps.contains(&step), "no step {step}: {steps:?}");
    }
    db.shutdown().unwrap();
    drop(db);
    opens_as(&data, &want, "after the checkpoint");
    every_state_opens(&states, |_| want.clone());
}

/// A database whose checkpoint holds Shared's shared orders and run files,
/// with log records on top of it (cells over its runs, a new run, a run
/// merged away, a new cube, a removal): it opens as it is; and a crash at
/// every step of the next checkpoint (older image and unused run files
/// removed among them) opens as it too.
#[test]
fn a_crash_at_every_step_of_a_checkpoint_after_one_with_shared_orders_opens_as_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let db = loaded(&data);
    db.checkpoint().unwrap();
    let mut g = Gen(77);
    write(&db, "Shared", shared_cells(&mut g, 1100, 50.0));
    db.model().cube("Shared").unwrap().freeze_now();
    write(&db, "Shared", shared_cells(&mut g, 20, 0.0));
    db.model().cube("Plain").unwrap().merge_all();
    write(&db, "Plain", vec![(vec!["a3".into(), "b0".into()], CellValue::Number(0.0))]);
    db.execute(vec![Op::CreateCube { name: "Later".into(), dimensions: vec!["B".into(), "C".into()] }]).unwrap();
    write(&db, "Later", vec![(vec!["b1".into(), "c1".into()], CellValue::Number(9.0))]);
    let want = State::of(&db);
    let on_top = dir.path().join("on top");
    db.shutdown().unwrap();
    drop(db);
    copy_dir(&data, &on_top);
    opens_as(&on_top, &want, "a checkpoint with shared orders and logs on top");
    let db = Database::open(config(&data)).unwrap();
    let (written, states) = crash_states(&data, &dir.path().join("crashes"), || db.checkpoint());
    written.unwrap();
    let steps = steps(&states);
    for step in
        ["run file named", "image named", "log segment removed", "older image removed", "unused run file removed"]
    {
        assert!(steps.contains(&step), "no step {step}: {steps:?}");
    }
    assert!(!steps.contains(&"unnamed files listed"), "a checkpoint is there: nothing is listed");
    db.shutdown().unwrap();
    drop(db);
    every_state_opens(&states, |_| want.clone());
}

/// A crash at every step of a backup, before the first checkpoint (run
/// files written into the data folder, listed) and after one (a run with
/// no file yet): the data folder opens as before the backup; the backup
/// opens as the database, twice, and goes on.
#[test]
fn a_crash_at_every_step_of_a_backup_leaves_the_data_folder_as_it_was_and_the_backup_opens() {
    for checkpointed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let db = loaded(&data);
        if checkpointed {
            db.checkpoint().unwrap();
            write(&db, "Shared", shared_cells(&mut Gen(5), 1100, 7.0));
            db.model().cube("Shared").unwrap().freeze_now();
        }
        let want = State::of(&db);
        let backup = dir.path().join("backup");
        let (written, states) = crash_states(&data, &dir.path().join("crashes"), || db.backup_into(&backup));
        written.unwrap();
        let steps = steps(&states);
        for step in ["run file named", "image named", "backup staging made", "backup file staged", "backup named"] {
            assert!(steps.contains(&step), "no step {step}: {steps:?}");
        }
        assert_eq!(steps.contains(&"unnamed files listed"), !checkpointed, "{steps:?}");
        db.shutdown().unwrap();
        drop(db);
        opens_as(&data, &want, "the data folder after the backup");
        opens_as(&backup, &want, "the backup");
        goes_on(&backup, &want, "the backup");
        every_state_opens(&states, |_| want.clone());
    }
}

/// A crash at every step of writing a shard snapshot before the first
/// checkpoint (its run files written into the data folder and listed):
/// the data folder opens as before.
#[test]
fn a_crash_at_every_step_of_a_shard_snapshot_written_before_any_checkpoint_opens_as_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let db = loaded(&data);
    let want = State::of(&db);
    let shard = db.model().cube("Shared").unwrap().shard();
    let (manifest, parts) = (dir.path().join("manifest"), dir.path().join("parts"));
    let (written, states) =
        crash_states(&data, &dir.path().join("crashes"), || db.write_shard_snapshot(shard, &manifest, &parts));
    written.unwrap();
    let steps = steps(&states);
    for step in
        ["unnamed files listed", "run file named", "filter file named", "snapshot part linked", "snapshot written"]
    {
        assert!(steps.contains(&step), "no step {step}: {steps:?}");
    }
    db.shutdown().unwrap();
    drop(db);
    every_state_opens(&states, |_| want.clone());
}

/// A crash at every step of installing a shard snapshot (with its shared
/// orders) on a node that holds the catalog: until the checkpoint that
/// ends the install is named, the node opens as before it; from then on,
/// with the snapshot's cells.
#[test]
fn a_crash_at_every_step_of_installing_a_shard_snapshot_opens_as_before_or_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let source = loaded(&dir.path().join("source"));
    source.checkpoint().unwrap();
    write(&source, "Shared", shared_cells(&mut Gen(11), 30, 3.0));
    let shard = source.model().cube("Shared").unwrap().shard();
    let (manifest, parts) = (dir.path().join("manifest"), dir.path().join("parts"));
    // A transaction over shards the shard has prepared: the snapshot
    // holds its writes (numbers, a text, an increment; what each id
    // meant), and the node that installs it keeps them.
    let next = source.applied_lsn(Some(shard)) + 1;
    let prepare = Op::PrepareTx { txid: "T-kept".into(), shard, writes: prepared_writes(&source) };
    source.apply_shard_tx(shard, next, 5_000, &[prepare]).unwrap().unwrap();
    let lsn = source.write_shard_snapshot(shard, &manifest, &parts).unwrap();
    assert!(checkpoint::snapshot_catalog_lsn(&manifest).unwrap() > 0, "the catalog position it was taken at");
    let data = dir.path().join("replica");
    let replica = Database::open(config(&data)).unwrap();
    let (catalog_lsn, image) = source.write_catalog_image(Vec::new()).unwrap();
    replica.install_catalog_image(catalog_lsn, &image[..]).unwrap();
    let before = State::of(&replica);
    assert!(before.prepared.is_empty(), "a catalog's image holds no shard's prepared writes");
    let (installed, states) = crash_states(&data, &dir.path().join("crashes"), || {
        replica.install_shard_snapshot(shard, lsn, &manifest, &parts)
    });
    installed.unwrap();
    let after = State::of(&replica);
    let of_source = State::of(&source);
    assert_eq!(after.cells["Shared"], of_source.cells["Shared"], "the snapshot's cells");
    assert_ne!(before.cells["Shared"], after.cells["Shared"]);
    assert_eq!(after.prepared, of_source.prepared, "the snapshot's prepared writes");
    assert_eq!((after.prepared.len(), after.prepared[0].0.as_str()), (1, "T-kept"));
    for part in ["since_ms: 5", "add: true", "String(\"kept\")", "name: \"note\"", "element_type: String"] {
        assert!(after.prepared[0].2.contains(part), "{part} in {:?}", after.prepared);
    }
    let steps = steps(&states);
    for step in ["unnamed files listed", "snapshot part taken", "image named", "unnamed list removed"] {
        assert!(steps.contains(&step), "no step {step}: {steps:?}");
    }
    let named = steps.iter().position(|s| *s == "image named").unwrap();
    replica.shutdown().unwrap();
    drop(replica);
    every_state_opens(&states, |i| if i < named { before.clone() } else { after.clone() });
}

/// What `runs/` holds besides the checkpoint's own files (named after ids
/// no file of the database has).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Runs {
    AsItIs,
    EmptyFolder,
    Files,
    RunBeingWritten,
    FilterBeingWritten,
    OtherFile,
    FilesAndOneBeingWritten,
}

/// What the list of files no checkpoint names (`runs.unnamed`) holds.
#[derive(Debug, Clone, Copy, PartialEq)]
enum List {
    None,
    Empty,
    TheFiles,
    OtherNames,
    TheNamesBeingWritten,
}

const RUN: &str = "run-0000000000007001.sdrun";
const FILTER: &str = "filter-0000000000007002.sdflt";
const RUN_TMP: &str = "run-0000000000007003.sdrun.tmp";
const FILTER_TMP: &str = "filter-0000000000007004.sdflt.tmp";

/// The checkpoints of a data folder.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Checkpoints {
    /// None: the logs alone.
    None,
    /// One, logs after it.
    One,
    /// Two (a crash left the older), logs after the newer.
    Two,
    /// Two, the newer damaged.
    NewerDamaged,
    /// One, with a file named as one but not by a position, and one being
    /// written.
    OneAndOthers,
}

/// Every combination of checkpoints (none, one, two, the newer damaged,
/// others beside one), what `runs/` holds beside them (nothing more, an
/// empty folder, run and filter files nothing names, a run or a filter
/// file being written, another file, both) and the list of files no
/// checkpoint names (none, empty, those files, other names, the names of
/// the files being written): with no checkpoint, a run or filter file the
/// list does not name refuses the open (a checkpoint that named it is
/// missing), as does a damaged newest checkpoint, the folder left as it
/// was; every other folder opens as its database twice, without the files
/// being written and the files listed where no checkpoint is there, and
/// goes on, its next checkpoint removing every file it does not name.
/// (A run file being written before the first checkpoint, which a stop
/// left, refused the open.)
#[test]
fn every_checkpoint_run_file_and_list_state_opens_or_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut templates: Vec<(Checkpoints, PathBuf, Option<State>)> = Vec::new();
    for c in
        [Checkpoints::None, Checkpoints::One, Checkpoints::Two, Checkpoints::NewerDamaged, Checkpoints::OneAndOthers]
    {
        let data = dir.path().join(format!("{c:?}"));
        let db = loaded(&data);
        let mut older = None;
        if c != Checkpoints::None {
            db.checkpoint().unwrap();
            write(&db, "Plain", vec![(vec!["a7".into(), "b7".into()], CellValue::Number(7.0))]);
        }
        if matches!(c, Checkpoints::Two | Checkpoints::NewerDamaged) {
            let (_, path) = checkpoint::list_checkpoints(&data).unwrap().pop().unwrap();
            older = Some((path.clone(), fs::read(&path).unwrap()));
            write(&db, "Shared", shared_cells(&mut Gen(3), 1100, 2.0));
            db.model().cube("Shared").unwrap().freeze_now();
            // (A catalog record between: the checkpoints are named by its
            // position.)
            db.execute(vec![Op::CreateDimension { name: "Between".into() }]).unwrap();
            db.checkpoint().unwrap();
            write(&db, "Plain", vec![(vec!["a8".into(), "b8".into()], CellValue::Number(8.0))]);
        }
        let want = State::of(&db);
        db.shutdown().unwrap();
        drop(db);
        if let Some((path, bytes)) = older {
            fs::write(path, bytes).unwrap();
            assert_eq!(checkpoint::list_checkpoints(&data).unwrap().len(), 2);
        }
        if c == Checkpoints::NewerDamaged {
            let (_, newer) = checkpoint::list_checkpoints(&data).unwrap().pop().unwrap();
            let mut bytes = fs::read(&newer).unwrap();
            let mid = bytes.len() / 2;
            bytes[mid] ^= 0x5a;
            fs::write(&newer, bytes).unwrap();
        }
        if c == Checkpoints::OneAndOthers {
            fs::write(data.join("checkpoint-x.sdcp"), b"not a position").unwrap();
            fs::write(data.join("checkpoint-00000000000000000099.sdcp.tmp"), b"being written").unwrap();
        }
        let want = (c != Checkpoints::NewerDamaged).then_some(want);
        templates.push((c, data, want));
    }
    let runs_states = [
        Runs::AsItIs,
        Runs::EmptyFolder,
        Runs::Files,
        Runs::RunBeingWritten,
        Runs::FilterBeingWritten,
        Runs::OtherFile,
        Runs::FilesAndOneBeingWritten,
    ];
    let lists = [List::None, List::Empty, List::TheFiles, List::OtherNames, List::TheNamesBeingWritten];
    let mut cases = Vec::new();
    for (t, (c, template, want)) in templates.iter().enumerate() {
        for runs in runs_states {
            for list in lists {
                cases.push((t, *c, template.clone(), want.clone(), runs, list));
            }
        }
    }
    let cases_dir = dir.path().join("cases");
    on_threads(&cases, |(t, c, template, want, runs, list)| {
        let what = format!("{c:?}, runs {runs:?}, list {list:?}");
        let data = cases_dir.join(format!("{t}-{runs:?}-{list:?}"));
        copy_dir(template, &data);
        let folder = checkpoint::runs_dir(&data);
        if *runs != Runs::AsItIs {
            fs::create_dir_all(&folder).unwrap();
        }
        let added: &[&str] = match runs {
            Runs::AsItIs | Runs::EmptyFolder => &[],
            Runs::Files => &[RUN, FILTER],
            Runs::RunBeingWritten => &[RUN_TMP],
            Runs::FilterBeingWritten => &[FILTER_TMP],
            Runs::OtherFile => &["desktop.ini"],
            Runs::FilesAndOneBeingWritten => &[RUN, FILTER, RUN_TMP],
        };
        for name in added {
            fs::write(folder.join(name), b"half written").unwrap();
        }
        let listed: Option<&[&str]> = match list {
            List::None => None,
            List::Empty => Some(&[]),
            List::TheFiles => Some(&[RUN, FILTER]),
            List::OtherNames => {
                Some(&["run-0000000000007ffe.sdrun", "not a run file", "..\\run-0000000000007001.sdrun"])
            }
            List::TheNamesBeingWritten => Some(&["run-0000000000007003.sdrun", "filter-0000000000007004.sdflt"]),
        };
        if let Some(names) = listed {
            fs::write(data.join("runs.unnamed"), names.iter().map(|n| format!("{n}\n")).collect::<String>()).unwrap();
        }
        let has_files = added.contains(&RUN);
        let refused = match want {
            None => true,
            Some(_) => *c == Checkpoints::None && has_files && *list != List::TheFiles,
        };
        if refused {
            let before = files_of(&data);
            let Err(e) = Database::open(config(&data)) else { panic!("{what}: opened") };
            assert!(e.to_string().contains("checkpoint"), "{what}: {e}");
            // (The files being written are removed before anything is
            // looked at, and the list, which names none of the files there;
            // nothing else changes.)
            let mut after = files_of(&data);
            for (path, bytes) in &before {
                if path.extension().is_some_and(|x| x == "tmp") || path.ends_with("runs.unnamed") {
                    after.entry(path.clone()).or_insert_with(|| bytes.clone());
                }
            }
            assert!(after == before, "{what}: the folder is changed");
            return;
        }
        let want = want.as_ref().expect("opens");
        opens_as(&data, want, &what);
        for tmp in [RUN_TMP, FILTER_TMP] {
            assert!(!folder.join(tmp).exists(), "{what}: {tmp} left");
        }
        assert!(
            !data.join("checkpoint-00000000000000000099.sdcp.tmp").exists(),
            "{what}: the image being written left"
        );
        assert!(!data.join("runs.unnamed").exists(), "{what}: the list left");
        if *c == Checkpoints::None && *list == List::TheFiles {
            assert!(!folder.join(RUN).exists() && !folder.join(FILTER).exists(), "{what}: the files listed are left");
        }
        if *c == Checkpoints::OneAndOthers {
            assert_eq!(fs::read(data.join("checkpoint-x.sdcp")).unwrap(), b"not a position", "{what}");
        }
        goes_on(&data, want, &what);
        if *c == Checkpoints::Two {
            assert_eq!(checkpoint::list_checkpoints(&data).unwrap().len(), 1, "{what}: the older is removed");
        }
    });
}

/// The steps of a two-phase transaction at its shard and the catalog, to
/// commit or to abort.
#[derive(Debug, Clone, Copy)]
enum TxStep {
    Prepare,
    Decide,
    Finish,
    Acknowledge,
}

/// A two-phase transaction of Plain's cells after every step of its way
/// (prepared, decided, committed or aborted at its shard, acknowledged),
/// to commit and to abort, with a checkpoint after none or any of the
/// steps taken (what the checkpoint holds of it: prepared writes,
/// decisions, those awaiting acknowledgements): after a restart it is
/// where it was, at two opens in a row; its remaining steps then take it
/// to the end, which is there after another restart.
#[test]
fn a_two_phase_transaction_after_every_step_with_a_checkpoint_after_any_reads_back() {
    let all = [TxStep::Prepare, TxStep::Decide, TxStep::Finish, TxStep::Acknowledge];
    let mut cases = Vec::new();
    for commit in [true, false] {
        for taken in 0..=all.len() {
            for checkpoint_after in std::iter::once(None).chain((0..=taken).map(Some)) {
                cases.push((commit, taken, checkpoint_after));
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    on_threads(&cases, |&(commit, taken, checkpoint_after)| {
        let what = format!("commit {commit}, {taken} steps, a checkpoint after {checkpoint_after:?}");
        let data = dir.path().join(format!("{commit}-{taken}-{checkpoint_after:?}"));
        let db = Database::open(config(&data)).unwrap();
        build(&db);
        write(&db, "Plain", vec![(vec!["a1".into(), "b1".into()], CellValue::Number(2.0))]);
        let shard = db.model().cube("Plain").unwrap().shard();
        let txid = twophase::new_txid(db.name());
        let at = |a: &str, b: &str| ids(&db, "Plain", &[a.into(), b.into()]);
        // (Writes of every form a prepare keeps: several cells, one no
        // scale holds, and an increment in a list of its own.)
        let set = [
            CellWrite { coords: at("a1", "b1"), value: CellValue::Number(9.0) },
            CellWrite { coords: at("a2", "b39"), value: CellValue::Number(1.0 / 3.0) },
        ];
        let add = [CellWrite { coords: at("a3", "b3"), value: CellValue::Number(0.25) }];
        let step = |db: &Database, s: TxStep| match s {
            TxStep::Prepare => {
                let model = db.model();
                // (No creation time: a database on its own does not log its
                // cubes' as they were, as the nodes of a cluster do.)
                let named = |cells: &[CellWrite], add| NamedCells {
                    made_ms: None,
                    ..twophase::named(&model, "Plain", cells, add).unwrap()
                };
                let writes = vec![named(&set, false), named(&add, true)];
                let next = db.applied_lsn(Some(shard)) + 1;
                db.apply_shard_tx(shard, next, 7_000, &[Op::PrepareTx { txid: txid.clone(), shard, writes }])
                    .unwrap()
                    .unwrap();
            }
            TxStep::Decide => {
                db.execute(vec![Op::DecideTx { txid: txid.clone(), commit, shards: vec![shard], uncommitted: false }])
                    .unwrap();
            }
            TxStep::Finish => {
                let op = match commit {
                    true => Op::CommitTx { txid: txid.clone(), shard },
                    false => Op::AbortTx { txid: txid.clone(), shard },
                };
                let next = db.applied_lsn(Some(shard)) + 1;
                db.apply_shard_tx(shard, next, 0, &[op]).unwrap().unwrap();
            }
            TxStep::Acknowledge => {
                db.execute(vec![Op::AckTx { acks: vec![(txid.clone(), shard)] }]).unwrap();
            }
        };
        if checkpoint_after == Some(0) {
            db.checkpoint().unwrap();
        }
        for (i, s) in all[..taken].iter().enumerate() {
            step(&db, *s);
            if checkpoint_after == Some(i + 1) {
                db.checkpoint().unwrap();
            }
        }
        let want = State::of(&db);
        // Where it stands, as each step leaves it.
        assert_eq!(want.prepared.len(), usize::from((1..3).contains(&taken)), "{what}");
        if let Some((_, _, kept)) = want.prepared.first() {
            for part in ["since_ms: 7", "add: true", "0.3333333333333333", "name: \"b39\""] {
                assert!(kept.contains(part), "{what}: {part} in {kept}");
            }
        }
        assert_eq!(want.decisions.len(), usize::from(taken >= 2), "{what}");
        assert_eq!(want.awaiting.len(), usize::from(taken == 2 || taken == 3), "{what}");
        db.shutdown().unwrap();
        drop(db);
        opens_as(&data, &want, &what);
        let db = Database::open(config(&data)).unwrap();
        for s in &all[taken..] {
            step(&db, *s);
        }
        let end = State::of(&db);
        let value = db.read_cell("Plain", &["a1".into(), "b1".into()]).unwrap();
        assert_eq!(value, CellValue::Number(if commit { 9.0 } else { 2.0 }), "{what}");
        let third = db.read_cell("Plain", &["a2".into(), "b39".into()]).unwrap();
        assert_eq!(third, CellValue::Number(if commit { 1.0 / 3.0 } else { 0.0 }), "{what}");
        let added = db.read_cell("Plain", &["a3".into(), "b3".into()]).unwrap();
        assert_eq!(added, CellValue::Number(if commit { 0.25 } else { 0.0 }), "{what}");
        assert!(end.prepared.is_empty() && end.awaiting.is_empty() && end.decisions.len() == 1, "{what}: {end:?}");
        db.shutdown().unwrap();
        drop(db);
        opens_as(&data, &end, &format!("{what}, finished"));
    });
}

/// A crash at every step of a checkpoint at the catalog position of the
/// one before it (only cells written since, into the shard logs): the
/// image is written under the same name, over the one there, and every
/// state opens as before it.
#[test]
fn a_crash_at_every_step_of_a_checkpoint_at_the_same_catalog_position_opens_as_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let db = loaded(&data);
    let first = db.checkpoint().unwrap();
    write(&db, "Shared", shared_cells(&mut Gen(21), 1100, 30.0));
    db.model().cube("Shared").unwrap().freeze_now();
    write(&db, "Plain", vec![(vec!["a2".into(), "b2".into()], CellValue::Number(0.0))]);
    let want = State::of(&db);
    let (written, states) = crash_states(&data, &dir.path().join("crashes"), || db.checkpoint());
    assert_eq!(written.unwrap(), first, "the same catalog position");
    let steps = steps(&states);
    assert!(steps.contains(&"image named") && !steps.contains(&"older image removed"), "{steps:?}");
    db.shutdown().unwrap();
    drop(db);
    every_state_opens(&states, |_| want.clone());
}

/// Opens with every run file it maps checked whole first.
fn open_checked(dir: &Path) -> Result<Arc<Database>> {
    crate::store::checking_run_files(|| Database::open(config(dir)))
}

/// Whether every stored cell of `want` reads so, one at a time (through
/// the key filters).
fn reads_as(db: &Database, want: &State) -> bool {
    let model = db.model();
    want.cells.iter().all(|(cube, cells)| {
        let c = model.cube(cube).unwrap();
        cells.iter().all(|(k, v)| model.read_cell(c, k).is_ok_and(|got| format!("{got:?}") == *v))
    })
}

/// Whether a database that opened finds damage (in the background) or
/// holds `want` (its cells listed and each read alone).
fn damage_found_or(db: &Database, want: &State) -> std::result::Result<(), String> {
    if State::of(db) == *want && reads_as(db, want) {
        return Ok(());
    }
    for _ in 0..100 {
        if db.damage().is_some() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err(format!("opened with other cells and no damage found: {}", State::of(db).diff(want)))
}

/// Every run and filter file a checkpoint names, missing, cut short (at
/// each byte of its first 48, at seeded places and a byte short), changed
/// (0x10 in each of its first 48 bytes, at seeded places) or a byte
/// longer: the open is refused, the folder left as it was, or the
/// database holds what it held (a byte nothing reads), or it finds the
/// damage and takes no change; never other cells silently.
#[test]
fn every_damage_to_the_run_and_filter_files_of_a_checkpoint_is_refused_found_or_unread() {
    let dir = tempfile::tempdir().unwrap();
    let template = dir.path().join("template");
    let db = loaded(&template);
    db.checkpoint().unwrap();
    let want = State::of(&db);
    db.shutdown().unwrap();
    drop(db);
    let files: Vec<String> = fs::read_dir(checkpoint::runs_dir(&template))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(files.iter().any(|f| f.starts_with("run-")) && files.iter().any(|f| f.starts_with("filter-")), "{files:?}");
    let mut cases: Vec<(String, String, Option<Vec<u8>>)> = Vec::new();
    let mut g = Gen(0x51ed_270b_27f4_5a3d);
    for name in &files {
        let whole = fs::read(checkpoint::runs_dir(&template).join(name)).unwrap();
        cases.push((name.clone(), "missing".into(), None));
        let mut cuts: BTreeSet<usize> = (0..48.min(whole.len())).collect();
        cuts.insert(whole.len() - 1);
        for _ in 0..16 {
            cuts.insert(g.below(whole.len()));
        }
        for n in cuts {
            cases.push((name.clone(), format!("cut to {n}"), Some(whole[..n].to_vec())));
        }
        let mut flips: BTreeSet<usize> = (0..48.min(whole.len())).collect();
        for _ in 0..32 {
            flips.insert(g.below(whole.len()));
        }
        for i in flips {
            let mut bad = whole.clone();
            bad[i] ^= 0x10;
            cases.push((name.clone(), format!("byte {i} changed"), Some(bad)));
        }
        cases.push((name.clone(), "a byte longer".into(), Some([&whole[..], &[0u8]].concat())));
    }
    let cases_dir = dir.path().join("cases");
    let refused = std::sync::atomic::AtomicUsize::new(0);
    on_threads(&cases.iter().enumerate().collect::<Vec<_>>(), |(i, (name, state, bytes))| {
        let what = format!("{name} {state}");
        let data = cases_dir.join(i.to_string());
        copy_dir(&template, &data);
        let path = checkpoint::runs_dir(&data).join(name);
        match bytes {
            Some(b) => fs::write(&path, b).unwrap(),
            None => fs::remove_file(&path).unwrap(),
        }
        let before = files_of(&data);
        match open_checked(&data) {
            Err(_) => {
                refused.fetch_add(1, Ordering::Relaxed);
                assert!(files_of(&data) == before, "{what}: the folder is changed");
            }
            Ok(db) => {
                if let Err(e) = damage_found_or(&db, &want) {
                    panic!("{what}: {e}");
                }
                db.shutdown().ok();
            }
        }
    });
    assert!(refused.load(Ordering::Relaxed) * 2 > cases.len(), "most damage is refused at the open");
}

/// A shard snapshot installed from a manifest cut short (at each byte of
/// its head and its list of parts, seeded places in its image), changed
/// (each byte of its head and list, seeded places in its image) or a byte
/// longer, or from parts missing, a byte short, a byte longer or changed:
/// the install is refused and the node holds, and opens as, what it held
/// before, and goes on; installed whole, it holds the snapshot's cells. A
/// shard with no run files makes a snapshot of no parts, which installs.
#[test]
fn a_shard_snapshot_damaged_anywhere_is_refused_by_the_install_and_one_of_no_parts_installs() {
    let dir = tempfile::tempdir().unwrap();
    let source = loaded(&dir.path().join("source"));
    source.checkpoint().unwrap();
    write(&source, "Shared", shared_cells(&mut Gen(13), 30, 3.0));
    let shard = source.model().cube("Shared").unwrap().shard();
    let (manifest, parts) = (dir.path().join("manifest"), dir.path().join("parts"));
    let lsn = source.write_shard_snapshot(shard, &manifest, &parts).unwrap();
    let template = dir.path().join("replica");
    let replica = Database::open(config(&template)).unwrap();
    let (catalog_lsn, image) = source.write_catalog_image(Vec::new()).unwrap();
    replica.install_catalog_image(catalog_lsn, &image[..]).unwrap();
    let before = State::of(&replica);
    replica.shutdown().unwrap();
    drop(replica);
    let mut after = before.clone();
    for c in source.model().cubes().filter(|c| c.shard() == shard) {
        after.cells.insert(c.name().to_string(), State::of(&source).cells[c.name()].clone());
    }
    let whole = fs::read(&manifest).unwrap();
    let head = checkpoint::SNAPSHOT_STREAM_HEAD;
    let image_end = head + u64::from_le_bytes(whole[8..16].try_into().unwrap()) as usize;
    let part_names: Vec<String> =
        fs::read_dir(&parts).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(part_names.len() >= 2, "{part_names:?}");
    let mut g = Gen(0x2f6b_1d2c_88a1_0f3e);
    // (What is changed: the manifest, or a part by its name.)
    let mut cases: Vec<(String, Option<String>, Option<Vec<u8>>)> = vec![("whole".into(), None, Some(whole.clone()))];
    let mut cuts: BTreeSet<usize> = (0..=head).chain(image_end..whole.len()).collect();
    let mut flips: BTreeSet<usize> = (0..head).chain(image_end..whole.len()).collect();
    for _ in 0..16 {
        cuts.insert(head + g.below(image_end - head));
        flips.insert(head + g.below(image_end - head));
    }
    for n in cuts {
        cases.push((format!("the manifest cut to {n}"), None, Some(whole[..n].to_vec())));
    }
    for i in flips {
        let mut bad = whole.clone();
        bad[i] ^= 0x10;
        cases.push((format!("byte {i} of the manifest changed"), None, Some(bad)));
    }
    cases.push(("the manifest a byte longer".into(), None, Some([&whole[..], &[0u8]].concat())));
    for name in &part_names {
        let bytes = fs::read(parts.join(name)).unwrap();
        let mut changed = bytes.clone();
        let mid = changed.len() / 2;
        changed[mid] ^= 0x10;
        for (state, b) in [
            ("missing", None),
            ("a byte short", Some(bytes[..bytes.len() - 1].to_vec())),
            ("a byte longer", Some([&bytes[..], &[0u8]].concat())),
            ("changed", Some(changed)),
        ] {
            cases.push((format!("{name} {state}"), Some(name.clone()), b));
        }
    }
    let cases_dir = dir.path().join("cases");
    on_threads(&cases.iter().enumerate().collect::<Vec<_>>(), |(i, (what, part, bytes))| {
        let at = cases_dir.join(i.to_string());
        let (data, m, p) = (at.join("replica"), at.join("manifest"), at.join("parts"));
        copy_dir(&template, &data);
        copy_dir(&parts, &p);
        fs::copy(&manifest, &m).unwrap();
        let target = match part {
            Some(name) => p.join(name),
            None => m.clone(),
        };
        match bytes {
            Some(b) => fs::write(&target, b).unwrap(),
            None => fs::remove_file(&target).unwrap(),
        }
        let db = Database::open(config(&data)).unwrap();
        let installed = crate::store::checking_run_files(|| db.install_shard_snapshot(shard, lsn, &m, &p));
        if what == "whole" {
            installed.unwrap();
            assert!(State::of(&db) == after, "{what}: {}", State::of(&db).diff(&after));
            db.shutdown().unwrap();
            drop(db);
            opens_as(&data, &after, what);
            return;
        }
        match installed {
            Err(_) => {
                assert!(State::of(&db) == before, "{what}: refused, and changed: {}", State::of(&db).diff(&before));
                db.shutdown().unwrap();
                drop(db);
                opens_as(&data, &before, what);
                goes_on(&data, &before, what);
            }
            // (Only a part changed where the install does not read it.)
            Ok(()) => {
                assert!(part.is_some(), "{what}: installed");
                if let Err(e) = damage_found_or(&db, &after) {
                    panic!("{what}: {e}");
                }
            }
        }
    });

    // A shard with no run files: a snapshot of no parts.
    let empty = Database::open(config(&dir.path().join("few"))).unwrap();
    build(&empty);
    write(&empty, "Plain", vec![(vec!["a1".into(), "b1".into()], CellValue::Number(1.5))]);
    let shard = empty.model().cube("Plain").unwrap().shard();
    let (manifest, parts) = (dir.path().join("few manifest"), dir.path().join("few parts"));
    let lsn = empty.write_shard_snapshot(shard, &manifest, &parts).unwrap();
    assert_eq!(fs::read_dir(&parts).unwrap().count(), 0, "no parts");
    let data = dir.path().join("few replica");
    let replica = Database::open(config(&data)).unwrap();
    let (catalog_lsn, image) = empty.write_catalog_image(Vec::new()).unwrap();
    replica.install_catalog_image(catalog_lsn, &image[..]).unwrap();
    replica.install_shard_snapshot(shard, lsn, &manifest, &parts).unwrap();
    let want = State::of(&replica);
    assert_eq!(want.cells["Plain"], State::of(&empty).cells["Plain"]);
    replica.shutdown().unwrap();
    drop(replica);
    opens_as(&data, &want, "a snapshot of no parts installed");
}

/// The backup folder as a crash after every step of a backup leaves it
/// (a backup being written, `<name>.partial`, or the backup whole): only
/// whole backups are listed, each checks and opens as the database; the
/// next backup removes the one that did not finish.
#[test]
fn a_backup_a_crash_stopped_is_never_listed_and_the_next_removes_it() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let db = loaded(&data);
    let want = State::of(&db);
    db.shutdown().unwrap();
    drop(db);
    let with_backups = |data: &Path, root: &Path| {
        let mut c = config(data);
        c.storage.backup_directory = Some(root.to_path_buf());
        c.storage.backup_keep = 5;
        c
    };
    let root = dir.path().join("backups");
    fs::create_dir_all(&root).unwrap();
    let db = Database::open(with_backups(&data, &root)).unwrap();
    let (written, states) = crash_states(&root, &dir.path().join("crashes"), || db.backup());
    written.unwrap();
    db.shutdown().unwrap();
    drop(db);
    assert!(states.len() >= 4, "{:?}", steps(&states));
    let partial = |root: &Path| {
        files_of(root)
            .into_keys()
            .any(|p| p.components().any(|c| c.as_os_str().to_string_lossy().ends_with(".partial")))
    };
    assert!(states.iter().any(|(_, r)| partial(r)), "a backup being written is seen");
    on_threads(&states.iter().enumerate().collect::<Vec<_>>(), |(i, (what, root))| {
        let what = format!("a crash after step {i} ({what})");
        let data_i = dir.path().join(format!("data {i}"));
        copy_dir(&data, &data_i);
        let db = Database::open(with_backups(&data_i, root)).unwrap();
        let listed = db.backups().unwrap();
        let named = steps(&states).iter().position(|s| *s == "backup named").unwrap();
        assert_eq!(listed.len(), usize::from(*i >= named), "{what}: {listed:?}");
        db.backup().unwrap();
        assert!(!partial(root), "{what}: the backup that did not finish is left");
        let listed = db.backups().unwrap();
        db.shutdown().unwrap();
        drop(db);
        assert_eq!(listed.len(), usize::from(*i >= named) + 1, "{what}");
        for (path, _) in listed {
            verify_backup(&path).unwrap_or_else(|e| panic!("{what}: {e}"));
            opens_as(&path, &want, &format!("{what}: {}", path.display()));
        }
    });
}

/// A shard's log read from nothing (no checkpoint, or one taken before the
/// shard logged anything) whose first segment is gone starts at a later
/// record: the open is refused, saying where it starts, and the folder is
/// left as it was. Its beginning went with a checkpoint that is not there,
/// and the records after it would open a database without the cells
/// before them. With the segment there it opens with every cell.
#[test]
fn a_shard_log_read_from_nothing_without_its_first_segment_is_refused() {
    for checkpointed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let want = {
            let db = Database::open(config(&data)).unwrap();
            build(&db);
            if checkpointed {
                db.checkpoint().unwrap();
            }
            State::of(&db)
        };
        // Each open begins a segment: three, the cells of the first in the
        // first.
        let mut want = want;
        for round in 0..3 {
            let db = Database::open(config(&data)).unwrap();
            for i in 0..3 {
                write(
                    &db,
                    "Plain",
                    vec![(vec![format!("a{round}"), format!("b{i}")], CellValue::Number(f64::from(i + 1)))],
                );
            }
            want = State::of(&db);
        }
        let what = format!("checkpointed {checkpointed}");
        opens_as(&data, &want, &what);
        let shard = fs::read_dir(data.join("shards"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|d| {
                crate::wal::list_segments(d)
                    .unwrap()
                    .iter()
                    .filter(|(_, p)| fs::metadata(p).unwrap().len() > 12)
                    .count()
                    >= 3
            })
            .unwrap_or_else(|| panic!("{what}: a shard log of three segments"));
        let segments = crate::wal::list_segments(&shard).unwrap();
        let first = segments.iter().find(|(_, p)| fs::metadata(p).unwrap().len() > 12).unwrap().1.clone();
        fs::remove_file(&first).unwrap();
        let before = files_of(&data);
        let e = Database::open(config(&data)).err().unwrap_or_else(|| panic!("{what}: opened"));
        assert!(e.to_string().contains("with no checkpoint before it"), "{what}: {e}");
        assert!(files_of(&data) == before, "{what}: the folder is changed");
    }
}

/// Every file under `dir` with its length.
fn files_under(dir: &Path) -> Vec<(String, u64)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, u64)>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.file_type().unwrap().is_dir() {
                walk(base, &e.path(), out);
            } else {
                let name = e.path().strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                out.push((name, e.metadata().unwrap().len()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// A shard snapshot whose image is of another format (what a node of
/// another version would send) is refused before anything of it is read
/// or taken: the data folder holds the files it held, the snapshot's
/// parts are where they were, and the snapshot as it was written installs
/// afterwards. (The image's format was looked at last: its header was
/// decoded and every part taken into the data folder as a run file first,
/// and the files of a refused snapshot stayed there until a checkpoint.)
#[test]
fn a_shard_snapshot_of_another_image_format_is_refused_before_anything_of_it_is_taken() {
    let dir = tempfile::tempdir().unwrap();
    let source = loaded(&dir.path().join("source"));
    source.checkpoint().unwrap();
    write(&source, "Shared", shared_cells(&mut Gen(11), 30, 3.0));
    let shard = source.model().cube("Shared").unwrap().shard();
    let (manifest, parts) = (dir.path().join("manifest"), dir.path().join("parts"));
    let lsn = source.write_shard_snapshot(shard, &manifest, &parts).unwrap();
    assert!(fs::read_dir(&parts).unwrap().count() > 0, "a snapshot with parts");
    let data = dir.path().join("replica");
    let replica = Database::open(config(&data)).unwrap();
    let (catalog_lsn, image) = source.write_catalog_image(Vec::new()).unwrap();
    replica.install_catalog_image(catalog_lsn, &image[..]).unwrap();
    // The manifest with the format of its image said to be the one before.
    let mut bytes = fs::read(&manifest).unwrap();
    assert_eq!(&bytes[24..30], b"SDCKPT", "the image of a snapshot begins after its head");
    let format = u32::from_le_bytes(bytes[32..36].try_into().unwrap());
    bytes[32..36].copy_from_slice(&(format - 1).to_le_bytes());
    let other = dir.path().join("manifest of the format before");
    fs::write(&other, &bytes).unwrap();
    let (before, held, sent) = (State::of(&replica), files_under(&data), files_under(&parts));
    let e = replica.install_shard_snapshot(shard, lsn, &other, &parts).unwrap_err().to_string();
    assert!(e.contains(&format!("format {}", format - 1)) && e.contains(&format!("reads format {format}")), "{e}");
    assert!(e.contains("nothing of the snapshot is taken") && !e.contains("port the model"), "{e}");
    assert_eq!(files_under(&data), held, "files put into the data folder for a snapshot that is refused");
    assert_eq!(files_under(&parts), sent, "the snapshot's parts");
    assert!(State::of(&replica) == before, "refused, and changed: {}", State::of(&replica).diff(&before));
    // No image at all, and one cut before its format.
    for cut in [24usize, 30, 35] {
        let short = dir.path().join(format!("manifest cut at {cut}"));
        fs::write(&short, &bytes[..cut]).unwrap();
        assert!(replica.install_shard_snapshot(shard, lsn, &short, &parts).is_err(), "cut at {cut}");
        assert_eq!(files_under(&data), held, "cut at {cut}");
    }
    // The snapshot as it was written installs.
    replica.install_shard_snapshot(shard, lsn, &manifest, &parts).unwrap();
    assert_eq!(State::of(&replica).cells["Shared"], State::of(&source).cells["Shared"]);
}
