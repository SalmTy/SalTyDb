//! Small models for the tests, and one thread that does one work after
//! another.

use saltydb_core::config::SyncMode;
use saltydb_core::{CellValue, CellWrite, Database, DatabaseConfig, ElementSpec, ElementType, Model, Op};
use std::sync::Arc;

pub struct Kit {
    pub db: Arc<Database>,
    _dir: tempfile::TempDir,
}

/// A database of `name` with dimension `Q` (`leaves`, and `QT` over all of
/// them), dimension `M` (`v`, `w`, `x`) and the cubes named, all over both.
pub fn open(name: &str, leaves: &[&str], cubes: &[&str]) -> Kit {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DatabaseConfig::in_dir(name, dir.path());
    config.storage.sync_mode = SyncMode::Never;
    let db = Database::open(config).unwrap();
    let mut ops = vec![Op::CreateDimension { name: "Q".into() }, Op::CreateDimension { name: "M".into() }];
    let add = |dimension: &str, name: &str, element_type| Op::AddElement {
        dimension: dimension.into(),
        hierarchy: String::new(),
        name: name.into(),
        element_type,
    };
    ops.push(add("Q", "QT", ElementType::Consolidated));
    for leaf in leaves {
        ops.push(add("Q", leaf, ElementType::Numeric));
        ops.push(edge("QT", leaf, 1.0));
    }
    ops.extend(["v", "w", "x"].map(|m| add("M", m, ElementType::Numeric)));
    for cube in cubes {
        ops.push(Op::CreateCube { name: (*cube).into(), dimensions: vec!["Q".into(), "M".into()] });
    }
    db.execute(ops).unwrap();
    Kit { db, _dir: dir }
}

pub fn edge(parent: &str, child: &str, weight: f64) -> Op {
    Op::AddEdge { dimension: "Q".into(), hierarchy: String::new(), parent: parent.into(), child: child.into(), weight }
}

pub fn rules(cube: &str, text: &str) -> Op {
    Op::SetRules { cube: cube.into(), rules: (!text.is_empty()).then(|| text.to_string()) }
}

pub fn write(model: &Model, cube: &str, at: [&str; 2], value: f64) -> Op {
    let coords = model.resolve(model.cube(cube).unwrap(), &at.map(ElementSpec::from)).unwrap();
    Op::WriteCells { cube: cube.into(), cells: vec![CellWrite { coords, value: CellValue::Number(value) }] }
}

pub fn read(model: &Model, cube: &str, at: [&str; 2]) -> f64 {
    let cube = model.cube(cube).unwrap();
    let coords = model.resolve(cube, &at.map(ElementSpec::from)).unwrap();
    match model.read_cell(cube, &coords).unwrap() {
        CellValue::Number(n) => n,
        other => panic!("{at:?}: {other:?}"),
    }
}

impl Kit {
    /// The database closed and opened again from its log.
    pub fn reopened(self) -> Kit {
        let Kit { db, _dir } = self;
        let config = db.config().clone();
        assert_eq!(Arc::strong_count(&db), 1);
        drop(db);
        Kit { db: Database::open(config).unwrap(), _dir }
    }

    pub fn run(&self, ops: Vec<Op>) {
        self.db.execute(ops).unwrap();
    }

    pub fn put(&self, cube: &str, at: [&str; 2], value: f64) {
        self.run(vec![write(&self.db.model(), cube, at, value)]);
    }

    /// The cell as a query reads it: at a snapshot of every cube.
    pub fn query(&self, cube: &str, at: [&str; 2]) -> f64 {
        self.query_of(&self.db.model(), cube, at)
    }

    pub fn sandbox(&self, owner: &str, name: &str) {
        self.run(vec![Op::CreateSandbox { owner: owner.into(), name: name.into() }]);
    }

    /// `query`, of the model as a sandbox or a transaction shows it.
    pub fn query_of(&self, model: &Model, cube: &str, at: [&str; 2]) -> f64 {
        let cubes: Vec<_> = model.cubes().cloned().collect();
        let _snapshot = saltydb_core::cube::Snapshot::take(&cubes);
        read(model, cube, at)
    }
}

/// What the model shows in a user's sandbox.
pub fn seen_in(model: &Arc<Model>, owner: &str, name: &str) -> Arc<Model> {
    model.sandbox(owner, name).unwrap().view(model)
}

pub fn sandbox_write(model: &Model, owner: &str, name: &str, cube: &str, at: [&str; 2], value: f64) -> Op {
    let Op::WriteCells { cube, cells } = write(model, cube, at, value) else { unreachable!() };
    Op::SandboxWrite { owner: owner.into(), name: name.into(), cube, cells }
}

/// The work done left this thread as a new one.
#[track_caller]
pub fn clean() {
    assert_eq!(saltydb_core::kept_threads::left_here(), Vec::<&str>::new());
}
