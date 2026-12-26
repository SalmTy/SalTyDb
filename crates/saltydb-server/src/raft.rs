//! Consensus (sharding stage S3): one openraft group per database for the
//! catalog (every node is a voter) and one per shard (its replicas).
//!
//! * The **Raft log** of a group lives in `<data>/raft/<group>/`: an
//!   append-only file of CRC-framed entries (each its log id, then its
//!   payload as CBOR: see `frame`) plus the current vote.
//! * The **state machine** is the database itself. Entry `i` of the catalog
//!   group becomes catalog record `i`, entry `i` of a shard group shard record
//!   `i` (blank and membership entries become empty records), so the
//!   database's own logs and checkpoints double as the applied state and
//!   recovery works exactly as on a single node.
//! * **Snapshots**: a catalog snapshot is an image of the catalog (dimensions,
//!   cube definitions); a shard snapshot holds the shard's cells: a manifest
//!   and other names of the shard's run files, so that building one writes
//!   what a checkpoint would (the runs written since the last, the recent
//!   cells) and not the shard. Snapshots are built once the log has grown by
//!   `SnapshotAfterLogMb` and by the size of the last one (or every
//!   `SnapshotEveryEntries` entries), after which the Raft log up to them is
//!   purged. A replica too far behind receives the leader's snapshot as one
//!   stream (see `snapshot.rs`), installs it and makes it durable with a
//!   database checkpoint.
//! * **Large commands** go as several entries (see [`Part`]): an entry is
//!   replicated within a heartbeat or not at all, so its size is bounded.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::ops::{Bound, RangeBounds};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use futures_util::{Stream, TryStreamExt};
use openraft::storage::{
    EntryResponder, IOFlushed, LogState, RaftLogReader, RaftLogStorage, RaftSnapshotBuilder, RaftStateMachine,
};
use openraft::type_config::alias::{EntryOf, LogIdOf, SnapshotMetaOf, SnapshotOf, StoredMembershipOf, VoteOf};
use openraft::{BasicNode, EntryPayload};
use parking_lot::Mutex;
use saltydb_core::config::SyncMode;
use saltydb_core::framing::{frame_after, put_frame_with, read_frame, Frame};
use saltydb_core::fsutil::{rename_over, sync_dir, write_durably};
use saltydb_core::{Database, Op, ShardWrite};

use crate::snapshot::SnapshotData;
use serde::{Deserialize, Serialize};

/// Payload of a group's log entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Cmd {
    /// One transaction.
    Write(Change),
    /// Several writes in one entry: the cell writes of a shard that were
    /// waiting to be proposed when the one before them was on its way. A
    /// group takes one entry per sync of its log, so this is what lets it
    /// take more than one write per sync. Each is applied or rejected by
    /// itself (see `CmdReply::batch`).
    Batch { timestamp_us: u64, writes: Vec<Change> },
    /// A piece of a command too large for one entry.
    Part(Part),
}

/// A transaction, as one entry holds it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Change {
    pub timestamp_us: u64,
    pub ops: Vec<Op>,
    /// Shard groups: what the write was validated against.
    #[serde(deserialize_with = "saltydb_core::stored::required")]
    pub shard: Option<ShardWrite>,
    /// Who made the change: the log record of every replica names them.
    #[serde(deserialize_with = "saltydb_core::stored::required")]
    pub user: Option<String>,
}

/// A piece of a command too large for one entry. The consensus library
/// gives a follower one heartbeat's time (100 ms) to take an entry and
/// answer, and tries again from the start when it has not: an entry that
/// takes longer to send, decode and log is never replicated, and while a
/// node logs one it neither sends nor hears heartbeats. A transaction of
/// 900,000 cells did not commit at all. So a command of more than
/// [`PART_BYTES`] is written out (as an entry would hold it) and cut into
/// pieces, each proposed as an entry of its own. A replica keeps the
/// pieces as they are applied (files of the group's directory, see
/// [`Staged`]; in the database each is an empty record, so that records
/// keep the entries' positions) and applies the command when the last one
/// comes: as one transaction, at the last piece's position.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Part {
    /// The command's id, and when it was proposed (µs: every piece's entry
    /// carries the command's time).
    pub id: u64,
    pub timestamp_us: u64,
    /// This piece's number, and how many there are.
    pub seq: u32,
    pub of: u32,
    pub bytes: Bytes,
}

/// Bytes, written as a byte string (a sequence of numbers otherwise).
#[derive(Clone, Default)]
pub struct Bytes(pub Vec<u8>);

impl std::fmt::Debug for Bytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes", self.0.len())
    }
}

impl Serialize for Bytes {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(&self.0)
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Bytes, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Bytes;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("bytes")
            }
            fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Bytes, E> {
                Ok(Bytes(v.to_vec()))
            }
            fn visit_byte_buf<E: serde::de::Error>(self, v: Vec<u8>) -> Result<Bytes, E> {
                Ok(Bytes(v))
            }
        }
        d.deserialize_byte_buf(V)
    }
}

/// Most bytes of a command one entry holds.
pub const PART_BYTES: usize = 512 << 10;
/// Commands of fewer operations and cells than this are not cut.
const PART_WEIGHT: usize = 2_000;
/// Most bytes of a command that goes as one entry: what a frame of the
/// log and of a message between nodes holds, less room for what is
/// written around the command there.
pub const ENTRY_BYTES: usize = saltydb_core::framing::MAX_RECORD as usize - (1 << 20);

/// A command that is not cut into pieces (see [`Cmd::into_pieces`]).
#[derive(Debug)]
pub enum Whole {
    /// It goes as one entry, and is given back.
    Entry(Cmd),
    /// It is refused: of few operations and cells, and of these bytes,
    /// more than an entry holds ([`ENTRY_BYTES`]).
    TooLarge(usize),
}
/// How long after its first piece a command's last one may come (by the
/// times the entries carry).
const PART_TTL_US: u64 = 3_600_000_000;

impl Cmd {
    /// When the command was proposed (µs).
    pub fn timestamp_us(&self) -> u64 {
        match self {
            Cmd::Write(c) => c.timestamp_us,
            Cmd::Batch { timestamp_us, .. } => *timestamp_us,
            Cmd::Part(p) => p.timestamp_us,
        }
    }

    /// Operations and cells: what the command's size goes by.
    fn weight(&self) -> usize {
        fn written(op: &Op) -> usize {
            let meant = |m: &[Vec<saltydb_core::ops::AddressedElement>]| m.iter().map(Vec::len).sum::<usize>();
            match op {
                // (A transaction's write sent with what its ids meant: its
                // cells and those.)
                Op::Addressed { meant: m, op } => written(op) + meant(m),
                Op::SandboxWrite { cells, .. } => cells.len(),
                Op::SetHolds { change, .. } => change.cells.len(),
                Op::PrepareTx { writes, .. } => writes.iter().map(|w| w.cells.len() + meant(&w.meant)).sum(),
                op => op.cell_writes().map_or(0, |(_, cells)| cells.len()),
            }
        }
        let cells = |c: &Change| c.ops.iter().map(|op| 1 + written(op)).sum::<usize>();
        match self {
            Cmd::Write(c) => cells(c),
            Cmd::Batch { writes, .. } => writes.iter().map(cells).sum(),
            Cmd::Part(_) => 0,
        }
    }

    /// At least the bytes of a command that is cell writes alone: the
    /// cubes' names, and a cell's ids and its number or text. `None`: it
    /// holds another operation, whose bytes only writing it out tells.
    fn cells_alone(&self) -> Option<usize> {
        let of = |c: &Change| {
            c.ops.iter().try_fold(0usize, |sum, op| {
                let (cube, cells) = op.cell_writes()?;
                let held = cells.iter().map(|c| {
                    5 * c.coords.len() + 9 + if let saltydb_core::CellValue::String(s) = &c.value { s.len() } else { 0 }
                });
                Some(sum + cube.len() + held.sum::<usize>())
            })
        };
        match self {
            Cmd::Write(c) => of(c),
            Cmd::Batch { writes, .. } => writes.iter().try_fold(0usize, |sum, c| Some(sum + of(c)?)),
            Cmd::Part(_) => None,
        }
    }

    /// The command as pieces of at most `max` bytes each, when it is of
    /// many operations or cells and larger than that. `Err`: it is not
    /// cut, and goes as one entry or, of few operations and cells and more
    /// than `entry` bytes, is refused here, where it is proposed. (Such a
    /// command, a text of more than a gigabyte in one operation, reached
    /// the log, which refused to append it: an error the consensus
    /// library stops the group for.) A command of cell writes alone whose
    /// cells come to less than half of that is not written out to be
    /// counted; any other of few operations is, once.
    ///
    /// The pieces are written out as they are taken, not all at once: the
    /// command is written out once to count its bytes (how many pieces
    /// there are, which every piece says), then again on a thread of its
    /// own a piece at a time, at most two ahead of the one taken. A command
    /// of a million cells was held as its whole encoding besides itself
    /// while its pieces were proposed one by one.
    // (The command given back as it is, not boxed: it is moved on at once.)
    #[allow(clippy::result_large_err)]
    pub fn into_pieces(self, max: usize, entry: usize) -> std::result::Result<Pieces, Whole> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let max = max.max(1);
        if matches!(self, Cmd::Part(_)) {
            return Err(Whole::Entry(self));
        }
        let light = self.weight() < PART_WEIGHT.min(max);
        if light && self.cells_alone().is_some_and(|bytes| bytes < entry / 2) {
            return Err(Whole::Entry(self));
        }
        let mut counted = CountingWriter::sink();
        if ciborium::into_writer(&self, &mut counted).is_err() {
            return Err(Whole::Entry(self));
        }
        if light {
            return Err(if counted.n > entry { Whole::TooLarge(counted.n) } else { Whole::Entry(self) });
        }
        let of = counted.n.div_ceil(max);
        let Ok(of) = u32::try_from(of) else { return Err(Whole::TooLarge(counted.n)) };
        if of <= 1 {
            return Err(Whole::Entry(self));
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
        let id = now.rotate_left(20)
            ^ u64::from(std::process::id())
            ^ NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let at = self.timestamp_us();
        // Written straight into the pieces, each sent once it is full (the
        // command is not held a second time as one run of bytes).
        struct Cut {
            piece: Vec<u8>,
            max: usize,
            seq: u32,
            of: u32,
            id: u64,
            at: u64,
            tx: tokio::sync::mpsc::Sender<Cmd>,
        }
        impl Cut {
            fn send(&mut self) -> std::io::Result<()> {
                let bytes = std::mem::replace(&mut self.piece, Vec::with_capacity(self.max.min(1 << 20)));
                let cmd = Cmd::Part(Part {
                    id: self.id,
                    timestamp_us: self.at,
                    seq: self.seq,
                    of: self.of,
                    bytes: Bytes(bytes),
                });
                self.seq += 1;
                // (Nobody takes them any more: the command was given up.)
                self.tx.blocking_send(cmd).map_err(|_| std::io::Error::other("the pieces are no longer taken"))
            }
        }
        impl Write for Cut {
            fn write(&mut self, mut buf: &[u8]) -> std::io::Result<usize> {
                let n = buf.len();
                while !buf.is_empty() {
                    let take = buf.len().min(self.max - self.piece.len());
                    self.piece.extend_from_slice(&buf[..take]);
                    buf = &buf[take..];
                    if self.piece.len() == self.max {
                        self.send()?;
                    }
                }
                Ok(n)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut cut = Cut { piece: Vec::with_capacity(max.min(1 << 20)), max, seq: 0, of, id, at, tx };
        let cmd = self;
        std::thread::Builder::new()
            .name("saltydb-pieces".into())
            .spawn(move || {
                if ciborium::into_writer(&cmd, &mut cut).is_ok() && !cut.piece.is_empty() {
                    let _ = cut.send();
                }
                // (Written out twice, the same both times: as many pieces as
                // counted. Fewer, and the command is not applied: see
                // `Pieces`.)
                debug_assert!(cut.seq == cut.of || cut.tx.is_closed(), "{} pieces of {}", cut.seq, cut.of);
            })
            .expect("a thread to write out a command's pieces");
        Ok(Pieces { of, rx })
    }

    /// [`Self::into_pieces`], all of them at once.
    #[cfg(test)]
    pub fn pieces(&self, max: usize) -> Option<Vec<Cmd>> {
        self.clone().into_pieces(max, ENTRY_BYTES).ok().map(Iterator::collect)
    }
}

/// A writer that counts the bytes it passes on (into a sink: what a
/// message or a command is written out to once, for its length).
pub(crate) struct CountingWriter<W> {
    pub(crate) inner: W,
    pub(crate) n: usize,
}

impl CountingWriter<std::io::Sink> {
    pub(crate) fn sink() -> Self {
        CountingWriter { inner: std::io::sink(), n: 0 }
    }
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.n += n;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// The pieces of a command (see [`Cmd::into_pieces`]), written out as
/// they are taken. Dropped before the last, the rest are not written. They
/// end early only if the command could not be written out: whoever takes
/// them must then not take the command for applied (it is not: its last
/// piece never comes).
pub struct Pieces {
    of: u32,
    rx: tokio::sync::mpsc::Receiver<Cmd>,
}

impl Pieces {
    /// How many pieces there are.
    pub fn of(&self) -> usize {
        self.of as usize
    }

    /// The next piece (from async code).
    pub async fn next_piece(&mut self) -> Option<Cmd> {
        self.rx.recv().await
    }
}

/// The pieces in turn (from code that is not async: it waits for each).
impl Iterator for Pieces {
    type Item = Cmd;
    fn next(&mut self) -> Option<Cmd> {
        self.rx.blocking_recv()
    }
}

/// The pieces of large commands a group has applied so far (see
/// [`Part`]): a directory per command under `<group>/staged`, a file per
/// piece. A command whose last piece has not come within [`PART_TTL_US`]
/// is dropped when an entry of a later time is applied: on every replica
/// at the same entry, so the last piece, should it come after all, finds
/// its command gone on all of them or on none.
///
/// A snapshot holds no pieces: none is built while a command is still
/// coming (the builder waits), and pieces are applied one at a time with
/// the builder, so a snapshot's position never lies between a command's
/// pieces. A node that installs a snapshot therefore has every piece of
/// every command that ends after it in its log.
pub struct Staged {
    dir: PathBuf,
    /// `(started_us, id)` of the commands still coming (`None`: not read
    /// from the directory yet).
    open: Mutex<Option<Vec<(u64, u64)>>>,
    /// Whether any may be (so that entries need not ask under the lock).
    any: std::sync::atomic::AtomicBool,
}

/// The file, beside a large command's pieces, that names the entry of its
/// last piece (not a piece's name: those are eight hex digits).
const LAST_AT: &str = "last-at";

impl Staged {
    fn new(dir: PathBuf) -> Staged {
        Staged { dir, open: Mutex::new(None), any: std::sync::atomic::AtomicBool::new(true) }
    }

    fn path(&self, done: bool, started_us: u64, id: u64) -> PathBuf {
        self.dir.join(format!("{}-{started_us:016x}-{id:016x}", if done { "done" } else { "open" }))
    }

    /// The commands still coming, read from the directory the first time.
    fn open<'a>(&self, held: &'a mut Option<Vec<(u64, u64)>>) -> &'a mut Vec<(u64, u64)> {
        held.get_or_insert_with(|| {
            let mut out = Vec::new();
            for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                let Some(rest) = name.strip_prefix("open-") else { continue };
                if let Some((Ok(started), Ok(id))) =
                    rest.split_once('-').map(|(a, b)| (u64::from_str_radix(a, 16), u64::from_str_radix(b, 16)))
                {
                    out.push((started, id));
                }
            }
            out.sort_unstable();
            out
        })
    }

    fn note(&self, open: &[(u64, u64)]) {
        self.any.store(!open.is_empty(), std::sync::atomic::Ordering::Relaxed);
    }

    /// Drops the commands whose first piece is older than an entry of
    /// time `now_us` allows.
    fn expire(&self, now_us: u64) {
        if !self.any.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let mut held = self.open.lock();
        let open = self.open(&mut held);
        open.retain(|(started, id)| {
            let keep = started.saturating_add(PART_TTL_US) >= now_us;
            if !keep {
                let _ = std::fs::remove_dir_all(self.path(false, *started, *id));
            }
            keep
        });
        self.note(open);
    }

    /// Removes the pieces of commands applied a while ago (they are kept
    /// that long for a node that stops before its database has the
    /// command on disk, and is given the last piece again), and never those
    /// of a command whose last piece's entry is past `applied`, the
    /// database's position: the pieces are marked as done before the
    /// command is applied, and a node that stopped between the two (for
    /// longer than that while, or with pieces that came slowly) builds a
    /// snapshot before it is given the last piece again.
    fn clean(&self, applied: u64) {
        let old = std::time::Duration::from_secs(600);
        #[cfg(test)]
        let old = staged_tests::DONE_KEPT.with(|k| k.get()).unwrap_or(old);
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let done = e.file_name().to_string_lossy().starts_with("done-");
            if !done {
                continue;
            }
            let at = std::fs::read_to_string(e.path().join(LAST_AT)).ok().and_then(|s| s.trim().parse::<u64>().ok());
            if at.is_some_and(|at| at > applied) {
                continue;
            }
            if e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > old)) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    /// Forgets everything: the group's state was replaced by a snapshot.
    fn wipe(&self) {
        let mut held = self.open.lock();
        let _ = std::fs::remove_dir_all(&self.dir);
        *held = Some(Vec::new());
        self.note(&[]);
    }

    /// Runs `f` if no command is still coming, with pieces kept from being
    /// applied meanwhile (`None` otherwise). `applied`: the database's
    /// position, read before (see [`Staged::clean`]).
    fn if_none_open<R>(&self, applied: u64, f: impl FnOnce() -> R) -> Option<R> {
        let mut held = self.open.lock();
        if !self.open(&mut held).is_empty() {
            return None;
        }
        self.clean(applied);
        Some(f())
    }

    /// Applies the entry at `index` that holds a piece.
    fn apply(&self, db: &Database, group: Group, index: u64, part: &Part) -> std::io::Result<CmdReply> {
        self.expire(part.timestamp_us);
        let mut held = self.open.lock();
        let key = (part.timestamp_us, part.id);
        let (open_dir, done_dir) = (self.path(false, key.0, key.1), self.path(true, key.0, key.1));
        let piece = |dir: &Path, seq: u32| dir.join(format!("{seq:08x}"));
        let refuse = |why: &str| -> std::io::Result<CmdReply> {
            let mut reply = StateMachine::apply_one(db, group, index, None)?;
            reply.error = Some(saltydb_core::Error::invalid(why.to_string()));
            Ok(reply)
        };
        if part.of == 0 || part.seq >= part.of {
            return refuse("a piece of a command out of its range");
        }
        if part.seq + 1 < part.of {
            // (A piece given again after its command was applied goes
            // where the others are.)
            let dir = if done_dir.exists() { &done_dir } else { &open_dir };
            if !dir.exists() {
                // (The new directories' entries synced too: a piece that a
                // crash loses is one the other replicas still have.)
                let made_staged = !self.dir.exists();
                std::fs::create_dir_all(dir)?;
                if made_staged {
                    if let Some(group) = self.dir.parent() {
                        sync_dir(group)?;
                    }
                }
                sync_dir(&self.dir)?;
            }
            let mut f = File::create(piece(dir, part.seq))?;
            f.write_all(&part.bytes.0)?;
            f.sync_all()?;
            sync_dir(dir)?;
            if !done_dir.exists() {
                let open = self.open(&mut held);
                if !open.contains(&key) {
                    open.push(key);
                }
                self.note(open);
            }
            return StateMachine::apply_one(db, group, index, None);
        }
        // The last piece: the command, as its entry would have held it.
        let mut dir = if open_dir.exists() { &open_dir } else { &done_dir };
        // (A command still coming has had every piece before its last
        // applied: its last is proposed only once they all were. One of them
        // missing here is this node's storage, not the command: refused
        // here, the command would be applied on the other replicas only.)
        let still_coming = dir == &open_dir && self.open(&mut held).contains(&key);
        // (Looked for one by one, no room made by the count the entry
        // gives: a count that is not the command's own finds a piece
        // missing.)
        if let Some(seq) = (0..part.of - 1).find(|seq| !piece(dir, *seq).is_file()) {
            if still_coming {
                let lost = format!("piece {seq} of a large command is missing from {}", dir.display());
                return Err(std::io::Error::new(std::io::ErrorKind::NotFound, lost));
            }
            return refuse("the transaction was given up: the pieces before its last did not all arrive in time");
        }
        // Marked as done before the command is applied, not after: a node
        // that stopped between the two had the command in its database and
        // its pieces still as a command coming, and built no snapshot until
        // an entry an hour later dropped them (an idle group: never). Stopped
        // after this, it is given the last piece again and finds the others
        // here. (The pieces' files not open yet: a folder with open files is
        // not renamed on Windows.)
        // The last piece's entry is written beside the pieces first: they
        // are not cleaned away before the database is past it (see
        // `clean`; written, the folder's time is this one too).
        if dir == &open_dir {
            let mut f = File::create(open_dir.join(LAST_AT))?;
            f.write_all(index.to_string().as_bytes())?;
            f.sync_all()?;
            drop(f);
            sync_dir(&open_dir)?;
            let _ = std::fs::remove_dir_all(&done_dir);
            if std::fs::rename(&open_dir, &done_dir).is_ok() {
                sync_dir(&self.dir)?;
                dir = &done_dir;
            }
        }
        #[cfg(test)]
        if staged_tests::STOPS_BEFORE_APPLYING.with(|s| s.get()) {
            return Err(io("stopped"));
        }
        // (Read from the files one after another: the command is not
        // held as its bytes beside itself.)
        let files = (0..part.of - 1).map(|seq| File::open(piece(dir, seq))).collect::<std::io::Result<Vec<_>>>()?;
        struct InTurn<'a>(std::vec::IntoIter<File>, Option<File>, &'a [u8]);
        impl Read for InTurn<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                loop {
                    if self.1.is_none() {
                        self.1 = self.0.next();
                    }
                    let Some(f) = self.1.as_mut() else { return self.2.read(buf) };
                    match f.read(buf)? {
                        0 if !buf.is_empty() => self.1 = None,
                        n => return Ok(n),
                    }
                }
            }
        }
        let pieces = BufReader::with_capacity(1 << 16, InTurn(files.into_iter(), None, &part.bytes.0));
        let cmd = ciborium::from_reader::<Cmd, _>(pieces);
        let reply = match &cmd {
            Ok(cmd) => StateMachine::apply_one(db, group, index, Some(cmd))?,
            Err(_) => refuse("the pieces of a command do not make it up")?,
        };
        #[cfg(test)]
        if staged_tests::STOPS_AFTER_APPLYING.with(|s| s.get()) {
            return Err(io("stopped"));
        }
        // (Not renamed above, held by another program a moment: once more.)
        if open_dir.exists() {
            let _ = std::fs::remove_dir_all(&done_dir);
            let _ = std::fs::rename(&open_dir, &done_dir);
            let _ = sync_dir(&self.dir);
        }
        let open = self.open(&mut held);
        open.retain(|k| *k != key);
        self.note(open);
        Ok(reply)
    }
}

/// Outcome of applying an entry: the record's LSN, or why the transaction
/// was rejected (identically on every replica).
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct CmdReply {
    pub lsn: u64,
    pub error: Option<saltydb_core::Error>,
    /// For an entry of several writes: the outcome of each, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batch: Vec<CmdReply>,
}

// (What the consensus library prints of a command in its own logging.)
impl std::fmt::Display for Cmd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Cmd::Part(p) => write!(f, "piece {} of {} of command {:x}", p.seq + 1, p.of, p.id),
            Cmd::Batch { writes, .. } => write!(f, "{} writes", writes.len()),
            Cmd::Write(c) => write!(f, "{} operations", c.ops.len()),
        }
    }
}

openraft::declare_raft_types!(
    pub TypeConfig:
        D = Cmd,
        R = CmdReply,
        NodeId = u64,
        Node = BasicNode,
);

pub type NodeId = u64;
pub type Raft = openraft::Raft<TypeConfig, StateMachine>;
pub type LogId = LogIdOf<TypeConfig>;
pub type Vote = VoteOf<TypeConfig>;
pub type Entry = EntryOf<TypeConfig>;
pub type StoredMembership = StoredMembershipOf<TypeConfig>;
pub type SnapshotMeta = SnapshotMetaOf<TypeConfig>;
pub type Snapshot = SnapshotOf<TypeConfig, SnapshotData>;

/// The leader of a log id.
pub(crate) fn leader(term: u64, node: NodeId) -> openraft::type_config::alias::CommittedLeaderIdOf<TypeConfig> {
    openraft::type_config::alias::CommittedLeaderIdOf::<TypeConfig> { term, node_id: node }
}

/// A command of one write of `ops` (tests).
#[cfg(test)]
pub(crate) fn write_cmd(timestamp_us: u64, ops: Vec<Op>) -> Cmd {
    Cmd::Write(Change { timestamp_us, ops, shard: None, user: None })
}

/// The piece a command is (tests).
#[cfg(test)]
pub(crate) fn part_of(cmd: &Cmd) -> &Part {
    match cmd {
        Cmd::Part(p) => p,
        other => panic!("not a piece: {other}"),
    }
}

/// The operations of a command of one write (tests).
#[cfg(test)]
pub(crate) fn ops_of(cmd: &Cmd) -> &[Op] {
    match cmd {
        Cmd::Write(c) => &c.ops,
        other => panic!("not a write: {other}"),
    }
}

/// Group id: `None` = catalog, `Some(s)` = shard `s`.
pub type Group = Option<u32>;

pub fn group_dir(db: &Database, group: Group) -> PathBuf {
    let root = db.config().storage.data_directory.join("raft");
    match group {
        None => root.join("catalog"),
        Some(s) => root.join(format!("shard-{s}")),
    }
}

// ---------------------------------------------------------------------------
// Log storage
// ---------------------------------------------------------------------------

const LOG_FILE: &str = "raft.log";
/// What a file of the log's folder keeps (the vote, the purged index):
/// `None` where there is no such file, and only there. A file that is
/// there and cannot be read stops the node from starting: read as nothing
/// kept, a vote given would be given again in the same term, to another
/// candidate (two leaders of one term), and a purged index forgotten.
pub(crate) fn read_kept<T: serde::de::DeserializeOwned>(path: &Path) -> std::io::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(b) => ciborium::from_reader(&b[..]).map(Some).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "{}: the file cannot be read ({e}). It is left as it is; remove the node from the cluster (RemoveNode), empty its data folders, start it and add it again (AddNode)",
                    path.display()
                ),
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(std::io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
    }
}

/// Writes what a file of the log's folder keeps (see [`read_kept`]).
pub(crate) fn write_kept(dir: &Path, name: &str, value: &impl Serialize) -> std::io::Result<()> {
    let mut buf = Vec::new();
    ciborium::into_writer(value, &mut buf).map_err(io)?;
    write_atomic(dir, name, &buf)
}

/// The version of what a group's folder keeps (the log's entries, the
/// vote, the snapshot's metadata as the consensus library writes them),
/// in the file `format`. A folder of another version is refused, not
/// read (see `format_of`). (5: a frame of the log holds its entry's
/// log id before the entry's payload, and the id is not in the CBOR. 6:
/// an entry's command is one of a write, a batch of writes or a piece,
/// and the writes a shard prepares for a transaction hold their cells as
/// one frame at their ids, without the elements' names. 7: the folder the
/// groups are in keeps the node's number, and the cluster's members say
/// which cluster it is and the next number to give: see `cluster::number`.)
const FORMAT_FILE: &str = "format";
const FORMAT: u32 = 7;

mod frame;
use frame::{checked_id, content_at, entry_of, follows, id_bytes, id_of, unreadable, ID_BYTES};

/// Refuses a group's folder written in another format: whether it has this
/// version's mark, where it is not refused. A folder that holds state (a file of the log's
/// that is not empty) and no mark is of the version before the mark;
/// anything else in it (a mark's write cut short by a crash, a file the
/// system put there) is no state.
pub(crate) fn format_of(dir: &Path) -> std::io::Result<bool> {
    let mark = dir.join(FORMAT_FILE);
    let found = match std::fs::read_to_string(&mark) {
        Ok(text) => Some(text.trim().parse::<u32>().unwrap_or(0)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(std::io::Error::new(e.kind(), format!("{}: {e}", mark.display()))),
    };
    if found == Some(FORMAT) {
        return Ok(true);
    }
    let holds_state = [LOG_FILE, VOTE_FILE, PURGED_FILE, MEMBERSHIP_FILE, SNAPSHOT_META]
        .iter()
        .any(|name| std::fs::metadata(dir.join(name)).is_ok_and(|m| m.len() > 0));
    if found.is_some() || holds_state {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "{}: the consensus state is of format {} and this version reads format {FORMAT}. It is left as it is and not read: make the data directories of the cluster's nodes again with this version (port the model in again)",
                dir.display(),
                found.unwrap_or(1)
            ),
        ));
    }
    Ok(false)
}

const VOTE_FILE: &str = "vote";
const MEMBERSHIP_FILE: &str = "membership";
const PURGED_FILE: &str = "purged";
const SNAPSHOT_META: &str = "snapshot.meta";
/// Snapshot images are files named after their snapshot (an image may
/// still be sending while a newer one is written).
const SNAPSHOT_PREFIX: &str = "snapshot-";
/// An image being received from the leader (each transfer into a file of
/// its own: one that is retried, or another begun while the first is being
/// installed, never writes into the other's file).
const SNAPSHOT_RECEIVING: &str = "snapshot.receiving-";
/// An image being built.
const SNAPSHOT_BUILDING: &str = "snapshot.building";
/// The log id of the snapshot being installed, kept from before the
/// database takes it until it is the current one (see `installed_at`).
const SNAPSHOT_INSTALLING: &str = "snapshot.installing";
/// The directories of the parts of shard snapshots (each under a name of
/// its own: a directory is never renamed, its files may be open).
const PARTS_PREFIX: &str = "parts-";

/// A name no other snapshot of this node has.
fn new_name() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{now:x}-{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

/// A new directory name for a snapshot's parts.
fn new_parts(dir: &Path) -> PathBuf {
    dir.join(format!("{PARTS_PREFIX}{}", new_name()))
}

struct LogInner {
    path: PathBuf,
    file: File,
    /// (index, offset, frame length) of every entry, in index order.
    offsets: Vec<(u64, u64, u64)>,
    end: u64,
    last_log_id: Option<LogId>,
    last_purged: Option<LogId>,
    vote: Option<Vote>,
    /// How many times a vote was saved, and how long the last and the
    /// slowest took.
    vote_saves: (u64, std::time::Duration, std::time::Duration),
    committed: Option<LogId>,
    sync: bool,
    /// The most recent entries, contiguous by index, each with its size in
    /// the file: applying and replicating read them from memory instead of
    /// reopening the file.
    tail: std::collections::VecDeque<(Entry, u64)>,
    /// The sizes of the entries in `tail`, added up.
    tail_bytes: u64,
}

/// Entries kept in memory at the end of the log.
const TAIL_ENTRIES: usize = 4096;
/// Bytes of entries (as written to the file) kept in memory at the end of
/// the log; the newest entry is kept whatever its size. Entries of cells
/// take several times their file size in memory, and a cube move or a
/// load writes pages of 100,000 cells: by count alone the tail of every
/// group could hold gigabytes.
const TAIL_BYTES: u64 = 32 << 20;

#[derive(Clone)]
pub struct LogStore {
    /// The group's folder.
    dir: Arc<Path>,
    inner: Arc<Mutex<LogInner>>,
    /// The pieces of large commands applied so far.
    staged: Arc<Staged>,
    /// Held while the group's current snapshot is replaced: one that is
    /// installed and one that is built here are made current one after the
    /// other, the older never over the newer (see `save_built_snapshot`).
    saving: Arc<Mutex<()>>,
    /// What the log may purge for good (see [`Purging`]).
    purging: Arc<Mutex<Purging>>,
    /// `Purging::holding`, read without its lock.
    holding: Arc<AtomicBool>,
    /// See `vote_saved_in`.
    vote_saved_in: Arc<AtomicU64>,
    /// See `save_votes_after`.
    #[cfg(feature = "test-support")]
    votes_late: Arc<AtomicU64>,
}

/// A purge is made durable only up to what the state machine has made
/// durable: the consensus library purges the log up to a snapshot it is
/// installing as soon as it hands the snapshot over, while the install is
/// still under way. Recorded at once, a node stopped before the install's
/// checkpoint started with its log purged past what its database held,
/// and its group stopped for good (`purged > applied`). Such a purge is
/// taken in memory and recorded once the install is done.
///
/// Entries appended while such a purge waits follow a gap in the log file,
/// and a node stopped before the purge is recorded cuts them at its start
/// (`close_a_gap`): its database may not hold the snapshot before them.
/// So they are not acknowledged until the purge is recorded (a leader
/// elected during the install appends after the snapshot, and entries a
/// node acknowledged make up a commit's quorum: cut at a start, a write
/// told as committed could be lost at a failure more).
#[derive(Default)]
struct Purging {
    /// A snapshot is being installed.
    installing: bool,
    /// How far the state machine has applied (last told).
    applied: u64,
    /// A purge taken in memory only.
    deferred: Option<LogId>,
    /// The acknowledgements of entries appended after `deferred`, in order,
    /// told once it is recorded.
    held: Vec<Ack>,
    /// The group stops: nothing more is held (the consensus runtime waits
    /// for each append to be told, and its shutdown with it).
    stopped: bool,
    /// Whether `held` has any (changed with it, under the same lock): read
    /// without a lock on every consensus message (see `LogStore::held_flag`).
    holding: Arc<AtomicBool>,
}

/// Tells the consensus library that entries appended are kept.
type Ack = Box<dyn FnOnce(std::io::Result<()>) + Send>;

impl Purging {
    /// The purge that waited is recorded: the entries after it are told.
    fn settled(&mut self) {
        self.deferred = None;
        self.holding.store(false, Ordering::Release);
        for ack in self.held.drain(..) {
            ack(Ok(()));
        }
    }

    /// The entries held are told they are not kept (the purge before them
    /// will not be recorded on this run).
    fn refuse_held(&mut self, why: &str) {
        self.holding.store(false, Ordering::Release);
        for ack in self.held.drain(..) {
            ack(Err(std::io::Error::other(why.to_string())));
        }
    }
}

fn io<E: std::fmt::Display>(e: E) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

/// Truncates a file (through a write handle: an append-only handle may not
/// change the length on every platform).
fn set_len(path: &Path, len: u64) -> std::io::Result<()> {
    OpenOptions::new().write(true).open(path)?.set_len(len)
}

/// Writes a file of the group's folder whole and on disk. (The failure of
/// a vote to be saved ends its consensus group on this node: renames are
/// tried again while another program holds the file.)
fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    write_durably(&dir.join(name), None, |w| w.write_all(bytes))?;
    // The rename is the directory's change: kept only once the directory is
    // synced too (a vote that is lost in a crash breaks Raft's promises).
    sync_dir(dir)
}

impl LogInner {
    /// Log id of entry `index`, if present (or the last purged one): from
    /// the entries in memory, else from the entry's frame, which is checked
    /// against its checksum as an entry read is and not decoded. (What is
    /// told as the log's last id, as applied and as a snapshot's last entry
    /// is no byte that changed in the file since the log was opened.)
    fn id_at(&self, index: u64) -> std::io::Result<Option<LogId>> {
        if let Some(p) = self.last_purged.filter(|p| p.index == index) {
            return Ok(Some(p));
        }
        let Ok(found) = self.offsets.binary_search_by_key(&index, |o| o.0) else { return Ok(None) };
        let kept = self.tail.front().and_then(|f| self.tail.get(index.checked_sub(f.0.log_id.index)? as usize));
        match kept {
            Some((e, _)) => Ok(Some(e.log_id)),
            None => checked_id(&self.path, self.offsets[found].1, self.offsets[found].2).map(Some),
        }
    }
}

impl LogStore {
    /// How long the last vote took to be written to disk (without a lock:
    /// one is held while a vote is written).
    pub fn vote_saved_in(&self) -> std::time::Duration {
        std::time::Duration::from_micros(self.vote_saved_in.load(Ordering::Relaxed))
    }

    /// Has a vote take so much longer to be written (tests: a slow disk).
    #[cfg(feature = "test-support")]
    pub fn save_votes_after(&self, late: std::time::Duration) {
        self.votes_late.store(late.as_millis() as u64, Ordering::Relaxed);
    }

    /// How many times this member saved a vote since it was started, and
    /// how long the last and the slowest took (tests: an election that no
    /// disk is fast enough for).
    #[cfg(feature = "test-support")]
    pub fn vote_saves(&self) -> (u64, std::time::Duration, std::time::Duration) {
        self.inner.lock().vote_saves
    }

    pub fn open(dir: &Path, sync_mode: SyncMode) -> std::io::Result<LogStore> {
        std::fs::create_dir_all(dir)?;
        if !format_of(dir)? {
            write_atomic(dir, FORMAT_FILE, format!("{FORMAT}\n").as_bytes())?;
        }
        // (Transfers of a snapshot that a stop cut short.)
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                if e.file_name().to_string_lossy().starts_with(SNAPSHOT_RECEIVING) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        let path = dir.join(LOG_FILE);
        let file = OpenOptions::new().create(true).read(true).append(true).open(&path)?;
        let len = file.metadata()?.len();
        // Index the log, truncating a torn tail.
        let mut offsets: Vec<(u64, u64, u64)> = Vec::new();
        let mut last_log_id = None;
        let mut reader = BufReader::new(File::open(&path)?);
        let mut pos = 0u64;
        let mut buf = Vec::new();
        // A frame that is not whole (a frame of zeros too, as a file grown
        // and not yet written leaves it: no entry) is damage, cut away at
        // the tail or refused in the middle.
        while read_frame(&mut reader, &mut buf, |n| Ok(pos + 8 + n <= len))? == Frame::Whole {
            let n = buf.len() as u64;
            // The entry's id is read and the entry is not decoded (one that
            // is whole by its checksum and cannot be decoded is refused
            // where it is read: `read_range`). The ids are checked: the
            // index is what entries are found by, in order.
            if buf.len() < ID_BYTES {
                return Err(unreadable(&path, pos, &format!("a frame of {n} bytes holds no entry")));
            }
            let id = id_of(&buf);
            let last = last_log_id.map(|l: LogId| (l.index, l.leader_id.term));
            follows(last, (id.index, id.leader_id.term)).map_err(|why| unreadable(&path, pos, &why))?;
            offsets.push((id.index, pos, 8 + n));
            last_log_id = Some(id);
            pos += 8 + n;
        }
        // The last entry is decoded: one that is whole by its checksum and
        // no entry is refused, and the file left as it is. It is not cut
        // away as a torn tail is: a tail that fails its checksum was never
        // written whole, so this node acknowledged nothing of it; an entry
        // that passes was, and the node may have acknowledged it and voted
        // with it since, so that cutting it could lose an entry a majority
        // was counted for. Nor is the node started on it, as it was: it
        // votes, and may be elected, by the id of an entry it cannot send
        // to a node that is behind, and its group stopped where that entry
        // was read. A node that does not start is a node that is down,
        // which costs the consensus nothing it has promised. (An entry
        // further back is found where it is read, as before: no vote rests
        // on it.)
        if let Some(&(_, at, n)) = offsets.last() {
            let content = content_at(&path, at, n)?;
            entry_of(&content).map_err(|e| unreadable(&path, at, &format!("the log's last entry: {e}")))?;
        }
        if pos < len {
            // Whole entries after the bad one: damage in the middle, not a
            // write cut short. Cut there, entries this node acknowledged
            // were dropped without a word (robustness X6): the log is
            // refused as it is.
            let whole = |content: &[u8]| entry_of(content).is_ok();
            if let Some(later) = frame_after(&path, pos, whole)? {
                return Err(std::io::Error::other(format!(
                    "{}: a damaged entry at offset {pos}, and whole entries after it (from offset {later}): the consensus log is damaged in its middle. It is left as it is; remove the node from the cluster (RemoveNode), empty its data folders, start it and add it again (AddNode)",
                    path.display()
                )));
            }
            tracing::warn!(path = %path.display(), offset = pos, "truncating damaged raft log tail");
            set_len(&path, pos)?;
        }
        let vote = read_kept(&dir.join(VOTE_FILE))?;
        let last_purged: Option<LogId> = read_kept(&dir.join(PURGED_FILE))?;
        if last_log_id.is_none() {
            last_log_id = last_purged;
        }
        let holding = Arc::new(AtomicBool::new(false));
        Ok(LogStore {
            dir: dir.into(),
            purging: Arc::new(Mutex::new(Purging { holding: holding.clone(), ..Purging::default() })),
            holding,
            vote_saved_in: Arc::default(),
            #[cfg(feature = "test-support")]
            votes_late: Arc::default(),
            saving: Arc::new(Mutex::new(())),
            staged: Arc::new(Staged::new(dir.join("staged"))),
            inner: Arc::new(Mutex::new(LogInner {
                path,
                file,
                offsets,
                end: pos,
                last_log_id,
                last_purged,
                vote,
                vote_saves: Default::default(),
                committed: None,
                sync: sync_mode != SyncMode::Never,
                tail: std::collections::VecDeque::new(),
                tail_bytes: 0,
            })),
        })
    }

    fn read_range(&self, start: u64, end_excl: u64) -> std::io::Result<Vec<Entry>> {
        let inner = self.inner.lock();
        if inner.tail.front().is_some_and(|f| f.0.log_id.index <= start) {
            let base = inner.tail[0].0.log_id.index;
            let from = (start - base) as usize;
            let to = (end_excl.saturating_sub(base)).min(inner.tail.len() as u64) as usize;
            return Ok(inner.tail.range(from.min(to)..to).map(|(e, _)| e.clone()).collect());
        }
        let first = inner.offsets.partition_point(|(i, _, _)| *i < start);
        let mut out = Vec::new();
        if first >= inner.offsets.len() {
            return Ok(out);
        }
        let mut f = File::open(&inner.path)?;
        f.seek(SeekFrom::Start(inner.offsets[first].1))?;
        let mut r = BufReader::new(f);
        for &(idx, at, n) in &inner.offsets[first..] {
            if idx >= end_excl {
                break;
            }
            let mut buf = vec![0u8; n as usize];
            r.read_exact(&mut buf)?;
            // (Checked as it is read: opening the log decoded no entry.)
            if crc32fast::hash(&buf[8..]).to_le_bytes() != buf[4..8] {
                return Err(unreadable(&inner.path, at, "its checksum does not match"));
            }
            out.push(entry_of(&buf[8..]).map_err(|e| unreadable(&inner.path, at, &e))?);
        }
        Ok(out)
    }

    /// Log id of entry `index`, if present (or the last purged one).
    pub fn log_id_at(&self, index: u64) -> std::io::Result<Option<LogId>> {
        self.inner.lock().id_at(index)
    }

    pub fn is_empty(&self) -> bool {
        let inner = self.inner.lock();
        inner.offsets.is_empty() && inner.vote.is_none() && inner.last_purged.is_none()
    }

    /// Removes entries up to `log_id` by rewriting the log file.
    fn purge_upto(&self, log_id: LogId) -> std::io::Result<()> {
        let mut inner = self.inner.lock();
        let cut = inner.offsets.partition_point(|(i, _, _)| *i <= log_id.index);
        write_kept(&self.dir, PURGED_FILE, &log_id)?;
        if cut > 0 {
            let start = inner.offsets.get(cut).map_or(inner.end, |o| o.1);
            inner.file.flush()?;
            let mut tail = Vec::new();
            let mut f = File::open(&inner.path)?;
            f.seek(SeekFrom::Start(start))?;
            f.read_to_end(&mut tail)?;
            write_atomic(&self.dir, LOG_FILE, &tail)?;
            inner.file = OpenOptions::new().read(true).append(true).open(&inner.path)?;
            let rest: Vec<(u64, u64, u64)> = inner.offsets[cut..].iter().map(|(i, o, n)| (*i, o - start, *n)).collect();
            inner.offsets = rest;
            inner.end -= start;
        }
        inner.forget_through(log_id);
        Ok(())
    }

    /// A purge as the consensus library sees it, recorded for good only
    /// up to what the state machine has made durable (see [`Purging`]).
    fn purge_as_far_as_safe(&self, log_id: LogId) -> std::io::Result<()> {
        let mut purging = self.purging.lock();
        if !purging.installing && log_id.index <= purging.applied {
            self.purge_upto(log_id)?;
            if purging.deferred.is_some_and(|d| d.index <= log_id.index) {
                purging.settled();
            }
            return Ok(());
        }
        if purging.deferred.is_none_or(|d| d.index < log_id.index) {
            purging.deferred = Some(log_id);
        }
        // In memory: the log reads as purged; its file and the `purged`
        // file stay as they are, and entries after the purge are appended
        // after those there (a gap that is closed when the purge is
        // recorded, or at the next start: `close_a_gap`), and acknowledged
        // only once it is recorded (`tell_when_kept`).
        self.inner.lock().forget_through(log_id);
        tracing::debug!(dir = %self.dir.display(), index = log_id.index, "a purge waits for the state machine");
        Ok(())
    }

    /// The state machine has applied (durably) up to `applied`: a purge
    /// that waited for it is recorded.
    fn applied(&self, applied: u64) -> std::io::Result<()> {
        let mut purging = self.purging.lock();
        purging.applied = applied;
        if purging.installing {
            return Ok(());
        }
        match purging.deferred {
            Some(d) if d.index <= applied => {
                self.purge_upto(d)?;
                purging.settled();
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Entries were appended: `ack` is told at once, or, where they follow
    /// a purge that is not recorded yet, once it is (see [`Purging`]).
    fn tell_when_kept(&self, ack: Ack) {
        let mut purging = self.purging.lock();
        if purging.deferred.is_none() {
            drop(purging);
            ack(Ok(()));
        } else if purging.stopped {
            drop(purging);
            ack(Err(std::io::Error::other("the group stops while a snapshot's install is under way")));
        } else {
            purging.held.push(ack);
            purging.holding.store(true, Ordering::Release);
        }
    }

    /// Entries appended wait to be acknowledged: the group's consensus
    /// runtime waits with them (the library takes nothing else until an
    /// append is told), until the purge before them is recorded, minutes
    /// for a large snapshot's install. Consensus messages for the group are
    /// refused meanwhile, not queued behind it (see `serve::handle`).
    #[cfg(test)]
    pub fn holds_acks(&self) -> bool {
        self.holding.load(Ordering::Acquire)
    }

    /// Whether entries appended wait to be acknowledged (see `holds_acks`),
    /// as a flag read without a lock: a consensus message (every heartbeat
    /// and replicated write) looks at it before it is handed to the group.
    pub fn held_flag(&self) -> Arc<AtomicBool> {
        self.holding.clone()
    }

    /// Tests: a purge taken during a snapshot's install (the install not
    /// done), so the entries appended after it are held.
    #[cfg(test)]
    pub(crate) fn defer_a_purge(&self, log_id: LogId) -> std::io::Result<()> {
        self.purging.lock().installing = true;
        self.purge_as_far_as_safe(log_id)
    }

    /// The group stops: entries waiting for a snapshot's install to be
    /// acknowledged are told they are not (they may be cut at the start).
    pub fn stop(&self) {
        let mut purging = self.purging.lock();
        purging.stopped = true;
        purging.refuse_held("the group stops while a snapshot's install is under way");
    }

    /// At the start: a log file with a gap in its entries (a purge taken
    /// in memory during a snapshot's install, and entries appended after
    /// it, when the node stopped). Where the install was done (the current
    /// snapshot covers the gap) the purge is recorded; where it was not,
    /// the database may hold only what is before the gap and the entries
    /// after it are cut (the snapshot and they are sent again). None of
    /// them was acknowledged: entries after a purge not recorded are
    /// acknowledged only once it is (see [`Purging`]).
    fn close_a_gap(&self) -> std::io::Result<()> {
        let gap = {
            let inner = self.inner.lock();
            inner.offsets.windows(2).find(|w| w[1].0 != w[0].0 + 1).map(|w| (w[0].0, w[1].0, w[1].1))
        };
        let Some((before, after, offset)) = gap else { return Ok(()) };
        let dir = &self.dir;
        let snapshot = current_snapshot(dir)?.and_then(|(meta, _, _)| meta.last_log_id);
        if let Some(s) = snapshot.filter(|s| s.index + 1 >= after) {
            tracing::warn!(dir = %dir.display(), before, after, snapshot = s.index, "the consensus log holds a gap its snapshot covers: purged up to the snapshot");
            self.purge_upto(s)?;
            // (Further gaps, if any.)
            return self.close_a_gap();
        }
        tracing::warn!(dir = %dir.display(), before, after, "the consensus log holds a gap left by a snapshot install that did not finish: the entries after it are cut");
        let mut inner = self.inner.lock();
        // (The entry before the gap becomes the last: its id, before the cut.)
        let last_id = inner.id_at(before)?;
        inner.file.flush()?;
        set_len(&inner.path, offset)?;
        let keep = inner.offsets.partition_point(|(i, _, _)| *i <= before);
        inner.offsets.truncate(keep);
        inner.end = offset;
        inner.tail.clear();
        inner.tail_bytes = 0;
        inner.last_log_id = last_id;
        Ok(())
    }

    /// Writes the first entry of a new group, its members, as the first of
    /// them does that sets the group up (`Raft::initialize`): the node has it
    /// as if it had been sent it. No vote is written down, as none is given.
    pub fn begin(&self, members: &[NodeId]) -> std::io::Result<()> {
        let Some(first) = members.first() else { return Ok(()) };
        let voters: std::collections::BTreeSet<NodeId> = members.iter().copied().collect();
        let payload = openraft::EntryPayload::Membership(crate::raft::members(members).into());
        debug_assert!(self.is_empty() && voters.len() == members.len());
        self.append_entries([Entry { log_id: LogId { leader_id: leader(0, *first), index: 0 }, payload }])
    }

    /// Appends entries to the file and the in-memory tail.
    fn append_entries(&self, entries: impl IntoIterator<Item = Entry>) -> std::io::Result<()> {
        let mut inner = self.inner.lock();
        let mut buf = Vec::new();
        let mut frames = Vec::new();
        let mut appended = Vec::new();
        let mut last = inner.offsets.last().map(|l| l.0).zip(inner.last_log_id.map(|l| l.leader_id.term));
        for e in entries {
            // (Nothing of the entries is written: the file is as it was.)
            follows(last, (e.log_id.index, e.log_id.leader_id.term)).map_err(|why| {
                let why = format!("{}: {why}: the entries are not appended", inner.path.display());
                std::io::Error::new(std::io::ErrorKind::InvalidInput, why)
            })?;
            last = Some((e.log_id.index, e.log_id.leader_id.term));
            // (Written where it goes: the length and the checksum after.)
            let n = put_frame_with(&mut buf, |buf| {
                buf.extend_from_slice(&id_bytes(&e.log_id));
                ciborium::into_writer(&e.payload, buf).map_err(io)
            })?;
            frames.push((e.log_id, n as u64));
            appended.push(e);
        }
        inner.file.write_all(&buf)?;
        inner.file.flush()?;
        if inner.sync {
            inner.file.sync_data()?;
        }
        for (e, (log_id, n)) in appended.into_iter().zip(frames) {
            let end = inner.end;
            inner.offsets.push((log_id.index, end, 8 + n));
            inner.end += 8 + n;
            inner.last_log_id = Some(log_id);
            if inner.tail.back().is_some_and(|b| b.0.log_id.index + 1 != e.log_id.index) {
                inner.tail.clear();
                inner.tail_bytes = 0;
            }
            inner.tail.push_back((e, n));
            inner.tail_bytes += n;
        }
        while inner.tail.len() > TAIL_ENTRIES || (inner.tail_bytes > TAIL_BYTES && inner.tail.len() > 1) {
            if let Some((_, n)) = inner.tail.pop_front() {
                inner.tail_bytes -= n;
            }
        }
        Ok(())
    }

    /// The membership the state machine applied last.
    fn stored_membership(&self) -> std::io::Result<StoredMembership> {
        Ok(read_kept(&self.dir.join(MEMBERSHIP_FILE))?.unwrap_or_default())
    }
}

impl LogInner {
    /// Entries up to `log_id` are purged (in memory).
    fn forget_through(&mut self, log_id: LogId) {
        while self.tail.front().is_some_and(|e| e.0.log_id.index <= log_id.index) {
            if let Some((_, n)) = self.tail.pop_front() {
                self.tail_bytes -= n;
            }
        }
        self.last_purged = Some(log_id);
        if self.last_log_id.is_none_or(|l| l.index < log_id.index) {
            self.last_log_id = Some(log_id);
        }
    }
}

fn bounds(range: &impl RangeBounds<u64>) -> (u64, u64) {
    let start = match range.start_bound() {
        Bound::Included(s) => *s,
        Bound::Excluded(s) => s + 1,
        Bound::Unbounded => 0,
    };
    let end = match range.end_bound() {
        Bound::Included(e) => e + 1,
        Bound::Excluded(e) => *e,
        Bound::Unbounded => u64::MAX,
    };
    (start, end)
}

impl RaftLogReader<TypeConfig> for LogStore {
    async fn try_get_log_entries<RB: RangeBounds<u64> + Clone + std::fmt::Debug + Send>(
        &mut self,
        range: RB,
    ) -> Result<Vec<Entry>, std::io::Error> {
        let (s, e) = bounds(&range);
        self.read_range(s, e)
    }

    async fn read_vote(&mut self) -> Result<Option<Vote>, std::io::Error> {
        Ok(self.inner.lock().vote)
    }
}

impl RaftLogStorage<TypeConfig> for LogStore {
    type LogReader = LogStore;

    async fn get_log_state(&mut self) -> Result<LogState<TypeConfig>, std::io::Error> {
        on_disk(|| self.close_a_gap())?;
        let inner = self.inner.lock();
        Ok(LogState { last_purged_log_id: inner.last_purged, last_log_id: inner.last_log_id })
    }

    async fn get_log_reader(&mut self) -> Self::LogReader {
        self.clone()
    }

    async fn save_vote(&mut self, vote: &Vote) -> Result<(), std::io::Error> {
        on_disk(|| {
            // (The log's lock not held as it is written: whatever looked at
            // the log meanwhile kept a thread of the consensus runtime, and
            // with it the heartbeats of the node's other groups, for as long
            // as the disk took. Votes are saved one at a time.)
            let began = std::time::Instant::now();
            #[cfg(feature = "test-support")]
            std::thread::sleep(std::time::Duration::from_millis(self.votes_late.load(Ordering::Relaxed)));
            write_kept(&self.dir, VOTE_FILE, vote)?;
            self.vote_saved_in.store(began.elapsed().as_micros() as u64, Ordering::Relaxed);
            let mut inner = self.inner.lock();
            inner.vote = Some(*vote);
            let (n, _, worst) = inner.vote_saves;
            inner.vote_saves = (n + 1, began.elapsed(), worst.max(began.elapsed()));
            Ok(())
        })
    }

    async fn save_committed(&mut self, committed: Option<LogId>) -> Result<(), std::io::Error> {
        self.inner.lock().committed = committed;
        Ok(())
    }

    async fn read_committed(&mut self) -> Result<Option<LogId>, std::io::Error> {
        Ok(self.inner.lock().committed)
    }

    async fn append<I>(&mut self, entries: I, callback: IOFlushed<TypeConfig>) -> Result<(), std::io::Error>
    where
        I: IntoIterator<Item = Entry> + Send,
        I::IntoIter: Send,
    {
        let result = on_disk(|| self.append_entries(entries));
        match result {
            Ok(()) => {
                self.tell_when_kept(Box::new(move |r| callback.io_completed(r)));
                Ok(())
            }
            Err(e) => {
                let err = std::io::Error::new(e.kind(), e.to_string());
                callback.io_completed(Err(e));
                Err(err)
            }
        }
    }

    async fn truncate_after(&mut self, last_log_id: Option<LogId>) -> Result<(), std::io::Error> {
        // The entries after `last_log_id` go: from the index after it on.
        let from = last_log_id.map_or(0, |l| l.index + 1);
        on_disk(|| -> std::io::Result<()> {
            let mut inner = self.inner.lock();
            let keep = inner.offsets.partition_point(|(i, _, _)| *i < from);
            if keep == inner.offsets.len() {
                return Ok(());
            }
            // The id of the entry that becomes the last, before anything
            // is cut: one that cannot be told leaves the log as it is.
            let last_id = match keep.checked_sub(1) {
                Some(k) => inner.id_at(inner.offsets[k].0)?,
                None => inner.last_purged,
            };
            let cut = inner.offsets[keep].1;
            inner.file.flush()?;
            set_len(&inner.path, cut)?;
            inner.offsets.truncate(keep);
            inner.end = cut;
            while inner.tail.back().is_some_and(|e| e.0.log_id.index >= from) {
                if let Some((_, n)) = inner.tail.pop_back() {
                    inner.tail_bytes -= n;
                }
            }
            inner.last_log_id = last_id;
            Ok(())
        })
    }

    async fn purge(&mut self, log_id: LogId) -> Result<(), std::io::Error> {
        on_disk(|| self.purge_as_far_as_safe(log_id))
    }
}

/// The log's file work, from the consensus runtime: while it waits for the
/// disk (a write, an fsync) the runtime's other tasks go on on another
/// worker. Two groups syncing at once held both workers, and every group's
/// heartbeats, timers and votes waited (architecture A5). On a runtime of
/// one thread (tests) it runs in place.
pub(crate) fn on_disk<R>(f: impl FnOnce() -> R) -> R {
    match tokio::runtime::Handle::try_current().map(|h| h.runtime_flavor()) {
        Ok(tokio::runtime::RuntimeFlavor::MultiThread) => tokio::task::block_in_place(f),
        _ => f(),
    }
}

// ---------------------------------------------------------------------------
// State machine
// ---------------------------------------------------------------------------

pub struct StateMachine {
    pub db: Weak<Database>,
    pub group: Group,
    pub log: LogStore,
    /// Held for as long as this state machine, or a snapshot's builder of
    /// it, is at work: what it has begun to apply, install or build goes on
    /// after the member is shut down (`Raft::shutdown` waits for the
    /// consensus alone), and the group is not started again on the same
    /// files before it is done (see `serve::start_group`).
    pub working: Arc<()>,
}

impl StateMachine {
    fn db(&self) -> Result<Arc<Database>, std::io::Error> {
        self.db.upgrade().ok_or_else(|| io("database closed"))
    }

    fn apply_one(db: &Database, group: Group, index: u64, cmd: Option<&Cmd>) -> std::io::Result<CmdReply> {
        let empty = ShardWrite::default();
        let change = match (group, cmd) {
            // Several writes in one entry of a shard group.
            (Some(shard), Some(Cmd::Batch { writes, .. })) if !writes.is_empty() => {
                // (Each with its user: the writes of an entry may be several
                // users'.)
                let writes: Vec<(u64, &ShardWrite, &[Op], Option<&str>)> = writes
                    .iter()
                    .map(|w| (w.timestamp_us, w.shard.as_ref().unwrap_or(&empty), w.ops.as_slice(), w.user.as_deref()))
                    .collect();
                let outcomes = db.apply_shard_entries(shard, index, &writes).map_err(io)?;
                let batch = outcomes.into_iter().map(|o| CmdReply::of(index, o)).collect();
                return Ok(CmdReply { lsn: index, error: None, batch });
            }
            (_, Some(Cmd::Write(c))) => Some(c),
            _ => None,
        };
        let ts = cmd.map_or(0, Cmd::timestamp_us);
        let ops = change.map_or(&[][..], |c| c.ops.as_slice());
        // (Logged as the change of the user who made it, on every replica.)
        let user = change.and_then(|c| c.user.clone());
        let outcome = saltydb_core::audit::acting_as(user, || match group {
            None => db.apply_catalog_entry(index, ts, ops),
            Some(s) => {
                let w = change.and_then(|c| c.shard.as_ref()).unwrap_or(&empty);
                db.apply_shard_entry(s, index, ts, w, ops)
            }
        })
        .map_err(io)?;
        Ok(CmdReply::of(index, outcome))
    }
}

impl CmdReply {
    /// The reply to entry `index`: the record's LSN, or why it was refused.
    fn of(index: u64, outcome: saltydb_core::Result<u64>) -> CmdReply {
        match outcome {
            Ok(lsn) => CmdReply { lsn, error: None, batch: Vec::new() },
            Err(e) => CmdReply { lsn: index, error: Some(e.sent()), batch: Vec::new() },
        }
    }
}

/// Makes the image at `data` (with its parts in `parts`, for a shard's)
/// the group's current snapshot: renamed after the snapshot, recorded with
/// its metadata; older images and their parts are removed (those still
/// being sent are removed later).
fn save_snapshot(dir: &Path, meta: &SnapshotMeta, data: &Path, parts: &Path) -> std::io::Result<PathBuf> {
    // (Named after the entry it is of: two snapshots of one entry hold the
    // same state.)
    let (term, index) = meta.last_log_id.map_or((0, 0), |l| (l.leader_id.term, l.index));
    let name = format!("{SNAPSHOT_PREFIX}{term}-{index}.data");
    let path = dir.join(&name);
    if data != path {
        let _ = std::fs::remove_file(&path);
        rename_over(data, &path)?;
    }
    let parts_name = parts.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    write_kept(dir, SNAPSHOT_META, &(meta, &name, &parts_name))?;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with(SNAPSHOT_PREFIX) && n.ends_with(".data") && n != name {
                let _ = std::fs::remove_file(e.path());
            }
            if n.starts_with(PARTS_PREFIX) && n != parts_name {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    Ok(path)
}

/// Makes a snapshot built on this node the group's current one, unless the
/// current one is of a later log entry: then the built one is thrown away
/// and the current one stands (its metadata, image and parts are given
/// back). A snapshot is built beside what the state machine does, so one
/// from the leader can be installed while a build is under way: the build,
/// of where this node was before, finished last and was made current over
/// it. The log had been purged up to the installed snapshot by then, and
/// consensus stopped the node on finding its log purged past its snapshot
/// (a replica that had fallen behind, catching up).
fn save_built_snapshot(
    dir: &Path,
    meta: SnapshotMeta,
    built: &Path,
    parts: &Path,
) -> std::io::Result<(SnapshotMeta, PathBuf, PathBuf)> {
    if let Some((current, path, current_parts)) = current_snapshot(dir)? {
        if current.last_log_id > meta.last_log_id {
            tracing::info!(
                built = ?meta.last_log_id,
                current = ?current.last_log_id,
                "a snapshot built behind the current one is not kept"
            );
            let _ = std::fs::remove_file(built);
            let _ = std::fs::remove_dir_all(parts);
            return Ok((current, path, current_parts));
        }
    }
    let path = save_snapshot(dir, &meta, built, parts)?;
    Ok((meta, path, parts.to_path_buf()))
}

impl LogStore {
    /// How much log the group has written since its last snapshot, and
    /// that snapshot's size, in bytes.
    pub fn since_snapshot(&self) -> (u64, u64) {
        // (A shard's snapshot counts as what was written for it: its
        // manifest. Its runs are the data directory's own files.)
        let (index, image) = match current_snapshot(&self.dir) {
            Ok(Some((meta, path, _))) => {
                (meta.last_log_id.map_or(0, |l| l.index), std::fs::metadata(path).map_or(0, |m| m.len()))
            }
            _ => (0, 0),
        };
        let inner = self.inner.lock();
        let at = inner.offsets.partition_point(|(i, _, _)| *i <= index);
        let from = inner.offsets.get(at).map_or(inner.end, |(_, offset, _)| *offset);
        (inner.end.saturating_sub(from), image)
    }
}

/// The log id of entry `index` where the log has it no more and the
/// database is there: a snapshot installed (the one being installed, or
/// the current one) whose purge was not recorded when the node stopped.
fn installed_at(dir: &Path, index: u64) -> std::io::Result<Option<LogId>> {
    let installing = read_kept::<Option<LogId>>(&dir.join(SNAPSHOT_INSTALLING))?.flatten();
    let current = current_snapshot(dir)?.and_then(|(meta, _, _)| meta.last_log_id);
    Ok([installing, current].into_iter().flatten().find(|l| l.index == index))
}

/// The current snapshot's metadata, image file and directory of parts.
///
/// Read again where the image named is not there: another snapshot is being
/// made the current one, and the image of the one before went between the
/// two looks. (Told that there was none, though the log was purged up to it,
/// the consensus of a leader about to send it to a member stopped for good:
/// the group had a voter less until the server was started again.)
fn current_snapshot(dir: &Path) -> std::io::Result<Option<(SnapshotMeta, PathBuf, PathBuf)>> {
    for _ in 0..20 {
        let Some((meta, name, parts)) = read_kept::<(SnapshotMeta, String, String)>(&dir.join(SNAPSHOT_META))? else {
            return Ok(None);
        };
        #[cfg(test)]
        tests::AS_SNAPSHOT_IS_READ.with(|h| h.borrow_mut().take()).into_iter().for_each(|f| f());
        let path = dir.join(name);
        if path.exists() {
            return Ok(Some((meta, path, dir.join(parts))));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Ok(None)
}

impl RaftStateMachine<TypeConfig> for StateMachine {
    type SnapshotData = SnapshotData;
    type SnapshotBuilder = SnapshotBuilder;

    async fn applied_state(&mut self) -> Result<(Option<LogId>, StoredMembership), std::io::Error> {
        let db = self.db()?;
        let applied = db.applied_lsn(self.group);
        let log_id = match applied {
            0 => None,
            _ => match self.log.log_id_at(applied)? {
                Some(id) => Some(id),
                None => installed_at(&self.log.dir, applied)?,
            },
        };
        self.log.applied(applied)?;
        Ok((log_id, self.log.stored_membership()?))
    }

    async fn apply<Strm>(&mut self, entries: Strm) -> Result<(), std::io::Error>
    where
        Strm: Stream<Item = Result<EntryResponder<TypeConfig>, std::io::Error>> + Unpin + Send,
    {
        let db = self.db()?;
        let group = self.group;
        // (The entries of one call, read from this node's log: taken
        // together, so that the database's work is one task off the
        // runtime's workers.)
        let entries: Vec<EntryResponder<TypeConfig>> = entries.try_collect().await?;
        let staged = self.log.staged.clone();
        let log = self.log.clone();
        // The database may block (fsync, waiting for the catalog): keep it
        // off the runtime's worker threads.
        tokio::task::spawn_blocking(move || -> Result<(), std::io::Error> {
            for (e, responder) in entries {
                let e = &e;
                let index = e.log_id.index;
                let r = match &e.payload {
                    EntryPayload::Normal(Cmd::Part(part)) => staged.apply(&db, group, index, part),
                    EntryPayload::Normal(cmd) => {
                        staged.expire(cmd.timestamp_us());
                        StateMachine::apply_one(&db, group, index, Some(cmd))
                    }
                    EntryPayload::Blank => StateMachine::apply_one(&db, group, index, None),
                    EntryPayload::Membership(m) => {
                        let stored = StoredMembership::new(Some(e.log_id), m.clone());
                        write_kept(&log.dir, MEMBERSHIP_FILE, &stored)?;
                        StateMachine::apply_one(&db, group, index, None)
                    }
                }?;
                // The entry is in the database, as durably as the database
                // keeps anything, with its position: its writer is answered
                // now, not when the entries after it are applied too.
                if let Some(responder) = responder {
                    responder.send(r);
                }
            }
            log.applied(db.applied_lsn(group))?;
            Ok(())
        })
        .await
        .map_err(io)?
    }

    async fn get_snapshot_builder(&mut self) -> Self::SnapshotBuilder {
        SnapshotBuilder {
            db: self.db.clone(),
            group: self.group,
            log: self.log.clone(),
            _working: self.working.clone(),
        }
    }

    async fn install_snapshot(&mut self, meta: &SnapshotMeta, snapshot: SnapshotData) -> Result<(), std::io::Error> {
        // Until the install is done, the log purges nothing for good (and
        // entries appended after the purge are not acknowledged).
        self.log.purging.lock().installing = true;
        struct Installing(LogStore, bool);
        impl Drop for Installing {
            fn drop(&mut self) {
                let mut purging = self.0.purging.lock();
                purging.installing = false;
                if !self.1 {
                    // (The group stops on the error: its runtime waits for
                    // the entries held to be told.)
                    purging.refuse_held("the snapshot's install did not finish");
                }
            }
        }
        impl Installing {
            fn done(&mut self) {
                self.1 = true;
            }
        }
        let mut installing = Installing(self.log.clone(), false);
        let db = self.db()?;
        let group = self.group;
        snapshot.sync_all().await?;
        let (received, parts) = snapshot
            .received()
            .map(|(data, parts)| (data.to_path_buf(), parts.to_path_buf()))
            .ok_or_else(|| io("a snapshot to install is one that was received"))?;
        drop(snapshot);
        let index = meta.last_log_id.map_or(0, |l| l.index);
        let dir = self.log.dir.clone();
        let meta = meta.clone();
        let staged = self.log.staged.clone();
        let saving = self.log.saving.clone();
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            // (No command is still coming where a snapshot was taken.)
            staged.wipe();
            // The snapshot's log id, for the database's position once it
            // has taken it and before the snapshot is the current one.
            write_kept(&dir, SNAPSHOT_INSTALLING, &meta.last_log_id)?;
            match group {
                None => {
                    db.install_catalog_image(index, std::io::BufReader::with_capacity(1 << 20, File::open(&received)?))
                }
                // (The parts received become run files.)
                Some(s) => db.install_shard_snapshot(s, index, &received, &parts),
            }
            .map_err(io)?;
            write_kept(&dir, MEMBERSHIP_FILE, &meta.last_membership)?;
            {
                let _saving = saving.lock();
                save_snapshot(&dir, &meta, &received, &parts)?;
            }
            let log = &installing.0;
            log.purging.lock().installing = false;
            log.applied(db.applied_lsn(group))?;
            installing.done();
            let _ = std::fs::remove_file(dir.join(SNAPSHOT_INSTALLING));
            Ok(())
        })
        .await
        .map_err(io)??;
        tracing::info!(group = ?self.group, index, "installed consensus snapshot");
        Ok(())
    }

    async fn get_current_snapshot(&mut self) -> Result<Option<Snapshot>, std::io::Error> {
        // (Again where another was made current as this one was opened.)
        let mut tries = 0;
        loop {
            let Some((meta, path, parts)) = current_snapshot(&self.log.dir)? else { return Ok(None) };
            match SnapshotData::open(&path, &parts) {
                Ok(data) => return Ok(Some(Snapshot { meta, snapshot: data })),
                Err(_) if tries < 3 && !path.exists() => tries += 1,
                Err(e) => return Err(e),
            }
        }
    }
}

pub struct SnapshotBuilder {
    db: Weak<Database>,
    group: Group,
    log: LogStore,
    /// See `StateMachine::working`.
    _working: Arc<()>,
}

impl RaftSnapshotBuilder<TypeConfig> for SnapshotBuilder {
    type SnapshotData = SnapshotData;

    async fn build_snapshot(&mut self) -> Result<Snapshot, std::io::Error> {
        let group = self.group;
        let building = self.log.dir.join(SNAPSHOT_BUILDING);
        let parts = new_parts(&self.log.dir);
        let index = loop {
            let db = self.db.upgrade().ok_or_else(|| io("database closed"))?;
            let (target, target_parts, staged) = (building.clone(), parts.clone(), self.log.staged.clone());
            let built = tokio::task::spawn_blocking(move || {
                // Not while a large command's pieces are still coming (see `Staged`).
                staged.if_none_open(db.applied_lsn(group), || -> saltydb_core::Result<u64> {
                    let Some(shard) = group else {
                        let w = std::io::BufWriter::with_capacity(1 << 20, File::create(&target)?);
                        let (index, mut w) = db.write_catalog_image(w)?;
                        w.flush()?;
                        w.get_ref().sync_all()?;
                        return Ok(index);
                    };
                    // A manifest, and other names of the shard's run files.
                    db.write_shard_snapshot(shard, &target, &target_parts)
                })
            })
            .await
            .map_err(io)?;
            match built {
                Some(index) => break index.map_err(io)?,
                None => tokio::time::sleep(std::time::Duration::from_millis(250)).await,
            }
        };
        let last_log_id = if index == 0 { None } else { self.log.log_id_at(index)? };
        let meta = SnapshotMeta { last_log_id, last_membership: self.log.stored_membership()? };
        // (Not over a later one installed meanwhile.)
        let (meta, path, parts) = {
            let _saving = self.log.saving.lock();
            save_built_snapshot(&self.log.dir, meta, &building, &parts)?
        };
        let data = SnapshotData::open(&path, &parts)?;
        Ok(Snapshot { meta, snapshot: data })
    }
}

impl LogStore {
    /// What a snapshot sent by the leader is received into: files (a
    /// snapshot can be as large as the shard), the manifest or image into
    /// one, each part into its own, all new for this transfer.
    pub fn receive_snapshot(&self) -> std::io::Result<SnapshotData> {
        let dir = &self.dir;
        let name = new_name();
        SnapshotData::receive(
            &dir.join(format!("{SNAPSHOT_RECEIVING}{name}")),
            &dir.join(format!("{PARTS_PREFIX}{name}")),
        )
    }

    /// Removes what a transfer was received into, unless it became the
    /// group's current snapshot (a transfer given up, or a snapshot the
    /// consensus did not install: this node had its entries already).
    pub fn discard_received(&self, data: &Path, parts: &Path) {
        let _saving = self.saving.lock();
        let _ = std::fs::remove_file(data);
        // (Not where the current one cannot be read: it may be these.)
        if current_snapshot(&self.dir).is_ok_and(|c| c.is_none_or(|(_, _, current)| current != parts)) {
            let _ = std::fs::remove_dir_all(parts);
        }
    }
}

/// Members of a group, keyed by consensus node id.
pub fn members(ids: &[NodeId]) -> BTreeMap<NodeId, BasicNode> {
    ids.iter().map(|id| (*id, BasicNode::default())).collect()
}

#[cfg(test)]
mod staged_tests;

#[cfg(test)]
mod log_tests;

#[cfg(test)]
mod size_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// The log's file work does not hold a worker of the consensus runtime:
    /// with every worker's task waiting for the disk, another task still
    /// runs (two groups syncing at once held both workers, and heartbeats,
    /// timers and votes waited: architecture A5).
    #[test]
    fn file_work_leaves_the_runtime_its_workers() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Arc::new(std::sync::Mutex::new(held));
        runtime.block_on(async {
            let (begun_tx, mut begun) = tokio::sync::mpsc::channel::<()>(2);
            let waiting: Vec<_> = (0..2)
                .map(|_| {
                    let (held, begun_tx) = (held.clone(), begun_tx.clone());
                    tokio::spawn(async move {
                        on_disk(|| {
                            let _ = begun_tx.try_send(());
                            // (The disk, slow: until the test lets go.)
                            let _ = held.lock().unwrap().recv_timeout(std::time::Duration::from_secs(20));
                        })
                    })
                })
                .collect();
            // (Told from this thread, which is no worker: both tasks wait
            // for the disk, then a task more is given to the runtime.)
            let limit = std::time::Duration::from_secs(5);
            let both = tokio::time::timeout(limit, async { (begun.recv().await, begun.recv().await) }).await.is_ok();
            // (By the clock: with no worker left the runtime's timers wait
            // too, and the task runs only once the disk lets go.)
            let asked = std::time::Instant::now();
            let beat = tokio::spawn(async { 7 }).await.unwrap();
            let took = asked.elapsed();
            drop(release);
            for w in waiting {
                w.await.unwrap();
            }
            assert!(both, "the tasks did not both reach the disk");
            assert!(beat == 7 && took < limit, "no worker left for a heartbeat: it took {took:?}");
        });
    }

    /// A vote on its way to a slow disk does not hold the log: what looks at
    /// the log meanwhile (its size, once a second) is not held up on a thread
    /// of the consensus runtime.
    #[test]
    fn a_vote_being_saved_does_not_hold_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        log.save_votes_after(std::time::Duration::from_millis(1500));
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).build().unwrap();
        let mut saving = log.clone();
        let saved = runtime.spawn(async move { saving.save_vote(&Vote::new(3, 1)).await });
        std::thread::sleep(std::time::Duration::from_millis(300));
        let began = std::time::Instant::now();
        log.since_snapshot();
        let took = began.elapsed();
        assert!(!saved.is_finished(), "the vote was saved already");
        assert!(took < std::time::Duration::from_millis(700), "held up for {took:?}");
        runtime.block_on(saved).unwrap().unwrap();
        assert!(log.vote_saved_in() >= std::time::Duration::from_millis(1500), "{:?}", log.vote_saved_in());
        assert_eq!(runtime.block_on(log.clone().read_vote()).unwrap(), Some(Vote::new(3, 1)));
    }

    /// A group's folder is marked with the version of what it keeps when it
    /// is first opened, and opens again with that mark; one with consensus
    /// that holds anything and no mark (the version before the mark), or
    /// another mark, is refused with the folder and both versions named,
    /// and left as it is.
    /// Transfers of a snapshot a stop cut short are removed as it opens.
    #[test]
    fn a_group_folder_of_another_format_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        assert_eq!(*append_told(&log, vec![entry(1, 1)]).lock(), vec![true]);
        drop(log);
        assert_eq!(std::fs::read_to_string(dir.path().join(FORMAT_FILE)).unwrap().trim(), FORMAT.to_string());
        std::fs::write(dir.path().join(format!("{SNAPSHOT_RECEIVING}cut")), b"half").unwrap();
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        assert_eq!(indexes(&log.read_range(0, 10).unwrap()), vec![(1, 1)]);
        assert!(!dir.path().join(format!("{SNAPSHOT_RECEIVING}cut")).exists(), "a cut transfer is removed");
        drop(log);
        let refused = |dir: &Path, was: &str| {
            let before = std::fs::read(dir.join(LOG_FILE)).unwrap();
            let e = LogStore::open(dir, SyncMode::Never).err().expect("a folder of another format is refused");
            let text = e.to_string();
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
            assert!(
                text.contains(&dir.display().to_string())
                    && text.contains(&format!("of format {was} "))
                    && text.contains(&format!("reads format {FORMAT}")),
                "{text}"
            );
            assert_eq!(std::fs::read(dir.join(LOG_FILE)).unwrap(), before, "the folder is left as it is");
        };
        // The version before the mark: state and no mark.
        std::fs::remove_file(dir.path().join(FORMAT_FILE)).unwrap();
        refused(dir.path(), "1");
        assert!(!dir.path().join(FORMAT_FILE).exists(), "a refused folder is not marked");
        // Another mark: the versions before this one's commands (the last
        // with the log this one made, frames as they are now), and a later one.
        for was in [4, 5, 6, FORMAT + 1] {
            std::fs::write(dir.path().join(FORMAT_FILE), format!("{was}\n")).unwrap();
            refused(dir.path(), &was.to_string());
        }
        // An unmarked folder that holds state is refused; one that holds
        // none (an empty log file, the mark's own write cut short by a
        // crash, a file the system put there) is taken and marked.
        let fresh = tempfile::tempdir().unwrap();
        std::fs::write(fresh.path().join(LOG_FILE), b"x").unwrap();
        refused(fresh.path(), "1");
        std::fs::write(fresh.path().join(LOG_FILE), b"").unwrap();
        std::fs::write(fresh.path().join(format!("{FORMAT_FILE}.tmp")), b"").unwrap();
        std::fs::write(fresh.path().join("desktop.ini"), b"[x]").unwrap();
        drop(LogStore::open(fresh.path(), SyncMode::Never).unwrap());
        assert!(fresh.path().join(FORMAT_FILE).exists());
    }

    fn entry(term: u64, index: u64) -> Entry {
        Entry {
            log_id: LogId::new(leader(term, 1), index),
            payload: EntryPayload::Normal(write_cmd(index, Vec::new())),
        }
    }

    fn indexes(v: &[Entry]) -> Vec<(u64, u64)> {
        v.iter().map(|e| (e.log_id.leader_id.term, e.log_id.index)).collect()
    }

    /// Entries appended to a log, acknowledged through `tell_when_kept`:
    /// what each acknowledgement was told, in order, as it is told.
    fn append_told(log: &LogStore, entries: Vec<Entry>) -> Arc<Mutex<Vec<bool>>> {
        let told = Arc::new(Mutex::new(Vec::new()));
        log.append_entries(entries).unwrap();
        let t = told.clone();
        log.tell_when_kept(Box::new(move |r| t.lock().push(r.is_ok())));
        told
    }

    /// A purge past what the state machine holds (the consensus library
    /// purges up to a snapshot as soon as it hands it over, while the
    /// install is under way) is not recorded until the state machine has
    /// it, and entries appended after it are not acknowledged until then.
    /// A node stopped before that starts with what its log had (the
    /// entries appended after the purge, behind a gap and never
    /// acknowledged, cut), and one stopped once the snapshot was current
    /// starts purged up to it.
    #[test]
    fn a_purge_waits_for_the_snapshot_being_installed() {
        let id = |index: u64| LogId::new(leader(1, 1), index);
        let recorded = |dir: &Path| read_kept::<LogId>(&dir.join(PURGED_FILE)).unwrap().map(|l| l.index);
        // A log of entries 1 to 5, applied up to 3 and purged there; a
        // snapshot of entry 19 being installed, the log purged up to it and
        // entries 20 and 21 appended.
        let stopped = |dir: &Path| {
            let log = LogStore::open(dir, SyncMode::Never).unwrap();
            assert_eq!(*append_told(&log, (1..=5).map(|i| entry(1, i)).collect()).lock(), vec![true]);
            log.applied(3).unwrap();
            log.purge_as_far_as_safe(id(3)).unwrap();
            assert_eq!(recorded(dir), Some(3), "a purge of what is applied is recorded at once");
            log.purging.lock().installing = true;
            log.purge_as_far_as_safe(id(19)).unwrap();
            assert_eq!(log.inner.lock().last_purged, Some(id(19)), "the log reads as purged");
            assert_eq!(recorded(dir), Some(3), "a purge past the state machine is not recorded");
            let told = append_told(&log, vec![entry(1, 20), entry(1, 21)]);
            assert!(told.lock().is_empty(), "entries after a purge not recorded are not acknowledged");
            (log, told)
        };
        // Stopped there: the entries never acknowledged are cut.
        let dir = tempfile::tempdir().unwrap();
        drop(stopped(dir.path()));
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        log.close_a_gap().unwrap();
        assert_eq!(indexes(&log.read_range(0, 100).unwrap()), vec![(1, 4), (1, 5)]);
        assert_eq!(log.inner.lock().last_log_id, Some(id(5)));
        assert_eq!(recorded(dir.path()), Some(3));
        // The install done: recorded, the entries after it acknowledged.
        let dir = tempfile::tempdir().unwrap();
        let (log, told) = stopped(dir.path());
        log.purging.lock().installing = false;
        log.applied(19).unwrap();
        assert_eq!(recorded(dir.path()), Some(19));
        assert_eq!(*told.lock(), vec![true]);
        drop(log);
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        log.close_a_gap().unwrap();
        assert_eq!(indexes(&log.read_range(0, 100).unwrap()), vec![(1, 20), (1, 21)]);
        // Stopped once the snapshot was the current one, before the purge
        // was recorded: purged up to it at the start, and the database's
        // position (entry 19) has its log id.
        let dir = tempfile::tempdir().unwrap();
        drop(stopped(dir.path()));
        let meta = SnapshotMeta { last_log_id: Some(id(19)), last_membership: StoredMembership::default() };
        let (data, parts) = (dir.path().join("received"), dir.path().join(format!("{PARTS_PREFIX}a")));
        std::fs::write(&data, "image").unwrap();
        std::fs::create_dir_all(&parts).unwrap();
        save_snapshot(dir.path(), &meta, &data, &parts).unwrap();
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        log.close_a_gap().unwrap();
        assert_eq!(indexes(&log.read_range(0, 100).unwrap()), vec![(1, 20), (1, 21)]);
        assert_eq!(recorded(dir.path()), Some(19));
        assert_eq!(installed_at(dir.path(), 19).unwrap(), Some(id(19)));
        assert_eq!(installed_at(dir.path(), 18).unwrap(), None);
    }

    /// Entries appended after a purge taken during a snapshot's install (a
    /// leader elected meanwhile appends after the snapshot) are
    /// acknowledged only once the purge is recorded, and every entry
    /// acknowledged is in the log at the next start: acknowledged entries
    /// make up a commit's quorum, and cut at a start a write told as
    /// committed could be lost at a failure more. Where the database has
    /// taken the snapshot but the install is not done (the snapshot not yet
    /// the current one), nothing is acknowledged yet; nor where the purge
    /// came before the install began. A group that stops tells the entries
    /// held that they are not kept.
    #[test]
    fn entries_acknowledged_after_a_snapshot_install_survive_a_restart() {
        let id = |index: u64| LogId::new(leader(1, 1), index);
        let dir = tempfile::tempdir().unwrap();
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        append_told(&log, (1..=5).map(|i| entry(1, i)).collect());
        log.applied(5).unwrap();
        // The purge before the install has begun (the library's order).
        log.purge_as_far_as_safe(id(19)).unwrap();
        let first = append_told(&log, vec![entry(2, 20)]);
        log.purging.lock().installing = true;
        let second = append_told(&log, vec![entry(2, 21), entry(2, 22)]);
        // The database has the snapshot; the install is not done.
        log.applied(19).unwrap();
        assert!(first.lock().is_empty() && second.lock().is_empty(), "acknowledged before the install was done");
        // Done.
        log.purging.lock().installing = false;
        log.applied(19).unwrap();
        assert_eq!((first.lock().clone(), second.lock().clone()), (vec![true], vec![true]));
        let after = append_told(&log, vec![entry(2, 23)]);
        assert_eq!(*after.lock(), vec![true], "entries after the install are acknowledged at once");
        drop(log);
        // Started again (and with no current snapshot: the purge was
        // recorded): every entry acknowledged is there.
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        log.close_a_gap().unwrap();
        assert_eq!(indexes(&log.read_range(0, 100).unwrap()), vec![(2, 20), (2, 21), (2, 22), (2, 23)]);
        assert_eq!(log.inner.lock().last_log_id, Some(LogId::new(leader(2, 1), 23)));
        // A purge past what is applied (no install) holds them too, until
        // the state machine has applied as far.
        let dir = tempfile::tempdir().unwrap();
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        append_told(&log, (1..=5).map(|i| entry(1, i)).collect());
        log.purge_as_far_as_safe(id(4)).unwrap();
        let held = append_told(&log, vec![entry(1, 6)]);
        assert!(held.lock().is_empty());
        assert!(log.holds_acks() && log.held_flag().load(Ordering::Acquire));
        log.applied(5).unwrap();
        assert_eq!(*held.lock(), vec![true]);
        assert!(!log.holds_acks() && !log.held_flag().load(Ordering::Acquire));
        // A group that stops refuses what it holds, and holds nothing more.
        log.purging.lock().installing = true;
        log.purge_as_far_as_safe(id(30)).unwrap();
        let held = append_told(&log, vec![entry(1, 31)]);
        assert!(log.holds_acks());
        log.stop();
        assert!(!log.holds_acks());
        assert_eq!(*held.lock(), vec![false]);
        assert_eq!(*append_told(&log, vec![entry(1, 32)]).lock(), vec![false]);
    }

    /// A log folder whose files were changed at random (the log, the vote,
    /// the purged index; `saltydb_core::garbled`, the same on every run)
    /// opens or is refused, and one that opens gives its entries or an
    /// error: nothing stops the node.
    #[test]
    fn a_log_of_damaged_files_opens_or_is_refused() {
        use saltydb_core::{CellValue, CellWrite, Op};
        let dir = tempfile::tempdir().unwrap();
        {
            let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
            for index in 1..=30u64 {
                let cells = (0..20u32)
                    .map(|i| CellWrite { coords: vec![i, 7], value: CellValue::Number(f64::from(i) + index as f64) })
                    .collect();
                log.append_entries([Entry {
                    log_id: LogId::new(leader(1, 1), index),
                    payload: EntryPayload::Normal(write_cmd(index, vec![Op::WriteCells { cube: "C".into(), cells }])),
                }])
                .unwrap();
            }
            let vote = Vote::new(3, 1);
            let mut buf = Vec::new();
            ciborium::into_writer(&vote, &mut buf).unwrap();
            write_atomic(dir.path(), VOTE_FILE, &buf).unwrap();
            let mut buf = Vec::new();
            ciborium::into_writer(&LogId::new(leader(1, 1), 4), &mut buf).unwrap();
            write_atomic(dir.path(), PURGED_FILE, &buf).unwrap();
        }
        let files: Vec<std::path::PathBuf> = {
            let mut files: Vec<_> =
                std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
            files.sort();
            files
        };
        assert!(files.len() >= 3, "{files:?}");
        let whole: Vec<Vec<u8>> = files.iter().map(|f| std::fs::read(f).unwrap()).collect();
        let (mut seed, mut opened) = (0x51A7_5EED_0000_0006u64, 0);
        for n in 0..600 {
            let copy = tempfile::tempdir().unwrap();
            for (i, (file, bytes)) in files.iter().zip(&whole).enumerate() {
                let bytes = if i == n % files.len() { saltydb_core::garbled(&mut seed, bytes) } else { bytes.clone() };
                std::fs::write(copy.path().join(file.file_name().unwrap()), bytes).unwrap();
            }
            if let Ok(log) = LogStore::open(copy.path(), SyncMode::Never) {
                opened += 1;
                let _ = log.read_range(1, 40);
            }
        }
        assert!(opened > 0 && opened < 600, "{opened} of 600 opened");
    }

    /// Frames that pass their length and checksum and are no entry: zeros
    /// at the end are cut away (a file grown and not written), zeros
    /// before whole entries refuse the log, and an entry that cannot be
    /// decoded refuses it naming the file and the place.
    #[test]
    fn frames_that_are_no_entries_are_cut_away_or_refused() {
        let blank = |index: u64| Entry { log_id: LogId::new(leader(1, 1), index), payload: EntryPayload::Blank };
        let written = |dir: &Path| -> Vec<u8> {
            let log = LogStore::open(dir, SyncMode::Never).unwrap();
            log.append_entries((1..=3).map(blank)).unwrap();
            drop(log);
            std::fs::read(dir.join(LOG_FILE)).unwrap()
        };
        let frame = |payload: &[u8]| {
            let mut f = (payload.len() as u32).to_le_bytes().to_vec();
            f.extend_from_slice(&crc32fast::hash(payload).to_le_bytes());
            f.extend_from_slice(payload);
            f
        };
        // Zeros at the end.
        let dir = tempfile::tempdir().unwrap();
        let whole = written(dir.path());
        let mut bytes = whole.clone();
        bytes.extend_from_slice(&[0; 40]);
        std::fs::write(dir.path().join(LOG_FILE), bytes).unwrap();
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        assert_eq!(log.inner.lock().last_log_id.map(|l| l.index), Some(3));
        drop(log);
        assert_eq!(std::fs::read(dir.path().join(LOG_FILE)).unwrap(), whole, "the zeros are cut away");
        // Zeros, then whole entries.
        let dir = tempfile::tempdir().unwrap();
        let whole = written(dir.path());
        let mut bytes = vec![0; 8];
        bytes.extend_from_slice(&whole);
        std::fs::write(dir.path().join(LOG_FILE), &bytes).unwrap();
        let why = LogStore::open(dir.path(), SyncMode::Never).err().expect("a log of zeros before entries opened");
        assert!(why.to_string().contains(LOG_FILE) && why.to_string().contains("offset 0"), "{why}");
        assert_eq!(std::fs::read(dir.path().join(LOG_FILE)).unwrap(), bytes, "the log is left as it is");
        // An entry that cannot be decoded.
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = written(dir.path());
        let at = bytes.len();
        bytes.extend_from_slice(&frame(&[0xff, 0x13, 0x37]));
        std::fs::write(dir.path().join(LOG_FILE), &bytes).unwrap();
        let why = LogStore::open(dir.path(), SyncMode::Never).err().expect("a log with an entry that is none opened");
        assert!(why.to_string().contains(LOG_FILE) && why.to_string().contains(&format!("offset {at}")), "{why}");
        assert_eq!(std::fs::read(dir.path().join(LOG_FILE)).unwrap(), bytes, "the log is left as it is");
    }

    /// A snapshot built on this node is not made current over a later one
    /// (one installed from the leader while it was being built): the later
    /// one stands with its image, and the built one is gone. One built at
    /// the same entry or a later one replaces it.
    #[test]
    fn a_snapshot_built_behind_the_current_one_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let at = |index: u64| SnapshotMeta {
            last_log_id: Some(LogId::new(leader(2, 1), index)),
            last_membership: StoredMembership::default(),
        };
        let image = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            path
        };
        let parts = |name: &str| {
            let path = dir.path().join(format!("{PARTS_PREFIX}{name}"));
            std::fs::create_dir_all(&path).unwrap();
            path
        };
        // Installed from the leader, at entry 18.
        save_snapshot(dir.path(), &at(18), &image("received", "installed"), &parts("a")).unwrap();
        // A build of entry 5 finishes afterwards.
        let (built, built_parts) = (image("building", "built behind"), parts("b"));
        let (meta, path, _) = save_built_snapshot(dir.path(), at(5), &built, &built_parts).unwrap();
        assert_eq!(meta.last_log_id.map(|l| l.index), Some(18));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "installed");
        let (current, current_path, _) = current_snapshot(dir.path()).unwrap().unwrap();
        assert_eq!((current.last_log_id.map(|l| l.index), current_path), (Some(18), path));
        assert!(!built.exists() && !built_parts.exists(), "the build left behind is still there");
        // A build of a later entry replaces it.
        let (meta, path, _) =
            save_built_snapshot(dir.path(), at(20), &image("building", "built ahead"), &parts("c")).unwrap();
        assert_eq!(meta.last_log_id.map(|l| l.index), Some(20));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "built ahead");
        assert_eq!(current_snapshot(dir.path()).unwrap().unwrap().0.last_log_id.map(|l| l.index), Some(20));
        // And so does one of the same entry (the first there is, too).
        let (meta, _, _) = save_built_snapshot(dir.path(), at(20), &image("building", "again"), &parts("d")).unwrap();
        assert_eq!(meta.last_log_id.map(|l| l.index), Some(20));
    }

    thread_local! {
        /// Run once as the current snapshot is read, between its metadata
        /// and its image.
        pub(super) static AS_SNAPSHOT_IS_READ: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    }

    /// A snapshot replaced by a later one while it is read is the later one,
    /// not none: the consensus of a leader that is told there is none stops.
    #[test]
    fn a_snapshot_replaced_as_it_is_read_is_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let save = |dir: &Path, index: u64| {
            let last_log_id = Some(LogId::new(leader(2, 1), index));
            let (image, parts) = (dir.join("building"), dir.join(format!("{PARTS_PREFIX}{index}")));
            std::fs::write(&image, index.to_string()).unwrap();
            std::fs::create_dir_all(&parts).unwrap();
            let meta = SnapshotMeta { last_log_id, last_membership: StoredMembership::default() };
            save_snapshot(dir, &meta, &image, &parts).unwrap();
        };
        save(dir.path(), 24);
        let folder = dir.path().to_path_buf();
        AS_SNAPSHOT_IS_READ.with(|h| *h.borrow_mut() = Some(Box::new(move || save(&folder, 29))));
        let (meta, path, _) = current_snapshot(dir.path()).unwrap().expect("the snapshot of entry 29");
        assert_eq!(meta.last_log_id.map(|l| l.index), Some(29));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "29");
    }

    /// A vote or a purged index that is kept and cannot be read stops the
    /// log from opening; neither file there, nothing is kept. (Either read
    /// as nothing kept before: a node could vote twice in a term.)
    #[test]
    fn a_vote_that_cannot_be_read_is_not_no_vote() {
        for name in [VOTE_FILE, PURGED_FILE] {
            let dir = tempfile::tempdir().unwrap();
            drop(LogStore::open(dir.path(), SyncMode::Never).unwrap());
            // (A folder of the file's name: what reading it gives is an
            // error that is not "no such file", on every system.)
            std::fs::create_dir(dir.path().join(name)).unwrap();
            let refused = LogStore::open(dir.path(), SyncMode::Never).err().expect("opened");
            assert!(refused.to_string().contains(name), "{refused}");
            std::fs::remove_dir(dir.path().join(name)).unwrap();
            // And one that is not what was written (cut short).
            std::fs::write(dir.path().join(name), [0x9f]).unwrap();
            assert!(LogStore::open(dir.path(), SyncMode::Never).is_err(), "{name}");
        }
    }

    /// The membership, the current snapshot's metadata and the log id of
    /// the snapshot being installed, kept and not readable, are refused as
    /// a vote is; not there, nothing is kept. (Read as nothing kept before:
    /// a membership the system could not read as no members, a damaged
    /// snapshot's metadata as no snapshot.)
    #[test]
    fn a_membership_or_snapshot_record_that_cannot_be_read_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        assert!(log.stored_membership().unwrap().log_id().is_none());
        assert!(current_snapshot(dir.path()).unwrap().is_none());
        assert_eq!(installed_at(dir.path(), 5).unwrap(), None);
        for name in [MEMBERSHIP_FILE, SNAPSHOT_META, SNAPSHOT_INSTALLING] {
            let path = dir.path().join(name);
            let read = || match name {
                MEMBERSHIP_FILE => log.stored_membership().map(drop),
                SNAPSHOT_META => current_snapshot(dir.path()).map(drop),
                _ => installed_at(dir.path(), 5).map(drop),
            };
            // (A folder of the file's name: an error that is not "no such
            // file", on every system.)
            std::fs::create_dir(&path).unwrap();
            let refused = read().err().unwrap_or_else(|| panic!("{name}: read"));
            assert!(refused.to_string().contains(name), "{refused}");
            std::fs::remove_dir(&path).unwrap();
            std::fs::write(&path, [0x9f]).unwrap();
            assert!(read().is_err(), "{name} cut short");
            std::fs::remove_file(&path).unwrap();
        }
    }

    /// Large entries leave the in-memory tail by their size, not their
    /// number; what is read is the same from memory and from the file.
    #[test]
    fn tail_is_bounded_by_bytes() {
        use saltydb_core::{CellValue, CellWrite, Op};
        let dir = tempfile::tempdir().unwrap();
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        let page = |index: u64| {
            let cells = (0..100_000u32)
                .map(|i| CellWrite { coords: vec![i, i / 3, 7], value: CellValue::Number(f64::from(i) + index as f64) })
                .collect();
            Entry {
                log_id: LogId::new(leader(1, 1), index),
                payload: EntryPayload::Normal(write_cmd(index, vec![Op::WriteCells { cube: "C".into(), cells }])),
            }
        };
        for i in 1..=60 {
            log.append_entries([page(i)]).unwrap();
        }
        let (held, bytes) = {
            let inner = log.inner.lock();
            (inner.tail.len(), inner.tail_bytes)
        };
        assert!(bytes <= TAIL_BYTES && (1..60).contains(&held), "{held} entries, {bytes} bytes");
        assert_eq!(bytes, log.inner.lock().tail.iter().map(|(_, n)| *n).sum::<u64>());
        // Entries before the tail come from the file, and are the same.
        let all = log.read_range(1, 61).unwrap();
        assert_eq!(indexes(&all), (1..=60).map(|i| (1, i)).collect::<Vec<_>>());
        let EntryPayload::Normal(first) = &all[0].payload else { panic!("payload") };
        let EntryPayload::Normal(want) = &page(1).payload else { panic!("payload") };
        assert_eq!(ops_of(first), ops_of(want));
        // One entry larger than the bound is kept all the same.
        let dir = tempfile::tempdir().unwrap();
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        let huge = Entry {
            log_id: LogId::new(leader(1, 1), 1),
            payload: EntryPayload::Normal(write_cmd(
                1,
                vec![Op::WriteCells {
                    cube: "C".into(),
                    cells: vec![CellWrite {
                        coords: vec![1],
                        value: CellValue::String("x".repeat(TAIL_BYTES as usize + 10)),
                    }],
                }],
            )),
        };
        log.append_entries([huge]).unwrap();
        assert_eq!(log.inner.lock().tail.len(), 1);
    }

    fn elements(dim: &str, range: std::ops::Range<u32>) -> Vec<Op> {
        range
            .map(|i| Op::AddElement {
                dimension: dim.into(),
                hierarchy: String::new(),
                name: format!("element number {i}"),
                element_type: saltydb_core::ElementType::Numeric,
            })
            .collect()
    }

    /// A large command cut into pieces is the command again when the
    /// pieces are put together; a small one is not cut.
    #[test]
    fn commands_are_cut_into_pieces_and_put_together() {
        let mut ops = vec![Op::CreateDimension { name: "Wide".into() }];
        ops.extend(elements("Wide", 0..5_000));
        let cmd = write_cmd(77, ops);
        let mut whole = Vec::new();
        ciborium::into_writer(&cmd, &mut whole).unwrap();
        let pieces = cmd.pieces(4_096).expect("larger than a piece");
        assert_eq!(pieces.len(), whole.len().div_ceil(4_096));
        let mut together = Vec::new();
        for (i, p) in pieces.iter().enumerate() {
            let part = part_of(p);
            assert_eq!((part.seq as usize, part.of as usize, part.timestamp_us), (i, pieces.len(), 77));
            assert_eq!(part.id, part_of(&pieces[0]).id);
            // An entry holds a piece as its bytes, not a number apiece.
            let mut entry = Vec::new();
            ciborium::into_writer(p, &mut entry).unwrap();
            assert!(
                entry.len() < part.bytes.0.len() + 128,
                "{} bytes for a piece of {}",
                entry.len(),
                part.bytes.0.len()
            );
            let back: Cmd = ciborium::from_reader(&entry[..]).unwrap();
            together.extend_from_slice(&part_of(&back).bytes.0);
        }
        assert!(together == whole);
        let back: Cmd = ciborium::from_reader(&together[..]).unwrap();
        assert_eq!(ops_of(&back), ops_of(&cmd));
        // Small commands, and pieces themselves, go as they are.
        assert!(write_cmd(1, elements("Wide", 0..10)).pieces(4_096).is_none());
        assert!(cmd.pieces(whole.len()).is_none());
        assert!(pieces[0].pieces(16).is_none());
        // Another command has another id.
        assert_ne!(part_of(&cmd.pieces(4_096).unwrap()[0]).id, part_of(&pieces[0]).id);
    }

    /// A large command's pieces are written out as they are taken: no more
    /// than one waits ahead of the one taken, and pieces given up stop the
    /// writing (peak memory #23: all of them were held while the first was
    /// proposed).
    #[test]
    fn pieces_are_written_out_as_they_are_taken() {
        let mut ops = vec![Op::CreateDimension { name: "Wide".into() }];
        ops.extend(elements("Wide", 0..20_000));
        let cmd = write_cmd(5, ops);
        let mut whole = Vec::new();
        ciborium::into_writer(&cmd, &mut whole).unwrap();
        let mut pieces = cmd.clone().into_pieces(4_096, ENTRY_BYTES).expect("larger than a piece");
        let of = pieces.of();
        assert!(of > 50 && of == whole.len().div_ceil(4_096));
        let first = pieces.next().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(pieces.rx.len() <= 1, "{} pieces written ahead", pieces.rx.len());
        let mut together = part_of(&first).bytes.0.clone();
        let mut seen = 1;
        for p in pieces.by_ref() {
            let part = part_of(&p);
            assert_eq!((part.seq as usize, part.of as usize), (seen, of));
            together.extend_from_slice(&part.bytes.0);
            seen += 1;
        }
        assert!(seen == of && together == whole);
        // Given up after one: the rest are not written.
        let mut pieces = cmd.into_pieces(4_096, ENTRY_BYTES).expect("larger than a piece");
        pieces.next().unwrap();
        drop(pieces);
    }

    /// Reads served from the in-memory tail match the file after appends,
    /// truncation and purging, and reads before the tail fall back to it.
    #[test]
    fn tail_matches_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        let n = TAIL_ENTRIES as u64 + 100;
        log.append_entries((1..=n).map(|i| entry(1, i))).unwrap();
        let all = log.read_range(1, n + 1).unwrap();
        assert_eq!(all.len() as u64, n);
        assert_eq!(indexes(&log.read_range(n - 5, n + 10).unwrap()), (n - 5..=n).map(|i| (1, i)).collect::<Vec<_>>());
        // Truncate the last 10 and append them again with a new term.
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        // (The entries after entry n - 10 go.)
        rt.block_on(log.truncate_after(Some(LogId::new(leader(1, 1), n - 10)))).unwrap();
        assert_eq!(log.read_range(n - 12, n + 1).unwrap().len(), 3);
        log.append_entries((n - 9..=n).map(|i| entry(2, i))).unwrap();
        let after = log.read_range(n - 12, n + 1).unwrap();
        assert_eq!(indexes(&after)[2..4], [(1, n - 10), (2, n - 9)]);
        // The same entries reopened from the file.
        let reopened = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        assert_eq!(indexes(&reopened.read_range(n - 12, n + 1).unwrap()), indexes(&after));
        assert_eq!(indexes(&reopened.read_range(1, 4).unwrap()), indexes(&log.read_range(1, 4).unwrap()));
        drop(reopened);
        // Purging drops entries from both.
        log.purge_upto(LogId::new(leader(2, 1), n - 5)).unwrap();
        assert_eq!(indexes(&log.read_range(1, n + 1).unwrap()), (n - 4..=n).map(|i| (2, i)).collect::<Vec<_>>());
    }
    /// A write's `Option` fields are written when they are `None` too,
    /// and a write without one is refused (`saltydb_core::stored`).
    #[test]
    fn a_command_without_an_option_field_is_refused() {
        let change = Change { timestamp_us: 1, ops: Vec::new(), shard: None, user: None };
        let ciborium::Value::Map(whole) = ciborium::Value::serialized(&change).unwrap() else { panic!("a map") };
        for field in ["shard", "user"] {
            let mut left = whole.clone();
            left.retain(|(k, _)| k.as_text() != Some(field));
            assert_eq!(left.len() + 1, whole.len(), "{field} is written");
            let mut bytes = Vec::new();
            ciborium::into_writer(&ciborium::Value::Map(left), &mut bytes).unwrap();
            assert!(ciborium::from_reader::<Change, _>(&bytes[..]).is_err(), "read without {field}");
        }
    }
}
