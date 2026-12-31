//! The cells of a query's result, by column.
//!
//! A result of a million cells is a million of everything a cell has. A
//! cell as a structure ([`CellResult`]) takes 80 bytes and a share in its
//! coordinates; kept by column, a numeric cell of a cube of three
//! dimensions takes 21: its number, a byte of flags and its coordinates.
//! What few cells have (a string, a picklist, a format other than the
//! result's first) is kept beside, and costs the others nothing. A cell is
//! put together again when one is asked for ([`Cells::get`]); a response
//! reads the columns as they are ([`Cells::view`]).

use std::collections::HashMap;
use std::sync::Arc;

use super::eval::{CellResult, Coords};
use super::format::format_number;
use crate::{CellValue, ElementId, Result};

/// The bits of a cell's flags (see `Cells::raw_columns`).
pub const NULL: u8 = 1;
pub const CONSOLIDATED: u8 = 2;
pub const CALCULATED: u8 = 4;
pub const RULE_DERIVED: u8 = 8;
pub const HIDDEN: u8 = 16;
pub const RESTRICTED: u8 = 32;
pub const ANNOTATED: u8 = 64;
pub const STRING: u8 = 128;

/// Where the cells' coordinates are in the column of them.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
enum Places {
    /// No cell yet.
    #[default]
    Unset,
    /// Every cell has this many ids, one cell's after another's (a grid of
    /// elements: nothing is kept per cell).
    Uniform(usize),
    /// Per cell, where its ids begin (`u32::MAX`: it has none, a calculated
    /// member's cell) and how many there are.
    Indexed {
        #[serde(with = "crate::columns::whole")]
        at: Vec<u32>,
        #[serde(with = "crate::columns::bytes")]
        len: Vec<u8>,
    },
}

/// The cells of a result (see the module).
///
/// Written (to another node) column by column as they are, and read back
/// into columns: no cell is put together on either side. The columns of
/// numbers, flags, ids and places go as bytes (see `crate::columns`). Columns read
/// that do not fit together are refused (see `Cells::check`).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(remote = "Self")]
pub struct Cells {
    /// A number; of a string cell, which string it is (see `string`).
    #[serde(with = "crate::columns::numbers")]
    values: Vec<f64>,
    #[serde(with = "crate::columns::bytes")]
    flags: Vec<u8>,
    #[serde(with = "crate::columns::whole")]
    coords: Vec<ElementId>,
    places: Places,
    /// Which of `formats` a cell has; empty while every cell has the first.
    #[serde(with = "crate::columns::whole")]
    format: Vec<u16>,
    formats: Vec<Arc<str>>,
    /// The strings, one after another, and where each ends (string 0, the
    /// empty one, is in neither).
    text: String,
    #[serde(with = "crate::columns::whole")]
    ends: Vec<usize>,
    picklists: HashMap<u32, crate::picklist::List>,
    /// The reading user's holds on cells (few cells have one).
    holds: HashMap<u32, Hold>,
    /// The cells changed in the sandbox the query read, a bit a cell
    /// (empty outside a sandbox: see `Cells::mark_changed`).
    #[serde(with = "crate::columns::whole")]
    changed: Vec<u64>,
}

impl serde::Serialize for Cells {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        Cells::serialize(self, s)
    }
}

impl<'de> serde::Deserialize<'de> for Cells {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Cells, D::Error> {
        let cells = Cells::deserialize(d)?;
        if !cells.check() {
            return Err(serde::de::Error::custom("cells whose columns do not fit together"));
        }
        Ok(cells)
    }
}

impl Cells {
    /// Whether every cell can be read from the columns as `Cells` reads
    /// one (lengths, the places of coordinates, formats and strings).
    fn check(&self) -> bool {
        let c = self;
        let n = c.values.len();
        let places = match &c.places {
            Places::Unset => n == 0,
            Places::Uniform(w) => w.checked_mul(n) == Some(c.coords.len()),
            Places::Indexed { at, len } => {
                at.len() == n
                    && len.len() == n
                    && at.iter().zip(len).all(|(a, l)| *a == u32::MAX || *a as usize + *l as usize <= c.coords.len())
            }
        };
        let strings = c.ends.windows(2).all(|w| w[0] <= w[1])
            && c.ends.iter().all(|e| *e <= c.text.len() && c.text.is_char_boundary(*e));
        let fits = c.flags.len() == n
            && places
            && (n == 0 || !c.formats.is_empty())
            && (c.format.is_empty() || c.format.len() == n)
            && c.format.iter().all(|f| (*f as usize) < c.formats.len())
            && strings
            && c.picklists.keys().all(|k| (*k as usize) < n)
            && c.holds.keys().all(|k| (*k as usize) < n)
            && c.changed.len() <= n.div_ceil(64);
        fits
    }
}

/// A cell's value, borrowed from the columns.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ValueView<'a> {
    Number(f64),
    String(&'a str),
}

/// A hold of the reading user on a cell (see `spread::Holds`): its leaf
/// held, or the consolidation itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Hold {
    #[default]
    None,
    Leaf,
    Consolidated,
}

/// A cell as a response shows it (see [`Cells::view`]).
pub struct CellView<'a> {
    pub value: ValueView<'a>,
    pub is_null: bool,
    pub consolidated: bool,
    pub calculated: bool,
    pub rule_derived: bool,
    pub picklist: Option<&'a Vec<String>>,
    pub format_string: &'a str,
    pub hidden: bool,
    pub restricted: bool,
    pub annotated: bool,
    pub hold: Hold,
    /// Changed in the sandbox the query read: written there (to other
    /// than the base's value), or a consolidation with such a leaf beneath.
    pub changed: bool,
}

impl<'a> CellView<'a> {
    /// The picklist the cell shows (`HasPicklist`, `PicklistValues` and
    /// `Updateable`'s bit 0x08 alike): as on the reference server, only a
    /// leaf no rule gives, that the reading user may write and no
    /// calculated member is part of has one.
    pub fn shown_picklist(&self) -> Option<&'a Vec<String>> {
        self.picklist.filter(|_| !self.consolidated && !self.calculated && !self.rule_derived && !self.restricted)
    }

    /// The value as text in the cell's format (as `CellResult::formatted`).
    pub fn formatted(&self) -> String {
        match &self.value {
            _ if self.hidden => String::new(),
            ValueView::String(s) => (*s).to_string(),
            ValueView::Number(n) => format_number(if self.is_null { 0.0 } else { *n }, self.format_string),
        }
    }
}

impl Cells {
    /// For `n` cells.
    pub fn with_capacity(n: usize) -> Cells {
        Cells { values: Vec::with_capacity(n), flags: Vec::with_capacity(n), ..Cells::default() }
    }

    /// A grid of elements, its columns filled by the caller: `width` ids a
    /// cell in `coords`, one format for all, and the strings and picklists
    /// of the cells that have one (a string cell's flag says it is one; an
    /// empty string is not listed).
    pub(crate) fn uniform(
        width: usize,
        values: Vec<f64>,
        flags: Vec<u8>,
        coords: Vec<ElementId>,
        format: Arc<str>,
        strings: impl IntoIterator<Item = (usize, String)>,
        picklists: impl IntoIterator<Item = (usize, crate::picklist::List)>,
    ) -> Cells {
        debug_assert!(values.len() == flags.len() && coords.len() == values.len() * width);
        let out = Cells { formats: vec![format], places: Places::Uniform(width), coords, ..Cells::default() };
        out.filled(values, flags, strings, picklists)
    }

    /// Constructs `Cells` from pre-filled indexed columns (for parallel
    /// `calc_grid` assembly across element and calculated cells).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_indexed(
        values: Vec<f64>,
        flags: Vec<u8>,
        coords: Vec<ElementId>,
        at: Vec<u32>,
        len: Vec<u8>,
        format: Vec<u16>,
        formats: Vec<Arc<str>>,
        strings: impl IntoIterator<Item = (usize, String)>,
        picklists: impl IntoIterator<Item = (usize, crate::picklist::List)>,
    ) -> Cells {
        let out = Cells { formats, format, places: Places::Indexed { at, len }, coords, ..Cells::default() };
        out.filled(values, flags, strings, picklists)
    }

    /// These cells with their numbers and flags, the strings of the cells
    /// that have one (a string's number is which string it is) and their
    /// picklists.
    fn filled(
        mut self,
        mut values: Vec<f64>,
        flags: Vec<u8>,
        strings: impl IntoIterator<Item = (usize, String)>,
        picklists: impl IntoIterator<Item = (usize, crate::picklist::List)>,
    ) -> Cells {
        for (i, s) in strings {
            values[i] = f64::from_bits(self.keep_string(&s));
        }
        self.picklists = picklists.into_iter().map(|(i, p)| (i as u32, p)).collect();
        self.values = values;
        self.flags = flags;
        self
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Gives back what the columns hold beyond their cells.
    pub fn shrink(&mut self) {
        self.values.shrink_to_fit();
        self.flags.shrink_to_fit();
        self.coords.shrink_to_fit();
        self.format.shrink_to_fit();
        self.text.shrink_to_fit();
        self.ends.shrink_to_fit();
        if let Places::Indexed { at, len } = &mut self.places {
            at.shrink_to_fit();
            len.shrink_to_fit();
        }
    }

    /// Which string a text is, kept if it is not the empty one.
    fn keep_string(&mut self, s: &str) -> u64 {
        if s.is_empty() {
            return 0;
        }
        self.text.push_str(s);
        self.ends.push(self.text.len());
        self.ends.len() as u64
    }

    /// The string a string cell's number says it is (`values[i].to_bits()`
    /// of a cell flagged `STRING`).
    #[inline]
    pub fn string_at(&self, k: u64) -> &str {
        let k = k as usize;
        if k == 0 || k > self.ends.len() {
            return "";
        }
        let from = if k == 1 { 0 } else { self.ends[k - 2] };
        &self.text[from..self.ends[k - 1]]
    }

    /// Which of the formats one is, added if it is new.
    pub(crate) fn format_id(&mut self, f: &Arc<str>) -> u16 {
        // (Nearly always the format of the cell before, the same string.)
        let last = self.format.last().map_or(0, |l| *l as usize);
        if self.formats.get(last).is_some_and(|l| Arc::ptr_eq(l, f)) {
            return last as u16;
        }
        if let Some(at) = self.formats.iter().position(|k| Arc::ptr_eq(k, f) || **k == **f) {
            return at as u16;
        }
        // (More formats than the column can number share the last.)
        if self.formats.len() < u16::MAX as usize {
            self.formats.push(f.clone());
        }
        (self.formats.len() - 1) as u16
    }

    /// Gives cell `i` a format (see `format_id`).
    pub(crate) fn set_format_id(&mut self, i: usize, id: u16) {
        if self.format.is_empty() {
            if id == 0 {
                return;
            }
            self.format = vec![0; self.values.len()];
        }
        self.format[i] = id;
    }

    fn push_parts(
        &mut self,
        value: ValueView<'_>,
        mut flags: u8,
        coords: Option<&[ElementId]>,
        format: &Arc<str>,
        picklist: Option<crate::picklist::List>,
    ) {
        let i = self.values.len();
        match value {
            ValueView::Number(x) => {
                flags &= !STRING;
                self.values.push(x);
            }
            ValueView::String(s) => {
                flags |= STRING;
                let k = self.keep_string(s);
                self.values.push(f64::from_bits(k));
            }
        }
        self.flags.push(flags);
        // (Coordinates longer than the column can say, or past what it can
        // address, are not kept: such a cell cannot be written to.)
        let coords = coords.filter(|k| k.len() <= u8::MAX as usize);
        let uniform = match (&self.places, coords) {
            (Places::Unset, Some(k)) if i == 0 => Some(k.len()),
            (Places::Uniform(w), Some(k)) if *w == k.len() => Some(*w),
            _ => None,
        };
        match uniform {
            Some(w) => {
                self.places = Places::Uniform(w);
                self.coords.extend_from_slice(coords.unwrap_or_default());
            }
            None => {
                if !matches!(self.places, Places::Indexed { .. }) {
                    let w = match self.places {
                        Places::Uniform(w) => w,
                        _ => 0,
                    };
                    self.places = Places::Indexed {
                        at: (0..i).map(|c| u32::try_from(c * w).unwrap_or(u32::MAX)).collect(),
                        len: vec![w as u8; i],
                    };
                }
                let Places::Indexed { at, len } = &mut self.places else { unreachable!() };
                match coords.filter(|k| self.coords.len() + k.len() < u32::MAX as usize) {
                    Some(k) => {
                        at.push(self.coords.len() as u32);
                        len.push(k.len() as u8);
                        self.coords.extend_from_slice(k);
                    }
                    None => {
                        at.push(u32::MAX);
                        len.push(0);
                    }
                }
            }
        }
        let id = self.format_id(format);
        if !self.format.is_empty() {
            self.format.push(id);
        } else if id != 0 {
            self.format = vec![0; i];
            self.format.push(id);
        }
        if let Some(p) = picklist {
            self.picklists.insert(i as u32, p);
        }
    }

    /// Adds a cell.
    pub fn push(&mut self, c: CellResult) {
        let mut flags = 0;
        for (on, bit) in [
            (c.is_null, NULL),
            (c.consolidated, CONSOLIDATED),
            (c.calculated, CALCULATED),
            (c.rule_derived, RULE_DERIVED),
            (c.hidden, HIDDEN),
            (c.restricted, RESTRICTED),
            (c.annotated, ANNOTATED),
        ] {
            if on {
                flags |= bit;
            }
        }
        let value = match &c.value {
            CellValue::Number(x) => ValueView::Number(*x),
            CellValue::String(s) => ValueView::String(s),
        };
        self.push_parts(value, flags, c.coords.as_deref(), &c.format_string, c.picklist);
    }

    /// Adds cell `i` of other cells (column to column: no cell is put
    /// together in between).
    pub fn push_from(&mut self, other: &Cells, i: usize) {
        let format = other.formats[other.format_index(i)].clone();
        let value = other.value_view(i);
        self.push_parts(value, other.flags[i], other.coords(i), &format, other.picklists.get(&(i as u32)).cloned());
        if let Some(h) = other.holds.get(&(i as u32)) {
            self.holds.insert((self.values.len() - 1) as u32, *h);
        }
        if other.is_changed(i) {
            self.mark_changed(self.values.len() - 1);
        }
    }

    /// The element coordinates of cell `i` (`None`: a calculated member is
    /// part of it).
    #[inline]
    pub fn coords(&self, i: usize) -> Option<&[ElementId]> {
        match &self.places {
            Places::Unset => None,
            Places::Uniform(w) => self.coords.get(i * w..i * w + w),
            Places::Indexed { at, len } => {
                let from = *at.get(i)?;
                (from != u32::MAX).then(|| &self.coords[from as usize..from as usize + len[i] as usize])
            }
        }
    }

    /// The value of cell `i`, which there is, borrowed from the columns.
    #[inline]
    fn value_view(&self, i: usize) -> ValueView<'_> {
        if self.flags[i] & STRING != 0 {
            ValueView::String(self.string_at(self.values[i].to_bits()))
        } else {
            ValueView::Number(self.values[i])
        }
    }

    /// The value of cell `i`.
    pub fn value(&self, i: usize) -> Option<CellValue> {
        self.flags.get(i)?;
        Some(match self.value_view(i) {
            ValueView::String(s) => CellValue::String(s.to_string()),
            ValueView::Number(x) => CellValue::Number(x),
        })
    }

    /// Cell `i`, put together.
    pub fn get(&self, i: usize) -> Option<CellResult> {
        let flags = *self.flags.get(i)?;
        Some(CellResult {
            value: self.value(i)?,
            is_null: flags & NULL != 0,
            coords: self.coords(i).map(|k| Coords::from(k.to_vec())),
            consolidated: flags & CONSOLIDATED != 0,
            calculated: flags & CALCULATED != 0,
            rule_derived: flags & RULE_DERIVED != 0,
            picklist: self.picklists.get(&(i as u32)).cloned(),
            format_string: self.formats[self.format_index(i)].clone(),
            hidden: flags & HIDDEN != 0,
            restricted: flags & RESTRICTED != 0,
            annotated: flags & ANNOTATED != 0,
        })
    }

    /// Cell `i`, which there is.
    pub fn at(&self, i: usize) -> CellResult {
        self.get(i).expect("a cell of the result")
    }

    /// The cells, each put together.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = CellResult> + '_ {
        (0..self.len()).map(|i| self.at(i))
    }

    /// Direct read-only view of the underlying columns for tight
    /// serialization loops: the numbers, the flags (see `NULL` and the
    /// others) and the formats (`format_index` says a cell's).
    #[inline]
    pub fn raw_columns(&self) -> (&[f64], &[u8], &[Arc<str>]) {
        (&self.values, &self.flags, &self.formats)
    }

    /// Format index of cell `i`.
    #[inline]
    pub fn format_index(&self, i: usize) -> usize {
        if self.format.is_empty() {
            0
        } else {
            self.format[i] as usize
        }
    }

    /// Cell `i` for writing it out: what a response shows of a cell, read
    /// from the columns without taking a share in anything (a response of
    /// a million cells asks a million times).
    #[inline]
    pub fn view(&self, i: usize) -> Option<CellView<'_>> {
        let flags = *self.flags.get(i)?;
        Some(CellView {
            value: self.value_view(i),
            is_null: flags & NULL != 0,
            consolidated: flags & CONSOLIDATED != 0,
            calculated: flags & CALCULATED != 0,
            rule_derived: flags & RULE_DERIVED != 0,
            picklist: if self.picklists.is_empty() { None } else { self.picklists.get(&(i as u32)).map(|p| &**p) },
            format_string: &self.formats[self.format_index(i)],
            hidden: flags & HIDDEN != 0,
            restricted: flags & RESTRICTED != 0,
            annotated: flags & ANNOTATED != 0,
            hold: if self.holds.is_empty() {
                Hold::None
            } else {
                self.holds.get(&(i as u32)).copied().unwrap_or_default()
            },
            changed: self.is_changed(i),
        })
    }

    /// Whether cell `i` is marked changed in the sandbox the query read.
    #[inline]
    pub fn is_changed(&self, i: usize) -> bool {
        !self.changed.is_empty() && self.changed.get(i / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
    }

    /// Marks cell `i` changed in the sandbox the query read.
    pub fn mark_changed(&mut self, i: usize) {
        if i >= self.len() {
            return;
        }
        if self.changed.is_empty() {
            self.changed = vec![0; self.len().div_ceil(64)];
        }
        self.changed[i / 64] |= 1 << (i % 64);
    }

    /// Whether cell `i` holds a string.
    pub fn is_string(&self, i: usize) -> bool {
        self.flags.get(i).is_some_and(|f| f & STRING != 0)
    }

    /// Whether a calculated member is part of cell `i`.
    pub fn is_calculated(&self, i: usize) -> bool {
        self.flags[i] & CALCULATED != 0
    }

    /// Marks cell `i` as one the user may not write to.
    pub fn restrict(&mut self, i: usize) {
        self.flags[i] |= RESTRICTED;
    }

    /// Takes every hold off the cells.
    pub fn clear_holds(&mut self) {
        self.holds.clear();
    }

    /// Gives cell `i` the reading user's hold on it.
    pub fn set_hold(&mut self, i: usize, hold: Hold) {
        match hold {
            Hold::None => {
                self.holds.remove(&(i as u32));
            }
            h => {
                self.holds.insert(i as u32, h);
            }
        }
    }

    /// Hides cell `i` from the user: it reads as empty.
    pub fn hide(&mut self, i: usize) {
        self.values[i] = 0.0;
        self.flags[i] = (self.flags[i] & !(STRING | ANNOTATED)) | NULL | HIDDEN;
    }

    /// Says whether cell `i` has an annotation.
    pub fn set_annotated(&mut self, i: usize, annotated: bool) {
        if annotated {
            self.flags[i] |= ANNOTATED;
        } else {
            self.flags[i] &= !ANNOTATED;
        }
    }

    /// Gives cell `i` a format.
    pub fn set_format(&mut self, i: usize, format: &Arc<str>) {
        let id = self.format_id(format);
        self.set_format_id(i, id);
    }

    /// Whether a cell is hidden from the user.
    pub fn any_hidden(&self) -> bool {
        self.flags.iter().any(|f| f & HIDDEN != 0)
    }

    /// Marks the hidden cells as given by a rule where `covered` says a
    /// statement is for them, whatever it gives them: whether it leaves one
    /// its value may rest on data, and is not told of a cell the user may not
    /// see (see `RuleFlags::covers`).
    pub fn mark_hidden(&mut self, mut covered: impl FnMut(&[ElementId]) -> bool) {
        for i in 0..self.len() {
            if self.flags[i] & (HIDDEN | CALCULATED) != HIDDEN {
                continue;
            }
            let Some(coords) = self.coords(i) else { continue };
            match covered(coords) {
                true => self.flags[i] |= RULE_DERIVED,
                false => self.flags[i] &= !RULE_DERIVED,
            }
        }
    }

    /// Whether a rule gives each cell, as `rule` says of blocks of those with
    /// coordinates that no calculated member is part of (no, of the others,
    /// and of hidden ones: see [`Cells::mark_hidden`]).
    pub fn ruled(&self, mut rule: impl FnMut(&[&[ElementId]]) -> Result<Vec<bool>>) -> Result<Vec<bool>> {
        const BLOCK: usize = 1 << 16;
        let mut ruled = vec![false; self.len()];
        let mut from = 0;
        while from < self.len() {
            let to = self.len().min(from + BLOCK);
            let asked = |i: &usize| self.flags[*i] & (CALCULATED | HIDDEN) == 0;
            let (at, cells): (Vec<usize>, Vec<&[ElementId]>) =
                (from..to).filter(asked).filter_map(|i| Some((i, self.coords(i)?))).unzip();
            for (i, ruled_there) in at.into_iter().zip(rule(&cells)?) {
                ruled[i] = ruled_there;
            }
            from = to;
        }
        Ok(ruled)
    }

    /// Takes in what [`Cells::ruled`] told.
    pub fn set_ruled(&mut self, ruled: &[bool]) {
        for i in 0..self.len().min(ruled.len()) {
            if self.flags[i] & CALCULATED != 0 || self.coords(i).is_none() {
                continue;
            }
            match ruled[i] {
                true => self.flags[i] |= RULE_DERIVED,
                false => self.flags[i] &= !RULE_DERIVED,
            }
        }
    }

    /// The cells' marks (read-only, a rule's, ...), to go back to.
    pub fn marks(&self) -> Vec<u8> {
        self.flags.clone()
    }

    /// Goes back to marks taken of these cells.
    pub fn set_marks(&mut self, marks: Vec<u8>) {
        if marks.len() == self.flags.len() {
            self.flags = marks;
        }
    }

    /// Sets, for every cell with coordinates that no calculated member is
    /// part of, its picklist, as `list` says: none is asked of a
    /// consolidation, a cell the user may not write or one a rule is known
    /// to give (see `CellView::shown_picklist`: those show none).
    pub fn fill_picklists(&mut self, list: impl FnMut(&[ElementId]) -> Option<crate::picklist::List>) {
        self.fill_picklists_of(0..self.len(), list);
    }

    /// [`Cells::fill_picklists`] for cells `cells` alone.
    pub fn fill_picklists_of(
        &mut self,
        cells: impl IntoIterator<Item = usize>,
        mut list: impl FnMut(&[ElementId]) -> Option<crate::picklist::List>,
    ) {
        for i in cells {
            if self.flags.get(i).is_none_or(|f| f & (CALCULATED | CONSOLIDATED | RESTRICTED | RULE_DERIVED) != 0) {
                continue;
            }
            let Some(coords) = self.coords(i) else { continue };
            match list(coords) {
                Some(p) => {
                    self.picklists.insert(i as u32, p);
                }
                None if self.picklists.is_empty() => {}
                None => {
                    self.picklists.remove(&(i as u32));
                }
            }
        }
    }

    /// About how much memory the cells take.
    pub fn bytes(&self) -> usize {
        self.values.capacity() * 8
            + self.flags.capacity()
            + self.coords.capacity() * std::mem::size_of::<ElementId>()
            + self.format.capacity() * 2
            + match &self.places {
                Places::Indexed { at, len } => at.capacity() * 4 + len.capacity(),
                _ => 0,
            }
            + self.text.capacity()
            + self.ends.capacity() * std::mem::size_of::<usize>()
            + self.formats.iter().map(|f| f.len() + 16).sum::<usize>()
            + self.picklists_bytes()
            + self.holds.capacity() * 16
            + self.changed.capacity() * 8
    }
}

impl Cells {
    /// The picklists: an entry a cell, and each list once however many
    /// cells share it.
    fn picklists_bytes(&self) -> usize {
        let mut seen = std::collections::HashSet::new();
        self.picklists
            .values()
            .map(|p| {
                24 + if seen.insert(Arc::as_ptr(p)) {
                    40 + p.iter().map(|s| s.len() + std::mem::size_of::<String>()).sum::<usize>()
                } else {
                    0
                }
            })
            .sum()
    }
}

impl FromIterator<CellResult> for Cells {
    fn from_iter<T: IntoIterator<Item = CellResult>>(iter: T) -> Cells {
        let iter = iter.into_iter();
        let mut out = Cells::with_capacity(iter.size_hint().0);
        for c in iter {
            out.push(c);
        }
        out.shrink();
        out
    }
}

impl<'a> IntoIterator for &'a Cells {
    type Item = CellResult;
    type IntoIter = Box<dyn ExactSizeIterator<Item = CellResult> + 'a>;
    fn into_iter(self) -> Self::IntoIter {
        Box::new(self.iter())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(i: usize) -> CellResult {
        CellResult {
            value: match i % 5 {
                0 => CellValue::String(format!("text {i}")),
                1 => CellValue::String(String::new()),
                _ => CellValue::Number(i as f64 * 1.5),
            },
            is_null: i.is_multiple_of(7),
            coords: (i % 11 != 3).then(|| Coords::from(vec![i as ElementId, 2, (i % 3) as ElementId])),
            consolidated: i.is_multiple_of(2),
            calculated: i % 11 == 3,
            rule_derived: i.is_multiple_of(3),
            picklist: i.is_multiple_of(13).then(|| Arc::new(vec!["a".to_string(), format!("b{i}")])),
            format_string: Arc::from(if i.is_multiple_of(9) { "#,##0" } else { "0.00" }),
            hidden: i.is_multiple_of(17),
            restricted: i.is_multiple_of(19),
            annotated: i.is_multiple_of(23),
        }
    }

    fn all(c: &CellResult) -> impl PartialEq + std::fmt::Debug {
        (
            c.value.clone(),
            c.is_null,
            c.coords.as_ref().map(|k| k.to_vec()),
            c.consolidated,
            c.calculated,
            c.rule_derived,
            c.picklist.clone(),
            c.format_string.to_string(),
            c.hidden,
            c.restricted,
            c.annotated,
        )
    }

    /// Cells kept by column are the cells that were put in: every part of
    /// each, whichever way the columns were filled.
    #[test]
    fn cells_come_back_as_they_went_in() {
        for n in [0, 1, 2, 3, 4, 500] {
            for from in [0, 1, 3, 4] {
                let made: Vec<CellResult> = (from..from + n).map(cell).collect();
                let cells: Cells = made.iter().cloned().collect();
                assert_eq!(cells.len(), n);
                for (i, c) in made.iter().enumerate() {
                    assert_eq!(
                        format!("{:?}", all(&cells.at(i))),
                        format!("{:?}", all(c)),
                        "cell {i} of {n} from {from}"
                    );
                    let v = cells.view(i).unwrap();
                    assert_eq!(v.formatted(), c.formatted());
                    assert_eq!(cells.coords(i).map(<[_]>::to_vec), c.coords.as_ref().map(|k| k.to_vec()));
                    assert_eq!(cells.is_calculated(i), c.calculated);
                }
                // Column to column.
                let mut copy = Cells::default();
                for i in (0..n).rev() {
                    copy.push_from(&cells, i);
                }
                for i in 0..n {
                    assert_eq!(format!("{:?}", all(&copy.at(n - 1 - i))), format!("{:?}", all(&made[i])));
                }
                assert!(cells.get(n).is_none() && cells.view(n).is_none() && cells.coords(n).is_none());
            }
        }
    }

    /// Cells written out and read back are the cells written, column by
    /// column; columns that do not fit together are refused.
    #[test]
    fn cells_written_out_read_back_as_they_were() {
        for n in [0, 1, 4, 500] {
            for from in [0, 3] {
                let made: Vec<CellResult> = (from..from + n).map(cell).collect();
                let cells: Cells = made.iter().cloned().collect();
                let mut bytes = Vec::new();
                ciborium::into_writer(&cells, &mut bytes).unwrap();
                let back: Cells = ciborium::from_reader(&bytes[..]).unwrap();
                assert_eq!(back.len(), n);
                for (i, c) in made.iter().enumerate() {
                    assert_eq!(format!("{:?}", all(&back.at(i))), format!("{:?}", all(c)), "cell {i} of {n}");
                }
            }
        }
        // A grid: its coordinates, a run of ids.
        let grid: Cells =
            (0..100).map(|i| CellResult { coords: Some(Coords::from(vec![i as ElementId, 1])), ..cell(2) }).collect();
        let mut bytes = Vec::new();
        ciborium::into_writer(&grid, &mut bytes).unwrap();
        let back: Cells = ciborium::from_reader(&bytes[..]).unwrap();
        assert!(matches!(back.places, Places::Uniform(2)));
        assert_eq!(back.coords(99), Some(&[99, 1][..]));
        // Columns that do not fit together.
        let broken: [fn(&mut Cells); 9] = [
            |c| {
                c.flags.pop();
            },
            |c| c.places = Places::Uniform(3),
            |c| c.places = Places::Unset,
            |c| c.formats.clear(),
            |c| c.format = vec![7; c.values.len()],
            |c| c.format = vec![0; 3],
            |c| c.ends.push(c.text.len() + 1),
            |c| {
                c.picklists.insert(c.values.len() as u32, Arc::new(Vec::new()));
            },
            |c| {
                if let Places::Indexed { at, .. } = &mut c.places {
                    at[0] = c.coords.len() as u32;
                }
            },
        ];
        for (k, f) in broken.iter().enumerate() {
            let mut cells: Cells = (0..40).map(cell).collect();
            assert!(matches!(cells.places, Places::Indexed { .. }));
            f(&mut cells);
            let mut bytes = Vec::new();
            ciborium::into_writer(&cells, &mut bytes).unwrap();
            assert!(ciborium::from_reader::<Cells, _>(&bytes[..]).is_err(), "broken columns {k} were read");
        }
    }

    /// The columns of a result go to another node as bytes (its numbers,
    /// its ids, its places and offsets as columns of pieces, its flags as
    /// one string), and a result with any of them as a list, as they went
    /// before, is refused.
    #[test]
    fn the_columns_of_a_result_go_as_bytes_and_lists_are_refused() {
        use ciborium::Value;
        let mut cells: Cells = (0..2000).map(cell).collect();
        cells.changed = vec![u64::MAX, 5];
        let (Places::Indexed { at, len }, false) = (cells.places.clone(), cells.ends.is_empty()) else {
            panic!("cells of several kinds have their places and their texts")
        };
        let mut bytes = Vec::new();
        ciborium::into_writer(&cells, &mut bytes).unwrap();
        let Value::Map(fields) = ciborium::from_reader::<Value, _>(&bytes[..]).unwrap() else { panic!("a map") };
        let field = |name: &str| fields.iter().find(|(k, _)| k.as_text() == Some(name)).unwrap().1.clone();
        // (The count: a string of bytes, seven bits of it a byte.)
        let told = |mut n: usize| {
            let mut bytes = Vec::new();
            while n >= 0x80 {
                bytes.push(n as u8 | 0x80);
                n >>= 7;
            }
            bytes.push(n as u8);
            Value::Bytes(bytes)
        };
        let column = |v: &Value, count: usize| {
            let parts = v.as_array().expect("a column");
            assert!(parts[0] == told(count) && parts.len() == 1 + count.div_ceil(500), "{:?}", parts[0]);
            assert!(parts[1..].iter().all(|p| p.as_bytes().is_some_and(|b| b.len() <= 4001)));
        };
        column(&field("values"), 2000);
        column(&field("coords"), cells.coords.len());
        column(&field("format"), cells.format.len());
        column(&field("ends"), cells.ends.len());
        column(&field("changed"), 2);
        assert_eq!(field("flags").as_bytes(), Some(&cells.flags));
        let Value::Map(places) = field("places") else { panic!("a map") };
        let Value::Map(indexed) = &places[0].1 else { panic!("a map") };
        column(&indexed[0].1, 2000);
        assert_eq!(indexed[1].1.as_bytes(), Some(&len));
        // With one column as the list it was (and, to tell the test from
        // one that refuses everything, with it as it is).
        let list = |v: Vec<Value>| Value::Array(v);
        let places_of = |at: Value, len: Value| {
            let indexed = vec![(Value::from("at"), at), (Value::from("len"), len)];
            Value::Map(vec![(Value::from("Indexed"), Value::Map(indexed))])
        };
        let listed = [
            ("values", field("values"), list(cells.values.iter().map(|n| Value::from(*n)).collect())),
            ("flags", field("flags"), list(cells.flags.iter().map(|n| Value::from(*n)).collect())),
            ("coords", field("coords"), list(cells.coords.iter().map(|n| Value::from(*n)).collect())),
            ("format", field("format"), list(cells.format.iter().map(|n| Value::from(*n)).collect())),
            ("ends", field("ends"), list(cells.ends.iter().map(|n| Value::from(*n as u64)).collect())),
            ("changed", field("changed"), list(cells.changed.iter().map(|n| Value::from(*n)).collect())),
            (
                "places",
                field("places"),
                places_of(list(at.iter().map(|n| Value::from(*n)).collect()), indexed[1].1.clone()),
            ),
            (
                "places",
                field("places"),
                places_of(indexed[0].1.clone(), list(len.iter().map(|n| Value::from(*n)).collect())),
            ),
        ];
        for (name, as_it_is, as_a_list) in listed {
            for (column, read) in [(as_it_is, true), (as_a_list, false)] {
                let mut fields = fields.clone();
                fields.iter_mut().find(|(k, _)| k.as_text() == Some(name)).unwrap().1 = column;
                let mut bytes = Vec::new();
                ciborium::into_writer(&Value::Map(fields), &mut bytes).unwrap();
                let back = ciborium::from_reader::<Cells, _>(&bytes[..]);
                assert_eq!(back.is_ok(), read, "{name}: {:?}", back.err());
            }
        }
        // What they take: a grid of 10,000 amounts of three ids each.
        let grid: Cells = (0..10_000)
            .map(|i| CellResult {
                value: CellValue::Number(((i * 7919) % 10_000_000) as f64 / 100.0),
                is_null: false,
                coords: Some(Coords::from(vec![i as ElementId % 500, 70_000 + i as ElementId, 2])),
                ..cell(2)
            })
            .collect();
        let mut bytes = Vec::new();
        ciborium::into_writer(&grid, &mut bytes).unwrap();
        // (As lists: nine bytes a number, a byte or two a flag, eight for
        // the ids.)
        assert!(bytes.len() < 10_000 * 12, "{} bytes for 10,000 cells", bytes.len());
        let back: Cells = ciborium::from_reader(&bytes[..]).unwrap();
        for i in [0, 1, 4999, 9999] {
            assert_eq!(format!("{:?}", all(&back.at(i))), format!("{:?}", all(&grid.at(i))));
        }
    }

    /// A grid of elements holds nothing per cell but a number, a byte and
    /// its coordinates.
    #[test]
    fn a_grid_of_numbers_is_its_numbers_and_coordinates() {
        let cells: Cells = (0..1000)
            .map(|i| CellResult {
                value: CellValue::Number(i as f64),
                is_null: false,
                coords: Some(Coords::from(vec![i as ElementId, 1, 2])),
                consolidated: false,
                calculated: false,
                rule_derived: false,
                picklist: None,
                format_string: Arc::from("0.00"),
                hidden: false,
                restricted: false,
                annotated: false,
            })
            .collect();
        assert!(cells.bytes() <= 1000 * (8 + 1 + 12) + 64, "{} bytes", cells.bytes());
    }

    /// Cells given the same list share it, and it is counted once: 10,000
    /// cells of three lists take an entry each and the three lists, not
    /// 10,000 copies.
    #[test]
    fn a_list_shared_by_cells_is_counted_once() {
        // (No rule's cell: each of the three lists is given to some.)
        let mut cells: Cells =
            (0..10_000).map(|i| CellResult { picklist: None, rule_derived: false, ..cell(i * 5 + 2) }).collect();
        let lists: Vec<crate::picklist::List> =
            (0..3).map(|k| Arc::new((0..20).map(|v| format!("value {k}.{v}")).collect())).collect();
        let before = cells.bytes();
        cells.fill_picklists(|ids| Some(lists[ids[0] as usize % 3].clone()));
        // (A consolidation, a cell the user may not write and a rule's are
        // given none.)
        let with = (0..cells.len())
            .filter(|&i| cells.coords(i).is_some() && cells.flags[i] & (CONSOLIDATED | RESTRICTED | RULE_DERIVED) == 0)
            .count();
        assert!(with > 1000 && with < cells.len() / 2, "{with}");
        let one = 40 + lists[0].iter().map(|s| s.len() + std::mem::size_of::<String>()).sum::<usize>();
        assert_eq!(cells.bytes() - before, with * 24 + 3 * one);
        let of = |i: usize| cells.coords(i).map(|k| k[0] % 3);
        let same: Vec<usize> =
            (0..cells.len()).filter(|i| of(*i) == Some(0) && cells.at(*i).picklist.is_some()).take(2).collect();
        assert!(Arc::ptr_eq(&cells.at(same[0]).picklist.unwrap(), &cells.at(same[1]).picklist.unwrap()));
    }

    #[test]
    fn cells_are_marked_where_they_are() {
        let mut cells: Cells = (0..50).map(|i| cell(i * 5 + 2)).collect();
        cells.hide(4);
        cells.restrict(5);
        cells.set_annotated(6, true);
        cells.set_format(7, &Arc::from("0%"));
        let c = cells.at(4);
        assert!(c.hidden && c.is_null && c.value == CellValue::Number(0.0) && c.formatted().is_empty());
        assert!(cells.at(5).restricted && cells.at(6).annotated);
        assert_eq!(&*cells.at(7).format_string, "0%");
        assert_eq!(&*cells.at(8).format_string, &*cell(42).format_string);
        // Each part alone: the rules leave the picklists, the picklists the
        // rules.
        let lists: Vec<_> = (0..50).map(|i| cells.at(i).picklist).collect();
        assert!(lists.iter().any(Option::is_some));
        let ruled = cells.ruled(|ks| Ok(ks.iter().map(|k| k[0] % 2 == 0).collect())).unwrap();
        cells.set_ruled(&ruled);
        // (Of the hidden ones the rules were not asked: they are told apart by
        // what is said of them alone, whatever they were marked with.)
        cells.mark_hidden(|k| k[0] % 2 == 1);
        let ruled = |c: &CellResult, k: ElementId| k.is_multiple_of(2) != c.hidden;
        assert!((0..50).any(|i| cells.at(i).hidden && cells.at(i).coords.is_some()));
        for i in 0..50 {
            let c = cells.at(i);
            assert_eq!(c.picklist, lists[i]);
            let Some(k) = &c.coords else { continue };
            assert_eq!(c.rule_derived, ruled(&c, k[0]));
        }
        // (12 is a rule's cell and a consolidation, 27 read-only, 7 none of
        // them: only 7 is given its list; the others keep what they had.)
        cells.fill_picklists(|k| [7, 12, 27].contains(&k[0]).then(|| Arc::new(vec!["x".to_string()])));
        for i in 0..50 {
            let c = cells.at(i);
            let Some(k) = &c.coords else { continue };
            assert_eq!(c.rule_derived, ruled(&c, k[0]));
            let asked = !(c.consolidated || c.restricted || c.rule_derived);
            assert_eq!(c.picklist.is_some(), if asked { k[0] == 7 } else { lists[i].is_some() }, "{}", k[0]);
        }
        assert!(cells.at(1).picklist.is_some());
        assert!(cells.at(2).picklist.is_none() && cells.at(5).restricted && cells.at(5).picklist.is_none());
    }
}
