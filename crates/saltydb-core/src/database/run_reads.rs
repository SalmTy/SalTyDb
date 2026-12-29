//! The cells a process run, or a change set of a batch, reads on a cluster.
//!
//! A run reads cells by many roads: cell by cell, as a view of a cube or its
//! stored cells, through rules that read other cubes. It sees its own changes
//! in them, which are on this node alone, while the cells may be on others.
//! Where this node leads a cube's shard, or its copy is as far as the leader's,
//! they are read here. A cube the run has changed nothing of is asked for at
//! the shard's leader. And where both are needed, the run's changes and cells
//! this node has no copy of, a stored cell is put together from the two, and
//! anything more is refused: read from the copy that is not here it was 0.
//!
//! A change set's queries and rules read by it as the thread's router (see
//! `rules::elsewhere`), and what it refuses refuses the change set.

use super::*;
use crate::places::Places;
use crate::unreached::noted;

/// How long a run waits for this node's copy of a shard to come as far as the
/// shard's leader was when it was asked.
const CATCH_UP_FOR: Duration = Duration::from_secs(10);

/// How long a query waits for it where its leader can be asked instead.
const SHORT_WAIT: Duration = Duration::from_millis(250);

/// The reads of a run: its database, and the model the run's changes are
/// changes of.
pub struct RunReads<D> {
    db: D,
    of: Arc<ReadsOf>,
    /// Whether they are those of a change set, which a user sent, not of a
    /// process's run.
    change_set: bool,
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
    ///
    /// `Some`: with the sandbox to read it through there, if any (the run may
    /// have written into it, but into none of those cubes).
    fn as_others_see_it(&self, model: &Model, cube: &Cube) -> Option<Option<SandboxAt>> {
        if self.reshaped(model, cube) || self.other_rules(model, cube) {
            return None;
        }
        let base = self.of.base.read().clone();
        // (As the sandbox was before the run; or without it: what the run has
        // discarded, or deleted with the sandbox, is the base's again.)
        let sandbox = model.seen_through().and_then(|s| base.sandbox(&s.owner, &s.name)).map(|s| s.view(&base));
        let as_was = sandbox.iter().chain([&base]).find(|then| self.same_in(then, model, cube))?;
        Some(as_was.seen_through())
    }

    /// Whether `cube` is in `base` as in the run's model, and what its rules
    /// read (see [`Self::as_others_see_it`]).
    fn same_in(&self, base: &Model, model: &Model, cube: &Cube) -> bool {
        // (One that is not private is as it was committed: not what a sandbox
        // had made of it.)
        let same = |then: &Cube| if cube.is_private() { cube.same_overlay(then) } else { !then.is_private() };
        if !base.cube(cube.name()).is_ok_and(|then| same(then)) {
            return false;
        }
        if model.cube_rules(cube).is_none() {
            return true;
        }
        let untouched = |name: &str| match (model.cube(name), base.cube(name)) {
            (Ok(now), Ok(then)) => (Arc::ptr_eq(now, then) || now.same_overlay(then)) && !self.other_rules(model, now),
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
        let read = self.many(model, cube, &[coords])?.pop();
        read.ok_or_else(|| Error::Remote("remote read returned no value".into()))
    }

    /// Cells of a cube the run has changed (or what its rules read) and this
    /// node has no copy of: stored cells, the run's, else the leader's, those
    /// asked for together.
    fn put_together(&self, model: &Model, cube: &Cube, coords: &[&[ElementId]]) -> Result<Vec<CellValue>> {
        let dims = model.cube_dims(cube)?;
        let total = |coords: &[ElementId]| {
            dims.iter().zip(coords).any(|(d, id)| {
                d.element(*id).is_none_or(|_| d.element_type(*id) == crate::dimension::ElementType::Consolidated)
            })
        };
        if coords.iter().any(|c| total(c))
            || cube.adds()
            || self.other_rules(model, cube)
            || model.rules_apply(cube, coords)?.contains(&true)
        {
            return Err(self.elsewhere(cube));
        }
        let base = self.of.base.read().clone();
        let then = base.cube_dimensions(base.cube(cube.name())?)?;
        let mut read = Vec::with_capacity(coords.len());
        let (mut asked, mut places) = (Vec::new(), Places::with_capacity(dims.len(), coords.len()));
        for coords in coords {
            if let Some(own) = cube.written(coords) {
                read.push(own);
                continue;
            }
            let at: Option<Vec<ElementId>> = then
                .iter()
                .zip(dims.iter())
                .zip(*coords)
                .map(|((then, now), id)| then.element_as_in(now, *id))
                .collect();
            if let Some(at) = at {
                asked.push(read.len());
                places.push(&at)?;
            }
            // (An element the run added: nothing is stored at it yet.)
            read.push(match Cube::classify(&dims, coords) {
                crate::cube::CellKind::String => CellValue::String(String::new()),
                _ => CellValue::Number(0.0),
            });
        }
        if !asked.is_empty() {
            for (i, v) in asked.into_iter().zip(self.db.read_remote(cube, places, None)?) {
                read[i] = v;
            }
        }
        Ok(read)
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
        if let Some(through) = self.as_others_see_it(model, cube) {
            return self.db.read_remote(cube, Places::of(coords)?, through);
        }
        if self.db.shards.is_local(cube.shard()) {
            self.catch_up(cube)?;
            return model.read_many(cube, coords);
        }
        self.put_together(model, cube, coords)
    }

    /// As [`Self::many`], for a right: with each cell, whether it rests on
    /// one that has no value (see `rules::read_telling`).
    fn telling(&self, model: &Model, cube: &Cube, coords: Places) -> Result<Vec<(CellValue, bool)>> {
        if !self.here(cube) {
            if let Some(through) = self.as_others_see_it(model, cube) {
                return self.db.cells_telling(model, cube, coords, through);
            }
            if !self.db.shards.is_local(cube.shard()) {
                // (Stored cells: they rest on nothing.)
                let read = self.put_together(model, cube, &coords.refs())?;
                return Ok(read.into_iter().map(|v| (v, false)).collect());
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
            if let Some(through) = self.as_others_see_it(model, cube) {
                return self.db.total_at(model, cube, coords, totals, through);
            }
            if !self.db.shards.is_local(cube.shard()) {
                // (The members' cells put together, each as `cell` does.)
                return match model.cube_rules(cube) {
                    None => {
                        let dims = model.cube_dims(cube)?;
                        crate::rules::total_of_blocks(&dims, coords, totals, |ks| self.many(model, cube, ks))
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
            if let Some(through) = self.as_others_see_it(model, cube) {
                return self.db.total_telling(model, cube, coords, totals, through);
            }
            if !self.db.shards.is_local(cube.shard()) {
                // (The sum of stored cells: it rests on nothing.)
                return Ok((self.total(model, cube, coords, totals)?, false));
            }
            self.catch_up(cube)?;
        }
        crate::rules::read_total_telling(model, cube, coords, totals)
    }

    /// The model as `sandbox` shows it, for the run. A sandbox's overlays
    /// read the cells beneath them as they are when they are made: this node's
    /// copies of those come up to their leaders before. (Made first, they went
    /// on showing what the copies had been, also once those had come up: a
    /// write acknowledged through this node a moment before was not there.)
    pub fn through(&self, model: &Arc<Model>, sandbox: &crate::sandbox::Sandbox) -> Arc<Model> {
        let cubes = sandbox.cubes();
        // (A copy that does not come up in time is an error of the cluster,
        // written down: it ends the run or the change set.)
        let up = |base: &Cube| {
            self.db.config.sharding.role.is_some()
                && self.db.shards.is_local(base.shard())
                && (self.here(base) || self.catch_up(base).is_ok())
        };
        let up: Vec<&String> = cubes.iter().filter(|name| model.cube(name).is_ok_and(|c| up(c))).collect();
        let seen = sandbox.view(model);
        let mut caught_up = self.of.caught_up.lock();
        // (A run that writes into its sandbox and reads it in turn has an
        // overlay a write: those of before are not kept. What is still in use
        // is asked about again.)
        if caught_up.len() > 1 << 12 {
            caught_up.clear();
        }
        caught_up.extend(up.iter().filter_map(|n| seen.cube(n).ok()).filter(|c| c.is_private()).map(|c| c.instance()));
        drop(caught_up);
        seen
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

    /// Why a cell is not read. (A change set's user is not told the cube: it
    /// may be one that a rule reads and the user may not see.)
    fn elsewhere(&self, cube: &Cube) -> Error {
        if self.change_set {
            let e = noted::<()>(Err(Error::Cluster {
                sent: true,
                message: format!(
                    "The change set reads cells that rest on what it has changed (a total, or a cell a rule gives), \
                     and this node keeps no copy of the others they rest on. Send it to a node that holds shard {} \
                     (saltydb.ClusterStatus says which), or read them once it is committed.",
                    cube.shard()
                ),
            }));
            return e.expect_err("an error");
        }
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
        self.catch_up_within(cube, CATCH_UP_FOR)
    }

    fn catch_up_within(&self, cube: &Cube, limit: Duration) -> Result<()> {
        let (db, shard) = (&*self.db, cube.shard());
        // (No cell is asked for, but how far the leader is.)
        db.read_remote(cube, Places::with_capacity(cube.dimensions().len(), 0), None)?;
        let _waiting = crate::cancel::waiting_for(|| format!("this node's copy of shard {shard} to catch up"));
        let deadline = std::time::Instant::now() + limit;
        while db.visible_lsn(shard) < db.seen_lsn(shard) {
            crate::cancel::check()?;
            if std::time::Instant::now() >= deadline {
                let of = if self.change_set { String::new() } else { format!(" (cube '{}')", cube.name()) };
                return noted(Err(Error::Cluster {
                    sent: false,
                    message: format!("this node's copy of shard {shard}{of} does not catch up with its leader"),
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
        Some(Arc::new(RunReads { db, of: self.of.clone(), change_set: self.change_set }))
    }

    fn come_up(&self, model: &Model, cubes: &[Arc<Cube>]) -> Result<()> {
        for cube in cubes {
            if self.here(cube) || !self.db.shards.is_local(cube.shard()) {
                continue;
            }
            // (One that others read as the run does is asked of its leader
            // where the copy here takes longer.)
            if self.as_others_see_it(model, cube).is_none() {
                self.catch_up(cube)?;
            } else if let Err(e) = crate::unreached::apart(|| self.catch_up_within(cube, SHORT_WAIT)) {
                if matches!(e, Error::Cancelled) {
                    return Err(e);
                }
            }
        }
        Ok(())
    }
}

/// How cells are spread by what is read in a change set: see [`RunReads`].
pub struct SpreadReads<'a, D> {
    pub reads: RunReads<D>,
    pub model: &'a Model,
}

impl<D: std::ops::Deref<Target = Database> + Sync> SpreadReads<'_, D> {
    fn numbers(read: Vec<CellValue>) -> Vec<f64> {
        read.into_iter().map(|v| v.as_number().unwrap_or(0.0)).collect()
    }
}

impl<D: std::ops::Deref<Target = Database> + Sync> crate::spread::SpreadSource for SpreadReads<'_, D> {
    fn value(&self, cube: &Cube, coords: &[ElementId]) -> Result<f64> {
        Ok(self.reads.cell(self.model, cube, coords)?.as_number().unwrap_or(0.0))
    }

    fn values(&self, cube: &Cube, cells: &[&[ElementId]]) -> Result<Vec<f64>> {
        self.reads.many(self.model, cube, cells).map(Self::numbers)
    }

    fn leaves(&self, cube: &Cube, under: &[ElementId]) -> Result<Vec<(Vec<ElementId>, f64)>> {
        Ok(self.leaves_many(cube, &[under])?.pop().expect("one list a cell"))
    }

    fn leaves_many(&self, cube: &Cube, unders: &[&[ElementId]]) -> Result<Vec<Vec<(Vec<ElementId>, f64)>>> {
        let reads = &self.reads;
        if !reads.here(cube) {
            // (The cells stored, whatever its rules are: but which of a
            // sandbox's cells show goes by the rules, too.)
            let through = match cube.is_private() {
                false => (!reads.reshaped(self.model, cube)).then_some(None),
                true => reads.as_others_see_it(self.model, cube),
            };
            if let Some(through) = through {
                return unders.iter().map(|u| reads.db.leaves_elsewhere(cube, u, through.clone())).collect();
            }
            reads.whole(cube)?;
        }
        crate::spread::stored_leaves_many(self.model, cube, unders)
    }

    fn ruled(&self, cube: &Cube, coords: &[ElementId]) -> Result<bool> {
        crate::rules::with_router(&self.reads, || self.model.rule_applies(cube, coords))
    }

    fn ruled_many(&self, cube: &Cube, cells: &[&[ElementId]]) -> Result<Vec<bool>> {
        crate::rules::with_router(&self.reads, || self.model.rules_apply(cube, cells))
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
        db.config.sharding.role.is_some().then(|| RunReads { db, of: self.reads_of.clone(), change_set: false })
    }

    /// [`Self::run_reads`], of a change set.
    pub fn change_set_reads(&self) -> Option<RunReads<&'a Database>> {
        self.run_reads().map(|r| RunReads { change_set: true, ..r })
    }

    /// Whether the transaction has changed nothing so far: what it reads is
    /// what anyone reads.
    pub fn untouched(&self) -> bool {
        self.ops.is_empty()
            && self.private.is_empty()
            && self.cleared.is_empty()
            && self.effects.is_empty()
            && !self.staged_model
    }

    /// Makes sure that every cell of a cube can be read from this
    /// transaction's model: see [`RunReads`]. Nothing to do on a database of
    /// its own.
    pub fn cells_here(&self, cube: &Cube) -> Result<()> {
        self.run_reads().map_or(Ok(()), |r| r.whole(cube))
    }
}
