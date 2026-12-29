//! What a request has on the thread it is served on, beside what the engine
//! has there (see `saltydb_core::kept_threads`).

use saltydb_core::kept_threads::{register, work, Local};

#[cfg(test)]
mod tests;

/// This crate's thread-locals that are a request's own.
pub(crate) static LOCALS: &[Local] = &[
    Local { name: "saltydb-server/src/admission.rs PLACE", empty: || crate::admission::PLACE.get().0.is_null() },
    Local { name: "saltydb-server/src/batch.rs MADE", empty: || crate::batch::MADE.with_borrow(Option::is_none) },
    Local { name: "saltydb-server/src/batch.rs NESTED", empty: || !crate::batch::NESTED.get() },
    Local { name: "saltydb-server/src/rest/mod.rs PRINCIPAL", empty: || crate::rest::left().principal },
    Local { name: "saltydb-server/src/rest/mod.rs SESSIONS", empty: || crate::rest::left().sessions },
    Local { name: "saltydb-server/src/rest/mod.rs PLAIN", empty: || crate::rest::left().plain },
    Local { name: "saltydb-server/src/rest/mod.rs COMPACT", empty: || crate::rest::left().compact },
    Local { name: "saltydb-server/src/rest/mod.rs COMPACT_WRITTEN", empty: || crate::rest::left().compact_written },
    Local { name: "saltydb-server/src/rest/mod.rs ATTRIBUTES", empty: || crate::rest::left().attributes },
    Local { name: "saltydb-server/src/rest/mod.rs NOT_READ", empty: || crate::rest::left().not_read },
    Local {
        name: "saltydb-server/src/rest/ended.rs PUT_OFF",
        empty: || crate::rest::ended::PUT_OFF.with_borrow(Option::is_none),
    },
];

/// Has them looked through, and those of the processes (before the server
/// answers anything).
pub(crate) fn look_after_requests() {
    register(LOCALS);
    register(saltydb_ti::run::LOCALS);
}

/// `tokio::task::spawn_blocking`: on one of the runtime's threads, which
/// serve one request after another.
pub(crate) fn blocking<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> tokio::task::JoinHandle<R> {
    tokio::task::spawn_blocking(move || work("a request thread", f))
}
