//! The checkpoint image, state by state: every way positions and cubes
//! share element orders in layout frames (enumerated), every layout frame
//! of written and referred tables a reader can be given, every frame shape
//! a store writes and their order, chunk boundaries, the reader's order
//! errors, damage at every byte, and the images earlier releases wrote.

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
pub(super) fn model_bytes(d: &CheckpointData) -> Vec<u8> {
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

// ----- frames out of order and damaged images -----

/// The frames of a small image: header, a catalog piece, a layout, runs,
/// a count, numbers, cells, END.
pub(super) fn small_image() -> (Vec<u8>, Vec<Vec<usize>>) {
    let (a, ca) = shaped(Shape::RunsAndRecent);
    let (b, cb) = shaped(Shape::Mixed);
    let mut header = bare_header(&[ca.len(), cb.len()]);
    let mut d = Dimension::new("Small").unwrap();
    for e in ["a", "b"] {
        d.add_element("Small", e, crate::dimension::ElementType::Numeric).unwrap();
    }
    header.dimensions.push(Arc::new(d));
    header.decisions.push(("tx".into(), false));
    (write_image(Vec::new(), &header, &[&a, &b], None).unwrap(), vec![ca, cb])
}

/// The errors an image's frames out of their order are refused with:
/// two headers, a piece of the model before the header or after cells,
/// cells before the header, a count at the end that is not the frames',
/// frame kinds no writer writes, an image that stops before its end, has
/// bytes after it or has no header, and run and filter files referred to outside a
/// checkpoint or not there.
#[test]
fn frames_out_of_their_order_are_refused_with_what_is_wrong() {
    let (image, caps) = small_image();
    let frames = frames_of(&image);
    let n = frames.len();
    let header = frames[0].clone();
    let piece = frames.iter().find(|(k, _)| *k == CATALOG).unwrap().clone();
    let numbers = frames.iter().find(|(k, _)| *k == NUMBERS).unwrap().clone();
    let said = |frames: Vec<(u8, Vec<u8>)>| -> String {
        let image = image_of(&frames);
        let a = load(&image, None, &caps).err().map(|e| e.to_string());
        let b = decode(&image[..]).err().map(|e| e.to_string());
        assert_eq!(a.is_some(), b.is_some(), "{a:?} {b:?}");
        a.unwrap_or_default()
    };
    let with_end = |mut f: Vec<(u8, Vec<u8>)>| {
        let count = f.len() as u64;
        f.push((END, end_of(count)));
        f
    };
    // As written: read.
    assert_eq!(said(frames.clone()), "");
    let body = &frames[..n - 1];
    let mut two = vec![header.clone()];
    two.extend_from_slice(body);
    assert!(said(with_end(two)).contains("two headers"));
    let mut before = vec![piece.clone()];
    before.extend_from_slice(body);
    assert!(said(with_end(before)).contains("a piece of the model out of place"));
    let mut after = body.to_vec();
    after.push(piece.clone());
    assert!(said(with_end(after)).contains("a piece of the model out of place"));
    let mut cells_first = vec![numbers.clone()];
    cells_first.extend_from_slice(body);
    assert!(said(with_end(cells_first)).contains("cells before the header"));
    // A header after the cells: the model was given, and this is a second.
    let mut late = body.to_vec();
    late.push(header.clone());
    assert!(said(with_end(late)).contains("two headers"));
    for count in [0, n as u64 - 2, n as u64, u64::MAX] {
        let mut f = body.to_vec();
        f.push((END, end_of(count)));
        assert!(said(f).contains("frame count mismatch"), "{count}");
    }
    for kind in [0u8, 7, 13, 128, 255] {
        let mut f = body.to_vec();
        f.insert(3, (kind, vec![1, 2, 3]));
        assert!(said(with_end(f)).contains(&format!("unknown frame kind {kind}")), "{kind}");
    }
    assert!(said(body.to_vec()).contains("image truncated"));
    // Bytes after the end: refused (they were read past without a word).
    for after in [&[0u8][..], &[3], &image[..]] {
        let longer = [image.as_slice(), after].concat();
        assert!(decode(&longer[..]).err().unwrap().to_string().contains("bytes after its end"));
        assert!(load(&longer, None, &caps).err().unwrap().to_string().contains("bytes after its end"));
    }
    // An image of no header: nothing read (`decode` says so).
    let none = image_of(&[(END, end_of(0))]);
    assert!(decode(&none[..]).err().unwrap().to_string().contains("no header"));
    assert!(load(&none, None, &caps).err().unwrap().to_string().contains("no header"));
    // Only the header: the model, no cells.
    let only = image_of(&[header.clone(), (END, end_of(1))]);
    let d = decode(&only[..]).unwrap();
    assert_eq!(d.decisions, vec![("tx".to_string(), false)]);
    assert!(d.cubes.iter().all(|c| c.numeric_values.is_empty()));
    // Run and filter files: not outside a checkpoint, not when missing.
    let mut runref = Vec::new();
    for x in [0u32, 0, 1] {
        put_u32(&mut runref, x);
    }
    put_u64(&mut runref, 77);
    put_u64(&mut runref, 5);
    let mut filterref = Vec::new();
    put_u32(&mut filterref, 0);
    put_u64(&mut filterref, 78);
    let with_ref = |kind: u8, buf: &Vec<u8>| with_end(vec![header.clone(), (kind, buf.clone())]);
    assert!(said(with_ref(RUNREF, &runref)).contains("a run file outside a checkpoint"));
    assert!(said(with_ref(FILTERREF, &filterref)).contains("a filter file outside a checkpoint"));
    let dir = tempfile::tempdir().unwrap();
    for (kind, buf) in [(RUNREF, &runref), (FILTERREF, &filterref)] {
        let image = image_of(&with_ref(kind, buf));
        assert!(load(&image, Some(dir.path()), &caps).is_err(), "{kind}");
        // An image made elsewhere: a file not among its parts.
        let ids = std::collections::HashMap::from([(1u64, 1u64)]);
        let e = read_image(&image[..], Some((dir.path(), Some(&ids))), |_| Ok(()), |_| Ok(())).err().unwrap();
        assert!(e.to_string().contains("is not among its parts"), "{e}");
    }
    // Not an image, another version, cut inside the magic.
    assert!(decode(&b"SDCKPX\0\0\x0d\0\0\0"[..]).err().unwrap().to_string().contains("not an image"));
    let mut other = image.clone();
    other[8] = 12;
    assert!(decode(&other[..]).err().unwrap().to_string().contains("unsupported image version 12"));
    assert!(decode(&image[..7]).err().unwrap().to_string().contains("not an image"));
}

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
    let cell = [crate::ops::CellWrite { coords: vec![1], value: crate::value::CellValue::Number(2.0) }];
    let mut cells_of_cube = Vec::new();
    pieces::sandbox_cells("Cube", &cell, |b| {
        cells_of_cube.push((PACKED, b.to_vec()));
        Ok(())
    })
    .unwrap();
    assert_eq!(cells_of_cube.len(), 1);
    let cells = read(cells_of_cube.clone());
    assert!(cells.err().unwrap().to_string().contains("cells before their sandbox"));
    let sandbox = |name: &'static str| PieceOut::Sandbox { name, owner: "Ann", shared_with: &[], revision: 4 };
    let two = read(vec![piece(&sandbox("One")), piece(&sandbox("Two")), cells_of_cube[0].clone()]).unwrap();
    let names: Vec<&str> = two.sandboxes.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["One", "Two"]);
    assert_eq!((two.sandboxes[0].changed_cells(), two.sandboxes[1].changed_cells()), (0, 1));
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
    // (As an image writes them: the frames between its header and its end.)
    let frames_of_dimension = |d: &Dimension| {
        let mut h = bare_header(&[]);
        h.dimensions.push(Arc::new(d.clone()));
        let mut frames = frames_of(&image_of_header(&h));
        frames.pop();
        frames.remove(0);
        frames
    };
    let pieces = frames_of_dimension(&d);
    let names: Vec<String> = pieces.iter().map(|(k, b)| frame_piece(*k, b)).collect();
    assert_eq!(names, ["Start", "Elements", "Hierarchy", "Members", "Edges"]);
    let at = |name: &str| names.iter().position(|n| n == name).unwrap_or_else(|| panic!("{name} in {names:?}"));
    let whole = read(pieces.clone()).unwrap();
    assert_eq!(whole.dimensions.len(), 1);
    assert_eq!(frames_of_dimension(&whole.dimensions[0]), pieces, "a dimension read back writes the same pieces");
    let mut no_elements = pieces.clone();
    no_elements.remove(at("Elements"));
    assert!(read(no_elements).err().unwrap().to_string().contains("bad element id"));
    let edges_first: Vec<_> = pieces.iter().filter(|(k, b)| frame_piece(*k, b) == "Edges").cloned().collect();
    assert!(read(edges_first).err().unwrap().to_string().contains("a piece before its dimension"));
    let mut edges_early = pieces.clone();
    let edges = edges_early.remove(at("Edges"));
    edges_early.insert(1, edges);
    assert!(read(edges_early).err().unwrap().to_string().contains("members before their hierarchy"));
    let mut no_start = pieces.clone();
    no_start.remove(at("Start"));
    assert!(read(no_start).err().unwrap().to_string().contains("a piece before its dimension"));
    let mut members_first = pieces.clone();
    members_first.remove(at("Hierarchy"));
    assert!(read(members_first).err().unwrap().to_string().contains("members before their hierarchy"));
}

/// An image of a header and nothing else.
pub(super) fn image_of_header(h: &CheckpointData) -> Vec<u8> {
    write_image(Vec::new(), h, &[], None).unwrap()
}

/// What is wrong with reading `image`, damaged: it must give an error, or
/// the model and cells of `model`/`cells` (damage that changes nothing is
/// no damage); never a panic or another model.
pub(super) fn damaged_read(image: &[u8], caps: &[Vec<usize>], model: &[u8], cells: &[Cells]) -> Option<String> {
    let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| load(image, None, caps)));
    match read {
        Err(_) => return Some("a panic".into()),
        Ok(Err(_)) => {}
        Ok(Ok((h, stores))) => {
            if model_bytes(&h) != model {
                return Some("read as another model".into());
            }
            let got: Vec<Cells> = stores.iter().map(cells_of).collect();
            if got != cells {
                return Some(format!("read as other cells: {got:?}"));
            }
        }
    }
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        decode(image).map(|mut d| {
            let got: Vec<Cells> = d.cubes.iter().map(applied).collect();
            for c in &mut d.cubes {
                (c.numeric_coords, c.numeric_values, c.text_coords, c.text_values) = Default::default();
            }
            (model_bytes(&d), got)
        })
    }));
    match decoded {
        Err(_) => Some("a panic decoding".into()),
        Ok(Ok((m, _))) if m != model => Some("decoded as another model".into()),
        Ok(Ok((_, got))) if got != cells => Some(format!("decoded as other cells: {got:?}")),
        _ => None,
    }
}

/// A small image cut at every byte is refused (it has no end), and with
/// each bit of every byte flipped is refused or reads as it was written:
/// never a panic, never another model or other cells.
#[test]
fn an_image_cut_or_flipped_anywhere_is_refused_or_unchanged() {
    let (image, caps) = small_image();
    let (h, stores) = load(&image, None, &caps).unwrap();
    let model = model_bytes(&h);
    let cells: Vec<Cells> = stores.iter().map(cells_of).collect();
    for cut in 0..image.len() {
        assert!(load(&image[..cut], None, &caps).is_err(), "cut at {cut}");
        assert!(decode(&image[..cut]).is_err(), "cut at {cut}");
    }
    // (A frame's payload is under its checksum, which finds any one bit
    // flipped: one bit of each of its bytes; every bit of the bytes no
    // checksum covers, the file's head and each frame's.)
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
            if let Some(wrong) = damaged_read(&flipped, &caps, &model, &cells) {
                wrongs.push(format!("byte {at} bit {bit}: {wrong}"));
            }
            flipped[at] ^= 1 << bit;
        }
    }
    std::panic::set_hook(hook);
    assert!(wrongs.is_empty(), "{} of {} bytes: {:#?}", wrongs.len(), image.len(), &wrongs[..wrongs.len().min(20)]);
}

// ----- images earlier releases wrote -----

const BETA_25: &str = "0.9.0-beta.25";
/// The images of format 14 (written by this release's build: see
/// `this_release_writes_the_images_of_format_14`).
const FORMAT_14: &str = "format-14";

fn fixture(folder: &str, name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/checkpoint/testdata").join(folder).join(name)
}

/// The cells of the golden stores as the release that wrote the fixtures
/// held them (one line a cube).
fn fixture_cells() -> Vec<String> {
    fs::read_to_string(fixture(FORMAT_14, "cells.txt")).unwrap().lines().map(str::to_string).collect()
}

/// The data folder of a fixture checkpoint, copied to `dir`.
fn fixture_folder(folder: &str, dir: &Path) -> PathBuf {
    fs::create_dir_all(dir.join("runs")).unwrap();
    let image = dir.join("checkpoint-00000000000000000042.sdcp");
    fs::copy(fixture(folder, "checkpoint-00000000000000000042.sdcp"), &image).unwrap();
    for e in fs::read_dir(fixture(folder, "runs")).unwrap() {
        let e = e.unwrap();
        fs::copy(e.path(), dir.join("runs").join(e.file_name())).unwrap();
    }
    image
}

/// The images 0.9.0-beta.25 wrote (format 13: a checkpoint with run and
/// filter files, and a catalog image of run frames; their elements,
/// edges, attribute values and sandbox cells CBOR) are refused as of
/// another version, by the reader and by a database opening on the
/// checkpoint, which leaves the folder as it was: no format is read but
/// the one written.
#[test]
fn images_written_by_0_9_0_beta_25_are_refused() {
    let catalog = fs::read(fixture(BETA_25, "catalog.sdimg")).unwrap();
    assert_eq!(catalog[8..12], 13u32.to_le_bytes());
    let dir = tempfile::tempdir().unwrap();
    let path = fixture_folder(BETA_25, dir.path());
    let before = fs::read(&path).unwrap();
    let e = decode(&catalog[..]).err().expect("refused");
    assert!(e.to_string().contains("unsupported image version 13"), "{e}");
    assert!(e.to_string().contains(&format!("this one reads image version {VERSION}")), "{e}");
    let e = load(&catalog, None, &[]).err().expect("refused");
    assert!(e.to_string().contains("unsupported image version 13"), "{e}");
    assert!(of_another_version(&path));
    let e = crate::Database::open(crate::DatabaseConfig::in_dir("Golden", dir.path())).expect_err("refused");
    assert!(e.to_string().contains("unsupported image version 13"), "{e}");
    assert!(fs::read(&path).unwrap() == before, "the checkpoint left as it was");
    assert_eq!(fs::read_dir(dir.path().join("runs")).unwrap().count(), 9, "its files left");
}

/// The images of format 14 kept in the tests (a checkpoint with run and
/// filter files, and a catalog image of run frames; dimensions with
/// elements of every type, owned consolidations, weights of every form,
/// attribute values that are text and numbers, and a sandbox's numbers
/// and text, all packed) are read as written: the same model and cells,
/// its layout frames referring to tables of the same frame, and a
/// database opens on the checkpoint with every cube's cells. Should the
/// format's version change, they are refused as of another version
/// instead.
#[test]
fn images_of_format_14_are_read_as_written() {
    let catalog = fs::read(fixture(FORMAT_14, "catalog.sdimg")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = fixture_folder(FORMAT_14, dir.path());
    if VERSION != 14 {
        let e = decode(&catalog[..]).err().expect("refused");
        assert!(e.to_string().contains("unsupported image version 14"), "{e}");
        let e = crate::Database::open(crate::DatabaseConfig::in_dir("Golden", dir.path())).expect_err("refused");
        assert!(e.to_string().contains("unsupported image version 14"), "{e}");
        return;
    }
    let lines = fixture_cells();
    let stores = golden_model::golden_stores();
    let caps: Vec<Vec<usize>> = golden_model::CAPS.iter().map(|c| c.to_vec()).collect();
    let header = golden_model::golden_header(&stores);
    // Their layout frames refer to tables written earlier in the same frame.
    let mut tables = 0u32;
    let mut within = 0;
    let mut packed = std::collections::BTreeSet::new();
    for (k, b) in frames_of(&catalog) {
        if k == LAYOUT {
            let before = tables;
            let (_, entries) = layout_entries(&b);
            within += entries.iter().filter(|e| e.is_some_and(|i| i >= before)).count();
            tables += entries.iter().filter(|e| e.is_none()).count() as u32;
        }
        if k == PACKED {
            packed.insert(frame_piece(k, &b));
        }
    }
    assert!(within >= 2, "{within} references within a frame");
    assert_eq!(packed.into_iter().collect::<Vec<_>>(), ["AttrValues", "Edges", "Elements", "SandboxCells"]);
    // The catalog image: decoded, and loaded.
    let mut d = decode(&catalog[..]).unwrap();
    for (i, c) in d.cubes.iter_mut().enumerate() {
        assert_eq!(format!("{:?}", applied(c)), lines[i], "cube {i} decoded");
        (c.numeric_coords, c.numeric_values, c.text_coords, c.text_values) = Default::default();
    }
    assert_eq!(model_bytes(&d), model_bytes(&header));
    assert_eq!(golden_model::golden_said(&d), golden_model::golden_said(&header));
    let (h, back) = load(&catalog, None, &caps).unwrap();
    assert_eq!(model_bytes(&h), model_bytes(&header));
    for (i, s) in back.iter().enumerate() {
        assert_eq!(format!("{:?}", cells_of(s)), lines[i], "cube {i} loaded");
    }
    // The checkpoint with its run and filter files.
    let image = fs::read(&path).unwrap();
    let (h, back) = load(&image, Some(&runs_dir(dir.path())), &caps).unwrap();
    assert_eq!(model_bytes(&h), model_bytes(&header));
    assert_eq!(golden_model::golden_said(&h), golden_model::golden_said(&header));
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

/// This release writes the golden model as the images of format 14 kept
/// in the tests, byte for byte (the catalog image, the checkpoint, its
/// run and filter files): the format has not changed under its version.
/// A change to what an image holds without a new version fails here;
/// with one, the fixtures are refused (see above) and this compares
/// nothing. (The fixtures are written by this test, run once with
/// `SALTYDB_WRITE_FIXTURES` set, by the build that brings a format in.)
#[test]
fn this_release_writes_the_images_of_format_14() {
    if VERSION != 14 {
        return;
    }
    let stores = golden_model::golden_stores();
    let header = golden_model::golden_header(&stores);
    let refs: Vec<&CellStore> = stores.iter().collect();
    let catalog = write_image(Vec::new(), &header, &refs, None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let next = std::sync::atomic::AtomicU64::new(1);
    let files = RunFiles::new(dir.path(), &next);
    let path = write(dir.path(), &header, &refs, &files).unwrap();
    assert_eq!(path.file_name(), Some(std::ffi::OsStr::new("checkpoint-00000000000000000042.sdcp")));
    let mut ours: Vec<String> = fs::read_dir(runs_dir(dir.path()))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != UNNAMED)
        .collect();
    ours.sort();
    if std::env::var_os("SALTYDB_WRITE_FIXTURES").is_some() {
        let to = fixture(FORMAT_14, "");
        let _ = fs::remove_dir_all(&to);
        fs::create_dir_all(to.join("runs")).unwrap();
        fs::write(to.join("catalog.sdimg"), &catalog).unwrap();
        fs::copy(&path, to.join(path.file_name().unwrap())).unwrap();
        for n in &ours {
            fs::copy(runs_dir(dir.path()).join(n), to.join("runs").join(n)).unwrap();
        }
        let cells: String = stores.iter().map(|s| format!("{:?}\n", cells_of(s))).collect();
        fs::write(to.join("cells.txt"), cells).unwrap();
    }
    let lines = fixture_cells();
    for (i, s) in stores.iter().enumerate() {
        assert_eq!(format!("{:?}", cells_of(s)), lines[i], "the golden stores hold cube {i}'s cells");
    }
    assert!(catalog == fs::read(fixture(FORMAT_14, "catalog.sdimg")).unwrap(), "the catalog image differs");
    assert!(
        fs::read(&path).unwrap() == fs::read(fixture(FORMAT_14, path.file_name().unwrap().to_str().unwrap())).unwrap()
    );
    let mut names: Vec<String> = fs::read_dir(fixture(FORMAT_14, "runs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(ours, names);
    for n in &names {
        let a = fs::read(runs_dir(dir.path()).join(n)).unwrap();
        assert!(a == fs::read(fixture(FORMAT_14, "runs").join(n)).unwrap(), "{n} differs");
    }
}

// ----- the model's pieces, layouts that do not fit, runs out of order -----

/// The name of the piece a catalog or packed frame holds.
pub(super) fn frame_piece(kind: u8, buf: &[u8]) -> String {
    match kind {
        PACKED => pieces::name_of(buf).to_string(),
        CATALOG => piece_name(buf),
        k => format!("kind {k}"),
    }
}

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
        let count = |name: &str| frames.iter().filter(|(k, b)| frame_piece(*k, b) == name).count();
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

/// Runs whose element order is not the one given them are refused, not
/// decoded under another: a layout of other positions than the cube's,
/// one of other orders, one given to another cube, none at all. So are
/// runs out of their order (a later run without the one before), as run
/// frames and as run files. A count of loose cells that is not theirs
/// sizes and does not bound: the cells read are those that follow.
#[test]
fn runs_without_their_element_order_or_out_of_order_are_refused() {
    let next = std::sync::atomic::AtomicU64::new(1);
    let dir = tempfile::tempdir().unwrap();
    for files in [false, true] {
        let (a, ca) = shaped(Shape::Shared);
        let (b, cb) = shaped(Shape::RunsAndRecent);
        let caps = vec![ca, cb];
        let header = bare_header(&[3, 2]);
        let rf = files.then(|| RunFiles::new(dir.path(), &next));
        let image = write_image(Vec::new(), &header, &[&a, &b], rf.as_ref()).unwrap();
        let runs = files.then(|| runs_dir(dir.path()));
        let read = |frames: Vec<(u8, Vec<u8>)>| load(&image_of(&frames), runs.as_deref(), &caps).map(|_| ());
        let frames = frames_of(&image);
        assert!(read(frames.clone()).is_ok());
        let at = frames.iter().position(|(k, _)| *k == LAYOUT).unwrap();
        let with_layout = |payload: Vec<u8>| {
            let mut f = frames.clone();
            f[at].1 = payload;
            f
        };
        let layout = |cube: u32, tables: &[&[ElementId]]| {
            let l = Layout::from_tables(tables.iter().map(|t| t.to_vec()).collect()).unwrap();
            TablesOut::default().frame(cube, &l)
        };
        let x4: &[ElementId] = &X4;
        let other: &[ElementId] = &[0, 1, 3, 2];
        for (what, payload) in [
            ("two positions for three", layout(0, &[x4, &[]])),
            ("four positions for three", layout(0, &[x4, &[], x4, &[]])),
            ("other orders", layout(0, &[other, &[], x4])),
            ("another cube's", layout(1, &[x4, &[], x4])),
        ] {
            let e = read(with_layout(payload)).err().unwrap_or_else(|| panic!("{what} taken (files {files})"));
            assert!(e.to_string().contains("element order is missing"), "{what}: {e}");
        }
        let mut none = frames.clone();
        none.remove(at);
        let n = none.len() as u64 - 1;
        none.last_mut().unwrap().1 = end_of(n);
        assert!(read(none).err().unwrap().to_string().contains("element order is missing"));
        // Cube 1's first run left out: its second is out of order.
        let kind = if files { RUNREF } else { RUN };
        let first = frames
            .iter()
            .position(|(k, buf)| *k == kind && u32::from_le_bytes(buf[..4].try_into().unwrap()) == 1)
            .unwrap();
        let mut skipped = frames.clone();
        skipped.remove(first);
        let n = skipped.len() as u64 - 1;
        skipped.last_mut().unwrap().1 = end_of(n);
        let e = read(skipped).expect_err("refused");
        assert!(e.to_string().contains("sorted run 1 out of order"), "{e}");
        // Counts that are not the cells': the cells that follow are read.
        let count_at = frames.iter().position(|(k, _)| *k == COUNT).unwrap();
        for count in [0u64, 1, u32::MAX as u64, u64::MAX] {
            let mut f = frames.clone();
            let cube = f[count_at].1[..4].to_vec();
            f[count_at].1 = [cube, count.to_le_bytes().to_vec()].concat();
            let (_, back) = load(&image_of(&f), runs.as_deref(), &caps).unwrap();
            assert_eq!(cells_of(&back[0]), cells_of(&a), "count {count}");
            assert_eq!(cells_of(&back[1]), cells_of(&b), "count {count}");
        }
    }
}

/// A cells frame whose coordinates are not its values' (by the cube's
/// positions) is refused, by a decoded image as by a loaded one: the
/// cells of two such frames lined up again, and were read as other cells.
#[test]
fn a_cells_frame_whose_coordinates_are_not_its_values_is_refused() {
    let header = bare_header(&[2]);
    let head = frames_of(&image_of_header(&header))[0].clone();
    let cells = |coords: Vec<ElementId>, values: Vec<&str>| {
        let c = CellChunk {
            cube: 0,
            text_coords: coords,
            text_values: values.into_iter().map(str::to_string).collect(),
            ..Default::default()
        };
        let mut b = Vec::new();
        ciborium::into_writer(&c, &mut b).unwrap();
        (CELLS, b)
    };
    let image = |frames: Vec<(u8, Vec<u8>)>| {
        let mut f = vec![head.clone()];
        f.extend(frames);
        let n = f.len() as u64;
        f.push((END, end_of(n)));
        image_of(&f)
    };
    let good = image(vec![cells(vec![1, 2, 3, 4], vec!["a", "b"])]);
    assert_eq!(applied(&decode(&good[..]).unwrap().cubes[0]).1.len(), 2);
    let lined_up = image(vec![cells(vec![1, 2, 3], vec!["a"]), cells(vec![4], vec!["b"])]);
    let e = decode(&lined_up[..]).err().expect("refused");
    assert!(e.to_string().contains("malformed cell data"), "{e}");
    assert!(load(&lined_up, None, &[vec![5, 5]]).err().unwrap().to_string().contains("malformed cell data"));
    // A checkpoint with two such frames (of texts, of numbers): the
    // database is not opened, and the folder is left as it is (a restore
    // checks each frame as decoding does; the cells after a frame's last
    // whole cell were dropped).
    if VERSION == 14 {
        for numeric in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = fixture_folder(FORMAT_14, dir.path());
            let mut frames = frames_of(&fs::read(&path).unwrap());
            let at = frames
                .iter()
                .position(|(k, b)| *k == CELLS && ciborium::from_reader::<CellChunk, _>(&b[..]).unwrap().cube == 0)
                .expect("a cells frame of cube 0");
            let chunk = |coords: Vec<ElementId>, n: usize| {
                let mut c = CellChunk { cube: 0, ..Default::default() };
                if numeric {
                    (c.numeric_coords, c.numeric_values) = (coords, vec![7.5; n]);
                } else {
                    (c.text_coords, c.text_values) = (coords, vec!["zwei".to_string(); n]);
                }
                let mut b = Vec::new();
                ciborium::into_writer(&c, &mut b).unwrap();
                (CELLS, b)
            };
            frames[at] = chunk(vec![2, 2, 2, 1, 1], 2);
            frames.insert(at + 1, chunk(vec![1], 0));
            let end = frames.len() - 1;
            frames[end] = (END, end_of(end as u64));
            fs::write(&path, image_of(&frames)).unwrap();
            let before = fs::read(&path).unwrap();
            let e = crate::Database::open(crate::DatabaseConfig::in_dir("Golden", dir.path())).expect_err("refused");
            assert!(e.to_string().contains("malformed cell data"), "numeric {numeric}: {e}");
            assert!(fs::read(&path).unwrap() == before, "numeric {numeric}: the checkpoint is left as it was");
        }
    }
    // (A zero of either sign is no cell: none is written.)
    let mut s = CellStore::new(2, &[3, 3]);
    s.set_number(&[1, 1], 5.0);
    s.set_number(&[1, 1], -0.0);
    s.set_number(&[2, 2], -0.0);
    assert_eq!(s.numeric_len(), 0);
    let frames = frames_of(&write_image(Vec::new(), &header, &[&s], None).unwrap());
    assert_eq!(frames.len(), 2, "a header and the end");
}

// ----- every piece of a model at once, sandboxes' cells at a frame's size -----

/// A sandbox's cells of a cube as frames give them: per frame, its cube,
/// how many cells, and how many of them text.
fn sandbox_cells_frame(buf: &[u8]) -> (String, usize, usize) {
    let Piece::SandboxCells(cube, cells) = pieces::decode(buf).unwrap() else { panic!("cells") };
    let texts = cells.iter().filter(|c| matches!(c.value, crate::value::CellValue::String(_))).count();
    (cube, cells.len(), texts)
}

/// Every piece of a model an image holds, in one image: sandboxes (one
/// shared with others, its cells of three cubes 65,535, 65,536 and 65,537
/// a cube, numbers and texts; one with no cells between it and a third),
/// private views and subsets, holds, a process, a chore, a prepared
/// transaction, locks, reservations, decisions and those awaiting shards.
/// The pieces come in the order the format gives, each sandbox's cells
/// after it and cut where the format says (65,536 cells of one cube at
/// most at a time, their numbers in one frame and their texts in the
/// next), and the image reads back as the same model: each
/// sandbox with its own cells, revision and users, the image written
/// again the same bytes.
#[test]
fn every_piece_of_a_model_with_sandbox_cells_at_the_size_of_a_frame_reads_back() {
    use crate::ops::{CellWrite, LockTarget, Op};
    use crate::value::CellValue;
    let samples = crate::wal::state_tests::samples();
    let mut h = bare_header(&[2, 2, 2]);
    let cells = |n: usize, cube: u32| -> Vec<CellWrite> {
        (0..n)
            .map(|i| CellWrite {
                coords: vec![(i % 1000) as ElementId, (i / 1000) as ElementId],
                value: if i % 97 == 5 {
                    CellValue::String(format!("t{cube}.{i}"))
                } else {
                    CellValue::Number(i as f64 * 0.5 + f64::from(cube))
                },
            })
            .collect()
    };
    let mut first = crate::sandbox::Sandbox::new("ana", "First");
    first.shared_with = vec!["bo".into(), "cy".into()];
    for (cube, n) in [(0u32, CHUNK - 1), (1, CHUNK), (2, CHUNK + 1)] {
        first.write_kept(&format!("Cube {cube}"), cells(n, cube));
    }
    first.set_revision(3);
    let empty = crate::sandbox::Sandbox::new("bo", "Empty");
    let mut last = crate::sandbox::Sandbox::new("ana", "Last");
    last.write_kept("Cube 1", cells(1, 9));
    last.set_revision(u64::MAX);
    h.sandboxes = vec![Arc::new(first), Arc::new(empty), Arc::new(last)];
    for op in samples {
        match op {
            Op::CreatePrivateView { view, .. } => {
                h.private_views.push(("ana".into(), format!("Cube {}", h.private_views.len()), vec![view]))
            }
            Op::SetProcess { process } => h.processes.push(Arc::new(process)),
            Op::SetChore { chore } => h.chores.push(Arc::new(chore)),
            Op::PrepareTx { txid, shard, writes } => {
                h.prepared.push((txid, PreparedTx { shard, writes, since_ms: 77 }))
            }
            Op::SetLock { target, owner } => h.locks.push((target, owner.unwrap_or_else(|| "bo".into()))),
            _ => {}
        }
    }
    assert!(!h.private_views.is_empty() && h.processes.len() == 1 && h.chores.len() == 1 && h.prepared.len() == 1);
    assert!(h.locks.iter().any(|(t, _)| matches!(t, LockTarget::Element { .. })));
    let subset = |name: &str, expression: Option<&str>| crate::dimension::Subset {
        name: name.into(),
        expression: expression.map(str::to_string),
        elements: if expression.is_some() { Vec::new() } else { vec!["a".into(), "\u{e9}".into()] },
    };
    h.private_subsets = vec![
        ("ana".into(), "P0".into(), "P0".into(), vec![subset("Mine", None), subset("Dyn", Some("{[P0].Members}"))]),
        ("bo".into(), "P1".into(), "Alt".into(), Vec::new()),
    ];
    let mut holds = crate::spread::Holds::default();
    holds.leaves.insert(vec![1, 2]);
    holds.consolidated.insert(vec![0, 0]);
    h.holds = vec![("ana".into(), "Cube 1".into(), holds)];
    h.reservations = vec![crate::reservation::Reservation {
        cube: "Cube 2".into(),
        user: "cy".into(),
        address: vec!["a".into(), String::new()],
        time: 1_700_000_000,
    }];
    h.decisions = vec![("tx-0".into(), false), ("tx-1".into(), true)];
    h.awaiting = vec![("tx-1".into(), vec![1, 2])];
    h.decisions_dropped = 100_001;
    let image = image_of_header(&h);
    let frames = frames_of(&image);
    // The pieces in their order, each sandbox's cells after it.
    let names: Vec<String> =
        frames.iter().filter(|(k, _)| *k == CATALOG || *k == PACKED).map(|(k, b)| frame_piece(*k, b)).collect();
    // (Cubes 0 and 1: numbers, then texts. Cube 2: the same of its first
    // 65,536 cells, then its last cell, a text.)
    let mut want: Vec<&str> = vec!["Sandbox"];
    want.extend(["SandboxCells"; 7]);
    want.extend(["Sandbox", "Sandbox", "SandboxCells"]);
    want.extend(vec!["PrivateViews"; h.private_views.len()]);
    want.extend(["PrivateSubsets", "PrivateSubsets", "Holds", "Process", "Chores", "Prepared"]);
    let dims = names.iter().position(|n| n != "Sandbox" && n != "SandboxCells" && !want.contains(&n.as_str()));
    assert_eq!(names[..dims.unwrap_or(names.len())], want[..], "the pieces in their order");
    let sizes: Vec<(String, usize, usize)> = frames
        .iter()
        .filter(|(k, b)| frame_piece(*k, b) == "SandboxCells")
        .map(|(_, b)| sandbox_cells_frame(b))
        .collect();
    // (Of `n` cells from the first, those that are text: one in 97. A
    // sandbox gives a cube's numbers, then its texts: of 65,537 cells the
    // first 65,536 are every number and all texts but one.)
    let texts = |n: usize| (0..n).filter(|i| i % 97 == 5).count();
    let mut said = Vec::new();
    for (cube, n) in [("Cube 0", CHUNK - 1), ("Cube 1", CHUNK), ("Cube 2", CHUNK + 1)] {
        let over = n.saturating_sub(CHUNK);
        said.push((cube.to_string(), n - texts(n), 0));
        said.push((cube.to_string(), texts(n) - over, texts(n) - over));
        if over > 0 {
            said.push((cube.to_string(), over, over));
        }
    }
    said.push(("Cube 1".to_string(), 1, 0));
    assert_eq!(sizes, said, "each frame of one cube, of 65,536 cells at most, numbers or texts");
    // Read back: the same model, each sandbox its own. (A sandbox gives
    // its texts in no fixed order: its cells are compared as sets.)
    type Kept = Vec<(String, String, Vec<String>, u64, Vec<(String, Vec<String>)>)>;
    let of = |d: &CheckpointData| -> Kept {
        d.sandboxes
            .iter()
            .map(|s| {
                let mut cubes = Vec::new();
                s.each_cube_changes(usize::MAX, |c, cells| {
                    let mut cells: Vec<String> =
                        cells.iter().map(|w| format!("{:?} {:?}", w.coords, w.value)).collect();
                    cells.sort();
                    cubes.push((c.to_string(), cells));
                    Ok(())
                })
                .unwrap();
                (s.name.clone(), s.owner.clone(), s.shared_with.clone(), s.revision(), cubes)
            })
            .collect()
    };
    let mut d = decode(&image[..]).unwrap();
    let kept = of(&h);
    assert!(of(&d) == kept, "each sandbox read back with its own cells, revision and users");
    assert_eq!(kept[0].4.iter().map(|(_, c)| c.len()).sum::<usize>(), 3 * CHUNK);
    assert!(of(&decode(&image_of_header(&d)[..]).unwrap()) == kept, "written again and read");
    (d.sandboxes, h.sandboxes) = (Vec::new(), Vec::new());
    assert!(model_bytes(&d) == model_bytes(&h), "the rest of the model read back writes the same pieces");
    assert_eq!((d.decisions_dropped, &d.awaiting, &d.decisions), (100_001, &h.awaiting, &h.decisions));
    assert_eq!(d.locks.len(), h.locks.len());
    assert_eq!(d.reservations.len(), 1);
}

/// A run's or a key filter's file can be gone while the run lives on in a
/// copy of its store (a checkpoint whose stores no longer held the run
/// removed it, or the stores are written into another folder): an image
/// of the store writes that file again, under a new name, and reads back
/// as the store; the files that are there are not written again. Each
/// file gone in turn, then all at once, then another folder.
#[test]
fn runs_whose_files_are_gone_are_written_to_files_again() {
    let stores = golden_model::golden_stores();
    let caps: Vec<Vec<usize>> = golden_model::CAPS.iter().map(|c| c.to_vec()).collect();
    let header = golden_model::golden_header(&stores);
    let refs: Vec<&CellStore> = stores.iter().collect();
    let want: Vec<Cells> = stores.iter().map(cells_of).collect();
    let next = std::sync::atomic::AtomicU64::new(1);
    let used = |files: &RunFiles| -> Vec<(bool, PathBuf)> {
        let mut u: Vec<(bool, PathBuf)> = files.used_files().into_iter().map(|(f, _, p)| (f, p)).collect();
        u.sort();
        u
    };
    let written = |dir: &Path, what: &str| -> Vec<(bool, PathBuf)> {
        let files = RunFiles::new(dir, &next);
        let image = write_image(Vec::new(), &header, &refs, Some(&files)).unwrap();
        let (_, back) = load(&image, Some(&runs_dir(dir)), &caps).unwrap_or_else(|e| panic!("{what}: {e}"));
        for (i, s) in back.iter().enumerate() {
            assert_eq!(cells_of(s), want[i], "{what}: cube {i}");
        }
        used(&files)
    };
    let dir = tempfile::tempdir().unwrap();
    let mut files = written(dir.path(), "first");
    assert!(files.iter().any(|f| f.0) && files.iter().filter(|f| !f.0).count() >= 2, "{files:?}");
    let n = files.len();
    let sets: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).chain([(0..n).collect()]).collect();
    for gone in sets {
        let what = format!("{:?} gone", gone.iter().map(|&i| &files[i].1).collect::<Vec<_>>());
        for &i in &gone {
            fs::remove_file(&files[i].1).unwrap();
        }
        let again = written(dir.path(), &what);
        assert_eq!(again.len(), n, "{what}");
        let new: Vec<&(bool, PathBuf)> = again.iter().filter(|f| !files.contains(f)).collect();
        assert_eq!(new.len(), gone.len(), "{what}: written again {new:?}");
        assert!(new.iter().all(|f| f.1.exists()), "{what}");
        for &i in &gone {
            assert!(new.iter().any(|f| f.0 == files[i].0), "{what}: of the same kind");
        }
        files = again;
    }
    let other = tempfile::tempdir().unwrap();
    let there = written(other.path(), "another folder");
    assert!(there.len() == n && there.iter().all(|f| f.1.starts_with(other.path())), "{there:?}");
}

/// The list of files no checkpoint names (`runs.unnamed`) removes, with no
/// checkpoint there, only the files of the run folder it names by their
/// names: a name with a path in it (up to the data folder, into a folder
/// of the run folder, absolute, to another folder) names no file of the
/// list, and the file it leads to stays. With a checkpoint there, nothing
/// is removed (the next checkpoint removes what it does not name). The
/// list goes either way.
#[test]
fn the_list_of_files_no_checkpoint_names_removes_only_files_of_the_run_folder() {
    fn file_name(p: &Path) -> String {
        p.file_name().unwrap().to_string_lossy().into_owned()
    }
    let root = tempfile::tempdir().unwrap();
    let (data, other) = (root.path().join("data"), root.path().join("other"));
    let runs = runs_dir(&data);
    let name = |id: u64| file_name(&run_file_path(&runs, id));
    for has_checkpoint in [false, true] {
        let _ = fs::remove_dir_all(&data);
        fs::create_dir_all(runs.join("sub")).unwrap();
        fs::create_dir_all(&other).unwrap();
        let listed = runs.join(name(1));
        let filter = filter_file_path(&runs, 2);
        let up = data.join(name(3));
        let below = runs.join("sub").join(name(4));
        let elsewhere = other.join(name(5));
        for f in [&listed, &filter, &up, &below, &elsewhere] {
            fs::write(f, b"a file").unwrap();
        }
        let list = [
            name(1),
            file_name(&filter),
            format!("..\\{}", name(3)),
            format!("../{}", name(3)),
            format!("sub/{}", name(4)),
            format!("sub\\{}", name(4)),
            elsewhere.display().to_string(),
            format!("..\\..\\other\\{}", name(5)),
            name(6),
            "desktop.ini".into(),
        ];
        fs::write(data.join(UNNAMED), list.iter().map(|n| format!("{n}\n")).collect::<String>()).unwrap();
        let removed = remove_unnamed(&data, has_checkpoint).unwrap();
        let what = format!("checkpoint {has_checkpoint}");
        if has_checkpoint {
            assert!(removed.is_empty() && listed.exists() && filter.exists(), "{what}");
        } else {
            assert_eq!(removed, [name(1), file_name(&filter)], "{what}");
            assert!(!listed.exists() && !filter.exists(), "{what}");
        }
        for f in [&up, &below, &elsewhere] {
            assert!(f.exists(), "{what}: {} removed", f.display());
        }
        assert!(!data.join(UNNAMED).exists(), "{what}: the list left");
    }
}
