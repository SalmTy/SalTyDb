//! Threads that do one work after another, and what a work may leave on them.
//!
//! A request runs on a thread that served another before it, and will serve
//! the next: the runtime's request threads, the workers of a shard's
//! executor, the threads of `par`, those that answer the other nodes of a
//! cluster, the scheduler of chores. What a request is (its user, its token,
//! the snapshot it reads at) is in thread-locals, and one that stayed would
//! be the next request's.
//!
//! Every thread-local that is a work's own stands in a list here (`LOCALS`,
//! and the lists of the other crates, given to [`register`]) with how it is
//! told that it is as on a new thread. In a build with assertions each kind
//! of kept thread looks through all of them when a work is done
//! ([`handed_back`]), and what was left stops the program there. A
//! thread-local that is in no list fails a test, unless it is written down
//! there as one that may stay, and why (`saltydb-server`, `kept_threads`).

#[cfg(test)]
pub(crate) mod tests;

/// A thread-local that is a work's own.
pub struct Local {
    /// Its file (from `crates/`) and name.
    pub name: &'static str,
    /// Whether it is as on a new thread.
    pub empty: fn() -> bool,
}

/// This crate's, and those of the crates it is built on.
pub static LOCALS: &[Local] = &[
    Local { name: "saltydb-core/src/audit.rs ACTOR", empty: || crate::audit::acting().is_none() },
    Local { name: "saltydb-core/src/cancel.rs CURRENT", empty: || crate::cancel::current().is_none() },
    Local { name: "saltydb-core/src/columns.rs MOST", empty: || crate::columns::MOST.get() == usize::MAX },
    Local { name: "saltydb-core/src/cube.rs READ_AT", empty: || crate::cube::snapshot_entries().is_empty() },
    Local { name: "saltydb-core/src/database/mod.rs READ_PIN", empty: || crate::ReadPin::current().is_none() },
    Local {
        name: "saltydb-core/src/database/mod.rs CURRENT_HOLDER",
        empty: || crate::database::CURRENT_HOLDER.with_borrow(|h| *h == crate::Holder::default()),
    },
    Local {
        name: "saltydb-core/src/database/owners.rs WRITTEN_AT",
        empty: || crate::database::owners::WRITTEN_AT.with_borrow(Option::is_none),
    },
    Local { name: "saltydb-core/src/lib.rs STACK_FLOOR", empty: crate::floor_is_this_stacks },
    Local { name: "saltydb-core/src/slice.rs KEEP_NONE", empty: || !crate::slice::KEEP_NONE.get() },
    #[cfg(debug_assertions)]
    Local { name: "saltydb-core/src/striped.rs READING", empty: || crate::striped::READING.with_borrow(Vec::is_empty) },
    Local { name: "saltydb-core/src/unreached.rs CURRENT", empty: || crate::unreached::current().is_none() },
    Local { name: "saltydb-store/src/store/build.rs CHECK_NOW", empty: || !saltydb_store::store::checking_now() },
];

/// The lists of the crates above this one.
static OTHERS: parking_lot::Mutex<Vec<&'static [Local]>> = parking_lot::Mutex::new(Vec::new());

/// Has `locals` looked through too (once, however often it is given).
pub fn register(locals: &'static [Local]) {
    let mut others = OTHERS.lock();
    if !others.iter().any(|o| std::ptr::eq(*o, locals)) {
        others.push(locals);
    }
}

/// Every list.
pub fn lists() -> Vec<&'static [Local]> {
    let mut lists = vec![LOCALS, crate::rules::LOCALS];
    lists.extend(OTHERS.lock().iter());
    lists
}

/// The thread-locals that are not as on a new thread.
pub fn left_here() -> Vec<&'static str> {
    lists().into_iter().flatten().filter(|l| !(l.empty)()).map(|l| l.name).collect()
}

/// Said by a kept thread once a work is done, before the next (`thread`: what
/// kind it is). In a build with assertions, a work that left something of its
/// own stops the program.
pub fn handed_back(thread: &str) {
    if !cfg!(debug_assertions) {
        return;
    }
    let left = left_here();
    if !left.is_empty() {
        // (Not a panic: the thread's work is answered, and nobody would hear
        // of it. Written past what a test keeps of its output, which is lost
        // as the program stops.)
        use std::io::Write;
        let told = format!("{thread} goes on to the next work with what the last one left in {}\n", left.join(", "));
        let _ = std::io::stderr().write_all(told.as_bytes());
        std::process::abort();
    }
}

/// Runs `f` as a work of a kept thread whose loop is not ours (the
/// runtime's request threads): looked through after it, also where it panics.
pub fn work<R>(thread: &'static str, f: impl FnOnce() -> R) -> R {
    struct Over(&'static str);
    impl Drop for Over {
        fn drop(&mut self) {
            handed_back(self.0);
        }
    }
    let _over = Over(thread);
    f()
}
