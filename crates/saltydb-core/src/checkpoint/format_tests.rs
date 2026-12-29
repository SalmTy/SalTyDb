//! What format 15 of the image writes otherwise than the one before it,
//! shape by shape: a cells frame (texts alone), a run ref frame (24
//! bytes), the header (a cube's definition without lists of cells, the
//! catalog position always) and a
//! prepared transaction's writes (their cells one block of bytes at ids). Each to the byte, read back from
//! seeded random contents and written again as the same bytes, refused in
//! the forms no writer writes (the one before this format's among them),
//! and damaged under a right checksum: refused or read, never a panic,
//! and no room made for what a damaged count says.

use super::golden_model::{as_run, cells_of, grid};
use super::image_tests::{
    bare_header, end_of, frames_of, image_of, image_of_header, load, model_bytes, text_cells, text_frame,
};
use super::*;
use crate::ops::{cell_frame, AddressedElement, CellWrite, NamedCells, Op};
use crate::store::CellStore;
use crate::test_alloc::peak_of;
use crate::test_panics::Quiet;
use crate::value::CellValue;
use std::collections::BTreeMap;

/// A seeded generator (xorshift).
pub(crate) struct Gen(pub u64);

impl Gen {
    pub(crate) fn below(&mut self, n: usize) -> usize {
        self.0 = crate::xorshift(self.0);
        (self.0 % n as u64) as usize
    }

    /// A text of up to `most` letters, of one byte and of several.
    pub(crate) fn text(&mut self, most: usize) -> String {
        const LETTERS: [&str; 12] =
            ["a", "Z", " ", "0", "\"", "\\", "\n", "\u{e9}", "\u{df}", "\u{6771}", "\u{1f600}", "'"];
        (0..1 + self.below(most)).map(|_| LETTERS[self.below(LETTERS.len())]).collect()
    }
}

fn cbor(v: &impl Serialize) -> Vec<u8> {
    let mut b = Vec::new();
    ciborium::into_writer(v, &mut b).unwrap();
    b
}

/// What a closure that may panic gives, and the most bytes it held at
/// once (`None`: it panicked).
fn tried<R>(f: impl FnOnce() -> R) -> (Option<R>, usize) {
    peak_of(|| std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok())
}

/// Runs `f` with panics kept off the test's output.
fn quietly(f: impl FnOnce()) {
    let r = {
        let _quiet = Quiet::begin();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
    };
    if let Err(e) = r {
        // (Said again, now that panics are told.)
        let why = e.downcast_ref::<String>().cloned().or(e.downcast_ref::<&str>().map(|s| s.to_string()));
        panic!("{}", why.unwrap_or_default());
    }
}

/// An image of a header for cubes of `arities` and these frames.
fn image_with(arities: &[usize], frames: Vec<(u8, Vec<u8>)>) -> Vec<u8> {
    let mut f = vec![frames_of(&image_of_header(&bare_header(arities)))[0].clone()];
    f.extend(frames);
    let n = f.len() as u64;
    f.push((END, end_of(n)));
    image_of(&f)
}

// ----- cells frames -----

/// A cells frame is its cube, its texts' ids one after the other and the
/// texts, and nothing else, to the byte (it wrote two empty lists of
/// numbers beside them, 42 bytes a frame).
#[test]
fn a_cells_frame_is_its_cube_its_ids_and_its_texts_to_the_byte() {
    let numbers = CellStore::new(1, &[2]);
    let mut texts = CellStore::new(2, &[4, 4]);
    texts.set_text(&[1, 3], "\u{e9}t\u{e9}");
    let image = write_image(Vec::new(), &bare_header(&[1, 2]), &[&numbers, &texts], None).unwrap();
    let frames = frames_of(&image);
    assert_eq!(frames.iter().map(|(k, _)| *k).collect::<Vec<_>>(), [HEADER, CELLS, END]);
    let want: Vec<u8> = [
        &[0xa3][..],
        &[0x64],
        b"cube",
        &[0x01],
        &[0x66],
        b"coords",
        &[0x82, 0x01, 0x03],
        &[0x66],
        b"values",
        &[0x81, 0x65],
        "\u{e9}t\u{e9}".as_bytes(),
    ]
    .concat();
    assert_eq!(frames[1].1, want);
    assert_eq!(text_frame(1, vec![1, 3], vec!["\u{e9}t\u{e9}".into()]), want, "from lists of its own as from slices");
}

/// Stores of seeded random texts (one to four positions, one text to
/// several hundred, letters of one byte and of several) beside a store of
/// numbers: every cells frame read is written again as the same bytes,
/// names its cube and holds texts alone; the image loads and decodes as
/// the stores' cells.
#[test]
fn cells_frames_of_random_texts_read_back_as_written() {
    let mut g = Gen(0x0015_7e87);
    for round in 0..60 {
        let arity = 1 + g.below(4);
        let caps: Vec<usize> = (0..arity).map(|_| 2 + g.below(30)).collect();
        let mut texts = CellStore::new(arity, &caps);
        let n = [1, 2, 17, 400][g.below(4)];
        for _ in 0..n {
            let at: Vec<ElementId> = caps.iter().map(|&c| g.below(c) as ElementId).collect();
            texts.set_text(&at, &g.text(30));
        }
        let mut numbers = CellStore::new(2, &[50, 50]);
        for i in 0..g.below(40) as u32 {
            numbers.set_number(&[i, i % 7], f64::from(i) + 0.5);
        }
        let stores = [&numbers, &texts, &numbers];
        let image = write_image(Vec::new(), &bare_header(&[2, arity, 2]), &stores, None).unwrap();
        let mut held = 0;
        for (kind, buf) in frames_of(&image) {
            if kind == CELLS {
                let t = text_cells(&buf);
                assert_eq!(t.cube, 1, "round {round}");
                assert_eq!(t.coords.len(), t.values.len() * arity, "round {round}");
                held += t.values.len();
                assert_eq!(text_frame(t.cube, t.coords, t.values), buf, "round {round}: written again");
            }
        }
        assert_eq!(held, texts.text_len(), "round {round}");
        let all = vec![vec![50, 50], caps.clone(), vec![50, 50]];
        let (_, back) = load(&image, None, &all).unwrap();
        assert_eq!(cells_of(&back[1]), cells_of(&texts), "round {round}");
        assert_eq!(cells_of(&back[0]), cells_of(&numbers), "round {round}");
        let decoded = decode_cells(&image[..]).unwrap().1;
        assert_eq!(decoded[1].text_values.len(), texts.text_len(), "round {round}");
        assert!(decoded[1].numeric_values.is_empty() && decoded[0].text_values.is_empty(), "round {round}");
    }
}

/// Cells frames no writer writes are refused: one of no text, one of
/// more texts than a frame holds, the frame as format 14 wrote it (its
/// lists of numbers beside its texts, under other names), numbers where
/// its texts are, a frame without one of its three parts, and bytes after
/// it. One of exactly a frame's texts is read.
#[test]
fn cells_frames_no_writer_writes_are_refused() {
    use ciborium::Value;
    let refused = |payload: Vec<u8>| {
        let image = image_with(&[1], vec![(CELLS, payload)]);
        let a = load(&image, None, &[vec![70_000]]).err().map(|e| e.to_string());
        let b = decode(&image[..]).err().map(|e| e.to_string());
        assert_eq!(a, b, "loaded and decoded alike");
        a
    };
    let text = |t: &str| Value::Text(t.to_string());
    let ids = |n: usize| Value::Array((0..n).map(|i| Value::from(i as u32)).collect());
    let strings = |n: usize| Value::Array((0..n).map(|_| text("t")).collect());
    let frame = |fields: Vec<(&str, Value)>| cbor(&Value::Map(fields.into_iter().map(|(k, v)| (text(k), v)).collect()));
    let whole = |n: usize| frame(vec![("cube", 0.into()), ("coords", ids(n)), ("values", strings(n))]);
    assert_eq!(refused(whole(1)), None, "as written, it is read");
    assert_eq!(refused(whole(CHUNK)), None, "a frame's worth is read");
    let said = |payload: Vec<u8>, what: &str| {
        let e = refused(payload).unwrap_or_else(|| panic!("{what}: read"));
        assert!(e.starts_with("Stored data: image"), "{what}: {e}");
        e
    };
    assert!(said(whole(0), "no text").contains("a cells frame of 0 cells"));
    assert!(said(whole(CHUNK + 1), "more than a frame").contains("a cells frame of 65537 cells"));
    let before = frame(vec![
        ("cube", 0.into()),
        ("numeric_coords", ids(0)),
        ("numeric_values", ids(0)),
        ("text_coords", ids(1)),
        ("text_values", strings(1)),
    ]);
    assert!(said(before, "the frame of format 14").contains("missing field"));
    let numbers =
        frame(vec![("cube", 0.into()), ("coords", ids(1)), ("values", Value::Array(vec![Value::Float(2.5)]))]);
    assert!(said(numbers, "numbers in a cells frame").contains("image decode"));
    for part in ["cube", "coords", "values"] {
        let mut fields = vec![("cube", Value::from(0)), ("coords", ids(1)), ("values", strings(1))];
        fields.retain(|(k, _)| *k != part);
        assert!(said(frame(fields), part).contains(&format!("missing field `{part}`")), "without {part}");
    }
    assert!(said([whole(1), vec![0]].concat(), "a byte after it").contains("bytes after the value"));
}

/// A cells frame cut at every length, with every byte changed three ways
/// and with a byte put in anywhere, its checksum made right, is refused
/// or read; never a panic, and never more room than a megabyte or two
/// made for it (a count of texts damaged to billions under a right
/// checksum).
#[test]
fn a_cells_frame_damaged_under_a_right_checksum_is_refused_or_read() {
    let mut g = Gen(0x000c_e115);
    let coords: Vec<ElementId> = (0..40).map(|_| g.below(300) as ElementId).collect();
    let values: Vec<String> = (0..20).map(|_| g.text(12)).collect();
    let payload = text_frame(0, coords, values);
    let mut tries: Vec<Vec<u8>> = (0..payload.len()).map(|cut| payload[..cut].to_vec()).collect();
    for at in 0..payload.len() {
        for mask in [0x01, 0x80, 0xff] {
            let mut p = payload.clone();
            p[at] ^= mask;
            tries.push(p);
        }
        let mut p = payload.clone();
        p.insert(at, g.below(256) as u8);
        tries.push(p);
    }
    let caps = vec![vec![300usize, 300]];
    let (mut read, mut refused) = (0, 0);
    quietly(|| {
        for (i, p) in tries.into_iter().enumerate() {
            let image = image_with(&[2], vec![(CELLS, p)]);
            let (loaded, room) = tried(|| load(&image, None, &caps).is_ok());
            let loaded = loaded.unwrap_or_else(|| panic!("try {i}: a panic loading"));
            assert!(room < 4 << 20, "try {i}: {room} bytes held at once");
            let (decoded, room) = tried(|| decode_cells(&image[..]).is_ok());
            assert_eq!(decoded, Some(loaded), "try {i}: decoded as loaded");
            assert!(room < 4 << 20, "try {i}: {room} bytes held at once decoding");
            if loaded {
                read += 1
            } else {
                refused += 1
            }
        }
    });
    // (Most are refused; a letter changed to another is read.)
    assert!(refused > read && read > 0, "{refused} refused, {read} read");
}

// ----- numbers frames -----

/// Blocks of seeded random numbers of up to thirteen places, some with a
/// number no scale holds put in anywhere: the scale a block is written at
/// is the least, up to four places, that holds every value (as trying each
/// scale on the whole block finds it), and frames of them read back bit
/// for bit and are written again as the same bytes. Amounts of up to four
/// places take less than half of eight bytes a value; those of more are
/// plain numbers.
#[test]
fn numbers_of_any_places_are_packed_at_the_least_scale_that_holds_them() {
    let mut g = Gen(0x5ca1e);
    let mut found = [0usize; SCALES + 1];
    for round in 0..600 {
        let places = g.below(14);
        let n = [1, 2, 127, 128, 129, 300][g.below(6)];
        let most = [10, 100_000, 1 << 30][g.below(3)];
        let odd = [f64::NAN, -0.0, 1.0 / 3.0, f64::INFINITY, 1e300, 5e-324];
        let mut values: Vec<f64> = (0..n)
            .map(|_| {
                let v = g.below(most) as f64 / 10f64.powi(g.below(places + 1) as i32);
                if g.below(3) == 0 && v != 0.0 {
                    -v
                } else {
                    v
                }
            })
            .collect();
        if g.below(3) == 0 {
            let at = g.below(n);
            values[at] = odd[g.below(odd.len())];
        }
        for block in values.chunks(128) {
            let each = (0..SCALES).find_map(|s| crate::store::scaled_block(block, s).map(|(lo, hi)| (s, lo, hi)));
            assert_eq!(scaled(block), each, "round {round}: {block:?}");
            found[each.map_or(SCALES, |(s, ..)| s)] += 1;
        }
        let coords: Vec<ElementId> = (0..n as u32).collect();
        let bytes = encode_numbers(3, 1, &coords, &values);
        let (cube, ids, back) = decode_numbers(&bytes).unwrap();
        assert_eq!((cube, &ids), (3, &coords));
        let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&back), bits(&values), "round {round}");
        assert_eq!(encode_numbers(cube, 1, &ids, &back), bytes, "round {round}: written again");
    }
    assert!(found.iter().all(|&n| n > 0), "a scale never taken: {found:?}");
    let coords: Vec<ElementId> = (0..1280).collect();
    for places in 0..=10 {
        let values: Vec<f64> = (0..1280u32).map(|i| f64::from(i * 7919 % 100_000 + 1) / 10f64.powi(places)).collect();
        let bytes = encode_numbers(0, 1, &coords, &values).len();
        assert_eq!(bytes < 1280 * 4, places <= 4, "{places} places: {bytes} bytes");
        assert!(places <= 4 || bytes > 1280 * 8, "{places} places: {bytes} bytes");
    }
}

// ----- run ref frames -----

/// An image of two cubes with a run each in run files of `dir`: the
/// stores, their capacities, and the image's frames.
#[allow(clippy::type_complexity)]
fn with_run_files(dir: &Path) -> (Vec<CellStore>, Vec<Vec<usize>>, Vec<(u8, Vec<u8>)>) {
    let mut a = CellStore::new(2, &[6, 5]);
    as_run(&mut a, &grid(&[6, 5], |i| i as f64 * 0.5 + 1.0));
    let mut b = CellStore::new(1, &[40]);
    as_run(&mut b, &grid(&[40], |i| i as f64 + 0.25));
    as_run(&mut b, &[(vec![3], 9.0), (vec![4], 0.0)]);
    let next = std::sync::atomic::AtomicU64::new(1);
    let files = RunFiles::new(dir, &next);
    let image = write_image(Vec::new(), &bare_header(&[2, 1]), &[&a, &b], Some(&files)).unwrap();
    (vec![a, b], vec![vec![6, 5], vec![40]], frames_of(&image))
}

/// A run ref frame is 24 bytes: the cube, the run's number among the
/// store's, the run file's id and the store's stored cell count (it held
/// the count of the store's runs as well, which nothing read). One of
/// another length is refused, the 28 bytes of format 14 among them.
#[test]
fn a_run_ref_frame_is_24_bytes_and_one_of_another_length_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (stores, caps, frames) = with_run_files(dir.path());
    let runs = runs_dir(dir.path());
    let refs: Vec<&Vec<u8>> = frames.iter().filter(|(k, _)| *k == RUNREF).map(|(_, b)| b).collect();
    let ids: Vec<u64> = refs.iter().map(|b| u64::from_le_bytes(b[8..16].try_into().unwrap())).collect();
    let said = |cube: u32, run: u32, file: u64, live: usize| {
        [&cube.to_le_bytes()[..], &run.to_le_bytes(), &file.to_le_bytes(), &(live as u64).to_le_bytes()].concat()
    };
    let (la, lb) = (stores[0].numeric_len(), stores[1].numeric_len());
    assert_eq!((la, lb), (30, 39), "the second store's second run removes a cell of its first");
    assert_eq!(refs, [&said(0, 0, ids[0], la), &said(1, 0, ids[1], lb), &said(1, 1, ids[2], lb)]);
    assert!(ids[0] < ids[1] && ids[1] < ids[2], "a file a run, as they were written");
    let read = |f: &[(u8, Vec<u8>)]| load(&image_of(f), Some(&runs), &caps);
    let (_, back) = read(&frames).unwrap();
    assert_eq!((cells_of(&back[0]), cells_of(&back[1])), (cells_of(&stores[0]), cells_of(&stores[1])));
    let at = frames.iter().position(|(k, _)| *k == RUNREF).unwrap();
    let with = |payload: Vec<u8>| {
        let mut f = frames.clone();
        f[at].1 = payload;
        read(&f).err().map(|e| e.to_string())
    };
    // The frame as format 14 wrote it: the count of runs after the run.
    let mut before = refs[0].clone();
    before.splice(8..8, 1u32.to_le_bytes());
    assert_eq!(before.len(), 28);
    let e = with(before).expect("the frame of format 14 read");
    assert!(e.contains("malformed frame of kind 6 (28 bytes)"), "{e}");
    for len in [0, 8, 23, 25, 32] {
        let mut p = refs[0].clone();
        p.resize(len, 0);
        let e = with(p).unwrap_or_else(|| panic!("{len} bytes read"));
        assert!(e.contains(&format!("malformed frame of kind 6 ({len} bytes)")), "{e}");
    }
    assert_eq!(with(refs[0].clone()), None);
}

/// A run ref frame with any bit of it changed under a right checksum is
/// refused or read, never a panic: its run's number or the cell count
/// changed, it is refused or read as the cells written. (Its cube changed
/// to another cube of the image, or its file to another run's, the run
/// is read as that cube's or the other run as this one: nothing in a run
/// file says whose it is. The frame's checksum is what tells damage.)
#[test]
fn a_run_ref_frame_damaged_under_a_right_checksum_is_refused_or_reads_the_same_cells() {
    let dir = tempfile::tempdir().unwrap();
    let (stores, caps, frames) = with_run_files(dir.path());
    let runs = runs_dir(dir.path());
    let want: Vec<_> = stores.iter().map(cells_of).collect();
    let places: Vec<usize> = (0..frames.len()).filter(|i| frames[*i].0 == RUNREF).collect();
    assert_eq!(places.len(), 3);
    let (mut refused, mut read) = (std::collections::BTreeMap::<String, usize>::new(), 0);
    quietly(|| {
        for &at in &places {
            for bit in 0..RUNREF_LEN * 8 {
                let mut f = frames.clone();
                f[at].1[bit / 8] ^= 1 << (bit % 8);
                let image = image_of(&f);
                let (got, room) = tried(|| load(&image, Some(&runs), &caps));
                let got = got.unwrap_or_else(|| panic!("frame {at}, bit {bit}: a panic"));
                assert!(room < 4 << 20, "frame {at}, bit {bit}: {room} bytes held at once");
                match got {
                    Err(e) => {
                        let e = e.to_string();
                        let what = ["unknown cube", "out of order", "given twice", "run file", "file", "layout", "run"]
                            .into_iter()
                            .find(|w| e.contains(w))
                            .unwrap_or_else(|| panic!("frame {at}, bit {bit}: {e}"));
                        *refused.entry(what.to_string()).or_default() += 1;
                    }
                    Ok((_, back)) => {
                        let got: Vec<_> = back.iter().map(cells_of).collect();
                        let named_only = bit < 32 || (64..128).contains(&bit);
                        assert!(named_only || got == want, "frame {at}, bit {bit}: read as other cells");
                        read += 1;
                    }
                }
            }
        }
    });
    // (A cube changed: unknown, or the other cube's, whose run it is not.
    // A run's number changed: out of order, or the number of the run
    // before it, given twice (the second run took the first's place, and
    // the store read without the first's cells). A file's id changed: no
    // such file, or another run's.)
    assert!(refused["unknown cube"] >= 3 * 30, "{refused:?}");
    assert!(refused["out of order"] >= 3 * 31, "{refused:?}");
    assert_eq!(refused["given twice"], 1, "{refused:?}");
    assert!(refused.values().sum::<usize>() >= 3 * 120, "{refused:?}, {read} read");
}

// ----- the header -----

/// A cube's definition in the header is its eight fields (it held four
/// lists of cells besides, always empty: 58 bytes a cube), and the header
/// says the catalog position whatever it is. Headers of seeded random
/// contents read back as written and are written again as the same
/// bytes.
#[test]
fn headers_of_random_contents_read_back_as_written() {
    use ciborium::Value;
    let mut g = Gen(0x4ead);
    for round in 0..80 {
        let cubes = g.below(4);
        let mut h = bare_header(&(0..cubes).map(|_| 1 + g.below(3)).collect::<Vec<_>>());
        h.lsn = [0, 23, 24, 70_000, u64::MAX][g.below(5)];
        h.catalog_lsn = [0, 1, 255, 256, u64::MAX][g.below(5)];
        h.decisions_dropped = g.below(1000) as u64;
        h.shard_lsns = (0..g.below(3)).map(|s| (s as u32, g.below(1 << 20) as u64)).collect();
        h.decisions = (0..g.below(3)).map(|_| (g.text(8), g.below(2) == 0)).collect();
        h.awaiting = (0..g.below(3)).map(|_| (g.text(8), (0..g.below(3) as u32).collect())).collect();
        h.locks = (0..g.below(3)).map(|_| (crate::ops::LockTarget::Cube(g.text(6)), g.text(6))).collect();
        if g.below(2) == 0 {
            h.cluster = Some(crate::config::ClusterMembership {
                cluster: g.below(1 << 30) as u64,
                next: 2,
                nodes: vec![crate::config::MemberNode { id: 1, name: g.text(5), address: "a:1".into() }],
                shards: vec![vec![1]],
                lost: Vec::new(),
            });
        }
        for c in &mut h.cubes {
            c.name = g.text(10);
            c.created_ms = g.below(1 << 30) as u64;
            c.data_updated_ms = g.below(1 << 30) as u64;
            c.shard = g.below(5) as u32;
            c.rules = (g.below(2) == 0).then(|| g.text(40));
            c.moved = (g.below(3) == 0).then(|| crate::cube::Moved {
                staged: g.text(6),
                staged_created_ms: 5,
                shard: 3,
                pages: g.below(100) as u64,
            });
        }
        let image = image_of_header(&h);
        let frames = frames_of(&image);
        let Value::Map(head) = ciborium::from_reader::<Value, _>(&frames[0].1[..]).unwrap() else { panic!("a map") };
        let field = |name: &str| head.iter().find(|(k, _)| k.as_text() == Some(name)).map(|(_, v)| v.clone());
        assert_eq!(field("catalog_lsn"), Some(Value::from(h.catalog_lsn)), "round {round}");
        let Some(Value::Array(written)) = field("cubes") else { panic!("cubes") };
        assert_eq!(written.len(), cubes);
        for c in written {
            let Value::Map(c) = c else { panic!("a cube is a map") };
            let names: Vec<&str> = c.iter().map(|(k, _)| k.as_text().unwrap()).collect();
            let want = ["name", "dimensions", "created_ms", "data_updated_ms", "shard", "rules", "views", "moved"];
            assert_eq!(names, want, "round {round}");
        }
        let d = decode(&image[..]).unwrap();
        assert_eq!((d.lsn, d.catalog_lsn, d.decisions_dropped), (h.lsn, h.catalog_lsn, h.decisions_dropped));
        assert_eq!((&d.shard_lsns, &d.decisions, &d.awaiting), (&h.shard_lsns, &h.decisions, &h.awaiting));
        assert_eq!((&d.locks, &d.cluster), (&h.locks, &h.cluster), "round {round}");
        assert_eq!(model_bytes(&d), model_bytes(&h), "round {round}: written again");
        assert_eq!(image_of_header(&d), image, "round {round}");
    }
}

/// A shard snapshot's manifest of the image `image` (no parts).
fn manifest_of(image: &[u8]) -> Vec<u8> {
    let mut trailer = 0u32.to_le_bytes().to_vec();
    let sum = crc32fast::hash(&trailer);
    put_u32(&mut trailer, sum);
    let mut head = SNAPSHOT_MAGIC.to_vec();
    put_u64(&mut head, image.len() as u64);
    put_u32(&mut head, trailer.len() as u32);
    let sum = crc32fast::hash(&head);
    put_u32(&mut head, sum);
    [&head[..], image, &trailer].concat()
}

/// The catalog position a shard's snapshot was taken at is read from its
/// header, where every image says one; a header without it is refused,
/// there and where the image is read (it was taken for 0: a snapshot
/// taken at no catalog position).
#[test]
fn a_header_without_its_catalog_position_is_refused() {
    use ciborium::Value;
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("manifest");
    for at in [0u64, 9, u64::MAX] {
        let mut h = bare_header(&[1]);
        h.catalog_lsn = at;
        let image = image_of_header(&h);
        fs::write(&manifest, manifest_of(&image)).unwrap();
        assert_eq!(snapshot_catalog_lsn(&manifest).unwrap(), at);
        assert_eq!(decode(&image[..]).unwrap().catalog_lsn, at);
        // The same header without the field.
        let mut frames = frames_of(&image);
        let Value::Map(mut head) = ciborium::from_reader::<Value, _>(&frames[0].1[..]).unwrap() else { panic!() };
        let fields = head.len();
        head.retain(|(k, _)| k.as_text() != Some("catalog_lsn"));
        assert_eq!(head.len() + 1, fields);
        frames[0].1 = cbor(&Value::Map(head));
        let without = image_of(&frames);
        fs::write(&manifest, manifest_of(&without)).unwrap();
        let e = snapshot_catalog_lsn(&manifest).expect_err("read without its catalog position").to_string();
        assert!(e.contains("missing field `catalog_lsn`"), "{e}");
        let e = decode(&without[..]).err().expect("read without its catalog position").to_string();
        assert!(e.contains("missing field `catalog_lsn`"), "{e}");
    }
}

// ----- a prepared transaction's writes -----

/// Writes a shard keeps of a transaction, of seeded random contents: no
/// cell to several hundred, of one count of ids or of several, numbers a
/// single holds, numbers of every kind, texts among them; lists of what
/// the ids meant with and without a hierarchy.
pub(crate) fn random_writes(g: &mut Gen) -> NamedCells {
    let arity = 1 + g.below(4);
    let n = [0, 1, 2, 9, 300][g.below(5)];
    let uneven = g.below(5) == 0;
    let kind = g.below(3);
    let ids = [0u32, 1, 127, 128, 16_383, 16_384, 70_000, u32::MAX];
    let numbers = [0.0, -0.0, 1.0, 0.5, -2.25, 1.0 / 3.0, 1e300, f64::MIN_POSITIVE, 16_777_217.0, 0.1, 1234.56];
    let cells = (0..n)
        .map(|i| {
            let len = if uneven { g.below(arity + 1) } else { arity };
            let value = match kind {
                0 => CellValue::Number([1.0, 0.5, -2.25, 8.0][g.below(4)]),
                1 => CellValue::Number(numbers[g.below(numbers.len())]),
                _ if i % 3 == 0 => CellValue::String(g.text(20)),
                _ => CellValue::Number(numbers[g.below(numbers.len())]),
            };
            CellWrite { coords: (0..len).map(|_| ids[g.below(ids.len())]).collect(), value }
        })
        .collect();
    let types = [
        crate::dimension::ElementType::Numeric,
        crate::dimension::ElementType::String,
        crate::dimension::ElementType::Consolidated,
    ];
    let meant = (0..arity)
        .map(|_| {
            (0..g.below(4))
                .map(|_| AddressedElement {
                    id: ids[g.below(ids.len())],
                    name: g.text(12),
                    element_type: types[g.below(3)],
                    hierarchy: (g.below(3) == 0).then(|| g.text(8)),
                })
                .collect()
        })
        .collect();
    NamedCells {
        cube: g.text(10),
        cells,
        add: g.below(2) == 0,
        meant,
        clear: false,
        closes: false,
        held: false,
        made_ms: None,
    }
}

/// The writes a shard keeps of a transaction are their cube, their cells
/// as one block of bytes (the cell frame of the cells at their ids: no
/// name a position a cell, no list of ids beside), whether they add, and
/// what each id meant, to the byte.
#[test]
fn a_prepared_write_is_its_cube_its_cells_as_a_frame_and_what_its_ids_meant_to_the_byte() {
    let cells = vec![
        CellWrite { coords: vec![1, 2], value: CellValue::Number(2.5) },
        CellWrite { coords: vec![1, 300], value: CellValue::String("t".into()) },
    ];
    let a = AddressedElement {
        id: 1,
        name: "a".into(),
        element_type: crate::dimension::ElementType::Numeric,
        hierarchy: None,
    };
    let named = NamedCells {
        cube: "C".into(),
        cells: cells.clone(),
        add: true,
        meant: vec![vec![a], Vec::new()],
        clear: false,
        closes: false,
        held: false,
        made_ms: None,
    };
    let frame = cell_frame::encode(&cells);
    assert!(frame.len() < 24, "a frame of {} bytes", frame.len());
    let want: Vec<u8> = [
        &[0xa4][..],
        &[0x64],
        b"cube",
        &[0x61],
        b"C",
        &[0x65],
        b"cells",
        &[0x40 + frame.len() as u8],
        &frame,
        &[0x63],
        b"add",
        &[0xf5],
        &[0x65],
        b"meant",
        &[0x82, 0x81, 0xa4],
        &[0x62],
        b"id",
        &[0x01],
        &[0x64],
        b"name",
        &[0x61],
        b"a",
        &[0x6c],
        b"element_type",
        &[0x67],
        b"Numeric",
        &[0x69],
        b"hierarchy",
        &[0xf6],
        &[0x80],
    ]
    .concat();
    assert_eq!(cbor(&named), want);
    assert_eq!(ciborium::from_reader::<NamedCells, _>(&want[..]).unwrap(), named);
}

/// Prepared transactions of seeded random writes read back as written
/// and are written again as the same bytes: as the operation a log's
/// record and a consensus entry hold, and as the piece of an image.
#[test]
fn prepared_writes_of_random_contents_read_back_as_written_in_a_log_and_an_image() {
    let mut g = Gen(0x9e37_79b9);
    let mut cells = 0;
    for round in 0..150 {
        let writes: Vec<NamedCells> = (0..g.below(4)).map(|_| random_writes(&mut g)).collect();
        cells += writes.iter().map(|w| w.cells.len()).sum::<usize>();
        let op = Op::PrepareTx { txid: g.text(12), shard: g.below(9) as u32, writes: writes.clone() };
        let bytes = cbor(&op);
        let back: Op = ciborium::from_reader(&bytes[..]).unwrap();
        assert_eq!(back, op, "round {round}");
        assert_eq!(cbor(&back), bytes, "round {round}: written again");
        let mut h = bare_header(&[]);
        for t in 0..1 + g.below(2) {
            let tx = PreparedTx { shard: t as u32, writes: writes.clone(), since_ms: g.below(1 << 40) as u64 };
            h.prepared.push((g.text(12), tx));
        }
        let image = image_of_header(&h);
        let d = decode(&image[..]).unwrap();
        assert_eq!(d.prepared, h.prepared, "round {round}");
        assert_eq!(image_of_header(&d), image, "round {round}: written again");
    }
    assert!(cells > 5_000, "{cells} cells");
}

/// Prepared writes no writer writes are refused: as format 6 of the log
/// and format 14 of the image wrote them (each cell a list of its
/// elements' names and its value, the ids in a list of their own), their
/// cells as a list, a part left out, a cell frame cut short or with
/// bytes after it.
#[test]
fn prepared_writes_no_writer_writes_are_refused() {
    use ciborium::Value;
    let text = |t: &str| Value::Text(t.to_string());
    let map = |fields: Vec<(&str, Value)>| Value::Map(fields.into_iter().map(|(k, v)| (text(k), v)).collect());
    let read = |v: &Value| ciborium::from_reader::<NamedCells, _>(&cbor(v)[..]).map_err(|e| e.to_string());
    let frame = cell_frame::encode(&[CellWrite { coords: vec![1, 2], value: CellValue::Number(2.0) }]);
    let whole = |cells: Value| {
        vec![("cube", text("C")), ("cells", cells), ("add", Value::Bool(false)), ("meant", Value::Array(Vec::new()))]
    };
    assert!(read(&map(whole(Value::Bytes(frame.clone())))).is_ok(), "as written, it is read");
    let named = Value::Array(vec![Value::Array(vec![Value::Array(vec![text("a"), text("b")]), Value::Float(2.0)])]);
    let mut before = whole(named.clone());
    before.push(("coords", Value::Array(vec![Value::Array(vec![1.into(), 2.into()])])));
    assert!(read(&map(before)).is_err(), "the writes of the formats before");
    assert!(read(&map(whole(named))).is_err(), "cells as a list of names and values");
    let pairs = Value::Array(vec![Value::Array(vec![Value::Array(vec![1.into(), 2.into()]), Value::Float(2.0)])]);
    assert!(read(&map(whole(pairs))).is_err(), "cells as a list of pairs");
    for part in ["cube", "cells", "add", "meant"] {
        let mut fields = whole(Value::Bytes(frame.clone()));
        fields.retain(|(k, _)| *k != part);
        let e = read(&map(fields)).expect_err(part);
        assert!(e.contains(&format!("missing field `{part}`")), "{part}: {e}");
    }
    assert!(read(&map(whole(Value::Bytes(frame[..frame.len() - 1].to_vec())))).is_err(), "a frame cut short");
    assert!(read(&map(whole(Value::Bytes([&frame[..], &[0]].concat())))).is_err(), "a byte after the frame");
    assert!(read(&map(whole(Value::Bytes(Vec::new())))).is_err(), "no frame at all");
}

/// A prepare's operation, and the image of a prepared transaction, cut
/// at every length and with every byte changed (two ways, and a byte put
/// in), the image's checksums made right: refused or read, never a panic,
/// and never more room than a few megabytes made (a count of cells or of
/// elements damaged to billions). What is read is written again and read
/// as the same.
#[test]
fn prepared_writes_damaged_are_refused_or_read() {
    let mut g = Gen(0x0da3_a6ed);
    let mut writes = Vec::new();
    while writes.iter().map(|w: &NamedCells| w.cells.len()).sum::<usize>() < 12 {
        let w = random_writes(&mut g);
        if w.cells.len() < 10 {
            writes.push(w);
        }
    }
    let op = Op::PrepareTx { txid: "T-1".into(), shard: 2, writes: writes.clone() };
    let bytes = cbor(&op);
    let damaged = |bytes: &[u8], g: &mut Gen| {
        let mut tries: Vec<Vec<u8>> = (0..bytes.len()).map(|cut| bytes[..cut].to_vec()).collect();
        for at in 0..bytes.len() {
            for mask in [1 << (at % 8), 0xff] {
                let mut p = bytes.to_vec();
                p[at] ^= mask;
                tries.push(p);
            }
            let mut p = bytes.to_vec();
            p.insert(at, g.below(256) as u8);
            tries.push(p);
        }
        tries
    };
    let (mut read, mut refused) = (0, 0);
    quietly(|| {
        for (i, p) in damaged(&bytes, &mut g).into_iter().enumerate() {
            let (got, room) = tried(|| ciborium::from_reader::<Op, _>(&p[..]).ok());
            let got = got.unwrap_or_else(|| panic!("try {i}: a panic"));
            assert!(room < 4 << 20, "try {i}: {room} bytes held at once");
            match got {
                None => refused += 1,
                Some(back) => {
                    read += 1;
                    let again = cbor(&back);
                    let twice: Op = ciborium::from_reader(&again[..]).unwrap_or_else(|e| panic!("try {i}: {e}"));
                    assert_eq!(cbor(&twice), again, "try {i}: read, written and read as another");
                }
            }
        }
        assert!(refused > read && read > 0, "{refused} refused, {read} read");
        // The piece of an image.
        let mut h = bare_header(&[]);
        h.prepared.push(("T-1".into(), PreparedTx { shard: 2, writes, since_ms: 7 }));
        let frames = frames_of(&image_of_header(&h));
        assert_eq!(frames.iter().map(|(k, _)| *k).collect::<Vec<_>>(), [HEADER, CATALOG, END]);
        for (i, p) in damaged(&frames[1].1, &mut g).into_iter().enumerate() {
            let image = image_of(&[frames[0].clone(), (CATALOG, p), frames[2].clone()]);
            let (got, room) = tried(|| decode(&image[..]).ok());
            let got = got.unwrap_or_else(|| panic!("piece, try {i}: a panic"));
            assert!(room < 4 << 20, "piece, try {i}: {room} bytes held at once");
            if let Some(d) = got {
                let again = image_of_header(&d);
                assert_eq!(image_of_header(&decode(&again[..]).unwrap()), again, "piece, try {i}");
            }
        }
    });
}

/// A user's private subsets, shared in memory between versions of the
/// model, are written as the subsets they are: byte for byte the piece
/// that was written when each version held its own, which is read back.
#[test]
fn private_subsets_are_written_as_the_subsets_they_are() {
    use crate::dimension::Subset;
    let subsets = vec![
        Subset { name: "Mine".into(), expression: None, elements: vec!["a".into(), "\u{e9}".into()] },
        Subset { name: "Dyn".into(), expression: Some("{[P].Members}".into()), elements: Vec::new() },
    ];
    let of = |s: &str| s.to_string();
    let plain = cbor(&BTreeMap::from([("PrivateSubsets", (of("ana"), of("P"), of("P"), subsets.clone()))]));
    let shared: Vec<Arc<Subset>> = subsets.into_iter().map(Arc::new).collect();
    let piece = Piece::PrivateSubsets(Cow::Owned((of("ana"), of("P"), of("P"), shared.clone())));
    assert_eq!(cbor(&piece), plain);
    match ciborium::from_reader::<Piece, _>(plain.as_slice()).unwrap() {
        Piece::PrivateSubsets(read) => assert_eq!(read.3, shared),
        _ => panic!("another piece"),
    }
}
