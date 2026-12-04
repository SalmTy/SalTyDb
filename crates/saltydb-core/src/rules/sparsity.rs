//! Where rule cells can be non-zero, without feeders: the sets of
//! candidate keys per statement and region, how they are listed, kept,
//! narrowed by predicates and widened to the cells that read them.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

/// Leaf cells in `region` that may be non-zero: stored cells plus what the
/// leaf statements can produce. `None` when unbounded (a region dimension
/// is open and a statement needs to enumerate it). `dense` allows falling
/// back to enumerating a statement's area (only within a bounded region).
pub(super) fn nonzero_keys(
    model: &Model,
    cube: &Cube,
    compiled: Option<&Compiled>,
    dims: &[Arc<Dimension>],
    region: &Region,
    depth: u32,
    dense: bool,
) -> Result<Option<Arc<KeySet>>> {
    // Consolidations of one query (and of later queries until data changes)
    // ask for the same source sets over and over: memoize them.
    let stamp = match compiled {
        Some(c) => dependency_stamp(model, cube, c),
        None => cube.read_version(),
    };
    let t = std::time::Instant::now();
    let parts = region_parts(region);
    let key = NzKey {
        // The cube instance, not its name: databases may share cube names.
        cube: cube.instance() as usize,
        generation: match compiled {
            Some(c) => rules_structure(model, cube, c),
            None => crate::model::structure_stamp(dims),
        },
        stamp,
        region: region_fingerprint(&parts),
        dense,
    };
    stats::bump(|s| s.ns_fingerprint += t.elapsed().as_nanos() as u64);
    let t = std::time::Instant::now();
    // An empty region has no non-zero cells.
    if region.iter().any(|r| r.as_ref().is_some_and(|s| s.is_empty())) {
        return Ok(Some(Arc::new(KeySet::empty(dims.len()))));
    }
    let busy = (key.cube, key.region, dense);
    let delta = delta_mode();
    // The set as it was last computed, and the versions of the data read
    // now: with nothing else in progress, the set is brought up to date
    // from the cells changed since, or kept for the next time.
    let mut versions = None;
    if delta {
        if let Some(hit) = DELTA.with(|d| d.borrow().as_ref().and_then(|d| d.sets.get(&busy).cloned())) {
            return Ok(hit);
        }
    } else {
        if let Some(out) = NZ_CACHE.read().get(&key) {
            stats::bump(|s| {
                s.nonzero_hits += 1;
                s.ns_cache += t.elapsed().as_nanos() as u64;
            });
            return Ok(out);
        }
        // A kept set of a region around this one lists its cells too.
        // (The wide sets of the cube and data are taken under the cache's
        // lock, and gone through after it: the cache is the process's, and
        // a region tested element by element against 64 wide sets kept
        // every other query's sets waiting meanwhile.)
        let wide = NZ_CACHE.read().wide_of(&key);
        let wide = NzCache::around(wide, &parts, region);
        if let Some((keys, around)) = wide {
            let tests: Vec<(usize, &FxHashSet<ElementId>)> = region
                .iter()
                .zip(&around)
                .zip(&parts)
                .enumerate()
                .filter_map(|(i, ((r, (_, part)), mine))| {
                    (part != mine).then(|| r.as_deref().map(|r| (i, r))).flatten()
                })
                .collect();
            let out = Some(Arc::new(keys.within(&tests)));
            stats::bump(|s| s.nonzero_within_hits += 1);
            NZ_CACHE.write().insert(key, out.clone());
            return Ok(out);
        }
        if IN_PROGRESS.with(|p| p.borrow().is_empty()) {
            versions = data_versions(model, cube, compiled);
            if let Some(now) = &versions {
                if let Some(out) = updated_set(model, cube, compiled, dims, region, &key, now)? {
                    NZ_CACHE.write().insert(key, Some(out.clone()));
                    return Ok(Some(out));
                }
            }
        }
    }
    // A rule reading its own cube can lead back to the same question. The
    // set is then a fixpoint: re-entry answers with the cells the previous
    // round added (initially none), the computation is repeated and its
    // results accumulated until a round adds nothing (every operation on
    // the way takes each cell from one source cell, so the cells the new
    // ones lead to are all that is new). Results that used an unfinished
    // approximation of an enclosing computation are not cached.
    if let Some(approx) = IN_PROGRESS.with(|p| {
        p.borrow_mut().iter_mut().rev().find(|f| f.key == busy).map(|f| {
            f.reentered = true;
            f.approx.clone()
        })
    }) {
        FRAMES_USED.with(|u| u.borrow_mut().push(busy));
        return Ok(approx);
    }
    let started = std::time::Instant::now();
    let _seeds = SeenSeedsGuard(busy);
    // What re-entry answers: the cells the last round added.
    let mut fresh: Option<Arc<KeySet>> = Some(Arc::new(KeySet::empty(dims.len())));
    // The rounds' results so far (shared with `fresh` when re-entry answers
    // with all of it, below).
    let mut accumulated: Option<Arc<KeySet>> = None;
    let owned = |a: Arc<KeySet>| Arc::try_unwrap(a).unwrap_or_else(|a| (*a).clone());
    let mut used_outer = false;
    let mut rounds = 0;
    let out = loop {
        rounds += 1;
        IN_PROGRESS.with(|p| {
            p.borrow_mut().push(Frame { key: busy, parts: parts.clone(), approx: fresh.clone(), reentered: false })
        });
        let mark = FRAMES_USED.with(|u| u.borrow().len());
        let r = nonzero_keys_uncached(model, cube, compiled, dims, region, depth, dense);
        let frame = IN_PROGRESS.with(|p| {
            let frame = p.borrow_mut().pop().expect("frame pushed");
            if p.borrow().is_empty() {
                CHOICES.with(|c| c.borrow_mut().clear());
            }
            frame
        });
        // Approximations used below this frame: our own are resolved by the
        // loop, enclosing ones taint the result.
        let used: Vec<(usize, u64, bool)> = FRAMES_USED.with(|u| u.borrow_mut().split_off(mark));
        let outer: Vec<_> = used.into_iter().filter(|k| *k != busy).collect();
        if !outer.is_empty() {
            used_outer = true;
            FRAMES_USED.with(|u| u.borrow_mut().extend(outer));
        }
        let r = r?;
        if !frame.reentered {
            // Not a fixpoint (or one whose last round read nothing new).
            break match (r, accumulated) {
                (Some(r), Some(acc)) => Some(Arc::new(owned(acc).union(r))),
                (Some(r), None) => Some(Arc::new(r)),
                (None, _) => None,
            };
        }
        let Some(r) = r else { break None };
        // (The approximation re-entry answered with: no longer needed.)
        drop(fresh.take());
        let (next, added): (Arc<KeySet>, Option<Arc<KeySet>>) = match accumulated.take() {
            // The first round: re-entry answers with all of it (the same
            // set, not a copy).
            None => {
                let r = Arc::new(r);
                let added = (!r.is_empty()).then(|| r.clone());
                (r, added)
            }
            // A round that found most of the set: the set is its result with
            // what the earlier ones found and it did not taken in, and
            // re-entry answers with all of it, not with what is new. More
            // than the new cells, but cells of the fixpoint all the same,
            // which the next round finds again (each source lists only the
            // seeds it has not listed before). The new cells apart were a
            // third copy of a set of 6M cells beside the two.
            Some(acc) if !delta && r.boxes().is_empty() && acc.boxes().is_empty() && r.len() >= 2 * acc.len() => {
                let mut all = r;
                let missing = acc.difference(&all);
                all.absorb(&missing);
                let grew = all.len() > acc.len();
                drop(acc);
                let all = Arc::new(all);
                let added = grew.then(|| all.clone());
                (all, added)
            }
            Some(acc) => {
                let added = r.difference(&acc);
                let mut acc = owned(acc);
                if r.boxes().is_empty() {
                    // (What is new goes into the set where it is: merged
                    // with the round's whole result, a set of 6M cells was
                    // held three times over.)
                    drop(r);
                    acc.absorb(&added);
                } else {
                    acc = acc.union(r);
                }
                (Arc::new(acc), (!added.is_empty()).then(|| Arc::new(added)))
            }
        };
        accumulated = Some(next);
        let stable = added.is_none();
        if stable || rounds >= MAX_FIXPOINT_ROUNDS || started.elapsed() > FIXPOINT_BUDGET {
            // Not converged: give up bounding this set (and bringing a set
            // up to date).
            if !stable && delta {
                DELTA.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        d.failed = true;
                    }
                });
            }
            break if stable { accumulated } else { None };
        }
        fresh = added;
    };
    if stats::tracing() && started.elapsed() > std::time::Duration::from_millis(200) {
        let sizes: Vec<String> = region
            .iter()
            .map(|r| match r {
                None => "*".into(),
                // (One element: which, to tell sets of one shape apart.)
                Some(s) if s.len() == 1 => format!("={}", s.iter().next().expect("one")),
                Some(s) => s.len().to_string(),
            })
            .collect();
        crate::diag!(
            "[rules] slow set {:?} ({rounds} rounds) on {} depth {depth} dense {dense}: {} keys, region [{}]{}",
            started.elapsed(),
            cube.name(),
            out.as_ref().map_or(-1, |k| k.len() as i64),
            sizes.join(","),
            if used_outer { " (not kept: it read a set still being computed)" } else { "" }
        );
    }
    stats::bump(|s| {
        s.nonzero_sets += 1;
        s.nonzero_keys += out.as_ref().map_or(0, |k| k.len() as u64);
    });
    if delta {
        if !used_outer {
            DELTA.with(|d| {
                if let Some(d) = d.borrow_mut().as_mut() {
                    d.sets.insert(busy, out.clone());
                }
            });
        }
        return Ok(out);
    }
    if !used_outer {
        if let (Some(now), Some(keys)) = (&versions, &out) {
            let mut latest = NZ_LATEST.write();
            if latest.len() >= NZ_LATEST_ENTRIES {
                latest.clear();
            }
            latest.insert(
                (key.cube, key.generation, key.region, dense),
                Latest {
                    versions: now.iter().map(|(c, v)| (c.instance() as usize, *v)).collect(),
                    keys: Arc::downgrade(keys),
                    stale: 0,
                },
            );
        }
        let mut cache = NZ_CACHE.write();
        if let Some(keys) = out.as_ref().filter(|_| started.elapsed() >= tuning::wide_set()) {
            cache.keep_wide(&key, parts, region, keys);
        }
        cache.insert(key, out.clone());
    }
    Ok(out)
}

/// A non-zero set as last computed in full or brought up to date, with the
/// data versions it holds for: of the cube, and of every cube its rules
/// lead to (by address).
pub(super) struct Latest {
    pub(super) versions: Vec<(usize, u64)>,
    /// The set as `NZ_CACHE` holds it: let go with it when its budget
    /// pushes it out (held here, the sets the 256 MB budget had let go
    /// stayed, 1,024 of any size: memory audit 3).
    pub(super) keys: std::sync::Weak<KeySet>,
    /// Cells that went to zero since the set was computed in full: it only
    /// grows until then (a superset stays sound, its extra cells evaluate
    /// to zero).
    pub(super) stale: usize,
}

/// Sets kept to be brought up to date, by cube, structure, region and
/// `dense`.
pub(super) static NZ_LATEST: std::sync::LazyLock<parking_lot::RwLock<FxHashMap<(usize, u64, u64, bool), Latest>>> =
    std::sync::LazyLock::new(Default::default);
pub(super) const NZ_LATEST_ENTRIES: usize = 1024;
/// Most changed cells per cube a set is brought up to date from.
pub(super) const DELTA_CELLS: usize = 1 << 16;
/// Cells gone to zero a set may carry before it is computed in full again
/// (or a quarter of its size, if more).
pub(super) const STALE_CELLS: usize = 4096;

/// While a set is brought up to date: the cells that became non-zero since
/// it was computed, per cube (by address). The set computations then give
/// the additions those cells lead to instead of whole sets: every operation
/// on the way (unions, substitutions, mappings between cubes, fixpoints)
/// takes each cell from one source cell, so the additions of the new cells
/// are all there is to add.
pub(super) struct Delta {
    pub(super) added: FxHashMap<usize, Arc<KeySet>>,
    /// Additions worked out so far, by cube, region and `dense`.
    pub(super) sets: FxHashMap<(usize, u64, bool), Option<Arc<KeySet>>>,
    /// A fixpoint did not converge: the set is computed in full instead.
    pub(super) failed: bool,
    /// Follow every cell the statements read (where a change can change a
    /// value) instead of where they can be non-zero.
    pub(super) dependency: bool,
}

thread_local! {
    pub(super) static DELTA: std::cell::RefCell<Option<Delta>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn delta_mode() -> bool {
    DELTA.with(|d| d.borrow().is_some())
}

/// Ends delta mode when dropped (errors included).
pub(super) struct DeltaGuard;

impl Drop for DeltaGuard {
    fn drop(&mut self) {
        DELTA.with(|d| *d.borrow_mut() = None);
    }
}

/// The cube and every cube its rules lead to, with the data versions this
/// thread reads. `None` when they cannot be followed (cube names are
/// computed, or cells are read from other nodes).
pub(super) fn data_versions<'m>(
    model: &'m Model,
    cube: &'m Cube,
    compiled: Option<&Compiled>,
) -> Option<Vec<(&'m Cube, u64)>> {
    if !reads_here(model, cube, compiled) {
        return None;
    }
    let mut out = vec![(cube, cube.read_version())];
    if let Some(c) = compiled {
        for name in &reach(model, cube, c)?.cubes {
            if let Ok(other) = model.cube(name) {
                let other: &Cube = other;
                if !std::ptr::eq(other, cube) {
                    out.push((other, other.read_version()));
                }
            }
        }
    }
    Some(out)
}

/// The last set computed for the same cube, structure and region, with the
/// cells that became non-zero since added (through the rules, as far as
/// they lead). `None` when there is none, the change logs do not reach back
/// to it, or too much changed.
pub(super) fn updated_set(
    model: &Model,
    cube: &Cube,
    compiled: Option<&Compiled>,
    dims: &[Arc<Dimension>],
    region: &Region,
    key: &NzKey,
    now: &[(&Cube, u64)],
) -> Result<Option<Arc<KeySet>>> {
    let slot = (key.cube, key.generation, key.region, key.dense);
    let Some((then, keys, mut stale)) =
        NZ_LATEST.read().get(&slot).and_then(|l| Some((l.versions.clone(), l.keys.upgrade()?, l.stale)))
    else {
        return Ok(None);
    };
    if then.len() != now.len() {
        return Ok(None);
    }
    let mut added: FxHashMap<usize, Arc<KeySet>> = FxHashMap::default();
    for ((address, was), (c, is)) in then.iter().zip(now) {
        if *address != c.instance() as usize || is < was {
            return Ok(None);
        }
        if is == was {
            continue;
        }
        let Some(changed) = c.changed_cells(*was, *is, DELTA_CELLS) else { return Ok(None) };
        let mut flat: Vec<ElementId> = Vec::new();
        let mut arity = 0;
        c.with_store(|store| {
            for (k, old) in &changed {
                arity = k.len();
                if *old == 0.0 {
                    flat.extend_from_slice(k);
                } else if store.get_number(k) == 0.0 {
                    stale += 1;
                }
            }
        });
        if !flat.is_empty() {
            added.insert(*address, Arc::new(KeySet::from_flat(arity, flat)));
        }
    }
    if stale > STALE_CELLS.max(keys.len() / 4) {
        return Ok(None);
    }
    let out = if added.is_empty() {
        keys
    } else {
        DELTA.with(|d| {
            *d.borrow_mut() = Some(Delta { added, sets: FxHashMap::default(), failed: false, dependency: false })
        });
        let guard = DeltaGuard;
        let more = nonzero_keys(model, cube, compiled, dims, region, 0, key.dense)?;
        let failed = DELTA.with(|d| d.borrow().as_ref().is_none_or(|d| d.failed));
        drop(guard);
        match more {
            Some(more) if !failed => {
                if more.is_empty() {
                    keys
                } else {
                    let more = Arc::try_unwrap(more).unwrap_or_else(|shared| (*shared).clone());
                    // (Taken over where nothing else holds it any more: the
                    // older set is then not copied to add a few cells to it.)
                    let keys = Arc::try_unwrap(keys).unwrap_or_else(|shared| (*shared).clone());
                    Arc::new(keys.union(more))
                }
            }
            _ => return Ok(None),
        }
    };
    stats::bump(|s| s.nonzero_updates += 1);
    NZ_LATEST.write().insert(
        slot,
        Latest {
            versions: now.iter().map(|(c, v)| (c.instance() as usize, *v)).collect(),
            keys: Arc::downgrade(&out),
            stale,
        },
    );
    Ok(Some(out))
}

/// The cells of a cube inside a region that became non-zero (delta mode).
pub(super) fn added_keys(cube: &Cube, region: &Region) -> KeySet {
    let address = cube.instance() as usize;
    let Some(added) = DELTA.with(|d| d.borrow().as_ref().and_then(|d| d.added.get(&address).cloned())) else {
        return KeySet::empty(region.len());
    };
    let mut keys = (*added).clone();
    keys.retain(|k| k.iter().zip(region).all(|(e, r)| r.as_ref().is_none_or(|s| s.contains(e))));
    keys
}

/// A non-zero set being computed (see `nonzero_keys`).
pub(super) struct Frame {
    pub(super) key: (usize, u64, bool),
    /// The region, per position (see `region_parts`).
    pub(super) parts: Vec<u64>,
    pub(super) approx: Option<Arc<KeySet>>,
    pub(super) reentered: bool,
}

/// Most rounds of a self-referencing non-zero set before it is treated as
/// unbounded.
pub(super) const MAX_FIXPOINT_ROUNDS: usize = 1_000;
/// Time a self-referencing non-zero set may take to converge (long
/// roll-forwards add a period per round) before it is treated as unbounded.
pub(super) const FIXPOINT_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// Memoized non-zero sets (see `nonzero_keys`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct NzKey {
    pub(super) cube: usize,
    pub(super) generation: u64,
    pub(super) stamp: u64,
    pub(super) region: u64,
    pub(super) dense: bool,
}

pub(super) const NZ_CACHE_ENTRIES: usize = 4096;
/// Sets of at least this many cells are kept when the cache is full.
pub(super) const NZ_CACHE_LARGE: usize = 1 << 14;

thread_local! {
    /// Non-zero sets being computed on this thread, innermost last.
    pub(super) static IN_PROGRESS: std::cell::RefCell<Vec<Frame>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The parts of an intersection chosen to bound it (a mask of their
    /// indices), by node and region,
    /// while a computation is in progress.
    pub(super) static CHOICES: std::cell::RefCell<FxHashMap<(usize, u64), u64>> = std::cell::RefCell::new(FxHashMap::default());
    /// Sets whose approximation was used since a frame started.
    pub(super) static FRAMES_USED: std::cell::RefCell<Vec<(usize, u64, bool)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// (A reader-writer lock: sets are looked up under the read lock.)
pub(super) static NZ_CACHE: std::sync::LazyLock<parking_lot::RwLock<NzCache>> =
    std::sync::LazyLock::new(Default::default);

/// The cells each leaf statement gave in a part of its area, by cube,
/// rules, data, statement and the part (see `nonzero_keys_uncached`).
pub(super) static STATEMENT_SETS: std::sync::LazyLock<parking_lot::RwLock<KeptSets>> =
    std::sync::LazyLock::new(Default::default);

/// The stamp of a set kept now, and the clock moved past it: a set asked
/// for after this takes the clock, newer than every set kept before.
fn stamp(clock: &mut u64) -> AtomicU64 {
    *clock += 1;
    let now = *clock;
    *clock += 1;
    AtomicU64::new(now)
}

/// Sets kept by key within a number of them and of bytes: past either, the
/// ones asked for longest ago go. (The statement sets were let go all at
/// once, and their bytes summed over all of them at every set kept.)
#[derive(Default)]
pub(super) struct KeptSets {
    sets: FxHashMap<NzKey, (Option<Arc<KeySet>>, AtomicU64)>,
    /// Moved as sets are kept (see `stamp`); a set asked for takes it.
    clock: u64,
    bytes: usize,
}

impl KeptSets {
    /// A kept set, which counts as used now.
    /// (Under the cache's read lock: the clock is not moved, the set's
    /// stamp is set to it, and written only when it was older. Moved for
    /// every set asked for, the clock was one more write every reader of
    /// the process made to one place.)
    pub(super) fn get(&self, key: &NzKey) -> Option<Option<Arc<KeySet>>> {
        let (set, used) = self.sets.get(key)?;
        if used.load(Ordering::Relaxed) != self.clock {
            used.store(self.clock, Ordering::Relaxed);
        }
        Some(set.clone())
    }

    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.sets.len()
    }

    fn remove(&mut self, key: &NzKey) {
        if let Some((Some(gone), _)) = self.sets.remove(key) {
            self.bytes -= gone.bytes();
        }
    }

    /// Keeps a set: with it there are `most` sets at most, of `budget`
    /// bytes together.
    pub(super) fn insert(&mut self, key: NzKey, set: Option<Arc<KeySet>>, most: usize, budget: usize) {
        self.remove(&key);
        let more = set.as_ref().map_or(0, |k| k.bytes());
        if self.sets.len() >= most || self.bytes + more > budget {
            let mut by_use: Vec<(u64, NzKey)> =
                self.sets.iter().map(|(k, (_, used))| (used.load(Ordering::Relaxed), k.clone())).collect();
            by_use.sort_unstable_by_key(|(used, _)| *used);
            // (Room for a quarter more of either before the next sort.)
            for (_, k) in by_use {
                if self.sets.len() < most - most / 4 && self.bytes + more <= budget - budget / 4 {
                    break;
                }
                self.remove(&k);
            }
        }
        let used = stamp(&mut self.clock);
        self.bytes += more;
        self.sets.insert(key, (set, used));
    }

    fn forget(&mut self, cubes: &FxHashSet<usize>) {
        self.sets.retain(|k, _| !cubes.contains(&k.cube));
        self.bytes = self.sets.values().filter_map(|(set, _)| set.as_ref()).map(|k| k.bytes()).sum();
    }
}

/// Cubes that are no more, whose kept sets are still to be let go of.
static DROPPED: parking_lot::Mutex<Vec<usize>> = parking_lot::Mutex::new(Vec::new());

/// Notes that a cube is no more (takes no lock but the list's own: it is
/// called as the cube is dropped, wherever that is).
pub(crate) fn cube_dropped(instance: u64) {
    DROPPED.lock().push(instance as usize);
}

/// Lets go of what is kept about the cubes dropped since last asked: by
/// the keeper of the cache budget on its rounds, and as a database closes.
/// (Not under a lock of the caches.)
pub(crate) fn forget_dropped() {
    let dropped = std::mem::take(&mut *DROPPED.lock());
    if !dropped.is_empty() {
        forget_cubes(&dropped.into_iter().collect());
    }
}

/// Lets go of everything kept about cubes that are no more (those of a
/// database that was closed): by the numbers of their instances.
pub(crate) fn forget_cubes(cubes: &FxHashSet<usize>) {
    if cubes.is_empty() {
        return;
    }
    {
        let mut cache = NZ_CACHE.write();
        cache.sets.retain(|k, _| !cubes.contains(&k.cube));
        cache.bytes = cache.sets.values().filter_map(|(set, _)| set.as_ref()).map(|k| k.bytes()).sum();
        cache.stamps.retain(|k, _| !cubes.contains(&k.0));
        cache.wide.retain(|w| !cubes.contains(&w.key.cube));
    }
    NZ_LATEST.write().retain(|k, _| !cubes.contains(&k.0));
    STATEMENT_SETS.write().forget(cubes);
    OPEN_SCANS.lock().retain(|k, _| !cubes.contains(&k.0));
    super::eval::CONSOLIDATED_KEPT.each_mut(|m| m.retain(|k, _| !cubes.contains(&k.cube)));
}

/// Statement sets kept before they are let go.
pub(super) const STATEMENT_SETS_KEPT: usize = 1024;

/// Versions of the data a set is kept for at once: queries on snapshots a
/// write apart share theirs, and a stream of writes does not leave a copy
/// of the set behind per write (a set of a large cube is tens of MB; kept
/// per version until the cache was cleared at its entry count, a cube read
/// after every write to a cube its rules read held gigabytes).
pub(super) const NZ_VERSIONS_KEPT: usize = 2;

/// The memoized non-zero sets.
#[derive(Default)]
pub(super) struct NzCache {
    /// Each set with when it was last asked for (`clock` then).
    sets: FxHashMap<NzKey, (Option<Arc<KeySet>>, AtomicU64)>,
    /// Moved as sets are kept (see `stamp`); a set asked for takes it.
    clock: u64,
    /// The bytes of the sets, kept as they come and go (summed over all of
    /// them at every insert before).
    bytes: usize,
    /// The versions (stamps) each set is kept for, oldest first, by cube,
    /// structure, region and `dense`.
    pub(super) stamps: FxHashMap<(usize, u64, u64, bool), Vec<u64>>,
    /// The sets that took long to list, with their regions, newest last: a
    /// set of a region inside one of them is its cells there (the years of
    /// a total were each listed again from the sources, a quarter of a
    /// second apiece, where the total's set held all of them).
    pub(super) wide: std::collections::VecDeque<WideSet>,
}

/// A set of `NzCache::sets` with its region (see `NzCache::wide`). It does
/// not keep the set: it goes when the cache lets go of it.
pub(super) struct WideSet {
    pub(super) key: NzKey,
    pub(super) parts: Vec<u64>,
    pub(super) region: Region,
    pub(super) keys: std::sync::Weak<KeySet>,
}

/// Wide sets kept (each is tested position by position).
pub(super) const NZ_WIDE_SETS: usize = 64;
/// Tests of a cell at a position a wide set is gone through with for any
/// region inside it (a fraction of a millisecond).
pub(super) const NZ_WIDE_TESTS: usize = 1 << 16;
/// The share of a wide region from which a region inside it takes its
/// cells from the wide set whatever its size.
pub(super) const NZ_WIDE_SHARE: f64 = 1.0 / 64.0;

impl NzCache {
    /// A kept set, which counts as used now.
    /// (Under the cache's read lock: the clock is not moved, the set's
    /// stamp is set to it, and written only when it was older. Moved for
    /// every set asked for, the clock was one more write every reader of
    /// the process made to one place.)
    pub(super) fn get(&self, key: &NzKey) -> Option<Option<Arc<KeySet>>> {
        let (set, used) = self.sets.get(key)?;
        if used.load(Ordering::Relaxed) != self.clock {
            used.store(self.clock, Ordering::Relaxed);
        }
        Some(set.clone())
    }

    /// Bytes of the sets kept.
    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(super) fn len(&self) -> usize {
        self.sets.len()
    }

    fn remove(&mut self, key: &NzKey) {
        if let Some((Some(gone), _)) = self.sets.remove(key) {
            self.bytes -= gone.bytes();
        }
    }

    pub(super) fn keep_wide(&mut self, key: &NzKey, parts: Vec<u64>, region: &Region, keys: &Arc<KeySet>) {
        self.wide.retain(|w| w.keys.strong_count() > 0);
        if self.wide.len() >= NZ_WIDE_SETS {
            self.wide.pop_front();
        }
        self.wide.push_back(WideSet { key: key.clone(), parts, region: region.clone(), keys: Arc::downgrade(keys) });
    }

    /// The smallest kept set of the same cube, rules and data whose region
    /// holds `region`, with that region's positions and their fingerprints.
    /// Not a large set for a small share of its region: a ledger reading
    /// sales per month and company asks for 1,500 regions of a few hundred
    /// cells inside one of 300,000, each listed in a fraction of the time
    /// it takes to go through the wide set (the query took twice as long).
    pub(super) fn around(
        wide: Vec<(Arc<KeySet>, Region, Vec<u64>)>,
        parts: &[u64],
        region: &Region,
    ) -> Option<(Arc<KeySet>, Vec<(Option<Arc<FxHashSet<ElementId>>>, u64)>)> {
        let holds = |w: &(Arc<KeySet>, Region, Vec<u64>)| {
            let (_, w_region, w_parts) = w;
            w_region.iter().zip(w_parts).zip(region.iter().zip(parts)).all(|((wide, wp), (mine, mp))| {
                match (wide, mine) {
                    _ if wp == mp => true,
                    (None, _) => true,
                    (Some(_), None) => false,
                    (Some(wide), Some(mine)) => mine.len() <= wide.len() && mine.iter().all(|e| wide.contains(e)),
                }
            })
        };
        wide.into_iter()
            .filter(|w| holds(w))
            .filter(|(keys, w_region, w_parts)| {
                if tuning::wide_set().is_zero() {
                    return true;
                }
                let mut share = 1.0f64;
                let mut tests = 0;
                for ((wide, wp), (mine, mp)) in w_region.iter().zip(w_parts).zip(region.iter().zip(parts)) {
                    if wp != mp {
                        tests += 1;
                        share *= match (wide, mine) {
                            (Some(wide), Some(mine)) => mine.len() as f64 / wide.len().max(1) as f64,
                            // (An open position: how much of it is asked for is not known here.)
                            _ => 0.0,
                        };
                    }
                }
                share >= NZ_WIDE_SHARE || keys.len().saturating_mul(tests) <= NZ_WIDE_TESTS
            })
            .min_by_key(|(keys, ..)| keys.cells())
            .map(|(keys, w_region, w_parts)| (keys, w_region.into_iter().zip(w_parts).collect()))
    }

    /// The wide sets kept of a cube's rules and data (see `around`), with
    /// their regions: taken under the cache's lock, gone through after it.
    pub(super) fn wide_of(&self, key: &NzKey) -> Vec<(Arc<KeySet>, Region, Vec<u64>)> {
        self.wide
            .iter()
            .filter(|w| {
                w.key.cube == key.cube
                    && w.key.generation == key.generation
                    && w.key.stamp == key.stamp
                    && w.key.dense == key.dense
            })
            .filter_map(|w| w.keys.upgrade().map(|keys| (keys, w.region.clone(), w.parts.clone())))
            .collect()
    }

    pub(super) fn insert(&mut self, key: NzKey, set: Option<Arc<KeySet>>) {
        self.insert_within(key, set, tuning::nz_cache_bytes())
    }

    /// `insert`, with the bytes the sets may take together.
    fn insert_within(&mut self, key: NzKey, set: Option<Arc<KeySet>>, budget: usize) {
        if self.sets.len() >= NZ_CACHE_ENTRIES {
            // Full: the small sets go (they are listed again in no time),
            // the large ones stay unless they alone fill half of it. (A
            // query over a ledger reading sales made 10,000 small sets and
            // had the three of a million cells it needs under each of its
            // measures listed again each time, 0.3 to 0.7 s apiece.)
            self.sets.retain(|_, (set, _)| set.as_ref().is_some_and(|keys| keys.len() >= NZ_CACHE_LARGE));
            if self.sets.len() >= NZ_CACHE_ENTRIES / 2 {
                self.sets.clear();
            }
            self.bytes = self.sets.values().filter_map(|(set, _)| set.as_ref()).map(|k| k.bytes()).sum();
            self.stamps.clear();
            for k in self.sets.keys() {
                self.stamps.entry((k.cube, k.generation, k.region, k.dense)).or_default().push(k.stamp);
            }
        }
        let stamps = self.stamps.entry((key.cube, key.generation, key.region, key.dense)).or_default();
        if !stamps.contains(&key.stamp) {
            stamps.push(key.stamp);
            if stamps.len() > NZ_VERSIONS_KEPT {
                let oldest = stamps.remove(0);
                self.remove(&NzKey { stamp: oldest, ..key.clone() });
            }
        }
        self.remove(&key);
        let used = stamp(&mut self.clock);
        self.bytes += set.as_ref().map_or(0, |k| k.bytes());
        self.sets.insert(key.clone(), (set, used));
        // Within a budget of memory: past it, others go until a quarter of
        // it is free, those asked for longest ago first (in the order of
        // the map before, which let go of the set a query was reading for
        // one nothing had asked for since). (A sales query over every
        // scenario left 632 MB of sets.)
        if self.bytes > budget {
            let mut others: Vec<(u64, NzKey)> = self
                .sets
                .iter()
                .filter(|(k, (set, _))| **k != key && set.is_some())
                .map(|(k, (_, used))| (used.load(Ordering::Relaxed), k.clone()))
                .collect();
            others.sort_unstable_by_key(|(used, _)| *used);
            for (_, k) in others {
                if self.bytes <= budget / 4 * 3 {
                    break;
                }
                self.remove(&k);
            }
        }
    }
}

/// Order-independent fingerprints of a region's positions.
pub(super) fn region_parts(region: &Region) -> Vec<u64> {
    region
        .iter()
        .map(|r| match r {
            None => u64::MAX,
            Some(set) => set.iter().fold(set.len() as u64, |acc, &e| {
                acc.wrapping_add(
                    u64::from(e).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(17) ^ 0xA076_1D64_78BD_642F,
                )
            }),
        })
        .collect()
}

/// Fingerprint of a region from its positions'.
pub(super) fn region_fingerprint(parts: &[u64]) -> u64 {
    let mut h: u64 = parts.len() as u64;
    for (i, part) in parts.iter().enumerate() {
        h = h.wrapping_mul(0x100_0000_01B3).wrapping_add(part ^ (i as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F));
    }
    h
}

pub(super) fn nonzero_keys_uncached(
    model: &Model,
    cube: &Cube,
    compiled: Option<&Compiled>,
    dims: &[Arc<Dimension>],
    region: &Region,
    depth: u32,
    dense: bool,
) -> Result<Option<KeySet>> {
    let delta = delta_mode();
    if depth > 16 {
        // (Not bounded; when bringing a set up to date, nothing to add.)
        return Ok(delta.then(|| KeySet::empty(dims.len())));
    }
    // The cells of a cube led by another node are not here: which of them
    // are non-zero is unknown (the area that reads them is enumerated).
    if routed(|r| r.is_some_and(|r| !r.local(cube))) {
        return Ok(delta.then(|| KeySet::empty(dims.len())));
    }
    let stored = if delta { added_keys(cube, region) } else { stored_keys(cube, dims, region) };
    let Some(compiled) = compiled else { return Ok(Some(stored)) };
    let mut parts = vec![stored];
    for s in compiled.overlapping(region).into_iter().map(|i| &compiled.statements[i as usize]) {
        if !matches!(s.qualifier, Qualifier::Any | Qualifier::Leaf) {
            continue;
        }
        // Most statements of long rules lie outside the region: found out
        // before anything is built for them.
        let outside = s.area.iter().any(|(p, ids)| match &region[*p] {
            Some(r) => !ids.iter().any(|i| r.contains(i)),
            None => !ids.iter().any(|i| dims[*p].element_type(*i).is_leaf()),
        });
        if outside {
            continue;
        }
        // Region within the statement's area.
        let mut sub = region.clone();
        let mut empty = false;
        for (p, ids) in &s.area {
            let allowed: FxHashSet<ElementId> = match &region[*p] {
                Some(r) => ids.iter().copied().filter(|i| r.contains(i)).collect(),
                None => ids.iter().copied().filter(|i| dims[*p].element_type(*i).is_leaf()).collect(),
            };
            empty |= allowed.is_empty();
            sub[*p] = Some(Arc::new(allowed));
        }
        if empty {
            continue;
        }
        let st_started = std::time::Instant::now();
        let dependency = DELTA.with(|d| d.borrow().as_ref().is_some_and(|d| d.dependency));
        let support = if dependency { &s.reads } else { &s.support };
        // The statement's cells in this part of its area, as listed before
        // for a region that differed elsewhere (other measures beside it:
        // a payroll query reading six measures listed the 126,758 cells
        // of one again that a query of that measure alone had listed).
        let key = (!delta).then(|| NzKey {
            cube: cube.instance() as usize,
            generation: rules_structure(model, cube, compiled),
            stamp: dependency_stamp(model, cube, compiled),
            region: region_fingerprint(&region_parts(&sub))
                ^ (std::ptr::from_ref(s) as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93),
            dense: true,
        });
        let kept = key.as_ref().filter(|k| cacheable(k.stamp)).and_then(|k| STATEMENT_SETS.read().get(k));
        let r = match kept {
            Some(r) => {
                stats::bump(|st| st.statement_hits += 1);
                r.map(|k| (*k).clone())
            }
            None => {
                let mark = FRAMES_USED.with(|u| u.borrow().len());
                let r = support_keys(model, cube, compiled, dims, support, &sub, depth)?;
                // (Not when it read a set still being computed: an approximation.)
                let clean = FRAMES_USED.with(|u| u.borrow().len()) == mark;
                // (Nor a set that would take a quarter of what is kept by
                // itself: it is kept as a copy, and a copy of the 6M cells
                // of a running balance was 296 MB held beside the set.)
                let small = r.as_ref().map_or(0, KeySet::bytes) <= tuning::statement_sets_bytes() / 4;
                if let Some(k) = key.filter(|k| small && clean && cacheable(k.stamp)) {
                    STATEMENT_SETS.write().insert(
                        k,
                        r.as_ref().map(|k| Arc::new(k.clone())),
                        STATEMENT_SETS_KEPT,
                        tuning::statement_sets_bytes(),
                    );
                }
                r
            }
        };
        if stats::tracing() && st_started.elapsed() > std::time::Duration::from_millis(30) {
            crate::diag!(
                "[rules]   statement line {} of {} took {:?} ({})",
                s.line,
                cube.name(),
                st_started.elapsed(),
                r.as_ref().map_or("unbounded".to_string(), |k| format!("{} keys", k.len()))
            );
        }
        match r {
            Some(keys) => parts.push(keys),
            // What it reads cannot be told: nor can which of its cells
            // the changes reach.
            None if dependency => return Ok(None),
            // An unbounded statement is covered whatever the data: new
            // cells add nothing to it.
            None if delta => {}
            None if dense => {
                let cells = enumerate(&sub, s.line)?;
                stats::bump(|st| {
                    *st.dense_by_rule.entry((cube.name().to_string(), s.line)).or_default() += cells.len() as u64
                });
                parts.push(cells)
            }
            None => return Ok(None),
        }
    }
    Ok(Some(KeySet::union_all(dims.len(), parts)))
}

/// Stored non-zero numeric cells of a cube inside a region: the store's
/// region scan (runs searched by key range, no index to keep up to date).
/// Stores at least this large find their non-zero keys on several threads.
pub(super) const PARALLEL_KEYS_CELLS: usize = 1 << 17;
/// Threads a key scan uses at most.
pub(super) const KEYS_THREADS: usize = 8;

/// Region scans of one shape answered one by one before the shape is
/// scanned once with its varying pinned positions open (see `open_keys`).
pub(super) const OPEN_AFTER: u32 = 8;
/// Most stored cells such a scan may visit.
pub(super) const OPEN_MAX_CELLS: usize = 1 << 23;
/// Most keys the open scans kept hold together.
pub(super) const OPEN_KEYS_KEPT: usize = 1 << 22;
/// Most shapes followed at once.
pub(super) const OPEN_SHAPES: usize = 4096;

/// A region shape followed for an open scan, at one data version of the
/// cube.
pub(super) struct OpenScan {
    pub(super) version: u64,
    pub(super) requests: u32,
    /// The ids the first request pinned the open-able positions to, and
    /// whether a later one pinned another.
    pub(super) first: Vec<ElementId>,
    pub(super) varied: Vec<bool>,
    /// Scanned, being scanned, or refused.
    pub(super) tried: bool,
    pub(super) groups: Option<Arc<OpenGroups>>,
}

/// The non-zero keys of a shape: the positions left pinned (to these ids)
/// and, by the ids of the open ones (packed, 32 bits each), their keys.
pub(super) struct OpenGroups {
    pub(super) fixed: Vec<(usize, ElementId)>,
    pub(super) open: Vec<usize>,
    pub(super) groups: FxHashMap<u128, KeySet>,
    pub(super) keys: usize,
}

/// Open scans by cube (address) and shape.
pub(super) static OPEN_SCANS: std::sync::LazyLock<parking_lot::Mutex<FxHashMap<(usize, u64), OpenScan>>> =
    std::sync::LazyLock::new(Default::default);

pub(super) fn stored_keys(cube: &Cube, dims: &[Arc<Dimension>], region: &Region) -> KeySet {
    open_keys(cube, dims, region).unwrap_or_else(|| stored_keys_scan(cube, region))
}

/// The ids of a region per position, sorted.
pub(super) fn sorted_region(region: &Region) -> Vec<Option<Vec<ElementId>>> {
    region
        .iter()
        .map(|r| {
            r.as_ref().map(|set| {
                let mut v: Vec<ElementId> = set.iter().copied().collect();
                v.sort_unstable();
                v
            })
        })
        .collect()
}

/// A region pinning positions to one id below the positions its scan is
/// narrowed by (the cells' sort order) visits every cell of the stretch
/// above them: a consolidation per year, period and entity of a cube whose
/// keys put its measure and products first scans the measure's cells each
/// time. When scans of the same shape keep coming, the shape is scanned
/// once with the pinned positions that varied open, and its keys are kept
/// grouped by their ids; the scans that follow are lookups. `None` when
/// the region is scanned as it is.
pub(super) fn open_keys(cube: &Cube, dims: &[Arc<Dimension>], region: &Region) -> Option<KeySet> {
    let pinned = |p: usize| region[p].as_ref().and_then(|s| (s.len() == 1).then(|| *s.iter().next().expect("one id")));
    let order = cube.with_store(|s| s.plain().and_then(|p| p.significance()))?;
    // The positions narrowing the scan come first; pinned positions after
    // the first that does not pin may be opened.
    let lead = order.iter().position(|&p| pinned(p).is_none())?;
    let candidates: Vec<usize> = order[lead..].iter().copied().filter(|&p| pinned(p).is_some()).collect();
    if candidates.is_empty() {
        return None;
    }
    let ids: Vec<ElementId> = candidates.iter().map(|&p| pinned(p).expect("pinned")).collect();
    let mut shape_region = region.clone();
    for &p in &candidates {
        shape_region[p] = None;
    }
    let shape = region_fingerprint(&region_parts(&shape_region))
        ^ candidates
            .iter()
            .fold(0u64, |h, &p| h.wrapping_mul(31).wrapping_add(p as u64 + 1))
            .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    // (The structure too: element ids belong to the dimensions as they are.)
    // (By the cube's own number, not its address: see `Cube::instance`.)
    let slot = (cube.instance() as usize, shape ^ crate::model::structure_stamp(dims).rotate_left(29));
    let version = cube.read_version();
    let tuple_of = |ids: &mut dyn Iterator<Item = ElementId>| ids.fold(0u128, |t, e| (t << 32) | u128::from(e));
    let lookup = |g: &OpenGroups| -> Option<KeySet> {
        if g.fixed.iter().any(|&(p, e)| pinned(p) != Some(e)) {
            return None;
        }
        let tuple = tuple_of(&mut g.open.iter().map(|&p| pinned(p).expect("pinned")));
        Some(g.groups.get(&tuple).cloned().unwrap_or_else(|| KeySet::empty(region.len())))
    };
    let open: Vec<usize> = {
        let mut scans = OPEN_SCANS.lock();
        if scans.len() >= OPEN_SHAPES && !scans.contains_key(&slot) {
            scans.clear();
        }
        let fresh = || OpenScan {
            version,
            requests: 0,
            first: ids.clone(),
            varied: vec![false; ids.len()],
            tried: false,
            groups: None,
        };
        let entry = scans.entry(slot).or_insert_with(fresh);
        if entry.version != version {
            *entry = fresh();
        }
        if let Some(g) = entry.groups.clone() {
            if let Some(out) = lookup(&g) {
                drop(scans);
                stats::bump(|s| s.open_hits += 1);
                return Some(out);
            }
            // A position left pinned varies after all: scanned again with
            // it open on the next request.
            for (v, &p) in entry.varied.iter_mut().zip(&candidates) {
                *v |= g.fixed.iter().any(|&(q, e)| q == p && pinned(p) != Some(e));
            }
            entry.groups = None;
            entry.tried = false;
            entry.requests = OPEN_AFTER - 1;
            return None;
        }
        for ((v, first), id) in entry.varied.iter_mut().zip(&entry.first).zip(&ids) {
            *v |= first != id;
        }
        entry.requests += 1;
        if entry.tried || entry.requests < OPEN_AFTER || !entry.varied.contains(&true) {
            return None;
        }
        entry.tried = true;
        candidates.iter().zip(&entry.varied).filter(|(_, v)| **v).map(|(p, _)| *p).collect()
    };
    if open.len() > 4 {
        return None;
    }
    let mut scan_region = region.clone();
    for &p in &open {
        scan_region[p] = None;
    }
    let fixed: Vec<(usize, ElementId)> =
        candidates.iter().filter(|p| !open.contains(p)).map(|&p| (p, pinned(p).expect("pinned"))).collect();
    // Only a bounded stretch of the store is scanned open.
    let sorted = sorted_region(&scan_region);
    let cells = cube.with_store(|s| s.plain().map(|p| p.region_span_cells(&sorted)))?;
    if cells > OPEN_MAX_CELLS {
        return None;
    }
    let all = stored_keys_scan(cube, &scan_region);
    if cube.read_version() != version || all.len() > OPEN_KEYS_KEPT {
        return None;
    }
    let arity = region.len();
    let mut flat: FxHashMap<u128, Vec<ElementId>> = FxHashMap::default();
    for k in all.iter() {
        flat.entry(tuple_of(&mut open.iter().map(|&p| k[p]))).or_default().extend_from_slice(&k);
    }
    let groups = Arc::new(OpenGroups {
        fixed,
        open,
        groups: flat.into_iter().map(|(t, f)| (t, KeySet::from_flat(arity, f))).collect(),
        keys: all.len(),
    });
    stats::bump(|s| s.open_scans += 1);
    let mut scans = OPEN_SCANS.lock();
    let kept: usize = scans.values().filter_map(|s| s.groups.as_ref()).map(|g| g.keys).sum();
    if kept + groups.keys > OPEN_KEYS_KEPT {
        scans.retain(|_, s| s.groups.is_none());
    }
    if let Some(entry) = scans.get_mut(&slot).filter(|e| e.version == version) {
        entry.groups = Some(groups.clone());
    }
    drop(scans);
    lookup(&groups)
}

/// Keys of a part an intersection listed that are looked up in the next
/// part (see [`sampled_inside`]).
pub(super) const INTERSECT_SAMPLE: usize = 64;

/// Whether most of an even sample of `listed` lies inside `part`, found by
/// looking each sampled key up: `None` (not known) unless every source of
/// `part` reads stored leaf cells no rule adds to, of this cube or of
/// another addressed by element names and `!dim` (a rate by the reading
/// cube's product: `['Units'] * DB('Rates', !Product, 'Price')`).
pub(super) fn sampled_inside(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    part: &Support,
    region: &Region,
    listed: &KeySet,
) -> Option<bool> {
    /// Where a source's coordinates come from: an element, or a position
    /// of the reading cube's key (by name in the source's dimension).
    enum Coord<'e> {
        Id(ElementId),
        Of(usize),
        /// An argument computed from one position (an attribute).
        Map(usize, &'e CExpr),
    }
    let Support::Gen(gens) = part else { return None };
    let mut sources: Vec<(&Cube, Vec<Arc<Dimension>>, Vec<Coord<'_>>)> = Vec::with_capacity(gens.len());
    for g in gens {
        match g {
            Gen::Same(subst) => {
                if !subst.iter().all(|(p, id)| dims[*p].element_type(*id).is_leaf()) {
                    return None;
                }
                let mut src = region.clone();
                for (p, id) in subst {
                    src[*p] = Some(Arc::new(std::iter::once(*id).collect()));
                }
                if !rule_free(compiled, dims, &src) {
                    return None;
                }
                let coords = (0..dims.len())
                    .map(|p| subst.iter().find(|(q, _)| *q == p).map_or(Coord::Of(p), |(_, id)| Coord::Id(*id)))
                    .collect();
                sources.push((cube, dims.to_vec(), coords));
            }
            Gen::Other { cube: name, args } => {
                let other = model.cube(name).ok()?;
                if routed(|r| r.is_some_and(|r| !r.local(other))) {
                    return None;
                }
                let odims = model.cube_dimensions(other).ok()?;
                let mut coords = Vec::with_capacity(args.len());
                let mut src: Region = Vec::with_capacity(args.len());
                for (a, od) in args.iter().zip(&odims) {
                    match a {
                        DbArg::Lit(n) => {
                            let id = lookup(od, n).filter(|id| od.element_type(*id).is_leaf())?;
                            src.push(Some(Arc::new(std::iter::once(id).collect())));
                            coords.push(Coord::Id(id));
                        }
                        DbArg::Dim(p) => {
                            src.push(None);
                            coords.push(Coord::Of(*p));
                        }
                        DbArg::Map { pos, expr } => {
                            src.push(None);
                            coords.push(Coord::Map(*pos, expr));
                        }
                        DbArg::Any => return None,
                    }
                }
                if let Some(rules) = model.cube_rules(other) {
                    let oc = rules.compiled(model, other);
                    let Ok(oc) = oc.as_ref() else { return None };
                    if !rule_free(oc, &odims, &src) {
                        return None;
                    }
                }
                sources.push((other, odims, coords));
            }
            Gen::Bounded(_) => return None,
        }
    }
    let n = listed.len();
    if n == 0 {
        return None;
    }
    let picks = INTERSECT_SAMPLE.min(n);
    let mut at: Vec<ElementId> = Vec::new();
    let mut eval_at = vec![0 as ElementId; dims.len()];
    // (A computed argument naming a consolidated element or failing: not known.)
    let mut unknown = false;
    let inside = (0..picks)
        .filter(|i| {
            let k = listed.key(i * n / picks);
            sources.iter().any(|(c, odims, coords)| {
                at.clear();
                for (q, co) in coords.iter().enumerate() {
                    match co {
                        Coord::Id(id) => at.push(*id),
                        Coord::Of(p) if std::ptr::eq(*c, cube) => at.push(k[*p]),
                        Coord::Of(p) => match lookup(&odims[q], dims[*p].element_name(k[*p])) {
                            Some(id) => at.push(id),
                            None => return false,
                        },
                        Coord::Map(p, expr) => {
                            eval_at.copy_from_slice(&k);
                            let ctx = Ctx { model, cube, compiled, dims, coords: &eval_at, leaf: false, totals: None };
                            let Ok(v) = eval(&ctx, expr) else {
                                unknown = true;
                                return false;
                            };
                            let _ = p;
                            match lookup(&odims[q], &v.text()) {
                                Some(id) if odims[q].element_type(id).is_leaf() => at.push(id),
                                Some(_) => {
                                    unknown = true;
                                    return false;
                                }
                                None => return false,
                            }
                        }
                    }
                }
                c.with_store(|store| store.get_number(&at)) != 0.0
            })
        })
        .count();
    (!unknown).then_some(inside * 2 >= picks)
}

/// Keeps the keys of `listed` that a part made of this cube's own cells
/// (`Gen::Same`, a consolidated element standing for its leaves) can make
/// non-zero, without listing the part: each source set is hashed with its
/// substituted positions left out, and a listed key is kept when the same
/// key, those positions left out, is there. (Listing the part spreads each
/// source cell over every element of those positions: an allocation's
/// 48,000 totals by product and period were 1.5M keys over the entities,
/// built to be intersected.) A hash collision keeps a key it need not:
/// candidates may be too many, never too few. `false` (nothing done) for
/// other parts or an unbounded source.
pub(super) fn retain_projected(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    part: &Support,
    region: &Region,
    depth: u32,
    listed: &mut KeySet,
) -> Result<bool> {
    let Support::Gen(gens) = part else { return Ok(false) };
    if gens.is_empty() || !gens.iter().all(|g| matches!(g, Gen::Same(_))) {
        return Ok(false);
    }
    let masked = |k: &[ElementId], skip: &[usize]| -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = rustc_hash::FxHasher::default();
        for (p, e) in k.iter().enumerate() {
            if !skip.contains(&p) {
                e.hash(&mut h);
            }
        }
        h.finish()
    };
    let mut sets: Vec<(Vec<usize>, FxHashSet<u64>)> = Vec::with_capacity(gens.len());
    for g in gens {
        let Gen::Same(subst) = g else { unreachable!() };
        let mut src_region = region.clone();
        for (p, id) in subst {
            src_region[*p] = Some(Arc::new(leaves_of(&dims[*p], *id)));
        }
        let Some(src) = nonzero_keys(model, cube, Some(compiled), dims, &src_region, depth + 1, false)? else {
            return Ok(false);
        };
        if !src.boxes().is_empty() {
            return Ok(false);
        }
        let skip: Vec<usize> = subst.iter().map(|(p, _)| *p).collect();
        let hashes: FxHashSet<u64> = src.iter().map(|k| masked(&k, &skip)).collect();
        sets.push((skip, hashes));
    }
    listed.retain(|k| sets.iter().any(|(skip, hashes)| hashes.contains(&masked(k, skip))));
    Ok(true)
}

/// Whether no leaf or plain rule statement adds cells to a region (its
/// non-zero cells are the stored ones).
pub(super) fn rule_free(compiled: &Compiled, dims: &[Arc<Dimension>], region: &Region) -> bool {
    compiled.overlapping(region).into_iter().map(|i| &compiled.statements[i as usize]).all(|s| {
        !matches!(s.qualifier, Qualifier::Any | Qualifier::Leaf)
            || s.area.iter().any(|(p, ids)| match &region[*p] {
                Some(r) => !ids.iter().any(|i| r.contains(i)),
                None => !ids.iter().any(|i| dims[*p].element_type(*i).is_leaf()),
            })
    })
}

/// Whether a leaf or plain rule statement may give a leaf beneath a cell.
pub fn gives_leaves(model: &Model, cube: &Cube, dims: &[Arc<Dimension>], coords: &[ElementId]) -> bool {
    let Some(compiled) = model.compiled_rules(cube) else { return false };
    let Ok(compiled) = compiled.as_ref() else { return false };
    let region: Region = dims
        .iter()
        .zip(coords)
        .map(|(d, &c)| Some(Arc::new(d.leaf_weights(c).iter().map(|(e, _)| *e).collect())))
        .collect();
    !rule_free(compiled, dims, &region)
}

/// Whether a region holds more than `cap` stored non-zero cells: counted a
/// stretch of the store at a time, stopping once past `cap` (so a large
/// region costs about `cap` cells, not its size). No when the store cannot
/// be scanned this way.
pub(super) fn stored_exceed(cube: &Cube, region: &Region, cap: usize) -> bool {
    let sorted = sorted_region(region);
    cube.with_store(|store| {
        let Some(base) = store.plain() else { return false };
        if base.numeric_len() <= cap {
            return false;
        }
        let tasks = base.scan_tasks(64, &sorted);
        let (mut found, mut scanned) = (0usize, 0u64);
        let mut over = false;
        for task in tasks {
            base.scan_task(task, &sorted, &mut |_, v| {
                scanned += 1;
                found += usize::from(v != 0.0);
            });
            if found > cap {
                over = true;
                break;
            }
        }
        stats::bump(|s| s.stored_scanned += scanned);
        over
    })
}

pub(super) fn stored_keys_scan(cube: &Cube, region: &Region) -> KeySet {
    let t = std::time::Instant::now();
    let mut sorted = sorted_region(region);
    let arity = region.len();
    // A position asking for most of its ids does not narrow the scan (it
    // would be searched id by id under every value above it): the scan
    // leaves it open and the cells are tested against a bitset here.
    let wide: Vec<Option<Vec<u64>>> = sorted
        .iter_mut()
        .map(|r| {
            let ids = r.as_ref()?;
            let top = *ids.last()? as usize + 1;
            if ids.len() < 256 || ids.len() * 2 < top {
                return None;
            }
            let mut bits = vec![0u64; top.div_ceil(64)];
            for &e in ids {
                bits[e as usize / 64] |= 1 << (e % 64);
            }
            *r = None;
            Some(bits)
        })
        .collect();
    let filtered = wide.iter().any(Option::is_some);
    let inside = |k: &[ElementId]| {
        !filtered
            || k.iter().zip(&wide).all(|(e, w)| {
                w.as_ref().is_none_or(|bits| bits.get(*e as usize / 64).is_some_and(|x| x & (1 << (*e % 64)) != 0))
            })
    };
    let mut scanned = 0u64;
    let out = cube.with_store(|store| {
        // Large stores: the region scan in parallel parts, each part's keys
        // packed and sorted on its thread, then merged (see KeySet::from_sorted_parts).
        let packed_scan = store
            .plain()
            .filter(|s| s.numeric_len() >= PARALLEL_KEYS_CELLS)
            .and_then(|s| keyset::Packing::new(arity, s.key_bits()).map(|p| (s, p)));
        if let Some((base, packing)) = packed_scan {
            let cores = crate::numa::cores().min(KEYS_THREADS);
            let tasks = base.scan_tasks(cores * 4, &sorted);
            // (Threads only pay off for a large stretch of the store.)
            let cells: usize = tasks.iter().map(crate::store::ScanTask::cells).sum();
            if cores > 1 && tasks.len() > 2 && cells >= PARALLEL_KEYS_CELLS {
                let next = std::sync::atomic::AtomicUsize::new(0);
                let visited = std::sync::atomic::AtomicU64::new(0);
                // (An id that does not fit the bits its position has: the
                // keys cannot be packed after all, see below.)
                let unfit = std::sync::atomic::AtomicBool::new(false);
                // Per task: the tasks of one run come in key order, so
                // their keys put end to end are usually sorted as they are.
                let mut parts: Vec<(usize, Vec<u128>)> = crate::par::scope(|sc| {
                    let workers: Vec<_> = (0..cores)
                        .map(|_| {
                            crate::par::spawn(sc, || {
                                let mut done: Vec<(usize, Vec<u128>)> = Vec::new();
                                let mut n = 0u64;
                                loop {
                                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                    let Some(&task) = tasks.get(i) else { break };
                                    let mut packed: Vec<u128> = Vec::new();
                                    let mut over = false;
                                    base.scan_task(task, &sorted, &mut |k, v| {
                                        n += 1;
                                        if v != 0.0 && inside(k) {
                                            let (key, o) = packing.pack(k);
                                            over |= o;
                                            packed.push(key);
                                        }
                                    });
                                    if over {
                                        unfit.store(true, std::sync::atomic::Ordering::Relaxed);
                                    }
                                    if !packed.is_sorted() {
                                        packed.sort_unstable();
                                    }
                                    done.push((i, packed));
                                }
                                visited.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
                                done
                            })
                        })
                        .collect();
                    workers.into_iter().flat_map(|w| w.join().expect("scan thread")).collect()
                });
                parts.sort_unstable_by_key(|(i, _)| *i);
                // One part per run (its tasks end to end), one for the rest.
                let mut by_run: Vec<(Option<usize>, Vec<u128>)> = Vec::new();
                for (i, part) in parts {
                    let run = match tasks[i] {
                        crate::store::ScanTask::Run { run, .. } => Some(run),
                        _ => None,
                    };
                    match by_run.last_mut() {
                        Some((r, all)) if *r == run && all.last() < part.first() => all.extend_from_slice(&part),
                        _ => by_run.push((run, part)),
                    }
                }
                if !unfit.load(std::sync::atomic::Ordering::Relaxed) {
                    let parts: Vec<Vec<u128>> = by_run.into_iter().map(|(_, p)| p).collect();
                    scanned = visited.load(std::sync::atomic::Ordering::Relaxed);
                    return KeySet::from_sorted_parts(&packing, parts);
                }
            }
        }
        let mut flat: Vec<ElementId> = Vec::new();
        store.for_each_number_in(&sorted, |k, v| {
            scanned += 1;
            if v != 0.0 && inside(k) {
                flat.extend_from_slice(k);
            }
        });
        KeySet::from_flat(arity, flat)
    });
    stats::bump(|s| {
        s.stored_scanned += scanned;
        s.stored_scans += 1;
        s.stored_region_ids += region.iter().flatten().map(|r| r.len() as u64).sum::<u64>();
        s.ns_stored += t.elapsed().as_nanos() as u64;
    });
    out
}

pub(super) fn enumerate(region: &Region, line: usize) -> Result<KeySet> {
    let sets: Vec<Vec<ElementId>> = region
        .iter()
        .map(|r| {
            let mut v: Vec<ElementId> = r.as_ref().map(|s| s.iter().copied().collect()).unwrap_or_default();
            v.sort_unstable();
            v
        })
        .collect();
    let total = sets.iter().fold(1u128, |a, s| a.saturating_mul(s.len() as u128));
    if region.iter().any(Option::is_none) {
        return Err(Error::invalid(format!(
            "the rule on line {line} cannot be consolidated: its sparsity is unknown and its area is not bounded"
        )));
    }
    if total > DENSE_LISTED {
        return Ok(KeySet::dense(sets, line));
    }
    stats::bump(|s| s.dense_cells += total as u64);
    let arity = sets.len();
    if sets.iter().any(Vec::is_empty) {
        return Ok(KeySet::empty(arity));
    }
    // The first position turns fastest: the store's order.
    let mut flat = Vec::with_capacity(total as usize * arity);
    let mut idx = vec![0usize; arity];
    'cells: loop {
        flat.extend(idx.iter().zip(&sets).map(|(i, s)| s[*i]));
        for d in 0..arity {
            idx[d] += 1;
            if idx[d] < sets[d].len() {
                continue 'cells;
            }
            idx[d] = 0;
        }
        return Ok(KeySet::from_flat(arity, flat));
    }
}

pub(super) fn support_keys(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    support: &Support,
    region: &Region,
    depth: u32,
) -> Result<Option<KeySet>> {
    support_keys_with(model, cube, compiled, dims, support, region, depth, None)
}

/// Text rules followed from cube to cube (a text looked up from a text
/// looked up).
const TEXT_DEPTH: u32 = 3;

/// The cells of a region of a cube that can hold text: what it stores, and
/// what its rules for text can give. Nothing where the region has no text
/// cells. `None` when they cannot be listed and every cell of the region
/// is one of text (where only some may be, those that cannot be listed are
/// left out: a number looked up must not be taken as unbounded for a text
/// beside it).
fn source_texts(
    model: &Model,
    cube: &Cube,
    compiled: Option<&Compiled>,
    dims: &[Arc<Dimension>],
    region: &Region,
    depth: u32,
) -> Result<Option<Vec<KeySet>>> {
    let rules: Vec<&CStmt> = compiled
        .map(|c| c.statements.iter().filter(|s| matches!(s.qualifier, Qualifier::Str)).collect())
        .unwrap_or_default();
    let stored = cube.holds_text();
    if !stored && rules.is_empty() {
        return Ok(Some(Vec::new()));
    }
    // (The element of the last dimension says whether a cell is text.)
    let (Some(last), Some(asked)) = (dims.last(), region.last()) else { return Ok(Some(Vec::new())) };
    let is_text = |e: ElementId| last.element_type(e) == ElementType::String;
    let (possible, certain) = match asked {
        Some(ids) => {
            let texts = ids.iter().filter(|e| is_text(**e)).count();
            (texts > 0, texts > 0 && texts == ids.len())
        }
        None => ((0..last.id_capacity() as ElementId).any(|e| last.element(e).is_some() && is_text(e)), false),
    };
    if !possible {
        return Ok(Some(Vec::new()));
    }
    let mut out = Vec::new();
    if stored {
        let mut texts: Vec<ElementId> = Vec::new();
        cube.with_store(|s| {
            s.for_each_text(|k, v| {
                let inside = k.len() == dims.len()
                    && k.iter().zip(region).all(|(e, r)| r.as_ref().is_none_or(|r| r.contains(e)));
                if inside && !v.is_empty() {
                    texts.extend_from_slice(k);
                }
            })
        });
        if !texts.is_empty() {
            out.push(KeySet::from_flat(dims.len(), texts));
        }
    }
    let Some(compiled) = compiled else { return Ok(Some(out)) };
    for s in rules {
        let mut sub = region.clone();
        for (p, ids) in &s.area {
            let allowed: FxHashSet<ElementId> = match &region[*p] {
                Some(r) => ids.iter().copied().filter(|i| r.contains(i)).collect(),
                None => ids.iter().copied().collect(),
            };
            sub[*p] = Some(Arc::new(allowed));
        }
        if sub.iter().any(|r| r.as_ref().is_some_and(|r| r.is_empty())) {
            continue;
        }
        let keys = match depth < TEXT_DEPTH {
            true => support_keys(model, cube, compiled, dims, &s.support, &sub, depth + 1)?,
            false => None,
        };
        match keys {
            Some(keys) => out.push(keys),
            None if certain => return Ok(None),
            None => {}
        }
    }
    Ok(Some(out))
}

/// `support_keys`, listing only keys where a filter's predicates hold
/// (those of an enclosing intersection).
pub(super) fn support_keys_with(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    support: &Support,
    region: &Region,
    depth: u32,
    mut filter: Option<&mut KeyFilter<'_>>,
) -> Result<Option<KeySet>> {
    Ok(match support {
        Support::Empty => Some(KeySet::empty(dims.len())),
        Support::All => None,
        Support::Stored if delta_mode() => Some(added_keys(cube, region)),
        Support::Stored => Some(stored_keys(cube, dims, region)),
        // Dimension predicates do not depend on cells.
        Support::Pred { .. } if delta_mode() => Some(KeySet::empty(dims.len())),
        Support::Pred { .. } => pred_keys(model, cube, compiled, dims, std::slice::from_ref(support), region)?,
        Support::Inter(parts) => {
            // Intersect the parts that can be bounded; unbounded parts do not
            // narrow. Dimension predicates filter what the others produce, or
            // generate the cells themselves when nothing else is bounded.
            let (preds, others): (Vec<&Support>, Vec<&Support>) =
                parts.iter().partition(|p| matches!(p, Support::Pred { .. }));
            // Any one bounded part is a valid superset: materialize the most
            // selective one (fewest free cells) instead of every part.
            let mut ranked: Vec<(u128, &Support)> =
                others.into_iter().map(|p| (estimated_cells(model, cube, compiled, dims, p, region), p)).collect();
            // (Parts that open the region as far as each other go by what
            // each has to list: what a product takes of a material against
            // what is demanded of every product, read for one material,
            // open one cell each; the first lists three products, the
            // second, written first, sixty.)
            ranked.sort_by_cached_key(|(n, p)| (*n, listed_cells(model, dims, p, region)));
            let preds: Vec<Support> = preds.into_iter().cloned().collect();
            if delta_mode() {
                // Whichever part bounded the set before: the additions of
                // every bounded part cover its additions.
                let mut all = Vec::new();
                for (_, p) in ranked {
                    all.extend(support_keys(model, cube, compiled, dims, p, region, depth)?);
                }
                let mut keys = KeySet::union_all(dims.len(), all);
                if !preds.is_empty() {
                    let mut holds = PredsHold::new(model, cube, compiled, dims, &preds);
                    keys.retain(|k| holds.at(k));
                }
                return Ok(Some(keys));
            }
            // Predicates over a few elements of the region are asked first:
            // where none holds nothing is listed, and elements they rule
            // out are left out of what is.
            let narrowed = match narrow_by_preds(model, cube, compiled, dims, &preds, region) {
                Narrowed::Empty => return Ok(Some(KeySet::empty(dims.len()))),
                Narrowed::To(r) => Some(r),
                Narrowed::Same => None,
            };
            let region: &Region = narrowed.as_ref().unwrap_or(region);
            // Within one computation (its fixpoint rounds included) the same
            // parts are chosen every time: the rounds' results are
            // accumulated, which needs one consistent choice.
            let choice = (std::ptr::from_ref(support) as usize, region_fingerprint(&region_parts(region)));
            let chosen: Option<u64> = CHOICES.with(|c| c.borrow().get(&choice).copied());
            let index = |p: &Support| parts.iter().position(|q| std::ptr::eq(q, p)).filter(|i| *i < 64);
            if let Some(mask) = chosen {
                ranked.retain(|(_, p)| index(p).is_some_and(|i| mask & (1 << i) != 0));
            }
            let mut acc: Option<KeySet> = None;
            let mut used = 0u64;
            // What the parts that gave up under the cap would have made
            // (see `KeyFilter::over`), by part.
            let mut known: FxHashMap<usize, (usize, bool)> = FxHashMap::default();
            // (An enclosing intersection trying its parts limits this one.)
            let outer_cap = filter.as_ref().map_or(usize::MAX, |f| f.cap);
            // The predicates narrow the keys as they are listed.
            let mut own = KeyFilter::new(
                (!preds.is_empty()).then(|| PredsHold::new(model, cube, compiled, dims, &preds)),
                outer_cap,
            );
            // First each part is listed only while it stays small, so a part
            // that would list millions of cells is not listed while another
            // lists a few (estimates go by average density: an IT pool read
            // by year and period, spread over every entity and cost center,
            // gave 843,000 cells where the allocation drivers it is
            // multiplied by hold a few thousand); when none stays small,
            // they are listed in full.
            let passes: &[usize] =
                if chosen.is_none() && ranked.len() >= 2 { &[INTERSECT_CAP, usize::MAX] } else { &[usize::MAX] };
            for &cap in passes {
                let cap = cap.min(outer_cap);
                // No part stayed small: one that surely makes no more than
                // any other is listed first, whatever the estimates said.
                // (Units times a total of a lookup cube by item: the total,
                // estimated at 200 cells, made 4 million, one for every
                // combination of the item's cells; the units held 571,000.)
                if cap == usize::MAX && chosen.is_none() && !known.is_empty() {
                    let bound = |p: &Support| index(p).and_then(|i| known.get(&i).copied());
                    let best =
                        ranked.iter().enumerate().filter_map(|(n, (_, p))| bound(p).map(|(most, _)| (most, n))).min();
                    if let Some((most, best)) = best {
                        let sure = ranked
                            .iter()
                            .enumerate()
                            .all(|(n, (_, p))| n == best || matches!(bound(p), Some((least, true)) if least >= most));
                        if sure && best != 0 {
                            let first = ranked.remove(best);
                            ranked.insert(0, first);
                        }
                    }
                }
                // (The first part tried is listed in full whatever the cap:
                // its listing is kept and serves the pass without one.)
                let mut tried = 0usize;
                for (_, p) in &ranked {
                    let probe = cap < usize::MAX && tried > 0;
                    // The most selective part is usually enough; when what
                    // it gives is large, the next one is listed too and the
                    // two intersected.
                    if chosen.is_none()
                        && acc.as_ref().is_some_and(|a| a.len() <= INTERSECT_ABOVE || used.count_ones() >= 2)
                    {
                        break;
                    }
                    let Some(i) = index(p) else {
                        if acc.is_some() {
                            break;
                        }
                        continue;
                    };
                    if used & (1 << i) != 0 {
                        continue;
                    }
                    // A second part is listed only unless a sample of what
                    // the first gave lies mostly inside it too: parts over
                    // the same cells (`['Units'] * ['Price']`) would list
                    // them twice for nothing.
                    if let Some(a) = acc.as_ref() {
                        if !a.boxes().is_empty()
                            || sampled_inside(model, cube, compiled, dims, p, region, a) == Some(true)
                        {
                            break;
                        }
                    }
                    // A part made of this cube's own cells is applied to the
                    // keys listed so far without being listed itself.
                    if let Some(a) = acc.as_mut() {
                        if retain_projected(model, cube, compiled, dims, p, region, depth, a)? {
                            used |= 1 << i;
                            tried += 1;
                            continue;
                        }
                    }
                    // Listing a part that makes at least as many keys as
                    // there are to narrow costs more than it can save.
                    if let (Some(a), Some(&(least, true))) = (acc.as_ref(), known.get(&i)) {
                        if least >= a.len() {
                            continue;
                        }
                    }
                    let (keys, over) = if own.holds.is_none() && filter.is_some() {
                        // The enclosing predicates narrow these keys too.
                        let f = filter.as_deref_mut().expect("filter");
                        let saved = (f.cap, f.probe);
                        (f.cap, f.probe, f.over) = (cap, probe, None);
                        let keys = support_keys_with(model, cube, compiled, dims, p, region, depth, Some(&mut *f));
                        (f.cap, f.probe) = saved;
                        (keys?, f.over.take())
                    } else {
                        (own.cap, own.probe, own.over) = (cap, probe, None);
                        let keys = support_keys_with(model, cube, compiled, dims, p, region, depth, Some(&mut own))?;
                        (keys, own.over.take())
                    };
                    if let (None, Some(over)) = (&keys, over) {
                        known.insert(i, over);
                    }
                    tried += 1;
                    if let Some(keys) = keys {
                        used |= 1 << i;
                        acc = Some(match acc {
                            None => keys,
                            Some(a) => match a.intersection(&keys) {
                                Some(both) => both,
                                None => a,
                            },
                        });
                    }
                }
                if acc.is_some() {
                    break;
                }
            }
            if chosen.is_none() && used != 0 && IN_PROGRESS.with(|f| !f.borrow().is_empty()) {
                CHOICES.with(|c| c.borrow_mut().insert(choice, used));
            }
            match acc {
                Some(mut keys) if !preds.is_empty() => {
                    let mut holds = PredsHold::new(model, cube, compiled, dims, &preds);
                    keys.retain(|k| holds.at(k));
                    Some(keys)
                }
                Some(keys) => Some(keys),
                None if !preds.is_empty() => pred_keys(model, cube, compiled, dims, &preds, region)?,
                None => None,
            }
        }
        Support::Gen(gens) => {
            let delta = delta_mode();
            let mut parts = Vec::with_capacity(gens.len());
            for g in gens {
                match gen_keys(model, cube, compiled, dims, g, region, depth, filter.as_deref_mut())? {
                    Some(keys) => parts.push(keys),
                    // A source that is not bounded adds nothing new.
                    None if delta => {}
                    None => {
                        // (Of several sources: what one would have made
                        // is the least all of them make, not the most.)
                        if let Some(f) = filter.as_deref_mut().filter(|_| gens.len() > 1) {
                            f.over = f.over.filter(|(_, least)| *least);
                        }
                        return Ok(None);
                    }
                }
            }
            Some(KeySet::union_all(dims.len(), parts))
        }
    })
}

/// The cells one source of a statement can make non-zero (`None`: not
/// bounded).
pub(super) fn gen_keys(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    g: &Gen,
    region: &Region,
    depth: u32,
    mut filter: Option<&mut KeyFilter<'_>>,
) -> Result<Option<KeySet>> {
    Ok(Some({
        {
            {
                match g {
                    Gen::Same(subst) => {
                        let mut src_region = region.clone();
                        for (p, id) in subst {
                            src_region[*p] = Some(Arc::new(leaves_of(&dims[*p], *id)));
                        }
                        // Listed under a cap (an intersection trying its
                        // parts): stored cells no rule adds to are counted
                        // first, up to the cap, instead of listed in full
                        // to be dropped (`['Units'] * ['Price']`: the second
                        // part, as large as the first, was listed for nothing).
                        let cap = filter.as_ref().filter(|f| f.probe).map_or(usize::MAX, |f| f.cap);
                        if cap < usize::MAX
                            && rule_free(compiled, dims, &src_region)
                            && stored_exceed(cube, &src_region, cap)
                        {
                            // At most what the stretch of the store holds,
                            // for every element of the positions replaced.
                            let each = subst
                                .iter()
                                .try_fold(1usize, |a, (p, _)| region[*p].as_ref().map(|s| a.saturating_mul(s.len())));
                            if let (Some(f), Some(each)) = (filter.as_deref_mut(), each) {
                                let sorted = sorted_region(&src_region);
                                let held = cube.with_store(|s| {
                                    s.plain().map(|b| b.scan_tasks(1, &sorted).iter().map(|t| t.cells()).sum::<usize>())
                                });
                                f.over = held.map(|n| (n.saturating_mul(each), false));
                            }
                            return Ok(None);
                        }
                        let Some(src) = nonzero_keys(model, cube, Some(compiled), dims, &src_region, depth + 1, false)?
                        else {
                            return Ok(None);
                        };
                        let positions: Vec<usize> = subst.iter().map(|(p, _)| *p).collect();
                        // Source cells lie in the region everywhere else.
                        let Some(mapped) = expand(&src, &positions, region, false, filter) else { return Ok(None) };
                        mapped
                    }
                    Gen::Other { cube: name, args } => {
                        let Ok(other) = model.cube(name) else { return Ok(None) };
                        let Ok(odims) = model.cube_dimensions(other) else { return Ok(None) };
                        let mut src_region: Region = args
                            .iter()
                            .zip(&odims)
                            .map(|(a, od)| match a {
                                DbArg::Lit(n) => match lookup(od, n) {
                                    // A consolidated element is non-zero where its leaves are.
                                    Some(id) => Some(Arc::new(leaves_of(od, id))),
                                    None => Some(Arc::new(FxHashSet::default())),
                                },
                                DbArg::Dim(p) => region[*p].as_ref().map(|s| {
                                    Arc::new(s.iter().filter_map(|e| lookup(od, dims[*p].element_name(*e))).collect())
                                }),
                                DbArg::Map { .. } | DbArg::Any => None,
                            })
                            .collect();
                        // Computed arguments are followed element by element,
                        // unless that leads back to a set being computed with
                        // only those positions shifted (a balance read from the
                        // previous period): the position is then left open, and
                        // the set is the fixpoint over all its elements. Deep
                        // chains of sources are left open too.
                        let computed: Vec<usize> =
                            (0..args.len()).filter(|i| matches!(args[*i], DbArg::Map { .. })).collect();
                        let exact = !computed.is_empty() && depth < MAP_DEPTH && {
                            let parts = region_parts(&src_region);
                            let address = other.instance() as usize;
                            !IN_PROGRESS.with(|p| {
                                p.borrow().iter().any(|f| {
                                    f.key.0 == address
                                        && f.parts.len() == parts.len()
                                        && (0..parts.len()).all(|i| computed.contains(&i) || f.parts[i] == parts[i])
                                })
                            })
                        };
                        let mut maps: Vec<Option<ElementMap>> = (0..args.len()).map(|_| None).collect();
                        if exact {
                            for &i in &computed {
                                let DbArg::Map { pos, expr } = &args[i] else { continue };
                                let map = element_map(
                                    model,
                                    cube,
                                    compiled,
                                    dims,
                                    *pos,
                                    expr,
                                    region[*pos].as_deref(),
                                    &odims[i],
                                );
                                if let Some(m) = &map {
                                    src_region[i] = Some(Arc::new(m.keys().copied().collect()));
                                }
                                maps[i] = map;
                            }
                        }
                        let ocompiled = model.cube_rules(other).map(|r| r.compiled(model, other));
                        let ocomp = ocompiled.as_ref().and_then(|c| c.as_ref().as_ref().ok());
                        let Some(src) = nonzero_keys(model, other, ocomp, &odims, &src_region, depth + 1, false)?
                        else {
                            return Ok(None);
                        };
                        // The text of the source cube counts as its numbers
                        // do: a text looked up from another cube is a value
                        // where that cube has one. (Its numbers alone were
                        // listed, and a row whose one value was such a text
                        // was left out by zero suppression from the cells.)
                        let Some(texts) = source_texts(model, other, ocomp, &odims, &src_region, depth)? else {
                            return Ok(None);
                        };
                        let src = match texts {
                            texts if texts.is_empty() => src,
                            texts => Arc::new(KeySet::union_all(
                                odims.len(),
                                std::iter::once((*src).clone()).chain(texts).collect(),
                            )),
                        };
                        // Map source keys back to this cube's coordinates:
                        // (source position, position here) per argument that
                        // ties them.
                        let mut back: Vec<(usize, usize)> = Vec::new();
                        for (i, a) in args.iter().enumerate() {
                            match a {
                                DbArg::Dim(p) => back.push((i, *p)),
                                DbArg::Map { pos, .. } if maps[i].is_some() => back.push((i, *pos)),
                                _ => {}
                            }
                        }
                        let mapped_positions: Vec<usize> = back.iter().map(|(_, p)| *p).collect();
                        // Elements are matched by name once per source element.
                        let mut names: Vec<FxHashMap<ElementId, Option<ElementId>>> =
                            vec![FxHashMap::default(); back.len()];
                        let mut partial: Vec<ElementId> = Vec::new();
                        const OPEN: ElementId = ElementId::MAX;
                        let mut found: Vec<Vec<ElementId>> = vec![Vec::new(); back.len()];
                        let mut targets: Vec<Vec<ElementId>> = Vec::new();
                        // The common shape (every argument passes a position
                        // through by name, each position once): elements
                        // matched through a table per argument, nothing
                        // allocated per key. A source element several
                        // elements here lead to (one period of a thousand,
                        // in a balance rolled forward) has its keys made
                        // for each of them; it used to send every key of
                        // the set the slow way (115 ms for 2M).
                        let simple = back.iter().enumerate().all(|(n, (_, p))| back[..n].iter().all(|(_, q)| q != p));
                        // Keys made out of turn (see MANY below).
                        let mut extra: Vec<ElementId> = Vec::new();
                        if simple {
                            const UNSEEN: ElementId = ElementId::MAX;
                            const MISSING: ElementId = ElementId::MAX - 1;
                            const MANY: ElementId = ElementId::MAX - 2;
                            // By source element: the element here (computed
                            // arguments from their map, the others by name
                            // as they come up).
                            let mut tables: Vec<Vec<ElementId>> = back
                                .iter()
                                .map(|(i, _)| match &maps[*i] {
                                    Some(m) => {
                                        let mut t = vec![MISSING; odims[*i].id_capacity()];
                                        for (from, to) in m {
                                            if let (Some(slot), Some(first)) = (t.get_mut(*from as usize), to.first()) {
                                                *slot = if to.len() == 1 { *first } else { MANY };
                                            }
                                        }
                                        t
                                    }
                                    None => vec![UNSEEN; odims[*i].id_capacity()],
                                })
                                .collect();
                            // Positions no argument ties: with one element
                            // allowed each, the keys are final as mapped
                            // (membership of the tied positions is checked
                            // here); otherwise they are filled in below.
                            let free: Vec<usize> = (0..dims.len()).filter(|p| !mapped_positions.contains(p)).collect();
                            let single: Option<Vec<ElementId>> = free
                                .iter()
                                .map(|p| {
                                    region[*p].as_ref().filter(|s| s.len() == 1).and_then(|s| s.iter().next().copied())
                                })
                                .collect();
                            let mut t = vec![OPEN; dims.len()];
                            if let Some(values) = &single {
                                for (p, v) in free.iter().zip(values) {
                                    t[*p] = *v;
                                }
                            }
                            let member: Vec<Option<Vec<u64>>> = back
                                .iter()
                                .map(|(_, p)| {
                                    region[*p].as_deref().filter(|_| single.is_some()).map(|set| {
                                        let top = set.iter().copied().max().map_or(0, |m| m as usize + 1);
                                        let mut bits = vec![0u64; top.div_ceil(64)];
                                        for &e in set {
                                            bits[e as usize / 64] |= 1 << (e % 64);
                                        }
                                        bits
                                    })
                                })
                                .collect();
                            partial.reserve(src.len() * dims.len());
                            let allowed = |n: usize, to: ElementId| {
                                member[n].as_ref().is_none_or(|bits| {
                                    bits.get(to as usize / 64).is_some_and(|w| w & (1 << (to % 64)) != 0)
                                })
                            };
                            let mut several: Vec<(usize, &[ElementId])> = Vec::new();
                            let mut turn: Vec<usize> = Vec::new();
                            // Keys made already (by the elements of the tied
                            // positions, packed): a source with more positions
                            // than its arguments tie makes the same key many
                            // times (1M sales cells by product and customer
                            // are 11,000 ledger cells by period and entity,
                            // and were listed and sorted a million strong).
                            // (Only then: a source tied at every position
                            // but those pinned to one element makes each
                            // key once, and a set of a chain's 960,000 keys
                            // per cube doubled its time.)
                            let repeats = (0..odims.len()).any(|i| {
                                !back.iter().any(|(j, _)| *j == i) && src_region[i].as_ref().is_none_or(|s| s.len() > 1)
                            });
                            // (The tied positions packed into 128 bits: 32
                            // bits each up to four, else the bits of each
                            // dimension's ids. Only up to four were noted, and
                            // a balance read across nine dimensions mapped
                            // 6M source keys, sorting what it had made every
                            // so often to drop the repeats: 0.5 s a time.)
                            let shifts: Option<Vec<u32>> = if back.len() <= 4 {
                                Some((0..back.len() as u32).map(|n| 32 * (back.len() as u32 - 1 - n)).collect())
                            } else {
                                let bits: Vec<u32> = back
                                    .iter()
                                    .map(|(_, p)| {
                                        (usize::BITS - dims[*p].id_capacity().saturating_sub(1).leading_zeros()).max(1)
                                    })
                                    .collect();
                                (bits.iter().sum::<u32>() <= 128).then(|| {
                                    let mut at = 0;
                                    bits.iter()
                                        .map(|b| {
                                            let s = at;
                                            at += b;
                                            s
                                        })
                                        .collect()
                                })
                            };
                            let mut made: Option<FxHashSet<u128>> =
                                (repeats && shifts.is_some() && src.len() > 1024).then(FxHashSet::default);
                            let shifts = shifts.unwrap_or_default();
                            // Keys whose free positions are still to be
                            // filled in differ in the tied positions only:
                            // every so often those made so far are reduced
                            // to one of each. (A balance's 5.9M source cells
                            // of 26 periods are 237,000 items: the keys were
                            // all held, 284 MB, to be reduced at the end.)
                            let mut reduce_at = SEED_KEYS * dims.len();
                            // A packed source: a key that is, at the
                            // positions tied, one seen already makes what
                            // that one made, and is passed over before it is
                            // unpacked. (The 6.2M cells of a balance over 26
                            // periods are 237,000 items: 85 ns a key to map
                            // them all, 0.5 s a pass.)
                            let projected = src.projected(back.iter().map(|(i, _)| *i));
                            let mut seen_tied: FxHashSet<u128> = FxHashSet::default();
                            let mut last_tied: Option<u128> = None;
                            'src: for at in 0..src.len() {
                                if let Some((keys, mask)) = projected {
                                    let tied = keys[at] & mask;
                                    if last_tied == Some(tied) || !seen_tied.insert(tied) {
                                        continue 'src;
                                    }
                                    last_tied = Some(tied);
                                }
                                let k = src.key(at);
                                let k: &[ElementId] = &k;
                                if single.is_none() && partial.len() >= reduce_at {
                                    for k in partial.chunks_exact_mut(dims.len().max(1)) {
                                        for p in &free {
                                            k[*p] = 0;
                                        }
                                    }
                                    partial = KeySet::from_flat(dims.len(), std::mem::take(&mut partial)).into_flat();
                                    reduce_at = (partial.len() * 2).max(SEED_KEYS * dims.len());
                                }
                                several.clear();
                                for (n, (i, p)) in back.iter().enumerate() {
                                    let e = k[*i];
                                    let Some(slot) = tables[n].get_mut(e as usize) else { continue 'src };
                                    if *slot == UNSEEN {
                                        *slot = lookup(&dims[*p], odims[*i].element_name(e)).unwrap_or(MISSING);
                                    }
                                    let to = *slot;
                                    if to == MISSING {
                                        continue 'src;
                                    }
                                    if to == MANY {
                                        match maps[*i].as_ref().and_then(|m| m.get(&e)) {
                                            Some(all) => several.push((n, all.as_slice())),
                                            None => continue 'src,
                                        }
                                        continue;
                                    }
                                    if !allowed(n, to) {
                                        continue 'src;
                                    }
                                    t[*p] = to;
                                }
                                if several.is_empty() {
                                    if let Some(made) = made.as_mut() {
                                        if !made.insert(
                                            back.iter()
                                                .zip(&shifts)
                                                .fold(0u128, |a, ((_, p), s)| a | (u128::from(t[*p]) << s)),
                                        ) {
                                            continue;
                                        }
                                    }
                                    partial.extend_from_slice(&t);
                                    continue;
                                }
                                // Every combination of the elements that
                                // lead to this key (they come out of turn:
                                // kept apart where the keys are final).
                                let out = if single.is_some() { &mut extra } else { &mut partial };
                                turn.clear();
                                turn.resize(several.len(), 0);
                                'combinations: loop {
                                    let mut fits = true;
                                    for ((n, all), at) in several.iter().zip(&turn) {
                                        fits &= allowed(*n, all[*at]);
                                        t[back[*n].1] = all[*at];
                                    }
                                    if fits {
                                        out.extend_from_slice(&t);
                                    }
                                    for (at, (_, all)) in turn.iter_mut().zip(&several) {
                                        *at += 1;
                                        if *at < all.len() {
                                            continue 'combinations;
                                        }
                                        *at = 0;
                                    }
                                    break;
                                }
                            }
                            if single.is_some() {
                                let keys = KeySet::from_flat(dims.len(), partial);
                                return Ok(Some(if extra.is_empty() {
                                    keys
                                } else {
                                    keys.union(KeySet::from_flat(dims.len(), extra))
                                }));
                            }
                        }
                        for k in src.iter().filter(|_| !simple) {
                            let k: &[ElementId] = &k;
                            // The elements here that lead to this source key,
                            // per argument.
                            for (n, (i, p)) in back.iter().enumerate() {
                                found[n].clear();
                                match &maps[*i] {
                                    Some(m) => found[n].extend(m.get(&k[*i]).into_iter().flatten()),
                                    None => found[n].extend(
                                        *names[n]
                                            .entry(k[*i])
                                            .or_insert_with(|| lookup(&dims[*p], odims[*i].element_name(k[*i]))),
                                    ),
                                }
                            }
                            // Every combination that agrees where two
                            // arguments tie the same position.
                            targets.clear();
                            targets.push(vec![OPEN; dims.len()]);
                            for (n, (_, p)) in back.iter().enumerate() {
                                if targets.len() == 1 && targets[0][*p] == OPEN && found[n].len() == 1 {
                                    targets[0][*p] = found[n][0];
                                    continue;
                                }
                                let mut next = Vec::new();
                                for t in targets.drain(..) {
                                    if t[*p] != OPEN {
                                        if found[n].contains(&t[*p]) {
                                            next.push(t);
                                        }
                                    } else {
                                        for e in &found[n] {
                                            let mut u = t.clone();
                                            u[*p] = *e;
                                            next.push(u);
                                        }
                                    }
                                }
                                targets = next;
                                if targets.is_empty() {
                                    break;
                                }
                            }
                            for t in &targets {
                                partial.extend_from_slice(t);
                            }
                        }
                        let free: Vec<usize> = (0..dims.len()).filter(|p| !mapped_positions.contains(p)).collect();
                        // A free position the region leaves open (the period a
                        // balance is rolled forward over, past the levels it is
                        // followed exactly) is every leaf of its dimension, where
                        // listing them stays within what a set is widened to:
                        // open is not unbounded. (Left unlisted, a balance over
                        // 40 items of 20,000 had all 480,000 cells evaluated.)
                        let open: Vec<usize> = free.iter().copied().filter(|p| region[*p].is_none()).collect();
                        if open.is_empty() {
                            let Some(mapped) = fill(partial, &free, region, filter) else { return Ok(None) };
                            mapped
                        } else {
                            // (Counted once the free positions are dropped: the
                            // keys of 25 periods of an item are one key here.)
                            for k in partial.chunks_exact_mut(dims.len().max(1)) {
                                for p in &free {
                                    k[*p] = 0;
                                }
                            }
                            let seeded = KeySet::from_flat(dims.len(), partial);
                            let mut widened = region.clone();
                            let mut cells = seeded.len().max(1);
                            for p in open {
                                let leaves: FxHashSet<ElementId> = dims[p]
                                    .hierarchies()
                                    .flat_map(|h| h.members())
                                    .filter(|e| leaf_number(dims, p, *e))
                                    .collect();
                                cells = cells.saturating_mul(leaves.len());
                                if cells > EXPAND_LIMIT {
                                    return Ok(None);
                                }
                                widened[p] = Some(Arc::new(leaves));
                            }
                            // Worth listing only where it leaves most of the
                            // area out: where nearly every item holds a balance
                            // (a few accounts over 2,000 periods) the area's
                            // cells are evaluated as they are, as before.
                            let area = widened.iter().fold(1u128, |n, r| {
                                n.saturating_mul(r.as_ref().map_or(u128::MAX, |s| s.len() as u128))
                            });
                            if (cells as u128).saturating_mul(OPEN_LISTED_SHARE) > area {
                                return Ok(None);
                            }
                            // In a later round of a fixpoint only the seeds this
                            // source has not listed in an earlier round: what
                            // the others give is in the set already, as the
                            // rounds' results are accumulated. (The last round
                            // of a running balance made all of its 6.2M cells
                            // again to find nothing new: 1.6 s of 3.1.) Not
                            // under an intersection or predicates (a filter),
                            // whose other parts may have grown since.
                            let seeded = match filter.is_none().then(|| seen_seeds_key(g, region)).flatten() {
                                Some(key) => SEEN_SEEDS.with(|m| {
                                    let mut m = m.borrow_mut();
                                    match m.get_mut(&key) {
                                        Some(seen) => {
                                            let new = seeded.difference(seen);
                                            seen.absorb(&new);
                                            new
                                        }
                                        None => {
                                            m.insert(key, seeded.clone());
                                            seeded
                                        }
                                    }
                                }),
                                None => seeded,
                            };
                            let Some(mapped) = expand(&seeded, &free, &widened, true, filter) else { return Ok(None) };
                            mapped
                        }
                    }
                    Gen::Bounded(inner) => {
                        match support_keys_with(model, cube, compiled, dims, inner, region, depth, filter)? {
                            Some(keys) => keys,
                            None => return Ok(None),
                        }
                    }
                }
            }
        }
    }))
}

/// The seeds each source of a statement has listed with a position open, in
/// the rounds of a fixpoint so far: by the fixpoint (the innermost frame),
/// the source and its region (see `gen_keys`).
pub(super) type SeenSeedsKey = ((usize, u64, bool), usize, u64);

thread_local! {
    pub(super) static SEEN_SEEDS: std::cell::RefCell<FxHashMap<SeenSeedsKey, KeySet>> =
        std::cell::RefCell::new(FxHashMap::default());
}

/// Where a source's seeds are noted (`None`: not inside a fixpoint, or
/// bringing a set up to date).
pub(super) fn seen_seeds_key(g: &Gen, region: &Region) -> Option<SeenSeedsKey> {
    if delta_mode() {
        return None;
    }
    let frame = IN_PROGRESS.with(|p| p.borrow().last().map(|f| f.key))?;
    Some((frame, std::ptr::from_ref(g) as usize, region_fingerprint(&region_parts(region))))
}

/// Forgets the seeds noted for a fixpoint when it ends, however it ends.
pub(super) struct SeenSeedsGuard(pub(super) (usize, u64, bool));

impl Drop for SeenSeedsGuard {
    fn drop(&mut self) {
        let frame = self.0;
        SEEN_SEEDS.with(|m| m.borrow_mut().retain(|k, _| k.0 != frame));
    }
}

/// Keys with free positions still to fill made before they are reduced to
/// one of each (see `gen_keys`).
pub(super) const SEED_KEYS: usize = 1 << 19;

/// An open position is listed (see `gen_keys`) where the cells listed are at
/// most one in this many of the area's.
pub(super) const OPEN_LISTED_SHARE: u128 = 4;

/// Levels of sources through which computed `DB` arguments are followed
/// element by element.
pub(super) const MAP_DEPTH: u32 = 4;

/// Source elements of a computed `DB` argument, each with the elements of
/// the position it reads that lead to it.
pub(super) type ElementMap = FxHashMap<ElementId, Vec<ElementId>>;

/// Evaluates a `DB` argument that reads one position for every element
/// allowed there (every leaf when the region is open). An element whose
/// name the source dimension lacks leads nowhere; a consolidated source
/// element stands for its leaves. `None` when there are too many elements
/// or the argument cannot be evaluated.
pub(super) fn element_map(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    pos: usize,
    expr: &CExpr,
    allowed: Option<&FxHashSet<ElementId>>,
    source: &Dimension,
) -> Option<ElementMap> {
    let mut domain: Vec<ElementId> = match allowed {
        Some(set) => set.iter().copied().collect(),
        None => dims[pos].hierarchies().flat_map(|h| h.members()).filter(|e| leaf_number(dims, pos, *e)).collect(),
    };
    domain.sort_unstable();
    domain.dedup();
    if domain.len() as u128 > PRED_LIMIT {
        return None;
    }
    stats::bump(|s| s.pred_evals += domain.len() as u64);
    let mut at = vec![0; dims.len()];
    let mut map = ElementMap::default();
    for e in domain {
        at[pos] = e;
        let ctx = Ctx { model, cube, compiled, dims, coords: &at, leaf: false, totals: None };
        let name = eval(&ctx, expr).ok()?.text();
        if let Some(id) = lookup(source, &name) {
            for leaf in leaves_of(source, id) {
                map.entry(leaf).or_default().push(e);
            }
        }
    }
    Some(map)
}

/// Estimated number of cells a support part produces in a region: the size
/// of its source set when that set is kept (see `NZ_LATEST`), otherwise
/// the cells it leaves open times the density of the cube it reads.
pub(super) fn estimated_cells(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    support: &Support,
    region: &Region,
) -> u128 {
    let density = |c: &Cube, d: &[Arc<Dimension>]| -> f64 {
        let capacity = d.iter().fold(1f64, |a, d| a * d.id_capacity().max(1) as f64);
        (c.numeric_len() as f64 / capacity).max(1e-12)
    };
    let scaled = |free: u128, density: f64| -> u128 {
        if free == u128::MAX {
            u128::MAX
        } else {
            (free as f64 * density).ceil() as u128
        }
    };
    match support {
        Support::Gen(gens) if gens.len() == 1 => match &gens[0] {
            Gen::Same(subst) => {
                let mut src_region = region.clone();
                for (p, id) in subst {
                    src_region[*p] = Some(Arc::new(leaves_of(&dims[*p], *id)));
                }
                let slot = (
                    cube.instance() as usize,
                    rules_structure(model, cube, compiled),
                    region_fingerprint(&region_parts(&src_region)),
                    false,
                );
                match NZ_LATEST.read().get(&slot).and_then(|l| l.keys.upgrade()).map(|k| k.len()) {
                    Some(n) => n as u128,
                    None => scaled(free_cells(dims, support, region), density(cube, dims)),
                }
            }
            Gen::Other { cube: name, .. } => {
                match model.cube(name).ok().and_then(|c| model.cube_dims(c).ok().map(|d| (c, d))) {
                    Some((other, odims)) => scaled(free_cells(dims, support, region), density(other, &odims)),
                    None => free_cells(dims, support, region),
                }
            }
            Gen::Bounded(inner) => estimated_cells(model, cube, compiled, dims, inner, region),
        },
        Support::Inter(parts) => {
            parts.iter().map(|p| estimated_cells(model, cube, compiled, dims, p, region)).min().unwrap_or(u128::MAX)
        }
        _ => free_cells(dims, support, region),
    }
}

/// About how many of another cube's cells a part has to list for a region:
/// the cube's cells spread evenly over the elements the region leaves it
/// (`u128::MAX` where that is not known, or the part is not one cube's
/// cells). Tells apart the parts `estimated_cells` cannot.
pub(super) fn listed_cells(model: &Model, dims: &[Arc<Dimension>], support: &Support, region: &Region) -> u128 {
    let Support::Gen(gens) = support else { return u128::MAX };
    let [Gen::Other { cube: name, args }] = gens.as_slice() else { return u128::MAX };
    let Some((other, odims)) = model.cube(name).ok().and_then(|c| model.cube_dims(c).ok().map(|d| (c, d))) else {
        return u128::MAX;
    };
    // Of each of its dimensions, the share the region leaves.
    let mut share = other.numeric_len() as f64;
    for (a, od) in args.iter().zip(odims.iter()) {
        let all = od.id_capacity().max(1) as f64;
        share *= match a {
            DbArg::Lit(_) => 1.0 / all,
            DbArg::Dim(p) | DbArg::Map { pos: p, .. } => {
                region[*p].as_ref().map_or(1.0, |s| (s.len() as f64 / dims[*p].id_capacity().max(1) as f64).min(1.0))
            }
            DbArg::Any => 1.0,
        };
    }
    share.ceil() as u128
}

/// Rough size of what a support part leaves open: the product of the region
/// sizes of the positions it does not pin down (`u128::MAX` when unknown).
pub(super) fn free_cells(dims: &[Arc<Dimension>], support: &Support, region: &Region) -> u128 {
    let size = |p: usize| region[p].as_ref().map_or(u128::MAX, |s| s.len() as u128);
    let product = |positions: &mut dyn Iterator<Item = usize>| positions.fold(1u128, |a, p| a.saturating_mul(size(p)));
    match support {
        Support::Empty | Support::Stored => 1,
        Support::All => u128::MAX,
        Support::Pred { .. } => u128::MAX,
        Support::Inter(parts) => parts.iter().map(|p| free_cells(dims, p, region)).min().unwrap_or(u128::MAX),
        Support::Gen(gens) => gens
            .iter()
            .map(|g| match g {
                Gen::Same(subst) => product(&mut subst.iter().map(|(p, _)| *p)),
                Gen::Other { args, .. } => {
                    let mapped: Vec<usize> = args
                        .iter()
                        .filter_map(|a| match a {
                            DbArg::Dim(p) | DbArg::Map { pos: p, .. } => Some(*p),
                            _ => None,
                        })
                        .collect();
                    product(&mut (0..dims.len()).filter(|p| !mapped.contains(p)))
                }
                Gen::Bounded(inner) => free_cells(dims, inner, region),
            })
            .fold(0u128, u128::saturating_add),
    }
}

/// Whether dimension predicates hold at the cells of a set, one after
/// another. A predicate reads the elements at its positions and nothing
/// else, so one over a single position is worked out once per element and
/// looked up from then on, and one over several once per combination.
/// (Evaluated at every cell, the `IF(DIMIX(...) = 1, ...)` of a balance
/// rolled forward took 170 ms for 2M cells, at each of the two sets a first
/// read makes of them.)
pub(super) struct PredsHold<'a> {
    pub(super) model: &'a Model,
    pub(super) cube: &'a Cube,
    pub(super) compiled: &'a Compiled,
    pub(super) dims: &'a [Arc<Dimension>],
    pub(super) preds: Vec<(&'a [usize], &'a CExpr, PredSeen)>,
    /// What the predicates' parts gave (see `PredParts`).
    pub(super) parts: PredParts,
}

pub(super) enum PredSeen {
    /// By element of the one position: 0 not asked yet, 1 holds, 2 does not.
    One(Vec<u8>),
    /// By the elements of up to four positions, packed 32 bits each.
    Packed(FxHashMap<u128, bool>),
    Several(FxHashMap<Box<[ElementId]>, bool>),
}

impl<'a> PredsHold<'a> {
    pub(super) fn new(
        model: &'a Model,
        cube: &'a Cube,
        compiled: &'a Compiled,
        dims: &'a [Arc<Dimension>],
        preds: &'a [Support],
    ) -> Self {
        let preds = preds
            .iter()
            .filter_map(|p| match p {
                Support::Pred { positions, expr } => {
                    let seen = match positions.as_slice() {
                        [q] => PredSeen::One(vec![0; dims[*q].id_capacity()]),
                        ps if ps.len() <= 4 => PredSeen::Packed(FxHashMap::default()),
                        _ => PredSeen::Several(FxHashMap::default()),
                    };
                    Some((positions.as_slice(), &**expr, seen))
                }
                _ => None,
            })
            .collect();
        PredsHold { model, cube, compiled, dims, preds, parts: PredParts::default() }
    }

    pub(super) fn at(&mut self, key: &[ElementId]) -> bool {
        (0..self.preds.len()).all(|i| self.one(i, key))
    }

    /// For a predicate `x @= !Dim` (either way round) whose `x` does not read
    /// position `listed` (that of `!Dim`): the one element there it holds
    /// at, given the other positions of `key` (`Some(None)`: none). `None`
    /// for other predicates.
    pub(super) fn equal_element(&self, i: usize, listed: usize, key: &[ElementId]) -> Option<Option<ElementId>> {
        let CExpr::Bin(Op::SEq, a, b) = self.preds[i].1 else { return None };
        let other = match (&**a, &**b) {
            (CExpr::DimElem(p), x) | (x, CExpr::DimElem(p)) if *p == listed => x,
            _ => return None,
        };
        let mut reads = Vec::new();
        if !dim_only(other, &mut reads) || reads.contains(&listed) {
            return None;
        }
        let ctx = Ctx {
            model: self.model,
            cube: self.cube,
            compiled: self.compiled,
            dims: self.dims,
            coords: key,
            leaf: false,
            totals: None,
        };
        let name = eval(&ctx, other).ok()?.text();
        Some(lookup(&self.dims[listed], &name))
    }

    /// Whether predicate `i` holds at a key (only its positions are read).
    pub(super) fn one(&mut self, i: usize, key: &[ElementId]) -> bool {
        let (model, cube, compiled, dims) = (self.model, self.cube, self.compiled, self.dims);
        let parts = &mut self.parts;
        let (positions, expr, seen) = &mut self.preds[i];
        let whole = positions.len();
        // An evaluation error does not rule the cell out.
        let mut eval_at = |expr: &CExpr| {
            parts.value(&Ctx { model, cube, compiled, dims, coords: key, leaf: false, totals: None }, expr, whole)
                != Some(0.0)
        };
        match seen {
            PredSeen::One(by) => match by.get_mut(key[positions[0]] as usize) {
                Some(slot) => {
                    if *slot == 0 {
                        *slot = if eval_at(expr) { 1 } else { 2 };
                    }
                    *slot == 1
                }
                None => eval_at(expr),
            },
            PredSeen::Packed(by) => {
                let at = positions.iter().fold(0u128, |t, q| (t << 32) | u128::from(key[*q]));
                *by.entry(at).or_insert_with(|| eval_at(expr))
            }
            PredSeen::Several(by) => {
                let at: Box<[ElementId]> = positions.iter().map(|q| key[*q]).collect();
                *by.entry(at).or_insert_with(|| eval_at(expr))
            }
        }
    }
}

/// Combinations of elements a predicate is asked for before anything is
/// listed (see `narrow_by_preds`).
pub(super) const NARROW_COMBOS: u128 = 256;

/// What dimension predicates leave of a region.
pub(super) enum Narrowed {
    Same,
    /// No cell of the region passes.
    Empty,
    To(Region),
}

/// The region without the elements dimension predicates rule out, for the
/// predicates whose positions hold few elements in it. (A forecast taking
/// the actuals of its closed months, `IF(the year is the forecast's & the
/// month is closed, DB(.., 'Actual', ..), STET)`, listed a year's 300,000
/// actual cells to find, for each year that is not the forecast's, that
/// the condition holds in none of its 12 months: 0.2 s per year and
/// measure.)
pub(super) fn narrow_by_preds(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    preds: &[Support],
    region: &Region,
) -> Narrowed {
    let mut out: Option<Region> = None;
    for p in preds {
        let Support::Pred { positions, expr } = p else { continue };
        let cur = out.as_ref().unwrap_or(region);
        let sets: Option<Vec<Vec<ElementId>>> =
            positions.iter().map(|q| cur[*q].as_ref().map(|s| s.iter().copied().collect())).collect();
        let Some(sets) = sets else { continue };
        let combos = sets.iter().fold(1u128, |a, s| a.saturating_mul(s.len() as u128));
        if combos == 0 || combos > NARROW_COMBOS {
            continue;
        }
        stats::bump(|s| s.pred_evals += combos as u64);
        let mut kept: Vec<FxHashSet<ElementId>> = vec![FxHashSet::default(); positions.len()];
        let mut passed = false;
        let mut coords: Vec<ElementId> = vec![0; dims.len()];
        let mut idx = vec![0usize; positions.len()];
        'combos: loop {
            for (n, q) in positions.iter().enumerate() {
                coords[*q] = sets[n][idx[n]];
            }
            // (An evaluation error does not rule the cells out.)
            if !eval(&Ctx { model, cube, compiled, dims, coords: &coords, leaf: false, totals: None }, expr)
                .is_ok_and(|v| v.num() == 0.0)
            {
                passed = true;
                for (n, q) in positions.iter().enumerate() {
                    kept[n].insert(coords[*q]);
                }
            }
            for d in 0..idx.len() {
                idx[d] += 1;
                if idx[d] < sets[d].len() {
                    continue 'combos;
                }
                idx[d] = 0;
            }
            break;
        }
        if !passed {
            return Narrowed::Empty;
        }
        if kept.iter().zip(&sets).any(|(k, s)| k.len() < s.len()) {
            let mut r = cur.clone();
            for (q, k) in positions.iter().zip(kept) {
                r[*q] = Some(Arc::new(k));
            }
            out = Some(r);
        }
    }
    out.map_or(Narrowed::Same, Narrowed::To)
}

/// Dimension predicates applied while keys are listed (see `expand`): a
/// predicate reading one listed position and positions the source keys
/// fix (`ATTRS('Cost Center', !Cost Center, 'Entity') @= !Entity` with the
/// cost center from the source) narrows that position's elements per
/// source, once per combination of the fixed elements; a predicate reading
/// only fixed positions passes or drops a source key whole; the others are
/// tested per listed key. (Listed first and filtered after, a payroll
/// rule's 46,000 cells became 5.9M, one per entity, at every read.)
pub(super) struct KeyFilter<'a> {
    pub(super) holds: Option<PredsHold<'a>>,
    /// Elements of a listed position allowed by a predicate, by predicate,
    /// listed position and the elements of its fixed positions (packed).
    pub(super) narrowed: FxHashMap<(usize, usize, u128), Arc<Vec<ElementId>>>,
    /// Most keys a listing may make before it gives up (unbounded): an
    /// intersection tries its parts this way first, so a part that would
    /// list millions is not listed while another lists a few.
    pub(super) cap: usize,
    /// Under the cap, sources of stored cells are counted before they are
    /// listed (parts tried after the first: see `stored_exceed`).
    pub(super) probe: bool,
    /// What a listing that gave up under the cap would have made, where
    /// that was known without making it: the number of keys, and whether
    /// it is at least that (`true`) or at most that (`false`). An
    /// intersection none of whose parts stays under the cap lists the one
    /// surely smallest first, and does not list a part surely larger than
    /// what it has.
    pub(super) over: Option<(usize, bool)>,
}

impl<'a> KeyFilter<'a> {
    pub(super) fn new(holds: Option<PredsHold<'a>>, cap: usize) -> Self {
        KeyFilter { holds, narrowed: FxHashMap::default(), cap, probe: false, over: None }
    }
}

/// Cells of a region where dimension predicates hold: single-position
/// predicates restrict their dimension, the others are evaluated over the
/// combinations of their positions; the remaining positions range over the
/// region. `None` when that is too large to list.
pub(super) fn pred_keys(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    preds: &[Support],
    region: &Region,
) -> Result<Option<KeySet>> {
    let t = std::time::Instant::now();
    let r = pred_keys_inner(model, cube, compiled, dims, preds, region);
    stats::bump(|s| s.ns_pred += t.elapsed().as_nanos() as u64);
    r
}

/// What the parts of a dimension predicate gave, by node and the elements
/// of the positions each reads: a predicate over several positions is
/// asked for every combination of their elements, its parts over fewer of
/// them once per combination of theirs. (Whether an employee is active in
/// a month, a hire date against the month's last day, put the month's date
/// together from text for each of 150,000 employee months: 84 dates.)
#[derive(Default)]
pub(super) struct PredParts {
    /// The positions a node reads (`None`: none, or more than four).
    pub(super) positions: FxHashMap<usize, Option<Box<[usize]>>>,
    pub(super) values: FxHashMap<(usize, u128), f64>,
}

impl PredParts {
    /// The predicate's value as a number, as `eval` gives it (logic and
    /// comparisons of numbers taken apart here, the rest evaluated there);
    /// `None` on an evaluation error.
    pub(super) fn value(&mut self, ctx: &Ctx<'_>, e: &CExpr, whole: usize) -> Option<f64> {
        if matches!(e, CExpr::Bin(..) | CExpr::Call(..)) {
            return crate::with_stack(|| self.value_node(ctx, e, whole));
        }
        self.value_node(ctx, e, whole)
    }

    pub(super) fn value_node(&mut self, ctx: &Ctx<'_>, e: &CExpr, whole: usize) -> Option<f64> {
        let truth = |b: bool| f64::from(u8::from(b));
        Some(match e {
            CExpr::Num(n) => *n,
            CExpr::Call(f, args) if f == "IF" && args.len() == 3 => {
                let branch = if self.value(ctx, &args[0], whole)? != 0.0 { &args[1] } else { &args[2] };
                self.value(ctx, branch, whole)?
            }
            CExpr::Not(x) => truth(self.value(ctx, x, whole)? == 0.0),
            CExpr::Bin(Op::And, a, b) => truth(self.value(ctx, a, whole)? != 0.0 && self.value(ctx, b, whole)? != 0.0),
            CExpr::Bin(Op::Or, a, b) => truth(self.value(ctx, a, whole)? != 0.0 || self.value(ctx, b, whole)? != 0.0),
            CExpr::Bin(op @ (Op::Eq | Op::Ne | Op::Lt | Op::Gt | Op::Le | Op::Ge), a, b) => {
                let (l, r) = (self.value(ctx, a, whole)?, self.value(ctx, b, whole)?);
                truth(match op {
                    Op::Eq => l == r,
                    Op::Ne => l != r,
                    Op::Lt => l < r,
                    Op::Gt => l > r,
                    Op::Le => l <= r,
                    _ => l >= r,
                })
            }
            _ => {
                let node = std::ptr::from_ref(e) as usize;
                let positions = self.positions.entry(node).or_insert_with(|| {
                    let mut positions = Vec::new();
                    let known = dim_only(e, &mut positions);
                    positions.sort_unstable();
                    positions.dedup();
                    // (A part over every position of the predicate is asked
                    // once per combination anyway.)
                    (known && !positions.is_empty() && positions.len() <= 4 && positions.len() < whole)
                        .then(|| positions.into_boxed_slice())
                });
                let Some(at) = positions
                    .as_ref()
                    .map(|ps| (node, ps.iter().fold(0u128, |t, p| (t << 32) | u128::from(ctx.coords[*p]))))
                else {
                    return eval(ctx, e).ok().map(|v| v.num());
                };
                if let Some(v) = self.values.get(&at) {
                    return Some(*v);
                }
                let v = eval(ctx, e).ok()?.num();
                if self.values.len() < ELEMENT_VALUES {
                    self.values.insert(at, v);
                }
                v
            }
        })
    }
}

pub(super) fn pred_keys_inner(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    preds: &[Support],
    region: &Region,
) -> Result<Option<KeySet>> {
    let arity = dims.len();
    let sets: Vec<Option<Vec<ElementId>>> =
        region.iter().map(|r| r.as_ref().map(|s| s.iter().copied().collect())).collect();
    // Partial assignments over the positions constrained so far, one after
    // the other in one buffer, `arity` ids each. (A vector per assignment,
    // copied per position it was extended by, took half the time of a
    // payroll condition asked for 151,200 employee months.)
    let mut bound: Vec<usize> = Vec::new();
    let mut partials: Vec<ElementId> = vec![0; arity];
    // Every combination of the elements of `positions` over one assignment,
    // in turn, written into `at`.
    fn combinations(
        at: &mut [ElementId],
        positions: &[usize],
        sets: &[Option<Vec<ElementId>>],
        mut f: impl FnMut(&[ElementId]),
    ) {
        if positions.iter().any(|q| sets[*q].as_ref().is_none_or(Vec::is_empty)) {
            return;
        }
        let mut idx = vec![0usize; positions.len()];
        for (q, _) in positions.iter().zip(&idx) {
            at[*q] = sets[*q].as_ref().expect("checked")[0];
        }
        'combos: loop {
            f(at);
            for (n, q) in positions.iter().enumerate() {
                let opts = sets[*q].as_ref().expect("checked");
                idx[n] += 1;
                if idx[n] < opts.len() {
                    at[*q] = opts[idx[n]];
                    continue 'combos;
                }
                idx[n] = 0;
                at[*q] = opts[0];
            }
            break;
        }
    }
    for p in preds {
        let Support::Pred { positions, expr } = p else { continue };
        if positions.iter().any(|q| sets[*q].is_none()) {
            return Ok(None);
        }
        let new: Vec<usize> = positions.iter().copied().filter(|q| !bound.contains(q)).collect();
        let count = partials.len() / arity.max(1);
        let combos =
            new.iter().fold(count as u128, |a, q| a.saturating_mul(sets[*q].as_ref().map_or(0, Vec::len) as u128));
        if combos > PRED_LIMIT {
            return Ok(None);
        }
        stats::bump(|s| s.pred_evals += combos as u64);
        let mut next: Vec<ElementId> = Vec::new();
        let mut parts = PredParts::default();
        let mut at = vec![0; arity];
        for base in partials.chunks_exact(arity.max(1)) {
            at.copy_from_slice(base);
            combinations(&mut at, &new, &sets, |cand| {
                let ctx = Ctx { model, cube, compiled, dims, coords: cand, leaf: false, totals: None };
                // (An evaluation error does not rule the cell out.)
                if parts.value(&ctx, expr, positions.len()) != Some(0.0) {
                    next.extend_from_slice(cand);
                }
            });
        }
        bound.extend(new);
        partials = next;
        if partials.is_empty() {
            return Ok(Some(KeySet::empty(arity)));
        }
    }
    // Remaining positions range over the region.
    let free: Vec<usize> = (0..arity).filter(|q| !bound.contains(q)).collect();
    let count = partials.len() / arity.max(1);
    let total = free
        .iter()
        .fold(count as u128, |a, q| a.saturating_mul(sets[*q].as_ref().map_or(u128::MAX, |s| s.len() as u128)));
    if total > DENSE_LIMIT {
        return Ok(None);
    }
    for q in &free {
        if sets[*q].is_none() {
            return Ok(None);
        }
    }
    // One position bound at most (a predicate over one dimension): every
    // combination of what is left of each position, listed in key order
    // (the first position fastest), nothing allocated per cell. (A vector
    // per cell and a sort took 141 ms for 2M cells.)
    if bound.len() <= 1 {
        let mut lists: Vec<Vec<ElementId>> = sets.iter().map(|s| s.clone().unwrap_or_default()).collect();
        for q in &bound {
            lists[*q] = partials.chunks_exact(arity.max(1)).map(|c| c[*q]).collect();
        }
        for l in &mut lists {
            l.sort_unstable();
            l.dedup();
        }
        let cells = lists.iter().map(Vec::len).product::<usize>();
        let mut flat: Vec<ElementId> = Vec::with_capacity(cells * arity);
        let mut at = vec![0usize; arity];
        for _ in 0..cells {
            flat.extend(lists.iter().zip(&at).map(|(l, i)| l[*i]));
            for (i, l) in at.iter_mut().zip(&lists) {
                *i += 1;
                if *i < l.len() {
                    break;
                }
                *i = 0;
            }
        }
        let out = KeySet::from_flat(arity, flat);
        stats::bump(|s| s.dense_cells += out.len() as u64);
        return Ok(Some(out));
    }
    let mut flat: Vec<ElementId> = Vec::with_capacity(total as usize * arity);
    let mut at = vec![0; arity];
    for base in partials.chunks_exact(arity.max(1)) {
        at.copy_from_slice(base);
        combinations(&mut at, &free, &sets, |cand| flat.extend_from_slice(cand));
    }
    let out = KeySet::from_flat(arity, flat);
    stats::bump(|s| s.dense_cells += out.len() as u64);
    Ok(Some(out))
}

/// An element, or the leaves beneath it when it is consolidated.
pub(super) fn leaves_of(d: &Dimension, id: ElementId) -> FxHashSet<ElementId> {
    if d.element_type(id).is_leaf() {
        [id].into_iter().collect()
    } else {
        d.leaf_weights(id).iter().map(|(e, _)| *e).collect()
    }
}

/// Replaces the substituted positions of source keys with every allowed
/// target element there. With 'check', keys outside the region are dropped
/// (otherwise the caller knows the other positions lie inside it). With a
/// filter, keys where its predicates do not hold are not listed.
pub(super) fn expand(
    src: &KeySet,
    positions: &[usize],
    region: &Region,
    check: bool,
    filter: Option<&mut KeyFilter<'_>>,
) -> Option<KeySet> {
    // Nothing to expand leads nowhere, whatever the region leaves open. (A
    // depreciation rolled forward reads an approved amount that a version
    // does not have: the period left open by the roll-forward made the
    // empty source unbounded, and every line's every month was evaluated,
    // 400,000 cells that all came to zero.)
    if src.is_empty() {
        return Some(KeySet::empty(region.len()));
    }
    let t = std::time::Instant::now();
    let filtered = filter.is_some();
    let r = expand_inner(src, positions, region, check, filter);
    if stats::tracing() && t.elapsed() > std::time::Duration::from_millis(2) {
        let sizes: Vec<String> =
            region.iter().map(|r| r.as_ref().map_or("*".into(), |s| s.len().to_string())).collect();
        crate::diag!(
            "[expand] {:?} src {} pos {:?} check {} filtered {} out {} region [{}]",
            t.elapsed(),
            src.len(),
            positions,
            check,
            filtered,
            r.as_ref().map_or(-1, |k| k.len() as i64),
            sizes.join(",")
        );
    }
    stats::bump(|s| s.ns_expand += t.elapsed().as_nanos() as u64);
    r
}

/// How a filter's predicate applies to a listing (see `KeyFilter`).
pub(super) enum PredUse {
    /// Reads no listed position: tested once per source key.
    Whole,
    /// Reads one listed position (index into the options) and the fixed
    /// positions: narrows that position's elements.
    Narrow { at: usize, fixed: Vec<usize> },
    /// Tested per listed key.
    Each,
}

pub(super) fn expand_inner(
    src: &KeySet,
    positions: &[usize],
    region: &Region,
    check: bool,
    mut filter: Option<&mut KeyFilter<'_>>,
) -> Option<KeySet> {
    let arity = region.len();
    let mut options: Vec<(usize, Arc<Vec<ElementId>>)> = Vec::new();
    for p in positions {
        options.push((*p, Arc::new(region[*p].as_ref()?.iter().copied().collect())));
    }
    if options.iter().any(|(_, o)| o.is_empty()) {
        return Some(KeySet::empty(arity));
    }
    // Substituted positions take region elements; the others are checked.
    // (Membership as a bitset per checked position: one test per key.)
    let checked: Vec<(usize, Vec<u64>)> = if check {
        (0..arity)
            .filter(|p| !positions.contains(p))
            .filter_map(|p| region[p].as_deref().map(|s| (p, s)))
            .map(|(p, set)| {
                let top = set.iter().copied().max().map_or(0, |m| m as usize + 1);
                let mut bits = vec![0u64; top.div_ceil(64)];
                for &e in set {
                    bits[e as usize / 64] |= 1 << (e % 64);
                }
                (p, bits)
            })
            .collect()
    } else {
        Vec::new()
    };
    let combos = options.iter().fold(1usize, |a, (_, o)| a.saturating_mul(o.len()));
    let uses: Vec<PredUse> = filter.as_ref().and_then(|f| f.holds.as_ref()).map_or_else(Vec::new, |holds| {
        holds
            .preds
            .iter()
            .map(|(ps, _, _)| {
                let listed: Vec<usize> = ps.iter().copied().filter(|p| positions.contains(p)).collect();
                match listed.as_slice() {
                    [] => PredUse::Whole,
                    [l] if ps.len() <= 4 => PredUse::Narrow {
                        at: options.iter().position(|(p, _)| p == l).expect("listed"),
                        fixed: ps.iter().copied().filter(|p| p != l).collect(),
                    },
                    _ => PredUse::Each,
                }
            })
            .collect()
    });
    let narrowing = uses.iter().any(|u| matches!(u, PredUse::Narrow { .. }));
    // More keys than a set is listed with: not bounded this way (the caller
    // takes another part of an intersection, or the area's cells are
    // evaluated in blocks under a time budget). A rule reading another
    // cube's cells by a few of the reading cube's dimensions widens each
    // cell over every element of the others: 2,400 cells of a price list
    // became 10^11 cells of a sales cube, and the space for them was asked
    // for in one allocation (1 TB: the process aborted). Positions a
    // predicate narrows take few of their elements per key: what such a
    // listing makes is counted as it goes instead.
    if !narrowing && src.len().saturating_mul(combos) > EXPAND_LIMIT {
        return None;
    }
    let mut cap = filter.as_ref().map_or(usize::MAX, |f| f.cap);
    if narrowing {
        cap = cap.min(EXPAND_LIMIT);
    }
    // Every combination of every source key that passes the checks: under
    // a cap that is counted before it is made (and said: see
    // `KeyFilter::over`).
    if cap < usize::MAX
        && !narrowing
        && src.len().saturating_mul(combos) > cap
        && filter.as_ref().is_some_and(|f| f.holds.is_none())
    {
        let passing = if checked.is_empty() {
            src.len()
        } else {
            src.iter()
                .filter(|s| {
                    checked
                        .iter()
                        .all(|(p, bits)| bits.get(s[*p] as usize / 64).is_some_and(|w| w & (1 << (s[*p] % 64)) != 0))
                })
                .count()
        };
        // (As the listing below gives up: once more than the cap is made
        // with a source key still to come.)
        if passing > 0 && (passing - 1).saturating_mul(combos) > cap {
            if let Some(f) = filter.as_deref_mut() {
                f.over = Some((passing.saturating_mul(combos), true));
            }
            return None;
        }
    }
    if cap < usize::MAX && src.len() > cap {
        return None;
    }
    if filter.is_none() {
        if let Some(keys) = expand_in_runs(src, &options, &checked, combos) {
            return Some(keys);
        }
    }
    let each: Vec<usize> = (0..uses.len()).filter(|i| matches!(uses[*i], PredUse::Each)).collect();
    // Without narrowing the listing is every combination, so it is sized up front.
    // A packed source whose packing holds the options too: the keys are
    // written packed as they are made. (Written flat, a million addresses
    // of six positions were unpacked, scanned for their largest ids and
    // packed again: 17 ms to 47.)
    let packing = src.packing_with(options.iter().flat_map(|(p, o)| o.iter().map(|e| (*p, *e))));
    // One element at each replaced position, nothing checked and no
    // predicate: each packed key with those positions replaced, without
    // being unpacked.
    if let Some(p) = &packing {
        if combos == 1 && checked.is_empty() && filter.as_ref().is_none_or(|f| f.holds.is_none()) {
            let kept = (0..arity).filter(|q| !options.iter().any(|(o, _)| o == q));
            if let Some((keys, keep)) = src.projected(kept) {
                let placed: u128 = options.iter().map(|(q, o)| p.place(*q, o[0])).sum();
                let out: Vec<u128> = keys.iter().map(|k| (k & keep) | placed).collect();
                return Some(KeySet::from_packed(p.clone(), out));
            }
        }
    }
    let mut packed: Vec<u128> = Vec::new();
    let made = if narrowing { src.len() } else { src.len().saturating_mul(combos) };
    let mut flat: Vec<ElementId> = Vec::new();
    match &packing {
        Some(_) => packed.reserve(made),
        None => flat.reserve(made.saturating_mul(arity)),
    }
    // (Addresses made so far.)
    macro_rules! listed {
        () => {
            if packing.is_some() {
                packed.len()
            } else {
                flat.len() / arity.max(1)
            }
        };
    }
    let mut lists: Vec<Arc<Vec<ElementId>>> = options.iter().map(|(_, o)| o.clone()).collect();
    let mut k = vec![0 as ElementId; arity];
    let mut probe = vec![0 as ElementId; arity];
    let mut idx = vec![0usize; options.len()];
    'keys: for s in src.iter() {
        let s: &[ElementId] = &s;
        if !checked.iter().all(|(p, bits)| bits.get(s[*p] as usize / 64).is_some_and(|w| w & (1 << (s[*p] % 64)) != 0))
        {
            continue;
        }
        k.copy_from_slice(s);
        if listed!() > cap {
            return None;
        }
        if let Some(f) = filter.as_deref_mut().filter(|f| f.holds.is_some()) {
            let holds = f.holds.as_mut().expect("predicates");
            for (l, (_, o)) in lists.iter_mut().zip(&options) {
                if !Arc::ptr_eq(l, o) {
                    *l = o.clone();
                }
            }
            for (i, u) in uses.iter().enumerate() {
                match u {
                    PredUse::Whole => {
                        if !holds.one(i, &k) {
                            continue 'keys;
                        }
                    }
                    PredUse::Narrow { at, fixed } => {
                        // (The listed position too: one predicate may be
                        // narrowed over different positions by different
                        // listings.)
                        let p = options[*at].0;
                        let packed = fixed.iter().fold(0u128, |t, q| (t << 32) | u128::from(k[*q]));
                        let allowed = match f.narrowed.get(&(i, p, packed)) {
                            Some(a) => a.clone(),
                            None => {
                                probe.copy_from_slice(&k);
                                let a: Vec<ElementId> = match holds.equal_element(i, p, &probe) {
                                    // (An equality names its element: looked
                                    // up instead of tested at every one.)
                                    Some(found) => found
                                        .filter(|e| region[p].as_ref().is_some_and(|s| s.contains(e)))
                                        .into_iter()
                                        .collect(),
                                    None => options[*at]
                                        .1
                                        .iter()
                                        .copied()
                                        .filter(|&e| {
                                            probe[p] = e;
                                            holds.one(i, &probe)
                                        })
                                        .collect(),
                                };
                                let a = Arc::new(a);
                                f.narrowed.insert((i, p, packed), a.clone());
                                a
                            }
                        };
                        // (Several predicates on one position: what all allow.)
                        lists[*at] = if Arc::ptr_eq(&lists[*at], &options[*at].1) {
                            allowed
                        } else {
                            Arc::new(lists[*at].iter().copied().filter(|e| allowed.contains(e)).collect())
                        };
                        if lists[*at].is_empty() {
                            continue 'keys;
                        }
                    }
                    PredUse::Each => {}
                }
            }
        }
        // (What this key widens into, counted before it is written: past
        // the cap the listing stops here, not after filling memory up to it.
        // A price widened over every unit, item and partner, 5 billion
        // combinations a key, grew to 1.6 GB before it gave up.)
        if each.is_empty() {
            let n = lists.iter().fold(1usize, |a, l| a.saturating_mul(l.len()));
            if listed!().saturating_add(n) > cap {
                return None;
            }
        }
        idx.iter_mut().for_each(|i| *i = 0);
        loop {
            for ((p, _), (l, i)) in options.iter().zip(lists.iter().zip(&idx)) {
                k[*p] = l[*i];
            }
            if each.is_empty()
                || filter
                    .as_deref_mut()
                    .and_then(|f| f.holds.as_mut())
                    .is_some_and(|h| each.iter().all(|i| h.one(*i, &k)))
            {
                match &packing {
                    Some(p) => packed.push(p.pack(&k).0),
                    None => flat.extend_from_slice(&k),
                }
                // (One key's combinations count too: a price read by item
                // and month, narrowed by a predicate on the item, still
                // widened each key over every unit and partner of a sales
                // cube, and the listing grew to 116 GB.)
                if listed!() > cap {
                    return None;
                }
            }
            let mut d = 0;
            loop {
                if d == options.len() {
                    continue 'keys;
                }
                idx[d] += 1;
                if idx[d] < lists[d].len() {
                    break;
                }
                idx[d] = 0;
                d += 1;
            }
        }
    }
    Some(match packing {
        Some(p) => KeySet::from_packed(p, packed),
        None => KeySet::from_flat(arity, flat),
    })
}

/// Most combinations `expand_in_runs` makes a run apiece.
pub(super) const EXPAND_RUNS: usize = 64;

/// Expands source keys whose substituted positions all hold one element
/// each (seeds: those positions zeroed) as one run per combination of the
/// options: a run is the source keys with those positions replaced, so in
/// key order, and the runs are merged packed. Sorting the listing whole
/// took 0.3 s of the 0.5 s a running balance's 6.2M cells were made in.
/// `None` when the keys are not of that shape or do not pack.
pub(super) fn expand_in_runs(
    src: &KeySet,
    options: &[(usize, Arc<Vec<ElementId>>)],
    checked: &[(usize, Vec<u64>)],
    combos: usize,
) -> Option<KeySet> {
    if !(2..=EXPAND_RUNS).contains(&combos) || src.len() < 4096 || !src.boxes().is_empty() {
        return None;
    }
    let arity = src.iter().next()?.len();
    let first = src.key(0);
    let mut top = vec![0 as ElementId; arity];
    for k in src.iter() {
        let k: &[ElementId] = &k;
        for (t, e) in top.iter_mut().zip(k.iter()) {
            *t = (*t).max(*e);
        }
        if options.iter().any(|(p, _)| k[*p] != first[*p]) {
            return None;
        }
    }
    for (p, o) in options {
        top[*p] = top[*p].max(o.iter().copied().max()?);
    }
    let packing = keyset::Packing::fitting(&top)?;
    let constant: u128 = options.iter().map(|(p, _)| packing.place(*p, first[*p])).sum();
    // Each combination's elements, in their places.
    let mut placed: Vec<u128> = vec![0];
    for (p, o) in options {
        let packing = &packing;
        placed = placed.iter().flat_map(|base| o.iter().map(move |e| base | packing.place(*p, *e))).collect();
    }
    let mut runs: Vec<Vec<u128>> = (0..placed.len()).map(|_| Vec::with_capacity(src.len())).collect();
    for k in src.iter() {
        let k: &[ElementId] = &k;
        if !checked.iter().all(|(p, bits)| bits.get(k[*p] as usize / 64).is_some_and(|w| w & (1 << (k[*p] % 64)) != 0))
        {
            continue;
        }
        let (packed, over) = packing.pack(k);
        if over {
            return None;
        }
        let seed = packed - constant;
        for (run, at) in runs.iter_mut().zip(&placed) {
            run.push(seed | at);
        }
    }
    Some(KeySet::from_sorted_parts(&packing, runs))
}

/// Fills the free positions of partial keys (flat, one per cell) with every
/// allowed element (those a filter's predicates allow).
pub(super) fn fill(
    mut partial: Vec<ElementId>,
    free: &[usize],
    region: &Region,
    filter: Option<&mut KeyFilter<'_>>,
) -> Option<KeySet> {
    let arity = region.len();
    for k in partial.chunks_exact_mut(arity.max(1)) {
        for p in free {
            k[*p] = 0;
        }
    }
    let seeded = KeySet::from_flat(arity, partial);
    expand(&seeded, free, region, true, filter)
}

#[cfg(test)]
pub(super) mod expand_tests {
    use super::*;

    /// What is kept about a cube that was dropped (deleted from a running
    /// database) goes the next time the dropped cubes are seen to, and
    /// what is kept about the others stays.
    #[test]
    fn what_is_kept_about_a_dropped_cube_is_let_go() {
        let (gone, stays) = (usize::MAX - 71, usize::MAX - 72);
        let latest = || Latest { versions: Vec::new(), keys: std::sync::Weak::new(), stale: 0 };
        NZ_LATEST.write().insert((gone, 1, 1, true), latest());
        NZ_LATEST.write().insert((stays, 1, 1, true), latest());
        cube_dropped(gone as u64);
        forget_dropped();
        let held = |cube: usize| NZ_LATEST.read().contains_key(&(cube, 1, 1, true));
        assert!(!held(gone) && held(stays));
        NZ_LATEST.write().remove(&(stays, 1, 1, true));
    }

    /// What is kept about a database's cubes goes as the database is
    /// closed: the caches are the process's, and a closed database's sets
    /// stayed in them until others pushed them out (architecture B6).
    #[test]
    fn what_is_kept_about_a_closed_database_is_let_go() {
        use crate::{Database, DatabaseConfig, ElementType, Op};
        let dir = tempfile::tempdir().unwrap();
        let mut c = DatabaseConfig::in_dir("Gone", dir.path());
        c.storage.sync_mode = crate::config::SyncMode::Never;
        let db = Database::open(c).unwrap();
        db.execute(vec![
            Op::CreateDimension { name: "Quay".into() },
            Op::AddElement {
                dimension: "Quay".into(),
                hierarchy: String::new(),
                name: "q1".into(),
                element_type: ElementType::Numeric,
            },
            Op::CreateDimension { name: "Reading".into() },
            Op::AddElement {
                dimension: "Reading".into(),
                hierarchy: String::new(),
                name: "depth".into(),
                element_type: ElementType::Numeric,
            },
            Op::CreateCube { name: "Soundings".into(), dimensions: vec!["Quay".into(), "Reading".into()] },
        ])
        .unwrap();
        let cube = db.model().cube("Soundings").unwrap().instance() as usize;
        let other = usize::MAX - 73;
        let latest = || Latest { versions: Vec::new(), keys: std::sync::Weak::new(), stale: 0 };
        NZ_LATEST.write().insert((cube, 1, 1, true), latest());
        NZ_LATEST.write().insert((other, 1, 1, true), latest());
        let held = |cube: usize| NZ_LATEST.read().contains_key(&(cube, 1, 1, true));
        assert!(held(cube) && held(other));
        drop(db);
        assert!(!held(cube) && held(other));
        NZ_LATEST.write().remove(&(other, 1, 1, true));
    }

    /// The statement sets go by use too, within their number and their
    /// bytes; what is kept about a cube goes when it is forgotten.
    #[test]
    fn kept_sets_go_by_use_and_with_their_cube() {
        let key = |cube: usize, region: u64| NzKey { cube, generation: 1, stamp: 1, region, dense: true };
        let set = || Some(Arc::new(KeySet::from_flat(2, (0..2000).collect())));
        let each = set().unwrap().bytes();
        let mut kept = KeptSets::default();
        for region in 0..8 {
            kept.insert(key(1, region), set(), 8, each * 100);
        }
        assert!(kept.get(&key(1, 0)).is_some());
        // A ninth: the number is the limit, a quarter of the sets go.
        kept.insert(key(2, 8), set(), 8, each * 100);
        assert_eq!((kept.len(), kept.bytes()), (6, each * 6));
        let left: Vec<u64> = (0..9).filter(|r| kept.get(&key(if *r == 8 { 2 } else { 1 }, *r)).is_some()).collect();
        assert_eq!(left, [0, 4, 5, 6, 7, 8]);
        // By bytes: room for four, so three stay beside the new one at most.
        kept.insert(key(2, 9), set(), 8, each * 4);
        assert!(kept.len() <= 4 && kept.bytes() == each * kept.len());
        assert!(kept.get(&key(2, 9)).is_some());
        kept.forget(&[2usize].into_iter().collect());
        assert!(kept.get(&key(2, 9)).is_none() && kept.bytes() == each * kept.len());
    }

    /// Kept sets asked for under the cache's shared lock, by many at once,
    /// beside sets being kept: each is given the set kept for its key, and
    /// the sets asked for all along stay while the ones nobody asks for go
    /// (asking moves no clock, it marks the set with the clock as it is).
    #[test]
    fn kept_sets_asked_for_by_many_beside_sets_kept() {
        let key = |cube: usize, region: u64| NzKey { cube, generation: 1, stamp: 1, region, dense: true };
        let set = |n: u32| Some(Arc::new(KeySet::from_flat(2, (n..n + 2000).collect())));
        let each = set(0).unwrap().bytes();
        let kept = parking_lot::RwLock::new(KeptSets::default());
        let asked: Vec<_> = (0..4u64).map(|r| (key(1, r), set(r as u32 * 10))).collect();
        for (k, s) in &asked {
            kept.write().insert(k.clone(), s.clone(), 16, each * 100);
        }
        let stop = std::sync::atomic::AtomicBool::new(false);
        let rounds: Vec<AtomicU64> = (0..4).map(|_| AtomicU64::new(0)).collect();
        // (1: a set asked for all along was let go; 2: another key's set.)
        let wrong = AtomicU64::new(0);
        std::thread::scope(|sc| {
            for mine in &rounds {
                let (kept, asked, stop, wrong) = (&kept, &asked, &stop, &wrong);
                sc.spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        for (k, s) in asked {
                            match kept.read().get(k) {
                                Some(got) if Arc::ptr_eq(got.as_ref().unwrap(), s.as_ref().unwrap()) => {}
                                Some(_) => wrong.store(2, Ordering::Relaxed),
                                None => wrong.store(1, Ordering::Relaxed),
                            }
                        }
                        mine.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            // Sets nobody asks for, many times what is kept at once; each
            // asker asks for all of its sets between a few of them.
            for region in 100..600u64 {
                kept.write().insert(key(2, region), set(region as u32), 16, each * 100);
                if region % 4 == 0 {
                    let was: Vec<u64> = rounds.iter().map(|r| r.load(Ordering::Relaxed)).collect();
                    while rounds.iter().zip(&was).any(|(r, w)| r.load(Ordering::Relaxed) < w + 2) {
                        std::thread::yield_now();
                    }
                }
            }
            stop.store(true, Ordering::Relaxed);
        });
        assert_eq!(wrong.load(Ordering::Relaxed), 0);
        let kept = kept.into_inner();
        assert!(kept.len() <= 16 && kept.bytes() == each * kept.len());
        assert!(asked.iter().all(|(k, _)| kept.get(k).is_some()));
    }

    /// Past its budget the cache lets go of the sets asked for longest
    /// ago, and counts its bytes as they come and go.
    #[test]
    fn the_sets_asked_for_longest_ago_go_first() {
        let key = |region: u64| NzKey { cube: 1, generation: 1, stamp: 1, region, dense: false };
        let set = || Some(Arc::new(KeySet::from_flat(2, (0..2000).collect())));
        let each = set().unwrap().bytes();
        assert!(each > 0);
        let mut cache = NzCache::default();
        for region in 0..8 {
            cache.insert_within(key(region), set(), each * 8);
        }
        assert_eq!((cache.len(), cache.bytes()), (8, each * 8));
        // The first three are asked for again; a ninth set is one too many.
        for region in 0..3 {
            assert!(cache.get(&key(region)).is_some());
        }
        cache.insert_within(key(8), set(), each * 8);
        // (Down to three quarters of the budget: six sets.)
        assert_eq!((cache.len(), cache.bytes()), (6, each * 6));
        let kept: Vec<u64> = (0..9).filter(|r| cache.get(&key(*r)).is_some()).collect();
        assert_eq!(kept, [0, 1, 2, 6, 7, 8]);
        // A set kept again under its key is counted once.
        cache.insert_within(key(8), set(), each * 8);
        assert_eq!((cache.len(), cache.bytes()), (6, each * 6));
    }

    fn set(n: u32) -> Option<Arc<FxHashSet<ElementId>>> {
        Some(Arc::new((0..n).collect()))
    }

    /// Cells widened over other positions: listed while they are few
    /// enough, refused (not bounded this way) past the limit instead of
    /// asking for the space of all of them at once.
    #[test]
    fn widening_a_set_stops_at_its_limit() {
        // Two cells of position 0, widened over positions 1 and 2.
        let src = KeySet::from_flat(3, vec![1, 0, 0, 2, 0, 0]);
        let small: Region = vec![set(3), set(10), set(20)];
        let out = expand(&src, &[1, 2], &small, false, None).expect("400 cells");
        assert_eq!(out.len(), 2 * 10 * 20);
        // 2 x 6,000 x 6,000 = 72M cells: past the limit.
        let large: Region = vec![set(3), set(6_000), set(6_000)];
        assert!(expand(&src, &[1, 2], &large, false, None).is_none());
        // Filling free positions goes the same way.
        assert!(fill(vec![1, 0, 0, 2, 0, 0], &[1, 2], &large, None).is_none());
        assert_eq!(fill(vec![1, 0, 0, 2, 0, 0], &[1, 2], &small, None).map(|k| k.len()), Some(400));
    }

    /// A set kept packed is widened to the cells a plain listing of its
    /// addresses gives: with one element at the replaced position (the
    /// packed keys changed in place) and with several and a position
    /// checked (written packed as they are made).
    #[test]
    fn widening_a_packed_set_lists_what_the_plain_listing_does() {
        let arity = 7usize;
        let mut flat = Vec::new();
        for n in 0..60_000u32 {
            for p in 0..arity as u32 {
                flat.push((n.wrapping_mul(2_654_435_761) >> (3 * p)) % (9 + 6 * p));
            }
        }
        let src = KeySet::from_flat(arity, flat);
        // (Packed: a third of what its ids take flat, or less.)
        assert!(src.len() >= 1 << 15 && src.bytes() <= src.len() * arity * 4 * 2 / 3, "{} {}", src.len(), src.bytes());
        let plain = |options: &[ElementId], even: bool| {
            let mut out = Vec::new();
            for k in src.iter().filter(|k| !even || k[0] % 2 == 0) {
                for e in options {
                    let mut k = k.to_vec();
                    k[1] = *e;
                    out.extend(k);
                }
            }
            KeySet::from_flat(arity, out)
        };
        let mut region: Region = (0..arity).map(|p| set(9 + 6 * p as u32)).collect();
        // One element, nothing checked.
        region[1] = Some(Arc::new([4].into_iter().collect()));
        let one = expand(&src, &[1], &region, false, None).expect("listed");
        assert_eq!(one, plain(&[4], false));
        // Three elements (one beyond what the source holds there), position
        // 0 checked.
        region[1] = Some(Arc::new([2, 11, 14].into_iter().collect()));
        region[0] = Some(Arc::new((0..9).filter(|e| e % 2 == 0).collect()));
        let three = expand(&src, &[1], &region, true, None).expect("listed");
        assert_eq!(three, plain(&[2, 11, 14], true));
    }

    /// Seeds widened as merged runs give the cells the plain listing does,
    /// in key order, with the positions it checks checked, over four
    /// positions (32 bits each) and over more (packed by their ids).
    #[test]
    fn widening_in_runs_lists_what_the_plain_listing_does() {
        for arity in [4usize, 7] {
            // Seeds: position 1 left at 0 (to be widened), the others by a
            // fixed scramble, several thousand of them.
            let mut flat = Vec::new();
            for n in 0..9_000u32 {
                let mut k = vec![0; arity];
                for (p, e) in k.iter_mut().enumerate() {
                    *e = if p == 1 { 0 } else { (n.wrapping_mul(2_654_435_761) >> (3 * p)) % (13 + 11 * p as u32) };
                }
                flat.extend(k);
            }
            let src = KeySet::from_flat(arity, flat);
            assert!(src.len() > 4096, "{}", src.len());
            let mut region: Region = (0..arity).map(|p| set(13 + 11 * p as u32)).collect();
            region[1] = Some(Arc::new([3, 9, 30].into_iter().collect()));
            // Position 0 is checked: every other element.
            region[0] = Some(Arc::new((0..13).filter(|e| e % 2 == 0).collect()));
            let options: Vec<(usize, Arc<Vec<ElementId>>)> = vec![(1, Arc::new(vec![3, 9, 30]))];
            let checked: Vec<(usize, Vec<u64>)> = vec![(0, vec![0b1_0101_0101_0101])];
            let runs = expand_in_runs(&src, &options, &checked, 3).expect("in runs");
            let mut plain = Vec::new();
            for k in src.iter().filter(|k| k[0] % 2 == 0) {
                for e in [3, 9, 30] {
                    let mut k = k.to_vec();
                    k[1] = e;
                    plain.extend(k);
                }
            }
            assert_eq!(runs.flat(), KeySet::from_flat(arity, plain).flat(), "arity {arity}");
            // And through \`expand\`, which takes the runs.
            assert_eq!(expand(&src, &[1], &region, true, None).expect("listed").flat(), runs.flat());
        }
    }
}
