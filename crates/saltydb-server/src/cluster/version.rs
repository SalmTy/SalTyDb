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
///
/// * 1: the version itself.
/// * 2: the cells of messages as columns of bytes, a page of a cube as one
///   block (lists before).
/// * 3: an error as the engine's own error (a struct of a kind and a
///   text before), a refusal in a handshake as its own message, a command
///   of a consensus entry as one of a write, a batch or a piece, and the
///   cells of a prepared transaction as one frame at their ids (a name a
///   position a cell before).
/// * 4, of messages: the members of a group with the entry that made them so
///   (its voters alone before), a group's change of members with the asking
///   node's catalog position, the nodes another one knows, a node asked for
///   its number and given one, the end of a node's log of the catalog with
///   the cubes it knows owned, since where in its shard's log a write's
///   transaction owns each cube, and in the handshake the number of which
///   cluster the connection is for; cells read for a right, each told
///   whether it rests on a cell that has no value (`ReadCellsTelling`,
///   answered `CellsToldAt`), and a cell at totals made for a query
///   (`ReadTotal`, answered `CellsAt`, or `CellsToldAt` where it is read
///   for a right), both with the sandbox they are read through, as
///   `ReadCells` had it, and so the leaves beneath a cell (`LeafCells`); a
///   sandbox with an entry of the catalog as of which it was there; and a
///   query with whether its cells' rule flags and picklists are wanted, its
///   cellset with whether they were left out; and how far the catalog is
///   committed, asked of its leader, which answers once a majority
///   acknowledges it (`CatalogCommitted`).
///
///   Not a message, but a reason of its own to keep the nodes of releases
///   before it out: what a new cube of attributes gives the groups is worked
///   out by each node as it applies the change, and from this version on one
///   of the users or of the groups gives none a right (every group had
///   `WRITE`). Nodes of both would have had different rights. So is what
///   goes with a deleted cube of its cell security and its overlay.
pub(super) const WIRE_VERSION: u32 = 4;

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

/// What a node that did not tell its version in a handshake this one
/// began is said to be. One that sends nothing in time is busy or frozen,
/// whatever it runs (a release from before the version reads the mark as
/// a frame too large and closes at once); one that closes may be
/// restarting or full as well as of such a release.
pub(super) fn untold(ours: u32, e: &std::io::Error) -> String {
    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) {
        return format!("the node accepted the connection and did not answer in time (it is busy or frozen): {e}");
    }
    format!(
        "the node closed the connection before it told its wire version (this node speaks wire version {ours}): it is restarting or has no room for another connection, or it runs a release from before nodes told theirs (in that case run the same release on every node): {e}"
    )
}

/// What this node knows of the wire version of a node it connects to:
/// whether it may be connected to now, and by how many requests at once.
///
/// While the version is not known (at the start, after the node could
/// not be reached, and each time a refusal lapses) one request connects
/// and the others made meanwhile wait for what it finds: a node of
/// another version is reached once, not once for every request under
/// way. A node known to speak this version is connected to freely.
#[derive(Default)]
pub(super) struct Refused {
    known: Mutex<Known>,
    /// Held by the request that finds out.
    first: Mutex<()>,
}

#[derive(Default)]
struct Known {
    told: Told,
    /// The attempts to find out that failed without a version told, and
    /// what the last of them failed with.
    tries: u64,
    failed: String,
}

#[derive(Default)]
enum Told {
    /// Not known (yet, or any more).
    #[default]
    Nothing,
    /// This node's version.
    Same,
    /// Another: when it is tried again, when the event log was last
    /// told, and what was said.
    Other(Refusal),
}

struct Refusal {
    until: Instant,
    warned: Instant,
    message: String,
}

/// What a request for the node meets.
enum Standing {
    /// A refusal that still stands.
    Held(Error),
    /// A node of this version.
    Open,
    /// A version not known, after this many failed attempts.
    Unknown(u64),
}

/// The one request that connects to a node whose version is not known,
/// for as long as it takes: the others wait for it.
pub(super) struct Turn<'a> {
    wire: &'a Refused,
    _first: parking_lot::MutexGuard<'a, ()>,
}

impl Turn<'_> {
    /// The attempt failed with `e`: when it left the version unknown
    /// (the node is down, or it refused this one for another reason),
    /// the requests that waited fail with the same and do not each try.
    pub(super) fn failed(&self, e: &Error) {
        let Error::Cluster { message, .. } = e else { return };
        let mut known = self.wire.known.lock();
        known.tries += 1;
        known.failed.clone_from(message);
    }
}

impl Refused {
    fn standing(&self, now: Instant) -> Standing {
        let known = self.known.lock();
        match &known.told {
            Told::Other(r) if now < r.until => Standing::Held(io_err(&r.message)),
            Told::Same => Standing::Open,
            Told::Nothing | Told::Other(_) => Standing::Unknown(known.tries),
        }
    }

    /// The refusal that still stands at `now`: no connection is opened.
    #[cfg(test)]
    pub(super) fn held(&self, now: Instant) -> Option<Error> {
        match self.standing(now) {
            Standing::Held(e) => Some(e),
            Standing::Open | Standing::Unknown(_) => None,
        }
    }

    /// Asks to connect to the node. An error while a refusal stands, and
    /// for a request that waited for another's attempt which failed (its
    /// error); otherwise the caller connects, holding the turn it is
    /// given when it is the one to find the version out.
    pub(super) fn turn(&self) -> Result<Option<Turn<'_>>> {
        let tries = match self.standing(Instant::now()) {
            Standing::Held(e) => return Err(e),
            Standing::Open => return Ok(None),
            Standing::Unknown(tries) => tries,
        };
        let first = self.first.lock();
        match self.standing(Instant::now()) {
            Standing::Held(e) => Err(e),
            Standing::Open => Ok(None),
            Standing::Unknown(since) if since != tries => Err(io_err(&self.known.lock().failed)),
            Standing::Unknown(_) => Ok(Some(Turn { wire: self, _first: first })),
        }
    }

    /// Notes that the node told another version, and tells the event log
    /// (once in `WIRE_WARN_EVERY` for a node).
    pub(super) fn refuse(&self, now: Instant, node: &str, address: &str, theirs: u32, ours: u32) -> Error {
        let message = mismatch(&format!("node {node} ({address})"), theirs, ours);
        let mut known = self.known.lock();
        let warned = match &known.told {
            Told::Other(r) if now.saturating_duration_since(r.warned) < WIRE_WARN_EVERY => Some(r.warned),
            _ => None,
        };
        if warned.is_none() {
            tracing::warn!(node = %node, address = %address, theirs, ours, "{message}");
        }
        known.told =
            Told::Other(Refusal { until: now + WIRE_RETRY, warned: warned.unwrap_or(now), message: message.clone() });
        io_err(message)
    }

    /// The node speaks this one's version (again).
    pub(super) fn clear(&self) {
        self.known.lock().told = Told::Same;
    }

    /// The node could not be reached: what comes back at its address may
    /// be another release, so its version is found out again by one
    /// request. (A refusal noted stays.)
    pub(super) fn forget(&self) {
        let mut known = self.known.lock();
        if matches!(known.told, Told::Same) {
            known.told = Told::Nothing;
        }
    }

    /// Whether the node is known to speak this node's version.
    #[cfg(test)]
    pub(super) fn open(&self) -> bool {
        matches!(self.known.lock().told, Told::Same)
    }

    /// Ends the time a refusal stands (a test does not wait for it).
    #[cfg(test)]
    pub(super) fn lapse(&self) {
        if let Told::Other(r) = &mut self.known.lock().told {
            r.until = Instant::now();
        }
    }
}

/// Connections that reached this node and were refused since the event
/// log was last told, and when that was: those that told no version, and
/// apart from them those that told another. (One count for both let
/// whatever knocks on the port once a minute, a scanner or a node of a
/// release from before the version, keep a node of another version out
/// of the event log for good.)
#[derive(Default)]
pub(super) struct Turned(Mutex<[(u64, Option<Instant>); 2]>);

impl Turned {
    /// Counts one and tells the event log, once in `WIRE_WARN_EVERY` for
    /// each of the two kinds with the number of that kind since its last
    /// line (anything may connect to the port: a line for each would
    /// fill the log). Whether it told.
    pub(super) fn away(&self, now: Instant, from: &str, theirs: Option<u32>, ours: u32) -> bool {
        let mut turned = self.0.lock();
        let turned = &mut turned[usize::from(theirs.is_some())];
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
    let mut s = ByDeadline(s, until);
    while total <= MAX_HELLO {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => total += n,
        }
    }
}
