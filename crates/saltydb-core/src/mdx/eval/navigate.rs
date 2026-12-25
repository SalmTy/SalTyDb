//! Moving between members: children, parents, siblings, levels,
//! descendants, and a member's place among them.

use super::*;

impl<'a> Evaluator<'a> {
    /// The `n` children of `m` with the highest (lowest) values of `expr`
    /// (default: the current cell), in value order.
    pub(super) fn ranked_children(
        &mut self,
        m: Mem,
        n: usize,
        expr: Option<&Expr>,
        top: bool,
        ctx: &[Mem],
    ) -> Result<Vec<Tuple>> {
        let children = self.children(m);
        let mut keys = Keys::with_capacity(children.len());
        let mut tuples = Vec::with_capacity(children.len());
        for c in children {
            let t = vec![c];
            let cc = self.apply_tuple(ctx, &t);
            let v = match expr {
                Some(Expr::Null) | None => self.cell(&cc)?,
                Some(e) => self.eval_scalar(e, &cc)?,
            };
            keys.push(v);
            tuples.push(t);
        }
        let mut keyed: Vec<(f64, Tuple)> = keys.into_keys().into_iter().zip(tuples).collect();
        if top {
            keyed.sort_by(|a, b| b.0.total_cmp(&a.0));
        } else {
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        keyed.truncate(n);
        Ok(keyed.into_iter().map(|(_, t)| t).collect())
    }

    /// Children of a member. A child records the parent it was reached
    /// through only when that matters, i.e. when it is not on the way down
    /// the first parents: an element with several parents reached through
    /// another than its first, and everything below it. Like the reference
    /// server, `[D].[H].[X]` and the first-parent `X` are the same member.
    pub(super) fn children(&self, m: Mem) -> Vec<Mem> {
        match m.id {
            MId::Element(e) => self.h(m.h).children(e).iter().map(|(c, _)| self.child_under(m, *c)).collect(),
            MId::Calc(_) => vec![],
        }
    }

    /// The member an element is as a child of `parent` (see `children`).
    pub(super) fn child_under(&self, parent: Mem, child: ElementId) -> Mem {
        let first = match parent.id {
            MId::Element(p) => parent.via == NO_VIA && self.h(parent.h).member_tables().parent(child) == Some(p),
            MId::Calc(_) => true,
        };
        if first {
            return Mem::el(parent.h, child);
        }
        let mut held = self.occurrences.borrow_mut();
        let next = held.parents.len() as u32;
        let via = *held.at.entry(parent).or_insert(next);
        if via == next {
            held.parents.push(parent);
        }
        Mem { h: parent.h, id: MId::Element(child), via }
    }

    /// The parent a member was reached through (none for one on the way
    /// down the first parents).
    pub(super) fn via_parent(&self, m: Mem) -> Option<Mem> {
        (m.via != NO_VIA).then(|| self.occurrences.borrow().parents[m.via as usize])
    }

    /// The ancestors of a member reached through another parent than its
    /// first (its parent first), `None` for one on the way down the first
    /// parents.
    pub(super) fn occurrence_ups(&self, m: Mem) -> Option<Vec<ElementId>> {
        self.via_parent(m)?;
        let mut ups = Vec::new();
        let mut at = m;
        while let Some(p @ Mem { id: MId::Element(e), .. }) = self.parent(at) {
            ups.push(e);
            at = p;
        }
        Some(ups)
    }

    /// First root of a hierarchy: The reference server's default member.
    pub(super) fn first_root(&self, h: u16) -> Option<Mem> {
        // The }HierarchyProperties default member, when it names an element.
        let hier = self.h(h);
        // (For a user some elements are hidden from: the first of each
        // that the user sees. A cell at a hidden default member would show
        // what its element's security keeps back.)
        let shown = |e: &ElementId| !self.secured || self.visible(Mem::el(h, *e));
        if let Some(e) =
            hier.default_member_name().and_then(|n| self.hiers[h as usize].dim.find_in(hier, n)).filter(shown)
        {
            return Some(Mem::el(h, e));
        }
        self.h(h).roots().find(shown).or_else(|| self.h(h).members().find(shown)).map(|e| Mem::el(h, e))
    }

    /// Whether a member is an element hidden from the user. Sets are
    /// filtered as they are made (`secure`); a member that is named, or
    /// reached from another (`.Parent`, `.Lag`, `StrToMember`), is asked
    /// about here: the cells at it are not the user's to read.
    pub(super) fn hidden(&mut self, m: Mem) -> bool {
        let MId::Element(e) = m.id else { return false };
        if let Some(h) = self.hidden_seen.get(&(m.h, e)) {
            return *h;
        }
        let hidden = !self.visible(m);
        self.hidden_seen.insert((m.h, e), hidden);
        hidden
    }

    /// A value an expression gave, for a user some elements are hidden
    /// from: a hidden member is no member (its cells are empty).
    pub(super) fn shown_value(&mut self, v: V) -> V {
        match v {
            V::Member(Some(m)) if self.hidden(m) => V::Member(None),
            V::Tuple(t) if t.iter().any(|m| self.hidden(*m)) => V::Member(None),
            v => v,
        }
    }

    /// Current member of a hierarchy in a context: the member of its
    /// dimension the row (the cell, the tuple gone through) has, whichever
    /// hierarchy of the dimension that is of, and the default member of the
    /// hierarchy where the row has none. The same in a query of a cube and
    /// in a set worked out by itself (a set expression, a subset): there an
    /// attribute was read of the default member at every row of another
    /// hierarchy than the one named.
    pub(super) fn current_member(&self, h: u16, ctx: &[Mem]) -> Option<Mem> {
        match self.hiers[h as usize].pos {
            Some(p) => ctx.get(p).map(|m| match m.id {
                MId::Calc(c) => match &self.calcs[c as usize].meet {
                    Some(meet) => self.member_for(h, &meet.parts).unwrap_or(*m),
                    None => *m,
                },
                MId::Element(_) => *m,
            }),
            None => self.member_for(h, ctx.get(self.dims.len()..).unwrap_or_default()).or_else(|| self.first_root(h)),
        }
    }

    /// Of a row's members, in the order they came, the one a hierarchy's
    /// name stands for: its own, else the last of its dimension.
    fn member_for(&self, h: u16, members: &[Mem]) -> Option<Mem> {
        let own = members.iter().find(|m| m.h == h);
        own.or_else(|| members.iter().rev().find(|m| self.same_dimension(m.h, h))).copied()
    }

    /// The member a context has of a dimension of another cube that a tuple
    /// of that cube leaves out. No hierarchy is named, so that members of
    /// several meet: what a cell of the query's cube holds at that
    /// position, and the same made of the row's where the query's cube, if
    /// it has one, is not of the dimension (see `Meet`).
    pub(super) fn member_left_out(&mut self, dimension: &str, ctx: &[Mem]) -> Result<Option<Mem>> {
        let key = NameKey::new(dimension);
        let of_dimension = |m: &&Mem| NameKey::new(self.hiers[m.h as usize].dim.name()) == key;
        let Some((at, m)) = ctx.iter().enumerate().find(|(_, m)| of_dimension(m)) else { return Ok(None) };
        let rest = &ctx[at + 1..];
        if self.hiers[m.h as usize].pos.is_some() || !rest.iter().any(|x| self.same_dimension(x.h, m.h)) {
            return Ok(Some(*m));
        }
        let mut parts = vec![*m];
        for x in rest.iter().filter(|x| self.same_dimension(x.h, m.h)) {
            // (A calculated member meets nothing: the later stands.)
            if [parts[parts.len() - 1].id, x.id].iter().any(|id| matches!(id, MId::Calc(_))) {
                parts.clear();
            }
            parts.push(*x);
        }
        // The dimension's default member is as if it were not there when
        // another comes after it (see `placed`).
        let dim = self.hiers[m.h as usize].dim.clone();
        let default = self.default_of(&dim)?;
        if parts.len() > 1 && (parts[0].h, parts[0].id) == (default.h, default.id) && self.holds_every_leaf(default) {
            parts.remove(0);
        }
        Ok(Some(if let [one] = parts[..] { one } else { self.meeting(parts) }))
    }

    /// A cell of a cube at which the row's members of several hierarchies
    /// meet, at the positions `met` (see `member_left_out`): what a query
    /// of that cube reads (see `meet_value`), each leaf as the user may
    /// read it.
    pub(super) fn met_cell(
        &mut self,
        target: &Arc<Cube>,
        mut ids: Vec<ElementId>,
        met: &[(usize, Arc<Meet>)],
    ) -> Result<V> {
        if met.iter().any(|(_, meet)| meet.leaves.is_empty()) {
            return Ok(V::Empty);
        }
        for (p, meet) in met {
            ids[*p] = meet.leaves[0].0;
        }
        if met.iter().all(|(_, meet)| matches!(meet.leaves[..], [(_, w)] if w == 1.0)) {
            return self.read_named(target, ids);
        }
        // As a total of the cube is worked out, where it can be.
        let whole = met.iter().all(|(_, meet)| meet.set.is_some());
        if whole && self.collecting.is_none() && !self.named_cube(target)? {
            let mut totals: Vec<Option<Arc<[ElementId]>>> = vec![None; ids.len()];
            for (p, meet) in met.iter().filter(|(_, meet)| meet.leaves.len() > 1) {
                totals[*p] = Some(meet.leaves.iter().map(|(leaf, _)| *leaf).collect());
            }
            let value = match self.source {
                Some(s) => s.read_total(self.model, target, &ids, &totals)?,
                None => Some(crate::rules::read_total(self.model, target, &ids, &totals)?),
            };
            if let Some(v) = value {
                return Ok(V::from(v));
            }
        }
        // Leaf by leaf: every combination, where several dimensions meet.
        let mut at = vec![0usize; met.len()];
        let mut sum = 0.0;
        for n in 0.. {
            crate::cancel::check_every(n, 1024)?;
            let mut weight = 1.0;
            for ((p, meet), i) in met.iter().zip(&at) {
                let (leaf, w) = meet.leaves[*i];
                ids[*p] = leaf;
                weight *= w;
            }
            if let V::Num(x) = self.read_named(target, ids.clone())? {
                sum += x * weight;
            }
            let Some(next) = (0..met.len()).rev().find(|k| at[*k] + 1 < met[*k].1.leaves.len()) else { break };
            at[next] += 1;
            at[next + 1..].fill(0);
        }
        Ok(if sum == 0.0 { V::Empty } else { V::Num(sum) })
    }

    pub(super) fn parent(&self, m: Mem) -> Option<Mem> {
        match m.id {
            MId::Element(_) if m.via != NO_VIA => self.via_parent(m),
            MId::Element(e) => self.h(m.h).member_tables().parent(e).map(|p| Mem::el(m.h, p)),
            MId::Calc(c) => self.calcs[c as usize].parent,
        }
    }

    pub(super) fn siblings(&self, m: Mem) -> Vec<Mem> {
        let mut out: Vec<Mem> = match self.parent(m) {
            Some(p) => self.children(p),
            None => self.h(m.h).roots().map(|e| Mem::el(m.h, e)).collect(),
        };
        // (One the query made under a parent is among its children.)
        if let MId::Calc(c) = m.id {
            if let Some(p) = self.calcs[c as usize].parent {
                out.extend(
                    (0..self.calcs.len() as u32)
                        .filter(|i| self.calcs[*i as usize].h == m.h && self.calcs[*i as usize].parent == Some(p))
                        .map(|i| Mem::calc(m.h, i)),
                );
            }
        }
        out
    }

    pub(super) fn level_members(&self, h: u16, depth: u32) -> Vec<Mem> {
        self.level(h, depth).members.clone()
    }

    /// The members of a level in the hierarchy's order, and each element's
    /// place among them: worked out the first time the query asks. (The
    /// previous member, a lag, a range and the last periods each walked
    /// the whole hierarchy to list the level and searched the list: at
    /// every cell of a column, rows times the level.)
    pub(super) fn level(&self, h: u16, depth: u32) -> Arc<Level> {
        if let Some(level) = self.levels.borrow().get(&(h, depth)) {
            return level.clone();
        }
        // In the hierarchy's depth-first order: a level whose members sit
        // under parents of different depths (an elimination entity beside
        // the countries of its region) took them in the order the elements
        // were made, so the previous member of one was another region's.
        // Every occurrence at that depth, as the depth-first walk meets them
        // (an element under two parents at that depth is there twice).
        let mut place: HashMap<(MId, u32), usize> = HashMap::default();
        let mut members: Vec<Mem> = Vec::new();
        for m in self.dfs_members(h) {
            if self.mdepth(m) == depth && !place.contains_key(&(m.id, m.via)) {
                place.insert((m.id, m.via), members.len());
                members.push(m);
            }
        }
        let level = Arc::new(Level { members, place });
        self.levels.borrow_mut().insert((h, depth), level.clone());
        level
    }

    /// Where a member stands among the members of its level.
    pub(super) fn place_in_level(&self, level: &Level, m: Mem) -> Option<usize> {
        level.place.get(&(m.id, m.via)).or_else(|| level.place.get(&(m.id, NO_VIA))).copied()
    }

    pub(super) fn is_ancestor(&self, a: Mem, b: Mem) -> bool {
        match (a.id, b.id) {
            // (A leaf is nothing's ancestor: asked of every member of an
            // axis and its neighbour, mostly leaves.)
            (MId::Element(x), MId::Element(y)) if a.h == b.h && x != y => {
                if self.hiers[a.h as usize].dim.element_type(x).is_leaf() {
                    return false;
                }
                let h = self.h(a.h);
                h.member_tables().is_above(x, y).unwrap_or_else(|| h.is_ancestor(x, y))
            }
            _ => false,
        }
    }

    /// Hierarchize of a set holding members reached under a second parent:
    /// each member stands under the parent it was reached through (its
    /// first parent otherwise), by its place among its parent's children
    /// at every step from its root; with `post`, below its descendants.
    /// Tuples at the same place keep their order. Calculated members come
    /// last.
    pub(super) fn hierarchize_by_paths(&self, set: Vec<Tuple>, post: bool) -> Vec<Tuple> {
        let path = |m: Mem| -> Vec<usize> {
            let h = self.h(m.h);
            let mut out = Vec::new();
            let mut at = m;
            loop {
                let e = match at.id {
                    MId::Element(e) => e,
                    MId::Calc(c) => return vec![usize::MAX - 1_000_000 + c as usize],
                };
                match self.parent(at) {
                    Some(p @ Mem { id: MId::Element(pe), .. }) => {
                        out.push(h.children(pe).iter().position(|(c, _)| *c == e).unwrap_or(usize::MAX));
                        at = p;
                    }
                    _ => {
                        out.push(h.roots().position(|r| r == e).unwrap_or(usize::MAX));
                        break;
                    }
                }
            }
            out.reverse();
            out
        };
        let cmp = |a: &Vec<usize>, b: &Vec<usize>| -> std::cmp::Ordering {
            let n = a.len().min(b.len());
            a[..n].cmp(&b[..n]).then_with(|| if post { b.len().cmp(&a.len()) } else { a.len().cmp(&b.len()) })
        };
        let mut keyed: Vec<(Vec<Vec<usize>>, Tuple)> =
            set.into_iter().map(|t| (t.iter().map(|m| path(*m)).collect(), t)).collect();
        keyed.sort_by(|(a, _), (b, _)| {
            a.iter().zip(b).map(|(x, y)| cmp(x, y)).find(|o| o.is_ne()).unwrap_or(std::cmp::Ordering::Equal)
        });
        keyed.into_iter().map(|(_, t)| t).collect()
    }

    /// (`upto`: no more members than this are wanted.)
    pub(super) fn descendants(&self, m: Mem, flag: &str, target_depth: Option<u32>, upto: usize) -> Vec<Mem> {
        let base = self.mdepth(m);
        let mut out = Vec::new();
        let mut stack = vec![m];
        while let Some(x) = stack.pop() {
            if out.len() >= upto {
                break;
            }
            let d = self.mdepth(x);
            let kids = self.children(x);
            let is_leaf = kids.is_empty();
            let include = match (flag, target_depth) {
                // Leaves down to that depth (a consolidation at that depth is not one).
                ("LEAVES", Some(t)) => is_leaf && d <= t,
                ("LEAVES", None) => is_leaf,
                (f, Some(t)) => match f {
                    "SELF" => d == t,
                    "AFTER" => d > t,
                    "BEFORE" => d < t,
                    "BEFORE_AND_AFTER" => d != t,
                    "SELF_AND_AFTER" => d >= t,
                    "SELF_AND_BEFORE" => d <= t,
                    _ => true, // SELF_BEFORE_AFTER
                },
                (_, None) => true,
            };
            if include && d >= base {
                out.push(x);
            }
            for k in kids.into_iter().rev() {
                stack.push(k);
            }
        }
        out
    }

    /// Drills one tuple (DrilldownMember): with RECURSIVE, drilled children
    /// that are themselves drill targets are drilled too.
    /// (`upto`: no more tuples than this are wanted.)
    pub(super) fn drill(
        &self,
        t: Tuple,
        targets: &[Tuple],
        all: bool,
        recursive: bool,
        upto: usize,
        out: &mut Vec<Tuple>,
    ) {
        let drilled = t.len() == 1 && (all || targets.iter().any(|x| x.len() == 1 && x[0] == t[0]));
        let m = t.first().copied();
        out.push(t);
        if let (true, Some(m)) = (drilled, m) {
            for c in self.children(m) {
                if out.len() >= upto {
                    break;
                }
                if recursive {
                    self.drill(vec![c], targets, all, recursive, upto, out);
                } else {
                    out.push(vec![c]);
                }
            }
        }
    }

    /// ParallelPeriod: the member at the same relative position under the
    /// ancestor (at `target` depth) `n` periods back.
    pub(super) fn parallel_period(&self, m: Mem, target: u32, n: i64) -> Option<Mem> {
        let depth = self.mdepth(m);
        let mut anc = m;
        while self.mdepth(anc) > target {
            anc = self.parent(anc)?;
        }
        let level = self.level(m.h, target);
        let i = (self.place_in_level(&level, anc)? as i64).checked_sub(n)?;
        let other = *level.members.get(usize::try_from(i).ok()?)?;
        let pos = self.descendants(anc, "SELF", Some(depth), usize::MAX).iter().position(|x| x.same_element(&m))?;
        self.descendants(other, "SELF", Some(depth), usize::MAX).get(pos).copied()
    }

    /// Hierarchical `Order` (`ASC` / `DESC`): members stay under their
    /// ancestors, in the set or not, which are ordered among themselves by
    /// their own values; equal ones are in the hierarchy's order. Of tuples
    /// of several hierarchies the last one is ordered, within the others in
    /// their hierarchies' order.
    /// Given the tuples and the value of each: the places of the tuples in
    /// the order (the tuples themselves are not moved or copied).
    pub(super) fn order_hierarchically(
        &mut self,
        tuples: &[Tuple],
        values: Vec<V>,
        key: &Expr,
        ctx: &[Mem],
        desc: bool,
    ) -> Result<Vec<u32>> {
        // A member the query made has no place in the hierarchy: the set
        // stays as it is.
        if tuples.iter().any(|t| t.iter().any(|m| matches!(m.id, MId::Calc(_)))) {
            return Ok((0..tuples.len() as u32).collect());
        }
        // Each step of a path to a member, once: its value and its place.
        struct Step {
            value: V,
            place: usize,
        }
        let mut steps: Vec<Step> = Vec::new();
        let mut of: HashMap<(Tuple, MId), usize> = HashMap::default();
        let mut paths: Vec<Vec<usize>> = Vec::with_capacity(tuples.len());
        let mut asked: Vec<(usize, Tuple)> = Vec::new();
        for (value, t) in values.iter().zip(tuples) {
            let Some((last, prefix)) = t.split_last() else {
                paths.push(Vec::new());
                continue;
            };
            let prefix: Tuple = prefix.to_vec();
            let mut path = Vec::new();
            let mut at = Some(*last);
            while let Some(m) = at {
                let own = path.is_empty();
                let next = steps.len();
                let i = *of.entry((prefix.clone(), m.id)).or_insert(next);
                if i == next {
                    steps.push(Step { value: V::Empty, place: self.natural_place(m) });
                    if !own {
                        let mut tuple = prefix.clone();
                        tuple.push(Mem { via: NO_VIA, ..m });
                        asked.push((i, tuple));
                    }
                }
                if own {
                    steps[i].value = value.clone();
                    // (Its value is known: not asked for as an ancestor's.)
                    asked.retain(|(j, _)| *j != i);
                }
                path.push(i);
                at = self.parent(m);
            }
            path.reverse();
            paths.push(path);
        }
        if member_condition(key).is_none() && !asked.is_empty() {
            let tuples: Vec<Tuple> = asked.iter().map(|(_, t)| t.clone()).collect();
            let expr = key.clone();
            self.prefetch_for(&tuples, ctx, |me, c| me.eval_scalar(&expr, c).map(|_| ()))?;
        }
        for (i, tuple) in asked {
            let c = self.apply_tuple(ctx, &tuple);
            steps[i].value = self.eval_scalar(key, &c)?;
        }
        if keys::both_kinds(steps.iter().map(|s| &s.value)) {
            let values = steps.iter_mut().map(|s| std::mem::replace(&mut s.value, V::Empty)).collect();
            for (s, value) in steps.iter_mut().zip(keys::one_kind(values)) {
                s.value = value;
            }
        }
        let prefixes: Vec<Vec<Vec<usize>>> = tuples
            .iter()
            .map(|t| t.iter().take(t.len().saturating_sub(1)).map(|m| self.natural_path(*m)).collect())
            .collect();
        let mut places: Vec<u32> = (0..tuples.len() as u32).collect();
        places.sort_by(|a, b| {
            let (a, b) = (*a as usize, *b as usize);
            prefixes[a].cmp(&prefixes[b]).then_with(|| {
                let (x, y) = (&paths[a], &paths[b]);
                for (i, j) in x.iter().zip(y) {
                    if i == j {
                        continue;
                    }
                    let (s, t) = (&steps[*i], &steps[*j]);
                    let o = keys::sort_order(&s.value, &t.value).then(s.place.cmp(&t.place));
                    return if desc { o.reverse() } else { o };
                }
                // (An ancestor before what is under it.)
                x.len().cmp(&y.len())
            })
        });
        Ok(places)
    }

    /// Where an element stands in its hierarchy.
    fn natural_place(&self, m: Mem) -> usize {
        match m.id {
            MId::Element(e) => self.h(m.h).index_of(e).unwrap_or(usize::MAX),
            MId::Calc(c) => usize::MAX - c as usize,
        }
    }

    /// The places of a member's ancestors, from the root, and its own.
    fn natural_path(&self, m: Mem) -> Vec<usize> {
        let mut out = Vec::new();
        let mut at = Some(m);
        while let Some(m) = at {
            out.push(self.natural_place(m));
            at = self.parent(m);
        }
        out.reverse();
        out
    }

    /// Generation counted from the leaves: 0 for a leaf, else one more than
    /// its highest child.
    pub(super) fn generation(&self, m: Mem) -> u32 {
        self.children(m).into_iter().map(|c| self.generation(c) + 1).max().unwrap_or(0)
    }

    pub(super) fn member_level_value(&self, m: Mem) -> u32 {
        // The reference server element level (0 = leaf).
        match m.id {
            MId::Element(e) => {
                let hi = &self.hiers[m.h as usize];
                hi.dim.element_level(self.h(m.h), e)
            }
            MId::Calc(_) => 0,
        }
    }
}
