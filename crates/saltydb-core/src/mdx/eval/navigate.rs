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
        // (Those the user may see: one hidden took a place among the `n`.)
        let tuples = self.secure(self.children(m).into_iter().map(|c| vec![c]).collect(), None);
        let mut keys = Keys::with_capacity(tuples.len());
        for t in &tuples {
            let cc = self.apply_tuple(ctx, t);
            keys.push(match expr {
                Some(Expr::Null) | None => self.cell(&cc)?,
                Some(e) => self.eval_scalar(e, &cc)?,
            });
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
    /// (For a user some elements are hidden from: the first the user sees.
    /// A cell at a hidden default member would show what its element's
    /// security keeps back.)
    pub(super) fn first_root(&self, h: u16) -> Option<Mem> {
        if !self.secured {
            return self.first_root_of(h);
        }
        let hi = &self.hiers[h as usize];
        let first = self.default_named_there(h).filter(|e| self.visible(Mem::el(h, *e)));
        first.or_else(|| self.filter.first_visible(&hi.dim, self.h(h))).map(|e| Mem::el(h, e))
    }

    /// Everybody's default member of a hierarchy, whoever asks.
    pub(super) fn first_root_of(&self, h: u16) -> Option<Mem> {
        let hier = self.h(h);
        let first = self.default_named_there(h).or_else(|| hier.roots().next().or_else(|| hier.members().next()));
        first.map(|e| Mem::el(h, e))
    }

    /// The default member of `}HierarchyProperties`, when it names an
    /// element.
    fn default_named_there(&self, h: u16) -> Option<ElementId> {
        let hier = self.h(h);
        hier.default_member_name().and_then(|n| self.hiers[h as usize].dim.find_in(hier, n))
    }

    /// Whether a member is an element hidden from the user. Sets are
    /// filtered as they are made (`secure`); a member that is named, or
    /// reached from another (`.Parent`, `.Lag`, `StrToMember`), is asked
    /// about here: the cells at it are not the user's to read.
    pub(super) fn hidden(&mut self, m: Mem) -> bool {
        let MId::Element(e) = m.id else { return false };
        let hidden = match self.hidden_seen.get(&(m.h, e)) {
            Some(h) => *h,
            None => {
                let hidden = !self.visible(m);
                self.hidden_seen.insert((m.h, e), hidden);
                hidden
            }
        };
        if hidden {
            self.met_hidden.set(true);
        }
        hidden
    }

    /// An expression's value, and whether an element hidden from the user
    /// was met in working it out. What names no member for everybody (the
    /// member before the first) is one thing; what does for this user
    /// alone is another: the cell is one the user may not read, and not
    /// the row's own in its place.
    pub(super) fn eval_hiding(&mut self, e: &Expr, ctx: &[Mem], limit: Option<usize>) -> Result<(V, bool)> {
        hiding::note_asked_hiding();
        let before = self.met_hidden.replace(false);
        let v = self.eval(e, ctx, limit);
        let hidden = self.met_hidden.replace(before);
        if hidden {
            self.met_hidden.set(true);
        }
        Ok((v?, hidden))
    }

    /// No member, or a set of none.
    pub(super) fn is_nowhere(v: &V) -> bool {
        matches!(v, V::Member(None)) || matches!(v, V::Set(s) if s.is_empty())
    }

    /// A part of a formula: a member hidden from the user is a hidden cell
    /// there.
    pub(super) fn eval_part(&mut self, e: &Expr, ctx: &[Mem], limit: Option<usize>) -> Result<V> {
        match self.eval_hiding(e, ctx, limit)? {
            (V::Member(None), true) => self.hidden_cell(),
            (v, _) => Ok(v),
        }
    }

    /// An expression read for its value: also a set of the one member that
    /// is hidden from the user is a hidden cell.
    pub(super) fn eval_read(&mut self, e: &Expr, ctx: &[Mem]) -> Result<V> {
        // (`eval_hiding`, but that a value with nothing hidden on the way, as
        // every one is for most users, is handed on as it came.)
        let before = self.met_hidden.replace(false);
        let v = self.eval(e, ctx, None);
        if !self.met_hidden.get() {
            self.met_hidden.set(before);
            return v;
        }
        match v? {
            v if Self::is_nowhere(&v) => self.hidden_cell(),
            v => Ok(v),
        }
    }

    /// A member a function asks something about (`IsLeaf`, `IsAncestor`):
    /// of one hidden from the user a formula is told nothing. (It was told
    /// no, and took the branch for that.) A condition of an axis is told
    /// no.
    pub(super) fn member_asked(&mut self, e: &Expr, ctx: &[Mem]) -> Result<Option<Mem>> {
        let (v, hidden) = self.eval_hiding(e, ctx, None)?;
        if hidden && Self::is_nowhere(&v) {
            self.hidden_cell()?;
            return Ok(None);
        }
        self.to_member(v)
    }

    /// Whether two members, levels or hierarchies are the same. One hidden
    /// from the user is not known to be: a formula is told nothing, and a
    /// condition of an axis no. (It was no member, and the same as any
    /// other that is none.)
    pub(super) fn is_same(&mut self, a: &Expr, b: &Expr, ctx: &[Mem]) -> Result<V> {
        let mut sides = [V::Empty, V::Empty];
        for (side, e) in sides.iter_mut().zip([a, b]) {
            *side = match self.eval_hiding(e, ctx, None)? {
                (v, true) if Self::is_nowhere(&v) => {
                    self.hidden_cell()?;
                    return Ok(V::Bool(false));
                }
                (v, _) => v,
            };
        }
        let [a, b] = sides;
        Ok(V::Bool(match (&a, &b) {
            (V::Level(h, d), V::Level(k, e)) => (h, d) == (k, e),
            (V::Hier(h), V::Hier(k)) => h == k,
            _ => self.to_member(a)? == self.to_member(b)?,
        }))
    }

    /// A set made to be kept: whether hidden elements were left out of it,
    /// or hidden cells taken as empty, is remembered with it (see `met_set`).
    pub(super) fn set_kept(&mut self, make: impl FnOnce(&mut Self) -> Result<Vec<Tuple>>) -> Result<Arc<Vec<Tuple>>> {
        let (met, before) = (self.met_hidden.replace(false), self.taken_empty.get());
        let set = make(self);
        let hidden = self.met_hidden.replace(met);
        let set = Arc::new(set?);
        if hidden {
            self.cut_sets.insert(Arc::as_ptr(&set) as usize);
            self.met_hidden.set(true);
        }
        if self.taken_empty.get() > before {
            self.guessed_sets.insert(Arc::as_ptr(&set) as usize);
        }
        Ok(set)
    }

    /// Notes that a kept set is read. One that was made with a hidden cell
    /// as empty is as good as that cell to a formula: which members it has
    /// is so for this user alone.
    pub(super) fn met_set(&mut self, set: &Arc<Vec<Tuple>>) -> Result<()> {
        let at = Arc::as_ptr(set) as usize;
        if self.cut_sets.contains(&at) {
            self.met_hidden.set(true);
        }
        if self.guessed_sets.contains(&at) {
            self.hidden_cell()?;
        }
        Ok(())
    }

    /// The default member of a hierarchy where an expression asks for it.
    /// An axis or a set has the first the user may see, as the query has
    /// where it leaves the dimension out. A value has everybody's: a
    /// share of the default member's cell is not to be another share for
    /// a user from whom that member is hidden, but none.
    pub(super) fn default_named(&self, h: u16) -> Option<Mem> {
        if !(self.secured && self.in_value) {
            return self.first_root(h);
        }
        let everyones = self.first_root_of(h)?;
        if self.visible(everyones) {
            return Some(everyones);
        }
        self.met_hidden.set(true);
        None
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
        let behind = ctx.get(self.dims.len()..).unwrap_or_default();
        match self.hiers[h as usize].pos {
            // (The default member of a row that has another beside it: see
            // `apply_tuple`.)
            Some(_) if behind.iter().any(|m| m.h == h) => behind.iter().find(|m| m.h == h).copied(),
            // (A meeting of no members has none: see `nowhere`.)
            Some(p) => ctx.get(p).and_then(|m| match m.id {
                MId::Calc(c) => match &self.calcs[c as usize].meet {
                    Some(meet) => {
                        // (Hidden from the user, which is not none.)
                        if meet.parts.is_empty() {
                            self.met_hidden.set(true);
                        }
                        self.member_for(h, &meet.parts)
                    }
                    None => Some(*m),
                },
                MId::Element(_) => Some(*m),
            }),
            None => self.member_for(h, behind).or_else(|| self.default_named(h)),
        }
    }

    /// Of a row's members, in the order they came, the one a hierarchy's
    /// name stands for: its own, else the last of its dimension.
    fn member_for(&self, h: u16, members: &[Mem]) -> Option<Mem> {
        let own = members.iter().find(|m| m.h == h);
        own.or_else(|| members.iter().rev().find(|m| self.same_dimension(m.h, h))).copied()
    }

    pub(super) fn parent(&self, m: Mem) -> Option<Mem> {
        match m.id {
            MId::Element(_) if m.via != NO_VIA => self.via_parent(m),
            MId::Element(e) => self.h(m.h).member_tables().parent(e).map(|p| Mem::el(m.h, p)),
            MId::Calc(c) => self.calcs[c as usize].parent,
        }
    }

    /// A member's parent as the user may know of it.
    pub(super) fn seen_parent(&self, m: Mem) -> Option<Mem> {
        self.parent(m).filter(|p| !self.secured || self.visible(*p))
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
                    // (An ancestor hidden from the user has no value.)
                    if !own && !(self.secured && self.hidden(m)) {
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
