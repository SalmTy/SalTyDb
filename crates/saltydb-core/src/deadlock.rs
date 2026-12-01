//! Deadlocks between transactions: who waits for whom, and the cycle that
//! makes a deadlock.
//!
//! Only a transaction that has to wait for a lock another one holds (a
//! cube it owns, a named lock of `Synchronized`) is written down, and only
//! while it waits: work that takes its locks at once pays nothing. When a
//! wait closes a cycle (A waits for B, which waits for A), the transaction
//! whose wait closed it gives up at once with [`Error::Deadlock`] instead
//! of every one of them waiting out `LockWaitSeconds`, and the hook set
//! with [`set_hook`] is told what each transaction of the cycle was
//! waiting for (the server makes a fault report of it).

use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rustc_hash::FxHashMap;

use crate::error::{Error, Result};

/// One transaction's wait.
#[derive(Debug, Clone)]
struct Wait {
    lock: String,
    owner: u64,
    since: Instant,
    thread: String,
    /// The waiting work's cancellation token (see [`crate::cancel::Token::id`]):
    /// whoever lists the running work can tell which request it is.
    work: Option<usize>,
}

/// A transaction of a deadlock, as the hook is told of it.
#[derive(Debug, Clone)]
pub struct Waiter {
    pub transaction: u64,
    /// What it waits for (`cube 'Sales'`, `lock 'nightly'`).
    pub lock: String,
    /// The transaction holding that.
    pub owner: u64,
    pub waited: Duration,
    pub thread: String,
    pub work: Option<usize>,
}

/// A deadlock found: the cycle, starting with the transaction that closed
/// it (the one that gives up), and that transaction's stack.
#[derive(Debug)]
pub struct Deadlock {
    pub database: String,
    pub cycle: Vec<Waiter>,
    pub stack: String,
}

static HOOK: std::sync::OnceLock<Box<dyn Fn(&Deadlock) + Send + Sync>> = std::sync::OnceLock::new();

/// Has `hook` told of every deadlock found (the first hook set stays).
pub fn set_hook(hook: Box<dyn Fn(&Deadlock) + Send + Sync>) {
    let _ = HOOK.set(hook);
}

/// The waits of one database's transactions.
#[derive(Debug, Default)]
pub struct Waits {
    database: String,
    waits: Mutex<FxHashMap<u64, Wait>>,
}

impl Waits {
    pub(crate) fn new(database: &str) -> Waits {
        Waits { database: database.to_string(), waits: Mutex::default() }
    }

    /// `tx` waits for `lock`, held by `owner`: written down until the
    /// returned guard is dropped (called again while waiting, with the
    /// owner as it is then). `Err(Deadlock)` when this wait closes a cycle.
    pub fn wait<'a>(
        &'a self,
        tx: u64,
        lock: impl FnOnce() -> String,
        owner: u64,
        held: &mut Option<WaitGuard<'a>>,
    ) -> Result<()> {
        let mut waits = self.waits.lock();
        match waits.get_mut(&tx) {
            Some(w) if w.owner == owner => return Ok(()),
            Some(w) => w.owner = owner,
            None => {
                let thread = std::thread::current();
                waits.insert(
                    tx,
                    Wait {
                        lock: lock(),
                        owner,
                        since: Instant::now(),
                        thread: thread.name().unwrap_or("unnamed").to_string(),
                        work: crate::cancel::current().map(|t| t.id()),
                    },
                );
                // (No guard is replaced here: a transaction not written down has none.)
                debug_assert!(held.is_none());
                *held = Some(WaitGuard { waits: self, tx });
            }
        }
        // Following the owners from this wait: back at `tx` is a cycle.
        let mut cycle = vec![tx];
        let mut at = owner;
        while let Some(w) = waits.get(&at) {
            if at == tx {
                break;
            }
            if cycle.contains(&at) || cycle.len() > 64 {
                // A cycle this wait is not part of (found by the wait
                // that closed it), or a chain too long to be one.
                return Ok(());
            }
            cycle.push(at);
            at = w.owner;
        }
        if at != tx {
            return Ok(());
        }
        let found: Vec<Waiter> = cycle
            .iter()
            .map(|t| {
                let w = &waits[t];
                Waiter {
                    transaction: *t,
                    lock: w.lock.clone(),
                    owner: w.owner,
                    waited: w.since.elapsed(),
                    thread: w.thread.clone(),
                    work: w.work,
                }
            })
            .collect();
        let lock = waits[&tx].lock.clone();
        waits.remove(&tx);
        // (The guard is let go of after the lock: dropping it takes the lock.)
        drop(waits);
        *held = None;
        tracing::warn!(
            database = %self.database,
            cycle = %found.iter().map(|w| format!("{} waits for {} held by {}", w.transaction, w.lock, w.owner)).collect::<Vec<_>>().join("; "),
            "deadlock: transaction {tx} gives up"
        );
        if let Some(hook) = HOOK.get() {
            let stack = std::backtrace::Backtrace::force_capture().to_string();
            hook(&Deadlock { database: self.database.clone(), cycle: found, stack });
        }
        Err(Error::Deadlock(lock))
    }
}

/// Removes a transaction's wait when dropped (see [`Waits::wait`]).
#[derive(Debug)]
pub struct WaitGuard<'a> {
    waits: &'a Waits,
    tx: u64,
}

impl Drop for WaitGuard<'_> {
    fn drop(&mut self) {
        self.waits.waits.lock().remove(&self.tx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_that_closes_a_cycle_gives_up() {
        let w = Waits::new("d");
        let (mut a, mut b, mut c) = (None, None, None);
        // 1 waits for 2, 2 for 3: a chain, no cycle.
        w.wait(1, || "cube 'X'".into(), 2, &mut a).unwrap();
        w.wait(2, || "lock 'n'".into(), 3, &mut b).unwrap();
        assert!(a.is_some() && b.is_some());
        // 3 waiting for 1 closes it: 3 gives up, the others still wait.
        let e = w.wait(3, || "cube 'Y'".into(), 1, &mut c).unwrap_err();
        assert!(matches!(e, Error::Deadlock(ref l) if l == "cube 'Y'"));
        assert!(c.is_none());
        assert_eq!(w.waits.lock().len(), 2);
        // Their waits go when they stop waiting.
        drop(a);
        drop(b);
        assert!(w.waits.lock().is_empty());
    }

    #[test]
    fn a_new_owner_is_followed() {
        let w = Waits::new("d");
        let (mut a, mut b) = (None, None);
        w.wait(1, || "cube 'X'".into(), 5, &mut a).unwrap();
        w.wait(2, || "cube 'Z'".into(), 6, &mut b).unwrap();
        // The cube 1 waits for passed to 2, which waits for 1's.
        w.wait(1, || unreachable!("written down already"), 2, &mut a).unwrap();
        assert!(w.wait(2, || unreachable!(), 1, &mut b).is_err());
    }
}
