//! The checkpoint image, state by state: every way positions and cubes
//! share element orders in layout frames (enumerated), every layout frame
//! of written and referred tables a reader can be given, every frame shape
//! a store writes and their order, chunk boundaries, pieces of the model
//! out of order and at a frame's size, and the images earlier releases
//! wrote.

use std::cell::RefCell;
use std::collections::BTreeMap;

use super::golden_model::{cells_of, Cells};
use super::*;
use crate::store::{CellStore, Layout};

// ----- helpers -----

/// A header for cubes of the given arities (and nothing else).
pub(super) fn bare_header(arities: &[usize]) -> CheckpointData {
    CheckpointData {
        users: Vec::new(),
        annotations: Vec::new(),
        sandboxes: Vec::new(),
        private_views: Vec::new(),
        private_subsets: Vec::new(),
        holds: Vec::new(),
        processes: Vec::new(),
        chores: Vec::new(),
        locks: Vec::new(),
        reservations: Vec::new(),
        prepared: Vec::new(),
        decisions: Vec::new(),
        awaiting: Vec::new(),
        decisions_dropped: 0,
        cluster: None,
        lsn: 9,
        dimensions: Vec::new(),
        cubes: arities
            .iter()
            .enumerate()
            .map(|(i, &a)| CubeSnapshot {
                name: format!("Cube {i}"),
                dimensions: (0..a).map(|p| format!("P{p}")).collect(),
                numeric_coords: Vec::new(),
                numeric_values: Vec::new(),
                text_coords: Vec::new(),
                text_values: Vec::new(),
                created_ms: 0,
                data_updated_ms: 0,
                shard: 0,
                rules: None,
                views: Vec::new(),
                moved: None,
            })
            .collect(),
        attribute_cubes: Vec::new(),
        shard_lsns: Vec::new(),
        catalog_lsn: 0,
    }
}

/// The frames of an image, END included.
pub(super) fn frames_of(image: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut r = &image[12..];
    let mut out = Vec::new();
    loop {
        let (kind, buf) = read_frame(&mut r).unwrap();
        out.push((kind, buf));
        if kind == END {
            break;
        }
    }
    assert!(r.is_empty(), "bytes after the end");
    out
}

/// An image of these frames (each with its checksum).
pub(super) fn image_of(frames: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&VERSION.to_le_bytes());
    for (kind, buf) in frames {
        frame_bytes(&mut out, *kind, buf).unwrap();
    }
    out
}

/// The payload of an END frame counting `n` frames.
pub(super) fn end_of(n: u64) -> Vec<u8> {
    let mut b = Vec::new();
    ciborium::into_writer(&n, &mut b).unwrap();
    b
}

/// The header and catalog frames of a model as written: what an image of
/// it says before its cells (to compare two models by).
fn model_bytes(d: &CheckpointData) -> Vec<u8> {
    let mut out = Vec::new();
    let mut frames = 0;
    write_catalog(&mut out, d, &mut frames).unwrap();
    out
}

/// Loads an image's stores as a checkpoint's are restored
/// (`recover::restore_checkpoint`): `caps` per cube.
pub(super) fn load(image: &[u8], runs: Option<&Path>, caps: &[Vec<usize>]) -> Result<(CheckpointData, Vec<CellStore>)> {
    let mut header = None;
    let loaders = RefCell::new(caps.iter().map(|c| CellStore::loader(c.len(), c)).collect::<Vec<_>>());
    read_image(
        image,
        runs.map(|r| (r, None)),
        |h| {
            header = Some(h);
            Ok(())
        },
        |chunk| {
            let mut loaders = loaders.borrow_mut();
            let store = loaders
                .get_mut(chunk.cube as usize)
                .ok_or_else(|| Error::Stored("checkpoint: cells of an unknown cube".into()))?;
            let arity = store.arity().max(1);
            if chunk.numeric_coords.len() != chunk.numeric_values.len() * arity
                || chunk.text_coords.len() != chunk.text_values.len() * arity
            {
                return Err(Error::Stored("checkpoint: malformed cell data".into()));
            }
            if let Some(count) = chunk.count {
                store.expect_numbers(count);
                return Ok(());
            }
            if let Some(layout) = chunk.layout {
                store.set_layout(layout);
                return Ok(());
            }
            if let Some(run) = chunk.run {
                return Ok(store.push_run_frame(run)?);
            }
            if let Some(r) = chunk.run_file {
                return Ok(store.push_run_file(r.run, r.live, r.file, r.data)?);
            }
            if let Some((keys, words, file)) = chunk.filter {
                store.push_filter_file(keys, words, file);
                return Ok(());
            }
            for (k, v) in chunk.numeric_coords.chunks_exact(arity).zip(chunk.numeric_values) {
                if v == 0.0 {
                    store.push_removal(k);
                } else {
                    store.push_number(k, v);
                }
            }
            for (k, v) in chunk.text_coords.chunks_exact(arity).zip(&chunk.text_values) {
                store.push_text(k, v);
            }
            Ok(())
        },
    )?;
    let header = header.ok_or_else(|| Error::Stored("checkpoint: no header".into()))?;
    Ok((header, loaders.into_inner().into_iter().map(|l| l.finish()).collect()))
}

/// A decoded cube's cells applied in their order (a zero removes).
fn applied(s: &CubeSnapshot) -> Cells {
    let arity = s.dimensions.len().max(1);
    let mut numbers = BTreeMap::new();
    for (k, v) in s.numeric_coords.chunks(arity).zip(&s.numeric_values) {
        if *v == 0.0 {
            numbers.remove(k);
        } else {
            numbers.insert(k.to_vec(), v.to_bits());
        }
    }
    let mut texts = BTreeMap::new();
    for (k, v) in s.text_coords.chunks(arity).zip(&s.text_values) {
        texts.insert(k.to_vec(), v.clone());
    }
    (numbers.into_iter().collect(), texts.into_iter().collect())
}

/// The entries of a layout frame: `None` for a table written in it, the
/// number referred to otherwise.
fn layout_entries(buf: &[u8]) -> (u32, Vec<Option<u32>>) {
    let mut c = Cursor { buf, pos: 0 };
    let (cube, n) = (c.u32().unwrap(), c.u32().unwrap());
    let entries = (0..n)
        .map(|_| match c.u32().unwrap() {
            TABLE_WRITTEN => Some(c.u32().unwrap()),
            len => {
                c.take(len as usize * 4).unwrap();
                None
            }
        })
        .collect();
    assert_eq!(c.pos, buf.len());
    (cube, entries)
}

// ----- element orders shared in layout frames -----

/// Every set partition of `n` positions: each position's block, blocks
/// numbered in order of first use.
fn partitions(n: usize) -> Vec<Vec<usize>> {
    fn grow(a: &mut Vec<usize>, n: usize, out: &mut Vec<Vec<usize>>) {
        if a.len() == n {
            out.push(a.clone());
            return;
        }
        let next = a.iter().max().map_or(0, |m| m + 1);
        for b in 0..=next {
            a.push(b);
            grow(a, n, out);
            a.pop();
        }
    }
    let mut out = Vec::new();
    grow(&mut Vec::new(), n, &mut out);
    out
}

/// Every way to cut `n` positions into cubes of one to four positions.
fn cubes_of(n: usize) -> Vec<Vec<usize>> {
    if n == 0 {
        return vec![Vec::new()];
    }
    (1..=n.min(4))
        .flat_map(|a| {
            cubes_of(n - a).into_iter().map(move |mut rest| {
                rest.insert(0, a);
                rest
            })
        })
        .collect()
}

/// The element order of block `b`: its own length (b + 1), so no two
/// blocks hold the same; every third an explicit identity, the others
/// rotated.
fn block_table(b: usize) -> Vec<ElementId> {
    let n = b as ElementId + 1;
    if b.is_multiple_of(3) {
        (0..n).collect()
    } else {
        (0..n).map(|i| (i + b as ElementId) % n).collect()
    }
}

/// Every sharing of element orders among the positions of up to six
/// positions cut into cubes of one to four, and one in sixteen of those of
/// seven (picked the same each run) (each set partition of the
/// positions into tables, any one table or none of them the empty table of
/// stored order): the layout frames hold each table once, at its first
/// position, and refer to it by its number after (from the same frame and
/// from later ones, the beta.24 and beta.25 images' shape), byte for byte;
/// they read back as the same tables and layouts, positions that shared a
/// table sharing it again, and the layouts read write the same bytes.
#[test]
fn every_sharing_of_element_orders_among_positions_and_cubes_reads_back() {
    let mut cases = 0usize;
    let mut same_frame = 0usize;
    let mut seed = 0x5eed_u64;
    for total in 1..=7 {
        let parts = partitions(total);
        for cubes in cubes_of(total) {
            for blocks in &parts {
                let nblocks = blocks.iter().max().unwrap() + 1;
                for empty in 0..=nblocks {
                    seed = crate::xorshift(seed);
                    if total == 7 && !seed.is_multiple_of(16) {
                        continue;
                    }
                    let table = |b: usize| if b == empty { Vec::new() } else { block_table(b) };
                    let what = || format!("cubes {cubes:?}, tables {blocks:?}, empty {empty}");
                    let mut layouts = Vec::new();
                    let mut at = 0;
                    for &a in &cubes {
                        let tables = blocks[at..at + a].iter().map(|&b| table(b)).collect();
                        layouts.push(Layout::from_tables(tables).unwrap());
                        at += a;
                    }
                    let held: Vec<&Arc<[ElementId]>> = layouts.iter().flat_map(|l| l.tables()).collect();
                    for (i, a) in held.iter().enumerate() {
                        for (j, b) in held.iter().enumerate() {
                            assert_eq!(Arc::ptr_eq(a, b), blocks[i] == blocks[j], "{}", what());
                        }
                    }
                    // The frames as the format says they are.
                    let mut expected = Vec::new();
                    let mut first: Vec<Option<u32>> = vec![None; nblocks];
                    let mut written = 0u32;
                    at = 0;
                    for (c, &a) in cubes.iter().enumerate() {
                        let mut f = Vec::new();
                        put_u32(&mut f, c as u32 * 3 + 1);
                        put_u32(&mut f, a as u32);
                        let before = written;
                        for &b in &blocks[at..at + a] {
                            match first[b] {
                                Some(i) => {
                                    put_u32(&mut f, TABLE_WRITTEN);
                                    put_u32(&mut f, i);
                                    same_frame += usize::from(i >= before);
                                }
                                None => {
                                    first[b] = Some(written);
                                    written += 1;
                                    let t = table(b);
                                    put_u32(&mut f, t.len() as u32);
                                    for x in t {
                                        put_u32(&mut f, x);
                                    }
                                }
                            }
                        }
                        expected.push(f);
                        at += a;
                    }
                    let mut out = TablesOut::default();
                    let frames: Vec<Vec<u8>> =
                        layouts.iter().enumerate().map(|(c, l)| out.frame(c as u32 * 3 + 1, l)).collect();
                    assert_eq!(frames, expected, "{}", what());
                    let mut tin = TablesIn::default();
                    let back: Vec<(u32, Arc<Layout>)> =
                        frames.iter().map(|f| tin.frame(f).unwrap_or_else(|e| panic!("{}: {e}", what()))).collect();
                    assert_eq!(tin.read.len(), written as usize);
                    for (c, ((cube, read), made)) in back.iter().zip(&layouts).enumerate() {
                        assert_eq!(*cube, c as u32 * 3 + 1);
                        assert!(**read == **made, "{}", what());
                        for (r, m) in read.tables().iter().zip(made.tables()) {
                            assert_eq!(r[..], m[..], "{}", what());
                        }
                    }
                    let read: Vec<&Arc<[ElementId]>> = back.iter().flat_map(|(_, l)| l.tables()).collect();
                    for (i, a) in read.iter().enumerate() {
                        for (j, b) in read.iter().enumerate() {
                            assert_eq!(Arc::ptr_eq(a, b), blocks[i] == blocks[j], "{}", what());
                        }
                    }
                    let mut again = TablesOut::default();
                    let rewritten: Vec<Vec<u8>> = back.iter().map(|(c, l)| again.frame(*c, l)).collect();
                    assert_eq!(rewritten, frames, "{}", what());
                    cases += 1;
                }
            }
        }
    }
    assert!(cases > 35_000 && same_frame > 1_000, "{cases} sharings, {same_frame} references within a frame");
}

/// A layout frame entry a reader can be given.
#[derive(Clone, Copy, Debug)]
enum Entry {
    /// One of `INLINE` written in the frame.
    Inline(usize),
    /// A table referred to by its number.
    Refer(u32),
}

/// Tables written in a frame: stored order, two orders, the first again
/// (the same order written twice: a reader takes it), and one that is not
/// an order (no writer writes it).
const INLINE: [&[ElementId]; 4] = [&[], &[1, 0], &[0, 2, 1], &[0, 0]];
/// Tables an earlier frame wrote.
const PRIOR: [&[ElementId]; 2] = [&[2, 1, 0], &[]];

/// Every layout frame of one to three positions, each a table written in
/// it or a reference to a number (each number up to one past the last
/// table there can be), after none, one or two tables of an earlier frame:
/// read as written exactly when every reference is to a table written
/// before it (by an earlier frame or earlier in this one) and every table
/// written is an order; the tables read are those meant, and later frames
/// refer to them by the numbers they have. A frame that says more
/// positions than it holds is refused.
#[test]
fn every_layout_frame_of_written_and_referred_tables_is_read_as_meant_or_refused() {
    let (mut taken, mut refused) = (0, 0);
    for prior in 0..=PRIOR.len() {
        for n in 1..=3usize {
            let mut alphabet: Vec<Entry> = (0..INLINE.len()).map(Entry::Inline).collect();
            alphabet.extend((0..=(prior + n) as u32).map(Entry::Refer));
            let cases = alphabet.len().pow(n as u32);
            for case in 0..cases {
                let entries: Vec<Entry> =
                    (0..n).map(|p| alphabet[case / alphabet.len().pow(p as u32) % alphabet.len()]).collect();
                let mut tin = TablesIn::default();
                let mut known: Vec<Vec<ElementId>> = Vec::new();
                if prior > 0 {
                    let mut f = Vec::new();
                    put_u32(&mut f, 0);
                    put_u32(&mut f, prior as u32);
                    for t in &PRIOR[..prior] {
                        put_u32(&mut f, t.len() as u32);
                        t.iter().for_each(|x| put_u32(&mut f, *x));
                    }
                    tin.frame(&f).unwrap();
                    known.extend(PRIOR[..prior].iter().map(|t| t.to_vec()));
                }
                let mut f = Vec::new();
                put_u32(&mut f, 1);
                put_u32(&mut f, n as u32);
                let mut meant = Some(Vec::new());
                for e in &entries {
                    match *e {
                        Entry::Inline(i) => {
                            put_u32(&mut f, INLINE[i].len() as u32);
                            INLINE[i].iter().for_each(|x| put_u32(&mut f, *x));
                            known.push(INLINE[i].to_vec());
                            if i == 3 {
                                meant = None;
                            }
                            if let Some(m) = meant.as_mut() {
                                m.push(INLINE[i].to_vec());
                            }
                        }
                        Entry::Refer(k) => {
                            put_u32(&mut f, TABLE_WRITTEN);
                            put_u32(&mut f, k);
                            match known.get(k as usize) {
                                Some(t) => {
                                    let t = t.clone();
                                    if let Some(m) = meant.as_mut() {
                                        m.push(t);
                                    }
                                }
                                None => meant = None,
                            }
                        }
                    }
                }
                let read = tin.frame(&f);
                match (meant, read) {
                    (Some(meant), Ok((cube, layout))) => {
                        taken += 1;
                        assert_eq!(cube, 1);
                        let got: Vec<Vec<ElementId>> = layout.tables().iter().map(|t| t.to_vec()).collect();
                        assert_eq!(got, meant, "{entries:?} after {prior}");
                        // Each table written so far has its number.
                        let mut all = Vec::new();
                        put_u32(&mut all, 2);
                        put_u32(&mut all, known.len() as u32);
                        for k in 0..known.len() as u32 {
                            put_u32(&mut all, TABLE_WRITTEN);
                            put_u32(&mut all, k);
                        }
                        let (_, l) = tin.frame(&all).unwrap();
                        let got: Vec<Vec<ElementId>> = l.tables().iter().map(|t| t.to_vec()).collect();
                        assert_eq!(got, known, "{entries:?} after {prior}");
                        // Saying one position more than it holds.
                        let mut short = f.clone();
                        short[4..8].copy_from_slice(&(n as u32 + 1).to_le_bytes());
                        assert!(TablesIn::default().frame(&short).is_err());
                    }
                    (None, Err(e)) => {
                        refused += 1;
                        assert!(e.to_string().contains("malformed element order"), "{entries:?}: {e}");
                    }
                    (meant, read) => panic!("{entries:?} after {prior}: meant {meant:?}, read {:?}", read.map(|r| r.0)),
                }
            }
        }
    }
    assert!(taken > 400 && refused > 2000, "{taken} taken, {refused} refused");
}

// ----- the frames of stores -----

/// The store shapes an image holds.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    /// No cells: no frames.
    Empty,
    /// Numbers without runs: a count, then numbers frames.
    Numbers,
    /// Texts only: cells frames.
    Texts,
    /// Numbers and texts without runs.
    Mixed,
    /// A run under no element order (no layout frame).
    Run,
    /// A run under an order two positions share (written once in the
    /// frame, referred to from it), a position left in stored order.
    Shared,
    /// A run under the order of `Shared`'s positions (referred to from an
    /// earlier frame) and an order of its own.
    Across,
    /// Two runs under an order, recent cells after them (a zero masking a
    /// run's value), texts.
    RunsAndRecent,
    /// Keys too wide to pack: numbers frames only, whatever runs it has.
    Wide,
}

const SHAPES: [Shape; 9] = [
    Shape::Empty,
    Shape::Numbers,
    Shape::Texts,
    Shape::Mixed,
    Shape::Run,
    Shape::Shared,
    Shape::Across,
    Shape::RunsAndRecent,
    Shape::Wide,
];

const X4: [ElementId; 4] = [3, 1, 0, 2];
const Y5: [ElementId; 5] = [4, 3, 2, 1, 0];

fn relaid(s: &mut CellStore, tables: Vec<Vec<ElementId>>) {
    let job = s.relayout_job(tables).expect("a relayout");
    let built = job.run();
    assert!(s.complete_relayout(job, built), "relaid");
}

fn grid_run(s: &mut CellStore, dims: &[ElementId], salt: u64) {
    let total: usize = dims.iter().map(|&d| d as usize).product();
    let cells: Vec<(Vec<ElementId>, f64)> = (0..total)
        .map(|i| {
            let mut x = i;
            let k = dims
                .iter()
                .map(|&d| {
                    let v = (x % d as usize) as ElementId;
                    x /= d as usize;
                    v
                })
                .collect();
            (k, ((i as u64 * 7 + salt) % 23) as f64 * 0.25 + 1.0)
        })
        .collect();
    let refs: Vec<(&[ElementId], f64)> = cells.iter().map(|(k, v)| (&k[..], *v)).collect();
    s.set_numbers_as_run(&refs).expect("packed keys");
}

/// A store of the shape, and its positions' capacities.
fn shaped(shape: Shape) -> (CellStore, Vec<usize>) {
    let caps: Vec<usize> = match shape {
        Shape::Empty => vec![3, 3],
        Shape::Numbers => vec![10, 10, 10],
        Shape::Texts => vec![6],
        Shape::Mixed => vec![5, 5],
        Shape::Run => vec![4, 4],
        Shape::Shared => vec![4, 3, 4],
        Shape::Across => vec![4, 5],
        Shape::RunsAndRecent => vec![5, 4],
        Shape::Wide => vec![1 << 30; 5],
    };
    let mut s = CellStore::new(caps.len(), &caps);
    match shape {
        Shape::Empty => {}
        Shape::Numbers => {
            for i in 0..40u32 {
                let v = if i % 5 == 0 { 1.0 / 3.0 } else { f64::from(i) * 0.01 + 2.0 };
                s.set_number(&[i * 7 % 10, i * 3 % 10, i % 10], v);
            }
        }
        Shape::Texts => {
            s.set_text(&[0], "a");
            s.set_text(&[2], "\u{e9}t\u{e9}");
            s.set_text(&[5], &"long ".repeat(60));
        }
        Shape::Mixed => {
            for i in 0..12u32 {
                s.set_number(&[i % 5, i / 5], f64::from(i) - 5.5);
            }
            s.set_text(&[4, 4], "four");
            s.set_text(&[1, 3], "x");
        }
        Shape::Run => grid_run(&mut s, &[4, 4], 1),
        Shape::Shared => {
            grid_run(&mut s, &[4, 3, 4], 2);
            relaid(&mut s, vec![X4.to_vec(), Vec::new(), X4.to_vec()]);
        }
        Shape::Across => {
            grid_run(&mut s, &[4, 5], 3);
            relaid(&mut s, vec![X4.to_vec(), Y5.to_vec()]);
        }
        Shape::RunsAndRecent => {
            grid_run(&mut s, &[5, 4], 4);
            relaid(&mut s, vec![Y5.to_vec(), Vec::new()]);
            let more = [(vec![0, 0], 9.5), (vec![4, 3], 0.0), (vec![2, 2], -1.0)];
            let refs: Vec<(&[ElementId], f64)> = more.iter().map(|(k, v)| (&k[..], *v)).collect();
            s.set_numbers_as_run(&refs).unwrap();
            s.set_number(&[1, 1], 0.0);
            s.set_number(&[3, 2], 77.0);
            s.set_text(&[4, 0], "recent");
        }
        Shape::Wide => {
            for i in 0..9u32 {
                s.set_number(&[i << 26, i, 1 << 29, i * 1000, 7], f64::from(i) + 0.5);
            }
        }
    }
    (s, caps)
}

/// The kinds of frames the image of `stores` holds, as the format says.
fn kinds_said(stores: &[&CellStore], files: bool) -> Vec<u8> {
    let mut out = vec![HEADER];
    for s in stores {
        let runs = s.image_runs();
        if runs > 0 && s.layout().is_some() {
            out.push(LAYOUT);
        }
        if runs > 0 {
            if files {
                out.extend(std::iter::repeat_n(RUNREF, runs));
                if s.key_filter_len().0 > 0 || s.key_filter_file() != 0 {
                    out.push(FILTERREF);
                }
            } else {
                s.run_frames(|_| {
                    out.push(RUN);
                    Ok::<_, ()>(())
                })
                .unwrap();
            }
        }
        let count = if runs > 0 { s.layer_numbers() } else { s.numeric_len() };
        if count > 0 {
            out.push(COUNT);
            out.push(NUMBERS);
        }
        if s.text_len() > 0 {
            out.push(CELLS);
        }
    }
    out.push(END);
    out
}

/// Writes `shapes` (in both forms: run frames, and run files in `dir`),
/// checks the frames are those the format says, and reads the image back
/// through a store loader and (run frames) through `decode`: the same
/// cells. The orders of the layout frames are written once each.
fn image_of_shapes(shapes: &[Shape], dir: Option<&Path>, next: &std::sync::atomic::AtomicU64) {
    let made: Vec<(CellStore, Vec<usize>)> = shapes.iter().map(|&s| shaped(s)).collect();
    let stores: Vec<&CellStore> = made.iter().map(|(s, _)| s).collect();
    let caps: Vec<Vec<usize>> = made.iter().map(|(_, c)| c.clone()).collect();
    let header = bare_header(&caps.iter().map(Vec::len).collect::<Vec<_>>());
    let files = dir.map(|d| RunFiles::new(d, next));
    let image = write_image(Vec::new(), &header, &stores, files.as_ref()).unwrap();
    let frames = frames_of(&image);
    let kinds: Vec<u8> = frames.iter().map(|(k, _)| *k).collect();
    assert_eq!(kinds, kinds_said(&stores, dir.is_some()), "{shapes:?}");
    // Each order once in the image's layout frames.
    let mut orders: Vec<Vec<ElementId>> = stores
        .iter()
        .filter(|s| s.image_runs() > 0)
        .filter_map(|s| s.layout())
        .flat_map(|l| l.tables().iter().map(|t| t.to_vec()))
        .collect();
    orders.sort();
    orders.dedup();
    let written: usize = frames
        .iter()
        .filter(|(k, _)| *k == LAYOUT)
        .map(|(_, b)| layout_entries(b).1.iter().filter(|e| e.is_none()).count())
        .sum();
    assert_eq!(written, orders.len(), "{shapes:?}");
    let runs = dir.map(runs_dir);
    let (_, back) = load(&image, runs.as_deref(), &caps).unwrap_or_else(|e| panic!("{shapes:?}: {e}"));
    for (i, (a, b)) in stores.iter().zip(&back).enumerate() {
        assert_eq!(cells_of(a), cells_of(b), "{shapes:?}: cube {i}");
    }
    if let Some(files) = &files {
        // A second image of the same stores writes no file again and is
        // the same image.
        let again = RunFiles::new(dir.unwrap(), next);
        let second = write_image(Vec::new(), &header, &stores, Some(&again)).unwrap();
        assert_eq!(again.written(), 0, "{shapes:?}");
        assert_eq!(second, image, "{shapes:?}");
        assert_eq!(again.used_files(), files.used_files());
    } else {
        let decoded = decode(&image[..]).unwrap();
        for (i, (s, c)) in stores.iter().zip(&decoded.cubes).enumerate() {
            assert_eq!(cells_of(s), applied(c), "{shapes:?}: cube {i} decoded");
        }
        // The stores loaded write the same image again.
        let back_refs: Vec<&CellStore> = back.iter().collect();
        let rewritten = write_image(Vec::new(), &header, &back_refs, None).unwrap();
        let (_, again) = load(&rewritten, None, &caps).unwrap();
        for (a, b) in stores.iter().zip(&again) {
            assert_eq!(cells_of(a), cells_of(b), "{shapes:?} rewritten");
        }
    }
}

/// Every sequence of one to three store shapes (empty, numbers, texts,
/// both, a run under no order, runs under orders shared within a cube and
/// across cubes, runs and recent cells, wide keys) as run frames, and
/// every pair as run files: the frames of each store are those the format
/// says in the order it says them, each order is written once, and the
/// image reads back as the same cells.
#[test]
fn every_sequence_of_store_shapes_reads_back_as_written() {
    let next = std::sync::atomic::AtomicU64::new(1);
    let mut seqs: Vec<Vec<Shape>> = SHAPES.iter().map(|&s| vec![s]).collect();
    for a in SHAPES {
        for b in SHAPES {
            seqs.push(vec![a, b]);
            for c in SHAPES {
                seqs.push(vec![a, b, c]);
            }
        }
    }
    for seq in &seqs {
        image_of_shapes(seq, None, &next);
    }
    let dir = tempfile::tempdir().unwrap();
    for seq in seqs.iter().filter(|s| s.len() <= 2) {
        image_of_shapes(seq, Some(dir.path()), &next);
    }
    // Each shape is what it says.
    let (shared, _) = shaped(Shape::Shared);
    assert!(
        shared.image_runs() == 1
            && Arc::ptr_eq(&shared.layout().unwrap().tables()[0], &shared.layout().unwrap().tables()[2])
    );
    let (recent, _) = shaped(Shape::RunsAndRecent);
    assert!(recent.image_runs() == 2 && recent.layer_numbers() > 0);
    let (wide, _) = shaped(Shape::Wide);
    assert!(wide.key_bits().is_none() && wide.image_runs() == 0);
    let (run, _) = shaped(Shape::Run);
    assert!(run.image_runs() == 1 && run.layout().is_none());
}

/// Numbers and texts at the 65,536 cells of a frame: one cell short, one
/// frame exactly, one cell over (a second frame of one), and both kinds
/// in one store (numbers flushed with the texts that fill a frame).
#[test]
fn cells_at_the_size_of_a_frame_are_cut_where_the_format_says() {
    let cell = |i: usize| [(i % 300) as ElementId, (i / 300) as ElementId];
    for (numbers, texts, said) in [
        (CHUNK - 1, 0, vec![(NUMBERS, CHUNK - 1)]),
        (CHUNK, 0, vec![(NUMBERS, CHUNK)]),
        (CHUNK + 1, 0, vec![(NUMBERS, CHUNK), (NUMBERS, 1)]),
        (0, CHUNK - 1, vec![(CELLS, CHUNK - 1)]),
        (0, CHUNK, vec![(CELLS, CHUNK)]),
        (0, CHUNK + 1, vec![(CELLS, CHUNK), (CELLS, 1)]),
        (3, CHUNK, vec![(NUMBERS, 3), (CELLS, CHUNK)]),
        (CHUNK + 1, CHUNK - 1, vec![(NUMBERS, CHUNK), (NUMBERS, 1), (CELLS, CHUNK - 1)]),
    ] {
        let mut s = CellStore::new(2, &[300, 300]);
        for i in 0..numbers {
            s.set_number(&cell(i), (i % 1000) as f64 + 0.5);
        }
        for i in 0..texts {
            s.set_text(&cell(i + numbers), if i % 2 == 0 { "t" } else { "\u{3b1}" });
        }
        let image = write_image(Vec::new(), &bare_header(&[2]), &[&s], None).unwrap();
        let got: Vec<(u8, usize)> = frames_of(&image)
            .into_iter()
            .filter(|(k, _)| matches!(*k, NUMBERS | CELLS))
            .map(|(k, b)| match k {
                NUMBERS => (k, decode_numbers(&b).unwrap().numeric_values.len()),
                _ => (k, ciborium::from_reader::<CellChunk, _>(&b[..]).unwrap().text_values.len()),
            })
            .collect();
        assert_eq!(got, said, "{numbers} numbers, {texts} texts");
        let (_, back) = load(&image, None, &[vec![300, 300]]).unwrap();
        assert_eq!(cells_of(&back[0]), cells_of(&s), "{numbers} numbers, {texts} texts");
    }
}

// ----- pieces out of order -----

/// The pieces of a model out of their order are refused: a sandbox's
/// cells before any sandbox, a piece of a dimension before its start,
/// members before their hierarchy; a sandbox with no cells is closed by
/// the next.
#[test]
fn pieces_of_the_model_out_of_their_order_are_refused() {
    let header = frames_of(&image_of_header(&bare_header(&[])))[0].clone();
    let piece = |p: &PieceOut| {
        let mut b = Vec::new();
        ciborium::into_writer(p, &mut b).unwrap();
        (CATALOG, b)
    };
    let read = |pieces: Vec<(u8, Vec<u8>)>| {
        let mut f = vec![header.clone()];
        f.extend(pieces);
        let n = f.len() as u64;
        f.push((END, end_of(n)));
        decode(&image_of(&f)[..])
    };
    let cells = read(vec![piece(&PieceOut::SandboxCells("Cube", &[]))]);
    assert!(cells.err().unwrap().to_string().contains("cells before their sandbox"));
    let sandbox = |name: &'static str| PieceOut::Sandbox { name, owner: "Ann", shared_with: &[], revision: 4 };
    let two = read(vec![piece(&sandbox("One")), piece(&sandbox("Two")), piece(&PieceOut::SandboxCells("Cube", &[]))])
        .unwrap();
    let names: Vec<&str> = two.sandboxes.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["One", "Two"]);
    assert!(two.sandboxes.iter().all(|s| s.revision() == 4));
    // A dimension's pieces as written, then out of order.
    let mut d = Dimension::new("Months").unwrap();
    for m in ["Jan", "Feb"] {
        d.add_element("Months", m, crate::dimension::ElementType::Numeric).unwrap();
    }
    d.add_element("Months", "Year", crate::dimension::ElementType::Consolidated).unwrap();
    for m in ["Jan", "Feb"] {
        d.add_edge("Months", "Year", m, 1.0).unwrap();
    }
    let mut pieces = Vec::new();
    d.pieces(&mut |p| {
        pieces.push(piece(&PieceOut::Dimension(&p)));
        Ok(())
    })
    .unwrap();
    let names: Vec<String> = pieces
        .iter()
        .map(|(_, b)| match ciborium::from_reader::<ciborium::Value, _>(&b[..]).unwrap() {
            ciborium::Value::Map(m) => match &m[0].1 {
                ciborium::Value::Map(inner) => inner[0].0.as_text().unwrap().to_string(),
                v => format!("{v:?}"),
            },
            v => format!("{v:?}"),
        })
        .collect();
    let at = |name: &str| names.iter().position(|n| n == name).unwrap_or_else(|| panic!("{name} in {names:?}"));
    let whole = read(pieces.clone()).unwrap();
    assert_eq!(whole.dimensions.len(), 1);
    let mut rewritten = Vec::new();
    whole.dimensions[0]
        .pieces(&mut |p| {
            rewritten.push(piece(&PieceOut::Dimension(&p)));
            Ok(())
        })
        .unwrap();
    assert_eq!(rewritten, pieces, "a dimension read back writes the same pieces");
    let mut no_start = pieces.clone();
    no_start.remove(at("Start"));
    assert!(read(no_start).err().unwrap().to_string().contains("a piece before its dimension"));
    let mut members_first = pieces.clone();
    members_first.remove(at("Hierarchy"));
    assert!(read(members_first).err().unwrap().to_string().contains("members before their hierarchy"));
}

/// An image of a header and nothing else.
fn image_of_header(h: &CheckpointData) -> Vec<u8> {
    write_image(Vec::new(), h, &[], None).unwrap()
}

// ----- images earlier releases wrote -----

const BETA_25: &str = "0.9.0-beta.25";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/checkpoint/testdata").join(BETA_25).join(name)
}

/// The cells of the golden stores as the release that wrote the fixtures
/// held them (one line a cube).
fn fixture_cells() -> Vec<String> {
    fs::read_to_string(fixture("cells.txt")).unwrap().lines().map(str::to_string).collect()
}

/// The data folder of the fixture checkpoint, copied to `dir`.
fn fixture_folder(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir.join("runs")).unwrap();
    let image = dir.join("checkpoint-00000000000000000042.sdcp");
    fs::copy(fixture("checkpoint-00000000000000000042.sdcp"), &image).unwrap();
    for e in fs::read_dir(fixture("runs")).unwrap() {
        let e = e.unwrap();
        fs::copy(e.path(), dir.join("runs").join(e.file_name())).unwrap();
    }
    image
}

/// The images 0.9.0-beta.25 wrote (version 13: a checkpoint with run and
/// filter files, and a catalog image of run frames) are read by this
/// release as that release wrote them: the same model and cells, its
/// layout frames referring to tables of the same frame (the shape its own
/// reader refused), and a database opens on the checkpoint with every
/// cube's cells. Should the format's version change, they are refused as
/// of another version instead.
#[test]
fn images_written_by_0_9_0_beta_25_are_read_as_written() {
    let catalog = fs::read(fixture("catalog.sdimg")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = fixture_folder(dir.path());
    if VERSION != 13 {
        let e = decode(&catalog[..]).err().expect("refused");
        assert!(e.to_string().contains("unsupported image version 13"), "{e}");
        let e = crate::Database::open(crate::DatabaseConfig::in_dir("Golden", dir.path())).expect_err("refused");
        assert!(e.to_string().contains("unsupported image version 13"), "{e}");
        return;
    }
    let lines = fixture_cells();
    let stores = golden_model::golden_stores();
    let caps: Vec<Vec<usize>> = golden_model::CAPS.iter().map(|c| c.to_vec()).collect();
    let header = golden_model::golden_header(&stores);
    // Their layout frames refer to tables written earlier in the same frame.
    let mut tables = 0u32;
    let mut within = 0;
    for (k, b) in frames_of(&catalog) {
        if k == LAYOUT {
            let before = tables;
            let (_, entries) = layout_entries(&b);
            within += entries.iter().filter(|e| e.is_some_and(|i| i >= before)).count();
            tables += entries.iter().filter(|e| e.is_none()).count() as u32;
        }
    }
    assert!(within >= 2, "{within} references within a frame");
    // The catalog image: decoded, and loaded.
    let mut d = decode(&catalog[..]).unwrap();
    for (i, c) in d.cubes.iter_mut().enumerate() {
        assert_eq!(format!("{:?}", applied(c)), lines[i], "cube {i} decoded");
        (c.numeric_coords, c.numeric_values, c.text_coords, c.text_values) = Default::default();
    }
    assert_eq!(model_bytes(&d), model_bytes(&header));
    let (h, back) = load(&catalog, None, &caps).unwrap();
    assert_eq!(model_bytes(&h), model_bytes(&header));
    for (i, s) in back.iter().enumerate() {
        assert_eq!(format!("{:?}", cells_of(s)), lines[i], "cube {i} loaded");
    }
    // The checkpoint with its run and filter files.
    let image = fs::read(&path).unwrap();
    let (h, back) = load(&image, Some(&runs_dir(dir.path())), &caps).unwrap();
    assert_eq!(model_bytes(&h), model_bytes(&header));
    for (i, s) in back.iter().enumerate() {
        assert_eq!(format!("{:?}", cells_of(s)), lines[i], "cube {i} from the checkpoint");
    }
    drop(back);
    let db = crate::Database::open(crate::DatabaseConfig::in_dir("Golden", dir.path())).unwrap();
    let model = db.model();
    for (i, line) in lines.iter().enumerate() {
        let cube = model.cube(&format!("Fixture cube {i}")).unwrap();
        assert_eq!(&format!("{:?}", cells_of(&cube.clone_store())), line, "cube {i} in the database");
    }
}

/// This release writes the golden model as 0.9.0-beta.25 did, byte for
/// byte (the catalog image, the checkpoint, its run and filter files):
/// the format has not changed under its version. A change to what an
/// image holds without a new version fails here; with one, the fixtures
/// are refused (see above) and this compares nothing.
#[test]
fn this_release_writes_the_images_0_9_0_beta_25_wrote() {
    if VERSION != 13 {
        return;
    }
    let stores = golden_model::golden_stores();
    let lines = fixture_cells();
    for (i, s) in stores.iter().enumerate() {
        assert_eq!(format!("{:?}", cells_of(s)), lines[i], "the golden stores hold cube {i}'s cells");
    }
    let header = golden_model::golden_header(&stores);
    let refs: Vec<&CellStore> = stores.iter().collect();
    let catalog = write_image(Vec::new(), &header, &refs, None).unwrap();
    assert!(catalog == fs::read(fixture("catalog.sdimg")).unwrap(), "the catalog image differs");
    let dir = tempfile::tempdir().unwrap();
    let next = std::sync::atomic::AtomicU64::new(1);
    let files = RunFiles::new(dir.path(), &next);
    let path = write(dir.path(), &header, &refs, &files).unwrap();
    assert_eq!(path.file_name(), Some(std::ffi::OsStr::new("checkpoint-00000000000000000042.sdcp")));
    assert!(fs::read(&path).unwrap() == fs::read(fixture(path.file_name().unwrap().to_str().unwrap())).unwrap());
    let mut names: Vec<String> =
        fs::read_dir(fixture("runs")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    let mut ours: Vec<String> = fs::read_dir(runs_dir(dir.path()))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != UNNAMED)
        .collect();
    ours.sort();
    assert_eq!(ours, names);
    for n in &names {
        let a = fs::read(runs_dir(dir.path()).join(n)).unwrap();
        assert!(a == fs::read(fixture("runs").join(n)).unwrap(), "{n} differs");
    }
}

// ----- the model's pieces at a frame's size -----

/// The name of a catalog frame's piece (a dimension's: its own).
fn piece_name(buf: &[u8]) -> String {
    let ciborium::Value::Map(m) = ciborium::from_reader::<ciborium::Value, _>(buf).unwrap() else { panic!("a map") };
    let outer = m[0].0.as_text().unwrap().to_string();
    match (&outer[..], &m[0].1) {
        ("Dimension", ciborium::Value::Map(inner)) => inner[0].0.as_text().unwrap().to_string(),
        _ => outer,
    }
}

fn user(i: usize) -> crate::security::UserInfo {
    crate::security::UserInfo {
        name: format!("user {i}"),
        friendly_name: format!("U{i}"),
        enabled: i.is_multiple_of(2),
        password_hash: i.is_multiple_of(3).then(|| format!("hash {i}")),
        tokens: Vec::new(),
        password_set_ms: i.is_multiple_of(5).then_some(i as u64),
        earlier_passwords: Vec::new(),
        last_active_ms: i as u64,
    }
}

/// Users, annotations and chores one short of a frame's 1,024, at it, one
/// over and two frames and one over, and a header that names a cluster, a
/// catalog position and cubes with rules, a move and a shard: the frames
/// are cut where the format says, and the model read back writes the same
/// frames again.
#[test]
fn the_model_s_pieces_at_the_size_of_a_frame_read_back_as_written() {
    for n in [1023usize, 1024, 1025, 2049] {
        let mut h = bare_header(&[1, 2]);
        h.users = (0..n).map(user).collect();
        h.annotations = (0..n)
            .map(|i| {
                Arc::new(crate::annotation::Annotation {
                    id: format!("a{i}"),
                    cube: "Cube 1".into(),
                    coords: vec![i as ElementId, 1],
                    text: "\u{e9}".repeat(i % 4),
                    creator: "Ann".into(),
                    created_ms: i as u64,
                    updated_by: (i % 2 == 0).then(|| "Bo".into()),
                    updated_ms: (i % 2 == 0).then_some(7),
                    extra: Vec::new(),
                })
            })
            .collect();
        h.chores = (0..n)
            .map(|i| {
                Arc::new(crate::ti::Chore {
                    name: format!("chore {i}"),
                    start_ms: -(i as i64),
                    dst_sensitive: true,
                    active: i % 2 == 1,
                    multiple_commit: false,
                    frequency_secs: 60,
                    tasks: Vec::new(),
                })
            })
            .collect();
        h.catalog_lsn = if n == 1024 { 0 } else { n as u64 };
        h.cluster = (n == 1025).then(|| crate::config::ClusterMembership {
            nodes: vec![crate::config::MemberNode { id: 1, name: "one".into(), address: "a:1".into() }],
            shards: vec![vec![1], vec![1]],
        });
        h.cubes[1].rules = Some("SKIPCHECK;".into());
        h.cubes[1].shard = 3;
        h.cubes[0].moved =
            Some(crate::cube::Moved { staged: "staged".into(), staged_created_ms: 5, shard: 3, pages: 99 });
        let image = image_of_header(&h);
        let frames = frames_of(&image);
        let count = |name: &str| frames.iter().filter(|(k, b)| *k == CATALOG && piece_name(b) == name).count();
        let said = n.div_ceil(1024);
        assert_eq!((count("Users"), count("Annotations"), count("Chores")), (said, said, said), "{n}");
        let catalog_lsn_written = frames[0].1.windows(11).any(|w| w == b"catalog_lsn");
        assert_eq!(catalog_lsn_written, h.catalog_lsn != 0);
        let d = decode(&image[..]).unwrap();
        assert_eq!(d.catalog_lsn, h.catalog_lsn);
        assert_eq!(d.users.len(), n);
        assert_eq!(model_bytes(&d), model_bytes(&h), "{n}");
    }
}

/// Dimensions of 65,535 and 65,536 leaves under one consolidation with an
/// attribute value each (elements, members, edges and values each one
/// short of a piece's 65,536, at it and one over): the pieces are cut
/// where the format says, and the dimension read back writes the same
/// pieces again.
#[test]
#[ignore = "builds dimensions of 65,536 elements: 20 s in a debug build"]
fn dimensions_at_the_size_of_a_piece_read_back_as_written() {
    for leaves in [CHUNK - 1, CHUNK] {
        let name = "Many";
        let mut d = Dimension::new(name).unwrap();
        for e in 0..leaves {
            d.add_element(name, &format!("e{e}"), crate::dimension::ElementType::Numeric).unwrap();
        }
        d.add_element(name, "All", crate::dimension::ElementType::Consolidated).unwrap();
        d.add_attribute("Weight", crate::dimension::AttributeKind::Numeric).unwrap();
        for e in 0..leaves {
            d.add_edge(name, "All", &format!("e{e}"), 1.0).unwrap();
            let id = d.lookup(name, &format!("e{e}")).unwrap();
            d.set_attribute(id, "Weight", Some(crate::dimension::AttrValue::Number(e as f64)), false).unwrap();
        }
        let mut h = bare_header(&[]);
        h.dimensions.push(Arc::new(d));
        let image = image_of_header(&h);
        let frames = frames_of(&image);
        let count = |name: &str| frames.iter().filter(|(k, b)| *k == CATALOG && piece_name(b) == name).count();
        // Elements: the leaves and the consolidation; edges and values:
        // one a leaf.
        assert_eq!(count("Elements"), (leaves + 1).div_ceil(CHUNK), "{leaves}");
        assert_eq!(count("Edges"), leaves.div_ceil(CHUNK), "{leaves}");
        assert_eq!(count("AttrValues"), leaves.div_ceil(CHUNK), "{leaves}");
        assert!(count("Members") >= (leaves + 1).div_ceil(CHUNK), "{leaves}");
        let back = decode(&image[..]).unwrap();
        assert_eq!(model_bytes(&back), model_bytes(&h), "{leaves}");
    }
}
