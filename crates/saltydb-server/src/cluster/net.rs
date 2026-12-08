//! The consensus network: Raft messages sent to a peer.

use super::*;

pub struct NetFactory {
    pub(super) cluster: Weak<Cluster>,
    pub(super) db: String,
    pub(super) group: Group,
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

pub(super) type RpcErr<E = RaftError<NodeId>> = RPCError<NodeId, BasicNode, E>;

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
