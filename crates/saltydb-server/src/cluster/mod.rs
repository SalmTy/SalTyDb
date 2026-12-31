//! Cluster peer protocol and consensus routing (sharding stages S2/S3, see
//! `docs/design/sharding.md`).
//!
//! Nodes talk over TCP with length-prefixed CBOR frames: `u32` little-endian
//! length, then one CBOR-encoded [`Msg`]. Every connection starts with a
//! handshake in which both nodes prove that they know the cluster secret
//! (`Greet`, `Prove`, `Proof`); afterwards it carries request/response
//! pairs. Clients keep a small pool of connections per peer. The cells a
//! message carries (values, places, leaves, the columns of a result, a
//! page of a cube) go as bytes inside it, not as lists: see
//! `saltydb_core::columns`.
//!
//! * `Append` / `Vote`: Raft messages of a consensus group (see `raft.rs`).
//! * `Execute`: a transaction for a group's leader (catalog: model changes;
//!   shard: cell writes). A node that is not the leader answers `NotLeader`
//!   with the leader it knows; callers follow the hint (and wait out
//!   elections).
//! * `ReadCells`, `ReadTotal`, `ExecuteMdx`: served by the leader of the shard (MDX
//!   pushdown: the cellset is materialized next to the cells).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use crate::config::ClusterConfig;
use openraft::async_runtime::WatchReceiver;
use openraft::errors::{ClientWriteError, RPCError, RaftError, ReplicationClosed, StreamingError, Unreachable};
use openraft::network::{RPCOption, RaftNetworkFactory, RaftNetworkV2};
use openraft::raft::{
    AppendEntriesRequest, AppendError, AppendResult, ConflictHint, SnapshotResponse, TransferLeaderRequest,
    TransferLeaderResponse, VoteRequest, VoteResponse,
};
use openraft::BasicNode;
use parking_lot::{Mutex, RwLock};
use saltydb_core::mdx::{self, AxisMember, AxisResult, CellsetResult, MdxOptions};
use saltydb_core::{
    CellValue, ClusterMembership, Database, ElementId, Error, LostNode, MemberNode, Model, Op, Remote, RemoteExecuted,
    Result, SandboxAt,
};
use serde::{Deserialize, Serialize};

use crate::peer_wire::{PeerTls, Wire};
use crate::raft::{
    Change, Cmd, CountingWriter, Group, LogId, LogStore, NodeId, Raft, Snapshot, SnapshotMeta, StateMachine,
    TypeConfig, Vote,
};
use crate::snapshot::SnapshotData;
use crate::Registry;
use saltydb_core::places::{LeafCells, Places};

const MAX_FRAME: usize = 1 << 30;
/// Longest a consensus write may wait for a quorum.
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Serialize, Deserialize)]
enum Msg {
    Ok,
    Append {
        db: String,
        group: Group,
        req: AppendEntriesRequest<TypeConfig>,
    },
    AppendOk(net::Appended),
    Vote {
        db: String,
        group: Group,
        req: VoteRequest<TypeConfig>,
    },
    VoteOk(VoteResponse<TypeConfig>),
    /// Whether the node would vote for the sender (answered `VoteOk`).
    PreVote {
        db: String,
        group: Group,
        req: VoteRequest<TypeConfig>,
    },
    /// The group's leader hands the group over to one of its members.
    TransferLeader {
        db: String,
        group: Group,
        req: TransferLeaderRequest<TypeConfig>,
    },
    TransferLeaderOk(TransferLeaderResponse<TypeConfig>),
    /// A piece of a snapshot the group's leader sends: the bytes at
    /// `offset` of transfer `id`, the pieces of a transfer in order.
    /// Answered `SnapshotPiece`; the last piece (`end`) once the snapshot
    /// is installed, with `SnapshotOk`.
    Snapshot {
        db: String,
        group: Group,
        id: u64,
        offset: u64,
        data: crate::raft::Bytes,
        end: Option<Box<SnapshotEnd>>,
    },
    SnapshotPiece,
    SnapshotOk(SnapshotResponse<TypeConfig>),
    /// A transaction for the group's leader to commit, on behalf of
    /// transaction `holder` (see `Remote::execute_as`).
    Execute {
        db: String,
        group: Group,
        ops: Vec<Op>,
        holder: saltydb_core::Holder,
        /// Who made the change (logged with it where it is applied).
        user: Option<String>,
        /// The catalog position of the node asking: the node answering
        /// waits until its own catalog has reached it (0: not given).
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
    /// Passes a cube transaction `from` owns at the leader of `shard` to
    /// transaction `to` (see `Remote::transfer_cube`).
    TransferCube {
        db: String,
        cube: String,
        shard: u32,
        from: u64,
        to: u64,
        lease_ms: u64,
    },
    /// A page of a cube's stored cells (cube moves), of the scan of that
    /// number. Answered `Applied(false)` where the scan was begun elsewhere.
    CubeCells {
        db: String,
        cube: String,
        #[serde(default)]
        scan: u64,
        start: u64,
        limit: u64,
    },
    CellPage(#[serde(with = "saltydb_core::columns::cells")] Vec<saltydb_core::CellWrite>),
    CubeCount {
        db: String,
        cube: String,
    },
    /// Where a shard's log last changed a cube (see `Remote::cube_written`),
    /// answered with `Count`.
    CubeWritten {
        db: String,
        cube: String,
        shard: u32,
        at: u64,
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
        /// Its voters that are not among them stay for now.
        joining: bool,
        /// The catalog position of the node asking: the node answering
        /// waits until its own catalog has reached it, and changes the group
        /// to what that catalog says only.
        catalog: u64,
    },
    /// The group has these members: whether it had others before.
    Members {
        changed: bool,
    },
    NotLeader {
        leader: Option<NodeId>,
    },
    /// `sandbox`: read as this sandbox shows the cells (owner, name and
    /// the revision the asking node saw). Answered `CellsAt`, with the
    /// positions of the shards read.
    ReadCells {
        db: String,
        cube: String,
        coords: Places,
        sandbox: Option<SandboxAt>,
        /// The catalog position of the node asking: the node answering
        /// waits until its own catalog has reached it (0: not given).
        catalog: u64,
    },
    /// A cell at totals made for a query: what each total stands for at its
    /// position (`rules::Total::parts`; see `rules::read_total`). Answered
    /// `CellsAt`, the one cell; with `telling`, for a right, `CellsToldAt`.
    ReadTotal {
        db: String,
        cube: String,
        coords: Vec<ElementId>,
        totals: Vec<Option<saltydb_core::rules::TotalParts>>,
        telling: bool,
        /// As in `ReadCells`.
        sandbox: Option<SandboxAt>,
        /// The catalog position of the node asking: the node answering
        /// waits until its own catalog has reached it (0: not given).
        catalog: u64,
    },
    CellsAt {
        #[serde(with = "saltydb_core::columns::values")]
        cells: Vec<CellValue>,
        positions: Vec<(u32, u64)>,
    },
    /// As `ReadCells`, for a right: answered `CellsToldAt`.
    ReadCellsTelling {
        db: String,
        cube: String,
        coords: Places,
        sandbox: Option<SandboxAt>,
        catalog: u64,
    },
    /// `undefined`: the places (in order) of the cells that rest on one
    /// that has no value (see `saltydb_core::rules::read_telling`).
    CellsToldAt {
        #[serde(with = "saltydb_core::columns::values")]
        cells: Vec<CellValue>,
        undefined: Vec<u32>,
        positions: Vec<(u32, u64)>,
    },
    /// Answered `LeavesAt`, as `ReadCells` is.
    LeafCells {
        db: String,
        cube: String,
        under: Vec<ElementId>,
        /// As in `ReadCells`.
        sandbox: Option<SandboxAt>,
        /// The catalog position of the node asking: the node answering
        /// waits until its own catalog has reached it (0: not given).
        catalog: u64,
    },
    LeavesAt {
        leaves: LeafCells,
        positions: Vec<(u32, u64)>,
    },
    ExecuteMdx {
        db: String,
        mdx: String,
        strict_names: bool,
        /// Whether the cells' rule flags and picklists are worked out with
        /// them (`MdxOptions::cell_flags`): not for a request that shows
        /// its cells without them, which they could refuse.
        cell_flags: bool,
        identity: Option<(String, Vec<String>, bool)>,
        /// The sandbox the query reads through: owner, name and the
        /// revision the asking node saw.
        sandbox: Option<SandboxAt>,
        /// The subsets of the asking session.
        session_subsets: crate::session_subsets::Entries,
        /// The catalog position of the node asking: the node answering
        /// waits until its own catalog has reached it (0: not given).
        catalog: u64,
    },
    // (Boxed: a result is far larger than any other message.)
    Cellset(Box<WireCellset>),
    /// The query reads another database, which the node asked does not serve
    /// yet: what the user is told.
    NotServed(String),
    Error(Error),
    /// How far the catalog of the node asked has got (its leader, as the
    /// node asking knows it).
    CatalogPosition {
        db: String,
    },
    CatalogAt(u64),
    /// How far the catalog was committed, asked of its leader: answered
    /// (`CatalogAt`) by one a majority acknowledges, and `NotLeader` by any
    /// other node (see `Cluster::catalog_committed`).
    CatalogCommitted {
        db: String,
    },
    /// The time on the node asked (`ClockAt`: milliseconds since 1970 by
    /// its system clock), to compare the nodes' clocks.
    Clock,
    ClockAt(u64),
    /// The cubes of a shard the node asked knows to be owned (see
    /// `Database::owners_of_shard`), asked by a new leader of the shard.
    ShardOwners {
        db: String,
        shard: u32,
    },
    /// The cubes owned, by whom and for how much longer, and the node's
    /// transactions that have ended.
    /// With them, the last entry of the node's log of the catalog, whether
    /// it knows it to be committed or not (see `settling`).
    Owners {
        owners: saltydb_core::ShardOwners,
        catalog: Option<LogId>,
    },
    /// Whether the node asked has applied a shard's log to `index`.
    AppliedHere {
        db: String,
        shard: u32,
        index: u64,
    },
    /// The members of a group, its voters and the nodes being added to it,
    /// as the node asked last applied them (`MembersAt(None)`: its member has
    /// not applied the members it has, or it has none), to tell a member
    /// left out that never heard so.
    GroupMembers {
        db: String,
        group: Group,
    },
    MembersAt(Option<(LogId, Vec<NodeId>)>),
    /// The nodes the node asked knows: the cluster's, and those on their way
    /// out of it (see `Cluster::learn_of`).
    Nodes,
    NodesAre(Vec<MemberNode>),
    /// Which number the node asked has. A node that may have none is asked
    /// it, and told `TakeNumber`, over a connection for no number.
    Number,
    NumberIs(NumberTold),
    /// The node asked is `number` of the cluster in these databases from
    /// now on (see `Cluster::take_number`). `founding`: one of those the
    /// cluster begins with.
    TakeNumber {
        databases: Vec<String>,
        number: NodeId,
        membership: ClusterMembership,
        founding: bool,
    },
    /// Looks for a node that is said to be lost, for `for_ms` (0: once), at
    /// these addresses and in what comes in (see `lost`).
    LookFor {
        number: NodeId,
        name: String,
        addresses: Vec<String>,
        for_ms: u64,
    },
    /// Why the node may not be lost, if anything of it was found.
    Looked(Option<lost::Found>),
    /// What the node asked has of every group.
    CopiesLeft,
    CopiesAre(Box<Copies>),
    /// The node asked goes on with its copy of a group alone.
    GoOn {
        db: String,
        group: Group,
        lost: LostNode,
        /// The copy may lack the last changes that were acknowledged.
        may_lack: bool,
        /// Where it is a catalog's: the shards whose copies there may.
        #[serde(default)]
        doubted: Vec<u32>,
        /// Who asked for it, through which node.
        by: String,
    },
    WentOn(WentOn),
}

mod alone;
mod copies;
mod elections;
mod founding;
mod frame;
mod gaps;
mod lineage;
mod loss_told;
mod lost;
mod members;
mod net;
mod number;
mod remote;
mod resolve;
mod serve;
mod settling;
mod story;
mod version;
mod wire;
use founding::text_of;
use frame::*;
use lineage::{Meets, Out, Side};
#[cfg(feature = "test-support")]
pub use lost::LossStep;
use lost::{Copies, WentOn};
pub use lost::{Declare, NotDone};
#[cfg(feature = "test-support")]
pub use members::AddStep;
pub use net::{Net, NetFactory};
pub(crate) use number::check_folders;
pub use number::Numbered;
use number::{keep_one, refuse_data, NumberTold, Place, NO_NUMBER};
#[cfg(test)]
pub(crate) use serve::sandbox_view;
pub use serve::start;
use serve::*;
#[cfg(feature = "test-support")]
pub use version::wire_opening;
use version::*;
use wire::*;

// ---------------------------------------------------------------------------
// Cluster
// ---------------------------------------------------------------------------

struct Peer {
    number: NodeId,
    name: String,
    address: String,
    pool: Mutex<Vec<Wire>>,
    /// The node could not be reached: until this time a connection to it is
    /// given only the short time of a probe, so the requests routed
    /// meanwhile go on to another node quickly instead of each waiting for
    /// a connection of its own to time out.
    down_until: Mutex<Option<Instant>>,
    /// What is known of its wire version: one that told another is left
    /// alone for a while (see `version`).
    wire: Refused,
    /// Where its address leads (looked up within the time a connection is
    /// given: see `resolve`).
    resolver: Arc<resolve::Resolver>,
    /// The address this node's own list has for it, where that is another:
    /// the node may have moved there (see `Cluster::reach`).
    listed: Option<(String, Arc<resolve::Resolver>)>,
    /// It was reached at that one last.
    moved: AtomicBool,
    /// It was reached and is not spoken to: it was declared lost, or this
    /// node was, or the cluster came apart (see `lineage`).
    barred: AtomicBool,
}

impl Peer {
    fn new(node: &MemberNode, listed: Option<&str>) -> Arc<Peer> {
        let MemberNode { id, name, address } = node.clone();
        let looked_up = |address: &str| resolve::Resolver::new(address, resolve::system_lookup);
        Arc::new(Peer {
            number: id,
            name,
            resolver: looked_up(&address),
            listed: listed.filter(|a| *a != address).map(|a| (a.to_string(), looked_up(a))),
            moved: AtomicBool::new(false),
            barred: AtomicBool::new(false),
            address,
            pool: Mutex::new(Vec::new()),
            down_until: Mutex::new(None),
            wire: Refused::default(),
        })
    }

    /// Whether the node could not be reached a moment ago.
    fn is_down(&self) -> bool {
        self.down_until.lock().is_some_and(|until| Instant::now() < until)
    }

    /// The node could not be reached: taken to be down for `DOWN_FOR`.
    fn mark_down(&self) {
        *self.down_until.lock() = Some(Instant::now() + DOWN_FOR);
    }
}

/// How long a connection to another node may take to open (they are on one
/// network: a node that does not answer in this time is down).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
/// How long a thread that served another node's connection waits for the
/// next before it ends.
const PEER_THREAD_WAITS: Duration = Duration::from_secs(60);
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

/// What a group's leader answered a request routed to it (see
/// `Cluster::route`), or the leader it named instead.
enum Routed<T> {
    Done(T),
    NotLeader(Option<NodeId>),
}

/// What the last piece of a snapshot carries: the vote of the leader that
/// sends it, what the snapshot is of, and how many bytes it has.
#[derive(Debug, Serialize, Deserialize)]
struct SnapshotEnd {
    vote: Vote,
    meta: SnapshotMeta,
    bytes: u64,
}

/// Most bytes of a snapshot in one message.
const SNAPSHOT_PIECE_BYTES: usize = 4 << 20;

/// A snapshot being received from a group's leader.
struct Transfer {
    id: u64,
    /// The offset of the next piece.
    next: u64,
    /// What it is written into (taken out to be installed).
    data: Option<SnapshotData>,
    /// The files it is written into, removed with a transfer that is
    /// given up or whose snapshot is not installed.
    files: (std::path::PathBuf, std::path::PathBuf),
    log: LogStore,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        // (The files closed first: an open file is not removed everywhere.)
        self.data = None;
        self.log.discard_received(&self.files.0, &self.files.1);
    }
}

/// How long ago the request was sent that a majority of a group last
/// acknowledged to its leader `me` (`None`: none yet, or not the leader).
/// The age is worked out when it is asked for, from the time the consensus
/// task published: worked out by that task as it published its state, a
/// task held up for longer than the lease (a machine starved of CPU) left
/// the last, fresh-looking age standing, and the leader answered reads
/// while the others might have elected another.
fn acknowledged_for(m: &openraft::RaftMetrics<TypeConfig>, me: NodeId) -> Option<Duration> {
    use openraft::Instant as _;
    // (A leader that is its group's only voter needs no one's
    // acknowledgement: members being added have no vote yet.)
    let voters = m.membership_config.membership().get_joint_config();
    if !voters.is_empty() && voters.iter().all(|v| v.len() == 1 && v.contains(&me)) {
        return Some(Duration::ZERO);
    }
    m.last_quorum_acked.map(|at| at.elapsed())
}

/// What became of a write proposed to a group.
enum Proposed {
    Reply(crate::raft::CmdReply),
    NotLeader(Option<NodeId>),
    TimedOut,
    /// The leader lost the group with the entry in its log: whether the
    /// entry is committed is not known.
    Discarded,
    Failed(String),
    /// Not proposed: no log takes it.
    TooLarge(String),
}

/// A node's lead of a group in one term: what a shard's leader settled (see
/// `settling`), and the writes it checked, hold for that one alone.
type Lead = openraft::type_config::alias::CommittedLeaderIdOf<TypeConfig>;

/// A write waiting to be proposed: the group with the lead it was checked in,
/// the write and where its outcome goes.
type Waiting = ((Raft, Option<Lead>), Change, std::sync::mpsc::SyncSender<Proposed>);

/// Writes of one entry at most, and cells.
const BATCH_WRITES: usize = 256;
const BATCH_CELLS: usize = 100_000;

/// Proposes a write to a group and waits for it to be applied here. A
/// command too large for one entry goes as pieces, an entry each (see
/// `raft::Part`): it is applied with the last, whose answer is its own. With
/// a `lead`, only while this node has that one: in another term the group is
/// answered not to be led, and nothing of the command is in its log.
async fn propose((raft, lead): (Raft, Option<Lead>), cmd: Cmd) -> Proposed {
    use crate::raft::{Whole, ENTRY_BYTES, PART_BYTES};
    let mut pieces = match cmd.into_pieces(PART_BYTES, ENTRY_BYTES) {
        Ok(pieces) => pieces,
        Err(Whole::Entry(cmd)) => return propose_entry(&raft, lead, cmd, WRITE_TIMEOUT).await,
        // (Not proposed: the log takes no entry of that size.)
        Err(Whole::TooLarge(bytes)) => {
            return Proposed::TooLarge(format!(
                "the change is {bytes} bytes written out, more than the {ENTRY_BYTES} one entry of the consensus log holds: make it as several changes"
            ))
        }
    };
    let of = pieces.of();
    let mut outcome = Proposed::Failed("a command of no pieces".into());
    let mut i = 0;
    while let Some(piece) = pieces.next_piece().await {
        // (The last piece is answered once the whole command is applied.)
        let wait = if i + 1 == of { WRITE_TIMEOUT + Duration::from_millis(of as u64 * 250) } else { WRITE_TIMEOUT };
        outcome = propose_entry(&raft, lead, piece, wait).await;
        i += 1;
        if !matches!(&outcome, Proposed::Reply(r) if r.error.is_none()) {
            return outcome;
        }
    }
    if i < of {
        return Proposed::Failed(format!("only {i} pieces of {of} of a command could be written out"));
    }
    outcome
}

async fn propose_entry(raft: &Raft, lead: Option<Lead>, cmd: Cmd, wait: Duration) -> Proposed {
    // (The lead is compared as the entry is taken into the log: asked about
    // here, it could be lost and won again before that.)
    let write = async {
        let Some(lead) = lead else { return raft.client_write(cmd).await };
        let (responder, done) = openraft::impls::ProgressResponder::complete_only();
        raft.write(cmd).with_leader(lead).responder(responder).await.map_err(RaftError::Fatal)?;
        match done.await {
            Ok(done) => done.map_err(RaftError::APIError),
            Err(_) => Err(RaftError::Fatal(openraft::errors::Fatal::Stopped)),
        }
    };
    match tokio::time::timeout(wait, write).await {
        Err(_) => Proposed::TimedOut,
        Ok(Ok(resp)) => Proposed::Reply(resp.data),
        // (Also a leader that a majority has not acknowledged for its
        // lease: it names no leader, and is asked again.)
        Ok(Err(RaftError::APIError(ClientWriteError::ForwardToLeader(f)))) => Proposed::NotLeader(f.leader_id),
        Ok(Err(RaftError::APIError(ClientWriteError::LogEntryDiscarded(_)))) => Proposed::Discarded,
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
        |c: &Change| c.ops.iter().filter_map(|op| op.cell_writes()).map(|(_, cells)| cells.len()).sum::<usize>();
    // (Whoever's they are: the entry's log record says whose each of its
    // operations is. Held to one user an entry, sixty-four planners saving
    // under their own names got an entry, and its sync, each.)
    // (One checked in another lead than those before it: of the next entry.
    // An entry is made in one lead, and holds what was checked in that one.)
    let mut over = None;
    loop {
        let first = match over.take() {
            Some(first) => first,
            None => match waiting.recv().await {
                Some(first) => first,
                None => break,
            },
        };
        let mut count = cells(&first.1);
        let mut writes = vec![first];
        while writes.len() < BATCH_WRITES && count < BATCH_CELLS {
            match waiting.try_recv() {
                Ok(next) if next.0 .1 == writes[0].0 .1 => {
                    count += cells(&next.1);
                    writes.push(next);
                }
                Ok(next) => {
                    over = Some(next);
                    break;
                }
                Err(_) => break,
            }
        }
        let to_group = writes[0].0.clone();
        if writes.len() == 1 {
            let (_, change, to) = writes.pop().expect("one write");
            let _ = to.send(propose(to_group, Cmd::Write(change)).await);
            continue;
        }
        let (writes, to): (Vec<Change>, Vec<_>) = writes.into_iter().map(|(_, change, to)| (change, to)).unzip();
        let outcome = propose(to_group, Cmd::Batch { timestamp_us: now_us(), writes }).await;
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
            // (No reply: the same for every write of the entry.)
            other => to.iter().for_each(|to| {
                drop(to.send(match &other {
                    Proposed::NotLeader(leader) => Proposed::NotLeader(*leader),
                    Proposed::TimedOut => Proposed::TimedOut,
                    Proposed::Discarded => Proposed::Discarded,
                    Proposed::Failed(why) => Proposed::Failed(why.clone()),
                    Proposed::TooLarge(why) => Proposed::TooLarge(why.clone()),
                    Proposed::Reply(_) => unreachable!("replies are matched above"),
                }))
            }),
        }
    }
}

/// This node's view of the cluster: peers, consensus groups and their
/// leaders. Implements the engine's [`Remote`].
pub struct Cluster {
    config: ClusterConfig,
    /// This node's number, the one its data folders keep, and the cluster
    /// it is one of (`NO_NUMBER`: it was given none yet): what is asked of
    /// another number is not done here.
    held: RwLock<Numbered>,
    /// What each database's folder keeps of it (see `number`).
    places: Mutex<HashMap<String, Place>>,
    /// The nodes and shard placement as last applied through a catalog
    /// (those this node's number was given with before, none before that).
    membership: RwLock<ClusterMembership>,
    /// The other nodes, by number: a request is for a number, never for
    /// whoever has a name by now.
    peers: RwLock<HashMap<NodeId, Arc<Peer>>>,
    /// Connections refused here for their wire version (see `version`).
    turned: Turned,
    /// How far each other node's clock was from this one's when last
    /// asked (milliseconds, positive: ahead), and whether that was out of
    /// step (see `measure_clocks`).
    clocks: Mutex<HashMap<NodeId, (i64, bool)>>,
    stop: AtomicBool,
    runtime: Mutex<Option<tokio::runtime::Runtime>>,
    handle: tokio::runtime::Handle,
    /// The groups started, each with its log's flag of entries held until
    /// a snapshot's install is done (`LogStore::held_flag`), looked at
    /// before a consensus message is handed to the group without a lock
    /// more than this map's (see `refuse_while_held`).
    groups: RwLock<HashMap<(String, Group), (Raft, Arc<AtomicBool>)>>,
    /// The logs of the groups started (told first when the node stops: see
    /// `LogStore::stop`).
    logs: Mutex<HashMap<(String, Group), LogStore>>,
    /// The connections of the other nodes served here, closed when the
    /// node stops (see `serve::Served`).
    served: Mutex<(u64, HashMap<u64, TcpStream>)>,
    /// The threads that serve them.
    peer_threads: Arc<crate::thread_pool::Threads>,
    /// Per group started here, what its member's state machine still works
    /// with (see `StateMachine::working`): dead once nothing of the member
    /// touches the group's files any more.
    working: Mutex<HashMap<(String, Group), Weak<()>>>,
    /// The snapshot each group is receiving from its leader (one a group:
    /// a transfer begun gives up the one before it).
    receiving: Mutex<HashMap<(String, Group), Transfer>>,
    /// Held while a group is started (see `start_group`), while the node
    /// is given a number, and while the node that stops takes the groups
    /// (none is started after that).
    starting: Mutex<()>,
    /// The proposers of the shard groups this node has led (see `proposer`).
    proposers: Mutex<HashMap<(String, u32), tokio::sync::mpsc::UnboundedSender<Waiting>>>,
    hints: Mutex<HashMap<(String, Group), NodeId>>,
    /// The databases served (set as the node starts serving: see `start`).
    registry: std::sync::OnceLock<Weak<Registry>>,
    /// This cluster, to start groups from `&self`.
    this: Weak<Cluster>,
    /// The nodes that are or were in the membership, by id: a node on its
    /// way out is still addressed until it has left every group.
    names: RwLock<HashMap<NodeId, String>>,
    /// Those of `names` no longer in the membership that have left every
    /// group: they are answered no more (see `counted`).
    gone: RwLock<BTreeSet<NodeId>>,
    /// A thread watches the nodes on their way out (see `see_off`).
    seeing_off: AtomicBool,
    /// A thread asks the others for a node this one does not know (see
    /// `learn_later`).
    learning: AtomicBool,
    /// Held while the membership is changed through this node.
    reshaping: Mutex<()>,
    /// Held, per group led here, while its members are changed.
    changing: Mutex<HashMap<(String, Group), Arc<Mutex<()>>>>,
    /// The step `add_node` stands still before, until let go (see
    /// `hold_adding`).
    #[cfg(feature = "test-support")]
    adding_held: Mutex<Option<members::AddStep>>,
    /// See `hold_messages`.
    #[cfg(feature = "test-support")]
    messages_held: Mutex<BTreeSet<Group>>,
    /// See `cut_from`.
    #[cfg(feature = "test-support")]
    cut_from: Mutex<BTreeSet<NodeId>>,
    /// See `hold_commits`.
    #[cfg(feature = "test-support")]
    commits_held: Mutex<BTreeSet<Group>>,
    /// Per group this node follows: when the leader last wrote to it, and
    /// the log position the leader had committed then.
    contact: Mutex<HashMap<(String, Group), (Instant, u64)>>,
    /// What the node speaks TLS to the others with (`Cluster.Tls`), read
    /// when the node starts.
    tls: std::sync::OnceLock<Arc<PeerTls>>,
    /// Members of groups this node left are kept running until let go
    /// (see `hold_retirement`).
    #[cfg(feature = "test-support")]
    retire_held: AtomicBool,
    /// The groups a thread is retiring this node's member of, and whether it
    /// was told to again since it began (see
    /// `retire_later`).
    retiring: Mutex<HashMap<(String, Group), bool>>,
    /// Per shard this node leads, the term in which it took up the cube
    /// ownerships granted before it led (see `settle_owners`).
    settled: Mutex<HashMap<(String, u32), u64>>,
    /// Held while a shard's are taken up.
    settling: Mutex<HashMap<(String, u32), Arc<Mutex<()>>>>,
    /// Per database, how far its catalog's leader had committed as it was
    /// first heard (see `catalog_led`).
    catalogs_led: Mutex<HashMap<String, u64>>,
    /// Why the cluster is not founded yet, as the node that founds it last
    /// found (see `founding`).
    waits: Mutex<String>,
    /// The votes being asked of the other nodes (see `elections`).
    votes: elections::VoteTurns,
    /// How long the databases' disks take (see `elections`).
    disks: elections::Disks,
    /// Per group started here, what its elections go by.
    campaigns: Mutex<HashMap<(String, Group), Arc<elections::Campaign>>>,
    /// See `answer_votes_after`.
    #[cfg(feature = "test-support")]
    votes_late: Mutex<Duration>,
    /// What its groups went through (tests: see `story`).
    story: story::Story,
    /// The nodes declared lost for good (see `lineage`).
    lost: RwLock<Vec<LostNode>>,
    /// This node was declared lost itself: by whom, and whether at all.
    out: RwLock<Option<Out>>,
    is_out: AtomicBool,
    /// It was removed from the cluster (see `taken_out`).
    is_removed: AtomicBool,
    /// The nodes met of a cluster that came apart, by number.
    apart: Mutex<BTreeMap<NodeId, lineage::Stranger>>,
    /// When each number was heard.
    heard: RwLock<HashMap<NodeId, lineage::Heard>>,
    /// See `stop_before`, `first_before` and `look_for_only`.
    #[cfg(feature = "test-support")]
    loss_stops: Mutex<Option<LossStep>>,
    #[cfg(feature = "test-support")]
    loss_first: Mutex<Option<(LossStep, Box<dyn FnOnce() + Send>)>>,
    #[cfg(feature = "test-support")]
    look_for: Mutex<Option<Duration>>,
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
/// A node a shard's leader has had no answer from for this long (it sends
/// it a heartbeat every 100 ms, and the node calls an election after 250 to
/// 500 ms without one) is cut off from it: the cubes its transactions own
/// at the leader are let go of (see `Cluster::release_cut_off`), as their
/// lease would be at its end.
const OUT_OF_TOUCH: Duration = Duration::from_secs(3);

impl Cluster {
    /// Cells of a cube from the leader of its shard, as they are or as a
    /// sandbox shows them.
    fn read_cells_from(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        coords: Places,
        sandbox: Option<SandboxAt>,
    ) -> Result<Vec<CellValue>> {
        let catalog = self.catalog_seen(database);
        let msg = || Msg::ReadCells {
            db: database.into(),
            cube: cube.into(),
            coords: coords.clone(),
            sandbox: sandbox.clone(),
            catalog,
        };
        self.route(database, Some(shard), true, &msg(), msg, |m| match m {
            Msg::CellsAt { cells, positions } => {
                self.saw_positions(database, &positions);
                Some(cells)
            }
            _ => None,
        })
    }

    /// Notes how far the shards were that another node's answer was read
    /// of: this node's copies of them answer no read before they are as far.
    fn saw_positions(&self, database: &str, positions: &[(u32, u64)]) {
        if let Ok(db) = self.database(database) {
            db.saw_positions(positions);
        }
    }

    /// A node of cluster 1, numbered by its list, with no database.
    #[cfg(test)]
    pub(crate) fn new(config: ClusterConfig) -> Arc<Cluster> {
        let cluster = Cluster::open(config, HashMap::new());
        let m = cluster.listed(1);
        let number = m.id_of(&cluster.config.node_id).unwrap();
        cluster.take_up(Numbered { cluster: 1, number }, &m, &m.nodes);
        cluster
    }

    /// The cluster as a node with these data folders knows it (see
    /// `check_folders`). Its number is theirs, whatever the list of the
    /// configuration is; a node none of whose folders has one is given it
    /// (see `founding`).
    pub(crate) fn open(config: ClusterConfig, mut places: HashMap<String, Place>) -> Arc<Cluster> {
        let held = keep_one(&mut places);
        let known = places.values().map(|p| &p.membership).max_by_key(|m| m.next).cloned();
        let gone: BTreeMap<NodeId, String> = places.values().flat_map(|p| p.gone.clone()).collect();
        let counted: Vec<MemberNode> =
            places.values().flat_map(|p| p.counted.clone()).filter(|n| !gone.contains_key(&n.id)).collect();
        let names: BTreeMap<NodeId, String> = places.values().flat_map(|p| p.names.clone()).collect();
        let out = places.values().find_map(|p| p.out.clone());
        let removed = places.values().any(|p| p.removed);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("saltydb-raft")
            .enable_all()
            .build()
            .expect("cluster runtime");
        let handle = runtime.handle().clone();
        let cluster = Arc::new_cyclic(|this| Cluster {
            held: RwLock::new(NO_NUMBER),
            places: Mutex::new(places),
            config,
            membership: RwLock::new(ClusterMembership::default()),
            peers: RwLock::new(HashMap::new()),
            clocks: Mutex::new(HashMap::new()),
            stop: AtomicBool::new(false),
            runtime: Mutex::new(Some(runtime)),
            handle,
            groups: RwLock::new(HashMap::new()),
            logs: Mutex::new(HashMap::new()),
            served: Mutex::new((0, HashMap::new())),
            peer_threads: crate::thread_pool::Threads::new("saltydb-peer", PEER_THREAD_WAITS),
            working: Mutex::new(HashMap::new()),
            receiving: Mutex::new(HashMap::new()),
            starting: Mutex::new(()),
            proposers: Mutex::new(HashMap::new()),
            hints: Mutex::new(HashMap::new()),
            registry: std::sync::OnceLock::new(),
            this: this.clone(),
            names: RwLock::new(HashMap::new()),
            gone: RwLock::new(BTreeSet::new()),
            seeing_off: AtomicBool::new(false),
            learning: AtomicBool::new(false),
            reshaping: Mutex::new(()),
            changing: Mutex::new(HashMap::new()),
            #[cfg(feature = "test-support")]
            adding_held: Mutex::new(None),
            #[cfg(feature = "test-support")]
            messages_held: Mutex::default(),
            #[cfg(feature = "test-support")]
            cut_from: Mutex::default(),
            #[cfg(feature = "test-support")]
            commits_held: Mutex::default(),
            contact: Mutex::new(HashMap::new()),
            tls: std::sync::OnceLock::new(),
            #[cfg(feature = "test-support")]
            retire_held: AtomicBool::new(false),
            retiring: Mutex::new(HashMap::new()),
            settled: Mutex::new(HashMap::new()),
            settling: Mutex::new(HashMap::new()),
            turned: Turned::default(),
            catalogs_led: Mutex::new(HashMap::new()),
            waits: Mutex::new(String::new()),
            votes: elections::VoteTurns::default(),
            disks: elections::Disks::default(),
            campaigns: Mutex::new(HashMap::new()),
            #[cfg(feature = "test-support")]
            votes_late: Mutex::default(),
            story: story::Story::default(),
            lost: RwLock::default(),
            is_out: AtomicBool::new(out.is_some()),
            is_removed: AtomicBool::new(removed),
            out: RwLock::new(out),
            apart: Mutex::default(),
            heard: RwLock::default(),
            #[cfg(feature = "test-support")]
            loss_stops: Mutex::default(),
            #[cfg(feature = "test-support")]
            loss_first: Mutex::default(),
            #[cfg(feature = "test-support")]
            look_for: Mutex::default(),
        });
        if let Some(m) = known {
            cluster.take_up(held, &m, &counted);
            cluster.names.write().extend(names);
            cluster.gone.write().extend(gone.keys());
            cluster.names.write().extend(gone);
            cluster.learn_the_lost();
        }
        cluster
    }

    /// This node is `held` of the cluster `m` from now on, whose groups may
    /// count the nodes `counted`: what it knew of one it was to be founded in
    /// before is forgotten.
    fn take_up(&self, held: Numbered, m: &ClusterMembership, counted: &[MemberNode]) {
        // (One that left has no address where it was never reached.)
        let others = counted.iter().filter(|n| n.id != held.number && !n.address.is_empty());
        *self.peers.write() = others.map(|n| (n.id, self.peer_at(n))).collect();
        *self.names.write() = counted.iter().map(|n| (n.id, n.name.clone())).collect();
        self.gone.write().clear();
        self.membership.write().clone_from(m);
        *self.held.write() = held;
        self.learn_the_lost();
    }

    /// Another node, to be reached where the catalog has it, or where this
    /// node's own list does.
    fn peer_at(&self, node: &MemberNode) -> Arc<Peer> {
        Peer::new(node, self.config.node(&node.name).map(|n| n.address.as_str()))
    }

    /// This node's number and the cluster it is one of (both 0: none yet).
    pub fn held(&self) -> Numbered {
        *self.held.read()
    }

    fn me(&self) -> NodeId {
        self.held.read().number
    }

    /// Tells a database the shards of a membership and those placed here.
    pub(crate) fn place_shards(&self, db: &Database, m: &ClusterMembership) {
        db.place_shards(m.shards.len() as u32, &m.shards_of(self.me()).into_iter().collect());
    }

    pub fn config(&self) -> &ClusterConfig {
        &self.config
    }

    /// The cluster's nodes and shard placement as this node knows them.
    pub fn membership(&self) -> ClusterMembership {
        self.membership.read().clone()
    }

    /// Runs a future on the cluster runtime from any (non-async) thread.
    fn run<T: Send + 'static>(&self, f: impl std::future::Future<Output = T> + Send + 'static) -> Result<T> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.handle.spawn(async move {
            let _ = tx.send(f.await);
        });
        rx.recv().map_err(|_| io_err("cluster runtime stopped"))
    }

    /// Holds (or lets go) this node's member of a group: held, it sends no
    /// heartbeats and calls no elections. With every member but one held,
    /// the group's next leader is that one (tests: a group led by a chosen
    /// node).
    #[cfg(feature = "test-support")]
    pub fn hold(&self, db: &str, group: Group, held: bool) -> Result<()> {
        let raft =
            self.raft(db, group).ok_or_else(|| io_err(format!("no member of {} here", group_name(db, group))))?;
        raft.runtime_config().heartbeat(!held);
        let campaign = self.campaigns.lock().get(&(db.to_string(), group)).cloned();
        if let Some(campaign) = campaign {
            campaign.held.store(held, Ordering::Release);
            campaign.let_library_call(&raft);
        }
        Ok(())
    }

    /// Holds (or lets go) the shutdown of this node's members of the groups
    /// it left (see `retire_if_removed`): held, a member left out keeps
    /// running until let go (tests: what a node does in the moments before).
    #[cfg(feature = "test-support")]
    pub fn hold_retirement(&self, held: bool) {
        self.retire_held.store(held, Ordering::Release);
    }

    /// Has this node take nothing the catalog's leader sends it, or lets it
    /// go (tests: a node whose catalog is behind and whose shards are not).
    #[cfg(feature = "test-support")]
    pub fn hold_catalog(&self, held: bool) {
        self.hold_messages(None, held);
    }

    /// Has this node take nothing it is sent for a group (in any database), or
    /// lets it go.
    #[cfg(feature = "test-support")]
    pub fn hold_messages(&self, group: Group, held: bool) {
        let mut groups = self.messages_held.lock();
        if held {
            groups.insert(group);
        } else {
            groups.remove(&group);
        }
    }

    /// Has this node reach none of these others from now on (tests: a network
    /// that comes apart, where each side is cut from the other).
    #[cfg(feature = "test-support")]
    pub fn cut_from(&self, others: &[NodeId]) {
        *self.cut_from.lock() = others.iter().copied().collect();
    }

    /// Has this node log what the catalog's leader sends it and not be told
    /// what of it is committed, or lets it be told (tests: a leader that dies
    /// before the others hear what it committed).
    #[cfg(feature = "test-support")]
    pub fn hold_catalog_commits(&self, held: bool) {
        self.hold_commits(None, held);
    }

    /// `hold_catalog_commits` for any group (in any database).
    #[cfg(feature = "test-support")]
    pub fn hold_commits(&self, group: Group, held: bool) {
        let mut groups = self.commits_held.lock();
        if held {
            groups.insert(group);
        } else {
            groups.remove(&group);
        }
    }

    /// Holds `add_node` before a step, or lets it go (tests: another change
    /// made meanwhile, a node that dies there).
    #[cfg(feature = "test-support")]
    pub fn hold_adding(&self, before: Option<members::AddStep>) {
        *self.adding_held.lock() = before;
    }

    /// Has this node take so long to answer when it is asked for a vote
    /// (tests: a disk or a processor with too much to do).
    #[cfg(feature = "test-support")]
    pub fn answer_votes_after(&self, late: Duration) {
        *self.votes_late.lock() = late;
    }

    /// Has this node's votes take so much longer to be written to disk
    /// (tests; for the groups that run by now).
    #[cfg(feature = "test-support")]
    pub fn save_votes_after(&self, late: Duration) {
        self.logs.lock().values().for_each(|log| log.save_votes_after(late));
    }

    /// What this node's member of each group is at, a line each: its state,
    /// term, leader, log, snapshot, members and, on the leader, how far each
    /// member got (tests: said where a wait for the nodes runs out).
    #[cfg(feature = "test-support")]
    pub fn consensus_report(&self, db: &str) -> String {
        use std::fmt::Write as _;
        let mut groups: Vec<Group> =
            self.groups.read().keys().filter(|(d, _)| d == db).map(|(_, group)| *group).collect();
        groups.sort();
        let mut out = String::new();
        for group in groups {
            let Some(raft) = self.raft(db, group) else { continue };
            let m = raft.metrics();
            let m = m.borrow_watched();
            let saves = self.logs.lock().get(&(db.to_string(), group)).map(|log| log.vote_saves());
            let _ = writeln!(
                out,
                "{}: votes saved (how many, the last, the slowest) {saves:?} {:?} term {} leader {:?} last {:?} applied {:?} snapshot {:?} purged {:?} acknowledged {:?} replication {:?} members {:?} running {:?}",
                group_name(db, group),
                m.state,
                m.current_term,
                m.current_leader,
                m.last_log_index,
                m.last_applied,
                m.snapshot,
                m.purged,
                acknowledged_for(&m, self.me()),
                m.replication,
                m.membership_config,
                m.running_state,
            );
        }
        out + &self.story.told()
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
        // (A node of another wire version is not asked again at once, and
        // one whose version is not known is asked by one request at a
        // time: the others made meanwhile get what that one found.)
        let turn = peer.wire.turn()?;
        let reached = self.reach(peer);
        if let (Some(turn), Err(e)) = (&turn, &reached) {
            turn.failed(e);
        }
        reached
    }

    /// A connection to a node, at the address the catalog has for it or, where
    /// the node is not reached there, at the one this node's own list has: a
    /// node that moved is found by the lists alone. Whatever it was that
    /// failed: at the first another node may run by now (the nodes' addresses
    /// were exchanged), which answers for a number of its own. Where it was
    /// reached last is tried first.
    fn reach(&self, peer: &Peer) -> Result<Wire> {
        let began = Instant::now();
        let reached = self.reach_untold(peer);
        self.story.tell(|| {
            let how = reached.as_ref().map_or_else(|e| e.to_string(), |_| "open".into());
            format!("connection to {} after {:?}: {how}", peer.name, began.elapsed())
        });
        reached
    }

    fn reach_untold(&self, peer: &Peer) -> Result<Wire> {
        let timeout = if peer.is_down() { PROBE_TIMEOUT } else { CONNECT_TIMEOUT };
        let recorded = || self.reach_at(peer, &peer.address, &peer.resolver, timeout);
        let Some((address, resolver)) = &peer.listed else { return recorded() };
        let listed = || self.reach_at(peer, address, resolver, timeout);
        let moved = peer.moved.load(Ordering::Acquire);
        let first = if moved { listed() } else { recorded() };
        let Err(e) = first else { return first };
        match if moved { recorded() } else { listed() } {
            Ok(s) => {
                peer.moved.store(!moved, Ordering::Release);
                Ok(s)
            }
            Err(other) => Err(io_err(format!("{}; {}", text_of(&e), text_of(&other)))),
        }
    }

    /// A connection to a node at one address opened and the handshake made.
    fn reach_at(
        &self,
        peer: &Peer,
        address: &str,
        resolver: &Arc<resolve::Resolver>,
        timeout: Duration,
    ) -> Result<Wire> {
        // (Checked at each connection, not only at the start and in
        // `add_node`: a member the catalog saved, added while another node
        // allowed it or before this one's configuration took
        // `AllowUnencrypted` away, is not spoken to in clear either.)
        if !self.config.may_speak_to(address) {
            return Err(Error::invalid(format!(
                "Node {} ({address}) is reached from other machines and the cluster has no Cluster.Tls: nothing is sent to it in clear (give every node Cluster.Tls, or set Cluster.AllowUnencrypted on every node).",
                peer.name
            )));
        }
        // (The name looked up within the same time: a lookup has no limit
        // of its own, and one of a node gone from its network took 16 s.)
        let opened = resolver.resolve(timeout).map_err(|e| io_err(e.to_string())).and_then(|addr| {
            TcpStream::connect_timeout(&addr, timeout)
                .map_err(|e| io_err(format!("node {} ({address}) unreachable: {e}", peer.name)))
        });
        let s = match opened {
            Ok(s) => s,
            Err(e) => {
                peer.mark_down();
                peer.wire.forget();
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
            Some(tls) => match tls.connect(s, &peer.name) {
                Ok(wire) => wire,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    peer.mark_down();
                    return Err(io_err(format!("node {} ({address}) did not answer: {e}", peer.name)));
                }
                Err(e) => {
                    return Err(io_err(format!(
                        "node {} ({address}) refused the TLS connection, or its certificate does not name it: {e}",
                        peer.name
                    )))
                }
            },
        };
        let to = match peer.number {
            0 => NO_NUMBER,
            number => Numbered { number, ..self.held() },
        };
        match introduce_with(&mut s, &self.config, to, &self.side()) {
            Ok(theirs) => {
                peer.wire.clear();
                match self.meet(&peer.name, &theirs) {
                    Meets::GoesOn => {
                        if theirs.cluster == self.held().cluster {
                            self.heard_from(theirs.number, false);
                        }
                        Ok(s)
                    }
                    met => {
                        peer.barred.store(true, Ordering::Release);
                        Err(io_err(self.not_spoken_to(&peer.name, &theirs, met)))
                    }
                }
            }
            Err(Introduced::Version(theirs)) => {
                Err(peer.wire.refuse(Instant::now(), &peer.name, address, theirs, WIRE_VERSION))
            }
            // A node that accepts connections and does not answer (frozen).
            Err(Introduced::Silent(e)) => {
                peer.mark_down();
                peer.wire.forget();
                Err(io_err(format!("node {} ({address}): {}", peer.name, text_of(&e))))
            }
            Err(Introduced::Refused(Error::Config(e))) => Err(Error::Config(format!(
                "node {} ({address}) refused node {}: {e}. Its Cluster.Nodes does not name that node, or its Cluster.Secret or the certificate is another",
                peer.name, self.config.node_id
            ))),
            Err(Introduced::Refused(e)) => Err(e),
        }
    }

    /// Another node by its number.
    fn peer(&self, node: NodeId) -> Option<Arc<Peer>> {
        self.peers.read().get(&node).cloned()
    }

    /// Whether another node could not be reached a moment ago.
    fn is_down(&self, node: NodeId) -> bool {
        self.peers.read().get(&node).is_some_and(|p| p.is_down())
    }

    /// Sends one request to a node and waits for the reply as `wait` says.
    ///
    /// A request that did not reach the node is an `unsent` error (and is
    /// tried once more on a fresh connection when a kept one had gone
    /// stale). Once a request was sent, only an idempotent one is sent
    /// again: of any other it is not known whether the node applied it.
    fn call(&self, node: NodeId, msg: &Msg, idempotent: bool, wait: Wait<'_>) -> Result<Msg> {
        let peer = self.peer(node).ok_or_else(|| {
            unsent(io_err(match self.is_lost(node) {
                true => format!("number {node} was declared lost for good"),
                false => format!("no address of node {node} is known"),
            }))
        })?;
        #[cfg(feature = "test-support")]
        if self.cut_from.lock().contains(&node) {
            peer.mark_down();
            return Err(unsent(io_err(format!("node {} unreachable: cut off", peer.name))));
        }
        let (number, node) = (node, &peer.name);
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
                    peer.mark_down();
                    break;
                }
                continue;
            }
            let _waiting = saltydb_core::cancel::waiting_for(|| format!("node {node} to answer ({})", msg.kind()));
            let started = Instant::now();
            // Whether the wait was given up here (the node may be well).
            let mut gave_up = false;
            // When another node was first seen to lead the group.
            let mut led_elsewhere = None;
            // (No more cells are read in answer than were asked for.)
            let reply = saltydb_core::columns::at_most(msg.most_cells(), || {
                read_reply(&mut s, || {
                    let waited = started.elapsed();
                    let stop = match wait {
                        _ if waited >= READ_TIMEOUT => {
                            Some(io_err(format!("node {node} did not answer in {}s", READ_TIMEOUT.as_secs())))
                        }
                        Wait::For(limit) if waited >= limit => {
                            Some(io_err(format!("node {node} did not answer in {limit:?}")))
                        }
                        Wait::Leading(db, group, target) => {
                            // (Where it may be taken for one: a member here
                            // that led and stepped down still names itself, and
                            // a request sent on to the new leader was cut off
                            // and a write answered as not confirmed.)
                            let leader = self.raft(db, group).and_then(|r| self.raft_leader(&r));
                            // (The node that led answers, unless it is frozen
                            // or cut off, and is waited for a moment where the
                            // request is not to be sent again: refused there,
                            // it was taken for a write that may be made.)
                            let since = leader.filter(|l| *l != target).map(|_| *led_elsewhere.get_or_insert(waited));
                            let moment = if idempotent { Duration::ZERO } else { CATALOG_ASK };
                            since
                                .filter(|since| waited >= *since + moment)
                                .map(|_| io_err(format!("node {node} no longer leads {}", group_name(db, group))))
                        }
                        _ => None,
                    };
                    gave_up |= stop.is_some();
                    stop
                })
            });
            match reply {
                Ok(reply) => {
                    peer.pool.lock().push(s);
                    self.heard_from(number, false);
                    return match reply {
                        Msg::Error(e) => Err(e),
                        reply => Ok(reply),
                    };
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
                        peer.mark_down();
                    }
                    last = Some(e);
                    // (Nor is a node that is late asked the same again on
                    // another connection.)
                    let late = gave_up && matches!(wait, Wait::For(_));
                    if !idempotent || attempt == 1 || late {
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
                let (leads, leader) = self.led_by(db, g);
                // How far this node's member of the group has got: its
                // term, the last entry of its log and the last it applied.
                let (term, last_log, applied) = self.raft(db, g).map_or((0, None, None), |r| {
                    let m = r.metrics();
                    let m = m.borrow_watched();
                    (m.current_term, m.last_log_index, m.last_applied.map(|l| l.index))
                });
                // (Its voters as the member here last knew them: where the
                // catalog places the group is another thing, as long as its
                // members could not be changed.)
                let voters = self.raft(db, g).map(|r| {
                    let m = r.metrics();
                    let m = m.borrow_watched();
                    m.membership_config.membership().voter_ids().map(|id| self.spoken_of(id)).collect::<Vec<_>>()
                });
                serde_json::json!({
                    "Group": match g {
                        None => "catalog".to_string(),
                        Some(s) => format!("shard {s}"),
                    },
                    "Shard": g,
                    "Members": self.members(g).into_iter().map(name).collect::<Vec<_>>(),
                    "Voters": voters,
                    "Leader": leader.map(name),
                    "LedHere": leads,
                    "Term": term,
                    "LastLogIndex": last_log,
                    "AppliedIndex": applied,
                })
            })
            .collect();
        let (lost, apart) = self.lost_status();
        let addresses = self.peers.read();
        let clocks = self.clocks.lock().clone();
        serde_json::json!({
            "Node": self.config.node_id,
            "Nodes": nodes.into_iter().map(|id| {
                let n = name(id);
                serde_json::json!({
                    "Id": n,
                    "Address": addresses.get(&id).map(|p| p.address.clone()).or_else(|| self.config.node(&n).map(|c| c.address.clone())),
                    // (How far its clock is from this node's, as last measured.)
                    "ClockOffsetMs": if n == self.config.node_id { Some(0) } else { clocks.get(&id).map(|(o, _)| *o) },
                })
            }).collect::<Vec<_>>(),
            "Groups": groups,
            "Lost": lost,
            "Apart": apart,
        })
    }

    /// Whether this node leads a group, and who does, as an operator is told:
    /// a leader is one a majority of the group acknowledged lately. (One of two
    /// whose other node is gone goes on taking itself for the leader, and takes
    /// no write.) A voter of the group goes by what it hears of it, and not by
    /// whom a request was sent on to last.
    fn led_by(&self, db: &str, group: Group) -> (bool, Option<NodeId>) {
        let Some(raft) = self.raft(db, group) else { return (false, self.leader_hint(db, group)) };
        let (acknowledged, votes) = {
            let m = raft.metrics();
            let m = m.borrow_watched();
            let votes = m.membership_config.membership().voter_ids().any(|v| v == self.me());
            (acknowledged_for(&m, self.me()), votes)
        };
        if self.is_leader(&raft) {
            let lately = elections::known_for(Duration::from_millis(self.config.election_timeout_ms));
            let leads = acknowledged.is_some_and(|age| age < lately);
            return (leads, leads.then(|| self.me()));
        }
        (false, if votes { self.raft_leader(&raft) } else { self.leader_hint(db, group) })
    }

    /// Asks every other node its time and keeps how far its clock is from
    /// this one's (the answer taken as of the middle of the round trip): a
    /// node more than `CLOCK_STEP_MS` off is logged as a warning, and again
    /// when it is back in step. The times in the nodes' logs (audit, event,
    /// transaction) are their own clocks', and are compared across nodes.
    pub fn measure_clocks(&self) {
        let nodes: Vec<(NodeId, String)> = self.peers.read().iter().map(|(id, p)| (*id, p.name.clone())).collect();
        for (id, node) in nodes {
            let before = saltydb_core::time::now_ms();
            let Ok(Msg::ClockAt(there)) = self.call(id, &Msg::Clock, true, Wait::For(CLOCK_ASK)) else { continue };
            let after = saltydb_core::time::now_ms();
            let offset = there as i64 - (before as i64 + after as i64) / 2;
            // (A round trip longer than the step says nothing either way.)
            if after.saturating_sub(before) > CLOCK_STEP_MS as u64 {
                continue;
            }
            let off = offset.abs() > CLOCK_STEP_MS;
            let was = self.clocks.lock().insert(id, (offset, off)).is_some_and(|(_, o)| o);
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

    /// A node as an operator knows it: its name, or its number where another
    /// node has the name by now, or where the name is not known.
    fn spoken_of(&self, id: NodeId) -> String {
        let named = self.node_name(id).filter(|name| self.membership.read().id_of(name).is_none_or(|now| now == id));
        named.unwrap_or_else(|| format!("number {id}"))
    }

    fn members(&self, group: Group) -> Vec<NodeId> {
        let m = self.membership.read();
        match group {
            None => m.nodes.iter().map(|n| n.id).collect(),
            Some(s) => m.shards.get(s as usize).cloned().unwrap_or_default(),
        }
    }

    /// The nodes of the cluster that are not among these members of a group,
    /// those on their way out with them, but none that is down.
    fn other_nodes(&self, members: &[NodeId]) -> Vec<NodeId> {
        let nodes = self.membership().nodes.into_iter().chain(self.leaving());
        nodes.map(|n| n.id).filter(|id| !members.contains(id) && !self.is_down(*id)).collect()
    }

    fn raft(&self, db: &str, group: Group) -> Option<Raft> {
        self.group(db, group).map(|(r, _)| r)
    }

    /// A group's consensus and its log's flag of entries held (see
    /// `refuse_while_held`).
    fn group(&self, db: &str, group: Group) -> Option<(Raft, Arc<AtomicBool>)> {
        self.groups.read().get(&(db.to_string(), group)).cloned()
    }

    /// A consensus message for a group whose log holds acknowledgements
    /// until a snapshot's install is done is refused at once: its runtime
    /// takes nothing until then (minutes for a large shard), and each
    /// message handed to it would wait there, a thread parked with it, as
    /// many as the sender tries again. The sender takes the refusal as a
    /// node it cannot reach and tries again after a pause.
    ///
    /// `held` is the group's flag (`LogStore::held_flag`): read without a
    /// lock, as every heartbeat and replicated write comes this way.
    fn refuse_while_held(held: &AtomicBool, db: &str, group: Group) -> Result<()> {
        if held.load(Ordering::Acquire) {
            return Err(io_err(format!(
                "{} takes no consensus message until a snapshot's install is done",
                group_name(db, group)
            )));
        }
        Ok(())
    }

    /// Lets go of the cubes of a shard this node leads that transactions of
    /// a node cut off from it own (see `OUT_OF_TOUCH`). Held to the end of
    /// their lease, every writer of such a cube through the nodes still up
    /// waited for it, up to 15 s. Only while a majority acknowledges this
    /// leader: one
    /// cut off itself hears from nobody, and leads no write meanwhile.
    fn release_cut_off(&self, database: &str, shard: u32) {
        use openraft::Instant as _;
        let Some(raft) = self.raft(database, Some(shard)) else { return };
        let away: Vec<NodeId> = {
            let m = raft.metrics();
            let m = m.borrow_watched();
            let fresh = acknowledged_for(&m, self.me()).is_some_and(|age| age <= CONTACT_FRESH);
            if m.current_leader != Some(self.me()) || !fresh {
                return;
            }
            let Some(heard) = m.heartbeat.as_ref() else { return };
            heard
                .iter()
                .filter(|(n, at)| **n != self.me() && at.as_ref().is_some_and(|at| at.elapsed() > OUT_OF_TOUCH))
                .map(|(n, _)| *n)
                .collect()
        };
        if away.is_empty() {
            return;
        }
        let Ok(db) = self.database(database) else { return };
        for node in away {
            for cube in db.release_owners_of_node(shard, node) {
                tracing::info!(
                    group = %group_name(database, Some(shard)),
                    node,
                    cube = %cube,
                    "a cube owned by a transaction of a node cut off from this leader is let go of"
                );
            }
        }
    }

    fn is_leader(&self, raft: &Raft) -> bool {
        let m = raft.metrics();
        let m = m.borrow_watched();
        m.current_leader == Some(self.me()) && m.state == openraft::ServerState::Leader
    }

    /// The leader this node's member of a group knows of, where it can be
    /// taken for one: this node only while it leads (a leader that a change
    /// of members dropped steps down and still names itself, and was asked
    /// again and again until the request gave up), another only while it is
    /// a voter of the group's members as last committed here or while the
    /// change that drops it has yet to commit (it leads until then), and
    /// heard from lately (see `elections::known_leader`).
    fn raft_leader(&self, raft: &Raft) -> Option<NodeId> {
        let m = raft.metrics();
        let m = m.borrow_watched();
        let leader = elections::known_leader(&m, Duration::from_millis(self.config.election_timeout_ms))?;
        if leader == self.me() {
            return (m.state == openraft::ServerState::Leader).then_some(leader);
        }
        (!members_applied(&m) || m.membership_config.membership().voter_ids().any(|v| v == leader)).then_some(leader)
    }

    /// Best guess of a group's leader.
    fn leader_hint(&self, db: &str, group: Group) -> Option<NodeId> {
        if let Some(r) = self.raft(db, group) {
            if let Some(l) = self.raft_leader(&r) {
                return Some(l);
            }
        }
        // (This node, where it does not lead the group now: a hint kept from
        // before.)
        self.hints.lock().get(&(db.to_string(), group)).copied().filter(|h| *h != self.me())
    }

    /// Sends a request to a group's leader, following `NotLeader` hints and
    /// waiting out elections, and takes what it answers with `decode`
    /// (`None`: an answer it does not expect). Where this node is taken for
    /// the leader the request (`local`) is answered here, as another
    /// node's would be: asked before (where it was not, or its lease was not
    /// yet good), it may have been elected since; were it not, the request
    /// went from member to member, each naming this node, until it gave up.
    fn route<T>(
        &self,
        db: &str,
        group: Group,
        idempotent: bool,
        remote: &Msg,
        local: impl Fn() -> Msg,
        decode: impl Fn(Msg) -> Option<T>,
    ) -> Result<T> {
        self.route_within(None, db, group, idempotent, remote, local, decode)
    }

    /// [`Self::route`] of a question any leader answers at once: one that has
    /// not after `each` is not waited for, and the group's leader is looked for
    /// again. (A node that has no member of the group is not told that another
    /// leads it, and waited for a frozen one for as long as any reply may take.)
    #[allow(clippy::too_many_arguments)]
    fn route_within<T>(
        &self,
        each: Option<Duration>,
        db: &str,
        group: Group,
        idempotent: bool,
        remote: &Msg,
        local: impl Fn() -> Msg,
        decode: impl Fn(Msg) -> Option<T>,
    ) -> Result<T> {
        let members = self.members(group);
        if members.is_empty() {
            return Err(unsent(io_err(format!("{} has no nodes yet: {}", group_name(db, group), self.waiting()))));
        }
        // (Elections take about a second: a group without a leader for this
        // long has lost its majority.)
        let deadline = Instant::now() + ROUTE_TIMEOUT;
        let mut rotate = 0usize;
        // Whether the next try follows the hinted leader: not after a node
        // tried answered that it does not lead and knows no other (the hint
        // may be stale: tried again, it answered the same until the request
        // gave up), the next member is tried instead.
        let mut follow = true;
        let mut last_err: Option<Error> = None;
        let _waiting = saltydb_core::cancel::waiting_for(|| {
            format!("the leader of {} ({})", group_name(db, group), remote.kind())
        });
        loop {
            if Instant::now() > deadline {
                let hint = self.where_one_of_two_is_lost(db, group);
                return Err(match last_err {
                    Some(Error::Cluster { sent, message }) if !hint.is_empty() => {
                        Error::Cluster { sent, message: format!("{message}.{hint}") }
                    }
                    Some(e) => e,
                    None if hint.is_empty() => io_err(format!("no leader for {}", group_name(db, group))),
                    None => io_err(format!("no leader for {}.{hint}", group_name(db, group))),
                });
            }
            // (Nobody is heard from any more: it went on for its 10 s, and kept
            // the database of a node that had stopped open for as long.)
            if self.stop.load(Ordering::Acquire) {
                return Err(last_err.unwrap_or_else(|| io_err("the node stops")));
            }
            // A hinted leader outside the members is one on its way out of
            // the group: it leads until the change commits.
            let target = std::mem::replace(&mut follow, true)
                .then(|| self.leader_hint(db, group))
                .flatten()
                .filter(|t| members.contains(t) || self.node_name(*t).is_some())
                .unwrap_or_else(|| {
                    rotate += 1;
                    // (None of the members leads it, each asked: a node the
                    // catalog has taken the group from may, until the
                    // group's members are changed, and with one replica none
                    // of the new ones knows of it.)
                    let others = if rotate > members.len() { self.other_nodes(&members) } else { Vec::new() };
                    let at = rotate % (members.len() + others.len());
                    members.get(at).copied().unwrap_or_else(|| others[at - members.len()])
                });
            let reply = if target == self.me() {
                match self.raft(db, group) {
                    Some(_) => serve::answer(self, local(), self.me()),
                    None => Ok(Msg::NotLeader { leader: None }),
                }
            } else {
                match self.peer(target) {
                    Some(_) => {
                        let wait = each.map_or(Wait::Leading(db, group, target), Wait::For);
                        self.call(target, remote, idempotent, wait)
                    }
                    None => Ok(Msg::NotLeader { leader: None }),
                }
            };
            let outcome = reply.and_then(|m| match m {
                Msg::NotLeader { leader } => Ok(Routed::NotLeader(leader)),
                m => {
                    let kind = m.kind();
                    decode(m).map(Routed::Done).ok_or_else(|| io_err(format!("unexpected reply {kind}")))
                }
            });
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
                            follow = false;
                            std::thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
                // A write that was sent and not answered is not sent again:
                // the node may have applied it (an increment would count
                // twice, and a value written again could replace one
                // written and acknowledged since).
                Err(Error::Cluster { sent: true, message }) if !idempotent => {
                    self.hints.lock().remove(&(db.to_string(), group));
                    return Err(io_err(format!(
                        "the change was sent to the leader of {} and not confirmed ({message}); whether it was applied is not known",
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
        holder: &saltydb_core::Holder,
    ) -> Result<Msg> {
        let raft = match self.leading(db.name(), group) {
            Ok(raft) => raft,
            Err(leader) => return Ok(Msg::NotLeader { leader }),
        };
        // (`accepted`: the cubes count the write as on its way until this
        // returns, with the write applied here or refused; one that was not
        // confirmed in time, until it is resolved: see
        // `count_until_resolved`.)
        let late = raft.clone();
        // (An error until here is one of a write that was not proposed: also
        // where it says that another node, asked for a cell a rule reads, did
        // not answer.)
        let (ops, shard, accepted, lead) = match group {
            None => {
                self.log_is_past(db.name(), None, db.applied_lsn(None), CATALOG_ASK)?;
                (db.prepare_catalog(ops).map_err(unsent)?, None, None, None)
            }
            // (Made in the lead it is checked in or not at all: a write waits
            // here for the cube's owner, and this node may lose the lead
            // meanwhile and win it again, with what other leaders took and
            // where they moved the cube not known here yet.)
            Some(shard) => {
                let Some(lead) = self.settle_shard(db.name(), shard, CATALOG_ASK)? else {
                    return Ok(Msg::NotLeader { leader: self.raft_leader(&raft) });
                };
                let (w, accepted) = db.prepare_shard(shard, &ops, holder).map_err(unsent)?;
                (ops, Some(w), Some(accepted), Some(lead))
            }
        };
        let change = Change { timestamp_us: now_us(), ops, shard, user: saltydb_core::audit::acting() };
        // Without a quorum a write would wait forever: give up after a while.
        let _waiting = saltydb_core::cancel::waiting_for(|| {
            format!("a majority of {} to take the change", group_name(db.name(), group))
        });
        let proposed = match group {
            // Cell writes of a shard go through the group's proposer, which
            // puts those waiting together into one entry.
            Some(shard) if Database::batchable(&change.ops) => {
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                let mut waiting = ((raft, lead), change, tx);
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
            _ => self.run(propose((raft, lead), Cmd::Write(change)))?,
        };
        match proposed {
            Proposed::Reply(reply) => match reply.error {
                Some(e) => Err(e),
                None => Ok(Msg::Executed(RemoteExecuted { lsn: reply.lsn, catalog_lsn: db.last_lsn() })),
            },
            Proposed::NotLeader(leader) => Ok(Msg::NotLeader { leader }),
            // Not known to have failed: the entry is in the leader's log
            // and is committed if a majority takes it later (or, discarded,
            // by the next leader). Said so, and as the cluster's state, not
            // as a failure (robustness X5: told "did not reach a quorum", a
            // client sent an increment again).
            unknown @ (Proposed::TimedOut | Proposed::Discarded) => {
                if let Some(accepted) = accepted {
                    Self::count_until_resolved(late, accepted);
                }
                let what = match unknown {
                    Proposed::TimedOut => format!(
                        "did not confirm the change within {}s (are enough replicas running?)",
                        WRITE_TIMEOUT.as_secs()
                    ),
                    _ => "changed its leader with the change in the old leader's log".to_string(),
                };
                Err(Error::Cluster {
                    sent: true,
                    message: format!(
                        "{} {what}. Whether it was made is not known: it may still be. Read it back before sending it again.{}",
                        group_name(db.name(), group),
                        self.where_one_of_two_is_lost(db.name(), group)
                    ),
                })
            }
            Proposed::Failed(why) => Err(io_err(format!("consensus write failed: {why}"))),
            Proposed::TooLarge(why) => Err(Error::invalid(why)),
        }
    }

    /// Grants ownership of a cube to a transaction on another node, if this
    /// node leads the cube's shard.
    fn lock_local(&self, db: &Arc<Database>, cube: &str, holder: u64, wait: Duration, lease: Duration) -> Result<Msg> {
        let model = db.model();
        let c = model.cube(cube)?;
        if let Err(leader) = self.leading(db.name(), Some(c.shard())) {
            return Ok(Msg::NotLeader { leader });
        }
        self.settle_shard(db.name(), c.shard(), CATALOG_ASK)?;
        db.own_cube(c, holder, wait, Some(lease))?;
        Ok(Msg::Locked { lsn: db.applied_lsn(Some(c.shard())) })
    }

    /// Whether every member of a shard group has applied its log to `index`.
    /// The leader knows how far each follower's log has got, not how much of
    /// it the follower has applied: each is asked. (Taken for applied, a
    /// cube move deleted the copy a follower had yet to adopt, and its cube
    /// stayed empty.)
    fn applied_everywhere_local(&self, database: &str, shard: u32, index: u64) -> Result<Msg> {
        let raft = match self.leading(database, Some(shard)) {
            Ok(raft) => raft,
            Err(leader) => return Ok(Msg::NotLeader { leader }),
        };
        let others: Vec<NodeId> = self.members(Some(shard)).into_iter().filter(|n| *n != self.me()).collect();
        let logged = {
            let m = raft.metrics();
            let m = m.borrow_watched();
            m.replication
                .as_ref()
                .is_some_and(|r| others.iter().all(|n| r.get(n).copied().flatten().is_some_and(|l| l.index >= index)))
        };
        let applied = |n: &NodeId| -> bool {
            let msg = Msg::AppliedHere { db: database.into(), shard, index };
            matches!(self.call(*n, &msg, true, Wait::For(CATALOG_ASK)), Ok(Msg::Applied(true)))
        };
        if !logged || !self.applied_here(database, shard, index) {
            return Ok(Msg::Applied(false));
        }
        // The followers are asked at the same time: each answer is a round
        // trip of its own. (In turn, the answer took as long as all of them
        // together.)
        let everywhere = saltydb_core::par::together(others, |n| applied(&n)).into_iter().all(|a| a.unwrap_or(false));
        Ok(Msg::Applied(everywhere))
    }

    /// Whether this node's member of a shard group has applied its log to
    /// `index`.
    fn applied_here(&self, database: &str, shard: u32, index: u64) -> bool {
        let Some(raft) = self.raft(database, Some(shard)) else { return false };
        let m = raft.metrics();
        let applied = m.borrow_watched().last_applied;
        applied.is_some_and(|l| l.index >= index)
    }

    fn renew_local(&self, db: &Arc<Database>, cube: &str, shard: u32, holder: u64, lease: Duration) -> Result<Msg> {
        if let Err(leader) = self.leading(db.name(), Some(shard)) {
            return Ok(Msg::NotLeader { leader });
        }
        let model = db.model();
        let c = model.cube(cube)?;
        // (Moved, as the leader of the shard it left has it: its writers
        // find it on its new shard.)
        if c.shard() != shard {
            return Ok(Msg::Applied(false));
        }
        self.settle_shard(db.name(), shard, CATALOG_ASK)?;
        db.renew_cube(c, holder, lease)?;
        Ok(Msg::Applied(true))
    }

    fn transfer_local(
        &self,
        db: &Arc<Database>,
        cube: &str,
        shard: u32,
        (from, to): (u64, u64),
        lease: Duration,
    ) -> Result<Msg> {
        if let Err(leader) = self.leading(db.name(), Some(shard)) {
            return Ok(Msg::NotLeader { leader });
        }
        let model = db.model();
        let c = model.cube(cube)?;
        if c.shard() != shard {
            return Err(Error::invalid(format!("cube '{cube}' is on another shard")));
        }
        self.settle_shard(db.name(), shard, CATALOG_ASK)?;
        db.transfer_cube(c, from, to, lease)?;
        Ok(Msg::Ok)
    }

    /// Counts a write that was not confirmed in time as on its way to its
    /// cubes until it is applied here or cannot be any more: this node's
    /// member of the group has applied its log up to where it ended when
    /// the wait was given up, or leads the group no longer. (It was let go
    /// of at once: an entry still in the log is applied if a majority takes
    /// it later, into a cube a move had begun to copy meanwhile.)
    fn count_until_resolved(raft: Raft, accepted: saltydb_core::WritesAccepted) {
        let upto = raft.metrics().borrow_watched().last_log_index.unwrap_or(0);
        let started = std::thread::Builder::new().name("saltydb-late-write".into()).spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(600);
            loop {
                let (applied, leads) = {
                    let m = raft.metrics();
                    let m = m.borrow_watched();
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

    fn unlock_local(&self, db: &Arc<Database>, cube: &str, holder: u64) -> Result<Msg> {
        let model = db.model();
        let c = model.cube(cube)?;
        if let Err(leader) = self.leading(db.name(), Some(c.shard())) {
            return Ok(Msg::NotLeader { leader });
        }
        // What the shard's leaders before this one granted is taken up
        // first, as before a grant: an ownership given up here before that
        // was taken up afterwards, from the node that had granted it, and
        // held for the rest of its lease (every writer of the cube waited
        // for a transaction that had ended).
        let _ = self.settle_shard(db.name(), c.shard(), CATALOG_ASK);
        db.release_cube(c, holder);
        Ok(Msg::Ok)
    }

    /// The databases served (`None`: not yet, or no more).
    fn serving(&self) -> Option<Arc<Registry>> {
        self.registry.get().and_then(Weak::upgrade)
    }

    fn database(&self, name: &str) -> Result<Arc<Database>> {
        // (A node that stops has none any more: said as what it is, and not
        // to one whose run would go on without what it asked for.)
        let registry = self.serving().ok_or_else(|| unsent(io_err("the node stops")))?;
        registry.get(name).cloned().ok_or_else(|| Error::not_found("Database", name))
    }

    /// The catalog position this node has reached, sent along with what it
    /// asks of another node: a cube made a moment ago is known here before
    /// the node its shard is led by has applied the change, and that node
    /// answered "not found" to the first write of the cube (one run in ten
    /// of a test that makes cubes and writes to them at once).
    fn catalog_seen(&self, database: &str) -> u64 {
        self.database(database).map_or(0, |db| db.last_lsn())
    }

    /// Waits for this node's catalog to come as far as its leader's (a
    /// moment at most): a node that does not know what a request names may
    /// be the moment behind that the change takes to reach it. Where no
    /// leader is known, or it cannot be asked (a node just started), as far
    /// as any of the other nodes. An error where it did not get there in
    /// time: what this node holds is known to be of the past. (Without one it
    /// may be all the same: see `catalog_committed`.)
    pub fn catch_up_catalog(&self, db: &Database) -> Result<()> {
        let ask = |id: NodeId| -> Option<u64> {
            let msg = Msg::CatalogPosition { db: db.name().to_string() };
            match self.call(id, &msg, true, Wait::For(CATALOG_ASK)) {
                Ok(Msg::CatalogAt(at)) => Some(at),
                _ => None,
            }
        };
        let leader = self.leader_hint(db.name(), None);
        if leader == Some(self.me()) {
            // (The leader itself may be behind: another node applied what
            // this one committed before this one did.)
            db.await_catalog_for(self.catalog_reached(db), CATALOG_ASK)
        } else {
            let others = || self.members(None).into_iter().filter(|id| *id != self.me() && Some(*id) != leader);
            let furthest = leader.and_then(ask).or_else(|| others().filter_map(ask).max());
            db.await_catalog_for(furthest.unwrap_or(0), CATALOG_ASK)
        }
    }

    /// How far the catalog was committed when this was asked, as its leader: one
    /// a majority acknowledges, so that no other was elected and committed more.
    /// (A leader cut off from the others goes on naming itself; any other node
    /// may be as far behind as the one that asks.)
    fn catalog_committed(&self, database: &str) -> Result<Msg> {
        Ok(match self.leading(database, None) {
            Ok(raft) if self.leads_now(&raft, database, None) => {
                Msg::CatalogAt(self.catalog_reached(&*self.database(database)?))
            }
            Ok(_) => Msg::NotLeader { leader: None },
            Err(leader) => Msg::NotLeader { leader },
        })
    }

    /// How far the catalog has got as this node knows: where it leads the
    /// catalog's group, the last entry committed, which another node may
    /// have applied before this one did; else the last one here. (A leader
    /// that has committed nothing in its term does not know yet how far the
    /// one before it got: the last entry of its log is as far at least.)
    fn catalog_reached(&self, db: &Database) -> u64 {
        let committed = self.raft(db.name(), None).filter(|raft| self.is_leader(raft)).and_then(|raft| {
            let m = raft.metrics();
            let m = m.borrow_watched();
            let own = m.local_committed.filter(|at| at.leader_id.term == m.current_term);
            own.map(|at| at.index).or(m.last_log_index)
        });
        db.last_lsn().max(committed.unwrap_or(0))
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
        sandbox: Option<SandboxAt>,
        session_subsets: crate::session_subsets::Entries,
    ) -> Result<CellsetResult> {
        let catalog = self.catalog_seen(db);
        let msg = || Msg::ExecuteMdx {
            db: db.into(),
            mdx: text.into(),
            strict_names: opts.strict_names,
            cell_flags: opts.cell_flags,
            identity: Some((identity.user.clone(), identity.groups.clone(), identity.admin)),
            sandbox: sandbox.clone(),
            session_subsets: session_subsets.clone(),
            catalog,
        };
        let wire = self.route(db, Some(shard), true, &msg(), msg, |m| match m {
            Msg::Cellset(w) => Some(Ok(*w)),
            // (Not asked again: that may last for as long as a node takes to
            // be added.)
            Msg::NotServed(why) => Some(Err(io_err(why))),
            _ => None,
        })??;
        self.saw_positions(db, &wire.positions);
        wire.into_result(model)
    }

    /// The node stops: a group whose runtime waits for entries to be
    /// acknowledged after a snapshot install that cannot end now would not
    /// stop, so they are refused first (`LogStore::stop`).
    fn stop_logs(&self) {
        for (_, log) in self.logs.lock().drain() {
            log.stop();
        }
    }

    /// Takes the groups that run here, to be shut down (under `starting`).
    fn take_groups(&self) -> Vec<Raft> {
        self.stop_logs();
        self.groups.write().drain().map(|(_, (r, _))| r).collect()
    }

    /// Shuts every group here down, and none is started again: this node was
    /// declared lost (see `lineage`).
    fn end_groups(&self) {
        let rafts = {
            let _starting = self.starting.lock();
            self.take_groups()
        };
        for r in rafts {
            let _ = self.run(async move { r.shutdown().await });
        }
    }

    pub fn stop(&self) {
        if self.stop.swap(true, Ordering::AcqRel) {
            return;
        }
        let rafts: Vec<Raft> = {
            // (A group being started is done first; none is started after.)
            let _starting = self.starting.lock();
            self.take_groups()
        };
        for r in rafts {
            let _ = self.run(async move { r.shutdown().await });
        }
        // What the other nodes still wait for here is not coming: they are
        // told at once, as when the process ends.
        self.peer_threads.close();
        for (_, s) in self.served.lock().1.drain() {
            let _ = s.shutdown(std::net::Shutdown::Both);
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

impl Cluster {
    /// This node's member of a group, where it leads the group (`Err`: it
    /// does not, and the leader it knows of).
    fn leading(&self, db: &str, group: Group) -> std::result::Result<Raft, Option<NodeId>> {
        let Some(raft) = self.raft(db, group) else { return Err(None) };
        if !self.is_leader(&raft) {
            return Err(self.raft_leader(&raft));
        }
        Ok(raft)
    }

    /// Whether a majority has acknowledged this node as a group's leader
    /// recently, and it has applied what was committed before it led (see
    /// `serves_reads`); waited for briefly.
    fn leads_now(&self, raft: &Raft, database: &str, group: Group) -> bool {
        self.leads_by(raft, database, group, Instant::now() + LEASE_WAIT)
    }

    /// `leads_now`, waited for until `deadline`.
    fn leads_by(&self, raft: &Raft, database: &str, group: Group, deadline: Instant) -> bool {
        let _waiting = saltydb_core::cancel::waiting_for(|| {
            format!("a majority of {} to acknowledge this leader", group_name(database, group))
        });
        loop {
            // (And one just elected may not have applied what was committed
            // before it: it has once it applied an entry of its own term,
            // the first it logs.)
            let (leads, acknowledged, caught_up) = {
                let m = raft.metrics();
                let m = m.borrow_watched();
                (
                    m.current_leader == Some(self.me()) && m.state == openraft::ServerState::Leader,
                    acknowledged_for(&m, self.me()),
                    m.last_applied.is_some_and(|at| at.leader_id.term == m.current_term),
                )
            };
            if !leads {
                return false;
            }
            let lease = Duration::from_millis(
                self.config.election_timeout_ms * 2 * LEADER_LEASE_SHARE.0 / LEADER_LEASE_SHARE.1,
            );
            if caught_up && acknowledged.is_some_and(|age| age <= lease) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The answer to a read of a shard this node does not serve reads of.
    fn not_led(&self, db: &str, shard: u32) -> Msg {
        Msg::NotLeader { leader: self.leader_hint(db, Some(shard)) }
    }
}

/// Whether a group's member has applied the members it has.
fn members_applied(m: &openraft::RaftMetrics<TypeConfig>) -> bool {
    let config = &m.membership_config;
    config.log_id().is_some() && *config.log_id() <= m.last_applied
}

/// The answer `Ok` (see `Cluster::route`).
fn ok(m: Msg) -> Option<()> {
    match m {
        Msg::Ok => Some(()),
        _ => None,
    }
}

/// The answer `Applied` (see `Cluster::route`).
fn applied(m: Msg) -> Option<bool> {
    match m {
        Msg::Applied(b) => Some(b),
        _ => None,
    }
}

/// Sends a query's result from one end of a connection between nodes to
/// the other, as a node answers another's query (tests: what the two ends
/// hold meanwhile).
#[cfg(feature = "test-support")]
pub fn send_cellset(result: CellsetResult, model: &Model) -> Result<CellsetResult> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(io_err)?;
    let at = listener.local_addr().map_err(io_err)?;
    let sender = std::thread::spawn(move || -> Result<()> {
        let (s, _) = listener.accept().map_err(io_err)?;
        let msg = Msg::Cellset(Box::new(WireCellset::from(result)));
        write_msg(&mut Wire::Plain(s), &msg)
    });
    let mut s = Wire::Plain(TcpStream::connect(at).map_err(io_err)?);
    let reply = read_reply(&mut s, || None);
    sender.join().map_err(|_| io_err("the sender failed"))??;
    match reply? {
        Msg::Cellset(w) => (*w).into_result(model),
        other => Err(io_err(format!("unexpected reply {}", other.kind()))),
    }
}

#[cfg(test)]
mod adding_tests;
#[cfg(test)]
mod alone_tests;
#[cfg(test)]
mod copies_tests;
#[cfg(test)]
mod election_tests;
#[cfg(test)]
mod founding_tests;
#[cfg(test)]
mod holds_tests;
#[cfg(test)]
mod lost_back_tests;
#[cfg(test)]
mod lost_late_tests;
#[cfg(test)]
mod lost_moves_tests;
#[cfg(test)]
mod lost_refused_tests;
#[cfg(test)]
mod lost_tests;
#[cfg(test)]
mod measure;
#[cfg(test)]
mod measure_nodes;
#[cfg(test)]
mod members_tests;
#[cfg(test)]
mod number_tests;
#[cfg(test)]
mod runs_tests;
#[cfg(test)]
mod settling_tests;
#[cfg(test)]
mod tests;
