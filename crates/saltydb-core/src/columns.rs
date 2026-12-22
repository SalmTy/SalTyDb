//! Columns of numbers as nodes send them to each other: bytes, not a list.
//!
//! A list of numbers in the nodes' message format (CBOR) is read back a
//! number at a time, each found by its kind: a hundred thousand took ten
//! to twenty milliseconds. A column is written as its count and then
//! pieces of up to [`PIECE`] numbers, each piece one string of bytes in
//! the form that takes the fewest for its numbers. A piece is at most
//! four kilobytes: a column is written and read piece by piece, never
//! held whole as bytes beside itself.
//!
//! ```text
//! column  := [count, piece, piece, ...]      (a CBOR array; every piece
//!            but the last holds PIECE numbers, the last the rest)
//! piece   := one CBOR byte string: form(1) then its numbers
//!
//! whole numbers (ids, places, offsets), by form:
//!   1, 2, 4, 8: every number in that many bytes, little-endian
//!   0:          every number as a variable-length integer (seven bits a
//!               byte, the low ones first)
//!
//! numbers (f64), by form:
//!   8:          every number in eight bytes (its bits, little-endian)
//!   9:          two bits a number first (four numbers a byte, the first
//!               in the low bits), then each number as its two bits say:
//!               0 nothing (it is +0.0), 1 two bytes (binary16), 2 four
//!               bytes (binary32), 3 eight bytes; all little-endian
//!   16 + s:     every number a whole multiple of 10^-s (s from 0 to 10),
//!               the multiple as a variable-length integer (zigzag)
//! ```
//!
//! Every number is read back bit for bit (`-0.0`, infinities and every
//! NaN included): a form is taken for a piece only if it holds each of
//! its numbers exactly. A piece whose bytes are not what its form and
//! its count of numbers take is refused, as is a column with fewer or
//! more pieces than its count, or one written as a list.
//!
//! In formats read by people (JSON) a column is a plain list.

use serde::de::{DeserializeSeed, Error as _, SeqAccess, Visitor};
use serde::ser::SerializeSeq;
use serde::{Deserializer, Serialize, Serializer};

use crate::ops::cell_frame::{scaled, varint_len, zigzag, MAX_SCALE, POW10};
use crate::value::CellValue;

/// Numbers a piece.
pub const PIECE: usize = 500;
/// The bytes of the largest piece: its form and eight bytes a number.
const PIECE_BYTES: usize = 1 + 8 * PIECE;

/// Room made for a column before any of it is read: no more than this
/// many numbers, whatever count it tells (the rest as they arrive).
const ROOM: usize = 1 << 17;

const VARINTS: u8 = 0;
const WIDE: u8 = 8;
const EACH: u8 = 9;
const SCALED: u8 = 16;

/// A piece as it is written: one string of bytes.
struct Bytes<'a>(&'a [u8]);

impl Serialize for Bytes<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(self.0)
    }
}

fn put_varint(buf: &mut [u8], at: &mut usize, mut v: u64) {
    while v >= 0x80 {
        buf[*at] = (v as u8) | 0x80;
        *at += 1;
        v >>= 7;
    }
    buf[*at] = v as u8;
    *at += 1;
}

fn get_varint(buf: &[u8], at: &mut usize) -> Result<u64, &'static str> {
    let (mut v, mut shift) = (0u64, 0u32);
    loop {
        let b = *buf.get(*at).ok_or("a piece of a column cut short")?;
        *at += 1;
        // (The tenth byte holds the one bit left of sixty-four.)
        if shift == 63 && b > 1 {
            return Err("a number of a column too long");
        }
        v |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Ok(v);
        }
        shift += 7;
    }
}

// ---------------------------------------------------------------------------
// Whole numbers
// ---------------------------------------------------------------------------

/// A whole number a column holds.
pub trait Whole: Copy {
    fn wide(self) -> u64;
    fn narrow(v: u64) -> Option<Self>;
}

macro_rules! whole {
    ($($t:ty),*) => {$(
        impl Whole for $t {
            #[inline]
            fn wide(self) -> u64 {
                self as u64
            }
            #[inline]
            fn narrow(v: u64) -> Option<$t> {
                <$t>::try_from(v).ok()
            }
        }
    )*};
}
whole!(u16, u32, u64, usize);

/// Writes a piece of whole numbers into `buf`; the bytes it took.
fn write_whole<T: Whole>(piece: &[T], buf: &mut [u8; PIECE_BYTES]) -> usize {
    let (mut most, mut varints) = (0u64, 0usize);
    for v in piece {
        let v = v.wide();
        most = most.max(v);
        varints += varint_len(v);
    }
    let width = match most {
        0..=0xff => 1,
        0x100..=0xffff => 2,
        0x1_0000..=0xffff_ffff => 4,
        _ => 8,
    };
    let mut at = 1;
    if varints < width * piece.len() {
        buf[0] = VARINTS;
        for v in piece {
            put_varint(buf, &mut at, v.wide());
        }
    } else {
        buf[0] = width as u8;
        for v in piece {
            buf[at..at + width].copy_from_slice(&v.wide().to_le_bytes()[..width]);
            at += width;
        }
    }
    at
}

/// Reads a piece of `count` whole numbers.
fn read_whole<T: Whole>(piece: &[u8], count: usize, out: &mut Vec<T>) -> Result<(), &'static str> {
    const LARGE: &str = "a number of a column too large for what it is";
    let (&form, body) = piece.split_first().ok_or("an empty piece of a column")?;
    match form {
        VARINTS => {
            let mut at = 0;
            for _ in 0..count {
                out.push(T::narrow(get_varint(body, &mut at)?).ok_or(LARGE)?);
            }
            if at != body.len() {
                return Err("a piece of a column longer than its numbers");
            }
        }
        1 | 2 | 4 | 8 => {
            let width = form as usize;
            if body.len() != width * count {
                return Err("a piece of a column of another length than its numbers take");
            }
            for item in body.chunks_exact(width) {
                let mut wide = [0u8; 8];
                wide[..width].copy_from_slice(item);
                out.push(T::narrow(u64::from_le_bytes(wide)).ok_or(LARGE)?);
            }
        }
        _ => return Err("a piece of a column in an unknown form"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Numbers
// ---------------------------------------------------------------------------

/// `n` as a binary16, if one holds it exactly (no NaN is taken).
#[inline]
fn half_of(n: f64) -> Option<u16> {
    let bits = n.to_bits();
    let sign = ((bits >> 48) & 0x8000) as u16;
    let exp = ((bits >> 52) & 0x7ff) as i32;
    let mant = bits & ((1 << 52) - 1);
    if exp == 0x7ff {
        return (mant == 0).then_some(sign | 0x7c00);
    }
    if exp == 0 {
        // (Zero; nothing smaller than a binary16 holds is exact in one.)
        return (mant == 0).then_some(sign);
    }
    let e = exp - 1023;
    if (-14..=15).contains(&e) {
        return (mant & ((1 << 42) - 1) == 0).then(|| sign | (((e + 15) as u16) << 10) | (mant >> 42) as u16);
    }
    if (-24..=-15).contains(&e) {
        // Below the smallest normal binary16: a count of 2^-24.
        let drop = (52 - (e + 24)) as u32;
        let full = mant | (1 << 52);
        return (full & ((1u64 << drop) - 1) == 0).then(|| sign | (full >> drop) as u16);
    }
    None
}

/// The number a binary16 holds (`None`: a NaN, which is never written so).
#[inline]
fn of_half(h: u16) -> Option<f64> {
    let sign = u64::from(h >> 15) << 63;
    let exp = u64::from((h >> 10) & 0x1f);
    let mant = u64::from(h & 0x3ff);
    Some(f64::from_bits(match exp {
        0 => sign | (mant as f64 * (1.0 / 16_777_216.0)).to_bits(),
        0x1f if mant == 0 => sign | (0x7ff << 52),
        0x1f => return None,
        _ => sign | ((exp + 1023 - 15) << 52) | (mant << 42),
    }))
}

/// Whether a binary32 holds `n` exactly (no NaN is taken: what becomes of
/// its bits on the way through one differs between machines).
#[inline]
fn narrow_of(n: f64) -> Option<f32> {
    let f = n as f32;
    (!n.is_nan() && f64::from(f).to_bits() == n.to_bits()).then_some(f)
}

/// How a piece written each number by itself holds one, and in how many
/// bytes.
#[inline]
fn each_of(n: f64) -> (u8, usize) {
    if n.to_bits() == 0 {
        (0, 0)
    } else if half_of(n).is_some() {
        (1, 2)
    } else if narrow_of(n).is_some() {
        (2, 4)
    } else {
        (3, 8)
    }
}

/// Writes a piece of numbers into `buf`; the bytes it took.
fn write_numbers(piece: &[f64], buf: &mut [u8; PIECE_BYTES]) -> usize {
    let wide = 8 * piece.len();
    let codes = piece.len().div_ceil(4);
    let mut each = codes;
    // Each number as a multiple of the least scale every number so far
    // takes (past the last scale: none), and the first place whose
    // multiple is of that scale.
    let mut multiples = [0i64; PIECE];
    let (mut scale, mut from) = (0usize, 0usize);
    for (i, &n) in piece.iter().enumerate() {
        each += each_of(n).1;
        while scale <= MAX_SCALE {
            match scaled(n, scale) {
                Some(m) => {
                    multiples[i] = m;
                    break;
                }
                None => (scale, from) = (scale + 1, i),
            }
        }
    }
    // (A number taken at a smaller scale is not always held at the larger
    // one a later number needed: then the piece is not written scaled.)
    let mut varints = (scale <= MAX_SCALE).then_some(0usize);
    for (i, &n) in piece.iter().enumerate() {
        if i < from && varints.is_some() {
            match scaled(n, scale) {
                Some(m) => multiples[i] = m,
                None => varints = None,
            }
        }
        varints = varints.map(|sum| sum + varint_len(zigzag(multiples[i])));
    }
    let mut at = 1;
    match varints {
        Some(bytes) if bytes < wide && bytes < each => {
            buf[0] = SCALED + scale as u8;
            for &m in &multiples[..piece.len()] {
                put_varint(buf, &mut at, zigzag(m));
            }
        }
        _ if each < wide => {
            buf[0] = EACH;
            buf[1..1 + codes].fill(0);
            at += codes;
            for (i, &n) in piece.iter().enumerate() {
                let (code, len) = each_of(n);
                buf[1 + i / 4] |= code << (2 * (i % 4));
                match code {
                    0 => {}
                    1 => buf[at..at + 2].copy_from_slice(&half_of(n).expect("found exact").to_le_bytes()),
                    2 => buf[at..at + 4].copy_from_slice(&(n as f32).to_le_bytes()),
                    _ => buf[at..at + 8].copy_from_slice(&n.to_le_bytes()),
                }
                at += len;
            }
        }
        _ => {
            buf[0] = WIDE;
            for &n in piece {
                buf[at..at + 8].copy_from_slice(&n.to_le_bytes());
                at += 8;
            }
        }
    }
    at
}

/// Reads a piece of `count` numbers, each given to `push`.
fn read_numbers(piece: &[u8], count: usize, mut push: impl FnMut(f64)) -> Result<(), &'static str> {
    const LENGTH: &str = "a piece of a column of another length than its numbers take";
    let (&form, body) = piece.split_first().ok_or("an empty piece of a column")?;
    match form {
        WIDE => {
            if body.len() != 8 * count {
                return Err(LENGTH);
            }
            for item in body.as_chunks::<8>().0 {
                push(f64::from_le_bytes(*item));
            }
        }
        EACH => {
            let codes = count.div_ceil(4);
            if body.len() < codes {
                return Err(LENGTH);
            }
            let (codes, rest) = body.split_at(codes);
            let mut at = 0;
            for i in 0..count {
                let len = match (codes[i / 4] >> (2 * (i % 4))) & 3 {
                    0 => 0,
                    1 => 2,
                    2 => 4,
                    _ => 8,
                };
                let item = rest.get(at..at + len).ok_or(LENGTH)?;
                at += len;
                push(match len {
                    0 => 0.0,
                    2 => of_half(u16::from_le_bytes(item.try_into().expect("two bytes")))
                        .ok_or("a number of a column in a form it is never written in")?,
                    4 => f64::from(f32::from_le_bytes(item.try_into().expect("four bytes"))),
                    _ => f64::from_le_bytes(item.try_into().expect("eight bytes")),
                });
            }
            // (The bits past the last number of the last byte say nothing.)
            let spare = codes.last().map_or(0, |last| u16::from(*last) >> (2 * (((count + 3) % 4) + 1)));
            if at != rest.len() || spare != 0 {
                return Err(LENGTH);
            }
        }
        form if (SCALED..=SCALED + MAX_SCALE as u8).contains(&form) => {
            let scale = (form - SCALED) as usize;
            let mut at = 0;
            for _ in 0..count {
                let z = get_varint(body, &mut at)?;
                let i = ((z >> 1) as i64) ^ -((z & 1) as i64);
                push(if scale == 0 { i as f64 } else { (i as f64) / POW10[scale] });
            }
            if at != body.len() {
                return Err("a piece of a column longer than its numbers");
            }
        }
        _ => return Err("a piece of a column in an unknown form"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// A column of pieces
// ---------------------------------------------------------------------------

/// Writes a column of `count` items: `fill` is given the place of a
/// piece's first item and how many it has, and writes the piece into the
/// buffer (the bytes it took).
fn write_column<S: Serializer>(
    s: S,
    count: usize,
    mut fill: impl FnMut(usize, usize, &mut [u8; PIECE_BYTES]) -> usize,
) -> Result<S::Ok, S::Error> {
    let mut seq = s.serialize_seq(Some(1 + count.div_ceil(PIECE)))?;
    seq.serialize_element(&(count as u64))?;
    let mut buf = [0u8; PIECE_BYTES];
    let mut from = 0;
    while from < count {
        let items = PIECE.min(count - from);
        let len = fill(from, items, &mut buf);
        seq.serialize_element(&Bytes(&buf[..len]))?;
        from += items;
    }
    seq.end()
}

/// One piece as it is read: its bytes are given to `take` with the count
/// of its items.
struct Piece<'a, F>(&'a mut F, usize);

impl<'de, F: FnMut(&[u8], usize) -> Result<(), &'static str>> DeserializeSeed<'de> for Piece<'_, F> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_bytes(self)
    }
}

impl<'de, F: FnMut(&[u8], usize) -> Result<(), &'static str>> Visitor<'de> for Piece<'_, F> {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a piece of a column: a string of bytes")
    }
    fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<(), E> {
        (self.0)(v, self.1).map_err(E::custom)
    }
}

/// A column as it is read: `begin` is told its count, then `take` is
/// given each piece's bytes with the count of its items.
struct Column<B, F>(B, F);

impl<'de, B: FnOnce(usize), F: FnMut(&[u8], usize) -> Result<(), &'static str>> Visitor<'de> for Column<B, F> {
    type Value = usize;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a column: its count, then its pieces")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<usize, A::Error> {
        let Column(begin, mut take) = self;
        let count: u64 = seq.next_element()?.ok_or_else(|| A::Error::custom("a column without its count"))?;
        let count = usize::try_from(count).map_err(|_| A::Error::custom("a column of more than this machine holds"))?;
        begin(count);
        let mut read = 0;
        while read < count {
            let items = PIECE.min(count - read);
            seq.next_element_seed(Piece(&mut take, items))?
                .ok_or_else(|| A::Error::custom("a column of fewer pieces than its count takes"))?;
            read += items;
        }
        if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
            return Err(A::Error::custom("a column of more pieces than its count takes"));
        }
        Ok(count)
    }
}

/// Whole numbers as a column (`#[serde(with = "columns::whole")]`).
pub mod whole {
    use super::*;

    pub fn serialize<T: Whole + Serialize, S: Serializer>(v: &[T], s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            return v.serialize(s);
        }
        write_column(s, v.len(), |from, items, buf| write_whole(&v[from..from + items], buf))
    }

    pub fn deserialize<'de, T: Whole + serde::Deserialize<'de>, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Vec<T>, D::Error> {
        if d.is_human_readable() {
            return serde::Deserialize::deserialize(d);
        }
        let out = std::cell::RefCell::new(Vec::new());
        d.deserialize_seq(Column(
            |count: usize| out.borrow_mut().reserve(count.min(ROOM)),
            |piece: &[u8], items| read_whole(piece, items, &mut out.borrow_mut()),
        ))?;
        Ok(out.into_inner())
    }
}

/// Numbers as a column (`#[serde(with = "columns::numbers")]`).
pub mod numbers {
    use super::*;

    pub fn serialize<S: Serializer>(v: &[f64], s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            return v.serialize(s);
        }
        write_column(s, v.len(), |from, items, buf| write_numbers(&v[from..from + items], buf))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<f64>, D::Error> {
        if d.is_human_readable() {
            return serde::Deserialize::deserialize(d);
        }
        let out = std::cell::RefCell::new(Vec::new());
        d.deserialize_seq(Column(
            |count: usize| out.borrow_mut().reserve(count.min(ROOM)),
            |piece: &[u8], items| {
                let mut out = out.borrow_mut();
                read_numbers(piece, items, |n| out.push(n))
            },
        ))?;
        Ok(out.into_inner())
    }
}

/// Bytes (flags, one a cell) as one string of bytes
/// (`#[serde(with = "columns::bytes")]`): a list took up to two bytes
/// each, read back one at a time.
pub mod bytes {
    use super::*;

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            return v.serialize(s);
        }
        s.serialize_bytes(v)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        if d.is_human_readable() {
            return serde::Deserialize::deserialize(d);
        }
        struct Buf;
        impl Visitor<'_> for Buf {
            type Value = Vec<u8>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a string of bytes")
            }
            fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Vec<u8>, E> {
                Ok(v.to_vec())
            }
            fn visit_byte_buf<E: serde::de::Error>(self, v: Vec<u8>) -> Result<Vec<u8>, E> {
                Ok(v)
            }
        }
        d.deserialize_byte_buf(Buf)
    }
}

/// The values of cells as a column of their numbers and, beside it, the
/// texts among them with their places (`#[serde(with = "columns::values")]`):
/// a list named the kind of every value, eight bytes a cell.
pub mod values {
    use super::*;
    use serde::ser::SerializeTuple;

    struct Numbers<'a>(&'a [CellValue]);

    impl Serialize for Numbers<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            write_column(s, self.0.len(), |from, items, buf| {
                // (A text's place holds nothing among the numbers.)
                let mut piece = [0.0f64; PIECE];
                for (n, v) in piece.iter_mut().zip(&self.0[from..from + items]) {
                    *n = v.as_number().unwrap_or(0.0);
                }
                write_numbers(&piece[..items], buf)
            })
        }
    }

    struct Texts<'a>(&'a [CellValue]);

    impl Serialize for Texts<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            let texts = || self.0.iter().enumerate().filter_map(|(i, v)| Some((i as u64, v.as_str()?)));
            let mut seq = s.serialize_seq(Some(texts().count()))?;
            for text in texts() {
                seq.serialize_element(&text)?;
            }
            seq.end()
        }
    }

    pub fn serialize<S: Serializer>(v: &[CellValue], s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            return v.serialize(s);
        }
        let mut pair = s.serialize_tuple(2)?;
        pair.serialize_element(&Numbers(v))?;
        pair.serialize_element(&Texts(v))?;
        pair.end()
    }

    /// The numbers, read into the values.
    struct IntoValues<'a>(&'a mut Vec<CellValue>);

    impl<'de> DeserializeSeed<'de> for IntoValues<'_> {
        type Value = ();
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            let out = std::cell::RefCell::new(self.0);
            d.deserialize_seq(Column(
                |count: usize| out.borrow_mut().reserve(count.min(ROOM)),
                |piece: &[u8], items| {
                    let mut out = out.borrow_mut();
                    read_numbers(piece, items, |n| out.push(CellValue::Number(n)))
                },
            ))?;
            Ok(())
        }
    }

    /// The texts, each put at its place among the values.
    struct IntoTexts<'a>(&'a mut Vec<CellValue>);

    impl<'de> DeserializeSeed<'de> for IntoTexts<'_> {
        type Value = ();
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            d.deserialize_seq(self)
        }
    }

    impl<'de> Visitor<'de> for IntoTexts<'_> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("the texts among the values of cells, each with its place")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
            let mut after = 0u64;
            while let Some((at, text)) = seq.next_element::<(u64, String)>()? {
                // (In the order of their places, each once, where the
                // numbers hold nothing.)
                let cell = (at >= after).then(|| self.0.get_mut(usize::try_from(at).ok()?)).flatten();
                match cell {
                    Some(cell) if cell.as_number().is_some_and(|n| n.to_bits() == 0) => {
                        *cell = CellValue::String(text);
                    }
                    _ => return Err(A::Error::custom("a text among the values of cells at no place of theirs")),
                }
                after = at + 1;
            }
            Ok(())
        }
    }

    struct Pair;

    impl<'de> Visitor<'de> for Pair {
        type Value = Vec<CellValue>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("the values of cells: a column of numbers, then the texts among them")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<CellValue>, A::Error> {
            let mut out = Vec::new();
            seq.next_element_seed(IntoValues(&mut out))?
                .ok_or_else(|| A::Error::custom("values of cells without their numbers"))?;
            seq.next_element_seed(IntoTexts(&mut out))?
                .ok_or_else(|| A::Error::custom("values of cells without their texts"))?;
            if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                return Err(A::Error::custom("values of cells with more than numbers and texts"));
            }
            Ok(out)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<CellValue>, D::Error> {
        if d.is_human_readable() {
            return serde::Deserialize::deserialize(d);
        }
        d.deserialize_tuple(2, Pair)
    }
}

#[cfg(test)]
mod tests;
