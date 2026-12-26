//! Cells of cubes named in a query, `[cube].(tuple)`: of this database
//! and of others, and where members of several hierarchies of a dimension
//! meet in them (see `Meet`).

use super::*;

impl<'a> Evaluator<'a> {
    /// `[cube].(tuple)`: reads a cell of any cube (see `Expr::CubeTuple`).
    pub(super) fn cube_tuple(&mut self, cube: &str, items: &[Expr], ctx: &[Mem]) -> Result<V> {
        // (A tuple names its cube: what a member is being worked out in
        // does not reach into it.)
        let outer = self.elsewhere.take();
        let v = self.cube_tuple_cell(cube, items, ctx);
        self.elsewhere = outer;
        v
    }

    pub(super) fn cube_tuple_cell(&mut self, cube: &str, items: &[Expr], ctx: &[Mem]) -> Result<V> {
        let target = self.model.cube(cube)?.clone();
        self.named_cube(&target)?;
        let mut given: Vec<Mem> = Vec::new();
        for i in items {
            match self.eval_hiding(i, ctx, None)? {
                (v, true) if Self::is_nowhere(&v) => return self.hidden_cell(),
                (V::Member(None), false) => return Ok(V::Empty),
                (other, _) => given.extend(self.to_tuple(other)?),
            }
        }
        // The query's own cube, at a calculated member of the query (named
        // in the tuple, or the current member of a dimension it leaves
        // out): the cell of that tuple as it is without the cube's name,
        // the member's formula worked out there. (Such a cell read empty:
        // a lookup through `[Version].[x]`, itself `[Locked] + 0`, gave
        // nothing where the reference server gives the locked amount, and
        // every member built on it went wrong.)
        // (By the members' positions in the cube, which the context is
        // laid out by: looking the dimensions up by name for every tuple
        // made an ORDER of 2,000 members by such a cell a third slower.)
        let n = self.dims.len();
        // (Several members of one dimension meet, whichever the tuple names
        // and whichever are the row's: see `beside`. An attribute is its
        // element's own: of the member the tuple names it is read as it is.)
        let own = self.cube.is_some_and(|c| std::ptr::eq(c, &*target)) && ctx.len() >= n;
        let meet = given.iter().any(|g| self.beside(*g, &given, ctx));
        if own && meet {
            let mut c = self.apply_tuple(ctx, &given);
            if let Some(m) = given.iter().rev().find(|m| self.attribute_of(&target, **m)) {
                if let Some(p) = self.hiers[m.h as usize].pos {
                    c[p] = *m;
                }
            }
            return self.cell(&c);
        }
        if own {
            let mut ids = Vec::with_capacity(n);
            for (p, current) in ctx[..n].iter().enumerate() {
                let m = given.iter().rev().find(|m| self.hiers[m.h as usize].pos == Some(p)).unwrap_or(current);
                match m.id {
                    MId::Element(e) => ids.push(e),
                    // (A calculated member, or the row's members that meet.)
                    MId::Calc(_) => {
                        let c = self.apply_tuple(ctx, &given);
                        return self.cell(&c);
                    }
                }
            }
            return self.read_named(&target, ids);
        }
        let tdims = self.model.cube_dimensions(&target)?;
        let mut ids = Vec::with_capacity(tdims.len());
        // Another cube, at a calculated member of a dimension it has too:
        // the member's formula worked out in that cube, the cells it reads
        // that cube's (the reference server: a difference of two versions
        // looked up in a cube of rates is the difference of their rates).
        let mut calculated = false;
        let mut met = Vec::new();
        // (The row with the tuple's members put to it, as a cell of the
        // query's own cube is found.)
        let merged = (meet && given.iter().any(|g| self.beside(*g, &given, ctx) && !self.attribute_of(&target, *g)))
            .then(|| self.apply_tuple(ctx, &given));
        for d in &tdims {
            let key = NameKey::new(d.name());
            let of_dim = |m: &Mem| NameKey::new(self.hiers[m.h as usize].dim.name()) == key;
            let m = match (given.iter().rev().find(|m| of_dim(m)), &merged) {
                (Some(m), None) => Some(*m),
                (Some(m), _) if self.attribute_of(&target, *m) => Some(*m),
                (_, Some(merged)) => self.member_left_out(d.name(), merged)?,
                (None, None) => self.member_left_out(d.name(), ctx)?,
            };
            let id = match m {
                Some(Mem { id: MId::Element(e), .. }) => e,
                Some(Mem { id: MId::Calc(c), .. }) => match &self.calcs[c as usize].meet {
                    Some(meet) => {
                        // (One alone is its own cell: see `placed`.)
                        let alone = meet.alone();
                        if alone.is_none() {
                            met.push((ids.len(), meet.clone()));
                        }
                        alone.unwrap_or(0)
                    }
                    None => {
                        calculated = true;
                        0
                    }
                },
                // Its default member. (Nothing where that is hidden from the
                // user: not the cell of the first the user may see, which
                // is another cell than the one everybody else reads here.)
                None => {
                    let name = names::main_hierarchy(d)?.name().to_string();
                    let h = self.hier_index(d, &name);
                    let default = self
                        .first_root_of(h, |_| true)
                        .ok_or_else(|| err(format!("dimension '{}' is empty", d.name())))?;
                    if self.secured && self.hidden(default) {
                        return self.hidden_cell();
                    }
                    default.element().expect("an element is a hierarchy's default member")
                }
            };
            ids.push(id);
        }
        if calculated {
            let at: Vec<std::result::Result<usize, ElementId>> = tdims
                .iter()
                .zip(&ids)
                .map(|(d, id)| {
                    let key = NameKey::new(d.name());
                    self.dims.iter().position(|q| NameKey::new(q.name()) == key).ok_or(*id)
                })
                .collect();
            // (Where the query's cube has the dimension, the cell's own.)
            met.retain(|(p, _)| at[*p].is_err());
            let c = merged.unwrap_or_else(|| self.apply_tuple(ctx, &given));
            self.elsewhere = Some(Elsewhere { cube: target, at, met });
            let v = self.cell_unmasked(&c);
            self.elsewhere = None;
            return self.read_on(v);
        }
        self.met_cell(&target, ids, &met)
    }

    /// A cell of the cube a calculated member is worked out in (see
    /// `Elsewhere`): of the calculated members at the positions that cube
    /// has, the one of the highest solve order gives it; with none, the
    /// cube's own cell.
    pub(super) fn cell_elsewhere(&mut self, coords: &[Mem]) -> Result<V> {
        let Some(there) = self.elsewhere.as_ref() else { return Ok(V::Empty) };
        let calc = there
            .at
            .iter()
            .filter_map(|p| match p {
                Ok(p) => match coords[*p].id {
                    MId::Calc(c) if self.calcs[c as usize].meet.is_none() => Some(c),
                    _ => None,
                },
                Err(_) => None,
            })
            .reduce(|a, b| self.outer_calc(a, b));
        if let Some(c) = calc {
            return Ok(self.calc_cell(c, coords)?.unwrap_or_else(|| V::Str(RECURSION.into())));
        }
        // (Members that meet do so in that cube: its rules apply to them.)
        let (target, mut met) = (there.cube.clone(), there.met.clone());
        let mut ids: Vec<ElementId> = Vec::with_capacity(there.at.len());
        for (i, p) in there.at.iter().enumerate() {
            ids.push(match p {
                Ok(p) => match self.element_or_meet(coords[*p]) {
                    Ok(e) => e,
                    Err(meet) => {
                        met.push((i, meet.expect("no calculated member is left")));
                        0
                    }
                },
                Err(e) => *e,
            });
        }
        self.met_cell(&target, ids, &met)
    }

    /// Whether cells of a cube an expression names may be hidden from the
    /// user; an error when the user may not read the cube at all (the
    /// reference server's, as for the cube of a query).
    pub(super) fn named_cube(&mut self, target: &Arc<Cube>) -> Result<bool> {
        let at = Arc::as_ptr(target) as usize;
        if let Some((_, hides)) = self.named_cubes.iter().find(|(p, _)| *p == at) {
            return Ok(*hides);
        }
        if !self.filter.cube_readable(target) {
            return Err(Error::denied(crate::Denial::NoRead));
        }
        let hides = self.filter.hides_cells(target);
        self.named_cubes.push((at, hides));
        Ok(hides)
    }

    /// A cell of a cube by its elements, read once per query (and asked for
    /// with the others when cells are read ahead).
    pub(super) fn read_named(&mut self, target: &Arc<Cube>, ids: Vec<ElementId>) -> Result<V> {
        // A cell the user may not read is hidden by its cube's name as by
        // its members alone (see `cell`).
        if self.named_cube(target)? && self.filter.cell_hidden(target, &ids) {
            return self.hidden_in(target, &ids, &[]);
        }
        self.read_held(target, ids)
    }

    /// The same as it is, whoever asks: a leaf of a total the user may read
    /// (see `met_cell`).
    fn read_held(&mut self, target: &Arc<Cube>, ids: Vec<ElementId>) -> Result<V> {
        let key = (target.name().to_string(), ids);
        if let Some(v) = self.foreign.get(&key) {
            return Ok(v.clone());
        }
        if let Some(wanted) = self.collecting.as_mut() {
            wanted.named.push(key);
            return Ok(V::Empty);
        }
        let v = V::from(self.read_raw(target, &key.1)?);
        self.foreign.insert(key, v.clone());
        Ok(v)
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

    /// Whether a cube holds the attributes of a member's dimension.
    fn attribute_of(&self, target: &Cube, m: Mem) -> bool {
        target.attribute_dimension().is_some_and(|d| names_equal(d, self.hiers[m.h as usize].dim.name()))
    }

    /// Whether a member meets another where it is put on a row: of another
    /// hierarchy of its dimension, named beside it or the row's own.
    fn beside(&self, m: Mem, named: &[Mem], ctx: &[Mem]) -> bool {
        if matches!(m.id, MId::Calc(_)) {
            return false;
        }
        let other = |x: &Mem| x.h != m.h && self.same_dimension(x.h, m.h);
        named.iter().any(other)
            || match self.hiers[m.h as usize].pos {
                Some(p) => ctx.get(p).is_some_and(|base| self.must_meet(*base, m)),
                None => ctx.get(self.dims.len()..).unwrap_or_default().iter().any(other),
            }
    }

    /// What a context holds at a position where the row's member is none
    /// of the user's: a meeting of no members, whose cells are empty, which
    /// is no hierarchy's current member, and whose place any member put
    /// there takes.
    fn nowhere(&mut self, h: u16) -> Mem {
        self.calcs.push(Calc {
            meet: Some(Arc::new(Meet {
                parts: Vec::new(),
                leaves: Vec::new(),
                total: crate::rules::Total::met(&[], &[]),
            })),
            parent: None,
            h,
            name: String::new(),
            expr: Arc::new(Expr::Null),
            solve_order: i64::MIN,
            format: None,
        });
        Mem::calc(h, self.calcs.len() as u32 - 1)
    }

    /// The element a cell has at a position, or the members that meet there
    /// (`None`: a calculated member of the query's).
    pub(super) fn element_or_meet(&self, m: Mem) -> std::result::Result<ElementId, Option<Arc<Meet>>> {
        match m.id {
            MId::Element(e) => Ok(e),
            MId::Calc(c) => match &self.calcs[c as usize].meet {
                Some(meet) => meet.alone().ok_or_else(|| Some(meet.clone())),
                None => Err(None),
            },
        }
    }

    /// Whether members meet at one leaf alone, an element hidden from the
    /// user: the cell is that element's, which the user is to know nothing
    /// of, so it is empty to everything a query asks. (Under a total it
    /// counts, as under every total: see docs/security.md.)
    ///
    /// In an attribute cube also where a hidden element is one of several:
    /// no consolidation sums its elements' attributes, and the sum would
    /// be the one place to show those of a hidden element. The user is
    /// shown none, and not the sum of the others: a cell has one value,
    /// whoever asks.
    ///
    /// So is a meeting of no members (see `nowhere`).
    pub(super) fn at_hidden_leaf(&self, cube: &Cube, meet: &Meet) -> bool {
        if meet.parts.is_empty() {
            return true;
        }
        self.secured
            && meet.alone().is_none()
            && (meet.leaves.len() == 1 || cube.attribute_dimension().is_some())
            && meet.leaves.iter().any(|(leaf, _)| meet.parts.iter().any(|m| !self.visible(Mem::el(m.h, *leaf))))
    }

    /// Whether the user may not read a cell of `cube` at which members
    /// meet: at one leaf it is the leaf's cell; at several it is a total,
    /// which includes the leaves hidden from the user as every total does,
    /// and which the user may read who may read the cells of all the
    /// members that meet. (No entry of the security cube is for such a
    /// cell: who restricts the totals above a hidden leaf means it too.)
    fn met_hidden(&self, cube: &Cube, ids: &[ElementId], met: &[(usize, Arc<Meet>)]) -> bool {
        if met.iter().any(|(_, meet)| meet.leaves.is_empty()) {
            return false;
        }
        let at: Vec<Vec<ElementId>> = met.iter().map(|(_, meet)| meet.stands_at(cube)).collect();
        let (mut ids, mut idx) = (ids.to_vec(), vec![0; met.len()]);
        for _ in 0..at.iter().map(Vec::len).product() {
            for (((p, _), at), i) in met.iter().zip(&at).zip(&idx) {
                ids[*p] = at[*i];
            }
            if self.filter.cell_hidden(cube, &ids) {
                return true;
            }
            grid::next_index(&mut idx, at.iter().map(Vec::len));
        }
        false
    }

    /// Whether cell security hides from the user a cell of the query's
    /// cube. (Of a calculated member, no: what its formula reads is.)
    pub(super) fn cell_masked(&self, coords: &[Mem]) -> bool {
        let Some(cube) = self.cube.filter(|_| self.masks) else { return false };
        let mut met = Vec::new();
        let mut ids = Vec::with_capacity(self.dims.len());
        for (p, m) in coords.iter().take(self.dims.len()).enumerate() {
            ids.push(match self.element_or_meet(*m) {
                Ok(e) => e,
                Err(Some(meet)) => {
                    met.push((p, meet));
                    0
                }
                Err(None) => return false,
            });
        }
        if met.is_empty() {
            self.filter.cell_hidden(cube, &ids)
        } else {
            self.met_hidden(cube, &ids, &met)
        }
    }

    /// A cell of a cube at which the row's members of several hierarchies
    /// meet, at the positions `met` (see `member_left_out`): what a query
    /// of that cube reads (see `meet_value`), as the user may read it (see
    /// `met_hidden`).
    pub(super) fn met_cell(
        &mut self,
        target: &Arc<Cube>,
        mut ids: Vec<ElementId>,
        met: &[(usize, Arc<Meet>)],
    ) -> Result<V> {
        if met.iter().any(|(_, meet)| self.at_hidden_leaf(target, meet)) {
            return self.hidden_in(target, &ids, met);
        }
        if met.iter().any(|(_, meet)| meet.leaves.is_empty()) {
            return Ok(V::Empty);
        }
        for (p, meet) in met {
            ids[*p] = meet.leaves[0].0;
        }
        if met.iter().all(|(_, meet)| matches!(meet.leaves[..], [(_, w)] if w == 1.0)) {
            return self.read_named(target, ids);
        }
        let hides = self.named_cube(target)?;
        if hides && self.met_hidden(target, &ids, met) {
            return self.hidden_in(target, &ids, met);
        }
        // As a total of the cube is worked out, where it can be. (The
        // leaves' cells of another node's cube without rules add up to the
        // same, and are read ahead together.)
        let apart =
            self.source.is_some_and(|s| s.is_remote(self.model, target)) && self.model.compiled_rules(target).is_none();
        if !apart {
            if self.collecting.is_some() {
                return Ok(V::Empty);
            }
            let mut totals: Vec<Option<crate::rules::Total>> = vec![None; ids.len()];
            for (p, meet) in met.iter().filter(|(_, meet)| meet.total.alone().is_none()) {
                totals[*p] = Some(meet.total.clone());
            }
            return Ok(V::from(match self.source {
                Some(s) => s.read_total(self.model, target, &ids, &totals)?,
                None => crate::rules::read_total(self.model, target, &ids, &totals)?,
            }));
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
            match self.read_held(target, ids.clone())? {
                V::Num(x) => sum += x * weight,
                // (The text of a leaf that is itself one of the members.)
                text @ V::Str(_) if met.iter().all(|(_, meet)| meet.leaves.len() == 1 && meet.total.is_leaf()) => {
                    return Ok(text)
                }
                _ => {}
            }
            let Some(next) = (0..met.len()).rev().find(|k| at[*k] + 1 < met[*k].1.leaves.len()) else { break };
            at[next] += 1;
            at[next + 1..].fill(0);
        }
        Ok(if sum == 0.0 { V::Empty } else { V::Num(sum) })
    }

    /// `[database].[cube].(tuple)`: reads a cell of a cube of another
    /// database. The tuple is evaluated in that database (its dimensions,
    /// members and subsets). A dimension the tuple leaves out takes the
    /// query's current member of the dimension of the same name, when that
    /// database has such a member, else its default member there.
    pub(super) fn foreign_cube_tuple(&mut self, database: &str, cube: &str, items: &[Expr], ctx: &[Mem]) -> Result<V> {
        let Some(databases) = self.databases else {
            return Err(Error::not_found("Database", database));
        };
        let Some(foreign) = databases.open(database, cube)? else {
            return self.cube_tuple(cube, items, ctx);
        };
        let target = foreign.model.cube(cube)?.clone();
        let mut there = Evaluator::new(&foreign.model, &target, self.opts, &*foreign.filter)?;
        if let Some(source) = &foreign.source {
            there = there.with_source(&**source);
        }
        // (What is hidden there ends the formula here.)
        there.in_formula = self.in_formula;
        there.watched = true;
        let mut row = Vec::with_capacity(there.dims.len());
        match self.foreign_cell(database, cube, &target, &mut there, items, ctx, &mut row) {
            // (Hidden there. The cell of a member of the row, not of one the
            // tuple names, may be the own one of a set's tuple: see
            // `at_tuple`.)
            Err(_) if there.hid != hiding::Hid::No => self.hidden_by(|me, m| {
                let at = &me.hiers[m.h as usize];
                let p = there.dims.iter().position(|d| names_equal(d.name(), at.dim.name()))?;
                Some(row.get(p).is_some_and(|x: &Option<Mem>| x.is_some_and(|x| x.same_element(m))))
            }),
            v => v,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn foreign_cell(
        &mut self,
        database: &str,
        cube: &str,
        target: &Arc<Cube>,
        there: &mut Evaluator<'_>,
        items: &[Expr],
        ctx: &[Mem],
        row: &mut Vec<Option<Mem>>,
    ) -> Result<V> {
        let mut c = there.default_context()?;
        for p in 0..there.dims.len() {
            let dim = there.dims[p].clone();
            // (Where the default member there is hidden from the user: see
            // `cube_tuple_cell`.)
            if there.secured && there.first_root_of(c[p].h, |_| true) != Some(c[p]) {
                c[p] = there.nowhere(c[p].h);
            }
            row.push(self.member_left_out(dim.name(), ctx)?);
            let Some(m) = row[p] else { continue };
            // (Members that meet here do so there, each of its hierarchy.)
            let parts = match m.id {
                MId::Element(_) => vec![m],
                MId::Calc(c) => self.calcs[c as usize].meet.as_ref().map_or_else(Vec::new, |x| x.parts.clone()),
            };
            // (Hidden from the user there, or a name to be answered as if it
            // were: nothing is read at it, as at a hidden element named in
            // the tuple, unless the tuple names another member.)
            let mut hidden = false;
            let mut same = Vec::with_capacity(parts.len());
            for m in parts {
                let MId::Element(e) = m.id else { continue };
                let here = &self.hiers[m.h as usize];
                if dim.hierarchy(&here.hier).is_none() {
                    continue;
                }
                let h = there.hier_index(&dim, &here.hier.clone());
                match there.find_member(h, here.dim.element_name(e)) {
                    Some(m) if there.secured && there.hidden(m) => hidden = true,
                    None if there.conceals(h) => hidden = true,
                    found => same.extend(found),
                }
            }
            match same[..] {
                _ if hidden => c[p] = there.nowhere(c[p].h),
                [] => {}
                [one] => c[p] = one,
                _ => c = there.apply_tuple(&c, &same),
            }
        }
        // (An attribute is its element's own, whatever the row: see
        // `cube_tuple_cell`.)
        let own = target.attribute_dimension().and_then(|d| there.dims.iter().position(|x| names_equal(x.name(), d)));
        let start = c.clone();
        for i in items {
            match there.eval_hiding(i, &start, None)? {
                (v, true) if Self::is_nowhere(&v) => {
                    // (`CurrentMember` is the row's own.)
                    if !matches!(i, Expr::Method { name, .. } if name.eq_ignore_ascii_case("currentmember")) {
                        row.clear();
                    }
                    return there.hidden_cell();
                }
                (V::Member(None), false) => return Ok(V::Empty),
                (other, _) => {
                    let t = there.to_tuple(other)?;
                    // (Named, and not the row's.)
                    let named = there.apply_tuple(&c, &t);
                    for ((x, new), old) in row.iter_mut().zip(&named).zip(&c) {
                        *x = x.filter(|_| new == old);
                    }
                    c = named;
                    if let (Some(p), Some(m)) = (own, t.iter().rev().find(|m| there.hiers[m.h as usize].pos == own)) {
                        c[p] = *m;
                    }
                }
            }
        }
        let Some(ids) = element_ids(&c[..there.dims.len()]) else {
            // (Members that meet: read there as a cell of its own cube is.)
            return Ok(match there.cell(&c)? {
                V::Num(n) => V::Num(n),
                V::Str(s) => V::Str(s),
                _ => V::Empty,
            });
        };
        if there.filter.cell_hidden(target, &ids) {
            return there.hidden_cell();
        }
        let key = (format!("{database}\u{0}{cube}"), ids);
        if let Some(v) = self.foreign.get(&key) {
            return Ok(v.clone());
        }
        let v = V::from(there.read_raw(target, &key.1)?);
        self.foreign.insert(key, v.clone());
        Ok(v)
    }
}
