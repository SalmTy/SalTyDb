//! Threads for the parts of one piece of work (scans, kernels, merges).
//!
//! The parts run on the threads of one pool, kept between works: a thread
//! made for every part cost tens of microseconds each, which is what a
//! small scan takes, and nothing bounded how many there were. A part the
//! pool has no thread for is done on its caller's thread, there and then:
//! the parts of a work are independent of each other, and done one after
//! another they are done all the same. So is a part the system gives no
//! thread for (`std::thread::Scope::spawn` panics then, and a release
//! build aborts on a panic).
//!
//! A thread of the pool that has had no part for a while ends, and what it
//! kept for itself (the evaluator's thread-locals) goes with it.

use std::collections::VecDeque;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::{Condvar, Mutex};

/// A part's work, as a thread of the pool runs it.
type Job = Box<dyn FnOnce() + Send + 'static>;

/// A thread of the pool with no part for this long ends.
const IDLE: Duration = Duration::from_secs(10);

/// The threads parts run on.
pub struct Pool {
    state: Mutex<State>,
    work: Condvar,
    /// Threads at most.
    most: usize,
    /// While held, no new thread begins (tests: a machine whose processors
    /// are all taken).
    #[cfg(test)]
    late: Mutex<()>,
}

#[derive(Default)]
struct State {
    /// Parts handed to threads that wait (never more than wait).
    queue: VecDeque<Job>,
    /// Threads waiting for a part.
    idle: usize,
    threads: usize,
}

impl Pool {
    pub(crate) fn new(most: usize) -> Pool {
        Pool {
            state: Mutex::new(State::default()),
            work: Condvar::new(),
            most,
            #[cfg(test)]
            late: Mutex::new(()),
        }
    }

    /// The threads that wait for other nodes (see [`together`]): none a scan
    /// could have, as they do nothing but wait.
    fn waiting() -> &'static Pool {
        static POOL: std::sync::OnceLock<Pool> = std::sync::OnceLock::new();
        POOL.get_or_init(|| Pool::new(256))
    }

    /// The threads that read whole requests (see [`requests_together`]), no
    /// scan's either: a request starts scans and waits for them. As many as
    /// some batches at once are read by; past it each batch is read by its
    /// caller and the threads it has.
    fn readers() -> &'static Pool {
        static POOL: std::sync::OnceLock<Pool> = std::sync::OnceLock::new();
        POOL.get_or_init(|| Pool::new((crate::numa::cores() * 4).max(32)))
    }

    /// The pool of the process: twice the processors at most, which is
    /// where `cube::take_threads` stops giving a work more than one.
    fn shared() -> &'static Pool {
        static POOL: std::sync::OnceLock<Pool> = std::sync::OnceLock::new();
        POOL.get_or_init(|| Pool::new(crate::numa::cores() * 2))
    }

    /// Whether every thread the pool has waits for a part.
    #[cfg(test)]
    pub(crate) fn rests(&self) -> bool {
        let state = self.state.lock();
        state.idle == state.threads && state.queue.is_empty()
    }

    /// Threads the pool has now.
    #[cfg(test)]
    pub(crate) fn threads(&self) -> usize {
        self.state.lock().threads
    }

    /// Hands a part to a thread that waits, or to a new one; gives it back
    /// when there is neither.
    fn submit(&'static self, job: Job) -> Result<(), Job> {
        let mut state = self.state.lock();
        if state.idle > state.queue.len() {
            state.queue.push_back(job);
            drop(state);
            self.work.notify_one();
            return Ok(());
        }
        if state.threads >= self.most {
            return Err(job);
        }
        state.threads += 1;
        drop(state);
        let spawned = spawn_or_return(job, |theirs| {
            std::thread::Builder::new().name("saltydb-part".into()).spawn(move || {
                #[cfg(test)]
                drop(self.late.lock());
                let first = theirs.lock().take().expect("the thread's first part, taken once");
                drop(theirs);
                self.serve(first)
            })
        });
        spawned.map(drop).inspect_err(|_| self.state.lock().threads -= 1)
    }

    /// A thread of the pool: its first part, then those handed to it, until
    /// none has come for a while.
    fn serve(&self, first: Job) {
        first();
        crate::kept_threads::handed_back("a thread for the parts of a work");
        loop {
            let job = {
                let mut state = self.state.lock();
                state.idle += 1;
                loop {
                    if let Some(job) = state.queue.pop_front() {
                        state.idle -= 1;
                        break job;
                    }
                    if self.work.wait_for(&mut state, IDLE).timed_out() && state.queue.is_empty() {
                        state.idle -= 1;
                        state.threads -= 1;
                        return;
                    }
                }
            };
            job();
            crate::kept_threads::handed_back("a thread for the parts of a work");
        }
    }
}

/// The parts of a work still running, and how many panicked and were not
/// waited for.
#[derive(Default)]
struct Running {
    parts: Mutex<usize>,
    none: Condvar,
    panicked: AtomicUsize,
}

/// Where the parts of one work are started (see [`scope`]).
pub struct Scope<'scope, 'env: 'scope> {
    pool: &'static Pool,
    running: Arc<Running>,
    scope: PhantomData<&'scope mut &'scope ()>,
    env: PhantomData<&'env mut &'env ()>,
}

/// Runs `f`, which starts parts with [`spawn`], and returns once every
/// part is done: the parts may borrow what outlives the call, as the
/// threads of `std::thread::scope` may.
pub fn scope<'env, F, T>(f: F) -> T
where
    F: for<'scope> FnOnce(&'scope Scope<'scope, 'env>) -> T,
{
    scope_in(Pool::shared(), f)
}

/// [`scope`] on the threads of `pool`.
pub(crate) fn scope_in<'env, F, T>(pool: &'static Pool, f: F) -> T
where
    F: for<'scope> FnOnce(&'scope Scope<'scope, 'env>) -> T,
{
    /// Waits for the parts, whether `f` returned or panicked: they borrow
    /// from the caller until they are done.
    struct Wait<'a>(&'a Running);
    impl Drop for Wait<'_> {
        fn drop(&mut self) {
            let mut parts = self.0.parts.lock();
            while *parts > 0 {
                self.0.none.wait(&mut parts);
            }
        }
    }
    let scope = Scope { pool, running: Arc::default(), scope: PhantomData, env: PhantomData };
    let out = {
        let _wait = Wait(&scope.running);
        f(&scope)
    };
    if scope.running.panicked.load(Ordering::Relaxed) > 0 {
        panic!("a part of a work panicked");
    }
    out
}

/// A part started with [`spawn`]: on a thread of the pool, or done on the
/// caller's already (its result is in the slot either way).
pub struct Part<'scope, T>(Arc<Slot<T>>, Arc<Running>, PhantomData<&'scope ()>);

/// Where a part on a thread leaves its result.
pub struct Slot<T> {
    result: Mutex<Option<std::thread::Result<T>>>,
    done: Condvar,
}

impl<T> Part<'_, T> {
    /// The part's result (as `ScopedJoinHandle::join`).
    pub fn join(self) -> std::thread::Result<T> {
        let slot = self.0;
        let mut result = slot.result.lock();
        loop {
            if let Some(result) = result.take() {
                // (Its panic is the waiter's to see, however long before this
                // it was: the scope panicked too where it came first.)
                if result.is_err() {
                    self.1.panicked.fetch_sub(1, Ordering::Relaxed);
                }
                return result;
            }
            slot.done.wait(&mut result);
        }
    }
}

/// Runs `f` on a thread of the pool, or here, now, when it has none.
pub fn spawn<'scope, 'env, T, F>(scope: &'scope Scope<'scope, 'env>, f: F) -> Part<'scope, T>
where
    T: Send + 'scope,
    F: FnOnce() -> T + Send + 'scope,
{
    let slot = Arc::new(Slot { result: Mutex::new(None), done: Condvar::new() });
    let theirs = slot.clone();
    let running = scope.running.clone();
    // What the calling thread's work is: the part reads at its snapshot, is
    // cancelled with it, and reads where it reads (architecture A4: a rule
    // kernel's part read text cells and DB() lookups at the latest version,
    // and could not be cancelled).
    let carried = crate::context::Carried::capture();
    let job: Box<dyn FnOnce() + Send + 'scope> = Box::new(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| carried.run(f)));
        if result.is_err() {
            running.panicked.fetch_add(1, Ordering::Relaxed);
        }
        *theirs.result.lock() = Some(result);
        theirs.done.notify_all();
        // (Nothing of the part's is held once the work is told it is done.)
        drop(theirs);
        let mut parts = running.parts.lock();
        *parts -= 1;
        if *parts == 0 {
            running.none.notify_all();
        }
    });
    // SAFETY: the job borrows for 'scope, and a thread of the pool runs it
    // after this function returns. `scope_in` does not return (nor unwind)
    // before the count of running parts is back to zero, which this job
    // brings about as the last thing it does, after it has dropped the
    // closure and its hold on the result; the result itself is owned by the
    // `Part`, which does not outlive 'scope. A job the pool gives back is
    // run below, inside 'scope.
    let job: Job = unsafe { std::mem::transmute::<Box<dyn FnOnce() + Send + 'scope>, Job>(job) };
    *scope.running.parts.lock() += 1;
    if let Err(job) = scope.pool.submit(job) {
        job();
    }
    Part(slot, scope.running.clone(), PhantomData)
}

/// Does each of `work` with `f`, at the same time: requests to other nodes,
/// which are waited for and take no processor. The caller does the first
/// itself, threads that are kept do the others, and the caller does whatever
/// none of them has begun once it is done with its own.
///
/// A part is not left until the caller's own is over: a thread is asked for
/// for each of the others, and whichever begins, or is done with one, takes the
/// next. So no part begins later than on a thread of its own, also where the
/// first ones wait out a long time for nodes that are gone (unless as many
/// threads as there may be wait already).
///
/// No thread is waited for to begin. On a machine whose processors are all
/// taken a new one begins only after 50 ms and more, where one that waits is
/// woken at once: with a thread made for each shard, a transaction over two
/// took 100 ms for 3 for as long as something else was busy there.
pub fn together<T: Send, R: Send>(work: Vec<T>, f: impl Fn(T) -> R + Sync) -> Vec<std::thread::Result<R>> {
    together_in(Pool::waiting(), usize::MAX, work, f)
}

/// [`together`], no more than `most` of them at a time.
///
/// (As one ends the next begins, whichever is slow: a part that waits out its
/// time for a node that is gone holds up no other.)
pub fn together_at_most<T: Send, R: Send>(
    most: usize,
    work: Vec<T>,
    f: impl Fn(T) -> R + Sync,
) -> Vec<std::thread::Result<R>> {
    together_in(Pool::waiting(), most, work, f)
}

/// Does `work` on a thread of those that wait for other nodes, and does not
/// wait for it: work of its own, which takes nothing of the caller's. (With all
/// of them taken on a new thread, and on the caller's where the system gives
/// none: left out it would wait for what they wait for. So it is for callers
/// that have no request's context, as the threads that live with a database.)
pub fn beside(work: impl FnOnce() + Send + 'static) {
    beside_in(Pool::waiting(), work)
}

/// [`beside`] on the threads of `pool`.
fn beside_in(pool: &'static Pool, work: impl FnOnce() + Send + 'static) {
    let job: Job = Box::new(move || {
        // (Nobody waits to be told of a panic, which has been written out.)
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
    });
    let Err(job) = pool.submit(job) else { return };
    let started = spawn_or_return(job, |theirs| {
        std::thread::Builder::new().name("saltydb-beside".into()).spawn(move || {
            let job = theirs.lock().take().expect("the thread's work, taken once");
            job()
        })
    });
    if let Err(job) = started {
        job();
    }
}

/// [`together_at_most`] for whole requests (the reads of a batch), which work
/// and may start parts and work done together of their own: on threads that
/// are kept for them alone. Where all of those have work the caller does its
/// own by itself, one after another, so none waits for a thread that another
/// one's work holds.
pub fn requests_together<T: Send, R: Send>(
    most: usize,
    work: Vec<T>,
    f: impl Fn(T) -> R + Sync,
) -> Vec<std::thread::Result<R>> {
    together_in(Pool::readers(), most, work, f)
}

/// [`together`] on the threads of `pool`.
pub(crate) fn together_in<T: Send, R: Send>(
    pool: &'static Pool,
    most: usize,
    work: Vec<T>,
    f: impl Fn(T) -> R + Sync,
) -> Vec<std::thread::Result<R>> {
    /// The threads at the work now, and whether it is over: none begins then.
    #[derive(Default)]
    struct Helpers {
        state: Mutex<(usize, bool)>,
        none: Condvar,
    }
    /// Ends the work: waits for the threads at it, however the caller leaves.
    struct Over<'a>(&'a Helpers);
    impl Drop for Over<'_> {
        fn drop(&mut self) {
            let mut state = self.0.state.lock();
            state.1 = true;
            while state.0 > 0 {
                self.0.none.wait(&mut state);
            }
        }
    }
    let of = work.len();
    let results: Mutex<Vec<Option<std::thread::Result<R>>>> = Mutex::new((0..of).map(|_| None).collect());
    let left = Mutex::new(work.into_iter().enumerate());
    let next = || left.lock().next();
    let one = |(i, part): (usize, T)| {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(part)));
        results.lock()[i] = Some(result);
    };
    let rest = || {
        while let Some(part) = next() {
            one(part);
        }
    };
    let first = next();
    let helpers = Arc::new(Helpers::default());
    {
        let _over = Over(&helpers);
        let rest: &(dyn Fn() + Sync) = &rest;
        // SAFETY: a thread calls `rest` only between counting itself in, which
        // it does only while the work is not over, and counting itself out.
        // `_over` says that it is over and waits until none is counted before
        // what `rest` borrows is let go of, also where the caller unwinds. A
        // thread that begins later touches nothing but `helpers`, its own.
        let rest_of_others = unsafe { std::mem::transmute::<&(dyn Fn() + Sync), &'static (dyn Fn() + Sync)>(rest) };
        for _ in 1..of.min(most) {
            let (helpers, carried) = (helpers.clone(), crate::context::Carried::capture());
            let job = Box::new(move || {
                {
                    let mut state = helpers.state.lock();
                    if state.1 {
                        return;
                    }
                    state.0 += 1;
                }
                // (No panic comes out of it: each part's is its result.)
                carried.run(rest_of_others);
                let mut state = helpers.state.lock();
                state.0 -= 1;
                if state.0 == 0 {
                    helpers.none.notify_all();
                }
            });
            if pool.submit(job).is_err() {
                break;
            }
        }
        if let Some(first) = first {
            one(first);
        }
        rest();
    }
    results.into_inner().into_iter().map(|r| r.expect("every part is done")).collect()
}

/// Starts a thread with `spawn`, `work` handed to it through a slot (a
/// spawn that fails consumes what it was given, and the work is still to be
/// done): the work back when the system gives no thread (told once).
fn spawn_or_return<W, H>(work: W, spawn: impl FnOnce(Arc<Mutex<Option<W>>>) -> std::io::Result<H>) -> Result<H, W> {
    let slot = Arc::new(Mutex::new(Some(work)));
    spawn(slot.clone()).map_err(|e| {
        static TOLD: std::sync::Once = std::sync::Once::new();
        TOLD.call_once(|| tracing::warn!(error = %e, "no thread for a part of a work: done on the caller's"));
        slot.lock().take().expect("the work, not taken by a thread never started")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool(most: usize) -> &'static Pool {
        Box::leak(Box::new(Pool::new(most)))
    }

    #[test]
    fn parts_give_their_results() {
        let parts: Vec<u64> = scope(|s| {
            let running: Vec<_> = (0..8u64).map(|i| spawn(s, move || i * i)).collect();
            running.into_iter().map(|p| p.join().unwrap()).collect()
        });
        assert_eq!(parts, [0, 1, 4, 9, 16, 25, 36, 49]);
    }

    /// Parts that are not waited for one by one are done when the scope
    /// is, and write what they borrowed.
    #[test]
    fn a_scope_ends_with_its_parts() {
        let mut out = vec![0u64; 64];
        scope(|s| {
            for (i, slots) in out.chunks_mut(8).enumerate() {
                spawn(s, move || {
                    std::thread::sleep(Duration::from_millis(5));
                    slots.iter_mut().for_each(|x| *x = i as u64);
                });
            }
        });
        assert!(out.chunks(8).enumerate().all(|(i, c)| c.iter().all(|x| *x == i as u64)));
    }

    /// One work after another runs on the threads the first one made.
    /// (The four parts of a work wait for each other, so each has a thread
    /// of its own however late one begins.)
    #[test]
    fn threads_are_kept_between_works() {
        let pool = pool(8);
        let ids = |pool| {
            let all = std::sync::Barrier::new(4);
            scope_in(pool, |s| {
                let parts: Vec<_> = (0..4)
                    .map(|_| {
                        spawn(s, || {
                            all.wait();
                            std::thread::current().id()
                        })
                    })
                    .collect();
                parts.into_iter().map(|p| p.join().unwrap()).collect::<std::collections::HashSet<_>>()
            })
        };
        let first = ids(pool);
        assert_eq!((first.len(), pool.threads()), (4, 4));
        // (A thread counts as waiting a moment after its part is done.)
        while pool.state.lock().idle < 4 {
            std::thread::sleep(Duration::from_millis(1));
        }
        let second = ids(pool);
        assert_eq!(pool.threads(), 4);
        assert_eq!(first, second);
    }

    /// A pool with no thread to give: the parts are done on the caller's,
    /// those of a work started by a part too.
    #[test]
    fn a_busy_pool_leaves_parts_to_their_caller() {
        let pool = pool(2);
        let here = std::thread::current().id();
        let (on, inner): (Vec<_>, Vec<u64>) = scope_in(pool, |s| {
            let parts: Vec<_> = (0..5)
                .map(|_| {
                    spawn(s, || {
                        std::thread::sleep(Duration::from_millis(20));
                        // A work of the part's own, with the pool busy.
                        let inner: u64 = scope_in(pool, |s| {
                            let parts: Vec<_> = (1..=3u64).map(|i| spawn(s, move || i)).collect();
                            parts.into_iter().map(|p| p.join().unwrap()).sum()
                        });
                        (std::thread::current().id(), inner)
                    })
                })
                .collect();
            parts.into_iter().map(|p| p.join().unwrap()).unzip()
        });
        assert_eq!(pool.threads(), 2);
        // (The third part at least: a thread may be free again for a later one.)
        assert!(on.contains(&here));
        assert_eq!(inner, [6; 5]);
    }

    /// Requests to several nodes at once wait for no thread to begin: the
    /// caller does those that none has, each once, and a thread that begins
    /// later does none. (Each had a thread made for it that was waited for:
    /// with the processors taken by something else a transaction over two
    /// shards took 100 ms for 3.)
    #[test]
    fn work_done_together_waits_for_no_thread_to_begin() {
        let pool = pool(8);
        let late = pool.late.lock();
        let (tell, told) = std::sync::mpsc::channel();
        let caller = std::thread::spawn(move || {
            let done = together_in(pool, usize::MAX, vec![1, 2, 3], |n| (n * 2, std::thread::current().id()));
            tell.send(done.into_iter().map(|r| r.unwrap()).collect::<Vec<_>>()).unwrap();
        });
        let done = told.recv_timeout(Duration::from_secs(60)).expect("a thread that has not begun was waited for");
        let id = caller.thread().id();
        assert_eq!(done, [(2, id), (4, id), (6, id)]);
        caller.join().unwrap();
        assert_eq!(pool.threads(), 2);
        drop(late);
        while pool.state.lock().idle < 2 {
            std::thread::sleep(Duration::from_millis(1));
        }
        // With threads that wait: three at once, each of which waits for the
        // others, on the caller's thread and those two.
        let all = std::sync::Barrier::new(3);
        let on = together_in(pool, usize::MAX, vec![(); 3], |()| {
            all.wait();
            std::thread::current().id()
        });
        let on: std::collections::HashSet<_> = on.into_iter().map(|r| r.unwrap()).collect();
        assert!(on.contains(&std::thread::current().id()));
        assert_eq!((on.len(), pool.threads()), (3, 2));
    }

    /// The panic of one part is that part's result, on whichever thread, and
    /// the others are done; nothing to do is nothing done.
    #[test]
    fn a_panic_of_work_done_together_is_that_parts_result() {
        for most in [0, 4] {
            let done =
                together_in(
                    pool(most),
                    usize::MAX,
                    (0..4).collect(),
                    |n| if n % 2 == 0 { panic!("part {n}") } else { n },
                );
            let done: Vec<Option<i32>> = done.into_iter().map(|r| r.ok()).collect();
            assert_eq!(done, [None, Some(1), None, Some(3)], "{most} threads");
        }
        assert!(together_in(pool(1), usize::MAX, Vec::<u32>::new(), |n| n).is_empty());
    }

    /// No more at once than asked for, and none waits for a slow one beside it
    /// but those there is no place for: with the first held until the others
    /// are done, on one thread beside the caller's.
    #[test]
    fn work_done_together_is_bounded_and_goes_on_beside_a_slow_part() {
        let pool = pool(8);
        let (now, high, done) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
        let parts = together_in(pool, 2, (0..12).collect(), |n| {
            high.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            let until = std::time::Instant::now() + Duration::from_secs(60);
            while n == 0 && done.load(Ordering::SeqCst) < 11 && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            now.fetch_sub(1, Ordering::SeqCst);
            (n, done.fetch_add(1, Ordering::SeqCst))
        });
        let parts: Vec<(usize, usize)> = parts.into_iter().map(|p| p.unwrap()).collect();
        assert_eq!(parts[0], (0, 11), "the others waited for the first: {parts:?}");
        assert!(parts.iter().enumerate().all(|(i, p)| p.0 == i), "{parts:?}");
        assert_eq!((high.into_inner(), pool.threads()), (2, 1));
    }

    /// Work done beside its caller is not waited for, on a thread that is used
    /// again, also after a panic; with all of them taken it begins all the
    /// same.
    #[test]
    fn work_done_beside_its_caller_is_not_waited_for() {
        let pool = pool(1);
        let (tell, told) = std::sync::mpsc::channel();
        let (go, held) = std::sync::mpsc::channel::<()>();
        let first = tell.clone();
        beside_in(pool, move || {
            held.recv_timeout(Duration::from_secs(60)).expect("the caller waited for it");
            first.send(std::thread::current().id()).unwrap();
            panic!("amid the work");
        });
        let second = tell.clone();
        beside_in(pool, move || second.send(std::thread::current().id()).unwrap());
        let other = told.recv_timeout(Duration::from_secs(60)).expect("it waited for the thread that is taken");
        assert_ne!(other, std::thread::current().id());
        go.send(()).unwrap();
        let kept = told.recv_timeout(Duration::from_secs(60)).unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while !(pool.rests() && pool.threads() == 1) {
            assert!(std::time::Instant::now() < until, "{} threads kept", pool.threads());
            std::thread::sleep(Duration::from_millis(1));
        }
        // (Nothing of its caller's either.)
        crate::audit::act_as("rowan", || {
            beside_in(pool, move || {
                assert_eq!(crate::audit::acting(), None);
                tell.send(std::thread::current().id()).unwrap()
            })
        });
        assert_eq!((told.recv_timeout(Duration::from_secs(60)).unwrap(), pool.threads()), (kept, 1));
    }

    /// Whole requests that do work together of their own, on the threads that
    /// are all taken by them: each ends, done by its caller. One batch after
    /// another is read on the threads the first one made.
    #[test]
    fn requests_within_requests_wait_for_no_thread() {
        let pool = pool(3);
        for _ in 0..20 {
            let sums = together_in(pool, 8, (1..=8u64).collect(), |n| {
                let inner = together_in(pool, 4, vec![n; 4], |m| {
                    let parts =
                        scope_in(pool, |s| [spawn(s, move || m), spawn(s, move || m)].map(|p| p.join().unwrap()));
                    parts.iter().sum::<u64>()
                });
                inner.into_iter().map(|r| r.unwrap()).sum::<u64>()
            });
            assert_eq!(sums.into_iter().map(|r| r.unwrap()).collect::<Vec<_>>(), [8, 16, 24, 32, 40, 48, 56, 64]);
        }
        assert!(pool.threads() <= 3, "{}", pool.threads());
    }

    /// A part's panic reaches whoever waits for it, and the scope when
    /// nobody does; the pool's thread goes on.
    #[test]
    fn a_panic_is_seen_and_the_thread_goes_on() {
        let pool = pool(1);
        for wait in [0, 30] {
            let joined = scope_in(pool, |s| {
                let part = spawn(s, || -> u64 { panic!("in a part") });
                std::thread::sleep(Duration::from_millis(wait));
                part.join()
            });
            assert!(joined.is_err());
            std::thread::sleep(Duration::from_millis(50));
        }
        let unseen = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            scope_in(pool, |s| {
                spawn(s, || panic!("in a part"));
            })
        }));
        assert!(unseen.is_err());
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(scope_in(pool, |s| spawn(s, || 7).join().unwrap()), 7);
        assert_eq!(pool.threads(), 1);
    }

    /// A part works as its caller does: with its token and its user.
    #[test]
    fn a_part_carries_its_callers_work() {
        let token = crate::cancel::Token::default();
        let previous = crate::cancel::install(Some(token.clone()));
        token.cancel();
        let (cancelled, user) = crate::audit::act_as("rowan", || {
            scope(|s| spawn(s, || (crate::cancel::check().is_err(), crate::audit::acting())).join().unwrap())
        });
        crate::cancel::install(previous);
        assert!(cancelled);
        assert_eq!(user.as_deref(), Some("rowan"));
    }
}
