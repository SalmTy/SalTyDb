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
                // lies over first take in what it has seen written.
                if let Some(db) = self.inner.database() {
                    return db.through(&model, s);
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

    /// When the entry a [`Behind`] node lacks is applied there.
    #[derive(Clone, Copy, PartialEq)]
    enum Comes {
        /// A while after its leader was asked for cells, or how far it is.
        OnceCellsAreAsked,
        /// A while after it was asked whether the copy is up to date.
        OnceLookedAt,
        /// When the test applies it.
        ByHand,
    }

    /// A cluster of one node whose copy of the cells is behind: the entry
    /// `late` is one its leader has.
    struct Behind {
        db: Weak<Database>,
        late: Arc<parking_lot::Mutex<Option<(u32, Op)>>>,
        comes: Comes,
        /// How often cells were read at the leader through a sandbox.
        asked: std::sync::atomic::AtomicUsize,
    }

    fn apply(db: &Database, shard: u32, ops: &[Op]) -> saltydb_core::Result<u64> {
        let (write, _accepted) = db.prepare_shard(shard, ops, &Holder::default())?;
        db.apply_shard_entry(shard, db.applied_lsn(Some(shard)) + 1, 1, &write, ops)?
    }

    impl Behind {
        fn come_later(&self) {
            let (db, late) = (self.db.upgrade().unwrap(), self.late.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                come(&db, &late);
            });
        }
    }

    fn come(db: &Database, late: &parking_lot::Mutex<Option<(u32, Op)>>) {
        let mut late = late.lock();
        if let Some((shard, op)) = late.take() {
            apply(db, shard, &[op]).unwrap();
        }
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
            if let Some(shard) = shard {
                return Ok(RemoteExecuted { lsn: apply(&db, shard, &ops)?, catalog_lsn: 0 });
            }
            let ops = db.prepare_catalog(ops)?;
            let lsn = db.apply_catalog_entry(db.last_lsn() + 1, 1, &ops)??;
            Ok(RemoteExecuted { lsn, catalog_lsn: lsn })
        }
        fn read_cells(&self, _: &str, shard: u32, _: &str, at: Places) -> saltydb_core::Result<Vec<CellValue>> {
            let db = self.db.upgrade().unwrap();
            if self.late.lock().as_ref().is_some_and(|(late, _)| *late == shard) {
                db.saw_positions(&[(shard, db.applied_lsn(Some(shard)) + 1)]);
                self.come_later();
            }
            Ok(vec![CellValue::Number(0.0); at.len()])
        }
        /// (The leader has the entry: read once it is applied.)
        fn read_cells_in_sandbox(
            &self,
            _: &str,
            _: u32,
            cube: &str,
            places: Places,
            at: saltydb_core::SandboxAt,
        ) -> saltydb_core::Result<Vec<CellValue>> {
            self.asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let db = self.db.upgrade().unwrap();
            assert!(self.late.lock().is_none(), "the leader's cells are asked for before the test has them");
            let model = db.model();
            let seen = model.sandbox(&at.owner, &at.name).unwrap().view(&model);
            seen.read_many(seen.cube(cube)?, &places.refs())
        }
        fn serves_reads(&self, _: &str, _: u32) -> bool {
            false
        }
        fn leader_committed(&self, _: &str, shard: u32) -> Option<u64> {
            let late = self.late.lock().as_ref().is_some_and(|(late, _)| *late == shard);
            if late && self.comes == Comes::OnceLookedAt {
                self.come_later();
            }
            let applied = self.db.upgrade().unwrap().applied_lsn(Some(shard));
            Some(applied + u64::from(late))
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

    /// A node with cubes Pier and Berth on two shards (Berth's leaves are ten
    /// times Pier's), and a sandbox of ann's that has changed `a` of Pier to
    /// 5; its copy of Pier has yet to take in the 9 written to `b`.
    struct Node {
        db: Arc<Database>,
        remote: Arc<Behind>,
        a: Vec<ElementId>,
        b: Vec<ElementId>,
        dir: tempfile::TempDir,
    }

    fn behind(comes: Comes) -> Node {
        let dir = tempfile::tempdir().unwrap();
        let mut c = saltydb_core::DatabaseConfig::in_dir("D", dir.path());
        c.storage.sync_mode = saltydb_core::config::SyncMode::Never;
        c.sharding.shards = 2;
        c.sharding.role = Some(saltydb_core::config::ClusterRole { catalog: true, follower_reads: true });
        let db = Database::open(c).unwrap();
        db.place_shards(2, &[0, 1].into_iter().collect());
        let late = Arc::new(parking_lot::Mutex::new(None));
        let remote = Arc::new(Behind { db: Arc::downgrade(&db), late, comes, asked: Default::default() });
        db.set_remote(remote.clone());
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
        for cube in ["Pier", "Berth"] {
            ops.push(Op::CreateCube { name: cube.into(), dimensions: vec!["Row".into(), "Unit".into()] });
        }
        ops.push(Op::CreateSandbox { owner: "ann".into(), name: "Plan".into() });
        Database::execute(&db, ops).unwrap();
        let rules = "['n'] = N: DB('Pier', !Row, !Unit) * 10;";
        Database::execute(&db, vec![Op::SetRules { cube: "Berth".into(), rules: Some(rules.into()) }]).unwrap();
        let model = db.model();
        let at = |row: &str| model.resolve(model.cube("Pier").unwrap(), &[row.into(), "n".into()]).unwrap();
        let (a, b) = (at("a"), at("b"));
        let cell = |k: &[ElementId], v: f64| vec![CellWrite { coords: k.to_vec(), value: CellValue::Number(v) }];
        let into =
            Op::SandboxWrite { owner: "ann".into(), name: "Plan".into(), cube: "Pier".into(), cells: cell(&a, 5.0) };
        Database::execute(&db, vec![into]).unwrap();
        let shard = |cube: &str| model.cube(cube).unwrap().shard();
        assert_ne!(shard("Pier"), shard("Berth"));
        *remote.late.lock() = Some((shard("Pier"), Op::WriteCells { cube: "Pier".into(), cells: cell(&b, 9.0) }));
        Node { db, remote, a, b, dir }
    }

    /// A change set reads through a sandbox the cells beneath it as its node's
    /// copy has them once it has come up to the leader, however late that is:
    /// the sandbox was laid over the copy as it was, and went on showing that.
    #[test]
    fn a_sandbox_is_looked_through_once_the_copy_beneath_has_come_up() {
        let node = behind(Comes::OnceCellsAreAsked);
        let mut txn = node.db.begin();
        let request = Sandboxed { inner: &mut txn, owner: "ann".into(), name: "Plan".into() };
        let model = request.model();
        let read = |k: &[ElementId]| request.read_cell(&model, model.cube("Pier").unwrap(), k).unwrap();
        assert_eq!((read(&node.a), read(&node.b)), (CellValue::Number(5.0), CellValue::Number(9.0)));
    }

    /// A request in a sandbox whose node's copy did not come up in the time it
    /// is waited for, and does just after, reads what the leader has: the
    /// sandbox lies over what the copy was, and that was shown once the copy was
    /// found to be up. The cell itself and one whose rule reads it. The next
    /// request reads them here.
    #[test]
    fn a_copy_that_comes_up_just_after_a_sandbox_was_laid_over_it_shows_nothing_old() {
        let node = behind(Comes::ByHand);
        let read = |cube: &str, late: bool| {
            let mut db = node.db.clone();
            let request = Sandboxed { inner: &mut db, owner: "ann".into(), name: "Plan".into() };
            let model = request.model();
            if late {
                come(&node.db, &node.remote.late);
            }
            [&node.a, &node.b]
                .map(|k| request.read_cell(&model, model.cube(cube).unwrap(), k).unwrap().as_number().unwrap())
        };
        let asked = || node.remote.asked.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(read("Pier", true), [5.0, 9.0]);
        assert_eq!(asked(), 2);
        assert_eq!((read("Pier", false), read("Berth", false)), ([5.0, 9.0], [50.0, 90.0]));
        assert_eq!(asked(), 2, "a copy that is up is read here");
        let node = behind(Comes::ByHand);
        // (Looked through before, as by a change set: that view is not taken.)
        let base = node.db.model();
        let _before = base.sandbox("ann", "Plan").unwrap().view(&base);
        let mut db = node.db.clone();
        let request = Sandboxed { inner: &mut db, owner: "ann".into(), name: "Plan".into() };
        let model = request.model();
        come(&node.db, &node.remote.late);
        let ruled = request.read_cell(&model, model.cube("Berth").unwrap(), &node.b).unwrap();
        assert_eq!(ruled, CellValue::Number(90.0));
        // As it is for a request another node asks this one, which leads the
        // cube whose rule reads the other.
        let node = behind(Comes::ByHand);
        let base = node.db.model();
        let model = crate::cluster::sandbox_view(&node.db, &base.sandbox("ann", "Plan").unwrap().at()).unwrap();
        come(&node.db, &node.remote.late);
        let ruled = node.db.routed(|| model.read_cell(model.cube("Berth").unwrap(), &node.b)).unwrap();
        assert_eq!(ruled, CellValue::Number(90.0));
    }

    /// A node asked for cells through a sandbox that has been deleted since the
    /// asking node saw it, or made anew under its name, says so, and at once: it
    /// read the new one in the place of the old, and waited five seconds for one
    /// that was gone. (The sandbox as it goes on is the same.)
    #[test]
    fn a_sandbox_made_anew_is_not_read_for_the_one_before() {
        let node = behind(Comes::ByHand);
        come(&node.db, &node.remote.late);
        let run = |op: Op| Database::execute(&node.db, vec![op]).unwrap();
        let (owner, name) = (|| "ann".to_string(), || "Plan".to_string());
        let write = |v: f64| {
            let cells = vec![CellWrite { coords: node.a.clone(), value: CellValue::Number(v) }];
            run(Op::SandboxWrite { owner: owner(), name: name(), cube: "Pier".into(), cells })
        };
        let seen = node.db.model().sandbox("ann", "Plan").unwrap().at();
        let read = |at: &saltydb_core::SandboxAt| {
            let model = crate::cluster::sandbox_view(&node.db, at).map_err(|e| e.to_string())?;
            Ok::<_, String>(model.read_cell(model.cube("Pier").unwrap(), &node.a).unwrap())
        };
        write(6.0);
        run(Op::DiscardSandbox { owner: owner(), name: name(), at_revision: None });
        write(6.0);
        assert_eq!(read(&seen), Ok(CellValue::Number(6.0)));
        run(Op::DeleteSandbox { owner: owner(), name: name() });
        let begun = std::time::Instant::now();
        assert!(read(&seen).unwrap_err().contains("was deleted, or made anew"));
        run(Op::CreateSandbox { owner: owner(), name: name() });
        assert!(read(&seen).is_err());
        (0..4).for_each(|_| _ = write(7.0));
        assert!(read(&seen).unwrap_err().contains("was deleted, or made anew"));
        assert!(begun.elapsed() < Duration::from_secs(4), "nothing is waited for");
        let now = node.db.model().sandbox("ann", "Plan").unwrap().at();
        assert_eq!(read(&now), Ok(CellValue::Number(7.0)));
    }

    /// A sandbox read from an image (a node started again) is the one another
    /// node saw made, and one made since the image is told from it.
    #[test]
    fn a_sandbox_of_an_image_is_the_one_seen_before() {
        let node = behind(Comes::ByHand);
        let sandbox = |db: &Database| db.model().sandbox("ann", "Plan").unwrap().clone();
        let made = sandbox(&node.db).at();
        node.db.checkpoint().unwrap();
        let config = node.db.config().clone();
        let Node { db, remote, dir, .. } = node;
        drop((db, remote));
        let db = Database::open(config).unwrap();
        let back = sandbox(&db);
        assert!(!back.made_after(&made));
        assert!(back.at().there_at >= made.there_at);
        let mut next = db.last_lsn();
        let mut apply = |op: Op| {
            next += 1;
            db.apply_catalog_entry(next, 1, &[op]).unwrap().unwrap()
        };
        apply(Op::DeleteSandbox { owner: "ann".into(), name: "Plan".into() });
        apply(Op::CreateSandbox { owner: "ann".into(), name: "Plan".into() });
        assert!(sandbox(&db).made_after(&made) && sandbox(&db).made_after(&back.at()));
        assert!(!sandbox(&db).made_after(&sandbox(&db).at()));
        // (Started again without another image: as its log has it.)
        let config = db.config().clone();
        drop(db);
        let db = Database::open(config).unwrap();
        assert!(sandbox(&db).made_after(&made) && sandbox(&db).made_after(&back.at()));
        drop((db, dir));
    }

    /// A process run in a sandbox sees a write made a moment before in a cube
    /// that only a rule reads, where this node's copy of that cube has yet to
    /// take it in as the run comes to it: the run laid the sandbox over the copy
    /// first, and found the copy to be up after.
    #[test]
    fn a_run_in_a_sandbox_sees_a_write_of_a_moment_before_through_a_rule() {
        let node = behind(Comes::OnceLookedAt);
        let process = saltydb_core::ti::Process {
            // (The first cell read is the one that was written.)
            prolog: "x = CellGetN('Berth', 'b', 'n');\ny = CellGetN('Berth', 'a', 'n');\n\
                     IF(x <> 90 % y <> 50);\nItemReject(NumberToString(x));\nProcessError;\nENDIF;"
                .into(),
            ..saltydb_core::ti::Process::new("Look")
        };
        let mut env = saltydb_ti::Env::new(node.dir.path().to_path_buf(), "ann");
        env.sandbox = Some(("ann".into(), "Plan".into()));
        let outcome = saltydb_ti::execute_definition(&node.db, &process, &[], &env).unwrap();
        assert!(node.remote.late.lock().is_none(), "the copy came up as the run went on");
        assert!(matches!(outcome.status, saltydb_ti::Status::CompletedSuccessfully), "{:?}", outcome.log);
    }
}
