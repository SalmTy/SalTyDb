//! What a query gives: the members of its axes, its cells one by one
//! (the cells of a whole result are columns: see `mdx::cells`), and the
//! flags of cells worked out when asked for.

use std::sync::OnceLock;

use super::display::ShownMembers;
use super::*;

/// Result member as reported in cellset axes.
#[derive(Debug, Clone)]
pub struct AxisMember {
    pub dimension: Arc<Dimension>,
    pub hierarchy: Arc<str>,
    /// `None` for calculated members.
    pub element: Option<ElementId>,
    pub name: Arc<str>,
    pub unique_name: Arc<str>,
    /// 1-based position (calculated members follow the hierarchy's elements).
    pub ordinal: i64,
    pub weight: f64,
    /// Attributes requested with `DIMENSION PROPERTIES` (`None`: all).
    pub attributes_only: Option<Arc<Vec<String>>>,
}

#[derive(Debug, Clone)]
pub struct AxisResult {
    /// (dimension, hierarchy name) per tuple position.
    pub hierarchies: Vec<(Arc<Dimension>, String)>,
    pub tuples: Tuples,
}

/// The tuples of an axis: each member that is on it once, and the tuples
/// as rows of where their members are. (A vector per tuple of members of
/// 120 bytes each was most of what a long axis took: 885,000 rows of two
/// members held 230 MB, 21 MB now.) Copies, and the first few tuples of an
/// axis (`head`), share them.
#[derive(Debug, Clone, Default)]
pub struct Tuples {
    rows: Arc<Rows>,
    /// (A tuple may have no members.)
    len: usize,
}

/// What the tuples of an axis are held as (see [`Tuples`]).
#[derive(Debug, Clone, Default)]
struct Rows {
    members: Vec<AxisMember>,
    /// The members of the tuples, `width` a tuple.
    places: Vec<u32>,
    width: usize,
    /// `DisplayInfo` and `DisplayInfoAbove` at every place: each worked
    /// out by its first reader, from `shown`. (Every axis of every query
    /// worked both out, and few requests show either: a tenth to a third
    /// of a query with a large axis.)
    info: OnceLock<Vec<u32>>,
    above: OnceLock<Vec<u32>>,
    /// What they are worked out from (`None`: they came with the axis).
    shown: Option<ShownMembers>,
}

impl Rows {
    fn flags(&self, above: bool) -> &[u32] {
        let kept = if above { &self.above } else { &self.info };
        kept.get_or_init(|| match &self.shown {
            Some(shown) => shown.flags(&self.places, self.width, above),
            None => vec![0; self.places.len()],
        })
    }
}

/// A member as a tuple of an axis holds it.
#[derive(Debug, Clone, Copy)]
pub struct TupleMember<'a> {
    pub member: &'a AxisMember,
    rows: &'a Rows,
    place: usize,
}

impl TupleMember<'_> {
    /// Its `DisplayInfo` there (the first asked for on an axis works out
    /// the whole axis's).
    pub fn display_info(&self) -> i64 {
        self.rows.flags(false)[self.place].into()
    }

    /// Its `DisplayInfoAbove` there (likewise).
    pub fn display_info_above(&self) -> i64 {
        self.rows.flags(true)[self.place].into()
    }
}

impl std::ops::Deref for TupleMember<'_> {
    type Target = AxisMember;
    fn deref(&self) -> &AxisMember {
        self.member
    }
}

/// A tuple of an axis.
#[derive(Debug, Clone, Copy)]
pub struct TupleRef<'a> {
    rows: &'a Rows,
    row: usize,
}

impl<'a> TupleRef<'a> {
    pub fn len(&self) -> usize {
        self.rows.width
    }

    pub fn is_empty(&self) -> bool {
        self.rows.width == 0
    }

    pub fn get(&self, i: usize) -> Option<TupleMember<'a>> {
        (i < self.rows.width).then(|| {
            let place = self.row * self.rows.width + i;
            TupleMember { member: &self.rows.members[self.rows.places[place] as usize], rows: self.rows, place }
        })
    }

    pub fn first(&self) -> Option<TupleMember<'a>> {
        self.get(0)
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = TupleMember<'a>> + use<'a> {
        let this = *self;
        (0..this.len()).map(move |i| this.get(i).expect("within the tuple"))
    }

    pub fn iter_indexed(&self) -> impl ExactSizeIterator<Item = (usize, TupleMember<'a>)> + use<'a> {
        self.iter().map(|m| (m.rows.places[m.place] as usize, m))
    }
}

impl std::ops::Index<usize> for TupleRef<'_> {
    type Output = AxisMember;
    fn index(&self, i: usize) -> &AxisMember {
        assert!(i < self.rows.width, "member {i} of a tuple of {}", self.rows.width);
        &self.rows.members[self.rows.places[self.row * self.rows.width + i] as usize]
    }
}

impl Tuples {
    pub(super) fn of(
        members: Vec<AxisMember>,
        places: Vec<u32>,
        width: usize,
        len: usize,
        shown: ShownMembers,
    ) -> Tuples {
        debug_assert_eq!(places.len(), width * len);
        let shown = Some(shown);
        let rows = Rows { members, places, width, info: OnceLock::new(), above: OnceLock::new(), shown };
        Tuples { rows: Arc::new(rows), len }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, i: usize) -> Option<TupleRef<'_>> {
        (i < self.len).then(|| TupleRef { rows: &self.rows, row: i })
    }

    /// The tuple at `i`, which there is.
    pub fn at(&self, i: usize) -> TupleRef<'_> {
        self.get(i).expect("a tuple of the axis")
    }

    pub fn first(&self) -> Option<TupleRef<'_>> {
        self.get(0)
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = TupleRef<'_>> {
        (0..self.len).map(|i| self.at(i))
    }

    /// The first `n` tuples, as they are on this axis.
    pub fn head(&self, n: usize) -> Tuples {
        Tuples { rows: self.rows.clone(), len: n.min(self.len) }
    }

    /// The members that are on the axis, each once.
    pub fn members(&self) -> &[AxisMember] {
        &self.rows.members
    }

    pub(super) fn members_mut(&mut self) -> &mut [AxisMember] {
        &mut Arc::make_mut(&mut self.rows).members
    }

    /// About the memory they take, with the display flags of every place
    /// whether they are worked out yet or not: an axis takes no more than
    /// it was counted at once they are asked for.
    pub fn bytes(&self) -> usize {
        let rows = &*self.rows;
        let names = |m: &AxisMember| m.name.len() + m.unique_name.len();
        rows.places.len() * AXIS_PLACE_BYTES
            + std::mem::size_of_val(&rows.members[..])
            + rows.members.iter().map(names).sum::<usize>()
            + rows.shown.as_ref().map_or(0, ShownMembers::bytes)
    }

    /// Whether `DisplayInfo` and `DisplayInfoAbove` of the axis have been
    /// worked out (or came with it).
    pub fn display_flags_known(&self) -> (bool, bool) {
        (self.rows.info.get().is_some(), self.rows.above.get().is_some())
    }

    /// For every place of every tuple, in order, the index of its member
    /// in [`Self::members`]: `width` (the first given) a tuple.
    pub fn member_places(&self) -> (usize, &[u32]) {
        (self.rows.width, &self.rows.places[..self.len * self.rows.width])
    }

    /// The axis as it is held, for sending it as it is: the width of a
    /// tuple, the number of tuples, and for every place of every tuple, in
    /// order, the index of its member in [`Self::members`] and the two
    /// display flags it has there (worked out here where they were not).
    pub fn places(&self) -> (usize, usize, impl ExactSizeIterator<Item = (u32, u32, u32)> + '_) {
        let (width, members) = self.member_places();
        let (info, above) = (self.rows.flags(false), self.rows.flags(true));
        (width, self.len, members.iter().enumerate().map(move |(i, &m)| (m, info[i], above[i])))
    }

    /// An axis from what [`Self::members`] and [`Self::places`] gave.
    /// `None` when the places are not `width` a tuple for `len` tuples, or
    /// name a member that is not there.
    pub fn from_places(
        members: Vec<AxisMember>,
        width: usize,
        len: usize,
        given: impl IntoIterator<Item = (u32, u32, u32)>,
    ) -> Option<Tuples> {
        let given = given.into_iter();
        let room = given.size_hint().0;
        let (mut places, mut info, mut above) =
            (Vec::with_capacity(room), Vec::with_capacity(room), Vec::with_capacity(room));
        for (m, i, a) in given {
            places.push(m);
            info.push(i);
            above.push(a);
        }
        if width.checked_mul(len) != Some(places.len()) || places.iter().any(|p| *p as usize >= members.len()) {
            return None;
        }
        let rows = Rows { members, places, width, info: info.into(), above: above.into(), shown: None };
        Some(Tuples { rows: Arc::new(rows), len })
    }
}

/// What a place of a tuple takes: its member, and its two display flags
/// once asked for.
pub(super) const AXIS_PLACE_BYTES: usize = 12;

impl<'a> IntoIterator for &'a Tuples {
    type Item = TupleRef<'a>;
    type IntoIter = Box<dyn ExactSizeIterator<Item = TupleRef<'a>> + 'a>;
    fn into_iter(self) -> Self::IntoIter {
        Box::new(self.iter())
    }
}

/// The element coordinates of a cell.
#[derive(Debug, Clone)]
pub struct Coords(Arc<[ElementId]>);

impl std::ops::Deref for Coords {
    type Target = [ElementId];
    fn deref(&self) -> &[ElementId] {
        &self.0
    }
}

impl From<Vec<ElementId>> for Coords {
    fn from(v: Vec<ElementId>) -> Coords {
        Coords(v.into())
    }
}

#[derive(Debug, Clone)]
pub struct CellResult {
    pub value: CellValue,
    /// True when the value is empty (numeric null).
    pub is_null: bool,
    /// Element coordinates when the cell maps to stored data (no calculated
    /// member involved).
    pub coords: Option<Coords>,
    pub consolidated: bool,
    pub calculated: bool,
    /// Calculated by a cube rule.
    pub rule_derived: bool,
    /// Picklist values offered for the cell (few cells have one: a
    /// pointer in each, not a vector's three words; one list for the cells
    /// given the same definition).
    pub picklist: Option<crate::picklist::List>,
    pub format_string: Arc<str>,
    /// Security hides the cell from the user: it reads as empty, and its
    /// formatted value is empty too.
    pub hidden: bool,
    /// Cell security makes the cell read-only (or hides it) for the user.
    pub restricted: bool,
    /// The cell has an annotation.
    pub annotated: bool,
}

impl CellResult {
    /// The value as text in the cell's format: worked out when asked for
    /// (most requests for large grids never ask).
    pub fn formatted(&self) -> String {
        match &self.value {
            _ if self.hidden => String::new(),
            CellValue::String(s) => s.clone(),
            CellValue::Number(n) => format_number(if self.is_null { 0.0 } else { *n }, &self.format_string),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CellsetResult {
    pub database: Option<String>,
    pub cube: String,
    /// Query axes followed by the slicer axis (if any).
    pub axes: Vec<AxisResult>,
    /// The cells, the first axis varying fastest (by column: see
    /// [`Cells`]).
    pub cells: Cells,
    /// The query's `CELL PROPERTIES` (upper case), if it had the clause.
    pub cell_properties: Option<Vec<String>>,
    /// The cells' `rule_derived` and `picklist` were not worked out (see
    /// `MdxOptions::cell_flags`), and the cube has rules or picklists.
    pub flags_pending: bool,
}

/// Whether a rule gives a cell of a cube: what `MdxOptions::cell_flags`
/// leaves out of the cells of one cube, with their picklists (those are
/// `crate::picklist::Sources`).
pub struct RuleFlags<'a> {
    model: &'a Model,
    cube: &'a Cube,
    dims: Vec<Arc<Dimension>>,
    compiled: Arc<std::result::Result<crate::rules::Compiled, crate::rules::RuleError>>,
}

impl<'a> RuleFlags<'a> {
    /// `None`: no rule gives a cell of the cube.
    pub fn new(model: &'a Model, cube: &'a Cube) -> Result<Option<Self>> {
        let Some(compiled) = model.compiled_rules(cube) else { return Ok(None) };
        Ok(Some(RuleFlags { model, cube, dims: model.cube_dimensions(cube)?, compiled }))
    }

    /// Whether whether a rule gives a cell may be asked of other nodes.
    pub fn elsewhere(&self) -> bool {
        self.compiled.as_ref().as_ref().is_ok_and(|c| crate::rules::conditions_elsewhere(self.model, self.cube, c))
    }

    /// [`Self::at`] for many cells: what is asked of other nodes is asked for
    /// together.
    pub fn many(&self, cells: &[&[ElementId]]) -> Vec<Result<bool>> {
        match self.compiled.as_ref() {
            Ok(c) => crate::rules::applies_to_many(self.model, self.cube, c, &self.dims, cells),
            Err(_) => cells.iter().map(|_| Ok(false)).collect(),
        }
    }

    /// Whether a rule gives the cell at `ids`.
    pub fn at(&self, ids: &[ElementId]) -> Result<bool> {
        match self.compiled.as_ref() {
            Ok(c) => crate::rules::applies(self.model, self.cube, c, &self.dims, ids),
            Err(_) => Ok(false),
        }
    }

    /// Whether a statement of the rules is for the cell at `ids`, though it
    /// may leave the cell its value (see [`crate::rules::covers`]).
    pub fn covers(&self, ids: &[ElementId]) -> bool {
        match self.compiled.as_ref() {
            Ok(c) => crate::rules::covers(self.cube, c, &self.dims, ids),
            Err(_) => false,
        }
    }

    /// Marks as given by a rule the cells the reader may not write that a
    /// statement is for though it leaves them their value (`STET`): as the
    /// reference server shows a cell the reader may not write (`RuleDerived`
    /// true, `Updateable` 268435717), where it shows a writable one as its
    /// own. Of cells whose rule flags are worked out.
    pub fn mark_read_only(&self, cells: &mut crate::mdx::Cells) {
        cells.mark_rule_derived_where(|ids| self.covers(ids));
    }
}
