//! Arrays that live either on the heap or in a file mapped into memory.
//!
//! A sorted run loaded from its run file keeps its packed arrays in the
//! mapping: opening a store costs no pass over its cells, the system pages
//! the arrays in as they are read and may drop them again under memory
//! pressure. Arrays built in memory (new runs, merges) are plain vectors.
//!
//! Run files are little-endian and the arrays are used as they are stored.

#[cfg(target_endian = "big")]
compile_error!("run files are mapped as little-endian arrays");

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

/// Plain data: any bit pattern is a value, no padding, no pointers.
///
/// # Safety
/// Implementors must be `repr(C)` or primitive, without padding bytes, and
/// valid for every bit pattern.
pub unsafe trait Plain: Copy + 'static {}
unsafe impl Plain for u8 {}
unsafe impl Plain for u32 {}
unsafe impl Plain for u64 {}
unsafe impl Plain for u128 {}
unsafe impl Plain for f64 {}

/// The bytes of a slice of plain values, as a file stores them.
pub fn bytes_of<T: Plain>(s: &[T]) -> &[u8] {
    // SAFETY: `T` has no padding and the length is the slice's size.
    unsafe { std::slice::from_raw_parts(s.as_ptr().cast::<u8>(), std::mem::size_of_val(s)) }
}

/// A file mapped read-only, with the checksums of its sections.
pub struct Mapping {
    map: memmap2::Mmap,
    path: PathBuf,
    /// Offset, bytes and CRC-32 of each section.
    sections: Vec<(usize, usize, u32)>,
}

impl std::fmt::Debug for Mapping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Mapping({}, {} bytes)", self.path.display(), self.map.len())
    }
}

impl Mapping {
    /// Maps a file. The file must not change while it is mapped: run files
    /// are written once under a temporary name and never touched again.
    pub fn open(path: &Path) -> std::io::Result<Mapping> {
        let file = std::fs::File::open(path)?;
        // SAFETY: see above; a file changed or truncated behind the mapping
        // is outside what the engine does to its data directory.
        let map = unsafe { memmap2::Mmap::map(&file)? };
        Ok(Mapping { map, path: path.to_path_buf(), sections: Vec::new() })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.map
    }

    /// Records a section to check in the background (see [`verify_later`]).
    pub fn add_section(&mut self, offset: usize, bytes: usize, crc: u32) {
        self.sections.push((offset, bytes, crc));
    }

    /// Reads every section, which also brings it into memory; `false` when
    /// a checksum does not match.
    pub fn verify(&self) -> bool {
        self.sections.iter().all(|&(offset, bytes, crc)| {
            let mut h = crc32fast::Hasher::new();
            // (A section the file is too short for is a damaged file, said
            // as one: not a slice past its end, which ends the server.)
            let Some(section) = offset.checked_add(bytes).and_then(|end| self.map.get(offset..end)) else {
                return false;
            };
            // In pieces, so a file dropped meanwhile is not read to its end.
            for piece in section.chunks(1 << 24) {
                h.update(piece);
            }
            h.finalize() == crc
        })
    }
}

/// The files found damaged since the process started.
static DAMAGED: parking_lot::Mutex<Vec<PathBuf>> = parking_lot::Mutex::new(Vec::new());
/// Whether there is any (read at every request).
static ANY_DAMAGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A file under `dir` whose checksums did not match, if one was found.
pub fn damaged_under(dir: &Path) -> Option<PathBuf> {
    if !ANY_DAMAGED.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    DAMAGED.lock().iter().find(|p| p.starts_with(dir)).cloned()
}

fn found_damaged(path: &Path) {
    tracing::error!(file = %path.display(), "run file checksum mismatch: the file is damaged");
    DAMAGED.lock().push(path.to_path_buf());
    ANY_DAMAGED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Queues a mapping for a background pass that reads it into memory and
/// checks its checksums (opening a store does not wait for either). A
/// mismatch is logged and kept (`damaged_under`): the file is damaged, the
/// cells read from it are not to be trusted, and its database stops
/// answering (see `Database::damage`).
pub fn verify_later(map: &Arc<Mapping>) {
    static QUEUE: std::sync::OnceLock<Option<std::sync::mpsc::Sender<Weak<Mapping>>>> = std::sync::OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Weak<Mapping>>();
        let spawned = std::thread::Builder::new().name("saltydb-run-files".into()).spawn(move || {
            for weak in rx {
                // A run merged away meanwhile has dropped its mapping.
                let Some(map) = weak.upgrade() else { continue };
                if !map.verify() {
                    found_damaged(&map.path);
                }
            }
        });
        spawned.ok().map(|_| tx)
    });
    if let Some(tx) = queue {
        let _ = tx.send(Arc::downgrade(map));
    }
}

/// An array on the heap or in a mapped file. Reads go through the slice it
/// dereferences to; only heap arrays grow.
pub enum Buf<T: Plain> {
    Vec(Vec<T>),
    Map {
        ptr: *const T,
        len: usize,
        /// Keeps the mapping alive.
        _map: Arc<Mapping>,
    },
}

// SAFETY: a mapped array is read-only memory owned by the `Arc`.
unsafe impl<T: Plain + Send> Send for Buf<T> {}
unsafe impl<T: Plain + Sync> Sync for Buf<T> {}

impl<T: Plain> Default for Buf<T> {
    fn default() -> Self {
        Buf::Vec(Vec::new())
    }
}

impl<T: Plain> From<Vec<T>> for Buf<T> {
    fn from(v: Vec<T>) -> Self {
        Buf::Vec(v)
    }
}

impl<T: Plain> std::fmt::Debug for Buf<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Buf::Vec(v) => write!(f, "Vec[{}]", v.len()),
            Buf::Map { len, .. } => write!(f, "Map[{len}]"),
        }
    }
}

impl<T: Plain> std::ops::Deref for Buf<T> {
    type Target = [T];

    #[inline]
    fn deref(&self) -> &[T] {
        match self {
            Buf::Vec(v) => v,
            // SAFETY: checked in `mapped`; the mapping outlives `self`.
            Buf::Map { ptr, len, .. } => unsafe { std::slice::from_raw_parts(*ptr, *len) },
        }
    }
}

impl<T: Plain> Buf<T> {
    /// Gives back the room a vector grew beyond its length (a mapped array
    /// has none).
    pub fn shrink_to_fit(&mut self) {
        if let Buf::Vec(v) = self {
            v.shrink_to_fit();
        }
    }

    /// Room for `more` values (a vector; a mapped array is never added to).
    pub fn reserve(&mut self, more: usize) {
        if let Buf::Vec(v) = self {
            v.reserve(more);
        }
    }

    /// The array of `bytes` bytes at `offset` of a mapping; `None` when it
    /// is out of bounds, misaligned or not a whole number of values.
    pub fn mapped(map: &Arc<Mapping>, offset: usize, bytes: usize) -> Option<Buf<T>> {
        let size = std::mem::size_of::<T>();
        let all = map.bytes();
        let end = offset.checked_add(bytes)?;
        if end > all.len() || !bytes.is_multiple_of(size) {
            return None;
        }
        if bytes == 0 {
            return Some(Buf::default());
        }
        let ptr = all[offset..].as_ptr();
        if ptr.align_offset(std::mem::align_of::<T>()) != 0 {
            return None;
        }
        Some(Buf::Map { ptr: ptr.cast::<T>(), len: bytes / size, _map: map.clone() })
    }

    /// Whether the array lives in a mapped file.
    pub fn is_mapped(&self) -> bool {
        matches!(self, Buf::Map { .. })
    }

    /// The array as a vector to grow (a mapped array is copied first).
    pub fn vec_mut(&mut self) -> &mut Vec<T> {
        if let Buf::Map { .. } = self {
            *self = Buf::Vec(self.to_vec());
        }
        match self {
            Buf::Vec(v) => v,
            Buf::Map { .. } => unreachable!("copied above"),
        }
    }

    pub fn push(&mut self, v: T) {
        self.vec_mut().push(v);
    }

    pub fn extend_from_slice(&mut self, s: &[T]) {
        self.vec_mut().extend_from_slice(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes of plain values are theirs, of each kind, and an array on
    /// the heap is read and grown as a vector is. (Also what Miri runs of
    /// this module: it maps no files.)
    #[test]
    fn plain_values_as_bytes_and_arrays_on_the_heap() {
        assert_eq!(bytes_of(&[1u8, 2, 3]), [1, 2, 3]);
        assert_eq!(bytes_of(&[0x0403_0201u32, 0x0807_0605]), [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(bytes_of(&[1u64 << 56]), [0, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(bytes_of(&[1u128 << 120])[15], 1);
        assert_eq!(bytes_of(&[1.0f64]), 1.0f64.to_le_bytes());
        assert!(bytes_of::<u64>(&[]).is_empty());
        let mut buf: Buf<u32> = vec![1, 2, 3].into();
        assert!(!buf.is_mapped());
        buf.push(4);
        buf.extend_from_slice(&[5, 6]);
        buf.reserve(100);
        buf.shrink_to_fit();
        assert_eq!(&buf[..], [1, 2, 3, 4, 5, 6]);
        assert_eq!(format!("{buf:?}"), "Vec[6]");
        assert!(Buf::<f64>::default().is_empty());
    }

    /// An array of a mapped file is the file's bytes at its place, and is
    /// refused where it does not fit, is not whole values or is not
    /// aligned; grown, it is copied to the heap first.
    #[cfg(not(miri))]
    #[test]
    fn arrays_of_a_mapped_file() {
        let dir = std::env::temp_dir().join(format!("saltydb-mapped-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("values");
        let values: Vec<u64> = (1..=8).collect();
        std::fs::write(&path, bytes_of(&values)).unwrap();
        {
            let map = Arc::new(Mapping::open(&path).unwrap());
            let mut all = Buf::<u64>::mapped(&map, 0, 64).unwrap();
            assert!(all.is_mapped());
            assert_eq!(&all[..], &values[..]);
            assert_eq!(&Buf::<u64>::mapped(&map, 16, 16).unwrap()[..], [3, 4]);
            assert!(Buf::<u64>::mapped(&map, 0, 0).is_some_and(|b| b.is_empty() && !b.is_mapped()));
            // Past the end, half a value, off its alignment.
            assert!(Buf::<u64>::mapped(&map, 8, 64).is_none());
            assert!(Buf::<u64>::mapped(&map, 0, 12).is_none());
            assert!(Buf::<u64>::mapped(&map, 4, 8).is_none());
            assert!(Buf::<u64>::mapped(&map, usize::MAX, 8).is_none());
            all.push(9);
            assert!(!all.is_mapped());
            assert_eq!(all.len(), 9);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
