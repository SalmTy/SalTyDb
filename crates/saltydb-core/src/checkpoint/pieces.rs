//! The pieces of the model an image holds packed (frame kind 12): what a
//! dimension has one of for every element, and the cells of sandboxes.
//! They were CBOR like the rest of the model: an element a map of its four
//! field names (52 bytes for a name of 13), an attribute value its id and
//! a map naming its kind, an edge a list of three, a sandbox's cell a pair
//! of lists, each read back item by item.
//!
//! ```text
//! packed  := elements | edges | values | cells
//! elements := 0x01 count owners owner* head*count place* length*count names
//!   owner  := length utf8     (the key of a hierarchy that owns consolidations)
//!   head   := u8: bits 0-1 the type (0 numeric, 1 string, 2 consolidated),
//!             bit 2 alive, bit 3 owned (a place among the owners follows)
//!   place  := of each owned element, in order: its owner's place
//!   names  := the names' UTF-8, one after the other (to the frame's end)
//! edges   := 0x02 count form parent*count child*count weight*
//!   form   := u8: bit 0 a weight an edge follows (without it every weight
//!             is 1 and none does), bit 1 the parents are written as they
//!             are, bit 2 the children (where that takes fewer bytes)
//!   parent, child := the id less the one before it (zigzag; the first
//!             less 0), or the id
//!   weight := 0 (1) | 1 (-1) | 2 b*3 (an f32 whose low byte is 0, without it)
//!           | 3 f32le | 4 f64le
//! values  := 0x03 attribute count kind id*count ...
//!   id     := the element's id less the one before it (zigzag)
//!   kind 0 := (every value text) length*count texts (to the frame's end)
//!   kind 1 := a cell frame (`ops::cell_frame`) of `count` cells of no
//!             coordinates: numbers packed as the logs pack them
//! cells   := 0x04 length utf8 (the cube) then a cell frame, to the frame's end
//! ```
//! A sandbox's cells of a cube come in up to three pieces, each of the
//! cells a cell frame packs alike: the numbers a single holds, the other
//! numbers, the texts (one text among numbers makes a frame write each
//! number in nine bytes, one number no single holds makes it write each
//! in eight).
//! Numbers without a width are varints (7 bits a byte, low first). A piece
//! holds 65,536 items at most, as its writers cut them; a count past that,
//! or past the bytes that follow, is refused before room is made for it,
//! and so is a piece with bytes left over, an id out of range, a number
//! written longer than it needs, text that is not UTF-8 or cut inside a
//! character. Every part is there in every piece: one cut short is
//! refused, not read with a default.

use std::sync::Arc;

use super::Piece;
use crate::dimension::{AttrValue, DimensionPiece, ElementEntry, ElementId, ElementType};
use crate::name::{NameKey, Owner};
use crate::ops::{cell_frame, CellWrite};
use crate::value::CellValue;
use crate::{Error, Result};

const ELEMENTS: u8 = 1;
const EDGES: u8 = 2;
const VALUES: u8 = 3;
const CELLS: u8 = 4;

/// The most items a piece holds (what the writers cut them at).
pub(super) const MOST: usize = 1 << 16;

const ALIVE: u8 = 4;
const OWNED: u8 = 8;

const WEIGHTS: u8 = 1;
const PARENTS_PLAIN: u8 = 2;
const CHILDREN_PLAIN: u8 = 4;

fn bad(what: &str) -> Error {
    Error::Stored(format!("image: a packed piece {what}"))
}

fn put(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

fn varint_len(v: u64) -> usize {
    (64 - (v | 1).leading_zeros() as usize).div_ceil(7)
}

/// Writes ids, each as its difference from the one before it.
fn put_ids(out: &mut Vec<u8>, ids: impl Iterator<Item = ElementId>) {
    let mut prev = 0i64;
    for id in ids {
        put(out, zigzag(i64::from(id) - prev));
        prev = i64::from(id);
    }
}

/// Whether ids take fewer bytes written as they are than as differences
/// (ids in no order: from a large id to a small one the difference is
/// the longer).
fn plain_is_shorter(ids: impl Iterator<Item = ElementId>) -> bool {
    let (mut plain, mut differences, mut prev) = (0usize, 0usize, 0i64);
    for id in ids {
        plain += varint_len(u64::from(id));
        differences += varint_len(zigzag(i64::from(id) - prev));
        prev = i64::from(id);
    }
    plain < differences
}

struct In<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> In<'a> {
    fn left(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.left() {
            return Err(bad("is cut short"));
        }
        let b = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(b)
    }

    fn rest(&mut self) -> &'a [u8] {
        let b = &self.buf[self.pos..];
        self.pos = self.buf.len();
        b
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn varint(&mut self) -> Result<u64> {
        let (mut v, mut shift) = (0u64, 0u32);
        loop {
            let b = self.u8()?;
            // (The tenth byte holds the one bit left of 64; no number
            // ends in a byte of no bits.)
            if shift > 63 || (shift == 63 && b > 1) || (b == 0 && shift > 0) {
                return Err(bad("holds a number too long"));
            }
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
            shift += 7;
        }
    }

    /// A count of items, each a byte at least of what follows: no more
    /// than a piece holds, nor than the bytes left.
    fn count(&mut self) -> Result<usize> {
        let v = self.varint()?;
        if v > MOST as u64 || v as usize > self.left() {
            return Err(bad("counts more than it holds"));
        }
        Ok(v as usize)
    }

    /// A length in bytes of what follows somewhere after.
    fn length(&mut self) -> Result<usize> {
        let v = self.varint()?;
        if v > self.buf.len() as u64 {
            return Err(bad("is cut short"));
        }
        Ok(v as usize)
    }

    /// `n` ids, each written as its difference from the one before it,
    /// or (`plain`) as it is.
    fn ids(&mut self, n: usize, plain: bool, mut each: impl FnMut(usize, ElementId)) -> Result<()> {
        let mut prev = 0i64;
        for i in 0..n {
            let z = self.varint()?;
            let id = match plain {
                true => i64::try_from(z).ok(),
                false => prev.checked_add(((z >> 1) as i64) ^ -((z & 1) as i64)),
            };
            // (No element has an id below 0 or past the largest.)
            prev = id
                .filter(|id| (0..=i64::from(ElementId::MAX)).contains(id))
                .ok_or_else(|| bad("holds an id out of range"))?;
            each(i, prev as ElementId);
        }
        Ok(())
    }

    /// `n` lengths, then the texts they cut what is left of the piece into.
    fn texts(&mut self, n: usize, mut each: impl FnMut(usize, &'a str)) -> Result<()> {
        let mut lengths = Vec::with_capacity(n);
        let mut sum = 0usize;
        for _ in 0..n {
            let len = self.length()?;
            sum = sum.saturating_add(len);
            lengths.push(len);
        }
        let bytes = self.rest();
        if sum != bytes.len() {
            return Err(bad(if sum > bytes.len() { "is cut short" } else { "has bytes after its last item" }));
        }
        let text = std::str::from_utf8(bytes).map_err(|_| bad("holds text that is not UTF-8"))?;
        let mut at = 0usize;
        for (i, len) in lengths.into_iter().enumerate() {
            let t = text.get(at..at + len).ok_or_else(|| bad("holds text cut inside a character"))?;
            at += len;
            each(i, t);
        }
        Ok(())
    }

    fn text(&mut self) -> Result<&'a str> {
        let len = self.length()?;
        std::str::from_utf8(self.take(len)?).map_err(|_| bad("holds text that is not UTF-8"))
    }
}

// ----- elements -----

fn head(e: &ElementEntry) -> u8 {
    let kind = match e.etype {
        ElementType::Numeric => 0,
        ElementType::String => 1,
        ElementType::Consolidated => 2,
    };
    kind | if e.alive { ALIVE } else { 0 } | if e.hierarchy.is_some() { OWNED } else { 0 }
}

/// The elements piece of `entries` (65,536 at most).
pub(super) fn elements(entries: &[ElementEntry]) -> Vec<u8> {
    debug_assert!(entries.len() <= MOST);
    let mut owners: Vec<Owner> = Vec::new();
    let mut places: rustc_hash::FxHashMap<Owner, u64> = Default::default();
    let mut names = 0usize;
    for e in entries {
        names += e.name.len();
        if let Some(o) = e.hierarchy {
            places.entry(o).or_insert_with(|| {
                owners.push(o);
                owners.len() as u64 - 1
            });
        }
    }
    let mut out =
        Vec::with_capacity(16 + owners.iter().map(|o| o.as_str().len() + 2).sum::<usize>() + entries.len() * 3 + names);
    out.push(ELEMENTS);
    put(&mut out, entries.len() as u64);
    put(&mut out, owners.len() as u64);
    for o in &owners {
        put(&mut out, o.as_str().len() as u64);
        out.extend_from_slice(o.as_str().as_bytes());
    }
    out.extend(entries.iter().map(head));
    for o in entries.iter().filter_map(|e| e.hierarchy) {
        put(&mut out, places[&o]);
    }
    for e in entries {
        put(&mut out, e.name.len() as u64);
    }
    for e in entries {
        out.extend_from_slice(e.name.as_bytes());
    }
    out
}

fn read_elements(r: &mut In) -> Result<Vec<ElementEntry>> {
    let n = r.count()?;
    let owners = r.count()?;
    let owners: Vec<Owner> = (0..owners)
        .map(|_| Owner::of(&NameKey::stored(r.text()?)).ok_or_else(|| bad("names too many hierarchies")))
        .collect::<Result<_>>()?;
    let heads = r.take(n)?;
    // The owned elements' owners, in order.
    let mut owned: Vec<Owner> = Vec::new();
    for &h in heads {
        if h & 3 == 3 {
            return Err(bad("holds an element of an unknown type"));
        }
        if h & !(3 | ALIVE | OWNED) != 0 {
            return Err(bad("holds an element of an unknown kind"));
        }
        if h & OWNED != 0 {
            let place = usize::try_from(r.varint()?).ok();
            owned.push(*place.and_then(|p| owners.get(p)).ok_or_else(|| bad("names an owner it does not hold"))?);
        }
    }
    let mut owned = owned.into_iter();
    let mut out: Vec<ElementEntry> = Vec::with_capacity(n);
    r.texts(n, |i, name| {
        let h = heads[i];
        out.push(ElementEntry {
            name: Arc::from(name),
            etype: match h & 3 {
                0 => ElementType::Numeric,
                1 => ElementType::String,
                _ => ElementType::Consolidated,
            },
            hierarchy: if h & OWNED != 0 { owned.next() } else { None },
            alive: h & ALIVE != 0,
        })
    })?;
    Ok(out)
}

// ----- edges -----

fn put_weight(out: &mut Vec<u8>, w: f64) {
    let narrow = w as f32;
    if w.to_bits() == 1f64.to_bits() {
        out.push(0);
    } else if w.to_bits() == (-1f64).to_bits() {
        out.push(1);
    } else if w.is_nan() || f64::from(narrow).to_bits() != w.to_bits() {
        // (Every bit of it: a weight that is not a number as well.)
        out.push(4);
        out.extend_from_slice(&w.to_bits().to_le_bytes());
    } else if narrow.to_bits() & 0xff == 0 {
        out.push(2);
        out.extend_from_slice(&narrow.to_bits().to_le_bytes()[1..]);
    } else {
        out.push(3);
        out.extend_from_slice(&narrow.to_bits().to_le_bytes());
    }
}

/// The edges piece of `edges`: parent, child, weight (65,536 at most).
pub(super) fn edges(edges: &[(ElementId, ElementId, f64)]) -> Vec<u8> {
    debug_assert!(edges.len() <= MOST);
    let unit = edges.iter().all(|e| e.2.to_bits() == 1f64.to_bits());
    let plain = [plain_is_shorter(edges.iter().map(|e| e.0)), plain_is_shorter(edges.iter().map(|e| e.1))];
    let mut out = Vec::with_capacity(8 + edges.len() * if unit { 3 } else { 4 });
    out.push(EDGES);
    put(&mut out, edges.len() as u64);
    out.push(u8::from(!unit) | if plain[0] { PARENTS_PLAIN } else { 0 } | if plain[1] { CHILDREN_PLAIN } else { 0 });
    for (column, plain) in plain.into_iter().enumerate() {
        let ids = edges.iter().map(|e| if column == 0 { e.0 } else { e.1 });
        match plain {
            true => ids.for_each(|id| put(&mut out, u64::from(id))),
            false => put_ids(&mut out, ids),
        }
    }
    if !unit {
        for e in edges {
            put_weight(&mut out, e.2);
        }
    }
    out
}

fn read_edges(r: &mut In) -> Result<Vec<(ElementId, ElementId, f64)>> {
    let n = r.count()?;
    let form = r.u8()?;
    if form & !(WEIGHTS | PARENTS_PLAIN | CHILDREN_PLAIN) != 0 {
        return Err(bad("holds edges of an unknown form"));
    }
    let mut out = vec![(0, 0, 1.0); n];
    r.ids(n, form & PARENTS_PLAIN != 0, |i, id| out[i].0 = id)?;
    r.ids(n, form & CHILDREN_PLAIN != 0, |i, id| out[i].1 = id)?;
    if form & WEIGHTS != 0 {
        for e in &mut out {
            e.2 = match r.u8()? {
                0 => 1.0,
                1 => -1.0,
                2 => {
                    let b = r.take(3)?;
                    f64::from(f32::from_bits(u32::from_le_bytes([0, b[0], b[1], b[2]])))
                }
                3 => f64::from(f32::from_le_bytes(r.take(4)?.try_into().expect("four bytes"))),
                4 => f64::from_bits(u64::from_le_bytes(r.take(8)?.try_into().expect("eight bytes"))),
                _ => return Err(bad("holds a weight of an unknown kind")),
            };
        }
    }
    Ok(out)
}

// ----- attribute values -----

/// The values piece of attribute `attribute`: each element's id and its
/// value (65,536 at most).
pub(super) fn attr_values(attribute: u32, values: &[(ElementId, AttrValue)]) -> Vec<u8> {
    debug_assert!(values.len() <= MOST);
    let text = values.iter().all(|(_, v)| matches!(v, AttrValue::Text(_)));
    let mut out = Vec::with_capacity(16 + values.len() * 2);
    out.push(VALUES);
    put(&mut out, u64::from(attribute));
    put(&mut out, values.len() as u64);
    out.push(u8::from(!text));
    put_ids(&mut out, values.iter().map(|(id, _)| *id));
    if text {
        let texts = || {
            values.iter().map(|(_, v)| match v {
                AttrValue::Text(t) => t.as_str(),
                AttrValue::Number(_) => unreachable!("every value is text"),
            })
        };
        out.reserve(values.len() + texts().map(str::len).sum::<usize>());
        for t in texts() {
            put(&mut out, t.len() as u64);
        }
        for t in texts() {
            out.extend_from_slice(t.as_bytes());
        }
    } else {
        out.extend_from_slice(&cell_frame::write(|| {
            values.iter().map(|(_, v)| {
                let v = match v {
                    AttrValue::Number(n) => cell_frame::Val::Number(*n),
                    AttrValue::Text(t) => cell_frame::Val::Text(std::borrow::Cow::Borrowed(t)),
                };
                (&[][..], v)
            })
        }));
    }
    out
}

/// The cells of a cell frame that holds a piece's worth at most.
fn cells_of(frame: &[u8]) -> Result<Vec<CellWrite>> {
    // (The frame's count, before room is made for its cells.)
    let mut head = In { buf: frame, pos: 1.min(frame.len()) };
    if head.varint()? > MOST as u64 {
        return Err(bad("counts more than it holds"));
    }
    cell_frame::decode(frame).map_err(|e| bad(&format!("holds a {e}")))
}

fn read_attr_values(r: &mut In) -> Result<(u32, Vec<(ElementId, AttrValue)>)> {
    let attribute = u32::try_from(r.varint()?).map_err(|_| bad("names an attribute out of range"))?;
    let n = r.count()?;
    let kind = r.u8()?;
    let mut out: Vec<(ElementId, AttrValue)> = Vec::with_capacity(n);
    r.ids(n, false, |_, id| out.push((id, AttrValue::Number(0.0))))?;
    match kind {
        0 => r.texts(n, |i, t| out[i].1 = AttrValue::Text(t.to_string()))?,
        1 => {
            let cells = cells_of(r.rest())?;
            if cells.len() != n || cells.iter().any(|c| !c.coords.is_empty()) {
                return Err(bad("holds other values than its ids"));
            }
            for (slot, c) in out.iter_mut().zip(cells) {
                slot.1 = match c.value {
                    CellValue::Number(n) => AttrValue::Number(n),
                    CellValue::String(t) => AttrValue::Text(t),
                };
            }
        }
        _ => return Err(bad("holds values of an unknown kind")),
    }
    Ok((attribute, out))
}

// ----- sandbox cells -----

/// Which piece a sandbox's cell goes in: 0 a number a single holds, 1
/// another number, 2 text.
fn class(value: &CellValue) -> u8 {
    match value {
        CellValue::Number(n) if f64::from(*n as f32).to_bits() == n.to_bits() => 0,
        CellValue::Number(_) => 1,
        CellValue::String(_) => 2,
    }
}

/// The cells pieces of a sandbox's cells in `cube` (65,536 at most): a
/// piece for each class of them there is (see the module).
pub(super) fn sandbox_cells(cube: &str, cells: &[CellWrite], mut emit: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    debug_assert!(cells.len() <= MOST);
    // (Each cell's class once: a frame is worked out in passes.)
    let classes: Vec<u8> = cells.iter().map(|c| class(&c.value)).collect();
    for of in 0..3 {
        let classes = &classes;
        let of_kind = || cells.iter().zip(classes).filter(move |(_, k)| **k == of).map(|(c, _)| c);
        if !classes.contains(&of) {
            continue;
        }
        let frame = cell_frame::write(|| of_kind().map(|c| (&c.coords[..], cell_frame::val(&c.value))));
        let mut out = Vec::with_capacity(12 + cube.len() + frame.len());
        out.push(CELLS);
        put(&mut out, cube.len() as u64);
        out.extend_from_slice(cube.as_bytes());
        out.extend_from_slice(&frame);
        emit(&out)?;
    }
    Ok(())
}

// ----- reading -----

/// The piece a packed frame holds.
pub(super) fn decode(buf: &[u8]) -> Result<Piece> {
    let mut r = In { buf, pos: 0 };
    let piece = match r.u8()? {
        ELEMENTS => Piece::Dimension(DimensionPiece::Elements(read_elements(&mut r)?)),
        EDGES => Piece::Dimension(DimensionPiece::Edges(read_edges(&mut r)?)),
        VALUES => {
            let (attribute, values) = read_attr_values(&mut r)?;
            Piece::Dimension(DimensionPiece::AttrValues(attribute, values))
        }
        CELLS => {
            let cube = r.text()?.to_string();
            Piece::SandboxCells(cube, cells_of(r.rest())?)
        }
        other => return Err(bad(&format!("of an unknown kind ({other})"))),
    };
    if r.left() != 0 {
        return Err(bad("has bytes after its last item"));
    }
    Ok(piece)
}

/// What a packed frame holds, as the pieces are named (tests).
#[cfg(test)]
pub(super) fn name_of(buf: &[u8]) -> &'static str {
    match buf.first() {
        Some(&ELEMENTS) => "Elements",
        Some(&EDGES) => "Edges",
        Some(&VALUES) => "AttrValues",
        Some(&CELLS) => "SandboxCells",
        _ => "unknown",
    }
}
