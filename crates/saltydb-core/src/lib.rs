//! SalTyDB core engine: an in-memory multidimensional
//! database with a durable transaction log.

pub mod annotation;
pub mod audit;
pub mod cancel;
mod checkpoint;
pub mod compat;
pub mod config;
pub mod context;
pub(crate) use saltydb_store::cow;
pub mod columns;
pub mod cube;
pub mod database;
pub mod deadlock;
pub mod diagnostics;
pub mod dimension;
pub mod drill;
pub mod error;
pub mod executor;
pub mod framing;
pub mod fsutil;
mod heap;
pub(crate) mod keymap;
pub(crate) use saltydb_store::mapped;
pub mod kept_threads;
pub mod mdx;
pub mod model;
pub mod name;
pub mod numa;
pub mod ops;
pub mod own_files;
pub mod par;
pub mod picklist;
pub mod placement;
pub mod places;
pub mod reservation;
pub mod rules;
pub mod sandbox;
pub mod scalar;
pub mod secrets;
pub mod security;
pub(crate) mod slice;
pub mod spread;
pub mod stored;
pub(crate) mod striped;
pub use saltydb_store::store;
#[cfg(test)]
pub(crate) mod test_alloc;
#[cfg(test)]
mod test_lateness;
#[cfg(test)]
pub(crate) mod test_panics;
/// (Tests: the bytes a piece of work holds at once, see `test_alloc`.)
#[cfg(test)]
#[global_allocator]
static TEST_ALLOC: test_alloc::Counting = test_alloc::Counting;
pub mod ti;
pub mod time;
pub mod unreached;
pub use saltydb_store::value;
#[doc(hidden)]
pub use saltydb_store::{garbled, garbled_text, xorshift};
pub mod view;
pub mod wal;

/// Runs `f` with room on the stack: on a fresh piece of stack when the
/// thread's own is nearly used up. An expression of operators in a row
/// (`a + b + c + ...`) is a tree as deep as the row is long, and the
/// evaluators follow it a call per level: a row of a thousand does not fit
/// a small thread's stack, and running out of stack ends the server.
///
/// Asked at every operator of every expression worked out, so the usual
/// answer is one comparison: of where the stack is with the lowest it may
/// get on this piece of it, kept per thread.
#[inline(always)]
pub fn with_stack<R>(f: impl FnOnce() -> R) -> R {
    let mark = 0u8;
    let here = std::ptr::addr_of!(mark) as usize;
    if here >= STACK_FLOOR.with(std::cell::Cell::get) {
        return f();
    }
    with_stack_slow(here, f)
}

/// Room kept below `with_stack`'s callers, and the piece of stack it adds.
// (An unoptimized build's frames are several times an optimized one's: one
// level of nested set functions took more than 256 KB there, and a query of
// 500 nested calls ran off the stack between two questions.)
const STACK_ROOM: usize = if cfg!(debug_assertions) { 1024 * 1024 } else { 256 * 1024 };
const STACK_PIECE: usize = if cfg!(debug_assertions) { 4 * 1024 * 1024 } else { 2 * 1024 * 1024 };

thread_local! {
    /// The lowest address the stack may reach before `with_stack` adds a
    /// piece (`usize::MAX`: not worked out yet for the piece the thread is
    /// on; 0: not known on this system).
    static STACK_FLOOR: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

/// Whether the floor kept (see `with_stack`) is of the piece of stack the
/// thread is on (or none is kept).
pub(crate) fn floor_is_this_stacks() -> bool {
    let mark = 0u8;
    let here = std::ptr::addr_of!(mark) as usize;
    match (STACK_FLOOR.get(), stacker::remaining_stack()) {
        (usize::MAX, _) => true,
        (floor, None) => floor == 0,
        // (Worked out in other calls than this one: a few of their frames
        // apart.)
        (floor, Some(left)) => floor.abs_diff(here.saturating_sub(left) + STACK_ROOM) < 1 << 16,
    }
}

#[cold]
#[inline(never)]
fn with_stack_slow<R>(here: usize, f: impl FnOnce() -> R) -> R {
    match stacker::remaining_stack() {
        Some(left) if left > STACK_ROOM => {
            STACK_FLOOR.with(|floor| floor.set(here.saturating_sub(left) + STACK_ROOM));
            f()
        }
        Some(_) => on_new_stack(STACK_PIECE, f),
        None => {
            STACK_FLOOR.with(|floor| floor.set(0));
            f()
        }
    }
}

/// Runs `f` on a new piece of stack of `size` bytes.
pub fn on_new_stack<R>(size: usize, f: impl FnOnce() -> R) -> R {
    stacker::grow(size, || {
        // (The floor is the piece's: worked out at the first question on it.)
        // (Put back also where `f` panics: a thread that goes on after it had
        // the floor of a piece that is gone, and asked for no more room, or
        // for a piece at every question.)
        scoped(&STACK_FLOOR, usize::MAX, f)
    })
}

/// Room a statement, a total or a part of a work keeps on the stack before
/// it runs (`STACK_ROOM`), and the piece added when there is less: larger
/// in an unoptimized build, whose frames are several times an optimized
/// one's (256 KB there let a rule at the operator limit, done on a thread of
/// a request's stack, run off it between two questions when the threads
/// for the parts of a work were busy and its parts were done in place).
pub(crate) const PART_ROOM: usize = STACK_ROOM;
pub(crate) const PART_PIECE: usize = if cfg!(debug_assertions) { 8 * 1024 * 1024 } else { 4 * 1024 * 1024 };

/// Runs `f` with at least `room` bytes of stack: on a new piece of `size`
/// when the thread's has less left.
pub fn with_stack_of<R>(room: usize, size: usize, f: impl FnOnce() -> R) -> R {
    match stacker::remaining_stack() {
        Some(left) if left < room => on_new_stack(size, f),
        _ => f(),
    }
}

/// A thread-local value set for a scope: the value it had before is put
/// back when this is dropped, also when the scope unwinds from a panic.
pub struct Scoped<T: Copy + 'static> {
    key: &'static std::thread::LocalKey<std::cell::Cell<T>>,
    before: T,
}

impl<T: Copy + 'static> Scoped<T> {
    /// Sets `key` to `value` until the guard is dropped.
    pub fn set(key: &'static std::thread::LocalKey<std::cell::Cell<T>>, value: T) -> Self {
        Scoped { key, before: key.with(|c| c.replace(value)) }
    }

    /// The value the key had when it was set.
    pub fn before(&self) -> T {
        self.before
    }
}

impl<T: Copy + 'static> Drop for Scoped<T> {
    fn drop(&mut self) {
        self.key.with(|c| c.set(self.before));
    }
}

/// Runs `f` with `key` set to `value` (put back after, also on a panic).
pub fn scoped<T: Copy + 'static, R>(
    key: &'static std::thread::LocalKey<std::cell::Cell<T>>,
    value: T,
    f: impl FnOnce() -> R,
) -> R {
    let _scope = Scoped::set(key, value);
    f()
}

/// A thread-local value held in a `RefCell` set for a scope, as [`Scoped`]
/// is for a `Cell`: the value it had before is put back when this is
/// dropped, also when the scope unwinds from a panic (a worker thread that
/// caught one goes on with what it held before the job, not the job's).
pub struct ScopedRef<T: 'static> {
    key: &'static std::thread::LocalKey<std::cell::RefCell<T>>,
    before: Option<T>,
}

impl<T: 'static> ScopedRef<T> {
    /// Sets `key` to `value` until the guard is dropped.
    pub fn set(key: &'static std::thread::LocalKey<std::cell::RefCell<T>>, value: T) -> Self {
        ScopedRef { key, before: Some(key.with(|c| c.replace(value))) }
    }
}

impl<T: 'static> Drop for ScopedRef<T> {
    fn drop(&mut self) {
        if let Some(before) = self.before.take() {
            // (Not at all while the thread's locals are being torn down.)
            let _ = self.key.try_with(|c| *c.borrow_mut() = before);
        }
    }
}

/// Runs `f` with `key` set to `value` (put back after, also on a panic).
pub fn scoped_ref<T: 'static, R>(
    key: &'static std::thread::LocalKey<std::cell::RefCell<T>>,
    value: T,
    f: impl FnOnce() -> R,
) -> R {
    let _scope = ScopedRef::set(key, value);
    f()
}

pub use checkpoint::{snapshot_files, snapshot_stream_manifest, snapshot_stream_parts, SNAPSHOT_STREAM_HEAD};
pub use config::{
    ClusterMembership, ClusterRole, DatabaseConfig, HostSettings, LostNode, MemberNode, SecurityRules, ShardingConfig,
};
pub use cube::{CellKind, Cube};
pub use database::{
    staging_of, CubeMove, Database, DatabaseSource, Holder, LoggedChange, Owned, ReadPin, Remote, RemoteExecuted,
    RunReads, ShardInfo, ShardOwners, ShardWrite, SpreadReads, Transaction, WritesAccepted, MOVING_PREFIX,
};
pub use dimension::{AttrValue, AttributeKind, Dimension, ElementId, ElementType, Hierarchy};
pub use error::{Denial, Error, Result};
pub use model::{ElementSpec, Model, SandboxAt};
pub use name::NameKey;
pub use ops::{CellWrite, Op};
pub use value::CellValue;
