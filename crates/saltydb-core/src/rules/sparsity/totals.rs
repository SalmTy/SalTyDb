//! What rules give the totals a rule reads.
//!
//! A total no rule gives is non-zero only where a leaf beneath it is, so a
//! source that names one is listed by its leaves (see `gen_keys`). A total
//! a statement gives (`['sum'] = C: ['off'] * 2`, or a statement for
//! leaves and totals alike) need not be: nothing may be held beneath it at
//! its own elements. (It was listed by them all the same: a total over
//! `N: ['All', 'sum']` was 0 while each leaf showed its value.)
//!
//! Such a total is listed by one leaf beneath it wherever something its
//! statement reads can be non-zero, found the same way at that total's own
//! elements. Of the parts of a product one is listed, not where both are:
//! at a total they are of different leaves.

use super::*;

/// The cells a source stands at: elements at each position, which may be
/// totals.
#[derive(Clone)]
pub(in crate::rules) struct Stand {
    /// The elements (`None`: open).
    pub(in crate::rules) ids: Region,
    /// By position: open to totals too, not to leaves alone.
    pub(in crate::rules) any: Vec<bool>,
}

impl Stand {
    /// The leaves of a region.
    pub(in crate::rules) fn of(region: &Region) -> Stand {
        Stand { ids: region.clone(), any: vec![false; region.len()] }
    }

    /// The same with an element in the place of the region's at some
    /// positions.
    pub(in crate::rules) fn replaced(region: &Region, subst: &[(usize, ElementId)]) -> Stand {
        let mut at = Stand::of(region);
        for (p, id) in subst {
            at.ids[*p] = Some(Arc::new([*id].into_iter().collect()));
        }
        at
    }
}

/// How a source's position is tied to one of the reading cube.
enum Tie {
    /// The same element of the same dimension.
    Same,
    /// By leaf there: a leaf here for each element that leads to it.
    Through(ElementMap),
}

/// Most totals (sets of them) asked about for one source.
const MOST_ASKED: usize = 256;

/// A question: the cube, and the elements stood at.
type Asked = (u64, u64);

struct Totals<'m> {
    model: &'m Model,
    /// The answers (`None`: not known, or being worked out: a rule that
    /// leads back to the totals it gives is not followed).
    known: FxHashMap<Asked, Option<Arc<KeySet>>>,
}

/// Leaves beneath the totals among some cells wherever a statement can give
/// such a total something: at least one beneath each. `None`: it cannot be
/// told.
pub(in crate::rules) fn given_to_totals(
    model: &Model,
    cube: &Cube,
    compiled: Option<&Compiled>,
    dims: &[Arc<Dimension>],
    at: &Stand,
    depth: u32,
) -> Result<Option<Arc<KeySet>>> {
    let none = || Ok(Some(Arc::new(KeySet::empty(dims.len()))));
    // (What rests on a cell without a value is followed another way: see
    // `undefined`.)
    let Some(compiled) = compiled.filter(|_| !doubting()) else { return none() };
    if !gives_totals(compiled, dims, at) {
        return none();
    }
    Totals { model, known: FxHashMap::default() }.given(cube, compiled, dims, at, depth)
}

/// Whether a statement can give one of the totals among some cells. (Asked of
/// every source of every statement. Rules for leaves alone give none, which
/// takes no look at the cells: of a total over 2,500 elements they were a
/// quarter of what reading it again after a write took.)
pub(in crate::rules) fn gives_totals(compiled: &Compiled, dims: &[Arc<Dimension>], at: &Stand) -> bool {
    if !compiled.total_rules {
        return false;
    }
    let total = totals_at(dims, at);
    total.contains(&true) && landing(compiled, dims, at, &total).next().is_some()
}

/// By position: whether one of its elements is a total.
fn totals_at(dims: &[Arc<Dimension>], at: &Stand) -> Vec<bool> {
    stats::bump(|s| s.totals_looked_for += 1);
    let each = at.ids.iter().zip(&at.any).zip(dims);
    each.map(|((ids, any), d)| match ids {
        Some(ids) => ids.iter().any(|e| !d.element_type(*e).is_leaf()),
        None => *any,
    })
    .collect()
}

/// The statements that can give one of the totals among some cells, `total`
/// saying at which positions there are any.
fn landing<'c>(
    compiled: &'c Compiled,
    dims: &'c [Arc<Dimension>],
    at: &'c Stand,
    total: &'c [bool],
) -> impl Iterator<Item = &'c CStmt> {
    compiled.overlapping(&at.ids).into_iter().map(|i| &compiled.statements[i as usize]).filter(move |s| {
        if !matches!(s.qualifier, Qualifier::Any | Qualifier::Consolidated) {
            return false;
        }
        // (A total at one of the positions the area names, or at one it
        // leaves open.)
        let mut stands = total.iter().enumerate().any(|(p, t)| *t && s.area.iter().all(|(q, _)| *q != p));
        s.area.iter().all(|(p, ids)| {
            let mut here = false;
            for e in ids.iter().filter(|e| holds(dims, at, *p, **e)) {
                here = true;
                stands |= !dims[*p].element_type(*e).is_leaf();
                if stands {
                    break;
                }
            }
            here
        }) && stands
    })
}

/// Whether an element is one of those stood at at a position.
fn holds(dims: &[Arc<Dimension>], at: &Stand, p: usize, e: ElementId) -> bool {
    match &at.ids[p] {
        Some(ids) => ids.contains(&e),
        None => at.any[p] || dims[p].element_type(e).is_leaf(),
    }
}

/// The elements stood at at a position.
fn elements_at(dims: &[Arc<Dimension>], at: &Stand, p: usize) -> Vec<ElementId> {
    let d = &dims[p];
    match &at.ids[p] {
        Some(ids) => ids.iter().copied().collect(),
        None => (0..d.id_capacity() as ElementId)
            .filter(|e| d.element(*e).is_some() && (at.any[p] || leaf_number(dims, p, *e)))
            .collect(),
    }
}

/// The leaves beneath the elements stood at.
fn leaves(dims: &[Arc<Dimension>], at: &Stand) -> Region {
    let each = at.ids.iter().zip(dims);
    each.map(|(ids, d)| {
        ids.as_ref().map(|ids| match ids.iter().all(|e| d.element_type(*e).is_leaf()) {
            true => ids.clone(),
            false => Arc::new(ids.iter().flat_map(|e| leaves_of(d, *e)).collect()),
        })
    })
    .collect()
}

/// A leaf for each element stood at: itself, or one beneath it. `None`:
/// nothing is beneath one.
fn a_leaf_each(dims: &[Arc<Dimension>], at: &Stand) -> Option<Region> {
    let each = at.ids.iter().zip(dims);
    each.map(|(ids, d)| {
        let Some(ids) = ids else { return Some(None) };
        match ids.iter().all(|e| d.element_type(*e).is_leaf()) {
            true => Some(Some(ids.clone())),
            false => Some(Some(Arc::new(ids.iter().map(|e| a_leaf(d, *e)).collect::<Option<_>>()?))),
        }
    })
    .collect()
}

fn a_leaf(d: &Dimension, e: ElementId) -> Option<ElementId> {
    match d.element_type(e).is_leaf() {
        true => Some(e),
        false => d.leaf_weights(e).iter().map(|(l, _)| l).min(),
    }
}

impl Totals<'_> {
    fn given(
        &mut self,
        cube: &Cube,
        compiled: &Compiled,
        dims: &[Arc<Dimension>],
        at: &Stand,
        depth: u32,
    ) -> Result<Option<Arc<KeySet>>> {
        let total = totals_at(dims, at);
        let nothing = || Ok(Some(Arc::new(KeySet::empty(dims.len()))));
        if !total.contains(&true) {
            return nothing();
        }
        let statements: Vec<&CStmt> = landing(compiled, dims, at, &total).collect();
        if statements.is_empty() {
            return nothing();
        }
        let mut parts = region_parts(&at.ids);
        parts.extend(at.any.iter().map(|a| u64::from(*a)));
        let asked = (cube.instance(), region_fingerprint(&parts));
        if let Some(known) = self.known.get(&asked) {
            return Ok(known.clone());
        }
        if self.known.len() >= MOST_ASKED || depth > deepest() {
            return Ok(None);
        }
        self.known.insert(asked, None);
        let mut found = Vec::new();
        for s in statements {
            // (The part of its area stood at.)
            let mut here = at.clone();
            for (p, ids) in &s.area {
                here.ids[*p] = Some(Arc::new(ids.iter().copied().filter(|e| holds(dims, at, *p, *e)).collect()));
            }
            let support = if dependency_mode() { &s.reads } else { &s.support };
            match self.support(cube, compiled, dims, support, &here, depth)? {
                Some(keys) => found.push(keys),
                None => return Ok(None),
            }
        }
        let found = Arc::new(KeySet::union_all(dims.len(), found));
        self.known.insert(asked, Some(found.clone()));
        Ok(Some(found))
    }

    /// A leaf beneath each of the cells stood at where a support holds.
    fn support(
        &mut self,
        cube: &Cube,
        compiled: &Compiled,
        dims: &[Arc<Dimension>],
        support: &Support,
        at: &Stand,
        depth: u32,
    ) -> Result<Option<KeySet>> {
        Ok(match support {
            // (`STET` at a total is what its leaves come to, listed by who
            // asks.)
            Support::Empty | Support::Stored => Some(KeySet::empty(dims.len())),
            Support::All => None,
            Support::Pred { .. } => {
                let holds = self.narrowed(cube, compiled, dims, std::slice::from_ref(support), at);
                holds.is_none().then(|| KeySet::empty(dims.len()))
            }
            Support::Inter(parts) => {
                // (The elements a condition over them leaves out are not
                // gone on with: a closing given to the years alone is none
                // of a month's.)
                let Some(at) = self.narrowed(cube, compiled, dims, parts, at) else {
                    return Ok(Some(KeySet::empty(dims.len())));
                };
                let at = &at;
                let mut ranked: Vec<(u64, &Support)> =
                    parts.iter().filter_map(|p| Some((self.cells(cube, p)?, p))).collect();
                ranked.sort_by_key(|(cells, _)| *cells);
                let mut all = Vec::new();
                for (_, part) in ranked {
                    match self.support(cube, compiled, dims, part, at, depth)? {
                        // (Whichever part bounded the set before: see
                        // `support_keys_with`.)
                        Some(keys) if delta_mode() => all.push(keys),
                        None if delta_mode() => return Ok(None),
                        Some(keys) => return Ok(Some(keys)),
                        None => {}
                    }
                }
                (!all.is_empty()).then(|| KeySet::union_all(dims.len(), all))
            }
            Support::Gen(gens) => {
                let mut all = Vec::with_capacity(gens.len());
                for g in gens {
                    match self.source(cube, compiled, dims, g, at, depth)? {
                        Some(keys) => all.push(keys),
                        None => return Ok(None),
                    }
                }
                Some(KeySet::union_all(dims.len(), all))
            }
        })
    }

    /// The cells stood at less the elements for which a condition among
    /// the parts of a product does not hold, where it is on those of one
    /// position alone. `None`: it holds for none.
    fn narrowed(
        &self,
        cube: &Cube,
        compiled: &Compiled,
        dims: &[Arc<Dimension>],
        parts: &[Support],
        at: &Stand,
    ) -> Option<Stand> {
        let mut at = at.clone();
        let mut coords = vec![0; dims.len()];
        for part in parts {
            let Support::Pred { positions, expr, .. } = part else { continue };
            let [p] = positions[..] else { continue };
            let from = elements_at(dims, &at, p);
            if from.len() as u128 > PRED_LIMIT {
                continue;
            }
            let ids: FxHashSet<ElementId> = (from.into_iter())
                .filter(|e| {
                    coords[p] = *e;
                    let ctx =
                        Ctx { model: self.model, cube, compiled, dims, coords: &coords, leaf: false, totals: None };
                    // (One that fails is taken to hold.)
                    eval(&ctx, expr).map_or(true, |v| v.num() != 0.0)
                })
                .collect();
            if ids.is_empty() {
                return None;
            }
            at.ids[p] = Some(Arc::new(ids));
            at.any[p] = false;
        }
        Some(at)
    }

    /// How many cells the cubes a part reads hold: which part of a product
    /// is listed (the same one in every round of a fixpoint). `None`: it
    /// cannot be listed.
    fn cells(&self, cube: &Cube, part: &Support) -> Option<u64> {
        match part {
            Support::Empty | Support::Stored => Some(0),
            Support::All | Support::Pred { .. } => None,
            Support::Inter(parts) => parts.iter().filter_map(|p| self.cells(cube, p)).min(),
            Support::Gen(gens) => gens.iter().try_fold(0u64, |n, g| {
                let more = match g {
                    Gen::Same(_) => cube.numeric_len() as u64,
                    Gen::Other { cube, .. } => self.model.cube(cube).ok()?.numeric_len() as u64,
                    Gen::Bounded(inner) => self.cells(cube, inner)?,
                };
                Some(n.saturating_add(more))
            }),
        }
    }

    fn source(
        &mut self,
        cube: &Cube,
        compiled: &Compiled,
        dims: &[Arc<Dimension>],
        g: &Gen,
        at: &Stand,
        depth: u32,
    ) -> Result<Option<KeySet>> {
        match g {
            Gen::Bounded(inner) => self.support(cube, compiled, dims, inner, at, depth),
            Gen::Same(subst) => {
                let mut there = at.clone();
                for (p, id) in subst {
                    there.ids[*p] = Some(Arc::new([*id].into_iter().collect()));
                }
                let Some(src) = self.held(cube, Some(compiled), dims, &there, depth)? else { return Ok(None) };
                let Some(fill) = a_leaf_each(dims, at) else { return Ok(None) };
                let positions: Vec<usize> = subst.iter().map(|(p, _)| *p).collect();
                Ok(expand(&src, &positions, &fill, false, None))
            }
            Gen::Other { cube: name, args } => {
                let Ok(other) = self.model.cube(name) else { return Ok(None) };
                let odims = self.model.cube_dimensions(other)?;
                let Some((there, ties)) = stands_at(self.model, cube, compiled, dims, args, &odims, at) else {
                    return Ok(None);
                };
                if there.ids.iter().flatten().any(|ids| ids.is_empty()) {
                    return Ok(Some(KeySet::empty(dims.len())));
                }
                // (Text a total's rule reads is not followed.)
                let text = odims.last().zip(there.ids.last()).is_some_and(|(d, ids)| match ids {
                    Some(ids) => ids.iter().any(|e| d.element_type(*e) == ElementType::String),
                    None => {
                        let mut all = 0..d.id_capacity() as ElementId;
                        all.any(|e| d.element(e).is_some() && d.element_type(e) == ElementType::String)
                    }
                });
                if text {
                    return Ok(None);
                }
                let rules = self.model.cube_rules(other).map(|r| r.compiled(self.model, other));
                let rules = rules.as_ref().and_then(|c| c.as_ref().as_ref().ok());
                let Some(src) = self.held(other, rules, &odims, &there, depth)? else { return Ok(None) };
                if src.is_empty() {
                    return Ok(Some(KeySet::empty(dims.len())));
                }
                let Some(fill) = a_leaf_each(dims, at) else { return Ok(None) };
                Ok(tied_back(&src, &ties, &fill))
            }
        }
    }

    /// The leaves beneath some cells that can hold something, and one
    /// beneath each total a statement can give something. `None`: they
    /// cannot be listed.
    fn held(
        &mut self,
        cube: &Cube,
        compiled: Option<&Compiled>,
        dims: &[Arc<Dimension>],
        at: &Stand,
        depth: u32,
    ) -> Result<Option<Arc<KeySet>>> {
        let given = match compiled {
            Some(c) => self.given(cube, c, dims, at, depth + 1)?,
            None => Some(Arc::new(KeySet::empty(dims.len()))),
        };
        let Some(given) = given else { return Ok(None) };
        let held = nonzero_keys(self.model, cube, compiled, dims, &leaves(dims, at), depth + 1, false)?;
        Ok(held.map(|held| with_given(held, &given)))
    }
}

/// The leaves that hold something with those listed for totals.
pub(in crate::rules) fn with_given(held: Arc<KeySet>, given: &Arc<KeySet>) -> Arc<KeySet> {
    if given.is_empty() {
        return held;
    }
    if held.is_empty() {
        return given.clone();
    }
    let missing = given.difference(&held);
    match missing.is_empty() {
        true => held,
        false => Arc::new((*held).clone().union(missing)),
    }
}

/// Where a reference to another cube stands, read at some cells: its
/// totals as they are named, not their leaves.
pub(in crate::rules) fn stands(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    args: &[DbArg],
    odims: &[Arc<Dimension>],
    at: &Stand,
) -> Option<Stand> {
    stands_at(model, cube, compiled, dims, args, odims, at).map(|(there, _)| there)
}

/// The same not looked closer at than the arguments themselves: at any
/// element where one is worked out or taken by name.
pub(in crate::rules) fn stands_loosely(
    dims: &[Arc<Dimension>],
    args: &[DbArg],
    odims: &[Arc<Dimension>],
    at: &Stand,
) -> Stand {
    let mut there = Stand { ids: Vec::with_capacity(args.len()), any: Vec::with_capacity(args.len()) };
    for (a, d) in args.iter().zip(odims) {
        let (ids, any) = match a {
            DbArg::Lit(n) => (Some(Arc::new(lookup(d, n).into_iter().collect())), false),
            DbArg::Dim(p) if Arc::ptr_eq(&dims[*p], d) => (at.ids[*p].clone(), at.any[*p]),
            _ => (None, true),
        };
        there.ids.push(ids);
        there.any.push(any);
    }
    there
}

type Ties = Vec<(usize, usize, Tie)>;

/// As [`stands`], and how each position is tied to one here (its place, the
/// position here). `None`: an argument cannot be worked out.
fn stands_at(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    args: &[DbArg],
    odims: &[Arc<Dimension>],
    at: &Stand,
) -> Option<(Stand, Ties)> {
    let mut there = stands_loosely(dims, args, odims, at);
    let mut ties = Ties::new();
    // (A total named twice: a cell is of two leaves of it, no leaf here.)
    let tied =
        |p: usize| args.iter().filter(|a| matches!(a, DbArg::Dim(q) | DbArg::Map { pos: q, .. } if *q == p)).count();
    if totals_at(dims, at).into_iter().enumerate().any(|(p, total)| total && tied(p) > 1) {
        return None;
    }
    let mut coords = vec![0; dims.len()];
    for (i, (a, d)) in args.iter().zip(odims).enumerate() {
        let (p, expr) = match a {
            DbArg::Dim(p) if Arc::ptr_eq(&dims[*p], d) => {
                ties.push((i, *p, Tie::Same));
                continue;
            }
            DbArg::Dim(p) => (*p, None),
            DbArg::Map { pos, expr } => (*pos, Some(expr)),
            DbArg::Lit(_) | DbArg::Any => continue,
        };
        let own = &dims[p];
        let from = elements_at(dims, at, p);
        // (Too many: it may stand at any.)
        if from.len() as u128 > PRED_LIMIT {
            continue;
        }
        let mut to = FxHashSet::default();
        let mut through = ElementMap::default();
        for e in from {
            let target = match expr {
                None => lookup(d, own.element_name(e)),
                Some(expr) => {
                    coords[p] = e;
                    let ctx = Ctx { model, cube, compiled, dims, coords: &coords, leaf: false, totals: None };
                    lookup(d, &eval(&ctx, expr).ok()?.text())
                }
            };
            let Some(target) = target else { continue };
            to.insert(target);
            let here = a_leaf(own, e)?;
            for leaf in leaves_of(d, target) {
                through.entry(leaf).or_default().push(here);
            }
        }
        there.ids[i] = Some(Arc::new(to));
        there.any[i] = false;
        ties.push((i, p, Tie::Through(through)));
    }
    Some((there, ties))
}

/// A source's cells as cells here: tied positions through their ties, the
/// others at each element `fill` names.
fn tied_back(src: &KeySet, ties: &Ties, fill: &Region) -> Option<KeySet> {
    const OPEN: ElementId = ElementId::MAX;
    let arity = fill.len();
    let mut out: Vec<ElementId> = Vec::new();
    let mut turn: Vec<Vec<ElementId>> = Vec::new();
    for k in src.iter() {
        turn.clear();
        turn.push(vec![OPEN; arity]);
        for (i, p, tie) in ties {
            let one = [k[*i]];
            let to: &[ElementId] = match tie {
                Tie::Same => &one,
                Tie::Through(map) => map.get(&k[*i]).map_or(&[], Vec::as_slice),
            };
            turn = (turn.iter())
                .flat_map(|t| {
                    to.iter().filter(|e| t[*p] == OPEN || t[*p] == **e).map(|e| {
                        let mut t = t.clone();
                        t[*p] = *e;
                        t
                    })
                })
                .collect();
        }
        turn.iter().for_each(|t| out.extend_from_slice(t));
        if out.len() / arity.max(1) > EXPAND_LIMIT {
            return None;
        }
    }
    let free: Vec<usize> = (0..arity).filter(|p| ties.iter().all(|(_, q, _)| q != p)).collect();
    // (The tied positions are as they are told: any leaf there.)
    let fill = (0..arity).map(|p| fill[p].clone().filter(|_| free.contains(&p))).collect();
    super::fill(out, &free, &fill, None)
}
