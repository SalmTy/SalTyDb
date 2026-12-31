//! The question of `undefined` asked of the cells: whether a leaf of a
//! total rests on a cell without a value.

use super::*;

/// The leaves asked about: those under a cell, or those at some elements
/// of each position.
pub(in crate::rules) enum Under<'a> {
    Total(&'a [ElementId]),
    Leaves(&'a Region),
}

/// Set apart from the keys the cells that can hold something are kept by.
pub(in crate::rules) const DOUBT_KEYS: u64 = 0xD0B7_5EED_71C3_9A4F;

/// Most leaves gone through for one total: past it, it is not told, and
/// the total is taken to rest on such a cell.
const MOST_LEAVES: u128 = 1 << 22;

/// Leaves gone through at a time.
const BLOCK: usize = 1 << 12;

/// Answers kept, and the last ones to bring up to date.
const ANSWERS_KEPT: usize = 1 << 16;

/// What was asked: of which cube, at which state of what its rules read,
/// under which cell (or at which elements), and of which statements.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(in crate::rules) struct Asked {
    cube: u64,
    /// The rules' structure and the versions of what they read
    /// (`rules_stamp`), or the structure alone (of a `Last`).
    state: u64,
    under: Box<[ElementId]>,
    leaves: u64,
    /// Those that show it too.
    all: bool,
}

/// An answer as it was, to be brought up to date.
#[derive(Clone)]
struct Last {
    version: u64,
    deps: Arc<[u64]>,
    /// A leaf that rested on a cell without a value (`None`: none did).
    found: Option<Box<[ElementId]>>,
}

static ANSWERS: std::sync::LazyLock<crate::striped::Striped<FxHashMap<Asked, bool>>> =
    std::sync::LazyLock::new(Default::default);
static LAST: std::sync::LazyLock<crate::striped::Striped<FxHashMap<Asked, Last>>> =
    std::sync::LazyLock::new(Default::default);

thread_local! {
    /// While the cells that can lead to one without a value are listed:
    /// what the statements can do (see `doubtful_keys`).
    pub(in crate::rules) static FOLLOWED: std::cell::RefCell<Option<Arc<Doubts>>> = const { std::cell::RefCell::new(None) };
    /// The totals being asked about on this thread.
    pub(in crate::rules) static ASKING: std::cell::RefCell<Vec<Asked>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(in crate::rules) fn doubts_followed() -> Option<Arc<Doubts>> {
    FOLLOWED.with(|f| f.borrow().clone())
}

pub(in crate::rules) fn doubting() -> bool {
    FOLLOWED.with(|f| f.borrow().is_some())
}

/// Takes a total off those being asked about.
struct Answered;

impl Answered {
    fn asking(asked: Asked) -> Answered {
        ASKING.with(|a| a.borrow_mut().push(asked));
        Answered
    }
}

/// Runs `f` as while a total is asked about.
#[cfg(test)]
pub(in crate::rules) fn asking<R>(f: impl FnOnce() -> R) -> R {
    let _answered = Answered::asking(Asked { cube: 7, state: 0, under: Box::from([1, 2]), leaves: 0, all: false });
    f()
}

impl Drop for Answered {
    fn drop(&mut self) {
        ASKING.with(|a| a.borrow_mut().pop());
    }
}

fn keep<V>(kept: &crate::striped::Striped<FxHashMap<Asked, V>>, asked: Asked, v: V) {
    let share = crate::striped::share(ANSWERS_KEPT);
    kept.write(&asked.under.clone(), |m| {
        if m.len() >= share {
            m.clear();
        }
        m.insert(asked, v);
    });
}

/// Whether a leaf under a total rests on a cell without a value that the
/// total's value may not show; with `all`, whether one does at all, shown
/// or not (of a figure that passes over them: the largest, how many).
pub(in crate::rules) fn rests_beneath(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    under: Under<'_>,
    all: bool,
) -> Result<bool> {
    let (room, piece) = compiled.stack_room();
    crate::with_stack_of(room, piece, || rests(model, cube, compiled, dims, under, all))
}

fn rests(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    under: Under<'_>,
    all: bool,
) -> Result<bool> {
    let doubts = doubts(model, cube, compiled);
    // (Rules that may read any cube: nothing is known of them.)
    let doubted = |i: usize| match doubts.as_ref().and_then(|d| d.of(cube)) {
        Some(d) => d[i].hides || all && d[i].gives,
        None => true,
    };
    let of_leaves = |s: &CStmt| matches!(s.qualifier, Qualifier::Any | Qualifier::Leaf);
    let mut statements: Vec<usize> =
        (0..compiled.statements.len()).filter(|i| of_leaves(&compiled.statements[*i]) && doubted(*i)).collect();
    if statements.is_empty() {
        return Ok(false);
    }
    // (By the leaves of each position: most statements of a cube are of
    // other cells.)
    statements.retain(|i| {
        compiled.statements[*i].area.iter().all(|(p, ids)| match &under {
            Under::Total(t) => {
                let leaves = dims[*p].leaf_weights(t[*p]);
                ids.iter().any(|e| leaves.weight_of(*e).is_some())
            }
            Under::Leaves(r) => r[*p].as_ref().is_none_or(|r| ids.iter().any(|e| r.contains(e))),
        })
    });
    if statements.is_empty() {
        return Ok(false);
    }
    let mut asked = Asked { cube: cube.instance(), state: 0, under: Box::default(), leaves: 0, all };
    match &under {
        Under::Total(t) => asked.under = (*t).into(),
        Under::Leaves(r) => asked.leaves = region_fingerprint(&region_parts(r)),
    }
    let stamp = rules_stamp(model, cube, compiled);
    if let Some(stamp) = stamp {
        asked.state = stamp;
        if let Some(Some(known)) = ANSWERS.read(&asked.under, |m| m.get(&asked).copied()) {
            return Ok(known);
        }
    }
    // Asked about while it is being answered: it leads back to itself.
    if ASKING
        .with(|a| a.borrow().iter().any(|x| x.under == asked.under && x.leaves == asked.leaves && x.cube == asked.cube))
    {
        return Ok(true);
    }
    let _answered = Answered::asking(asked.clone());
    stats::bump(|s| s.undefined_asked += 1);
    let region: Region = match under {
        Under::Total(t) => {
            dims.iter().zip(t).map(|(d, e)| Some(Arc::new(d.leaf_weights(*e).ids().collect()))).collect()
        }
        Under::Leaves(r) => r.clone(),
    };
    let walk = Walk { model, cube, compiled, dims };
    let work = || -> Result<bool> {
        let last = Asked { state: rules_structure(model, cube, compiled), ..asked.clone() };
        let (version, deps) = (cube.read_version(), dependency_versions(model, cube, compiled));
        // (Not of cells of a transaction's or a sandbox's own.)
        let lasting = stamp.is_some()
            && reads_here(model, cube, Some(compiled))
            && !std::iter::once(&version).chain(&deps).any(|v| *v >= crate::cube::PRIVATE_VERSIONS_FROM);
        let known = lasting.then(|| LAST.read(&last.under, |m| m.get(&last).cloned())).flatten().flatten();
        let found = match known.map(|k| walk.since(&k, &region, version, &deps)).transpose()?.flatten() {
            Some(found) => found,
            None => walk.all(doubts.as_ref(), &statements, &region)?,
        };
        let rests = found != Found::None;
        if let Some(found) = found.leaf().filter(|_| lasting && rules_stamp(model, cube, compiled) == stamp) {
            keep(&LAST, last, Last { version, deps: deps.into(), found });
        }
        Ok(rests)
    };
    // (What is met on the way is this question's own.)
    let (undefined, untold) = rests_from();
    let rests = work();
    UNDEFINED.with(|n| n.set(undefined));
    UNTOLD.with(|n| n.set(untold));
    let rests = rests?;
    if stamp.is_some() && rules_stamp(model, cube, compiled) == stamp {
        keep(&ANSWERS, asked, rests);
    }
    Ok(rests)
}

/// What going through leaves found.
#[derive(PartialEq, Eq)]
enum Found {
    None,
    /// A leaf that rests on a cell without a value.
    At(Box<[ElementId]>),
    /// Too many leaves to go through: it is not told.
    TooMany,
}

impl Found {
    /// The leaf found, if any (`None`: it was not told).
    fn leaf(self) -> Option<Option<Box<[ElementId]>>> {
        match self {
            Found::None => Some(None),
            Found::At(k) => Some(Some(k)),
            Found::TooMany => None,
        }
    }
}

struct Walk<'a> {
    model: &'a Model,
    cube: &'a Cube,
    compiled: &'a Compiled,
    dims: &'a [Arc<Dimension>],
}

impl Walk<'_> {
    /// Whether a leaf has no value or rests on a cell without one.
    fn rests(&self, k: &[ElementId]) -> Result<bool> {
        stats::bump(|s| s.undefined_leaves += 1);
        let before = UNDEFINED.with(Cell::get);
        match for_a_right(|| read(self.model, self.cube, self.compiled, self.dims, k)) {
            Err(Error::Cancelled) => Err(Error::Cancelled),
            // (One whose rule fails has none.)
            Err(_) => Ok(true),
            Ok((CellValue::Number(n), _)) if !n.is_finite() => Ok(true),
            Ok(_) => Ok(UNDEFINED.with(Cell::get) != before),
        }
    }

    /// The first of a block of leaves that does.
    fn block(&self, keys: &[&[ElementId]]) -> Result<Found> {
        crate::cancel::check()?;
        let through = || -> Result<Found> {
            for k in keys {
                // (While the cells of other nodes are only noted, all of
                // them are.)
                if self.rests(k)? && !collecting() {
                    return Ok(Found::At((*k).into()));
                }
            }
            Ok(Found::None)
        };
        let elsewhere = routed(|r| match r {
            Some(r) if reaches_remote(r, self.model, self.cube, self.compiled) => {
                let ask = || prefetch_remote(r, self.model, self.compiled, through);
                Some(if remembering() { ask() } else { with_remote_memo(ask) })
            }
            _ => None,
        });
        elsewhere.unwrap_or_else(through)
    }

    fn set(&self, keys: &KeySet) -> Result<Found> {
        let mut found = Found::None;
        let mut flat: Vec<ElementId> = Vec::new();
        let arity = self.dims.len();
        let give = |flat: &mut Vec<ElementId>, found: &mut Found| -> Result<()> {
            if *found == Found::None && !flat.is_empty() {
                *found = self.block(&flat.chunks_exact(arity).collect::<Vec<_>>())?;
            }
            flat.clear();
            Ok(())
        };
        for k in keys.iter() {
            flat.extend_from_slice(&k);
            if flat.len() >= BLOCK * arity {
                give(&mut flat, &mut found)?;
                if found != Found::None {
                    return Ok(found);
                }
            }
        }
        give(&mut flat, &mut found)?;
        Ok(found)
    }

    /// Every leaf of the region that the statements may give, as far as it
    /// can lead to a cell without a value.
    fn all(&self, doubts: Option<&Arc<Doubts>>, statements: &[usize], region: &Region) -> Result<Found> {
        let _evaluation = evaluation();
        let mut listed = Vec::new();
        let mut whole = Vec::new();
        for &i in statements {
            let s = &self.compiled.statements[i];
            let Some(area) = area_in(s, self.dims, region) else { continue };
            let doubt = doubts.and_then(|d| d.of(self.cube)).map(|d| &d[i]);
            let keys = match (doubt, doubts) {
                (Some(d), Some(doubts)) => crate::scoped(&FOR_A_RIGHT, false, || {
                    crate::scoped_ref(&FOLLOWED, Some(doubts.clone()), || {
                        leads(self.model, self.cube, self.compiled, self.dims, d, &area, 0)
                    })
                })?,
                _ => None,
            };
            match keys {
                Some(keys) => listed.push(keys),
                None => whole.push((s.line, area)),
            }
        }
        let listed = KeySet::union_all(self.dims.len(), listed);
        // (Those that differ only where no rule looks are one.)
        let whole: Vec<(usize, Region)> =
            whole.into_iter().map(|(line, area)| (line, self.told_apart(&area))).collect();
        let cells = |r: &Region| r.iter().flatten().fold(1u128, |n, s| n.saturating_mul(s.len() as u128));
        let most = whole.iter().fold(listed.cells(), |n, (_, r)| n.saturating_add(cells(r)));
        if most > MOST_LEAVES {
            return Ok(Found::TooMany);
        }
        let mut found = self.set(&listed)?;
        for (line, r) in &whole {
            if found != Found::None {
                break;
            }
            let sets = r.iter().flatten().map(|s| {
                let mut ids: Vec<ElementId> = s.iter().copied().collect();
                ids.sort_unstable();
                ids
            });
            KeySet::dense(sets.collect(), *line).for_each_box_block(BLOCK, |keys| {
                if found == Found::None {
                    found = self.set(keys)?;
                }
                Ok(())
            })?;
        }
        Ok(found)
    }

    /// The region with one element at each position none of the statements
    /// for its leaves looks at.
    fn told_apart(&self, region: &Region) -> Region {
        let mut looks = vec![false; self.dims.len()];
        for i in self.compiled.overlapping(region) {
            let s = &self.compiled.statements[i as usize];
            if matches!(s.qualifier, Qualifier::Any | Qualifier::Leaf) {
                s.area.iter().for_each(|(p, _)| looks[*p] = true);
                looked_at(&s.expr, &mut looks);
            }
        }
        let one = |s: &FxHashSet<ElementId>| s.iter().min().copied().into_iter().collect::<FxHashSet<_>>();
        let each = region.iter().zip(looks);
        each.map(|(r, looks)| if looks { r.clone() } else { r.as_deref().map(|r| Arc::new(one(r))) }).collect()
    }

    /// The answer brought up to date from the cells written since it was
    /// given: the leaves they lead to are gone through (or, where a leaf
    /// rested on a cell without a value, that one). `None`: from the
    /// beginning.
    fn since(&self, last: &Last, region: &Region, version: u64, deps: &[u64]) -> Result<Option<Found>> {
        let _evaluation = evaluation();
        if let Some(k) = &last.found {
            return Ok(self.rests(k)?.then(|| Found::At(k.clone())));
        }
        let Some(reach) = reach(self.model, self.cube, self.compiled) else { return Ok(None) };
        if last.deps.len() != deps.len() || reach.cubes.len() != deps.len() {
            return Ok(None);
        }
        let others = reach.cubes.iter().map(|n| self.model.cube(n).ok().map(|c| &**c));
        let states = std::iter::once((Some(self.cube), last.version, version))
            .chain(others.zip(last.deps.iter().zip(deps)).map(|(c, (was, is))| (c, *was, *is)));
        let mut changed: FxHashMap<usize, Arc<KeySet>> = FxHashMap::default();
        for (c, was, is) in states.filter(|(_, was, is)| was != is) {
            let Some(c) = c else { return Ok(None) };
            let Some((cells, _)) = changes_between(c, was, is, c.dimensions().len()) else { return Ok(None) };
            changed.insert(c.instance() as usize, Arc::new(cells));
        }
        if changed.is_empty() {
            return Ok(Some(Found::None));
        }
        let budget = Budget::for_cells(LATEST_LEAVES as usize);
        let (leaves, failed) = crate::scoped(&FOR_A_RIGHT, false, || {
            in_delta(changed, true, &budget, || {
                nonzero_keys(self.model, self.cube, Some(self.compiled), self.dims, region, 0, true)
            })
        });
        let Some(leaves) = leaves? else { return Ok(None) };
        if failed || !leaves.boxes().is_empty() || leaves.cells() > LATEST_LEAVES {
            return Ok(None);
        }
        self.set(&leaves).map(Some)
    }
}

/// Marks the positions of its cell an expression looks at.
fn looked_at(e: &CExpr, looks: &mut [bool]) {
    e.any(&mut |e| {
        match e {
            CExpr::DimElem(p) | CExpr::PerElement(_, p, _) => looks[*p] = true,
            CExpr::Cell(subst, _) => {
                (0..looks.len()).filter(|p| subst.iter().all(|(q, _)| q != p)).for_each(|p| looks[p] = true);
            }
            CExpr::ConsolidateChildren(_) => looks.fill(true),
            _ => {}
        }
        false
    });
}

/// The part of a region a statement's area holds (`None`: none of it).
fn area_in(s: &CStmt, dims: &[Arc<Dimension>], region: &Region) -> Option<Region> {
    let mut out = region.clone();
    for (p, ids) in &s.area {
        let held: FxHashSet<ElementId> = match &region[*p] {
            Some(r) => ids.iter().copied().filter(|e| r.contains(e)).collect(),
            None => ids.iter().copied().filter(|e| dims[*p].element_type(*e).is_leaf()).collect(),
        };
        if held.is_empty() {
            return None;
        }
        out[*p] = Some(Arc::new(held));
    }
    Some(out)
}

/// The leaves of a statement, in a part of its area, that can read a cell
/// without a value or one that rests on one. `None`: they cannot be listed.
fn leads(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    doubt: &Doubt,
    area: &Region,
    depth: u32,
) -> Result<Option<KeySet>> {
    if doubt.circle || matches!(doubt.reads, Support::All) {
        return Ok(None);
    }
    let read = support_keys(model, cube, compiled, dims, &doubt.reads, area, depth)?;
    // (Those its own arithmetic gives none follow from the numbers it
    // reads: listed as for a total.)
    let own =
        crate::scoped_ref(&FOLLOWED, None, || support_keys(model, cube, compiled, dims, &doubt.own, area, depth))?;
    Ok(read.zip(own).map(|(a, b)| a.union(b)))
}

/// `nonzero_keys_uncached`, following `doubts`: the leaves of a region that
/// may have no value or rest on a cell that has none.
pub(in crate::rules) fn doubtful_keys(
    model: &Model,
    cube: &Cube,
    compiled: Option<&Compiled>,
    dims: &[Arc<Dimension>],
    region: &Region,
    depth: u32,
    doubts: &Doubts,
) -> Result<Option<KeySet>> {
    let mut out = KeySet::empty(dims.len());
    let Some(compiled) = compiled else { return Ok(Some(out)) };
    let Some(doubts) = doubts.of(cube).filter(|_| depth <= 16) else { return Ok(None) };
    for i in compiled.overlapping(region) {
        let (s, d) = (&compiled.statements[i as usize], &doubts[i as usize]);
        if !(d.gives || d.hides) || !matches!(s.qualifier, Qualifier::Any | Qualifier::Leaf) {
            continue;
        }
        let Some(area) = area_in(s, dims, region) else { continue };
        // (Cells of a cube another node leads are not here to be listed.)
        if routed(|r| r.is_some_and(|r| !r.local(cube))) {
            return Ok(None);
        }
        match leads(model, cube, compiled, dims, d, &area, depth)? {
            Some(keys) => out = out.union(keys),
            None => return Ok(None),
        }
    }
    Ok(Some(out))
}
