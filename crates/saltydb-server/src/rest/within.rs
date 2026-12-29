//! Requests that see more than the model as it is committed: the session's own
//! subsets, or a sandbox.

use super::*;

/// A request of a session that has subsets of its own: the model it sees
/// holds them.
pub(super) struct InSession<'a> {
    pub(super) inner: &'a mut dyn Backend,
    pub(super) subsets: crate::session_subsets::Entries,
    /// The view of the model last asked for.
    pub(super) seen: std::cell::RefCell<Option<(Arc<Model>, Arc<Model>)>>,
}

impl Backend for InSession<'_> {
    fn model(&self) -> Arc<Model> {
        let base = self.inner.model();
        let mut seen = self.seen.borrow_mut();
        if let Some((of, view)) = seen.as_ref() {
            if Arc::ptr_eq(of, &base) {
                return view.clone();
            }
        }
        let view = Arc::new(base.with_session_subsets(&self.subsets));
        *seen = Some((base, view.clone()));
        view
    }
    fn execute(&mut self, ops: Vec<Op>) -> saltydb_core::Result<()> {
        self.inner.execute(ops)
    }
    fn inner(&self) -> Option<&dyn Backend> {
        Some(&*self.inner)
    }
    fn session_subsets(&self) -> crate::session_subsets::Entries {
        self.subsets.clone()
    }
}

/// A request made inside a sandbox: it reads the model as the sandbox
/// shows it, and its cell writes go to the sandbox.
pub(super) struct Sandboxed<'a> {
    pub(super) inner: &'a mut dyn Backend,
    pub(super) owner: String,
    pub(super) name: String,
}

impl Backend for Sandboxed<'_> {
    fn model(&self) -> Arc<Model> {
        let model = self.inner.model();
        match model.sandbox(&self.owner, &self.name) {
            Some(s) => {
                // On a cluster, this node's copies of the cubes the sandbox
                // lies over first take in what it has seen written (the
                // overlays read their base as it is when they are made: a
                // write made through this node a moment before showed
                // through as the value before it).
                if let Some(db) = self.inner.database() {
                    for base in s.cubes().iter().filter_map(|c| model.cube(c).ok()) {
                        let _ = db.serves_reads(base);
                    }
                    return db.routed(|| s.view(&model));
                }
                match self.inner.reads() {
                    Some(reads) => reads.through(&model, s),
                    None => s.view(&model),
                }
            }
            None => model,
        }
    }
    fn execute(&mut self, ops: Vec<Op>) -> saltydb_core::Result<()> {
        let mut out = Vec::with_capacity(ops.len());
        for op in ops {
            out.push(match op {
                Op::WriteCells { cube, cells } if !cube.starts_with('}') => {
                    Op::SandboxWrite { owner: self.owner.clone(), name: self.name.clone(), cube, cells }
                }
                Op::IncrementCells { cube, .. } if !cube.starts_with('}') => {
                    return Err(Error::invalid(format!("cells of '{cube}' cannot be incremented inside a sandbox")));
                }
                other => other,
            });
        }
        self.inner.execute(out)
    }
    fn inner(&self) -> Option<&dyn Backend> {
        Some(&*self.inner)
    }
    fn read_cell(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> saltydb_core::Result<CellValue> {
        if let Some(reads) = self.inner.reads() {
            return saltydb_core::mdx::CellSource::read_cell(&reads, model, cube, coords);
        }
        // The sandbox lies over the cube's cells: where they are not here,
        // the node that has them answers through its copy of the sandbox (the
        // model says which), and so for the cubes the cell's rules read.
        match self.inner.database() {
            Some(db) => saltydb_core::mdx::CellSource::read_cell(&**db, model, cube, coords),
            None => model.read_cell(cube, coords),
        }
    }
    fn sandbox(&self) -> Option<(String, String)> {
        Some((self.owner.clone(), self.name.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use saltydb_core::database::{Holder, Remote, RemoteExecuted};
    use saltydb_core::places::{LeafCells, Places};
    use saltydb_core::CellWrite;
    use std::sync::Weak;
    use std::time::Duration;

    /// A cluster of one node whose copy of the cells is behind: the entry
    /// `late` is one its leader has, and is applied here a while after the
    /// leader was asked how far it is.
    struct Behind {
        db: Weak<Database>,
        late: Arc<parking_lot::Mutex<Option<Op>>>,
    }

    fn apply(db: &Database, ops: &[Op]) -> saltydb_core::Result<u64> {
        let (write, _accepted) = db.prepare_shard(0, ops, &Holder::default())?;
        db.apply_shard_entry(0, db.applied_lsn(Some(0)) + 1, 1, &write, ops)?
    }

    impl Remote for Behind {
        fn execute_as(
            &self,
            _: &str,
            shard: Option<u32>,
            ops: Vec<Op>,
            _: &Holder,
        ) -> saltydb_core::Result<RemoteExecuted> {
            let db = self.db.upgrade().unwrap();
            if shard.is_some() {
                return Ok(RemoteExecuted { lsn: apply(&db, &ops)?, catalog_lsn: 0 });
            }
            let ops = db.prepare_catalog(ops)?;
            let lsn = db.apply_catalog_entry(db.last_lsn() + 1, 1, &ops)??;
            Ok(RemoteExecuted { lsn, catalog_lsn: lsn })
        }
        fn read_cells(&self, _: &str, _: u32, _: &str, at: Places) -> saltydb_core::Result<Vec<CellValue>> {
            let db = self.db.upgrade().unwrap();
            db.saw_positions(&[(0, db.applied_lsn(Some(0)) + 1)]);
            let late = self.late.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                let mut late = late.lock();
                if let Some(op) = late.take() {
                    apply(&db, &[op]).unwrap();
                }
            });
            Ok(vec![CellValue::Number(0.0); at.len()])
        }
        fn serves_reads(&self, _: &str, _: u32) -> bool {
            false
        }
        fn leader_committed(&self, _: &str, _: u32) -> Option<u64> {
            Some(if self.late.lock().is_some() { u64::MAX } else { 0 })
        }
        fn lock_cube(&self, _: &str, _: u32, _: &str, _: u64, _: Duration, _: Duration) -> saltydb_core::Result<u64> {
            Ok(0)
        }
        fn unlock_cube(&self, _: &str, _: u32, _: &str, _: u64) -> saltydb_core::Result<()> {
            Ok(())
        }
        fn renew_cube(&self, _: &str, _: u32, _: &str, _: u64, _: Duration) -> saltydb_core::Result<bool> {
            Ok(true)
        }
        fn cube_cells(
            &self,
            _: &str,
            _: u32,
            _: &str,
            _: u64,
            _: (usize, usize),
        ) -> saltydb_core::Result<Option<Vec<CellWrite>>> {
            Ok(None)
        }
        fn cube_cell_count(&self, _: &str, _: u32, _: &str) -> saltydb_core::Result<u64> {
            Ok(0)
        }
        fn shard_applied_everywhere(&self, _: &str, _: u32, _: u64) -> saltydb_core::Result<bool> {
            Ok(true)
        }
        fn node_number(&self) -> u64 {
            1
        }
        fn leaf_cells(&self, _: &str, _: u32, _: &str, _: Vec<ElementId>) -> saltydb_core::Result<LeafCells> {
            Ok(LeafCells::default())
        }
    }

    /// A change set reads through a sandbox the cells beneath it as its node's
    /// copy has them once it has come up to the leader, however late that is:
    /// the sandbox was laid over the copy as it was, and went on showing that.
    #[test]
    fn a_sandbox_is_looked_through_once_the_copy_beneath_has_come_up() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = saltydb_core::DatabaseConfig::in_dir("D", dir.path());
        c.storage.sync_mode = saltydb_core::config::SyncMode::Never;
        c.sharding.shards = 1;
        c.sharding.role = Some(saltydb_core::config::ClusterRole { catalog: true, follower_reads: true });
        let db = Database::open(c).unwrap();
        db.place_shards(1, &[0].into_iter().collect());
        let late = Arc::new(parking_lot::Mutex::new(None));
        db.set_remote(Arc::new(Behind { db: Arc::downgrade(&db), late: late.clone() }));
        let mut ops = Vec::new();
        for (d, names) in [("Row", &["a", "b"][..]), ("Unit", &["n"][..])] {
            ops.push(Op::CreateDimension { name: d.into() });
            ops.extend(names.iter().map(|n| Op::AddElement {
                dimension: d.into(),
                hierarchy: String::new(),
                name: (*n).into(),
                element_type: saltydb_core::ElementType::Numeric,
            }));
        }
        ops.push(Op::CreateCube { name: "Pier".into(), dimensions: vec!["Row".into(), "Unit".into()] });
        ops.push(Op::CreateSandbox { owner: "ann".into(), name: "Plan".into() });
        Database::execute(&db, ops).unwrap();
        let at = |row: &str| db.model().resolve(db.model().cube("Pier").unwrap(), &[row.into(), "n".into()]).unwrap();
        let (a, b) = (at("a"), at("b"));
        let cell = |k: &[ElementId], v: f64| vec![CellWrite { coords: k.to_vec(), value: CellValue::Number(v) }];
        let into = |k: &[ElementId], v| Op::SandboxWrite {
            owner: "ann".into(),
            name: "Plan".into(),
            cube: "Pier".into(),
            cells: cell(k, v),
        };
        Database::execute(&db, vec![into(&a, 5.0)]).unwrap();
        *late.lock() = Some(Op::WriteCells { cube: "Pier".into(), cells: cell(&b, 9.0) });
        let mut txn = db.begin();
        let request = Sandboxed { inner: &mut txn, owner: "ann".into(), name: "Plan".into() };
        let model = request.model();
        let read = |k: &[ElementId]| request.read_cell(&model, model.cube("Pier").unwrap(), k).unwrap();
        assert_eq!((read(&a), read(&b)), (CellValue::Number(5.0), CellValue::Number(9.0)));
    }
}
