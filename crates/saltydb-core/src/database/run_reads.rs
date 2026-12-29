//! The cells a process run reads on a cluster.
//!
//! A run reads cells by many roads: cell by cell, as a view of a cube or its
//! stored cells, through rules that read other cubes. It sees its own changes
//! in them, which are on this node alone, while the cells may be on others.
//! Where this node leads a cube's shard, or its copy is as far as the leader's,
//! they are read here. A cube the run has changed nothing of is asked for at
//! the shard's leader. And where both are needed, the run's changes and cells
//! this node has no copy of, a stored cell is put together from the two, and
//! anything more is refused: read from the copy that is not here it was 0.

use super::*;
use crate::places::Places;
use crate::unreached::noted;

/// How long a run waits for this node's copy of a shard to come as far as the
/// shard's leader was when it was asked.
const CATCH_UP_FOR: Duration = Duration::from_secs(10);

/// The reads of a run: its database, and the model the run's changes are
/// changes of.
pub struct RunReads<D> {
    db: D,
    of: Arc<ReadsOf>,
}

/// What the reads of a run go by.
pub(super) struct ReadsOf {
    /// The model its transaction began on.
    base: RwLock<Arc<Model>>,
    /// The run's own copies of cubes whose cells here were seen to be as far
    /// as the leader's: asked once a copy (the cubes a run writes are its own
    /// until it ends).
    caught_up: Mutex<std::collections::HashSet<u64>>,
}

impl ReadsOf {
    pub(super) fn new(base: Arc<Model>) -> Arc<ReadsOf> {
        Arc::new(ReadsOf { base: RwLock::new(base), caught_up: Mutex::default() })
    }

    /// The run goes on in another transaction.
    pub(super) fn goes_on_from(&self, base: Arc<Model>) {
        *self.base.write() = base;
        self.caught_up.lock().clear();
    }
}

impl<D: std::ops::Deref<Target = Database> + Sync> RunReads<D> {
    /// Whether the cells of `cube` (as the run's model has it) are read here.
    fn here(&self, cube: &Cube) -> bool {
        if self.db.config.sharding.role.is_none() || cube.is_control() || cube.is_cleared() {
            return true;
        }
        if cube.is_private() && self.of.caught_up.lock().contains(&(cube.instance())) {
            return true;
        }
        // (A cube the run made is nowhere else.)
        let base = self.of.base.read().clone();
        base.cube(cube.name()).map_or(true, |c| c.created_ms() != cube.created_ms()) || self.db.serves_reads(cube)
    }

    /// Whether the run has changed a dimension of `cube`.
    fn reshaped(&self, model: &Model, cube: &Cube) -> bool {
        let base = self.of.base.read().clone();
        cube.dimensions().iter().any(|d| match (model.dimension(d), base.dimension(d)) {
            (Ok(now), Ok(then)) => !Arc::ptr_eq(now, then),
            _ => true,
        })
    }

    /// Whether another node reads `cube` as the run does: the run has changed
    /// nothing of it, nor of what its rules read: cubes, and dimensions their
    /// functions name (a rate kept as an attribute: a run that had set it was
    /// given the cell by the rate of before).
    fn as_others_see_it(&self, model: &Model, cube: &Cube) -> bool {
        if cube.is_private() || self.reshaped(model, cube) || self.other_rules(model, cube) {
            return false;
        }
        if model.cube_rules(cube).is_none() {
            return true;
        }
        let base = self.of.base.read().clone();
        let untouched = |name: &str| match (model.cube(name), base.cube(name)) {
            (Ok(now), Ok(then)) => Arc::ptr_eq(now, then) && !self.other_rules(model, now),
            (Err(_), Err(_)) => true,
            _ => false,
        };
        let unchanged = |name: &str| match (model.dimension(name), base.dimension(name)) {
            (Ok(now), Ok(then)) => Arc::ptr_eq(now, then),
            (Err(_), Err(_)) => true,
            _ => false,
        };
        let shaped = |name: &str| model.cube(name).map_or(true, |c| c.dimensions().iter().all(|d| unchanged(d)));
        match crate::rules::cubes_and_dimensions_reached(model, cube) {
            Some((cubes, dims)) => {
                cubes.iter().all(|name| untouched(name) && shaped(name)) && dims.iter().all(|d| unchanged(d))
            }
            None => model.cubes().all(|c| untouched(c.name())) && model.dimensions().all(|d| unchanged(d.name())),
        }
    }

    /// Whether the run has set the cube's rules.
    fn other_rules(&self, model: &Model, cube: &Cube) -> bool {
        let base = self.of.base.read().clone();
        let then = base.cube(cube.name()).ok().and_then(|c| base.cube_rules(c));
        match (model.cube_rules(cube), then) {
            (None, None) => false,
            (Some(now), Some(then)) => now.text != then.text,
            _ => true,
        }
    }

    /// A cell as the run sees it.
    fn cell(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> Result<CellValue> {
        let one =
            |mut read: Vec<CellValue>| read.pop().ok_or_else(|| Error::Remote("remote read returned no value".into()));
        if self.here(cube) {
            return one(model.read_many(cube, &[coords])?);
        }
        if self.as_others_see_it(model, cube) {
            return one(self.db.read_remote(cube, Places::one(coords))?);
        }
        if self.db.shards.is_local(cube.shard()) {
            self.catch_up(cube)?;
            return one(model.read_many(cube, &[coords])?);
        }
        // A stored cell: the run's, else the leader's.
        let dims = model.cube_dims(cube)?;
        let total = dims.iter().zip(coords).any(|(d, id)| {
            d.element(*id).is_none_or(|_| d.element_type(*id) == crate::dimension::ElementType::Consolidated)
        });
        if total || cube.adds() || self.other_rules(model, cube) || model.rule_applies(cube, coords)? {
            return Err(self.elsewhere(cube));
        }
        if let Some(own) = cube.written(coords) {
            return Ok(own);
        }
        let base = self.of.base.read().clone();
        let then = base.cube_dimensions(base.cube(cube.name())?)?;
        let at: Option<Vec<ElementId>> =
            then.iter().zip(dims.iter()).zip(coords).map(|((then, now), id)| then.element_as_in(now, *id)).collect();
        match at {
            Some(at) => one(self.db.read_remote(cube, Places::one(&at))?),
            // (An element the run added: nothing is stored at it yet.)
            None if matches!(Cube::classify(&dims, coords), crate::cube::CellKind::String) => {
                Ok(CellValue::String(String::new()))
            }
            None => Ok(CellValue::Number(0.0)),
        }
    }

    /// [`Self::cell`], as a run reads one after another.
    pub(super) fn of_run(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> Result<CellValue> {
        match self.here(cube) {
            true => model.read_cell(cube, coords),
            false => self.cell(model, cube, coords),
        }
    }

    fn many(&self, model: &Model, cube: &Cube, coords: &[&[ElementId]]) -> Result<Vec<CellValue>> {
        if self.here(cube) {
            return model.read_many(cube, coords);
        }
        if self.as_others_see_it(model, cube) {
            return self.db.read_remote(cube, Places::of(coords)?);
        }
        if self.db.shards.is_local(cube.shard()) {
            self.catch_up(cube)?;
            return model.read_many(cube, coords);
        }
        coords.iter().map(|c| self.cell(model, cube, c)).collect()
    }

    /// As [`Self::many`], for a right: with each cell, whether it rests on
    /// one that has no value (see `rules::read_telling`).
    fn telling(&self, model: &Model, cube: &Cube, coords: Places) -> Result<Vec<(CellValue, bool)>> {
        if !self.here(cube) {
            if self.as_others_see_it(model, cube) {
                return crate::rules::CellRouter::read_telling(&*self.db, model, cube, coords);
            }
            if !self.db.shards.is_local(cube.shard()) {
                // (Stored cells: they rest on nothing.)
                return coords.rows().map(|c| Ok((self.cell(model, cube, c)?, false))).collect();
            }
            self.catch_up(cube)?;
        }
        crate::rules::read_telling(model, cube, &coords.refs())
    }

    /// A cell at totals made for a query (see `rules::read_total`), as the
    /// run sees it.
    fn total(
        &self,
        model: &Model,
        cube: &Cube,
        coords: &[ElementId],
        totals: &crate::rules::Totals,
    ) -> Result<CellValue> {
        if !self.here(cube) {
            if self.as_others_see_it(model, cube) {
                return self.db.total_at(model, cube, coords, totals);
            }
            if !self.db.shards.is_local(cube.shard()) {
                // (The members' cells put together, each as `cell` does.)
                return match model.cube_rules(cube) {
                    None => {
                        let dims = model.cube_dims(cube)?;
                        crate::rules::total_without_rules(&dims, coords, totals, |k| self.cell(model, cube, k))
                    }
                    Some(_) => Err(self.elsewhere(cube)),
                };
            }
            self.catch_up(cube)?;
        }
        crate::rules::read_total(model, cube, coords, totals)
    }

    /// [`Self::total`], for a right.
    fn total_telling(
        &self,
        model: &Model,
        cube: &Cube,
        coords: &[ElementId],
        totals: &crate::rules::Totals,
    ) -> Result<(CellValue, bool)> {
        if !self.here(cube) {
            if self.as_others_see_it(model, cube) {
                return crate::rules::CellRouter::read_total_telling(&*self.db, model, cube, coords, totals);
            }
            if !self.db.shards.is_local(cube.shard()) {
                // (The sum of stored cells: it rests on nothing.)
                return Ok((self.total(model, cube, coords, totals)?, false));
            }
            self.catch_up(cube)?;
        }
        crate::rules::read_total_telling(model, cube, coords, totals)
    }

    /// Makes sure that every cell of `cube` can be read here: this node
    /// leads its shard, or its copy has all that the leader had when it was
    /// asked. An error where it has none, or does not come that far in time.
    fn whole(&self, cube: &Cube) -> Result<()> {
        if self.here(cube) {
            return Ok(());
        }
        match self.db.shards.is_local(cube.shard()) {
            true => self.catch_up(cube),
            false => Err(self.elsewhere(cube)),
        }
    }

    fn elsewhere(&self, cube: &Cube) -> Error {
        let e = noted::<()>(Err(Error::Cluster {
            sent: false,
            message: format!(
                "the cells of cube '{}' are kept on other nodes, and are not read there as the process has them \
                 here (with its own changes, in a sandbox, or all of them as a data source or for ViewZeroOut): run it through a \
                 node that holds shard {} (saltydb.ClusterStatus says which)",
                cube.name(),
                cube.shard()
            ),
        }));
        e.expect_err("an error")
    }

    /// Waits until this node's copy of the cube's shard has all that the
    /// shard's leader has now.
    fn catch_up(&self, cube: &Cube) -> Result<()> {
        let (db, shard) = (&*self.db, cube.shard());
        // (No cell is asked for, but how far the leader is.)
        db.read_remote(cube, Places::with_capacity(cube.dimensions().len(), 0))?;
        let _waiting = crate::cancel::waiting_for(|| format!("this node's copy of shard {shard} to catch up"));
        let deadline = std::time::Instant::now() + CATCH_UP_FOR;
        while db.visible_lsn(shard) < db.seen_lsn(shard) {
            crate::cancel::check()?;
            if std::time::Instant::now() >= deadline {
                return noted(Err(Error::Cluster {
                    sent: false,
                    message: format!(
                        "this node's copy of shard {shard} (cube '{}') does not catch up with its leader",
                        cube.name()
                    ),
                }));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if cube.is_private() {
            self.of.caught_up.lock().insert(cube.instance());
        }
        Ok(())
    }
}

impl<D: std::ops::Deref<Target = Database> + Sync> crate::rules::CellRouter for RunReads<D> {
    fn read(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> Result<CellValue> {
        self.cell(model, cube, coords)
    }

    fn read_many(&self, model: &Model, cube: &Cube, coords: Places) -> Result<Vec<CellValue>> {
        self.many(model, cube, &coords.refs())
    }

    fn read_telling(&self, model: &Model, cube: &Cube, coords: Places) -> Result<Vec<(CellValue, bool)>> {
        self.telling(model, cube, coords)
    }

    fn read_total(
        &self,
        model: &Model,
        cube: &Cube,
        coords: &[ElementId],
        totals: &crate::rules::Totals,
    ) -> Result<CellValue> {
        self.total(model, cube, coords, totals)
    }

    fn read_total_telling(
        &self,
        model: &Model,
        cube: &Cube,
        coords: &[ElementId],
        totals: &crate::rules::Totals,
    ) -> Result<(CellValue, bool)> {
        self.total_telling(model, cube, coords, totals)
    }

    fn local(&self, cube: &Cube) -> bool {
        self.here(cube)
    }

    fn shared(&self) -> Option<Arc<dyn crate::rules::CellRouter + Send + Sync>> {
        let db = Database::shared(&self.db)?;
        Some(Arc::new(RunReads { db, of: self.of.clone() }))
    }
}

impl<D: std::ops::Deref<Target = Database> + Sync> crate::mdx::CellSource for RunReads<D> {
    fn read_cell(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> Result<CellValue> {
        self.cell(model, cube, coords)
    }

    fn read_cells(&self, model: &Model, cube: &Cube, coords: Places) -> Result<Vec<CellValue>> {
        self.many(model, cube, &coords.refs())
    }

    fn read_total(
        &self,
        model: &Model,
        cube: &Cube,
        coords: &[ElementId],
        totals: &crate::rules::Totals,
    ) -> Result<CellValue> {
        self.total(model, cube, coords, totals)
    }

    fn read_cells_ref(&self, model: &Model, cube: &Cube, coords: &[&[ElementId]]) -> Result<Vec<CellValue>> {
        self.many(model, cube, coords)
    }

    fn is_remote(&self, _model: &Model, cube: &Cube) -> bool {
        !self.here(cube)
    }
}

impl<'a> Transaction<'a> {
    /// How the run of this transaction reads cells, for as long as it runs
    /// (also past its commits: see [`Transaction::commit_and_continue`]).
    /// `None` on a database of its own, where every cell is here.
    pub fn run_reads(&self) -> Option<RunReads<&'a Database>> {
        let db: &'a Database = self.db;
        db.config.sharding.role.is_some().then(|| RunReads { db, of: self.reads_of.clone() })
    }

    /// Makes sure that every cell of a cube can be read from this
    /// transaction's model: see [`RunReads`]. Nothing to do on a database of
    /// its own.
    pub fn cells_here(&self, cube: &Cube) -> Result<()> {
        self.run_reads().map_or(Ok(()), |r| r.whole(cube))
    }
}
