use super::*;
use crate::ops::{CellBlock, CellWrite};
use ciborium::Value;
use serde::Deserialize;

#[derive(Serialize, Deserialize, Debug)]
struct Numbers(#[serde(with = "numbers")] Vec<f64>);
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Ids(#[serde(with = "whole")] Vec<u32>);
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Shorts(#[serde(with = "whole")] Vec<u16>);
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Longs(#[serde(with = "whole")] Vec<u64>);
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Sizes(#[serde(with = "whole")] Vec<usize>);
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Flags(#[serde(with = "bytes")] Vec<u8>);
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Values(#[serde(with = "values")] Vec<CellValue>);

fn cbor<T: Serialize>(v: &T) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(v, &mut out).unwrap();
    out
}

fn read<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    ciborium::from_reader(bytes).map_err(|e| e.to_string())
}

fn bits(v: &[f64]) -> Vec<u64> {
    v.iter().map(|n| n.to_bits()).collect()
}

/// The numbers written as a column and read back; the bytes they took.
#[track_caller]
fn there_and_back(v: &[f64]) -> usize {
    let bytes = cbor(&Numbers(v.to_vec()));
    let back: Numbers = read(&bytes).unwrap();
    assert_eq!(bits(&back.0), bits(v), "{} numbers beginning {:?}", v.len(), &v[..v.len().min(4)]);
    bytes.len()
}

/// The forms of a column's pieces, as it is written.
fn forms<T: Serialize>(v: &T) -> Vec<u8> {
    let Value::Array(parts) = read::<Value>(&cbor(v)).unwrap() else { panic!("a column is an array") };
    parts[1..].iter().map(|p| p.as_bytes().unwrap()[0]).collect()
}

fn cents(i: usize) -> f64 {
    ((i * 7919) % 10_000_000) as f64 / 100.0
}

/// Numbers no shorter form holds.
fn odd(i: usize) -> f64 {
    1.0 / (i as f64 + 3.0)
}

/// The states of a column: none, one, a piece less one, a piece, a
/// piece and one, many; each read back bit for bit.
#[test]
fn numbers_of_every_count_come_back_bit_for_bit() {
    for count in [0, 1, 2, 3, 4, 5, PIECE - 1, PIECE, PIECE + 1, 2 * PIECE, 3 * PIECE + 7, 70_000] {
        for make in
            [cents as fn(usize) -> f64, odd, |i| (i % 5000) as f64, |i| if i % 10 == 0 { cents(i) } else { 0.0 }]
        {
            let v: Vec<f64> = (0..count).map(make).collect();
            there_and_back(&v);
        }
    }
    // The count and nothing else, for no numbers.
    assert_eq!(cbor(&Numbers(Vec::new())), [0x81, 0x00]);
    assert_eq!(forms(&Numbers(vec![1.0; 2 * PIECE + 1])).len(), 3);
}

/// What a number can be: both zeros, infinities, every kind of NaN, the
/// smallest and largest, numbers at the edge of each form.
#[test]
fn every_kind_of_number_comes_back_bit_for_bit() {
    let mut kinds = vec![
        0.0,
        -0.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        -f64::NAN,
        f64::from_bits(0x7ff0_0000_0000_0001),
        f64::from_bits(0x7ff4_0000_dead_beef),
        f64::from_bits(0xfff8_0000_0000_0001),
        f64::from_bits(0x7ff8_0000_2000_0000),
        f64::from_bits(1),
        f64::from_bits(7),
        -f64::from_bits(1),
        f64::MIN_POSITIVE,
        f64::MAX,
        f64::MIN,
        f64::EPSILON,
        0.1 + 0.2,
        0.1,
        -0.1,
        1.0e-10,
        1.0e-11,
        123_456_789.123_456_78,
        8_999_999_999_999_999.0,
        9.0e15,
        9_007_199_254_740_993.0,
        -9.0e15,
        1.0e300,
        65504.0,
        65520.0,
        2048.0,
        2049.0,
        16_777_216.0,
        16_777_217.0,
        f64::from(f32::MAX),
        f64::from(f32::MIN_POSITIVE),
        f64::from(f32::from_bits(1)),
        5.960_464_477_539_063e-8,
        2.980_232_238_769_531_3e-8,
        6.097_555_160_522_461e-5,
        0.5,
        0.25,
        -1.5,
        i64::MAX as f64,
        i64::MIN as f64,
    ];
    // Each alone, each among zeros, each among numbers of every form, and
    // all together in every order of two.
    for &k in &kinds.clone() {
        there_and_back(&[k]);
        there_and_back(&[0.0, k, 0.0, 0.0, k]);
        there_and_back(&[k, 1.0, 0.5, 1234.56, 0.1 + 0.2, -0.0, k, 7.0]);
        there_and_back(&vec![k; PIECE + 3]);
    }
    there_and_back(&kinds);
    kinds.reverse();
    there_and_back(&kinds);
    // A quadrillion among tenths: held as a whole number, not as tenths.
    there_and_back(&[1.0e15, 0.1, 1.0e15]);
    there_and_back(&[0.1, 1.0e15, 0.1]);
    // Pseudo-random bits, and pseudo-random amounts.
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let random: Vec<f64> = (0..5 * PIECE + 11).map(|_| f64::from_bits(next())).collect();
    there_and_back(&random);
    let amounts: Vec<f64> = (0..5 * PIECE + 11)
        .map(|_| {
            let r = next();
            match r % 7 {
                0 => 0.0,
                1 => (r >> 40) as f64,
                2 => (r >> 30) as f64 / 100.0,
                3 => f64::from((r >> 40) as f32) / 8.0,
                4 => -((r >> 50) as f64) / 1000.0,
                5 => f64::from_bits(r),
                _ => (r >> 56) as f64,
            }
        })
        .collect();
    there_and_back(&amounts);
}

/// Every binary16 is the number it stands for, and that number is that
/// binary16 again; numbers none holds exactly are not taken for one.
#[test]
fn every_binary16_is_read_as_its_number() {
    let mut numbers = 0;
    for h in 0..=u16::MAX {
        let nan = (h >> 10) & 0x1f == 0x1f && h & 0x3ff != 0;
        match of_half(h) {
            None => assert!(nan, "{h:#06x}"),
            Some(n) => {
                assert!(!nan, "{h:#06x}");
                assert_eq!(half_of(n), Some(h), "{h:#06x} is {n:e}");
                numbers += 1;
            }
        }
    }
    assert_eq!(numbers, 65536 - 2 * 1023);
    assert_eq!(of_half(0x3c00), Some(1.0));
    assert_eq!(of_half(0xc000), Some(-2.0));
    assert_eq!(of_half(0x7bff), Some(65504.0));
    assert_eq!(of_half(0x0001), Some(5.960_464_477_539_063e-8));
    assert_eq!(of_half(0x0400), Some(6.103_515_625e-5));
    assert_eq!(of_half(0x03ff), Some(6.097_555_160_522_461e-5));
    assert_eq!(of_half(0x8000).map(f64::to_bits), Some((-0.0f64).to_bits()));
    assert_eq!(of_half(0xfc00), Some(f64::NEG_INFINITY));
    for none in [
        0.1,
        65520.0,
        65536.0,
        1.0 + 1.0 / 2048.0,
        2.980_232_238_769_531_3e-8,
        8.940_696_716_308_594e-8,
        f64::NAN,
        f64::from_bits(1),
        f64::MAX,
        6.103_515_625e-5 * (1.0 + 1.0 / 2048.0),
    ] {
        assert_eq!(half_of(none), None, "{none:e}");
    }
}

/// A piece takes the form of the fewest bytes for its numbers, and a
/// column is never larger than the list it was before (but for its count
/// and the form of each piece).
#[test]
fn a_piece_of_numbers_takes_the_smallest_form() {
    let form = |v: &[f64]| forms(&Numbers(v.to_vec()));
    let size = |v: &[f64]| cbor(&Numbers(v.to_vec())).len();
    // Whole numbers and amounts in cents: scaled, a byte or two or three.
    assert_eq!(form(&[1.0, 2.0, 63.0, -64.0]), [SCALED]);
    assert_eq!(size(&[1.0, 2.0, 63.0, -64.0]), 1 + 1 + 1 + 1 + 4);
    assert_eq!(size(&[64.0, -65.0]), 1 + 1 + 1 + 1 + 4);
    assert_eq!(form(&[12.34, 0.01, -5.5]), [SCALED + 2]);
    assert_eq!(size(&[12.34, 0.01, -5.5]), 1 + 1 + 1 + 1 + 2 + 1 + 2);
    assert_eq!(form(&[0.000_000_000_1; 9]), [SCALED + 10]);
    // Eleven decimals: no scale; eight bytes each.
    assert_eq!(form(&[0.000_000_000_01; 9]), [WIDE]);
    assert_eq!(size(&[0.1 + 0.2; 9]), 1 + 1 + 2 + 1 + 72);
    // Nothing among numbers no shorter form holds: each by itself, the
    // nothings in two bits.
    assert_eq!(form(&[0.0, 0.1 + 0.2, 0.0, 0.0, 0.0]), [EACH]);
    assert_eq!(size(&[0.0, 0.1 + 0.2, 0.0, 0.0, 0.0]), 1 + 1 + 1 + 1 + 2 + 8);
    // Binary fractions of more than ten decimals: two or four bytes each.
    assert_eq!(form(&[1.0 / 4096.0; 8]), [EACH]);
    assert_eq!(size(&[1.0 / 4096.0; 8]), 1 + 1 + 1 + 1 + 2 + 16);
    assert_eq!(size(&[1.0 / 67_108_864.0; 8]), 1 + 1 + 2 + 1 + 2 + 32);
    // The same bytes either way: the form read fastest.
    assert_eq!(form(&[0.1 + 0.2, 1.0e300, 3.0e-300, 1.0 / 3.0]), [WIDE]);
    // A NaN in all its eight bytes, whatever a shorter form would make of
    // it on this machine.
    assert_eq!(form(&[f64::NAN; 8]), [WIDE]);
    assert_eq!(form(&[0.0, f64::NAN, 0.0, 0.0, 0.0]), [EACH]);
    assert_eq!(size(&[0.0, f64::NAN, 0.0, 0.0, 0.0]), 1 + 1 + 1 + 1 + 2 + 8);
    // Each piece by itself.
    let mut two = vec![0.1 + 0.2; PIECE];
    two.extend(vec![5.0; PIECE]);
    two.push(0.5);
    assert_eq!(form(&two), [WIDE, SCALED, SCALED + 1]);
    // Never larger than the list (which takes three, five or nine bytes a
    // number), whatever the numbers.
    let mut x = 0x2545_f491_4f6c_dd1du64;
    for round in 0..400 {
        let count = 8 + round * 7 % 1300;
        let v: Vec<f64> = (0..count)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                match (x % 11, round % 4) {
                    (0..=2, _) => 0.0,
                    (3, 1) => f64::from_bits(x),
                    (4, _) => f64::from((x >> 48) as u16) / 256.0,
                    (5, 2) => f64::from((x >> 40) as f32),
                    (6, 3) => 1.0 / ((x >> 50) as f64 + 3.0),
                    (7, _) => f64::INFINITY,
                    (8, _) => (x >> 52) as f64 / 100.0,
                    _ => (x >> 54) as f64,
                }
            })
            .collect();
        let (column, list) = (there_and_back(&v), cbor(&v).len());
        assert!(column <= list, "round {round}: {count} numbers took {column} bytes as a column, {list} as a list");
    }
}

/// Whole numbers of every width and count come back, in the form of the
/// fewest bytes.
#[test]
fn whole_numbers_come_back_in_the_smallest_form() {
    for count in [0usize, 1, 2, PIECE - 1, PIECE, PIECE + 1, 3 * PIECE + 7, 70_000] {
        for (most, form) in [(0xffu64, 1u8), (0xffff, 2), (0xffff_ffff, 4), (u64::MAX, 8)] {
            // (Every number near the most its width holds: no variable
            // form is shorter.)
            let v: Vec<u64> = (0..count as u64).map(|i| most - (i % 3)).collect();
            assert_eq!(read::<Longs>(&cbor(&Longs(v.clone()))).unwrap().0, v);
            assert!(forms(&Longs(v.clone())).iter().all(|f| *f == form), "{count} up to {most}");
            let sizes: Vec<usize> = v.iter().map(|n| *n as usize).collect();
            assert_eq!(read::<Sizes>(&cbor(&Sizes(sizes.clone()))).unwrap().0, sizes);
            if most <= 0xffff_ffff {
                let ids: Vec<u32> = v.iter().map(|n| *n as u32).collect();
                assert_eq!(read::<Ids>(&cbor(&Ids(ids.clone()))).unwrap().0, ids);
            }
            if most <= 0xffff {
                let shorts: Vec<u16> = v.iter().map(|n| *n as u16).collect();
                assert_eq!(read::<Shorts>(&cbor(&Shorts(shorts.clone()))).unwrap().0, shorts);
            }
        }
    }
    assert_eq!(cbor(&Ids(Vec::new())), [0x81, 0x00]);
    // Small ids beside one large one (places in a cube of a small and a
    // large dimension): each in as many bytes as it needs.
    let places: Vec<u32> = (0..300).flat_map(|i| [i % 50, 70_000 + i, 3]).collect();
    assert_eq!(forms(&Ids(places.clone())), [VARINTS, VARINTS]);
    assert_eq!(read::<Ids>(&cbor(&Ids(places.clone()))).unwrap().0, places);
    // Every boundary of the variable form.
    let edges: Vec<u64> =
        (0..64).flat_map(|b| [(1u64 << b) - 1, 1 << b, (1 << b) + 1]).chain([u64::MAX, 0, 1]).collect();
    assert_eq!(forms(&Longs(edges.clone())), [VARINTS]);
    assert_eq!(read::<Longs>(&cbor(&Longs(edges.clone()))).unwrap().0, edges);
    // Never larger than the list, whatever the numbers.
    let mut x = 0x2545_f491_4f6c_dd1du64;
    for round in 0..300 {
        let count = 8 + round * 7 % 1300;
        let v: Vec<u32> = (0..count)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> (32 + (x % 4) * 8 + (round as u64 % 3) * 4).min(63)) as u32
            })
            .collect();
        let (column, list) = (cbor(&Ids(v.clone())), cbor(&v).len());
        assert_eq!(read::<Ids>(&column).unwrap().0, v);
        // (Ids under 24 took a byte each in a list too: there a column is
        // larger by its count and the form of each piece.)
        let most = list + 5 + 4 * usize::div_ceil(count, PIECE);
        assert!(column.len() <= most, "round {round}: {} bytes as a column, {list} as a list", column.len());
    }
}

/// A column written by hand: its count, then its pieces.
fn column(count: u64, pieces: &[&[u8]]) -> Vec<u8> {
    let mut parts = vec![Value::Integer(count.into())];
    parts.extend(pieces.iter().map(|p| Value::Bytes(p.to_vec())));
    cbor(&Value::Array(parts))
}

#[track_caller]
fn refused<T: serde::de::DeserializeOwned + std::fmt::Debug>(bytes: &[u8], why: &str) {
    let e = read::<T>(bytes).expect_err(why);
    assert!(e.contains(why), "{e}, not {why}");
}

/// Pieces whose bytes are not what their form and count take, columns of
/// fewer or more pieces than their count, and lists: refused, each by its
/// name.
#[test]
fn columns_that_do_not_fit_their_count_are_refused() {
    const LENGTH: &str = "of another length than its numbers take";
    // Read as written by hand, in every form.
    assert_eq!(read::<Ids>(&column(2, &[&[4, 1, 0, 0, 0, 2, 0, 0, 0]])).unwrap().0, [1, 2]);
    assert_eq!(read::<Ids>(&column(2, &[&[2, 1, 0, 0, 1]])).unwrap().0, [1, 256]);
    assert_eq!(read::<Ids>(&column(2, &[&[1, 7, 9]])).unwrap().0, [7, 9]);
    assert_eq!(read::<Ids>(&column(2, &[&[0, 0x80, 0x01, 5]])).unwrap().0, [128, 5]);
    assert_eq!(read::<Longs>(&column(1, &[&[8, 1, 2, 3, 4, 5, 6, 7, 8]])).unwrap().0, [0x0807_0605_0403_0201]);
    let one = 1.5f64.to_le_bytes();
    let wide: Vec<u8> = [&[WIDE][..], &one, &one].concat();
    assert_eq!(read::<Numbers>(&column(2, &[&wide])).unwrap().0, [1.5, 1.5]);
    assert_eq!(read::<Numbers>(&column(2, &[&[SCALED + 2, 0x02, 0x03]])).unwrap().0, [0.01, -0.02]);
    // (Five numbers each by itself: nothing, 1.0 in two bytes, 0.5 in
    // four, 1.5 in eight, nothing.)
    let each: Vec<u8> = [&[EACH, 0b1110_0100, 0, 0x00, 0x3c][..], &0.5f32.to_le_bytes(), &one].concat();
    assert_eq!(read::<Numbers>(&column(5, &[&each])).unwrap().0, [0.0, 1.0, 0.5, 1.5, 0.0]);

    // Not a multiple of the size of a number; a number too few or too many.
    refused::<Ids>(&column(2, &[&[4, 1, 0, 0, 0, 2, 0, 0]]), LENGTH);
    refused::<Ids>(&column(2, &[&[4, 1, 0, 0, 0]]), LENGTH);
    refused::<Ids>(&column(2, &[&[4, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]]), LENGTH);
    refused::<Ids>(&column(2, &[&[2, 1, 0, 0]]), LENGTH);
    refused::<Ids>(&column(2, &[&[1, 7]]), LENGTH);
    refused::<Ids>(&column(2, &[&[1, 7, 8, 9]]), LENGTH);
    refused::<Longs>(&column(1, &[&[8, 1, 2, 3, 4, 5, 6, 7]]), LENGTH);
    refused::<Ids>(&column(2, &[&[0, 5]]), "cut short");
    refused::<Ids>(&column(2, &[&[0, 0x80]]), "cut short");
    refused::<Ids>(&column(2, &[&[0, 5, 6, 7]]), "longer than its numbers");
    refused::<Numbers>(&column(2, &[&wide[..16]]), LENGTH);
    refused::<Numbers>(&column(2, &[&wide[..9]]), LENGTH);
    refused::<Numbers>(&column(1, &[&wide]), LENGTH);
    refused::<Numbers>(&column(3, &[&wide]), LENGTH);
    refused::<Numbers>(&column(2, &[&[SCALED + 2, 0x02]]), "cut short");
    refused::<Numbers>(&column(2, &[&[SCALED + 2, 0x02, 0x03, 0x04]]), "longer than its numbers");
    refused::<Numbers>(&column(5, &[&each[..each.len() - 1]]), LENGTH);
    refused::<Numbers>(&column(5, &[&[&each[..], &[0]].concat()]), LENGTH);
    refused::<Numbers>(&column(5, &[&[EACH, 0]]), LENGTH);
    refused::<Numbers>(&column(5, &[&[EACH]]), LENGTH);
    // (The two bits of a sixth number, of five.)
    let mut spare = each.clone();
    spare[2] = 0b0000_0100;
    refused::<Numbers>(&column(5, &[&spare]), LENGTH);
    // A NaN as a binary16, which is never written.
    refused::<Numbers>(&column(1, &[&[EACH, 1, 0x01, 0x7c]]), "never written");
    // Empty pieces, unknown forms.
    refused::<Ids>(&column(1, &[&[]]), "an empty piece");
    refused::<Numbers>(&column(1, &[&[]]), "an empty piece");
    for form in [3u8, 5, 6, 7, 9, 16, 255] {
        refused::<Ids>(&column(1, &[&[form, 0, 0, 0, 0, 0, 0, 0, 0]]), "unknown form");
    }
    for form in [0u8, 1, 2, 4, 7, 10, 15, SCALED + 11, 255] {
        refused::<Numbers>(&column(1, &[&[form, 0, 0, 0, 0, 0, 0, 0, 0]]), "unknown form");
    }
    // A number too large for what the column holds, or for sixty-four bits.
    refused::<Ids>(&column(1, &[&[8, 0, 0, 0, 0, 1, 0, 0, 0]]), "too large");
    refused::<Ids>(&column(1, &[&[0, 0x80, 0x80, 0x80, 0x80, 0x10]]), "too large");
    refused::<Shorts>(&column(1, &[&[4, 0, 0, 1, 0]]), "too large");
    assert_eq!(read::<Shorts>(&column(1, &[&[4, 0xff, 0xff, 0, 0]])).unwrap().0, [u16::MAX]);
    let most = [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01];
    assert_eq!(read::<Longs>(&column(1, &[&most])).unwrap().0, [u64::MAX]);
    let mut over = most;
    over[10] = 0x02;
    refused::<Longs>(&column(1, &[&over]), "too long");
    refused::<Longs>(&column(1, &[&[0, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01]]), "too long");
    refused::<Numbers>(
        &column(1, &[&[SCALED, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f]]),
        "too long",
    );

    // Fewer or more pieces than the count takes; a count alone; no count.
    refused::<Ids>(&column(2, &[]), "fewer pieces");
    refused::<Ids>(&column(PIECE as u64 + 1, &[&[1; PIECE + 1]]), "fewer pieces");
    refused::<Ids>(&column(2, &[&[1, 7, 9], &[1, 7]]), "more pieces");
    refused::<Ids>(&column(0, &[&[1]]), "more pieces");
    refused::<Numbers>(&column(0, &[&[WIDE]]), "more pieces");
    refused::<Ids>(&cbor(&Value::Array(vec![])), "without its count");
    refused::<Numbers>(&cbor(&Value::Array(vec![])), "without its count");
    // A piece of more numbers than a piece holds (the next piece's too).
    refused::<Ids>(&column(PIECE as u64 + 1, &[&[1; PIECE + 2]]), LENGTH);
    assert_eq!(read::<Ids>(&column(PIECE as u64 + 1, &[&[1; PIECE + 1], &[1, 1]])).unwrap().0, vec![1; PIECE + 1]);
    // A piece longer than any is written.
    refused::<Numbers>(&column(600, &[&[&[WIDE][..], &[0; 4800]].concat()]), "bytes");

    // Lists, as columns were written before: refused, not read as columns.
    assert!(read::<Ids>(&cbor(&vec![1u32, 2, 3])).is_err());
    assert!(read::<Ids>(&cbor(&vec![5u32, 6])).is_err());
    assert!(read::<Ids>(&cbor(&vec![3u32])).is_err());
    assert!(read::<Numbers>(&cbor(&vec![1.5f64, 2.5])).is_err());
    assert!(read::<Numbers>(&cbor(&vec![2.0f64, 2.5, 3.5])).is_err());
    assert!(read::<Numbers>(&cbor(&Vec::<f64>::new())).is_err());
    assert!(read::<Flags>(&cbor(&vec![1u8, 2])).is_err());
    assert!(read::<Flags>(&cbor(&Vec::<u8>::new())).is_err());
    assert!(read::<Values>(&cbor(&vec![CellValue::Number(1.0)])).is_err());
    assert!(read::<Values>(&cbor(&Vec::<CellValue>::new())).is_err());
    // A count as text, a piece as text, a column as a map.
    assert!(read::<Ids>(&cbor(&("2", [1u8, 7, 9]))).is_err());
    assert!(read::<Ids>(&cbor(&(1, "ab"))).is_err());
    assert!(read::<Ids>(&cbor(&std::collections::BTreeMap::from([(1, 2)]))).is_err());
}

/// A column cut short anywhere is refused, and one with a byte changed
/// anywhere is refused or read as some numbers: neither brings the
/// reader down or asks for memory by a count the bytes do not hold.
#[test]
fn a_column_cut_short_or_damaged_is_refused_or_read_without_harm() {
    let numbers: Vec<f64> = (0..PIECE + 40).map(|i| if i % 3 == 0 { cents(i) } else { odd(i) }).collect();
    let amounts: Vec<f64> = (0..PIECE + 40).map(cents).collect();
    let sparse: Vec<f64> = (0..PIECE + 40).map(|i| if i % 9 == 0 { odd(i) } else { 0.0 }).collect();
    for v in [numbers, amounts, sparse] {
        let whole = cbor(&Numbers(v.clone()));
        for cut in 0..whole.len() {
            assert!(read::<Numbers>(&whole[..cut]).is_err(), "cut at {cut} of {}", whole.len());
        }
        for at in 0..whole.len() {
            for flip in [0x01u8, 0x80, 0xff] {
                let mut damaged = whole.clone();
                damaged[at] ^= flip;
                if let Ok(back) = read::<Numbers>(&damaged) {
                    assert!(back.0.len() <= v.len() + PIECE, "{} numbers of {}", back.0.len(), v.len());
                }
            }
        }
    }
    let ids: Vec<u32> = (0..PIECE as u32 + 40).flat_map(|i| [i % 50, 70_000 + i]).collect();
    let whole = cbor(&Ids(ids.clone()));
    for cut in 0..whole.len() {
        assert!(read::<Ids>(&whole[..cut]).is_err(), "cut at {cut}");
    }
    for at in 0..whole.len() {
        let mut damaged = whole.clone();
        damaged[at] ^= 0x81;
        let _ = read::<Ids>(&damaged);
    }
    // A count of more than the bytes hold takes no room for it.
    let huge = column(u64::MAX, &[&[1, 7]]);
    assert!(read::<Ids>(&huge).is_err());
    assert!(read::<Numbers>(&column(1 << 40, &[&[WIDE]])).is_err());
    assert!(
        read::<Values>(&cbor(&(Value::Array(vec![Value::Integer((1u64 << 40).into())]), Vec::<u8>::new()))).is_err()
    );
}

/// A column is written a piece at a time and read as it arrives: no
/// write and no read is of more than a piece, however many numbers.
#[test]
fn a_column_is_written_and_read_a_piece_at_a_time() {
    struct Largest(usize, usize);
    impl std::io::Write for Largest {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.max(buf.len());
            self.1 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let v: Vec<f64> = (0..1_000_000).map(odd).collect();
    let mut seen = Largest(0, 0);
    ciborium::into_writer(&Numbers(v.clone()), &mut seen).unwrap();
    assert_eq!(seen.0, 8 * PIECE + 1, "the largest write");
    assert!(seen.1 > 8_000_000);
    let cells: Vec<CellValue> = v.iter().map(|n| CellValue::Number(*n)).collect();
    let mut seen = Largest(0, 0);
    ciborium::into_writer(&Values(cells), &mut seen).unwrap();
    assert_eq!(seen.0, 8 * PIECE + 1);
    let ids: Vec<u32> = (0..1_000_000).map(|i| u32::MAX - i).collect();
    let mut seen = Largest(0, 0);
    ciborium::into_writer(&Ids(ids), &mut seen).unwrap();
    assert_eq!(seen.0, 4 * PIECE + 1);
    // Read a few bytes at a time.
    struct Dribble<'a>(&'a [u8], usize);
    impl std::io::Read for Dribble<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.0.len()).min(5);
            self.1 = self.1.max(buf.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
    let bytes = cbor(&Numbers(v[..3 * PIECE + 9].to_vec()));
    let mut r = Dribble(&bytes, 0);
    let back: Numbers = ciborium::from_reader(&mut r).unwrap();
    assert_eq!(bits(&back.0), bits(&v[..3 * PIECE + 9]));
    assert!(r.1 <= 8 * PIECE + 1, "a read of {} bytes was asked for", r.1);
}

/// The values of cells: numbers and texts in any mix come back as they
/// were, and texts at places that are not theirs are refused.
#[test]
fn values_of_cells_come_back_with_their_texts() {
    let text = |s: &str| CellValue::String(s.into());
    let number = CellValue::Number;
    let mixes: Vec<Vec<CellValue>> = vec![
        vec![],
        vec![number(1.5)],
        vec![number(-0.0)],
        vec![text("")],
        vec![text("alone")],
        vec![text("a"), text(""), text("c")],
        vec![number(0.0), text("b"), number(f64::NAN), text("d"), number(0.1 + 0.2)],
        (0..3 * PIECE + 7)
            .map(|i| match i % 10 {
                3 => text(&format!("note {i}")),
                7 => text(""),
                8 => number(0.0),
                _ => number(cents(i)),
            })
            .collect(),
        (0..PIECE + 1).map(|i| text(&"long ".repeat(i % 40))).collect(),
        vec![text(&"x".repeat(70_000)), number(2.0)],
    ];
    for cells in mixes {
        let back: Values = read(&cbor(&Values(cells.clone()))).unwrap();
        assert_eq!(back.0.len(), cells.len());
        for (b, c) in back.0.iter().zip(&cells) {
            match (b, c) {
                (CellValue::Number(b), CellValue::Number(c)) => assert_eq!(b.to_bits(), c.to_bits()),
                (b, c) => assert_eq!(b, c),
            }
        }
    }
    // A hundred thousand numbers take no byte for their kinds.
    let cells: Vec<CellValue> = (0..100_000).map(|i| number(cents(i))).collect();
    let plain: Vec<f64> = (0..100_000).map(cents).collect();
    assert_eq!(cbor(&Values(cells)).len(), cbor(&Numbers(plain)).len() + 2);
    // By hand: two numbers and a text between them.
    let pair = |numbers: Vec<u8>, texts: Vec<(u64, &str)>| {
        let texts =
            texts.into_iter().map(|(at, s)| Value::Array(vec![Value::Integer(at.into()), Value::Text(s.into())]));
        cbor(&Value::Array(vec![read::<Value>(&numbers).unwrap(), Value::Array(texts.collect())]))
    };
    let three = || column(3, &[&[SCALED, 2, 0, 4]]);
    assert_eq!(read::<Values>(&pair(three(), vec![(1, "b")])).unwrap().0, [number(1.0), text("b"), number(2.0)]);
    const PLACE: &str = "at no place of theirs";
    refused::<Values>(&pair(three(), vec![(3, "past the last")]), PLACE);
    refused::<Values>(&pair(three(), vec![(u64::MAX, "far past")]), PLACE);
    refused::<Values>(&pair(three(), vec![(0, "where a number is")]), PLACE);
    refused::<Values>(&pair(three(), vec![(1, "b"), (1, "again")]), PLACE);
    let two = || column(3, &[&[SCALED, 0, 0, 4]]);
    assert!(read::<Values>(&pair(two(), vec![(0, "a"), (1, "b")])).is_ok());
    refused::<Values>(&pair(two(), vec![(1, "b"), (0, "out of order")]), PLACE);
    // (A text where the numbers hold -0.0: that is a number.)
    let minus: Vec<u8> = [&[WIDE][..], &(-0.0f64).to_le_bytes()].concat();
    refused::<Values>(&pair(column(1, &[&minus]), vec![(0, "a")]), PLACE);
    // Numbers alone, texts alone, a third part.
    refused::<Values>(&cbor(&Value::Array(vec![read::<Value>(&three()).unwrap()])), "without their texts");
    refused::<Values>(&cbor(&Value::Array(vec![])), "without their numbers");
    let third = Value::Array(vec![read::<Value>(&three()).unwrap(), Value::Array(vec![]), Value::Array(vec![])]);
    assert!(read::<Values>(&cbor(&third)).is_err());
}

/// Flags go as one string of bytes, whatever they are.
#[test]
fn bytes_go_as_one_string() {
    for v in [vec![], vec![0u8], vec![255; 3], (0..=255).collect(), vec![7; 100_000]] {
        let bytes = cbor(&Flags(v.clone()));
        assert!(bytes.len() <= v.len() + 5, "{} bytes for {}", bytes.len(), v.len());
        assert_eq!(read::<Flags>(&bytes).unwrap().0, v);
        for cut in (0..bytes.len()).step_by(bytes.len() / 50 + 1) {
            assert!(read::<Flags>(&bytes[..cut]).is_err());
        }
    }
}

/// In a format read by people a column is the list it was.
#[test]
fn columns_are_lists_in_formats_read_by_people() {
    let json = serde_json::to_string(&(Numbers(vec![1.5, -2.0]), Ids(vec![1, 70_000]), Flags(vec![1, 255]))).unwrap();
    assert_eq!(json, "[[1.5,-2.0],[1,70000],[1,255]]");
    let back: (Numbers, Ids, Flags) = serde_json::from_str(&json).unwrap();
    assert_eq!((back.0 .0, back.1 .0, back.2 .0), (vec![1.5, -2.0], vec![1, 70_000], vec![1, 255]));
    let values = Values(vec![CellValue::Number(1.5), CellValue::String("a".into())]);
    let json = serde_json::to_string(&values).unwrap();
    assert_eq!(json, r#"[{"Number":1.5},{"String":"a"}]"#);
    assert_eq!(serde_json::from_str::<Values>(&json).unwrap(), values);
}

/// A page of cells is one block: none, one and many cells, numbers and
/// texts, come back as they were; a block cut short, damaged or of
/// another format, and a page written as a list, are refused.
#[test]
fn a_page_of_cells_is_one_block() {
    let cell = |i: usize| CellWrite {
        coords: vec![(i % 50) as u32, ((i * 7) % 2000) as u32, ((i * 13) % 100_000) as u32],
        value: if i % 10 == 3 { CellValue::String(format!("note {i}")) } else { CellValue::Number(cents(i)) },
    };
    let pages: Vec<Vec<CellWrite>> = vec![
        vec![],
        vec![cell(0)],
        vec![cell(3)],
        (0..2).map(cell).collect(),
        (0..5000).map(cell).collect(),
        (0..5000).map(|i| CellWrite { coords: vec![i as u32; i % 4], value: CellValue::Number(-0.0) }).collect(),
    ];
    for page in &pages {
        let block = CellBlock::of(page);
        let bytes = cbor(&block);
        // (The block and the header of a string of bytes, no more.)
        assert!(bytes.len() <= block.len() + 5);
        let back: CellBlock = read(&bytes).unwrap();
        assert_eq!(back, block);
        let cells = back.cells().unwrap();
        assert_eq!(cells.len(), page.len());
        for (b, c) in cells.iter().zip(page) {
            assert_eq!(b.coords, c.coords);
            match (&b.value, &c.value) {
                (CellValue::Number(b), CellValue::Number(c)) => assert_eq!(b.to_bits(), c.to_bits()),
                (b, c) => assert_eq!(b, c),
            }
        }
        // As a list of pairs, as a page was written before: refused.
        assert!(read::<CellBlock>(&cbor(page)).is_err(), "a page of {} cells as a list", page.len());
        // Cut short on the way (the message does not decode), or the
        // block itself cut short or with bytes after its last cell.
        for cut in (0..bytes.len()).step_by(bytes.len() / 40 + 1) {
            assert!(read::<CellBlock>(&bytes[..cut]).is_err());
        }
        let raw = |b: &[u8]| read::<CellBlock>(&cbor(&Value::Bytes(b.to_vec()))).unwrap();
        let block_bytes = match read::<Value>(&bytes).unwrap() {
            Value::Bytes(b) => b,
            other => panic!("{other:?}"),
        };
        for cut in (0..block_bytes.len()).step_by(block_bytes.len() / 40 + 1) {
            let e = raw(&block_bytes[..cut]).cells().unwrap_err();
            assert!(matches!(&e, crate::Error::Remote(m) if m.contains("a page of cells")), "{e}");
        }
        let mut longer = block_bytes.clone();
        longer.push(0);
        assert!(raw(&longer).cells().is_err());
        // Another format than this release writes.
        let mut old = block_bytes.clone();
        old[0] = 0;
        let e = raw(&old).cells().unwrap_err();
        assert!(e.to_string().contains("unknown format"), "{e}");
        old[0] = 2;
        assert!(raw(&old).cells().is_err());
        // A byte changed anywhere: refused or read as some cells.
        for at in (0..block_bytes.len()).step_by(block_bytes.len() / 200 + 1) {
            let mut damaged = block_bytes.clone();
            damaged[at] ^= 0x81;
            if let Ok(cells) = raw(&damaged).cells() {
                assert!(cells.len() <= damaged.len());
            }
        }
    }
    assert!(raw_block(&[]).cells().is_err(), "an empty block is no page");
    // Amounts at places of three coordinates: under two thirds of the
    // bytes of a list of pairs.
    let amounts: Vec<CellWrite> =
        (0..5000).map(|i| CellWrite { value: CellValue::Number(cents(i)), ..cell(i) }).collect();
    let (block, list) = (CellBlock::of(&amounts).len(), cbor(&amounts).len());
    assert!(block * 3 < list * 2, "{block} bytes as a block, {list} as a list");
}

fn raw_block(b: &[u8]) -> CellBlock {
    read::<CellBlock>(&cbor(&Value::Bytes(b.to_vec()))).unwrap()
}
