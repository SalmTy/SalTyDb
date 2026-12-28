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
    first: parking_lot::Mutex<Option<String>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Unreached>> = const { RefCell::new(None) };
}

impl Unreached {
    /// The error, as it is told, once there was one.
    pub fn told(&self) -> Option<String> {
        self.0.any.load(Ordering::Acquire).then(|| self.0.first.lock().clone()).flatten()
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

fn note(e: &Error) {
    if !e.of_the_cluster() {
        return;
    }
    CURRENT.with(|c| {
        if let Some(Unreached(slot)) = &*c.borrow() {
            slot.first.lock().get_or_insert_with(|| e.to_string());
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
