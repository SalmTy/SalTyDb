//! The packed pieces of an image, state by state: none, one and many
//! items and a piece's 65,536; every kind of element, weight and value
//! read back bit for bit and written again byte for byte; every piece cut
//! at every byte and changed at every bit; what no writer writes refused
//! with no room made for it (a piece that is read is byte for byte the
//! one the writers make of what was read); never larger than the CBOR
//! they replace; a frame of the earlier form, and a frame's kind changed,
//! refused; ids past the dimension's elements refused; the room a piece
//! takes while it is read.

use std::sync::Arc;

use super::image_tests::{bare_header, damaged_read, frame_piece, frames_of, image_of, image_of_header, model_bytes};
use super::pieces::{self, MOST};
use super::*;
use crate::dimension::{AttrValue, AttributeKind, ElementEntry, ElementType};
use crate::name::{NameKey, Owner};
use crate::ops::CellWrite;
use crate::value::CellValue;

// ----- helpers -----

fn entry(name: &str, etype: ElementType, owner: Option<&str>, alive: bool) -> ElementEntry {
    ElementEntry { name: Arc::from(name), etype, hierarchy: owner.map(|o| Owner::of(&NameKey::new(o)).unwrap()), alive }
}

type Said = Vec<(String, ElementType, Option<&'static str>, bool)>;

fn said(entries: &[ElementEntry]) -> Said {
    entries.iter().map(|e| (e.name.to_string(), e.etype, e.hierarchy.map(|o| o.as_str()), e.alive)).collect()
}

fn elements_back(buf: &[u8]) -> Vec<ElementEntry> {
    match pieces::decode(buf) {
        Ok(Packed::Dimension(DimensionPiece::Elements(e))) => e,
        Ok(_) => panic!("another piece"),
        Err(e) => panic!("{e}"),
    }
}

fn edges_back(buf: &[u8]) -> Vec<(ElementId, ElementId, f64)> {
    match pieces::decode(buf) {
        Ok(Packed::Dimension(DimensionPiece::Edges(e))) => e,
        Ok(_) => panic!("another piece"),
        Err(e) => panic!("{e}"),
    }
}

fn values_back(buf: &[u8]) -> (u32, Vec<(ElementId, AttrValue)>) {
    match pieces::decode(buf) {
        Ok(Packed::Dimension(DimensionPiece::AttrValues(a, v))) => (a, v),
        Ok(_) => panic!("another piece"),
        Err(e) => panic!("{e}"),
    }
}

fn cells_back(buf: &[u8]) -> (String, Vec<CellWrite>) {
    match pieces::decode(buf) {
        Ok(Packed::SandboxCells(cube, cells)) => (cube, cells),
        Ok(_) => panic!("another piece"),
        Err(e) => panic!("{e}"),
    }
}

fn cell_pieces(cube: &str, cells: &[CellWrite]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    pieces::sandbox_cells(cube, cells, |b| {
        out.push(b.to_vec());
        Ok(())
    })
    .unwrap();
    out
}

/// Why `buf` is refused.
fn refused(buf: &[u8]) -> String {
    match pieces::decode(buf) {
        Ok(_) => panic!("read: {buf:?}"),
        Err(e) => e.to_string(),
    }
}

fn bits(values: &[(ElementId, AttrValue)]) -> Vec<(ElementId, String)> {
    values
        .iter()
        .map(|(id, v)| match v {
            AttrValue::Number(n) => (*id, format!("{:016x}", n.to_bits())),
            AttrValue::Text(t) => (*id, format!("{t:?}")),
        })
        .collect()
}

fn cell_bits(cells: &[CellWrite]) -> Vec<String> {
    cells
        .iter()
        .map(|c| match &c.value {
            CellValue::Number(n) => format!("{:?} {:016x}", c.coords, n.to_bits()),
            CellValue::String(t) => format!("{:?} {t:?}", c.coords),
        })
        .collect()
}

fn cbor(v: &impl Serialize) -> Vec<u8> {
    let mut b = Vec::new();
    ciborium::into_writer(v, &mut b).unwrap();
    b
}

/// The numbers a piece must keep every bit of.
fn edge_numbers() -> Vec<f64> {
    let mut v = vec![
        1.0,
        -1.0,
        0.0,
        -0.0,
        0.5,
        0.35,
        2.0,
        -2.5,
        1.0 / 1024.0,
        65504.0,
        5.960464477539063e-8,
        16_777_216.0,
        16_777_217.0,
        f64::from(f32::MAX),
        f64::from(f32::MIN_POSITIVE),
        f64::from(f32::from_bits(1)),
        f64::MAX,
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        -f64::NAN,
        f64::from_bits(0x7ff0_0000_0000_0001),
        f64::from_bits(0x7ff8_0000_2000_0000),
        f64::from_bits(0xfff4_0000_0000_0000),
        1e300,
        0.1,
        1.0000000000000002,
        123_456.789,
    ];
    let mut s = 99u64;
    for _ in 0..200 {
        s = crate::xorshift(s);
        v.push(f64::from_bits(s));
        v.push(f64::from(f32::from_bits(s as u32)));
        v.push(f64::from(f32::from_bits((s as u32) & !0xff)));
        v.push((s % 4001) as f64 / 100.0 - 20.0);
    }
    v
}

// ----- elements -----

/// Elements pieces of none, one and many read back as written and are
/// written again to the same bytes: every type, alive or not, owned or
/// not, by several owners in any order; names that are empty, of one
/// byte, of characters of two to four bytes, of 127, 128, 16,383 and
/// 16,384 bytes (where a length takes another byte).
#[test]
fn elements_pieces_read_back_as_written() {
    let types = [ElementType::Numeric, ElementType::String, ElementType::Consolidated];
    let mut all = Vec::new();
    for (t, etype) in types.into_iter().enumerate() {
        for alive in [true, false] {
            for owner in [None, Some("pieces owner a"), Some("pieces owner b")] {
                all.push(entry(&format!("e{t}{alive}{}", all.len()), etype, owner, alive));
            }
        }
    }
    for name in ["", "x", "\u{e9}", "\u{20ac}\u{1f600}", " spaced  Name "] {
        all.push(entry(name, ElementType::Numeric, None, true));
    }
    for len in [127usize, 128, 16_383, 16_384] {
        all.push(entry(&"n".repeat(len), ElementType::String, Some("pieces owner b"), true));
    }
    for n in [0, 1, 2, all.len()] {
        let piece = pieces::elements(&all[..n]);
        let back = elements_back(&piece);
        assert_eq!(said(&back), said(&all[..n]), "{n} elements");
        assert_eq!(pieces::elements(&back), piece, "{n} elements written again");
    }
    // The bytes the format says: the kind, two elements, one owner (its
    // key), the heads, the owned one's owner, the lengths, the names.
    let two = [
        entry("Ab", ElementType::Numeric, None, true),
        entry("\u{e9}", ElementType::Consolidated, Some("Pieces Owner A"), false),
    ];
    let mut want = vec![1u8, 2, 1, 12];
    want.extend_from_slice(b"piecesownera");
    want.extend_from_slice(&[4, 2 | 8, 0, 2, 2]);
    want.extend_from_slice("Ab\u{e9}".as_bytes());
    assert_eq!(pieces::elements(&two), want);
    // No elements: the kind and two counts.
    assert_eq!(pieces::elements(&[]), [1, 0, 0]);
    // An owner is read as the hierarchy's key, the name it was given by.
    let back = elements_back(&want);
    assert_eq!(back[1].hierarchy, Owner::of(&NameKey::new("pieces owner a")));
}

/// A piece's 65,536 elements read back; a count of one more is refused
/// whatever follows it, with no room made for it.
#[test]
fn elements_pieces_at_the_size_of_a_piece() {
    let entries: Vec<ElementEntry> = (0..MOST)
        .map(|i| {
            entry(
                &format!("e{i}"),
                if i % 7 == 0 { ElementType::Consolidated } else { ElementType::Numeric },
                (i % 7 == 0).then_some("pieces owner a"),
                i % 5 != 0,
            )
        })
        .collect();
    let piece = pieces::elements(&entries);
    let back = elements_back(&piece);
    assert_eq!(back.len(), MOST);
    assert!(said(&back) == said(&entries));
    // 65,537: its bytes all there.
    let mut over = vec![1u8, 0x81, 0x80, 0x04, 0];
    over.extend(std::iter::repeat_n(4u8, MOST + 1));
    over.extend(std::iter::repeat_n(0u8, MOST + 1));
    assert!(refused(&over).contains("counts more than it holds"));
    assert_eq!(MOST, crate::dimension::PIECE, "what a dimension cuts its pieces at");
    assert_eq!(MOST, CHUNK, "what a sandbox's cells are cut at");
}

/// What no writer writes in an elements piece is refused, each for what
/// it is: a count past the bytes that follow, an owner's key past them or
/// not UTF-8, a type or a kind of element there is none of, an owner not
/// among the piece's, names shorter or longer than their lengths, not
/// UTF-8 or cut inside a character, a number of more than 64 bits, bytes
/// after the names.
#[test]
fn elements_pieces_no_writer_writes_are_refused() {
    let cases: [(&[u8], &str); 18] = [
        (&[1], "cut short"),
        (&[1, 3, 0, 4], "counts more than it holds"),
        (&[1, 0, 2, 1], "counts more than it holds"),
        (&[1, 1, 1, 9, b'a', 4, 1, b'x'], "cut short"),
        (&[1, 1, 1, 1, 0xff, 4, 1, b'x'], "not UTF-8"),
        (&[1, 1, 0, 3, 1, b'x'], "unknown type"),
        (&[1, 1, 0, 16, 1, b'x'], "unknown kind"),
        (&[1, 1, 0, 0x84, 1, b'x'], "unknown kind"),
        (&[1, 1, 0, 8, 0, 1, b'x'], "an owner it does not hold"),
        (&[1, 1, 1, 1, b'o', 8, 1, 1, b'x'], "an owner it does not hold"),
        (&[1, 1, 0, 4, 2, b'x'], "cut short"),
        (&[1, 1, 0, 4, 1, b'x', b'y'], "bytes after its last item"),
        (&[1, 1, 0, 4, 1, 0xff], "not UTF-8"),
        (&[1, 2, 0, 4, 4, 1, 1, 0xc3, 0xa9], "cut inside a character"),
        (&[1, 1, 0, 4, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02], "a number too long"),
        (&[1, 1, 0, 4, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01], "cut short"),
        (&[1, 1, 0, 4, 0x81, 0x00, b'x'], "a number too long"),
        (&[1, 0x80, 0x00, 0], "a number too long"),
    ];
    for (bytes, why) in cases {
        let e = refused(bytes);
        assert!(e.contains(why), "{bytes:?}: {e}");
    }
    assert!(refused(&[]).contains("cut short"));
    assert!(refused(&[0]).contains("unknown kind (0)"));
    assert!(refused(&[5, 0, 0]).contains("unknown kind (5)"));
    // (The same piece, whole.)
    assert_eq!(said(&elements_back(&[1, 1, 0, 4, 1, b'x'])), said(&[entry("x", ElementType::Numeric, None, true)]));
}

// ----- edges -----

/// Edges pieces of none, one and many read back as written, every weight
/// bit for bit (1 and -1, both zeros, numbers a half, a single and a
/// double hold, infinities, not-a-numbers of several patterns), ids from
/// 0 to the largest in any order, and are written again to the same
/// bytes; edges of weight 1 alone write no weight.
#[test]
fn edges_pieces_read_back_as_written() {
    let numbers = edge_numbers();
    let mut edges: Vec<(ElementId, ElementId, f64)> = numbers
        .iter()
        .enumerate()
        .map(|(i, &w)| ((i as u32 / 20) * 1000, if i % 3 == 0 { 70_000 - i as u32 } else { i as u32 * 7 }, w))
        .collect();
    edges.push((0, ElementId::MAX, 1.0));
    edges.push((ElementId::MAX, 0, -1.0));
    edges.push((ElementId::MAX, ElementId::MAX, 0.25));
    for n in [0, 1, 2, 5, edges.len()] {
        let piece = pieces::edges(&edges[..n]);
        let back = edges_back(&piece);
        let as_bits =
            |e: &[(ElementId, ElementId, f64)]| e.iter().map(|e| (e.0, e.1, e.2.to_bits())).collect::<Vec<_>>();
        assert_eq!(as_bits(&back), as_bits(&edges[..n]), "{n} edges");
        assert_eq!(pieces::edges(&back), piece, "{n} edges written again");
    }
    // The bytes the format says: of weight 1 alone, parents and children
    // by their differences and nothing else.
    assert_eq!(pieces::edges(&[]), [2, 0, 0]);
    assert_eq!(pieces::edges(&[(9, 3, 1.0), (9, 4, 1.0), (8, 2, 1.0)]), [2, 3, 0, 18, 0, 1, 6, 2, 3]);
    // Ids as they are where their differences are longer: parents from
    // 70,000 to 1 and back (three bytes each, where a difference takes
    // four), the children rising by one as differences still.
    assert_eq!(
        pieces::edges(&[(70_000, 5, 1.0), (1, 6, 1.0), (70_000, 7, 1.0)]),
        [2, 3, 2, 0xf0, 0xa2, 0x04, 1, 0xf0, 0xa2, 0x04, 10, 2, 2]
    );
    let children = pieces::edges(&[(1, 70_000, 1.0), (1, 2, -1.0)]);
    assert_eq!(children, [2, 2, 1 | 4, 2, 0, 0xf0, 0xa2, 0x04, 2, 0, 1]);
    assert_eq!(edges_back(&children), [(1, 70_000, 1.0), (1, 2, -1.0)]);
    // One weight that is not 1: a weight an edge, each in its form.
    let forms = [(1, 1, 1.0), (1, 2, -1.0), (1, 3, 0.5), (1, 4, 16_777_217.0), (1, 5, 0.35), (1, 6, -0.0)];
    let mut want = vec![2u8, 6, 1, 2, 0, 0, 0, 0, 0, 2, 2, 2, 2, 2, 2, 0, 1, 2, 0, 0, 0x3f];
    want.push(4);
    want.extend_from_slice(&16_777_217f64.to_le_bytes());
    want.push(4);
    want.extend_from_slice(&0.35f64.to_le_bytes());
    want.extend_from_slice(&[2, 0, 0, 0x80]);
    assert_eq!(pieces::edges(&forms), want);
    // A single that needs its low byte takes four.
    let single = f64::from(f32::from_bits(0x3f80_0001));
    assert_eq!(pieces::edges(&[(0, 0, single)])[5..], [3, 0x01, 0x00, 0x80, 0x3f]);
    // 65,536 edges, and one more refused.
    let many: Vec<(ElementId, ElementId, f64)> =
        (0..MOST as u32).map(|i| (100_000 + i / 20, i, if i == 77 { 3.0 } else { 1.0 })).collect();
    assert!(edges_back(&pieces::edges(&many)) == many);
    let mut over = vec![2u8, 0x81, 0x80, 0x04, 0];
    over.extend(std::iter::repeat_n(0u8, 2 * (MOST + 1)));
    assert!(refused(&over).contains("counts more than it holds"));
}

/// What no writer writes in an edges piece is refused: a count past its
/// bytes, weights or a weight of an unknown kind, an id below 0 or past
/// the largest, a weight cut, bytes after the last.
#[test]
fn edges_pieces_no_writer_writes_are_refused() {
    let cases: [(&[u8], &str); 14] = [
        (&[2], "cut short"),
        (&[2, 1], "counts more than it holds"),
        (&[2, 2, 0, 0, 0], "cut short"),
        (&[2, 1, 8, 0, 0], "edges of an unknown form"),
        (&[2, 1, 0x81, 0, 0, 0], "edges of an unknown form"),
        (&[2, 1, 2, 0x80, 0x80, 0x80, 0x80, 0x10, 0], "an id out of range"),
        (&[2, 1, 1, 0, 0, 5], "a weight of an unknown kind"),
        (&[2, 1, 1, 0, 0], "cut short"),
        (&[2, 1, 1, 0, 0, 2, 0, 0], "cut short"),
        (&[2, 1, 1, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0], "cut short"),
        (&[2, 1, 0, 1, 0], "an id out of range"),
        (&[2, 1, 0, 0, 0x80, 0x80, 0x80, 0x80, 0x20], "an id out of range"),
        (&[2, 2, 0, 0, 0, 2, 3], "an id out of range"),
        (&[2, 1, 0, 0, 0, 0], "bytes after its last item"),
    ];
    for (bytes, why) in cases {
        let e = refused(bytes);
        assert!(e.contains(why), "{bytes:?}: {e}");
    }
    // (The largest id is read: 2 * (2^32 - 1) as its difference from 0.)
    let most = [2u8, 1, 0, 0xfe, 0xff, 0xff, 0xff, 0x1f, 0];
    assert_eq!(edges_back(&most), [(ElementId::MAX, 0, 1.0)]);
    // (And as it is, where that is shorter: back to 0 after it, the
    // difference is as long again. Alone it is no shorter, and refused.)
    let plain = [2u8, 2, 2, 0xff, 0xff, 0xff, 0xff, 0x0f, 0, 0, 0];
    assert_eq!(pieces::edges(&[(ElementId::MAX, 0, 1.0), (0, 0, 1.0)]), plain);
    assert_eq!(edges_back(&plain), [(ElementId::MAX, 0, 1.0), (0, 0, 1.0)]);
    assert!(refused(&[2u8, 1, 2, 0xff, 0xff, 0xff, 0xff, 0x0f, 0]).contains("ids in another form"));
}

/// An edges piece is never larger than the CBOR frame it replaces (the
/// list of format 13 under its two names): for every weight of the
/// samples (CBOR writes one a half holds in three bytes) with ids of
/// every length in any order, alone, after an edge at the other end of
/// the ids, and all together. (But a weight that is not a number, which
/// no edge has: CBOR writes the plain one in three bytes, a piece every
/// bit of any in nine.)
#[test]
fn an_edges_piece_is_never_larger_than_its_cbor() {
    let ids = [0u32, 1, 23, 24, 63, 64, 255, 256, 8191, 8192, 65_535, 65_536, 1 << 20, 1 << 27, u32::MAX];
    // (The frame of format 13 less its two names: what the list takes.)
    let list = |edges: &Vec<(ElementId, ElementId, f64)>| cbor(edges).len();
    let mut all = Vec::new();
    for &w in edge_numbers().iter().filter(|w| !w.is_nan()) {
        for &p in &ids {
            for &c in &ids {
                for edges in [vec![(p, c, w)], vec![(c, p, 2.0), (p, c, w)], vec![(c, p, 0.125), (p, c, w)]] {
                    let (packed, cbor) = (pieces::edges(&edges).len(), list(&edges));
                    // (The kind, the count and the form: three bytes
                    // where a list's head is one, and its names eighteen.)
                    assert!(packed <= cbor + 2, "{edges:?}: {packed} bytes, CBOR {cbor}");
                    all.push((p, c, w));
                }
            }
        }
    }
    for edges in all.chunks(MOST) {
        let (packed, cbor) = (pieces::edges(edges).len(), list(&edges.to_vec()));
        assert!(packed <= cbor, "{} edges: {packed} bytes, CBOR {cbor}", edges.len());
    }
}

// ----- attribute values -----

/// Values pieces of none, one and many read back as written, numbers bit
/// for bit, and are written again to the same bytes: text alone (empty,
/// of several bytes a character, of 128 bytes), numbers alone in every
/// form the logs' cell frame packs them (whole, hundredths, singles,
/// doubles, a negative zero, not a number), text and numbers together;
/// ids rising by one, with gaps, falling, 0 and the largest; attributes 0
/// and the largest.
#[test]
fn values_pieces_read_back_as_written() {
    let text = |t: &str| AttrValue::Text(t.to_string());
    let texts: Vec<(ElementId, AttrValue)> =
        vec![(0, text("")), (1, text("Caption")), (2, text("\u{e9}\u{20ac}")), (900, text(&"z".repeat(128)))];
    let whole: Vec<(ElementId, AttrValue)> = (0..300).map(|i| (i * 3, AttrValue::Number(f64::from(i % 12)))).collect();
    let cents: Vec<(ElementId, AttrValue)> =
        (0..300).map(|i| (i, AttrValue::Number(f64::from(i * 37 % 10_000) / 100.0))).collect();
    let singles: Vec<(ElementId, AttrValue)> = vec![(5, AttrValue::Number(-0.0)), (6, AttrValue::Number(0.375))];
    let doubles: Vec<(ElementId, AttrValue)> =
        edge_numbers().into_iter().enumerate().map(|(i, n)| (i as u32 * 2, AttrValue::Number(n))).collect();
    let mixed: Vec<(ElementId, AttrValue)> = vec![
        (7, AttrValue::Number(-0.0)),
        (3, text("three")),
        (ElementId::MAX, AttrValue::Number(f64::NAN)),
        (0, text("")),
    ];
    let falling: Vec<(ElementId, AttrValue)> = (0..50).rev().map(|i| (i * 1000, text(&format!("t{i}")))).collect();
    for (what, values) in [
        ("texts", &texts),
        ("whole", &whole),
        ("cents", &cents),
        ("singles", &singles),
        ("doubles", &doubles),
        ("mixed", &mixed),
        ("falling", &falling),
    ] {
        for n in [0, 1, 2, values.len()] {
            for attribute in [0u32, 1, 200, u32::MAX] {
                let piece = pieces::attr_values(attribute, &values[..n]);
                let (a, back) = values_back(&piece);
                assert_eq!(a, attribute);
                assert_eq!(bits(&back), bits(&values[..n]), "{what} {n}");
                assert_eq!(pieces::attr_values(a, &back), piece, "{what} {n} written again");
            }
        }
    }
    // The bytes the format says. Text: the kind, the attribute, the
    // count, 0, the ids by their differences, the lengths, the texts.
    let mut want = vec![3u8, 2, 2, 0, 2, 2, 1, 2, b'a'];
    want.extend_from_slice("\u{e9}".as_bytes());
    assert_eq!(pieces::attr_values(2, &[(1, text("a")), (2, text("\u{e9}"))]), want);
    // Numbers: 1 and a cell frame of cells of no coordinates (format 1,
    // two cells, arity 0 + 1, values scaled by 10^0: 5 and -3).
    assert_eq!(
        pieces::attr_values(0, &[(4, AttrValue::Number(5.0)), (6, AttrValue::Number(-3.0))]),
        [3, 0, 2, 1, 8, 4, 1, 2, 1, 3, 0, 10, 5]
    );
    assert_eq!(pieces::attr_values(7, &[]), [3, 7, 0, 0]);
    // Hundredths take a byte or two each, not eight: 300 of them.
    assert!(pieces::attr_values(0, &cents).len() < 300 * 4, "{}", pieces::attr_values(0, &cents).len());
    // 65,536 values, and one more refused.
    let many: Vec<(ElementId, AttrValue)> = (0..MOST as u32).map(|i| (i, text(&format!("v{i}")))).collect();
    assert!(values_back(&pieces::attr_values(1, &many)).1 == many);
    let many: Vec<(ElementId, AttrValue)> =
        (0..MOST as u32).map(|i| (i, AttrValue::Number(f64::from(i) * 0.5))).collect();
    assert!(values_back(&pieces::attr_values(1, &many)).1 == many);
    let mut over = vec![3u8, 0, 0x81, 0x80, 0x04, 0];
    over.extend(std::iter::repeat_n(2u8, MOST + 1));
    over.extend(std::iter::repeat_n(0u8, MOST + 1));
    assert!(refused(&over).contains("counts more than it holds"));
}

/// What no writer writes in a values piece is refused: an attribute past
/// the largest, a count past its bytes, values of an unknown kind, an id
/// out of range, texts shorter or longer than their lengths, a cell
/// frame of other cells than the ids (more, fewer, with coordinates, cut,
/// of an unknown format, counting more than a piece holds).
#[test]
fn values_pieces_no_writer_writes_are_refused() {
    let cases: [(&[u8], &str); 15] = [
        (&[3], "cut short"),
        (&[3, 0x80, 0x80, 0x80, 0x80, 0x10, 0, 0], "an attribute out of range"),
        (&[3, 0, 2, 0], "counts more than it holds"),
        (&[3, 0, 1, 2, 0, 0], "values of an unknown kind"),
        (&[3, 0, 1, 0, 1, 0], "an id out of range"),
        (&[3, 0, 1, 0, 0, 2, b'a'], "cut short"),
        (&[3, 0, 1, 0, 0, 1, b'a', b'b'], "bytes after its last item"),
        (&[3, 0, 1, 0, 0, 1, 0xff], "not UTF-8"),
        (&[3, 0, 1, 1, 0], "cell frame truncated"),
        (&[3, 0, 1, 1, 0, 1, 2, 1, 3, 0, 2, 4], "other values than its ids"),
        (&[3, 0, 2, 1, 0, 2, 1, 1, 1, 3, 0, 2], "other values than its ids"),
        (&[3, 0, 1, 1, 0, 1, 1, 2, 3, 0, 9, 2], "other values than its ids"),
        (&[3, 0, 1, 1, 0, 1, 1, 1, 1, 0, 0, 0], "cell frame truncated"),
        (&[3, 0, 1, 1, 0, 9, 1, 1, 3, 0, 2], "unknown format"),
        (&[3, 0, 1, 1, 0, 1, 0x81, 0x80, 0x04, 1, 3, 0, 2], "more cells than a piece holds"),
    ];
    for (bytes, why) in cases {
        let e = refused(bytes);
        assert!(e.contains(why), "{bytes:?}: {e}");
    }
    // (The same piece, whole: one number, 1.)
    assert_eq!(bits(&values_back(&[3, 0, 1, 1, 0, 1, 1, 1, 3, 0, 2]).1), bits(&[(0, AttrValue::Number(1.0))]));
}

// ----- sandbox cells -----

/// A sandbox's cells of a cube are written as cell frames after the
/// cube's name: none for no cells, one for each class of them there is
/// (numbers a single holds, other numbers, texts, in that order, each
/// packed as it is alone: a text among numbers does not make each number
/// nine bytes, nor a number no single holds each eight), read back cell
/// for cell and bit for bit; coordinates of any count, a cube's name of
/// any text.
#[test]
fn sandbox_cells_pieces_read_back_as_written() {
    let number = |coords: &[ElementId], n: f64| CellWrite { coords: coords.to_vec(), value: CellValue::Number(n) };
    let text =
        |coords: &[ElementId], t: &str| CellWrite { coords: coords.to_vec(), value: CellValue::String(t.into()) };
    assert!(cell_pieces("Cube", &[]).is_empty());
    let single = |n: &f64| f64::from(*n as f32).to_bits() == n.to_bits();
    let numbers: Vec<CellWrite> =
        edge_numbers().into_iter().filter(single).enumerate().map(|(i, n)| number(&[i as u32, 3], n)).collect();
    let doubles: Vec<CellWrite> =
        edge_numbers().into_iter().filter(|n| !single(n)).enumerate().map(|(i, n)| number(&[i as u32, 3], n)).collect();
    assert!(numbers.len() > 100 && doubles.len() > 100);
    let texts = vec![text(&[1, 2], ""), text(&[ElementId::MAX, 0], "\u{e9}\u{1f600}"), text(&[5, 5], &"t".repeat(300))];
    let small: Vec<CellWrite> = (0..500u32).map(|i| number(&[i % 12, i / 12, 7], f64::from(i % 40))).collect();
    let ragged = vec![number(&[], 1.5), number(&[1], -0.0), number(&[1, 2, 3, 4, 5, 6, 7, 8, 9], 2.0)];
    for (what, cells) in
        [("numbers", &numbers), ("doubles", &doubles), ("texts", &texts), ("small", &small), ("ragged", &ragged)]
    {
        for cube in ["", "Cube", "Plan \u{e9} 2026", &"c".repeat(200)] {
            for n in [1, 2, cells.len()] {
                let out = cell_pieces(cube, &cells[..n]);
                assert_eq!(out.len(), 1, "{what}");
                let (name, back) = cells_back(&out[0]);
                assert_eq!(name, cube);
                assert_eq!(cell_bits(&back), cell_bits(&cells[..n]), "{what} {n}");
                assert_eq!(cell_pieces(&name, &back), out, "{what} {n} written again");
            }
        }
    }
    // Numbers and texts in any order: a piece for each class, the
    // classes in their order, the cells of each in theirs.
    let mut both = small.clone();
    both.insert(0, text(&[9, 9, 9], "first"));
    both.insert(100, number(&[6, 6, 6], 0.1));
    both.insert(250, text(&[8, 8, 8], "middle"));
    both.push(number(&[5, 5, 5], 1.0 / 3.0));
    both.push(text(&[7, 7, 7], "last"));
    let out = cell_pieces("Cube", &both);
    assert_eq!(out.len(), 3);
    let (numbers_back, doubles_back, texts_back) =
        (cells_back(&out[0]).1, cells_back(&out[1]).1, cells_back(&out[2]).1);
    assert_eq!(cell_bits(&numbers_back), cell_bits(&small));
    assert_eq!(cell_bits(&doubles_back), cell_bits(&[number(&[6, 6, 6], 0.1), number(&[5, 5, 5], 1.0 / 3.0)]));
    assert_eq!(
        cell_bits(&texts_back),
        cell_bits(&[text(&[9, 9, 9], "first"), text(&[8, 8, 8], "middle"), text(&[7, 7, 7], "last")])
    );
    // (Two classes: two pieces.)
    assert_eq!(cell_pieces("Cube", &both[..50]).len(), 2);
    assert_eq!(out[0], cell_pieces("Cube", &small)[0], "the numbers as without the texts");
    assert!(out[0].len() < small.len() * 5, "{} bytes for {} whole numbers", out[0].len(), small.len());
    // The bytes the format says: the kind, the cube's name, a cell frame.
    assert_eq!(cell_pieces("Cu", &[number(&[4, 300], 2.0)])[0], [4, 2, b'C', b'u', 1, 1, 3, 3, 0, 4, 0xac, 0x02, 4]);
    // 65,536 cells, and a frame that counts one more refused before its
    // cells are looked at.
    let many: Vec<CellWrite> = (0..MOST as u32).map(|i| number(&[i, 1], f64::from(i) + 0.25)).collect();
    let out = cell_pieces("Cube", &many);
    assert!(cells_back(&out[0]).1 == many);
    let mut over = vec![4u8, 0, 1, 0x81, 0x80, 0x04, 1, 2];
    over.extend(std::iter::repeat_n(0u8, 4 * (MOST + 1)));
    assert!(refused(&over).contains("more cells than a piece holds"));
    // What no writer writes: no name, a name past the bytes or not
    // UTF-8, no frame, a frame of an unknown format, cut, or with bytes
    // after its cells.
    let cases: [(&[u8], &str); 8] = [
        (&[4], "cut short"),
        (&[4, 3, b'C'], "cut short"),
        (&[4, 1, 0xff, 1, 0, 1, 1], "not UTF-8"),
        (&[4, 1, b'C'], "cell frame truncated"),
        (&[4, 1, b'C', 2, 0, 1, 1], "unknown format"),
        (&[4, 1, b'C', 1, 1, 2, 1, 5], "cell frame truncated"),
        (&[4, 1, b'C', 1, 1, 2, 3, 0, 5, 2, 0], "bytes after its last cell"),
        (&[4, 1, b'C', 1], "cell frame truncated"),
    ];
    for (bytes, why) in cases {
        let e = refused(bytes);
        assert!(e.contains(why), "{bytes:?}: {e}");
    }
}

/// A sandbox's cells as packed frames are never larger than the CBOR
/// frame of pairs they replace, but for the heads of a second and a
/// third frame where the cells are of two or three classes (a frame's
/// head, the kind, the cube's name and the cell frame's head: 16 bytes
/// and the name): numbers of every sample, text, and all in one chunk,
/// with coordinates of every length.
#[test]
fn sandbox_cells_pieces_are_never_larger_than_their_cbor() {
    let ids = [0u32, 23, 24, 255, 256, 65_535, 65_536, u32::MAX];
    let numbers = edge_numbers();
    let mut cells: Vec<CellWrite> = Vec::new();
    for (i, &n) in numbers.iter().enumerate() {
        let coords = vec![ids[i % 8], ids[(i / 8) % 8], ids[(i / 64) % 8]];
        cells.push(CellWrite { coords, value: CellValue::Number(n) });
    }
    let texts: Vec<CellWrite> = (0..40u32)
        .map(|i| CellWrite {
            coords: vec![i, ids[i as usize % 8]],
            value: CellValue::String("t".repeat(i as usize * 7)),
        })
        .collect();
    let whole: Vec<CellWrite> = (0..3000u32)
        .map(|i| CellWrite { coords: vec![i % 12, i / 12], value: CellValue::Number(f64::from(i % 9)) })
        .collect();
    let mut both = whole.clone();
    both.extend(texts.iter().cloned());
    for (what, cells) in [("numbers", &cells), ("texts", &texts), ("whole", &whole), ("both", &both)] {
        for n in [1, 2, 9, 30, 200, cells.len()] {
            let n = n.min(cells.len());
            let out = cell_pieces("Cube", &cells[..n]);
            let packed: usize = out.iter().map(Vec::len).sum();
            let heads = (out.len() - 1) * (16 + "Cube".len());
            // (As format 13 wrote them: a catalog frame of the cube's
            // name and the list of pairs.)
            let cbor = cbor(&ciborium::Value::Map(vec![(
                ciborium::Value::Text("SandboxCells".into()),
                ciborium::Value::serialized(&("Cube", crate::ops::pairs(&cells[..n]))).unwrap(),
            )]))
            .len();
            // (Each frame has a head of nine bytes, the one of format
            // 13 too.)
            assert!(packed + 9 * out.len() <= cbor + 9 + heads, "{what} {n}: {packed} bytes, CBOR {cbor}");
            if n == cells.len() {
                assert!(packed + 9 * out.len() <= cbor + 9, "{what} {n}: {packed} bytes, CBOR {cbor}");
            }
        }
    }
}

// ----- every piece cut and changed -----

/// A piece of each kind (and of each form of its values).
fn samples() -> Vec<Vec<u8>> {
    let text = |t: &str| AttrValue::Text(t.to_string());
    let mut out = vec![
        pieces::elements(&[
            entry("One", ElementType::Numeric, None, true),
            entry("T\u{e9}xt", ElementType::String, None, false),
            entry("All", ElementType::Consolidated, Some("pieces owner a"), true),
            entry("Sub", ElementType::Consolidated, Some("pieces owner b"), true),
        ]),
        pieces::edges(&[(2, 0, 1.0), (2, 1, 1.0), (3, 0, 1.0)]),
        pieces::edges(&[(2, 0, 1.0), (2, 1, -1.0), (3, 0, 0.5), (3, 1, 16_777_217.0), (300, 70_000, 0.35)]),
        pieces::attr_values(1, &[(0, text("a")), (1, text("\u{e9}\u{20ac}")), (70_000, text(""))]),
        pieces::attr_values(0, &[(0, AttrValue::Number(1.25)), (3, AttrValue::Number(-0.0))]),
        pieces::attr_values(2, &[(0, AttrValue::Number(0.1)), (3, text("both"))]),
    ];
    let cells = [
        CellWrite { coords: vec![1, 2], value: CellValue::Number(3.5) },
        CellWrite { coords: vec![300, 2], value: CellValue::String("kept".into()) },
        CellWrite { coords: vec![1, 70_000], value: CellValue::Number(0.1) },
    ];
    out.extend(cell_pieces("Plan", &cells));
    assert_eq!(out.len(), 9);
    out
}

/// What a piece reads as, to compare two readings by.
fn reading(buf: &[u8]) -> Result<String> {
    Ok(match pieces::decode(buf)? {
        Packed::Dimension(DimensionPiece::Elements(e)) => format!("{:?}", said(&e)),
        Packed::Dimension(DimensionPiece::Edges(e)) => {
            format!("{:?}", e.iter().map(|e| (e.0, e.1, e.2.to_bits())).collect::<Vec<_>>())
        }
        Packed::Dimension(DimensionPiece::AttrValues(a, v)) => format!("{a} {:?}", bits(&v)),
        Packed::SandboxCells(cube, cells) => format!("{cube} {:?}", cell_bits(&cells)),
        _ => panic!("no packed piece"),
    })
}

/// The piece the writers make of what `buf` reads as (`None`: refused).
fn written_again(buf: &[u8]) -> Option<Vec<u8>> {
    Some(match pieces::decode(buf).ok()? {
        Packed::Dimension(DimensionPiece::Elements(e)) => pieces::elements(&e),
        Packed::Dimension(DimensionPiece::Edges(e)) => pieces::edges(&e),
        Packed::Dimension(DimensionPiece::AttrValues(a, v)) => pieces::attr_values(a, &v),
        Packed::SandboxCells(cube, cells) => {
            let out = cell_pieces(&cube, &cells);
            // (Cells of several classes, or none: no one piece.)
            match out.len() {
                1 => out.into_iter().next().unwrap(),
                _ => out.concat(),
            }
        }
        _ => panic!("no packed piece"),
    })
}

/// Every piece cut at every byte is refused (each part of it is there in
/// a piece: none is read with a default), and with any bit of any byte
/// changed, or any byte put in or taken out, is refused or read as some
/// piece: never a panic, never the piece it was, and never a piece the
/// writers would write otherwise (what is read, written again, is the
/// bytes it was read from: two pieces that read the same are the same
/// bytes). Every byte is given every value as well.
#[test]
fn every_piece_cut_or_changed_anywhere_is_refused_or_read() {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut wrongs = Vec::new();
    for (s, piece) in samples().iter().enumerate() {
        let whole = reading(piece).unwrap();
        for cut in 0..piece.len() {
            if pieces::decode(&piece[..cut]).is_ok() {
                wrongs.push(format!("piece {s} cut at {cut} is read"));
            }
        }
        let mut changed: Vec<Vec<u8>> = Vec::new();
        for at in 0..piece.len() {
            for bit in 0..8 {
                let mut b = piece.clone();
                b[at] ^= 1 << bit;
                changed.push(b);
            }
            let mut b = piece.clone();
            b.remove(at);
            changed.push(b);
            for put in [0u8, 1, 0x80, 0xff] {
                let mut b = piece.clone();
                b.insert(at, put);
                changed.push(b);
            }
            for value in 0..=255u8 {
                let mut b = piece.clone();
                b[at] = value;
                if value != piece[at] {
                    changed.push(b);
                }
            }
        }
        assert_eq!(written_again(piece).as_ref(), Some(piece), "piece {s}");
        for b in changed {
            match std::panic::catch_unwind(|| (reading(&b), written_again(&b))) {
                Err(_) => wrongs.push(format!("piece {s} as {b:?}: a panic")),
                Ok((Ok(read), _)) if read == whole => wrongs.push(format!("piece {s} as {b:?} reads as it did")),
                Ok((Ok(_), again)) if again.as_ref() != Some(&b) => {
                    wrongs.push(format!("piece {s} as {b:?} is read, and written again as {again:?}"))
                }
                _ => {}
            }
        }
    }
    std::panic::set_hook(hook);
    assert!(wrongs.is_empty(), "{}: {:#?}", wrongs.len(), &wrongs[..wrongs.len().min(20)]);
}

// ----- only as the writers write it -----

/// A piece that reads as what a writer's piece reads as, but is other
/// bytes, is refused, each for what it is. In a cell frame (a sandbox's
/// cells, values that are not all text): a number written longer than it
/// needs (a count, an arity, an id, a scaled value, a text's length) or
/// with bits past 64; the arity said for each cell where the cells have
/// one, or once for no cells; numbers each with its kind where none is
/// text; numbers in eight bytes that four hold, in four or eight that
/// scaled take fewer, scaled by a larger power than they need, or as a
/// multiple past what the writer scales. Elements: an owner twice, one
/// no element names, owners out of the order they are first named in, an
/// owner not written as a key is. Edges: weights said where each is 1, a
/// weight under a longer tag than holds it, ids as they are where their
/// differences are no longer (or the other way about). Values: texts as
/// a cell frame, cells of no coordinates with an arity each. A sandbox's
/// cells: none, or of two classes in a piece. (Each was read.)
#[test]
fn a_piece_written_otherwise_than_the_writers_write_it_is_refused() {
    let number = |coords: &[ElementId], n: f64| CellWrite { coords: coords.to_vec(), value: CellValue::Number(n) };
    let text = |t: &str| AttrValue::Text(t.to_string());
    // The writer's pieces these are other forms of.
    let cu = cell_pieces("Cu", &[number(&[4, 5], 2.5)]).remove(0);
    assert_eq!(cu, [4, 2, b'C', b'u', 1, 1, 3, 3, 1, 4, 5, 50]);
    assert_eq!(cell_pieces("C", &[number(&[5], 1.0)])[0], [4, 1, b'C', 1, 1, 2, 3, 0, 5, 2]);
    assert_eq!(pieces::attr_values(0, &[(0, AttrValue::Number(1.0))]), [3, 0, 1, 1, 0, 1, 1, 1, 3, 0, 2]);
    assert_eq!(pieces::edges(&[(0, 0, 1.0)]), [2, 1, 0, 0, 0]);
    assert_eq!(pieces::edges(&[(0, 0, 0.5)]), [2, 1, 1, 0, 0, 2, 0, 0, 0x3f]);
    let owned = pieces::elements(&[entry("x", ElementType::Consolidated, Some("a"), true)]);
    assert_eq!(owned, [1, 1, 1, 1, b'a', 0x0e, 0, 1, b'x']);
    let long = "a number too long";
    let form = "values in another form than the writer takes";
    let mut cases: Vec<(Vec<u8>, &str)> = vec![
        // A cell frame's numbers, longer than they need.
        (vec![4, 2, b'C', b'u', 1, 1, 3, 3, 1, 0x84, 0x00, 5, 50], long),
        (vec![4, 2, b'C', b'u', 1, 1, 0x83, 0x00, 3, 1, 4, 5, 50], long),
        (vec![4, 2, b'C', b'u', 1, 0x81, 0x00, 3, 3, 1, 4, 5, 50], long),
        (
            vec![4, 2, b'C', b'u', 1, 1, 3, 3, 1, 0x84, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x7e, 5, 50],
            long,
        ),
        (vec![4, 1, b'C', 1, 1, 2, 3, 0, 0x85, 0x00, 2], long),
        (vec![4, 1, b'C', 1, 1, 0x82, 0x00, 3, 0, 5, 2], long),
        (vec![4, 1, b'C', 1, 1, 2, 3, 0, 5, 0x82, 0x00], long),
        (vec![3, 0, 1, 1, 0, 1, 1, 1, 3, 0, 0x82, 0x00], long),
        (vec![4, 1, b'C', 1, 1, 2, 0, 5, 1, 0x81, 0x00, b't'], long),
        // The arity: for each cell where they have one, once for none.
        (vec![4, 1, b'C', 1, 1, 0, 3, 0, 1, 5, 2], "arity said otherwise"),
        (vec![4, 1, b'C', 1, 2, 0, 3, 0, 1, 5, 1, 6, 2, 4], "arity said otherwise"),
        (vec![4, 1, b'C', 1, 0, 1, 2], "arity said otherwise"),
        (vec![3, 0, 2, 1, 0, 2, 1, 2, 0, 3, 0, 0, 0, 2, 4], "arity said otherwise"),
        // The values' form: 1 scaled by 10^10, by 10, with its kind, as
        // a double, as a single.
        (vec![4, 0, 1, 1, 1, 3, 10, 0x80, 0x90, 0xdf, 0xc0, 0x4a], form),
        (vec![4, 1, b'C', 1, 1, 2, 3, 1, 5, 20], form),
        (vec![4, 1, b'C', 1, 1, 2, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0xf0, 0x3f], form),
        (vec![4, 1, b'C', 1, 1, 2, 1, 5, 0, 0, 0, 0, 0, 0, 0xf0, 0x3f], form),
        (vec![4, 1, b'C', 1, 1, 2, 2, 5, 0, 0, 0x80, 0x3f], form),
        // Elements' owners.
        (vec![1, 1, 2, 1, b'a', 1, b'a', 0x0e, 1, 1, b'x'], "an owner twice"),
        (vec![1, 1, 1, 1, b'a', 4, 1, b'x'], "an owner no element names"),
        (vec![1, 1, 2, 1, b'a', 1, b'b', 0x0e, 0, 1, b'x'], "an owner no element names"),
        (vec![1, 2, 2, 1, b'a', 1, b'b', 0x0e, 0x0e, 1, 0, 1, 1, b'x', b'y'], "out of the order"),
        (vec![1, 1, 1, 5, b'B', b'i', b'g', b' ', b'O', 0x0e, 0, 1, b'x'], "not written as a key is"),
        (vec![1, 1, 1, 1, b'A', 0x0e, 0, 1, b'x'], "not written as a key is"),
        // Edges: the weights, the ids.
        (vec![2, 1, 1, 0, 0, 0], "weights where each is 1"),
        (vec![2, 0, 1], "weights where each is 1"),
        (vec![2, 1, 1, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0xf0, 0x3f], "a weight in another form"),
        (vec![2, 1, 1, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0xe0, 0x3f], "a weight in another form"),
        (vec![2, 1, 1, 0, 0, 3, 0, 0, 0, 0x3f], "a weight in another form"),
        (vec![2, 1, 1, 0, 0, 2, 0, 0x80, 0x3f], "a weight in another form"),
        (vec![2, 1, 1, 0, 0, 3, 0, 0, 0x80, 0xbf], "a weight in another form"),
        (vec![2, 1, 1, 0, 0, 2, 0, 0xc0, 0x7f], "a weight in another form"),
        (vec![2, 1, 2, 0, 0], "ids in another form"),
        (vec![2, 1, 4, 0, 0], "ids in another form"),
        (vec![2, 2, 0, 0xfe, 0xff, 0xff, 0xff, 0x1f, 0xfd, 0xff, 0xff, 0xff, 0x1f, 0, 0], "ids in another form"),
        // Values: texts as a cell frame; a sandbox's cells: none.
        (vec![3, 0, 1, 1, 0, 1, 1, 1, 0, 1, 1, b'a'], "texts as a cell frame"),
        (vec![3, 0, 0, 1, 1, 0, 0, 2], "texts as a cell frame"),
        (vec![4, 1, b'C', 1, 0, 0, 2], "holds no cell"),
    ];
    // A scaled value past what the writer scales: 2^53 + 1.
    let mut past = vec![4, 1, b'C', 1, 1, 2, 3, 0, 5];
    let mut z = (1u64 << 54) + 2;
    while z >= 0x80 {
        past.push(z as u8 | 0x80);
        z >>= 7;
    }
    past.push(z as u8);
    cases.push((past, "not the multiple of its number"));
    // A single's signalling not-a-number: it reads as a quiet one, which
    // is written as other bytes.
    cases.push((vec![4, 1, b'C', 1, 1, 2, 2, 5, 1, 0, 0x80, 0x7f], "a single that reads as another"));
    // A sandbox's cells of two classes in a piece (as one frame).
    for cells in [
        vec![number(&[1], 0.5), number(&[2], 0.1)],
        vec![number(&[1], 0.5), CellWrite { coords: vec![2], value: CellValue::String("t".into()) }],
    ] {
        let mut piece = vec![4, 1, b'C'];
        piece.extend(crate::ops::cell_frame::encode(&cells));
        cases.push((piece, "cells of two classes"));
    }
    for (bytes, why) in &cases {
        let e = refused(bytes);
        assert!(e.contains(why), "{bytes:?}: {e}");
    }
    // Read, for the writers write them so: an owned element that is not
    // a consolidation, a cube of no name, values of numbers and text, a
    // sandbox's texts.
    for piece in [
        pieces::elements(&[entry("x", ElementType::Numeric, Some("a"), false)]),
        cell_pieces("", &[number(&[], 0.1)]).remove(0),
        pieces::attr_values(0, &[(0, text("a")), (1, AttrValue::Number(0.5))]),
        cell_pieces("C", &[CellWrite { coords: vec![2], value: CellValue::String("t".into()) }]).remove(0),
        cu,
        owned,
    ] {
        assert_eq!(written_again(&piece), Some(piece));
    }
}

/// An owner's name is kept for the life of the process only when its
/// piece is whole and as a writer writes it: a piece refused for its
/// owners, its heads or its names leaves the names of none. (They were
/// kept as they were read, before the rest of the piece was looked at.)
#[test]
fn a_refused_elements_piece_keeps_no_owner_s_name() {
    let kept = crate::name::owner_is_kept;
    let pieces: [&[u8]; 4] = [
        // An owner no element names.
        &[1, 1, 1, 4, b'q', b'z', b'u', b'1', 4, 1, b'x'],
        // A name that is not UTF-8.
        &[1, 1, 1, 4, b'q', b'z', b'u', b'2', 0x0e, 0, 1, 0xff],
        // Bytes after the names.
        &[1, 1, 1, 4, b'q', b'z', b'u', b'3', 0x0e, 0, 1, b'x', b'y'],
        // Cut inside a name.
        &[1, 1, 1, 4, b'q', b'z', b'u', b'4', 0x0e, 0, 2, b'x'],
    ];
    for (i, piece) in pieces.into_iter().enumerate() {
        refused(piece);
        assert!(!kept(&format!("qzu{}", i + 1)), "piece {i}");
    }
    elements_back(&[1, 1, 1, 4, b'q', b'z', b'u', b'5', 0x0e, 0, 1, b'x']);
    assert!(kept("qzu5"));
}

// ----- ids past the elements -----

/// An edge whose parent or child, and a value whose element, is past the
/// dimension's elements is refused (the first id past them, and one far
/// past), and no room is made for it; the last element's id is read. (A
/// child of id 20,000,000 in a piece of eight bytes was read, and four
/// bytes kept for every id up to it: 81 MB.)
#[test]
fn ids_past_a_dimension_s_elements_are_refused_and_take_no_room() {
    let h = model();
    let frames = frames_of(&image_of_header(&h));
    let place = |name: &str| frames.iter().position(|(k, b)| frame_piece(*k, b) == name).unwrap();
    let (edges, values) = (place("Edges"), place("AttrValues"));
    let with = |at: usize, piece: Vec<u8>| {
        let mut f = frames.clone();
        f[at] = (PACKED, piece);
        image_of(&f)
    };
    // (Six elements: ids 0 to 5.)
    assert_eq!(h.dimensions[0].id_capacity(), 6);
    let text = AttrValue::Text("Caption".into());
    let past: [(usize, Vec<u8>, u32); 6] = [
        (edges, pieces::edges(&[(4, 20_000_000, 1.0)]), 20_000_000),
        (edges, pieces::edges(&[(4, 6, 1.0)]), 6),
        (edges, pieces::edges(&[(6, 0, 1.0)]), 6),
        (edges, pieces::edges(&[(ElementId::MAX, 0, 1.0), (0, 0, 1.0)]), ElementId::MAX),
        (values, pieces::attr_values(0, &[(6, text.clone())]), 6),
        (values, pieces::attr_values(0, &[(ElementId::MAX, AttrValue::Number(1.0))]), ElementId::MAX),
    ];
    let whole = image_of(&frames);
    let (read, room) = crate::test_alloc::peak_of(|| decode(&whole[..]).is_ok());
    assert!(read);
    for (at, piece, id) in past {
        let image = with(at, piece);
        let (e, peak) = crate::test_alloc::peak_of(|| decode(&image[..]).err().map(|e| e.to_string()));
        let e = e.unwrap_or_else(|| panic!("id {id} read"));
        assert!(e.contains(&format!("bad element id {id}")), "{e}");
        assert!(peak <= room + 4096, "id {id}: {peak} bytes held, {room} for the image as written");
    }
    for (at, piece) in [
        (edges, pieces::edges(&[(4, 5, 1.0)])),
        (edges, pieces::edges(&[(5, 0, 1.0)])),
        (values, pieces::attr_values(0, &[(5, text)])),
    ] {
        decode(&with(at, piece)[..]).unwrap();
    }
}

// ----- the room a piece takes while it is read -----

/// Reading a values piece of numbers holds the values and nothing beside
/// them (32 bytes a value: no list of the cell frame's cells, which was
/// 48 more, 5.2 MB at once for 65,536 values where format 13's CBOR
/// frame took 3.1 MB), and no piece takes more room to read than the
/// CBOR frame of format 13 it replaces took: elements, edges, values of
/// text and of numbers, a sandbox's cells.
#[test]
fn a_piece_takes_no_more_room_to_read_than_its_cbor_did() {
    let n = MOST as u32;
    let read = |piece: &[u8]| crate::test_alloc::peak_of(|| pieces::decode(piece).map(|_| ()).unwrap()).1;
    let was = |was: Was| {
        let old = cbor(&was);
        drop(was);
        crate::test_alloc::peak_of(|| drop(ciborium::from_reader::<Was, _>(&old[..]).unwrap())).1
    };
    let cents: Vec<(u32, AttrValue)> =
        (0..n).map(|i| (i, AttrValue::Number(f64::from(i * 37 % 100_000) / 100.0))).collect();
    let piece = pieces::attr_values(2, &cents);
    let (now, before) = (read(&piece), was(Was::Dimension(WasDimension::AttrValues(2, cents))));
    println!("ROOM\tvalues of numbers\t{before}\t{now}");
    assert!(now <= MOST * 32 + 1024, "values of numbers: {now} bytes");
    assert!(now <= before, "values of numbers: {now} bytes, {before} as CBOR");
    let texts: Vec<(u32, AttrValue)> = (0..n).map(|i| (i, AttrValue::Text(format!("Widget, blue, {i}")))).collect();
    let piece = pieces::attr_values(2, &texts);
    let (now, before) = (read(&piece), was(Was::Dimension(WasDimension::AttrValues(2, texts))));
    println!("ROOM\tvalues of text\t{before}\t{now}");
    assert!(now <= before, "values of text: {now} bytes, {before} as CBOR");
    let owner = Owner::of(&NameKey::new("Product"));
    let entries: Vec<ElementEntry> = (0..n)
        .map(|i| ElementEntry {
            name: Arc::from(format!("Widget {i:06}")),
            etype: if i % 20 == 19 { ElementType::Consolidated } else { ElementType::Numeric },
            hierarchy: if i % 20 == 19 { owner } else { None },
            alive: true,
        })
        .collect();
    let piece = pieces::elements(&entries);
    let (now, before) = (read(&piece), was(Was::Dimension(WasDimension::Elements(entries))));
    println!("ROOM\telements\t{before}\t{now}");
    assert!(now <= before, "elements: {now} bytes, {before} as CBOR");
    let edges: Vec<(u32, u32, f64)> =
        (0..n).map(|i| (70_000 + i / 20, i, if i % 31 == 0 { 0.35 } else { 1.0 })).collect();
    let piece = pieces::edges(&edges);
    let (now, before) = (read(&piece), was(Was::Dimension(WasDimension::Edges(edges))));
    println!("ROOM\tedges\t{before}\t{now}");
    assert!(now <= before, "edges: {now} bytes, {before} as CBOR");
    let cells: Vec<CellWrite> = (0..n)
        .map(|i| CellWrite { coords: vec![i % 12, i / 12, 3], value: CellValue::Number(f64::from(i % 1000) / 100.0) })
        .collect();
    let piece = cell_pieces("Sales plan", &cells).remove(0);
    let (now, before) = (read(&piece), was(Was::SandboxCells("Sales plan".into(), crate::ops::pairs(&cells))));
    println!("ROOM\ta sandbox's cells\t{before}\t{now}");
    assert!(now <= before, "a sandbox's cells: {now} bytes, {before} as CBOR");
}

// ----- in an image -----

/// A dimension that has every packed piece, and a sandbox with cells.
fn model() -> CheckpointData {
    let name = "Packed";
    let mut d = Dimension::new(name).unwrap();
    for e in ["North", "South", "East \u{e9}"] {
        d.add_element(name, e, ElementType::Numeric).unwrap();
    }
    d.add_element(name, "Remark", ElementType::String).unwrap();
    d.add_element(name, "All", ElementType::Consolidated).unwrap();
    for (e, w) in [("North", 1.0), ("South", -1.0), ("East \u{e9}", 0.35)] {
        d.add_edge(name, "All", e, w).unwrap();
    }
    d.add_hierarchy("Other").unwrap();
    d.add_element("Other", "Some", ElementType::Consolidated).unwrap();
    d.add_element("Other", "North", ElementType::Numeric).unwrap();
    d.add_edge("Other", "Some", "North", 1.0).unwrap();
    d.add_attribute("Caption", AttributeKind::Alias).unwrap();
    d.add_attribute("Rate", AttributeKind::Numeric).unwrap();
    for (i, e) in ["North", "South"].into_iter().enumerate() {
        let id = d.lookup(name, e).unwrap();
        d.set_attribute(id, "Caption", Some(AttrValue::Text(format!("Caption of {e}"))), false).unwrap();
        d.set_attribute(id, "Rate", Some(AttrValue::Number(i as f64 - 0.25)), false).unwrap();
    }
    let mut h = bare_header(&[]);
    h.dimensions.push(Arc::new(d));
    let mut sandbox = crate::sandbox::Sandbox::new("ana", "Box");
    sandbox.write_kept(
        "Cube",
        vec![
            CellWrite { coords: vec![0, 1], value: CellValue::Number(-0.0) },
            CellWrite { coords: vec![2, 1], value: CellValue::String("kept".into()) },
        ],
    );
    sandbox.set_revision(2);
    h.sandboxes.push(Arc::new(sandbox));
    h
}

/// An image writes a dimension's elements, edges and attribute values
/// and a sandbox's cells as packed frames among the catalog's, in the
/// catalog's order, and reads them back as the same model: every
/// element with its type, owner and whether it is alive, each weight and
/// value bit for bit (a negative zero among the sandbox's cells).
#[test]
fn an_image_holds_its_packed_pieces_among_the_catalog_s() {
    let h = model();
    let image = image_of_header(&h);
    let frames = frames_of(&image);
    let names: Vec<String> = frames.iter().map(|(k, b)| frame_piece(*k, b)).collect();
    assert_eq!(
        names[1..names.len() - 1],
        [
            "Sandbox",
            "SandboxCells",
            "SandboxCells",
            "Start",
            "Elements",
            "Hierarchy",
            "Members",
            "Edges",
            "Hierarchy",
            "Members",
            "Edges",
            "Hierarchy",
            "Members",
            "AttrValues",
            "AttrValues"
        ]
    );
    let kinds: Vec<u8> = frames.iter().map(|(k, _)| *k).collect();
    assert_eq!(kinds.iter().filter(|k| **k == PACKED).count(), 7);
    let d = decode(&image[..]).unwrap();
    assert_eq!(model_bytes(&d), model_bytes(&h));
    assert_eq!(golden_model::golden_said(&d), golden_model::golden_said(&h));
    let dim = &d.dimensions[0];
    let all = dim.lookup("Packed", "All").unwrap();
    let some = dim.lookup("Other", "Some").unwrap();
    assert_eq!(dim.element(all).unwrap().hierarchy.map(|o| o.as_str()), Some("packed"));
    assert_eq!(dim.element(some).unwrap().hierarchy.map(|o| o.as_str()), Some("other"));
    assert_eq!(dim.element(dim.lookup("Packed", "Remark").unwrap()).unwrap().etype, ElementType::String);
    let weights: Vec<u64> = dim.hierarchy("Packed").unwrap().edges().map(|e| e.weight.to_bits()).collect();
    assert_eq!(weights, [1f64.to_bits(), (-1f64).to_bits(), 0.35f64.to_bits()]);
    let cells = d.sandboxes[0].changes();
    assert_eq!(cell_bits(&cells[0].1), ["[0, 1] 8000000000000000", "[2, 1] \"kept\""]);
    assert_eq!(d.sandboxes[0].revision(), 2);
}

/// An image of this version that holds a piece as format 13 held it (a
/// CBOR catalog frame of elements, edges, attribute values or a
/// sandbox's cells) is refused: the pieces are read in the one form they
/// are written in.
#[test]
fn a_catalog_frame_of_the_earlier_form_is_refused() {
    use ciborium::Value;
    let h = model();
    let frames = frames_of(&image_of_header(&h));
    let text = |t: &str| Value::Text(t.to_string());
    let variant = |name: &str, v: Value| Value::Map(vec![(text(name), v)]);
    let element = Value::Map(vec![
        (text("name"), text("North")),
        (text("etype"), text("Numeric")),
        (text("hierarchy"), Value::Null),
        (text("alive"), Value::Bool(true)),
    ]);
    let old = [
        ("Elements", variant("Dimension", variant("Elements", Value::Array(vec![element])))),
        (
            "Edges",
            variant(
                "Dimension",
                variant("Edges", Value::Array(vec![Value::Array(vec![4.into(), 0.into(), Value::Float(1.0)])])),
            ),
        ),
        (
            "AttrValues",
            variant(
                "Dimension",
                variant(
                    "AttrValues",
                    Value::Array(vec![
                        0.into(),
                        Value::Array(vec![Value::Array(vec![0.into(), variant("Text", text("Caption"))])]),
                    ]),
                ),
            ),
        ),
        (
            "SandboxCells",
            variant(
                "SandboxCells",
                Value::Array(vec![
                    text("Cube"),
                    Value::Array(vec![Value::Array(vec![Value::Array(vec![0.into(), 1.into()]), Value::Float(2.0)])]),
                ]),
            ),
        ),
    ];
    for (name, piece) in old {
        let at = frames.iter().position(|(k, b)| frame_piece(*k, b) == name).unwrap();
        let mut f = frames.clone();
        f[at] = (CATALOG, cbor(&piece));
        let e = decode(&image_of(&f)[..]).err().unwrap_or_else(|| panic!("{name} read")).to_string();
        assert!(e.contains("image decode") && e.contains("unknown variant"), "{name}: {e}");
    }
    // (As written, it is read.)
    assert!(decode(&image_of(&frames)[..]).is_ok());
}

/// A frame's kind is not under its checksum: a packed frame whose kind
/// became a catalog frame's or any other's, and any other frame whose
/// kind became a packed frame's, is refused; and the whole image with
/// any bit of a frame's head or one bit of every byte of a payload
/// changed is refused or reads as it was written.
#[test]
fn an_image_of_packed_pieces_with_a_kind_or_a_bit_changed_is_refused() {
    let h = model();
    let image = image_of_header(&h);
    let frames = frames_of(&image);
    let model = model_bytes(&decode(&image[..]).unwrap());
    for at in 0..frames.len() {
        for kind in 0..=16u8 {
            let was = frames[at].0;
            if kind == was || (kind != PACKED && was != PACKED) {
                continue;
            }
            let mut f = frames.clone();
            f[at].0 = kind;
            assert!(decode(&image_of(&f)[..]).is_err(), "frame {at} of kind {was} as kind {kind}");
        }
    }
    let mut heads: Vec<usize> = (0..12).collect();
    let mut at = 12;
    while at < image.len() {
        heads.extend(at..at + 9);
        at += 9 + u32::from_le_bytes(image[at + 1..at + 5].try_into().unwrap()) as usize;
    }
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut flipped = image.clone();
    let mut wrongs = Vec::new();
    for at in 0..image.len() {
        let bits = if heads.contains(&at) { 0..8 } else { at % 8..at % 8 + 1 };
        for bit in bits {
            flipped[at] ^= 1 << bit;
            if let Some(wrong) = damaged_read(&flipped, &[], &model, &[]) {
                wrongs.push(format!("byte {at} bit {bit}: {wrong}"));
            }
            flipped[at] ^= 1 << bit;
        }
    }
    for cut in 0..image.len() {
        if decode(&image[..cut]).is_ok() {
            wrongs.push(format!("cut at {cut}: read"));
        }
    }
    std::panic::set_hook(hook);
    assert!(wrongs.is_empty(), "{}: {:#?}", wrongs.len(), &wrongs[..wrongs.len().min(20)]);
}

// ----- figures -----

/// The catalog frames of format 13 that the packed pieces replace, of the
/// same items (the types themselves, as CBOR writes them).
#[derive(Serialize, Deserialize)]
enum Was {
    Dimension(WasDimension),
    SandboxCells(String, Vec<crate::ops::Pair>),
}

#[derive(Serialize, Deserialize)]
enum WasDimension {
    Elements(Vec<ElementEntry>),
    Edges(Vec<(ElementId, ElementId, f64)>),
    AttrValues(u32, Vec<(ElementId, AttrValue)>),
}

/// The bytes and the times of the packed pieces beside those of the CBOR
/// frames of format 13 they replace, of the same items, in one run
/// (release build; printed: bytes, ms to write, ms to read, format 13
/// first). The bytes of format 13 are those measured on that format's own
/// code before the change.
#[test]
#[ignore = "prints figures; for a release build"]
fn figures_of_the_packed_pieces() {
    use std::time::Instant;
    fn best(mut f: impl FnMut()) -> f64 {
        let mut b = f64::MAX;
        for _ in 0..9 {
            let t = Instant::now();
            f();
            b = b.min(t.elapsed().as_secs_f64() * 1e3);
        }
        b
    }
    // (`timed`: the write as an image makes it, each piece handed on and
    // not kept. Timed with a copy of every piece kept, a sandbox's cells
    // were written 0.6 ms of 5 slower than they are.)
    let row_timed = |what: &str, was: Was, was_bytes: usize, write: &dyn Fn() -> Vec<Vec<u8>>, timed: &dyn Fn()| {
        let old = cbor(&was);
        assert_eq!(old.len(), was_bytes, "{what}: the frame format 13 wrote");
        let out = write();
        let bytes: usize = out.iter().map(Vec::len).sum();
        // (Turn about, so that what else the machine does falls on both.)
        let (mut old_enc, mut enc, mut old_dec, mut dec) = (f64::MAX, f64::MAX, f64::MAX, f64::MAX);
        for _ in 0..3 {
            old_enc = old_enc.min(best(|| {
                std::hint::black_box(cbor(&was));
            }));
            enc = enc.min(best(timed));
            old_dec = old_dec.min(best(|| {
                std::hint::black_box(ciborium::from_reader::<Was, _>(&old[..]).unwrap());
            }));
            dec = dec.min(best(|| {
                for b in &out {
                    std::hint::black_box(pieces::decode(b).unwrap());
                }
            }));
        }
        println!(
            "FIG\t{what}\t{}\t{bytes}\t{old_enc:.2}\t{enc:.2}\t{old_dec:.2}\t{dec:.2}\tx{:.1}\tx{:.1}\tx{:.1}",
            old.len(),
            old.len() as f64 / bytes as f64,
            old_enc / enc,
            old_dec / dec
        );
    };
    let row = |what: &str, was: Was, was_bytes: usize, write: &dyn Fn() -> Vec<Vec<u8>>| {
        row_timed(what, was, was_bytes, write, &|| {
            std::hint::black_box(write());
        })
    };
    let handed_on = |cells: &[CellWrite]| {
        pieces::sandbox_cells("Sales plan", cells, |b| {
            std::hint::black_box(b.len());
            Ok(())
        })
        .unwrap()
    };
    let n = MOST;
    let owner = Owner::of(&NameKey::new("Product"));
    let entries: Vec<ElementEntry> = (0..n)
        .map(|i| {
            let cons = i % 20 == 19;
            ElementEntry {
                name: Arc::from(if cons { format!("Group {i:05}") } else { format!("Widget {i:06}") }),
                etype: if cons { ElementType::Consolidated } else { ElementType::Numeric },
                hierarchy: if cons { owner } else { None },
                alive: true,
            }
        })
        .collect();
    row("elements", Was::Dimension(WasDimension::Elements(entries.clone())), 3_440_658, &|| {
        vec![pieces::elements(&entries)]
    });
    let weight = |i: u32| match i {
        i if i % 97 == 0 => -1.0,
        i if i % 31 == 0 => 0.35,
        _ => 1.0,
    };
    let edges: Vec<(u32, u32, f64)> = (0..n as u32).map(|i| (70_000 + i / 20, i, weight(i))).collect();
    row("edges mixed weights", Was::Dimension(WasDimension::Edges(edges.clone())), 798_733, &|| {
        vec![pieces::edges(&edges)]
    });
    let unit: Vec<(u32, u32, f64)> = (0..n as u32).map(|i| (70_000 + i / 20, i, 1.0)).collect();
    row("edges unit weights", Was::Dimension(WasDimension::Edges(unit.clone())), 786_175, &|| {
        vec![pieces::edges(&unit)]
    });
    let text: Vec<(u32, AttrValue)> =
        (0..n as u32).map(|i| (i, AttrValue::Text(format!("Widget, blue, {i}")))).collect();
    row("attr text", Was::Dimension(WasDimension::AttrValues(2, text.clone())), 1_954_720, &|| {
        vec![pieces::attr_values(2, &text)]
    });
    let mut s = 77u64;
    let cents: Vec<(u32, AttrValue)> = (0..n as u32)
        .map(|i| {
            s = crate::xorshift(s);
            (i, AttrValue::Number((s % 100_000) as f64 / 100.0))
        })
        .collect();
    row("attr cents", Was::Dimension(WasDimension::AttrValues(2, cents.clone())), 1_361_722, &|| {
        vec![pieces::attr_values(2, &cents)]
    });
    let whole: Vec<(u32, AttrValue)> = (0..n as u32).map(|i| (i, AttrValue::Number((i % 12 + 1) as f64))).collect();
    row("attr whole", Was::Dimension(WasDimension::AttrValues(2, whole.clone())), 982_790, &|| {
        vec![pieces::attr_values(2, &whole)]
    });
    let cells: Vec<CellWrite> = (0..n as u32)
        .map(|i| {
            s = crate::xorshift(s);
            CellWrite {
                coords: vec![i % 12, i / 12, 3, (s % 2000) as u32],
                value: CellValue::Number((s % 100_000) as f64 / 100.0),
            }
        })
        .collect();
    let was = Was::SandboxCells("Sales plan".into(), crate::ops::pairs(&cells));
    row_timed("sandbox cells cents", was, 1_218_533, &|| cell_pieces("Sales plan", &cells), &|| handed_on(&cells));
    let mixed: Vec<CellWrite> = (0..n as u32)
        .map(|i| CellWrite {
            coords: vec![i % 12, i / 12, 3, 7],
            value: if i % 10 == 0 { CellValue::String(format!("note {i}")) } else { CellValue::Number(i as f64) },
        })
        .collect();
    let was = Was::SandboxCells("Sales plan".into(), crate::ops::pairs(&mixed));
    row_timed("sandbox cells mixed", was, 874_976, &|| cell_pieces("Sales plan", &mixed), &|| handed_on(&mixed));
    // (Whole numbers, all of one class: one piece.)
    let whole: Vec<CellWrite> = (0..n as u32)
        .map(|i| CellWrite { coords: vec![i % 12, i / 12, 3, 7], value: CellValue::Number(i as f64) })
        .collect();
    let was = Was::SandboxCells("Sales plan".into(), crate::ops::pairs(&whole));
    let was_bytes = cbor(&was).len();
    row_timed("sandbox cells whole", was, was_bytes, &|| cell_pieces("Sales plan", &whole), &|| handed_on(&whole));
    // A whole image of the dimension and the sandbox: written and read.
    let mut d = Dimension::new("Product").unwrap();
    for i in 0..n {
        d.add_element("Product", &format!("Widget {i:06}"), ElementType::Numeric).unwrap();
    }
    d.add_attribute("Caption", AttributeKind::String).unwrap();
    for i in 0..n as u32 {
        d.set_attribute(i, "Caption", Some(AttrValue::Text(format!("Widget, blue, {i}"))), false).unwrap();
    }
    let mut h = bare_header(&[]);
    h.dimensions.push(Arc::new(d));
    let sandbox = crate::sandbox::Sandbox::new("ana", "Box");
    sandbox.write_kept("Cube", cells.clone());
    h.sandboxes.push(Arc::new(sandbox));
    let image = image_of_header(&h);
    let written = best(|| {
        std::hint::black_box(image_of_header(&h));
    });
    let read = best(|| {
        std::hint::black_box(decode(&image[..]).unwrap());
    });
    println!(
        "FIG\timage of 65,536 elements, their captions and 65,536 sandbox cells\t{}\t{written:.2}\t{read:.2}",
        image.len()
    );
}

/// A sandbox's cells of several classes, in any order: the pieces are
/// those of each class's cells alone, in the classes' order (the cells
/// of a class are listed once and framed from the list; each pass of a
/// frame went over all the cells, leaving the others out).
#[test]
fn sandbox_cells_of_several_classes_are_the_pieces_of_each_class_alone() {
    let mut s = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        s = crate::xorshift(s);
        s
    };
    let single = |n: f64| f64::from(n as f32).to_bits() == n.to_bits();
    for (round, count) in [0usize, 1, 2, 3, 7, 64, 500, 3000].into_iter().enumerate() {
        for mix in 0..8u64 {
            let cells: Vec<CellWrite> = (0..count as u32)
                .map(|i| {
                    let r = next();
                    // (Which classes there are goes by the bits of `mix`.)
                    let class = [0u64, 1, 2].into_iter().filter(|c| mix & (1 << c) != 0).nth((r % 3) as usize);
                    let value = match class {
                        Some(1) => CellValue::Number(1.0 / (3.0 + f64::from(i))),
                        Some(2) => CellValue::String(format!("note {}", r % 97)),
                        _ => CellValue::Number((r % 4000) as f64 / 4.0),
                    };
                    CellWrite { coords: vec![i % 12, i / 12, (r % 7) as u32], value }
                })
                .collect();
            let of = |class: u8| -> Vec<CellWrite> {
                let is = |c: &&CellWrite| match &c.value {
                    CellValue::Number(n) => class == u8::from(!single(*n)),
                    CellValue::String(_) => class == 2,
                };
                cells.iter().filter(is).cloned().collect()
            };
            let alone: Vec<Vec<u8>> =
                (0..3).map(of).filter(|c| !c.is_empty()).flat_map(|c| cell_pieces("Cube", &c)).collect();
            let out = cell_pieces("Cube", &cells);
            assert!(
                out == alone,
                "round {round}, mix {mix}: {} pieces, {} of the classes alone",
                out.len(),
                alone.len()
            );
            let back: Vec<CellWrite> = out.iter().flat_map(|p| cells_back(p).1).collect();
            let sorted = |mut c: Vec<String>| {
                c.sort();
                c
            };
            assert_eq!(sorted(cell_bits(&back)), sorted(cell_bits(&cells)), "round {round}, mix {mix}");
        }
    }
}
