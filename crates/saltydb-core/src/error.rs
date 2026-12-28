use serde::{Deserialize, Serialize};
use thiserror::Error;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Engine errors. Variants are specific enough for the REST layer to map
/// them onto the reference server's status codes and error codes.
///
/// Every text is a sentence: a capital first and a full stop last (the
/// style of the texts clients read beside them). The kind of failure, where
/// the text names one, comes before a colon; the detail after it is the
/// fragment a caller gave (`Error::invalid("cells of ...")`), lower case,
/// with the full stop added here ([`sentence_end`]); the REST layer makes a
/// detail it sends alone a sentence ([`sentence`]). What a caller does
/// about an error is decided by its variant, never by its text.
///
/// The same value on both ends of a connection between nodes (serialized
/// as it is), so a request answers alike wherever it came in.
#[derive(Debug, Error, Serialize, Deserialize)]
pub enum Error {
    /// `kind` is the kind of object (`Dimension`, `Element`, ...: the
    /// collection types of the REST API); `name` the object name as requested.
    #[error("{kind} '{name}' does not exist.")]
    NotFound {
        #[serde(deserialize_with = "kind")]
        kind: Kind,
        name: String,
    },

    #[error("{kind} '{name}' already exists.")]
    AlreadyExists {
        #[serde(deserialize_with = "kind")]
        kind: Kind,
        name: String,
    },

    #[error("'{name}' is not a valid {kind} name.")]
    InvalidName {
        #[serde(deserialize_with = "kind")]
        kind: Kind,
        name: String,
    },

    #[error("Invalid operation: {}", sentence_end(.0))]
    Invalid(String),

    /// A query's evaluation failed as the reference server's runtime
    /// errors do (code 248); the text after "MDX runtime error: ".
    #[error("Invalid operation: MDX runtime error: {}", sentence_end(.0))]
    MdxRuntime(String),

    /// A value cannot be stored in a cell or attribute of another type.
    #[error("Type mismatch: {}", sentence_end(.0))]
    TypeMismatch(String),

    /// A leaf element would get two different types within a dimension.
    #[error("Conflicting leaf types: {0}.")]
    LeafTypeConflict(String),

    /// One name would be a leaf and a consolidation of a dimension.
    #[error("A leaf and a consolidation cannot have one name: {}", sentence_end(.0))]
    LeafConsolidation(String),

    /// A consolidation in the `Leaves` hierarchy.
    #[error("The Leaves hierarchy holds leaves only.")]
    LeavesConsolidation,

    #[error("Adding '{child}' under '{parent}' would make a cycle.")]
    Cycle { parent: String, child: String },

    #[error("'{child}' is already a child of '{parent}'.")]
    DuplicateEdge { parent: String, child: String },

    #[error("The cell is a consolidation and cannot be written: {0}.")]
    ConsolidatedWrite(String),

    /// The cell is calculated by a rule.
    #[error("A rule calculates this cell: it cannot be written.")]
    RuleApplies,
    #[error("'{0}' is a string element: a consolidation's children are numbers.")]
    TextComponent(String),

    /// A string cell cannot be written (e.g. a string rule calculates it).
    #[error("This string cell cannot be written (a rule calculates it).")]
    StringCellUpdate,

    /// Not permitted by object security: what was refused (the error code
    /// clients act on) and the text.
    #[error("{message}")]
    AccessDenied { denial: Denial, message: String },

    /// What is asked needs its user to have given their credentials lately
    /// (`Security.ReauthMinutes`): sent again, the request is let through.
    /// (What is asked, as a sentence's subject.)
    #[error("{0} needs your credentials given lately (Security.ReauthMinutes): send them with the request.")]
    SignInAgain(String),

    /// A spreading command cannot update the cell.
    #[error("The spreading reaches a cell that cannot be written.")]
    NotUpdatable,
    /// A write conflicts with a consolidation hold (the reference server code 184).
    #[error("{0}")]
    ConsolidationHold(String),
    /// A relative spread's reference does not fit the target (the reference server code 185).
    #[error("The spreading's reference does not fit the cells it is applied to.")]
    SpreadConsolidationRule,

    #[error("The cell names {got} elements; the cube has {expected} dimensions.")]
    WrongArity { expected: usize, got: usize },

    /// A dimension is still used by a cube.
    #[error("{0}: it cannot be deleted.")]
    InUse(String),

    /// A writer waited too long for a transaction holding a cube.
    #[error("Timed out waiting for the lock on cube '{0}'.")]
    LockTimeout(String),

    /// A writer's wait for a lock closed a cycle of transactions waiting
    /// for each other (see `deadlock`): it gave up so the others go on.
    #[error("Deadlock: gave up waiting for {0}, held by a transaction that waits for this one.")]
    Deadlock(String),

    /// The work was cancelled (the cancel action on `Threads('id')`).
    #[error("The work was cancelled.")]
    Cancelled,

    /// A query would need more memory than allowed (code 88).
    #[error("The query needs more memory than it is allowed ({0}).")]
    MemoryLimit(String),

    /// A write would take one user's sandboxes past the changed cells they
    /// may hold together (code 88).
    #[error("The sandboxes cannot take the cells: {}", sentence_end(.0))]
    SandboxFull(String),

    #[error("Configuration error: {}", sentence_end(.0))]
    Config(String),

    /// The write-ahead log could not be written, read or replayed.
    #[error("Write-ahead log: {}", sentence_end(.0))]
    Log(String),

    /// A file of stored data (a checkpoint, a run, a snapshot, an image
    /// sent by another node) is damaged, or could not be made.
    #[error("Stored data: {}", sentence_end(.0))]
    Stored(String),

    /// The cluster cannot serve the request now: no leader, no quorum, a
    /// node that stopped answering. `sent` is whether the request may
    /// have reached the node it was for: one that did not can be sent
    /// again without being applied twice.
    #[error("Cluster: {}{}", if *.sent { "" } else { "not sent: " }, sentence_end(.message))]
    Cluster { sent: bool, message: String },

    /// Another node answered what it was asked with something that cannot
    /// be right, or has not caught up with what this node needs of it.
    #[error("Another node: {}", sentence_end(.0))]
    Remote(String),

    /// (Sent to another node as [`Error::Remote`]: see [`Error::sent`].)
    #[error("I/O error: {}", sentence_end(&.0.to_string()))]
    #[serde(skip)]
    Io(#[from] std::io::Error),
}

/// What object security refused, with the reference server's error code
/// ([`Denial::code`]) and the text said unless another is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Denial {
    /// 63: an administrator's (or the owner's) to do.
    NoAdmin,
    /// 64: no `LOCK` right.
    NoLock,
    /// 65: no `READ` right.
    NoRead,
    /// 67: no `WRITE` right, or the object is locked.
    NoWrite,
    /// 144: no write access to the cube.
    CubeNoWrite,
    /// 146: the cube is locked.
    CubeLocked,
    /// 149: no access to the cell or to an element of it.
    Cell,
    /// 179: a read-only user writes no cells.
    ReadOnlyUser,
    /// 238: the cell is written only under a data reservation.
    ReservationNeeded,
    /// 239: another user reserved the cell.
    Reserved,
    /// 285: a cell no one writes (a built-in group's right).
    StringCell,
    /// 278: anything else.
    Other,
}

impl Denial {
    /// The error code clients act on.
    pub fn code(self) -> &'static str {
        match self {
            Denial::NoAdmin => "63",
            Denial::NoLock => "64",
            Denial::NoRead => "65",
            Denial::NoWrite => "67",
            Denial::CubeNoWrite => "144",
            Denial::CubeLocked => "146",
            Denial::Cell => "149",
            Denial::ReadOnlyUser => "179",
            Denial::ReservationNeeded => "238",
            Denial::Reserved => "239",
            Denial::StringCell => "285",
            Denial::Other => "278",
        }
    }

    /// The text said unless another is given.
    pub fn message(self) -> &'static str {
        match self {
            Denial::NoAdmin => "ObjectSecurityNoAdminRights",
            Denial::NoLock => "ObjectSecurityNoLockRights",
            Denial::NoRead => "ObjectSecurityNoReadRights",
            Denial::NoWrite => "ObjectSecurityNoWriteRights",
            Denial::CubeNoWrite => "No write access to the cube.",
            Denial::CubeLocked => "The cube is locked: its cells cannot be written.",
            Denial::Cell => "No write access to the cell.",
            Denial::ReadOnlyUser => "SystemServerReadOnlyUserCanotWrite",
            Denial::ReservationNeeded => "The cell can be written only under a data reservation, and none is held.",
            Denial::Reserved => "The cell is in a region another user has reserved.",
            Denial::StringCell => "StringCellUpdateError",
            Denial::Other => "Access denied.",
        }
    }
}

/// A kind of object (an alias: serde would take a `&str` field as borrowed
/// from what it reads).
type Kind = &'static str;

/// A kind of object read from another node: the engine's own kinds as
/// they are, any other kept once (the same `&'static str` for the same
/// text) while few and short, and `Object` past that: what is kept is
/// bounded, at most `KEPT` texts of `LONGEST` bytes. (A node that has
/// not proven itself is read no such error: a handshake between nodes
/// reads the one error it is refused with and no other.)
fn kind<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<&'static str, D::Error> {
    const KNOWN: &[&str] = &[
        "Alias",
        "Annotation",
        "ApplicationContextFacet",
        "Cellset",
        "Chore",
        "ChoreTask",
        "Cube",
        "Database",
        "Dimension",
        "Drillthrough",
        "Edge",
        "Element",
        "ElementAttribute",
        "ErrorLogFile",
        "Group",
        "Hierarchy",
        "Level",
        "Member",
        "Node",
        "Process",
        "ProcessDebugContext",
        "ProcessDebugContextBreakpoint",
        "Property",
        "Reservation",
        "Sandbox",
        "Session",
        "Subset",
        "Thread",
        "Token",
        "Tuple",
        "User",
        "View",
    ];
    const KEPT: usize = 64;
    const LONGEST: usize = 64;
    static KINDS: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let text = std::borrow::Cow::<str>::deserialize(d)?;
    if let Some(k) = KNOWN.iter().find(|k| **k == text) {
        return Ok(k);
    }
    let mut kinds = KINDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = kinds.iter().find(|k| **k == text) {
        return Ok(k);
    }
    if kinds.len() >= KEPT || text.len() > LONGEST {
        return Ok("Object");
    }
    let k: &'static str = Box::leak(text.into_owned().into_boxed_str());
    kinds.push(k);
    Ok(k)
}

/// Says that the rest of a write was made (see [`Error::partly`]).
const PARTLY: &str = "its cells were not written, those of the other cubes were";

/// How many times a publish is worked out again when a rule came to
/// calculate one of its cells meanwhile (see [`Error::is_rule_race`]).
pub const RULE_RACE_ATTEMPTS: usize = 16;

impl From<saltydb_store::Error> for Error {
    fn from(e: saltydb_store::Error) -> Self {
        match e {
            saltydb_store::Error::Stored(s) => Error::Stored(s),
            saltydb_store::Error::Io(e) => Error::Io(e),
        }
    }
}

/// A text ending as a sentence ends: with its own `.`, `!` or `?`, or a
/// full stop added.
pub fn sentence_end(text: &str) -> std::borrow::Cow<'_, str> {
    if text.is_empty() || text.ends_with(['.', '!', '?']) {
        std::borrow::Cow::Borrowed(text)
    } else {
        std::borrow::Cow::Owned(format!("{text}."))
    }
}

/// A text as a sentence: its first letter a capital and [`sentence_end`].
pub fn sentence(text: &str) -> String {
    let ended = sentence_end(text);
    let mut chars = ended.chars();
    match chars.next() {
        Some(first) if first.is_lowercase() => first.to_uppercase().chain(chars).collect(),
        _ => ended.into_owned(),
    }
}

impl Error {
    /// The error for a change or an action `Security.ReauthMinutes`
    /// guards, asked for by a session whose user gave their credentials
    /// longer ago.
    pub fn sign_in_again(what: &str) -> Error {
        Error::SignInAgain(what.to_string())
    }

    /// The error as another node is told it: an I/O error here is another
    /// node's there (whatever asked may try again), every other as it is.
    pub fn sent(self) -> Error {
        match self {
            Error::Io(e) => Error::Remote(format!("I/O error: {e}")),
            e => e,
        }
    }

    /// Refused by object security, with the denial's own text.
    pub fn denied(denial: Denial) -> Error {
        Error::AccessDenied { denial, message: denial.message().to_string() }
    }

    /// Refused by object security, with another text.
    pub fn denied_as(denial: Denial, message: impl Into<String>) -> Error {
        Error::AccessDenied { denial, message: message.into() }
    }

    /// A write refused because a rule came to calculate its cell between
    /// the check of a publish and its writes: the publish is worked out
    /// again (at most [`RULE_RACE_ATTEMPTS`] times).
    pub fn is_rule_race(&self) -> bool {
        matches!(self, Error::RuleApplies | Error::StringCellUpdate)
    }

    /// Whether the cluster is what failed: a node that was not reached or did
    /// not answer, no leader or no majority, a node that is behind or stops.
    /// (Nothing is wrong with what was asked: asked later, it may be done.)
    pub fn of_the_cluster(&self) -> bool {
        matches!(self, Error::Cluster { .. } | Error::Remote(_))
    }

    /// A write some of whose cubes were written: `cube` had left the shard by
    /// then. (Its increments would count twice, were it sent again whole.)
    pub fn partly(cube: &str) -> Error {
        Error::Invalid(format!("cube '{cube}' left the shard while the write was applied: {PARTLY}"))
    }

    /// Whether some of what was asked was made (see [`Error::partly`]).
    pub fn made_in_part(&self) -> bool {
        matches!(self, Error::Invalid(why) if why.contains(PARTLY))
    }

    pub fn not_found(kind: &'static str, name: impl Into<String>) -> Self {
        Error::NotFound { kind, name: name.into() }
    }

    pub fn exists(kind: &'static str, name: impl Into<String>) -> Self {
        Error::AlreadyExists { kind, name: name.into() }
    }

    pub fn invalid(msg: impl Into<String>) -> Self {
        Error::Invalid(msg.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every variant's text, with a detail given as callers give it (a
    /// lower-case fragment without a full stop).
    fn every_variant() -> Vec<Error> {
        let d = || "cells of 'x' are read elsewhere".to_string();
        vec![
            Error::not_found("Element", "Jan"),
            Error::exists("Element", "Jan"),
            Error::InvalidName { kind: "Cube", name: "a/b".into() },
            Error::Invalid(d()),
            Error::MdxRuntime(d()),
            Error::TypeMismatch(d()),
            Error::LeafTypeConflict(d()),
            Error::LeafConsolidation(d()),
            Error::LeavesConsolidation,
            Error::Cycle { parent: "Q1".into(), child: "Year".into() },
            Error::DuplicateEdge { parent: "Q1".into(), child: "Jan".into() },
            Error::ConsolidatedWrite(d()),
            Error::RuleApplies,
            Error::TextComponent("Note".into()),
            Error::StringCellUpdate,
            Error::denied(Denial::Other),
            Error::denied_as(Denial::Other, "Debugging requires administrator rights."),
            Error::sign_in_again("This action"),
            Error::NotUpdatable,
            Error::ConsolidationHold("The cell is held.".into()),
            Error::SpreadConsolidationRule,
            Error::WrongArity { expected: 2, got: 1 },
            Error::InUse("Dimension 'Region' is used by a cube".into()),
            Error::LockTimeout("Sales".into()),
            Error::Deadlock("cube 'Sales'".into()),
            Error::Cancelled,
            Error::MemoryLimit("2 GB".into()),
            Error::SandboxFull(d()),
            Error::Config(d()),
            Error::Log(d()),
            Error::Stored(d()),
            Error::Cluster { sent: true, message: d() },
            Error::Cluster { sent: false, message: d() },
            Error::Remote(d()),
            Error::Io(std::io::Error::other("disk full")),
        ]
    }

    #[test]
    fn every_text_is_a_sentence() {
        for e in every_variant() {
            let t = e.to_string();
            let first = t.chars().next().unwrap();
            assert!(first.is_uppercase() || first == '\'', "{e:?} does not start as a sentence: {t}");
            assert!(t.ends_with('.') && !t.ends_with(".."), "{e:?} does not end as a sentence: {t}");
        }
    }

    /// An error read back on another node is the one written: its variant,
    /// its fields (a kind of object, a denial's code) and its text.
    #[test]
    fn every_error_crosses_to_another_node_as_it_is() {
        let mut every = every_variant();
        every.push(Error::not_found("Token", "t1"));
        every.push(Error::exists("Reservation", "r1"));
        every.push(Error::InvalidName { kind: "Alias", name: "a/b".into() });
        // (A text of the reference server's, not a sentence.)
        every.push(Error::denied(Denial::StringCell));
        for e in every.into_iter().map(Error::sent) {
            let json = serde_json::to_string(&e).unwrap();
            let back: Error = serde_json::from_str(&json).unwrap();
            assert_eq!(format!("{back:?}"), format!("{e:?}"));
            assert_eq!(back.to_string(), e.to_string());
            if let (Error::AccessDenied { denial: a, .. }, Error::AccessDenied { denial: b, .. }) = (&back, &e) {
                assert_eq!(a.code(), b.code());
            }
        }
        let back: Error =
            serde_json::from_str(&serde_json::to_string(&Error::not_found("Token", "t1")).unwrap()).unwrap();
        assert!(matches!(back, Error::NotFound { kind: "Token", .. }), "{back:?}");
    }

    /// Kinds of object read from another node are kept within bounds: a
    /// long or a thousandth unknown kind is read as `Object` (a peer that
    /// sent a new kind in every error kept every text for good, and each
    /// lookup searched them all).
    #[test]
    fn unknown_kinds_from_another_node_are_bounded() {
        let read = |kind: &str| -> &'static str {
            let json = format!(r#"{{"NotFound":{{"kind":{kind:?},"name":"x"}}}}"#);
            match serde_json::from_str::<Error>(&json).unwrap() {
                Error::NotFound { kind, .. } => kind,
                e => panic!("{e:?}"),
            }
        };
        assert_eq!(read("Cube"), "Cube");
        assert_eq!(read(&"k".repeat(65)), "Object");
        let first = read("Gadget");
        assert_eq!(first, "Gadget");
        assert!(std::ptr::eq(first, read("Gadget")));
        let mut last = "";
        for i in 0..1000 {
            last = read(&format!("Kind{i}"));
        }
        assert_eq!(last, "Object");
        assert_eq!(read("Element"), "Element");
    }

    #[test]
    fn an_io_error_is_sent_as_another_nodes() {
        let e = Error::Io(std::io::Error::other("disk full")).sent();
        assert!(matches!(&e, Error::Remote(m) if m == "I/O error: disk full"), "{e:?}");
    }

    #[test]
    fn the_write_ahead_log_is_not_called_a_transaction_log() {
        assert_eq!(Error::Log("a record cut short".into()).to_string(), "Write-ahead log: a record cut short.");
    }

    #[test]
    fn a_fragment_is_made_a_sentence_once() {
        assert_eq!(sentence("cells of 'x' are read elsewhere"), "Cells of 'x' are read elsewhere.");
        assert_eq!(sentence("Already one."), "Already one.");
        assert_eq!(sentence("why?"), "Why?");
        assert_eq!(sentence("'x' is not known"), "'x' is not known.");
        assert_eq!(sentence(""), "");
        assert_eq!(Error::invalid("done.").to_string(), "Invalid operation: done.");
    }
}
