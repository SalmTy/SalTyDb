//! Cluster peer protocol and consensus routing (sharding stages S2/S3, see
//! `docs/design/sharding.md`).
//!
//! Nodes talk over TCP with length-prefixed CBOR frames: `u32` little-endian
//! length, then one CBOR-encoded [`Msg`]. Every connection starts with a
//! handshake in which both nodes prove that they know the cluster secret
//! (`Greet`, `Prove`, `Proof`); afterwards it carries request/response
//! pairs. Clients keep a small pool of connections per peer.
//!
//! * `Append` / `Vote`: Raft messages of a consensus group (see `raft.rs`).
//! * `Execute`: a transaction for a group's leader (catalog: model changes;
//!   shard: cell writes). A node that is not the leader answers `NotLeader`
//!   with the leader it knows; callers follow the hint (and wait out
//!   elections).
//! * `ReadCells`, `ExecuteMdx`: served by the leader of the shard (MDX
//!   pushdown: the cellset is materialized next to the cells).

use std::collections::{BTreeSet, HashMap};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use crate::config::ClusterConfig;
use openraft::error::{InstallSnapshotError, RPCError, RaftError, Unreachable};
use openraft::network::RPCOption;
use openraft::raft::{
    AppendEntriesRequest, AppendEntriesResponse, InstallSnapshotRequest, InstallSnapshotResponse, VoteRequest,
    VoteResponse,
};
use openraft::{BasicNode, RaftNetwork, RaftNetworkFactory};
use parking_lot::{Mutex, RwLock};
use saltydb_core::mdx::{self, AxisMember, AxisResult, CellResult, CellsetResult, MdxOptions};
use saltydb_core::{
    CellValue, ClusterMembership, Database, ElementId, Error, MemberNode, Model, Op, Remote, RemoteExecuted, Result,
};
use serde::{Deserialize, Serialize};

use crate::peer_wire::{PeerTls, Wire};
use crate::raft::{Cmd, Group, LogStore, NodeId, Raft, StateMachine, TypeConfig};
use crate::Registry;

const MAX_FRAME: usize = 1 << 30;
/// Longest a consensus write may wait for a quorum.
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Serialize, Deserialize)]
enum Msg {
    /// The handshake: the connecting node names itself and sends a nonce;
    /// the node it reaches answers `Prove`, the connecting node `Proof`,
    /// and the secret itself never travels (security M3).
    Greet {
        node: String,
        nonce: Vec<u8>,
    },
    /// The reached node's nonce, and its proof that it knows the secret.
    Prove {
        nonce: Vec<u8>,
        mac: Vec<u8>,
    },
    /// The connecting node's proof that it knows the secret.
    Proof {
        mac: Vec<u8>,
    },
    Ok,
    Append {
        db: String,
        group: Group,
        req: AppendEntriesRequest<TypeConfig>,
    },
    AppendOk(AppendEntriesResponse<NodeId>),
    Vote {
        db: String,
        group: Group,
        req: VoteRequest<NodeId>,
    },
    VoteOk(VoteResponse<NodeId>),
    Snapshot {
        db: String,
        group: Group,
        req: InstallSnapshotRequest<TypeConfig>,
    },
    SnapshotOk(InstallSnapshotResponse<NodeId>),
    /// A transaction for the group's leader to commit, on behalf of
    /// transaction `holder` (0: none; see `Remote::execute_as`).
    Execute {
        db: String,
        group: Group,
        ops: Vec<Op>,
        holder: u64,
        /// Who made the change (logged with it where it is applied).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user: Option<String>,
        /// The catalog position of the node asking: the node answering
        /// waits until its own catalog has reached it (0: not given).
        #[serde(default)]
        catalog: u64,
    },
    Executed(RemoteExecuted),
    /// Ownership of a cube for a read-modify-write on another node, taken
    /// at the leader of its shard for `lease_ms` at most.
    LockCube {
        db: String,
        cube: String,
        holder: u64,
        wait_ms: u64,
        lease_ms: u64,
        /// The catalog position of the node asking: the node answering
        /// waits until its own catalog has reached it (0: not given).
        #[serde(default)]
        catalog: u64,
    },
    /// The shard log position the leader had applied when it granted a lock.
    Locked {
        lsn: u64,
    },
    UnlockCube {
        db: String,
        cube: String,
        holder: u64,
    },
    /// Keeps a cube for the transaction that owns it at the leader of
    /// `shard` (see `Remote::renew_cube`).
    RenewCube {
        db: String,
        cube: String,
        shard: u32,
        holder: u64,
        lease_ms: u64,
    },
    /// A page of a cube's stored cells (cube moves).
    CubeCells {
        db: String,
        cube: String,
        start: u64,
        limit: u64,
    },
    CellPage(Vec<saltydb_core::CellWrite>),
    CubeCount {
        db: String,
        cube: String,
    },
    Count(u64),
    /// Whether every replica of a shard has applied its log to `index`.
    ShardApplied {
        db: String,
        shard: u32,
        index: u64,
    },
    Applied(bool),
    /// For the group's leader: these nodes become its members (new ones are
    /// first added as learners and caught up).
    ChangeGroup {
        db: String,
        group: Group,
        members: Vec<MemberNode>,
    },
    NotLeader {
        leader: Option<NodeId>,
    },
    /// `sandbox`: read as this sandbox shows the cells (owner, name and
    /// the revision the asking node saw).
    ReadCells {
        db: String,
        cube: String,
        coords: Vec<Vec<ElementId>>,
        sandbox: Option<(String, String, u64)>,
        /// The catalog position of the node asking: the node answering
        /// waits until its own catalog has reached it (0: not given).
        #[serde(default)]
        catalog: u64,
        /// Answered with the positions of the shards read (a node of a
        /// version before they were told neither asks nor tells).
        #[serde(default)]
        positions: bool,
    },
    Cells(Vec<CellValue>),
    CellsAt {
        cells: Vec<CellValue>,
        positions: Vec<(u32, u64)>,
    },
    LeafCells {
        db: String,
        cube: String,
        under: Vec<ElementId>,
        /// The catalog position of the node asking: the node answering
        /// waits until its own catalog has reached it (0: not given).
        #[serde(default)]
        catalog: u64,
        /// As for `ReadCells`.
        #[serde(default)]
        positions: bool,
    },
    Leaves(Vec<(Vec<ElementId>, f64)>),
    LeavesAt {
        leaves: Vec<(Vec<ElementId>, f64)>,
        positions: Vec<(u32, u64)>,
    },
    ExecuteMdx {
        db: String,
        mdx: String,
        strict_names: bool,
        identity: Option<(String, Vec<String>, bool)>,
        /// The sandbox the query reads through: owner, name and the
        /// revision the asking node saw.
        #[serde(default)]
        sandbox: Option<(String, String, u64)>,
        /// The subsets of the asking session.
        #[serde(default)]
        session_subsets: Vec<crate::session_subsets::Entry>,
        /// The catalog position of the node asking: the node answering
        /// waits until its own catalog has reached it (0: not given).
        #[serde(default)]
        catalog: u64,
    },
    Cellset(WireCellset),
    Error(WireError),
    /// How far the catalog of the node asked has got (its leader, as the
    /// node asking knows it).
    CatalogPosition {
        db: String,
    },
    CatalogAt(u64),
    /// The time on the node asked (`ClockAt`: milliseconds since 1970 by
    /// its system clock), to compare the nodes' clocks.
    Clock,
    ClockAt(u64),
    /// Whether the node asked has applied a shard's log to `index`.
    AppliedHere {
        db: String,
        shard: u32,
        index: u64,
    },
}

// ---------------------------------------------------------------------------
// Wire forms
// ---------------------------------------------------------------------------

/// Engine error on the wire (same variant on both ends, so REST mapping is
/// identical wherever the request came in).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireError {
    variant: String,
    a: String,
    b: String,
    x: u64,
    y: u64,
}

fn static_kind(kind: &str) -> &'static str {
    const KINDS: &[&str] = &[
        "Dimension",
        "Hierarchy",
        "Element",
        "Edge",
        "ElementAttribute",
        "Cube",
        "Subset",
        "View",
        "Database",
        "Cellset",
        "Process",
        "Member",
        "Sandbox",
        "User",
        "Group",
        "Annotation",
        "Chore",
    ];
    KINDS.iter().find(|k| **k == kind).copied().unwrap_or("Object")
}

impl From<&Error> for WireError {
    fn from(e: &Error) -> Self {
        let w = |variant: &str, a: &str, b: &str| WireError {
            variant: variant.into(),
            a: a.into(),
            b: b.into(),
            x: 0,
            y: 0,
        };
        match e {
            Error::NotFound { kind, name } => w("NotFound", kind, name),
            Error::AlreadyExists { kind, name } => w("AlreadyExists", kind, name),
            Error::InvalidName { kind, name } => w("InvalidName", kind, name),
            Error::Invalid(m) => w("Invalid", m, ""),
            Error::TypeMismatch(m) => w("TypeMismatch", m, ""),
            Error::LeafTypeConflict(m) => w("LeafTypeConflict", m, ""),
            Error::LeafConsolidation(m) => w("LeafConsolidation", m, ""),
            Error::LeavesConsolidation => w("LeavesConsolidation", "", ""),
            Error::Cycle { parent, child } => w("Cycle", parent, child),
            Error::DuplicateEdge { parent, child } => w("DuplicateEdge", parent, child),
            Error::ConsolidatedWrite(m) => w("ConsolidatedWrite", m, ""),
            Error::RuleApplies(m) => w("RuleApplies", m, ""),
            Error::TextComponent(m) => w("TextComponent", m, ""),
            Error::StringCellUpdate(m) => w("StringCellUpdate", m, ""),
            Error::NotUpdatable(m) => w("NotUpdatable", m, ""),
            Error::ConsolidationHold(m) => w("ConsolidationHold", m, ""),
            Error::SpreadConsolidationRule => w("SpreadConsolidationRule", "", ""),
            Error::AccessDenied { code, message } => w("AccessDenied", code, message),
            Error::WrongArity { expected, got } => WireError {
                variant: "WrongArity".into(),
                a: String::new(),
                b: String::new(),
                x: *expected as u64,
                y: *got as u64,
            },
            Error::InUse(m) => w("InUse", m, ""),
            Error::MemoryLimit(m) => w("MemoryLimit", m, ""),
            Error::Cancelled => w("Cancelled", "", ""),
            Error::LockTimeout(m) => w("LockTimeout", m, ""),
            Error::Deadlock(m) => w("Deadlock", m, ""),
            Error::Config(m) => w("Config", m, ""),
            Error::Log(m) => w("Log", m, ""),
            Error::Stored(m) => w("Stored", m, ""),
            Error::Remote(m) => w("Remote", m, ""),
            Error::Cluster { sent, message } => {
                WireError { variant: "Cluster".into(), a: message.clone(), b: String::new(), x: u64::from(*sent), y: 0 }
            }
            Error::Io(io) => w("Io", &io.to_string(), ""),
        }
    }
}

impl From<WireError> for Error {
    fn from(w: WireError) -> Self {
        match w.variant.as_str() {
            "NotFound" => Error::NotFound { kind: static_kind(&w.a), name: w.b },
            "AlreadyExists" => Error::AlreadyExists { kind: static_kind(&w.a), name: w.b },
            "InvalidName" => Error::InvalidName { kind: static_kind(&w.a), name: w.b },
            "Invalid" => Error::Invalid(w.a),
            "TypeMismatch" => Error::TypeMismatch(w.a),
            "LeafTypeConflict" => Error::LeafTypeConflict(w.a),
            "LeafConsolidation" => Error::LeafConsolidation(w.a),
            "LeavesConsolidation" => Error::LeavesConsolidation,
            "Cycle" => Error::Cycle { parent: w.a, child: w.b },
            "DuplicateEdge" => Error::DuplicateEdge { parent: w.a, child: w.b },
            "ConsolidatedWrite" => Error::ConsolidatedWrite(w.a),
            "RuleApplies" => Error::RuleApplies(w.a),
            "TextComponent" => Error::TextComponent(w.a),
            "StringCellUpdate" => Error::StringCellUpdate(w.a),
            "NotUpdatable" => Error::NotUpdatable(w.a),
            "ConsolidationHold" => Error::ConsolidationHold(w.a),
            "SpreadConsolidationRule" => Error::SpreadConsolidationRule,
            "AccessDenied" => Error::AccessDenied {
                code: match w.a.as_str() {
                    "63" => "63",
                    "64" => "64",
                    "65" => "65",
                    "67" => "67",
                    "144" => "144",
                    "146" => "146",
                    "149" => "149",
                    "179" => "179",
                    "238" => "238",
                    "239" => "239",
                    _ => "278",
                },
                message: w.b,
            },
            "WrongArity" => Error::WrongArity { expected: w.x as usize, got: w.y as usize },
            "InUse" => Error::InUse(w.a),
            "MemoryLimit" => Error::MemoryLimit(w.a),
            "Cancelled" => Error::Cancelled,
            "LockTimeout" => Error::LockTimeout(w.a),
            "Deadlock" => Error::Deadlock(w.a),
            "Config" => Error::Config(w.a),
            "Io" => Error::Remote(format!("I/O error: {}", w.a)),
            "Stored" => Error::Stored(w.a),
            "Remote" => Error::Remote(w.a),
            "Cluster" => Error::Cluster { sent: w.x != 0, message: w.a },
            _ => Error::Log(w.a),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct WireMember {
    dimension: String,
    hierarchy: String,
    element: Option<ElementId>,
    name: String,
    unique_name: String,
    ordinal: i64,
    weight: f64,
    attributes_only: Option<Vec<String>>,
}

/// An axis as the engine holds it: each member that is on it once, and
/// the tuples as rows of where their members are.
#[derive(Debug, Serialize, Deserialize)]
struct WireAxis {
    hierarchies: Vec<(String, String)>,
    members: Vec<WireMember>,
    /// Members a tuple, and tuples.
    width: u32,
    len: u32,
    /// For every place of every tuple, in order: the index of its member,
    /// and the two display flags it has there.
    places: Vec<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
struct WireCell {
    value: CellValue,
    is_null: bool,
    coords: Option<Vec<ElementId>>,
    consolidated: bool,
    calculated: bool,
    #[serde(default)]
    rule_derived: bool,
    #[serde(default)]
    picklist: Option<Vec<String>>,
    format_string: String,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    restricted: bool,
    #[serde(default)]
    annotated: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct WireCellset {
    database: Option<String>,
    cube: String,
    axes: Vec<WireAxis>,
    cells: Vec<WireCell>,
    #[serde(default)]
    cell_properties: Option<Vec<String>>,
    /// The positions of the shards it was read of (see `Msg::ReadCells`).
    #[serde(default)]
    positions: Vec<(u32, u64)>,
}

impl From<CellsetResult> for WireCellset {
    fn from(r: CellsetResult) -> Self {
        WireCellset {
            positions: Vec::new(),
            cell_properties: r.cell_properties,
            database: r.database,
            cube: r.cube,
            axes: r
                .axes
                .into_iter()
                .map(|a| {
                    let (width, len, places) = a.tuples.places();
                    WireAxis {
                        hierarchies: a.hierarchies.iter().map(|(d, h)| (d.name().to_string(), h.clone())).collect(),
                        members: a
                            .tuples
                            .members()
                            .iter()
                            .map(|m| WireMember {
                                dimension: m.dimension.name().to_string(),
                                hierarchy: (&*m.hierarchy).into(),
                                element: m.element,
                                name: (&*m.name).into(),
                                unique_name: (&*m.unique_name).into(),
                                ordinal: m.ordinal,
                                weight: m.weight,
                                attributes_only: m.attributes_only.as_ref().map(|a| (**a).clone()),
                            })
                            .collect(),
                        width: width as u32,
                        len: len as u32,
                        places: places.flat_map(|(member, info, above)| [member, info, above]).collect(),
                    }
                })
                .collect(),
            cells: r
                .cells
                .iter()
                .map(|c| WireCell {
                    value: c.value,
                    is_null: c.is_null,
                    coords: c.coords.map(|c| c.to_vec()),
                    consolidated: c.consolidated,
                    calculated: c.calculated,
                    rule_derived: c.rule_derived,
                    picklist: c.picklist.map(|p| *p),
                    format_string: c.format_string.to_string(),
                    hidden: c.hidden,
                    restricted: c.restricted,
                    annotated: c.annotated,
                })
                .collect(),
        }
    }
}

impl WireCellset {
    /// Rebuilds a cellset against this node's (replicated) model.
    fn into_result(self, model: &Model) -> Result<CellsetResult> {
        let dim = |name: &str| model.dimension(name).cloned();
        let mut axes = Vec::with_capacity(self.axes.len());
        for a in self.axes {
            let hierarchies =
                a.hierarchies.iter().map(|(d, h)| Ok((dim(d)?, h.clone()))).collect::<Result<Vec<_>>>()?;
            let mut members = Vec::with_capacity(a.members.len());
            for m in a.members {
                members.push(AxisMember {
                    dimension: dim(&m.dimension)?,
                    hierarchy: (&*m.hierarchy).into(),
                    element: m.element,
                    name: (&*m.name).into(),
                    unique_name: (&*m.unique_name).into(),
                    ordinal: m.ordinal,
                    weight: m.weight,
                    attributes_only: m.attributes_only.map(Arc::new),
                });
            }
            if !a.places.len().is_multiple_of(3) {
                return Err(io_err("an axis of a result from another node is cut short"));
            }
            let places = a.places.as_chunks::<3>().0.iter().map(|p| (p[0], p[1], p[2]));
            let tuples = mdx::Tuples::from_places(members, a.width as usize, a.len as usize, places)
                .ok_or_else(|| io_err("an axis of a result from another node names members it does not carry"))?;
            axes.push(AxisResult { hierarchies, tuples });
        }
        let cells = self
            .cells
            .into_iter()
            .map(|c| CellResult {
                value: c.value,
                is_null: c.is_null,
                coords: c.coords.map(Into::into),
                consolidated: c.consolidated,
                calculated: c.calculated,
                rule_derived: c.rule_derived,
                picklist: c.picklist.map(Box::new),
                format_string: c.format_string.into(),
                hidden: c.hidden,
                restricted: c.restricted,
                annotated: c.annotated,
            })
            .collect();
        Ok(CellsetResult {
            flags_pending: false,
            database: self.database,
            cube: self.cube,
            axes,
            cells,
            cell_properties: self.cell_properties,
        })
    }
}

// ---------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------

fn io_err(e: impl std::fmt::Display) -> Error {
    Error::Cluster { sent: true, message: e.to_string() }
}

impl Msg {
    /// The message's name (what a node is asked for).
    fn kind(&self) -> String {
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

fn write_msg(s: &mut Wire, msg: &Msg) -> Result<()> {
    let mut buf = vec![0u8; 4];
    ciborium::into_writer(msg, &mut buf).map_err(io_err)?;
    let len = u32::try_from(buf.len() - 4).map_err(|_| io_err("message too large"))?;
    buf[..4].copy_from_slice(&len.to_le_bytes());
    s.write_all(&buf).map_err(io_err)?;
    s.flush().map_err(io_err)
}

fn read_frame_body(s: &mut Wire, len_bytes: [u8; 4]) -> Result<Msg> {
    read_frame_within(s, len_bytes, MAX_FRAME)
}

/// The largest message of a connection's handshake (a node id, a nonce, a
/// proof). Before the peer has shown the secret it gets no more memory.
const MAX_HELLO: usize = 64 << 10;

/// The whole handshake of a connection that reached this node, however
/// slowly its bytes come.
const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(5);

/// Connections that have not shown the secret yet, at once: the ones
/// beyond are closed as they arrive (each holds a thread).
const MAX_HANDSHAKES: usize = 64;

/// Proof of the secret over both nonces and the connecting node's name:
/// `role` tells the two proofs apart, so that neither can stand for the
/// other.
fn proof(secret: &str, role: &[u8], node: &str, first: &[u8], second: &[u8]) -> ring::hmac::Tag {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
    let mut ctx = ring::hmac::Context::with_key(&key);
    for part in [role, node.as_bytes(), first, second] {
        ctx.update(&(part.len() as u64).to_le_bytes());
        ctx.update(part);
    }
    ctx.sign()
}

fn proven(secret: &str, role: &[u8], node: &str, first: &[u8], second: &[u8], mac: &[u8]) -> bool {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
    let mut msg = Vec::new();
    for part in [role, node.as_bytes(), first, second] {
        msg.extend_from_slice(&(part.len() as u64).to_le_bytes());
        msg.extend_from_slice(part);
    }
    ring::hmac::verify(&key, &msg, mac).is_ok()
}

const SERVER_ROLE: &[u8] = b"saltydb peer: the node reached";
const CLIENT_ROLE: &[u8] = b"saltydb peer: the node connecting";

fn nonce() -> Result<Vec<u8>> {
    use ring::rand::SecureRandom;
    let mut n = vec![0u8; 32];
    ring::rand::SystemRandom::new().fill(&mut n).map_err(|_| io_err("no random numbers"))?;
    Ok(n)
}

/// One message, which must arrive whole by `deadline`.
fn read_msg_by(s: &mut Wire, deadline: Instant, max: usize) -> Result<Msg> {
    let mut read = |buf: &mut [u8]| -> Result<()> {
        let mut at = 0;
        while at < buf.len() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io_err("the handshake took too long"));
            }
            s.set_read_timeout(Some(left)).map_err(io_err)?;
            match s.read(&mut buf[at..]) {
                Ok(0) => return Err(io_err("the connection closed")),
                Ok(n) => at += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(io_err(e)),
            }
        }
        Ok(())
    };
    let mut len = [0u8; 4];
    read(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > max {
        return Err(io_err("frame too large"));
    }
    let mut buf = vec![0u8; len];
    read(&mut buf)?;
    ciborium::from_reader(&buf[..]).map_err(io_err)
}

/// The node's side of the handshake of a connection that reached it:
/// whether the peer showed that it knows the secret.
fn admit(s: &mut Wire, cluster: &Cluster, deadline: Instant) -> bool {
    let refuse = |s: &mut Wire| {
        let _ = write_msg(s, &Msg::Error((&Error::Config("peer authentication failed".into())).into()));
        false
    };
    let member = |node: &str| cluster.config.node(node).is_some() || cluster.membership.read().id_of(node).is_some();
    let secret = &cluster.config.secret;
    match read_msg_by(s, deadline, MAX_HELLO) {
        // (Over TLS, a member whose certificate names it.)
        Ok(Msg::Greet { node, nonce: theirs }) if member(&node) && theirs.len() == 32 && s.names(&node) => {
            let Ok(ours) = nonce() else { return false };
            let mac = proof(secret, SERVER_ROLE, &node, &theirs, &ours).as_ref().to_vec();
            if write_msg(s, &Msg::Prove { nonce: ours.clone(), mac }).is_err() {
                return false;
            }
            match read_msg_by(s, deadline, MAX_HELLO) {
                Ok(Msg::Proof { mac }) if proven(secret, CLIENT_ROLE, &node, &ours, &theirs, &mac) => {
                    write_msg(s, &Msg::Ok).is_ok()
                }
                Ok(_) => refuse(s),
                Err(_) => false,
            }
        }
        Ok(_) => refuse(s),
        Err(_) => false,
    }
}

/// The connecting side of the handshake: the reached node proves that it
/// knows the secret before this one proves it in turn, so a node that is
/// asked to connect to an address of anyone's choosing (`AddNode`) hands
/// nothing of the secret to whoever answers there.
fn introduce(s: &mut Wire, config: &ClusterConfig) -> std::result::Result<(), Introduced> {
    use Introduced::{Refused, Silent};
    let answer = |s: &mut Wire| read_msg(s).map_err(Silent);
    let refused = |m: Msg| match m {
        Msg::Error(e) => Refused(e.into()),
        other => Refused(io_err(format!("unexpected handshake reply {other:?}"))),
    };
    let ours = nonce().map_err(Refused)?;
    write_msg(s, &Msg::Greet { node: config.node_id.clone(), nonce: ours.clone() }).map_err(Silent)?;
    let theirs = match answer(s)? {
        Msg::Prove { nonce, mac } if proven(&config.secret, SERVER_ROLE, &config.node_id, &ours, &nonce, &mac) => nonce,
        Msg::Prove { .. } => return Err(Refused(io_err("the node does not know the cluster's secret"))),
        other => return Err(refused(other)),
    };
    let mac = proof(&config.secret, CLIENT_ROLE, &config.node_id, &theirs, &ours).as_ref().to_vec();
    write_msg(s, &Msg::Proof { mac }).map_err(Silent)?;
    match answer(s)? {
        Msg::Ok => Ok(()),
        other => Err(refused(other)),
    }
}

/// How a handshake this node began failed.
enum Introduced {
    /// The node did not answer (in time): it is taken to be down.
    Silent(Error),
    /// It answered, and not as a member of this cluster does.
    Refused(Error),
}

fn read_frame_within(s: &mut Wire, len_bytes: [u8; 4], max: usize) -> Result<Msg> {
    let len = u32::from_le_bytes(len_bytes) as usize;
    if len > max {
        return Err(io_err("frame too large"));
    }
    let mut buf = vec![0u8; len];
    s.read_exact(&mut buf).map_err(io_err)?;
    ciborium::from_reader(&buf[..]).map_err(io_err)
}

fn read_msg(s: &mut Wire) -> Result<Msg> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len).map_err(io_err)?;
    read_frame_body(s, len)
}

/// A request that did not reach the node (no connection, or the connection
/// broke while the request was written): sending it again cannot apply it
/// twice.
fn unsent(e: Error) -> Error {
    match e {
        Error::Cluster { message, .. } => Error::Cluster { sent: false, message },
        other => other,
    }
}

fn is_unsent(e: &Error) -> bool {
    matches!(e, Error::Cluster { sent: false, .. })
}

/// How long a reply is waited for.
#[derive(Clone, Copy)]
enum Wait<'a> {
    /// This long at most (consensus messages: the sender's own deadline).
    For(Duration),
    /// As long as the node asked still leads the group, as far as this
    /// node's own member of the group knows: a leader that is frozen or
    /// cut off keeps its connections, and a request sent to it would wait
    /// although another node has taken over.
    Leading(&'a str, Group, NodeId),
}

/// Clocks of two nodes further apart than this are out of step.
const CLOCK_STEP_MS: i64 = 2_000;
/// How long a node is waited for to tell its time.
const CLOCK_ASK: Duration = Duration::from_secs(2);
/// How often the other nodes are asked their time.
const CLOCK_EVERY: Duration = Duration::from_secs(60);

/// How long the catalog's leader is asked how far it has got, and how long
/// this node's catalog is waited for to come as far.
const CATALOG_ASK: Duration = Duration::from_secs(2);
/// How long a request looks for the leader of its group before it fails.
const ROUTE_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest any reply is waited for.
const READ_TIMEOUT: Duration = Duration::from_secs(600);
/// How often a wait looks up whether it should go on.
const WAIT_STEP: Duration = Duration::from_millis(200);

/// Reads a reply, asking `give_up` every `WAIT_STEP` while nothing arrives.
fn read_reply(s: &mut Wire, mut give_up: impl FnMut() -> Option<Error>) -> Result<Msg> {
    fn fill(s: &mut Wire, buf: &mut [u8], give_up: &mut impl FnMut() -> Option<Error>) -> Result<()> {
        let mut at = 0;
        while at < buf.len() {
            match s.read(&mut buf[at..]) {
                Ok(0) => return Err(io_err("connection closed")),
                Ok(n) => at += n,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {
                    if let Some(e) = give_up() {
                        return Err(e);
                    }
                }
                Err(e) => return Err(io_err(e)),
            }
        }
        Ok(())
    }
    s.set_read_timeout(Some(WAIT_STEP)).map_err(io_err)?;
    let mut len = [0u8; 4];
    fill(s, &mut len, &mut give_up)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io_err("frame too large"));
    }
    let mut buf = vec![0u8; len];
    fill(s, &mut buf, &mut give_up)?;
    ciborium::from_reader(&buf[..]).map_err(io_err)
}

// ---------------------------------------------------------------------------
// Cluster
// ---------------------------------------------------------------------------

struct Peer {
    id: String,
    address: String,
    pool: Mutex<Vec<Wire>>,
    /// The node could not be reached: until this time a connection to it is
    /// given only the short time of a probe, so the requests routed
    /// meanwhile go on to another node quickly instead of each waiting for
    /// a connection of its own to time out.
    down_until: Mutex<Option<Instant>>,
}

/// How long a connection to another node may take to open (they are on one
/// network: a node that does not answer in this time is down).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
/// How long a node that could not be reached is taken to be down: it is
/// still tried, but with the short timeout of a probe.
const DOWN_FOR: Duration = Duration::from_secs(1);
/// How long a connection to a node taken to be down may take to open. A
/// node that is back answers in less than a millisecond on one network; a
/// node that is gone costs each request this long instead of the full
/// timeout. (Such a node is never skipped: the first attempt after it is
/// back must reach it, or it stays without word from its leaders long
/// enough to call elections of its own.)
const PROBE_TIMEOUT: Duration = Duration::from_millis(100);

/// Makes a connection between nodes notice a peer that has gone silent
/// (crashed machine, cut cable: nothing closes the connection): the peer
/// is probed once the connection has been quiet for a second, and data
/// it does not acknowledge within three fails the connection. Without it a
/// request sent to such a node waits for the read timeout. A busy peer
/// still answers probes, so long requests are not affected.
fn watch_peer(s: &TcpStream) {
    let sock = socket2::SockRef::from(s);
    let probes = socket2::TcpKeepalive::new().with_time(Duration::from_secs(1)).with_interval(Duration::from_secs(1));
    #[cfg(not(windows))]
    let probes = probes.with_retries(2);
    let _ = sock.set_tcp_keepalive(&probes);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let _ = sock.set_tcp_user_timeout(Some(Duration::from_secs(3)));
}

/// Outcome of a request a node could not serve because it does not lead the
/// group; carries the leader it knows of.
enum Routed<T> {
    Done(T),
    NotLeader(Option<NodeId>),
}

/// What became of a write proposed to a group.
#[derive(Clone)]
enum Proposed {
    Reply(crate::raft::CmdReply),
    NotLeader(Option<NodeId>),
    TimedOut,
    Failed(String),
}

/// A write waiting to be proposed: the group, the write and where its
/// outcome goes.
type Waiting = (Raft, Cmd, std::sync::mpsc::SyncSender<Proposed>);

/// Writes of one entry at most, and cells.
const BATCH_WRITES: usize = 256;
const BATCH_CELLS: usize = 100_000;

/// Proposes a write to a group and waits for it to be applied here. A
/// command too large for one entry goes as pieces, an entry each (see
/// `raft::Part`): it is applied with the last, whose answer is its own.
async fn propose(raft: Raft, cmd: Cmd) -> Proposed {
    let Some(pieces) = cmd.pieces(crate::raft::PART_BYTES) else {
        return propose_entry(&raft, cmd, WRITE_TIMEOUT).await;
    };
    drop(cmd);
    let of = pieces.len();
    let mut outcome = Proposed::Failed("a command of no pieces".into());
    for (i, piece) in pieces.into_iter().enumerate() {
        // (The last piece is answered once the whole command is applied.)
        let wait = if i + 1 == of { WRITE_TIMEOUT + Duration::from_millis(of as u64 * 250) } else { WRITE_TIMEOUT };
        outcome = propose_entry(&raft, piece, wait).await;
        if !matches!(&outcome, Proposed::Reply(r) if r.error.is_none()) {
            break;
        }
    }
    outcome
}

async fn propose_entry(raft: &Raft, cmd: Cmd, wait: Duration) -> Proposed {
    match tokio::time::timeout(wait, raft.client_write(cmd)).await {
        Err(_) => Proposed::TimedOut,
        Ok(Ok(resp)) => Proposed::Reply(resp.data),
        Ok(Err(openraft::error::RaftError::APIError(openraft::error::ClientWriteError::ForwardToLeader(f)))) => {
            Proposed::NotLeader(f.leader_id)
        }
        Ok(Err(e)) => Proposed::Failed(e.to_string()),
    }
}

/// The proposer of a shard group: takes the cell writes waiting for the
/// group and proposes them as one entry. A group takes an entry per sync
/// of its log (the consensus library waits for each append to be on disk
/// before it takes the next), so one write per entry was one write per
/// sync whatever the number of writers: 130 a second with one writer in
/// containers, about 300 with sixty-four. The writes that arrive while an
/// entry is on its way make up the next one. Each write of an entry is
/// applied or rejected by itself (`Database::apply_shard_entries`).
async fn proposer(mut waiting: tokio::sync::mpsc::UnboundedReceiver<Waiting>) {
    let cells =
        |cmd: &Cmd| cmd.ops.iter().filter_map(|op| op.cell_writes()).map(|(_, cells)| cells.len()).sum::<usize>();
    // (Whoever's they are: the entry's log record says whose each of its
    // operations is. Held to one user an entry, sixty-four planners saving
    // under their own names got an entry, and its sync, each.)
    loop {
        let Some(first) = waiting.recv().await else { break };
        let mut count = cells(&first.1);
        let mut writes = vec![first];
        while writes.len() < BATCH_WRITES && count < BATCH_CELLS {
            match waiting.try_recv() {
                Ok(next) => {
                    count += cells(&next.1);
                    writes.push(next);
                }
                Err(_) => break,
            }
        }
        let raft = writes[0].0.clone();
        if writes.len() == 1 {
            let (_, cmd, to) = writes.pop().expect("one write");
            let _ = to.send(propose(raft, cmd).await);
            continue;
        }
        let (cmds, to): (Vec<Cmd>, Vec<_>) = writes.into_iter().map(|(_, cmd, to)| (cmd, to)).unzip();
        // (The entry's own user where all its writes are one user's.)
        let user = cmds[0].user.clone().filter(|u| cmds.iter().all(|c| c.user.as_ref() == Some(u)));
        let outcome =
            propose(raft, Cmd { timestamp_us: now_us(), ops: Vec::new(), shard: None, batch: cmds, part: None, user })
                .await;
        match outcome {
            Proposed::Reply(reply) if reply.batch.len() == to.len() => {
                for (to, reply) in to.iter().zip(reply.batch) {
                    let _ = to.send(Proposed::Reply(reply));
                }
            }
            Proposed::Reply(reply) => {
                let why = format!("an entry of {} writes came back with {} outcomes", to.len(), reply.batch.len());
                to.iter().for_each(|to| drop(to.send(Proposed::Failed(why.clone()))));
            }
            other => to.iter().for_each(|to| drop(to.send(other.clone()))),
        }
    }
}

/// This node's view of the cluster: peers, consensus groups and their
/// leaders. Implements the engine's [`Remote`].
pub struct Cluster {
    config: ClusterConfig,
    me: NodeId,
    /// The nodes and shard placement as last applied through a catalog
    /// (seeded from the configuration).
    membership: RwLock<ClusterMembership>,
    peers: RwLock<HashMap<String, Arc<Peer>>>,
    /// How far each other node's clock was from this one's when last
    /// asked (milliseconds, positive: ahead), and whether that was out of
    /// step (see `watch_clocks`).
    clocks: Mutex<HashMap<String, (i64, bool)>>,
    stop: AtomicBool,
    runtime: Mutex<Option<tokio::runtime::Runtime>>,
    handle: tokio::runtime::Handle,
    groups: RwLock<HashMap<(String, Group), Raft>>,
    /// Held while a group is started (see `start_group`).
    starting: Mutex<()>,
    /// The proposers of the shard groups this node has led (see `proposer`).
    proposers: Mutex<HashMap<(String, u32), tokio::sync::mpsc::UnboundedSender<Waiting>>>,
    hints: Mutex<HashMap<(String, Group), NodeId>>,
    registry: Mutex<Weak<Registry>>,
    /// This cluster, to start groups from `&self` (set by `new`).
    this: Mutex<Weak<Cluster>>,
    /// Every node ever in the membership, by id: a node on its way out is
    /// still addressed until it has left every group.
    names: RwLock<HashMap<NodeId, String>>,
    /// Per group this node follows: when the leader last wrote to it, and
    /// the log position the leader had committed then.
    contact: Mutex<HashMap<(String, Group), (Instant, u64)>>,
    /// What the node speaks TLS to the others with (`Cluster.Tls`), read
    /// when the node starts.
    tls: std::sync::OnceLock<Arc<PeerTls>>,
}

/// A follower out of touch with its leader for longer than this serves no
/// reads (heartbeats come every 100 ms).
const CONTACT_FRESH: Duration = Duration::from_secs(1);
/// A leader serves reads while a majority acknowledged it no longer ago
/// than this share of the time the others wait before they may elect
/// another (twice the election timeout: 500 ms by default, so 300 ms). The
/// rest is room for the clocks of the machines running at different speeds.
const LEADER_LEASE_SHARE: (u64, u64) = (3, 5);
/// How long a read waits for a leader's lease to be renewed.
const LEASE_WAIT: Duration = Duration::from_millis(600);

impl Cluster {
    /// Cells of a cube from the leader of its shard, as they are or as a
    /// sandbox shows them.
    fn read_cells_from(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        coords: Vec<Vec<ElementId>>,
        sandbox: Option<(String, String, u64)>,
    ) -> Result<Vec<CellValue>> {
        let catalog = self.catalog_seen(database);
        let msg = Msg::ReadCells { db: database.into(), cube: cube.into(), coords, sandbox, catalog, positions: true };
        self.route(
            database,
            Some(shard),
            true,
            || Ok(Routed::NotLeader(None)),
            &msg,
            |m| match m {
                Msg::CellsAt { cells, positions } => {
                    self.saw_positions(database, &positions);
                    Ok(Routed::Done(cells))
                }
                Msg::Cells(v) => Ok(Routed::Done(v)),
                Msg::NotLeader { leader } => Ok(Routed::NotLeader(leader)),
                other => Err(io_err(format!("unexpected reply {other:?}"))),
            },
        )
    }

    /// Notes how far the shards were that another node's answer was read
    /// of: this node's copies of them answer no read before they are as far.
    fn saw_positions(&self, database: &str, positions: &[(u32, u64)]) {
        if let Ok(db) = self.database(&self.registry_hint(), database) {
            db.saw_positions(positions);
        }
    }

    pub fn new(config: ClusterConfig) -> Arc<Cluster> {
        let membership = ClusterMembership {
            nodes: config
                .nodes
                .iter()
                .map(|n| MemberNode {
                    id: config.raft_id(&n.id).unwrap_or(1),
                    name: n.id.clone(),
                    address: n.address.clone(),
                })
                .collect(),
            shards: (0..config.shard_count())
                .map(|s| config.replicas(s).iter().filter_map(|n| config.raft_id(&n.id)).collect())
                .collect(),
        };
        let peers = membership
            .nodes
            .iter()
            .filter(|n| n.name != config.node_id)
            .map(|n| {
                (
                    n.name.clone(),
                    Arc::new(Peer {
                        id: n.name.clone(),
                        address: n.address.clone(),
                        pool: Mutex::new(Vec::new()),
                        down_until: Mutex::new(None),
                    }),
                )
            })
            .collect();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("saltydb-raft")
            .enable_all()
            .build()
            .expect("cluster runtime");
        let handle = runtime.handle().clone();
        let cluster = Arc::new(Cluster {
            me: config.raft_id(&config.node_id).unwrap_or(1),
            config,
            membership: RwLock::new(membership.clone()),
            peers: RwLock::new(peers),
            clocks: Mutex::new(HashMap::new()),
            stop: AtomicBool::new(false),
            runtime: Mutex::new(Some(runtime)),
            handle,
            groups: RwLock::new(HashMap::new()),
            starting: Mutex::new(()),
            proposers: Mutex::new(HashMap::new()),
            hints: Mutex::new(HashMap::new()),
            registry: Mutex::new(Weak::new()),
            this: Mutex::new(Weak::new()),
            names: RwLock::new(membership.nodes.iter().map(|n| (n.id, n.name.clone())).collect()),
            contact: Mutex::new(HashMap::new()),
            tls: std::sync::OnceLock::new(),
        });
        *cluster.this.lock() = Arc::downgrade(&cluster);
        cluster
    }

    pub fn config(&self) -> &ClusterConfig {
        &self.config
    }

    /// The cluster's nodes and shard placement as this node knows them.
    pub fn membership(&self) -> ClusterMembership {
        self.membership.read().clone()
    }

    /// Takes a membership the catalog applied: new peers become reachable,
    /// each database keeps the shards placed here, and the groups of shards
    /// newly placed here start (they are filled by their leaders).
    fn apply_membership(&self, m: &ClusterMembership) {
        *self.membership.write() = m.clone();
        self.names.write().extend(m.nodes.iter().map(|n| (n.id, n.name.clone())));
        {
            let mut peers = self.peers.write();
            for n in m.nodes.iter().filter(|n| n.name != self.config.node_id) {
                let fresh = peers.get(&n.name).is_none_or(|p| p.address != n.address);
                if fresh {
                    peers.insert(
                        n.name.clone(),
                        Arc::new(Peer {
                            id: n.name.clone(),
                            address: n.address.clone(),
                            pool: Mutex::new(Vec::new()),
                            down_until: Mutex::new(None),
                        }),
                    );
                }
            }
        }
        let local: BTreeSet<u32> = m.shards_of(self.me).into_iter().collect();
        let (registry, this) = (self.registry.lock().upgrade(), self.this.lock().upgrade());
        if let (Some(registry), Some(this)) = (registry, this) {
            for db in registry.databases() {
                db.add_local_shards(&local);
                for s in &local {
                    if self.raft(db.name(), Some(*s)).is_none() {
                        if let Err(e) = start_group(&this, db, Some(*s), false) {
                            tracing::warn!(shard = s, error = %e, "cannot start shard group");
                        }
                    }
                }
            }
        }
    }

    /// Adds a node to the cluster: it joins the catalog group and takes
    /// over replicas of shards until the nodes hold about as many each, and
    /// fills shards below the replica count. The node must be running at
    /// `address` with a configuration naming this cluster's nodes.
    pub fn add_node(&self, name: &str, address: &str) -> Result<()> {
        let mut m = self.membership();
        if m.nodes.iter().any(|n| n.name == name) {
            return Err(Error::invalid(format!("node '{name}' is in the cluster already")));
        }
        let id = m.nodes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        m.nodes.push(MemberNode { id, name: name.into(), address: address.into() });
        let want = self.config.replica_count().min(m.nodes.len());
        for s in m.shards.iter_mut() {
            if s.len() < want {
                s.push(id);
            }
        }
        // Shards from the fullest nodes until the new node has its share.
        let per_node = |m: &ClusterMembership, n: u64| m.shards_of(n).len();
        loop {
            let mine = per_node(&m, id);
            let Some((donor, most)) =
                m.nodes.iter().map(|n| (n.id, per_node(&m, n.id))).filter(|(n, _)| *n != id).max_by_key(|(_, c)| *c)
            else {
                break;
            };
            if most <= mine + 1 {
                break;
            }
            let Some(s) = m.shards.iter().position(|r| r.contains(&donor) && !r.contains(&id)) else { break };
            let r = &mut m.shards[s];
            r.retain(|n| *n != donor);
            r.push(id);
        }
        self.reshape(m)
    }

    /// Removes a node from the cluster: the shards it held get another
    /// replica first, then it leaves every group. Its process can stop once
    /// this returns.
    pub fn remove_node(&self, name: &str) -> Result<()> {
        let mut m = self.membership();
        let Some(id) = m.id_of(name) else { return Err(Error::not_found("Node", name)) };
        if m.nodes.len() < 2 {
            return Err(Error::invalid("the last node cannot leave"));
        }
        m.nodes.retain(|n| n.id != id);
        for s in m.shards.iter_mut() {
            if s.contains(&id) {
                s.retain(|n| *n != id);
                let fewest = m.nodes.iter().filter(|n| !s.contains(&n.id)).map(|n| n.id).min_by_key(|n| {
                    // (Placement so far; `m.shards` is being edited, so count here.)
                    *n
                });
                if let Some(n) = fewest {
                    s.push(n);
                }
            }
        }
        self.reshape(m)
    }

    /// Brings every consensus group and every catalog to a membership: the
    /// catalog records it first (so every node, the new one included,
    /// knows every address), then the groups change (new members are added
    /// as learners, caught up, then made voters, so each group keeps its
    /// quorum throughout).
    fn reshape(&self, m: ClusterMembership) -> Result<()> {
        let registry = self.registry.lock().upgrade().ok_or_else(|| io_err("not serving"))?;
        let databases: Vec<Arc<Database>> = registry.databases().cloned().collect();
        // Every node learns the membership through the catalog (the leader
        // of a group needs a new node's address to add it); this node's
        // routing keeps the old members until then, so a leaving leader is
        // still reached.
        for db in &databases {
            db.execute(vec![Op::SetClusterMembership { membership: m.clone() }])?;
        }
        for db in &databases {
            self.change_group(db.name(), None, m.nodes.clone())?;
            for (s, replicas) in m.shards.iter().enumerate() {
                let members: Vec<MemberNode> = replicas.iter().filter_map(|id| m.node(*id).cloned()).collect();
                self.change_group(db.name(), Some(s as u32), members)?;
            }
        }
        Ok(())
    }

    /// Changes a group's members at its leader.
    fn change_group(&self, database: &str, group: Group, members: Vec<MemberNode>) -> Result<()> {
        let msg = Msg::ChangeGroup { db: database.into(), group, members: members.clone() };
        self.route(
            database,
            group,
            true,
            || self.change_group_local(database, group, &members),
            &msg,
            |m| match m {
                Msg::Ok => Ok(Routed::Done(())),
                Msg::NotLeader { leader } => Ok(Routed::NotLeader(leader)),
                other => Err(io_err(format!("unexpected reply {other:?}"))),
            },
        )
    }

    fn change_group_local(&self, database: &str, group: Group, members: &[MemberNode]) -> Result<Routed<()>> {
        let Some(raft) = self.raft(database, group) else { return Ok(Routed::NotLeader(None)) };
        if !self.is_leader(&raft) {
            return Ok(Routed::NotLeader(raft.metrics().borrow().current_leader));
        }
        let current: BTreeSet<NodeId> = raft.metrics().borrow().membership_config.membership().voter_ids().collect();
        let wanted: BTreeSet<NodeId> = members.iter().map(|n| n.id).collect();
        if current == wanted {
            return Ok(Routed::Done(()));
        }
        for n in members.iter().filter(|n| !current.contains(&n.id)) {
            let (r, id) = (raft.clone(), n.id);
            let added = self.run(async move {
                tokio::time::timeout(WRITE_TIMEOUT, r.add_learner(id, BasicNode::default(), true)).await
            })?;
            match added {
                Ok(Ok(_)) => {}
                Ok(Err(RaftError::APIError(openraft::error::ClientWriteError::ForwardToLeader(f)))) => {
                    return Ok(Routed::NotLeader(f.leader_id))
                }
                Ok(Err(e)) => {
                    return Err(io_err(format!("cannot add node {id} to {}: {e}", group_name(database, group))))
                }
                Err(_) => {
                    return Err(io_err(format!(
                        "node {id} did not catch up with {} in time",
                        group_name(database, group)
                    )))
                }
            }
        }
        // The learners' joint configuration may still be committing: wait it out.
        let deadline = Instant::now() + WRITE_TIMEOUT;
        loop {
            let (r, wanted) = (raft.clone(), wanted.clone());
            let changed =
                self.run(async move { tokio::time::timeout(WRITE_TIMEOUT, r.change_membership(wanted, false)).await })?;
            return match changed {
                Ok(Ok(_)) => Ok(Routed::Done(())),
                Ok(Err(RaftError::APIError(openraft::error::ClientWriteError::ForwardToLeader(f)))) => {
                    Ok(Routed::NotLeader(f.leader_id))
                }
                Ok(Err(RaftError::APIError(openraft::error::ClientWriteError::ChangeMembershipError(
                    openraft::error::ChangeMembershipError::InProgress(_),
                )))) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Ok(Err(e)) => {
                    let m = raft.metrics();
                    let m = m.borrow();
                    Err(io_err(format!("cannot change the members of {}: {e} (committed {:?}, last {:?}, replication {:?}, voters {:?})", group_name(database, group), m.last_applied, m.last_log_index, m.replication, m.membership_config.membership().voter_ids().collect::<Vec<_>>())))
                }
                Err(_) => {
                    // (What the group was at: whether it has a leader, the
                    // configuration it is in, how far each member got.)
                    let m = raft.metrics();
                    let m = m.borrow();
                    Err(io_err(format!(
                        "{} did not reach a quorum for its new members (leader {:?}, term {}, committed {:?}, last {:?}, membership {:?}, replication {:?})",
                        group_name(database, group),
                        m.current_leader,
                        m.current_term,
                        m.last_applied,
                        m.last_log_index,
                        m.membership_config.membership(),
                        m.replication
                    )))
                }
            };
        }
    }

    /// Runs a future on the cluster runtime from any (non-async) thread.
    fn run<T: Send + 'static>(&self, f: impl std::future::Future<Output = T> + Send + 'static) -> Result<T> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.handle.spawn(async move {
            let _ = tx.send(f.await);
        });
        rx.recv().map_err(|_| io_err("cluster runtime stopped"))
    }

    /// The node's TLS, when the cluster has it (read once; an error is one
    /// of the configuration).
    fn peer_tls(&self) -> Result<Option<Arc<PeerTls>>> {
        let Some(cfg) = &self.config.tls else { return Ok(None) };
        if let Some(tls) = self.tls.get() {
            return Ok(Some(tls.clone()));
        }
        let loaded = Arc::new(PeerTls::load(cfg, &self.config.node_id).map_err(Error::Config)?);
        Ok(Some(self.tls.get_or_init(|| loaded).clone()))
    }

    fn connect(&self, peer: &Peer) -> Result<Wire> {
        let down = peer.down_until.lock().is_some_and(|until| Instant::now() < until);
        let timeout = if down { PROBE_TIMEOUT } else { CONNECT_TIMEOUT };
        let opened = peer
            .address
            .to_socket_addrs()
            .map_err(|e| io_err(format!("cannot resolve {}: {e}", peer.address)))
            .and_then(|mut a| a.next().ok_or_else(|| io_err(format!("cannot resolve {}", peer.address))))
            .and_then(|addr| {
                TcpStream::connect_timeout(&addr, timeout)
                    .map_err(|e| io_err(format!("node {} ({}) unreachable: {e}", peer.id, peer.address)))
            });
        let s = match opened {
            Ok(s) => s,
            Err(e) => {
                *peer.down_until.lock() = Some(Instant::now() + DOWN_FOR);
                return Err(e);
            }
        };
        *peer.down_until.lock() = None;
        watch_peer(&s);
        s.set_nodelay(true).map_err(io_err)?;
        // (The handshake: a node that accepts and does not answer is down.)
        s.set_read_timeout(Some(Duration::from_secs(3))).map_err(io_err)?;
        let mut s = match self.peer_tls()? {
            None => Wire::Plain(s),
            // The node reached shows a certificate that names it.
            Some(tls) => match tls.connect(s, &peer.id) {
                Ok(wire) => wire,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    *peer.down_until.lock() = Some(Instant::now() + DOWN_FOR);
                    return Err(io_err(format!("node {} ({}) did not answer: {e}", peer.id, peer.address)));
                }
                Err(e) => {
                    return Err(io_err(format!(
                        "node {} ({}) refused the TLS connection, or its certificate does not name it: {e}",
                        peer.id, peer.address
                    )))
                }
            },
        };
        match introduce(&mut s, &self.config) {
            Ok(()) => Ok(s),
            // A node that accepts connections and does not answer (frozen).
            Err(Introduced::Silent(e)) => {
                *peer.down_until.lock() = Some(Instant::now() + DOWN_FOR);
                Err(e)
            }
            Err(Introduced::Refused(e)) => Err(e),
        }
    }

    /// Sends one request to a node and waits for the reply as `wait` says.
    ///
    /// A request that did not reach the node is an `unsent` error (and is
    /// tried once more on a fresh connection when a kept one had gone
    /// stale). Once a request was sent, only an idempotent one is sent
    /// again: of any other it is not known whether the node applied it.
    fn call(&self, node: &str, msg: &Msg, idempotent: bool, wait: Wait<'_>) -> Result<Msg> {
        let peer = self.peers.read().get(node).cloned().ok_or_else(|| io_err(format!("unknown node {node}")))?;
        let mut last = None;
        for attempt in 0..2 {
            // A kept connection the node has closed is not used.
            let pooled = loop {
                match peer.pool.lock().pop() {
                    Some(s) if s.still_open() => break Some(s),
                    Some(_) => continue,
                    None => break None,
                }
            };
            let fresh = pooled.is_none();
            let mut s = match pooled {
                Some(s) => s,
                None => self.connect(&peer).map_err(unsent)?,
            };
            if let Err(e) = write_msg(&mut s, msg) {
                // Nothing whole reached the node.
                peer.pool.lock().clear();
                last = Some(unsent(e));
                if fresh {
                    *peer.down_until.lock() = Some(Instant::now() + DOWN_FOR);
                    break;
                }
                continue;
            }
            let _waiting = saltydb_core::cancel::waiting_for(|| format!("node {node} to answer ({})", msg.kind()));
            let started = Instant::now();
            // Whether the wait was given up here (the node may be well).
            let mut gave_up = false;
            let reply = read_reply(&mut s, || {
                let waited = started.elapsed();
                let stop = match wait {
                    _ if waited >= READ_TIMEOUT => {
                        Some(io_err(format!("node {node} did not answer in {}s", READ_TIMEOUT.as_secs())))
                    }
                    Wait::For(limit) if waited >= limit => {
                        Some(io_err(format!("node {node} did not answer in {limit:?}")))
                    }
                    Wait::Leading(db, group, target) => {
                        let leader = self.raft(db, group).and_then(|r| r.metrics().borrow().current_leader);
                        leader
                            .filter(|l| *l != target)
                            .map(|_| io_err(format!("node {node} no longer leads {}", group_name(db, group))))
                    }
                    _ => None,
                };
                gave_up |= stop.is_some();
                stop
            });
            match reply {
                Ok(Msg::Error(e)) => {
                    peer.pool.lock().push(s);
                    return Err(e.into());
                }
                Ok(reply) => {
                    peer.pool.lock().push(s);
                    return Ok(reply);
                }
                Err(e) => {
                    // A connection that broke: the others kept to this node
                    // are as dead, and the node is not tried again at once
                    // (a new connection would wait for a node that has gone
                    // silent). A wait given up here says nothing about the
                    // node: a slow answer to a consensus message must not
                    // cut a healthy node off for a second and with that
                    // start an election.
                    if !gave_up {
                        peer.pool.lock().clear();
                        *peer.down_until.lock() = Some(Instant::now() + DOWN_FOR);
                    }
                    last = Some(e);
                    if !idempotent || attempt == 1 {
                        break;
                    }
                }
            }
        }
        Err(last.unwrap_or_else(|| io_err("request failed")))
    }

    /// The cluster as this node knows it: its nodes, and for the catalog
    /// and every shard of a database the nodes holding it and the one
    /// leading it (`saltydb.ClusterStatus`).
    pub fn status(&self, db: &str) -> serde_json::Value {
        let name = |id: NodeId| self.node_name(id).unwrap_or_else(|| id.to_string());
        let (nodes, shards): (Vec<NodeId>, usize) = {
            let m = self.membership.read();
            (m.nodes.iter().map(|n| n.id).collect(), m.shards.len())
        };
        let groups: Vec<serde_json::Value> = std::iter::once(None)
            .chain((0..shards as u32).map(Some))
            .map(|g: Group| {
                let leads = self.raft(db, g).is_some_and(|r| self.is_leader(&r));
                // How far this node's member of the group has got: its
                // term, the last entry of its log and the last it applied.
                let (term, last_log, applied) = self.raft(db, g).map_or((0, None, None), |r| {
                    let m = r.metrics();
                    let m = m.borrow();
                    (m.current_term, m.last_log_index, m.last_applied.map(|l| l.index))
                });
                serde_json::json!({
                    "Group": match g {
                        None => "catalog".to_string(),
                        Some(s) => format!("shard {s}"),
                    },
                    "Shard": g,
                    "Members": self.members(g).into_iter().map(name).collect::<Vec<_>>(),
                    "Leader": if leads { Some(self.config.node_id.clone()) } else { self.leader_hint(db, g).map(name) },
                    "LedHere": leads,
                    "Term": term,
                    "LastLogIndex": last_log,
                    "AppliedIndex": applied,
                })
            })
            .collect();
        let addresses = self.peers.read();
        let clocks = self.clocks.lock().clone();
        serde_json::json!({
            "Node": self.config.node_id,
            "Nodes": nodes.into_iter().map(|id| {
                let n = name(id);
                serde_json::json!({
                    "Id": n,
                    "Address": addresses.get(&n).map(|p| p.address.clone()).or_else(|| self.config.node(&n).map(|c| c.address.clone())),
                    // (How far its clock is from this node's, as last measured.)
                    "ClockOffsetMs": if n == self.config.node_id { Some(0) } else { clocks.get(&n).map(|(o, _)| *o) },
                })
            }).collect::<Vec<_>>(),
            "Groups": groups,
        })
    }

    /// Asks every other node its time and keeps how far its clock is from
    /// this one's (the answer taken as of the middle of the round trip): a
    /// node more than `CLOCK_STEP_MS` off is logged as a warning, and again
    /// when it is back in step. The times in the nodes' logs (audit, event,
    /// transaction) are their own clocks', and are compared across nodes.
    pub fn measure_clocks(&self) {
        let names: Vec<String> = self.peers.read().keys().cloned().collect();
        for node in names {
            let before = saltydb_core::time::now_ms();
            let Ok(Msg::ClockAt(there)) = self.call(&node, &Msg::Clock, true, Wait::For(CLOCK_ASK)) else { continue };
            let after = saltydb_core::time::now_ms();
            let offset = there as i64 - (before as i64 + after as i64) / 2;
            // (A round trip longer than the step says nothing either way.)
            if after.saturating_sub(before) > CLOCK_STEP_MS as u64 {
                continue;
            }
            let off = offset.abs() > CLOCK_STEP_MS;
            let was = self.clocks.lock().insert(node.clone(), (offset, off)).is_some_and(|(_, o)| o);
            if off && !was {
                tracing::warn!(node = %node, offset_ms = offset, "another node's clock is out of step with this one's: times in the logs of the two do not compare; keep every node's clock synchronized");
            } else if was && !off {
                tracing::info!(node = %node, offset_ms = offset, "another node's clock is in step with this one's again");
            }
        }
    }

    fn node_name(&self, id: NodeId) -> Option<String> {
        self.names.read().get(&id).cloned()
    }

    fn members(&self, group: Group) -> Vec<NodeId> {
        let m = self.membership.read();
        match group {
            None => m.nodes.iter().map(|n| n.id).collect(),
            Some(s) => m.shards.get(s as usize).cloned().unwrap_or_default(),
        }
    }

    fn raft(&self, db: &str, group: Group) -> Option<Raft> {
        self.groups.read().get(&(db.to_string(), group)).cloned()
    }

    fn is_leader(&self, raft: &Raft) -> bool {
        let m = raft.metrics();
        let m = m.borrow();
        m.current_leader == Some(self.me) && m.state == openraft::ServerState::Leader
    }

    /// Best guess of a group's leader.
    fn leader_hint(&self, db: &str, group: Group) -> Option<NodeId> {
        if let Some(r) = self.raft(db, group) {
            if let Some(l) = r.metrics().borrow().current_leader {
                return Some(l);
            }
        }
        self.hints.lock().get(&(db.to_string(), group)).copied()
    }

    /// Sends a request to a group's leader, following `NotLeader` hints and
    /// waiting out elections.
    fn route<T>(
        &self,
        db: &str,
        group: Group,
        idempotent: bool,
        local: impl Fn() -> Result<Routed<T>>,
        remote: &Msg,
        decode: impl Fn(Msg) -> Result<Routed<T>>,
    ) -> Result<T> {
        let members = self.members(group);
        // (Elections take about a second: a group without a leader for this
        // long has lost its majority.)
        let deadline = Instant::now() + ROUTE_TIMEOUT;
        let mut rotate = 0usize;
        let mut last_err: Option<Error> = None;
        let _waiting = saltydb_core::cancel::waiting_for(|| {
            format!("the leader of {} ({})", group_name(db, group), remote.kind())
        });
        loop {
            if Instant::now() > deadline {
                return Err(last_err.unwrap_or_else(|| io_err(format!("no leader for {}", group_name(db, group)))));
            }
            // A hinted leader outside the members is one on its way out of
            // the group: it leads until the change commits.
            let target = self
                .leader_hint(db, group)
                .filter(|t| members.contains(t) || self.node_name(*t).is_some())
                .unwrap_or_else(|| {
                    rotate += 1;
                    members[rotate % members.len()]
                });
            let outcome = if target == self.me {
                if self.raft(db, group).is_some() {
                    local()
                } else {
                    Ok(Routed::NotLeader(None))
                }
            } else {
                match self.node_name(target) {
                    Some(name) => {
                        self.call(&name, remote, idempotent, Wait::Leading(db, group, target)).and_then(&decode)
                    }
                    None => Ok(Routed::NotLeader(None)),
                }
            };
            match outcome {
                Ok(Routed::Done(v)) => {
                    self.hints.lock().insert((db.to_string(), group), target);
                    return Ok(v);
                }
                Ok(Routed::NotLeader(hint)) => {
                    let mut hints = self.hints.lock();
                    match hint.filter(|h| *h != target) {
                        Some(h) => {
                            hints.insert((db.to_string(), group), h);
                        }
                        None => {
                            hints.remove(&(db.to_string(), group));
                            drop(hints);
                            std::thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
                // A write that was sent and not answered is not sent again:
                // the node may have applied it (an increment would count
                // twice, and a value written again could replace one
                // written and acknowledged since).
                Err(e) if is_transport(&e) && !idempotent && !is_unsent(&e) => {
                    self.hints.lock().remove(&(db.to_string(), group));
                    let why = match &e {
                        Error::Cluster { message, .. } => message.clone(),
                        other => other.to_string(),
                    };
                    return Err(io_err(format!(
                        "the change was sent to the leader of {} and not confirmed ({why}); whether it was applied is not known",
                        group_name(db, group)
                    )));
                }
                Err(e) if is_transport(&e) => {
                    self.hints.lock().remove(&(db.to_string(), group));
                    last_err = Some(e);
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Leader side of a write: prepares and proposes the transaction.
    fn write_local(
        &self,
        db: &Arc<Database>,
        group: Group,
        ops: Vec<Op>,
        holder: u64,
    ) -> Result<Routed<RemoteExecuted>> {
        let Some(raft) = self.raft(db.name(), group) else { return Ok(Routed::NotLeader(None)) };
        if !self.is_leader(&raft) {
            return Ok(Routed::NotLeader(raft.metrics().borrow().current_leader));
        }
        // (`accepted`: the cubes count the write as on its way until this
        // returns, with the write applied here or refused; one that was not
        // confirmed in time, until it is resolved: see
        // `count_until_resolved`.)
        let late = raft.clone();
        let (cmd, mut accepted) = match group {
            None => (
                Cmd {
                    timestamp_us: now_us(),
                    ops: db.prepare_catalog(ops)?,
                    shard: None,
                    batch: Vec::new(),
                    part: None,
                    user: saltydb_core::audit::acting(),
                },
                None,
            ),
            Some(_) => {
                let (w, accepted) = db.prepare_shard(group.expect("shard group"), &ops, holder)?;
                (
                    Cmd {
                        timestamp_us: now_us(),
                        ops,
                        shard: Some(w),
                        batch: Vec::new(),
                        part: None,
                        user: saltydb_core::audit::acting(),
                    },
                    Some(accepted),
                )
            }
        };
        // Without a quorum a write would wait forever: give up after a while.
        let _waiting = saltydb_core::cancel::waiting_for(|| {
            format!("a majority of {} to take the change", group_name(db.name(), group))
        });
        let proposed = match group {
            // Cell writes of a shard go through the group's proposer, which
            // puts those waiting together into one entry.
            Some(shard) if Database::batchable(&cmd.ops) => {
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                let mut waiting = (raft, cmd, tx);
                loop {
                    let proposer = {
                        let mut proposers = self.proposers.lock();
                        proposers
                            .entry((db.name().to_string(), shard))
                            .or_insert_with(|| {
                                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                                self.handle.spawn(proposer(rx));
                                tx
                            })
                            .clone()
                    };
                    match proposer.send(waiting) {
                        Ok(()) => break,
                        // (Its task is gone: a new one.)
                        Err(back) => {
                            waiting = back.0;
                            self.proposers.lock().remove(&(db.name().to_string(), shard));
                        }
                    }
                }
                rx.recv().map_err(|_| io_err("cluster runtime stopped"))?
            }
            _ => self.run(propose(raft, cmd))?,
        };
        match proposed {
            Proposed::Reply(reply) => match reply.error {
                Some(e) => Err(e.into()),
                None => Ok(Routed::Done(RemoteExecuted { lsn: reply.lsn, catalog_lsn: db.last_lsn() })),
            },
            Proposed::NotLeader(leader) => Ok(Routed::NotLeader(leader)),
            // Not known to have failed: the entry is in the leader's log
            // and is committed if a majority takes it later. Said so, and
            // as the cluster's state, not as a failure (robustness X5: told
            // "did not reach a quorum", a client sent an increment again).
            Proposed::TimedOut => {
                if let Some(accepted) = accepted.take() {
                    Self::count_until_resolved(late, accepted);
                }
                Err(Error::Cluster {
                sent: true,
                message: format!(
                    "{} did not confirm the change within {}s (are enough replicas running?). Whether it was made is not known: it may still be. Read it back before sending it again",
                    group_name(db.name(), group),
                    WRITE_TIMEOUT.as_secs()
                ),
            })
            }
            Proposed::Failed(why) => Err(io_err(format!("consensus write failed: {why}"))),
        }
    }

    /// Grants ownership of a cube to a transaction on another node, if this
    /// node leads the cube's shard.
    fn lock_local(
        &self,
        db: &Arc<Database>,
        cube: &str,
        holder: u64,
        wait: Duration,
        lease: Duration,
    ) -> Result<Routed<u64>> {
        let model = db.model();
        let c = model.cube(cube)?;
        let Some(raft) = self.raft(db.name(), Some(c.shard())) else { return Ok(Routed::NotLeader(None)) };
        if !self.is_leader(&raft) {
            return Ok(Routed::NotLeader(raft.metrics().borrow().current_leader));
        }
        db.own_cube(c, holder, wait, Some(lease))?;
        Ok(Routed::Done(db.applied_lsn(Some(c.shard()))))
    }

    /// Whether every member of a shard group has applied its log to `index`.
    /// The leader knows how far each follower's log has got, not how much of
    /// it the follower has applied: each is asked. (Taken for applied, a
    /// cube move deleted the copy a follower had yet to adopt, and its cube
    /// stayed empty.)
    fn applied_everywhere_local(&self, database: &str, shard: u32, index: u64) -> Result<Routed<bool>> {
        let Some(raft) = self.raft(database, Some(shard)) else { return Ok(Routed::NotLeader(None)) };
        if !self.is_leader(&raft) {
            return Ok(Routed::NotLeader(raft.metrics().borrow().current_leader));
        }
        let others: Vec<NodeId> = self.members(Some(shard)).into_iter().filter(|n| *n != self.me).collect();
        let logged = {
            let m = raft.metrics();
            let m = m.borrow();
            m.replication
                .as_ref()
                .is_some_and(|r| others.iter().all(|n| r.get(n).copied().flatten().is_some_and(|l| l.index >= index)))
        };
        let applied = |n: &NodeId| -> bool {
            let msg = Msg::AppliedHere { db: database.into(), shard, index };
            let asked = self.node_name(*n).map(|name| self.call(&name, &msg, true, Wait::For(CATALOG_ASK)));
            matches!(asked, Some(Ok(Msg::Applied(true))))
        };
        if !logged || !self.applied_here(database, shard, index) {
            return Ok(Routed::Done(false));
        }
        // The followers are asked at the same time: each answer is a round
        // trip of its own. (In turn, the answer took as long as all of them
        // together.)
        let everywhere = match others.as_slice() {
            [] => true,
            [one] => applied(one),
            several => std::thread::scope(|s| {
                let asked: Vec<_> = several.iter().map(|n| s.spawn(|| applied(n))).collect();
                asked.into_iter().all(|a| a.join().unwrap_or(false))
            }),
        };
        Ok(Routed::Done(everywhere))
    }

    /// Whether this node's member of a shard group has applied its log to
    /// `index`.
    fn applied_here(&self, database: &str, shard: u32, index: u64) -> bool {
        let Some(raft) = self.raft(database, Some(shard)) else { return false };
        let m = raft.metrics();
        let applied = m.borrow().last_applied;
        applied.is_some_and(|l| l.index >= index)
    }

    fn renew_local(
        &self,
        db: &Arc<Database>,
        cube: &str,
        shard: u32,
        holder: u64,
        lease: Duration,
    ) -> Result<Routed<bool>> {
        let Some(raft) = self.raft(db.name(), Some(shard)) else { return Ok(Routed::NotLeader(None)) };
        if !self.is_leader(&raft) {
            return Ok(Routed::NotLeader(raft.metrics().borrow().current_leader));
        }
        let model = db.model();
        let c = model.cube(cube)?;
        // (Moved, as the leader of the shard it left has it: its writers
        // find it on its new shard.)
        if c.shard() != shard {
            return Ok(Routed::Done(false));
        }
        db.renew_cube(c, holder, lease)?;
        Ok(Routed::Done(true))
    }

    /// Counts a write that was not confirmed in time as on its way to its
    /// cubes until it is applied here or cannot be any more: this node's
    /// member of the group has applied its log up to where it ended when
    /// the wait was given up, or leads the group no longer. (It was let go
    /// of at once: an entry still in the log is applied if a majority takes
    /// it later, into a cube a move had begun to copy meanwhile.)
    fn count_until_resolved(raft: Raft, accepted: saltydb_core::WritesAccepted) {
        let upto = raft.metrics().borrow().last_log_index.unwrap_or(0);
        let started = std::thread::Builder::new().name("saltydb-late-write".into()).spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(600);
            loop {
                let (applied, leads) = {
                    let m = raft.metrics();
                    let m = m.borrow();
                    (m.last_applied.map_or(0, |l| l.index), m.state == openraft::ServerState::Leader)
                };
                if applied >= upto || !leads || Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            drop(accepted);
        });
        if let Err(e) = started {
            tracing::warn!(error = %e, "a write not confirmed in time is not counted as on its way");
        }
    }

    fn unlock_local(&self, db: &Arc<Database>, cube: &str, holder: u64) -> Result<Routed<()>> {
        let model = db.model();
        let c = model.cube(cube)?;
        let Some(raft) = self.raft(db.name(), Some(c.shard())) else { return Ok(Routed::NotLeader(None)) };
        if !self.is_leader(&raft) {
            return Ok(Routed::NotLeader(raft.metrics().borrow().current_leader));
        }
        db.release_cube(c, holder);
        Ok(Routed::Done(()))
    }

    fn database(&self, registry: &Weak<Registry>, name: &str) -> Result<Arc<Database>> {
        registry.upgrade().and_then(|r| r.get(name).cloned()).ok_or_else(|| Error::not_found("Database", name))
    }

    /// The catalog position this node has reached, sent along with what it
    /// asks of another node: a cube made a moment ago is known here before
    /// the node its shard is led by has applied the change, and that node
    /// answered "not found" to the first write of the cube (one run in ten
    /// of a test that makes cubes and writes to them at once).
    fn catalog_seen(&self, database: &str) -> u64 {
        self.database(&self.registry_hint(), database).map_or(0, |db| db.last_lsn())
    }

    /// Waits for this node's catalog to come as far as its leader's (a
    /// moment at most): a node that does not know what a request names may
    /// be the moment behind that the change takes to reach it. Where no
    /// leader is known, or it cannot be asked (a node just started), as far
    /// as any of the other nodes.
    pub fn catch_up_catalog(&self, db: &Database) {
        let ask = |id: NodeId| -> Option<u64> {
            let msg = Msg::CatalogPosition { db: db.name().to_string() };
            match self.call(&self.node_name(id)?, &msg, true, Wait::For(CATALOG_ASK)) {
                Ok(Msg::CatalogAt(at)) => Some(at),
                _ => None,
            }
        };
        let leader = self.leader_hint(db.name(), None);
        if leader != Some(self.me) {
            let others = || self.members(None).into_iter().filter(|id| *id != self.me && Some(*id) != leader);
            let furthest = leader.and_then(ask).or_else(|| others().filter_map(ask).max());
            let _ = db.await_catalog_for(furthest.unwrap_or(0), CATALOG_ASK);
        }
    }

    /// MDX pushdown: runs a query on the leader of the cube's shard.
    pub fn execute_mdx(
        &self,
        db: &str,
        shard: u32,
        text: &str,
        opts: MdxOptions,
        model: &Model,
        identity: &crate::auth::Identity,
        sandbox: Option<(String, String, u64)>,
        session_subsets: Vec<crate::session_subsets::Entry>,
    ) -> Result<CellsetResult> {
        let msg = Msg::ExecuteMdx {
            db: db.into(),
            mdx: text.into(),
            strict_names: opts.strict_names,
            identity: Some((identity.user.clone(), identity.groups.clone(), identity.admin)),
            sandbox,
            session_subsets,
            catalog: self.catalog_seen(db),
        };
        let wire = self.route(
            db,
            Some(shard),
            true,
            || Ok(Routed::NotLeader(None)),
            &msg,
            |m| match m {
                Msg::Cellset(w) => Ok(Routed::Done(w)),
                Msg::NotLeader { leader } => Ok(Routed::NotLeader(leader)),
                other => Err(io_err(format!("unexpected reply {other:?}"))),
            },
        )?;
        self.saw_positions(db, &wire.positions);
        wire.into_result(model)
    }

    pub fn stop(&self) {
        if self.stop.swap(true, Ordering::AcqRel) {
            return;
        }
        let rafts: Vec<Raft> = self.groups.write().drain().map(|(_, r)| r).collect();
        for r in rafts {
            let _ = self.run(async move { r.shutdown().await });
        }
        if let Some(rt) = self.runtime.lock().take() {
            rt.shutdown_background();
        }
    }
}

fn group_name(db: &str, group: Group) -> String {
    match group {
        None => format!("{db}/catalog"),
        Some(s) => format!("{db}/shard {s}"),
    }
}

fn is_transport(e: &Error) -> bool {
    matches!(e, Error::Cluster { .. })
}

use saltydb_core::time::now_us;

impl Remote for Cluster {
    fn execute(&self, database: &str, shard: Option<u32>, ops: Vec<Op>) -> Result<RemoteExecuted> {
        self.execute_as(database, shard, ops, 0)
    }

    fn execute_as(&self, database: &str, shard: Option<u32>, ops: Vec<Op>, holder: u64) -> Result<RemoteExecuted> {
        let catalog = self.catalog_seen(database);
        let msg = Msg::Execute {
            db: database.into(),
            group: shard,
            ops: ops.clone(),
            holder,
            catalog,
            user: saltydb_core::audit::acting(),
        };
        let registry = self.registry_hint();
        self.route(
            database,
            shard,
            false,
            || {
                let db = self.database(&registry, database)?;
                self.write_local(&db, shard, ops.clone(), holder)
            },
            &msg,
            |m| match m {
                Msg::Executed(r) => Ok(Routed::Done(r)),
                Msg::NotLeader { leader } => Ok(Routed::NotLeader(leader)),
                other => Err(io_err(format!("unexpected reply {other:?}"))),
            },
        )
    }

    fn read_cells(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        coords: Vec<Vec<ElementId>>,
    ) -> Result<Vec<CellValue>> {
        self.read_cells_from(database, shard, cube, coords, None)
    }

    fn read_cells_in_sandbox(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        coords: Vec<Vec<ElementId>>,
        sandbox: (String, String, u64),
    ) -> Result<Vec<CellValue>> {
        self.read_cells_from(database, shard, cube, coords, Some(sandbox))
    }

    fn lock_cube(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        holder: u64,
        wait: Duration,
        lease: Duration,
    ) -> Result<u64> {
        let msg = Msg::LockCube {
            db: database.into(),
            cube: cube.into(),
            holder,
            wait_ms: wait.as_millis() as u64,
            lease_ms: lease.as_millis() as u64,
            catalog: self.catalog_seen(database),
        };
        let registry = self.registry_hint();
        self.route(
            database,
            Some(shard),
            true,
            || {
                let db = self.database(&registry, database)?;
                self.lock_local(&db, cube, holder, wait, lease)
            },
            &msg,
            |m| match m {
                Msg::Locked { lsn } => Ok(Routed::Done(lsn)),
                Msg::NotLeader { leader } => Ok(Routed::NotLeader(leader)),
                other => Err(io_err(format!("unexpected reply {other:?}"))),
            },
        )
    }

    fn unlock_cube(&self, database: &str, shard: u32, cube: &str, holder: u64) -> Result<()> {
        let msg = Msg::UnlockCube { db: database.into(), cube: cube.into(), holder };
        let registry = self.registry_hint();
        self.route(
            database,
            Some(shard),
            true,
            || {
                let db = self.database(&registry, database)?;
                self.unlock_local(&db, cube, holder)
            },
            &msg,
            |m| match m {
                Msg::Ok => Ok(Routed::Done(())),
                Msg::NotLeader { leader } => Ok(Routed::NotLeader(leader)),
                other => Err(io_err(format!("unexpected reply {other:?}"))),
            },
        )
    }

    fn renew_cube(&self, database: &str, shard: u32, cube: &str, holder: u64, lease: Duration) -> Result<bool> {
        let msg = Msg::RenewCube {
            db: database.into(),
            cube: cube.into(),
            shard,
            holder,
            lease_ms: lease.as_millis() as u64,
        };
        let registry = self.registry_hint();
        self.route(
            database,
            Some(shard),
            true,
            || {
                let db = self.database(&registry, database)?;
                self.renew_local(&db, cube, shard, holder, lease)
            },
            &msg,
            |m| match m {
                Msg::Applied(kept) => Ok(Routed::Done(kept)),
                Msg::NotLeader { leader } => Ok(Routed::NotLeader(leader)),
                other => Err(io_err(format!("unexpected reply {other:?}"))),
            },
        )
    }

    fn cube_cells(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        start: usize,
        limit: usize,
    ) -> Result<Vec<saltydb_core::CellWrite>> {
        let msg = Msg::CubeCells { db: database.into(), cube: cube.into(), start: start as u64, limit: limit as u64 };
        let registry = self.registry_hint();
        self.route(
            database,
            Some(shard),
            true,
            || {
                let db = self.database(&registry, database)?;
                let model = db.model();
                let c = model.cube(cube)?;
                if !self.serves_reads(database, c.shard()) {
                    return Ok(Routed::NotLeader(self.leader_hint(database, Some(c.shard()))));
                }
                Ok(Routed::Done(c.stored_cells_page(start, limit)?))
            },
            &msg,
            |m| match m {
                Msg::CellPage(cells) => Ok(Routed::Done(cells)),
                Msg::NotLeader { leader } => Ok(Routed::NotLeader(leader)),
                other => Err(io_err(format!("unexpected reply {other:?}"))),
            },
        )
    }

    fn cube_cell_count(&self, database: &str, shard: u32, cube: &str) -> Result<u64> {
        let msg = Msg::CubeCount { db: database.into(), cube: cube.into() };
        let registry = self.registry_hint();
        self.route(
            database,
            Some(shard),
            true,
            || {
                let db = self.database(&registry, database)?;
                let model = db.model();
                let c = model.cube(cube)?;
                if !self.serves_reads(database, c.shard()) {
                    return Ok(Routed::NotLeader(self.leader_hint(database, Some(c.shard()))));
                }
                let (n, t) = c.stored_cells();
                Ok(Routed::Done((n + t) as u64))
            },
            &msg,
            |m| match m {
                Msg::Count(n) => Ok(Routed::Done(n)),
                Msg::NotLeader { leader } => Ok(Routed::NotLeader(leader)),
                other => Err(io_err(format!("unexpected reply {other:?}"))),
            },
        )
    }

    fn shard_applied_everywhere(&self, database: &str, shard: u32, index: u64) -> Result<bool> {
        let msg = Msg::ShardApplied { db: database.into(), shard, index };
        self.route(
            database,
            Some(shard),
            true,
            || self.applied_everywhere_local(database, shard, index),
            &msg,
            |m| match m {
                Msg::Applied(b) => Ok(Routed::Done(b)),
                Msg::NotLeader { leader } => Ok(Routed::NotLeader(leader)),
                other => Err(io_err(format!("unexpected reply {other:?}"))),
            },
        )
    }

    fn membership_applied(&self, _database: &str, membership: &ClusterMembership) {
        if *self.membership.read() != *membership {
            self.apply_membership(membership);
        }
    }

    fn serves_reads(&self, database: &str, shard: u32) -> bool {
        let group = Some(shard);
        let Some(raft) = self.raft(database, group) else { return false };
        if !self.is_leader(&raft) {
            return false;
        }
        // A leader answers reads only while a majority has acknowledged it
        // recently (a lease shorter than the time the others wait before
        // electing another): a leader cut off from the others still takes
        // itself for the leader, and would answer from the past while they
        // go on without it. A lease that has just run out (a slow
        // heartbeat) is waited for briefly.
        if self.members(group).len() <= 1 {
            return true;
        }
        let _waiting = saltydb_core::cancel::waiting_for(|| {
            format!("a majority of {} to acknowledge this leader", group_name(database, group))
        });
        let deadline = Instant::now() + LEASE_WAIT;
        loop {
            // (And one just elected may not have applied what was committed
            // before it: it has once it applied an entry of its own term,
            // the first it logs.)
            let (leads, acknowledged, caught_up) = {
                let m = raft.metrics();
                let m = m.borrow();
                (
                    m.current_leader == Some(self.me) && m.state == openraft::ServerState::Leader,
                    m.millis_since_quorum_ack,
                    m.last_applied.is_some_and(|at| at.leader_id.term == m.current_term),
                )
            };
            if !leads {
                return false;
            }
            let lease = self.config.election_timeout_ms() * 2 * LEADER_LEASE_SHARE.0 / LEADER_LEASE_SHARE.1;
            if caught_up && acknowledged.is_some_and(|ms| ms <= lease) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn leader_committed(&self, database: &str, shard: u32) -> Option<u64> {
        let (at, committed) = *self.contact.lock().get(&(database.to_string(), Some(shard)))?;
        (at.elapsed() < CONTACT_FRESH).then_some(committed)
    }

    fn leaf_cells(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        under: Vec<ElementId>,
    ) -> Result<Vec<(Vec<ElementId>, f64)>> {
        let catalog = self.catalog_seen(database);
        let msg = Msg::LeafCells { db: database.into(), cube: cube.into(), under, catalog, positions: true };
        self.route(
            database,
            Some(shard),
            true,
            || Ok(Routed::NotLeader(None)),
            &msg,
            |m| match m {
                Msg::LeavesAt { leaves, positions } => {
                    self.saw_positions(database, &positions);
                    Ok(Routed::Done(leaves))
                }
                Msg::Leaves(v) => Ok(Routed::Done(v)),
                Msg::NotLeader { leader } => Ok(Routed::NotLeader(leader)),
                other => Err(io_err(format!("unexpected reply {other:?}"))),
            },
        )
    }
}

impl Cluster {
    fn registry_hint(&self) -> Weak<Registry> {
        self.registry.lock().clone()
    }
}

// ---------------------------------------------------------------------------
// Consensus network
// ---------------------------------------------------------------------------

pub struct NetFactory {
    cluster: Weak<Cluster>,
    db: String,
    group: Group,
}

pub struct Net {
    cluster: Weak<Cluster>,
    db: String,
    group: Group,
    target: NodeId,
}

impl RaftNetworkFactory<TypeConfig> for NetFactory {
    type Network = Net;

    async fn new_client(&mut self, target: NodeId, _node: &BasicNode) -> Net {
        Net { cluster: self.cluster.clone(), db: self.db.clone(), group: self.group, target }
    }
}

type RpcErr<E = RaftError<NodeId>> = RPCError<NodeId, BasicNode, E>;

impl Net {
    /// Sends a consensus message and waits for its reply as long as the
    /// sender itself does (a thread must not stay parked on a node that
    /// has stopped answering).
    async fn send(&self, msg: Msg, option: &RPCOption) -> std::result::Result<Msg, Error> {
        let cluster = self.cluster.upgrade().ok_or_else(|| io_err("cluster stopped"))?;
        let name = cluster.node_name(self.target).ok_or_else(|| io_err("unknown node"))?;
        let limit = option.hard_ttl().max(Duration::from_millis(200));
        tokio::task::spawn_blocking(move || cluster.call(&name, &msg, true, Wait::For(limit))).await.map_err(io_err)?
    }
}

impl RaftNetwork<TypeConfig> for Net {
    /// How long replication to a node that could not be reached pauses
    /// before it tries again (the library's default is 500 ms): a node that
    /// is back hears from its leaders within this time, well before it
    /// would look for leaders of its own.
    fn backoff(&self) -> openraft::network::Backoff {
        openraft::network::Backoff::new(std::iter::repeat(Duration::from_millis(150)))
    }

    async fn append_entries(
        &mut self,
        rpc: AppendEntriesRequest<TypeConfig>,
        option: RPCOption,
    ) -> std::result::Result<AppendEntriesResponse<NodeId>, RpcErr> {
        match self.send(Msg::Append { db: self.db.clone(), group: self.group, req: rpc }, &option).await {
            Ok(Msg::AppendOk(r)) => Ok(r),
            Ok(other) => Err(RPCError::Unreachable(Unreachable::new(&io_err(format!("unexpected reply {other:?}"))))),
            Err(e) => Err(RPCError::Unreachable(Unreachable::new(&e))),
        }
    }

    async fn install_snapshot(
        &mut self,
        rpc: InstallSnapshotRequest<TypeConfig>,
        option: RPCOption,
    ) -> std::result::Result<InstallSnapshotResponse<NodeId>, RpcErr<RaftError<NodeId, InstallSnapshotError>>> {
        match self.send(Msg::Snapshot { db: self.db.clone(), group: self.group, req: rpc }, &option).await {
            Ok(Msg::SnapshotOk(r)) => Ok(r),
            Ok(other) => Err(RPCError::Unreachable(Unreachable::new(&io_err(format!("unexpected reply {other:?}"))))),
            Err(e) => Err(RPCError::Unreachable(Unreachable::new(&e))),
        }
    }

    async fn vote(
        &mut self,
        rpc: VoteRequest<NodeId>,
        option: RPCOption,
    ) -> std::result::Result<VoteResponse<NodeId>, RpcErr> {
        match self.send(Msg::Vote { db: self.db.clone(), group: self.group, req: rpc }, &option).await {
            Ok(Msg::VoteOk(r)) => Ok(r),
            Ok(other) => Err(RPCError::Unreachable(Unreachable::new(&io_err(format!("unexpected reply {other:?}"))))),
            Err(e) => Err(RPCError::Unreachable(Unreachable::new(&e))),
        }
    }
}

// ---------------------------------------------------------------------------
// Start-up and server side
// ---------------------------------------------------------------------------

/// Starts the peer listener and this node's consensus groups.
pub fn start(registry: &Arc<Registry>, cluster: &Arc<Cluster>) -> Result<()> {
    *cluster.registry.lock() = Arc::downgrade(registry);
    let cfg = cluster.config();
    let listen = match &cfg.listen {
        Some(l) => l.clone(),
        None => cfg.node(&cfg.node_id).map(|n| n.address.clone()).unwrap_or_default(),
    };
    // (A certificate that cannot be read, or does not name this node, stops
    // the start.)
    let tls = cluster.peer_tls()?;
    let listener =
        TcpListener::bind(&listen).map_err(|e| Error::Config(format!("cannot bind peer address {listen}: {e}")))?;
    listener.set_nonblocking(true).map_err(io_err)?;
    tracing::info!(address = %listen, node = %cfg.node_id, "cluster peer protocol listening");
    // The other nodes' clocks, compared with this one's now and then.
    let watched = Arc::downgrade(cluster);
    let clocks = std::thread::Builder::new().name("saltydb-clocks".into()).spawn(move || loop {
        std::thread::sleep(CLOCK_EVERY);
        match watched.upgrade() {
            Some(c) if !c.stop.load(Ordering::Acquire) => c.measure_clocks(),
            _ => return,
        }
    });
    if let Err(e) = clocks {
        tracing::warn!(error = %e, "the nodes' clocks are not compared: its thread could not be started");
    }
    let weak = Arc::downgrade(registry);
    let c = cluster.clone();
    let handshakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    std::thread::Builder::new()
        .name("saltydb-peer-listener".into())
        .spawn(move || loop {
            if c.stop.load(Ordering::Acquire) {
                return;
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    // (Connections that have not shown the secret yet are
                    // few at once: each holds a thread.)
                    if handshakes.fetch_add(1, Ordering::AcqRel) >= MAX_HANDSHAKES {
                        handshakes.fetch_sub(1, Ordering::AcqRel);
                        drop(stream);
                        continue;
                    }
                    let (weak, c, handshakes, tls) = (weak.clone(), c.clone(), handshakes.clone(), tls.clone());
                    let _ = std::thread::Builder::new()
                        .name("saltydb-peer".into())
                        .spawn(move || serve(stream, tls, weak, c, handshakes));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => {
                    tracing::warn!(error = %e, "peer accept failed");
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        })
        .map_err(io_err)?;

    // A membership recorded in a catalog (nodes joined or left since the
    // configuration was written) is what counts.
    for db in registry.databases() {
        if let Some(m) = db.model().cluster.clone() {
            cluster.apply_membership(&m);
        }
    }
    for db in registry.databases() {
        let mut groups: Vec<Group> = vec![None];
        groups.extend(cluster.membership().shards_of(cluster.me).into_iter().map(Some));
        for group in groups {
            let bootstrap = match group {
                None => cfg.is_catalog(),
                Some(s) => cluster.members(Some(s)).first() == Some(&cluster.me),
            };
            start_group(cluster, db, group, bootstrap)?;
        }
    }
    Ok(())
}

/// Longest wait for a node to acknowledge a piece of a snapshot (the last
/// one: to install it). A node that cannot be reached fails at once; this
/// only bounds one that accepted the piece and went silent.
const SNAPSHOT_PIECE_TIMEOUT_MS: u64 = 10 * 60 * 1000;

/// Starts a consensus group of a database on this node; a fresh group is
/// initialized with its members when this node bootstraps it (the catalog
/// node, or a shard's first replica), otherwise its leader fills it.
fn start_group(cluster: &Arc<Cluster>, db: &Arc<Database>, group: Group, bootstrap: bool) -> Result<()> {
    let cfg = cluster.config();
    // One group started at a time, and looked for again once it is this
    // one's turn: a node given a shard started its group as the membership
    // was applied and as the first entry for it came, both at once, two
    // groups writing the same files (a vote's file renamed away under the
    // other: the group stopped on the node, and the shard's change of
    // members waited out its time).
    let _starting = cluster.starting.lock();
    if cluster.raft(db.name(), group).is_some() {
        return Ok(());
    }
    let raft_config = Arc::new(
        openraft::Config {
            // A follower looks for a new leader when it has not heard from
            // the leader for the lease (the longest election timeout) plus
            // its own election timeout, drawn between the two: 0.75 to 1 s
            // with the default of 250 ms. A heartbeat every 100 ms.
            heartbeat_interval: 100.min(cfg.election_timeout_ms() * 2 / 5),
            election_timeout_min: cfg.election_timeout_ms(),
            election_timeout_max: cfg.election_timeout_ms() * 2,
            // By the size of the log unless a number of entries is
            // configured (see `watch_log_size`).
            snapshot_policy: match cfg.snapshot_every_entries {
                0 => openraft::SnapshotPolicy::Never,
                n => openraft::SnapshotPolicy::LogsSinceLast(n),
            },
            max_in_snapshot_log_to_keep: cfg.log_entries_to_keep,
            purge_batch_size: cfg.snapshot_every_entries().clamp(1, 256),
            // How long a piece of a snapshot may take to be acknowledged.
            // The last piece is acknowledged once the receiver has installed
            // the snapshot (a shard's runs: seconds to minutes); with the
            // library's 200 ms the sender gave up, sent the piece again, was
            // told the stream did not match and started over, until an
            // install happened to finish in time (a replica three entries
            // behind took 7 to over 30 s to catch up, for 90,000 cells).
            install_snapshot_timeout: SNAPSHOT_PIECE_TIMEOUT_MS,
            ..Default::default()
        }
        .validate()
        .map_err(|e| Error::Config(format!("consensus configuration: {e}")))?,
    );
    let dir = crate::raft::group_dir(db, group);
    let log = LogStore::open(&dir, db.config().storage.sync_mode).map_err(io_err)?;
    if log.is_empty() && db.applied_lsn(group) > 0 {
        return Err(Error::Config(format!(
            "database '{}' holds data from before it joined the cluster; start cluster nodes with empty data directories",
            db.name()
        )));
    }
    #[cfg(test)]
    STARTED.lock().push(dir.clone());
    let fresh = log.is_empty();
    let sized = (cfg.snapshot_every_entries == 0).then(|| (log.clone(), cfg.snapshot_after_log_bytes()));
    let sm = StateMachine { db: Arc::downgrade(db), group, log: log.clone() };
    let net = NetFactory { cluster: Arc::downgrade(cluster), db: db.name().to_string(), group };
    let id = cluster.me;
    let raft = cluster
        .run(async move { Raft::new(id, raft_config, net, log, sm).await })?
        .map_err(|e| io_err(format!("cannot start consensus group: {e}")))?;
    if fresh && bootstrap {
        let members = crate::raft::members(&cluster.members(group));
        let r = raft.clone();
        let _ = cluster.run(async move { r.initialize(members).await })?;
    }
    if let Some((log, after)) = sized {
        cluster.handle.spawn(watch_log_size(raft.clone(), log, after));
    }
    // A group that stops on this node (a storage error) takes part in nothing
    // more until the server restarts: said, not left silent (robustness D1).
    let watched = raft.clone();
    let name = group_name(db.name(), group);
    cluster.handle.spawn(async move {
        let mut metrics = watched.metrics();
        loop {
            if metrics.changed().await.is_err() {
                return;
            }
            let state = metrics.borrow().running_state.clone();
            match state {
                Ok(()) => {}
                Err(openraft::error::Fatal::Stopped) => return,
                Err(e) => {
                    tracing::error!(group = %name, error = %e, "a consensus group stopped on this node: it serves and votes no more until the server restarts");
                    return;
                }
            }
        }
    });
    cluster.groups.write().insert((db.name().to_string(), group), raft);
    Ok(())
}

/// The directories groups were started on (tests: how many times each).
#[cfg(test)]
static STARTED: Mutex<Vec<std::path::PathBuf>> = Mutex::new(Vec::new());

#[cfg(test)]
fn started_at(dir: &std::path::Path) -> usize {
    STARTED.lock().iter().filter(|d| d.as_path() == dir).count()
}

/// Has a group build a snapshot once its log has grown by `after` bytes
/// since the last one, and by at least the size of that snapshot. A
/// snapshot is an image of everything the group holds: built every so many
/// entries, as the consensus library offers, a shard of tens of GB was
/// written out again after every ten thousand cell writes. This is the rule
/// checkpoints follow. Runs until the group shuts down.
async fn watch_log_size(raft: Raft, log: LogStore, after: u64) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let (written, image) = log.since_snapshot();
        if written >= after.max(image) {
            if raft.trigger().snapshot().await.is_err() {
                return;
            }
            // Time for it to be built before the log is looked at again.
            tokio::time::sleep(Duration::from_secs(4)).await;
        } else if raft.metrics().borrow().running_state.is_err() {
            return;
        }
    }
}

/// The group a consensus message is for, started here if it is not yet (a
/// node added to a shard group hears from its leader first).
fn raft_for(registry: &Weak<Registry>, cluster: &Cluster, db: &str, group: Group) -> Result<Raft> {
    if let Some(r) = cluster.raft(db, group) {
        return Ok(r);
    }
    let database = cluster.database(registry, db)?;
    // A shard's group is started here only once the database keeps the
    // shard: its leader may send the first entries before this node has the
    // catalog record that gives it the shard, and the database refuses to
    // apply them (a storage error: the group stopped on the node). The
    // leader tries again a moment later.
    if let Some(s) = group {
        if !database.holds_shard(s) {
            return Err(io_err(format!("{} is not held here yet", group_name(db, group))));
        }
    }
    let this = cluster.this.lock().upgrade().ok_or_else(|| io_err("cluster stopped"))?;
    start_group(&this, &database, group, false)?;
    cluster.raft(db, group).ok_or_else(|| io_err(format!("{} is not running here", group_name(db, group))))
}

fn serve(
    s: TcpStream,
    tls: Option<Arc<PeerTls>>,
    registry: Weak<Registry>,
    cluster: Arc<Cluster>,
    handshakes: Arc<std::sync::atomic::AtomicUsize>,
) {
    let _ = s.set_nonblocking(false);
    let _ = s.set_nodelay(true);
    watch_peer(&s);
    // (The TLS handshake and the secret's, within one deadline.)
    let deadline = Instant::now() + HANDSHAKE_DEADLINE;
    let wire = match tls {
        None => Ok(Wire::Plain(s)),
        Some(tls) => tls.accept(s, deadline),
    };
    let admitted = match wire {
        Ok(mut wire) => admit(&mut wire, &cluster, deadline).then_some(wire),
        Err(_) => None,
    };
    handshakes.fetch_sub(1, Ordering::AcqRel);
    let Some(mut s) = admitted else { return };
    loop {
        let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
        let mut len = [0u8; 4];
        match s.read(&mut len[..1]) {
            Ok(0) => return,
            Ok(_) => {}
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if cluster.stop.load(Ordering::Acquire) {
                    return;
                }
                continue;
            }
            Err(_) => return,
        }
        let _ = s.set_read_timeout(None);
        if s.read_exact(&mut len[1..]).is_err() {
            return;
        }
        let msg = match read_frame_body(&mut s, len) {
            Ok(m) => m,
            Err(_) => return,
        };
        if cluster.stop.load(Ordering::Acquire) {
            return;
        }
        let reply = handle(&registry, &cluster, msg).unwrap_or_else(|e| Msg::Error((&e).into()));
        if write_msg(&mut s, &reply).is_err() {
            return;
        }
    }
}

/// The model as a sandbox shows it on this node, once the node has applied
/// the changes the asking node saw (the sandbox's revision).
fn sandbox_view(
    db: &Arc<Database>,
    (owner, name, revision): (String, String, u64),
) -> Result<Arc<saltydb_core::Model>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let model = db.model();
        match model.sandbox(&owner, &name) {
            Some(s) if s.revision() >= revision => return Ok(s.view(&model)),
            _ if Instant::now() >= deadline => {
                return Err(io_err(format!("sandbox '{name}' is not up to date on this node")));
            }
            _ => std::thread::sleep(Duration::from_millis(2)),
        }
    }
}

fn handle(registry: &Weak<Registry>, cluster: &Cluster, msg: Msg) -> Result<Msg> {
    // Forwarded requests take their place among this node's own: reads at
    // once, writes on the cores reads leave (see `admission`). Consensus
    // traffic is never held.
    let admitted = match &msg {
        Msg::Execute { .. } | Msg::LockCube { .. } => Some(false),
        Msg::ReadCells { .. }
        | Msg::LeafCells { .. }
        | Msg::ExecuteMdx { .. }
        | Msg::CubeCells { .. }
        | Msg::CubeCount { .. } => Some(true),
        _ => None,
    };
    let admission = admitted.and_then(|_| registry.upgrade()).map(|r| r.admission.clone());
    let _permit = admission.as_ref().zip(admitted).map(|(a, read)| a.enter(read));
    Ok(match msg {
        Msg::Append { db, group, req } => {
            let raft = raft_for(registry, cluster, &db, group)?;
            if let Some(c) = req.leader_commit {
                cluster.contact.lock().insert((db.clone(), group), (Instant::now(), c.index));
            }
            match cluster.run(async move { raft.append_entries(req).await })? {
                Ok(r) => Msg::AppendOk(r),
                Err(e) => return Err(io_err(e)),
            }
        }
        Msg::Vote { db, group, req } => {
            let raft = raft_for(registry, cluster, &db, group)?;
            match cluster.run(async move { raft.vote(req).await })? {
                Ok(r) => Msg::VoteOk(r),
                Err(e) => return Err(io_err(e)),
            }
        }
        Msg::Snapshot { db, group, req } => {
            let raft = raft_for(registry, cluster, &db, group)?;
            match cluster.run(async move { raft.install_snapshot(req).await })? {
                Ok(r) => Msg::SnapshotOk(r),
                Err(e) => return Err(io_err(e)),
            }
        }
        Msg::Execute { db, group, ops, holder, catalog, user } => {
            let db = cluster.database(registry, &db)?;
            // (A shard's write: the catalog's own changes are proposed
            // where they are applied.)
            if group.is_some() {
                db.await_catalog(catalog)?;
            }
            match saltydb_core::audit::acting_as(user, || cluster.write_local(&db, group, ops, holder))? {
                Routed::Done(r) => Msg::Executed(r),
                Routed::NotLeader(leader) => Msg::NotLeader { leader },
            }
        }
        Msg::AppliedHere { db, shard, index } => Msg::Applied(cluster.applied_here(&db, shard, index)),
        Msg::CatalogPosition { db } => Msg::CatalogAt(cluster.database(registry, &db)?.last_lsn()),
        Msg::Clock => Msg::ClockAt(saltydb_core::time::now_ms()),
        Msg::LockCube { db, cube, holder, wait_ms, lease_ms, catalog } => {
            let db = cluster.database(registry, &db)?;
            db.await_catalog(catalog)?;
            match cluster.lock_local(
                &db,
                &cube,
                holder,
                Duration::from_millis(wait_ms),
                Duration::from_millis(lease_ms),
            )? {
                Routed::Done(lsn) => Msg::Locked { lsn },
                Routed::NotLeader(leader) => Msg::NotLeader { leader },
            }
        }
        Msg::RenewCube { db, cube, shard, holder, lease_ms } => {
            let db = cluster.database(registry, &db)?;
            match cluster.renew_local(&db, &cube, shard, holder, Duration::from_millis(lease_ms))? {
                Routed::Done(kept) => Msg::Applied(kept),
                Routed::NotLeader(leader) => Msg::NotLeader { leader },
            }
        }
        Msg::UnlockCube { db, cube, holder } => {
            let db = cluster.database(registry, &db)?;
            match cluster.unlock_local(&db, &cube, holder)? {
                Routed::Done(()) => Msg::Ok,
                Routed::NotLeader(leader) => Msg::NotLeader { leader },
            }
        }
        Msg::CubeCells { db, cube, start, limit } => {
            let db = cluster.database(registry, &db)?;
            let model = db.model();
            let c = model.cube(&cube)?;
            if !cluster.serves_reads(db.name(), c.shard()) {
                return Ok(Msg::NotLeader { leader: cluster.leader_hint(db.name(), Some(c.shard())) });
            }
            Msg::CellPage(c.stored_cells_page(start as usize, limit as usize)?)
        }
        Msg::CubeCount { db, cube } => {
            let db = cluster.database(registry, &db)?;
            let model = db.model();
            let c = model.cube(&cube)?;
            if !cluster.serves_reads(db.name(), c.shard()) {
                return Ok(Msg::NotLeader { leader: cluster.leader_hint(db.name(), Some(c.shard())) });
            }
            let (n, t) = c.stored_cells();
            Msg::Count((n + t) as u64)
        }
        Msg::ShardApplied { db, shard, index } => match cluster.applied_everywhere_local(&db, shard, index)? {
            Routed::Done(b) => Msg::Applied(b),
            Routed::NotLeader(leader) => Msg::NotLeader { leader },
        },
        Msg::ChangeGroup { db, group, members } => match cluster.change_group_local(&db, group, &members)? {
            Routed::Done(()) => Msg::Ok,
            Routed::NotLeader(leader) => Msg::NotLeader { leader },
        },
        Msg::ReadCells { db, cube, coords, sandbox, catalog, positions } => {
            let db = cluster.database(registry, &db)?;
            db.await_catalog(catalog)?;
            let pin = saltydb_core::ReadPin::default();
            let model = db.model();
            let c = model.cube(&cube)?;
            // (Asked of the leader, not of any copy that thinks itself
            // current: it may be behind what the asking node has seen.)
            if !db.leads(c) || !pin.run(|| db.serves_reads(c)) {
                return Ok(Msg::NotLeader { leader: cluster.leader_hint(db.name(), Some(c.shard())) });
            }
            // (Routed: the cells' rules may read cubes led by other nodes.)
            let cells = pin.run(|| {
                db.routed(|| match sandbox {
                    None => {
                        let refs: Vec<&[ElementId]> = coords.iter().map(Vec::as_slice).collect();
                        model.read_many(c, &refs)
                    }
                    Some(sandbox) => {
                        let view = sandbox_view(&db, sandbox)?;
                        let c = view.cube(&cube)?;
                        // (Together, as outside a sandbox: totals of one
                        // request are summed as a slice, not each alone.)
                        let refs: Vec<&[ElementId]> = coords.iter().map(Vec::as_slice).collect();
                        view.read_many(c, &refs)
                    }
                })
            })?;
            match positions {
                true => Msg::CellsAt { cells, positions: db.positions_read(&pin) },
                false => Msg::Cells(cells),
            }
        }
        Msg::LeafCells { db, cube, under, catalog, positions } => {
            let db = cluster.database(registry, &db)?;
            db.await_catalog(catalog)?;
            let pin = saltydb_core::ReadPin::default();
            let model = db.model();
            let c = model.cube(&cube)?;
            if !db.leads(c) || !pin.run(|| db.serves_reads(c)) {
                return Ok(Msg::NotLeader { leader: cluster.leader_hint(db.name(), Some(c.shard())) });
            }
            let leaves = pin.run(|| saltydb_core::spread::stored_leaves(&model, c, &under))?;
            match positions {
                true => Msg::LeavesAt { leaves, positions: db.positions_read(&pin) },
                false => Msg::Leaves(leaves),
            }
        }
        Msg::ExecuteMdx { db, mdx: text, strict_names, identity, sandbox, session_subsets, catalog } => {
            let identity = identity.map_or_else(crate::auth::Identity::system, |(user, groups, admin)| {
                crate::auth::Identity { user, groups, admin }
            });
            let db = cluster.database(registry, &db)?;
            db.await_catalog(catalog)?;
            let mut model = match sandbox {
                Some(sandbox) => sandbox_view(&db, sandbox)?,
                None => db.model(),
            };
            if !session_subsets.is_empty() {
                model = Arc::new(model.with_session_subsets(&session_subsets));
            }
            let query = mdx::parse_query(&text)?;
            let cube = model.cube(&query.cube.cube)?.clone();
            let pin = saltydb_core::ReadPin::default();
            if !db.leads(&cube) || !pin.run(|| db.serves_reads(&cube)) {
                return Ok(Msg::NotLeader { leader: cluster.leader_hint(db.name(), Some(cube.shard())) });
            }
            let opts = MdxOptions {
                strict_names,
                conceal_unknown_members: db.config().security.hide_unknown_members,
                ..Default::default()
            };
            let read = pin.clone();
            let result = match db.executor_for_cube(cube.name()) {
                Some(ex) => {
                    // (The snapshot here, not on the shard's worker: see
                    // mdx::take_snapshot.)
                    let taken = mdx::take_snapshot(&model, &query)?;
                    let (m, d) = (model.clone(), db.clone());
                    ex.run(move || {
                        pin.run(|| {
                            let p = identity.principal();
                            let filter = saltydb_core::security::ElementFilter::new(&m, &p);
                            mdx::execute_taken(&m, &query, opts, &filter, Some(&*d), None, Some(taken))
                        })
                    })
                }
                None => pin.run(|| {
                    let p = identity.principal();
                    let filter = saltydb_core::security::ElementFilter::new(&model, &p);
                    mdx::execute_with(&model, &query, opts, &filter, Some(&*db))
                }),
            }?;
            Msg::Cellset(WireCellset { positions: db.positions_read(&read), ..result.into() })
        }
        other => return Err(io_err(format!("unexpected request {other:?}"))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_compare_whole() {
        assert!(crate::auth::same_text("s3cret", "s3cret") && crate::auth::same_text("", ""));
        assert!(
            !crate::auth::same_text("s3cret", "s3creT")
                && !crate::auth::same_text("s3cret", "s3cre")
                && !crate::auth::same_text("", "x")
        );
    }

    fn handshake_config(node: &str, secret: &str) -> ClusterConfig {
        let cfg = crate::config::Config::from_json(&format!(
            r#"{{"Cluster":{{"NodeId":"{node}","CatalogNode":"a","Secret":"{secret}","Nodes":[{{"Id":"a","Address":"h:1"}},{{"Id":"b","Address":"h:2"}}]}},
                "Databases":[{{"Name":"P","Storage":{{"DataDirectory":"x"}}}}]}}"#
        ))
        .unwrap();
        cfg.cluster.unwrap()
    }

    /// A result sent to another node arrives as it was: the same axes,
    /// tuple for tuple and flag for flag, with each member written once
    /// however many tuples it is in; and one whose rows do not fit its
    /// members is refused, not read wrongly.
    #[test]
    fn an_axis_travels_as_its_members_and_rows() {
        use saltydb_core::{mdx, DatabaseConfig, ElementType, Op};
        let dir = tempfile::tempdir().unwrap();
        let mut c = DatabaseConfig::in_dir("W", dir.path());
        c.storage.sync_mode = saltydb_core::config::SyncMode::Never;
        let db = saltydb_core::Database::open(c).unwrap();
        let mut ops = Vec::new();
        for (d, n) in [("Berth", 200usize), ("Tide", 100), ("Gauge", 1)] {
            ops.push(Op::CreateDimension { name: d.into() });
            for i in 0..n {
                ops.push(Op::AddElement {
                    dimension: d.into(),
                    hierarchy: String::new(),
                    name: format!("{d} number {i}"),
                    element_type: ElementType::Numeric,
                });
            }
        }
        ops.push(Op::CreateCube {
            name: "Moorings".into(),
            dimensions: vec!["Berth".into(), "Tide".into(), "Gauge".into()],
        });
        db.execute(ops).unwrap();
        let model = db.model();
        let q = mdx::parse_query(
            "SELECT {[Gauge].[Gauge].[Gauge number 0]} ON 0,              {TM1SUBSETALL([Berth].[Berth])} * {TM1SUBSETALL([Tide].[Tide])} ON 1 FROM [Moorings]",
        )
        .unwrap();
        let result = mdx::execute(&model, &q, mdx::MdxOptions::default(), &mdx::AllowAll).unwrap();
        let shape = |r: &CellsetResult| -> Vec<Vec<Vec<(String, i64, i64, i64)>>> {
            r.axes
                .iter()
                .map(|a| {
                    a.tuples
                        .iter()
                        .map(|t| {
                            t.iter()
                                .map(|m| (m.unique_name.to_string(), m.ordinal, m.display_info, m.display_info_above))
                                .collect()
                        })
                        .collect()
                })
                .collect()
        };
        let before = shape(&result);
        assert_eq!(before[1].len(), 20_000);
        // (What the axes took with every member of every tuple written
        // out, as they were sent before: for the figure alone.)
        if std::env::var_os("SALTYDB_WIRE_SIZES").is_some() {
            #[derive(Serialize)]
            struct Whole {
                dimension: String,
                hierarchy: String,
                element: Option<ElementId>,
                name: String,
                unique_name: String,
                ordinal: i64,
                weight: f64,
                display_info: i64,
                display_info_above: i64,
                attributes_only: Option<Vec<String>>,
            }
            let whole: Vec<Vec<Vec<Whole>>> = result
                .axes
                .iter()
                .map(|a| {
                    a.tuples
                        .iter()
                        .map(|t| {
                            t.iter()
                                .map(|m| Whole {
                                    dimension: m.dimension.name().to_string(),
                                    hierarchy: (&*m.hierarchy).into(),
                                    element: m.element,
                                    name: (&*m.name).into(),
                                    unique_name: (&*m.unique_name).into(),
                                    ordinal: m.ordinal,
                                    weight: m.weight,
                                    display_info: m.display_info,
                                    display_info_above: m.display_info_above,
                                    attributes_only: None,
                                })
                                .collect()
                        })
                        .collect()
                })
                .collect();
            let mut bytes = Vec::new();
            ciborium::into_writer(&whole, &mut bytes).unwrap();
            println!("the same with every member of every tuple written out: {} bytes", bytes.len());
        }
        let wire = WireCellset::from(result);
        assert_eq!(wire.axes[1].members.len(), 300, "each member once");
        let mut bytes = Vec::new();
        ciborium::into_writer(&wire.axes, &mut bytes).unwrap();
        // (Every member of every tuple written out in full, these axes were
        // 7.2 MB; 0.2 MB now.)
        assert!(bytes.len() < 400_000, "{} bytes for two axes", bytes.len());
        if std::env::var_os("SALTYDB_WIRE_SIZES").is_some() {
            println!("axes of 20,000 tuples of two members out of 300: {} bytes", bytes.len());
        }
        let back = wire.into_result(&model).unwrap();
        assert_eq!(shape(&back), before);
        // Rows that name a member the axis does not carry, or are cut short.
        let mut broken =
            WireCellset::from(mdx::execute(&model, &q, mdx::MdxOptions::default(), &mdx::AllowAll).unwrap());
        broken.axes[1].places[0] = 300;
        assert!(broken.into_result(&model).is_err());
        let mut short =
            WireCellset::from(mdx::execute(&model, &q, mdx::MdxOptions::default(), &mdx::AllowAll).unwrap());
        short.axes[1].places.pop();
        assert!(short.into_result(&model).is_err());
    }

    /// Nodes prove the secret to each other without sending it; a node
    /// that does not know it is refused, and a node sent to an address
    /// where something else answers gives nothing of it away (security M3).
    #[test]
    fn the_secret_is_proven_not_sent() {
        const SECRET: &str = "a-secret-nobody-guesses";
        let serve_one = |cluster: Arc<Cluster>| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let t = std::thread::spawn(move || {
                let (s, _) = listener.accept().unwrap();
                let mut s = Wire::Plain(s);
                admit(&mut s, &cluster, Instant::now() + HANDSHAKE_DEADLINE)
            });
            (addr, t)
        };
        let reached = Cluster::new(handshake_config("a", SECRET));
        // A member with the secret.
        let (addr, t) = serve_one(reached.clone());
        let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        assert!(introduce(&mut s, &handshake_config("b", SECRET)).is_ok());
        assert!(t.join().unwrap());
        // A member with another secret: refused, and it learns so.
        let (addr, t) = serve_one(reached.clone());
        let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        assert!(matches!(
            introduce(&mut s, &handshake_config("b", "another-secret-entirely")),
            Err(Introduced::Refused(_))
        ));
        assert!(!t.join().unwrap());
        // The handshake of earlier releases (the secret as it is): refused.
        let (addr, t) = serve_one(reached.clone());
        let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        use ciborium::Value as C;
        let hello = C::Map(vec![(
            C::Text("Hello".into()),
            C::Map(vec![
                (C::Text("node".into()), C::Text("b".into())),
                (C::Text("secret".into()), C::Text(SECRET.into())),
            ]),
        )]);
        let mut frame = vec![0u8; 4];
        ciborium::into_writer(&hello, &mut frame).unwrap();
        let len = (frame.len() - 4) as u32;
        frame[..4].copy_from_slice(&len.to_le_bytes());
        s.write_all(&frame).unwrap();
        assert!(!t.join().unwrap());

        // Something else answering: it hears the node's name and a random
        // number, and gets no proof of the secret.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let impostor = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut s = Wire::Plain(s);
            let mut heard = Vec::new();
            let greet = read_msg(&mut s).unwrap();
            heard.push(format!("{greet:?}"));
            write_msg(&mut s, &Msg::Prove { nonce: vec![7; 32], mac: vec![0; 32] }).unwrap();
            s.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
            let mut rest = Vec::new();
            let _ = s.read_to_end(&mut rest);
            heard.push(String::from_utf8_lossy(&rest).into_owned());
            heard
        });
        let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        assert!(matches!(introduce(&mut s, &handshake_config("b", SECRET)), Err(Introduced::Refused(_))));
        drop(s);
        let heard = impostor.join().unwrap();
        assert!(heard[0].starts_with("Greet"), "{heard:?}");
        assert!(heard.iter().all(|h| !h.contains(SECRET)) && heard[1].is_empty(), "{heard:?}");

        // A connection that sends its handshake slowly is let go.
        let (addr, t) = serve_one(reached);
        let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
        let started = Instant::now();
        let dribble = std::thread::spawn(move || {
            for b in 64u32.to_le_bytes() {
                if s.write_all(&[b]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_secs(2));
            }
            s
        });
        assert!(!t.join().unwrap());
        assert!(started.elapsed() < HANDSHAKE_DEADLINE + Duration::from_secs(2), "{:?}", started.elapsed());
        drop(dribble.join().unwrap());
    }

    /// A shard's group is started once however many ask for it at once (a
    /// node given a shard asked as the membership was applied and as the
    /// first entry came: two groups wrote the same files, and one renamed
    /// the other's vote away), and an entry for a shard the database does
    /// not hold yet starts no group.
    #[test]
    fn a_group_is_started_once_and_only_for_a_shard_held() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("p").to_string_lossy().replace('\\', "/");
        let cfg = crate::config::Config::from_json(&format!(
            r#"{{"Cluster":{{"NodeId":"a","CatalogNode":"a","Secret":"0123456789abcdef","Shards":2,"Replicas":1,
                 "Nodes":[{{"Id":"a","Address":"127.0.0.1:1"}},{{"Id":"b","Address":"127.0.0.1:2"}}]}},
                "Databases":[{{"Name":"P","Storage":{{"DataDirectory":"{data}","SyncMode":"Never"}}}}]}}"#
        ))
        .unwrap();
        let held = cfg.cluster.as_ref().unwrap().local_shards();
        assert_eq!(held.len(), 1, "{held:?}");
        let (mine, other) = (held[0], 1 - held[0]);
        let registry = Arc::new(crate::server::Registry::open(&cfg).unwrap());
        let cluster = registry.cluster().unwrap().clone();
        let db = registry.get("P").unwrap().clone();
        let weak = Arc::downgrade(&registry);

        // The shard of another node: refused, nothing started.
        let Err(e) = raft_for(&weak, &cluster, "P", Some(other)) else { panic!("another node's shard started here") };
        assert!(e.to_string().contains("not held here yet"), "{e}");
        assert!(cluster.raft("P", Some(other)).is_none());

        // Its own shard, asked for by many at once: one group, which elects
        // itself (a vote saved) and keeps running.
        let dir_of = crate::raft::group_dir(&db, Some(mine));
        let gate = std::sync::Barrier::new(8);
        std::thread::scope(|s| {
            for _ in 0..8 {
                let (cluster, db, gate) = (&cluster, &db, &gate);
                s.spawn(move || {
                    gate.wait();
                    start_group(cluster, db, Some(mine), true).unwrap();
                });
            }
        });
        // (An entry for it now finds the group there.)
        drop(raft_for(&weak, &cluster, "P", Some(mine)).unwrap());
        assert_eq!(started_at(&dir_of), 1, "groups started on the same files");
        let raft = cluster.raft("P", Some(mine)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let m = raft.metrics().borrow().clone();
            assert!(m.running_state.is_ok(), "{:?}", m.running_state);
            if m.current_leader == Some(cluster.me) {
                break;
            }
            assert!(Instant::now() < deadline, "no leader: {m:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(registry);
    }

    /// A peer that has not shown the secret gets no more than a hello's
    /// worth of memory: a larger first frame is refused before it is read.
    #[test]
    fn a_first_frame_is_small() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let sender = std::thread::spawn(move || {
            let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
            s.write_all(&((1u32 << 30) - 1).to_le_bytes()).unwrap();
            s
        });
        let (s, _) = listener.accept().unwrap();
        let mut s = Wire::Plain(s);
        let mut len = [0u8; 4];
        s.read_exact(&mut len).unwrap();
        let refused = read_frame_within(&mut s, len, MAX_HELLO);
        assert!(refused.is_err_and(|e| e.to_string().contains("frame too large")));
        drop(sender.join().unwrap());
    }
}
