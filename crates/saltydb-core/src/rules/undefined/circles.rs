//! Whether statements can lead back to the cell they give, or only step
//! along (a balance carried forward from the period before): told from the
//! elements their references lead to, not from the cells.

use super::*;

/// Most cells (statement and elements) and steps between them gone through
/// to tell a chain from a circle.
const STEPS: usize = 1 << 21;

type Reads<'e> = Vec<(Ref<'e>, Vec<usize>)>;

/// By statement: whether it can be of a circle (or that cannot be told).
pub(super) fn circles(model: &Model, here: &[Here<'_>], all: &[(usize, &CStmt)], read: &[Reads<'_>]) -> Vec<bool> {
    let mut found = vec![false; all.len()];
    let next: Vec<Vec<usize>> = read
        .iter()
        .map(|refs| {
            let mut to: Vec<usize> = refs.iter().flat_map(|(_, to)| to.iter().copied()).collect();
            to.sort_unstable();
            to.dedup();
            to
        })
        .collect();
    for round in rounds_of(&next) {
        if round.len() == 1 && !next[round[0]].contains(&round[0]) {
            continue;
        }
        if !steps_along(model, here, all, read, &round) {
            round.iter().for_each(|i| found[*i] = true);
        }
    }
    found
}

/// The statements that lead to each other, a group each.
fn rounds_of(next: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let n = next.len();
    let mut back: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, to) in next.iter().enumerate() {
        to.iter().for_each(|j| back[*j].push(i));
    }
    // Everything in the order its walk ends, then gathered against the
    // direction, the last first.
    let mut seen = vec![false; n];
    let mut ended = Vec::with_capacity(n);
    for start in 0..n {
        if std::mem::replace(&mut seen[start], true) {
            continue;
        }
        let mut stack = vec![(start, 0)];
        while let Some((i, at)) = stack.last_mut() {
            match next[*i].get(*at) {
                Some(&j) => {
                    *at += 1;
                    if !std::mem::replace(&mut seen[j], true) {
                        stack.push((j, 0));
                    }
                }
                None => {
                    ended.push(*i);
                    stack.pop();
                }
            }
        }
    }
    let mut taken = vec![false; n];
    let mut out = Vec::new();
    for start in ended.into_iter().rev() {
        if std::mem::replace(&mut taken[start], true) {
            continue;
        }
        let mut group = vec![start];
        let mut at = 0;
        while let Some(&i) = group.get(at) {
            at += 1;
            for &j in &back[i] {
                if !std::mem::replace(&mut taken[j], true) {
                    group.push(j);
                }
            }
        }
        out.push(group);
    }
    out
}

/// Whether statements that lead to each other never lead a cell back to
/// itself: their cells' elements of one dimension, or of two together (a
/// year and a month), are gone through, and no way leads round. (A way of
/// cells round is a way of their elements round, so none missed.)
fn steps_along(model: &Model, here: &[Here<'_>], all: &[(usize, &CStmt)], read: &[Reads<'_>], round: &[usize]) -> bool {
    let within: FxHashSet<usize> = round.iter().copied().collect();
    // The dimensions stepped along.
    let mut along: Vec<&str> = Vec::new();
    for &i in round {
        for (r, _) in read[i].iter().filter(|(_, to)| to.iter().any(|t| within.contains(t))) {
            let Some(to) = r.cube else { return false };
            for (at, d) in r.at.iter().zip(&here[to].dims) {
                if !matches!(at, At::Own(_)) && !along.contains(&d.name()) {
                    along.push(d.name());
                }
            }
        }
    }
    let pairs = (0..along.len()).flat_map(|a| (0..a).map(move |b| (a, b)));
    let mut ways: Vec<Vec<&str>> = along.iter().map(|d| vec![*d]).collect();
    ways.extend(pairs.map(|(a, b)| vec![along[a], along[b]]));
    ways.iter().any(|ds| none_leads_round(model, here, all, read, round, &within, ds).unwrap_or(false))
}

/// A cell gone through: its statement and its elements at the dimensions.
type Place = (usize, [ElementId; 2]);

/// `None`: it cannot be told along these dimensions.
fn none_leads_round(
    model: &Model,
    here: &[Here<'_>],
    all: &[(usize, &CStmt)],
    read: &[Reads<'_>],
    round: &[usize],
    within: &FxHashSet<usize>,
    ds: &[&str],
) -> Option<bool> {
    let positions = |c: usize| -> Option<Vec<usize>> {
        ds.iter().map(|d| here[c].dims.iter().position(|x| x.name() == *d)).collect()
    };
    let mut places: Vec<Place> = Vec::new();
    for &i in round {
        let (c, s) = all[i];
        let at = positions(c)?;
        let ids = |p: usize| -> Vec<ElementId> {
            let d = &here[c].dims[p];
            let kind = |e: &ElementId| s.qualifier != Qualifier::Leaf || d.element_type(*e).is_leaf();
            match s.area.iter().find(|(q, _)| *q == p) {
                Some((_, ids)) => ids.iter().copied().filter(kind).collect(),
                None => alive(d).filter(kind).collect(),
            }
        };
        let first = ids(at[0]);
        let second = at.get(1).map_or_else(|| vec![0], |p| ids(*p));
        if places.len() + first.len().saturating_mul(second.len()) > STEPS {
            return None;
        }
        places.extend(first.iter().flat_map(|a| second.iter().map(move |b| (i, [*a, *b]))));
    }
    let index: FxHashMap<Place, usize> = places.iter().enumerate().map(|(n, p)| (*p, n)).collect();
    let mut next: Vec<Vec<usize>> = Vec::with_capacity(places.len());
    let mut steps = 0;
    for (i, at) in &places {
        let from = &here[all[*i].0];
        let mine = positions(all[*i].0)?;
        let mut coords = vec![0; from.dims.len()];
        mine.iter().zip(at).for_each(|(p, e)| coords[*p] = *e);
        let known = |ps: &[usize]| ps.iter().all(|p| mine.contains(p));
        let mut to = Vec::new();
        for (r, reads) in read[*i].iter().filter(|(_, to)| to.iter().any(|t| within.contains(t))) {
            // (Not read where a condition over these elements says so.)
            let left_out = r.under.iter().any(|(c, holds)| {
                let mut ps = Vec::new();
                attribute_only(c, &mut ps)
                    && known(&ps)
                    && from.value(model, c, &coords).is_some_and(|v| (v.num() != 0.0) != *holds)
            });
            if left_out {
                continue;
            }
            let there = &here[r.cube?];
            // The elements it is at, at each of the dimensions.
            let mut els: Vec<Vec<ElementId>> = Vec::with_capacity(2);
            for p in positions(r.cube?)? {
                els.push(match r.at.get(p)? {
                    At::Own(q) if mine.contains(q) => vec![coords[*q]],
                    At::One(e) => vec![*e],
                    At::Met(e) => {
                        let beneath = leaves_of(&there.dims[p], *e).into_iter();
                        std::iter::once(*e).chain(beneath.filter(|_| all[*i].1.qualifier != Qualifier::Leaf)).collect()
                    }
                    At::Of(e, ps) if known(ps) => {
                        lookup(&there.dims[p], &from.value(model, e, &coords)?.as_text()).into_iter().collect()
                    }
                    At::Child(q) if mine.contains(q) => {
                        let (d, e) = (&from.dims[*q], coords[*q]);
                        let kids = d.owning_hierarchy(e).map_or(&[][..], |h| h.children(e));
                        kids.iter().map(|(c, _)| *c).collect()
                    }
                    _ => return None,
                });
            }
            let itself = every(&els);
            let leaves: Vec<Vec<ElementId>> = positions(r.cube?)?
                .iter()
                .zip(&els)
                .map(|(p, es)| es.iter().flat_map(|e| leaves_of(&there.dims[*p], *e)).collect())
                .collect();
            if leaves.iter().fold(1usize, |n, l| n.saturating_mul(l.len())) > STEPS {
                return None;
            }
            let leaves = every(&leaves);
            for t in reads.iter().filter(|t| within.contains(t)) {
                let (below, at) = match all[*t].1.qualifier {
                    Qualifier::Leaf => (true, false),
                    Qualifier::Any => (true, !r.figure),
                    _ => (false, true),
                };
                let ends = leaves.iter().filter(|_| below).chain(itself.iter().filter(|_| at));
                to.extend(ends.filter_map(|e| index.get(&(*t, *e)).copied()));
            }
        }
        to.sort_unstable();
        to.dedup();
        steps += to.len();
        if steps > STEPS {
            return None;
        }
        next.push(to);
    }
    Some(rounds_of(&next).iter().all(|g| g.len() == 1 && !next[g[0]].contains(&g[0])))
}

/// The elements at one position or two, each with each.
fn every(els: &[Vec<ElementId>]) -> Vec<[ElementId; 2]> {
    match els {
        [a] => a.iter().map(|a| [*a, 0]).collect(),
        [a, b] => a.iter().flat_map(|a| b.iter().map(move |b| [*a, *b])).collect(),
        _ => Vec::new(),
    }
}
