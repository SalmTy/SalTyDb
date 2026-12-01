//! Diagnostic switches of the engine, read from the environment once.
//!
//! They are for watching one long evaluation from a terminal: what they
//! turn on is written to standard error, beside the program's own output,
//! not to the event log. Each is documented in `docs/rules.md`.

use std::sync::LazyLock;

fn set(name: &str) -> bool {
    std::env::var_os(name).is_some()
}

/// `SALTYDB_RULE_TRACE`: the rule engine's counters every 100,000 rule
/// cells, and the sets that were slow to list.
pub(crate) fn rule_trace() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| set("SALTYDB_RULE_TRACE"));
    *ON
}

/// `SALTYDB_RULE_CHAIN`: the cells being evaluated are recorded, and the
/// chain of them is printed when the recursion limit is reached.
pub(crate) fn rule_chain() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| set("SALTYDB_RULE_CHAIN"));
    *ON
}

/// `SALTYDB_CACHE_REPORT`: the sizes of the rule engine's caches after
/// each query.
pub(crate) fn cache_report() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| set("SALTYDB_CACHE_REPORT"));
    *ON
}
