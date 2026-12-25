//! A frame of the consensus log's file: its layout, and what is checked
//! of one where it is written and where it is read.
//!
//! A frame is a length (u32) and a checksum (CRC-32, u32) of what follows:
//! the entry's index, its term and the node that led the term (u64 each),
//! then the entry's payload as CBOR, to the frame's end. All numbers low
//! byte first. Opening a log reads the ids and decodes no entry: decoding
//! took nine tenths of the time to open a log of single-cell writes (0.6 s
//! of 64 MB, 321,000 entries).

use super::{leader, Entry, LogId};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub(super) const ID_BYTES: usize = 24;

pub(super) fn id_bytes(id: &LogId) -> [u8; ID_BYTES] {
    let mut b = [0u8; ID_BYTES];
    b[..8].copy_from_slice(&id.index.to_le_bytes());
    b[8..16].copy_from_slice(&id.leader_id.term.to_le_bytes());
    b[16..].copy_from_slice(&id.leader_id.node_id.to_le_bytes());
    b
}

/// The log id at the start of a frame's content (`ID_BYTES` or more).
pub(super) fn id_of(b: &[u8]) -> LogId {
    let n = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    LogId::new(leader(n(8), n(16)), n(0))
}

/// The entry of a frame's content: the id, and the payload up to the
/// content's end (bytes after the payload's CBOR make it no entry: no
/// writer of this log leaves any).
pub(super) fn entry_of(content: &[u8]) -> Result<Entry, String> {
    if content.len() < ID_BYTES {
        return Err(format!("a frame of {} bytes holds no entry", content.len()));
    }
    let mut rest = &content[ID_BYTES..];
    let payload = ciborium::from_reader(&mut rest).map_err(|e| e.to_string())?;
    if !rest.is_empty() {
        return Err(format!("{} bytes follow the entry in its frame", rest.len()));
    }
    Ok(Entry { log_id: id_of(content), payload })
}

/// An entry of the log file that is whole by its checksum and no entry,
/// or whose checksum does not match where it is read.
pub(super) fn unreadable(path: &Path, offset: u64, why: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!(
            "{}: the entry at offset {offset} cannot be read ({why}). It is left as it is; remove the node from the cluster (RemoveNode), empty its data folders, start it and add it again (AddNode)",
            path.display()
        ),
    )
}

/// Whether an entry of index and term `next` may follow one of index and
/// term `last` in the file: the indexes rise (a log is opened and
/// searched by that) and the terms do not go back (a node's vote is given
/// or refused by the term of its log's last entry, and no log of the
/// consensus holds an entry of an earlier term after one of a later; the
/// term alone is compared, not who led it). Checked where frames are
/// written as where they are read: a log is not written that the next
/// start would refuse.
pub(super) fn follows(last: Option<(u64, u64)>, next: (u64, u64)) -> Result<(), String> {
    match last {
        Some((index, _)) if index >= next.0 => Err(format!("entry {} follows entry {index}", next.0)),
        Some((index, term)) if term > next.1 => {
            Err(format!("entry {} of term {} follows entry {index} of term {term}", next.0, next.1))
        }
        _ => Ok(()),
    }
}

/// The content of the frame of `len` bytes at `at`, as it is in the file.
pub(super) fn content_at(path: &Path, at: u64, len: u64) -> std::io::Result<Vec<u8>> {
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(at + 8))?;
    let mut content = vec![0u8; len.saturating_sub(8) as usize];
    f.read_exact(&mut content)?;
    Ok(content)
}

/// The log id of the frame of `len` bytes at `at`, the frame checked
/// against its checksum (read through in pieces: the frame of a large
/// command's piece is half a megabyte, and is not held whole for its id).
pub(super) fn checked_id(path: &Path, at: u64, len: u64) -> std::io::Result<LogId> {
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(at))?;
    let mut f = f.take(len);
    let mut head = [0u8; 8 + ID_BYTES];
    let mut sum = crc32fast::Hasher::new();
    let mut read = 0u64;
    if f.read_exact(&mut head).is_ok() {
        sum.update(&head[8..]);
        read = head.len() as u64;
        let mut piece = vec![0u8; 64 << 10];
        loop {
            let n = f.read(&mut piece)?;
            if n == 0 {
                break;
            }
            sum.update(&piece[..n]);
            read += n as u64;
        }
    }
    if read != len || sum.finalize().to_le_bytes() != head[4..8] {
        return Err(unreadable(path, at, "its checksum does not match"));
    }
    Ok(id_of(&head[8..]))
}
