//! Cancellation of running work. A request installs a token on the thread
//! that serves it; long-running loops (processes, cellset materialization,
//! consolidations) check it and stop with [`Error::Cancelled`].
//!
//! The token also says what the work is waiting for, when it waits for
//! something outside itself (another node, a lock, a majority): whoever
//! lists the running work sees it (see [`waiting_for`]).

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};

#[derive(Debug, Default)]
struct State {
    cancelled: AtomicBool,
    /// Asked so many times more, it is cancelled (0: not by that).
    #[cfg(test)]
    asked: std::sync::atomic::AtomicU32,
    /// What the work waits for, and since when, by number: its parts wait at
    /// the same time, and none ends in the order they began. The last is told.
    waiting: parking_lot::Mutex<(u64, Vec<(u64, String, Instant)>)>,
    /// Whose work it is, when it is a user's (what the user's queries hold
    /// together is bounded, see `mdx::query_memory`).
    owner: std::sync::OnceLock<Arc<str>>,
}

/// A cancellation flag shared between the work and whoever may cancel it.
#[derive(Debug, Clone, Default)]
pub struct Token(Arc<State>);

impl Token {
    pub fn new() -> Token {
        Token::default()
    }

    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
    }

    /// Is cancelled once the work has asked so many times whether it is.
    #[cfg(test)]
    pub(crate) fn cancel_after(&self, times: u32) {
        self.0.asked.store(times + 1, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        #[cfg(test)]
        if self.0.asked.try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1)) == Ok(1) {
            self.cancel();
        }
        self.0.cancelled.load(Ordering::Acquire)
    }

    /// Tells this work apart from other running work for as long as it runs.
    pub fn id(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    /// What the work is waiting for right now, and for how long.
    pub fn waiting(&self) -> Option<(String, Duration)> {
        self.0.waiting.lock().1.last().map(|(_, what, since)| (what.clone(), since.elapsed()))
    }

    /// Says whose work this is (the first owner set stays).
    pub fn set_owner(&self, owner: &str) {
        let _ = self.0.owner.set(owner.into());
    }

    /// Whose work this is, when it was said.
    pub fn owner(&self) -> Option<Arc<str>> {
        self.0.owner.get().cloned()
    }
}

/// Says what the current thread's work waits for until the guard is
/// dropped (the last of the others that go on, if any, shows then). Without a token
/// on the thread nothing is recorded and `what` is not called.
pub fn waiting_for(what: impl FnOnce() -> String) -> Waiting {
    if let Some(hook) = WAIT_HOOK.get() {
        hook(true);
    }
    let Some(token) = current() else { return Waiting(None) };
    let what = what();
    let mut waiting = token.0.waiting.lock();
    waiting.0 += 1;
    let number = waiting.0;
    waiting.1.push((number, what, Instant::now()));
    drop(waiting);
    Waiting(Some((token, number)))
}

/// Takes a guard: at once when `now` gives one, else by `wait`, saying
/// meanwhile what the thread waits for (see [`waiting_for`]).
#[inline]
fn acquire<G>(now: impl FnOnce() -> Option<G>, wait: impl FnOnce() -> G, what: impl FnOnce() -> String) -> G {
    if let Some(g) = now() {
        return g;
    }
    let _waiting = waiting_for(what);
    wait()
}

/// Takes a lock, saying what the thread waits for when it is not free at
/// once (a wait for one of the engine's locks shows among the server's
/// threads, as a wait for a lock of a process does).
pub fn lock<'a, T>(m: &'a parking_lot::Mutex<T>, what: impl FnOnce() -> String) -> parking_lot::MutexGuard<'a, T> {
    acquire(|| m.try_lock(), || m.lock(), what)
}

/// [`lock`] of a lock held for a few microseconds at a time by many
/// threads at once (a cube's writers): tried again for a moment before the
/// thread is put to sleep. Twelve writers of single cells of one cube
/// committed fewer cells than one alone, each woken in turn for a lock
/// held three microseconds (stress finding C3).
pub fn lock_briefly<'a, T>(
    m: &'a parking_lot::Mutex<T>,
    what: impl FnOnce() -> String,
) -> parking_lot::MutexGuard<'a, T> {
    let spun = || {
        if let Some(g) = m.try_lock() {
            return Some(g);
        }
        let until = Instant::now() + BRIEFLY;
        loop {
            for _ in 0..32 {
                std::hint::spin_loop();
            }
            if let Some(g) = m.try_lock() {
                return Some(g);
            }
            if Instant::now() >= until {
                return None;
            }
        }
    };
    acquire(spun, || m.lock(), what)
}

/// How long [`lock_briefly`] tries before the thread sleeps.
const BRIEFLY: std::time::Duration = std::time::Duration::from_micros(if cfg!(test) { 200_000 } else { 50 });

/// [`lock`] of a lock others may share.
pub fn read<'a, T>(
    l: &'a parking_lot::RwLock<T>,
    what: impl FnOnce() -> String,
) -> parking_lot::RwLockReadGuard<'a, T> {
    acquire(|| l.try_read(), || l.read(), what)
}

/// [`lock`] of a lock others may share, taken alone.
pub fn write<'a, T>(
    l: &'a parking_lot::RwLock<T>,
    what: impl FnOnce() -> String,
) -> parking_lot::RwLockWriteGuard<'a, T> {
    acquire(|| l.try_write(), || l.write(), what)
}

/// See [`waiting_for`].
pub struct Waiting(Option<(Token, u64)>);

impl Drop for Waiting {
    fn drop(&mut self) {
        if let Some((token, number)) = self.0.take() {
            // (This wait and no other. Each put back what it had found, and of
            // two parts whose waits crossed the last to end put back the one
            // that was over: the work was listed as waiting for it from then
            // on.)
            token.0.waiting.lock().1.retain(|(n, _, _)| *n != number);
        }
        if let Some(hook) = WAIT_HOOK.get() {
            hook(false);
        }
    }
}

/// Called on the waiting thread when a wait begins (`true`) and when it
/// ends (`false`); waits nest.
static WAIT_HOOK: std::sync::OnceLock<fn(bool)> = std::sync::OnceLock::new();

/// Has `hook` told of every wait that [`waiting_for`] labels (the first
/// hook set stays): what holds a thread's place for running work can let
/// go of it while the thread only waits.
pub fn set_wait_hook(hook: fn(bool)) {
    let _ = WAIT_HOOK.set(hook);
}

thread_local! {
    static CURRENT: RefCell<Option<Token>> = const { RefCell::new(None) };
}

/// Makes `token` the current thread's token; returns the previous one.
pub fn install(token: Option<Token>) -> Option<Token> {
    CURRENT.with(|c| c.replace(token))
}

/// Makes `token` the current thread's token until the guard is dropped
/// (the one before is put back, also on a panic).
pub fn installed(token: Option<Token>) -> crate::ScopedRef<Option<Token>> {
    crate::ScopedRef::set(&CURRENT, token)
}

/// The current thread's token.
pub fn current() -> Option<Token> {
    CURRENT.with(|c| c.borrow().clone())
}

/// Whether the current thread's work was cancelled.
pub fn cancelled() -> bool {
    CURRENT.with(|c| c.borrow().as_ref().is_some_and(Token::is_cancelled))
}

/// `Err(Cancelled)` when the current thread's work was cancelled.
pub fn check() -> Result<()> {
    if cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

/// Checks every `every`-th call of a loop (`n` is the loop counter).
#[inline]
pub fn check_every(n: usize, every: usize) -> Result<()> {
    if n.is_multiple_of(every) {
        check()
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lock let go of a moment after it is asked for is taken without
    /// the thread having been put to sleep (it says what it waits for only
    /// when it is), and many threads taking it in turn each have it alone.
    #[test]
    fn a_lock_held_a_moment_is_taken_without_sleeping() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let m = std::sync::Arc::new(parking_lot::Mutex::new(0u32));
        let asking = std::sync::Arc::new(AtomicBool::new(false));
        let held = m.lock();
        let waiter = std::thread::spawn({
            let (m, asking) = (m.clone(), asking.clone());
            move || {
                install(Some(Token::new()));
                let mut slept = false;
                asking.store(true, Ordering::Release);
                let mut g = lock_briefly(&m, || {
                    slept = true;
                    String::new()
                });
                *g += 1;
                drop(g);
                slept
            }
        });
        while !asking.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
        drop(held);
        assert!(!waiter.join().unwrap(), "put to sleep for a lock let go at once");
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..2_000 {
                        *lock_briefly(&m, String::new) += 1;
                    }
                });
            }
        });
        assert_eq!(*m.lock(), 16_001);
    }

    #[test]
    fn tokens() {
        assert!(check().is_ok());
        let t = Token::new();
        let prev = install(Some(t.clone()));
        assert!(check().is_ok());
        t.cancel();
        assert!(matches!(check(), Err(Error::Cancelled)));
        install(prev);
        assert!(check().is_ok());
    }

    #[test]
    fn waits_are_shown_and_nest() {
        let t = Token::new();
        let prev = install(Some(t.clone()));
        assert!(t.waiting().is_none());
        {
            let _outer = waiting_for(|| "a leader".into());
            assert_eq!(t.waiting().unwrap().0, "a leader");
            {
                let _inner = waiting_for(|| "node b".into());
                assert_eq!(t.waiting().unwrap().0, "node b");
            }
            assert_eq!(t.waiting().unwrap().0, "a leader");
        }
        assert!(t.waiting().is_none());
        install(prev);
        // Without a token: nothing to record.
        let _nothing = waiting_for(|| unreachable!());
    }
}
