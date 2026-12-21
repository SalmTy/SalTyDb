//! The wire version: what two nodes tell each other first on every connection between them, and what becomes of one that speaks another.
//!
//! Every connection between nodes (consensus messages, snapshots sent a
//! piece at a time, forwarded requests, cells, cube moves) begins with the
//! one handshake of `frame`, and that begins with eight bytes each way: a
//! mark and the version, in a form that no release changes. The messages
//! that follow are read only by a node of the same version; one of another
//! is told so, by a message that names both versions, on both nodes.

use super::*;

/// The version of everything nodes send each other after it: the
/// handshake's messages, the frames and every message in them. It goes up
/// by one with every change to any of them, and nodes of different
/// versions do not talk to each other (a cluster is upgraded all at once).
pub(super) const WIRE_VERSION: u32 = 1;

/// What a connection between nodes begins with, before the version. (Read
/// as the length of a frame, as a release from before the version read
/// it, it is past any frame's size: such a node closes the connection.)
const MARK: [u8; 4] = *b"SDBW";

/// How long a node that speaks another version is left alone before a
/// connection to it is tried again: requests for it fail at once
/// meanwhile, with the message of the refusal.
pub(super) const WIRE_RETRY: Duration = Duration::from_secs(5);

/// How long the event log is spared a second line about the same node
/// (or, on the node reached, about connections of another version).
pub(super) const WIRE_WARN_EVERY: Duration = Duration::from_secs(60);

/// The first eight bytes of a connection, each way.
pub(super) fn opening(version: u32) -> [u8; 8] {
    let mut bytes = [0u8; 8];
    bytes[..4].copy_from_slice(&MARK);
    bytes[4..].copy_from_slice(&version.to_le_bytes());
    bytes
}

/// The first eight bytes of a connection between nodes of this release
/// (tests that speak to a node's peer port by hand).
#[cfg(feature = "test-support")]
pub fn wire_opening() -> [u8; 8] {
    opening(WIRE_VERSION)
}

/// Whether these bytes begin as an opening does.
pub(super) fn marked(opening: &[u8; 8]) -> bool {
    opening[..4] == MARK
}

/// The version an opening tells, when it is one.
pub(super) fn version_of(opening: &[u8; 8]) -> Option<u32> {
    let version = [opening[4], opening[5], opening[6], opening[7]];
    marked(opening).then(|| u32::from_le_bytes(version))
}

/// What both nodes say of a connection between two versions.
pub(super) fn mismatch(who: &str, theirs: u32, ours: u32) -> String {
    format!(
        "{who} speaks wire version {theirs} and this node speaks wire version {ours}: nodes of different releases do not talk to each other. Run the same release on every node (a cluster is upgraded all at once)."
    )
}

/// A node this one reached that speaks another version: when it is tried
/// again, when the event log was last told, and what was said.
#[derive(Default)]
pub(super) struct Refused(Mutex<Option<Refusal>>);

struct Refusal {
    until: Instant,
    warned: Instant,
    message: String,
}

impl Refused {
    /// The refusal that still stands at `now`: no connection is opened.
    pub(super) fn held(&self, now: Instant) -> Option<Error> {
        let held = self.0.lock();
        held.as_ref().filter(|r| now < r.until).map(|r| io_err(&r.message))
    }

    /// Notes that the node told another version, and tells the event log
    /// (once in `WIRE_WARN_EVERY` for a node).
    pub(super) fn refuse(&self, now: Instant, node: &str, address: &str, theirs: u32, ours: u32) -> Error {
        let message = mismatch(&format!("node {node} ({address})"), theirs, ours);
        let mut held = self.0.lock();
        let warned = held.as_ref().map(|r| r.warned).filter(|at| now.saturating_duration_since(*at) < WIRE_WARN_EVERY);
        if warned.is_none() {
            tracing::warn!(node = %node, address = %address, theirs, ours, "{message}");
        }
        *held = Some(Refusal { until: now + WIRE_RETRY, warned: warned.unwrap_or(now), message: message.clone() });
        io_err(message)
    }

    /// The node speaks this one's version (again).
    pub(super) fn clear(&self) {
        *self.0.lock() = None;
    }
}

/// Connections that reached this node and were refused for their version
/// since the event log was last told, and when that was.
#[derive(Default)]
pub(super) struct Turned(Mutex<(u64, Option<Instant>)>);

impl Turned {
    /// Counts one and tells the event log, once in `WIRE_WARN_EVERY` with
    /// the number since the last line (anything may connect to the port:
    /// a line for each would fill the log). Whether it told.
    pub(super) fn away(&self, now: Instant, from: &str, theirs: Option<u32>, ours: u32) -> bool {
        let mut turned = self.0.lock();
        turned.0 += 1;
        if turned.1.is_some_and(|at| now.saturating_duration_since(at) < WIRE_WARN_EVERY) {
            return false;
        }
        let refused = turned.0;
        match theirs {
            Some(theirs) => {
                let message = mismatch(&format!("a node connecting from {from}"), theirs, ours);
                tracing::warn!(from = %from, theirs, ours, refused, "{message} Its connections are refused.");
            }
            None => tracing::warn!(
                from = %from,
                ours,
                refused,
                "a connection to the cluster's port from {from} did not begin with a wire version (this node speaks wire version {ours}): a node of a release from before nodes told theirs, or no node at all. It is closed. Run the same release on every node (a cluster is upgraded all at once)."
            ),
        }
        *turned = (0, Some(now));
        true
    }
}

/// Reads what a refused connection still sends, for a moment: closed with
/// bytes unread, the refusal just written could be lost on its way.
pub(super) fn drain(s: &mut Wire, deadline: Instant) {
    let until = deadline.min(Instant::now() + Duration::from_secs(1));
    let (mut buf, mut total) = ([0u8; 1024], 0usize);
    while total <= MAX_HELLO {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || s.set_read_timeout(Some(left)).is_err() {
            return;
        }
        match s.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => total += n,
        }
    }
}
