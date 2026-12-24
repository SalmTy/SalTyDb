//! A sandbox that was read is freed once nothing has it any more, and with
//! it all that reads of it made.

use std::sync::Weak;

use super::*;
use crate::{Database, DatabaseConfig, ElementType, Op, Transaction};

const OWNER: &str = "ann";

/// Cube Hold of Bay (b0 to b7, bT over them) and Tag (load, twice, a rule's
/// of load), and sandboxes S and T of it.
fn db() -> (tempfile::TempDir, Arc<Database>) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DatabaseConfig::in_dir("S", dir.path());
    config.storage.sync_mode = crate::config::SyncMode::Never;
    let db = Database::open(config).unwrap();
    let element = |dimension: &str, name: String, element_type| Op::AddElement {
        dimension: dimension.into(),
        hierarchy: String::new(),
        name,
        element_type,
    };
    let user =
        |name: &str| Op::CreateUser { name: name.into(), friendly_name: None, password_hash: None, enabled: true };
    let mut ops = vec![Op::CreateDimension { name: "Bay".into() }, Op::CreateDimension { name: "Tag".into() }];
    ops.extend((0..8).map(|i| element("Bay", format!("b{i}"), ElementType::Numeric)));
    ops.push(element("Bay", "bT".into(), ElementType::Consolidated));
    ops.extend((0..8).map(|i| Op::AddEdge {
        dimension: "Bay".into(),
        hierarchy: String::new(),
        parent: "bT".into(),
        child: format!("b{i}"),
        weight: 1.0,
    }));
    ops.extend(["load", "twice"].map(|t| element("Tag", t.into(), ElementType::Numeric)));
    ops.push(Op::CreateCube { name: "Hold".into(), dimensions: vec!["Bay".into(), "Tag".into()] });
    ops.push(Op::SetRules { cube: "Hold".into(), rules: Some("['twice'] = N: ['load'] * 2;".into()) });
    db.execute(ops).unwrap();
    db.execute(vec![user(OWNER), user("bob")]).unwrap();
    db.execute(["S", "T"].map(|name| Op::CreateSandbox { owner: OWNER.into(), name: name.into() }).to_vec()).unwrap();
    db.execute(vec![Op::WriteCells { cube: "Hold".into(), cells: vec![cell(7, 1.0)] }]).unwrap();
    (dir, db)
}

fn cell(bay: ElementId, v: f64) -> CellWrite {
    CellWrite { coords: vec![bay, 0], value: CellValue::Number(v) }
}

fn write(name: &str, bay: ElementId, v: f64) -> Op {
    Op::SandboxWrite { owner: OWNER.into(), name: name.into(), cube: "Hold".into(), cells: vec![cell(bay, v)] }
}

/// What a sandbox is and what reads of it made, watched.
struct Watched {
    sandbox: Weak<Sandbox>,
    view: Weak<Model>,
    overlay: Weak<Cube>,
    frozen: Weak<CellStore>,
    cells: Weak<Overlay>,
}

impl Watched {
    fn there(&self) -> [bool; 5] {
        [
            self.sandbox.strong_count() > 0,
            self.view.strong_count() > 0,
            self.overlay.strong_count() > 0,
            self.frozen.strong_count() > 0,
            self.cells.strong_count() > 0,
        ]
    }
}

/// Reads totals through sandbox `name` of `model`, plain and of a rule.
fn read(model: &Arc<Model>, name: &str) -> Watched {
    let s = model.sandbox(OWNER, name).unwrap();
    let view = s.view(model);
    assert_eq!(view.sandboxes().count(), 0);
    assert!(Arc::ptr_eq(&view, &s.view(model)), "the view is made once for reads of the same cells");
    let cube = view.cube("Hold").unwrap();
    let total = |tag: ElementId| match view.read_cell(cube, &[8, tag]).unwrap() {
        CellValue::Number(n) => n,
        CellValue::String(s) => panic!("{s}"),
    };
    assert_eq!(total(1), total(0) * 2.0);
    let state = s.state.lock();
    let held = &state.cubes[0];
    let built = held.built.lock();
    Watched {
        sandbox: Arc::downgrade(s),
        view: Arc::downgrade(&view),
        overlay: Arc::downgrade(cube),
        frozen: Arc::downgrade(&built.as_ref().unwrap().frozen),
        cells: Arc::downgrade(&held.cells),
    }
}

/// Two sandboxes written and read (each view is of a model that had both),
/// then `ends`: nothing of those of `gone` is there after it.
fn freed_by(what: &str, gone: &[&str], ends: impl FnOnce(Arc<Database>)) {
    let (_dir, db) = db();
    db.execute(vec![write("S", 0, 5.0), write("T", 1, 6.0)]).unwrap();
    let watched: Vec<Watched> = gone.iter().map(|name| read(&db.model(), name)).collect();
    // (The other's view last: it is of a model that had them, too.)
    let kept: Vec<_> = ["S", "T"].iter().filter(|n| !gone.contains(n)).map(|n| read(&db.model(), n)).collect();
    assert!(watched.iter().chain(&kept).all(|w| w.there() == [true; 5]));
    ends(db);
    crate::rules::forget_dropped();
    for (name, w) in gone.iter().zip(&watched) {
        assert_eq!(w.there(), [false; 5], "{what}: sandbox, view, overlay, frozen cells, cells of {name}");
    }
}

/// However a sandbox that was read ends or is replaced, it is freed, with
/// the model read through it, the overlay and the base's cells under it.
/// (The view held the model's sandboxes, and the sandbox held the view:
/// each one read and discarded stayed for the life of the process, with a
/// whole model.)
#[test]
fn a_sandbox_that_was_read_is_freed_with_what_reads_made() {
    let one = |op: Op| move |db: Arc<Database>| db.execute(vec![op]).map(drop).unwrap();
    let (owner, name) = (|| OWNER.to_string(), || "S".to_string());
    let discard = Op::DiscardSandbox { owner: owner(), name: name(), at_revision: None };
    freed_by("a discard", &["S"], one(discard));
    let publish = Op::PublishSandbox { owner: owner(), name: name(), at_revision: None };
    freed_by("a publish", &["S"], one(publish));
    freed_by("its deletion", &["S"], one(Op::DeleteSandbox { owner: owner(), name: name() }));
    let both = ["S", "T"].map(|n| Op::DeleteSandbox { owner: owner(), name: n.into() }).to_vec();
    freed_by("the deletion of both", &["S", "T"], |db| db.execute(both).map(drop).unwrap());
    freed_by("its owner's deletion", &["S", "T"], one(Op::DeleteUser { name: owner() }));
    freed_by("its cube's deletion", &["S", "T"], one(Op::DeleteCube { name: "Hold".into() }));
    freed_by("the database's closing", &["S", "T"], |db| {
        drop(Arc::into_inner(db).expect("the last hold of the database"));
    });
}

/// Sharing a sandbox makes it another, of the same cells: what was read of
/// the one before is freed.
#[test]
fn a_sandbox_shared_leaves_nothing_of_the_one_before() {
    let (_dir, db) = db();
    db.execute(vec![write("S", 0, 5.0)]).unwrap();
    let before = read(&db.model(), "S");
    db.execute(vec![Op::ShareSandbox { owner: OWNER.into(), name: "S".into(), users: vec!["bob".into()] }]).unwrap();
    assert_eq!(before.there()[..4], [false; 4]);
    let shared = read(&db.model(), "S");
    // (The one shared with is deleted: it is another once more.)
    db.execute(vec![Op::DeleteUser { name: "bob".into() }]).unwrap();
    assert_eq!(shared.there()[..4], [false; 4]);
}

/// A transaction that reads and writes a sandbox by turns (a process
/// working in one) keeps neither the models it read through nor a copy of
/// the cells for each write.
#[test]
fn a_transaction_that_reads_and_writes_a_sandbox_by_turns_keeps_one_of_it() {
    let (_dir, db) = db();
    db.execute(vec![write("S", 0, 5.0)]).unwrap();
    let base = db.model();
    let mut t: Transaction<'_> = db.begin();
    let cells_at = |t: &Transaction<'_>| t.model().sandbox(OWNER, "S").unwrap().cells_at("Hold");
    t.execute(vec![write("S", 1, 1.0)]).unwrap();
    let at = cells_at(&t);
    let mut views = Vec::new();
    for i in 0..5 {
        // (The cells are written elsewhere while they are watched.)
        views.push(Watched { cells: Weak::new(), ..read(&t.model(), "S") });
        t.execute(vec![write("S", 2, f64::from(i))]).unwrap();
        assert_eq!(cells_at(&t), at, "write {i} copied the cells");
    }
    for w in &views {
        assert_eq!([w.there()[1], w.there()[2]], [false; 2], "view and overlay");
    }
    drop(t);
    assert!(views.iter().all(|w| w.there() == [false; 5]), "a rollback leaves nothing");
    drop(base);
}
