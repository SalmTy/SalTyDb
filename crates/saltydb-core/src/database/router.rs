//! Where the rules of a clustered database's cubes read the cubes other
//! nodes lead.

use super::*;

impl Database {
    /// The model as `sandbox` shows it, for reads outside a run or a change
    /// set (theirs: see `RunReads::through`). The sandbox's overlays lie over
    /// the cells as they are when it is looked through: this node's copies come
    /// up to their leaders first, and what one that did not in time has of a
    /// cube is not read, by this view, also once it has. (Read then, it was the
    /// cells of before that were shown, with no error.)
    pub fn through(&self, model: &Arc<Model>, sandbox: &crate::sandbox::Sandbox) -> Arc<Model> {
        self.routed(|| sandbox.view_over(model, |cube| !self.serves_reads(cube)))
    }

    /// Cells for a right, read where the cube's reads are served; `through` a
    /// sandbox where that is another node (see [`Database::read_remote`]).
    pub(super) fn cells_telling(
        &self,
        model: &Model,
        cube: &Cube,
        coords: Places,
        through: Option<SandboxAt>,
    ) -> Result<Vec<(CellValue, bool)>> {
        if self.serves_reads(cube) {
            return crate::rules::read_telling(model, cube, &coords.refs());
        }
        self.ask_remote(cube, coords, |remote, coords| {
            remote.read_cells_telling(self.name(), cube.shard(), cube.name(), coords, through)
        })
    }

    /// The stored leaves beneath a cell, from the node that serves the cube's
    /// reads; `through` a sandbox, as it shows them. (Without it a value was
    /// spread by the leaves of the base.)
    pub(super) fn leaves_elsewhere(
        &self,
        cube: &Cube,
        under: &[ElementId],
        through: Option<SandboxAt>,
    ) -> Result<Vec<(Vec<ElementId>, f64)>> {
        let remote = self.remote.read().clone().expect("a node that does not serve a cube's reads has others");
        self.refuse_if_unfinished(cube.shard())?;
        let (name, shard, at) = (self.name(), cube.shard(), under.to_vec());
        let leaves = match through {
            None => remote.leaf_cells(name, shard, cube.name(), at)?,
            Some(sandbox) => remote.leaf_cells_in_sandbox(name, shard, cube.name(), at, sandbox)?,
        };
        leaves.into_pairs_of(under.len())
    }

    /// As [`Self::cells_telling`], of a cell at totals made for a query.
    pub(super) fn total_telling(
        &self,
        model: &Model,
        cube: &Cube,
        coords: &[ElementId],
        totals: &crate::rules::Totals,
        through: Option<SandboxAt>,
    ) -> Result<(CellValue, bool)> {
        if self.serves_reads(cube) {
            return crate::rules::read_total_telling(model, cube, coords, totals);
        }
        self.remote_total(cube, |remote| {
            remote.read_total_telling(self.name(), cube.shard(), cube.name(), (coords, totals), through)
        })
    }
}

impl crate::rules::CellRouter for Database {
    fn read(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> Result<CellValue> {
        self.read_one(model, cube, coords)
    }

    fn read_many(&self, model: &Model, cube: &Cube, coords: Places) -> Result<Vec<CellValue>> {
        self.read_cells(model, cube, coords)
    }

    fn read_telling(&self, model: &Model, cube: &Cube, coords: Places) -> Result<Vec<(CellValue, bool)>> {
        self.cells_telling(model, cube, coords, model.seen_through())
    }

    fn read_total(
        &self,
        model: &Model,
        cube: &Cube,
        coords: &[ElementId],
        totals: &crate::rules::Totals,
    ) -> Result<CellValue> {
        self.total_at(model, cube, coords, totals, model.seen_through())
    }

    fn read_total_telling(
        &self,
        model: &Model,
        cube: &Cube,
        coords: &[ElementId],
        totals: &crate::rules::Totals,
    ) -> Result<(CellValue, bool)> {
        self.total_telling(model, cube, coords, totals, model.seen_through())
    }

    fn shared(&self) -> Option<Arc<dyn crate::rules::CellRouter + Send + Sync>> {
        Database::shared(self).map(|db| db as Arc<dyn crate::rules::CellRouter + Send + Sync>)
    }

    fn local(&self, cube: &Cube) -> bool {
        self.serves_reads(cube)
    }
}
