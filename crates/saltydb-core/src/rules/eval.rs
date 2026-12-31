//! Evaluating a rule cell: finding the statement that gives it, the
//! expression interpreter and its functions, and the guards against
//! recursion.

use super::*;

#[derive(Clone)]
pub(super) enum RV {
    Num(f64),
    Str(String),
    Stet,
    Continue,
}

impl RV {
    pub(super) fn num(&self) -> f64 {
        match self {
            RV::Num(n) => *n,
            RV::Str(s) => s.trim().parse().unwrap_or(0.0),
            _ => 0.0,
        }
    }
    pub(super) fn text(&self) -> String {
        match self {
            RV::Str(s) => s.clone(),
            RV::Num(n) => number_text(*n),
            _ => String::new(),
        }
    }
    /// The text, lent where it is text already (to compare or look up: a
    /// copy of both sides was made for every comparison of strings).
    pub(super) fn as_text(&self) -> std::borrow::Cow<'_, str> {
        match self {
            RV::Str(s) => std::borrow::Cow::Borrowed(s),
            RV::Num(n) => std::borrow::Cow::Owned(number_text(*n)),
            _ => std::borrow::Cow::Borrowed(""),
        }
    }
}

pub(super) struct Ctx<'a> {
    pub(super) model: &'a Model,
    pub(super) cube: &'a Cube,
    pub(super) compiled: &'a Compiled,
    pub(super) dims: &'a [Arc<Dimension>],
    pub(super) coords: &'a [ElementId],
    /// Every coordinate is a leaf (a numeric leaf cell).
    pub(super) leaf: bool,
    /// The totals the cell stands at, for a cell at totals made for a
    /// query (see `read_total`): `coords` holds any element there.
    pub(super) totals: Option<&'a Totals>,
}

impl Ctx<'_> {
    /// Whether the cell stands at a total at a position. (A leaf that
    /// counts by a weight is no total: it is the element it is.)
    pub(super) fn total(&self, p: usize) -> bool {
        self.totals.is_some_and(|t| t[p].as_ref().is_some_and(|t| !t.leaf))
    }
}

/// Whether a statement's area holds the cell.
pub(super) fn area_matches(s: &CStmt, coords: &[ElementId]) -> bool {
    s.area.iter().all(|(p, ids)| ids.binary_search(&coords[*p]).is_ok())
}

/// What kind of cell one is to the rules: the cells of an attribute cube
/// are all text to them, those of numeric attributes and of consolidated
/// elements too (as on the reference server).
pub(super) fn kind_of(cube: &Cube, dims: &[Arc<Dimension>], coords: &[ElementId]) -> CellKind {
    if cube.attribute_dimension().is_some() {
        return CellKind::String;
    }
    Cube::classify(dims, coords)
}

/// Whether a statement's qualifier admits cells of a kind.
pub(super) fn qualifier_applies(q: &Qualifier, kind: CellKind) -> bool {
    matches!(
        (q, kind),
        (Qualifier::Str, CellKind::String)
            | (Qualifier::Leaf, CellKind::Numeric)
            | (Qualifier::Consolidated, CellKind::ConsolidatedNumeric)
            | (Qualifier::Any, CellKind::Numeric | CellKind::ConsolidatedNumeric)
    )
}

/// The statement that calculates a cell: the first whose area holds the
/// cell and whose qualifier admits the cell's kind. A statement whose
/// qualifier excludes the kind (an `N:` statement for a consolidated cell,
/// a `C:` one for a leaf, a number's for text) is passed over and the next
/// is tried, so `['x'] = N: ...; ['x'] = C: ...;` gives leaves and
/// consolidations rules of their own: as the reference server does with its
/// setting to separate N: and C: rules on, which is the only way here.
/// `CONTINUE` moves on to the next statement whose area holds the cell,
/// under the same test.
pub(super) fn statement_for<'a>(compiled: &'a Compiled, coords: &'a [ElementId], kind: CellKind) -> Option<&'a CStmt> {
    compiled.matching(coords).find(|s| qualifier_applies(&s.qualifier, kind))
}

thread_local! {
    /// Cells being evaluated (only with `SALTYDB_RULE_CHAIN`).
    pub(super) static CHAIN: std::cell::RefCell<Vec<(String, Vec<ElementId>)>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) struct ChainGuard;

impl Drop for ChainGuard {
    fn drop(&mut self) {
        CHAIN.with(|c| c.borrow_mut().pop());
    }
}

/// Takes a cell off the evaluation stack.
pub(super) struct ActiveGuard(pub(super) (usize, Box<[ElementId]>));

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE.with(|a| a.borrow_mut().remove(&self.0));
    }
}

thread_local! {
    /// The cells at totals made for a query that are being worked out, the
    /// last one last: those of a cube (by instance) at an address.
    pub(super) static ACTIVE_TOTALS: std::cell::RefCell<Vec<(u64, Box<[ElementId]>, Vec<Option<Total>>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// As `ActiveGuard`, of a cell at totals.
pub(super) struct ActiveTotal;

impl ActiveTotal {
    /// `None`: the cell is being worked out, and leads back to itself.
    pub(super) fn enter(cube: &Cube, coords: &[ElementId], totals: &Totals) -> Option<ActiveTotal> {
        ACTIVE_TOTALS.with(|a| {
            let mut active = a.borrow_mut();
            let again = |(c, k, t): &(u64, Box<[ElementId]>, Vec<Option<Total>>)| {
                *c == cube.instance() && **k == *coords && t[..] == *totals
            };
            if active.iter().any(again) {
                return None;
            }
            active.push((cube.instance(), coords.into(), totals.to_vec()));
            Some(ActiveTotal)
        })
    }
}

impl Drop for ActiveTotal {
    fn drop(&mut self) {
        ACTIVE_TOTALS.with(|a| a.borrow_mut().pop());
    }
}

/// Guard against runaway recursion between rule cells.
pub(super) struct DepthGuard;

impl DepthGuard {
    pub(super) fn enter() -> Result<DepthGuard> {
        let d = DEPTH.with(|c| {
            let d = c.get() + 1;
            c.set(d);
            d
        });
        if d > MAX_DEPTH {
            DEPTH.with(|c| c.set(c.get() - 1));
            return Err(Error::invalid("rule evaluation is recursive (a rule references itself)"));
        }
        Ok(DepthGuard)
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        let d = DEPTH.with(|c| {
            let d = c.get().saturating_sub(1);
            c.set(d);
            d
        });
        // The evaluation is over: what it remembered goes with it.
        if d == 0 && SCRATCH_USED.with(|u| u.replace(false)) {
            SCRATCH.with(|s| *s.borrow_mut() = Scratch::default());
        }
    }
}

/// One evaluation over many cells (a query): what its cells' rules work out
/// on the way (see `SCRATCH`) is kept for its other cells until it ends,
/// not dropped cell by cell. A balance rolled forward, asked for by item and
/// month, was otherwise walked back to its first period for every cell: 34M
/// rule cells for the 1.9M there are. Held on the thread that evaluates; the
/// data must not change under it (a query reads one snapshot).
pub struct Evaluation {
    /// (Held for what its end does.)
    pub(super) _depth: Option<DepthGuard>,
}

/// Starts an evaluation over many cells on this thread (see [`Evaluation`]).
pub fn evaluation() -> Evaluation {
    Evaluation { _depth: DepthGuard::enter().ok() }
}

/// Value of a cell of a cube with rules, and whether a rule produced it.
pub fn read(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    coords: &[ElementId],
) -> Result<(CellValue, bool)> {
    let address = cube.instance() as usize;
    if SCRATCH_USED.with(Cell::get) {
        let hit = SCRATCH.with(|s| {
            let s = s.borrow();
            let key = MemoKey::of(coords);
            s.cells.iter().find_map(|g| g.get(&address).and_then(|c| c.get(&key).copied()))
        });
        if let Some((v, ruled, _)) = hit.filter(|h| may_take(h.2)) {
            return Ok((CellValue::Number(v), ruled));
        }
    }
    let from = rests_from();
    let before = READS.with(|r| {
        r.set(r.get() + 1);
        r.get()
    });
    // Models chain DB() reads and consolidations deeply: grow the stack on
    // the heap instead of overflowing it.
    let (room, piece) = compiled.stack_room();
    let out = crate::with_stack_of(room, piece, || read_inner(model, cube, compiled, dims, coords))?;
    // Within an evaluation, a cell that took other rule cells to work out
    // is kept for the cells that read it next.
    if let (CellValue::Number(v), ruled) = &out {
        // (Not while the cells of other nodes are only noted, each read as
        // empty: what is worked out from them then is worked out again
        // once they are here. A query keeps its cells from one read to the
        // next, and kept a ratio of two totals as the 0 over 0 of that pass.)
        if READS.with(Cell::get) > before && DEPTH.with(Cell::get) > 0 && !collecting() {
            scratch_mut(|s| s.keep_cell(address, coords, *v, *ruled, rests_since(from)));
        }
    }
    Ok(out)
}

/// Keeps a number for the cells of this evaluation that read it next (see
/// `read`): one worked out with others in a block, for the cells read one
/// by one that ask for it.
pub(super) fn remember(cube: &Cube, coords: &[ElementId], v: f64) {
    if DEPTH.with(Cell::get) == 0 || collecting() {
        return;
    }
    scratch_mut(|s| s.keep_cell(cube.instance() as usize, coords, v, true, Rests::Unknown));
}

pub(super) fn read_inner(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    coords: &[ElementId],
) -> Result<(CellValue, bool)> {
    let _g = match DepthGuard::enter() {
        Ok(g) => g,
        Err(e) => {
            if crate::diagnostics::on(crate::diagnostics::Switch::RuleChain) {
                CHAIN.with(|c| {
                    let c = c.borrow();
                    crate::diag!("[rules] recursion limit; last cells on the stack:");
                    for (cube, coords) in c.iter().rev().take(16) {
                        let names: Vec<String> = model
                            .cube(cube)
                            .ok()
                            .and_then(|cb| model.cube_dimensions(cb).ok())
                            .map(|ds| ds.iter().zip(coords).map(|(d, &e)| d.element_name(e).to_string()).collect())
                            .unwrap_or_default();
                        crate::diag!("  {cube}: {}", names.join(" / "));
                    }
                });
            }
            return Err(e);
        }
    };
    let _chain = if crate::diagnostics::on(crate::diagnostics::Switch::RuleChain) {
        CHAIN.with(|c| c.borrow_mut().push((cube.name().to_string(), coords.to_vec())));
        Some(ChainGuard)
    } else {
        None
    };
    // A circular reference: the cell is an error cell (NaN), as on the
    // reference server, and so is everything reading it.
    let active = (cube.instance() as usize, Box::<[ElementId]>::from(coords));
    if !ACTIVE.with(|a| a.borrow_mut().insert(active.clone())) {
        return Ok((CellValue::Number(f64::NAN), true));
    }
    let _active = ActiveGuard(active);
    stats::bump(|s| s.reads += 1);
    note_work(1);
    stats::trace();
    let kind = kind_of(cube, dims, coords);
    let ctx = Ctx { model, cube, compiled, dims, coords, leaf: kind == CellKind::Numeric, totals: None };
    let statements = compiled.matching(coords).filter(|s| qualifier_applies(&s.qualifier, kind));
    if let Some((s, v)) = first_given(&ctx, statements)? {
        let value = match kind {
            CellKind::String if Cube::is_text(dims, coords) => CellValue::String(text_of(&s.expr, v)),
            // (A number of an attribute cube too, given as text.)
            // An infinite or NaN result is an error cell, as in the
            // reference server: shown empty, and it poisons every
            // consolidation holding it (plain IEEE addition).
            _ => CellValue::Number(v.num()),
        };
        return Ok((value, true));
    }
    // No rule (or STET, which of an attribute cube leaves the value as
    // given): stored value, or consolidation of the leaves.
    if cube.attribute_dimension().is_some() {
        return Ok((model.read_cell_plain(cube, coords)?, false));
    }
    let value = match kind {
        CellKind::ConsolidatedNumeric if compiled.leaf_rules => {
            CellValue::Number(consolidate(model, cube, compiled, dims, coords)?)
        }
        _ => cube.read(dims, coords, crate::model::structure_stamp(dims)),
    };
    Ok((value, false))
}

/// What a total made for a query stands for at one position of a cell: its
/// members, and how much each counts. See [`read_total`].
#[derive(Debug, Clone, PartialEq)]
pub struct Total {
    /// The elements of several hierarchies that meet here, whose common
    /// leaves the members are (none: the members of a set).
    of: Arc<[ElementId]>,
    members: Arc<[ElementId]>,
    /// (None: each counts once.)
    weights: Arc<[f64]>,
    /// One leaf that counts by a weight, and is not a consolidation of it:
    /// a cell there is a leaf's (`N:` statements, areas that name the
    /// leaf, its text), the numbers it reads there each times the weight.
    leaf: bool,
}

/// A total as one node tells it another.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TotalParts {
    pub of: Vec<ElementId>,
    pub members: Vec<ElementId>,
    pub weights: Vec<f64>,
    pub leaf: bool,
}

impl Total {
    /// Members that count once each.
    pub fn of(members: impl Into<Arc<[ElementId]>>) -> Total {
        Total { of: Arc::from([]), members: members.into(), weights: Arc::from([]), leaf: false }
    }

    /// The leaves under every one of the elements `of`, of as many
    /// hierarchies, each with the product of its weights under them: the
    /// one leaf there is itself where it is one of them.
    pub fn met(of: &[ElementId], leaves: &[(ElementId, f64)]) -> Total {
        let weights: Arc<[f64]> = match leaves.iter().all(|(_, w)| *w == 1.0) {
            true => Arc::from([]),
            false => leaves.iter().map(|(_, w)| *w).collect(),
        };
        let leaf = matches!(leaves, [(leaf, _)] if of.contains(leaf));
        Total { of: of.into(), members: leaves.iter().map(|(e, _)| *e).collect(), weights, leaf }
    }

    /// What `parts` told, on another node: `None` where it is no total.
    pub fn from_parts(t: TotalParts) -> Option<Total> {
        let fits = !t.members.is_empty()
            && (t.weights.is_empty() || t.weights.len() == t.members.len())
            && (!t.leaf || t.members.len() == 1);
        fits.then(|| Total { of: t.of.into(), members: t.members.into(), weights: t.weights.into(), leaf: t.leaf })
    }

    pub fn parts(&self) -> TotalParts {
        TotalParts {
            of: self.of.to_vec(),
            members: self.members.to_vec(),
            weights: self.weights.to_vec(),
            leaf: self.leaf,
        }
    }

    /// Whether the members count together as a leaf's own cell does.
    pub fn is_leaf(&self) -> bool {
        self.leaf
    }

    /// The one element a cell stands at here as if no total were made: a
    /// member alone that counts once.
    pub fn alone(&self) -> Option<ElementId> {
        match (&self.members[..], &self.weights[..]) {
            ([one], [] | [1.0]) => Some(*one),
            _ => None,
        }
    }

    pub fn members(&self) -> &[ElementId] {
        &self.members
    }

    /// The members, each with its weight.
    pub fn iter(&self) -> impl Iterator<Item = (ElementId, f64)> + '_ {
        (0..self.members.len()).map(|i| self.at(i))
    }

    fn at(&self, i: usize) -> (ElementId, f64) {
        (self.members[i], self.weights.get(i).copied().unwrap_or(1.0))
    }
}

/// The total at each position of a cell (`None`: the cell's own element
/// there). See [`read_total`].
pub type Totals = [Option<Total>];

/// The value of a cell at totals made for a query (the `Aggregate` of a set
/// of members): each stands at its position as a consolidation of its
/// members, each counted once, that the dimension does not hold. As on the
/// reference server, the cell is worked out the way a consolidated cell is:
///
/// - The first statement whose area holds it calculates it. A total is
///   held only by an area that leaves its position open (it is none of the
///   elements an area names), and the cell is a consolidated one (`C:`
///   and unqualified statements; `S:` ones under a string element).
/// - In the statement, a cell reference keeps the totals it does not
///   replace, and so does `DB` through `!dimension`, in whichever cube.
///   A total has no name: `!dimension` is the empty text, so what is asked
///   about the element (its level, its children, its attributes) is asked
///   about no element and gives 0 or the empty text.
/// - With no statement (or `STET`), the cell is the sum of the leaf cells
///   under it, the leaves of a total being the leaves of its members (a
///   leaf under two of them counts twice, as under a consolidation that
///   holds it twice).
///
/// Members may count by weights (the leaves under members of two
/// hierarchies that meet, by the products of their weights under them): a
/// statement is worked out once, of the weighted totals, as at a
/// consolidation of the dimension that weights its children so. The one
/// leaf of a cell that names the leaf itself stays a leaf's cell, of its
/// weighted numbers. A reference of a statement to an element of one of the
/// hierarchies takes the place of that one's and meets the others.
///
/// Nothing is kept from one read to the next: the query keeps its cells.
pub fn read_total(model: &Model, cube: &Cube, coords: &[ElementId], totals: &Totals) -> Result<CellValue> {
    if totals.iter().all(Option::is_none) {
        return model.read_cell(cube, coords);
    }
    crate::with_stack_of(crate::PART_ROOM, crate::PART_PIECE, || read_total_inner(model, cube, coords, totals))
}

pub(super) fn read_total_inner(model: &Model, cube: &Cube, coords: &[ElementId], totals: &Totals) -> Result<CellValue> {
    let _g = DepthGuard::enter()?;
    crate::cancel::check()?;
    let dims = model.cube_dims(cube)?;
    if coords.len() != dims.len() || totals.len() != dims.len() {
        return Err(Error::WrongArity { expected: dims.len(), got: coords.len().min(totals.len()) });
    }
    // (Every total a leaf by a weight: the kind of cell it is without.)
    let of_leaves = totals.iter().flatten().all(|t| t.leaf);
    let named = totals.last().is_some_and(|t| t.as_ref().is_none_or(|t| t.leaf));
    let string = named && Cube::is_text(&dims, coords);
    let compiled = if cube.attribute_dimension().is_none() { model.compiled_rules(cube) } else { None };
    let Some(compiled) = compiled else {
        return total_without_rules(&dims, coords, totals, |k| model.read_cell(cube, k));
    };
    let compiled = compiled.as_ref().as_ref().expect("filtered to compiled rules");
    let kind = match string {
        true => CellKind::String,
        false if of_leaves => kind_of(cube, &dims, coords),
        false => CellKind::ConsolidatedNumeric,
    };
    // (A circle: no value, as of an element's own cell in `read_inner`.)
    let Some(_active) = ActiveTotal::enter(cube, coords, totals) else { return Ok(CellValue::Number(f64::NAN)) };
    let ctx = Ctx { model, cube, compiled, dims: &dims, coords, leaf: false, totals: Some(totals) };
    let statements = compiled.statements.iter().filter(|s| {
        s.area.iter().all(|(p, ids)| !ctx.total(*p) && ids.binary_search(&coords[*p]).is_ok())
            && qualifier_applies(&s.qualifier, kind)
    });
    if let Some((s, v)) = first_given(&ctx, statements)? {
        return Ok(match kind {
            CellKind::String => CellValue::String(text_of(&s.expr, v)),
            _ => CellValue::Number(v.num()),
        });
    }
    if string {
        let stored = || cube.read(&dims, coords, crate::model::structure_stamp(&dims));
        return Ok(if of_leaves { stored() } else { CellValue::String(String::new()) });
    }
    let weights: Vec<FxHashMap<ElementId, f64>> = dims
        .iter()
        .zip(coords)
        .zip(totals)
        .map(|((d, &c), t)| match t {
            None => d.leaf_weights(c).iter().collect(),
            Some(total) => {
                let mut w: FxHashMap<ElementId, f64> = FxHashMap::default();
                for (m, by) in total.iter() {
                    for (leaf, x) in d.leaf_weights(m).iter() {
                        *w.entry(leaf).or_insert(0.0) += x * by;
                    }
                }
                w
            }
        })
        .collect();
    if weights.iter().any(FxHashMap::is_empty) {
        return Ok(CellValue::Number(0.0));
    }
    // (Members summed together may count a leaf twice: looked at here.)
    let unit = weights.iter().all(|w| w.values().all(|x| *x == 1.0));
    let sum = figure(
        |_| {
            let under: Region = weights.iter().map(|w| Some(Arc::new(w.keys().copied().collect()))).collect();
            rests_beneath(model, cube, compiled, &dims, Under::Leaves(&under), false)
        },
        || weighted_leaves(model, cube, compiled, &dims, &weights, unit, coords),
    )?;
    Ok(CellValue::Number(sum.value()))
}

/// A cell at totals made for a query (see [`read_total`]) in a cube without
/// rules: the sum of the members' cells, as `read` has them.
pub(crate) fn total_without_rules(
    dims: &[Arc<Dimension>],
    coords: &[ElementId],
    totals: &Totals,
    mut read: impl FnMut(&[ElementId]) -> Result<CellValue>,
) -> Result<CellValue> {
    let named = totals.last().is_some_and(|t| t.as_ref().is_none_or(|t| t.leaf));
    if named && Cube::is_text(dims, coords) {
        return match totals.iter().flatten().all(|t| t.leaf) {
            true => read(coords),
            false => Ok(CellValue::String(String::new())),
        };
    }
    let mut sum = crate::value::Sum::default();
    let mut k = coords.to_vec();
    let at: Vec<(usize, &Total)> = totals.iter().enumerate().filter_map(|(p, t)| t.as_ref().map(|t| (p, t))).collect();
    if at.iter().any(|(_, t)| t.members.is_empty()) {
        return Ok(CellValue::Number(0.0));
    }
    for_each_combination(
        at.len(),
        |d| at[d].1.members.len(),
        |idx| {
            let mut weight = 1.0;
            for ((p, t), i) in at.iter().zip(idx) {
                let (m, w) = t.at(*i);
                k[*p] = m;
                weight *= w;
            }
            if let CellValue::Number(n) = read(&k)? {
                sum.add(n * weight);
            }
            Ok::<(), Error>(())
        },
    )?;
    Ok(CellValue::Number(sum.value()))
}

/// [`total_without_rules`] of cells read elsewhere: those of the members asked
/// for in blocks, not a round trip each.
pub(crate) fn total_of_blocks(
    dims: &[Arc<Dimension>],
    coords: &[ElementId],
    totals: &Totals,
    read: impl Fn(&[&[ElementId]]) -> Result<Vec<CellValue>>,
) -> Result<CellValue> {
    // (Gone through twice: to note the cells, and to add them up.)
    let mut places = crate::places::Places::with_capacity(dims.len(), 0);
    total_without_rules(dims, coords, totals, |k| {
        places.push(k)?;
        Ok(CellValue::Number(0.0))
    })?;
    let mut values = Vec::with_capacity(places.len());
    for block in places.refs().chunks(ELSEWHERE_BLOCK) {
        values.extend(read(block)?);
    }
    let mut values = values.into_iter();
    total_without_rules(dims, coords, totals, |_| {
        values.next().ok_or_else(|| Error::Remote("remote read returned no value".into()))
    })
}

/// A cell of the statement's own cube read from it: at the statement's
/// totals (see [`read_total`]) but for the positions the reference
/// `replaced`.
pub(super) fn read_from(ctx: &Ctx<'_>, k: &[ElementId], replaced: impl Iterator<Item = usize>) -> Result<CellValue> {
    if let Some(totals) = ctx.totals {
        let mut rest = totals.to_vec();
        for p in replaced {
            rest[p] = None;
        }
        if rest.iter().any(Option::is_some) {
            return read_total(ctx.model, ctx.cube, k, &rest);
        }
    }
    Ok(read(ctx.model, ctx.cube, ctx.compiled, ctx.dims, k)?.0)
}

/// The line of the rule statement that calculates a cell, if one does.
pub fn calculating_line(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    coords: &[ElementId],
) -> Result<Option<usize>> {
    let _g = DepthGuard::enter()?;
    let kind = kind_of(cube, dims, coords);
    let ctx = Ctx { model, cube, compiled, dims, coords, leaf: false, totals: None };
    let statements = compiled.matching(coords).filter(|s| qualifier_applies(&s.qualifier, kind));
    Ok(first_given(&ctx, statements)?.map(|(s, _)| s.line))
}

/// The first of the statements that gives the cell a value, and the value:
/// one that gives `CONTINUE` passes it on to the next, `STET` (or none
/// left) leaves it to what is stored (`None`).
fn first_given<'s>(ctx: &Ctx<'_>, statements: impl Iterator<Item = &'s CStmt>) -> Result<Option<(&'s CStmt, RV)>> {
    for s in statements {
        match eval(ctx, &s.expr)? {
            RV::Continue => continue,
            RV::Stet => break,
            v => return Ok(Some((s, v))),
        }
    }
    Ok(None)
}

/// Whether a rule (other than `STET`) calculates a cell; such cells cannot
/// be written.
pub fn applies(
    model: &Model,
    cube: &Cube,
    compiled: &Compiled,
    dims: &[Arc<Dimension>],
    coords: &[ElementId],
) -> Result<bool> {
    let _g = DepthGuard::enter()?;
    let kind = kind_of(cube, dims, coords);
    let ctx = Ctx { model, cube, compiled, dims, coords, leaf: false, totals: None };
    for s in compiled.matching(coords) {
        if !qualifier_applies(&s.qualifier, kind) {
            continue;
        }
        // A statement without STET or CONTINUE holds every cell of its
        // area: no need to work its value out a second time to know (a
        // grid asks this for each of its cells).
        if !s.passes {
            return Ok(true);
        }
        match passes_at(&ctx, &s.expr)? {
            RV::Continue => continue,
            RV::Stet => return Ok(false),
            _ => return Ok(true),
        }
    }
    Ok(false)
}

/// Whether a statement of the rules is for the cell (its area holds it
/// and its qualifier fits the cell), whether or not it leaves the cell its
/// value (`STET`, `CONTINUE`): what is told of a cell the reader may not
/// see. Asked of the rules and the dimensions alone, never of data.
pub fn covers(cube: &Cube, compiled: &Compiled, dims: &[Arc<Dimension>], coords: &[ElementId]) -> bool {
    covering_line(cube, compiled, dims, coords).is_some()
}

/// The line of the first statement that is for the cell (see [`covers`]).
pub fn covering_line(cube: &Cube, compiled: &Compiled, dims: &[Arc<Dimension>], coords: &[ElementId]) -> Option<usize> {
    statement_for(compiled, coords, kind_of(cube, dims, coords)).map(|s| s.line)
}

/// Whether a rule gives the cell its value whatever the data: a statement
/// for it that holds every cell of its area (no `STET` or `CONTINUE` in
/// it) is reached whatever the data, the statements before it passing the
/// cell on only to the next (`CONTINUE`, no `STET`). Where one may leave
/// the cell to what is stored, the answer depends on the data (see
/// [`applies`]): `false`. Asked of the rules and the dimensions alone.
pub fn always_applies(cube: &Cube, compiled: &Compiled, dims: &[Arc<Dimension>], coords: &[ElementId]) -> bool {
    let kind = kind_of(cube, dims, coords);
    for s in compiled.matching(coords).filter(|s| qualifier_applies(&s.qualifier, kind)) {
        if !s.passes {
            return true;
        }
        if may_stet(&s.expr) {
            return false;
        }
    }
    false
}

/// The first of the positions `ConsolidateChildren` names whose element
/// at the cell has children, and those children with their weights.
pub(super) fn children_of<'d>(
    dims: &'d [Arc<Dimension>],
    ps: &[usize],
    coords: &[ElementId],
) -> Option<(usize, &'d [(ElementId, f64)])> {
    ps.iter().find_map(|&p| {
        let (d, e) = (&dims[p], coords[p]);
        if d.element_type(e).is_leaf() {
            return None;
        }
        d.owning_hierarchy(e).map(|h| (p, h.children(e)))
    })
}

/// Whether an expression may leave a cell to what is stored: a `STET`
/// anywhere in it, or a sum of children (a cell none of whose named
/// dimensions has children there is left to them).
fn may_stet(e: &CExpr) -> bool {
    e.any(&mut |x| matches!(x, CExpr::Stet | CExpr::ConsolidateChildren(_)))
}

/// What a statement leaves a cell to: `Continue`, `Stet`, or a value (any
/// other variant, not worked out). Only the `IF` conditions on the way to
/// the branch taken are evaluated: a branch that cannot pass the cell on
/// holds it whatever its value, so a write does not compute the totals a
/// rule divides by (every write makes them stale) only to be refused.
pub(super) fn passes_at(ctx: &Ctx<'_>, e: &CExpr) -> Result<RV> {
    if !may_pass(e) {
        return Ok(RV::Num(0.0));
    }
    match e {
        CExpr::Continue => Ok(RV::Continue),
        CExpr::Stet => Ok(RV::Stet),
        CExpr::Call(f, args) if f == "IF" && args.len() == 3 => {
            let c = eval(ctx, &args[0])?;
            if matches!(c, RV::Continue | RV::Stet) {
                return Ok(c);
            }
            passes_at(ctx, if c.num() != 0.0 { &args[1] } else { &args[2] })
        }
        _ => eval(ctx, e),
    }
}

thread_local! {
    /// Cells read through `DB` at a snapshot version, per (cube, version):
    /// a snapshot's data never changes, and rules read the same cells of
    /// lookup cubes over and over.
    pub(super) static SNAPSHOT_READS: std::cell::RefCell<FxHashMap<(usize, u64), FxHashMap<MemoKey, (CellValue, Rests)>>> =
        std::cell::RefCell::new(FxHashMap::default());
}

/// Cells remembered in `SNAPSHOT_READS` before it is emptied.
pub(super) const SNAPSHOT_READS_LIMIT: usize = 1 << 16;

/// The longest text `SNAPSHOT_READS` remembers: the memo lives as long as
/// its thread, and a text may be 64 KB (65,536 of those were 4 GB a thread;
/// with this, 20 MB at most).
const SNAPSHOT_READS_TEXT: usize = 256;

/// What the cells of a cube no rule gives are kept by: its data and its
/// dimensions, as a total changes with the elements under it and their
/// weights. (By the data alone, a thread that had read a total for one query
/// gave it to the next as it was before a weight was changed.)
fn stored_stamp(model: &Model, cube: &Cube, version: u64) -> Result<u64> {
    Ok(mix_version(crate::model::structure_stamp(&model.cube_dims(cube)?), version))
}

/// Reads a cell for `DB`, remembering it when reading a snapshot.
pub(super) fn snapshot_read(model: &Model, cube: &Cube, coords: &[ElementId]) -> Result<CellValue> {
    let Some(version) = cube.snapshot_version() else { return model.read_cell(cube, coords) };
    // A cube with rules: its cells also change with what the rules read
    // (other cubes, attributes), which its own version does not show. (A
    // balance rolled forward kept last month's value under the old rate
    // after a rate attribute was written.)
    // (Worked out once a cube for the evaluation in progress: every `DB`
    // read of the general evaluation found the cube's rules, their
    // compiled form under its lock, the versions of every cube they lead
    // to and their structure again. Micro-optimizations audit 2.)
    let (instance, in_evaluation) = (cube.instance(), DEPTH.with(Cell::get) > 0);
    let known = (in_evaluation && SCRATCH_USED.with(Cell::get))
        .then(|| {
            SCRATCH.with(|s| {
                s.borrow().snapshot_keys.iter().find(|(c, v, _)| *c == instance && *v == version).map(|k| k.2)
            })
        })
        .flatten();
    let key = match known {
        Some(key) => key,
        None => {
            let key = match model.cube_rules(cube).map(|r| r.compiled(model, cube)) {
                Some(c) => match c.as_ref() {
                    Ok(c) => rules_stamp(model, cube, c).map(|s| mix_version(s, version)),
                    Err(_) => Some(stored_stamp(model, cube, version)?),
                },
                None => Some(stored_stamp(model, cube, version)?),
            };
            if in_evaluation {
                scratch_mut(|s| s.snapshot_keys.push((instance, version, key)));
            }
            key
        }
    };
    let Some(version) = key else { return model.read_cell(cube, coords) };
    // (By the cube's own number, not its address: a cube made again where
    // a dropped one was, with the same versions, is another cube.)
    let key = (instance as usize, version);
    let cell = MemoKey::of(coords);
    let kept = SNAPSHOT_READS.with(|m| m.borrow().get(&key).and_then(|c| c.get(&cell).cloned()));
    if let Some((v, _)) = kept.filter(|k| may_take(k.1)) {
        return Ok(v);
    }
    let from = rests_from();
    let v = model.read_cell(cube, coords)?;
    if matches!(&v, CellValue::String(s) if s.len() > SNAPSHOT_READS_TEXT) {
        return Ok(v);
    }
    SNAPSHOT_READS.with(|m| {
        let mut m = m.borrow_mut();
        if m.values().map(FxHashMap::len).sum::<usize>() >= SNAPSHOT_READS_LIMIT || m.len() >= 64 {
            m.clear();
        }
        m.entry(key).or_default().insert(cell, (v.clone(), rests_since(from)));
    });
    Ok(v)
}

pub(super) fn cell_rv(v: CellValue) -> RV {
    match v {
        CellValue::Number(n) => {
            if !n.is_finite() {
                note_undefined();
            }
            RV::Num(n)
        }
        CellValue::String(s) => RV::Str(s),
    }
}

/// Evaluates a sub-expression; CONTINUE and STET anywhere abandon the whole
/// expression (the reference server treats them as control flow, not values).
macro_rules! sub {
    ($ctx:expr, $e:expr) => {{
        let r = eval($ctx, $e)?;
        if matches!(r, RV::Continue | RV::Stet) {
            return Ok(r);
        }
        r
    }};
}

pub(super) fn eval(ctx: &Ctx<'_>, e: &CExpr) -> Result<RV> {
    // Operators in a row are as deep as the row is long, a ladder of
    // conditions as deep as it has steps.
    if matches!(e, CExpr::Bin(..) | CExpr::Call(..)) {
        return crate::with_stack(|| eval_node(ctx, e));
    }
    eval_node(ctx, e)
}

/// A value where text is asked for: a cell of another cube that holds a
/// number is no text, as on the reference server.
fn text_of(e: &CExpr, v: RV) -> String {
    match (e, v) {
        (CExpr::Db(..), RV::Num(_)) => String::new(),
        (_, v) => v.text(),
    }
}

pub(super) fn eval_node(ctx: &Ctx<'_>, e: &CExpr) -> Result<RV> {
    Ok(match e {
        CExpr::Num(n) => RV::Num(*n),
        CExpr::Str(s) => RV::Str(s.clone()),
        CExpr::Stet => RV::Stet,
        CExpr::Continue => RV::Continue,
        CExpr::PerElement(_, pos, inner) if ctx.total(*pos) => eval(ctx, inner)?,
        CExpr::PerElement(id, pos, inner) => {
            let key = (*id, ctx.coords[*pos]);
            if SCRATCH_USED.with(Cell::get) {
                let kept = SCRATCH.with(|s| s.borrow().elements.get(&key).cloned());
                if let Some((v, _)) = kept.filter(|k| may_take(k.1)) {
                    return Ok(v);
                }
            }
            let from = rests_from();
            let v = eval(ctx, inner)?;
            if DEPTH.with(Cell::get) > 0 && !collecting() {
                scratch_mut(|s| {
                    if s.elements.len() < ELEMENT_VALUES {
                        s.elements.insert(key, (v.clone(), rests_since(from)));
                    }
                });
            }
            v
        }
        // Sums the immediate children along the first listed dimension whose
        // current element is consolidated; the children are read with rules,
        // so further dimensions consolidate the same way recursively.
        CExpr::ConsolidateChildren(ps) => {
            // At a total made for a query: its members are its children.
            if let Some((p, total)) = ctx
                .totals
                .and_then(|t| ps.iter().find_map(|&p| t[p].as_ref().filter(|_| ctx.total(p)).map(|m| (p, m.clone()))))
            {
                let mut k = ctx.coords.to_vec();
                let mut sum = crate::value::Sum::default();
                for (m, w) in total.iter() {
                    k[p] = m;
                    sum.add(w * cell_rv(read_from(ctx, &k, std::iter::once(p))?).num());
                }
                return Ok(RV::Num(sum.value()));
            }
            let Some((p, kids)) = children_of(ctx.dims, ps, ctx.coords) else {
                // No named dimension has children here: the cell
                // consolidates as it would without the rule, as on the
                // reference server.
                return Ok(RV::Stet);
            };
            let mut k = ctx.coords.to_vec();
            let mut sum = crate::value::Sum::default();
            for &(child, w) in kids {
                k[p] = child;
                sum.add(w * cell_rv(read_from(ctx, &k, std::iter::once(p))?).num());
            }
            RV::Num(sum.value())
        }
        CExpr::Consolidated(kind, args) => consolidated(ctx, *kind, args)?,
        CExpr::DimElem(p) if ctx.total(*p) => RV::Str(String::new()),
        CExpr::DimElem(p) => RV::Str(ctx.dims[*p].element_name(ctx.coords[*p]).to_string()),
        CExpr::Cell(subst, how) => {
            let mut k = ctx.coords.to_vec();
            for (p, id) in subst {
                k[*p] = *id;
            }
            // At a total of one hierarchy, an element of another is that of
            // the leaves under both.
            if !how.whole && !ctx.leaf && subst.iter().any(|(p, id)| meets(ctx, *p, *id)) {
                return meeting(ctx, subst, &mut k);
            }
            if ctx.totals.is_some() {
                return Ok(cell_rv(read_from(ctx, &k, subst.iter().map(|(p, _)| *p))?));
            }
            // A leaf no statement can calculate: straight from the store.
            if how.plain && ctx.leaf {
                return Ok(cell_rv(ctx.cube.read(ctx.dims, &k, crate::model::structure_stamp(ctx.dims))));
            }
            // Same cube: recurse directly (no model lookups).
            cell_rv(read(ctx.model, ctx.cube, ctx.compiled, ctx.dims, &k)?.0)
        }
        CExpr::Neg(x) => RV::Num(-sub!(ctx, x).num()),
        CExpr::Not(x) => RV::Num(if sub!(ctx, x).num() != 0.0 { 0.0 } else { 1.0 }),
        CExpr::Bin(op, a, b) => {
            // Short-circuit logic.
            if matches!(op, Op::And | Op::Or) {
                let l = sub!(ctx, a).num() != 0.0;
                if *op == Op::And && !l {
                    return Ok(RV::Num(0.0));
                }
                if *op == Op::Or && l {
                    return Ok(RV::Num(1.0));
                }
                return Ok(RV::Num(f64::from(u8::from(sub!(ctx, b).num() != 0.0))));
            }
            // A product with a factor of 0 is 0, the other factor not
            // worked out when it is the second (see `times`). Not while the
            // cells of other nodes are being noted: they read as empty then,
            // and the other factor's cells are wanted too.
            if *op == Op::Mul {
                let l = sub!(ctx, a).num();
                if l == 0.0 && !super::remote::collecting() {
                    return Ok(RV::Num(0.0));
                }
                return Ok(RV::Num(times(l, sub!(ctx, b).num())));
            }
            let (l, r) = (sub!(ctx, a), sub!(ctx, b));
            let bool_num = |b: bool| RV::Num(f64::from(u8::from(b)));
            match op {
                Op::Add => RV::Num(l.num() + r.num()),
                Op::Sub => RV::Num(l.num() - r.num()),
                Op::Mul => unreachable!("above"),
                Op::Div => RV::Num(divide(l.num(), r.num())),
                Op::SafeDiv => {
                    let d = r.num();
                    RV::Num(if d == 0.0 { 0.0 } else { l.num() / d })
                }
                Op::Pow => RV::Num(l.num().powf(r.num())),
                Op::Concat => RV::Str(text_of(a, l) + &text_of(b, r)),
                Op::Eq => bool_num(l.num() == r.num()),
                Op::Ne => bool_num(l.num() != r.num()),
                Op::Lt => bool_num(l.num() < r.num()),
                Op::Gt => bool_num(l.num() > r.num()),
                Op::Le => bool_num(l.num() <= r.num()),
                Op::Ge => bool_num(l.num() >= r.num()),
                Op::SEq => bool_num(crate::scalar::text_order(&l.as_text(), &r.as_text()).is_eq()),
                Op::SNe => bool_num(crate::scalar::text_order(&l.as_text(), &r.as_text()).is_ne()),
                Op::SLt => bool_num(crate::scalar::text_order(&l.as_text(), &r.as_text()).is_lt()),
                Op::SGt => bool_num(crate::scalar::text_order(&l.as_text(), &r.as_text()).is_gt()),
                Op::SLe => bool_num(crate::scalar::text_order(&l.as_text(), &r.as_text()).is_le()),
                Op::SGe => bool_num(crate::scalar::text_order(&l.as_text(), &r.as_text()).is_ge()),
                Op::And | Op::Or => unreachable!(),
            }
        }
        CExpr::Db(cube, args) => {
            // (A cube named outright is not copied to be looked up.)
            let name: std::borrow::Cow<'_, str> = match &**cube {
                CExpr::Str(s) => std::borrow::Cow::Borrowed(s.as_ref()),
                _ => std::borrow::Cow::Owned(sub!(ctx, cube).text()),
            };
            let target = ctx.model.cube(&name)?;
            let tdims = ctx.model.cube_dims(target)?;
            let mut k = Vec::with_capacity(args.len());
            // The totals the cell read stands at (see `read_total`).
            let mut far: Vec<Option<Total>> = Vec::new();
            for (a, d) in args.iter().zip(tdims.iter()) {
                // `!Dim` over the same dimension: the element id as is.
                if let CExpr::DimElem(p) = a {
                    if ctx.dims.get(*p).is_some_and(|own| Arc::ptr_eq(own, d)) {
                        if let Some(t) = ctx.totals.and_then(|t| t[*p].as_ref()) {
                            far.resize(k.len(), None);
                            far.push(Some(t.clone()));
                        }
                        k.push(ctx.coords[*p]);
                        continue;
                    }
                }
                // A per-element argument of a fixed cube names the same
                // element every time: resolved once per element.
                let per_element = match (a, &**cube) {
                    (CExpr::PerElement(id, pos, _), CExpr::Str(_))
                        if DEPTH.with(Cell::get) > 0 && ctx.totals.is_none() =>
                    {
                        Some((*id, ctx.coords[*pos]))
                    }
                    _ => None,
                };
                let known = per_element
                    .filter(|_| SCRATCH_USED.with(Cell::get))
                    .and_then(|key| SCRATCH.with(|s| s.borrow().targets.get(&key).copied()))
                    .filter(|k| may_take(k.1));
                let found = match known {
                    Some((found, _)) => found,
                    None => {
                        let from = rests_from();
                        let found = lookup(d, &sub!(ctx, a).as_text());
                        if let Some(key) = per_element.filter(|_| !collecting()) {
                            scratch_mut(|s| {
                                if s.targets.len() < ELEMENT_VALUES {
                                    s.targets.insert(key, (found, rests_since(from)));
                                }
                            });
                        }
                        found
                    }
                };
                match found {
                    Some(id) => k.push(id),
                    // An unknown element reads as empty: the empty text
                    // where the cell asked for is one of text (its last
                    // element says), 0 otherwise. (0 for both, a text
                    // looked up at no element showed as "0".)
                    None => {
                        let of_text = args.len() == tdims.len()
                            && match (args.last(), tdims.last()) {
                                (Some(last), Some(d)) if !std::ptr::eq(last, a) => {
                                    lookup(d, &sub!(ctx, last).as_text())
                                        .is_some_and(|e| d.element_type(e) == crate::dimension::ElementType::String)
                                }
                                _ => false,
                            };
                        return Ok(if of_text { RV::Str(String::new()) } else { RV::Num(0.0) });
                    }
                }
            }
            if k.len() != tdims.len() {
                return Err(Error::invalid(format!("DB('{name}', ...) needs {} element arguments", tdims.len())));
            }
            if !far.is_empty() {
                far.resize(k.len(), None);
                // (Another node's cube is read there, as its other cells
                // are: this node's copy of it holds nothing.)
                return Ok(cell_rv(routed(|r| match r {
                    Some(r) => {
                        if !r.local(target) {
                            note_cross_read(ctx.cube, target);
                        }
                        routed_total(r, ctx.model, target, &k, &far)
                    }
                    None if reads_blind() => Err(unrouted(target)),
                    None => read_total(ctx.model, target, &k, &far),
                })?));
            }
            cell_rv(routed(|r| match r {
                Some(r) => {
                    if !r.local(target) {
                        note_cross_read(ctx.cube, target);
                    }
                    routed_read(r, ctx.model, target, &k)
                }
                // (Work handed to this thread by one with a router that
                // was not asked whether the cubes are here: this node's
                // copy of the cube may not be the cube.)
                None if reads_blind() => Err(unrouted(target)),
                None => snapshot_read(ctx.model, target, &k),
            })?)
        }
        CExpr::Call(f, args) => call(ctx, *f, args)?,
    })
}

/// What a rule's read of another cube on a thread without its work's
/// router is answered with.
fn unrouted(target: &Cube) -> Error {
    debug_assert!(false, "DB() of {} on a thread without its work's router", target.name());
    Error::invalid(format!(
        "internal: cube '{}' read by a rule on a thread that does not know which node holds it",
        target.name()
    ))
}

/// Whether a reference's element is met with the cell's own total.
fn meets(ctx: &Ctx<'_>, p: usize, id: ElementId) -> bool {
    match ctx.totals.and_then(|t| t[p].as_ref()).filter(|t| !t.leaf) {
        Some(total) => total.of.iter().any(|own| ctx.dims[p].meets(*own, id)),
        None => ctx.dims[p].meets(ctx.coords[p], id),
    }
}

/// The elements of other hierarchies a reference's element is met with, and
/// itself; and the leaves under all of them, with the products of their
/// weights.
fn meet_at(ctx: &Ctx<'_>, p: usize, id: ElementId) -> (Vec<ElementId>, Vec<(ElementId, f64)>) {
    let d = &ctx.dims[p];
    let own = ctx.totals.and_then(|t| t[p].as_ref()).filter(|t| !t.leaf);
    let mut of: Vec<ElementId> = match own {
        Some(total) => total.of.iter().copied().filter(|own| d.meets(*own, id)).collect(),
        None => vec![ctx.coords[p]],
    };
    let mut leaves = d.met(of[0], id);
    for more in &of[1..] {
        let under = d.leaf_weights(*more);
        leaves = leaves.into_iter().filter_map(|(l, w)| under.weight_of(l).map(|x| (l, w * x))).collect();
    }
    leaves.retain(|(_, w)| *w != 0.0);
    of.push(id);
    (of, leaves)
}

/// The cell a reference names where its elements meet the cell's totals of
/// other hierarchies: the total of the leaves under both, each by its
/// weights, worked out as one made for a query is.
fn meeting(ctx: &Ctx<'_>, subst: &[(usize, ElementId)], k: &mut [ElementId]) -> Result<RV> {
    let mut totals: Vec<Option<Total>> = match ctx.totals {
        Some(t) => t.to_vec(),
        None => vec![None; k.len()],
    };
    for (p, id) in subst {
        totals[*p] = None;
        if !meets(ctx, *p, *id) {
            continue;
        }
        let (of, leaves) = meet_at(ctx, *p, *id);
        match leaves.as_slice() {
            [] if Cube::is_text(ctx.dims, k) => return Ok(RV::Str(String::new())),
            [] => return Ok(RV::Num(0.0)),
            [(leaf, w)] if *w == 1.0 => k[*p] = *leaf,
            all => {
                k[*p] = all[0].0;
                totals[*p] = Some(Total::met(&of, all));
            }
        }
    }
    Ok(cell_rv(if totals.iter().any(Option::is_some) {
        read_total(ctx.model, ctx.cube, k, &totals)?
    } else {
        read(ctx.model, ctx.cube, ctx.compiled, ctx.dims, k)?.0
    }))
}

/// The values of the cells that can hold something in a region opened
/// around figures (see `read_around`).
struct Around {
    /// The position opened, and the cells by their element there.
    at: usize,
    by: FxHashMap<ElementId, Vec<(Box<[ElementId]>, f64)>>,
    len: usize,
}

/// The figure worked out before this one on the thread, and the regions
/// read around figures so far (see `read_around`).
#[derive(Default)]
struct FigureBefore {
    cube: usize,
    /// Its region, by position (`region_parts`).
    parts: Vec<u64>,
    /// Whether listing the cells of a figure of this cube took long enough
    /// for a set to be kept for the regions inside its own.
    slow: bool,
    /// The regions read around figures, by what they are of (cube, state
    /// of the data, the positions left as they were): their cells' values,
    /// or `None` for one that was not read.
    around: FxHashMap<u64, Option<Arc<Around>>>,
    /// The cells those hold together.
    held: usize,
}

/// Most cells a region read around a figure holds, and most held on a
/// thread by all of them (past it they are let go and read again).
const AROUND_MOST: usize = 1 << 18;
const AROUND_HELD: usize = 1 << 21;

thread_local! {
    static FIGURE_BEFORE: std::cell::RefCell<FigureBefore> = std::cell::RefCell::new(FigureBefore::default());
}

/// The cells around a figure's region, read once for the figures beside
/// it: where the figure before, of the same cube, took long to list and
/// was of another region (the highest bill of the next substation's meters,
/// in the same month), the cells that can hold something are listed for
/// every leaf of one position's dimension and read as one block, and this
/// figure and the ones after it take their cells from it. (Each listed its
/// own, 30 ms a figure, and read its few cells one by one, each bill
/// through every total it is made of: the highest bill of the 27 meters
/// under each of 1,500 substations in each month of a year took 112 s,
/// 19.8 million single reads for 86,711 bills.) One position is opened,
/// that of the dimension with the most elements, the others kept as they
/// are: 27 meters in a month are opened to every meter, not to every month.
fn read_around(
    model: &Model,
    cube: &Cube,
    rules: Option<&Compiled>,
    dims: &[Arc<Dimension>],
    region: &Region,
    parts: &[u64],
    version: u64,
) -> Result<Option<Arc<Around>>> {
    let Some(p) = (0..parts.len()).max_by_key(|p| dims[*p].id_capacity()) else { return Ok(None) };
    let mut of = parts.to_vec();
    of[p] = p as u64;
    let of = region_fingerprint(&of) ^ version ^ (cube.instance() as usize as u64).rotate_left(32);
    let (known, open) = FIGURE_BEFORE.with(|b| {
        let b = b.borrow();
        let beside = b.cube == cube.instance() as usize && b.slow && b.parts.as_slice() != parts;
        (b.around.get(&of).cloned(), beside)
    });
    match known {
        Some(around) => return Ok(around),
        None if !open => return Ok(None),
        None => {}
    }
    let keep = |around: Option<Arc<Around>>| {
        FIGURE_BEFORE.with(|b| {
            let mut b = b.borrow_mut();
            let more = around.as_ref().map_or(0, |a| a.len);
            if b.held + more > AROUND_HELD || b.around.len() >= 4096 {
                b.around.clear();
                b.held = 0;
            }
            b.held += more;
            b.around.insert(of, around.clone());
        });
        around
    };
    let leaves: FxHashSet<ElementId> =
        dims[p].hierarchies().flat_map(|h| h.members()).filter(|e| leaf_number(dims, p, *e)).collect();
    if region[p].as_ref().is_none_or(|r| r.len() >= leaves.len()) {
        return Ok(keep(None));
    }
    let mut wide = region.clone();
    wide[p] = Some(Arc::new(leaves));
    // (Kept for the regions inside it as any set that takes long to list is.)
    let keys = nonzero_keys(model, cube, rules, dims, &wide, 0, true)?;
    let Some(keys) = keys.filter(|k| k.boxes().is_empty() && k.len() >= KERNEL_MIN_GIVEN && k.len() <= AROUND_MOST)
    else {
        return Ok(keep(None));
    };
    let flat: Vec<ElementId> = keys.iter().flat_map(|k| k.to_vec()).collect();
    let refs: Vec<&[ElementId]> = flat.chunks_exact(dims.len().max(1)).collect();
    let mut around = Around { at: p, by: FxHashMap::default(), len: refs.len() };
    for (k, v) in refs.iter().zip(model.read_many(cube, &refs)?) {
        // (Text among them: not a region of numbers to stand for its cells.)
        let CellValue::Number(v) = v else { return Ok(keep(None)) };
        if v != 0.0 {
            around.by.entry(k[p]).or_default().push(((*k).into(), v));
        }
    }
    Ok(keep(Some(Arc::new(around))))
}

/// `ConsolidatedAvg`, `ConsolidatedCount`, `ConsolidatedMin`, `ConsolidatedMax`
/// and `ConsolidatedCountUnique`: a figure over the leaf cells under the
/// cell the arguments name. The flag's bit 1 weights the values as the
/// consolidation does; bit 2 leaves the empty cells out. Only the cells that
/// can be non-zero are read; the empty ones are counted, not visited.
pub(super) fn consolidated(ctx: &Ctx<'_>, kind: ConsKind, args: &[CExpr]) -> Result<RV> {
    let mut vals = Vec::with_capacity(args.len());
    for a in args {
        vals.push(sub!(ctx, a));
    }
    // (Without a value where it is NaN: a cell under it has none, or what
    // it names is not there.)
    let v = figure(
        |(_, read): &(f64, Option<(&Cube, Region)>)| {
            let Some((target, region)) = read else { return Ok(false) };
            let compiled = ctx.model.compiled_rules(target);
            let Some(rules) = compiled.as_deref().and_then(|c| c.as_ref().ok()) else { return Ok(false) };
            let dims = ctx.model.cube_dimensions(target)?;
            rests_beneath(ctx.model, target, rules, &dims, Under::Leaves(region), true)
        },
        || {
            let mut read = None;
            Ok((consolidated_figure(ctx, kind, args, &vals, &mut read)?, read))
        },
    )?;
    Ok(cell_rv(CellValue::Number(v.0)))
}

/// The figure of `consolidated`, its arguments worked out. `read` is given
/// the cube and leaves it reads (none where it reads no cell).
fn consolidated_figure<'m>(
    ctx: &Ctx<'m>,
    kind: ConsKind,
    args: &[CExpr],
    vals: &[RV],
    read: &mut Option<(&'m Cube, Region)>,
) -> Result<f64> {
    let head = if kind == ConsKind::CountUnique { 3 } else { 2 };
    if vals.len() < head {
        return Err(Error::invalid("a Consolidated function needs a flag and a cube name"));
    }
    let flag = vals[0].num() as i64;
    let (weighted, skip_empty) = (flag & 1 != 0, flag & 2 != 0);
    // (An empty cube name: the rules' own cube.)
    let name = vals[head - 1].text();
    let own = name.trim().is_empty();
    let name = if own { ctx.cube.name().to_string() } else { name };
    // A cube or element that is not there makes an error cell (unlike DB,
    // which reads it as empty), as on the reference server.
    let Ok(target) = ctx.model.cube(&name) else { return Ok(f64::NAN) };
    let dims = ctx.model.cube_dimensions(target)?;
    let elements = &vals[head..];
    if elements.len() != dims.len() {
        return Err(Error::invalid(format!(
            "a Consolidated function on '{name}' needs {} element arguments",
            dims.len()
        )));
    }
    let unique_at = match kind {
        ConsKind::CountUnique => {
            let dim = NameKey::new(&vals[1].as_text());
            match dims.iter().position(|d| NameKey::new(d.name()) == dim) {
                Some(p) => Some(p),
                None => return Err(Error::invalid(format!("'{}' is not a dimension of '{name}'", vals[1].text()))),
            }
        }
        _ => None,
    };
    // Per position: the leaves under the element, with their weights.
    let mut weights: Vec<FxHashMap<ElementId, f64>> = Vec::with_capacity(dims.len());
    let mut named: Vec<ElementId> = Vec::with_capacity(dims.len());
    // The leaves under the element of the dimension counted, those of
    // weight 0 too: counted as elements they are all there, as on the
    // reference server (a total netting meters at 1, -1 and 0 counted
    // 6,348 there and 5,284 here).
    let mut leaves_counted = 0usize;
    let mut at_met = false;
    for (i, (d, v)) in dims.iter().zip(elements).enumerate() {
        // `!Dim` where members of two hierarchies meet: their leaves.
        if let CExpr::DimElem(p) = &args[head + i] {
            let own = ctx.dims.get(*p).is_some_and(|own| Arc::ptr_eq(own, d));
            let met = ctx.totals.and_then(|t| t[*p].as_ref()).filter(|t| own && !t.leaf && !t.of.is_empty());
            if let Some(total) = met {
                at_met = true;
                named.push(total.members.first().copied().unwrap_or(0));
                if unique_at == Some(i) {
                    leaves_counted = total.members.len();
                }
                weights.push(total.iter().collect());
                continue;
            }
        }
        // `!Dim` over the same dimension: the element itself, of whichever
        // hierarchy. (A name is looked for in the other hierarchies only
        // where the cube is named, as on the reference server.)
        let found = match &args[head + i] {
            CExpr::DimElem(p) if !ctx.total(*p) && ctx.dims.get(*p).is_some_and(|own| Arc::ptr_eq(own, d)) => {
                Some(ctx.coords[*p])
            }
            _ if own => lookup_leaf(d, &v.as_text()),
            _ => lookup(d, &v.as_text()),
        };
        let Some(e) = found else { return Ok(f64::NAN) };
        named.push(e);
        // (A leaf under the element with weight 0 is not counted, as
        // on the reference server: the average of a total weighting
        // three months 1e-7, 1e7 and 0 is that of the first two.)
        if unique_at == Some(i) {
            // (Under a leaf there are none, a total of the other dimensions
            // too: a meter over a quarter counts 0 there.)
            leaves_counted = if d.element_type(e) == ElementType::Consolidated { d.leaves_beneath(e) } else { 0 };
        }
        weights.push(d.leaf_weights(e).iter().filter(|(_, w)| *w != 0.0).collect());
    }
    // (Nothing to consolidate where every element is a leaf: empty, as on
    // the reference server.)
    if !at_met && named.iter().zip(dims.iter()).all(|(e, d)| d.element_type(*e) != ElementType::Consolidated) {
        return Ok(0.0);
    }
    // The elements counted whatever their cells hold: no cell is read for
    // them. (Each was, and its candidates listed: the meters under each
    // of 1,507 totals took 2 s to count.)
    if kind == ConsKind::CountUnique && !skip_empty {
        return Ok(leaves_counted as f64);
    }
    let total = weights.iter().fold(1.0f64, |a, w| a * w.len() as f64);
    let region: Region =
        weights.iter().map(|w| Some(Arc::new(w.keys().copied().collect::<FxHashSet<ElementId>>()))).collect();
    *read = Some((target, region.clone()));
    let compiled = ctx.model.compiled_rules(target);
    let rules = compiled.as_deref().and_then(|c| c.as_ref().ok());
    // Kept while the target's cells, what its rules read and the
    // dimensions are as they were: a figure that is the same for every row
    // of a grid (a price list's peak beside each unit) was worked out again
    // for each, over 180,000 rolled-forward prices.
    let version = match rules {
        Some(c) => rules_stamp(ctx.model, target, c),
        None => Some(mix_version(crate::model::structure_stamp(&dims), target.read_version())),
    };
    // (A total made for a query is no element to keep it by.)
    let kept_key = version.filter(|_| !at_met).map(|v| ConsolidatedKey {
        cube: target.instance() as usize,
        version: v,
        kind: kind as u8,
        flag,
        unique_at: unique_at.map_or(u32::MAX, |p| p as u32),
        elements: named.clone().into_boxed_slice(),
    });
    if let Some(k) = &kept_key {
        if let Some(Some(v)) = CONSOLIDATED_KEPT.read(&k.elements, |m| m.get(k).copied()) {
            return Ok(v);
        }
    }
    let parts = region_parts(&region);
    let around = match version {
        Some(v) => read_around(ctx.model, target, rules, &dims, &region, &parts, v)?,
        None => None,
    };
    // (With the cells read around it, the figure lists none of its own.)
    let listing = std::time::Instant::now();
    let keys = match &around {
        Some(_) => None,
        None => match nonzero_keys(ctx.model, target, rules, &dims, &region, 0, true)? {
            Some(keys) => Some(keys),
            None => {
                return Err(Error::invalid(format!("the cells under a consolidation of '{name}' cannot be listed")))
            }
        },
    };
    let slow = keys.is_some() && listing.elapsed() >= tuning::wide_set();
    FIGURE_BEFORE.with(|b| {
        let mut b = b.borrow_mut();
        // (Slow once, the figures of the cube are taken to be: the ones
        // that follow take their cells from the set around them and are
        // quick for it.)
        b.slow = slow || (b.slow && b.cube == target.instance() as usize);
        b.cube = target.instance() as usize;
        b.parts = parts;
    });
    let (mut sum, mut filled, mut min, mut max) =
        (crate::value::Sum::default(), 0.0f64, f64::INFINITY, f64::NEG_INFINITY);
    let mut unique: FxHashSet<ElementId> = FxHashSet::default();
    let mut add = |k: &[ElementId], v: f64| {
        if v == 0.0 {
            return;
        }
        let v =
            if weighted { k.iter().zip(&weights).fold(v, |a, (e, w)| a * w.get(e).copied().unwrap_or(1.0)) } else { v };
        sum.add(v);
        filled += 1.0;
        min = min.min(v);
        max = max.max(v);
        if let Some(p) = unique_at {
            unique.insert(k[p]);
        }
    };
    // The cells are read in blocks (rule cells by the kernels), not one by one.
    let arity = dims.len();
    let mut pending: Vec<ElementId> = Vec::with_capacity(CONSOLIDATED_BLOCK * arity);
    let flush = |pending: &mut Vec<ElementId>, add: &mut dyn FnMut(&[ElementId], f64)| -> Result<()> {
        if pending.is_empty() {
            return Ok(());
        }
        crate::cancel::check()?;
        let refs: Vec<&[ElementId]> = pending.chunks_exact(arity.max(1)).collect();
        let values = ctx.model.read_many(target, &refs)?;
        for (k, v) in refs.iter().zip(values) {
            add(k, cell_rv(v).num());
        }
        pending.clear();
        Ok(())
    };
    // Read around the figure already: the cells of a region around this
    // one that hold something, each with its value. (The list of one region
    // alone is the looser: 19 cells a figure of which 5 can hold anything,
    // the others read one by one to find out.) In the order of their keys.
    if let Some(around) = &around {
        let mut mine: Vec<&(Box<[ElementId]>, f64)> =
            region[around.at].iter().flat_map(|r| r.iter()).filter_map(|e| around.by.get(e)).flatten().collect();
        mine.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        for (k, v) in mine {
            add(k, *v);
        }
    }
    let keys = keys.unwrap_or_else(|| Arc::new(KeySet::empty(arity)));
    for k in keys.iter() {
        pending.extend_from_slice(&k);
        if pending.len() >= CONSOLIDATED_BLOCK * arity {
            flush(&mut pending, &mut add)?;
        }
    }
    keys.for_each_box_block(4096, |block| {
        for k in block.iter() {
            pending.extend_from_slice(&k);
        }
        if pending.len() >= CONSOLIDATED_BLOCK * arity {
            flush(&mut pending, &mut add)?;
        }
        Ok(())
    })?;
    flush(&mut pending, &mut add)?;
    let cells = if skip_empty { filled } else { total };
    // Empty cells count as zeros unless they are left out.
    if !skip_empty && filled < total {
        min = min.min(0.0);
        max = max.max(0.0);
    }
    let value = match kind {
        ConsKind::Avg if cells == 0.0 => 0.0,
        ConsKind::Avg => sum.value() / cells,
        ConsKind::Count => cells,
        ConsKind::Min if min.is_finite() => min,
        ConsKind::Max if max.is_finite() => max,
        ConsKind::Min | ConsKind::Max => 0.0,
        ConsKind::CountUnique if skip_empty => unique.len() as f64,
        // (Without the empty cells left out: answered above.)
        ConsKind::CountUnique => leaves_counted as f64,
    };
    if let Some(k) = kept_key {
        let share = crate::striped::share(CONSOLIDATED_KEPT_MAX);
        CONSOLIDATED_KEPT.write(&k.elements.clone(), |kept| {
            if kept.len() >= share {
                kept.clear();
            }
            kept.insert(k, value);
        });
    }
    Ok(value)
}

/// Cells a `Consolidated...` function reads at a time.
pub(super) const CONSOLIDATED_BLOCK: usize = 1 << 16;
/// Most figures of `Consolidated...` functions kept (then all are dropped).
pub(super) const CONSOLIDATED_KEPT_MAX: usize = 1 << 16;

/// What a `Consolidated...` function was asked: of which cube, at which
/// version of what it reads, and over which cell.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct ConsolidatedKey {
    pub(super) cube: usize,
    pub(super) version: u64,
    pub(super) kind: u8,
    pub(super) flag: i64,
    pub(super) unique_at: u32,
    pub(super) elements: Box<[ElementId]>,
}

/// (Striped by cell: one mutex for the process was taken by every rule of
/// every cube asking for one.)
pub(super) static CONSOLIDATED_KEPT: std::sync::LazyLock<crate::striped::Striped<FxHashMap<ConsolidatedKey, f64>>> =
    std::sync::LazyLock::new(Default::default);

/// A dimension argument of a rule function: `'Dim'` or the reference server's `'Dim:Hierarchy'`.
pub(super) struct DimH {
    pub(super) d: Arc<Dimension>,
    pub(super) hier: Option<String>,
}

impl std::ops::Deref for DimH {
    type Target = Dimension;
    fn deref(&self) -> &Dimension {
        &self.d
    }
}

impl DimH {
    pub(super) fn hierarchy(&self) -> Option<&crate::dimension::Hierarchy> {
        match &self.hier {
            Some(h) => self.d.hierarchy(h),
            None => self.d.default_hierarchy().or_else(|| self.d.hierarchies().next()),
        }
    }

    pub(super) fn lookup(&self, name: &str) -> Option<ElementId> {
        match &self.hier {
            Some(_) => self.d.try_lookup_in(self.hierarchy()?, name),
            None => lookup_own(&self.d, name),
        }
    }
}

/// A dimension as the element functions name it (`Dim` or
/// `Dim:Hierarchy`); `None` where that names nothing: the functions read
/// nothing then.
pub(super) fn dim_by_name(ctx: &Ctx<'_>, name: &str) -> Option<DimH> {
    let (d, hn) = ctx.model.dimension_and_hierarchy(name)?;
    hn.is_none_or(|h| d.hierarchy(h).is_some()).then(|| DimH { d: d.clone(), hier: hn.map(str::to_string) })
}

pub(super) fn call(ctx: &Ctx<'_>, f: Func, args: &[CExpr]) -> Result<RV> {
    // Arguments are evaluated up front (IF only evaluates the branch it
    // takes); CONTINUE / STET in an argument abandon the call.
    let evaluated: Option<Vec<RV>> = if f.kind == FuncKind::If {
        None
    } else {
        let mut vals = Vec::with_capacity(args.len());
        for a in args {
            vals.push(sub!(ctx, a));
        }
        Some(vals)
    };
    let arg = |i: usize| -> Result<RV> {
        match (&evaluated, args.get(i)) {
            (Some(vals), Some(_)) => Ok(vals[i].clone()),
            (None, Some(a)) => eval(ctx, a),
            _ => Err(Error::invalid(format!("{f}() is missing argument {}", i + 1))),
        }
    };
    // (Read where they were evaluated: a text argument was copied to be
    // handed out and again to be read, a number asked of one likewise.)
    let num = |i: usize| -> Result<f64> {
        match (&evaluated, args.get(i)) {
            (Some(vals), Some(_)) => Ok(vals[i].num()),
            _ => Ok(arg(i)?.num()),
        }
    };
    let text = |i: usize| -> Result<String> {
        match (&evaluated, args.get(i)) {
            (Some(vals), Some(_)) => Ok(vals[i].text()),
            _ => Ok(arg(i)?.text()),
        }
    };
    // Element functions: (dimension, element) arguments. A dimension that
    // does not exist reads as nothing (empty text, 0), as on the reference
    // server, not as an error.
    let elem = |di: usize, ei: usize| -> Result<Option<(DimH, ElementId)>> {
        let Some(mut d) = dim_by_name(ctx, &text(di)?) else { return Ok(None) };
        let name = text(ei)?;
        // `Hierarchy:Element` names an element of an alternate hierarchy: what
        // is asked about it (its children, parents, level) is asked in that
        // hierarchy, not in the default one.
        if d.hier.is_none() && d.hierarchy().is_none_or(|h| d.d.try_lookup_in(h, &name).is_none()) {
            if let Some((hn, en)) = name.split_once(':') {
                if !hn.trim().is_empty() && d.d.hierarchy(hn.trim()).is_some() {
                    d.hier = Some(hn.trim().to_string());
                    let e = d.lookup(en.trim());
                    return Ok(e.map(|e| (d, e)));
                }
            }
        }
        let e = d.lookup(&name);
        Ok(e.map(|e| (d, e)))
    };
    Ok(match f.kind {
        FuncKind::If => {
            let c = arg(0)?;
            if matches!(c, RV::Continue | RV::Stet) {
                return Ok(c);
            }
            if c.num() != 0.0 {
                arg(1)?
            } else {
                arg(2)?
            }
        }
        FuncKind::AttributeCell => match elem(0, 1)? {
            Some((d, e)) => {
                let attr = text(2)?;
                match ctx.model.attribute(&d, &attr, e)?.map(std::borrow::Cow::into_owned) {
                    Some(AttrValue::Number(n)) => cell_rv(CellValue::Number(n)),
                    Some(AttrValue::Text(t)) => RV::Str(t),
                    None if d.attribute(&attr).is_some_and(|a| a.kind != AttributeKind::Numeric) => {
                        RV::Str(String::new())
                    }
                    None => RV::Num(0.0),
                }
            }
            None => RV::Num(0.0),
        },
        FuncKind::Attribute { number } => match elem(0, 1)? {
            Some((d, e)) => {
                let attr = text(2)?;
                match (ctx.model.attribute(&d, &attr, e)?.as_deref(), number) {
                    (Some(AttrValue::Number(n)), true) => cell_rv(CellValue::Number(*n)),
                    (Some(AttrValue::Text(t)), true) => RV::Num(t.trim().parse().unwrap_or(0.0)),
                    // (A number is no text, as on the reference server.)
                    (Some(AttrValue::Number(_)), false) => RV::Str(String::new()),
                    (Some(AttrValue::Text(t)), false) => RV::Str(t.clone()),
                    (None, true) => RV::Num(0.0),
                    (None, false) => RV::Str(String::new()),
                }
            }
            None => {
                if number {
                    RV::Num(0.0)
                } else {
                    RV::Str(String::new())
                }
            }
        },
        FuncKind::TabDim => {
            let name = match ctx.model.cube(&text(0)?) {
                // (Place 0 is no dimension's, as past the last.)
                Ok(c) => match num(1)? as usize {
                    0 => String::new(),
                    place => c.dimensions().get(place - 1).cloned().unwrap_or_default(),
                },
                Err(_) => String::new(),
            };
            RV::Str(name)
        }
        FuncKind::DNext => match elem(0, 1)? {
            Some((d, e)) => RV::Str(
                d.hierarchy()
                    .and_then(|h| h.index_of(e).and_then(|i| h.member_at(i + 1)))
                    .map(|x| d.element_name(x).to_string())
                    .unwrap_or_default(),
            ),
            // (After a name that is no element's, the first.)
            None => match dim_by_name(ctx, &text(0)?) {
                Some(d) => RV::Str(
                    d.hierarchy()
                        .and_then(|h| h.member_at(0))
                        .map(|x| d.element_name(x).to_string())
                        .unwrap_or_default(),
                ),
                None => RV::Str(String::new()),
            },
        },
        FuncKind::DnLev => {
            let Some(d) = dim_by_name(ctx, &text(0)?) else { return Ok(RV::Num(0.0)) };
            RV::Num(d.hierarchy().map_or(0.0, |h| {
                // (The highest level, kept with the hierarchy: not a walk of
                // every member at every cell.)
                if h.is_empty() {
                    0.0
                } else {
                    f64::from(d.levels(h).max() + 1)
                }
            }))
        }
        // The element functions: the dimension, hierarchy and elements are
        // found here (a rule names an alternate hierarchy as
        // `Dimension:Hierarchy` or `Hierarchy:Element`); the answers are
        // `ElementFn`'s, as for processes.
        FuncKind::Element(op) => {
            use crate::dimension::{ElementAnswer, ElementFn};
            let given = |a: ElementAnswer| match a {
                ElementAnswer::Num(n) => RV::Num(n),
                ElementAnswer::Text(t) => RV::Str(t),
            };
            given(match op {
                ElementFn::Size | ElementFn::Name => {
                    let Some(d) = dim_by_name(ctx, &text(0)?) else { return Ok(given(op.nothing())) };
                    let place = if op == ElementFn::Name { num(1)? as usize } else { 0 };
                    match d.hierarchy() {
                        Some(h) => op.answer(&d, h, None, None, place),
                        None => op.nothing(),
                    }
                }
                ElementFn::IsAncestor | ElementFn::IsParent | ElementFn::IsComponent | ElementFn::Weight => {
                    let Some(d) = dim_by_name(ctx, &text(0)?) else { return Ok(given(op.nothing())) };
                    let (a, b) = (d.lookup(&text(1)?), d.lookup(&text(2)?));
                    match d.hierarchy() {
                        Some(h) if a.is_some() && b.is_some() => op.answer(&d, h, a, b, 0),
                        _ => op.nothing(),
                    }
                }
                _ => match elem(0, 1)? {
                    Some((d, e)) => {
                        let place =
                            if matches!(op, ElementFn::Parent | ElementFn::Child) { num(2)? as usize } else { 0 };
                        let typed = match op {
                            ElementFn::Type => ctx.model.attribute_type(&d, e),
                            _ => None,
                        };
                        match (typed, d.hierarchy()) {
                            (Some(t), _) => ElementAnswer::Text(t.into()),
                            (None, Some(h)) => op.answer(&d, h, Some(e), None, place),
                            (None, None) => op.nothing(),
                        }
                    }
                    None => op.nothing(),
                },
            })
        }
        // (By the element, not its name: a consolidation of another
        // hierarchy can have the same one.)
        FuncKind::ElementIn => {
            let (Some(CExpr::Str(of)), Some(CExpr::DimElem(p))) = (args.first(), args.get(1)) else { unreachable!() };
            let d = &ctx.dims[*p];
            let there = of
                .split_once(':')
                .and_then(|(_, h)| d.hierarchy(h))
                .is_some_and(|h| h.index_of(ctx.coords[*p]).is_some());
            RV::Str(if there && !ctx.total(*p) { d.element_name(ctx.coords[*p]).to_string() } else { String::new() })
        }
        FuncKind::IsLeaf if (0..ctx.coords.len()).any(|p| ctx.total(p)) => RV::Num(0.0),
        FuncKind::IsLeaf => {
            // (Of a cell of text too.)
            let leaf = ctx.dims.iter().zip(ctx.coords).all(|(d, &e)| d.element_type(e).is_leaf());
            RV::Num(f64::from(u8::from(leaf)))
        }
        // A function of numbers alone: called as found when the rules were
        // compiled (it was found by its name again at every cell, after a
        // vector of its arguments was made). (Its arguments are evaluated:
        // it is not `IF`.)
        FuncKind::Scalar if f.numeric.is_some() => {
            let (Some((function, _)), Some(vals)) = (f.numeric, &evaluated) else { unreachable!() };
            let n = |i: usize| vals.get(i).map_or(0.0, RV::num);
            RV::Num(function(n(0), n(1)))
        }
        FuncKind::Scalar => {
            let pure = f.as_str();
            use crate::scalar::Scalar;
            let vals = (0..args.len())
                .map(|i| {
                    arg(i).map(|v| match v {
                        RV::Str(s) => Scalar::Str(s),
                        v => Scalar::Num(v.num()),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            match crate::scalar::call(pure, &vals) {
                Some(Scalar::Str(s)) => RV::Str(s),
                Some(Scalar::Num(n)) => RV::Num(n),
                None => RV::Num(0.0),
            }
        }
        FuncKind::Other => return Err(Error::invalid(format!("unknown rule function {f}"))),
    })
}
