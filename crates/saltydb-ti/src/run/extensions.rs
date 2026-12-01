//! Functions the process language has here only: arrays, processes started
//! beside the run and waited for, a commit in the middle of a run, and the
//! copy of a slice of a cube.

use super::*;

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

/// Makes `task` the one the run on this thread answers to; gives the one before.
pub(super) fn own_task(task: Option<Arc<Task>>) -> Option<Arc<Task>> {
    OWN_TASK.with(|own| std::mem::replace(&mut *own.borrow_mut(), task))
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

/// A pass of a slice copy: the cells on their way to the target cube.
struct CopyJob {
    target: Arc<Cube>,
    model: Arc<Model>,
    add: bool,
    batch: Vec<CellWrite>,
    written: u64,
    skipped: u64,
    failed: Option<Error>,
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
        let at = if handle >= 1.0 && handle.fract() == 0.0 { handle as usize - 1 } else { usize::MAX };
        self.arrays.get_mut(at).and_then(Option::as_mut).ok_or_else(|| no_array(handle))
    }

    fn new_array(&mut self, array: Array) -> Val {
        self.arrays.push(Some(array));
        Val::Num(self.arrays.len() as f64)
    }

    fn task(&self, token: f64) -> Flow<Arc<Task>> {
        let at = if token >= 1.0 && token.fract() == 0.0 { token as usize - 1 } else { usize::MAX };
        self.tasks
            .get(at)
            .cloned()
            .ok_or_else(|| Signal::Minor(format!("No process was started as {}", format_number(token))))
    }

    /// Commits what the run has changed so far; it goes on in a new
    /// transaction.
    fn commit_now(&mut self) -> Result<()> {
        let done = self.tx.commit_and_continue().map(|_| ());
        self.commits += 1;
        in_transaction(self.tx.id());
        done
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
                self.arrays[n(0) as usize - 1] = None;
                void
            }
            Builtin::ArraySort => {
                let descending = n(1) != 0.0;
                match self.array(n(0))? {
                    Array::Numbers(v) => {
                        v.sort_by(f64::total_cmp);
                        if descending {
                            v.reverse();
                        }
                    }
                    // (As the text comparisons of the language: whatever the case.)
                    Array::Text(v) => {
                        v.sort_by_cached_key(|t| t.to_lowercase());
                        if descending {
                            v.reverse();
                        }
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
                self.commit_now().map_err(|e| Signal::Fatal(e.to_string()))?;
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
        let mut passed = Vec::new();
        for pair in a[1..].chunks(2) {
            let pname = pair[0].text();
            let Some(prm) = child.parameters.iter().find(|p| p.name.eq_ignore_ascii_case(&pname)) else {
                return Err(Signal::Abort);
            };
            let value = match pair.get(1) {
                Some(Val::Num(x)) => ParamValue::Number(*x),
                Some(Val::Str(x)) => ParamValue::Text(x.clone()),
                None => prm.value.clone(),
            };
            if matches!(value, ParamValue::Number(_)) != matches!(prm.value, ParamValue::Number(_)) {
                return Err(Signal::Abort);
            }
            passed.push((prm.name.clone(), value));
        }
        let task = Task::new(&child.name);
        match self.tx.database().shared() {
            Some(db) => self.start_apart(db, "AsyncExecuteProcess", child.name.clone(), passed, Some(task.clone()))?,
            None => {
                let outcome = self.process_compiled(&child, None, &passed).map_err(|e| Signal::Fatal(e.to_string()))?;
                task.finish(outcome.exit_code);
                if let Some(log) = outcome.log {
                    self.child_logs.push(log);
                }
            }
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
        self.commit_now().map_err(|e| Signal::Fatal(e.to_string()))?;
        let model = self.model();
        let cube =
            |name: String| model.cube(&name).cloned().map_err(|_| Signal::Fatal(format!("Cube \"{name}\" Not Found")));
        let (source, target) = (cube(s(0))?, cube(s(1))?);
        if source.dimensions().len() != target.dimensions().len()
            || source.dimensions().iter().zip(target.dimensions()).any(|(x, y)| NameKey::new(x) != NameKey::new(y))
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
        if !self.tx.database().serves_reads(&source) || !self.tx.database().serves_reads(&target) {
            return minor("CubeSliceCopy runs on the node that leads the cubes' shards");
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
            skipped: 0,
            failed: None,
        };
        if clear {
            let (there, at) = (target.clone_store(), region(true));
            there.for_each_number_in(&at, |k, _| self.copy_put(&mut job, k.to_vec(), CellValue::Number(0.0)));
            there.for_each_text(|k, _| {
                if k.iter().zip(&at).all(|(e, ids)| ids.as_ref().is_none_or(|ids| ids.binary_search(e).is_ok())) {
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
            job.skipped += 1;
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
        let done =
            self.tx.execute(vec![op]).and_then(|_| self.commit_now()).and_then(|_| saltydb_core::cancel::check());
        match done {
            Ok(()) => job.written += count,
            Err(e) => job.failed = Some(e),
        }
    }
}
