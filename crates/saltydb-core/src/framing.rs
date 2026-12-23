//! Frames of a file of records (the transaction log, files of spilled
//! operations, a consensus log): a length (u32 little-endian), the CRC-32
//! of the payload (u32 little-endian), the payload. Each reader keeps its
//! own policy for a frame that is not whole.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// The longest payload of a frame.
pub const MAX_RECORD: u32 = 1 << 30;

/// Writes one frame of the payload given in `parts`; `crc`: its checksum,
/// where it was worked out already. A payload longer than [`MAX_RECORD`]
/// is refused (`InvalidInput`), nothing written.
pub fn put_frame(out: &mut impl Write, parts: &[&[u8]], crc: Option<u32>) -> io::Result<()> {
    let len = frame_len(parts.iter().map(|p| p.len()).sum::<usize>())?;
    let crc = crc.unwrap_or_else(|| {
        let mut h = crc32fast::Hasher::new();
        for p in parts {
            h.update(p);
        }
        h.finalize()
    });
    out.write_all(&len.to_le_bytes())?;
    out.write_all(&crc.to_le_bytes())?;
    for p in parts {
        out.write_all(p)?;
    }
    Ok(())
}

/// The length of a payload as a frame says it, or the refusal of one
/// longer than [`MAX_RECORD`].
fn frame_len(payload: usize) -> io::Result<u32> {
    u32::try_from(payload)
        .ok()
        .filter(|l| *l <= MAX_RECORD)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "too large for one frame"))
}

/// Writes one frame at the end of `out` whose payload `write` puts there
/// itself (where it goes: it is not written out apart and copied), and
/// gives the payload's length. A payload that `write` fails on, or one
/// longer than [`MAX_RECORD`] (`InvalidInput`), leaves `out` as it was.
pub fn put_frame_with(out: &mut Vec<u8>, write: impl FnOnce(&mut Vec<u8>) -> io::Result<()>) -> io::Result<usize> {
    let at = out.len();
    out.extend_from_slice(&[0; 8]);
    match write(out).and_then(|()| frame_len(out.len() - at - 8)) {
        Ok(len) => {
            let crc = crc32fast::hash(&out[at + 8..]);
            out[at..at + 4].copy_from_slice(&len.to_le_bytes());
            out[at + 4..at + 8].copy_from_slice(&crc.to_le_bytes());
            Ok(len as usize)
        }
        Err(e) => {
            out.truncate(at);
            Err(e)
        }
    }
}

/// What [`read_frame`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frame {
    /// No byte more.
    Eof,
    /// Part of a frame's head and nothing after it.
    Torn,
    /// A length longer than the bytes there are.
    Truncated,
    /// A length longer than any frame's.
    TooLarge,
    /// A frame of no payload (a length and a checksum of zero, as a file
    /// grown and not yet written leaves it: no writer writes one).
    Empty,
    /// A payload that does not match its checksum.
    BadCrc,
    /// A whole frame: its payload is in the buffer.
    Whole,
}

/// Reads the next frame, its payload into `buf`. `fits(n)`: whether the
/// `n` bytes of the payload are there to read (asked only for a length a
/// frame can have, before anything is allocated for it: a damaged length
/// does not have a gigabyte allocated).
pub fn read_frame(
    r: &mut impl Read,
    buf: &mut Vec<u8>,
    fits: impl FnOnce(u64) -> io::Result<bool>,
) -> io::Result<Frame> {
    let mut head = [0u8; 8];
    let mut n = 0;
    while n < head.len() {
        match r.read(&mut head[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    match n {
        0 => return Ok(Frame::Eof),
        8 => {}
        _ => return Ok(Frame::Torn),
    }
    let len = u32::from_le_bytes(head[0..4].try_into().unwrap());
    let crc = u32::from_le_bytes(head[4..8].try_into().unwrap());
    if len == 0 {
        return Ok(Frame::Empty);
    }
    if len > MAX_RECORD {
        return Ok(Frame::TooLarge);
    }
    if !fits(u64::from(len))? {
        return Ok(Frame::Truncated);
    }
    buf.resize(len as usize, 0);
    match r.read_exact(buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(Frame::Truncated),
        Err(e) => return Err(e),
    }
    Ok(if crc32fast::hash(buf) == crc { Frame::Whole } else { Frame::BadCrc })
}

/// Bytes after a damaged frame gone through for a whole one.
const DAMAGE_SCAN_BYTES: u64 = 256 << 20;

/// Where a whole frame starts after `from` in a file of frames: one whose
/// length fits the file, whose checksum matches and whose payload `whole`
/// takes for a record. `None` when there is none in the bytes gone through.
///
/// A write cut short by a crash leaves nothing whole after it. Whole
/// records after a bad frame mean the file is damaged in its middle, and
/// cutting it there would drop records that were acknowledged.
pub fn frame_after(path: &Path, from: u64, whole: impl Fn(&[u8]) -> bool) -> io::Result<Option<u64>> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    if from + 1 >= len {
        return Ok(None);
    }
    f.seek(SeekFrom::Start(from + 1))?;
    let mut tail = Vec::new();
    f.take(DAMAGE_SCAN_BYTES).read_to_end(&mut tail)?;
    // (Bytes that happen to read as a length that fits are checked as a
    // frame, which is its length to hash: within a bound, so that a long
    // tail of such bytes does not hold the start up.)
    let mut hashed = 0usize;
    let most = tail.len().saturating_mul(8).saturating_add(64 << 20);
    for at in 0..tail.len().saturating_sub(8) {
        let n = u32::from_le_bytes(tail[at..at + 4].try_into().unwrap()) as usize;
        if n == 0 || n > MAX_RECORD as usize || at + 8 + n > tail.len() {
            continue;
        }
        hashed += n;
        if hashed > most {
            return Ok(None);
        }
        let crc = u32::from_le_bytes(tail[at + 4..at + 8].try_into().unwrap());
        let payload = &tail[at + 8..at + 8 + n];
        if crc32fast::hash(payload) == crc && whole(payload) {
            return Ok(Some(from + 1 + at as u64));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every state a frame can be read in, and a damaged length past the
    /// bytes there are allocates nothing for it (a file of spilled
    /// operations, damaged so, had a gigabyte allocated and zeroed).
    #[test]
    fn frames_read_in_every_state_and_a_damaged_length_allocates_nothing() {
        let mut file = Vec::new();
        put_frame(&mut file, &[b"ab", b"cd"], None).unwrap();
        put_frame(&mut file, &[b"xyz"], Some(crc32fast::hash(b"xyz"))).unwrap();
        let read = |bytes: &[u8], buf: &mut Vec<u8>| {
            let left = bytes.len() as u64;
            read_frame(&mut &bytes[..], buf, |n| Ok(8 + n <= left)).unwrap()
        };
        let mut buf = Vec::new();
        let mut r = &file[..];
        assert_eq!(read_frame(&mut r, &mut buf, |_| Ok(true)).unwrap(), Frame::Whole);
        assert_eq!(buf, b"abcd");
        assert_eq!(read_frame(&mut r, &mut buf, |_| Ok(true)).unwrap(), Frame::Whole);
        assert_eq!(buf, b"xyz");
        assert_eq!(read_frame(&mut r, &mut buf, |_| Ok(true)).unwrap(), Frame::Eof);
        assert_eq!(read(&file[..5], &mut buf), Frame::Torn);
        assert_eq!(read(&file[..9], &mut buf), Frame::Truncated);
        assert_eq!(read(&[0; 8], &mut buf), Frame::Empty);
        let mut bad = file.clone();
        bad[9] ^= 1;
        assert_eq!(read(&bad, &mut buf), Frame::BadCrc);
        let mut big = file.clone();
        big[3] = 0x41;
        assert_eq!(read(&big, &mut buf), Frame::TooLarge);
        let mut damaged = file.clone();
        damaged[..4].copy_from_slice(&(MAX_RECORD - 1).to_le_bytes());
        let mut fresh = Vec::new();
        assert_eq!(read(&damaged, &mut fresh), Frame::Truncated);
        assert!(fresh.capacity() < 1 << 20, "{} bytes allocated", fresh.capacity());
        let mib = vec![0u8; 1 << 20];
        let too_long: Vec<&[u8]> = vec![&mib; (MAX_RECORD as usize >> 20) + 1];
        let refused = put_frame(&mut Vec::new(), &too_long, None).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(frame_len(MAX_RECORD as usize + 1).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert_eq!(frame_len(MAX_RECORD as usize).unwrap(), MAX_RECORD);
    }

    /// A frame whose payload is written where it goes is the frame of
    /// that payload given whole, after what the buffer held; a payload
    /// that cannot be written leaves the buffer as it was.
    #[test]
    fn a_frame_written_in_place_is_the_frame_of_its_payload() {
        let mut whole = b"before".to_vec();
        put_frame(&mut whole, &[b"ab", b"cdef"], None).unwrap();
        let mut placed = b"before".to_vec();
        let n = put_frame_with(&mut placed, |out| {
            out.extend_from_slice(b"ab");
            out.extend_from_slice(b"cdef");
            Ok(())
        })
        .unwrap();
        assert_eq!((n, &placed), (6, &whole));
        let e = put_frame_with(&mut placed, |out| {
            out.extend_from_slice(b"half");
            Err(io::Error::other("no more"))
        })
        .unwrap_err();
        assert_eq!((e.to_string().as_str(), &placed), ("no more", &whole));
    }
}
