//! Checkpoints: a full, consistent image of the model at a given LSN.
//!
//! ```text
//! file   := "SDCKPT\0\0" version:u32le frame* end
//! frame  := kind:u8 len:u32le crc32:u32le payload
//! kinds  := 1 header  (CBOR: the positions the image stands at, the catalog's
//!                      among them, the cube definitions, locks and reservations)
//!           10 catalog (CBOR: a piece of the model, after the header: some users,
//!                      a process, a sandbox, the start of a dimension, a
//!                      hierarchy or 64Ki of its members, ...)
//!           12 packed (binary: a piece of the model that holds something of
//!                      every element or cell, among the catalog frames: 64Ki
//!                      of a dimension's elements, of a hierarchy's edges, of
//!                      an attribute's values or of a sandbox's cells; see
//!                      `pieces`)
//!           2 cells   (CBOR: up to 64Ki text cells of one cube, by header
//!                      position: the cube, the cells' ids one after the
//!                      other, the texts)
//!           3 end     (CBOR: number of frames before it)
//!           4 numbers (binary: up to 64Ki numeric cells of one cube, packed)
//!           5 run     (binary: a range of blocks of one sorted run, as packed in memory)
//!           6 run ref (binary, 24 bytes: a sorted run held in a run file; the
//!                      cube, the run's number, the file's id, the store's
//!                      stored cell count)
//!           8 layout  (binary: the element order a store's runs are keyed under, each
//!                      position's table written once an image and referred to after)
//!           9 filter ref (binary: a store's key filter held in a filter file)
//!           11 count  (binary: how many numeric cells of one cube the numbers frames
//!                      after it hold, so that their store is sized once)
//! runs/run-<id>.sdrun := "SDRUN\0\0\x02" header sections (see store::open_run_file)
//! runs/filter-<id>.sdflt := "SDFLT02\0" keys words word* crc32
//! ```
//! Runs are immutable, so a checkpoint file does not hold them: each run is
//! written once to a run file of its own, and checkpoints refer to it for as
//! long as the store holds the run. A store's key filter is written to a file
//! of its own as well, and the next checkpoint refers to that file when no
//! key was added since. A checkpoint therefore writes only what changed since
//! the one before: new runs (new writes, merge results), the filters of stores
//! written to, and the recent cells; files no checkpoint refers to any more
//! are removed.
//! A shard's consensus snapshot is made the same way (see `write_snapshot`):
//! an image that refers to run files, and beside it other names (hard
//! links) of those files, so that building one writes no run a second time.
//! A catalog's is one stream, its runs held as run frames.
//! A store with sorted runs writes them as run frames (its packed blocks
//! copied, no cell decoded) followed by its recent cells as numbers frames
//! (zeros included, as they mask run values); loading appends the blocks
//! back without sorting. Stores without runs write numbers frames only.
//! A numbers frame packs each cell's coordinates into one integer (the
//! frame's own bit widths per dimension) and stores the difference from the
//! previous cell's (cells come in key order, so differences are small); values
//! are packed per block of 128 as scaled integers (whole multiples of
//! 10^-scale, to four places) at the bits the block needs, like runs in
//! memory (whose blocks go to ten).
//! Images are written and read a frame at a time, so neither side holds a
//! cube's cells twice, nor the model: a dimension is written from where it
//! lies and made from its pieces as they are read. Files are written to a temporary name, fsynced, then
//! atomically renamed to `checkpoint-<lsn>.sdcp`. Consensus snapshots use
//! the same format.

use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::dimension::{Dimension, DimensionBuilder, DimensionPiece, ElementId};
use crate::fsutil::{sync_dir, write_durably};
use crate::store::POW10;
use crate::{Error, Result};

const MAGIC: &[u8; 8] = b"SDCKPT\0\0";
/// The one version read: a data directory of another is refused (and its
/// key filters, which are read through it).
const VERSION: u32 = 15;
const HEADER: u8 = 1;
const CELLS: u8 = 2;
const END: u8 = 3;
const NUMBERS: u8 = 4;
const RUN: u8 = 5;
const RUNREF: u8 = 6;
const LAYOUT: u8 = 8;
const FILTERREF: u8 = 9;
const CATALOG: u8 = 10;
const COUNT: u8 = 11;
const PACKED: u8 = 12;
/// Cells per cells frame.
const CHUNK: usize = 1 << 16;
/// The bytes of a run ref frame: the cube, the run's number among the
/// store's, the run file's id and the store's stored cell count.
const RUNREF_LEN: usize = 24;

/// In a layout frame, a table written before in the image follows: its
/// number among the image's tables.
const TABLE_WRITTEN: u32 = u32::MAX;

/// The element orders an image has written: each table once, by the table
/// held (the stores of cubes that share a dimension share its table). Each
/// cube's whole tables were written into every image: a dimension of 2M
/// elements in 40 cubes, 320 MB (memory audit 13).
#[derive(Default)]
struct TablesOut {
    written: rustc_hash::FxHashMap<*const ElementId, u32>,
}

impl TablesOut {
    /// The layout frame of cube `cube`.
    fn frame(&mut self, cube: u32, layout: &crate::store::Layout) -> Vec<u8> {
        let tables = layout.tables();
        let mut out = Vec::with_capacity(8 + tables.len() * 8);
        put_u32(&mut out, cube);
        put_u32(&mut out, tables.len() as u32);
        for t in tables {
            let next = self.written.len() as u32;
            match self.written.entry(t.as_ptr()) {
                std::collections::hash_map::Entry::Occupied(e) => {
                    put_u32(&mut out, TABLE_WRITTEN);
                    put_u32(&mut out, *e.get());
                }
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(next);
                    put_u32(&mut out, t.len() as u32);
                    out.reserve(t.len() * 4);
                    out.extend(t.iter().flat_map(|x| x.to_le_bytes()));
                }
            }
        }
        out
    }
}

/// The element orders an image has given, in the order they were written.
#[derive(Default)]
struct TablesIn {
    read: Vec<Arc<[ElementId]>>,
}

impl TablesIn {
    /// A layout frame: the cube and its layout.
    fn frame(&mut self, buf: &[u8]) -> Result<(u32, Arc<crate::store::Layout>)> {
        let mut c = Cursor { buf, pos: 0 };
        let (cube, n) = (c.u32()?, c.u32()? as usize);
        let bad = || Error::Stored("image: malformed element order".into());
        let (mut tables, mut new): (Vec<Vec<ElementId>>, Vec<usize>) = (Vec::new(), Vec::new());
        for p in 0..n {
            let len = c.u32()?;
            if len == TABLE_WRITTEN {
                // A table written before: by an earlier frame, or earlier in
                // this one (two positions of a cube holding the same table,
                // such as two left in stored order, are written once).
                let i = c.u32()? as usize;
                let t = match self.read.get(i) {
                    Some(t) => t.to_vec(),
                    None => tables[*new.get(i - self.read.len()).ok_or_else(bad)?].clone(),
                };
                tables.push(t);
            } else {
                tables.push(
                    c.take(len as usize * 4)?.as_chunks::<4>().0.iter().map(|x| u32::from_le_bytes(*x)).collect(),
                );
                new.push(p);
            }
        }
        if c.pos != buf.len() {
            return Err(bad());
        }
        let layout = crate::store::Layout::from_tables(tables).ok_or_else(bad)?;
        self.read.extend(new.into_iter().map(|p| layout.tables()[p].clone()));
        Ok((cube, layout))
    }
}

/// What a frame of an image gives of one cube (by its position among the
/// header's cubes).
#[derive(Debug)]
pub(crate) struct CellChunk {
    pub cube: u32,
    pub what: Chunk,
}

/// What a frame gives of a cube's cells: the one thing its kind holds.
/// (It was one structure of every kind's fields, all but one left empty,
/// and a cells frame wrote the empty lists of numbers beside its texts.)
#[derive(Debug)]
pub(crate) enum Chunk {
    /// Numeric cells: as many ids a cell as the cube has positions, one
    /// after the other, and the cells' values (a zero removes).
    Numbers { coords: Vec<ElementId>, values: Vec<f64> },
    /// Text cells, their ids likewise.
    Texts { coords: Vec<ElementId>, values: Vec<String> },
    /// A range of blocks of a sorted run.
    Run(crate::store::RunFrame),
    /// A sorted run mapped from its run file.
    RunFile(RunRef),
    /// The store's key filter: the keys counted, its words, the file it
    /// came from.
    Filter { keys: u64, words: Vec<u64>, file: u64 },
    /// The element order the store's runs are keyed under (it precedes
    /// them).
    Layout(std::sync::Arc<crate::store::Layout>),
    /// How many numeric cells the cube's numbers frames that follow hold.
    Count(u64),
}

/// A cells frame: text cells of one cube, as many ids a cell as the cube
/// has positions. Written from where the cells lie and read into lists of
/// its own.
#[derive(Serialize, Deserialize)]
struct TextCells<C, V> {
    cube: u32,
    coords: C,
    values: V,
}

impl CellChunk {
    /// Loads what the chunk holds into the store being loaded (`what`: the
    /// image, as an error names it).
    pub(crate) fn load_into(self, store: &mut crate::store::Loader, what: &str) -> Result<()> {
        let arity = store.arity().max(1);
        let lined_up = |ids: usize, values: usize| match ids == values * arity {
            true => Ok(()),
            false => Err(Error::Stored(format!("{what}: malformed cell data"))),
        };
        match self.what {
            Chunk::Count(count) => store.expect_numbers(count),
            Chunk::Layout(layout) => store.set_layout(layout),
            Chunk::Run(run) => store.push_run_frame(run)?,
            Chunk::RunFile(r) => store.push_run_file(r.run, r.live, r.file, r.data)?,
            Chunk::Filter { keys, words, file } => store.push_filter_file(keys, words, file),
            Chunk::Numbers { coords, values } => {
                lined_up(coords.len(), values.len())?;
                for (k, v) in coords.chunks_exact(arity).zip(values) {
                    if v == 0.0 {
                        store.push_removal(k);
                    } else {
                        store.push_number(k, v);
                    }
                }
            }
            Chunk::Texts { coords, values } => {
                lined_up(coords.len(), values.len())?;
                for (k, v) in coords.chunks_exact(arity).zip(&values) {
                    store.push_text(k, v);
                }
            }
        }
        Ok(())
    }
}

/// A run a checkpoint refers to: the store's run number, its stored cell
/// count, the run file's id and the run mapped from it.
#[derive(Debug)]
pub(crate) struct RunRef {
    pub run: u32,
    pub live: u64,
    pub file: u64,
    pub data: crate::store::RunFile,
}

// ----- run files -----

/// The run files of a data directory, for one checkpoint.
pub(crate) struct RunFiles<'a> {
    dir: PathBuf,
    /// The next run file id.
    next: &'a std::sync::atomic::AtomicU64,
    /// Files the checkpoint refers to (by id: whether it is a filter
    /// file), and the bytes it wrote to new ones.
    used: std::cell::RefCell<std::collections::BTreeMap<u64, bool>>,
    written: std::cell::Cell<u64>,
    /// New files are listed as named by no checkpoint (none is there).
    note: bool,
}

fn run_file_path(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("run-{id:016x}.sdrun"))
}

fn filter_file_path(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("filter-{id:016x}.sdflt"))
}

/// The id of a run or filter file (they share one numbering).
fn run_file_id(path: &Path) -> Option<u64> {
    let name = path.file_name()?.to_str()?;
    let hex = name
        .strip_prefix("run-")
        .and_then(|n| n.strip_suffix(".sdrun"))
        .or_else(|| name.strip_prefix("filter-").and_then(|n| n.strip_suffix(".sdflt")))?;
    u64::from_str_radix(hex, 16).ok()
}

/// (2: a key's block is its hash scaled to the count, whatever the count.)
const FILTER_MAGIC: &[u8; 8] = b"SDFLT02\0";

/// Writes a store's key filter as a file: magic, keys counted, word count,
/// the words, and a CRC32 of all of that.
#[cfg(test)]
fn write_filter_file(w: &mut impl Write, keys: u64, bits: &[u64]) -> std::io::Result<u64> {
    write_filter_words(w, keys, bits.len(), |put| bits.chunks(1 << 21).try_for_each(put))
}

/// A filter file of `words` words, which `each` hands over a piece at a
/// time.
fn write_filter_words(
    w: &mut impl Write,
    keys: u64,
    words: usize,
    each: impl FnOnce(&mut dyn FnMut(&[u64]) -> std::io::Result<()>) -> std::io::Result<()>,
) -> std::io::Result<u64> {
    let mut h = crc32fast::Hasher::new();
    let mut head = Vec::with_capacity(24);
    head.extend_from_slice(FILTER_MAGIC);
    put_u64(&mut head, keys);
    put_u64(&mut head, words as u64);
    h.update(&head);
    w.write_all(&head)?;
    let mut written = 0usize;
    each(&mut |piece: &[u64]| {
        let bytes = crate::mapped::bytes_of(piece);
        h.update(bytes);
        written += piece.len();
        w.write_all(bytes)
    })?;
    if written != words {
        return Err(std::io::Error::other("the key filter changed size while it was written"));
    }
    w.write_all(&h.finalize().to_le_bytes())?;
    Ok(28 + words as u64 * 8)
}

/// Reads a filter file back: the keys counted and the words. The words are
/// read into their list a piece at a time. (The file was read whole and the
/// words then copied out of it: twice the filter of a large cube at once,
/// when the server starts and when a snapshot is installed.)
fn read_filter_file(path: &Path) -> Result<(u64, Vec<u64>)> {
    let failed = |e: std::io::Error| Error::Stored(format!("filter file {}: {e}", path.display()));
    let bad = || Error::Stored(format!("filter file {}: malformed", path.display()));
    let mismatch = || Error::Stored(format!("filter file {}: checksum mismatch", path.display()));
    let mut file = File::open(path).map_err(failed)?;
    let len = file.metadata().map_err(failed)?.len();
    let mut head = [0u8; 24];
    if len < 28 {
        return Err(bad());
    }
    file.read_exact(&mut head).map_err(failed)?;
    if &head[..8] != FILTER_MAGIC {
        return Err(bad());
    }
    let keys = u64::from_le_bytes(head[8..16].try_into().unwrap());
    let n = u64::from_le_bytes(head[16..24].try_into().unwrap());
    // (Words for what the file holds, whatever it says it holds: the
    // checksum is told first, as it was.)
    let held = (len - 28) / 8;
    let mut hash = crc32fast::Hasher::new();
    hash.update(&head);
    let mut words = vec![0u64; held as usize];
    let mut piece = vec![0u8; (1 << 16).min(words.len() * 8)];
    let mut at = 0;
    while at < words.len() {
        let bytes = piece.len().min((words.len() - at) * 8);
        file.read_exact(&mut piece[..bytes]).map_err(failed)?;
        hash.update(&piece[..bytes]);
        for (w, x) in words[at..].iter_mut().zip(piece[..bytes].as_chunks::<8>().0) {
            *w = u64::from_le_bytes(*x);
        }
        at += bytes / 8;
    }
    let mut rest = Vec::new();
    file.read_to_end(&mut rest).map_err(failed)?;
    let Some(sum_at) = rest.len().checked_sub(4) else { return Err(bad()) };
    hash.update(&rest[..sum_at]);
    if hash.finalize() != u32::from_le_bytes(rest[sum_at..].try_into().unwrap()) {
        return Err(mismatch());
    }
    if sum_at != 0 || n != held {
        return Err(bad());
    }
    Ok((keys, words))
}

#[cfg(test)]
mod filter_file_tests {
    use super::*;

    /// A filter file is read back as written, also one of more words than
    /// are read at once and one of none; one changed or cut short is
    /// refused with the words it was refused with.
    #[test]
    fn a_filter_file_is_read_back_a_piece_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        for n in [0usize, 1, 8_191, 8_192, 8_193, 20_000] {
            let words: Vec<u64> = (0..n as u64).map(|i| i.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 7).collect();
            let mut bytes = Vec::new();
            assert_eq!(write_filter_file(&mut bytes, 42 + n as u64, &words).unwrap(), bytes.len() as u64);
            fs::write(&path, &bytes).unwrap();
            assert_eq!(read_filter_file(&path).unwrap(), (42 + n as u64, words), "{n} words");
            let said = |bytes: &[u8]| {
                fs::write(&path, bytes).unwrap();
                read_filter_file(&path).unwrap_err().to_string()
            };
            // A byte changed anywhere: the checksum (the magic first).
            for at in [8, 16, 23, bytes.len() / 2, bytes.len() - 1] {
                let mut changed = bytes.clone();
                changed[at] ^= 0x40;
                assert!(said(&changed).ends_with("checksum mismatch."), "{n} words, byte {at}");
            }
            let mut changed = bytes.clone();
            changed[0] ^= 1;
            assert!(said(&changed).ends_with("malformed."));
            // Cut short, or with more after it.
            assert!(said(&bytes[..27]).ends_with("malformed."));
            if n > 0 {
                assert!(said(&bytes[..bytes.len() - 1]).ends_with("checksum mismatch."));
                assert!(said(&bytes[..bytes.len() - 8]).ends_with("checksum mismatch."));
            }
            let mut longer = bytes.clone();
            longer.extend([0u8; 3]);
            assert!(said(&longer).ends_with("checksum mismatch."));
            // A count that is not the file's, under a checksum that holds.
            let mut miscounted = bytes[..bytes.len() - 4].to_vec();
            miscounted[16..24].copy_from_slice(&(n as u64 + 1).to_le_bytes());
            let sum = crc32fast::hash(&miscounted);
            miscounted.extend(sum.to_le_bytes());
            assert!(said(&miscounted).ends_with("malformed."));
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Called at each step of writing the files of a checkpoint, a backup
    /// or a snapshot on this thread, with what was just done (tests: the
    /// files as a crash right after it leaves them).
    pub(crate) static AT_STEP: std::cell::RefCell<Option<Box<dyn FnMut(&str)>>> = const { std::cell::RefCell::new(None) };
}

/// A step of writing the files of an image is done (see `AT_STEP`;
/// nothing outside the tests).
#[inline]
pub(crate) fn step(_what: &str) {
    #[cfg(test)]
    AT_STEP.with(|s| {
        if let Some(f) = s.borrow_mut().as_mut() {
            f(_what)
        }
    });
}

/// At open: removes what writes a stop cut short left in the data folder
/// `dir`: files being written (`.tmp`), there and among the run files,
/// and the folders of other names a backup gave run files (named
/// `staging` first). (A run file being written before the first
/// checkpoint was left among the run files, and the open, which took it
/// for one a lost checkpoint named, refused the folder.)
pub(crate) fn remove_temp_files(dir: &Path, staging: &str) {
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.path().extension().is_some_and(|x| x == "tmp") {
                let _ = fs::remove_file(e.path());
            }
            if e.file_name().to_string_lossy().starts_with(staging) {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }
    for e in fs::read_dir(runs_dir(dir)).into_iter().flatten().flatten() {
        if e.path().extension().is_some_and(|x| x == "tmp") && e.path().is_file() {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// Whether the file at `path` is named as a run or a filter file is.
pub(crate) fn is_run_file(path: &Path) -> bool {
    run_file_id(path).is_some()
}

/// The directory of a data directory's run files.
pub(crate) fn runs_dir(dir: &Path) -> PathBuf {
    dir.join("runs")
}

/// The first unused run file id of a data directory.
pub(crate) fn next_run_id(dir: &Path) -> u64 {
    let ids = fs::read_dir(runs_dir(dir)).into_iter().flatten().flatten().filter_map(|e| run_file_id(&e.path()));
    ids.max().map_or(1, |m| m + 1)
}

impl<'a> RunFiles<'a> {
    pub(crate) fn new(dir: &Path, next: &'a std::sync::atomic::AtomicU64) -> Self {
        RunFiles {
            // (With a checkpoint there, files it does not name are removed
            // by the next one; with none, they stop the open: listed.)
            note: list_checkpoints(dir).map_or(true, |c| c.is_empty()),
            dir: runs_dir(dir),
            next,
            used: Default::default(),
            written: Default::default(),
        }
    }

    /// The files the image refers to, in the order of their ids: whether
    /// it is a filter file, its id and where it is.
    pub(crate) fn used_files(&self) -> Vec<(bool, u64, PathBuf)> {
        let path = |filter, id| if filter { filter_file_path(&self.dir, id) } else { run_file_path(&self.dir, id) };
        self.used.borrow().iter().map(|(&id, &filter)| (filter, id, path(filter, id))).collect()
    }

    /// A file about to be written, listed where no checkpoint is there
    /// (see `UNNAMED`).
    fn note(&self, path: &Path) -> Result<()> {
        match path.file_name().and_then(|n| n.to_str()) {
            Some(name) if self.note => note_unnamed(&self.dir, &[name.to_string()]),
            _ => Ok(()),
        }
    }

    /// Bytes written to new run files.
    pub(crate) fn written(&self) -> u64 {
        self.written.get()
    }

    /// The file of the store's run `r`: written now unless the run has one.
    fn file_of(&self, store: &crate::store::CellStore, r: usize) -> Result<u64> {
        let mut id = store.run_file(r);
        // A file can be gone while its run lives on in a copy of a store.
        if id == 0 || !run_file_path(&self.dir, id).exists() {
            id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            fs::create_dir_all(&self.dir)?;
            let path = run_file_path(&self.dir, id);
            self.note(&path)?;
            let steps = ["run file created", "run file written", "run file named"];
            let bytes = write_durably(&path, Some(steps), |w| store.write_run_file(r, w))?;
            self.written.set(self.written.get() + bytes);
            store.set_run_file(r, id);
        }
        self.used.borrow_mut().insert(id, false);
        Ok(id)
    }

    /// The file of the store's key filter: written now unless the filter is
    /// in one as it is (no key was added since). 0 without a filter.
    fn filter_file_of(&self, store: &crate::store::CellStore) -> Result<u64> {
        let mut id = store.key_filter_file();
        if id == 0 || !filter_file_path(&self.dir, id).exists() {
            let (words, keys) = store.key_filter_len();
            if words == 0 {
                return Ok(0);
            }
            id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            fs::create_dir_all(&self.dir)?;
            let path = filter_file_path(&self.dir, id);
            self.note(&path)?;
            let steps = ["filter file created", "filter file written", "filter file named"];
            let bytes = write_durably(&path, Some(steps), |w| {
                write_filter_words(w, keys, words, |put| store.key_filter_words(put))
            })?;
            self.written.set(self.written.get() + bytes);
            store.set_key_filter_file(id);
        }
        self.used.borrow_mut().insert(id, true);
        Ok(id)
    }

    /// Makes the new run files' names durable (before the checkpoint that
    /// refers to them is).
    fn sync(&self) {
        if self.written.get() > 0 {
            let _ = sync_dir(&self.dir);
        }
    }

    /// Removes the run files the checkpoint just written does not refer to.
    /// A file still mapped by a run that readers hold may refuse to go
    /// (Windows); the next checkpoint tries again. Gives the files that
    /// stayed.
    pub(crate) fn remove_unused(&self) -> Vec<PathBuf> {
        let used = self.used.borrow();
        let mut left = Vec::new();
        for e in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let path = e.path();
            if run_file_id(&path).is_none_or(|id| !used.contains_key(&id)) {
                match fs::remove_file(&path) {
                    Ok(()) => step("unused run file removed"),
                    Err(_) => left.push(path),
                }
            }
        }
        left
    }
}

/// The next frame: its kind and checked payload.
fn read_frame(r: &mut impl Read) -> Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 9];
    r.read_exact(&mut head).map_err(|_| Error::Stored("image truncated".into()))?;
    let len = u32::from_le_bytes(head[1..5].try_into().unwrap()) as usize;
    let crc = u32::from_le_bytes(head[5..9].try_into().unwrap());
    // (Read as it comes, not into a buffer of the length the head states:
    // the head has no checksum of its own, and a damaged length of 4 GB on
    // a machine without that memory aborted the server instead of failing
    // the read; robustness C1.)
    let mut buf = Vec::with_capacity(len.min(64 << 20));
    r.take(len as u64).read_to_end(&mut buf).map_err(|_| Error::Stored("image truncated".into()))?;
    if buf.len() != len {
        return Err(Error::Stored("image truncated".into()));
    }
    if crc32fast::hash(&buf) != crc {
        return Err(Error::Stored("image checksum mismatch".into()));
    }
    Ok((head[0], buf))
}

// ----- run frames -----

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let b = self.buf.get(self.pos..self.pos + n).ok_or_else(|| Error::Stored("run frame truncated".into()))?;
        self.pos += n;
        Ok(b)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn u64s(&mut self, n: usize) -> Result<Vec<u64>> {
        self.take(n * 8)?.as_chunks::<8>().0.iter().map(|c| Ok(u64::from_le_bytes(*c))).collect()
    }
}

fn encode_run(cube: u32, f: &crate::store::RunFrame) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        64 + f.fences.len() * 40 + f.key_words.len() * 8 + f.value_words.len() * 8 + f.raw.len() * 8,
    );
    put_u32(&mut out, cube);
    put_u32(&mut out, f.bits.len() as u32);
    out.extend_from_slice(&f.bits);
    put_u64(&mut out, f.layout);
    put_u64(&mut out, f.live);
    put_u32(&mut out, f.run);
    put_u32(&mut out, f.runs);
    put_u32(&mut out, f.first_block);
    put_u32(&mut out, f.nkeys);
    put_u32(&mut out, f.fences.len() as u32);
    for &x in &f.fences {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.extend_from_slice(&f.widths);
    for &x in &f.key_starts {
        put_u64(&mut out, x);
    }
    put_u32(&mut out, f.key_words.len() as u32);
    for &x in &f.key_words {
        put_u64(&mut out, x);
    }
    for &(base, scale, width, start) in &f.vblocks {
        put_u64(&mut out, base as u64);
        out.push(scale);
        out.push(width);
        put_u64(&mut out, start);
    }
    put_u32(&mut out, f.value_words.len() as u32);
    for &x in &f.value_words {
        put_u64(&mut out, x);
    }
    put_u32(&mut out, f.raw.len() as u32);
    for &x in &f.raw {
        put_u64(&mut out, x.to_bits());
    }
    put_u32(&mut out, f.zones.len() as u32);
    for &(lo, hi) in &f.zones {
        put_u32(&mut out, lo);
        put_u32(&mut out, hi);
    }
    put_u32(&mut out, f.bloom.len() as u32);
    out.extend(f.bloom.iter().flat_map(|w| w.to_le_bytes()));
    put_u32(&mut out, f.filter.len() as u32);
    out.extend(f.filter.iter().flat_map(|w| w.to_le_bytes()));
    put_u64(&mut out, f.filter_keys);
    out
}

fn decode_run(buf: &[u8]) -> Result<CellChunk> {
    let mut c = Cursor { buf, pos: 0 };
    let cube = c.u32()?;
    let nbits = c.u32()? as usize;
    let bits = c.take(nbits)?.to_vec();
    let layout = c.u64()?;
    let live = c.u64()?;
    let (run, runs, first_block, nkeys) = (c.u32()?, c.u32()?, c.u32()?, c.u32()?);
    let nblocks = c.u32()? as usize;
    let fences = c.take(nblocks * 16)?.as_chunks::<16>().0.iter().map(|x| u128::from_le_bytes(*x)).collect();
    let widths = c.take(nblocks)?.to_vec();
    let key_starts = c.u64s(nblocks)?;
    let n = c.u32()? as usize;
    let key_words = c.u64s(n)?;
    let mut vblocks = Vec::with_capacity(nblocks);
    for _ in 0..nblocks {
        let base = c.u64()? as i64;
        let (scale, width) = (c.u8()?, c.u8()?);
        let start = c.u64()?;
        vblocks.push((base, scale, width, start));
    }
    let n = c.u32()? as usize;
    let value_words = c.u64s(n)?;
    let n = c.u32()? as usize;
    let raw = c.u64s(n)?.into_iter().map(f64::from_bits).collect();
    let n = c.u32()? as usize;
    let mut zones = Vec::with_capacity(n);
    for _ in 0..n {
        zones.push((c.u32()?, c.u32()?));
    }
    let n = c.u32()? as usize;
    let bloom = c.u64s(n)?;
    let n = c.u32()? as usize;
    let filter = c.u64s(n)?;
    let filter_keys = c.u64()?;
    if c.pos != buf.len() {
        return Err(Error::Stored("run frame: trailing bytes".into()));
    }
    let frame = crate::store::RunFrame {
        bits,
        layout,
        live,
        run,
        runs,
        first_block,
        nkeys,
        fences,
        widths,
        key_starts,
        key_words,
        vblocks,
        value_words,
        raw,
        zones,
        bloom,
        filter,
        filter_keys,
        file: 0,
    };
    Ok(CellChunk { cube, what: Chunk::Run(frame) })
}

fn frame<W: Write>(w: &mut W, kind: u8, payload: &impl Serialize) -> Result<()> {
    let mut buf = Vec::new();
    ciborium::into_writer(payload, &mut buf).map_err(|e| Error::Stored(format!("image encode: {e}")))?;
    frame_bytes(w, kind, &buf)
}

fn frame_bytes<W: Write>(w: &mut W, kind: u8, buf: &[u8]) -> Result<()> {
    let len = u32::try_from(buf.len()).map_err(|_| Error::Stored("image frame too large".into()))?;
    w.write_all(&[kind])?;
    w.write_all(&len.to_le_bytes())?;
    w.write_all(&crc32fast::hash(buf).to_le_bytes())?;
    w.write_all(buf)?;
    Ok(())
}

// ----- numbers frames -----

fn put_varint(out: &mut Vec<u8>, mut v: u128) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn get_varint(buf: &[u8], pos: &mut usize) -> Result<u128> {
    let mut v: u128 = 0;
    let mut shift = 0u32;
    loop {
        let b = *buf.get(*pos).ok_or_else(|| Error::Stored("numbers frame truncated".into()))?;
        *pos += 1;
        if shift >= 128 {
            return Err(Error::Stored("numbers frame: bad varint".into()));
        }
        v |= ((b & 0x7f) as u128) << shift;
        if b & 0x80 == 0 {
            return Ok(v);
        }
        shift += 7;
    }
}

fn zigzag(v: i128) -> u128 {
    ((v << 1) ^ (v >> 127)) as u128
}

fn unzigzag(v: u128) -> i128 {
    ((v >> 1) as i128) ^ -((v & 1) as i128)
}

/// The scales a numbers frame's value blocks are written at: 0 to 4
/// places. A block with a value of more goes as plain numbers, eight bytes
/// a value, where a run's block is packed to ten. (To ten here as well,
/// rates of six places took half the bytes, and a database of 1,000 cubes
/// with 990 of them each opened 3 to 5% slower with its files in the
/// system's cache: not taken.)
const SCALES: usize = 5;

/// The least scale every value of a block is an exact multiple of
/// 10^-scale at, and the block's range there. A value a scale does not
/// hold is held by none below the least that holds it, so the next scale
/// tried is that one: a block with a value no scale holds is found at
/// that value, not after trying every scale on the values before it.
fn scaled(block: &[f64]) -> Option<(usize, i64, i64)> {
    let mut scale = 0;
    'scales: loop {
        let (mut lo, mut hi) = (i64::MAX, i64::MIN);
        for &v in block {
            match crate::store::scaled_value(v, scale) {
                Some(i) => (lo, hi) = (lo.min(i), hi.max(i)),
                None => {
                    scale = (scale + 1..SCALES).find(|s| crate::store::scaled_value(v, *s).is_some())?;
                    continue 'scales;
                }
            }
        }
        return Some((scale, lo, hi));
    }
}

/// Encodes numeric cells (`arity` ids per cell, in the store's key order).
fn encode_numbers(cube: u32, arity: usize, coords: &[ElementId], values: &[f64]) -> Vec<u8> {
    let n = values.len();
    let mut out = Vec::with_capacity(n * 6 + 16);
    put_varint(&mut out, cube as u128);
    put_varint(&mut out, arity as u128);
    put_varint(&mut out, n as u128);
    // Bits per dimension for this frame.
    let mut widths = vec![0u8; arity];
    for cell in coords.chunks(arity.max(1)) {
        for (w, &id) in widths.iter_mut().zip(cell) {
            *w = (*w).max((32 - id.leading_zeros()) as u8);
        }
    }
    let total: u32 = widths.iter().map(|w| *w as u32).sum();
    let packed = total <= 127;
    out.push(u8::from(packed));
    if packed {
        out.extend_from_slice(&widths);
        let mut prev: u128 = 0;
        for cell in coords.chunks(arity.max(1)) {
            let mut k: u128 = 0;
            let mut shift = 0u32;
            for (&id, &w) in cell.iter().zip(&widths) {
                k |= (id as u128) << shift;
                shift += w as u32;
            }
            put_varint(&mut out, zigzag(k as i128 - prev as i128));
            prev = k;
        }
    } else {
        let mut prev = vec![0i128; arity];
        for cell in coords.chunks(arity.max(1)) {
            for (p, &id) in prev.iter_mut().zip(cell) {
                put_varint(&mut out, zigzag(id as i128 - *p));
                *p = id as i128;
            }
        }
    }
    for block in values.chunks(128) {
        match scaled(block) {
            Some((s, lo, hi)) => {
                let width = 64 - ((hi - lo) as u64).leading_zeros();
                out.push(1 + s as u8);
                put_varint(&mut out, zigzag(lo as i128));
                out.push(width as u8);
                let (mut acc, mut bits) = (0u128, 0u32);
                for &v in block {
                    let i = (v * POW10[s]).round() as i64;
                    acc |= ((i - lo) as u64 as u128) << bits;
                    bits += width;
                    while bits >= 8 {
                        out.push(acc as u8);
                        acc >>= 8;
                        bits -= 8;
                    }
                }
                if bits > 0 {
                    out.push(acc as u8);
                }
            }
            None => {
                out.push(0);
                for v in block {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
    }
    out
}

/// The cube a numbers frame is of and the positions it gives each cell, as
/// its first bytes say. They are held to the cube's own before the cells
/// are read: a position where every id is 0 takes no bytes of a cell, so
/// a frame of a megabyte can say a million positions for each of many
/// cells, and room for their ids was made before they were read.
fn numbers_of(buf: &[u8]) -> Result<(u32, u128)> {
    let mut pos = 0;
    let cube = u32::try_from(get_varint(buf, &mut pos)?)
        .map_err(|_| Error::Stored("numbers frame: no cube's position".into()))?;
    Ok((cube, get_varint(buf, &mut pos)?))
}

/// The cells of a numbers frame: their cube, their ids one after the
/// other and their values.
fn decode_numbers(buf: &[u8]) -> Result<(u32, Vec<ElementId>, Vec<f64>)> {
    let bad = || Error::Stored("numbers frame truncated".into());
    let mut pos = 0usize;
    // (What no writer writes is a damaged frame, said as one, not taken as
    // something else: a count of cells or positions past the frame's
    // bytes (each cell takes one at least, and each position of a packed
    // frame) or more cells than a frame is given, with no room made for
    // it; a position wider than an id, or packed keys wider than a key; a
    // key or an id out of its range. The positions are the cube's: see
    // `numbers_of`.)
    let at_most = |v: u128, most: usize| usize::try_from(v).ok().filter(|v| *v <= most).ok_or_else(bad);
    let cube = u32::try_from(get_varint(buf, &mut pos)?).map_err(|_| bad())?;
    let arity = at_most(get_varint(buf, &mut pos)?, buf.len())?;
    let n = at_most(get_varint(buf, &mut pos)?, buf.len().min(CHUNK))?;
    let packed = *buf.get(pos).ok_or_else(bad)? == 1;
    pos += 1;
    let mut coords = Vec::with_capacity(n * arity);
    if packed {
        let widths = buf.get(pos..pos + arity).ok_or_else(bad)?.to_vec();
        pos += arity;
        let total: u32 = widths.iter().map(|&w| w as u32).sum();
        if widths.iter().any(|&w| w > 32) || total > 127 {
            return Err(bad());
        }
        let mut prev: i128 = 0;
        for _ in 0..n {
            let k = prev.checked_add(unzigzag(get_varint(buf, &mut pos)?)).ok_or_else(bad)?;
            if k < 0 || k >> total != 0 {
                return Err(bad());
            }
            prev = k;
            let mut k = k as u128;
            for &w in &widths {
                coords.push((k & ((1u128 << w) - 1)) as ElementId);
                k >>= w;
            }
        }
    } else {
        let mut prev = vec![0i128; arity];
        for _ in 0..n {
            for p in prev.iter_mut() {
                *p = p.checked_add(unzigzag(get_varint(buf, &mut pos)?)).ok_or_else(bad)?;
                coords.push(ElementId::try_from(*p).map_err(|_| bad())?);
            }
        }
    }
    let mut values = Vec::with_capacity(n);
    while values.len() < n {
        let count = (n - values.len()).min(128);
        let kind = *buf.get(pos).ok_or_else(bad)?;
        pos += 1;
        if kind == 0 {
            for _ in 0..count {
                let b = buf.get(pos..pos + 8).ok_or_else(bad)?;
                values.push(f64::from_le_bytes(b.try_into().unwrap()));
                pos += 8;
            }
            continue;
        }
        let scale = (kind - 1) as usize;
        let lo = unzigzag(get_varint(buf, &mut pos)?) as i64;
        let width = *buf.get(pos).ok_or_else(bad)? as u32;
        pos += 1;
        // (A scale or a width no block is written with is a damaged file,
        // said as one: not an index past the table or a shift past the
        // word, which end the server. Security audit I1.)
        if scale >= SCALES || width > 64 {
            return Err(bad());
        }
        let (mut acc, mut bits) = (0u128, 0u32);
        for _ in 0..count {
            while bits < width {
                acc |= (*buf.get(pos).ok_or_else(bad)? as u128) << bits;
                pos += 1;
                bits += 8;
            }
            let off = if width == 0 { 0 } else { (acc & ((1u128 << width) - 1)) as u64 as i64 };
            acc = if width == 0 { acc } else { acc >> width };
            bits -= width;
            let x = lo.wrapping_add(off) as f64;
            values.push(if scale == 0 { x } else { x / POW10[scale] });
        }
    }
    // (Bytes after the last cell: not a numbers frame. A run frame whose
    // kind was damaged to this one read as a frame of no cells, and the
    // run was lost without a word.)
    if pos != buf.len() {
        return Err(Error::Stored("numbers frame: bytes after its cells".into()));
    }
    Ok((cube, coords, values))
}

/// Writes an image: the header, then each store's cells (`stores[i]`
/// belongs to the header's cube `i`), a frame at a time. With `files`,
/// sorted runs go to run files (those that have none yet) and the image
/// refers to them.
pub(crate) fn write_image<W: Write>(
    mut w: W,
    header: &CheckpointData,
    stores: &[&crate::store::CellStore],
    files: Option<&RunFiles>,
) -> Result<W> {
    w.write_all(MAGIC)?;
    w.write_all(&VERSION.to_le_bytes())?;
    let mut frames = 0u64;
    write_catalog(&mut w, header, &mut frames)?;
    let mut tables = TablesOut::default();
    for (i, store) in stores.iter().enumerate() {
        let arity = store.arity();
        // The element order the runs are keyed under goes before them.
        if let Some(layout) = store.layout().filter(|_| store.image_runs() > 0) {
            frame_bytes(&mut w, LAYOUT, &tables.frame(i as u32, layout))?;
            frames += 1;
        }
        // Sorted runs go as they are packed; the recent cells follow them.
        let as_runs = match files {
            Some(files) if store.image_runs() > 0 => {
                let runs = store.image_runs();
                for r in 0..runs {
                    let id = files.file_of(store, r)?;
                    let mut out = Vec::with_capacity(RUNREF_LEN);
                    put_u32(&mut out, i as u32);
                    put_u32(&mut out, r as u32);
                    put_u64(&mut out, id);
                    put_u64(&mut out, store.numeric_len() as u64);
                    frame_bytes(&mut w, RUNREF, &out)?;
                    frames += 1;
                }
                let filter = files.filter_file_of(store)?;
                if filter != 0 {
                    let mut out = Vec::with_capacity(12);
                    put_u32(&mut out, i as u32);
                    put_u64(&mut out, filter);
                    frame_bytes(&mut w, FILTERREF, &out)?;
                    frames += 1;
                }
                true
            }
            _ => store.run_frames(|f| -> Result<()> {
                frame_bytes(&mut w, RUN, &encode_run(i as u32, &f))?;
                frames += 1;
                Ok(())
            })?,
        };
        // How many cells follow as numbers, so that the store they are
        // loaded into makes room for them once (memory audit 7).
        let count = if as_runs { store.layer_numbers() } else { store.numeric_len() };
        if count > 0 {
            let mut out = Vec::with_capacity(12);
            put_u32(&mut out, i as u32);
            put_u64(&mut out, count as u64);
            frame_bytes(&mut w, COUNT, &out)?;
            frames += 1;
        }
        // The numbers, a frame for every `CHUNK` of them, then the texts
        // likewise: the cells of one frame are held at a time.
        let mut failed: Option<Error> = None;
        let (mut coords, mut values): (Vec<ElementId>, Vec<f64>) = (Vec::new(), Vec::new());
        let numbers = |coords: &mut Vec<ElementId>, values: &mut Vec<f64>, w: &mut W, frames: &mut u64| {
            if values.is_empty() {
                return Ok(());
            }
            frame_bytes(w, NUMBERS, &encode_numbers(i as u32, arity, coords, values))?;
            *frames += 1;
            coords.clear();
            values.clear();
            Ok(())
        };
        let mut written = 0usize;
        let mut number = |k: &[ElementId], v| {
            written += 1;
            if failed.is_none() {
                coords.extend_from_slice(k);
                values.push(v);
                if values.len() >= CHUNK {
                    failed = numbers(&mut coords, &mut values, &mut w, &mut frames).err();
                }
            }
        };
        if as_runs {
            store.for_each_layer_number(&mut number);
        } else {
            store.for_each_number(&mut number);
        }
        debug_assert_eq!(written, count, "the numbers of cube {i}");
        if let Some(e) = failed {
            return Err(e);
        }
        numbers(&mut coords, &mut values, &mut w, &mut frames)?;
        let mut failed: Option<Error> = None;
        let mut values: Vec<String> = Vec::new();
        let texts = |coords: &mut Vec<ElementId>, values: &mut Vec<String>, w: &mut W, frames: &mut u64| {
            if values.is_empty() {
                return Ok(());
            }
            frame(w, CELLS, &TextCells { cube: i as u32, coords: &coords[..], values: &values[..] })?;
            *frames += 1;
            coords.clear();
            values.clear();
            Ok(())
        };
        store.for_each_text(|k, v| {
            if failed.is_none() {
                coords.extend_from_slice(k);
                values.push(v.to_string());
                if values.len() >= CHUNK {
                    failed = texts(&mut coords, &mut values, &mut w, &mut frames).err();
                }
            }
        });
        if let Some(e) = failed {
            return Err(e);
        }
        texts(&mut coords, &mut values, &mut w, &mut frames)?;
    }
    frame(&mut w, END, &frames)?;
    if let Some(files) = files {
        files.sync();
    }
    Ok(w)
}

/// Reads the start of an image, its magic, and gives the version it
/// tells.
fn image_version(r: &mut impl Read) -> Result<u32> {
    let mut magic = [0u8; 12];
    r.read_exact(&mut magic).map_err(|_| Error::Stored("not an image".into()))?;
    if &magic[..8] != MAGIC {
        return Err(Error::Stored("not an image".into()));
    }
    Ok(u32::from_le_bytes(magic[8..12].try_into().unwrap()))
}

/// Reads the start of an image, its magic and version: one of another
/// version is refused.
fn read_prologue(r: &mut impl Read) -> Result<()> {
    let version = image_version(r)?;
    if version != VERSION {
        return Err(Error::Stored(another_version("image", version, VERSION)));
    }
    Ok(())
}

/// Reads an image a frame at a time: the header, then every cells frame
/// (`runs`: where the run files the image refers to are, and, for an
/// image made elsewhere, the id each of its files has here).
pub(crate) fn read_image<R: Read>(
    mut r: R,
    runs: Option<(&Path, Option<&std::collections::HashMap<u64, u64>>)>,
    on_header: impl FnOnce(CheckpointData) -> Result<()>,
    mut on_cells: impl FnMut(CellChunk) -> Result<()>,
) -> Result<()> {
    read_prologue(&mut r)?;
    let mut on_header = Some(on_header);
    let mut catalog: Option<Assembling> = None;
    let mut tables = TablesIn::default();
    // The positions of each of the header's cubes.
    let mut arities: Vec<u128> = Vec::new();
    // The model goes to the caller when its last piece is in: before the
    // first frame of cells.
    fn deliver<F: FnOnce(CheckpointData) -> Result<()>>(
        catalog: &mut Option<Assembling>,
        on_header: &mut Option<F>,
    ) -> Result<()> {
        match (catalog.take(), on_header.take()) {
            (Some(catalog), Some(on_header)) => on_header(catalog.finish()),
            (None, None) => Ok(()),
            _ => Err(Error::Stored("image: cells before the header".into())),
        }
    }
    let mut frames = 0u64;
    loop {
        let (kind, buf) = read_frame(&mut r)?;
        // (A frame's kind is not under its checksum: a payload is taken
        // only whole, and only of the length its kind has, so that a kind
        // damaged to another's is refused, not read as something else.)
        fn whole<T: serde::de::DeserializeOwned>(mut buf: &[u8]) -> Result<T> {
            let v = ciborium::from_reader(&mut buf).map_err(|e| Error::Stored(format!("image decode: {e}")))?;
            if !buf.is_empty() {
                return Err(Error::Stored("image decode: bytes after the value".into()));
            }
            Ok(v)
        }
        let sized = |len: usize| {
            if buf.len() == len {
                Ok(Cursor { buf: &buf, pos: 0 })
            } else {
                Err(Error::Stored(format!("image: malformed frame of kind {kind} ({} bytes)", buf.len())))
            }
        };
        if matches!(kind, CELLS | NUMBERS | RUN | RUNREF | FILTERREF | COUNT | LAYOUT) {
            deliver(&mut catalog, &mut on_header)?;
        }
        match kind {
            HEADER => {
                if catalog.is_some() || on_header.is_none() {
                    return Err(Error::Stored("image: two headers".into()));
                }
                let head: Head = whole(&buf)?;
                arities = head.cubes.iter().map(|c| c.dimensions.len() as u128).collect();
                catalog = Some(Assembling::new(head));
            }
            CATALOG => {
                let catalog =
                    catalog.as_mut().ok_or_else(|| Error::Stored("image: a piece of the model out of place".into()))?;
                catalog.add(whole(&buf)?)?;
            }
            PACKED => {
                let catalog =
                    catalog.as_mut().ok_or_else(|| Error::Stored("image: a piece of the model out of place".into()))?;
                catalog.add_packed(pieces::decode(&buf)?)?;
            }
            CELLS => {
                let TextCells::<Vec<ElementId>, Vec<String>> { cube, coords, values } = whole(&buf)?;
                // (A writer makes a frame of the texts there are, of no
                // more than a frame holds.)
                if values.is_empty() || values.len() > CHUNK {
                    return Err(Error::Stored(format!("image: a cells frame of {} cells", values.len())));
                }
                on_cells(CellChunk { cube, what: Chunk::Texts { coords, values } })?
            }
            NUMBERS => {
                let (cube, arity) = numbers_of(&buf)?;
                match arities.get(cube as usize) {
                    Some(own) if *own == arity => {}
                    Some(own) => {
                        return Err(Error::Stored(format!(
                            "image: malformed cell data (a numbers frame of {arity} positions for a cube of {own})"
                        )))
                    }
                    None => return Err(Error::Stored("image: cells of an unknown cube".into())),
                }
                let (cube, coords, values) = decode_numbers(&buf)?;
                on_cells(CellChunk { cube, what: Chunk::Numbers { coords, values } })?
            }
            RUN => on_cells(decode_run(&buf)?)?,
            RUNREF => {
                let mut c = sized(RUNREF_LEN)?;
                let (cube, run) = (c.u32()?, c.u32()?);
                let (file, live) = (c.u64()?, c.u64()?);
                let (dir, ids) = runs.ok_or_else(|| Error::Stored("image: a run file outside a checkpoint".into()))?;
                let file = local_file(ids, file)?;
                // The file mapped as this store's run number `run`.
                let data = crate::store::open_run_file(&run_file_path(dir, file))?;
                on_cells(CellChunk { cube, what: Chunk::RunFile(RunRef { run, live, file, data }) })?;
            }
            FILTERREF => {
                let mut c = sized(12)?;
                let (cube, file) = (c.u32()?, c.u64()?);
                let (dir, ids) =
                    runs.ok_or_else(|| Error::Stored("image: a filter file outside a checkpoint".into()))?;
                let file = local_file(ids, file)?;
                let (keys, words) = read_filter_file(&filter_file_path(dir, file))?;
                on_cells(CellChunk { cube, what: Chunk::Filter { keys, words, file } })?;
            }
            COUNT => {
                let mut c = sized(12)?;
                let (cube, count) = (c.u32()?, c.u64()?);
                on_cells(CellChunk { cube, what: Chunk::Count(count) })?;
            }
            LAYOUT => {
                let (cube, layout) = tables.frame(&buf)?;
                on_cells(CellChunk { cube, what: Chunk::Layout(layout) })?;
            }
            END => {
                let count: u64 = whole(&buf)?;
                if count != frames {
                    return Err(Error::Stored("image: frame count mismatch".into()));
                }
                // (Nothing follows the end: bytes after it are damage, or
                // another image's.)
                if r.read(&mut [0u8; 1])? != 0 {
                    return Err(Error::Stored("image: bytes after its end".into()));
                }
                // (An image without cells: the model is all of it.)
                if catalog.is_some() {
                    deliver(&mut catalog, &mut on_header)?;
                }
                return Ok(());
            }
            k => return Err(Error::Stored(format!("image: unknown frame kind {k}"))),
        }
        frames += 1;
    }
}

/// The id here of a file an image refers to.
fn local_file(ids: Option<&std::collections::HashMap<u64, u64>>, file: u64) -> Result<u64> {
    match ids {
        None => Ok(file),
        Some(ids) => {
            ids.get(&file).copied().ok_or_else(|| Error::Stored(format!("image: file {file} is not among its parts")))
        }
    }
}

// ----- shard snapshots -----

/// A shard's consensus snapshot is a *manifest* file and a directory of
/// *parts*:
///
/// ```text
/// manifest := "SDSNAP1\0" image-len:u64le trailer-len:u32le crc32:u32le
///             image trailer
/// trailer  := count:u32le (filter:u8 id:u64le len:u64le)* crc32:u32le
/// parts    := part-000000, part-000001, ...
/// ```
///
/// The image is a checkpoint's (run refs, filter refs, the recent cells);
/// the parts are the run and filter files it refers to, under other names
/// (hard links: the files stay when checkpoints and merges remove them from
/// the data directory, and cost nothing while the stores still hold them).
/// Sent to another node, a snapshot is one stream: the manifest, then each
/// part's bytes in order. The node receiving it writes the manifest and
/// each part to a file of its own as they arrive, and takes the parts as
/// run files of its own (other names again, under its own ids).
const SNAPSHOT_MAGIC: &[u8; 8] = b"SDSNAP1\0";
const SNAPSHOT_HEAD: u64 = 24;
/// The longest list of parts a snapshot's head may give (17 bytes a part:
/// about four million parts). The head is read from another node's stream
/// and the list is held while it arrives: a length past this is refused,
/// not made room for (up to 4 GiB).
const MOST_LISTED: u64 = 64 << 20;

/// What a snapshot's manifest says of it.
pub(crate) struct SnapshotLayout {
    image: u64,
    /// The manifest's length: where the parts begin in the stream.
    prefix: u64,
    /// Per part: whether it is a filter file, its id where the snapshot
    /// was made, and its length.
    parts: Vec<(bool, u64, u64)>,
}

fn part_path(dir: &Path, i: usize) -> PathBuf {
    dir.join(format!("part-{i:06}"))
}

/// The length of a snapshot stream's head.
pub const SNAPSHOT_STREAM_HEAD: usize = SNAPSHOT_HEAD as usize;

/// From the head of a stream being received: where the list of its parts
/// begins in it and where the manifest ends. `None` for a stream that is
/// not a shard snapshot (it is one file).
pub fn snapshot_stream_manifest(head: &[u8]) -> Option<(u64, u64)> {
    let (at, list) = parse_snapshot_head(head).ok()??;
    Some((at, at.checked_add(list)?))
}

/// A snapshot's head: where the list of its parts begins and that list's
/// length. `None` for bytes that are not a snapshot's head; an error (what
/// is wrong) for a head that is damaged or gives what no snapshot is.
fn parse_snapshot_head(head: &[u8]) -> std::result::Result<Option<(u64, u64)>, &'static str> {
    if head.len() < SNAPSHOT_STREAM_HEAD || &head[..8] != SNAPSHOT_MAGIC {
        return Ok(None);
    }
    if crc32fast::hash(&head[..20]) != u32::from_le_bytes(head[20..24].try_into().unwrap()) {
        return Err("header damaged");
    }
    let image = u64::from_le_bytes(head[8..16].try_into().unwrap());
    let list = u64::from(u32::from_le_bytes(head[16..20].try_into().unwrap()));
    if list > MOST_LISTED {
        return Err("its list of parts is longer than any snapshot's");
    }
    Ok(Some((SNAPSHOT_HEAD.checked_add(image).ok_or("malformed")?, list)))
}

/// From the list of parts of a stream being received: where each part
/// goes in `dir`, and its length.
pub fn snapshot_stream_parts(list: &[u8], dir: &Path) -> Result<Vec<(PathBuf, u64)>> {
    Ok(parts_listed(list)?.iter().enumerate().map(|(i, (_, _, len))| (part_path(dir, i), *len)).collect())
}

/// The parts a manifest's trailer lists.
fn parts_listed(trailer: &[u8]) -> Result<Vec<(bool, u64, u64)>> {
    let len = trailer.len();
    if len < 8 || crc32fast::hash(&trailer[..len - 4]) != u32::from_le_bytes(trailer[len - 4..].try_into().unwrap()) {
        return Err(Error::Stored("snapshot: list of parts damaged".into()));
    }
    let mut c = Cursor { buf: &trailer[..len - 4], pos: 0 };
    let count = c.u32()? as usize;
    let mut parts = Vec::with_capacity(count.min(1 << 16));
    for _ in 0..count {
        parts.push((c.u8()? != 0, c.u64()?, c.u64()?));
    }
    Ok(parts)
}

/// Another name for a file (a copy where the file system gives none).
pub(crate) fn link_or_copy(from: &Path, to: &Path) -> std::io::Result<()> {
    let _ = fs::remove_file(to);
    // (A copy is a new file: on disk before a checkpoint refers to it as
    // a run file it never writes again. A link is the file that was synced
    // when it was written. Robustness X11.)
    fs::hard_link(from, to).or_else(|_| {
        fs::copy(from, to)?;
        File::open(to)?.sync_all()
    })
}

/// Writes a shard snapshot (see [`SNAPSHOT_MAGIC`]): the manifest at
/// `manifest`, the parts in the new directory `parts`. Runs that have no
/// run file yet are written to one, which the next checkpoint refers to.
/// The caller keeps checkpoints away meanwhile (they remove the files no
/// checkpoint refers to).
pub(crate) fn write_snapshot(
    manifest: &Path,
    parts: &Path,
    header: &CheckpointData,
    stores: &[&crate::store::CellStore],
    files: &RunFiles,
) -> Result<()> {
    use std::io::{Seek, SeekFrom};
    fs::create_dir_all(parts)?;
    let mut w = BufWriter::with_capacity(1 << 20, File::create(manifest)?);
    step("snapshot manifest created");
    w.write_all(&[0u8; SNAPSHOT_HEAD as usize])?;
    let mut w = write_image(w, header, stores, Some(files))?;
    w.flush()?;
    step("snapshot image written");
    let image = w.stream_position()? - SNAPSHOT_HEAD;
    let used = files.used_files();
    let mut trailer = Vec::with_capacity(8 + used.len() * 17);
    put_u32(&mut trailer, used.len() as u32);
    for (i, (filter, id, path)) in used.iter().enumerate() {
        let to = part_path(parts, i);
        link_or_copy(path, &to)?;
        step("snapshot part linked");
        trailer.push(u8::from(*filter));
        put_u64(&mut trailer, *id);
        put_u64(&mut trailer, fs::metadata(&to)?.len());
    }
    let crc = crc32fast::hash(&trailer);
    put_u32(&mut trailer, crc);
    w.write_all(&trailer)?;
    w.flush()?;
    step("snapshot trailer written");
    let mut head = Vec::with_capacity(SNAPSHOT_HEAD as usize);
    head.extend_from_slice(SNAPSHOT_MAGIC);
    put_u64(&mut head, image);
    put_u32(&mut head, trailer.len() as u32);
    let crc = crc32fast::hash(&head);
    put_u32(&mut head, crc);
    w.seek(SeekFrom::Start(0))?;
    w.write_all(&head)?;
    w.flush()?;
    w.get_ref().sync_all()?;
    let _ = sync_dir(parts);
    step("snapshot written");
    Ok(())
}

/// The layout of the snapshot whose manifest (or whole stream) is at
/// `path`; `None` for a file that is not a shard snapshot (a catalog's
/// image).
pub(crate) fn snapshot_layout(path: &Path) -> Result<Option<SnapshotLayout>> {
    use std::io::{Seek, SeekFrom};
    let bad = |what: &str| Error::Stored(format!("snapshot {}: {what}", path.display()));
    let mut f = File::open(path)?;
    let mut head = [0u8; SNAPSHOT_HEAD as usize];
    if f.read_exact(&mut head).is_err() {
        return Ok(None);
    }
    let Some((at, len)) = parse_snapshot_head(&head).map_err(bad)? else { return Ok(None) };
    f.seek(SeekFrom::Start(at))?;
    let mut trailer = vec![0u8; len as usize];
    f.read_exact(&mut trailer).map_err(|_| bad("truncated"))?;
    let parts = parts_listed(&trailer).map_err(|_| bad("list of parts damaged"))?;
    Ok(Some(SnapshotLayout { image: at - SNAPSHOT_HEAD, prefix: at + len, parts }))
}

/// The files a snapshot's stream is made of, in order, with the bytes each
/// gives it: the manifest and its parts (for a file that is not a shard
/// snapshot, the file).
pub fn snapshot_files(manifest: &Path, parts: &Path) -> Result<Vec<(PathBuf, u64)>> {
    let Some(layout) = snapshot_layout(manifest)? else {
        return Ok(vec![(manifest.to_path_buf(), fs::metadata(manifest)?.len())]);
    };
    let mut out = vec![(manifest.to_path_buf(), layout.prefix)];
    out.extend(check_parts(manifest, &layout, parts)?);
    Ok(out)
}

/// The parts of the snapshot whose manifest is at `manifest`, in `parts`,
/// each with its length: every one there and of the length the manifest
/// gives.
fn check_parts(manifest: &Path, layout: &SnapshotLayout, parts: &Path) -> Result<Vec<(PathBuf, u64)>> {
    let mut out = Vec::with_capacity(layout.parts.len());
    for (i, (_, _, len)) in layout.parts.iter().enumerate() {
        let path = part_path(parts, i);
        if fs::metadata(&path).map_or(true, |m| m.len() != *len) {
            return Err(Error::Stored(format!(
                "snapshot {}: part {i} is missing or not as it was written",
                manifest.display()
            )));
        }
        out.push((path, *len));
    }
    Ok(out)
}

/// Takes the parts of a snapshot received from another node (its manifest
/// at `manifest`, its parts in `parts`, each a file of its own) as run and
/// filter files of the data directory: another name for each, under a new
/// id. Gives the layout and the new id of every file. The caller keeps
/// checkpoints away until the stores hold the runs.
pub(crate) fn adopt_snapshot(
    manifest: &Path,
    runs: &Path,
    parts: &Path,
    next: &std::sync::atomic::AtomicU64,
) -> Result<(SnapshotLayout, std::collections::HashMap<u64, u64>)> {
    let bad = |what: String| Error::Stored(format!("snapshot {}: {what}", manifest.display()));
    let layout = snapshot_layout(manifest)?.ok_or_else(|| bad("not a shard snapshot".into()))?;
    if fs::metadata(manifest)?.len() != layout.prefix {
        return Err(bad("the manifest is not of the length it gives".into()));
    }
    // Every part there and whole before any is taken.
    let found = check_parts(manifest, &layout, parts)?;
    fs::create_dir_all(runs)?;
    let mut ids = std::collections::HashMap::new();
    let mut taken = Vec::with_capacity(layout.parts.len());
    for ((filter, id, _), (from, _)) in layout.parts.iter().zip(found) {
        let new = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = if *filter { filter_file_path(runs, new) } else { run_file_path(runs, new) };
        taken.push((from, path));
        ids.insert(*id, new);
    }
    // (Listed before any is there: see `note_unnamed`.)
    let names: Vec<String> =
        taken.iter().filter_map(|(_, p)| p.file_name().and_then(|n| n.to_str()).map(str::to_string)).collect();
    note_unnamed(runs, &names)?;
    for (from, to) in &taken {
        link_or_copy(from, to)?;
        step("snapshot part taken");
    }
    let _ = sync_dir(runs);
    let _ = sync_dir(parts);
    Ok((layout, ids))
}

/// The list of the run and filter files that no checkpoint names yet
/// (beside the directory of run files), where none names them at all: the
/// parts a snapshot's install takes, and the run files the first
/// checkpoint or a snapshot built before it writes. A node stopped before
/// a checkpoint names them held run files with no checkpoint, which the
/// open takes for a checkpoint that was lost, and did not open.
pub(crate) const UNNAMED: &str = "runs.unnamed";

/// Lists files (names in the directory of run files `runs`) as written
/// and named by no checkpoint, on disk before they are written.
fn note_unnamed(runs: &Path, names: &[String]) -> Result<()> {
    let marker = runs.with_file_name(UNNAMED);
    let mut f = fs::OpenOptions::new().create(true).append(true).open(&marker)?;
    let mut list = String::new();
    for name in names {
        list.push_str(name);
        list.push('\n');
    }
    f.write_all(list.as_bytes())?;
    f.sync_all()?;
    if let Some(dir) = marker.parent() {
        let _ = sync_dir(dir);
    }
    step("unnamed files listed");
    Ok(())
}

/// A checkpoint is written: the files listed are named by it, or no
/// longer used (it removes those).
pub(crate) fn named(dir: &Path) {
    if fs::remove_file(dir.join(UNNAMED)).is_ok() {
        let _ = sync_dir(dir);
        step("unnamed list removed");
    }
}

/// At open: the files listed as named by no checkpoint (see `UNNAMED`).
/// With no checkpoint at all nothing needs them (the logs hold what the
/// database has; an install that did not get to its checkpoint is not
/// part of it, and its snapshot is sent again), and they are removed.
/// With a checkpoint, those it does not name are removed by the next one.
/// Gives the names of the files removed (a file still open elsewhere can
/// stay listed in its directory until it is closed).
pub(crate) fn remove_unnamed(dir: &Path, has_checkpoint: bool) -> Result<Vec<String>> {
    let marker = dir.join(UNNAMED);
    let Ok(list) = fs::read_to_string(&marker) else { return Ok(Vec::new()) };
    let mut removed = Vec::new();
    if !has_checkpoint {
        let runs = runs_dir(dir);
        for name in list.lines().filter(|n| run_file_id(Path::new(n)).is_some() && !n.contains(['/', '\\'])) {
            match fs::remove_file(runs.join(name)) {
                Ok(()) => removed.push(name.to_string()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        let _ = sync_dir(&runs);
        tracing::warn!(dir = %dir.display(), files = removed.len(), "removed run files no checkpoint named (written before the first checkpoint, or by a snapshot install that did not finish)");
    }
    fs::remove_file(&marker)?;
    let _ = sync_dir(dir);
    Ok(removed)
}

/// The catalog LSN a shard's snapshot was taken at (see
/// `CheckpointData::catalog_lsn`: every image's header says one).
pub(crate) fn snapshot_catalog_lsn(manifest: &Path) -> Result<u64> {
    let layout = snapshot_layout(manifest)?
        .ok_or_else(|| Error::Stored(format!("snapshot {}: not a shard snapshot", manifest.display())))?;
    let mut r = snapshot_image(manifest, &layout)?;
    // (Before anything of it is read: the header of an image of another
    // format was decoded here, and the snapshot's parts were taken into
    // the data folder as run files before the image was refused.)
    let version = image_version(&mut r)?;
    if version != VERSION {
        return Err(Error::Stored(format!(
            "snapshot {}: its image is of format {version} and this version reads format {VERSION}: the node that sent it runs another version, and nothing of the snapshot is taken",
            manifest.display()
        )));
    }
    let (kind, buf) = read_frame(&mut r)?;
    if kind != HEADER {
        return Err(Error::Stored("image: no header".into()));
    }
    /// The header's field read here (the others are read with the image).
    #[derive(Deserialize)]
    struct HeadLsn {
        catalog_lsn: u64,
    }
    let head: HeadLsn = ciborium::from_reader(&buf[..]).map_err(|e| Error::Stored(format!("image decode: {e}")))?;
    Ok(head.catalog_lsn)
}

/// The image of the snapshot at `path`, to read.
pub(crate) fn snapshot_image(path: &Path, layout: &SnapshotLayout) -> Result<impl Read> {
    use std::io::{Seek, SeekFrom};
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(SNAPSHOT_HEAD))?;
    Ok(BufReader::with_capacity(1 << 20, f.take(layout.image)))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CubeSnapshot {
    pub name: String,
    pub dimensions: Vec<String>,
    pub created_ms: u64,
    pub data_updated_ms: u64,
    /// Shard owning the cube.
    pub shard: u32,
    #[serde(deserialize_with = "crate::stored::required")]
    pub rules: Option<String>,
    pub views: Vec<crate::view::View>,
    /// The move that last brought the cube to its shard.
    #[serde(deserialize_with = "crate::stored::required")]
    pub moved: Option<crate::cube::Moved>,
}

/// A two-phase transaction a shard has prepared.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreparedTx {
    pub shard: u32,
    pub writes: Vec<crate::ops::NamedCells>,
    /// When it was prepared (ms since the epoch).
    pub since_ms: u64,
}

/// The model of an image. What can be large is shared with the model it
/// was taken from, and written from there a piece at a time (the whole of
/// it was copied into structures of its own, then into one buffer: two to
/// three times the model's dimensions, sandbox cells, annotations and
/// processes at every checkpoint, and no image past 4 GB of them. Memory
/// audit 18.)
#[derive(Default)]
pub(crate) struct CheckpointData {
    pub users: Vec<crate::security::UserInfo>,
    /// Cell annotations, in creation order.
    pub annotations: Vec<Arc<crate::annotation::Annotation>>,
    /// Sandboxes with their changed cells.
    pub sandboxes: Vec<Arc<crate::sandbox::Sandbox>>,
    /// Private views: (user, cube, views).
    pub private_views: Vec<(String, String, Vec<crate::view::View>)>,
    /// Private subsets: (user, dimension, hierarchy, subsets).
    pub private_subsets: Vec<(String, String, String, Vec<Arc<crate::dimension::Subset>>)>,
    /// Data spreading holds: (user, cube, holds).
    pub holds: Vec<(String, String, crate::spread::Holds)>,
    /// Processes in creation order.
    pub processes: Vec<Arc<crate::ti::Process>>,
    /// Chores in creation order.
    pub chores: Vec<Arc<crate::ti::Chore>>,
    /// Object locks: (target, owner).
    pub locks: Vec<(crate::ops::LockTarget, String)>,
    /// Data reservations, newest first.
    pub reservations: Vec<crate::reservation::Reservation>,
    /// Prepared two-phase transactions (of the shards in the image).
    pub prepared: Vec<(String, PreparedTx)>,
    /// Two-phase decisions (catalog).
    pub decisions: Vec<(String, bool)>,
    /// The decisions shards have yet to acknowledge, with those shards.
    pub awaiting: Vec<(String, Vec<u32>)>,
    /// When the newest decision let go began (see `Model::decisions_dropped`).
    pub decisions_dropped: u64,
    pub cluster: Option<crate::config::ClusterMembership>,
    pub lsn: u64,
    pub dimensions: Vec<Arc<Dimension>>,
    pub cubes: Vec<CubeSnapshot>,
    /// The attribute cubes that have rules or views (made with their
    /// dimensions, their values in those).
    pub attribute_cubes: Vec<CubeSnapshot>,
    /// Last LSN of each shard log covered by the checkpoint.
    pub shard_lsns: Vec<(u32, u64)>,
    /// A shard's snapshot: the catalog LSN the node it was taken on had
    /// applied (its cubes are those of that catalog). 0 elsewhere.
    pub catalog_lsn: u64,
}

/// The header frame: what is small of the model. One type written and
/// read: written from where the model lies (every part borrowed), read
/// into parts of its own.
#[derive(Serialize, Deserialize)]
struct Head<'a> {
    lsn: u64,
    shard_lsns: Cow<'a, [(u32, u64)]>,
    #[serde(deserialize_with = "crate::stored::required")]
    cluster: Option<Cow<'a, crate::config::ClusterMembership>>,
    decisions: Cow<'a, [(String, bool)]>,
    awaiting: Cow<'a, [(String, Vec<u32>)]>,
    decisions_dropped: u64,
    locks: Cow<'a, [(crate::ops::LockTarget, String)]>,
    reservations: Cow<'a, [crate::reservation::Reservation]>,
    cubes: Cow<'a, [CubeSnapshot]>,
    attribute_cubes: Cow<'a, [CubeSnapshot]>,
    /// (Every image says it: 0 where it is no shard's snapshot.)
    catalog_lsn: u64,
}

impl<'a> Head<'a> {
    /// The header of the model `d`.
    fn of(d: &'a CheckpointData) -> Self {
        Head {
            lsn: d.lsn,
            shard_lsns: Cow::Borrowed(&d.shard_lsns),
            cluster: d.cluster.as_ref().map(Cow::Borrowed),
            decisions: Cow::Borrowed(&d.decisions),
            awaiting: Cow::Borrowed(&d.awaiting),
            decisions_dropped: d.decisions_dropped,
            locks: Cow::Borrowed(&d.locks),
            reservations: Cow::Borrowed(&d.reservations),
            cubes: Cow::Borrowed(&d.cubes),
            attribute_cubes: Cow::Borrowed(&d.attribute_cubes),
            catalog_lsn: d.catalog_lsn,
        }
    }
}

/// A catalog frame: a piece of the model. One type written and read, as
/// the header is.
#[derive(Serialize, Deserialize)]
enum Piece<'a> {
    Users(Cow<'a, [crate::security::UserInfo]>),
    Annotations(Cow<'a, [Arc<crate::annotation::Annotation>]>),
    /// A sandbox; its cells follow, packed.
    Sandbox {
        name: Cow<'a, str>,
        owner: Cow<'a, str>,
        shared_with: Cow<'a, [String]>,
        revision: u64,
    },
    PrivateViews(Cow<'a, (String, String, Vec<crate::view::View>)>),
    PrivateSubsets(Cow<'a, (String, String, String, Vec<Arc<crate::dimension::Subset>>)>),
    Holds(Cow<'a, (String, String, crate::spread::Holds)>),
    Process(Cow<'a, crate::ti::Process>),
    Chores(Cow<'a, [Arc<crate::ti::Chore>]>),
    Prepared(Cow<'a, (String, PreparedTx)>),
    /// A piece of a dimension that is not packed: its start, a
    /// hierarchy's, a hierarchy's members.
    Dimension(Cow<'a, DimensionPiece>),
}

/// What a packed frame holds (see `pieces`): cells of the sandbox before,
/// in a cube, or a piece of a dimension that holds something of every
/// element.
pub(crate) enum Packed {
    SandboxCells(String, Vec<crate::ops::CellWrite>),
    Dimension(DimensionPiece),
}

/// Users, annotations and chores go this many a frame.
const SMALL_ITEMS: usize = 1024;

/// Writes the header and the model's pieces.
fn write_catalog<W: Write>(w: &mut W, d: &CheckpointData, frames: &mut u64) -> Result<()> {
    frame(w, HEADER, &Head::of(d))?;
    *frames += 1;
    // (One writer of frames: the pieces come from closures of their own.)
    let out = std::cell::RefCell::new((w, frames));
    let put = |piece: Piece| -> Result<()> {
        let (w, frames) = &mut *out.borrow_mut();
        **frames += 1;
        frame(w, CATALOG, &piece)
    };
    let packed = |buf: &[u8]| -> Result<()> {
        let (w, frames) = &mut *out.borrow_mut();
        **frames += 1;
        frame_bytes(w, PACKED, buf)
    };
    for users in d.users.chunks(SMALL_ITEMS) {
        put(Piece::Users(Cow::Borrowed(users)))?;
    }
    for annotations in d.annotations.chunks(SMALL_ITEMS) {
        put(Piece::Annotations(Cow::Borrowed(annotations)))?;
    }
    for s in &d.sandboxes {
        put(Piece::Sandbox {
            name: Cow::Borrowed(&s.name),
            owner: Cow::Borrowed(&s.owner),
            shared_with: Cow::Borrowed(&s.shared_with),
            revision: s.revision(),
        })?;
        s.each_cube_changes(CHUNK, |cube, cells| pieces::sandbox_cells(cube, cells, packed))?;
    }
    for v in &d.private_views {
        put(Piece::PrivateViews(Cow::Borrowed(v)))?;
    }
    for s in &d.private_subsets {
        put(Piece::PrivateSubsets(Cow::Borrowed(s)))?;
    }
    for h in &d.holds {
        put(Piece::Holds(Cow::Borrowed(h)))?;
    }
    for p in &d.processes {
        put(Piece::Process(Cow::Borrowed(p)))?;
    }
    for chores in d.chores.chunks(SMALL_ITEMS) {
        put(Piece::Chores(Cow::Borrowed(chores)))?;
    }
    for p in &d.prepared {
        put(Piece::Prepared(Cow::Borrowed(p)))?;
    }
    for dimension in &d.dimensions {
        dimension.pieces(&mut |piece| match &piece {
            DimensionPiece::Elements(entries) => packed(&pieces::elements(entries)),
            DimensionPiece::Edges(edges) => packed(&pieces::edges(edges)),
            DimensionPiece::AttrValues(attribute, values) => packed(&pieces::attr_values(*attribute, values)),
            _ => put(Piece::Dimension(Cow::Borrowed(&piece))),
        })?;
    }
    Ok(())
}

/// The model of an image being read, put together from its pieces.
struct Assembling {
    data: CheckpointData,
    dimension: Option<DimensionBuilder>,
    /// The sandbox whose cells are coming, and the revision it is to have.
    sandbox: Option<(crate::sandbox::Sandbox, u64)>,
}

impl Assembling {
    fn new(head: Head) -> Self {
        Assembling {
            data: CheckpointData {
                locks: head.locks.into_owned(),
                reservations: head.reservations.into_owned(),
                decisions: head.decisions.into_owned(),
                awaiting: head.awaiting.into_owned(),
                decisions_dropped: head.decisions_dropped,
                cluster: head.cluster.map(Cow::into_owned),
                lsn: head.lsn,
                cubes: head.cubes.into_owned(),
                attribute_cubes: head.attribute_cubes.into_owned(),
                shard_lsns: head.shard_lsns.into_owned(),
                catalog_lsn: head.catalog_lsn,
                ..Default::default()
            },
            dimension: None,
            sandbox: None,
        }
    }

    fn add(&mut self, piece: Piece) -> Result<()> {
        match piece {
            Piece::Users(users) => self.data.users.extend(users.into_owned()),
            Piece::Annotations(annotations) => self.data.annotations.extend(annotations.into_owned()),
            Piece::Sandbox { name, owner, shared_with, revision } => {
                self.close_sandbox();
                let mut sandbox = crate::sandbox::Sandbox::new(&owner, &name).there_at(self.data.lsn);
                sandbox.shared_with = shared_with.into_owned();
                self.sandbox = Some((sandbox, revision));
            }
            Piece::PrivateViews(views) => self.data.private_views.push(views.into_owned()),
            Piece::PrivateSubsets(subsets) => self.data.private_subsets.push(subsets.into_owned()),
            Piece::Holds(holds) => self.data.holds.push(holds.into_owned()),
            Piece::Process(process) => self.data.processes.push(Arc::new(process.into_owned())),
            Piece::Chores(chores) => self.data.chores.extend(chores.into_owned()),
            Piece::Prepared(prepared) => self.data.prepared.push(prepared.into_owned()),
            Piece::Dimension(piece) => self.add_to_dimension(piece.into_owned())?,
        }
        Ok(())
    }

    fn add_packed(&mut self, piece: Packed) -> Result<()> {
        match piece {
            Packed::SandboxCells(cube, cells) => {
                let (sandbox, _) =
                    self.sandbox.as_mut().ok_or_else(|| Error::Stored("image: cells before their sandbox".into()))?;
                // (An image holds each cell of a sandbox's cube once.)
                sandbox.write_kept(&cube, cells);
                Ok(())
            }
            Packed::Dimension(piece) => self.add_to_dimension(piece),
        }
    }

    fn add_to_dimension(&mut self, piece: DimensionPiece) -> Result<()> {
        match piece {
            DimensionPiece::Start { name, attributes } => {
                self.close_dimension();
                self.dimension = Some(DimensionBuilder::new(name, attributes));
                Ok(())
            }
            piece => self
                .dimension
                .as_mut()
                .ok_or_else(|| Error::Stored("image: a piece before its dimension".into()))?
                .add(piece),
        }
    }

    fn close_sandbox(&mut self) {
        if let Some((mut sandbox, revision)) = self.sandbox.take() {
            sandbox.set_revision(revision);
            self.data.sandboxes.push(Arc::new(sandbox));
        }
    }

    fn close_dimension(&mut self) {
        if let Some(builder) = self.dimension.take() {
            self.data.dimensions.push(Arc::new(builder.finish()));
        }
    }

    fn finish(mut self) -> CheckpointData {
        self.close_sandbox();
        self.close_dimension();
        self.data
    }
}

/// Why a file of format `version` (of a log or an `image`) is refused
/// where this one reads `reads`: formats are not kept across versions in
/// the beta.
pub(crate) fn another_version(what: &str, version: u32, reads: u32) -> String {
    format!(
        "unsupported {what} version {version}: written by another version of SalTyDB (this one reads {what} version {reads}). Formats are not kept across versions in the beta: make the data folder again with this version (port the model in again)"
    )
}

/// Whether the image at `path` is of another format than this version reads.
pub(crate) fn of_another_version(path: &Path) -> bool {
    let mut head = [0u8; 12];
    std::fs::File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head)).is_ok()
        && &head[..8] == MAGIC
        && u32::from_le_bytes(head[8..12].try_into().unwrap()) != VERSION
}

pub(crate) fn checkpoint_path(dir: &Path, lsn: u64) -> PathBuf {
    dir.join(format!("checkpoint-{lsn:020}.sdcp"))
}

pub(crate) fn list_checkpoints(dir: &Path) -> Result<Vec<(u64, PathBuf)>> {
    let mut out = Vec::new();
    if !dir.exists() {
        return Ok(out);
    }
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if let Some(num) = name.strip_prefix("checkpoint-").and_then(|r| r.strip_suffix(".sdcp")) {
            if let Ok(lsn) = num.parse::<u64>() {
                out.push((lsn, path));
            }
        }
    }
    out.sort_by_key(|(l, _)| *l);
    Ok(out)
}

/// Writes a checkpoint file (see the module docs), streamed from the stores.
pub(crate) fn write(
    dir: &Path,
    header: &CheckpointData,
    stores: &[&crate::store::CellStore],
    files: &RunFiles,
) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let final_path = checkpoint_path(dir, header.lsn);
    let steps = ["image created", "image written", "image named"];
    write_durably(&final_path, Some(steps), |w| write_image(w, header, stores, Some(files)).map(drop))?;
    let _ = sync_dir(dir);
    Ok(final_path)
}

/// The cells an image holds of one cube, in the order they are applied
/// (tests): the ids of each one after the other.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct CubeCells {
    pub arity: usize,
    pub numeric_coords: Vec<ElementId>,
    pub numeric_values: Vec<f64>,
    pub text_coords: Vec<ElementId>,
    pub text_values: Vec<String>,
}

/// An image read back: its model.
#[cfg(test)]
pub(crate) fn decode(r: impl Read) -> Result<CheckpointData> {
    decode_cells(r).map(|(data, _)| data)
}

/// An image read back: its model, and every cube's cells.
#[cfg(test)]
pub(crate) fn decode_cells(r: impl Read) -> Result<(CheckpointData, Vec<CubeCells>)> {
    let mut data: Option<CheckpointData> = None;
    let cubes = std::cell::RefCell::new(Vec::<CubeCells>::new());
    let mut layouts = std::collections::HashMap::new();
    read_image(
        r,
        None,
        |h| {
            let of = |c: &CubeSnapshot| CubeCells { arity: c.dimensions.len(), ..Default::default() };
            *cubes.borrow_mut() = h.cubes.iter().map(of).collect();
            data = Some(h);
            Ok(())
        },
        |c| {
            let mut cubes = cubes.borrow_mut();
            let s = cubes.get_mut(c.cube as usize).ok_or_else(|| Error::Stored("image: unknown cube".into()))?;
            // (Each frame's coordinates are its own values': two frames that
            // were not lined up again, and were read as other cells.)
            let arity = s.arity.max(1);
            let lined_up = |ids: usize, values: usize| match ids == values * arity {
                true => Ok(()),
                false => Err(Error::Stored("image: malformed cell data".into())),
            };
            // A run's cells in the order they are applied: runs oldest
            // first, then the cells after them (zeros remove).
            match c.what {
                Chunk::Layout(layout) => {
                    layouts.insert(c.cube, layout);
                }
                Chunk::Run(run) => run.for_each_cell(layouts.get(&c.cube), |k, v| {
                    s.numeric_coords.extend_from_slice(k);
                    s.numeric_values.push(v);
                })?,
                Chunk::Numbers { coords, values } => {
                    lined_up(coords.len(), values.len())?;
                    s.numeric_coords.extend(coords);
                    s.numeric_values.extend(values);
                }
                Chunk::Texts { coords, values } => {
                    lined_up(coords.len(), values.len())?;
                    s.text_coords.extend(coords);
                    s.text_values.extend(values);
                }
                Chunk::RunFile(_) | Chunk::Filter { .. } | Chunk::Count(_) => {}
            }
            Ok(())
        },
    )?;
    let data = data.ok_or_else(|| Error::Stored("image: no header".into()))?;
    Ok((data, cubes.into_inner()))
}

/// Reads a checkpoint file a frame at a time.
pub(crate) fn read(
    path: &Path,
    on_header: impl FnOnce(CheckpointData) -> Result<()>,
    on_cells: impl FnMut(CellChunk) -> Result<()>,
) -> Result<()> {
    let file = File::open(path)?;
    let runs = path.parent().map(runs_dir);
    read_image(BufReader::with_capacity(1 << 20, file), runs.as_deref().map(|r| (r, None)), on_header, on_cells)
        .map_err(|e| Error::Stored(format!("{}: {e}", path.display())))
}

#[cfg(test)]
mod numbers_tests {
    use super::*;

    /// A snapshot head whose list of parts is longer than any snapshot's
    /// (its checksum right) is not taken as one: neither as a stream
    /// arrives from another node nor as a received manifest is read, no
    /// room is made for the list it gives.
    #[test]
    fn a_snapshot_head_giving_a_huge_list_is_refused() {
        let head = |list: u32| {
            let mut head = Vec::with_capacity(SNAPSHOT_HEAD as usize);
            head.extend_from_slice(SNAPSHOT_MAGIC);
            put_u64(&mut head, 100);
            put_u32(&mut head, list);
            let crc = crc32fast::hash(&head);
            put_u32(&mut head, crc);
            head
        };
        assert_eq!(snapshot_stream_manifest(&head(40)), Some((124, 164)));
        assert_eq!(snapshot_stream_manifest(&head(u32::MAX)), None);
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("manifest");
        let mut bytes = head(u32::MAX);
        bytes.resize(200, 0);
        fs::write(&manifest, &bytes).unwrap();
        let refused = snapshot_layout(&manifest).err().expect("refused").to_string();
        assert!(refused.contains("longer than any snapshot"), "{refused}");
    }

    /// An image writes each element order once: the layout of a second
    /// cube with the same order refers to the table written (memory audit
    /// 13), and reads back as the same tables, shared.
    #[test]
    fn an_order_shared_by_cubes_is_written_once() {
        let big: Vec<ElementId> = (0..20_000).rev().collect();
        let small: Vec<ElementId> = (0..30).map(|i| i * 7 % 30).collect();
        let a = crate::store::Layout::from_tables(vec![big.clone(), small.clone()]).unwrap();
        let b = crate::store::Layout::from_tables(vec![(0..5).collect(), big.clone()]).unwrap();
        assert!(Arc::ptr_eq(&a.tables()[0], &b.tables()[1]), "held once");
        let mut out = TablesOut::default();
        let (fa, fb, fa2) = (out.frame(0, &a), out.frame(1, &b), out.frame(2, &a));
        assert!(fa.len() > big.len() * 4);
        assert!(fb.len() < 64, "{} bytes", fb.len());
        assert!(fa2.len() < 64, "{} bytes", fa2.len());
        let mut tin = TablesIn::default();
        let (ca, la) = tin.frame(&fa).unwrap();
        let (cb, lb) = tin.frame(&fb).unwrap();
        let (ca2, la2) = tin.frame(&fa2).unwrap();
        assert_eq!((ca, cb, ca2), (0, 1, 2));
        assert_eq!(la.tables()[0][..], big[..]);
        assert_eq!(la.tables()[1][..], small[..]);
        assert_eq!(lb.tables()[1][..], big[..]);
        assert_eq!(lb.tables()[0][..], [0, 1, 2, 3, 4]);
        assert!(*la == *a && *lb == *b && *la2 == *a);
        // A reference to a table not written is refused.
        let mut bad = Vec::new();
        for x in [0, 1, TABLE_WRITTEN, 9] {
            put_u32(&mut bad, x);
        }
        assert!(TablesIn::default().frame(&bad).is_err());
    }

    /// Two positions of one cube that hold the same table (two left in
    /// stored order hold the one empty table) are written once in its
    /// layout frame, the second referring to the first: the frame reads
    /// back. An image of a ported model failed to open on it ("malformed
    /// element order") and the database with it.
    #[test]
    fn positions_of_one_cube_sharing_a_table_read_back() {
        let order: Vec<ElementId> = vec![2, 0, 1];
        let a = crate::store::Layout::from_tables(vec![vec![], order.clone(), vec![], vec![], order.clone()]).unwrap();
        assert!(Arc::ptr_eq(&a.tables()[0], &a.tables()[2]), "held once");
        let mut out = TablesOut::default();
        let frame = out.frame(4, &a);
        // The cube and count, the empty table, the order, three references.
        assert_eq!(frame.len(), 8 + 4 + (4 + order.len() * 4) + 3 * 8);
        let mut tin = TablesIn::default();
        let (cube, back) = tin.frame(&frame).unwrap();
        assert_eq!(cube, 4);
        assert!(*back == *a);
        assert!(back.tables()[0].is_empty() && back.tables()[2].is_empty() && back.tables()[3].is_empty());
        assert_eq!((&back.tables()[1][..], &back.tables()[4][..]), (&order[..], &order[..]));
        // A later frame refers to them by the same numbers.
        let (_, again) = tin.frame(&out.frame(5, &a)).unwrap();
        assert!(*again == *a);
        // A reference to a table this frame writes later is refused.
        let mut ahead = Vec::new();
        for x in [0, 2, TABLE_WRITTEN, 1, 0] {
            put_u32(&mut ahead, x);
        }
        assert!(TablesIn::default().frame(&ahead).is_err());
    }

    fn round_trip(arity: usize, coords: Vec<ElementId>, values: Vec<f64>) -> usize {
        let bytes = encode_numbers(7, arity, &coords, &values);
        let (cube, read, numbers) = decode_numbers(&bytes).unwrap();
        assert_eq!(cube, 7);
        assert_eq!(read, coords);
        assert_eq!(numbers.len(), values.len());
        for (a, b) in numbers.iter().zip(&values) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
        bytes.len()
    }

    /// Numbers frames decode to the cells encoded: packed keys (sorted and
    /// unsorted), per-dimension deltas for wide coordinates, and every kind of
    /// value block.
    #[test]
    fn numbers_frames_round_trip() {
        let mut seed = 7u64;
        let mut rnd = |n: u64| {
            seed = crate::xorshift(seed);
            seed % n
        };
        let mut cells: Vec<[u32; 4]> =
            (0..5000).map(|_| [rnd(2000) as u32, rnd(2000) as u32, rnd(2000) as u32, rnd(50) as u32]).collect();
        cells.sort_by_key(|c| (c[3], c[2], c[1], c[0]));
        cells.dedup();
        let coords: Vec<ElementId> = cells.iter().flatten().copied().collect();
        let mut values: Vec<f64> = (0..cells.len()).map(|i| (i % 100 + 1) as f64).collect();
        values[3] = 0.25;
        values[200] = f64::NAN;
        values[300] = 1234.56;
        values[1000] = -0.0;
        let n = cells.len();
        let size = round_trip(4, coords.clone(), values.clone());
        assert!(size < n * 6, "{size} bytes for {n} cells");
        // Unsorted cells still decode.
        let mut rev = coords.clone();
        rev.reverse();
        round_trip(4, rev, values.clone());
        // Wide coordinates (5 x 30 bits).
        let wide: Vec<ElementId> = (0..500).flat_map(|i| [i, 1 << 29, i * 3, 7, 1_000_000_000]).collect();
        round_trip(5, wide, (0..500).map(|i| i as f64 * 0.001).collect());
        round_trip(2, Vec::new(), Vec::new());
    }
}

#[cfg(test)]
mod stored_fields_tests {
    use serde::de::DeserializeOwned;
    use serde::Serialize;

    /// Whether `value`, written out and read back without its field `field`,
    /// is refused.
    fn refused_without<T: Serialize + DeserializeOwned>(value: &T, field: &str) -> bool {
        let mut v = ciborium::Value::serialized(value).unwrap();
        let ciborium::Value::Map(entries) = &mut v else { panic!("a map") };
        let before = entries.len();
        entries.retain(|(k, _)| k.as_text() != Some(field));
        assert_eq!(entries.len() + 1, before, "{field} written");
        let mut bytes = Vec::new();
        ciborium::into_writer(&v, &mut bytes).unwrap();
        ciborium::from_reader::<T, _>(&bytes[..]).is_err()
    }

    /// What images, logs and consensus entries hold is written whole and
    /// read whole: a field left out is refused, not taken as its default
    /// (the formats are versioned, and a file of another version is refused
    /// before its frames are read).
    #[test]
    fn a_stored_field_left_out_is_refused() {
        let cube = super::CubeSnapshot {
            name: "C".into(),
            dimensions: vec!["A".into()],
            created_ms: 1,
            data_updated_ms: 2,
            shard: 0,
            rules: None,
            views: Vec::new(),
            moved: None,
        };
        // (Its `Option`s: `stored::tests`.)
        for field in ["created_ms", "data_updated_ms", "shard", "views"] {
            assert!(refused_without(&cube, field), "CubeSnapshot.{field}");
        }
        let view = crate::view::NativeView {
            columns: Vec::new(),
            rows: Vec::new(),
            titles: Vec::new(),
            suppress_empty_columns: false,
            suppress_empty_rows: false,
            format_string: String::new(),
            extract: crate::view::ViewExtract::default(),
        };
        assert!(refused_without(&view, "extract"), "NativeView.extract");
        assert!(
            refused_without(&crate::view::ViewExtract::default(), "skip_consolidated_strings"),
            "ViewExtract.skip_consolidated_strings"
        );
        let record = crate::wal::LogRecord::new(1, 1, Vec::new(), 0);
        assert!(refused_without(&record, "catalog_lsn"), "LogRecord.catalog_lsn");
        let named = crate::ops::NamedCells {
            cube: "C".into(),
            cells: Vec::new(),
            add: false,
            meant: Vec::new(),
            clear: false,
            closes: false,
            held: false,
            made_ms: None,
        };
        for field in ["cube", "cells", "add", "meant"] {
            assert!(refused_without(&named, field), "NamedCells.{field}");
        }
    }
    /// A cluster's nodes stored without the cluster's id or its counter, by a
    /// release that did not number them, are refused with what to do, in an
    /// image's header and in a log's record.
    #[test]
    fn a_membership_stored_without_its_numbers_is_refused() {
        use ciborium::Value;
        fn without(v: &mut Value, field: &str) -> usize {
            match v {
                Value::Map(m) => {
                    let had = m.len();
                    let nodes = m.iter().any(|(k, _)| k.as_text() == Some("nodes"));
                    m.retain(|(k, _)| !nodes || k.as_text() != Some(field));
                    had - m.len() + m.iter_mut().map(|(_, v)| without(v, field)).sum::<usize>()
                }
                Value::Array(a) => a.iter_mut().map(|v| without(v, field)).sum(),
                _ => 0,
            }
        }
        let membership = crate::config::ClusterMembership {
            cluster: 7,
            next: 2,
            nodes: vec![crate::config::MemberNode { id: 1, name: "a".into(), address: "a:1".into() }],
            shards: vec![vec![1]],
            lost: Vec::new(),
        };
        let data = super::CheckpointData { lsn: 1, cluster: Some(membership.clone()), ..Default::default() };
        let head = Value::serialized(&super::Head::of(&data)).unwrap();
        let op = Value::serialized(&crate::ops::Op::SetClusterMembership { membership }).unwrap();
        for field in ["cluster", "next"] {
            let (mut head, mut op) = (head.clone(), op.clone());
            assert_eq!((without(&mut head, field), without(&mut op, field)), (1, 1), "{field}");
            let head = head.deserialized::<super::Head>().map(drop).unwrap_err().to_string();
            let op = op.deserialized::<crate::ops::Op>().map(drop).unwrap_err().to_string();
            for e in [head, op] {
                assert!(e.contains("make the data folders of the cluster's nodes again"), "{field}: {e}");
            }
        }
    }

    /// The header frame says the cluster's members also where there is no
    /// cluster (as null): one without them is refused.
    #[test]
    fn a_header_without_its_cluster_is_refused() {
        let data = super::CheckpointData { lsn: 1, ..Default::default() };
        let head = super::Head::of(&data);
        let (nulls, read) = crate::stored::testing::nulls_and_not_refused::<super::Head>(&head);
        assert_eq!((nulls, read), (vec!["cluster".to_string()], Vec::new()));
        // Nor is one read without any other of its fields: the catalog
        // position among them, which an image that was no shard's
        // snapshot left out.
        let fields = [
            "lsn",
            "shard_lsns",
            "cluster",
            "decisions",
            "awaiting",
            "decisions_dropped",
            "locks",
            "reservations",
            "cubes",
            "attribute_cubes",
            "catalog_lsn",
        ];
        let ciborium::Value::Map(written) = ciborium::Value::serialized(&head).unwrap() else { panic!("a map") };
        let names: Vec<&str> = written.iter().map(|(k, _)| k.as_text().unwrap()).collect();
        assert_eq!(names, fields, "the header's fields, in the order written");
        for field in fields {
            assert!(refused_without(&head, field), "Head.{field}");
        }
    }
}

mod pieces;

#[cfg(test)]
mod pieces_tests;

#[cfg(test)]
mod golden_model;

#[cfg(test)]
mod image_tests;

#[cfg(test)]
mod frame_tests;

#[cfg(test)]
pub(crate) mod format_tests;

#[cfg(test)]
mod figures_tests;
