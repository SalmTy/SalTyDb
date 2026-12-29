//! Whether anything under a total rests on a cell without a value (a
//! circular one, an error cell), for a right that reads the total.
//!
//! A cell without a value makes the cells that read it and the totals over
//! them cells without one, unless a rule passes over it: a condition, a
//! factor of 0, the larger of two. The number shown then does not tell, and
//! nor does what works it out: the kernels, closed forms, slices and kept
//! totals give numbers alone, and leave out the leaves that can hold none
//! (the cells of a circle are none of theirs). So the question is asked by
//! itself, and only for a right (see `for_a_right`):
//!
//! - From the rules alone (`Doubts`): which statements may give no value,
//!   and which may pass over a cell that has none. Where none of the
//!   latter gives a leaf under the total, the total's value says it, and
//!   nothing is read. A circle is told from a chain (a balance carried
//!   forward) by following the elements the rules step along.
//! - Otherwise from the cells (`beneath`): the leaves of those statements
//!   alone, listed as the leaves of a total are (`nonzero_keys` in doubt
//!   mode: what can lead to a cell without a value), are worked out one by
//!   one, which notes such a cell wherever it is read (`note_undefined`).
//!   The answer is kept as the totals are, by the versions of what the
//!   rules read, and brought up to date from the cells written since.
//!
//! Marking the values instead (in the kernels, and in every cache of cells,
//! leaves, slices and totals) would have every query pay for the question,
//! and would still not see the leaves no total lists.

use super::*;

mod beneath;
pub(super) use beneath::*;
mod circles;

/// What one statement can do to the cells it gives.
#[derive(Debug, Clone)]
pub(super) struct Doubt {
    /// Its cells may have no value, which they then show.
    pub(super) gives: bool,
    /// Its cells may rest on one without a value and not show it.
    pub(super) hides: bool,
    /// Where its own arithmetic may give no value.
    own: Support,
    /// It may lead back to the cell itself.
    circle: bool,
    /// The cells it reads that may have no value or rest on one.
    reads: Support,
}

/// What the statements of a cube and of the cubes its rules lead to can do.
#[derive(Debug, Default)]
pub(super) struct Doubts {
    /// By cube instance: a doubt a statement, in their order.
    by_cube: Vec<(u64, Vec<Doubt>)>,
}

impl Doubts {
    pub(super) fn of(&self, cube: &Cube) -> Option<&[Doubt]> {
        self.by_cube.iter().find(|(c, _)| *c == cube.instance()).map(|(_, d)| d.as_slice())
    }
}

/// A cube with its rules (`None`: none that calculate) and dimensions.
struct Here<'m> {
    cube: &'m Cube,
    compiled: Option<Arc<std::result::Result<Compiled, RuleError>>>,
    dims: Vec<Arc<Dimension>>,
}

impl Here<'_> {
    fn rules(&self) -> Option<&Compiled> {
        self.compiled.as_deref().and_then(|c| c.as_ref().ok())
    }

    fn statements(&self) -> &[CStmt] {
        self.rules().map_or(&[], |c| &c.statements)
    }

    /// What an expression over some elements gives at a cell with them.
    fn value(&self, model: &Model, e: &CExpr, coords: &[ElementId]) -> Option<RV> {
        let ctx = Ctx {
            model,
            cube: self.cube,
            compiled: self.rules()?,
            dims: &self.dims,
            coords,
            leaf: false,
            totals: None,
        };
        eval(&ctx, e).ok()
    }

    /// Where one of the cells an expression reads holds something, if the
    /// expression has a value where all of them are empty. `None`: it has
    /// none there, or looks at more than numbers and cells.
    fn where_read(&self, model: &Model, e: &CExpr) -> Option<Support> {
        fn emptied(e: &CExpr, read: &mut Support) -> Option<CExpr> {
            let mut of = |e: &CExpr| emptied(e, read);
            Some(match e {
                CExpr::Num(_) => e.clone(),
                CExpr::Cell(..) | CExpr::Db(..) => {
                    *read = union(std::mem::replace(read, Support::Empty), support(e));
                    CExpr::Num(0.0)
                }
                CExpr::Neg(x) => CExpr::Neg(Box::new(of(x)?)),
                CExpr::Bin(op @ (Op::Add | Op::Sub | Op::Mul | Op::Div | Op::SafeDiv | Op::Pow), a, b) => {
                    CExpr::Bin(*op, Box::new(of(a)?), Box::new(of(b)?))
                }
                CExpr::Call(f, args) if matches!(f.as_str(), "ABS" | "MIN" | "MAX" | "EXP" | "LN" | "LOG" | "SQRT") => {
                    CExpr::Call(*f, args.iter().map(of).collect::<Option<_>>()?)
                }
                _ => return None,
            })
        }
        let mut read = Support::Empty;
        let empty = emptied(e, &mut read)?;
        let value = self.value(model, &empty, &vec![0; self.dims.len()])?;
        matches!(value, RV::Num(n) if n.is_finite()).then_some(read)
    }
}

/// Where a reference takes its element at one position of what it reads.
enum At<'e> {
    /// The reading cell's own at this position, of the same dimension.
    Own(usize),
    One(ElementId),
    /// An element of a dimension of several hierarchies, met with the
    /// reading cell's own (a consolidation of another of them): itself, or
    /// leaves beneath it.
    Met(ElementId),
    /// Worked out from the reading cell's elements at some positions.
    Of(&'e CExpr, Vec<usize>),
    /// A child of the reading cell's own element.
    Child(usize),
    Any,
}

/// A reference of a statement to cells.
struct Ref<'e> {
    /// The expression it is (its address).
    node: usize,
    /// The place of the cube it reads among those here (`None`: any).
    cube: Option<usize>,
    at: Vec<At<'e>>,
    /// A `Consolidated...` function: it reads leaves alone.
    figure: bool,
    /// Every element it names is there.
    certain: bool,
    /// What holds where it is read: conditions, and whether each is true.
    under: Vec<(&'e CExpr, bool)>,
}

/// The elements a reference can be at, at one position.
enum Els {
    All,
    Leaves,
    Some(FxHashSet<ElementId>),
}

/// Most elements of a dimension an expression is worked out for to tell
/// where a reference leads.
const IMAGE: usize = 1 << 16;

fn address(e: &CExpr) -> usize {
    std::ptr::from_ref(e) as usize
}

/// The references of an expression, in `out`.
fn references_of<'e>(
    here: &[Here<'_>],
    own: usize,
    e: &'e CExpr,
    under: &mut Vec<(&'e CExpr, bool)>,
    out: &mut Vec<Ref<'e>>,
) {
    let named = |n: &str| here.iter().position(|h| crate::name::names_equal(h.cube.name(), n));
    // The places of the arguments of a reference to a cube (`None`: one
    // names no element, nothing is read).
    let places = |to: usize, args: &'e [CExpr]| -> Option<Vec<At<'e>>> {
        args.iter()
            .zip(&here[to].dims)
            .map(|(a, d)| {
                let mut positions = Vec::new();
                Some(match a {
                    CExpr::DimElem(p) if Arc::ptr_eq(&here[own].dims[*p], d) => At::Own(*p),
                    CExpr::Str(n) => At::One(lookup(d, n)?),
                    a if attribute_only(a, &mut positions) => {
                        positions.sort_unstable();
                        positions.dedup();
                        At::Of(a, positions)
                    }
                    _ => At::Any,
                })
            })
            .collect()
    };
    let mut refer = |cube: Option<usize>, at: Option<Vec<At<'e>>>, figure: bool, under: &[(&'e CExpr, bool)]| {
        let certain =
            at.as_ref().is_some_and(|at| at.iter().all(|a| matches!(a, At::Own(_) | At::One(_) | At::Met(_))));
        if at.is_some() || figure {
            let at = at.unwrap_or_default();
            out.push(Ref { node: address(e), cube, at, figure, certain, under: under.to_vec() });
        }
    };
    match e {
        CExpr::Cell(subst, _) => {
            let mut at: Vec<At<'e>> = (0..here[own].dims.len()).map(At::Own).collect();
            for (p, id) in subst {
                let d = &here[own].dims[*p];
                let several = d.hierarchies().count() > 1 && !d.element_type(*id).is_leaf();
                at[*p] = if several { At::Met(*id) } else { At::One(*id) };
            }
            refer(Some(own), Some(at), false, under);
        }
        CExpr::Db(cube, args) => {
            match &**cube {
                // (One that is not there reads as empty.)
                CExpr::Str(n) => {
                    if let Some(to) = named(n) {
                        refer(Some(to), places(to, args), false, under);
                    }
                }
                _ => refer(None, Some(Vec::new()), false, under),
            }
            references_of(here, own, cube, under, out);
            args.iter().for_each(|a| references_of(here, own, a, under, out));
        }
        CExpr::Consolidated(kind, args) => {
            let head = if *kind == ConsKind::CountUnique { 3 } else { 2 };
            let to = match args.get(head - 1) {
                Some(CExpr::Str(n)) if n.trim().is_empty() => Some(Some(own)),
                Some(CExpr::Str(n)) => named(n).map(Some),
                _ => Some(None),
            };
            match to {
                Some(Some(to)) => refer(Some(to), args.get(head..).and_then(|a| places(to, a)), true, under),
                Some(None) => refer(None, Some(Vec::new()), true, under),
                // (A cube that is not there: no value.)
                None => refer(Some(own), None, true, under),
            }
            args.iter().for_each(|a| references_of(here, own, a, under, out));
        }
        CExpr::ConsolidateChildren(ps) => {
            for p in ps {
                let at = (0..here[own].dims.len()).map(|q| if q == *p { At::Child(q) } else { At::Own(q) });
                refer(Some(own), Some(at.collect()), false, under);
            }
        }
        CExpr::Call(f, args) if f.kind == FuncKind::If && args.len() == 3 => {
            references_of(here, own, &args[0], under, out);
            for (branch, holds) in [(&args[1], true), (&args[2], false)] {
                under.push((&args[0], holds));
                references_of(here, own, branch, under, out);
                under.pop();
            }
        }
        CExpr::Call(f, args) => {
            // (An attribute rules give: a cell of its dimension's cube.)
            if f.is_ruled() {
                let of = match args.first() {
                    Some(CExpr::Str(d)) => {
                        let d = d.split(':').next().unwrap_or(d).trim();
                        named(&format!("{}{d}", crate::cube::ATTRIBUTES_PREFIX))
                    }
                    _ => None,
                };
                match of {
                    Some(to) => refer(Some(to), places(to, &args[1..]), false, under),
                    None => refer(None, Some(Vec::new()), false, under),
                }
            }
            args.iter().for_each(|a| references_of(here, own, a, under, out));
        }
        CExpr::Bin(op, a, b) => {
            references_of(here, own, a, under, out);
            let decides = matches!(op, Op::And | Op::Or);
            if decides {
                under.push((a, *op == Op::And));
            }
            references_of(here, own, b, under, out);
            if decides {
                under.pop();
            }
        }
        CExpr::Neg(x) | CExpr::Not(x) | CExpr::PerElement(_, _, x) => references_of(here, own, x, under, out),
        CExpr::Num(_) | CExpr::Str(_) | CExpr::DimElem(_) | CExpr::Stet | CExpr::Continue => {}
    }
}

/// The elements a reference of a statement can be at, a position each
/// (`leaf`: from its leaves alone).
fn elements_of(
    model: &Model,
    here: &[Here<'_>],
    own: usize,
    s: &CStmt,
    r: &Ref<'_>,
    to: usize,
    leaf: bool,
) -> Vec<Els> {
    let from = &here[own];
    let mine = |p: usize| match s.area.iter().find(|(q, _)| *q == p) {
        Some((_, ids)) => Els::Some(
            ids.iter().copied().filter(|e| !leaf || from.dims[p].element_type(*e).is_leaf()).collect::<FxHashSet<_>>(),
        ),
        None if leaf => Els::Leaves,
        None => Els::All,
    };
    (r.at.iter().zip(&here[to].dims))
        .map(|(at, d)| match at {
            At::Own(p) => mine(*p),
            At::One(e) => Els::Some([*e].into_iter().collect()),
            // (A leaf's own cells meet nothing.)
            At::Met(e) if leaf => Els::Some([*e].into_iter().collect()),
            At::Met(e) => Els::Some(std::iter::once(*e).chain(leaves_of(d, *e)).collect()),
            At::Of(e, positions) if positions.len() == 1 => {
                let p = positions[0];
                let ids: Vec<ElementId> = match mine(p) {
                    Els::Some(ids) => ids.into_iter().collect(),
                    _ if from.dims[p].id_capacity() > IMAGE => return Els::All,
                    _ => alive(&from.dims[p]).collect(),
                };
                let mut coords = vec![0; from.dims.len()];
                let to = ids.into_iter().filter_map(|id| {
                    coords[p] = id;
                    lookup(d, &from.value(model, e, &coords)?.as_text())
                });
                Els::Some(to.collect())
            }
            At::Of(..) | At::Child(_) | At::Any => Els::All,
        })
        .collect()
}

fn alive(d: &Dimension) -> impl Iterator<Item = ElementId> + '_ {
    (0..d.id_capacity() as ElementId).filter(|e| d.element(*e).is_some())
}

/// Whether a cell at these elements, or a leaf under it, can be one the
/// statement gives.
fn lands(els: &[Els], there: &Here<'_>, t: &CStmt, figure: bool) -> bool {
    let dims = &there.dims;
    let itself = || {
        t.area.iter().all(|(p, ids)| match &els[*p] {
            Els::All => true,
            Els::Leaves => ids.iter().any(|e| dims[*p].element_type(*e).is_leaf()),
            Els::Some(set) => ids.iter().any(|e| set.contains(e)),
        })
    };
    let beneath = || {
        t.area.iter().all(|(p, ids)| {
            let d = &dims[*p];
            let mut leaves = ids.iter().filter(|e| d.element_type(**e).is_leaf());
            match &els[*p] {
                Els::All | Els::Leaves => leaves.next().is_some(),
                Els::Some(set) => leaves.any(|e| {
                    set.contains(e)
                        || set
                            .iter()
                            .any(|c| !d.element_type(*c).is_leaf() && d.leaf_weights(*c).weight_of(*e).is_some())
                }),
            }
        })
    };
    let consolidated = !figure
        && els.iter().zip(dims).any(|(at, d)| match at {
            Els::All => true,
            Els::Leaves => false,
            Els::Some(set) => set.iter().any(|e| !d.element_type(*e).is_leaf()),
        });
    let last = || els.last().zip(dims.last());
    // (The cells of an attribute cube are all text to its rules: `kind_of`.)
    let texts = there.is_attributes();
    let of_text = |e: &ElementId, d: &Dimension| texts || d.element_type(*e) == ElementType::String;
    let numbers =
        !texts && last().is_none_or(|(at, d)| !matches!(at, Els::Some(set) if set.iter().all(|e| of_text(e, d))));
    match t.qualifier {
        Qualifier::Leaf => numbers && beneath(),
        Qualifier::Consolidated => numbers && consolidated && itself(),
        Qualifier::Any => numbers && (beneath() || consolidated && itself()),
        Qualifier::Str => {
            !figure
                && last().is_none_or(|(at, d)| match at {
                    Els::All => true,
                    Els::Leaves => texts,
                    Els::Some(set) => set.iter().any(|e| of_text(e, d)),
                })
                && itself()
        }
    }
}

/// What an expression may come to.
#[derive(Clone, Copy, Default)]
struct State {
    /// Its value may be infinite or not a number.
    bad: bool,
    /// It may read a cell without a value: 0 not, 1 and shows it (its own
    /// value is none then), 2 and may not show it.
    cell: u8,
}

/// Functions that give a number for numbers, and those of elements and
/// text that always do.
const FINITE: &[&str] = &[
    "ABS", "ROUND", "ROUNDP", "INT", "SIGN", "MIN", "MAX", "LONG", "SCAN", "CODE", "CODEW", "DIMIX", "DIMSIZ", "DNLEV",
    "ELLEV", "ELPARN", "ELCOMPN", "ELISANC", "ELISPAR", "ELISCOMP", "ELWEIGHT", "ISLEAF", "ISUND", "UNDEF", "SIN",
    "COS", "YEAR", "MONTH", "DAY", "NOW", "TODAY",
];

/// What an expression may come to, `at` telling it of the cells a reference
/// (by address) reads: whether it names them for certain, and their state.
/// (Sums and products that run past the largest number are not reckoned
/// with: any product may.)
fn state(model: &Model, e: &CExpr, at: &impl Fn(usize) -> (bool, State)) -> State {
    let state = |e: &CExpr| state(model, e, at);
    let passed = |s: &[State]| if s.iter().any(|s| s.cell > 0) { 2 } else { 0 };
    let nonzero = |e: &CExpr| matches!(e, CExpr::Num(n) if *n != 0.0 && n.is_finite());
    match e {
        CExpr::Num(n) => State { bad: !n.is_finite(), cell: 0 },
        CExpr::Str(_) | CExpr::DimElem(_) | CExpr::Stet | CExpr::Continue => State::default(),
        CExpr::PerElement(_, _, x) | CExpr::Neg(x) => state(x),
        CExpr::Not(x) => State { bad: false, cell: passed(&[state(x)]) },
        CExpr::Cell(..) | CExpr::ConsolidateChildren(_) => at(address(e)).1,
        CExpr::Db(cube, args) => {
            let read = at(address(e)).1;
            let named: Vec<State> = std::iter::once(&**cube).chain(args).map(&state).collect();
            State { bad: read.bad, cell: read.cell.max(passed(&named)) }
        }
        CExpr::Consolidated(kind, args) => {
            let (certain, read) = at(address(e));
            let args: Vec<State> = args.iter().map(&state).collect();
            // (An average is of the sum, which shows it; the others do not.
            // One of an element or cube that is not there has no value.)
            let cell = if *kind == ConsKind::Avg { read.cell } else { passed(&[read]) };
            State { bad: read.bad || !certain, cell: cell.max(passed(&args)).max(u8::from(!certain)) }
        }
        CExpr::Bin(op, a, b) => {
            let (l, r) = (state(a), state(b));
            let (bad, cell) = (l.bad || r.bad, l.cell.max(r.cell));
            match op {
                Op::Add | Op::Sub => State { bad, cell },
                Op::Mul if nonzero(a) || nonzero(b) => State { bad, cell },
                Op::Mul => State { bad, cell: passed(&[l, r]) },
                Op::Div | Op::SafeDiv if nonzero(b) => l,
                Op::Div => State { bad: true, cell: l.cell.max(passed(&[r])) },
                Op::SafeDiv => State { bad, cell: passed(&[l, r]) },
                Op::Pow if matches!(**b, CExpr::Num(n) if n >= 1.0 && n.fract() == 0.0) => l,
                Op::Pow => State { bad: true, cell: passed(&[l, r]) },
                _ => State { bad: false, cell: passed(&[l, r]) },
            }
        }
        CExpr::Call(f, args) if f.kind == FuncKind::If && args.len() == 3 => {
            let [c, a, b] = [0, 1, 2].map(|i| state(&args[i]));
            State { bad: a.bad || b.bad, cell: a.cell.max(b.cell).max(passed(&[c])) }
        }
        CExpr::Call(f, args) => {
            let given: Vec<State> = args.iter().map(state).collect();
            if f.is_ruled() {
                let read = at(address(e)).1;
                return State { bad: true, cell: passed(&given).max(passed(&[read])) };
            }
            let text = crate::scalar::signature(f.as_str()).is_some_and(|(_, g)| g == crate::scalar::Returns::Str);
            // (A number of an attribute of numbers, not one read from text.)
            let number = matches!((f.as_str(), args.as_slice()), ("ATTRN", [CExpr::Str(d), _, CExpr::Str(a)])
                if model.dimension(d).is_ok_and(|d| d.attribute(a).is_some_and(|a| a.kind == AttributeKind::Numeric)));
            let finite = number || FINITE.contains(&f.as_str());
            let bad = !text && (!finite || given.iter().any(|s| s.bad));
            State { bad, cell: passed(&given) }
        }
    }
}

/// Where an expression's own arithmetic may give no value, the cells it
/// reads having theirs: for a quotient where there is something to divide
/// (0 over 0 is 0), not wherever the statement holds a number (`1 - ['cost']
/// / ['revenue']` is 1 at every empty cell), nor where all it reads is empty
/// if it has a value there (`1 / (1 + ['rate'])`). `at` as for `state`, of
/// cells that have values.
fn fails_where(model: &Model, here: &Here<'_>, e: &CExpr, at: &impl Fn(usize) -> (bool, State)) -> Support {
    let of = |e: &CExpr| fails_where(model, here, e, at);
    // (What has no value holds something, as a number does.)
    let holds = |held: &CExpr| match support(held) {
        Support::All => here.where_read(model, e).unwrap_or(Support::All),
        known => known,
    };
    match e {
        CExpr::Neg(x) => of(x),
        CExpr::Bin(Op::Add | Op::Sub | Op::Mul | Op::SafeDiv, a, b) => union(of(a), of(b)),
        CExpr::Bin(Op::Div, a, b) => {
            let zero = !matches!(**b, CExpr::Num(n) if n != 0.0 && n.is_finite());
            union(union(of(a), of(b)), if zero { holds(a) } else { Support::Empty })
        }
        CExpr::Call(f, args) if f.kind == FuncKind::If && args.len() == 3 => {
            union(inter(condition(&args[0]), of(&args[1])), inter(cond_not(&args[0]), of(&args[2])))
        }
        CExpr::Call(f, args) if FINITE.contains(&f.as_str()) => args.iter().map(of).fold(Support::Empty, union),
        e if state(model, e, at).bad => holds(e),
        _ => Support::Empty,
    }
}

/// Doubts kept, for the structures asked about last.
const DOUBTS_KEPT: usize = 256;

static DOUBTS: std::sync::LazyLock<RwLock<FxHashMap<(u64, u64), Arc<Doubts>>>> =
    std::sync::LazyLock::new(Default::default);

/// What the rules of a cube, and of those they lead to, can do: worked out
/// once for their structure. `None`: they may read any cube.
pub(super) fn doubts(model: &Model, cube: &Cube, compiled: &Compiled) -> Option<Arc<Doubts>> {
    let reach = reach(model, cube, compiled)?;
    let key = (cube.instance(), rules_structure(model, cube, compiled));
    if let Some(known) = DOUBTS.read().get(&key) {
        return Some(known.clone());
    }
    let others = reach.cubes.iter().filter_map(|n| model.cube(n).ok()).map(|c| &**c);
    let others = others.filter(|c| c.instance() != cube.instance());
    let here: Option<Vec<Here<'_>>> = std::iter::once(cube)
        .chain(others)
        .map(|cube| {
            let compiled = model.compiled_rules(cube).or_else(|| model.compiled_attribute_rules(cube));
            Some(Here { cube, compiled, dims: model.cube_dims(cube).ok()?.to_vec() })
        })
        .collect();
    let here = here?;
    // (The rules' longest row of operators is gone down a call a level.)
    let rooms = here.iter().filter_map(|h| h.rules().map(Compiled::stack_room));
    let (room, piece) = rooms.max().unwrap_or((crate::PART_ROOM, crate::PART_PIECE));
    let found = Arc::new(crate::with_stack_of(room, piece, || work_out(model, &here)));
    let mut kept = DOUBTS.write();
    if kept.len() >= DOUBTS_KEPT {
        kept.clear();
    }
    kept.insert(key, found.clone());
    Some(found)
}

fn work_out(model: &Model, here: &[Here<'_>]) -> Doubts {
    // Every statement, and what each of its references can read.
    let all: Vec<(usize, &CStmt)> =
        here.iter().enumerate().flat_map(|(c, h)| h.statements().iter().map(move |s| (c, s))).collect();
    let starts: Vec<usize> = here
        .iter()
        .scan(0, |n, h| {
            let start = *n;
            *n += h.statements().len();
            Some(start)
        })
        .collect();
    let read: Vec<Vec<(Ref<'_>, Vec<usize>)>> = all
        .iter()
        .map(|&(own, s)| {
            let mut refs = Vec::new();
            references_of(here, own, &s.expr, &mut Vec::new(), &mut refs);
            refs.into_iter()
                .map(|r| {
                    let to = match r.cube {
                        None => (0..all.len()).collect(),
                        Some(to) if r.at.is_empty() || here[to].rules().is_none() => Vec::new(),
                        Some(to) => {
                            let leaf = s.qualifier == Qualifier::Leaf;
                            let (els, target) = (elements_of(model, here, own, s, &r, to, leaf), &here[to]);
                            let lands = |t: &CStmt| lands(&els, target, t, r.figure);
                            let hit = target.statements().iter().enumerate().filter(|(_, t)| lands(t));
                            hit.map(|(i, _)| starts[to] + i).collect()
                        }
                    };
                    (r, to)
                })
                .collect()
        })
        .collect();
    // By the expression a reference is: its places among its statement's
    // (`ConsolidateChildren` over several dimensions is one each).
    let places: Vec<FxHashMap<usize, Vec<usize>>> = read
        .iter()
        .map(|refs| {
            let mut places: FxHashMap<usize, Vec<usize>> = FxHashMap::default();
            refs.iter().enumerate().for_each(|(n, (r, _))| places.entry(r.node).or_default().push(n));
            places
        })
        .collect();
    let circles = circles::circles(model, here, &all, &read);
    let mut states: Vec<State> =
        circles.iter().map(|circle| if *circle { State { bad: true, cell: 2 } } else { State::default() }).collect();
    // To a fixed point: what a statement reads tells of it.
    let told = |i: usize, states: &[State], clean: bool| -> State {
        state(model, &all[i].1.expr, &|node| {
            let Some(at) = places[i].get(&node) else { return (true, State::default()) };
            let of = at.iter().flat_map(|n| &read[i][*n].1);
            let known = of.fold(State::default(), |s, t| State {
                bad: s.bad || states[*t].bad,
                cell: s.cell.max(states[*t].cell).max(u8::from(states[*t].bad)),
            });
            (at.iter().all(|n| read[i][*n].0.certain), if clean { State::default() } else { known })
        })
    };
    // (A statement for text gives the attributes of numbers theirs.)
    let numbers: Vec<bool> = all
        .iter()
        .map(|&(own, s)| {
            let Some(d) = here[own].dims.last().filter(|_| here[own].is_attributes()) else { return false };
            let number = |e: ElementId| d.element_type(e) != ElementType::String;
            match s.area.iter().find(|(p, _)| p + 1 == here[own].dims.len()) {
                Some((_, ids)) => ids.iter().any(|e| number(*e)),
                None => alive(d).any(number),
            }
        })
        .collect();
    loop {
        let mut changed = false;
        for i in 0..all.len() {
            let text = all[i].1.qualifier == Qualifier::Str;
            let s = told(i, &states, false);
            // (Text does not show it.)
            let s = match text {
                true => State { bad: s.bad && numbers[i], cell: if s.cell > 0 { 2 } else { 0 } },
                false => s,
            };
            let was = states[i];
            let now = State { bad: was.bad || s.bad, cell: was.cell.max(s.cell) };
            changed |= now.bad != was.bad || now.cell != was.cell;
            states[i] = now;
        }
        if !changed {
            break;
        }
    }
    let doubt = |i: usize| -> Doubt {
        let (own, s) = all[i];
        let doubtful = |t: &usize| states[*t].bad || states[*t].cell > 0;
        let mut reads = Support::Empty;
        let mut found: FxHashMap<usize, Support> = FxHashMap::default();
        s.expr.any(&mut |e| {
            let doubted = |n: &usize| read[i][*n].1.iter().any(doubtful);
            if matches!(e, CExpr::Cell(..) | CExpr::Db(..))
                && places[i].get(&address(e)).is_some_and(|at| at.iter().any(doubted))
            {
                found.insert(address(e), support(e));
            }
            false
        });
        for (r, to) in read[i].iter().filter(|(_, to)| to.iter().any(doubtful)) {
            // Followed from the leaves read; not from text or from a total
            // a statement gives, nor for what reads many cells.
            let leaves = to.iter().filter(|t| doubtful(t)).all(|t| {
                matches!(all[*t].1.qualifier, Qualifier::Leaf | Qualifier::Any) && !here[all[*t].0].is_attributes()
            });
            let given = || {
                let Some(c) = r.cube else { return true };
                let els = elements_of(model, here, own, s, r, c, true);
                let total = els.iter().zip(&here[c].dims).any(|(at, d)| match at {
                    Els::All => true,
                    Els::Leaves => false,
                    Els::Some(set) => set.iter().any(|e| !d.element_type(*e).is_leaf()),
                });
                total && to.iter().any(|t| doubtful(t) && all[*t].1.qualifier == Qualifier::Any)
            };
            let listed = if leaves && !r.figure && !given() { found.remove(&r.node) } else { None };
            reads = union(reads, listed.unwrap_or(Support::All));
        }
        Doubt {
            gives: states[i].bad,
            hides: states[i].cell == 2,
            own: match told(i, &states, true).bad {
                true => {
                    let clean = |node| {
                        (
                            places[i].get(&node).is_none_or(|at| at.iter().all(|n| read[i][*n].0.certain)),
                            State::default(),
                        )
                    };
                    inter(s.support.clone(), fails_where(model, &here[own], &s.expr, &clean))
                }
                false => Support::Empty,
            },
            circle: circles[i],
            reads,
        }
    };
    let mut doubts = (0..all.len()).map(doubt).collect::<Vec<_>>().into_iter();
    let by_cube = here.iter().map(|h| (h.cube.instance(), doubts.by_ref().take(h.statements().len()).collect()));
    Doubts { by_cube: by_cube.collect() }
}

impl Here<'_> {
    fn is_attributes(&self) -> bool {
        self.cube.attribute_dimension().is_some()
    }
}
