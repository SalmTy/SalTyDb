//! What a piece of work asked of the other nodes of its cluster and did not
//! get.
//!
//! A process goes on after most errors: a cell that cannot be written is
//! skipped and the rest is committed. That is right for an error of the
//! process's own (an element that is not there, a cell a rule calculates) and
//! wrong for one of the cluster: with the leader of a cube's shard out of
//! reach, a run left out that cube's cells, or went on with 0 for the ones it
//! read, and committed the rest. Which of a run's many functions meets such an
//! error, and what it makes of it, differs; so it is written down where it
//! arises, whatever becomes of it on the way, and whoever runs the work asks
//! here (see [`Unreached::told`]).

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::error::{Error, Result};

/// The first error of the cluster a piece of work met.
#[derive(Debug, Clone, Default)]
pub struct Unreached(Arc<Slot>);

#[derive(Debug, Default)]
struct Slot {
    /// (Asked after every statement of a process: no lock where there is none.)
    any: AtomicBool,
    first: parking_lot::Mutex<Option<Error>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Unreached>> = const { RefCell::new(None) };
}

impl Unreached {
    /// Whether there was one.
    #[inline]
    pub fn any(&self) -> bool {
        self.0.any.load(Ordering::Acquire)
    }

    /// The error, as it is told, once there was one.
    pub fn told(&self) -> Option<String> {
        self.any().then(|| self.0.first.lock().as_ref().map(Error::to_string)).flatten()
    }

    /// Has the errors of the cluster met on this thread, and in work handed
    /// over from it, written down here until the guard is dropped.
    pub fn installed(&self) -> crate::ScopedRef<Option<Unreached>> {
        install(Some(self.clone()))
    }
}

/// Where this thread's errors of the cluster are written down, if anywhere.
pub(crate) fn current() -> Option<Unreached> {
    CURRENT.with(|c| c.borrow().clone())
}

pub(crate) fn install(to: Option<Unreached>) -> crate::ScopedRef<Option<Unreached>> {
    crate::ScopedRef::set(&CURRENT, to)
}

/// Runs `f` with its errors of the cluster written down nowhere: whoever
/// asked for it goes by what it answers alone (a commit, whose answer says
/// what became of it; cells read ahead that are read again when needed).
pub fn apart<R>(f: impl FnOnce() -> R) -> R {
    let _apart = install(None);
    f()
}

/// An answer as it is, its error written down if it is one of the cluster.
pub fn noted<T>(answer: Result<T>) -> Result<T> {
    if let Err(e) = &answer {
        note(e);
    }
    answer
}

/// Runs `f` and tells the first error of the cluster it met, whatever `f`
/// made of it: for work whose outcome is kept. (Written down where this
/// thread's are as well.)
pub fn heard<R>(f: impl FnOnce() -> R) -> (R, Option<Error>) {
    let work = Unreached::default();
    let made = {
        let _installed = work.installed();
        f()
    };
    let first = work.0.first.lock().take();
    if let Some(e) = &first {
        note(e);
    }
    (made, first)
}

/// Whether the work of this thread has met one already: what is left of work
/// that comes to nothing then need not ask, and wait, for each cell in turn.
pub fn met() -> bool {
    CURRENT.with(|c| c.borrow().as_ref().is_some_and(|u| u.0.any.load(Ordering::Acquire)))
}

/// An error of the cluster once more (see [`Error::of_the_cluster`]).
pub(crate) fn same(e: &Error) -> Option<Error> {
    match e {
        Error::Cluster { sent, message } => Some(Error::Cluster { sent: *sent, message: message.clone() }),
        Error::Remote(why) => Some(Error::Remote(why.clone())),
        _ => None,
    }
}

fn note(e: &Error) {
    if !e.of_the_cluster() {
        return;
    }
    CURRENT.with(|c| {
        if let Some(Unreached(slot)) = &*c.borrow() {
            let mut first = slot.first.lock();
            if first.is_none() {
                *first = same(e);
            }
            drop(first);
            slot.any.store(true, Ordering::Release);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn away() -> Result<()> {
        Err(Error::Cluster { sent: false, message: "no leader".into() })
    }

    /// The first error of the cluster is kept, also of work on another
    /// thread; those of the work's own are not, nor those of work done apart.
    #[test]
    fn the_first_error_of_the_cluster_is_kept() {
        let _ = noted(away());
        let work = Unreached::default();
        {
            let _installed = work.installed();
            let _ = noted::<()>(Err(Error::RuleApplies));
            let _ = apart(|| noted(away()));
            assert_eq!(work.told(), None);
            let carried = crate::context::Carried::capture();
            std::thread::scope(|s| {
                s.spawn(move || carried.run(|| noted(away()).unwrap_err()));
            });
            let _ = noted::<()>(Err(Error::Remote("later".into())));
        }
        let _ = noted::<()>(Err(Error::Remote("after".into())));
        assert_eq!(work.told().as_deref(), Some("Cluster: not sent: no leader."));
    }
}
