//! Logical operations: the unit of change for transactions and the payload of
//! the transaction log. Model operations are expressed with names; cell
//! writes use element ids (stable for the lifetime of a dimension) to keep
//! the hot write path compact.

use serde::{Deserialize, Serialize};

use crate::dimension::{AttrValue, AttributeKind, ElementId, ElementType};
use crate::value::CellValue;

/// A cell and the value written to it. By itself it is written as a pair,
/// `[coordinates, value]`, the value a bare number or string (as a map with
/// its field names and the value's kind spelled out each took about twice
/// the bytes; read back in either form). The cells of a write in the logs
/// and between nodes are one block of bytes: see [`cell_frame`].
#[derive(Debug, Clone, PartialEq)]
pub struct CellWrite {
    pub coords: Vec<ElementId>,
    pub value: CellValue,
}

impl Serialize for CellWrite {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeTuple;
        let mut pair = serializer.serialize_tuple(2)?;
        pair.serialize_element(&self.coords)?;
        match &self.value {
            CellValue::Number(n) => pair.serialize_element(n)?,
            CellValue::String(s) => pair.serialize_element(s)?,
        }
        pair.end()
    }
}

/// The cells of a write as one block of bytes, for the logs and between
/// nodes (formats that are not read by people; in the others, JSON, they
/// are a list of [`CellWrite`] pairs, which is read back as well). A list took a header per cell, per coordinate
/// list and per value, and every number was tried for a shorter form on the
/// way out and found by its kind on the way in.
///
/// ```text
/// frame  := format(1 = 0x01) cells(varint) arity(varint: n + 1, or 0 when
///           the cells differ) values(1: 0, 1 or 2) coords values
/// coords := per cell: [its arity (varint) when the cells differ]
///           an element id (varint) per position
/// values := 2 (every value a number that an f32 holds exactly: whole
///              numbers up to 16 million, halves, quarters):
///              per cell 4 bytes (f32, little-endian)
///           1 (every value a number): per cell 8 bytes (f64, little-endian)
///           0: per cell kind(1) then 8 bytes (kind 0) or length (varint)
///              and UTF-8 text (kind 1)
/// ```
pub(crate) mod cell_frame {
    use super::CellWrite;
    use crate::dimension::ElementId;
    use crate::value::CellValue;
    use serde::Serialize;

    const FORMAT: u8 = 1;

    pub(crate) enum Val<'a> {
        Number(f64),
        Text(std::borrow::Cow<'a, str>),
    }

    /// How a frame holds its values.
    #[derive(Clone, Copy, PartialEq, Debug)]
    pub(crate) enum Values {
        /// Numbers and text, each with its kind.
        Mixed,
        /// Numbers, eight bytes each.
        Wide,
        /// Numbers an `f32` holds exactly, four bytes each.
        Narrow,
        /// Numbers that are whole multiples of `10^-scale` (scale 0 to 10),
        /// each the multiple as a variable-length integer: amounts from 1 to
        /// 63 or tenths up to 6.3 take a byte, where an `f32` took four and
        /// 0.1 eight. Each read back bit for bit (checked as written).
        Scaled(u8),
    }

    /// The largest power of ten a scaled frame divides by.
    pub(crate) const MAX_SCALE: usize = 10;
    pub(crate) const POW10: [f64; MAX_SCALE + 1] = [1.0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10];

    /// `n` as a whole multiple of `10^-scale` that reads back bit for bit.
    #[inline]
    pub(crate) fn scaled(n: f64, scale: usize) -> Option<i64> {
        let x = (n * POW10[scale]).round();
        if !x.is_finite() || x.abs() >= 9.0e15 {
            return None;
        }
        let i = x as i64;
        (((i as f64) / POW10[scale]).to_bits() == n.to_bits()).then_some(i)
    }

    #[inline]
    pub(crate) fn zigzag(i: i64) -> u64 {
        ((i << 1) ^ (i >> 63)) as u64
    }

    #[inline]
    pub(crate) fn varint_len(v: u64) -> usize {
        (64 - (v | 1).leading_zeros() as usize).div_ceil(7)
    }

    impl Values {
        /// For numbers alone (`None`: there is text among the values): the
        /// form that takes the fewest bytes.
        #[cfg(test)]
        pub(crate) fn of<I: Iterator<Item = Option<f64>>>(numbers: impl Fn() -> I) -> Values {
            Values::sized(numbers).0
        }

        /// [`Values::of`], and the bytes the values take in that form
        /// (none counted for `Mixed`).
        fn sized<I: Iterator<Item = Option<f64>>>(numbers: impl Fn() -> I) -> (Values, usize) {
            let mut narrow = true;
            let mut count = 0usize;
            // The least scale every number so far takes (past the last: none).
            let mut scale = 0usize;
            for n in numbers() {
                count += 1;
                match n {
                    None => return (Values::Mixed, 0),
                    Some(n) => {
                        narrow = narrow && f64::from(n as f32).to_bits() == n.to_bits();
                        while scale <= MAX_SCALE && scaled(n, scale).is_none() {
                            scale += 1;
                        }
                    }
                }
            }
            let plain = if narrow { (Values::Narrow, count * 4) } else { (Values::Wide, count * 8) };
            if scale > MAX_SCALE {
                return plain;
            }
            let mut bytes = 0usize;
            for n in numbers().flatten() {
                // (A number taken at a smaller scale is not always held at
                // the larger one a later number needed: a quadrillion at
                // tenths is past what a scaled value holds. It panicked.)
                let Some(i) = scaled(n, scale) else { return plain };
                bytes += varint_len(zigzag(i));
            }
            if bytes < plain.1 {
                (Values::Scaled(scale as u8), bytes)
            } else {
                plain
            }
        }

        fn byte(self) -> u8 {
            match self {
                Values::Mixed => 0,
                Values::Wide => 1,
                Values::Narrow => 2,
                Values::Scaled(_) => 3,
            }
        }
    }

    fn put_varint(out: &mut Vec<u8>, mut v: u64) {
        while v >= 0x80 {
            out.push((v as u8) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }

    /// A number as the writers write it: in no more bytes than it needs
    /// and of 64 bits at most. (One written longer was read as the same
    /// number, and bits past 64 of a tenth byte were dropped.)
    fn get_varint(buf: &[u8], pos: &mut usize) -> Result<u64, String> {
        let (mut v, mut shift) = (0u64, 0u32);
        loop {
            let b = *buf.get(*pos).ok_or("cell frame truncated")?;
            *pos += 1;
            // (The tenth byte holds the one bit left of 64; no number
            // ends in a byte of no bits.)
            if shift > 63 || (shift == 63 && b > 1) || (b == 0 && shift > 0) {
                return Err("cell frame: a number too long".into());
            }
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
            shift += 7;
        }
    }

    /// Writes a varint at `at` of a buffer sized for it.
    fn put_varint_at(buf: &mut [u8], at: &mut usize, mut v: u64) {
        while v >= 0x80 {
            buf[*at] = (v as u8) | 0x80;
            *at += 1;
            v >>= 7;
        }
        buf[*at] = v as u8;
        *at += 1;
    }

    /// The frame of the cells `cells` gives (each time it is called, the
    /// same cells in the same order): worked out in passes over them, then
    /// written into one block of the size it takes. (The coordinates and
    /// the values were written into blocks of their own, then copied into a
    /// third: twice the frame at once, for a large write.)
    pub(crate) fn write<'a, I>(cells: impl Fn() -> I) -> Vec<u8>
    where
        I: Iterator<Item = (&'a [ElementId], Val<'a>)>,
    {
        let (mut count, mut arity, mut same) = (0usize, None::<usize>, true);
        let (mut ids, mut arities, mut mixed, mut text) = (0usize, 0usize, 0usize, false);
        for (k, v) in cells() {
            count += 1;
            match arity {
                None => arity = Some(k.len()),
                Some(a) => same &= a == k.len(),
            }
            arities += varint_len(k.len() as u64);
            ids += k.iter().map(|&c| varint_len(u64::from(c))).sum::<usize>();
            mixed += match &v {
                Val::Number(_) => 9,
                Val::Text(t) => {
                    text = true;
                    1 + varint_len(t.len() as u64) + t.len()
                }
            };
        }
        let arity = arity.filter(|_| same);
        let (kind, values) = match text {
            true => (Values::Mixed, mixed),
            false => match Values::sized(|| {
                cells().map(|(_, v)| match v {
                    Val::Number(n) => Some(n),
                    Val::Text(_) => None,
                })
            }) {
                (Values::Mixed, _) => (Values::Mixed, mixed),
                sized => sized,
            },
        };
        let coords = ids + if arity.is_some() { 0 } else { arities };
        let arity_code = arity.map_or(0, |a| a as u64 + 1);
        let head =
            2 + varint_len(count as u64) + varint_len(arity_code) + usize::from(matches!(kind, Values::Scaled(_)));
        let mut out = Vec::with_capacity(head + coords + values);
        out.push(FORMAT);
        put_varint(&mut out, count as u64);
        put_varint(&mut out, arity_code);
        out.push(kind.byte());
        if let Values::Scaled(scale) = kind {
            out.push(scale);
        }
        debug_assert_eq!(out.len(), head);
        let mut at = out.len();
        let coords_end = at + coords;
        out.resize(coords_end, 0);
        let mut written = 0usize;
        for (k, v) in cells() {
            written += 1;
            if arity.is_none() {
                put_varint_at(&mut out, &mut at, k.len() as u64);
            }
            for &c in k {
                put_varint_at(&mut out, &mut at, u64::from(c));
            }
            match v {
                Val::Number(n) if kind == Values::Narrow => out.extend_from_slice(&(n as f32).to_le_bytes()),
                Val::Number(n) if matches!(kind, Values::Scaled(_)) => {
                    let Values::Scaled(scale) = kind else { unreachable!("matched") };
                    let i = scaled(n, scale as usize).expect("the frame's scale holds every value");
                    put_varint(&mut out, zigzag(i));
                }
                Val::Number(n) => {
                    if kind == Values::Mixed {
                        out.push(0);
                    }
                    out.extend_from_slice(&n.to_le_bytes());
                }
                Val::Text(t) => {
                    debug_assert!(kind == Values::Mixed);
                    out.push(1);
                    put_varint(&mut out, t.len() as u64);
                    out.extend_from_slice(t.as_bytes());
                }
            }
        }
        // (A frame whose count or coordinates are not what follows them
        // would be read back as other cells.)
        assert!(written == count && at == coords_end, "the cells of a frame changed while it was written");
        debug_assert_eq!(out.len(), coords_end + values);
        out
    }

    /// The value of a cell as a frame takes it.
    pub(crate) fn val(value: &CellValue) -> Val<'_> {
        match value {
            CellValue::Number(n) => Val::Number(*n),
            CellValue::String(s) => Val::Text(std::borrow::Cow::Borrowed(s)),
        }
    }

    pub(crate) fn encode(cells: &[CellWrite]) -> Vec<u8> {
        write(|| cells.iter().map(|c| (&c.coords[..], val(&c.value))))
    }

    /// What takes the cells of a frame as they are read: each cell's
    /// coordinates in the frame's order, then each cell's value by its
    /// place. (The values of a frame come after all its coordinates.)
    pub(crate) trait Cells {
        /// Room for `cells` more (no more than the frame's bytes).
        fn room(&mut self, cells: usize);
        fn cell(&mut self, coords: Vec<ElementId>);
        fn value(&mut self, at: usize, value: CellValue);
    }

    impl Cells for Vec<CellWrite> {
        fn room(&mut self, cells: usize) {
            self.reserve_exact(cells);
        }
        fn cell(&mut self, coords: Vec<ElementId>) {
            self.push(CellWrite { coords, value: CellValue::Number(0.0) });
        }
        fn value(&mut self, at: usize, value: CellValue) {
            self[at].value = value;
        }
    }

    pub(crate) fn decode(buf: &[u8]) -> Result<Vec<CellWrite>, String> {
        let mut out: Vec<CellWrite> = Vec::new();
        read::<_, false>(buf, usize::MAX, &mut out)?;
        Ok(out)
    }

    /// The cells of a frame that is, byte for byte, the one [`write`]
    /// makes of them, and of `most` cells at most (a count past that is
    /// refused before room is made): its arity said once where the cells
    /// have one, its values in the form the writer takes for them, each
    /// scaled value the multiple the writer writes. (An image's pieces:
    /// two frames that read as the same cells are the same bytes.)
    pub(crate) fn read_exact(buf: &[u8], most: usize, into: &mut impl Cells) -> Result<(), String> {
        read::<_, true>(buf, most, into)
    }

    /// The numbers of a frame of numbers alone, read again from where its
    /// values start (they were read once: none is cut or too long).
    fn numbers_again(buf: &[u8], mut pos: usize, kind: Values, cells: usize) -> impl Iterator<Item = Option<f64>> + '_ {
        (0..cells).map(move |_| {
            Some(match kind {
                Values::Narrow => {
                    pos += 4;
                    f64::from(f32::from_le_bytes(buf[pos - 4..pos].try_into().expect("four bytes")))
                }
                Values::Scaled(scale) => {
                    let z = get_varint(buf, &mut pos).expect("read before");
                    let i = ((z >> 1) as i64) ^ -((z & 1) as i64);
                    if scale == 0 {
                        i as f64
                    } else {
                        (i as f64) / POW10[scale as usize]
                    }
                }
                _ => {
                    pos += 8;
                    f64::from_le_bytes(buf[pos - 8..pos].try_into().expect("eight bytes"))
                }
            })
        })
    }

    #[inline]
    fn read<C: Cells, const EXACT: bool>(buf: &[u8], most: usize, out: &mut C) -> Result<(), String> {
        let short = || "cell frame truncated".to_string();
        let other = |what: &str| format!("cell frame: {what}, as no writer writes it");
        let mut pos = 0usize;
        if *buf.first().ok_or_else(short)? != FORMAT {
            return Err(format!("cell frame of an unknown format ({})", buf[0]));
        }
        pos += 1;
        let cells = get_varint(buf, &mut pos)?;
        if cells > most as u64 {
            return Err("cell frame: more cells than a piece holds".into());
        }
        let cells = cells as usize;
        let arity = get_varint(buf, &mut pos)? as usize;
        let kind = match *buf.get(pos).ok_or_else(short)? {
            0 => Values::Mixed,
            1 => Values::Wide,
            2 => Values::Narrow,
            3 => {
                pos += 1;
                match *buf.get(pos).ok_or_else(short)? {
                    s if s as usize <= MAX_SCALE => Values::Scaled(s),
                    other => return Err(format!("cell frame: values scaled by an unknown power ({other})")),
                }
            }
            other => return Err(format!("cell frame: values of an unknown kind ({other})")),
        };
        pos += 1;
        // (A cell is a byte at least: a count the frame cannot hold asks
        // for no memory.)
        if cells > buf.len() {
            return Err(short());
        }
        out.room(cells);
        // Whether every cell has the arity of the first.
        let (mut first, mut same) = (None::<usize>, true);
        for _ in 0..cells {
            let n = if arity == 0 { get_varint(buf, &mut pos)? as usize } else { arity - 1 };
            if n > buf.len() - pos.min(buf.len()) {
                return Err(short());
            }
            same &= *first.get_or_insert(n) == n;
            let mut coords = Vec::with_capacity(n);
            for _ in 0..n {
                let id = get_varint(buf, &mut pos)?;
                coords.push(ElementId::try_from(id).map_err(|_| "cell frame: an element id too large".to_string())?);
            }
            out.cell(coords);
        }
        // (The writer says the arity once where the cells have one, and
        // of no cells says none.)
        if EXACT && (arity == 0) != (cells == 0 || !same) {
            return Err(other("the cells' arity said otherwise than they have it"));
        }
        let number = |pos: &mut usize| -> Result<f64, String> {
            let bytes = buf.get(*pos..*pos + 8).ok_or_else(short)?;
            *pos += 8;
            Ok(f64::from_le_bytes(bytes.try_into().expect("eight bytes")))
        };
        let values = pos;
        let mut text = false;
        for at in 0..cells {
            let value = if kind == Values::Wide {
                CellValue::Number(number(&mut pos)?)
            } else if let Values::Scaled(scale) = kind {
                let z = get_varint(buf, &mut pos)?;
                let i = ((z >> 1) as i64) ^ -((z & 1) as i64);
                let n = if scale == 0 { i as f64 } else { (i as f64) / POW10[scale as usize] };
                // (Two multiples may divide to one number, and the writer
                // writes none past what `scaled` takes.)
                if EXACT && scaled(n, scale as usize) != Some(i) {
                    return Err(other("a scaled value that is not the multiple of its number"));
                }
                CellValue::Number(n)
            } else if kind == Values::Narrow {
                let bytes = buf.get(pos..pos + 4).ok_or_else(short)?;
                pos += 4;
                let single = f32::from_le_bytes(bytes.try_into().expect("four bytes"));
                let n = f64::from(single);
                // (A signalling not-a-number widens to a quiet one, which
                // is written back as other bits: the writer writes none.)
                if EXACT && single.is_nan() && single.to_bits() & 0x0040_0000 == 0 {
                    return Err(other("a single that reads as another than it is written"));
                }
                CellValue::Number(n)
            } else {
                let kind = *buf.get(pos).ok_or_else(short)?;
                pos += 1;
                match kind {
                    0 => CellValue::Number(number(&mut pos)?),
                    1 => {
                        let len = get_varint(buf, &mut pos)? as usize;
                        let end = pos.checked_add(len).filter(|e| *e <= buf.len()).ok_or_else(short)?;
                        let t =
                            std::str::from_utf8(&buf[pos..end]).map_err(|_| "cell frame: text that is not UTF-8")?;
                        pos = end;
                        text = true;
                        CellValue::String(t.to_string())
                    }
                    other => return Err(format!("cell frame: a value of an unknown kind ({other})")),
                }
            };
            out.value(at, value);
        }
        if pos != buf.len() {
            return Err("cell frame: bytes after its last cell".into());
        }
        if EXACT {
            // The form the writer takes for these values: each with its
            // kind only where there is text, else the shortest for the
            // numbers (worked out as the writer does).
            let written = match kind {
                Values::Mixed => text,
                _ => Values::sized(|| numbers_again(buf, values, kind, cells)).0 == kind,
            };
            if !written {
                return Err(other("values in another form than the writer takes for them"));
            }
        }
        Ok(())
    }

    pub(crate) fn serialize<S: serde::Serializer>(cells: &[CellWrite], serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            return cells.serialize(serializer);
        }
        serializer.serialize_bytes(&encode(cells))
    }

    pub(crate) fn deserialize<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<CellWrite>, D::Error> {
        if deserializer.is_human_readable() {
            return serde::Deserialize::deserialize(deserializer);
        }
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Vec<CellWrite>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a frame of cell writes, or a list of them")
            }
            fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Vec<CellWrite>, E> {
                decode(v).map_err(E::custom)
            }
            fn visit_byte_buf<E: serde::de::Error>(self, v: Vec<u8>) -> Result<Vec<CellWrite>, E> {
                decode(&v).map_err(E::custom)
            }
            /// A list: the form of formats read by people (JSON).
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<CellWrite>, A::Error> {
                let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(1 << 16));
                while let Some(cell) = seq.next_element()? {
                    out.push(cell);
                }
                Ok(out)
            }
        }
        deserializer.deserialize_byte_buf(Visitor)
    }
}

/// The cells of a page of a cube as one node sends them to another (a
/// cube's move): the block of bytes of a [`cell_frame`], written out once
/// where the page is read and sent as it is. As a list of pairs a page of
/// a hundred thousand cells took 2.2 MB and 40 ms to read back; the block
/// takes 1.3 MB and a few milliseconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellBlock(Vec<u8>);

impl CellBlock {
    pub fn of(cells: &[CellWrite]) -> CellBlock {
        CellBlock(cell_frame::encode(cells))
    }

    /// The cells (an error: the block is cut short, has bytes after its
    /// last cell, or is of a form this release does not write).
    pub fn cells(&self) -> crate::Result<Vec<CellWrite>> {
        cell_frame::decode(&self.0).map_err(|e| crate::Error::Remote(format!("a page of cells: {e}")))
    }

    /// The bytes of the block.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Serialize for CellBlock {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::columns::bytes::serialize(&self.0, serializer)
    }
}

impl<'de> Deserialize<'de> for CellBlock {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<CellBlock, D::Error> {
        crate::columns::bytes::deserialize(deserializer).map(CellBlock)
    }
}

/// The operations of a transaction as its log record holds them, where
/// some of its cell writes are kept only as the cells written (a
/// transaction's private overlay of a cube, see `Transaction`): each
/// overlay is written as the `WriteCells` operation of its cells, then the
/// operations kept as such, then what the overlays' cells held before
/// (`Engine.LogOldValues`), read as they are written. Read back as a list
/// of operations.
pub(crate) struct TxOps<'a> {
    /// Cubes cleared ahead of everything else (`Op::ClearCube`).
    pub clears: &'a [Op],
    pub overlays: &'a [(&'a str, &'a crate::store::Overlay)],
    /// Sums of increments per cell, written as `IncrementCells`.
    pub adds: &'a [(&'a str, &'a crate::store::Overlay)],
    pub ops: &'a [Op],
    /// The cubes of overlays whose old values are logged, with the
    /// overlays: an `Op::OldValues` each, of what the cube stores at each
    /// cell of the overlay (read under the cube's commit lock, which the
    /// commit holds while it encodes the record).
    pub old: &'a [(&'a crate::cube::Cube, &'a crate::store::Overlay)],
}

impl Serialize for TxOps<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use cell_frame::Val;
        use serde::ser::{SerializeSeq, SerializeStructVariant, SerializeTuple};
        use std::borrow::Cow;
        struct Cell<'a>(&'a [ElementId], Val<'a>);
        impl Serialize for Cell<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut pair = serializer.serialize_tuple(2)?;
                pair.serialize_element(self.0)?;
                match &self.1 {
                    Val::Number(n) => pair.serialize_element(n)?,
                    Val::Text(s) => pair.serialize_element(s)?,
                }
                pair.end()
            }
        }
        /// An overlay's cells: written, or (with the cube) what they held.
        struct Cells<'a>(&'a crate::store::Overlay, Option<&'a crate::cube::Cube>);
        /// What the cube stores at an overlay's cells: its numbers, its texts.
        type Held = (Vec<f64>, Vec<String>);
        fn each<'b>(
            overlay: &'b crate::store::Overlay,
            held: Option<&'b Held>,
        ) -> impl Iterator<Item = (&'b [ElementId], Val<'b>)> + 'b {
            let numbers =
                overlay.numbers().enumerate().map(move |(i, (k, n))| (k, Val::Number(held.map_or(n, |h| h.0[i]))));
            numbers.chain(
                overlay
                    .texts()
                    .enumerate()
                    .map(move |(i, (k, s))| (k, Val::Text(Cow::Borrowed(held.map_or(s, |h| h.1[i].as_str()))))),
            )
        }
        impl Serialize for Cells<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                // What the cells held, read once: the frame is worked out in
                // passes over its cells, three or four (each cell was looked
                // up in the cube, under its lock, at each pass).
                let held = self.1.map(|cube| cube.stored_now_of(self.0));
                let overlay = self.0;
                if !serializer.is_human_readable() {
                    // As `cell_frame::serialize` writes a list of cells.
                    return serializer.serialize_bytes(&cell_frame::write(|| each(overlay, held.as_ref())));
                }
                serializer.collect_seq(each(overlay, held.as_ref()).map(|(k, v)| Cell(k, v)))
            }
        }
        /// An operation of an overlay's cells: `WriteCells`,
        /// `IncrementCells` or `OldValues` (formats that name the variant,
        /// as the logs' does, read it back as one).
        struct Write<'a>(&'a str, Cells<'a>, (u32, &'static str));
        impl Serialize for Write<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let (index, name) = self.2;
                let mut op = serializer.serialize_struct_variant("Op", index, name, 2)?;
                op.serialize_field("cube", self.0)?;
                op.serialize_field("cells", &self.1)?;
                op.end()
            }
        }
        // (The variants' places in `Op`.)
        const WRITE: (u32, &str) = (68, "WriteCells");
        const INCREMENT: (u32, &str) = (69, "IncrementCells");
        const OLD: (u32, &str) = (81, "OldValues");
        let mut seq = serializer.serialize_seq(Some(
            self.clears.len() + self.overlays.len() + self.adds.len() + self.ops.len() + self.old.len(),
        ))?;
        for op in self.clears {
            seq.serialize_element(op)?;
        }
        for (cube, cells) in self.overlays {
            seq.serialize_element(&Write(cube, Cells(cells, None), WRITE))?;
        }
        for (cube, cells) in self.adds {
            seq.serialize_element(&Write(cube, Cells(cells, None), INCREMENT))?;
        }
        for op in self.ops {
            seq.serialize_element(op)?;
        }
        for (cube, cells) in self.old {
            seq.serialize_element(&Write(cube.name(), Cells(cells, Some(cube)), OLD))?;
        }
        seq.end()
    }
}

/// A cell value as a bare number or string, or in the form `CellValue`
/// itself is written in.
struct BareValue(CellValue);

impl<'de> Deserialize<'de> for BareValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = BareValue;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a number or a string")
            }
            fn visit_f64<E>(self, v: f64) -> Result<BareValue, E> {
                Ok(BareValue(CellValue::Number(v)))
            }
            fn visit_i64<E>(self, v: i64) -> Result<BareValue, E> {
                Ok(BareValue(CellValue::Number(v as f64)))
            }
            fn visit_u64<E>(self, v: u64) -> Result<BareValue, E> {
                Ok(BareValue(CellValue::Number(v as f64)))
            }
            fn visit_str<E>(self, v: &str) -> Result<BareValue, E> {
                Ok(BareValue(CellValue::String(v.to_string())))
            }
            fn visit_string<E>(self, v: String) -> Result<BareValue, E> {
                Ok(BareValue(CellValue::String(v)))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<BareValue, A::Error> {
                CellValue::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(BareValue)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

impl<'de> Deserialize<'de> for CellWrite {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = CellWrite;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a cell write")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<CellWrite, A::Error> {
                use serde::de::Error;
                let coords = seq.next_element()?.ok_or_else(|| A::Error::invalid_length(0, &self))?;
                let BareValue(value) = seq.next_element()?.ok_or_else(|| A::Error::invalid_length(1, &self))?;
                Ok(CellWrite { coords, value })
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Cell writes of one cube addressed by element names (prepared two-phase
/// transactions: element ids may only exist once the catalog commits).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NamedCells {
    pub cube: String,
    pub cells: Vec<(Vec<String>, CellValue)>,
    /// Whether the values are added to the cells (see [`Op::IncrementCells`]).
    pub add: bool,
    /// Per dimension, each element the names stand for, with its type and
    /// hierarchy where the writes were staged: a name is taken for the
    /// element of that name, type and hierarchy, as [`Op::Addressed`]
    /// follows its ids (a cell of a leaf another writer made a
    /// consolidation is left out). One list a dimension of the cube: the
    /// writes of a list of another length are left out whole.
    pub meant: Vec<Vec<AddressedElement>>,
    /// Per cell, the ids its names stood for where the writes were staged:
    /// each is followed through [`NamedCells::meant`] by id, so two
    /// elements of one name (consolidations of two hierarchies) stay two.
    /// One a cell.
    pub coords: Vec<Vec<ElementId>>,
}

/// An edge of [`Op::ReplaceHierarchy`]: parent, child, weight.
pub type HierarchyEdge = (String, String, f64);

/// An element a cell address named where its operation was staged (see
/// [`Op::Addressed`]): its id there, its name and type, and the hierarchy
/// whose own consolidation it is (`None`: a leaf).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddressedElement {
    pub id: ElementId,
    pub name: String,
    pub element_type: ElementType,
    #[serde(deserialize_with = "crate::stored::required")]
    pub hierarchy: Option<String>,
}

/// An object the lock action locks: a locked cube takes no cell writes, a
/// locked dimension no structure changes, a locked element no writes to
/// its cells (for anyone, administrators included).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LockTarget {
    Cube(String),
    Dimension(String),
    Element { dimension: String, element: String },
}

impl LockTarget {
    /// The model's key for the lock.
    pub(crate) fn key(&self) -> (u8, crate::name::NameKey, crate::name::NameKey) {
        use crate::name::NameKey;
        match self {
            LockTarget::Cube(c) => (0, NameKey::new(c), NameKey::new("")),
            LockTarget::Dimension(d) => (1, NameKey::new(d), NameKey::new("")),
            LockTarget::Element { dimension, element } => (2, NameKey::new(dimension), NameKey::new(element)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Op {
    CreateDimension {
        name: String,
    },
    /// Creates a dimension without any hierarchy (the reference server REST behavior when a
    /// dimension is posted without `Hierarchies`).
    CreateEmptyDimension {
        name: String,
    },
    DeleteDimension {
        name: String,
    },
    CreateHierarchy {
        dimension: String,
        name: String,
    },
    DeleteHierarchy {
        dimension: String,
        name: String,
    },
    AddElement {
        dimension: String,
        hierarchy: String,
        name: String,
        element_type: ElementType,
    },
    DeleteElement {
        dimension: String,
        hierarchy: String,
        name: String,
    },
    /// Takes an element out of a hierarchy and keeps it (its cells, its
    /// attribute values) until `ReleaseElements` of the same transaction:
    /// put back before that, it is the same element. What a process deletes
    /// in a procedure, whose changes are made together at its end.
    DetachElement {
        dimension: String,
        hierarchy: String,
        name: String,
    },
    /// Deletes the elements taken out with `DetachElement` and not put back.
    ReleaseElements {
        dimension: String,
    },
    /// Level names (by depth) and default member of a hierarchy, from
    /// `}HierarchyProperties` (taken at a structure change or by
    /// `RefreshMdxHierarchy`).
    SetHierarchyProperties {
        dimension: String,
        hierarchy: String,
        level_names: Vec<String>,
        default_member: String,
    },
    /// Sorts a dimension's hierarchies as its `}DimensionProperties` say
    /// (`SORTELEMENTSTYPE`: `ByName`, `ByLevel`, `ByHierarchy`;
    /// `SORTCOMPONENTSTYPE`: `ByName`), recorded with the settings in force.
    SortDimension {
        dimension: String,
        elements: String,
        elements_descending: bool,
        components: String,
        components_descending: bool,
    },
    /// Puts the named elements first in a hierarchy, in the given order (the
    /// others follow in their current order).
    ReorderElements {
        dimension: String,
        hierarchy: String,
        names: Vec<String>,
    },
    /// Puts each element named before the other of its pair, one after the
    /// other (a pair of which one is not there changes nothing).
    PlaceElements {
        dimension: String,
        hierarchy: String,
        places: Vec<(String, String)>,
    },
    AddEdge {
        dimension: String,
        hierarchy: String,
        parent: String,
        child: String,
        weight: f64,
    },
    DeleteEdge {
        dimension: String,
        hierarchy: String,
        parent: String,
        child: String,
    },
    /// Changes the weight of an existing edge.
    UpdateEdge {
        dimension: String,
        hierarchy: String,
        parent: String,
        child: String,
        weight: f64,
    },
    AddAttribute {
        dimension: String,
        name: String,
        kind: AttributeKind,
    },
    /// Puts an attribute after another (an empty name: before all of them).
    PlaceAttribute {
        dimension: String,
        name: String,
        after: String,
    },
    /// A hierarchy replaced whole, as it is when the change lands:
    /// `elements` given, it has exactly those (types included), in that
    /// order, and no edges but `edges`; `edges` given, they replace its
    /// edges (an element kept keeps its cells). Elements and edges others
    /// added or took out meanwhile are replaced as well (the elements and
    /// edges to add and take out worked out where the change was asked for
    /// left what others added and failed on what they took out).
    ReplaceHierarchy {
        dimension: String,
        hierarchy: String,
        #[serde(deserialize_with = "crate::stored::required")]
        elements: Option<Vec<(String, ElementType)>>,
        #[serde(deserialize_with = "crate::stored::required")]
        edges: Option<Vec<HierarchyEdge>>,
    },
    /// Public subset: `expression` (dynamic) or `elements` (static).
    CreateSubset {
        dimension: String,
        hierarchy: String,
        name: String,
        #[serde(deserialize_with = "crate::stored::required")]
        expression: Option<String>,
        elements: Vec<String>,
    },
    DeleteSubset {
        dimension: String,
        hierarchy: String,
        name: String,
    },
    /// Appends elements to a public static subset, as the subset is when
    /// the change lands (elements others added meanwhile stay; a list made
    /// where the change was asked for dropped them). `at`: put in before
    /// the listing at that index (0-based) of the list as it is then, at
    /// the end where the list is shorter.
    AddSubsetElements {
        dimension: String,
        hierarchy: String,
        name: String,
        elements: Vec<String>,
        #[serde(deserialize_with = "crate::stored::required")]
        at: Option<usize>,
    },
    /// Takes elements out of a public static subset (every time each is
    /// listed; `None`: all of them), as the subset is when the change
    /// lands (elements others added meanwhile stay; a list made where the
    /// change was asked for dropped them). `at`, with one element given:
    /// only its listing at that index (0-based), or, where the list has
    /// changed since, its listing nearest that index (none left: nothing
    /// is taken out).
    RemoveSubsetElements {
        dimension: String,
        hierarchy: String,
        name: String,
        #[serde(deserialize_with = "crate::stored::required")]
        elements: Option<Vec<String>>,
        #[serde(deserialize_with = "crate::stored::required")]
        at: Option<usize>,
    },
    /// Makes a public subset a list of every element of its hierarchy as
    /// the hierarchy is when the change lands (a process's
    /// `SubsetIsAllSet(.., 1)`: elements others added meanwhile are in it;
    /// a list made where the change was asked for left them out).
    SetSubsetAll {
        dimension: String,
        hierarchy: String,
        name: String,
    },
    DeleteAttribute {
        dimension: String,
        name: String,
    },
    /// A cube attribute (`cubes`) or a dimension attribute: an element of
    /// `}CubeAttributes` / `}DimensionAttributes`, whose cube (`}Cubes` /
    /// `}Dimensions` x the attribute dimension) is created with the first.
    AddObjectAttribute {
        cubes: bool,
        name: String,
        kind: AttributeKind,
    },
    DeleteObjectAttribute {
        cubes: bool,
        name: String,
    },
    SetAttribute {
        dimension: String,
        hierarchy: String,
        element: String,
        attribute: String,
        #[serde(deserialize_with = "crate::stored::required")]
        value: Option<AttrValue>,
    },
    CreateCube {
        name: String,
        dimensions: Vec<String>,
    },
    DeleteCube {
        name: String,
    },
    /// Sets (or with `None` removes) the rules of a cube.
    SetRules {
        cube: String,
        #[serde(deserialize_with = "crate::stored::required")]
        rules: Option<String>,
    },
    /// Creates a user (and the security control objects on first use).
    CreateUser {
        name: String,
        #[serde(deserialize_with = "crate::stored::required")]
        friendly_name: Option<String>,
        #[serde(deserialize_with = "crate::stored::required")]
        password_hash: Option<String>,
        enabled: bool,
    },
    UpdateUser {
        name: String,
        #[serde(deserialize_with = "crate::stored::required")]
        friendly_name: Option<String>,
        #[serde(deserialize_with = "crate::stored::required")]
        password_hash: Option<String>,
        #[serde(deserialize_with = "crate::stored::required")]
        enabled: Option<bool>,
        /// With a new password: how many of the passwords before it the
        /// user keeps (as hashes, newest first; `Security.PasswordHistory`
        /// less the current one). Those past it are let go.
        earlier_kept: u32,
    },
    /// A user signed in (noted as the account's last use at most once a
    /// day: `Security.MaxInactiveDays`).
    UserSignedIn {
        name: String,
    },
    DeleteUser {
        name: String,
    },
    /// Replaces a user's group memberships (}ClientGroups).
    SetUserGroups {
        user: String,
        groups: Vec<String>,
    },
    CreateGroup {
        name: String,
    },
    /// Creates a cell annotation, or replaces the one of the same id.
    SetAnnotation {
        annotation: crate::annotation::Annotation,
    },
    DeleteAnnotation {
        id: String,
    },
    /// Creates an empty sandbox of a user.
    CreateSandbox {
        owner: String,
        name: String,
    },
    DeleteSandbox {
        owner: String,
        name: String,
    },
    /// Writes cells into a sandbox (the base data stays as it is).
    SandboxWrite {
        owner: String,
        name: String,
        cube: String,
        #[serde(with = "cell_frame")]
        cells: Vec<CellWrite>,
    },
    /// Forgets every change of a sandbox. `at_revision`: only while the
    /// sandbox is at that count of changes (a publish discards what it
    /// read and wrote to the base data; a write into the sandbox since
    /// would be discarded unpublished: robustness X9).
    DiscardSandbox {
        owner: String,
        name: String,
        #[serde(deserialize_with = "crate::stored::required")]
        at_revision: Option<u64>,
    },
    /// Publishes a sandbox: its changed cells are written to the base data
    /// and the sandbox is emptied, as `WriteCells` of each cube and a
    /// `DiscardSandbox` would. A cell a rule calculates as the publish
    /// commits (judged on the data as it is before the publish's own
    /// cells go in) is left out, and discarded with the rest; so is a
    /// cell of an element that is gone. `at_revision` as in
    /// `DiscardSandbox`.
    ///
    /// Worked out into those writes and that discard as it commits, as on
    /// the data under the commit's hold on the database: worked out before
    /// the hold, and again under it where anything it depends on changed
    /// meanwhile or cannot be known not to have (see `publish_inputs`). On
    /// a cluster: on the model of the node that sends it, as it is sent;
    /// each shard's leader refuses the writes of a cell a rule has come to
    /// calculate since, as it prepares them, and the publish is worked out
    /// again. What is logged, replayed and applied by every node is the
    /// cells that were written. Never stored as itself (it cannot be
    /// serialized).
    #[serde(skip)]
    PublishSandbox {
        owner: String,
        name: String,
        at_revision: Option<u64>,
    },
    /// Sets the users a sandbox is shared with.
    ShareSandbox {
        owner: String,
        name: String,
        users: Vec<String>,
    },
    /// Copies a sandbox's changes into a new sandbox of a user.
    CopySandbox {
        owner: String,
        name: String,
        to_owner: String,
        to_name: String,
    },
    /// Creates a user's private view (a name the user's views have is
    /// refused).
    CreatePrivateView {
        user: String,
        cube: String,
        view: crate::view::View,
    },
    DeletePrivateView {
        user: String,
        cube: String,
        name: String,
    },
    /// `PatchView` for a user's private view: the given parts put into the
    /// view as the catalog holds it when the change lands.
    PatchPrivateView {
        user: String,
        cube: String,
        name: String,
        patch: crate::view::ViewPatch,
    },
    /// Creates a user's private subset.
    CreatePrivateSubset {
        user: String,
        dimension: String,
        hierarchy: String,
        name: String,
        #[serde(deserialize_with = "crate::stored::required")]
        expression: Option<String>,
        elements: Vec<String>,
    },
    DeletePrivateSubset {
        user: String,
        dimension: String,
        hierarchy: String,
        name: String,
    },
    /// `AddSubsetElements` for a user's private subset.
    AddPrivateSubsetElements {
        user: String,
        dimension: String,
        hierarchy: String,
        name: String,
        elements: Vec<String>,
    },
    /// `RemoveSubsetElements` for a user's private subset.
    RemovePrivateSubsetElements {
        user: String,
        dimension: String,
        hierarchy: String,
        name: String,
        #[serde(deserialize_with = "crate::stored::required")]
        elements: Option<Vec<String>>,
    },
    /// Changes a user's data spreading holds on a cube.
    SetHolds {
        user: String,
        cube: String,
        change: crate::spread::HoldChange,
    },
    DeleteGroup {
        name: String,
    },
    /// Creates a public view (a name the cube's views have is refused: a
    /// view is replaced by a `DeleteView` first).
    CreateView {
        cube: String,
        view: crate::view::View,
    },
    DeleteView {
        cube: String,
        name: String,
    },
    /// Changes the given parts of a public view, as the view is when the
    /// change lands (parts others changed meanwhile stay; the whole view as
    /// the asker had it put them back).
    PatchView {
        cube: String,
        name: String,
        patch: crate::view::ViewPatch,
    },
    /// Creates (or replaces) a process.
    SetProcess {
        process: crate::ti::Process,
    },
    DeleteProcess {
        name: String,
    },
    /// Changes the given parts of a process, as the process is when the
    /// change lands (parts others changed meanwhile stay; the whole process
    /// as the asker had it put them back).
    PatchProcess {
        name: String,
        patch: crate::ti::ProcessPatch,
    },
    /// Creates (or replaces) a chore.
    SetChore {
        chore: crate::ti::Chore,
    },
    /// Changes the given settings of a chore and appends tasks, as the
    /// chore is when the change lands.
    PatchChore {
        name: String,
        patch: crate::ti::ChorePatch,
    },
    DeleteChore {
        name: String,
    },
    /// Places a cube (still without data) on a shard.
    AssignShard {
        cube: String,
        shard: u32,
    },
    /// The cluster's nodes and shard placement (a node joined or left).
    SetClusterMembership {
        membership: crate::config::ClusterMembership,
    },
    /// A cube move, made by this one record of the catalog: the cube takes
    /// the shard and the cells of `staged`, a cube on the target shard that
    /// holds a copy of its cells (one store from here on). `pages`: the
    /// position of the target shard's log the copy ends at; a node that
    /// holds that shard applies the record once it has applied the shard's
    /// log that far. (The cells were taken by a record of the shard's log
    /// and the shard by this one: a move that stopped between the two left
    /// the cube on its new shard on some nodes and on its old one on the
    /// others.)
    MoveCube {
        cube: String,
        staged: String,
        pages: u64,
    },
    /// Locks an object for `owner`, or unlocks it (`None`).
    SetLock {
        target: LockTarget,
        #[serde(deserialize_with = "crate::stored::required")]
        owner: Option<String>,
    },
    WriteCells {
        cube: String,
        #[serde(with = "cell_frame")]
        cells: Vec<CellWrite>,
    },
    /// Adds the values to numeric cells, as they are when the write lands
    /// (a transaction's increment then needs no cube lock across nodes).
    IncrementCells {
        cube: String,
        #[serde(with = "cell_frame")]
        cells: Vec<CellWrite>,
    },
    /// The cell writes of a transaction too large for one log record: they
    /// are in `file` beside the log (frames of `WriteCells` operations,
    /// written and synced before this record), `cells` of them. Recovery
    /// applies the file where the record stands; a checkpoint that covers
    /// the record removes it.
    SpilledCells {
        file: String,
        cells: u64,
    },
    /// Reserves a slice of a cube for `user` (`address`: an element name per
    /// dimension, empty for any). With `force`, other users' overlapping
    /// reservations are removed; otherwise they make the op fail.
    ReserveData {
        cube: String,
        user: String,
        address: Vec<String>,
        force: bool,
        time: u64,
    },
    /// Two-phase commit on a cluster (see `database::twophase`): a shard keeps
    /// a transaction's cell writes (by element names) without applying them.
    PrepareTx {
        txid: String,
        shard: u32,
        writes: Vec<NamedCells>,
    },
    /// Applies a prepared transaction's writes (after the catalog decided to commit).
    CommitTx {
        txid: String,
        shard: u32,
    },
    /// Drops a prepared transaction's writes (after the catalog decided to abort).
    AbortTx {
        txid: String,
        shard: u32,
    },
    /// The catalog's decision on a transaction; the first decision stands.
    /// It is kept until each of `shards` (those that hold the transaction
    /// prepared) has acknowledged it (`AckTx`).
    DecideTx {
        txid: String,
        commit: bool,
        shards: Vec<u32>,
    },
    /// Shards that hold these two-phase transactions prepared no more
    /// (committed or aborted there): their decisions are no longer kept for
    /// them.
    AckTx {
        acks: Vec<(String, u32)>,
    },
    /// Releases the reservation with exactly this address (the user's, or
    /// else anyone's); with `all`, every reservation of the user (empty: of
    /// anyone) within the address.
    ReleaseData {
        cube: String,
        user: String,
        address: Vec<String>,
        all: bool,
    },
    /// Empties a cube: every stored cell goes, the values stored beneath
    /// cells a rule calculates too (a cell write cannot reach those).
    ClearCube {
        cube: String,
    },
    /// Gives a user an application token (its hash: see
    /// [`crate::security::ApiToken`]).
    CreateApiToken {
        user: String,
        token: crate::security::ApiToken,
    },
    /// Revokes a user's application token.
    DeleteApiToken {
        user: String,
        id: String,
    },
    /// What the cells written by the cell writes of the same record (or
    /// frame of a spilled record) held before it, one entry per cell, as
    /// the cube stored them (0 or the empty text for a cell with nothing):
    /// for `TransactionLogEntries`' `OldValue` (`Engine.LogOldValues`).
    /// Nothing is applied from it.
    OldValues {
        cube: String,
        #[serde(with = "cell_frame")]
        cells: Vec<CellWrite>,
    },
    /// An operation with cell addresses (a write of an attribute or control
    /// cube, a write into a sandbox, an annotation, holds) and, per
    /// dimension of its cube, the elements its ids named where it was
    /// staged: a transaction's, sent to a cluster's catalog. Staged, its
    /// addresses are followed by name to those elements on the model as
    /// the operations before it left it, as a transaction's commit on one
    /// node follows them (cells of an element that is not there are left
    /// out), and it is logged as followed. (Ids alone named whatever
    /// element had them on the catalog's model: another writer's, added
    /// meanwhile.)
    Addressed {
        meant: Vec<Vec<AddressedElement>>,
        op: Box<Op>,
    },
}

impl Op {
    pub fn is_cell_write(&self) -> bool {
        matches!(self, Op::WriteCells { .. } | Op::IncrementCells { .. })
    }

    /// The cube and cells of a cell write or increment.
    pub fn cell_writes(&self) -> Option<(&str, &[CellWrite])> {
        match self {
            Op::WriteCells { cube, cells } | Op::IncrementCells { cube, cells } => Some((cube, cells)),
            _ => None,
        }
    }

    /// Whether this changes views or subsets alone (public or private):
    /// nothing of a cube, its cells, its dimensions' elements or what a
    /// cell address means.
    pub fn leaves_cells(&self) -> bool {
        matches!(
            self,
            Op::CreateView { .. }
                | Op::PatchView { .. }
                | Op::DeleteView { .. }
                | Op::CreateSubset { .. }
                | Op::DeleteSubset { .. }
                | Op::AddSubsetElements { .. }
                | Op::RemoveSubsetElements { .. }
                | Op::SetSubsetAll { .. }
                | Op::CreatePrivateView { .. }
                | Op::PatchPrivateView { .. }
                | Op::DeletePrivateView { .. }
                | Op::CreatePrivateSubset { .. }
                | Op::DeletePrivateSubset { .. }
                | Op::AddPrivateSubsetElements { .. }
                | Op::RemovePrivateSubsetElements { .. }
        )
    }

    /// Whether this is an increment (values added to the cells).
    pub fn adds(&self) -> bool {
        matches!(self, Op::IncrementCells { .. })
    }

    /// The same kind of cell write (write or increment) with other cells.
    pub fn with_cells(&self, cube: String, cells: Vec<CellWrite>) -> Op {
        if self.adds() {
            Op::IncrementCells { cube, cells }
        } else {
            Op::WriteCells { cube, cells }
        }
    }
}

#[cfg(test)]
mod cell_write_tests {
    use super::*;

    /// Cell writes are read back from their pair form and from JSON.
    #[test]
    fn cell_writes_round_trip() {
        let cells = vec![
            CellWrite { coords: vec![3, 70_000, 0, 12], value: CellValue::Number(1234.5) },
            CellWrite { coords: vec![1, 2], value: CellValue::Number(7.0) },
            CellWrite { coords: vec![4_000_000_000], value: CellValue::Number(-0.000123) },
            CellWrite { coords: vec![9, 9, 9], value: CellValue::String("a note, with \"quotes\"".into()) },
            CellWrite { coords: vec![], value: CellValue::String(String::new()) },
        ];
        let op = Op::WriteCells { cube: "C".into(), cells: cells.clone() };
        let mut bytes = Vec::new();
        ciborium::into_writer(&op, &mut bytes).unwrap();
        assert_eq!(ciborium::from_reader::<Op, _>(&bytes[..]).unwrap(), op);
        let json = serde_json::to_string(&op).unwrap();
        assert_eq!(serde_json::from_str::<Op>(&json).unwrap(), op);
    }

    /// Numbers that are whole multiples of a power of ten up to 10^-10 are
    /// framed as those multiples, a byte or a few each, and read back bit for
    /// bit; a frame with a number no such scale holds exactly (a third,
    /// -0.0, NaN) keeps eight or four bytes a value.
    #[test]
    fn scaled_numbers_are_framed_in_few_bytes() {
        use cell_frame::{decode, encode, Values};
        let frame = |values: &[f64]| -> (Vec<u8>, Vec<CellWrite>) {
            let cells: Vec<CellWrite> = values
                .iter()
                .enumerate()
                .map(|(i, v)| CellWrite { coords: vec![i as u32, 3], value: CellValue::Number(*v) })
                .collect();
            (encode(&cells), cells)
        };
        let kind = |values: &[f64]| Values::of(|| values.iter().map(|v| Some(*v)));
        for values in [
            vec![1.0, 2.0, 63.0, 100.0, -5.0, 0.0],
            vec![0.1, 0.25, 1234.5678, -0.0001, 9.0e11],
            vec![1.0 / 3.0, 2.0],
            vec![-0.0, 1.0],
            vec![f64::NAN, 1.0],
            vec![f64::INFINITY],
            vec![8.9e15, -8.9e15],
        ] {
            let (bytes, cells) = frame(&values);
            let back = decode(&bytes).unwrap();
            for (a, b) in cells.iter().zip(&back) {
                let (CellValue::Number(x), CellValue::Number(y)) = (&a.value, &b.value) else { panic!() };
                assert_eq!(x.to_bits(), y.to_bits(), "{values:?}");
            }
        }
        assert_eq!(kind(&[1.0, 2.0, 63.0]), Values::Scaled(0));
        assert_eq!(kind(&[0.1, 0.25, 1234.5678]), Values::Scaled(4));
        assert_eq!(kind(&[1.0 / 3.0, 2.0]), Values::Wide);
        assert_eq!(kind(&[1.234567, 0.5, 0.0000000001]), Values::Scaled(10));
        assert_eq!(kind(&[1.08765, 0.92]), Values::Scaled(5));
        assert_eq!(kind(&[-0.0, 1.0]), Values::Narrow);
        // Amounts of 1 to 63: a byte each, with two of coordinates.
        let amounts: Vec<f64> = (0..10_000).map(|i| f64::from(i % 63 + 1)).collect();
        let (bytes, _) = frame(&amounts);
        assert!(bytes.len() < 10_000 * 5, "{} bytes", bytes.len());
    }

    /// Numbers held at a smaller scale than the one later numbers need
    /// and not at that one (a quadrillion beside tenths: past what a
    /// scaled value holds) are framed as plain numbers (eight or four
    /// bytes each), read back to the bit. (The frame's writer panicked.)
    #[test]
    fn a_large_number_beside_decimals_is_framed() {
        use cell_frame::{decode, encode, Values};
        for values in [vec![1e15, 0.5], vec![5e15, 0.1, 2.0], vec![8.9e15, 1.0000000001], vec![2.0, 1e14, 0.001]] {
            let cells: Vec<CellWrite> =
                values.iter().map(|v| CellWrite { coords: vec![1, 2], value: CellValue::Number(*v) }).collect();
            assert_eq!(decode(&encode(&cells)).unwrap(), cells, "{values:?}");
            assert!(!matches!(Values::of(|| values.iter().map(|v| Some(*v))), Values::Scaled(_)), "{values:?}");
        }
    }

    /// The cells of a write are one block of bytes in the logs' format: read
    /// back as they were; smaller than a list of pairs, and a frame cut
    /// short or changed is refused.
    #[test]
    fn the_cells_of_a_write_are_a_frame_in_the_logs() {
        /// `Op::WriteCells` with its cells as a list of pairs (to compare
        /// sizes).
        #[derive(Serialize)]
        enum Before {
            WriteCells { cube: String, cells: Vec<CellWrite> },
        }
        let mixed = vec![
            CellWrite { coords: vec![3, 70_000, 0, 12], value: CellValue::Number(1234.5) },
            CellWrite { coords: vec![1, 2], value: CellValue::Number(-0.0) },
            CellWrite { coords: vec![4_000_000_000], value: CellValue::Number(f64::MIN_POSITIVE) },
            CellWrite { coords: vec![9, 9, 9], value: CellValue::String("a note, with \"quotes\" and é".into()) },
            CellWrite { coords: vec![], value: CellValue::String(String::new()) },
        ];
        let load: Vec<CellWrite> = (0..1000u32)
            .map(|i| CellWrite { coords: vec![i, i * 7 % 500, 3, 1], value: CellValue::Number(f64::from(i) + 0.25) })
            .collect();
        // (Values an f32 does not hold: eight bytes each.)
        let wide: Vec<CellWrite> = (0..50u32)
            .map(|i| CellWrite { coords: vec![i, 2], value: CellValue::Number(f64::from(i) * 0.1 + 1e300) })
            .collect();
        let edges: Vec<CellWrite> = [0.0, -0.0, 16_777_216.0, 16_777_217.0, f64::MAX, 1e-320]
            .iter()
            .map(|v| CellWrite { coords: vec![1], value: CellValue::Number(*v) })
            .collect();
        for cells in [mixed, load.clone(), wide, edges, Vec::new()] {
            let back = cell_frame::decode(&cell_frame::encode(&cells)).unwrap();
            assert_eq!(back, cells);
            // (To the bit: a negative zero stays one.)
            for (a, b) in back.iter().zip(&cells) {
                if let (CellValue::Number(x), CellValue::Number(y)) = (&a.value, &b.value) {
                    assert_eq!(x.to_bits(), y.to_bits());
                }
            }
            for op in [
                Op::WriteCells { cube: "C".into(), cells: cells.clone() },
                Op::IncrementCells { cube: "C".into(), cells: cells.clone() },
                Op::SandboxWrite { owner: "o".into(), name: "s".into(), cube: "C".into(), cells: cells.clone() },
            ] {
                let mut bytes = Vec::new();
                ciborium::into_writer(&op, &mut bytes).unwrap();
                assert_eq!(ciborium::from_reader::<Op, _>(&bytes[..]).unwrap(), op);
                // (For people the cells stay a list.)
                let json = serde_json::to_string(&op).unwrap();
                assert!(cells.is_empty() || json.contains("[["), "{json}");
                assert_eq!(serde_json::from_str::<Op>(&json).unwrap(), op);
            }
        }
        let (mut new, mut old) = (Vec::new(), Vec::new());
        ciborium::into_writer(&Op::WriteCells { cube: "C".into(), cells: load.clone() }, &mut new).unwrap();
        ciborium::into_writer(&Before::WriteCells { cube: "C".into(), cells: load.clone() }, &mut old).unwrap();
        println!(
            "a cell write of four coordinates: {} bytes in a frame, {} as a pair",
            new.len() / 1000,
            old.len() / 1000
        );
        assert!(new.len() < old.len(), "{} against {}", new.len(), old.len());
        // Damage is told, not read as cells.
        let frame = cell_frame::encode(&load);
        assert!(cell_frame::decode(&frame[..frame.len() - 1]).is_err());
        assert!(cell_frame::decode(&frame[..7]).is_err());
        let mut longer = frame.clone();
        longer.push(0);
        assert!(cell_frame::decode(&longer).is_err());
        let mut other = frame.clone();
        other[0] = 9;
        assert!(cell_frame::decode(&other).is_err());
        assert!(cell_frame::decode(&[]).is_err());
        // A count the bytes cannot hold asks for no memory.
        assert!(cell_frame::decode(&[1, 0xff, 0xff, 0xff, 0xff, 0x0f, 5, 1]).is_err());
        assert!(cell_frame::decode(&[1, 1, 2, 3, 7]).is_err(), "values of a kind not known");
    }

    /// A frame's numbers are read only as the writers write them, in a
    /// log's record as in an image's piece: a count, an arity, an id, a
    /// scaled value or a text's length in more bytes than it needs, or
    /// with bits past 64, is refused. (It was read as the same number,
    /// the bits past 64 dropped.) And a frame is read exactly
    /// (`read_exact`, an image's pieces) only where it is byte for byte
    /// the frame the writer makes of its cells and of no more cells than
    /// asked for: the other forms a log's reader takes are refused there.
    #[test]
    fn a_cell_frame_is_read_only_as_the_writers_write_its_numbers() {
        use cell_frame::{decode, encode, read_exact};
        let cell = |coords: &[u32], value: CellValue| CellWrite { coords: coords.to_vec(), value };
        let exact = |frame: &[u8], most: usize| {
            let mut cells: Vec<CellWrite> = Vec::new();
            read_exact(frame, most, &mut cells).map(|()| cells)
        };
        let one = [cell(&[4, 5], CellValue::Number(2.5))];
        assert_eq!(encode(&one), [1, 1, 3, 3, 1, 4, 5, 50]);
        let text = [cell(&[5], CellValue::String("t".into()))];
        assert_eq!(encode(&text), [1, 1, 2, 0, 5, 1, 1, b't']);
        let longer: [&[u8]; 9] = [
            &[1, 0x81, 0x00, 3, 3, 1, 4, 5, 50],
            &[1, 1, 0x83, 0x00, 3, 1, 4, 5, 50],
            &[1, 1, 3, 3, 1, 0x84, 0x00, 5, 50],
            &[1, 1, 3, 3, 1, 4, 5, 0xb2, 0x00],
            &[1, 1, 3, 3, 1, 4, 5, 0xb2, 0x80, 0x00],
            &[1, 1, 2, 0, 5, 1, 0x81, 0x00, b't'],
            // (A cell's own arity.)
            &[1, 1, 0, 3, 0, 0x81, 0x00, 5, 2],
            // (Ten bytes, the tenth with bits past the 64th; eleven.)
            &[1, 1, 3, 3, 1, 0x84, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x7e, 5, 50],
            &[1, 1, 3, 3, 1, 0x84, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01, 5, 50],
        ];
        for frame in longer {
            for e in [decode(frame).unwrap_err(), exact(frame, 9).unwrap_err()] {
                assert!(e.contains("a number too long"), "{frame:?}: {e}");
            }
        }
        // (A number of all 64 bits is one: here too large for an id.)
        let most = [1, 1, 2, 3, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01, 2];
        assert!(decode(&most).unwrap_err().contains("an element id too large"));
        // Other forms of a frame: a log's reader takes them, as it did;
        // read exactly they are refused, each written otherwise.
        let one_at_5 = [cell(&[5], CellValue::Number(1.0))];
        assert_eq!(encode(&one_at_5), [1, 1, 2, 3, 0, 5, 2]);
        let others: [&[u8]; 6] = [
            &[1, 1, 0, 3, 0, 1, 5, 2],
            &[1, 1, 2, 3, 1, 5, 20],
            &[1, 1, 2, 3, 10, 5, 0x80, 0x90, 0xdf, 0xc0, 0x4a],
            &[1, 1, 2, 2, 5, 0, 0, 0x80, 0x3f],
            &[1, 1, 2, 1, 5, 0, 0, 0, 0, 0, 0, 0xf0, 0x3f],
            &[1, 1, 2, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0xf0, 0x3f],
        ];
        for frame in others {
            assert_eq!(decode(frame).unwrap(), one_at_5, "{frame:?}");
            assert!(exact(frame, 9).unwrap_err().contains("as no writer writes it"), "{frame:?}");
        }
        assert!(decode(&[1, 0, 1, 2]).unwrap().is_empty());
        assert!(exact(&[1, 0, 1, 2], 9).unwrap_err().contains("as no writer writes it"));
        // Every frame the writer makes is read exactly, as the cells a
        // log's reader gives: none, numbers of each form, text, cells of
        // several arities; and of no more cells than asked for.
        let mut s = 5u64;
        let mut random = |of: u64| {
            s = crate::xorshift(s);
            s % of
        };
        let mut samples: Vec<Vec<CellWrite>> = vec![Vec::new(), one.to_vec(), text.to_vec()];
        for form in 0..6 {
            let cells = (0..200u32).map(|i| {
                let value = match form {
                    0 => CellValue::Number(random(50) as f64),
                    1 => CellValue::Number(random(100_000) as f64 / 100.0),
                    2 => CellValue::Number(f64::from(f32::from_bits(random(1 << 32) as u32 & 0x7f7f_ffff))),
                    3 => CellValue::Number(f64::from_bits(random(u64::MAX))),
                    4 if i % 7 == 0 => CellValue::String(format!("t{i}")),
                    4 => CellValue::Number(-0.0),
                    _ => CellValue::Number([0.0, -0.0, f64::NAN, f64::INFINITY, 1e300, 0.1][i as usize % 6]),
                };
                let arity = if form == 5 { i as usize % 4 } else { 3 };
                cell(&[i, i % 12, random(70_000) as u32][..arity], value)
            });
            samples.push(cells.collect());
        }
        for cells in &samples {
            let frame = encode(cells);
            let bits = |cells: &[CellWrite]| format!("{cells:?}");
            assert_eq!(bits(&decode(&frame).unwrap()), bits(cells));
            assert_eq!(bits(&exact(&frame, cells.len()).unwrap()), bits(cells));
            if !cells.is_empty() {
                let e = exact(&frame, cells.len() - 1).unwrap_err();
                assert!(e.contains("more cells than a piece holds"), "{e}");
            }
        }
    }

    /// A frame is written into one block of the size it takes: no block
    /// grown or copied on the way (the coordinates and values were blocks of
    /// their own, copied into a third, twice the frame at once), for every
    /// form of its values and of its coordinates.
    #[test]
    fn a_frame_is_one_block_of_its_size() {
        fn numbers(values: &[f64], arity: impl Fn(u32) -> usize) -> Vec<CellWrite> {
            values
                .iter()
                .zip(0u32..)
                .map(|(v, i)| CellWrite {
                    coords: (0..arity(i) as u32).map(|d| i * 300 + d * 70_000).collect(),
                    value: CellValue::Number(*v),
                })
                .collect()
        }
        let mut sets = vec![
            numbers(&[1.0, 2.0, 63.0, 5000.0], |_| 3),
            numbers(&[0.1, 0.25, 1234.5678], |_| 2),
            numbers(&[0.5, 16_777_216.0, -2.0], |_| 4),
            numbers(&[1.0 / 3.0, 1e300], |i| 1 + i as usize),
            Vec::new(),
        ];
        let mut mixed = numbers(&[7.0, 1.5], |_| 2);
        mixed.push(CellWrite { coords: vec![1, 2], value: CellValue::String("a note é".into()) });
        sets.push(mixed);
        let many: Vec<f64> = (0..5000).map(f64::from).collect();
        sets.push(numbers(&many, |_| 5));
        for cells in sets {
            let frame = cell_frame::encode(&cells);
            assert_eq!(frame.capacity(), frame.len(), "{} cells", cells.len());
            assert_eq!(cell_frame::decode(&frame).unwrap(), cells);
        }
    }

    /// How long a million cells take to write and read, as a frame and as
    /// the list before it (`--ignored --nocapture`).
    #[test]
    #[ignore]
    fn cell_frame_times() {
        #[derive(Serialize)]
        enum Before {
            WriteCells { cube: String, cells: Vec<CellWrite> },
        }
        let cells: Vec<CellWrite> = (0..1_000_000u32)
            .map(|i| CellWrite {
                coords: vec![i % 5000, i / 5000, i * 7 % 300, 3, 1, i % 12],
                value: CellValue::Number(f64::from(i) * 1.37 + 0.25),
            })
            .collect();
        let op = Op::WriteCells { cube: "C".into(), cells: cells.clone() };
        let before = Before::WriteCells { cube: "C".into(), cells };
        let best = |f: &mut dyn FnMut()| {
            (0..5)
                .map(|_| {
                    let t = std::time::Instant::now();
                    f();
                    t.elapsed()
                })
                .min()
                .unwrap()
        };
        let (mut new, mut old) = (Vec::new(), Vec::new());
        let write_new = best(&mut || {
            new.clear();
            ciborium::into_writer(&op, &mut new).unwrap();
        });
        let write_old = best(&mut || {
            old.clear();
            ciborium::into_writer(&before, &mut old).unwrap();
        });
        let read_new = best(&mut || drop(ciborium::from_reader::<Op, _>(&new[..]).unwrap()));
        let read_old = best(&mut || drop(ciborium::from_reader::<Op, _>(&old[..]).unwrap()));
        println!(
            "a million cells of six coordinates: frame {} MB, written in {write_new:?}, read in {read_new:?}; list {} MB, written in {write_old:?}, read in {read_old:?}",
            new.len() >> 20,
            old.len() >> 20
        );
    }
}
