//! What a node's consensus groups went through, told where a test's wait
//! for them runs out (`Cluster::consensus_report`): terms, leaders, votes
//! asked and served with the time each step took, connections opened. A
//! server built without `test-support` keeps none of it.

#[cfg(feature = "test-support")]
use {parking_lot::Mutex, std::time::Instant};

/// Lines kept (the older go).
#[cfg(feature = "test-support")]
const KEPT: usize = 2000;

#[derive(Default)]
pub(super) struct Story {
    #[cfg(feature = "test-support")]
    lines: Mutex<std::collections::VecDeque<(Instant, String)>>,
}

impl Story {
    /// Adds a line (`line` is not called where nothing is kept).
    #[cfg_attr(not(feature = "test-support"), allow(unused_variables))]
    pub(super) fn tell(&self, line: impl FnOnce() -> String) {
        #[cfg(feature = "test-support")]
        {
            let line = (Instant::now(), line());
            let mut lines = self.lines.lock();
            if lines.len() == KEPT {
                lines.pop_front();
            }
            lines.push_back(line);
        }
    }

    /// The lines kept, each with how long ago it was, the newest last.
    #[cfg(feature = "test-support")]
    pub(super) fn told(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        for (at, line) in self.lines.lock().iter() {
            let _ = writeln!(out, "  {:>7.3} s ago: {line}", at.elapsed().as_secs_f64());
        }
        out
    }
}
