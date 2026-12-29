//! Functions the process language has here only: arrays, processes started
//! beside the run and waited for, a commit in the middle of a run, and the
//! copy of a slice of a cube.

use super::*;
use saltydb_core::name::names_equal;

/// An array of a run: numbers or texts, by a handle (its place among the
/// run's arrays, from 1). It lives as long as the run and is the same in
/// the processes the run calls, so a handle can be passed as a parameter.
pub(super) enum Array {
    Numbers(Vec<f64>),
    Text(Vec<String>),
}

impl Array {
    fn len(&self) -> usize {
        match self {
            Array::Numbers(v) => v.len(),
            Array::Text(v) => v.len(),
        }
    }
}

/// An array holds at most this many values.
const ARRAY_MOST: usize = 50_000_000;

/// A process started beside the run (`AsyncExecuteProcess`): what it ended
/// with, once it has.
pub(super) struct Task {
    code: parking_lot::Mutex<Option<i32>>,
    finished: parking_lot::Condvar,
    /// The transaction its run is in (0 before it has one): whoever waits
    /// for the process waits for that transaction, as far as deadlocks go.
    transaction: std::sync::atomic::AtomicU64,
    process: String,
}

thread_local! {
    /// The task of the run on this thread, for a run started beside another.
    static OWN_TASK: std::cell::RefCell<Option<Arc<Task>>> = const { std::cell::RefCell::new(None) };
}

/// What a run has on its thread (see `saltydb_core::kept_threads`).
pub static LOCALS: &[saltydb_core::kept_threads::Local] = &[saltydb_core::kept_threads::Local {
    name: "saltydb-ti/src/run/extensions.rs OWN_TASK",
    empty: || OWN_TASK.with_borrow(Option::is_none),
}];

/// Makes `task` the one the run on this thread answers to until the guard is
/// dropped.
pub(super) fn own_task(task: Option<Arc<Task>>) -> saltydb_core::ScopedRef<Option<Arc<Task>>> {
    saltydb_core::ScopedRef::set(&OWN_TASK, task)
}

/// Says which transaction the run on this thread is in now.
pub(super) fn in_transaction(id: u64) {
    OWN_TASK.with(|own| {
        if let Some(task) = own.borrow().as_ref() {
            task.transaction.store(id, std::sync::atomic::Ordering::Release);
        }
    })
}

impl Task {
    pub(super) fn new(process: &str) -> Arc<Task> {
        Arc::new(Task {
            code: parking_lot::Mutex::new(None),
            finished: parking_lot::Condvar::new(),
            transaction: std::sync::atomic::AtomicU64::new(0),
            process: process.to_string(),
        })
    }

    /// (The first end counts: a run that panicked is ended by its guard.)
    pub(super) fn finish(&self, code: i32) {
        let mut held = self.code.lock();
        if held.is_none() {
            *held = Some(code);
        }
        self.finished.notify_all();
    }
}

/// Cells of a slice copy go to the database this many at a time, each lot
/// committed by itself.
const COPY_BATCH: usize = 100_000;

#[cfg(test)]
type InALot = Box<dyn FnMut(u64)>;
#[cfg(test)]
thread_local! {
    /// Run by a slice copy of this thread as a lot is written and not yet
    /// committed, with the cells copied before (tests: what others do in that
    /// moment).
    static IN_A_LOT: std::cell::RefCell<Option<InALot>> = const { std::cell::RefCell::new(None) };
}

/// A pass of a slice copy: the cells on their way to the target cube.
struct CopyJob {
    target: Arc<Cube>,
    model: Arc<Model>,
    add: bool,
    batch: Vec<CellWrite>,
    written: u64,
    failed: Option<Error>,
}

/// The place of a handle (an array's or a started process's, from 1)
/// among the run's (none: past them all).
fn handle_index(handle: f64) -> usize {
    if handle >= 1.0 && handle.fract() == 0.0 {
        handle as usize - 1
    } else {
        usize::MAX
    }
}

fn no_array(handle: f64) -> Signal {
    Signal::Minor(format!("Array {} does not exist", format_number(handle)))
}

/// The place `index` (from 1) among `len` values.
fn place_in(index: f64, len: usize) -> Flow<usize> {
    if index >= 1.0 && index.fract() == 0.0 && index <= len as f64 {
        return Ok(index as usize - 1);
    }
    minor(format!("Array index {} is outside 1 to {len}", format_number(index)))
}

impl<'db> Run<'db, '_> {
    fn array(&mut self, handle: f64) -> Flow<&mut Array> {
        self.arrays.get_mut(handle_index(handle)).and_then(Option::as_mut).ok_or_else(|| no_array(handle))
    }

    fn new_array(&mut self, array: Array) -> Val {
        self.arrays.push(Some(array));
        Val::Num(self.arrays.len() as f64)
    }

    fn task(&self, token: f64) -> Flow<Arc<Task>> {
        self.tasks
            .get(handle_index(token))
            .cloned()
            .ok_or_else(|| Signal::Minor(format!("No process was started as {}", format_number(token))))
    }

    /// Commits what the run has changed so far; it goes on in a new
    /// transaction.
    ///
    /// Not where the run is to end: that is asked after each statement, and
    /// one can call a process that ends the run and then another that commits.
    /// (It committed what the first had left, without what that one had not
    /// got or had lost.)
    fn commit_now(&mut self) -> Result<()> {
        if let Some(why) = self.cut_off() {
            return Err(Error::invalid(why));
        }
        // (What it could not reach says what it answers, no more: a shard
        // that has yet to hear of a commit that was made gets it later.)
        let done = unreached::apart(|| self.tx.commit_and_continue().map(|_| ()));
        in_transaction(self.tx.id());
        match &done {
            Err(e) => {
                self.lost.get_or_insert_with(|| Lost::of(e));
            }
            Ok(()) => self.commits += 1,
        }
        done
    }

    fn commit_or_end(&mut self) -> Flow<()> {
        self.commit_now().map_err(|e| Signal::Fatal(self.cut_off().unwrap_or_else(|| e.to_string())))
    }

    pub(super) fn extension(&mut self, f: &mut Frame<'_>, op: Builtin, a: &Args) -> Flow<Val> {
        let s = |i: usize| a.get(i).map(Val::text).unwrap_or_default();
        let n = |i: usize| a.get(i).map_or(0.0, Val::num);
        let void = Ok(Val::Num(0.0));
        let holds_text = || minor("The array holds text");
        let holds_numbers = || minor("The array holds numbers");
        match op {
            Builtin::ArrayCreateN | Builtin::ArrayCreateS => {
                let size = n(0);
                if !(0.0..=ARRAY_MOST as f64).contains(&size) || size.fract() != 0.0 {
                    return minor(format!("An array has 0 to {ARRAY_MOST} values"));
                }
                let size = size as usize;
                Ok(self.new_array(match op {
                    Builtin::ArrayCreateN => Array::Numbers(vec![0.0; size]),
                    _ => Array::Text(vec![String::new(); size]),
                }))
            }
            Builtin::ArrayPushN | Builtin::ArrayPushS => {
                let array = self.array(n(0))?;
                if array.len() >= ARRAY_MOST {
                    return minor(format!("An array has 0 to {ARRAY_MOST} values"));
                }
                match (array, op) {
                    (Array::Numbers(v), Builtin::ArrayPushN) => v.push(n(1)),
                    (Array::Text(v), Builtin::ArrayPushS) => v.push(s(1)),
                    (Array::Numbers(_), _) => return holds_numbers(),
                    (Array::Text(_), _) => return holds_text(),
                }
                void
            }
            Builtin::ArrayGetN => match self.array(n(0))? {
                Array::Numbers(v) => Ok(Val::Num(v[place_in(n(1), v.len())?])),
                Array::Text(_) => holds_text(),
            },
            Builtin::ArrayGetS => match self.array(n(0))? {
                Array::Text(v) => Ok(Val::Str(v[place_in(n(1), v.len())?].clone())),
                Array::Numbers(_) => holds_numbers(),
            },
            Builtin::ArraySetN => match self.array(n(0))? {
                Array::Numbers(v) => {
                    let at = place_in(n(1), v.len())?;
                    v[at] = n(2);
                    void
                }
                Array::Text(_) => holds_text(),
            },
            Builtin::ArraySetS => match self.array(n(0))? {
                Array::Text(v) => {
                    let at = place_in(n(1), v.len())?;
                    v[at] = s(2);
                    void
                }
                Array::Numbers(_) => holds_numbers(),
            },
            Builtin::ArraySize => Ok(Val::Num(self.array(n(0))?.len() as f64)),
            Builtin::ArrayClear => {
                match self.array(n(0))? {
                    Array::Numbers(v) => v.clear(),
                    Array::Text(v) => v.clear(),
                }
                void
            }
            Builtin::ArrayDestroy => {
                self.array(n(0))?;
                self.arrays[handle_index(n(0))] = None;
                void
            }
            Builtin::ArraySort => {
                let array = self.array(n(0))?;
                match array {
                    Array::Numbers(v) => v.sort_by(f64::total_cmp),
                    // (As the text comparisons of the language: whatever the case.)
                    Array::Text(v) => v.sort_by_cached_key(|t| t.to_lowercase()),
                }
                // (Descending: the ascending order backwards, ties too.)
                if n(1) != 0.0 {
                    match array {
                        Array::Numbers(v) => v.reverse(),
                        Array::Text(v) => v.reverse(),
                    }
                }
                void
            }
            Builtin::ArrayFindN => match self.array(n(0))? {
                Array::Numbers(v) => Ok(Val::Num(v.iter().position(|x| *x == n(1)).map_or(0.0, |i| i as f64 + 1.0))),
                Array::Text(_) => holds_text(),
            },
            Builtin::ArrayFindS => match self.array(n(0))? {
                Array::Text(v) => {
                    let wanted = s(1).to_lowercase();
                    Ok(Val::Num(v.iter().position(|x| x.to_lowercase() == wanted).map_or(0.0, |i| i as f64 + 1.0)))
                }
                Array::Numbers(_) => holds_numbers(),
            },
            Builtin::ArraySum => match self.array(n(0))? {
                Array::Numbers(v) => {
                    let mut sum = saltydb_core::value::Sum::default();
                    for x in v.iter() {
                        sum.add(*x);
                    }
                    Ok(Val::Num(sum.value()))
                }
                Array::Text(_) => holds_text(),
            },
            Builtin::ArraySplit => {
                let (text, delimiter) = (s(0), s(1));
                if delimiter.is_empty() {
                    return minor("ArraySplit: the delimiter is empty");
                }
                let parts: Vec<String> = match text.is_empty() {
                    true => Vec::new(),
                    false => text.split(delimiter.as_str()).map(str::to_string).collect(),
                };
                Ok(self.new_array(Array::Text(parts)))
            }
            Builtin::ArrayJoin => {
                let delimiter = s(1);
                let joined = match self.array(n(0))? {
                    Array::Text(v) => v.join(&delimiter),
                    Array::Numbers(v) => v.iter().map(|x| format_number(*x)).collect::<Vec<_>>().join(&delimiter),
                };
                super::text_within_limit(joined)
            }
            Builtin::AsyncExecuteProcess => self.async_execute(a),
            Builtin::JoinAsyncExecuteProcess => {
                let tokens: Vec<f64> = match self.array(n(0))? {
                    Array::Numbers(v) => v.clone(),
                    Array::Text(_) => return holds_text(),
                };
                let tasks = tokens.iter().map(|t| self.task(*t)).collect::<Flow<Vec<_>>>()?;
                let deadline = (a.len() > 1)
                    .then(|| std::time::Instant::now() + std::time::Duration::from_secs_f64(n(1).clamp(0.0, 1e9)));
                // The wait is written down with the transactions' waits for
                // locks: a process that waits for a cube or a name this run
                // holds, while this run waits for it, would never end. The
                // one whose wait closes the circle gives up at once.
                let (waits, me) = (self.tx.waits(), self.tx.id());
                for task in tasks {
                    let mut waiting = None;
                    let mut code = task.code.lock();
                    while code.is_none() {
                        saltydb_core::cancel::check().map_err(|e| Signal::Fatal(e.to_string()))?;
                        let its = task.transaction.load(std::sync::atomic::Ordering::Acquire);
                        if its != 0 {
                            let what = || format!("process \"{}\" started with AsyncExecuteProcess", task.process);
                            if let Err(e) = waits.wait(me, what, its, &mut waiting) {
                                return Err(Signal::Fatal(format!(
                                    "JoinAsyncExecuteProcess: process \"{}\" waits for a cube or a lock this process holds, so waiting for it would never end ({e}). ProcessCommit lets go of the cubes written; a lock taken with Synchronized is held until the run ends",
                                    task.process
                                )));
                            }
                        }
                        let mut wait = std::time::Duration::from_millis(100);
                        if let Some(deadline) = deadline {
                            let now = std::time::Instant::now();
                            if now >= deadline {
                                return Ok(Val::Num(0.0));
                            }
                            wait = wait.min(deadline - now);
                        }
                        task.finished.wait_for(&mut code, wait);
                    }
                }
                Ok(Val::Num(1.0))
            }
            Builtin::AsyncExecuteProcessResult => {
                let code = *self.task(n(0))?.code.lock();
                Ok(Val::Num(code.map_or(-1.0, f64::from)))
            }
            Builtin::ProcessCommit => {
                self.commit_or_end()?;
                void
            }
            Builtin::CubeSliceCopy => self.slice_copy(f, a),
            _ => unreachable!("not an extension"),
        }
    }

    /// `AsyncExecuteProcess`: the process is started beside the run, on a
    /// thread and in a transaction of its own, and the run goes on with a
    /// token for it. A database not opened as shared has nothing to hand it
    /// to: it runs here, as `ExecuteProcess` would, and its token is of a
    /// process that has ended.
    fn async_execute(&mut self, a: &Args) -> Flow<Val> {
        let name = a.first().map(Val::text).unwrap_or_default();
        let model = self.model();
        // (As `ExecuteProcess`: a process or parameter that is not there,
        // or a value of the other type, aborts.)
        let Ok(child) = model.process(&name).cloned() else {
            return Err(Signal::Abort);
        };
        let passed = passed_args(&child, &a[1..], |_| Signal::Abort, true)?;
        let task = Task::new(&child.name);
        match self.tx.database().shared() {
            Some(db) => self.start_apart(db, "AsyncExecuteProcess", child.name.clone(), passed, Some(task.clone()))?,
            None => task.finish(self.run_inline(&child, &passed)?),
        }
        self.tasks.push(task);
        Ok(Val::Num(self.tasks.len() as f64))
    }

    /// `CubeSliceCopy(source, target, options, dimension, from, to, ...)`:
    /// the stored cells of the source cube at the `from` elements go to the
    /// same cells of the target cube at the `to` elements, read from the
    /// cube as it stands when the copy starts and written a lot at a time,
    /// each lot committed by itself (no cube is held for the whole of it,
    /// and none of it is held in memory but the lot on its way).
    fn slice_copy(&mut self, f: &mut Frame<'_>, a: &Args) -> Flow<Val> {
        let s = |i: usize| a.get(i).map(Val::text).unwrap_or_default();
        if self.working().is_some() {
            return minor("CubeSliceCopy copies the base data: not while the run works in a sandbox");
        }
        if f.procedure == Procedure::Metadata {
            return minor("Cell changes are not allowed in Metadata; write cells in Prolog, Data or Epilog");
        }
        let triples = &a[3.min(a.len())..];
        if triples.is_empty() || !triples.len().is_multiple_of(3) {
            return Err(Signal::Fatal("CubeSliceCopy: a dimension, the element copied and the element copied to are given for each dimension changed".into()));
        }
        let (mut clear, mut add, mut factor) = (false, false, 1.0f64);
        for word in s(2).split([',', ' ', ';']).filter(|w| !w.is_empty()) {
            let word = word.to_ascii_lowercase();
            match word.as_str() {
                "clear" => clear = true,
                "add" => add = true,
                w if w.starts_with("factor=") => match w[7..].parse::<f64>() {
                    Ok(x) if x.is_finite() => factor = x,
                    _ => return minor(format!("CubeSliceCopy: \"{word}\" is no factor")),
                },
                _ => return minor(format!("CubeSliceCopy: unknown option \"{word}\" (Clear, Add, Factor=n)")),
            }
        }
        // What the run has written goes first: the copy reads the cubes as
        // they are committed, and its own lots are committed as they go.
        self.commit_or_end()?;
        let model = self.model();
        let cube =
            |name: String| model.cube(&name).cloned().map_err(|_| Signal::Fatal(format!("Cube \"{name}\" Not Found")));
        let (source, target) = (cube(s(0))?, cube(s(1))?);
        if source.dimensions().len() != target.dimensions().len()
            || source.dimensions().iter().zip(target.dimensions()).any(|(x, y)| !names_equal(x, y))
        {
            return Err(Signal::Fatal(format!(
                "CubeSliceCopy: cubes \"{}\" and \"{}\" do not have the same dimensions",
                source.name(),
                target.name()
            )));
        }
        if source.attribute_dimension().is_some() || target.attribute_dimension().is_some() {
            return minor("CubeSliceCopy: attribute cubes are not copied this way");
        }
        // (The cells are taken from the cubes' own stores.)
        for cube in [&source, &target] {
            self.tx.cells_here(cube).map_err(|e| Signal::Minor(e.to_string()))?;
        }
        let dims: Vec<Arc<Dimension>> = model.cube_dims(&source).map_err(|e| Signal::Minor(e.to_string()))?.to_vec();
        let mut maps: Vec<rustc_hash::FxHashMap<ElementId, ElementId>> = vec![Default::default(); dims.len()];
        for triple in triples.chunks(3) {
            let (dim, from, to) = (triple[0].text(), triple[1].text(), triple[2].text());
            let key = NameKey::new(&dim);
            let Some(p) = dims.iter().position(|d| NameKey::new(d.name()) == key) else {
                return minor(format!("CubeSliceCopy: \"{dim}\" is no dimension of cube \"{}\"", source.name()));
            };
            let d = &dims[p];
            let find = |name: &str| {
                d.default_hierarchy()
                    .and_then(|h| element_named(d, h, name))
                    .or_else(|| d.other_leaf(name))
                    .ok_or_else(|| self.bad_key(d, name))
            };
            let (from_id, to_id) = (find(&from)?, find(&to)?);
            if !d.element_type(from_id).is_leaf() || d.element_type(from_id) != d.element_type(to_id) {
                return minor(format!(
                    "CubeSliceCopy: \"{from}\" and \"{to}\" of \"{}\" are not leaves of one type",
                    d.name()
                ));
            }
            if !add && maps[p].values().any(|t| *t == to_id) {
                return minor(format!("CubeSliceCopy: two elements are copied to \"{to}\" (allowed with Add)"));
            }
            if maps[p].insert(from_id, to_id).is_some() {
                return minor(format!("CubeSliceCopy: \"{from}\" is copied twice"));
            }
        }
        let region = |targets: bool| -> Vec<Option<Vec<ElementId>>> {
            maps.iter()
                .map(|m| {
                    (!m.is_empty()).then(|| {
                        let mut ids: Vec<ElementId> =
                            if targets { m.values().copied().collect() } else { m.keys().copied().collect() };
                        ids.sort_unstable();
                        ids.dedup();
                        ids
                    })
                })
                .collect()
        };
        // The source as it stands now (its runs are shared, not copied): a
        // slice copied onto elements it is itself copied from is read as it
        // was before.
        let cells = source.clone_store();
        let mut job = CopyJob {
            target: target.clone(),
            model: model.clone(),
            add: false,
            batch: Vec::new(),
            written: 0,
            failed: None,
        };
        if clear {
            let (there, at) = (target.clone_store(), region(true));
            // (See `zero_out`.)
            let kept = saltydb_core::security::kept_when_cleared(&model, target.name());
            let cleared = |k: &[ElementId]| kept.as_ref().is_none_or(|kept| !kept(k));
            there.for_each_number_in(&at, |k, _| {
                if cleared(k) {
                    self.copy_put(&mut job, k.to_vec(), CellValue::Number(0.0));
                }
            });
            there.for_each_text(|k, _| {
                if cleared(k)
                    && k.iter().zip(&at).all(|(e, ids)| ids.as_ref().is_none_or(|ids| ids.binary_search(e).is_ok()))
                {
                    self.copy_put(&mut job, k.to_vec(), CellValue::String(String::new()));
                }
            });
            self.copy_flush(&mut job);
            job.written = 0;
        }
        let moved = |k: &[ElementId]| -> Option<Vec<ElementId>> {
            let mut coords = k.to_vec();
            for (c, m) in coords.iter_mut().zip(&maps) {
                if !m.is_empty() {
                    *c = *m.get(c)?;
                }
            }
            Some(coords)
        };
        job.add = add;
        cells.for_each_number_in(&region(false), |k, v| {
            if let Some(coords) = moved(k) {
                self.copy_put(&mut job, coords, CellValue::Number(v * factor));
            }
        });
        self.copy_flush(&mut job);
        // (Text is put, never added to.)
        job.add = false;
        cells.for_each_text(|k, text| {
            if let Some(coords) = moved(k) {
                self.copy_put(&mut job, coords, CellValue::String(text.to_string()));
            }
        });
        self.copy_flush(&mut job);
        match job.failed {
            // (A lot whose commit failed is gone, and the run ends; so it does
            // on any error of the cluster.)
            Some(e) if e.of_the_cluster() || self.ended().is_some() => {
                let (why, what) =
                    self.ended().unwrap_or_else(|| (sentence(&e.to_string()), "The run ends here".into()));
                Err(Signal::Fatal(format!(
                    "CubeSliceCopy: {why} {} cells were copied before, and stay. {what}",
                    job.written
                )))
            }
            Some(e) => minor(format!("CubeSliceCopy: {e} ({} cells were copied before, and stay)", job.written)),
            None => Ok(Val::Num(job.written as f64)),
        }
    }

    fn copy_put(&mut self, job: &mut CopyJob, coords: Vec<ElementId>, value: CellValue) {
        if job.failed.is_some() {
            return;
        }
        // (A cell a rule gives takes no value, as with `CellPutN`.)
        if job.model.rule_applies(&job.target, &coords).unwrap_or(false) {
            return;
        }
        job.batch.push(CellWrite { coords, value });
        if job.batch.len() >= COPY_BATCH {
            self.copy_flush(job);
        }
    }

    fn copy_flush(&mut self, job: &mut CopyJob) {
        if job.batch.is_empty() || job.failed.is_some() {
            job.batch.clear();
            return;
        }
        let cells = std::mem::take(&mut job.batch);
        let (count, cube) = (cells.len() as u64, job.target.name().to_string());
        let op = if job.add { Op::IncrementCells { cube, cells } } else { Op::WriteCells { cube, cells } };
        let done = self.tx.execute(vec![op]).and_then(|_| {
            #[cfg(test)]
            IN_A_LOT.with(|h| h.borrow_mut().iter_mut().for_each(|h| h(job.written)));
            self.commit_now()?;
            saltydb_core::cancel::check()
        });
        match done {
            Ok(()) => job.written += count,
            Err(e) => job.failed = Some(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is said of a commit that failed: also where the cells of some of
    /// its cubes were written all the same (on a cluster, as another cube of it
    /// was moved): "nothing of the run is committed" was said there, and run
    /// again it added them twice.
    #[test]
    fn a_failed_commit_says_what_of_the_run_is_there() {
        let told = |e: &Error, commits| Lost::of(e).told(commits);
        let partly = Error::partly("Costs");
        assert!(told(&partly, 0).ends_with("what was written of it stays"), "{}", told(&partly, 0));
        assert!(told(&partly, 2).ends_with("what the run had committed before stays"), "{}", told(&partly, 2));
        let locked = || Error::denied(saltydb_core::Denial::CubeLocked);
        assert!(told(&locked(), 0).ends_with("nothing of the run is committed"));
        assert!(told(&locked(), 1).ends_with("what it had committed before stays"));
        assert!(told(&Error::Log("disk full".into()), 0).ends_with("in its middle"));
        // The last commit of a run, whatever it is refused for.
        for e in [partly, locked(), Error::LeafTypeConflict("x".into()), Error::InUse("d".into()), Error::RuleApplies] {
            let (why, kind) = (e.to_string(), std::mem::discriminant(&e));
            let e = last_commit_failed(e, 1);
            let text = e.to_string();
            assert!(text.contains(why.trim_end_matches('.')) && text.contains("committed before it"), "{text}");
            let denied = matches!(e, Error::AccessDenied { denial: saltydb_core::Denial::CubeLocked, .. });
            assert_eq!(denied, kind == std::mem::discriminant(&locked()), "{text}");
            assert_eq!(text.contains("made in part"), why.contains("Costs"), "{text}");
        }
        let text = last_commit_failed(Error::Log("disk full".into()), 1);
        assert!(matches!(&text, Error::Log(t) if t.contains("not known") && t.contains("disk full")), "{text}");
        assert_eq!(last_commit_failed(locked(), 0).to_string(), locked().to_string());
    }
    use saltydb_core::config::{DatabaseConfig, SyncMode};
    use saltydb_core::{ElementType, Op};

    /// A lot of a slice copy whose commit fails for an ordinary reason (another
    /// user locked its cube meanwhile) is gone, and the
    /// whole run ends, also where a process it called made the copy; the lots
    /// before stay, and the log says how many cells. (It was a minor error: the
    /// caller went on and committed the rest.)
    #[test]
    fn a_lot_that_is_not_committed_ends_the_run() {
        const CELLS: u32 = COPY_BATCH as u32 + 10;
        let dir = tempfile::tempdir().unwrap();
        let mut config = DatabaseConfig::in_dir("Lots", dir.path());
        config.storage.sync_mode = SyncMode::Never;
        let db = Database::open(config).unwrap();
        let mut ops = Vec::new();
        for (d, names) in [
            ("Item", (0..CELLS).map(|i| format!("i{i}")).collect::<Vec<_>>()),
            ("Year", vec!["Y1".into(), "Y2".into()]),
            ("Other", vec!["o".into()]),
        ] {
            ops.push(Op::CreateDimension { name: d.into() });
            ops.extend(names.into_iter().map(|name| Op::AddElement {
                dimension: d.into(),
                hierarchy: String::new(),
                name,
                element_type: ElementType::Numeric,
            }));
        }
        let cube = |name: &str, dims: [&str; 2]| Op::CreateCube {
            name: name.into(),
            dimensions: dims.map(String::from).to_vec(),
        };
        ops.extend([cube("From", ["Item", "Year"]), cube("To", ["Item", "Year"]), cube("Log", ["Year", "Other"])]);
        let copies = "nCells = CubeSliceCopy('From', 'To', '', 'Year', 'Y1', 'Y2');";
        ops.push(Op::SetProcess { process: Process { prolog: copies.into(), ..Process::new("Copies") } });
        db.execute(ops).unwrap();
        let cells = (0..CELLS).map(|i| CellWrite { coords: vec![i, 0], value: CellValue::Number(1.0) }).collect();
        db.execute(vec![Op::WriteCells { cube: "From".into(), cells }]).unwrap();
        let other = db.clone();
        let taken_away: InALot = Box::new(move |written| {
            if written > 0 {
                let target = saltydb_core::ops::LockTarget::Cube("To".into());
                other.execute(vec![Op::SetLock { target, owner: Some("bob".into()) }]).expect("the cube locked");
            }
        });
        IN_A_LOT.with(|h| *h.borrow_mut() = Some(taken_away));
        let code = "nCode = ExecuteProcess('Copies'); CellPutN(5, 'Log', 'Y1', 'o');";
        let p = Process { prolog: code.into(), ..Process::new("Caller") };
        let out = execute_definition(&db, &p, &[], &Env::new(dir.path().to_path_buf(), "ann"));
        IN_A_LOT.with(|h| *h.borrow_mut() = None);
        let out = out.unwrap();
        let log = |l: Option<&ErrorLog>| l.map(|l| l.lines.join("\n")).unwrap_or_default();
        let (own, called) = (log(out.log.as_ref()), log(out.child_logs.first()));
        assert_eq!(out.status, Status::Aborted, "{own} / {called}");
        // (Also where nobody called the process that made the copy: its log is
        // the only one.)
        assert!(
            called.contains(&format!("{COPY_BATCH} cells were copied before, and stay. The run ends here")),
            "{called}"
        );
        assert!(called.ends_with("committed before stays") && called.matches("is locked").count() == 1, "{called}");
        assert!(own.contains("The run ends here") && own.contains("committed before stays"), "{own}");
        assert_eq!(db.read_cell("Log", &["Y1".into(), "o".into()]).unwrap(), CellValue::Number(0.0));
    }
}

#[cfg(test)]
mod own_task_tests {
    use super::*;

    /// A run started beside another answers to its own task, and the next run
    /// on the thread to none, also where the run panics.
    #[test]
    fn a_task_does_not_stay_on_the_thread_of_its_run() {
        saltydb_core::kept_threads::register(LOCALS);
        let left = || saltydb_core::kept_threads::left_here();
        for panics in [false, true] {
            let task = Task::new("Beside");
            let run = std::panic::AssertUnwindSafe(|| {
                let _own = own_task(Some(task.clone()));
                in_transaction(7);
                assert_eq!(left(), [LOCALS[0].name]);
                assert!(!panics, "on purpose");
            });
            assert_eq!(std::panic::catch_unwind(run).is_err(), panics);
            assert_eq!(left(), Vec::<&str>::new());
            in_transaction(8);
            assert_eq!(task.transaction.load(std::sync::atomic::Ordering::Acquire), 7);
        }
    }
}
