//! Values taken as sets, members, tuples, numbers, text and truth, and the
//! aggregate of a set's cells.

use super::*;
use crate::rules::Total;

impl<'a> Evaluator<'a> {
    // ----- coercions -----

    pub(super) fn to_set(&self, v: V) -> Result<Vec<Tuple>> {
        Ok(match v {
            V::Set(s) => s,
            V::Tuple(t) => vec![t],
            V::Member(Some(m)) => vec![vec![m]],
            V::Member(None) => {
                self.missing_member.set(true);
                vec![]
            }
            V::Empty => vec![],
            V::Hier(h) => self.dfs_members(h).into_iter().map(|m| vec![m]).collect(),
            other => return Err(err(format!("expected a set, got {other:?}"))),
        })
    }

    pub(super) fn to_member(&self, v: V) -> Result<Option<Mem>> {
        match v {
            V::Member(m) => Ok(m),
            V::Tuple(t) if t.len() == 1 => Ok(Some(t[0])),
            V::Set(s) if s.len() == 1 && s[0].len() == 1 => Ok(Some(s[0][0])),
            V::Set(s) if s.is_empty() => Ok(None),
            other => Err(err(format!("expected a member, got {other:?}"))),
        }
    }

    pub(super) fn to_tuple(&self, v: V) -> Result<Tuple> {
        match v {
            V::Member(Some(m)) => Ok(vec![m]),
            V::Tuple(t) => Ok(t),
            V::Set(s) if s.len() == 1 => Ok(s.into_iter().next().unwrap()),
            other => Err(err(format!("expected a tuple, got {other:?}"))),
        }
    }

    pub(super) fn apply_tuple(&mut self, ctx: &[Mem], t: &[Mem]) -> Vec<Mem> {
        let mut c = ctx.to_vec();
        for m in t {
            let hi = &self.hiers[m.h as usize];
            if let Some(p) = hi.pos {
                // (Beside a member of another hierarchy of its dimension,
                // not in its place: see `Meet`.)
                let n = self.dims.len();
                if let Some(at) = c.iter().skip(n).position(|x| x.h == m.h) {
                    c.remove(n + at);
                }
                if self.must_meet(c[p], *m) {
                    c[p] = self.meet(c[p], *m);
                    continue;
                }
                c[p] = self.placed(*m);
                // (The default member that holds every leaf takes no part
                // in a cell, and gives its place to the next member of its
                // dimension. That the row has it is kept behind the cube's
                // positions, for `current_member`.)
                if c[p] == *m && self.is_default(p, *m) && self.several_at(p) {
                    c.push(*m);
                }
            } else {
                // (Of a dimension outside the cube: after the cube's
                // positions, one member of each hierarchy, in the order
                // they came, as a `Meet` holds them.)
                let n = self.dims.len();
                match c.iter_mut().skip(n).find(|x| x.h == m.h) {
                    Some(same) => *same = *m,
                    None => c.push(*m),
                }
            }
        }
        c
    }

    /// Scalar value of an evaluated expression in a context.
    pub(super) fn scalar(&mut self, v: V, ctx: &[Mem]) -> Result<V> {
        match v {
            V::Member(Some(m)) => {
                let c = self.apply_tuple(ctx, &[m]);
                self.cell(&c)
            }
            V::Member(None) => Ok(V::Empty),
            V::Tuple(t) => {
                let c = self.apply_tuple(ctx, &t);
                self.cell(&c)
            }
            V::Set(s) if s.len() == 1 => {
                let c = self.apply_tuple(ctx, &s[0]);
                self.cell(&c)
            }
            v @ (V::Empty | V::Num(_) | V::Str(_) | V::Bool(_)) => Ok(v),
            // Who asks.
            V::Flag(f) if f == "USERNAME" => Ok(V::Str(self.filter.user().to_string())),
            V::Flag(f) => match self.bare_member(&f) {
                Some(m) => self.scalar(V::Member(Some(m)), ctx),
                None => Err(no_object(&f)),
            },
            other => Err(err(format!("expected a value, got {other:?}"))),
        }
    }

    /// A member named by its name alone, where names need not be qualified
    /// and one dimension of the cube has it.
    pub(super) fn bare_member(&mut self, name: &str) -> Option<Mem> {
        if self.opts.strict_names {
            return None;
        }
        let mut found = None;
        for dim in self.dims.clone() {
            let hier = dim.default_hierarchy()?.name().to_string();
            let h = self.hier_index(&dim, &hier);
            if let Some(m) = self.find_member(h, name) {
                if found.replace(m).is_some() {
                    return None;
                }
            }
        }
        found
    }

    pub(super) fn eval_scalar(&mut self, e: &Expr, ctx: &[Mem]) -> Result<V> {
        let in_value = std::mem::replace(&mut self.in_value, true);
        let v = self.eval_value(e, ctx);
        self.in_value = in_value;
        v
    }

    fn eval_value(&mut self, e: &Expr, ctx: &[Mem]) -> Result<V> {
        if let Expr::Id(parts) = e {
            // (A member found before is no attribute.)
            if let Some(m) = self.members_by_id.get(parts.as_slice()) {
                return self.scalar(V::Member(Some(*m)), ctx);
            }
            if let Some(v) = self.attribute_shorthand(parts, ctx, true)? {
                return Ok(v);
            }
        }
        // A tuple read for its value with a member that does not exist (the
        // previous member of a level's first): read as if that member were
        // left out, as the reference server does (its cell at the current
        // member there), not as no cell.
        if let Expr::Tuple(items) = e {
            let mut t = Vec::new();
            let mut missing = false;
            for i in items {
                match self.eval_hiding(i, ctx, None)? {
                    // (One that is there for others and hidden from the
                    // user: no cell.)
                    (V::Member(None), true) => return self.hidden_cell(),
                    (V::Member(None), false) => missing = true,
                    // (Nothing at all, or an empty set: no cell, as before.)
                    (V::Empty, _) => return Ok(V::Empty),
                    (V::Set(s), true) if s.is_empty() => return self.hidden_cell(),
                    (V::Set(s), _) if s.is_empty() => return Ok(V::Empty),
                    (v, _) => t.extend(self.to_tuple(v)?),
                }
            }
            if missing {
                let c = self.apply_tuple(ctx, &t);
                return self.cell(&c);
            }
            return self.scalar(V::Tuple(t), ctx);
        }
        let v = self.eval_part(e, ctx, None)?;
        self.scalar(v, ctx)
    }

    pub(super) fn num(v: &V) -> f64 {
        match v {
            V::Num(n) => *n,
            V::Bool(b) => f64::from(u8::from(*b)),
            V::Str(s) => s.trim().parse().unwrap_or(0.0),
            _ => 0.0,
        }
    }

    pub(super) fn text(v: &V) -> String {
        match v {
            V::Str(s) => s.clone(),
            V::Num(n) => crate::scalar::number_text(*n),
            V::Bool(b) => {
                if *b {
                    "True".into()
                } else {
                    "False".into()
                }
            }
            _ => String::new(),
        }
    }

    pub(super) fn truthy(v: &V) -> bool {
        match v {
            V::Bool(b) => *b,
            V::Num(n) => *n != 0.0,
            V::Str(s) => !s.is_empty(),
            _ => false,
        }
    }

    pub(super) fn is_empty(v: &V) -> bool {
        matches!(v, V::Empty) || matches!(v, V::Str(s) if s.is_empty())
    }

    /// Whether a cell keeps its tuple under NON EMPTY: it holds a value (a
    /// number that is not zero, a string that is not empty), stored or
    /// calculated. A string a rule gives counts like a number a rule
    /// gives: there are no feeders to tell the one from the other. (It did
    /// not, while `NonEmpty`, `Filter` and a process's view extract counted
    /// it; the reference server counts it where it is fed, and everywhere
    /// in a cube without feeders.)
    /// (A cell the user may not read counts by the value it holds, as on
    /// the reference server: its row stays, its cells shown empty.)
    pub(super) fn counts_as_non_empty(&mut self, coords: &[Mem]) -> Result<bool> {
        Ok(!Self::is_empty(&self.cell_unmasked(coords)?))
    }

    /// `Aggregate(set)` as one cell: the cell at a total of the set's
    /// members, worked out the way a consolidated cell is (the cube's rules
    /// apply to it; see `rules::read_total`), not the sum of the members'
    /// cells. A ratio rule gives the ratio of the totals, where the sum
    /// adds the members' ratios up. The other members of the cell that are
    /// such aggregates themselves stand as totals in the same cell (two
    /// rollups crossing are one cell). `None`: the set is summed, tuple by
    /// tuple. That is so for a set with calculated members, for tuples
    /// that are not every combination of their members (the reference
    /// server reads the first as the calculated member alone and the
    /// second as empty), beside a calculated member that is no aggregate,
    /// for a hierarchy outside the cube, and where one of the cells is
    /// hidden from the user (each is then read as the user may read it).
    pub(super) fn aggregate_cell(&mut self, set: &[Tuple], ctx: &[Mem]) -> Result<Option<V>> {
        let mut at = vec![None; self.dims.len()];
        if !self.totals_of(set, &mut at) {
            return Ok(None);
        }
        // (The cells of the set's members, which the user may read each.)
        let asked = at.iter().map(|t: &Option<Total>| t.as_ref().map(|t| t.members().to_vec())).collect();
        self.total_asked(at, asked, ctx)
    }

    /// The cell at the totals `at`, whoever asks: a total includes the
    /// cells under it the user may not read (see `meet_value`, whose reader
    /// has been asked about).
    pub(super) fn total_cell(&mut self, at: Vec<Option<Total>>, ctx: &[Mem]) -> Result<Option<V>> {
        self.total_asked(at, Vec::new(), ctx)
    }

    /// The same, `None` where the user may not read one of the cells at the
    /// elements `asked` at each position (empty: nobody is asked about).
    fn total_asked(
        &mut self,
        mut at: Vec<Option<Total>>,
        mut asked: Vec<Option<Vec<ElementId>>>,
        ctx: &[Mem],
    ) -> Result<Option<V>> {
        let Some(cube) = self.cube else { return Ok(None) };
        let n = self.dims.len();
        if self.collecting.is_some() || self.elsewhere.is_some() || ctx.len() < n {
            return Ok(None);
        }
        let asks = self.masks && !asked.is_empty();
        for p in 0..n {
            let MId::Calc(c) = ctx[p].id else { continue };
            if at[p].is_some() {
                continue;
            }
            // (Members of several hierarchies: the leaves under them all.)
            if let Some(meet) = self.calcs[c as usize].meet.clone() {
                if self.at_hidden_leaf(cube, &meet) || meet.leaves.is_empty() && meet.alone().is_none() {
                    return if meet.leaves.is_empty() { Ok(Some(V::Empty)) } else { self.hidden_cell().map(Some) };
                }
                at[p] = Some(meet.alone().map_or_else(|| meet.total.clone(), |e| Total::of([e])));
                if asks {
                    asked[p] = Some(meet.stands_at(cube));
                }
                continue;
            }
            let expr = self.calcs[c as usize].expr.clone();
            let Expr::Call { name, args } = &*expr else { return Ok(None) };
            if name.func() != Some(Func::Aggregate) || args.len() != 1 {
                return Ok(None);
            }
            let other = self.eval_set(&args[0], ctx, None)?;
            let before: Vec<bool> = at.iter().map(Option::is_some).collect();
            if !self.totals_of(&other, &mut at) || at[p].is_none() {
                return Ok(None);
            }
            for (q, total) in at.iter().enumerate().filter(|(q, _)| asks && !before[*q]) {
                asked[q] = total.as_ref().map(|t| t.members().to_vec());
            }
        }
        let mut ids = Vec::with_capacity(n);
        let mut totals: Vec<Option<Total>> = Vec::with_capacity(n);
        for (m, total) in ctx[..n].iter().zip(at) {
            match (total, m.id) {
                (Some(total), _) => {
                    let Some(first) = total.members().first() else { return Ok(None) };
                    ids.push(*first);
                    // (One member: the member itself.)
                    totals.push(Some(total).filter(|t| t.alone().is_none()));
                }
                (None, MId::Element(e)) => {
                    ids.push(e);
                    totals.push(None);
                }
                (None, MId::Calc(_)) => return Ok(None),
            }
        }
        if asks {
            let of: Vec<Vec<ElementId>> =
                asked.into_iter().zip(&ids).map(|(all, e)| all.unwrap_or_else(|| vec![*e])).collect();
            let (mut k, mut idx) = (ids.clone(), vec![0; n]);
            for i in 0..of.iter().map(Vec::len).product() {
                crate::cancel::check_every(i, 1024)?;
                (0..n).for_each(|p| k[p] = of[p][idx[p]]);
                if self.filter.cell_hidden(cube, &k) {
                    return Ok(None);
                }
                grid::next_index(&mut idx, of.iter().map(Vec::len));
            }
        }
        let value = match self.source {
            Some(s) => s.read_total(self.model, cube, &ids, &totals)?,
            None => crate::rules::read_total(self.model, cube, &ids, &totals)?,
        };
        Ok(Some(V::from(value)))
    }

    /// The members of a set per cube position, for `aggregate_cell`: the
    /// set's tuples must be elements of the same cube hierarchies, of
    /// positions not taken in `at`, and every combination of their members
    /// (each counted once).
    pub(super) fn totals_of(&self, set: &[Tuple], at: &mut [Option<Total>]) -> bool {
        let Some(first) = set.first() else { return false };
        let mut positions = Vec::with_capacity(first.len());
        for m in first {
            match self.hiers[m.h as usize].pos {
                Some(p) if p < at.len() && at[p].is_none() && !positions.contains(&p) => positions.push(p),
                _ => return false,
            }
        }
        let mut members: Vec<Vec<ElementId>> = vec![Vec::new(); positions.len()];
        let mut seen: Vec<rustc_hash::FxHashSet<ElementId>> = vec![Default::default(); positions.len()];
        let mut tuples: rustc_hash::FxHashSet<Vec<ElementId>> = Default::default();
        for t in set {
            if t.len() != first.len() {
                return false;
            }
            let mut key = Vec::with_capacity(t.len());
            for (i, m) in t.iter().enumerate() {
                let MId::Element(e) = m.id else { return false };
                if m.h != first[i].h {
                    return false;
                }
                if seen[i].insert(e) {
                    members[i].push(e);
                }
                key.push(e);
            }
            tuples.insert(key);
        }
        let all = members.iter().try_fold(1usize, |n, m| n.checked_mul(m.len()));
        if all != Some(tuples.len()) {
            return false;
        }
        for (p, m) in positions.into_iter().zip(members) {
            at[p] = Some(Total::of(m));
        }
        true
    }
}
