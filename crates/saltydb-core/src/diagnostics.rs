//! Diagnostic switches of the engine: read from the environment when first
//! asked, and switched while the server runs (the `Loggers` resource's
//! `SalTyDB.RuleTrace`, `.RuleChain` and `.CacheReport`).
//!
//! What they turn on goes to the event log (target
//! `saltydb_core::diagnostics`), or to standard error in a program that has
//! no log (a test, a measurement). Each is documented in `docs/rules.md`.
//! A switch costs a load of a flag where it is asked: the rule engine asks
//! per rule cell.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;

/// The engine's diagnostic switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    /// `SALTYDB_RULE_TRACE`: the rule engine's counters every 100,000 rule
    /// cells, and the sets, statements, slices and expansions that were
    /// slow.
    RuleTrace,
    /// `SALTYDB_RULE_CHAIN`: the cells being evaluated are recorded, and the
    /// chain of them is told when the recursion limit is reached.
    RuleChain,
    /// `SALTYDB_CACHE_REPORT`: the sizes of the rule engine's caches after
    /// each query.
    CacheReport,
}

/// Each switch's state and environment variable, in the order of `Switch`.
static FLAGS: [AtomicBool; 3] = [AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false)];
const VARIABLES: [&str; 3] = ["SALTYDB_RULE_TRACE", "SALTYDB_RULE_CHAIN", "SALTYDB_CACHE_REPORT"];
static FROM_ENVIRONMENT: Once = Once::new();

impl Switch {
    fn flag(self) -> &'static AtomicBool {
        &FLAGS[self as usize]
    }
}

fn from_environment() {
    FROM_ENVIRONMENT.call_once(|| {
        for (flag, variable) in FLAGS.iter().zip(VARIABLES) {
            if std::env::var_os(variable).is_some() {
                flag.store(true, Ordering::Relaxed);
            }
        }
    });
}

/// Whether `switch` is on.
#[inline]
pub fn on(switch: Switch) -> bool {
    from_environment();
    switch.flag().load(Ordering::Relaxed)
}

/// Turns `switch` on or off, whatever the environment said.
pub fn set(switch: Switch, on: bool) {
    from_environment();
    switch.flag().store(on, Ordering::Relaxed);
}

/// Tells a diagnostic line: to the event log, or to standard error where
/// the program keeps no log.
#[cold]
pub fn say(line: std::fmt::Arguments<'_>) {
    if tracing::dispatcher::has_been_set() {
        tracing::info!(target: "saltydb_core::diagnostics", "{line}");
    } else {
        eprintln!("{line}");
    }
}

/// `format!`-style: a line of a diagnostic switch (see [`say`]).
#[macro_export]
#[doc(hidden)]
macro_rules! diag {
    ($($arg:tt)*) => {
        $crate::diagnostics::say(format_args!($($arg)*))
    };
}
