use super::*;
use crate::ops::CellWrite;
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
    assert_eq!(cbor(&Numbers(Vec::new())), [0x81, 0x41, 0x00]);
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
    assert_eq!(size(&[1.0, 2.0, 63.0, -64.0]), 1 + 2 + 1 + 1 + 4);
    assert_eq!(size(&[64.0, -65.0]), 1 + 2 + 1 + 1 + 4);
    assert_eq!(form(&[12.34, 0.01, -5.5]), [SCALED + 2]);
    assert_eq!(size(&[12.34, 0.01, -5.5]), 1 + 2 + 1 + 1 + 2 + 1 + 2);
    assert_eq!(form(&[0.000_000_000_1; 9]), [SCALED + 10]);
    // Eleven decimals: no scale; eight bytes each.
    assert_eq!(form(&[0.000_000_000_01; 9]), [WIDE]);
    assert_eq!(size(&[0.1 + 0.2; 9]), 1 + 2 + 2 + 1 + 72);
    // Nothing among numbers no shorter form holds: each by itself, the
    // nothings in two bits.
    assert_eq!(form(&[0.0, 0.1 + 0.2, 0.0, 0.0, 0.0]), [EACH]);
    assert_eq!(size(&[0.0, 0.1 + 0.2, 0.0, 0.0, 0.0]), 1 + 2 + 1 + 1 + 2 + 8);
    // Binary fractions of more than ten decimals: two or four bytes each.
    assert_eq!(form(&[1.0 / 4096.0; 8]), [EACH]);
    assert_eq!(size(&[1.0 / 4096.0; 8]), 1 + 2 + 1 + 1 + 2 + 16);
    assert_eq!(size(&[1.0 / 67_108_864.0; 8]), 1 + 2 + 2 + 1 + 2 + 32);
    // The same bytes either way: the form read fastest.
    assert_eq!(form(&[0.1 + 0.2, 1.0e300, 3.0e-300, 1.0 / 3.0]), [WIDE]);
    // A NaN in all its eight bytes, whatever a shorter form would make of
    // it on this machine.
    assert_eq!(form(&[f64::NAN; 8]), [WIDE]);
    assert_eq!(form(&[0.0, f64::NAN, 0.0, 0.0, 0.0]), [EACH]);
    assert_eq!(size(&[0.0, f64::NAN, 0.0, 0.0, 0.0]), 1 + 2 + 1 + 1 + 2 + 8);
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
    assert_eq!(cbor(&Ids(Vec::new())), [0x81, 0x41, 0x00]);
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

/// A count as a column tells it.
fn told(count: u64) -> Value {
    let (mut told, mut len) = ([0u8; 10], 0);
    put_varint(&mut told, &mut len, count);
    Value::Bytes(told[..len].to_vec())
}

/// A column written by hand: its count, then its pieces.
fn column(count: u64, pieces: &[&[u8]]) -> Vec<u8> {
    let mut parts = vec![told(count)];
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
    // Read as written by hand, in every form (each as its writer takes
    // it: see `a_piece_is_read_only_as_its_writer_writes_it`).
    assert_eq!(read::<Ids>(&column(2, &[&[4, 1, 0, 0, 0x10, 2, 0, 0, 0x10]])).unwrap().0, [0x1000_0001, 0x1000_0002]);
    assert_eq!(read::<Ids>(&column(2, &[&[2, 1, 1, 0, 1]])).unwrap().0, [257, 256]);
    assert_eq!(read::<Ids>(&column(2, &[&[1, 7, 9]])).unwrap().0, [7, 9]);
    assert_eq!(read::<Ids>(&column(2, &[&[0, 0x80, 0x02, 5]])).unwrap().0, [256, 5]);
    assert_eq!(read::<Longs>(&column(1, &[&[8, 1, 2, 3, 4, 5, 6, 7, 8]])).unwrap().0, [0x0807_0605_0403_0201]);
    let one = (1.0f64 / 3.0).to_le_bytes();
    let wide: Vec<u8> = [&[WIDE][..], &one, &one].concat();
    assert_eq!(read::<Numbers>(&column(2, &[&wide])).unwrap().0, [1.0 / 3.0, 1.0 / 3.0]);
    assert_eq!(read::<Numbers>(&column(2, &[&[SCALED + 2, 0x02, 0x03]])).unwrap().0, [0.01, -0.02]);
    // (Five numbers each by itself: nothing, 1.0 in two bytes, a single
    // in four, a third in eight, nothing.)
    let single = 16_777_215.0f32 / 4_294_967_296.0;
    let each: Vec<u8> = [&[EACH, 0b1110_0100, 0, 0x00, 0x3c][..], &single.to_le_bytes(), &one].concat();
    assert_eq!(read::<Numbers>(&column(5, &[&each])).unwrap().0, [0.0, 1.0, f64::from(single), 1.0 / 3.0, 0.0]);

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
    assert_eq!(read::<Shorts>(&column(1, &[&[2, 0xff, 0xff]])).unwrap().0, [u16::MAX]);
    assert_eq!(
        read::<Longs>(&column(1, &[&[8, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]])).unwrap().0,
        [u64::MAX]
    );
    let most = [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01];
    refused::<Longs>(&column(1, &[&most]), "in another form than its writer takes");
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
    refused::<Ids>(&column(PIECE as u64 + 1, &[&[1; PIECE + 2]]), "fewer pieces");
    refused::<Ids>(&column(PIECE as u64 + 1, &[&[1; PIECE + 2], &[1, 1]]), LENGTH);
    assert_eq!(read::<Ids>(&column(PIECE as u64 + 1, &[&[1; PIECE + 1], &[1, 1]])).unwrap().0, vec![1; PIECE + 1]);
    // A piece longer than any is written.
    refused::<Numbers>(&column(600, &[&[&[WIDE][..], &[0; 4800]].concat(), &[SCALED]]), "bytes");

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
    let two = || column(3, &[&[EACH, 0x10, 0x00, 0x40]]);
    assert!(read::<Values>(&pair(two(), vec![(0, "a"), (1, "b")])).is_ok());
    refused::<Values>(&pair(two(), vec![(1, "b"), (0, "out of order")]), PLACE);
    // (A text where the numbers hold -0.0: that is a number.)
    let minus = [EACH, 1, 0x00, 0x80];
    assert_eq!(cbor(&Numbers(vec![-0.0])), column(1, &[&minus]));
    refused::<Values>(&pair(column(1, &[&minus]), vec![(0, "a")]), PLACE);
    // Numbers alone, texts alone, a third part.
    refused::<Values>(&cbor(&Value::Array(vec![read::<Value>(&three()).unwrap()])), "without their texts");
    refused::<Values>(&cbor(&Value::Array(vec![])), "without their numbers");
    let third = Value::Array(vec![read::<Value>(&three()).unwrap(), Value::Array(vec![]), Value::Array(vec![])]);
    assert!(read::<Values>(&cbor(&third)).is_err());
}

/// The texts among the values of cells are read only as their writer
/// writes them: a list of a told count, of pairs each told to be one, in
/// a pair told to be the two. Each of these was read as the values it
/// spells (the reader of CBOR takes the first two of a list whatever it
/// says it holds, and a list of no told length as one of a told one).
#[test]
fn the_texts_among_values_are_read_only_as_their_writer_writes_them() {
    let numbers = column(3, &[&[SCALED, 2, 0, 4]]);
    let values = |outer: &[u8], texts: &[u8], end: &[u8]| [outer, &numbers[..], texts, end].concat();
    // What the writer writes of them, and is read.
    let written = cbor(&Values(vec![CellValue::Number(1.0), CellValue::String("b".into()), CellValue::Number(2.0)]));
    assert_eq!(written, values(&[0x82], &[0x81, 0x82, 0x01, 0x61, 0x62], &[]));
    assert_eq!(read::<Values>(&written).unwrap().0[1], CellValue::String("b".into()));
    const PAIR: &str = "no pair of its place and the text";
    // A text told to be a list of three: with the two it holds and no
    // more, and with a third.
    refused::<Values>(&values(&[0x82], &[0x81, 0x83, 0x01, 0x61, 0x62], &[]), PAIR);
    refused::<Values>(&values(&[0x82], &[0x81, 0x83, 0x01, 0x61, 0x62, 0x00], &[]), PAIR);
    // Told to be of one, and of none.
    refused::<Values>(&values(&[0x82], &[0x81, 0x81, 0x01], &[]), PAIR);
    refused::<Values>(&values(&[0x82], &[0x81, 0x80], &[]), PAIR);
    // A text of no told length.
    refused::<Values>(&values(&[0x82], &[0x81, 0x9f, 0x01, 0x61, 0x62, 0xff], &[]), PAIR);
    // The texts as a list of no told length: of one text, and of none.
    refused::<Values>(&values(&[0x82], &[0x9f, 0x82, 0x01, 0x61, 0x62, 0xff], &[]), "of no told count");
    refused::<Values>(&values(&[0x82], &[0x9f, 0xff], &[]), "of no told count");
    // The texts as a string of no bytes, which is no list of none, and
    // as a list of none with a tag before it.
    assert_eq!(read::<Values>(&values(&[0x82], &[0x80], &[])).unwrap().0.len(), 3);
    refused::<Values>(&values(&[0x82], &[0x40], &[]), "expected the texts among the values of cells");
    assert!(read::<Values>(&values(&[0x82], &[0xc1, 0x80], &[])).is_err());
    // The numbers and the texts in a list of no told length, or one told
    // to hold a third thing.
    const TWO: &str = "not their numbers and their texts";
    refused::<Values>(&values(&[0x9f], &[0x81, 0x82, 0x01, 0x61, 0x62], &[0xff]), TWO);
    refused::<Values>(&values(&[0x83], &[0x81, 0x82, 0x01, 0x61, 0x62], &[]), TWO);
    refused::<Values>(&values(&[0x83], &[0x81, 0x82, 0x01, 0x61, 0x62], &[0x80]), TWO);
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

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Page(#[serde(with = "cells")] Vec<CellWrite>);

#[track_caller]
fn same_cells(back: &[CellWrite], cells: &[CellWrite]) {
    assert_eq!(back.len(), cells.len());
    for (b, c) in back.iter().zip(cells) {
        assert_eq!(b.coords, c.coords);
        match (&b.value, &c.value) {
            (CellValue::Number(b), CellValue::Number(c)) => assert_eq!(b.to_bits(), c.to_bits()),
            (b, c) => assert_eq!(b, c),
        }
    }
}

/// A page written by hand: its count, then its pieces.
fn page_of(count: u64, pieces: &[&[u8]]) -> Vec<u8> {
    column(count, pieces)
}

/// A page of cells is a column of them, each piece the frame of up to a
/// piece's worth of cells as the writer of frames writes it: none, one
/// and many cells, numbers and texts, come back as they were; a page cut
/// short or damaged, a piece of other cells than it is to hold or in a
/// form no writer writes, and a page written as a list, are refused.
#[test]
fn a_page_of_cells_is_a_column_of_their_frames() {
    let cell = |i: usize| CellWrite {
        coords: vec![(i % 50) as u32, ((i * 7) % 2000) as u32, ((i * 13) % 100_000) as u32],
        value: if i % 10 == 3 { CellValue::String(format!("note {i}")) } else { CellValue::Number(cents(i)) },
    };
    let mut pages: Vec<Vec<CellWrite>> = vec![
        vec![],
        vec![cell(0)],
        vec![cell(3)],
        (0..2).map(cell).collect(),
        (0..5000).map(cell).collect(),
        (0..5000).map(|i| CellWrite { coords: vec![i as u32; i % 4], value: CellValue::Number(-0.0) }).collect(),
        // (Texts longer than a piece of numbers is.)
        (0..700).map(|i| CellWrite { coords: vec![i], value: CellValue::String("long ".repeat(400)) }).collect(),
        (0..1200)
            .map(|i| CellWrite { coords: vec![i], value: CellValue::Number(f64::from_bits(!u64::from(i))) })
            .collect(),
    ];
    pages.extend([PIECE - 1, PIECE, PIECE + 1, 2 * PIECE].map(|n| (0..n).map(cell).collect()));
    for page in &pages {
        let bytes = cbor(&Page(page.clone()));
        let back: Page = read(&bytes).unwrap();
        same_cells(&back.0, page);
        // Its count, then a frame for every piece's worth of its cells.
        let Value::Array(parts) = read::<Value>(&bytes).unwrap() else { panic!("a page is an array") };
        assert_eq!(parts[0], told(page.len() as u64));
        let frames: Vec<Vec<u8>> = page.chunks(PIECE).map(cell_frame::encode).collect();
        assert_eq!(parts[1..], frames.iter().map(|f| Value::Bytes(f.clone())).collect::<Vec<_>>()[..]);
        // As a list of pairs, as a page was written first: refused.
        assert!(read::<Page>(&cbor(page)).is_err(), "a page of {} cells as a list", page.len());
        // As one block of all its cells, as it was written next: refused.
        assert!(read::<Page>(&cbor(&Value::Bytes(cell_frame::encode(page)))).is_err());
        // Cut short on the way.
        for cut in (0..bytes.len()).step_by(bytes.len() / 40 + 1) {
            assert!(read::<Page>(&bytes[..cut]).is_err());
        }
        // A byte changed anywhere: refused or read as so many cells.
        for at in (0..bytes.len()).step_by(bytes.len() / 200 + 1) {
            let mut damaged = bytes.clone();
            damaged[at] ^= 0x81;
            if let Ok(cells) = read::<Page>(&damaged) {
                assert!(cells.0.len() <= damaged.len());
            }
        }
        let frames: Vec<&[u8]> = frames.iter().map(|f| &f[..]).collect();
        assert!(read::<Page>(&page_of(page.len() as u64, &frames)).is_ok());
        if let Some((last, rest)) = frames.split_last() {
            // A piece cut short, with a byte after its last cell, or of
            // another format than this release writes.
            let with = |piece: &[u8]| read::<Page>(&page_of(page.len() as u64, &[rest, &[piece]].concat()));
            assert!(with(&last[..last.len() - 1]).is_err());
            assert!(with(&[last, &[0][..]].concat()).is_err());
            let mut other = last.to_vec();
            other[0] = 0;
            assert!(with(&other).unwrap_err().contains("unknown format"));
            // A piece more or a piece fewer than the count takes.
            refused::<Page>(&page_of(page.len() as u64, rest), "fewer pieces");
            refused::<Page>(&page_of(page.len() as u64, &[&frames[..], &[last]].concat()), "more pieces");
        }
    }
    // A piece of fewer or more cells than it is to hold.
    let (one, two) = (cell_frame::encode(&pages[1]), cell_frame::encode(&pages[3]));
    refused::<Page>(&page_of(2, &[&one]), "fewer cells than it is to hold");
    refused::<Page>(&page_of(1, &[&two]), "more cells than a piece holds");
    refused::<Page>(&page_of(1, &[&cell_frame::encode(&[])]), "fewer cells than it is to hold");
    // A piece in a form the reader of a log's record takes and no writer
    // writes: amounts in eight bytes each (the writer scales them), and
    // the arity said with each cell where all have one.
    let amounts = [1.25f64, 2.5];
    let wide: Vec<u8> = [&[1, 2, 2, 1, 7, 9][..], &amounts[0].to_le_bytes(), &amounts[1].to_le_bytes()].concat();
    let cells = cell_frame::decode(&wide).unwrap();
    assert_eq!((cells.len(), &cells[1].coords[..], &cells[1].value), (2, &[9][..], &CellValue::Number(2.5)));
    refused::<Page>(&page_of(2, &[&wide]), "as no writer writes it");
    assert!(read::<Page>(&page_of(2, &[&cell_frame::encode(&cells)])).is_ok());
    let each: Vec<u8> = [&[1, 2, 0, 1, 1, 7, 1, 9][..], &odd(0).to_le_bytes(), &odd(4).to_le_bytes()].concat();
    let cells = cell_frame::decode(&each).unwrap();
    assert_eq!((cells.len(), &cells[0].coords[..]), (2, &[7][..]));
    refused::<Page>(&page_of(2, &[&each]), "as no writer writes it");
    assert!(read::<Page>(&page_of(2, &[&cell_frame::encode(&cells)])).is_ok());

    // Amounts at places of three coordinates: under two thirds of the
    // bytes of a list of pairs.
    let amounts: Vec<CellWrite> =
        (0..5000).map(|i| CellWrite { value: CellValue::Number(cents(i)), ..cell(i) }).collect();
    let (paged, list) = (cbor(&Page(amounts.clone())).len(), cbor(&amounts).len());
    assert!(paged * 3 < list * 2, "{paged} bytes as a page, {list} as a list");
    // People read a list.
    let json = serde_json::to_string(&Page(amounts[..2].to_vec())).unwrap();
    assert!(json.starts_with("[[["), "{json}");
    same_cells(&serde_json::from_str::<Page>(&json).unwrap().0, &amounts[..2]);
}

/// A page is written a piece of its cells at a time and read so: the
/// node that sends it holds no block of all its cells beside them (it
/// held one: 1.8 MB over a page of a hundred thousand cells), and the
/// node that reads it holds the cells and a piece.
#[test]
fn a_page_of_cells_is_written_and_read_a_piece_at_a_time() {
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
    let page = Page(
        (0..100_000u32)
            .map(|i| CellWrite { coords: vec![i % 50, i % 2000, i], value: CellValue::Number(cents(i as usize)) })
            .collect(),
    );
    let mut seen = Largest(0, 0);
    let ((), peak) = crate::test_alloc::peak_of(|| ciborium::into_writer(&page, &mut seen).unwrap());
    assert!(seen.1 > 900_000, "{} bytes", seen.1);
    assert!(seen.0 <= 16 * PIECE, "a write of {} bytes", seen.0);
    assert!(peak <= 64 << 10, "{peak} bytes held while a page of {} was written", seen.1);
    let bytes = cbor(&page);
    let cells: usize = page.0.iter().map(|c| std::mem::size_of::<CellWrite>() + 4 * c.coords.len()).sum();
    let (back, peak) = crate::test_alloc::peak_of(|| at_most(100_000, || read::<Page>(&bytes).unwrap()));
    same_cells(&back.0, &page.0);
    assert!(peak <= cells + (64 << 10), "{peak} bytes held while a page whose cells take {cells} was read");
}

/// A piece is read only as its writer writes it. Each of these was read
/// as the numbers it spells: a number in more bytes than it needs, a
/// wider or another form than the smallest, a multiple the writer does
/// not take, a NaN in four bytes (whose bits differ by the machine that
/// reads it), a count in more bytes than it needs.
#[test]
fn a_piece_is_read_only_as_its_writer_writes_it() {
    const OTHER: &str = "in another form than its writer takes";
    // What the writer writes of them is read.
    assert_eq!(cbor(&Ids(vec![1, 2, 3])), column(3, &[&[1, 1, 2, 3]]));
    assert_eq!(read::<Ids>(&column(3, &[&[1, 1, 2, 3]])).unwrap().0, [1, 2, 3]);
    // Whole numbers: wider than the largest needs, or as variable-length
    // integers where those take no fewer bytes.
    refused::<Ids>(&column(3, &[&[2, 1, 0, 2, 0, 3, 0]]), OTHER);
    refused::<Ids>(&column(3, &[&[4, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]]), OTHER);
    refused::<Longs>(&column(1, &[&[8, 7, 0, 0, 0, 0, 0, 0, 0]]), OTHER);
    refused::<Ids>(&column(3, &[&[VARINTS, 1, 2, 3]]), OTHER);
    // (One large and many small: the writer takes variable-length ones.)
    let mut mixed = vec![1u32; 9];
    mixed.push(70_000);
    let written = cbor(&Ids(mixed.clone()));
    assert_eq!(written, column(10, &[&[VARINTS, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0xf0, 0xa2, 0x04]]));
    let fixed: Vec<u8> = [&[4u8][..], &mixed.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()].concat();
    refused::<Ids>(&column(10, &[&fixed]), OTHER);
    // A variable-length integer in more bytes than it needs.
    refused::<Ids>(&column(10, &[&[VARINTS, 1, 1, 1, 1, 1, 1, 1, 1, 0x81, 0x00, 0xf0, 0xa2, 0x04]]), OTHER);
    refused::<Ids>(&column(10, &[&[VARINTS, 0x80, 0x80, 0x00, 1, 1, 1, 1, 1, 1, 1, 1, 0xf0, 0xa2, 0x04]]), OTHER);
    refused::<Ids>(&column(1, &[&[VARINTS, 0x80, 0x00]]), OTHER);
    refused::<Ids>(&column(1, &[&[VARINTS, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00]]), OTHER);

    // Numbers: eight bytes each where a shorter form holds them.
    let le = |v: &[f64]| v.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
    let wide = |v: &[f64]| [&[WIDE][..], &le(v)].concat();
    assert_eq!(cbor(&Numbers(vec![odd(0), odd(4)])), column(2, &[&wide(&[odd(0), odd(4)])]));
    refused::<Numbers>(&column(2, &[&wide(&[1.0, 2.0])]), OTHER);
    refused::<Numbers>(&column(3, &[&wide(&[0.0, 0.0, 0.0])]), OTHER);
    refused::<Numbers>(&column(2, &[&wide(&[1.5, 1.5])]), OTHER);
    // Each by itself: +0.0 in eight bytes, in four or as a half; 1.0 in
    // four; with a number beside them that takes its eight.
    let third = odd(0);
    let each = |codes: u8, first: &[u8]| [&[EACH, codes][..], first, &third.to_le_bytes()].concat();
    assert_eq!(cbor(&Numbers(vec![0.0, third])), column(2, &[&each(0b1100, &[])]));
    assert_eq!(cbor(&Numbers(vec![1.0, third])), column(2, &[&each(0b1101, &[0x00, 0x3c])]));
    refused::<Numbers>(&column(2, &[&each(0b1111, &0.0f64.to_le_bytes())]), OTHER);
    refused::<Numbers>(&column(2, &[&each(0b1110, &0.0f32.to_le_bytes())]), OTHER);
    refused::<Numbers>(&column(2, &[&each(0b1101, &[0, 0])]), OTHER);
    refused::<Numbers>(&column(2, &[&each(0b1110, &1.0f32.to_le_bytes())]), OTHER);
    refused::<Numbers>(&column(2, &[&each(0b1111, &1.0f64.to_le_bytes())]), OTHER);
    // A NaN in four bytes, quiet or signalling: the writer takes eight.
    for single in [0x7fc0_0000u32, 0x7f80_0001, 0xffc1_2345, 0x7fa0_0000] {
        assert!(f32::from_bits(single).is_nan());
        refused::<Numbers>(&column(2, &[&each(0b1110, &single.to_le_bytes())]), OTHER);
    }
    let nan = f64::from_bits(0x7ff4_0000_2000_0000);
    let written = cbor(&Numbers(vec![nan, third]));
    assert_eq!(written, column(2, &[&wide(&[nan, third])]));
    assert_eq!(bits(&read::<Numbers>(&written).unwrap().0), bits(&[nan, third]));
    // Scaled: at a larger power of ten than the numbers need, a multiple
    // in more bytes than it needs, and multiples the writer never takes.
    assert_eq!(cbor(&Numbers(vec![0.1, 0.2])), column(2, &[&[SCALED + 1, 2, 4]]));
    refused::<Numbers>(&column(2, &[&[SCALED + 2, 20, 40]]), OTHER);
    assert_eq!(cbor(&Numbers(vec![1.0, 3.0])), column(2, &[&[SCALED, 2, 6]]));
    refused::<Numbers>(&column(2, &[&[SCALED + 2, 0xc8, 0x01, 0xd8, 0x04]]), OTHER);
    refused::<Numbers>(&column(2, &[&[SCALED, 0x82, 0x00, 6]]), OTHER);
    refused::<Numbers>(&column(2, &[&[SCALED + 2, 0x82, 0x00, 0x03]]), OTHER);
    let varint = |v: u64| {
        let (mut b, mut len) = ([0u8; 10], 0);
        put_varint(&mut b, &mut len, v);
        b[..len].to_vec()
    };
    for multiple in [i64::MIN, i64::MAX, 9_000_000_000_000_000, -9_000_000_000_000_000] {
        let piece = [&[SCALED][..], &varint(zigzag(multiple)), &varint(zigzag(1))].concat();
        refused::<Numbers>(&column(2, &[&piece]), OTHER);
    }
    let most = 8_999_999_999_999_999i64;
    for most in [most, -most] {
        let piece = [&[SCALED][..], &varint(zigzag(most)), &varint(zigzag(1))].concat();
        assert_eq!(read::<Numbers>(&column(2, &[&piece])).unwrap().0, [most as f64, 1.0]);
    }
    // A text over a zero that is not written as the writer writes one.
    let values = |numbers: &[u8], texts: &[(u64, &str)]| {
        let numbers: Value = read(&column(1, &[numbers])).unwrap();
        let texts =
            texts.iter().map(|(at, t)| Value::Array(vec![Value::Integer((*at).into()), Value::Text((*t).into())]));
        cbor(&Value::Array(vec![numbers, Value::Array(texts.collect())]))
    };
    assert_eq!(cbor(&Values(vec![CellValue::String("a".into())])), values(&[EACH, 0], &[(0, "a")]));
    refused::<Values>(&values(&wide(&[0.0]), &[(0, "a")]), OTHER);
    refused::<Values>(&values(&wide(&[0.0]), &[]), OTHER);

    // The count: in more bytes than it needs, as a number, or none.
    let counted = |count: Value, piece: &[u8]| cbor(&Value::Array(vec![count, Value::Bytes(piece.to_vec())]));
    assert_eq!(read::<Ids>(&counted(told(1), &[1, 7])).unwrap().0, [7]);
    refused::<Ids>(&counted(Value::Bytes(vec![0x81, 0x00]), &[1, 7]), "the count of a column in another form");
    refused::<Ids>(&counted(Value::Bytes(vec![]), &[1, 7]), "cut short");
    refused::<Ids>(&counted(Value::Bytes(vec![1, 0]), &[1, 7]), "the count of a column in another form");
    assert!(read::<Ids>(&counted(Value::Integer(1.into()), &[1, 7])).is_err());
    assert!(read::<Numbers>(&counted(Value::Integer(1.into()), &wide(&[third]))).is_err());
    // A list of one nought, which was the count of a column of nothing,
    // and a string of one byte of nought, which read as that list.
    assert_eq!(cbor(&Ids(vec![])), cbor(&Value::Array(vec![told(0)])));
    assert_eq!(read::<Ids>(&cbor(&Value::Array(vec![told(0)]))).unwrap().0, [0u32; 0]);
    assert!(read::<Ids>(&cbor(&vec![0u32])).is_err(), "the list [0]");
    assert!(read::<Sizes>(&cbor(&vec![0u32])).is_err());
    assert!(read::<Numbers>(&cbor(&vec![0u32])).is_err());
    assert!(read::<Page>(&cbor(&vec![0u32])).is_err());
    assert!(read::<Ids>(&cbor(&Value::Bytes(vec![0]))).is_err(), "a string of one byte");
    assert!(read::<Ids>(&cbor(&Value::Bytes(vec![1, 0]))).is_err());
    // A column of no told length (an array that ends where it says so).
    let untold = |tail: &[u8]| [&[0x9f][..], tail, &[0xff]].concat();
    assert_eq!(read::<Value>(&untold(&[0x41, 0x00])).unwrap(), Value::Array(vec![told(0)]));
    refused::<Ids>(&untold(&[0x41, 0x00]), "of no told length");
    refused::<Ids>(&untold(&[0x41, 0x01, 0x42, 1, 7]), "of no told length");
    refused::<Numbers>(&untold(&[0x41, 0x00]), "of no told length");
    refused::<Page>(&untold(&[0x41, 0x00]), "of no told length");
}

/// A column that tells a count with nothing behind it gets no more room
/// than a megabyte (it got 3 MB for the values of cells, of 39 bytes),
/// and one read in answer to a request holds no more than was asked for:
/// more is refused before any room is made.
#[test]
fn a_column_gets_no_room_by_its_count_alone() {
    use crate::test_alloc::peak_of;
    // A count of 2^40 and the length an array of its pieces has, and no
    // piece.
    let count = 1u64 << 40;
    let mut hostile = vec![0x9b];
    hostile.extend_from_slice(&(1 + count.div_ceil(PIECE as u64)).to_be_bytes());
    hostile.extend_from_slice(&cbor(&told(count)));
    let values = [&[0x82][..], &hostile, &[0x80]].concat();
    for bytes in [&hostile, &values] {
        assert!(matches!(read::<Value>(&bytes[..12]), Err(e) if !e.is_empty()));
    }
    let (read_values, peak) = peak_of(|| read::<Values>(&values));
    assert!(read_values.is_err());
    // (A megabyte, whatever the count.)
    assert_eq!(ROOM, 1 << 20);
    assert!(peak <= ROOM + 4096, "{peak} bytes for the values of cells");
    let (ids, peak) = peak_of(|| read::<Ids>(&hostile));
    assert!(ids.is_err());
    assert!(peak <= ROOM + 4096, "{peak} bytes for ids");
    let (numbers, peak) = peak_of(|| read::<Numbers>(&hostile));
    assert!(numbers.is_err());
    assert!(peak <= ROOM + 4096, "{peak} bytes for numbers");
    let (page, peak) = peak_of(|| read::<Page>(&hostile));
    assert!(page.is_err());
    assert!(peak <= ROOM + 4096, "{peak} bytes for a page");
    // (And all of a megabyte, of a count that large.)
    assert!(peak >= ROOM / 2, "{peak}");

    // Within what was asked for.
    let four = cbor(&Values(vec![CellValue::Number(1.5); 4]));
    assert_eq!(at_most(4, || read::<Values>(&four)).unwrap().0.len(), 4);
    assert_eq!(at_most(5, || read::<Values>(&four)).unwrap().0.len(), 4);
    let (more, peak) = peak_of(|| at_most(3, || read::<Values>(&four)));
    assert!(more.unwrap_err().contains("more than was asked for"));
    assert!(peak <= 4096, "{peak}");
    let (none, peak) = peak_of(|| at_most(0, || read::<Values>(&four)));
    assert!(none.unwrap_err().contains("more than was asked for"));
    assert!(peak <= 4096, "{peak}");
    assert_eq!(at_most(0, || read::<Values>(&cbor(&Values(vec![])))).unwrap().0.len(), 0);
    let (told_more, peak) = peak_of(|| at_most(1000, || read::<Values>(&values)));
    assert!(told_more.unwrap_err().contains("more than was asked for"));
    assert!(peak <= 4096, "{peak}");
    let ids = cbor(&Ids(vec![7; 4]));
    assert!(at_most(3, || read::<Ids>(&ids)).is_err());
    let page = cbor(&Page(vec![CellWrite { coords: vec![1], value: CellValue::Number(2.0) }; 4]));
    assert!(at_most(3, || read::<Page>(&page)).unwrap_err().contains("more than was asked for"));
    assert_eq!(at_most(4, || read::<Page>(&page)).unwrap().0.len(), 4);
    // Room for all of what was asked for is made at once (the list grew
    // by doubling: twice what it kept, at its largest).
    let many = cbor(&Values(vec![CellValue::Number(1.5); 300_000]));
    let kept = 300_000 * std::mem::size_of::<CellValue>();
    let (back, peak) = peak_of(|| at_most(300_000, || read::<Values>(&many)));
    assert_eq!(back.unwrap().0.len(), 300_000);
    assert!(peak <= kept + 8192, "{peak} bytes for values that take {kept}");
    // The bound is that of the read it was set for, and of no other:
    // not of one inside it that sets its own, nor of any after.
    assert_eq!(at_most(3, || at_most(4, || read::<Values>(&four)).map(|_| read::<Values>(&four).is_err())), Ok(true));
    assert_eq!(read::<Values>(&four).unwrap().0.len(), 4);
    let caught = std::panic::catch_unwind(|| at_most(1, || panic!("a read that fails")));
    assert!(caught.is_err());
    assert_eq!(read::<Values>(&four).unwrap().0.len(), 4);
}

/// CBOR without its tags and with every length in the fewest bytes, of
/// the first item of `b` (what the reader of CBOR takes as the same of
/// every message); `None`: a length that is not told, or cut short.
fn plain_cbor(b: &[u8]) -> Option<Vec<u8>> {
    fn head(out: &mut Vec<u8>, major: u8, n: u64) {
        let first = major << 5;
        match n {
            0..=23 => out.push(first | n as u8),
            24..=0xff => out.extend_from_slice(&[first | 24, n as u8]),
            0x100..=0xffff => out.extend_from_slice(&[&[first | 25][..], &(n as u16).to_be_bytes()].concat()),
            0x1_0000..=0xffff_ffff => out.extend_from_slice(&[&[first | 26][..], &(n as u32).to_be_bytes()].concat()),
            _ => out.extend_from_slice(&[&[first | 27][..], &n.to_be_bytes()].concat()),
        }
    }
    fn item(b: &[u8], at: &mut usize, out: &mut Vec<u8>) -> Option<()> {
        let first = *b.get(*at)?;
        *at += 1;
        let (major, info) = (first >> 5, first & 31);
        let n = match info {
            0..=23 => u64::from(info),
            24..=27 => {
                let len = 1usize << (info - 24);
                let mut wide = [0u8; 8];
                wide[8 - len..].copy_from_slice(b.get(*at..*at + len)?);
                *at += len;
                u64::from_be_bytes(wide)
            }
            _ => return None,
        };
        match major {
            0 | 1 | 7 => head(out, major, n),
            2 | 3 => {
                head(out, major, n);
                out.extend_from_slice(b.get(*at..at.checked_add(usize::try_from(n).ok()?)?)?);
                *at += n as usize;
            }
            4 => {
                head(out, major, n);
                for _ in 0..n {
                    item(b, at, out)?;
                }
            }
            6 => item(b, at, out)?,
            _ => return None,
        }
        Some(())
    }
    let (mut at, mut out) = (0, Vec::new());
    item(b, &mut at, &mut out)?;
    Some(out)
}

/// Columns, values and pages damaged at random (a bit or a byte changed,
/// a byte taken out or put in, cut short; one to three times each) are
/// refused or read, and what is read of one is what its writer writes of
/// it: the same bytes, but for what the reader of CBOR takes of every
/// message (a tag before an item, a length in more bytes than it needs,
/// bytes after the message).
/// (Of 300,000 of the values of five cells, 1,210 were read otherwise
/// than written: a text in a list told to be longer than the pair it
/// held, and the texts as an empty string of bytes.)
#[test]
fn damaged_columns_are_refused_or_read_as_their_writer_writes_them() {
    fn damaged<T: Serialize + serde::de::DeserializeOwned>(name: &str, seed: &T, rounds: usize) {
        let good = cbor(seed);
        let mut x = 0x9e37_79b9_7f4a_7c15_u64 ^ good.len() as u64;
        let mut random = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let mut read_of_them = 0;
        for _ in 0..rounds {
            let mut b = good.clone();
            for _ in 0..1 + random() % 3 {
                if b.is_empty() {
                    break;
                }
                let at = (random() % b.len() as u64) as usize;
                match random() % 5 {
                    0 => b[at] ^= 1 << (random() % 8),
                    1 => b[at] = random() as u8,
                    2 => drop(b.remove(at)),
                    3 => b.insert(at, random() as u8),
                    _ => b.truncate(at),
                }
            }
            let Ok(back) = read::<T>(&b) else { continue };
            read_of_them += 1;
            let again = cbor(&back);
            assert!(
                again == b || plain_cbor(&b).is_some_and(|plain| plain == again),
                "{name}: read {b:02x?}, which its writer writes {again:02x?}"
            );
        }
        // (Some are read: a damaged number is a number.)
        assert!(read_of_them > rounds / 100, "{name}: {read_of_them} of {rounds} read");
    }
    let rounds = 20_000;
    damaged("ids", &Ids(vec![1, 2, 3, 4, 5, 6, 7]), rounds);
    damaged("ids of mixed sizes", &Ids((0..40).map(|i| if i % 9 == 0 { 70_000 + i } else { i }).collect()), rounds);
    damaged("ids of two pieces", &Ids((0..600).map(|i| i * 3).collect()), rounds / 4);
    damaged("longs", &Longs(vec![1, u64::MAX, 3, 1 << 40]), rounds);
    damaged("cents", &Numbers((0..20).map(cents).collect()), rounds);
    damaged("whole numbers", &Numbers((0..20).map(|i| i as f64).collect()), rounds);
    let each = vec![0.0, 1.0, 1.5, odd(0), -0.0, f64::INFINITY, f64::NAN, 3.0e10, 0.1];
    damaged("numbers each by itself", &Numbers(each), rounds);
    damaged("numbers of eight bytes", &Numbers(vec![odd(0), odd(1), odd(2)]), rounds);
    let text = |s: &str| CellValue::String(s.into());
    let number = CellValue::Number;
    damaged("values", &Values(vec![number(1.5), text("a b"), number(0.0), text(""), number(cents(3))]), 2 * rounds);
    let cell = |i: u32, value: CellValue| CellWrite { coords: vec![i % 3, i, 7], value };
    damaged("a page of cents", &Page((0..12).map(|i| cell(i, number(cents(i as usize)))).collect()), rounds);
    let mixed = |i: u32| if i % 4 == 1 { text(&format!("t{i}")) } else { number(odd(i as usize)) };
    damaged("a page with texts", &Page((0..12).map(|i| cell(i, mixed(i))).collect()), rounds);
    let ragged = vec![
        CellWrite { coords: vec![1], value: number(2.0) },
        CellWrite { coords: vec![1, 2, 3], value: number(-0.0) },
    ];
    damaged("a page of cells of two lengths", &Page(ragged), rounds);
    damaged("a page of two pieces", &Page((0..600).map(|i| cell(i, number(f64::from(i)))).collect()), rounds / 8);
}
