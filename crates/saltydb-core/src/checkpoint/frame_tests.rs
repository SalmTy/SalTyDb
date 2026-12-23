//! Frames' payloads, state by state: numbers frames at every boundary of
//! their encoding (decoded as encoded and encoded again byte for byte),
//! and every frame of an image cut and damaged under a right checksum
//! (what a writer never writes, or a disk returns with its checksum
//! made right): refused or read, never a panic.

use super::image_tests::{bare_header, end_of, frames_of, image_of, load, small_image};
use super::*;
use crate::store::CellStore;
use crate::test_alloc::peak_of;

/// Encodes, decodes and encodes again: the cells encoded, the same bytes.
fn round(cube: u32, arity: usize, coords: &[ElementId], values: &[f64]) -> Vec<u8> {
    let bytes = encode_numbers(cube, arity, coords, values);
    let (of, ids, numbers) =
        decode_numbers(&bytes).unwrap_or_else(|e| panic!("arity {arity}, {} cells: {e}", values.len()));
    assert_eq!(of, cube);
    assert_eq!(ids, coords, "arity {arity}");
    let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(&numbers), bits(values), "arity {arity}");
    assert_eq!(encode_numbers(cube, arity, &ids, &numbers), bytes, "encoded again");
    bytes
}

/// Where a frame's packed flag is (after three varints) and its value.
fn packed_flag(bytes: &[u8]) -> u8 {
    let mut pos = 0;
    for _ in 0..3 {
        get_varint(bytes, &mut pos).unwrap();
    }
    bytes[pos]
}

/// The kind byte of each value block of a frame of one position of width
/// `width` packed (no ids but 0..n).
fn block_kinds(arity: usize, coords: &[ElementId], values: &[f64]) -> Vec<u8> {
    let bytes = encode_numbers(0, arity, coords, values);
    assert_eq!(decode_numbers(&bytes).unwrap().2.len(), values.len());
    // Walk the frame as the decoder does, noting each block's kind.
    let mut pos = 0;
    get_varint(&bytes, &mut pos).unwrap();
    get_varint(&bytes, &mut pos).unwrap();
    let n = get_varint(&bytes, &mut pos).unwrap() as usize;
    let packed = bytes[pos] == 1;
    pos += 1;
    assert!(packed);
    pos += arity;
    for _ in 0..n {
        get_varint(&bytes, &mut pos).unwrap();
    }
    let mut kinds = Vec::new();
    let mut left = n;
    while left > 0 {
        let count = left.min(128);
        let kind = bytes[pos];
        kinds.push(kind);
        pos += 1;
        if kind == 0 {
            pos += 8 * count;
        } else {
            get_varint(&bytes, &mut pos).unwrap();
            let width = bytes[pos] as usize;
            pos += 1 + (width * count).div_ceil(8);
        }
        left -= count;
    }
    assert_eq!(pos, bytes.len());
    kinds
}

/// Numbers frames at each boundary of their encoding read back as written
/// and encode again to the same bytes: cube numbers at each varint length,
/// keys of 127 bits (packed) and 128 (each position apart), positions of
/// no bits, each width of a position up to 32, keys out of order, equal
/// and far apart, cell counts at the blocks' and the varints' edges, and
/// value blocks of each kind: plain (NaN, infinities, -0.0, subnormals,
/// past the scaled range, the extremes) and scaled at each of the five
/// scales, of no width, one bit and the widest the range allows.
#[test]
fn numbers_frames_at_every_boundary_of_their_encoding_round_trip() {
    for cube in [0, 1, 127, 128, 16_383, 16_384, 2_097_151, 2_097_152, u32::MAX] {
        let bytes = round(cube, 1, &[3], &[1.0]);
        let mut pos = 0;
        assert_eq!(get_varint(&bytes, &mut pos).unwrap(), cube as u128);
        assert_eq!(pos, (32 - cube.leading_zeros()).max(1).div_ceil(7) as usize, "{cube}");
    }
    // Total widths 127 (packed) and 128 (unpacked), and around them.
    for (top, packed) in [([u32::MAX, u32::MAX, u32::MAX, u32::MAX >> 1], 1), ([u32::MAX; 4], 0)] {
        let coords: Vec<ElementId> = [[0, 0, 0, 0], [1, 2, 3, 4], top, [5, 0, 7, 0]].concat();
        let bytes = round(9, 4, &coords, &[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(packed_flag(&bytes), packed, "{top:?}");
    }
    for arity in 1..=6usize {
        // Every position of no bits (all ids 0), then each position alone
        // at each width.
        round(1, arity, &vec![0; arity * 3], &[1.0, 2.0, 3.0]);
        for p in 0..arity {
            for width in 1..=32u32 {
                let top = if width == 32 { u32::MAX } else { (1 << width) - 1 };
                let mut coords = vec![0; arity * 2];
                coords[arity + p] = top;
                let bytes = round(2, arity, &coords, &[5.0, 6.0]);
                assert_eq!(packed_flag(&bytes), 1);
            }
        }
    }
    // Keys out of order, the same key twice, from the top to nothing.
    round(3, 2, &[9, 9, 1, 1, 1, 1, u32::MAX, 7, 0, 0], &[1.0, 2.0, 3.0, 4.0, 5.0]);
    let wide: Vec<ElementId> = [[u32::MAX; 5], [0; 5], [u32::MAX, 0, u32::MAX, 0, 1]].concat();
    assert_eq!(packed_flag(&round(3, 5, &wide, &[1.0, 2.0, 3.0])), 0);
    // Cell counts at the blocks' edges (128) and the varints' (128, 16,384).
    for n in [1usize, 2, 127, 128, 129, 255, 256, 257, 16_383, 16_384, 16_385] {
        let coords: Vec<ElementId> = (0..n as u32).collect();
        let values: Vec<f64> = (0..n).map(|i| (i % 97) as f64 * 0.5).collect();
        let bytes = round(4, 1, &coords, &values);
        let mut pos = 0;
        get_varint(&bytes, &mut pos).unwrap();
        get_varint(&bytes, &mut pos).unwrap();
        assert_eq!(get_varint(&bytes, &mut pos).unwrap(), n as u128);
        assert_eq!(block_kinds(1, &coords, &values).len(), n.div_ceil(128), "{n}");
    }
    // Plain values.
    let plain = [
        f64::NAN,
        -f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -0.0,
        f64::MIN_POSITIVE / 4.0,
        f64::MAX,
        f64::MIN,
        9.0e15,
        -9.0e15,
        1.0 / 3.0,
        i64::MAX as f64,
        i64::MIN as f64,
    ];
    for v in plain {
        assert_eq!(block_kinds(1, &[0], &[v]), [0], "{v}");
        round(5, 1, &[0, 1], &[v, 1.0]);
    }
    // Just inside the scaled range.
    assert_eq!(block_kinds(1, &[0, 1], &[8_999_999_999_999_999.0, -8_999_999_999_999_999.0]), [1]);
    // Each scale at no width, one bit and its widest.
    for s in 0..SCALES {
        let pow = POW10[s];
        let at = |i: i64| i as f64 / pow;
        // (A value that needs the scale: not a multiple of the one before.)
        let odd = at(7);
        for values in [vec![odd; 5], vec![odd, at(8), odd], vec![at(-8_999_999_999_999), odd, at(8_999_999_999_999)]] {
            let coords: Vec<ElementId> = (0..values.len() as u32).collect();
            let kinds = block_kinds(1, &coords, &values);
            assert_eq!(kinds, [1 + s as u8], "scale {s}: {values:?}");
            round(6, 1, &coords, &values);
        }
    }
    // A block of each kind in one frame, the last one short.
    let mut values: Vec<f64> = (0..128).map(|i| i as f64).collect();
    values.extend((0..128).map(|i| i as f64 + 0.5));
    values.extend((0..128).map(|i| i as f64 / 3.0));
    values.extend([1.25, 2.5]);
    let coords: Vec<ElementId> = (0..values.len() as u32).collect();
    assert_eq!(block_kinds(1, &coords, &values), [1, 2, 0, 3]);
    round(7, 1, &coords, &values);
}

/// Numbers frames no writer writes, their checksum right, are refused,
/// not a panic or room made for what they say: a position wider than an
/// id, keys of more than 127 bits said packed, more cells or positions
/// than the frame has bytes, a key or an id past its range, a scale or a
/// width no block has, and bytes after the last cell (a run frame read as
/// numbers frame of no cells, its run lost, was read so).
#[test]
fn numbers_frames_no_writer_writes_are_refused() {
    let refused = |b: &[u8], what: &str| {
        let r = std::panic::catch_unwind(|| decode_numbers(b).map(|c| c.2.len()));
        assert!(matches!(r, Ok(Err(_))), "{what}: {r:?}");
    };
    let frame = |head: &[u128], rest: &[u8]| {
        let mut b = Vec::new();
        for &x in head {
            put_varint(&mut b, x);
        }
        b.extend_from_slice(rest);
        b
    };
    // cube, arity, n, then the packed flag, widths and keys.
    refused(&frame(&[0, 1, 1], &[1, 33, 0, 0]), "a position of 33 bits");
    refused(&frame(&[0, 1, 1], &[1, 200, 2, 0]), "a position of 200 bits");
    refused(&frame(&[0, 5, 1], &[1, 32, 32, 32, 32, 1, 2, 0]), "129 bits packed");
    refused(&frame(&[0, 4, 1], &[1, 32, 32, 32, 32, 2, 0]), "128 bits packed");
    // (127 bits, the most a writer packs, are read.)
    let most = frame(&[0, 4, 1], &[[1u8, 32, 32, 32, 31, 2, 0].as_slice(), &1.5f64.to_le_bytes()].concat());
    assert_eq!(decode_numbers(&most).unwrap(), (0, vec![1, 0, 0, 0], vec![1.5]));
    refused(&frame(&[0, 1, 1 << 60], &[1, 1, 2]), "more cells than bytes");
    refused(&frame(&[0, 1 << 40, 0], &[0]), "more positions than bytes");
    refused(&frame(&[0, 1 << 62, 1 << 62], &[0]), "more of both than memory");
    let mut key = Vec::new();
    put_varint(&mut key, zigzag(1 << 40));
    refused(&frame(&[0, 1, 1], &[[1u8, 32].as_slice(), &key, &[0]].concat()), "a key past its bits");
    let mut neg = Vec::new();
    put_varint(&mut neg, zigzag(-1));
    refused(&frame(&[0, 1, 1], &[[1u8, 4].as_slice(), &neg, &[0]].concat()), "a key below 0");
    refused(&frame(&[0, 2, 1], &[[0u8].as_slice(), &key, &[0, 0]].concat()), "an id past 32 bits");
    refused(&frame(&[0, 2, 1], &[[0u8].as_slice(), &neg, &[0, 0]].concat()), "an id below 0");
    let mut huge = Vec::new();
    put_varint(&mut huge, u128::MAX);
    let two = [[0u8].as_slice(), &huge, &huge, &huge, &huge, &[0]].concat();
    refused(&frame(&[0, 2, 2], &two), "ids that overflow summed");
    // (The widest scale a block has, ten places, is read.)
    assert_eq!(decode_numbers(&frame(&[0, 1, 1], &[1, 1, 0, 11, 14, 0])).unwrap(), (0, vec![0], vec![7e-10]));
    refused(&frame(&[0, 1, 1], &[1, 1, 0, 12, 0, 0, 0]), "scale 11");
    refused(&frame(&[0, 1, 1], &[1, 1, 0, 1, 0, 65, 0]), "width 65");
    // Bytes after the last cell.
    let good = encode_numbers(3, 2, &[1, 2, 3, 4], &[1.0, 2.0]);
    decode_numbers(&good).unwrap();
    refused(&[good.as_slice(), &[0]].concat(), "a byte after the cells");
    // A run frame's payload is not read as numbers.
    let mut s = crate::store::CellStore::new(2, &[4, 4]);
    let cells: Vec<(Vec<ElementId>, f64)> = (0..16).map(|i| (vec![i % 4, i / 4], i as f64 + 1.0)).collect();
    let refs: Vec<(&[ElementId], f64)> = cells.iter().map(|(k, v)| (&k[..], *v)).collect();
    s.set_numbers_as_run(&refs).unwrap();
    s.run_frames(|f| {
        refused(&encode_run(0, &f), "a run frame");
        Ok::<_, ()>(())
    })
    .unwrap();
}

/// A numbers frame that says more positions than its cube has, or more
/// cells than a frame is given, its checksum right, is refused before room
/// is made for them. (A frame of a megabyte whose positions take no bits
/// said a million cells of a million positions: four terabytes were asked
/// for, and the process ended.) A frame of as many cells as a frame is
/// given, all but one position of them 0, is read.
#[test]
fn numbers_frames_that_say_more_than_they_can_hold_are_refused_without_room_made() {
    let frame = |cube: u128, arity: usize, n: usize| {
        let mut b = Vec::new();
        for x in [cube, arity as u128, n as u128] {
            put_varint(&mut b, x);
        }
        b.push(1);
        b.resize(1_000_100, 0);
        b
    };
    let image = |numbers: Vec<u8>| {
        let header =
            frames_of(&write_image(Vec::new(), &bare_header(&[3]), &[&CellStore::new(3, &[4, 4, 4])], None).unwrap());
        image_of(&[header[0].clone(), (NUMBERS, numbers), (END, end_of(2))])
    };
    let caps = [vec![4, 4, 4]];
    let loaded = |numbers: Vec<u8>| {
        let image = image(numbers);
        let (r, room) = peak_of(|| load(&image, None, &caps).map(|_| ()).map_err(|e| e.to_string()));
        // (The frame itself is held.)
        assert!(room < 3 << 20, "{room} bytes held");
        r
    };
    let e = loaded(frame(0, 1_000_000, 1_000_000)).unwrap_err();
    assert!(e.contains("a numbers frame of 1000000 positions for a cube of 3"), "{e}");
    for (cube, arity, n) in [(0, 1_000_000, 1000), (0, 4, 10), (0, 2, 10), (0, 0, 10)] {
        let e = loaded(frame(cube, arity, n)).unwrap_err();
        assert!(e.contains(&format!("of {arity} positions for a cube of 3")), "{e}");
    }
    for cube in [1, u128::from(u32::MAX), 1 << 32] {
        assert!(loaded(frame(cube, 3, 10)).is_err(), "cube {cube}");
    }
    assert!(loaded(frame(0, 3, 1_000_000)).is_err());
    // The most cells a frame is given, and one more.
    for (n, read) in [(CHUNK, true), (CHUNK + 1, false)] {
        let coords: Vec<ElementId> = (0..n as u32).flat_map(|i| [0, i, 0]).collect();
        let bytes = encode_numbers(0, 3, &coords, &vec![1.0; n]);
        assert_eq!(decode_numbers(&bytes).is_ok_and(|c| c.1 == coords), read, "{n} cells");
    }
}

/// Each frame of a small image (header, model piece, layout, runs, count,
/// numbers, cells, end) cut at every length and with a bit of each byte
/// flipped (of a run frame's filter, a fifth of them), its checksum made right, is refused or read; never a panic.
/// Frames with bytes after their payload are refused, and frames whose
/// length the format fixes at any other.
#[test]
fn every_frame_cut_or_damaged_under_a_right_checksum_is_refused_or_read() {
    let (image, caps) = small_image();
    let frames = frames_of(&image);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut panics = Vec::new();
    let mut tried = 0usize;
    let mut kinds = std::collections::BTreeSet::new();
    for i in 0..frames.len() {
        let (kind, payload) = &frames[i];
        kinds.insert(*kind);
        let mut tries: Vec<Vec<u8>> = (0..payload.len()).map(|cut| payload[..cut].to_vec()).collect();
        // (Past its first 512 bytes, a long payload's filter words: every
        // fifth.)
        tries.extend((0..payload.len()).filter(|at| *at < 512 || at % 5 == 0).map(|at| {
            let mut p = payload.clone();
            p[at] ^= 1 << (at % 8);
            p
        }));
        tries.push([payload.as_slice(), &[0]].concat());
        for (j, p) in tries.into_iter().enumerate() {
            let mut f = frames.clone();
            f[i].1 = p;
            if f[i].0 == END {
                // (Its count is what is damaged.)
            } else {
                let n = f.len() as u64 - 1;
                f.last_mut().unwrap().1 = end_of(n);
            }
            let damaged = image_of(&f);
            tried += 1;
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = load(&damaged, None, &caps);
                let _ = decode(&damaged[..]);
            }));
            if let Err(e) = r {
                let why = e.downcast_ref::<String>().cloned().or(e.downcast_ref::<&str>().map(|s| s.to_string()));
                let how = if j < payload.len() { format!("cut to {j}") } else { format!("flip {}", j - payload.len()) };
                panics.push(format!("frame {i} (kind {kind}) {how}: {why:?}"));
            }
        }
    }
    std::panic::set_hook(hook);
    assert!(panics.is_empty(), "{} of {tried}: {:#?}", panics.len(), &panics[..panics.len().min(20)]);
    for k in [HEADER, CATALOG, LAYOUT, RUN, COUNT, NUMBERS, CELLS, END] {
        assert!(kinds.contains(&k), "kind {k} in {kinds:?}");
    }
    // Every frame with a byte after its payload: refused.
    for i in 0..frames.len() {
        let mut f = frames.clone();
        f[i].1.push(0);
        let e = load(&image_of(&f), None, &caps).err();
        assert!(e.is_some(), "frame {i} (kind {}) with a byte after it read", f[i].0);
    }
    // Run, filter and count references and layouts of any other length.
    let header = frames[0].clone();
    for (kind, len) in [(RUNREF, RUNREF_LEN), (FILTERREF, 12), (COUNT, 12)] {
        for l in [len - 1, len + 1] {
            let f = vec![header.clone(), (kind, vec![0; l]), (END, end_of(2))];
            let dir = tempfile::tempdir().unwrap();
            let e = load(&image_of(&f), Some(dir.path()), &caps).err().expect("refused");
            assert!(!e.to_string().contains("outside"), "{kind} of {l} bytes: {e}");
        }
    }
    let layout = frames.iter().find(|(k, _)| *k == LAYOUT).unwrap().1.clone();
    let mut tin = TablesIn::default();
    assert!(tin.frame(&[layout.as_slice(), &[0, 0, 0, 0]].concat()).is_err(), "a layout frame with bytes after it");
}
