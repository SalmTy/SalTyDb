//! What reading a cell hidden from the user gives: nothing, and nothing is
//! what a formula that reads it gives (see `Evaluator::hidden_cell`). A
//! function over a set leaves out the set's own tuples whose cell is hidden
//! (see `Evaluator::at_tuple`).

use super::*;

/// The error on its way, where it is that of a hidden cell.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Hid {
    /// It is not.
    No,
    /// It is, and the cell is the own one of the tuple that a function over
    /// a set stands at (by its place in `Evaluator::standing`).
    Own(usize),
    /// It is any other: the formula gives nothing.
    Other,
    /// It is, and which of the two is not known: the formula is worked out
    /// again with its tuples noted (see `Evaluator::watched`).
    Unknown,
}

/// A tuple a function over a set stands at while an expression is worked
/// out for it.
#[derive(Default)]
pub(super) struct Standing {
    /// Its members, as the cell holds them.
    members: Vec<Mem>,
    /// Where those of the formula it is in begin.
    base: usize,
    /// The function makes a set by the value (`Filter`, `Order`).
    selects: bool,
}

/// What a cell has at a position: an element, or members that meet.
type Place<'m> = std::result::Result<ElementId, &'m Meet>;

impl<'a> Evaluator<'a> {
    /// `f`, worked out at the tuple `t` of a function's set (`c`: the
    /// context with it). `None`: its own cell is hidden from the user, and
    /// the tuple is left out. A function that `selects`, makes a set by the
    /// value, reads such a cell as an empty one instead, as it does on an
    /// axis: the set is the one the user is shown there. A hidden cell of
    /// other members than the tuple's own, which `f` names or goes to, is
    /// one the whole formula gives nothing for.
    pub(super) fn at_tuple<R>(
        &mut self,
        t: &[Mem],
        c: &[Mem],
        selects: bool,
        f: impl FnOnce(&mut Self) -> Result<R>,
    ) -> Result<Option<R>> {
        // (Outside a formula a hidden cell is an empty one.)
        if !self.in_formula {
            return f(self).map(Some);
        }
        if !self.watched {
            self.unwatched += 1;
            let r = f(self);
            self.unwatched -= 1;
            return r.map(Some);
        }
        let i = self.stands;
        if i == self.standing.len() {
            self.standing.push(Standing::default());
        }
        let here = &mut self.standing[i];
        here.members.clear();
        for m in t {
            let p = self.hiers[m.h as usize].pos;
            here.members.push(p.and_then(|p| c.get(p)).copied().unwrap_or(*m));
        }
        (here.base, here.selects) = (self.standing_from, selects);
        self.stands = i + 1;
        let r = f(self);
        self.stands = i;
        if r.is_err() && self.hid == Hid::Own(i) {
            self.hid = Hid::No;
            return Ok(None);
        }
        r.map(Some)
    }

    /// The value of an expression at a tuple of a set a function makes by
    /// it (see `at_tuple`).
    pub(super) fn select_by(&mut self, e: &Expr, t: &[Mem], c: &[Mem]) -> Result<V> {
        Ok(self.at_tuple(t, c, true, |me| me.eval_scalar(e, c))?.unwrap_or(V::Empty))
    }

    /// What reading a cell hidden from the user gives: nothing, and
    /// nothing is what a formula that reads it gives. (It read as empty in
    /// a sum, a ratio or a condition: the sales alone where the bonus was
    /// hidden, a figure nobody else was shown.) A condition or an order of
    /// an axis goes on, the cell as empty.
    pub(super) fn hidden_cell(&mut self) -> Result<V> {
        self.hidden_of(Hid::Other)
    }

    /// The same of the cell at `coords` of the query's cube.
    pub(super) fn hidden_at(&mut self, coords: &[Mem]) -> Result<V> {
        let hid = self.own_of(|me, m| {
            let held = coords.get(me.hiers[m.h as usize].pos?)?;
            Some(match held.id {
                MId::Element(e) => me.stands_in(*m, Ok(e)),
                MId::Calc(c) => {
                    held.same_element(m)
                        || me.calcs[c as usize].meet.as_ref().is_some_and(|x| me.stands_in(*m, x.alone().ok_or(x)))
                }
            })
        });
        self.hidden_of(hid)
    }

    /// The same of a cell of any cube, by its elements, and the members
    /// that meet at the positions `met`.
    pub(super) fn hidden_in(&mut self, cube: &Cube, ids: &[ElementId], met: &[(usize, Arc<Meet>)]) -> Result<V> {
        let hid = self.own_of(|me, m| {
            let dim = me.hiers[m.h as usize].dim.name();
            let p = cube.dimensions().iter().position(|d| names_equal(d, dim))?;
            let place = met.iter().find(|(at, _)| *at == p).map_or(Ok(ids[p]), |(_, meet)| Err(&**meet));
            Some(me.stands_in(*m, place))
        });
        self.hidden_of(hid)
    }

    /// The same of a cell of which `own` says whether it stands at a member
    /// (see `own_of`).
    pub(super) fn hidden_by(&mut self, own: impl Fn(&Self, &Mem) -> Option<bool>) -> Result<V> {
        let hid = self.own_of(own);
        self.hidden_of(hid)
    }

    fn hidden_of(&mut self, hid: Hid) -> Result<V> {
        if !self.in_formula {
            return Ok(V::Empty);
        }
        self.hid = if self.unwatched > 0 {
            self.watched = true;
            Hid::Unknown
        } else if self.reads_on(hid) {
            return Ok(V::Empty);
        } else {
            hid
        };
        Err(err("a cell the formula reads is hidden from the user"))
    }

    /// Whether a hidden cell is read as an empty one: the own one of a
    /// tuple that this formula selects by its value.
    fn reads_on(&self, hid: Hid) -> bool {
        matches!(hid, Hid::Own(i) if i >= self.standing_from && self.standing[i].selects)
    }

    /// A cell of the query as `at_tuple` has it read where it is one of a
    /// calculated member whose formula read a hidden cell.
    pub(super) fn read_on(&mut self, v: Result<V>) -> Result<V> {
        if v.is_err() && self.reads_on(self.hid) {
            self.hid = Hid::No;
            return Ok(V::Empty);
        }
        v
    }

    /// Whether a member of a tuple is what a cell has at its place.
    fn stands_in(&self, m: Mem, place: Place<'_>) -> bool {
        match (self.element_or_meet(m), place) {
            (Ok(e), Ok(x)) => e == x,
            (Err(Some(a)), Err(b)) => a.parts == b.parts,
            (Err(Some(a)), Ok(x)) => matches!(a.leaves[..], [(leaf, _)] if leaf == x),
            _ => false,
        }
    }

    /// Of which tuple being stood at a cell is the own one, the innermost:
    /// `stands` says of a member whether the cell stands at it, or `None`
    /// where it has no place for it. The members of the functions around
    /// count too, where the inner ones do not replace them: `Sum({a, b},
    /// Sum({k, l}, ([b], [v])))` names another member than `a`.
    fn own_of(&self, stands: impl Fn(&Self, &Mem) -> Option<bool>) -> Hid {
        let mut taken: Vec<Mem> = Vec::new();
        'tuples: for i in (0..self.stands).rev() {
            taken.clear();
            let mut any = false;
            for j in (self.standing[i].base..=i).rev() {
                for m in &self.standing[j].members {
                    let pos = self.hiers[m.h as usize].pos;
                    if taken.iter().any(|x| x.h == m.h || pos.is_some() && self.hiers[x.h as usize].pos == pos) {
                        continue;
                    }
                    taken.push(*m);
                    // (A calculated member of the tuple, whose formula it is
                    // that reads the cell.)
                    if i < self.standing_from && self.element_or_meet(*m).is_err_and(|meet| meet.is_none()) {
                        any = true;
                        continue;
                    }
                    match stands(self, m) {
                        Some(false) => continue 'tuples,
                        own => any |= own.is_some(),
                    }
                }
            }
            if any {
                return Hid::Own(i);
            }
        }
        Hid::Other
    }
}
