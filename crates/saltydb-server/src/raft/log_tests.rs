//! Tests of the consensus log's file in each of its states (empty, one
//! entry, many, cut short, damaged, cut back and appended to, purged, of
//! another format), and what opening one costs.

use super::*;
use saltydb_core::{CellValue, CellWrite, Op};
use std::time::{Duration, Instant};

fn cmd(timestamp_us: u64, ops: Vec<Op>) -> Cmd {
    Cmd::Write(Change { timestamp_us, ops, shard: None, user: None })
}

/// The write of one cell by a user, as a shard group logs it.
fn one_change(index: u64) -> Change {
    let i = index as u32;
    Change {
        timestamp_us: 1_766_000_000_000_000 + index,
        ops: vec![Op::WriteCells {
            cube: "Sales".into(),
            cells: vec![CellWrite {
                coords: vec![i % 5_000, i % 366, i % 40, 3],
                value: CellValue::Number(f64::from(i) * 0.25),
            }],
        }],
        shard: Some(ShardWrite {
            catalog_lsn: 4_000 + index / 100,
            incarnations: vec![("Sales".into(), 1_766_000_000_000_000)],
        }),
        user: Some("ann".into()),
    }
}

fn one_cell(index: u64) -> Cmd {
    Cmd::Write(one_change(index))
}

fn at(term: u64, index: u64, payload: Cmd) -> Entry {
    Entry { log_id: LogId::new(leader(term, 1), index), payload: EntryPayload::Normal(payload) }
}

/// Entries of every kind by turns: blank, a membership, a write, a piece.
fn mixed(term: u64, index: u64) -> Entry {
    let payload = match index % 4 {
        0 => EntryPayload::Blank,
        1 => EntryPayload::Membership(openraft::Membership::new_with_defaults(
            vec![[1, 2, 3].into_iter().collect()],
            [1, 2, 3],
        )),
        2 => EntryPayload::Normal(one_cell(index)),
        _ => EntryPayload::Normal(Cmd::Part(Part {
            id: index,
            timestamp_us: 9,
            seq: 0,
            of: 2,
            bytes: Bytes((0..300 + index).map(|i| i as u8).collect()),
        })),
    };
    Entry { log_id: LogId::new(leader(term, 1 + index % 3), index), payload }
}

/// An entry as CBOR, id and all: what two equal entries have the same.
fn written(e: &Entry) -> Vec<u8> {
    let mut b = Vec::new();
    ciborium::into_writer(e, &mut b).unwrap();
    b
}

fn same(found: &[Entry], want: &[Entry]) {
    assert_eq!(found.len(), want.len());
    for (f, w) in found.iter().zip(want) {
        assert_eq!(f.log_id, w.log_id);
        assert!(written(f) == written(w), "entry {} is not what was appended", w.log_id.index);
    }
}

fn open(dir: &Path) -> LogStore {
    LogStore::open(dir, SyncMode::Never).unwrap()
}

/// A frame of the log file around `content`.
fn frame(content: &[u8]) -> Vec<u8> {
    let mut f = (content.len() as u32).to_le_bytes().to_vec();
    f.extend_from_slice(&crc32fast::hash(content).to_le_bytes());
    f.extend_from_slice(content);
    f
}

/// (offset, length) of each frame of a log file's bytes.
fn frames(bytes: &[u8]) -> Vec<(usize, usize)> {
    let (mut at, mut out) = (0, Vec::new());
    while at + 8 <= bytes.len() {
        let n = 8 + u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        out.push((at, n));
        at += n;
    }
    assert_eq!(at, bytes.len());
    out
}

fn state(log: &LogStore) -> (Vec<u64>, u64, Option<LogId>, Option<LogId>) {
    let inner = log.inner.lock();
    (inner.offsets.iter().map(|o| o.0).collect(), inner.end, inner.last_log_id, inner.last_purged)
}

fn truncate_after(log: &mut LogStore, id: Option<LogId>) {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    rt.block_on(RaftLogStorage::truncate_after(log, id)).unwrap();
}

/// A log with no entry: a new folder, one opened again, and one whose
/// file is there and empty. Nothing is read from it, and it takes entries.
#[test]
fn an_empty_log_opens_and_takes_entries() {
    let dir = tempfile::tempdir().unwrap();
    for round in 0..3 {
        let log = open(dir.path());
        assert_eq!(state(&log), (Vec::new(), 0, None, None), "round {round}");
        assert!(log.is_empty());
        assert!(log.read_range(0, u64::MAX).unwrap().is_empty());
        assert_eq!(log.log_id_at(0).unwrap(), None);
        assert_eq!(log.log_id_at(1).unwrap(), None);
        drop(log);
        assert_eq!(std::fs::metadata(dir.path().join(LOG_FILE)).unwrap().len(), 0);
    }
    let log = open(dir.path());
    log.append_entries([mixed(1, 1)]).unwrap();
    assert!(!log.is_empty());
    drop(log);
    same(&open(dir.path()).read_range(0, 10).unwrap(), &[mixed(1, 1)]);
}

/// One entry, byte by byte: the frame is its length, the checksum of the
/// rest, the entry's index, term and leading node (low byte first), and
/// the payload as CBOR, in which the log id is not written again. It is
/// read back as it was appended, a cell of -0.0 included, from the tail
/// in memory and from the file of a log opened again.
#[test]
fn one_entry_is_a_frame_of_its_id_and_its_payload() {
    let dir = tempfile::tempdir().unwrap();
    let mut entry = at(0x0102_0304_0506_0708, 0x1112_1314_1516_1718, one_cell(5));
    entry.log_id.leader_id.node_id = 0x2122_2324_2526_2728;
    let EntryPayload::Normal(Cmd::Write(c)) = &mut entry.payload else { panic!("a write") };
    let Op::WriteCells { cells, .. } = &mut c.ops[0] else { panic!("a write") };
    cells[0].value = CellValue::Number(-0.0);
    let log = open(dir.path());
    log.append_entries([entry.clone()]).unwrap();
    let bytes = std::fs::read(dir.path().join(LOG_FILE)).unwrap();
    let mut payload = Vec::new();
    ciborium::into_writer(&entry.payload, &mut payload).unwrap();
    assert_eq!(bytes.len(), 8 + ID_BYTES + payload.len());
    assert_eq!(bytes[..4], ((ID_BYTES + payload.len()) as u32).to_le_bytes());
    assert_eq!(bytes[4..8], crc32fast::hash(&bytes[8..]).to_le_bytes());
    assert_eq!(bytes[8..16], [0x18, 0x17, 0x16, 0x15, 0x14, 0x13, 0x12, 0x11], "the index");
    assert_eq!(bytes[16..24], [0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01], "the term");
    assert_eq!(bytes[24..32], [0x28, 0x27, 0x26, 0x25, 0x24, 0x23, 0x22, 0x21], "the node");
    assert!(bytes[32..] == payload[..], "the payload, without the log id");
    assert!(payload.len() + 30 < written(&entry).len(), "the id is not written twice");
    for from in ["memory", "the file"] {
        let log = open(dir.path());
        if from == "memory" {
            log.append_entries([at(0x0102_0304_0506_0708, 0x1112_1314_1516_1719, one_cell(6))]).unwrap();
            assert_eq!(log.inner.lock().tail.len(), 1);
        }
        let found = log.read_range(0x1112_1314_1516_1718, 0x1112_1314_1516_1719).unwrap();
        same(&found, std::slice::from_ref(&entry));
        let EntryPayload::Normal(Cmd::Write(c)) = &found[0].payload else { panic!("a write") };
        let Op::WriteCells { cells, .. } = &c.ops[0] else { panic!("a write") };
        let CellValue::Number(v) = cells[0].value else { panic!("a number") };
        assert_eq!(v.to_bits(), (-0.0f64).to_bits(), "from {from}");
        assert_eq!(log.log_id_at(entry.log_id.index).unwrap(), Some(entry.log_id), "from {from}");
        assert_eq!(state(&log).2.map(|l| l.index), Some(0x1112_1314_1516_1718 + u64::from(from == "memory")));
        if from == "memory" {
            truncate_after(&mut log.clone(), Some(entry.log_id));
        }
    }
}

/// Many entries of every kind, over several terms and leaders, some
/// larger than the reader's buffer: a log opened again has each at its
/// index with its id, the last one's as the log's last, and the same
/// offsets as the log that wrote them.
#[test]
fn many_entries_are_found_again_by_their_ids() {
    let dir = tempfile::tempdir().unwrap();
    let term = |i: u64| 1 + i / 700;
    let entry = |i: u64| {
        let mut e = mixed(term(i), i);
        if i.is_multiple_of(997) {
            let EntryPayload::Normal(c) = &mut e.payload else { return e };
            if let Cmd::Part(p) = c {
                p.bytes = Bytes((0..PART_BYTES).map(|k| (k * 31 + i as usize) as u8).collect());
            }
        }
        e
    };
    // (997 * 3 = 2991 is a piece: one of the large ones.)
    const N: u64 = 5_000;
    let all: Vec<Entry> = (1..=N).map(entry).collect();
    let log = open(dir.path());
    for chunk in all.chunks(333) {
        log.append_entries(chunk.to_vec()).unwrap();
    }
    let wrote = (state(&log), log.inner.lock().offsets.clone());
    drop(log);
    let log = open(dir.path());
    assert_eq!((state(&log), log.inner.lock().offsets.clone()), wrote);
    assert_eq!(wrote.0 .0, (1..=N).collect::<Vec<_>>());
    assert_eq!(wrote.0 .2, Some(all[N as usize - 1].log_id));
    assert!(log.inner.lock().tail.is_empty(), "nothing is decoded into memory at the start");
    same(&log.read_range(0, u64::MAX).unwrap(), &all);
    same(&log.read_range(2_990, 2_993).unwrap(), &all[2_989..2_992]);
    for e in &all {
        assert_eq!(log.log_id_at(e.log_id.index).unwrap(), Some(e.log_id));
    }
    assert_eq!(log.log_id_at(0).unwrap(), None);
    assert_eq!(log.log_id_at(N + 1).unwrap(), None);
}

/// Opening a log decodes no entry but its last: frames before it that
/// are whole by their checksum and hold an id and no entry after it
/// (bytes that are no CBOR, or none at all) are indexed by their ids.
/// Reading one is refused with the file and the place; its id, and the
/// entries around it, are read.
#[test]
fn an_entry_that_cannot_be_decoded_is_refused_where_it_is_read() {
    for junk in [&b"\xff\x13\x37 no entry"[..], &[]] {
        let dir = tempfile::tempdir().unwrap();
        let log = open(dir.path());
        log.append_entries([mixed(1, 1)]).unwrap();
        drop(log);
        let path = dir.path().join(LOG_FILE);
        let mut bytes = std::fs::read(&path).unwrap();
        let bad_at = bytes.len();
        let id = LogId::new(leader(2, 3), 2);
        bytes.extend_from_slice(&frame(&[&id_bytes(&id)[..], junk].concat()));
        bytes.extend_from_slice(&frame(&content(2, 3)));
        std::fs::write(&path, &bytes).unwrap();
        let whole = std::fs::read(&path).unwrap();
        let log = open(dir.path());
        assert_eq!(state(&log).0, vec![1, 2, 3]);
        assert_eq!(log.log_id_at(2).unwrap(), Some(id));
        same(&log.read_range(1, 2).unwrap(), &[mixed(1, 1)]);
        same(&log.read_range(3, 4).unwrap(), &[mixed(2, 3)]);
        for (from, to) in [(2, 3), (1, 4), (0, u64::MAX)] {
            let why = log.read_range(from, to).expect_err("an entry that is none was read");
            let text = why.to_string();
            assert_eq!(why.kind(), std::io::ErrorKind::InvalidData);
            assert!(text.contains(LOG_FILE) && text.contains(&format!("offset {bad_at} ")), "{text}");
        }
        assert!(std::fs::read(&path).unwrap() == whole, "the log is left as it is");
    }
}

/// An entry read from the file is checked against its checksum: bytes
/// that changed after the log was opened are refused with the place, in
/// the id and in the payload alike, and the entries before them are read.
#[test]
fn an_entry_changed_after_the_log_was_opened_is_refused_where_it_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let all: Vec<Entry> = (1..=6).map(|i| mixed(1, i)).collect();
    open(dir.path()).append_entries(all.clone()).unwrap();
    let path = dir.path().join(LOG_FILE);
    let bytes = std::fs::read(&path).unwrap();
    let (at, len) = frames(&bytes)[3];
    for changed in [at + 8, at + 8 + ID_BYTES, at + len - 1] {
        std::fs::write(&path, &bytes).unwrap();
        let log = open(dir.path());
        let mut now = bytes.clone();
        now[changed] ^= 0x01;
        std::fs::write(&path, &now).unwrap();
        same(&log.read_range(1, 4).unwrap(), &all[..3]);
        let why = log.read_range(1, 7).expect_err("a changed entry was read").to_string();
        assert!(why.contains(&format!("offset {at} ")) && why.contains("checksum"), "{why}");
    }
}

/// A log cut short at every byte of its last entries (in a frame's length
/// and checksum, in the id, in the payload): it opens with the whole
/// entries before the cut, the file is cut back to where they end, and
/// the entries appended after that are found by a log opened again.
#[test]
fn a_log_cut_short_anywhere_opens_with_its_whole_entries() {
    let dir = tempfile::tempdir().unwrap();
    let all: Vec<Entry> = (1..=5).map(|i| mixed(1, i)).collect();
    open(dir.path()).append_entries(all.clone()).unwrap();
    let path = dir.path().join(LOG_FILE);
    let bytes = std::fs::read(&path).unwrap();
    let frames = frames(&bytes);
    assert_eq!(frames.len(), 5);
    let (from, _) = frames[2];
    let mut in_header = 0;
    for len in from..=bytes.len() {
        std::fs::write(&path, &bytes[..len]).unwrap();
        let whole = frames.iter().filter(|(at, n)| at + n <= len).count();
        let end = frames.get(whole).map_or(bytes.len(), |f| f.0);
        in_header += usize::from(len > end && len < end + 8 + ID_BYTES);
        let log = open(dir.path());
        let ids: Vec<u64> = (1..=whole as u64).collect();
        assert_eq!(state(&log), (ids, end as u64, Some(all[whole - 1].log_id), None), "cut at {len}");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), end as u64, "cut at {len}");
        if len % 7 == 0 || len == end + 1 {
            let next = whole as u64 + 1;
            log.append_entries([mixed(2, next), mixed(2, next + 1)]).unwrap();
            drop(log);
            let log = open(dir.path());
            let mut want = all[..whole].to_vec();
            want.extend([mixed(2, next), mixed(2, next + 1)]);
            same(&log.read_range(0, u64::MAX).unwrap(), &want);
            assert_eq!(state(&log).2, Some(want[whole + 1].log_id));
        }
    }
    assert_eq!(in_header, 3 * (8 + ID_BYTES - 1), "cuts inside a frame's length, checksum and id");
}

/// One byte changed in a frame's length, checksum or id, or in its
/// payload: in the last entry it is a write cut short (cut away, the
/// entries before it kept), in an entry before whole ones the log is
/// refused with the place and left as it is.
#[test]
fn a_changed_byte_cuts_the_last_entry_away_and_refuses_the_log_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let all: Vec<Entry> = (1..=4).map(|i| mixed(1, i)).collect();
    open(dir.path()).append_entries(all.clone()).unwrap();
    let path = dir.path().join(LOG_FILE);
    let bytes = std::fs::read(&path).unwrap();
    let frames = frames(&bytes);
    let mut tried = 0;
    for (k, &(at, len)) in frames.iter().enumerate() {
        // (Every byte before the payload, and three of the payload.)
        let places = (at..at + 8 + ID_BYTES).chain([at + 8 + ID_BYTES, at + (8 + ID_BYTES + len) / 2, at + len - 1]);
        for place in places {
            for mask in [0x01u8, 0x80, 0xff] {
                let mut now = bytes.clone();
                now[place] ^= mask;
                std::fs::write(&path, &now).unwrap();
                tried += 1;
                let opened = LogStore::open(dir.path(), SyncMode::Never);
                if k + 1 == frames.len() {
                    let log = opened.unwrap_or_else(|e| panic!("byte {place} of the last entry: {e}"));
                    assert_eq!(state(&log), (vec![1, 2, 3], at as u64, Some(all[2].log_id), None), "byte {place}");
                    same(&log.read_range(0, 9).unwrap(), &all[..3]);
                    assert_eq!(std::fs::metadata(&path).unwrap().len(), at as u64);
                } else {
                    let why = opened.err().unwrap_or_else(|| panic!("byte {place} of entry {} changed", k + 1));
                    let text = why.to_string();
                    assert!(
                        text.contains(&format!("offset {at}")) && text.contains("whole entries after it"),
                        "{text}"
                    );
                    assert!(std::fs::read(&path).unwrap() == now, "the log is left as it is");
                }
            }
        }
    }
    assert_eq!(tried, 4 * (8 + ID_BYTES + 3) * 3);
}

/// Frames whole by their checksum whose ids are not a log's: one shorter
/// than an id (by a byte, too), and an index that is not after the one
/// before it (the same again, or an earlier one). The log is refused with
/// the file and the place and left as it is. An index further on is a gap
/// (a purge that was not recorded), and opens.
#[test]
fn a_frame_whose_id_is_no_logs_is_refused() {
    let content = |term: u64, index: u64| {
        let mut c = id_bytes(&LogId::new(leader(term, 1), index)).to_vec();
        ciborium::into_writer(&mixed(term, index).payload, &mut c).unwrap();
        c
    };
    let cases: [(&str, Vec<u8>, &str); 4] = [
        ("shorter than an id", vec![7; ID_BYTES - 1], "holds no entry"),
        ("one byte", vec![1], "holds no entry"),
        ("the index before again", content(1, 3), "entry 3 follows entry 3"),
        ("an earlier index", content(2, 2), "entry 2 follows entry 3"),
    ];
    for (what, bad, says) in cases {
        let dir = tempfile::tempdir().unwrap();
        open(dir.path()).append_entries((1..=3).map(|i| mixed(1, i))).unwrap();
        let path = dir.path().join(LOG_FILE);
        let mut bytes = std::fs::read(&path).unwrap();
        let at = bytes.len();
        bytes.extend_from_slice(&frame(&bad));
        bytes.extend_from_slice(&frame(&content(2, 9)));
        std::fs::write(&path, &bytes).unwrap();
        let why = LogStore::open(dir.path(), SyncMode::Never).err().unwrap_or_else(|| panic!("{what}: opened"));
        let text = why.to_string();
        assert_eq!(why.kind(), std::io::ErrorKind::InvalidData, "{what}");
        assert!(text.contains(LOG_FILE) && text.contains(&format!("offset {at} ")) && text.contains(says), "{text}");
        assert!(std::fs::read(&path).unwrap() == bytes, "{what}: the log is left as it is");
    }
    // (What follows a damaged entry is whole by the same rule.)
    assert!(entry_of(&[7; ID_BYTES - 1]).is_err() && entry_of(&[]).is_err());
    assert!(entry_of(&content(2, 9)).is_ok() && entry_of(&content(2, 9)[..ID_BYTES]).is_err());
    let dir = tempfile::tempdir().unwrap();
    open(dir.path()).append_entries((1..=3).map(|i| mixed(1, i))).unwrap();
    let path = dir.path().join(LOG_FILE);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend_from_slice(&frame(&content(2, 9)));
    std::fs::write(&path, &bytes).unwrap();
    let log = open(dir.path());
    assert_eq!(state(&log).0, vec![1, 2, 3, 9]);
    assert_eq!(state(&log).2, Some(LogId::new(leader(2, 1), 9)));
}

/// What follows a damaged entry makes the damage the log's middle only if
/// it is an entry: after a frame whose checksum fails, a frame whole by its
/// checksum that holds an id and no entry is part of the tail cut away (a
/// write cut short leaves what it will), and one that is an entry refuses
/// the log.
#[test]
fn what_follows_a_damaged_entry_counts_only_if_it_is_an_entry() {
    let dir = tempfile::tempdir().unwrap();
    open(dir.path()).append_entries((1..=3).map(|i| mixed(1, i))).unwrap();
    let path = dir.path().join(LOG_FILE);
    let whole = std::fs::read(&path).unwrap();
    let mut damaged = frame(&written(&mixed(1, 4)));
    damaged[5] ^= 0x10;
    let id = id_bytes(&LogId::new(leader(1, 1), 5));
    let no_entry = frame(&[&id[..], b"\xff\x13\x37 no entry at all"].concat());
    std::fs::write(&path, [&whole[..], &damaged, &no_entry].concat()).unwrap();
    let log = open(dir.path());
    assert_eq!(state(&log), (vec![1, 2, 3], whole.len() as u64, Some(mixed(1, 3).log_id), None));
    drop(log);
    assert!(std::fs::read(&path).unwrap() == whole, "the tail is cut away");
    let mut content = id.to_vec();
    ciborium::into_writer(&mixed(1, 5).payload, &mut content).unwrap();
    let bytes = [&whole[..], &damaged, &no_entry, &frame(&content)].concat();
    std::fs::write(&path, &bytes).unwrap();
    let why = LogStore::open(dir.path(), SyncMode::Never).err().expect("a log damaged in its middle opened");
    let text = why.to_string();
    let later = whole.len() + damaged.len() + no_entry.len();
    assert!(
        text.contains(&format!("offset {}", whole.len())) && text.contains(&format!("from offset {later}")),
        "{text}"
    );
    assert!(std::fs::read(&path).unwrap() == bytes, "the log is left as it is");
}

/// A log cut back after a conflict and appended to: the entries after the
/// cut are gone from the file and from memory, the last id is the kept
/// entry's (read from its frame), the entries of the new term follow, and
/// a log opened again holds the same. Cut back to nothing, to its last
/// entry (nothing to cut) and past it.
#[test]
fn a_log_cut_back_and_appended_to_holds_the_new_entries() {
    for reopened_first in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut log = open(dir.path());
        log.append_entries((1..=40).map(|i| mixed(1, i))).unwrap();
        let ends: Vec<u64> = {
            let inner = log.inner.lock();
            inner.offsets.iter().map(|o| o.1 + o.2).collect()
        };
        if reopened_first {
            // (Nothing in memory: the kept entry's id comes from the file.)
            log = open(dir.path());
        }
        let mut want: Vec<Entry> = (1..=40).map(|i| mixed(1, i)).collect();
        let check = |log: &LogStore, want: &[Entry], end: u64| {
            let ids: Vec<u64> = want.iter().map(|e| e.log_id.index).collect();
            assert_eq!(state(log), (ids, end, want.last().map(|e| e.log_id), None));
            same(&log.read_range(0, u64::MAX).unwrap(), want);
            assert_eq!(std::fs::metadata(dir.path().join(LOG_FILE)).unwrap().len(), end);
            let again = open(dir.path());
            assert_eq!(state(&again), state(log));
            same(&again.read_range(0, u64::MAX).unwrap(), want);
        };
        // Past the end and at the last entry: nothing goes.
        truncate_after(&mut log, Some(mixed(1, 41).log_id));
        truncate_after(&mut log, Some(mixed(1, 40).log_id));
        check(&log, &want, ends[39]);
        // After entry 25 (a piece: `25 % 4 == 1` is a membership, 27 a piece).
        truncate_after(&mut log, Some(mixed(1, 27).log_id));
        want.truncate(27);
        check(&log, &want, ends[26]);
        let new: Vec<Entry> = (28..=33).map(|i| mixed(2, i)).collect();
        log.append_entries(new.clone()).unwrap();
        want.extend(new);
        let end = log.inner.lock().end;
        assert!(end > ends[26]);
        check(&log, &want, end);
        // Again, into the entries of the new term, and once more appended.
        truncate_after(&mut log, Some(mixed(2, 28).log_id));
        want.truncate(28);
        log.append_entries([mixed(3, 29)]).unwrap();
        want.push(mixed(3, 29));
        let end = log.inner.lock().end;
        check(&log, &want, end);
        // Everything goes.
        truncate_after(&mut log, None);
        check(&log, &[], 0);
        log.append_entries([mixed(4, 1)]).unwrap();
        let end = log.inner.lock().end;
        check(&log, &[mixed(4, 1)], end);
    }
}

/// A log purged up to an entry: the entries after it start the file, the
/// purged id is kept and is the id at its index, and a log opened again
/// holds the same. Purged up to its last entry and past it the file is
/// empty and the log's last id is the purged one; entries appended after
/// that are found again.
#[test]
fn a_purged_log_starts_after_what_was_purged() {
    for reopened_first in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut log = open(dir.path());
        let all: Vec<Entry> = (1..=30).map(|i| mixed(1 + i / 12, i)).collect();
        log.append_entries(all.clone()).unwrap();
        let (offsets, end) = {
            let inner = log.inner.lock();
            (inner.offsets.clone(), inner.end)
        };
        if reopened_first {
            log = open(dir.path());
        }
        let check = |log: &LogStore, want: &[Entry], end: u64, purged: LogId| {
            let ids: Vec<u64> = want.iter().map(|e| e.log_id.index).collect();
            let last = want.last().map_or(purged, |e| e.log_id);
            assert_eq!(state(log), (ids, end, Some(last), Some(purged)));
            same(&log.read_range(0, u64::MAX).unwrap(), want);
            assert_eq!(log.log_id_at(purged.index).unwrap(), Some(purged));
            assert_eq!(log.log_id_at(purged.index.saturating_sub(1)).unwrap(), None);
            assert_eq!(std::fs::metadata(dir.path().join(LOG_FILE)).unwrap().len(), end);
            let again = open(dir.path());
            assert_eq!(state(&again), state(log));
            assert_eq!(again.inner.lock().offsets, log.inner.lock().offsets);
            same(&again.read_range(0, u64::MAX).unwrap(), want);
        };
        log.purge_upto(all[0].log_id).unwrap();
        check(&log, &all[1..], end - offsets[1].1, all[0].log_id);
        log.purge_upto(all[16].log_id).unwrap();
        check(&log, &all[17..], end - offsets[17].1, all[16].log_id);
        assert_eq!(log.inner.lock().offsets[0], (18, 0, offsets[17].2));
        // Entries appended to a purged log, and a purge into them.
        log.append_entries([mixed(4, 31), mixed(4, 32)]).unwrap();
        let mut want = all[17..].to_vec();
        want.extend([mixed(4, 31), mixed(4, 32)]);
        let end = log.inner.lock().end;
        check(&log, &want, end, all[16].log_id);
        // Up to the last entry, and past it.
        log.purge_upto(mixed(4, 32).log_id).unwrap();
        check(&log, &[], 0, mixed(4, 32).log_id);
        log.purge_upto(mixed(5, 50).log_id).unwrap();
        check(&log, &[], 0, mixed(5, 50).log_id);
        log.append_entries([mixed(5, 51)]).unwrap();
        let end = log.inner.lock().end;
        check(&log, &[mixed(5, 51)], end, mixed(5, 50).log_id);
    }
}

/// The id of an entry is told from memory or from its frame, and a frame
/// is believed only with its checksum: a byte of an entry changed in the
/// file after the log was opened (in its id, in its payload, small frame
/// and one larger than a piece read) is refused with the file and the
/// place where its id is asked for, as where the entry is read, and the
/// ids of the other entries are told. A log is not cut back to such an
/// entry, nor a gap closed down to it: the file and the log's state stay
/// as they were. An entry still in memory is told from there.
#[test]
fn the_id_of_an_entry_changed_after_the_log_was_opened_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut all: Vec<Entry> = (1..=6).map(|i| mixed(3, i)).collect();
    let EntryPayload::Normal(Cmd::Part(p)) = &mut all[2].payload else { panic!("a piece") };
    p.bytes = Bytes((0..PART_BYTES).map(|k| (k * 7) as u8).collect());
    open(dir.path()).append_entries(all.clone()).unwrap();
    let path = dir.path().join(LOG_FILE);
    let bytes = std::fs::read(&path).unwrap();
    let mut tried = 0;
    for (k, &(at, len)) in frames(&bytes).iter().enumerate() {
        let index = k as u64 + 1;
        // (Every byte of the id; the term's low byte is offset 16.)
        for changed in (at + 8..at + 8 + ID_BYTES).chain([at + 8 + ID_BYTES, at + len / 2, at + len - 1]) {
            std::fs::write(&path, &bytes).unwrap();
            let mut log = open(dir.path());
            assert_eq!(log.log_id_at(index).unwrap(), Some(all[k].log_id));
            let mut now = bytes.clone();
            now[changed] ^= 0x04;
            std::fs::write(&path, &now).unwrap();
            let why = log.log_id_at(index).expect_err("the id of a changed entry was told");
            let text = why.to_string();
            assert_eq!(why.kind(), std::io::ErrorKind::InvalidData);
            assert!(
                text.contains(LOG_FILE) && text.contains(&format!("offset {at} ")) && text.contains("checksum"),
                "{text}"
            );
            for (other, e) in all.iter().enumerate().filter(|(other, _)| *other != k) {
                assert_eq!(log.log_id_at(other as u64 + 1).unwrap(), Some(e.log_id));
            }
            // Not cut back to it: nothing is cut, nothing forgotten.
            if index < 6 {
                let before = state(&log);
                let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
                let cut = rt.block_on(RaftLogStorage::truncate_after(&mut log, Some(all[k].log_id)));
                assert!(cut.expect_err("cut back to a changed entry").to_string().contains("checksum"));
                assert_eq!(state(&log), before);
                assert!(std::fs::read(&path).unwrap() == now, "the log is left as it is");
            }
            tried += 1;
        }
    }
    assert_eq!(tried, 6 * (ID_BYTES + 3));
    // A file that ends inside the frame, and one that is gone.
    std::fs::write(&path, &bytes).unwrap();
    let log = open(dir.path());
    let (at, len) = frames(&bytes)[5];
    std::fs::write(&path, &bytes[..at + len - 1]).unwrap();
    assert!(log.log_id_at(6).expect_err("a frame cut short").to_string().contains(&format!("offset {at} ")));
    assert_eq!(log.log_id_at(5).unwrap(), Some(all[4].log_id));
    std::fs::write(&path, &bytes[..at + 8 + ID_BYTES - 1]).unwrap();
    assert!(log.log_id_at(6).is_err(), "a frame cut short in its id");
    std::fs::remove_file(&path).unwrap();
    assert!(log.log_id_at(5).is_err(), "a log file that is gone");
    assert_eq!(log.log_id_at(7).unwrap(), None);
    drop(log);
    // A gap is not closed down to a changed entry (entries 1 to 3, 5, 6).
    let (gap_at, gap_len) = frames(&bytes)[3];
    let gapped = [&bytes[..gap_at], &bytes[gap_at + gap_len..]].concat();
    std::fs::write(&path, &gapped).unwrap();
    let log = open(dir.path());
    let before = state(&log);
    let (at, _) = frames(&bytes)[2];
    let mut now = gapped.clone();
    now[at + 16] ^= 0x04;
    std::fs::write(&path, &now).unwrap();
    assert!(log.close_a_gap().expect_err("a gap closed down to a changed entry").to_string().contains("checksum"));
    assert_eq!(state(&log), before);
    assert!(std::fs::read(&path).unwrap() == now, "the log is left as it is");
    std::fs::write(&path, &gapped).unwrap();
    log.close_a_gap().unwrap();
    assert_eq!(state(&log), (vec![1, 2, 3], gap_at as u64, Some(all[2].log_id), None));
    drop(log);
    // From memory: the entries appended are told without the file.
    std::fs::write(&path, &bytes[..frames(&bytes)[1].0]).unwrap();
    let mut log = open(dir.path());
    log.append_entries(all[1..].to_vec()).unwrap();
    assert_eq!(log.inner.lock().tail.len(), 5);
    let mut now = bytes.clone();
    now[frames(&bytes)[4].0 + 16] ^= 0x04;
    now[16] ^= 0x04;
    std::fs::write(&path, &now).unwrap();
    assert_eq!(log.log_id_at(5).unwrap(), Some(all[4].log_id), "from memory");
    assert!(log.log_id_at(1).is_err(), "from the file: entry 1 is not in memory");
    truncate_after(&mut log, Some(all[4].log_id));
    assert_eq!(state(&log).2, Some(all[4].log_id));
    assert_eq!(state(&log).0, vec![1, 2, 3, 4, 5]);
}

/// The indexes of a log's entries rise, where they are written as where
/// they are read: an entry whose index is that of the last entry or one
/// before it (alone, or anywhere in the entries of one append; after an
/// entry of the largest index there is) is not appended, nor is any entry
/// handed over with it. The file and the log are as they were, the log
/// takes the next entry, and it opens again. (Appended, such an entry
/// made a log that the next start refused whole.)
#[test]
fn an_entry_whose_index_does_not_rise_is_not_appended() {
    let cases: [(&str, Vec<Entry>, &str); 5] = [
        ("the last index again", vec![mixed(2, 3)], "entry 3 follows entry 3"),
        ("an earlier index", vec![mixed(2, 1)], "entry 1 follows entry 3"),
        ("the first of several", vec![mixed(2, 3), mixed(2, 4)], "entry 3 follows entry 3"),
        ("twice in one append", vec![mixed(2, 4), mixed(2, 5), mixed(2, 5), mixed(2, 6)], "entry 5 follows entry 5"),
        ("back in one append", vec![mixed(2, 4), mixed(2, 9), mixed(2, 8)], "entry 8 follows entry 9"),
    ];
    for (what, entries, says) in cases {
        for in_memory in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let mut log = open(dir.path());
            log.append_entries((1..=3).map(|i| mixed(1, i))).unwrap();
            if !in_memory {
                log = open(dir.path());
            }
            let path = dir.path().join(LOG_FILE);
            let (bytes, before) = (std::fs::read(&path).unwrap(), state(&log));
            let tail = log.inner.lock().tail.len();
            let why = log.append_entries(entries.clone()).expect_err(what);
            let text = why.to_string();
            assert_eq!(why.kind(), std::io::ErrorKind::InvalidInput, "{what}");
            assert!(text.contains(LOG_FILE) && text.contains(says) && text.contains("not appended"), "{what}: {text}");
            assert!(std::fs::read(&path).unwrap() == bytes, "{what}: the file is as it was");
            assert_eq!((state(&log), log.inner.lock().tail.len()), (before, tail), "{what}");
            // The log goes on, and opens again.
            log.append_entries([mixed(2, 4), mixed(2, 7)]).unwrap();
            let want = [mixed(1, 1), mixed(1, 2), mixed(1, 3), mixed(2, 4), mixed(2, 7)];
            same(&log.read_range(0, u64::MAX).unwrap(), &want);
            drop(log);
            same(&open(dir.path()).read_range(0, u64::MAX).unwrap(), &want);
        }
    }
    // An empty log takes any index first, and not the same twice (the
    // largest index there is included: nothing follows it).
    let dir = tempfile::tempdir().unwrap();
    let log = open(dir.path());
    assert!(log.append_entries([mixed(1, 0), mixed(1, 0)]).is_err());
    assert_eq!(std::fs::metadata(dir.path().join(LOG_FILE)).unwrap().len(), 0);
    log.append_entries([mixed(1, 0)]).unwrap();
    assert!(log.append_entries([mixed(1, 0)]).is_err(), "entry 0 twice");
    log.append_entries([at(1, u64::MAX, cmd(1, Vec::new()))]).unwrap();
    for index in [7, u64::MAX] {
        let why =
            log.append_entries([at(1, index, cmd(1, Vec::new()))]).expect_err("after the largest index").to_string();
        assert!(why.contains(&format!("entry {index} follows entry {}", u64::MAX)), "{why}");
    }
    drop(log);
    let mut log = open(dir.path());
    assert_eq!(state(&log).0, vec![0, u64::MAX]);
    // Cut back, the log takes the indexes after the cut again; purged, any.
    truncate_after(&mut log, Some(mixed(1, 0).log_id));
    log.append_entries([mixed(2, 1), mixed(2, 2)]).unwrap();
    assert!(log.append_entries([mixed(2, 2)]).is_err());
    log.purge_upto(mixed(2, 2).log_id).unwrap();
    log.append_entries([mixed(3, 3)]).unwrap();
    assert_eq!(state(&open(dir.path())).0, vec![3]);
}

/// A frame holds an entry's id and its payload and nothing after it:
/// bytes after the payload's CBOR under a checksum that matches (one
/// byte, many, a second payload) make the frame no entry. It is refused
/// where it is read, with the file, the place and how many bytes follow,
/// the entries around it are read, and after a damaged entry it does not
/// count as a whole one. (They were passed over, and the entry read.)
#[test]
fn bytes_after_an_entrys_payload_make_the_frame_no_entry() {
    let content = |e: &Entry| {
        let mut c = id_bytes(&e.log_id).to_vec();
        ciborium::into_writer(&e.payload, &mut c).unwrap();
        c
    };
    let second = content(&mixed(1, 3))[ID_BYTES..].to_vec();
    let junks: [&[u8]; 5] = [&[0], &[0xff], b"JUNK AFTER THE ENTRY \xff\xff\xff", &second, &[0xf6; 70_000]];
    for index in 4..8 {
        let entry = mixed(2, index);
        assert!(entry_of(&content(&entry)).is_ok(), "an entry of every kind is read to its end");
        for junk in junks {
            let dir = tempfile::tempdir().unwrap();
            open(dir.path()).append_entries((1..=3).map(|i| mixed(1, i))).unwrap();
            let path = dir.path().join(LOG_FILE);
            let whole = std::fs::read(&path).unwrap();
            let bad = frame(&[&content(&entry)[..], junk].concat());
            let said = entry_of(&bad[8..]).expect_err("bytes after the payload were passed over");
            assert_eq!(said, format!("{} bytes follow the entry in its frame", junk.len()));
            let bytes = [&whole[..], &bad, &frame(&content(&mixed(2, 8)))].concat();
            std::fs::write(&path, &bytes).unwrap();
            let log = open(dir.path());
            assert_eq!(state(&log).0, vec![1, 2, 3, index, 8]);
            assert_eq!(log.log_id_at(index).unwrap(), Some(entry.log_id));
            same(&log.read_range(1, 4).unwrap(), &[mixed(1, 1), mixed(1, 2), mixed(1, 3)]);
            same(&log.read_range(8, 9).unwrap(), &[mixed(2, 8)]);
            let why = log.read_range(index, index + 1).expect_err("bytes after the payload were passed over");
            let text = why.to_string();
            assert_eq!(why.kind(), std::io::ErrorKind::InvalidData);
            assert!(
                text.contains(LOG_FILE) && text.contains(&format!("offset {} ", whole.len())) && text.contains(&said),
                "{text}"
            );
            drop(log);
            assert!(std::fs::read(&path).unwrap() == bytes, "the log is left as it is");
            // After a damaged entry it is no whole entry: the tail is cut.
            let mut damaged = frame(&content(&mixed(1, 4)));
            damaged[9] ^= 0x10;
            std::fs::write(&path, [&whole[..], &damaged, &bad].concat()).unwrap();
            assert_eq!(state(&open(dir.path())).0, vec![1, 2, 3]);
            assert!(std::fs::read(&path).unwrap() == whole, "the tail is cut away");
        }
    }
}

/// A folder of the format before this one (4: a frame held the entry as
/// CBOR with its log id in it, and no id before it) is refused with the
/// folder and both formats, and left as it is: the mark is what tells the
/// format. (Under this format's mark the bytes of such a log would be read
/// as ids, 24 bytes of an entry's CBOR each: no entry of it is read as an
/// entry, and of several the same bytes are the same index again.)
#[test]
fn a_folder_of_the_format_before_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let old: Vec<u8> = (1..=3).flat_map(|i| frame(&written(&mixed(1, i)))).collect();
    std::fs::write(dir.path().join(LOG_FILE), &old).unwrap();
    std::fs::write(dir.path().join(FORMAT_FILE), "4\n").unwrap();
    let why = LogStore::open(dir.path(), SyncMode::Never).err().expect("a folder of format 4 opened");
    let text = why.to_string();
    assert_eq!(why.kind(), std::io::ErrorKind::InvalidData);
    assert!(
        text.contains(&dir.path().display().to_string())
            && text.contains("of format 4 ")
            && text.contains(&format!("reads format {FORMAT}")),
        "{text}"
    );
    assert!(std::fs::read(dir.path().join(LOG_FILE)).unwrap() == old, "the log is left as it is");
    assert_eq!(std::fs::read_to_string(dir.path().join(FORMAT_FILE)).unwrap(), "4\n");
    // The same log under this format's mark: its frames begin alike, so
    // the second is the first's index again.
    std::fs::write(dir.path().join(FORMAT_FILE), format!("{FORMAT}\n")).unwrap();
    let why =
        LogStore::open(dir.path(), SyncMode::Never).err().expect("entries of format 4 were taken as this format's");
    assert!(why.to_string().contains("follows entry"), "{why}");
    assert!(std::fs::read(dir.path().join(LOG_FILE)).unwrap() == old, "the log is left as it is");
    // One such frame alone has an index, and is no entry: the log's
    // last entry is read where the log is opened.
    for i in 1..=3 {
        std::fs::write(dir.path().join(LOG_FILE), frame(&written(&mixed(1, i)))).unwrap();
        let why =
            LogStore::open(dir.path(), SyncMode::Never).err().expect("an entry of format 4 as one of this format");
        assert!(why.to_string().contains("the log's last entry"), "{why}");
        assert!(entry_of(&written(&mixed(1, i))).is_err());
    }
}

/// What opening a log costs (printed with `SALTYDB_LOG_OPEN` set), on logs
/// of the size a group keeps before its snapshot (64 MB): the time of
/// `LogStore::open`, of reading the file and checking each frame without
/// decoding an entry, and of decoding the entries alone; and what the
/// appends that wrote the log took, and telling the id of its last entry.
#[test]
fn what_opening_a_log_costs() {
    if std::env::var_os("SALTYDB_LOG_OPEN").is_none() {
        return;
    }
    const BYTES: u64 = 64 << 20;
    // (Pieces of a large command: bytes that do not repeat.)
    let piece = |index: u64| {
        let mut x = index.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let bytes = (0..PART_BYTES)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect();
        let timestamp_us = 1_766_000_000_000_000 + index;
        Cmd::Part(Part { id: 7, timestamp_us, seq: index as u32, of: u32::MAX, bytes: Bytes(bytes) })
    };
    let batch =
        |index: u64| Cmd::Batch { timestamp_us: index, writes: (0..16).map(|k| one_change(index * 16 + k)).collect() };
    type Make<'a> = &'a dyn Fn(u64) -> Cmd;
    let mixed = |index: u64| if index.is_multiple_of(2_000) { piece(index) } else { one_cell(index) };
    let cases: [(&str, Make); 4] = [
        ("single-cell writes", &one_cell),
        ("writes in batches of 16", &batch),
        ("pieces of 512 KiB", &piece),
        ("single-cell writes, a piece every 2,000", &mixed),
    ];
    for (what, make) in cases {
        let dir = tempfile::tempdir().unwrap();
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        let mut index = 0u64;
        let mut append = Duration::ZERO;
        while log.inner.lock().end < BYTES {
            let n = if what.starts_with("pieces") { 1 } else { 1_000 };
            let entries: Vec<Entry> = (0..n).map(|k| at(1, index + k + 1, make(index + k + 1))).collect();
            let t = Instant::now();
            log.append_entries(entries).unwrap();
            append += t.elapsed();
            index += n;
        }
        let (entries, bytes) = {
            let inner = log.inner.lock();
            (inner.offsets.len(), inner.end)
        };
        drop(log);
        let path = dir.path().join(LOG_FILE);
        let best = |f: &mut dyn FnMut()| {
            (0..5)
                .map(|_| {
                    let t = Instant::now();
                    f();
                    t.elapsed()
                })
                .min()
                .unwrap_or(Duration::ZERO)
        };
        let open = best(&mut || {
            let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
            assert_eq!(log.inner.lock().offsets.len(), entries);
        });
        // The id of the last entry of a log just opened (from its frame).
        let log = LogStore::open(dir.path(), SyncMode::Never).unwrap();
        let id = best(&mut || {
            for _ in 0..100 {
                std::hint::black_box(log.log_id_at(index).unwrap());
            }
        }) / 100;
        drop(log);
        // The file read and every frame's checksum, no entry decoded.
        let frames = best(&mut || {
            let mut reader = BufReader::new(File::open(&path).unwrap());
            let (mut pos, mut seen) = (0u64, 0usize);
            while pos + 8 <= bytes {
                let mut hdr = [0u8; 8];
                reader.read_exact(&mut hdr).unwrap();
                let n = u32::from_le_bytes(hdr[..4].try_into().unwrap()) as u64;
                let crc = u32::from_le_bytes(hdr[4..].try_into().unwrap());
                let mut buf = vec![0u8; n as usize];
                reader.read_exact(&mut buf).unwrap();
                assert_eq!(crc32fast::hash(&buf), crc);
                pos += 8 + n;
                seen += 1;
            }
            assert_eq!(seen, entries);
        });
        // The entries decoded, from memory.
        let file = std::fs::read(&path).unwrap();
        let decode = best(&mut || {
            let mut pos = 0usize;
            while pos + 8 <= file.len() {
                let n = u32::from_le_bytes(file[pos..pos + 4].try_into().unwrap()) as usize;
                let e = entry_of(&file[pos + 8..pos + 8 + n]).unwrap();
                std::hint::black_box(&e);
                pos += 8 + n;
            }
        });
        println!(
            "{what}: {entries} entries, {bytes} bytes ({} a frame); appended in {append:?}; open {open:?}, frames read and checked {frames:?}, entries decoded {decode:?}; the id of the last entry {id:?}",
            bytes / entries as u64
        );
    }
}

/// The content of the frame of entry `index` of term `term`.
fn content(term: u64, index: u64) -> Vec<u8> {
    let mut c = id_bytes(&LogId::new(leader(term, 1), index)).to_vec();
    ciborium::into_writer(&mixed(term, index).payload, &mut c).unwrap();
    c
}

/// A term that goes back between two entries is refused where a log is
/// opened, with the place, and the file left as it is; an entry of an
/// earlier term than the log's last is not appended, and nothing of its
/// call is written. (Both were taken: a log of entries of terms 1, 9, 1
/// opened, and cut back to its second entry said its last was of term 9,
/// an id a vote is given to before any log of a lower term.) Terms that
/// stay or rise are taken, whoever led them.
#[test]
fn a_term_that_goes_back_is_refused_where_a_log_is_opened_and_where_it_is_appended_to() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(LOG_FILE);
    drop(open(dir.path()));
    let first = [frame(&content(1, 1)), frame(&content(9, 2))].concat();
    let bytes = [&first[..], &frame(&content(1, 3))].concat();
    std::fs::write(&path, &bytes).unwrap();
    let why = LogStore::open(dir.path(), SyncMode::Never).err().expect("opened");
    let text = why.to_string();
    assert_eq!(why.kind(), std::io::ErrorKind::InvalidData);
    assert!(text.contains(&format!("offset {} ", first.len())), "{text}");
    assert!(text.contains("entry 3 of term 1 follows entry 2 of term 9"), "{text}");
    assert!(std::fs::read(&path).unwrap() == bytes, "left as it is");
    // (Without the entry of the earlier term, and with one of the same
    // term in its place, the file opens.)
    std::fs::write(&path, &first).unwrap();
    assert_eq!(state(&open(dir.path())).0, vec![1, 2]);
    std::fs::write(&path, [&first[..], &frame(&content(9, 3))].concat()).unwrap();
    assert_eq!(state(&open(dir.path())).2, Some(LogId::new(leader(9, 1), 3)));

    let dir = tempfile::tempdir().unwrap();
    let log = open(dir.path());
    log.append_entries([mixed(5, 1), mixed(5, 2)]).unwrap();
    let before = std::fs::read(dir.path().join(LOG_FILE)).unwrap();
    let why = log.append_entries([mixed(5, 3), mixed(2, 4)]).expect_err("appended");
    assert_eq!(why.kind(), std::io::ErrorKind::InvalidInput);
    assert!(why.to_string().contains("entry 4 of term 2 follows entry 3 of term 5"), "{why}");
    assert!(std::fs::read(dir.path().join(LOG_FILE)).unwrap() == before, "nothing of the call is written");
    assert_eq!(state(&log).0, vec![1, 2]);
    // (After the log's last entry too, not only within a call.)
    let why = log.append_entries([mixed(4, 3)]).expect_err("appended");
    assert!(why.to_string().contains("entry 3 of term 4 follows entry 2 of term 5"), "{why}");
    assert!(std::fs::read(dir.path().join(LOG_FILE)).unwrap() == before);
    log.append_entries([mixed(5, 3), mixed(6, 4), mixed(6, 5)]).unwrap();
    drop(log);
    let mut log = open(dir.path());
    assert_eq!(state(&log).0, vec![1, 2, 3, 4, 5]);
    // A log cut back takes entries of a later term after what is left,
    // and none of an earlier one.
    truncate_after(&mut log, Some(LogId::new(leader(5, 1), 3)));
    assert!(log.append_entries([mixed(4, 4)]).is_err());
    log.append_entries([mixed(7, 4)]).unwrap();
    drop(log);
    assert_eq!(state(&open(dir.path())).2.map(|l| (l.leader_id.term, l.index)), Some((7, 4)));
}

/// A log whose last entry is whole by its checksum and no entry is
/// refused where it is opened, with the place, and left as it is: it is
/// not cut away as a torn tail is (the node may have acknowledged it),
/// and the node is not started to vote by the id of an entry it cannot
/// send. (It opened, and said that entry was its last.) An entry further
/// back that is none is found where it is read, as before.
#[test]
fn a_log_whose_last_entry_is_no_entry_is_refused_where_it_is_opened() {
    let id = |index: u64| LogId::new(leader(1, 1), index);
    let junk = |index: u64| frame(&[&id_bytes(&id(index))[..], b"\xff\x13\x37 no entry"].concat());
    let dir = tempfile::tempdir().unwrap();
    open(dir.path()).append_entries([mixed(1, 1), mixed(1, 2)]).unwrap();
    let path = dir.path().join(LOG_FILE);
    let good = std::fs::read(&path).unwrap();
    let refused = |bytes: &[u8]| {
        std::fs::write(&path, bytes).unwrap();
        let why = LogStore::open(dir.path(), SyncMode::Never).err().expect("opened");
        assert_eq!(why.kind(), std::io::ErrorKind::InvalidData);
        assert!(std::fs::read(&path).unwrap() == bytes, "left as it is");
        why.to_string()
    };
    // The last entry is none.
    let bad = [&good[..], &junk(3)].concat();
    let why = refused(&bad);
    assert!(why.contains(&format!("offset {} ", good.len())) && why.contains("the log's last entry"), "{why}");
    // The same with a write cut short after it: the tail is not cut away
    // first, the file is as it was.
    let torn = [&bad[..], &frame(&content(1, 4))[..20]].concat();
    let why = refused(&torn);
    assert!(why.contains(&format!("offset {} ", good.len())), "{why}");
    // The only entry is none.
    let why = refused(&junk(1));
    assert!(why.contains("offset 0 "), "{why}");
    // Bytes after the payload of the last entry: no entry either.
    let longer = [&good[..], &frame(&[&content(1, 3)[..], &[0]].concat())].concat();
    assert!(refused(&longer).contains("follow the entry in its frame"));
    // An entry that is one opens, with a torn tail cut away as before.
    let whole = [&good[..], &frame(&content(1, 3))].concat();
    std::fs::write(&path, [&whole[..], &frame(&content(1, 4))[..20]].concat()).unwrap();
    assert_eq!(state(&open(dir.path())).2, Some(id(3)));
    assert!(std::fs::read(&path).unwrap() == whole);
    // The entry before the last is none: the log opens, says the id of
    // its last entry, and the entry is found where it is read.
    std::fs::write(&path, [&good[..], &junk(3), &frame(&content(1, 4))].concat()).unwrap();
    let log = open(dir.path());
    assert_eq!(state(&log).2, Some(id(4)));
    assert!(log.read_range(3, 4).is_err() && log.read_range(1, 5).is_err());
    assert_eq!(log.read_range(4, 5).unwrap().len(), 1);
}

/// A shard group's entries of transactions over shards (a prepare keeps
/// the writes: their cells one block of bytes at ids, numbers and texts,
/// with what each id meant; then the commit) are found again as they
/// were appended, by a log opened again; and the log cut at every byte
/// after its first entry opens with its whole entries, read as appended.
#[test]
fn entries_of_prepared_writes_are_found_again_and_cut_anywhere_the_log_opens_with_its_whole_entries() {
    use saltydb_core::ops::{AddressedElement, NamedCells};
    use saltydb_core::ElementType;
    let meant = |id: u32, name: String, hierarchy: Option<&str>| AddressedElement {
        id,
        name,
        element_type: if hierarchy.is_some() { ElementType::Consolidated } else { ElementType::Numeric },
        hierarchy: hierarchy.map(str::to_string),
    };
    let writes = |n: u32| {
        let cells = (0..n)
            .map(|i| CellWrite {
                coords: vec![i, 70_000],
                value: match i % 3 {
                    2 => CellValue::String(format!("note {i} \u{e9}")),
                    _ => CellValue::Number(f64::from(i) / 3.0),
                },
            })
            .collect();
        let set = NamedCells {
            cube: "Sales".into(),
            cells,
            add: false,
            clear: false,
            closes: false,
            held: false,
            made_ms: None,
            meant: vec![
                (0..n).map(|i| meant(i, format!("e{i}"), None)).collect(),
                vec![meant(70_000, "Total \u{e9}".into(), Some("alt"))],
            ],
        };
        let add = NamedCells {
            cube: "Sales".into(),
            cells: vec![CellWrite { coords: vec![1, 2], value: CellValue::Number(-0.5) }],
            add: true,
            clear: false,
            closes: false,
            held: false,
            made_ms: None,
            meant: vec![vec![meant(1, "e1".into(), None)], vec![meant(2, "v".into(), None)]],
        };
        vec![set, add]
    };
    let prepare = |index: u64, n: u32| {
        let ops = vec![Op::PrepareTx { txid: format!("T-{index}"), shard: 1, writes: writes(n) }];
        let shard = Some(ShardWrite { catalog_lsn: 7, incarnations: Vec::new() });
        at(1, index, Cmd::Write(Change { timestamp_us: 5 + index, ops, shard, user: Some("ann".into()) }))
    };
    let commit = |index: u64| at(1, index, cmd(6, vec![Op::CommitTx { txid: format!("T-{}", index - 1), shard: 1 }]));
    let all = vec![prepare(1, 4), commit(2), prepare(3, 0), prepare(4, 40), commit(5)];
    let dir = tempfile::tempdir().unwrap();
    open(dir.path()).append_entries(all.clone()).unwrap();
    same(&open(dir.path()).read_range(0, u64::MAX).unwrap(), &all);
    let path = dir.path().join(LOG_FILE);
    let bytes = std::fs::read(&path).unwrap();
    let frames = frames(&bytes);
    assert_eq!(frames.len(), 5);
    // (No name a position a cell: the 40 cells of the fourth entry take
    // less than their elements' names once and 12 bytes a cell.)
    assert!(frames[3].1 < 40 * (12 + 60), "{} bytes for 40 cells", frames[3].1);
    for len in frames[1].0..=bytes.len() {
        std::fs::write(&path, &bytes[..len]).unwrap();
        let whole = frames.iter().filter(|(at, n)| at + n <= len).count();
        let end = frames.get(whole).map_or(bytes.len(), |f| f.0);
        let log = open(dir.path());
        let ids: Vec<u64> = (1..=whole as u64).collect();
        assert_eq!(state(&log), (ids, end as u64, Some(all[whole - 1].log_id), None), "cut at {len}");
        if len % 16 == 0 || len == end + 1 || len == bytes.len() {
            same(&log.read_range(0, u64::MAX).unwrap(), &all[..whole]);
        }
    }
}
