//! SalTyDB's cell storage: the bottom layer of the engine, below cubes,
//! dimensions, rules and the log.
//!
//! * [`store`]: a cube's cells, numbers in sorted runs of packed keys
//!   (with a buffer of recent writes) and text in a map, their merges, and
//!   the run files a checkpoint writes them to and maps them back from.
//! * [`value`]: a cell's value.
//! * [`mapped`]: run files mapped into memory and their checksums.
//! * [`cow`]: a map shared in parts between copies of a store.
//!
//! It knows nothing of the model: a cell is addressed by element ids, one
//! per dimension of its cube, and the engine above gives them meaning.

pub mod cow;
pub mod mapped;
pub mod store;
pub mod value;

/// An element's id within its dimension: what a cell's address is made of.
pub type ElementId = u32;

/// What went wrong reading or writing stored cells.
#[derive(Debug)]
pub enum Error {
    /// Stored data that is not as it was written (a run file damaged, a
    /// layout missing).
    Stored(String),
    /// A file could not be read or written.
    Io(std::io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Stored(s) => write!(f, "stored data: {s}"),
            Error::Io(e) => write!(f, "I/O error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// The next of a sequence of numbers that look random and are the same on
/// every run (xorshift; never zero from a seed that is not): what the
/// tests and the measurements make their data and their choices from. (The
/// three lines of it were written out at fifty places.)
#[doc(hidden)]
#[inline]
pub fn xorshift(mut seed: u64) -> u64 {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    seed
}
