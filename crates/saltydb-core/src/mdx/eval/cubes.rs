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
            let v = self.eval(i, ctx, None)?;
            match v {
                V::Member(None) => return Ok(V::Empty),
                other => given.extend(self.to_tuple(other)?),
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
        if self.cube.is_some_and(|c| std::ptr::eq(c, &*target)) && ctx.len() >= n {
            let mut ids = Vec::with_capacity(n);
            for (p, current) in ctx[..n].iter().enumerate() {
                let m = given.iter().rev().find(|m| self.hiers[m.h as usize].pos == Some(p)).unwrap_or(current);
                match m.id {
                    MId::Element(e) if m == current || !self.must_meet(*current, *m) => ids.push(e),
                    // (A calculated member, or a member of another
                    // hierarchy than the cell's: met.)
                    MId::Element(_) | MId::Calc(_) => {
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
        for d in &tdims {
            let key = NameKey::new(d.name());
            let of_dim = |m: &Mem| NameKey::new(self.hiers[m.h as usize].dim.name()) == key;
            let m = match given.iter().rev().find(|m| of_dim(m)) {
                Some(m) => Some(*m),
                None => self.member_left_out(d.name(), ctx)?,
            };
            let id = match m {
                Some(Mem { id: MId::Element(e), .. }) => e,
                Some(Mem { id: MId::Calc(c), h, .. }) => {
                    match &self.calcs[c as usize].meet {
                        Some(meet) if self.hiers[h as usize].pos.is_none() => met.push((ids.len(), meet.clone())),
                        _ => calculated = true,
                    }
                    0
                }
                None => {
                    let h = names::main_hierarchy(d)?;
                    h.roots()
                        .next()
                        .or_else(|| h.members().next())
                        .ok_or_else(|| err(format!("dimension '{}' is empty", d.name())))?
                }
            };
            ids.push(id);
        }
        if calculated {
            let at = tdims
                .iter()
                .zip(&ids)
                .map(|(d, id)| {
                    let key = NameKey::new(d.name());
                    self.dims.iter().position(|q| NameKey::new(q.name()) == key).ok_or(*id)
                })
                .collect();
            let c = self.apply_tuple(ctx, &given);
            self.elsewhere = Some(Elsewhere { cube: target, at, met });
            let v = self.cell_unmasked(&c);
            self.elsewhere = None;
            return v;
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
                    MId::Calc(c) => Some(c),
                    MId::Element(_) => None,
                },
                Err(_) => None,
            })
            .reduce(|a, b| self.outer_calc(a, b));
        if let Some(c) = calc {
            return Ok(self.calc_cell(c, coords)?.unwrap_or_else(|| V::Str(RECURSION.into())));
        }
        let ids: Vec<ElementId> = there
            .at
            .iter()
            .map(|p| match p {
                Ok(p) => match coords[*p].id {
                    MId::Element(e) => e,
                    MId::Calc(_) => unreachable!("no calculated member is left"),
                },
                Err(e) => *e,
            })
            .collect();
        let (target, met) = (there.cube.clone(), there.met.clone());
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
        // A cell the user may not read is empty to an expression, by its
        // cube's name as by its members alone (see `cell`).
        if self.named_cube(target)? && self.filter.cell_hidden(target, &ids) {
            return Ok(V::Empty);
        }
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
        let mut c = there.default_context()?;
        for p in 0..there.dims.len() {
            let dim = there.dims[p].clone();
            let Some(m) = self.member_left_out(dim.name(), ctx)? else { continue };
            let MId::Element(e) = m.id else { continue };
            let here = &self.hiers[m.h as usize];
            if dim.hierarchy(&here.hier).is_none() {
                continue;
            }
            let h = there.hier_index(&dim, &here.hier.clone());
            if let Some(same) = there.find_member(h, here.dim.element_name(e)) {
                c[p] = same;
            }
        }
        let start = c.clone();
        for i in items {
            match there.eval(i, &start, None)? {
                V::Member(None) => return Ok(V::Empty),
                other => {
                    let t = there.to_tuple(other)?;
                    c = there.apply_tuple(&c, &t);
                }
            }
        }
        let Some(ids) = element_ids(&c[..there.dims.len()]) else { return Ok(V::Empty) };
        if foreign.readable.as_ref().is_some_and(|readable| !readable(&foreign.model, &target, &ids)) {
            return Ok(V::Empty);
        }
        let key = (format!("{database}\u{0}{cube}"), ids);
        if let Some(v) = self.foreign.get(&key) {
            return Ok(v.clone());
        }
        let v = V::from(there.read_raw(&target, &key.1)?);
        self.foreign.insert(key, v.clone());
        Ok(v)
    }
}
