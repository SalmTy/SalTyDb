//! Names: members' and hierarchies' unique names, and the members, subsets,
//! hierarchies and sets that names in a query stand for.

use super::*;

/// Whether the user may know of an element (`None` in its place: of every
/// one).
pub(super) type Seen<'s> = &'s dyn Fn(ElementId) -> bool;

impl<'a> Evaluator<'a> {
    // ----- names -----

    pub(super) fn member_name(&self, m: Mem) -> String {
        match m.id {
            MId::Element(e) => self.hiers[m.h as usize].dim.element_name(e).to_string(),
            MId::Calc(c) => self.calcs[c as usize].name.clone(),
        }
    }

    /// `[Dim].[Hier].[...]` for an element's first occurrence (see
    /// [`Self::member_path`]).
    /// (`seen`: whether the reader may know of an element: no other is
    /// named.)
    pub fn unique_name_of(dim: &Dimension, h: &Hierarchy, e: ElementId, seen: &dyn Fn(ElementId) -> bool) -> String {
        let (mut out, mut path) = (String::new(), Vec::new());
        Self::push_unique_name_of(&mut out, &mut path, dim, h, e, None, Some(seen));
        out
    }

    /// Appends the unique name of an occurrence of an element (`via`: the
    /// parent it was reached through, `None` for its first occurrence) to
    /// `out` (`path` is working space).
    pub(super) fn push_unique_name_of(
        out: &mut String,
        path: &mut Vec<ElementId>,
        dim: &Dimension,
        h: &Hierarchy,
        e: ElementId,
        ups: Option<&[ElementId]>,
        seen: Option<Seen>,
    ) {
        Self::member_path(path, h, e, ups, seen);
        out.reserve(16 + dim.name().len() + h.name().len() + 16 * path.len());
        out.push('[');
        push_esc(out, dim.name());
        out.push_str("].[");
        push_esc(out, h.name());
        out.push_str("].[");
        for (i, id) in path.iter().rev().enumerate() {
            if i > 0 {
                out.push('^');
            }
            push_esc(out, dim.element_name(*id));
        }
        out.push(']');
    }

    /// The elements that name an occurrence of an element, as the reference
    /// server names it: the element alone when it occurs once in the
    /// hierarchy, otherwise it and its ancestors up to the first that tells
    /// this occurrence from the element's other ones (`P-10009` under its
    /// family and under new launches: `Family A^P-10009`, `New
    /// Launches^P-10009`). Element first, then up. (The whole path from the
    /// root was written before.)
    /// (`ups`: the occurrence's ancestors, its parent first, when it is
    /// not the element's first occurrence.)
    /// (`seen`: an ancestor the user may not know of is not named, nor
    /// what is above it: the occurrences are told apart by the others.)
    pub(super) fn member_path(
        path: &mut Vec<ElementId>,
        h: &Hierarchy,
        e: ElementId,
        ups: Option<&[ElementId]>,
        seen: Option<Seen>,
    ) {
        let seen = |e: &ElementId| seen.is_none_or(|s| s(*e));
        path.clear();
        path.push(e);
        let tables = h.member_tables();
        if tables.is_single() || (h.parents(e).len() <= 1 && ups.is_none() && Self::occurs_once(h, e)) {
            return;
        }
        // This occurrence's ancestors: those it was reached through, or
        // first parents up.
        let mut own = vec![e];
        match ups {
            Some(ups) => own.extend(ups.iter().copied().take_while(seen)),
            None => {
                let mut cur = tables.parent(e);
                while let Some(p) = cur.filter(seen) {
                    own.push(p);
                    if own.len() > 10_000 {
                        break;
                    }
                    cur = tables.parent(p);
                }
            }
        }
        // Every occurrence's ancestors (a few; capped).
        let mut all: Vec<Vec<ElementId>> = Vec::new();
        let mut stack: Vec<Vec<ElementId>> = vec![vec![e]];
        while let Some(p) = stack.pop() {
            let top = *p.last().expect("a path");
            let parents: Vec<ElementId> = h.parents(top).iter().copied().filter(seen).collect();
            if parents.is_empty() || p.len() > 10_000 {
                all.push(p);
            } else {
                for q in parents {
                    let mut next = p.clone();
                    next.push(q);
                    stack.push(next);
                }
            }
            if all.len() + stack.len() > 4096 {
                break;
            }
        }
        if all.len() <= 1 {
            return;
        }
        // The fewest ancestors that no other occurrence shares.
        let mut k = 0;
        while k + 1 < own.len() && all.iter().any(|q| *q != own && q.len() > k && q[..=k] == own[..=k]) {
            k += 1;
        }
        path.clear();
        path.extend_from_slice(&own[..=k]);
    }

    /// Whether an element and all its ancestors have one parent each (it
    /// occurs once).
    pub(super) fn occurs_once(h: &Hierarchy, e: ElementId) -> bool {
        let mut cur = e;
        for _ in 0..10_000 {
            match h.parents(cur) {
                [] => return true,
                [p] => cur = *p,
                _ => return false,
            }
        }
        true
    }

    pub(super) fn unique_name(&self, m: Mem) -> String {
        let hi = &self.hiers[m.h as usize];
        match m.id {
            MId::Element(e) => {
                let (mut out, mut path) = (String::new(), Vec::new());
                let seen = |e: ElementId| self.visible(Mem::el(m.h, e));
                Self::push_unique_name_of(
                    &mut out,
                    &mut path,
                    &hi.dim,
                    self.h(m.h),
                    e,
                    self.occurrence_ups(m).as_deref(),
                    self.secured.then_some(&seen as Seen),
                );
                out
            }
            MId::Calc(c) => {
                format!("{}.[{}]", self.hier_path(m.h), esc(&self.calcs[c as usize].name))
            }
        }
    }

    /// A subset of a hierarchy: the user's private one first, then the public one.
    pub(super) fn find_subset(&self, h: u16, name: &str) -> Option<Arc<crate::dimension::Subset>> {
        let hi = &self.hiers[h as usize];
        self.filter
            .private_subset(hi.dim.name(), &hi.hier, name)
            .or_else(|| self.h(h).subset(name).cloned().map(Arc::new))
    }

    /// The subset the subset function names, by its scope argument:
    /// "PUBLIC" (a public view's named subsets) takes the public subset of
    /// the name alone; otherwise the user's session or private subset of
    /// the name comes first.
    pub(super) fn scoped_subset(
        &mut self,
        h: u16,
        name: &str,
        scope: Option<&Expr>,
        ctx: &[Mem],
    ) -> Result<Arc<crate::dimension::Subset>> {
        let public = match scope {
            Some(a) => Self::text(&self.eval_scalar(a, ctx)?).eq_ignore_ascii_case("public"),
            None => false,
        };
        match public {
            true => self.h(h).subset(name).cloned().map(Arc::new),
            false => self.find_subset(h, name),
        }
        .ok_or_else(|| Error::not_found("Subset", name.to_string()))
    }

    /// The members of a subset (dynamic subsets are evaluated).
    pub(super) fn subset_set(
        &mut self,
        h: u16,
        subset: &crate::dimension::Subset,
        limit: Option<usize>,
    ) -> Result<Vec<Tuple>> {
        if let Some(src) = &subset.expression {
            let set = self.dynamic_set(h, &subset.name, src)?;
            return Ok(set[..limit.map_or(set.len(), |l| l.min(set.len()))].to_vec());
        }
        let s = subset.elements.iter().filter_map(|e| self.find_member(h, e)).map(|m| vec![m]).collect();
        Ok(self.secure(s, limit))
    }

    /// The set of a dynamic subset, worked out the first time the query
    /// asks for it, as a set of the query's own is (see `query_set`): it is
    /// the same wherever it is read. (By its expression: a private and a
    /// public subset may have one name.)
    fn dynamic_set(&mut self, h: u16, name: &str, src: &str) -> Result<Arc<Vec<Tuple>>> {
        let key = (src.to_string(), self.lenient_members);
        if let Some(set) = self.subset_sets.get(&key).cloned() {
            self.met_set(&set)?;
            return Ok(set);
        }
        // (A subset whose expression leads back to itself is told, as a
        // query's set is: see `making_sets`.)
        let making = (h, NameKey::new(name));
        if self.making_subsets.contains(&making) {
            return Err(err(format!("subset '{name}' is recursive")));
        }
        self.making_subsets.push(making);
        let made = self.for_the_query(|me| {
            me.with_parsed(src, |me, e| {
                let base = me.default_context()?;
                me.eval_set(e, &base, None)
            })?
        });
        self.making_subsets.pop();
        let set = made?;
        // (An axis it leaves empty for want of a member asks why: see
        // `eval_axes`.)
        if !(set.is_empty() && self.missing_member.get()) {
            self.subset_sets.insert(key, set.clone());
        }
        self.met_set(&set)?;
        Ok(set)
    }

    /// Makes a set that is kept for the whole query, whatever asks for it
    /// first: of the cells as they are where a formula is only looked
    /// through for the cells it reads, and of the query's cube where the
    /// formula is worked out in another; a set, not what a value or a
    /// formula makes of it (see `default_named`, `met_set`).
    fn for_the_query(&mut self, make: impl FnOnce(&mut Self) -> Result<Vec<Tuple>>) -> Result<Arc<Vec<Tuple>>> {
        let in_value = std::mem::replace(&mut self.in_value, false);
        let in_formula = std::mem::replace(&mut self.in_formula, false);
        let (collecting, noted) = (self.collecting.take(), std::mem::take(&mut self.noted));
        let elsewhere = self.elsewhere.take();
        let made = self.set_kept(make);
        (self.collecting, self.noted, self.elsewhere) = (collecting, noted, elsewhere);
        (self.in_value, self.in_formula) = (in_value, in_formula);
        made
    }

    /// Works `f` out of the expression a text gives (an error: of the text).
    /// The expression is held where figures over sets were kept by it: they
    /// are known by its address, which another text's would have next.
    pub(super) fn with_parsed<R>(&mut self, text: &str, f: impl FnOnce(&mut Self, &Expr) -> R) -> Result<R> {
        if let Some(e) = self.parsed.get(text).and_then(|of| of.first()).cloned() {
            return Ok(f(self, &e));
        }
        let e = Arc::new(crate::mdx::parser::parse_expression(text)?);
        let before = self.keys_made;
        let r = f(self, &e);
        if self.keys_made != before {
            // (Worked out within itself, a text has more than one.)
            self.parsed.entry(text.to_string()).or_default().push(e);
        }
        Ok(r)
    }

    /// Whether a name that is no element of a hierarchy is answered as a
    /// hidden element's name is (see `MdxOptions::conceal_unknown_members`).
    pub(super) fn conceals(&self, h: u16) -> bool {
        self.opts.conceal_unknown_members
            && self.secured
            && self.filter.restricts_dimension(self.hiers[h as usize].dim.name())
    }

    pub(super) fn find_member(&self, h: u16, name: &str) -> Option<Mem> {
        // An element whose own name has a caret in it: the name as it is,
        // before it is read as a path. (`[x^y]` answered with the element
        // `y` under `x`, or with none.)
        if name.contains('^') {
            if let Some(e) = self.hiers[h as usize].dim.try_lookup_in(self.h(h), name) {
                return Some(Mem::el(h, e));
            }
        }
        let leaf = name.rsplit('^').next().unwrap_or(name);
        let key = NameKey::new(leaf);
        if let Some(i) = self.calcs.iter().position(|c| c.h == h && NameKey::new(&c.name) == key) {
            return Some(Mem::calc(h, i as u32));
        }
        let hi = &self.hiers[h as usize];
        let e = hi.dim.try_lookup_in(self.h(h), leaf)?;
        // A caret path selects the member under specific parents: each
        // step a child of the one before (any other path is the element's
        // first occurrence).
        let mut steps = name.split('^').map(|s| hi.dim.try_lookup_in(self.h(h), s));
        let mut at = steps.next().flatten().map(|top| Mem::el(h, top));
        for step in steps {
            at = match (at, step) {
                (Some(m @ Mem { id: MId::Element(p), .. }), Some(c)) if self.h(h).parents(c).contains(&p) => {
                    Some(self.child_under(m, c))
                }
                _ => None,
            };
        }
        Some(at.filter(|m| m.id == MId::Element(e)).unwrap_or(Mem::el(h, e)))
    }

    /// Depth-first walk of a hierarchy (the reference server `.Members`): roots in index order,
    /// children in edge order; multi-parent elements appear under each parent.
    /// (To a user under each parent they may read, once where they read
    /// none: once more would be a parent hidden from them.)
    pub(super) fn dfs_members(&self, h: u16) -> Vec<Mem> {
        let hier = self.h(h);
        let secured = self.secured && self.filter.restricts_dimension(self.hiers[h as usize].dim.name());
        if secured && !hier.member_tables().is_single() {
            return self.seen_members(h);
        }
        let mut out = Vec::with_capacity(hier.len());
        let mut stack: Vec<Mem> = hier.roots().map(|e| Mem::el(h, e)).collect();
        stack.reverse();
        while let Some(m) = stack.pop() {
            out.push(m);
            let mut kids = self.children(m);
            kids.reverse();
            stack.extend(kids);
        }
        out
    }

    /// `dfs_members` as a user with elements hidden from them has them.
    fn seen_members(&self, h: u16) -> Vec<Mem> {
        let hier = self.h(h);
        let seen: rustc_hash::FxHashSet<ElementId> = hier.members().filter(|e| self.visible(Mem::el(h, *e))).collect();
        let mut out = Vec::with_capacity(seen.len());
        // (A member, and whether it is met under one that is seen.)
        let mut stack: Vec<(Mem, bool)> = hier.roots().map(|e| (Mem::el(h, e), false)).collect();
        stack.reverse();
        let mut met = rustc_hash::FxHashSet::default();
        while let Some((m, under)) = stack.pop() {
            let MId::Element(e) = m.id else { continue };
            let there = seen.contains(&e);
            // Under a hidden parent: not where it is under a seen one too,
            // nor twice; a hidden one is gone through once.
            if !(there && under) && (there && hier.parents(e).iter().any(|p| seen.contains(p)) || !met.insert(e)) {
                continue;
            }
            if there {
                out.push(m);
            }
            stack.extend(self.children(m).into_iter().rev().map(|c| (c, there)));
        }
        out
    }

    /// Resolves `[Dim].[Hier]` (or `[Dim]`) at the start of a path.
    /// Returns the hierarchy and how many parts were consumed.
    pub(super) fn resolve_hierarchy(&mut self, parts: &[IdPart], member_follows: bool) -> Result<Option<(u16, usize)>> {
        // What the same names were found to be before, in this query: an
        // expression evaluated at every cell or tuple names its hierarchies
        // each time (a dimension and a hierarchy looked up by name, the
        // hierarchy's name copied, the query's hierarchies searched).
        let second = parts.get(1).map(|p| &*p.name);
        let known = self.named_hiers.iter().find(|n| {
            n.member_follows == member_follows && *n.first == *parts[0].name && n.second.as_deref() == second
        });
        if let Some(known) = known {
            return Ok(Some(known.found));
        }
        let found = self.find_hierarchy(parts, member_follows)?;
        if let Some(found) = found {
            if self.named_hiers.len() < NAMED_HIERS {
                self.named_hiers.push(NamedHier {
                    first: parts[0].name.to_string(),
                    second: second.map(str::to_string),
                    member_follows,
                    found,
                });
            }
        }
        Ok(found)
    }

    /// Whether the user may name a dimension in the query: one they may
    /// read, or one of the query's own cube (a query of a cube over a
    /// dimension hidden from its user is refused whole: here it is an
    /// administrator's).
    pub(super) fn may_name(&self, dim: &Dimension) -> bool {
        self.dims.iter().any(|d| names_equal(d.name(), dim.name())) || self.filter.dimension_readable(dim.name())
    }

    pub(super) fn find_hierarchy(&mut self, parts: &[IdPart], member_follows: bool) -> Result<Option<(u16, usize)>> {
        let Ok(dim) = self.model.dimension(&parts[0].name) else { return Ok(None) };
        let dim = dim.clone();
        if !self.may_name(&dim) {
            return Err(Error::denied(crate::Denial::NoRead));
        }
        if let Some(p1) = parts.get(1) {
            if let Some(h) = dim.hierarchy(&p1.name) {
                let hn = h.name().to_string();
                return Ok(Some((self.hier_index(&dim, &hn), 2)));
            }
        }
        // Control dimensions (`}ElementAttributes_X`, ...) have a single
        // hierarchy, so `[}Dim].[Member]` is unambiguous (common the reference server idiom).
        if member_follows && parts.len() > 1 && self.opts.strict_names && !dim.name().starts_with('}') {
            return Err(err(format!(
                "'{}' must be fully qualified as [{}].[<hierarchy>].[{}]",
                parts.iter().map(|p| format!("[{}]", p.name)).collect::<Vec<_>>().join("."),
                parts[0].name,
                parts.last().unwrap().name
            )));
        }
        let hn = main_hierarchy(&dim)?.name().to_string();
        Ok(Some((self.hier_index(&dim, &hn), 1)))
    }

    /// Whether an identifier is a bare word given to a function (`ASC`,
    /// `SELF`, ...): one name, not in brackets, of no dimension and no set
    /// of the query's.
    pub(super) fn is_flag_word(&self, parts: &[IdPart]) -> bool {
        parts.len() == 1
            && !parts[0].bracketed()
            && self.model.dimension(&parts[0].name).is_err()
            && !self.is_query_set(&NameKey::new(&parts[0].name))
    }

    /// Whether a name is one of the query's sets.
    pub(super) fn is_query_set(&self, key: &NameKey) -> bool {
        self.sets.contains_key(key) || self.set_exprs.contains_key(key)
    }

    /// The query's set of this name, worked out the first time it is asked
    /// for: once, where the query's slicer puts it (a set the slicer
    /// itself needs: before that), with the members the user may not see
    /// left out.
    pub(super) fn query_set(&mut self, key: &NameKey) -> Result<Option<Arc<Vec<Tuple>>>> {
        if let Some(set) = self.sets.get(key).cloned() {
            self.met_set(&set)?;
            return Ok(Some(set));
        }
        let Some(expr) = self.set_exprs.get(key).cloned() else { return Ok(None) };
        if self.making_sets.contains(key) {
            let through: Vec<&str> = self.making_sets.iter().map(|k| k.as_str()).collect();
            return Err(err(format!(
                "the set '{}' is defined by itself (through {})",
                key.as_str(),
                through.join(", ")
            )));
        }
        let ctx = match &self.set_context {
            Some(ctx) => ctx.clone(),
            None => self.default_context()?,
        };
        self.making_sets.push(key.clone());
        let made = crate::with_stack(|| self.for_the_query(|me| me.eval_set(&expr, &ctx, None)));
        self.making_sets.pop();
        let set = made?;
        NAMED_SETS_MADE.with(|n| n.set(n.get() + 1));
        self.sets.insert(key.clone(), set.clone());
        self.met_set(&set)?;
        Ok(Some(set))
    }

    /// The set an expression names when it is one of the query's sets and
    /// nothing else (`[S]`, `{[S]}`), as it is held: for what only reads
    /// a set. A calculated member that counts a set, sums over it or takes
    /// an item of it is evaluated at every cell, and copied the set each
    /// time (0.3 ms a cell for a set of 20,000 tuples).
    pub(super) fn shared_set(&mut self, e: &Expr, ctx: &[Mem]) -> Result<Option<Arc<Vec<Tuple>>>> {
        let parts = match e {
            Expr::Id(parts) => parts,
            Expr::Set(items) => match items.as_slice() {
                [Expr::Id(parts)] => parts,
                // (A set written out and kept: see `inline_set`.)
                _ => return self.inline_set(e, ctx, false),
            },
            _ => return self.inline_set(e, ctx, false),
        };
        if parts.len() != 1 {
            return self.inline_set(e, ctx, false);
        }
        let key = NameKey::new(&parts[0].name);
        if !self.is_query_set(&key) {
            return self.inline_set(e, ctx, false);
        }
        // (What the name would be taken for before a set of the query.)
        if self.members_by_id.contains_key(parts.as_slice()) || self.attribute_shorthand(parts, ctx, false)?.is_some() {
            return Ok(None);
        }
        self.query_set(&key)
    }

    /// A set argument for a function that only reads it: taken where it is
    /// held when it is one of the query's sets or a kept one (no copy of
    /// it, a vector per tuple, at every cell a calculated member is
    /// evaluated for), evaluated otherwise.
    pub(super) fn set_to_read(&mut self, e: &Expr, ctx: &[Mem]) -> Result<SetRead> {
        Ok(match self.shared_set(e, ctx)? {
            Some(set) => SetRead::Shared(set),
            None => SetRead::Own(self.eval_set(e, ctx, None)?),
        })
    }

    pub(super) fn resolve_id(&mut self, parts: &[IdPart], limit: Option<usize>) -> Result<V> {
        if parts.len() == 1 {
            let key = NameKey::new(&parts[0].name);
            if let Some(set) = self.query_set(&key)? {
                // (As much of it as is asked for: `HEAD` of a long set
                // copies its head.)
                let n = limit.map_or(set.len(), |l| l.min(set.len()));
                return Ok(V::Set(set[..n].to_vec()));
            }
        }
        match self.resolve_hierarchy(parts, true)? {
            Some((h, used)) if used == parts.len() => Ok(V::Hier(h)),
            Some((h, _)) => {
                let name = &parts.last().unwrap().name;
                let found = self.find_member(h, name);
                if found.is_none() {
                    // Level names: }HierarchyProperties names, or level000, level001, ...
                    if let Some(n) = self.h(h).level_by_name(name) {
                        return Ok(V::Level(h, n));
                    }
                    // [Dim].[Hier].[Subset] stands for the subset's members.
                    if let Some(sub) = self.find_subset(h, name) {
                        return Ok(V::Set(self.subset_set(h, &sub, limit)?));
                    }
                }
                // (An element hidden from the user is no member where it is
                // named: left out of a set, as a set made by a function
                // leaves it out, and no cell in a tuple.)
                if let Some(m) = found {
                    if self.secured && self.hidden(m) {
                        self.hidden_ids.insert(parts.to_vec());
                        return Ok(V::Member(None));
                    }
                }
                match found {
                    Some(m) => Ok(V::Member(Some(m))),
                    None if self.lenient_members => Ok(V::Member(None)),
                    // (Answered as a hidden element's name is: see
                    // `MdxOptions::conceal_unknown_members`.)
                    None if self.conceals(h) => {
                        self.met_hidden.set(true);
                        self.hidden_ids.insert(parts.to_vec());
                        Ok(V::Member(None))
                    }
                    None => Err(Error::not_found("Element", name.to_string())),
                }
            }
            None => Err(no_object(&parts[0].name)),
        }
    }
}

/// The hierarchy a dimension is read through where none is named.
pub(super) fn main_hierarchy(dim: &Dimension) -> Result<&Hierarchy> {
    dim.main_hierarchy().ok_or_else(|| err(format!("dimension '{}' has no hierarchy", dim.name())))
}
