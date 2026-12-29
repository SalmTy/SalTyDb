//! Framing: messages written and read as length-prefixed CBOR, the handshake that tells the wire version and proves the cluster secret, and waiting for a reply.

use super::*;

pub(super) fn io_err(e: impl std::fmt::Display) -> Error {
    Error::Cluster { sent: true, message: e.to_string() }
}

impl Msg {
    /// The most cells an answer to this request holds: as many as it asks
    /// for (the places of `ReadCells`, the page of `CubeCells`). The
    /// columns of the answer are read within it: a node that answers more
    /// is refused before room is made, whatever its frame says. (The
    /// leaves beneath a cell and the result of a query are of no count
    /// known to the node asking.)
    pub(super) fn most_cells(&self) -> usize {
        match self {
            Msg::ReadCells { coords, .. } | Msg::ReadCellsTelling { coords, .. } => coords.len(),
            Msg::ReadTotal { .. } => 1,
            Msg::CubeCells { limit, .. } => usize::try_from(*limit).unwrap_or(usize::MAX).max(1),
            _ => usize::MAX,
        }
    }

    /// The message's name (what a node is asked for).
    pub(super) fn kind(&self) -> String {
        // The first word of the message as it is written for debugging,
        // and no more of it (a message carries cells by the million).
        struct Word(String);
        impl std::fmt::Write for Word {
            fn write_str(&mut self, s: &str) -> std::fmt::Result {
                for c in s.chars() {
                    if !c.is_alphanumeric() {
                        return Err(std::fmt::Error);
                    }
                    self.0.push(c);
                }
                Ok(())
            }
        }
        let mut word = Word(String::new());
        let _ = std::fmt::write(&mut word, format_args!("{self:?}"));
        word.0
    }
}

/// Messages up to this size are written out whole before they are sent
/// (one write); a larger one is sent as it is written out.
pub(super) const WHOLE_FRAME: usize = 1 << 20;

/// Bytes kept until there are more than `max`.
struct Capped(Vec<u8>, usize);

impl Write for Capped {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.0.len() + buf.len() > self.1 {
            return Err(std::io::Error::other(Capped::FULL));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Capped {
    const FULL: &str = "longer than a whole frame";
}

/// Writes a message as a frame. One of up to [`WHOLE_FRAME`] bytes is
/// written out and sent whole; a larger one (cells of a query, a page of a
/// cube) is written out twice, once to count its bytes for the frame's
/// length and once onto the connection as it goes, so that it is never
/// held as bytes beside itself.
pub(super) fn write_msg(s: &mut Wire, msg: &Msg) -> Result<()> {
    write_frame(s, msg, WHOLE_FRAME)
}

pub(super) fn write_frame<T: Serialize, W: Write>(s: &mut W, msg: &T, whole: usize) -> Result<()> {
    let mut buf = Capped(vec![0u8; 4], whole.saturating_add(4));
    match ciborium::into_writer(msg, &mut buf) {
        Ok(()) => {
            let len = u32::try_from(buf.0.len() - 4).map_err(|_| io_err("message too large"))?;
            buf.0[..4].copy_from_slice(&len.to_le_bytes());
            s.write_all(&buf.0).map_err(io_err)?;
            return s.flush().map_err(io_err);
        }
        Err(ciborium::ser::Error::Io(e)) if e.to_string() == Capped::FULL => {}
        Err(e) => return Err(io_err(e)),
    }
    drop(buf);
    let mut counted = CountingWriter::sink();
    ciborium::into_writer(msg, &mut counted).map_err(io_err)?;
    let len = u32::try_from(counted.n)
        .ok()
        .filter(|l| *l as usize <= MAX_FRAME)
        .ok_or_else(|| io_err("message too large"))?;
    let mut out = std::io::BufWriter::with_capacity(64 << 10, CountingWriter { inner: s, n: 0 });
    out.write_all(&len.to_le_bytes()).map_err(io_err)?;
    ciborium::into_writer(msg, &mut out).map_err(io_err)?;
    out.flush().map_err(io_err)?;
    if out.get_ref().n != counted.n + 4 {
        // (The connection is out of step now: the caller drops it.)
        return Err(io_err("a message was written out at another length than counted"));
    }
    Ok(())
}

/// The largest message of a connection's handshake (a node id, a nonce, a
/// proof). Before the peer has shown the secret it gets no more memory.
pub(super) const MAX_HELLO: usize = 64 << 10;

/// The whole handshake of a connection that reached this node, however
/// slowly its bytes come.
pub(super) const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(5);

/// Connections that have not shown the secret yet, at once: the ones
/// beyond are closed as they arrive (each holds a thread).
pub(super) const MAX_HANDSHAKES: usize = 64;

/// What a proof of the secret is over: both nonces and the connecting
/// node's name, each with its length, and in the connecting node's proof
/// which node it takes the one reached for (`to`), and what the node that
/// proves tells of itself (`side`, as it is written out); `role` tells the
/// proofs apart, so that none can stand for another.
fn transcript(role: &[u8], node: &str, first: &[u8], second: &[u8], to: Option<Numbered>, side: &[u8]) -> Vec<u8> {
    let mut msg = Vec::new();
    let to = to.map_or(Vec::new(), |to| [to.cluster.to_le_bytes(), to.number.to_le_bytes()].concat());
    for part in [role, node.as_bytes(), first, second, &to, side] {
        msg.extend_from_slice(&(part.len() as u64).to_le_bytes());
        msg.extend_from_slice(part);
    }
    msg
}

fn secret_key(secret: &str) -> ring::hmac::Key {
    ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes())
}

/// Proof of the secret (see `transcript`).
pub(super) fn proof(
    secret: &str,
    role: &[u8],
    node: &str,
    first: &[u8],
    second: &[u8],
    to: Option<Numbered>,
    side: &[u8],
) -> ring::hmac::Tag {
    ring::hmac::sign(&secret_key(secret), &transcript(role, node, first, second, to, side))
}

/// Whether `mac` proves the secret (compared in constant time).
#[allow(clippy::too_many_arguments)]
pub(super) fn proven(
    secret: &str,
    role: &[u8],
    node: &str,
    first: &[u8],
    second: &[u8],
    to: Option<Numbered>,
    side: &[u8],
    mac: &[u8],
) -> bool {
    ring::hmac::verify(&secret_key(secret), &transcript(role, node, first, second, to, side), mac).is_ok()
}

pub(super) const SERVER_ROLE: &[u8] = b"saltydb peer: the node reached";
pub(super) const CLIENT_ROLE: &[u8] = b"saltydb peer: the node connecting";
/// The node reached, telling of itself once the other has proved the secret.
pub(super) const TOLD_ROLE: &[u8] = b"saltydb peer: what the node reached holds";

pub(super) fn nonce() -> Vec<u8> {
    let mut n = vec![0u8; 32];
    crate::auth::random_bytes(&mut n);
    n
}

/// A connection whose every read ends by the deadline: each waits only
/// as long as is left, and none begins once it has passed.
pub(super) struct ByDeadline<'a>(pub(super) &'a mut Wire, pub(super) Instant);

impl Read for ByDeadline<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.1.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        self.0.set_read_timeout(Some(left))?;
        self.0.read(buf)
    }
}

/// Bytes of a handshake, which must all arrive by `deadline`.
fn read_by(s: &mut Wire, deadline: Instant, buf: &mut [u8]) -> Result<()> {
    fill(&mut ByDeadline(s, deadline), buf, &mut || Some(io_err("the handshake took too long")))
}

/// What a connection carries before both nodes have shown the secret:
/// the handshake's own messages, as [`Msg`] writes them, and no other. A
/// frame read then is read as one of these, of [`MAX_HELLO`] bytes at
/// most: a message of cells (64 KiB of which are megabytes of room) is no
/// message of a handshake and is refused as it is found, on the node
/// reached and on the node connecting. (Both read any message, and the
/// node connecting a frame of up to a gigabyte, whose text it then put
/// into its error.)
#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Hello {
    Greet {
        node: String,
        nonce: Vec<u8>,
    },
    Prove {
        nonce: Vec<u8>,
        mac: Vec<u8>,
    },
    /// With the number of the cluster's the connection is for, and what the
    /// node tells of itself (a `Side`, written out: it is proven as it is).
    Proof {
        mac: Vec<u8>,
        cluster: u64,
        to: NodeId,
        side: Vec<u8>,
    },
    /// The connection is made, or is not to be: the node tells of itself in
    /// turn, by which the other finds out the same (see `lineage`).
    Ok {
        mac: Vec<u8>,
        side: Vec<u8>,
    },
    Error(Refusal),
}

/// The error a handshake is refused with, as [`Error`] writes it, and no
/// other: what a node that has not shown the secret sends is not read as
/// any error (one that names a kind of object keeps the kind's text for
/// as long as the process runs).
#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Refusal {
    Config(String),
    /// The node is not the one the connection is for.
    NotThatNode(String),
}

impl Hello {
    pub(super) fn kind(&self) -> &'static str {
        match self {
            Hello::Greet { .. } => "Greet",
            Hello::Prove { .. } => "Prove",
            Hello::Proof { .. } => "Proof",
            Hello::Ok { .. } => "Ok",
            Hello::Error(_) => "Error",
        }
    }
}

/// Writes one message of a handshake.
pub(super) fn write_hello(s: &mut Wire, msg: &Hello) -> Result<()> {
    write_frame(s, msg, WHOLE_FRAME)
}

/// One message of a handshake, read with `read`. The error outside:
/// nothing whole arrived. The error inside: what arrived is no message
/// of a handshake (a frame longer than any of them, of which no more is
/// read, or another message).
fn read_hello_with(mut read: impl FnMut(&mut [u8]) -> Result<()>) -> Result<Result<Hello>> {
    let mut len = [0u8; 4];
    read(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_HELLO {
        return Ok(Err(io_err("frame too large")));
    }
    let mut buf = vec![0u8; len];
    read(&mut buf)?;
    Ok(ciborium::from_reader(&buf[..]).map_err(|e| io_err(format!("no message of a handshake: {e}"))))
}

/// One message of a handshake, which must arrive whole by `deadline`.
pub(super) fn read_hello_by(s: &mut Wire, deadline: Instant) -> Result<Result<Hello>> {
    read_hello_with(|buf| read_by(s, deadline, buf))
}

/// One message of a handshake this node began (as long as the connection
/// waits for a read).
pub(super) fn read_hello(s: &mut Wire) -> Result<Result<Hello>> {
    read_hello_with(|buf| s.read_exact(buf).map_err(io_err))
}

/// A node whose connection was let in: its name, and which node it takes
/// this one for (what it asks is done where this node is that one only: see
/// `serve`).
#[derive(Debug, PartialEq)]
pub(super) struct Caller {
    pub(super) node: String,
    pub(super) to: Numbered,
    /// The number it has itself (0: none, or none told).
    pub(super) number: NodeId,
}

/// What a node tells of itself, written out.
fn written(side: &Side) -> Vec<u8> {
    let mut buf = Vec::new();
    // (Into memory: it cannot fail.)
    let _ = ciborium::into_writer(side, &mut buf);
    buf
}

fn side_of(told: &[u8]) -> Result<Side> {
    ciborium::from_reader(told).map_err(|e| io_err(format!("what the node tells of itself cannot be read: {e}")))
}

/// The node's side of the handshake of a connection that reached it:
/// the peer, if it speaks this node's wire version and showed that
/// it knows the secret.
pub(super) fn admit(s: &mut Wire, cluster: &Cluster, deadline: Instant) -> Option<Caller> {
    admit_as(s, cluster, deadline, WIRE_VERSION)
}

/// `admit` by a node that speaks the wire version `ours`. The versions
/// come first, each way and whatever they are: a node of another one is
/// told this node's (it says so in its event log, as this node does in
/// its own) and nothing more is read of it as a message.
pub(super) fn admit_as(s: &mut Wire, cluster: &Cluster, deadline: Instant, ours: u32) -> Option<Caller> {
    let from = |s: &Wire| s.peer_addr().map_or_else(|| "an unknown address".to_string(), |a| a.to_string());
    // (The mark alone first: what begins otherwise is closed at once,
    // not waited on for four bytes more.)
    let mut theirs = [0u8; 8];
    if read_by(s, deadline, &mut theirs[..4]).is_err() {
        return None;
    }
    if !marked(&theirs) {
        cluster.turned.away(Instant::now(), &from(s), None, ours);
        return None;
    }
    if read_by(s, deadline, &mut theirs[4..]).is_err() {
        return None;
    }
    let theirs = version_of(&theirs)?;
    if s.write_all(&opening(ours)).and_then(|()| s.flush()).is_err() {
        return None;
    }
    if theirs != ours {
        cluster.turned.away(Instant::now(), &from(s), Some(theirs), ours);
        drain(s, deadline);
        return None;
    }
    let refuse = |s: &mut Wire| {
        let _ = write_hello(s, &Hello::Error(Refusal::Config("peer authentication failed".into())));
        None
    };
    // (A node on its way out too: it leads its groups until each has
    // committed the change, and brings the nodes that take its shards over
    // up to date first. Refused once the catalog had left it out, it could
    // open no connection to them, and its removal waited out its time. One
    // that has left is let in as well, and told the members of its groups
    // only: see `serve`.)
    let member = |node: &str| cluster.config.node(node).is_some() || cluster.names.read().values().any(|n| n == node);
    let secret = &cluster.config.secret;
    match read_hello_by(s, deadline) {
        // (Over TLS, a member whose certificate names it.)
        Ok(Ok(Hello::Greet { node, nonce: theirs })) if theirs.len() == 32 && s.names(&node) => {
            if !member(&node) {
                // (Refused before anything is proven to it. Were it a node
                // on its way out, which this one started too late to know,
                // it is let in as it tries again.)
                cluster.learn_later(node);
                return refuse(s);
            }
            let ours = nonce();
            let mac = proof(secret, SERVER_ROLE, &node, &theirs, &ours, None, &[]).as_ref().to_vec();
            if write_hello(s, &Hello::Prove { nonce: ours.clone(), mac }).is_err() {
                return None;
            }
            let proves =
                |to, side: &[u8], mac: &[u8]| proven(secret, CLIENT_ROLE, &node, &ours, &theirs, Some(to), side, mac);
            match read_hello_by(s, deadline) {
                Ok(Ok(Hello::Proof { mac, cluster: of, to, side }))
                    if proves(Numbered { cluster: of, number: to }, &side, &mac) =>
                {
                    let to = Numbered { cluster: of, number: to };
                    let Ok(told) = side_of(&side) else { return refuse(s) };
                    // (Said at once: the node connecting looks for the one it
                    // wants elsewhere. It is looked at again with each
                    // request: see `Cluster::is_for_us`.)
                    if let Some(why) = cluster.is_another(to) {
                        let _ = write_hello(s, &Hello::Error(Refusal::NotThatNode(why)));
                        return None;
                    }
                    // (A member that told another version before speaks
                    // this one now: this node asks it again at once.)
                    for peer in cluster.peers.read().values().filter(|p| p.name == node) {
                        peer.wire.clear();
                    }
                    // (This node tells of itself whatever comes of it: the
                    // other finds out so that it was declared lost, or that
                    // the cluster came apart.)
                    let side = written(&cluster.side());
                    let mac = proof(secret, TOLD_ROLE, &node, &theirs, &ours, Some(to), &side).as_ref().to_vec();
                    let told_it = write_hello(s, &Hello::Ok { mac, side }).is_ok();
                    let number = if told.cluster == cluster.held().cluster { told.number } else { 0 };
                    if cluster.meet(&node, &told) != Meets::GoesOn {
                        drain(s, deadline);
                        return None;
                    }
                    cluster.heard_from(number, false);
                    told_it.then_some(Caller { node, to, number })
                }
                Ok(_) => refuse(s),
                Err(_) => None,
            }
        }
        Ok(_) => refuse(s),
        Err(_) => None,
    }
}

/// The connecting side of the handshake: the reached node proves that it
/// knows the secret before this one proves it in turn, so a node that is
/// asked to connect to an address of anyone's choosing (`AddNode`) hands
/// nothing of the secret to whoever answers there. `to`: the node the
/// connection is for, `side`: what this node tells of itself. What the node
/// reached tells of itself.
pub(super) fn introduce_with(
    s: &mut Wire,
    config: &ClusterConfig,
    to: Numbered,
    side: &Side,
) -> std::result::Result<Side, Introduced> {
    introduce_as(s, config, to, WIRE_VERSION, side)
}

/// `introduce_with` by a node that tells nothing of itself.
#[cfg(test)]
pub(super) fn introduce(s: &mut Wire, config: &ClusterConfig, to: Numbered) -> std::result::Result<(), Introduced> {
    introduce_with(s, config, to, &Side::default()).map(drop)
}

/// `introduce_with` by a node that speaks the wire version `version`: it tells
/// its version first and reads the reached node's before any message.
pub(super) fn introduce_as(
    s: &mut Wire,
    config: &ClusterConfig,
    to: Numbered,
    version: u32,
    side: &Side,
) -> std::result::Result<Side, Introduced> {
    use Introduced::{Refused, Silent};
    let answer = |s: &mut Wire| read_hello(s).map_err(Silent)?.map_err(Refused);
    let refused = |m: Hello| match m {
        Hello::Error(Refusal::Config(e)) => Refused(Error::Config(e)),
        Hello::Error(Refusal::NotThatNode(e)) => Refused(io_err(e)),
        other => Refused(io_err(format!("unexpected handshake reply {}", other.kind()))),
    };
    let ours = nonce();
    s.write_all(&opening(version)).map_err(|e| Silent(io_err(e)))?;
    write_hello(s, &Hello::Greet { node: config.node_id.clone(), nonce: ours.clone() }).map_err(Silent)?;
    let mut told = [0u8; 8];
    s.read_exact(&mut told).map_err(|e| Silent(io_err(untold(version, &e))))?;
    match version_of(&told) {
        Some(theirs) if theirs == version => {}
        Some(theirs) => return Err(Introduced::Version(theirs)),
        None => {
            return Err(Refused(io_err(
                "what answered did not begin with a wire version: it is no node of this release",
            )))
        }
    }
    let theirs = match answer(s)? {
        Hello::Prove { nonce, mac }
            if proven(&config.secret, SERVER_ROLE, &config.node_id, &ours, &nonce, None, &[], &mac) =>
        {
            nonce
        }
        Hello::Prove { .. } => return Err(Refused(io_err("the node does not know the cluster's secret"))),
        other => return Err(refused(other)),
    };
    let (secret, me, side) = (&config.secret, &config.node_id, written(side));
    let mac = proof(secret, CLIENT_ROLE, me, &theirs, &ours, Some(to), &side).as_ref().to_vec();
    write_hello(s, &Hello::Proof { mac, cluster: to.cluster, to: to.number, side }).map_err(Silent)?;
    match answer(s)? {
        Hello::Ok { mac, side } if proven(secret, TOLD_ROLE, me, &ours, &theirs, Some(to), &side, &mac) => {
            side_of(&side).map_err(Refused)
        }
        Hello::Ok { .. } => Err(Refused(io_err("the node does not know the cluster's secret"))),
        other => Err(refused(other)),
    }
}

/// How a handshake this node began failed.
pub(super) enum Introduced {
    /// The node did not answer (in time): it is taken to be down.
    Silent(Error),
    /// It answered, and not as a member of this cluster does.
    Refused(Error),
    /// It speaks this wire version, not this node's.
    Version(u32),
}

/// A frame's body as it arrives, and no further than its length: a
/// message is decoded from the connection, not from a copy of its bytes.
/// While nothing arrives `give_up` is asked whether to go on (with a read
/// timeout on the connection).
struct Body<'a, R, G> {
    s: &'a mut R,
    left: usize,
    give_up: G,
    /// Why `give_up` stopped the read.
    gave_up: Option<Error>,
}

impl<R: Read, G: FnMut() -> Option<Error>> Read for Body<'_, R, G> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 || buf.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min(self.left);
        loop {
            match self.s.read(&mut buf[..n]) {
                Ok(0) => return Err(std::io::Error::new(ErrorKind::UnexpectedEof, "connection closed")),
                Ok(k) => {
                    self.left -= k;
                    return Ok(k);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    if let Some(stop) = (self.give_up)() {
                        self.gave_up = Some(stop);
                        return Err(std::io::Error::other("gave up"));
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
}

/// Decodes a message of `len` bytes from the connection as they arrive.
/// It must take the whole frame: a message that ends early, or does not
/// decode, fails the read (and the caller drops the connection, which is
/// out of step with the frames).
pub(super) fn decode_frame<R: Read, T: serde::de::DeserializeOwned>(
    s: &mut R,
    len: usize,
    give_up: impl FnMut() -> Option<Error>,
) -> Result<T> {
    let body = Body { s, left: len, give_up, gave_up: None };
    let mut r = std::io::BufReader::with_capacity(len.clamp(1, 64 << 10), body);
    let decoded = ciborium::from_reader(&mut r);
    let rest = r.buffer().len();
    let body = r.into_inner();
    if let Some(e) = body.gave_up {
        return Err(e);
    }
    let msg = decoded.map_err(io_err)?;
    if rest != 0 || body.left != 0 {
        return Err(io_err("a frame longer than its message"));
    }
    Ok(msg)
}

/// Reads into `buf` until it is full; while nothing arrives (a read
/// timeout on the connection) `give_up` is asked whether to go on.
pub(super) fn fill(s: &mut impl Read, buf: &mut [u8], give_up: &mut impl FnMut() -> Option<Error>) -> Result<()> {
    let mut at = 0;
    while at < buf.len() {
        match s.read(&mut buf[at..]) {
            Ok(0) => return Err(io_err("connection closed")),
            Ok(n) => at += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if let Some(e) = give_up() {
                    return Err(e);
                }
            }
            Err(e) => return Err(io_err(e)),
        }
    }
    Ok(())
}

/// The message of a frame whose length (`len`, `max` at most) was read.
pub(super) fn read_body(
    s: &mut impl Read,
    len: [u8; 4],
    max: usize,
    give_up: impl FnMut() -> Option<Error>,
) -> Result<Msg> {
    let len = u32::from_le_bytes(len) as usize;
    if len > max {
        return Err(io_err("frame too large"));
    }
    decode_frame(s, len, give_up)
}

/// A frame of `max` bytes at most (see `fill` for `give_up`).
pub(super) fn read_frame(s: &mut impl Read, max: usize, mut give_up: impl FnMut() -> Option<Error>) -> Result<Msg> {
    let mut len = [0u8; 4];
    fill(s, &mut len, &mut give_up)?;
    read_body(s, len, max, give_up)
}

/// A frame, which fails at the connection's read timeout: a peer that
/// stops halfway through a frame does not hold the thread for good.
#[cfg(test)]
pub(super) fn read_msg(s: &mut Wire) -> Result<Msg> {
    read_frame(s, MAX_FRAME, timed_out)
}

/// The `give_up` of a read that ends at the connection's timeout.
pub(super) fn timed_out() -> Option<Error> {
    Some(io_err("the connection timed out in the middle of a frame"))
}

/// A request that did not reach the node (no connection, or the connection
/// broke while the request was written): sending it again cannot apply it
/// twice.
pub(super) fn unsent(e: Error) -> Error {
    match e {
        Error::Cluster { message, .. } => Error::Cluster { sent: false, message },
        other => other,
    }
}

/// How long a reply is waited for.
#[derive(Clone, Copy)]
pub(super) enum Wait<'a> {
    /// This long at most (consensus messages: the sender's own deadline).
    For(Duration),
    /// As long as the node asked still leads the group, as far as this
    /// node's own member of the group knows: a leader that is frozen or
    /// cut off keeps its connections, and a request sent to it would wait
    /// although another node has taken over.
    Leading(&'a str, Group, NodeId),
}

/// Clocks of two nodes further apart than this are out of step.
pub(super) const CLOCK_STEP_MS: i64 = 2_000;
/// How long a node is waited for to tell its time.
pub(super) const CLOCK_ASK: Duration = Duration::from_secs(2);
/// How often the other nodes are asked their time.
pub(super) const CLOCK_EVERY: Duration = Duration::from_secs(60);

/// How long the catalog's leader is asked how far it has got, and how long
/// this node's catalog is waited for to come as far.
pub(super) const CATALOG_ASK: Duration = Duration::from_secs(2);
/// How long a request looks for the leader of its group before it fails.
pub(super) const ROUTE_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest any reply is waited for.
pub(super) const READ_TIMEOUT: Duration = Duration::from_secs(600);
/// How often a wait looks up whether it should go on.
pub(super) const WAIT_STEP: Duration = Duration::from_millis(200);

/// Reads a reply, asking `give_up` every `WAIT_STEP` while nothing arrives.
pub(super) fn read_reply(s: &mut Wire, give_up: impl FnMut() -> Option<Error>) -> Result<Msg> {
    s.set_read_timeout(Some(WAIT_STEP)).map_err(io_err)?;
    read_frame(s, MAX_FRAME, give_up)
}
