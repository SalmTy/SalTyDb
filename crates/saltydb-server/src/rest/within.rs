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
                }
                s.view(&model)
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
        // The sandbox lies over the cube's cells: where they are not here,
        // the node that has them answers through its copy of the sandbox.
        if let Some(db) = self.inner.database().filter(|db| !db.serves_reads(cube)) {
            let base = self.inner.model();
            let sandbox =
                base.sandbox(&self.owner, &self.name).ok_or_else(|| Error::not_found("Sandbox", self.name.clone()))?;
            return Ok(db
                .read_remote_in_sandbox(cube, saltydb_core::places::Places::one(coords), sandbox)?
                .pop()
                .unwrap_or(CellValue::Number(0.0)));
        }
        if let Some(reads) = self.inner.reads() {
            return saltydb_core::mdx::CellSource::read_cell(&reads, model, cube, coords);
        }
        // (Its rules may read cubes of other nodes.)
        match self.inner.database() {
            Some(db) => db.routed(|| model.read_cell(cube, coords)),
            None => model.read_cell(cube, coords),
        }
    }
    fn sandbox(&self) -> Option<(String, String)> {
        Some((self.owner.clone(), self.name.clone()))
    }
}
