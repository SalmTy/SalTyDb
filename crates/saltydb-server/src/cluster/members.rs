//! The cluster's nodes as they come and go: the membership the catalog records, the consensus groups brought to it, the nodes on their way out, and the members of groups this node left.

use super::*;

/// How long the other nodes are asked for the nodes they know (see
/// `Cluster::learn_of`).
const NODES_ASK: Duration = Duration::from_secs(1);

/// How long a node that does not answer is asked again before a change of the
/// nodes is refused for it: one that was started a moment ago is taken to be
/// down for a second.
const ANSWER_WAIT: Duration = Duration::from_secs(4);

/// The last number a node can have: a transaction's id has room for no
/// higher one.
const LAST_NUMBER: NodeId = 65_535;

/// Where a change of the nodes stands before it goes on (see
/// `Cluster::hold_adding`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "test-support"), allow(dead_code))]
pub enum AddStep {
    /// Before a number is reserved.
    Reserve,
    /// Before the node is told its number.
    Push,
    /// Before the cluster is recorded with the node.
    Record,
    /// Before a group led here changes its voters, the new ones caught up.
    Voters,
}

/// A membership with a node more, which takes over its share of the shards.
pub(super) fn with_node(m: &ClusterMembership, node: MemberNode, config: &ClusterConfig) -> ClusterMembership {
    let mut m = raised(m);
    let id = node.id;
    m.nodes.push(node);
    let want = config.replica_count().min(m.nodes.len());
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
    m
}

/// A membership without one of its nodes, whose shards get another replica.
pub(super) fn without_node(m: &ClusterMembership, id: NodeId) -> ClusterMembership {
    let mut m = raised(m);
    m.nodes.retain(|n| n.id != id);
    for s in m.shards.iter_mut().filter(|s| s.contains(&id)) {
        s.retain(|n| *n != id);
        // (The lowest id of the nodes that do not hold the shard.)
        s.extend(m.nodes.iter().filter(|n| !s.contains(&n.id)).map(|n| n.id).min());
    }
    m
}

/// A membership as the change after it begins: with a higher counter.
pub(super) fn raised(m: &ClusterMembership) -> ClusterMembership {
    ClusterMembership { next: m.next + 1, ..m.clone() }
}

/// Of nodes that lack a database, one for which the change from `m` to
/// `new` cannot be made in it, with the group that keeps it from that: a
/// majority of the group's members would lack the database, or such a node is
/// to take the group over and never catches up. (None where one of them is
/// removed: every group has at least as many members with the database after
/// as before, and nothing but that mends those that have a majority without
/// it.)
pub(super) fn kept_by(lacking: &[NodeId], m: &ClusterMembership, new: &ClusterMembership) -> Option<(NodeId, Group)> {
    if lacking.iter().any(|id| m.node(*id).is_some() && new.node(*id).is_none()) {
        return None;
    }
    let catalog: Vec<NodeId> = new.nodes.iter().map(|n| n.id).collect();
    let shards = new.shards.iter().enumerate().map(|(s, on)| (Some(s as u32), on));
    std::iter::once((None, &catalog)).chain(shards).find_map(|(group, on)| {
        let without: Vec<NodeId> = on.iter().copied().filter(|id| lacking.contains(id)).collect();
        let had = |id: &NodeId| group.is_none_or(|s| m.shards.get(s as usize).is_some_and(|on| on.contains(id)));
        let short = (on.len() - without.len()) * 2 <= on.len();
        let kept = if short { without.first() } else { without.iter().find(|id| !had(id)) };
        kept.map(|id| (*id, group))
    })
}

/// Of nodes that do not answer, one for which a group that has a majority of
/// its members now would have none once the nodes change from `m` to `new`,
/// and that group. (None where one of them is removed, as in `kept_by`, nor
/// for a group that stands still already.)
pub(super) fn stopped_by(away: &[NodeId], m: &ClusterMembership, new: &ClusterMembership) -> Option<(NodeId, Group)> {
    if away.iter().any(|id| m.node(*id).is_some() && new.node(*id).is_none()) {
        return None;
    }
    let all = |m: &ClusterMembership| m.nodes.iter().map(|n| n.id).collect::<Vec<_>>();
    let short = |on: &[NodeId]| on.iter().filter(|id| !away.contains(id)).count() * 2 <= on.len();
    let shards = m.shards.iter().zip(&new.shards).enumerate();
    let groups = shards.map(|(s, (was, on))| (Some(s as u32), was.clone(), on.clone()));
    std::iter::once((None, all(m), all(new))).chain(groups).find_map(|(group, was, on)| {
        let first = on.iter().find(|id| away.contains(id))?;
        (short(&on) && !short(&was)).then_some((*first, group))
    })
}

/// What another member of the cluster says as it is asked for its databases
/// (see `Cluster::ask_members`).
pub(super) enum Says {
    /// Nothing: it may be down, and have all of them, or not start any more
    /// (see `stopped_by`).
    Nothing,
    Has(NumberTold),
    /// It runs, and does not let this node in.
    Refuses(String),
}

/// The other nodes of a membership, and what each says.
type MembersSay = Vec<(MemberNode, Says)>;

impl Says {
    /// Why node `n` of cluster `cluster`, which says this, has no place for a
    /// database's groups, if it has none, and what is to be done.
    fn lacks(&self, n: &MemberNode, cluster: u64, db: &str) -> Option<(String, &'static str)> {
        const AGAIN: &str = "Remove that node first (RemoveNode), empty all its data folders, start it and add it again (AddNode). Where that is refused for another node, add one more node before; where it is refused because a group has lost one of its two copies: DeclareNodeLost";
        let (node, has) = (&n.name, |of: &[String]| of.iter().any(|name| name.eq_ignore_ascii_case(db)));
        match self {
            Says::Nothing => None,
            Says::Refuses(why) => Some((why.clone(), "Send the request again in a moment, or to another node")),
            Says::Has(told) if told.held != (Numbered { cluster, number: n.id }) => {
                Some((format!("node {node} runs without the data folders it is number {} of the cluster by, that of database '{db}' among them", n.id), AGAIN))
            }
            Says::Has(told) if has(&told.founded) || has(&told.given) => None,
            Says::Has(told) if has(&told.without) => {
                Some((format!("node {node} has lost the data folder of database '{db}'"), AGAIN))
            }
            Says::Has(_) => Some((
                format!("node {node} runs without database '{db}'"),
                "Put the database back into its configuration and start it again, or remove that node first (RemoveNode)",
            )),
        }
    }
}

/// The recorded membership with the highest counter in these databases'
/// catalogs, of equals the first database's by name (`None`: no change was
/// ever recorded).
pub(super) fn newest(mut databases: Vec<Arc<Database>>) -> Option<ClusterMembership> {
    databases.sort_by(|a, b| b.name().cmp(a.name()));
    databases.iter().filter_map(|db| db.model().cluster.clone()).max_by_key(|m| m.next)
}

/// Whether a change of a group's members is refused for now: one before it
/// is still committing, or the leader was just elected and its first entry
/// has yet to commit.
fn comes_too_soon(e: &RaftError<TypeConfig, ClientWriteError<TypeConfig>>) -> bool {
    use openraft::errors::ChangeMembershipError::{InProgress, UncommittedLeaderLog};
    matches!(e, RaftError::APIError(ClientWriteError::ChangeMembershipError(InProgress(_) | UncommittedLeaderLog(_))))
}

/// Whether a group's members were changed since they were looked at.
fn is_overtaken(e: &RaftError<TypeConfig, ClientWriteError<TypeConfig>>) -> bool {
    matches!(e, RaftError::APIError(ClientWriteError::PreconditionFailed(_)))
}

impl Cluster {
    /// Takes a membership the catalog applied: new peers become reachable,
    /// each database keeps the shards placed here, and the groups of shards
    /// newly placed here start (they are filled by their leaders).
    ///
    /// One of before the one known is passed over. (A node that joins reads
    /// in the catalog's log what the cluster was before it was given its
    /// number, and is in none of it.)
    pub(super) fn apply_membership(&self, m: &ClusterMembership) {
        {
            let mut known = self.membership.write();
            if m.next < known.next {
                return;
            }
            known.clone_from(m);
        }
        self.names.write().extend(m.nodes.iter().map(|n| (n.id, n.name.clone())));
        self.gone.write().retain(|id| m.node(*id).is_none());
        self.learn_the_lost();
        {
            let mut peers = self.peers.write();
            for n in m.nodes.iter().filter(|n| n.id != self.me()) {
                let new = peers.get(&n.id).is_none_or(|p| p.address != n.address || p.name != n.name);
                if new && !self.is_lost(n.id) {
                    peers.insert(n.id, self.peer_at(n));
                }
            }
        }
        let local: BTreeSet<u32> = m.shards_of(self.me()).into_iter().collect();
        let (registry, this) = (self.serving(), self.this.upgrade());
        if let (Some(registry), Some(this)) = (registry, this) {
            for db in registry.databases() {
                self.place_shards(db, m);
                if !self.has_place(db.name()) {
                    continue;
                }
                for s in &local {
                    if self.raft(db.name(), Some(*s)).is_none() {
                        if let Err(e) = start_group(&this, db, Some(*s), None) {
                            tracing::warn!(shard = s, error = %e, "cannot start shard group");
                        }
                    }
                }
            }
        }
        // The groups of shards placed elsewhere now: shut down once each
        // has committed the change (asked again by the group as it applies
        // the change, whichever comes last).
        // And the catalog's, on a node removed from the cluster.
        let removed = !m.nodes.iter().any(|n| n.id == self.me());
        if removed && self.held() != NO_NUMBER {
            self.taken_out();
        }
        let gone: Vec<(String, Group)> =
            self.groups.read().keys().filter(|(_, g)| g.map_or(removed, |s| !local.contains(&s))).cloned().collect();
        for (db, group) in gone {
            self.retire_later(&db, group);
        }
        self.keep_known();
        self.see_off();
    }

    /// Adds a node to the cluster: it joins the catalog group and takes
    /// over replicas of shards until the nodes hold about as many each, and
    /// fills shards below the replica count. The node must be running at
    /// `address`, with empty data folders and a configuration naming this
    /// cluster's nodes, and is given its number first. Asked for
    /// again after it failed halfway, the change is finished; asked for a
    /// node that is one of the cluster's at another address, that is the
    /// node's from then on.
    pub fn add_node(&self, name: &str, address: &str) -> Result<()> {
        // (As at the start: no node on another machine without TLS, unless
        // `Cluster.AllowUnencrypted` asked for it.)
        if !self.config.may_speak_to(address) {
            return Err(Error::invalid(format!(
                "the address '{address}' is reached from other machines and the cluster has no Cluster.Tls: what the nodes send each other would be readable on the way (give every node Cluster.Tls, or set Cluster.AllowUnencrypted on every node)"
            )));
        }
        let _one = self.reshaping.lock();
        loop {
            let m = self.recorded()?;
            let says = self.ask_members(&m);
            self.refuse_in_part(&m, &says)?;
            self.refuse_while_a_lost_one_counts(&m)?;
            let done = match m.nodes.iter().find(|n| n.name == name) {
                Some(there) => self.add_member(&m, &says, there, address)?,
                None => self.add_new(&m, &says, name, address)?,
            };
            // (Else changed through another node since it was read: begun
            // again on what it is.)
            if done {
                return Ok(());
            }
        }
    }

    /// Adds a node that is none of the recorded membership's: `false` where
    /// that was changed meanwhile.
    ///
    /// Its number is reserved before the node is told it: a number is told
    /// to one node, once, as the catalog takes one change with a counter
    /// only. (Told first, a node cut off from the others gave out a number
    /// they had given to a node added, removed and emptied since: a member
    /// that had missed the removal got that number's vote for the second
    /// time, and led without what they had committed.)
    fn add_new(&self, m: &ClusterMembership, says: &MembersSay, name: &str, address: &str) -> Result<bool> {
        let node = MemberNode { id: m.next, name: name.into(), address: address.into() };
        if node.id > LAST_NUMBER {
            return Err(Error::invalid(format!(
                "no node is added: the cluster has given out its numbers, {LAST_NUMBER} in all"
            )));
        }
        // (Asked first: no number is spent on a node that is not there, or
        // has one for good, however often it is tried.)
        let told = self.number_at(&node)?;
        if let Some(number) = told.used {
            self.refuse_a_member(m, &told, address)?;
            // (Emptied now, it may take the only copy of a shard with it.)
            let of_this = told.held.cluster == m.cluster;
            if let Some(gone) = self.leaving().iter().find(|n| n.id == number && (of_this || n.name == name)) {
                let name = &gone.name;
                return Err(Error::invalid(format!(
                    "node '{name}' is on its way out of the cluster, and may hold what no other node has: finish its removal first (RemoveNode), then empty all its data folders, start it and add it again"
                )));
            }
            return Err(Error::invalid(format!(
                "what runs at {address} is number {number} of a cluster already: a folder has one number for good. Stop it, empty all its data folders, start it and add it again"
            )));
        }
        self.refuse_without_majority(says, m, &with_node(m, node.clone(), &self.config))?;
        self.stand_at(AddStep::Reserve);
        let Some(reserved) = self.reserve(m)? else { return Ok(false) };
        self.stand_at(AddStep::Push);
        let joined = with_node(&reserved, node.clone(), &self.config);
        self.give_number(&node, &joined)?;
        self.stand_at(AddStep::Record);
        if self.record(&joined)?.is_none() {
            return Ok(false);
        }
        self.change_groups(&joined).map(|_| true)
    }

    /// Refuses the address of a node that is one of the cluster's: it runs,
    /// with what it holds of the cluster, and its folders are nothing to
    /// empty (as is asked where a node that is no member has a number).
    fn refuse_a_member(&self, m: &ClusterMembership, told: &NumberTold, address: &str) -> Result<()> {
        match m.node(told.held.number).filter(|_| told.held.cluster == m.cluster) {
            Some(there) => Err(Error::invalid(format!(
                "what runs at {address} is node '{}', a member of the cluster: give the address of the node to be added. Nothing is wrong with that one, and its data folders are to be left as they are",
                there.name
            ))),
            None => Ok(()),
        }
    }

    /// Finishes the adding of a node that is one of the recorded membership's
    /// already, and records its address where it has another: `false` as
    /// `add_new` has it. Never gives it a number: what runs there without the
    /// one it is known by has lost what it voted under that.
    fn add_member(&self, m: &ClusterMembership, says: &MembersSay, there: &MemberNode, address: &str) -> Result<bool> {
        let at = MemberNode { address: address.into(), ..there.clone() };
        let told = self.number_at(&at)?;
        let lacks = |db: &Arc<Database>| told.without.iter().any(|w| w.eq_ignore_ascii_case(db.name()));
        let known = Numbered { cluster: m.cluster, number: there.id };
        if told.held != known {
            self.refuse_a_member(m, &told, address)?;
        }
        if told.held != known || self.databases()?.iter().any(lacks) {
            return Err(Error::invalid(format!(
                "node '{}' is number {} of the cluster, and what runs at {address} does not hold it: remove the node (RemoveNode), empty all its data folders, start it and add it again (AddNode). {}",
                there.name, there.id, lost::LOST_ONE
            )));
        }
        self.refuse_without_majority(says, m, m)?;
        let mut m = m.clone();
        if there.address != address {
            m = raised(&m);
            m.nodes.iter_mut().filter(|n| n.id == at.id).for_each(|n| n.address.clone_from(&at.address));
            if self.record(&m)?.is_none() {
                return Ok(false);
            }
        }
        self.settle(&m).map(|_| true)
    }

    /// What the node at an address says of its number.
    fn number_at(&self, node: &MemberNode) -> Result<NumberTold> {
        let peer = Peer::new(&MemberNode { id: 0, ..node.clone() }, None);
        match self.ask_whoever(&peer, &Msg::Number) {
            Err(e) if peer.barred.load(Ordering::Acquire) => Err(Error::invalid(text_of(&e))),
            Ok(Msg::NumberIs(told)) => Ok(told),
            // (A node that is new knows those of its own list only.)
            Err(Error::Config(why)) => Err(Error::invalid(format!(
                "{why}. Send the request to a node that is in its list, or name this one there and start it again"
            ))),
            Err(e) => Err(e),
            Ok(other) => Err(io_err(format!("unexpected reply {}", other.kind()))),
        }
    }

    /// Gives a node that is to be added its number in every database the
    /// cluster has, with the membership it will be one of.
    pub fn give_number(&self, node: &MemberNode, m: &ClusterMembership) -> Result<()> {
        let databases = self.databases()?.iter().map(|db| db.name().to_string()).collect();
        let take = Msg::TakeNumber { databases, number: node.id, membership: m.clone(), founding: false };
        self.ask_unnumbered(node, &take).map(drop)
    }

    /// Removes a node from the cluster: the shards it held get another
    /// replica first, then it leaves every group. Its process can stop once
    /// this returns. Asked for again after it failed halfway, the removal is
    /// finished: the catalog no longer has the node, and groups may count it
    /// still.
    pub fn remove_node(&self, name: &str) -> Result<()> {
        let _one = self.reshaping.lock();
        loop {
            let m = self.recorded()?;
            let says = self.ask_members(&m);
            self.refuse_in_part(&m, &says)?;
            let Some(id) = m.id_of(name) else {
                self.refuse_without_majority(&says, &m, &m)?;
                let known = self.leaving().iter().any(|n| n.name == name) || self.learn_of(name).is_some();
                return match self.settle(&m)? && known {
                    true => Ok(()),
                    false => Err(Error::not_found("Node", name)),
                };
            };
            if m.nodes.len() < 2 {
                return Err(Error::invalid("the last node cannot leave"));
            }
            let left = without_node(&m, id);
            self.refuse_without_majority(&says, &m, &left)?;
            // (Not taken: as in `add_node`.)
            let recorded = self.record(&left).map_err(|e| match is_transport(&e) && m.nodes.len() == 2 {
                true => io_err(format!(
                    "{}. In a cluster of two no node is removed without the other. Where node {name} is gone for good, declare it lost: DeclareNodeLost",
                    text_of(&e)
                )),
                false => e,
            })?;
            if recorded.is_some() {
                return self.change_groups(&left).map(drop);
            }
        }
    }

    /// A change of the nodes comes to a step of its (tests: see `hold_adding`).
    #[cfg(feature = "test-support")]
    fn stand_at(&self, step: AddStep) {
        while *self.adding_held.lock() == Some(step) && !self.stop.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(not(feature = "test-support"))]
    fn stand_at(&self, _: AddStep) {}

    /// The members of a group as the member on node `n` last applied them
    /// (see `Msg::GroupMembers`).
    pub(super) fn members_told(&self, n: NodeId, db: &str, group: Group) -> Result<Option<(LogId, Vec<NodeId>)>> {
        if n == self.me() {
            return Ok(self.committed_members(db, group));
        }
        let msg = Msg::GroupMembers { db: db.into(), group };
        match self.call(n, &msg, true, Wait::For(CATALOG_ASK))? {
            Msg::MembersAt(v) => Ok(v),
            other => Err(io_err(format!("unexpected reply {}", other.kind()))),
        }
    }

    /// The membership the catalogs have, once this node's have caught up
    /// with their leaders (see `newest`: a change may not have reached all
    /// of them): what the next change is made to. Not on a node that has yet
    /// to get the model, nor on one the catalog does not have: what it was
    /// told as it took its number may never have been recorded. (Two nodes
    /// were given one number, one of them by a node that was not added in
    /// the end.)
    pub(super) fn recorded(&self) -> Result<ClusterMembership> {
        if self.stop.load(Ordering::Acquire) {
            return Err(io_err("the node stops"));
        }
        let databases = self.databases()?;
        if let Some(db) = self.serving().iter().flat_map(|r| r.databases()).find(|db| self.has_lost(db.name())) {
            return Err(io_err(format!(
                "the cluster's nodes are not changed through this node: {}",
                self.lost(db.name())
            )));
        }
        for db in &databases {
            if let Some(why) = self.closed(db) {
                return Err(io_err(format!("the cluster's nodes are not changed through this node: {why}")));
            }
            let _ = self.catch_up_catalog(db);
        }
        let (m, me) = (newest(databases).unwrap_or_else(|| self.membership()), &self.config.node_id);
        if m.node(self.me()).is_none_or(|n| n.name != *me) {
            return Err(io_err(format!(
                "the cluster's nodes are not changed through node {me}, which is none of them any more: send the request to another node"
            )));
        }
        Ok(m)
    }

    /// Refuses a change of the nodes through this one where another node has a
    /// database of the cluster's that this one has not: it would go on with
    /// the nodes of before, and nobody be told so. (One that does not answer
    /// may be the one to be removed, and keeps nothing from being changed.)
    fn refuse_in_part(&self, m: &ClusterMembership, says: &MembersSay) -> Result<()> {
        let here = self.databases()?;
        let has = |name: &&String| here.iter().any(|db| db.name().eq_ignore_ascii_case(name));
        let missing = says.iter().find_map(|(n, says)| match says {
            Says::Has(told) if told.held.cluster == m.cluster => {
                Some((n, told.founded.iter().find(|name| !has(name))?))
            }
            _ => None,
        });
        match missing {
            None => Ok(()),
            Some((node, db)) => Err(io_err(format!(
                "the cluster's nodes are not changed through node {}: node {} has database '{db}' of the cluster, and this node has not (yet). Send the request to a node that has every database",
                self.config.node_id, node.name
            ))),
        }
    }

    /// Refuses a change of the nodes to `new` that would leave a group of a
    /// database without a majority that has it, or with a member that never
    /// catches up, for a node that runs without the database (see
    /// `kept_by`): that node answers for its number no more. A group goes on
    /// to its new members as the change is in its leader's log, before anyone
    /// has it: it committed nothing any more, though all its data was there,
    /// and no other change of the nodes could be made in it.
    ///
    /// Nor is a group left without a majority that answers: whether a node is
    /// down for a while, or lost what it had and does not start any more, is
    /// not known from here, and the second never makes that majority whole.
    /// (That node itself is removed, whichever it is.)
    fn refuse_without_majority(&self, says: &MembersSay, m: &ClusterMembership, new: &ClusterMembership) -> Result<()> {
        self.refuse_for_one_that_lacks(says, m, new)?;
        let away = |says: &MembersSay| -> Vec<NodeId> {
            says.iter().filter(|(_, says)| matches!(says, Says::Nothing)).map(|(n, _)| n.id).collect()
        };
        let (mut silent, until) = (away(says), Instant::now() + ANSWER_WAIT);
        while let Some((id, group)) = stopped_by(&silent, m, new) {
            if Instant::now() >= until || self.stop.load(Ordering::Acquire) {
                let name = m.node(id).map_or("", |n| &n.name);
                let db = self.databases()?.first().map(|db| db.name().to_string()).unwrap_or_default();
                return Err(io_err(format!(
                    "the cluster's nodes are not changed: node {name} does not answer, and {} could not go on with the members it would get. Start that node first. If it does not start any more, or has lost a data folder, remove it first (RemoveNode)",
                    group_name(&db, group)
                )));
            }
            std::thread::sleep(Duration::from_millis(200));
            let says = self.ask_members(m);
            self.refuse_in_part(m, &says)?;
            self.refuse_for_one_that_lacks(&says, m, new)?;
            silent = away(&says);
        }
        Ok(())
    }

    /// See `refuse_without_majority`: for the nodes that say they lack a
    /// database.
    fn refuse_for_one_that_lacks(
        &self,
        says: &MembersSay,
        m: &ClusterMembership,
        new: &ClusterMembership,
    ) -> Result<()> {
        for db in self.databases()? {
            let lacking: Vec<_> =
                says.iter().filter_map(|(n, says)| Some((n.id, says.lacks(n, m.cluster, db.name())?))).collect();
            let ids: Vec<NodeId> = lacking.iter().map(|(id, _)| *id).collect();
            let Some((id, group)) = kept_by(&ids, m, new) else { continue };
            let (why, what) = lacking.into_iter().find(|(n, _)| *n == id).map(|(_, l)| l).unwrap_or_default();
            return Err(io_err(format!(
                "the cluster's nodes are not changed: {why}, and {} could not go on with the members it would get. {what}",
                group_name(db.name(), group)
            )));
        }
        Ok(())
    }

    /// Asks every other node of a membership, all at once, for its number and
    /// its databases. One that does not answer for its number is asked once
    /// more, whatever number it has: a node that runs without its data folders
    /// is told so from one that is down.
    pub(super) fn ask_members(&self, m: &ClusterMembership) -> MembersSay {
        let ask = |n: &MemberNode| -> Says {
            match self.call(n.id, &Msg::Number, true, Wait::For(CATALOG_ASK)) {
                Ok(Msg::NumberIs(told)) => return Says::Has(told),
                Err(Error::Config(why)) => return Says::Refuses(why),
                _ => {}
            }
            let listed = self.config.node(&n.name).map(|l| l.address.clone()).filter(|l| *l != n.address);
            for address in [Some(n.address.clone()), listed].into_iter().flatten() {
                let peer = Peer::new(&MemberNode { id: 0, address, ..n.clone() }, None);
                // (It was waited for a moment ago.)
                if self.is_down(n.id) {
                    peer.mark_down();
                }
                match self.ask_whoever(&peer, &Msg::Number) {
                    // (Another node may be there by now.)
                    Ok(Msg::NumberIs(told)) if told.node == n.name => return Says::Has(told),
                    Err(Error::Config(why)) => return Says::Refuses(why),
                    _ => {}
                }
            }
            Says::Nothing
        };
        let me = self.me();
        let others: Vec<&MemberNode> = m.nodes.iter().filter(|n| n.id != me).collect();
        let says = saltydb_core::par::together(others.clone(), ask).into_iter();
        others.into_iter().cloned().zip(says.map(|s| s.unwrap_or(Says::Nothing))).collect()
    }

    /// The databases the cluster is founded in, by name: two nodes that
    /// change the cluster's nodes at once go through them in one order. (One
    /// that is not founded yet has no
    /// leader, and no node could be removed for it, though it may be the one
    /// that keeps it from being founded.)
    pub(super) fn databases(&self) -> Result<Vec<Arc<Database>>> {
        let registry = self.serving().ok_or_else(|| io_err("not serving"))?;
        let mut databases: Vec<_> = registry.databases().filter(|db| self.has_place(db.name())).cloned().collect();
        databases.sort_by_key(|db| db.name().to_ascii_lowercase());
        match databases.is_empty() {
            true => Err(io_err(self.waiting())),
            false => Ok(databases),
        }
    }

    /// Reserves the number `m.next` for this node to give: the membership is
    /// recorded with a higher counter in every database (`None`: another
    /// change came first). In every one, whatever it has: another node that
    /// has one of them only reserves in that one. And proposed in every one,
    /// though it has this very membership already, which is then another
    /// node's reservation.
    pub(super) fn reserve(&self, m: &ClusterMembership) -> Result<Option<ClusterMembership>> {
        let reserved = raised(m);
        for db in self.databases()? {
            if !self.propose_nodes(&db, &reserved)? {
                return Ok(None);
            }
        }
        Ok(Some(reserved))
    }

    /// Records a membership in the catalog of every database that has
    /// another: whether one had (`None`: another change came first). Every
    /// node learns it so (the leader of a group needs a new node's address to
    /// add it).
    pub(super) fn record(&self, m: &ClusterMembership) -> Result<Option<bool>> {
        let mut changed = false;
        for db in self.databases()? {
            if db.model().cluster.as_ref() != Some(m) {
                if !self.propose_nodes(&db, m)? {
                    return Ok(None);
                }
                changed = true;
            }
        }
        Ok(Some(changed))
    }

    /// Records a membership in one database's catalog: whether that took it.
    /// It refuses one whose counter is not above that of the one it has (see
    /// `ClusterMembership::may_follow`).
    pub(super) fn propose_nodes(&self, db: &Database, m: &ClusterMembership) -> Result<bool> {
        match db.execute(vec![Op::SetClusterMembership { membership: m.clone() }]) {
            Ok(_) => Ok(true),
            Err(e) if is_transport(&e) => Err(e),
            Err(_) if self.recorded()?.next >= m.next => Ok(false),
            Err(e) => Err(io_err(e)),
        }
    }

    /// Brings the catalogs a change did not reach to the recorded membership
    /// `m`: the one they have then, and whether one had another. (None has
    /// one where the configuration's is still what counts.) Where another
    /// change was recorded with the same counter in one of them, `m` is
    /// recorded in all of them with a higher one: that catalog refused it.
    pub(super) fn level(&self, m: &ClusterMembership) -> Result<(ClusterMembership, bool)> {
        let there: Vec<ClusterMembership> =
            self.databases()?.iter().filter_map(|db| db.model().cluster.clone()).collect();
        if there.is_empty() {
            return Ok((m.clone(), false));
        }
        let m = if there.iter().any(|t| t != m && t.next >= m.next) { raised(m) } else { m.clone() };
        let changed = self.record(&m)?.ok_or_else(|| {
            io_err("the cluster's nodes were changed through another node meanwhile: send the request again")
        })?;
        Ok((m, changed))
    }

    /// Finishes a change to the membership `m` that was left halfway:
    /// every catalog has it and every group its members. Whether there was
    /// one.
    pub(super) fn settle(&self, m: &ClusterMembership) -> Result<bool> {
        let (m, recorded) = self.level(m)?;
        Ok(self.change_groups(&m)? || recorded)
    }

    /// Brings every consensus group to the members a recorded membership
    /// gives it: new members are added as learners, caught up, then made
    /// voters, so each group keeps its quorum throughout. The catalog's
    /// group takes the nodes added first, as they learn from the catalog
    /// which shards they hold, and lets those that leave go last: they may
    /// lead a shard's group still, and are told by the catalog what that
    /// group's members are to be. (Changed once, last where a node left: a
    /// node whose adding had failed halfway had no catalog, refused its
    /// shards, and no other node could be removed.) Whether any had others.
    ///
    /// A group that cannot be changed keeps none of the others from it, in
    /// this database or another: one that has lost its majority for good (one
    /// of two copies) would else keep every later change from the groups after
    /// it, and a node added from the databases after it. The answer names
    /// those that were not changed.
    fn change_groups(&self, m: &ClusterMembership) -> Result<bool> {
        let mut changed = false;
        let mut failed: Vec<(String, Error)> = Vec::new();
        for db in self.databases()? {
            // (A node added has no place for the shards before it has the
            // catalog.)
            match self.change_group(db.name(), None, m.nodes.clone(), true) {
                Ok(c) => changed |= c,
                Err(e) => {
                    failed.push((group_name(db.name(), None), e));
                    continue;
                }
            }
            let mut standing = Vec::new();
            for (s, done) in self.change_shards(db.name(), m, !failed.is_empty()) {
                match done {
                    Ok(c) => changed |= c,
                    Err(e) => {
                        failed.push((group_name(db.name(), Some(s)), e));
                        standing.push(s);
                    }
                }
            }
            let leaving: Vec<NodeId> = self.raft(db.name(), None).map_or(Vec::new(), |raft| {
                let now = raft.metrics().borrow_watched().membership_config.clone();
                now.membership().voter_ids().filter(|v| m.node(*v).is_none()).collect()
            });
            let staying = self.needed_still(db.name(), &standing, &leaving);
            leaving.iter().filter(|n| !staying.iter().any(|s| s.id == **n)).for_each(|n| self.told_to_leave(&db, *n));
            let members = m.nodes.iter().chain(&staying).cloned().collect();
            match self.change_group(db.name(), None, members, false) {
                Ok(c) => changed |= c,
                Err(e) => failed.push((group_name(db.name(), None), e)),
            }
        }
        if failed.is_empty() {
            return Ok(changed);
        }
        let which: Vec<String> = failed.iter().map(|(group, e)| format!("{group} ({e})")).collect();
        Err(io_err(format!(
            "the change of the cluster's nodes is recorded, and every group has its new members but these: {}. Send the request again once most of the members each of them had answer: a group that has lost one of its two copies for good goes on with the other once that node is declared lost (DeclareNodeLost)",
            which.join("; ")
        )))
    }

    /// Brings the groups of a database's shards to their members, one after
    /// another; those after one that failed, or all where one did before
    /// (`at_once`), at the same time, as each may wait out its time.
    fn change_shards(&self, db: &str, m: &ClusterMembership, at_once: bool) -> Vec<(u32, Result<bool>)> {
        let change = |s: usize| {
            let on = m.shards[s].iter().filter_map(|id| m.node(*id).cloned()).collect();
            (s as u32, self.change_group(db, Some(s as u32), on, false))
        };
        let (change, mut done) = (&change, Vec::new());
        while done.len() < m.shards.len()
            && !at_once
            && done.last().is_none_or(|(_, d): &(u32, Result<bool>)| d.is_ok())
        {
            done.push(change(done.len()));
        }
        let rest: Vec<_> = std::thread::scope(|scope| {
            let asked: Vec<_> = (done.len()..m.shards.len()).map(|s| (s, scope.spawn(move || change(s)))).collect();
            let lost = |s: usize| (s as u32, Err(io_err("the thread that changed it ended")));
            asked.into_iter().map(|(s, a)| a.join().unwrap_or_else(|_| lost(s))).collect()
        });
        done.extend(rest);
        done
    }

    /// Of the nodes that leave, those one of these shards could not be
    /// changed without: they stay in the catalog's group until it can, as the
    /// one that leads the shard has to know the catalog. Not one that was
    /// added again since: the number it had answers no more.
    fn needed_still(&self, db: &str, shards: &[u32], leaving: &[NodeId]) -> Vec<MemberNode> {
        if shards.is_empty() || leaving.is_empty() {
            return Vec::new();
        }
        let mut leaving: Vec<MemberNode> = self.leaving().into_iter().filter(|n| leaving.contains(&n.id)).collect();
        let voters = |s: &u32| -> Vec<Option<Vec<NodeId>>> {
            let told = |n: NodeId| self.members_told(n, db, Some(*s)).ok().flatten().map(|(_, voters)| voters);
            self.members(None).into_iter().map(told).collect()
        };
        let told: Vec<_> = shards.iter().map(voters).collect();
        // (Nobody has a member of the shard's: the node that leaves may.)
        let needs = |told: &Vec<Option<Vec<NodeId>>>, id| {
            told.iter().all(Option::is_none) || told.iter().flatten().any(|v| v.contains(&id))
        };
        leaving.retain(|n| told.iter().any(|told| needs(told, n.id)));
        leaving
    }

    /// Waits, before a node is left out of the catalog's group, for its
    /// catalog to have the change that removed it, for a moment and only
    /// where it can be reached: it hears nothing of the group after. (It had
    /// the change in its log and never heard that it was committed: it took
    /// itself for a node of the cluster still, and called elections in every
    /// group it had been in.)
    fn told_to_leave(&self, db: &Database, node: NodeId) {
        if node == self.me() {
            return;
        }
        let (at, until) = (db.last_lsn(), Instant::now() + CATALOG_ASK);
        let msg = Msg::CatalogPosition { db: db.name().to_string() };
        while let Ok(Msg::CatalogAt(there)) = self.call(node, &msg, true, Wait::For(CATALOG_ASK)) {
            if there >= at || Instant::now() >= until || self.stop.load(Ordering::Acquire) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The nodes the catalog has left out of the cluster that groups may
    /// count still, as this node knows.
    pub(super) fn leaving(&self) -> Vec<MemberNode> {
        let m = self.membership();
        let gone = self.gone.read().clone();
        let names: Vec<(NodeId, String)> = {
            let names = self.names.read();
            names.iter().filter(|(id, _)| !gone.contains(id)).map(|(id, name)| (*id, name.clone())).collect()
        };
        let peers = self.peers.read();
        names
            .into_iter()
            .filter(|(id, name)| m.node(*id).is_none() && m.id_of(name).is_none())
            .map(|(id, name)| MemberNode {
                id,
                address: peers.get(&id).map(|p| p.address.clone()).unwrap_or_default(),
                name,
            })
            .collect()
    }

    /// Whether what another node asks is answered: one of the cluster's, or
    /// one on its way out. A node that has left every group is a stranger,
    /// whatever connections it kept and whoever names it in `Cluster.Nodes`:
    /// that list says who founds a cluster, and a node goes by it until it is
    /// in one. (A node that was removed was answered for as long as another's
    /// list named it: cells, queries, changes. One added while this node was
    /// away is learned of as it asks: see `learn_of`.)
    pub(super) fn counted(&self, node: &str) -> bool {
        let member = self.membership.read().id_of(node).is_some();
        member
            || self.leaving().iter().any(|n| n.name == node)
            || self.config.node(node).is_some() && !self.places.lock().values().any(Place::used)
    }

    /// Asks the other nodes for a node this one does not know: its number, if
    /// it is one of the cluster's for them, or on its way out. (A node that
    /// starts while another is removed finds that one neither in its
    /// configuration nor in the catalog. It refused it, which led a shard's
    /// group and was to bring this node up to date with the shard: the
    /// removal could not be made. And one that was away while another was
    /// added refused that one, which led the catalog by now and was to tell
    /// it so: it was without the cluster for as long as that node led.)
    /// Not of one this node saw leave: others may have yet to.
    pub(super) fn learn_of(&self, name: &str) -> Option<NodeId> {
        if self.membership.read().id_of(name).is_some() || self.leaving().iter().any(|n| n.name == name) {
            return None;
        }
        let others = self.members(None).into_iter().filter(|n| *n != self.me() && !self.is_down(*n));
        let ask = |node: NodeId| match self.call(node, &Msg::Nodes, true, Wait::For(NODES_ASK)) {
            Ok(Msg::NodesAre(nodes)) => nodes.into_iter().find(|n| n.name == name),
            _ => None,
        };
        let told = saltydb_core::par::together(others.collect(), ask);
        // (The number it was given last.)
        let told = told.into_iter().flatten().flatten().max_by_key(|n| n.id)?;
        {
            let m = self.membership.read();
            if m.node(told.id).is_some() || m.id_of(&told.name).is_some() || self.gone.read().contains(&told.id) {
                return None;
            }
            self.names.write().insert(told.id, told.name.clone());
        }
        if !told.address.is_empty() {
            self.peers.write().entry(told.id).or_insert_with(|| self.peer_at(&told));
        }
        self.keep_known();
        self.see_off();
        Some(told.id)
    }

    /// Asks for a node that was refused as a stranger (see
    /// `learn_of`), on a thread of its own: one at a time and no more
    /// than one a second, as anyone may give a name.
    pub(super) fn learn_later(&self, name: String) {
        if self.learning.swap(true, Ordering::AcqRel) {
            return;
        }
        let this = self.this.clone();
        let started = std::thread::Builder::new().name("saltydb-stranger".into()).spawn(move || {
            if let Some(c) = this.upgrade().filter(|c| !c.stop.load(Ordering::Acquire)) {
                c.learn_of(&name);
            }
            std::thread::sleep(Duration::from_secs(1));
            if let Some(c) = this.upgrade() {
                c.learning.store(false, Ordering::Release);
            }
        });
        if started.is_err() {
            self.learning.store(false, Ordering::Release);
        }
    }

    /// A node has left every group: it is answered no more (see `counted`).
    /// The node's folders keep that too, for a start after this one.
    pub(super) fn gone_for_good(&self, id: NodeId) {
        {
            let m = self.membership.read();
            if m.node(id).is_some() {
                return;
            }
            self.gone.write().insert(id);
            self.peers.write().remove(&id);
        }
        self.keep_known();
    }

    /// Whether every member of every group has applied members without a
    /// node on its way out.
    fn left_every_group(&self, id: NodeId) -> bool {
        let Ok(databases) = self.databases() else { return false };
        let shards = self.membership.read().shards.len() as u32;
        databases.iter().all(|db| {
            std::iter::once(None).chain((0..shards).map(Some)).all(|group| {
                self.members(group).into_iter().all(
                    |n| matches!(self.members_told(n, db.name(), group), Ok(Some((_, voters))) if !voters.contains(&id)),
                )
            })
        })
    }

    /// Watches, on a thread of its own, the nodes on their way out until
    /// each has left every group.
    fn see_off(&self) {
        if self.leaving().is_empty() || self.seeing_off.swap(true, Ordering::AcqRel) {
            return;
        }
        let (this, every) = (self.this.clone(), Duration::from_millis(self.config.election_timeout_ms * 4));
        let started = std::thread::Builder::new().name("saltydb-leaving".into()).spawn(move || loop {
            std::thread::sleep(every);
            let Some(c) = this.upgrade().filter(|c| !c.stop.load(Ordering::Acquire)) else { return };
            for node in c.leaving() {
                if c.left_every_group(node.id) {
                    c.gone_for_good(node.id);
                }
            }
            if c.leaving().is_empty() {
                c.seeing_off.store(false, Ordering::Release);
                // (One that began to leave between the two.)
                if c.leaving().is_empty() || c.seeing_off.swap(true, Ordering::AcqRel) {
                    return;
                }
            }
        });
        if let Err(e) = started {
            self.seeing_off.store(false, Ordering::Release);
            tracing::warn!(error = %e, "a node on its way out is answered until this node restarts: the thread that watches it could not be started");
        }
    }

    /// Changes a group's members at its leader: whether they were others
    /// before. `joining`: the voters it has that are to leave stay for now.
    pub(super) fn change_group(
        &self,
        database: &str,
        group: Group,
        members: Vec<MemberNode>,
        joining: bool,
    ) -> Result<bool> {
        let catalog = self.catalog_seen(database);
        let msg = || Msg::ChangeGroup { db: database.into(), group, members: members.clone(), joining, catalog };
        self.route(database, group, true, &msg(), msg, |m| match m {
            Msg::Members { changed } => Some(changed),
            _ => None,
        })
    }

    pub(super) fn change_group_local(
        &self,
        database: &str,
        group: Group,
        members: &[MemberNode],
        joining: bool,
        catalog: u64,
    ) -> Result<Msg> {
        let raft = match self.leading(database, group) {
            Ok(raft) => raft,
            Err(leader) => return Ok(Msg::NotLeader { leader }),
        };
        let db = self.database(database)?;
        db.await_catalog(catalog)?;
        // (One change of a group's at a time, each to what the catalog says
        // as it is made: a change still waited for here after the node that
        // asked had given up, or asked for by a node whose membership was
        // replaced meanwhile, put the members of before back.)
        let one = self.changing.lock().entry((database.to_string(), group)).or_default().clone();
        let _changing = one.lock();
        let mut wanted: BTreeSet<NodeId> = members.iter().map(|n| n.id).collect();
        let recorded = db.model().cluster.clone().unwrap_or_else(|| self.membership());
        let placed: BTreeSet<NodeId> = match group {
            None => recorded.nodes.iter().map(|n| n.id).collect(),
            Some(s) => recorded.shards.get(s as usize).into_iter().flatten().copied().collect(),
        };
        // (Those on their way out may stay in the catalog's group for a while:
        // see `needed_still`.)
        let stay = |id: &NodeId| {
            group.is_none()
                && raft.metrics().borrow_watched().membership_config.membership().voter_ids().any(|v| v == *id)
        };
        if !placed.is_subset(&wanted) || !wanted.difference(&placed).all(stay) {
            return Err(io_err(format!(
                "the catalog has other members for {} by now: the cluster's nodes were changed again meanwhile",
                group_name(database, group)
            )));
        }
        if joining {
            wanted.extend(raft.metrics().borrow_watched().membership_config.membership().voter_ids());
        }
        // (The members it has, whether they are those wanted, and whether it
        // has applied them: not joint
        // ones on the way, whose voters may be the same, nor with a learner
        // left by a node added that did not catch up, and removed since.)
        let has = || {
            let m = raft.metrics();
            let m = m.borrow_watched();
            let members = m.membership_config.membership();
            let current: BTreeSet<NodeId> = members.voter_ids().collect();
            let same = current == wanted
                && members.get_joint_config().len() == 1
                && members.nodes().all(|(id, _)| wanted.contains(id));
            (current, same, members_applied(&m))
        };
        // (Made a moment ago, they may have yet to be seen as applied.)
        let until = Instant::now() + CATALOG_ASK;
        let (current, made) = loop {
            match has() {
                (_, true, false) if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
                (current, same, applied) => break (current, same && applied),
            }
        };
        if made {
            // (Of a leader that a majority acknowledges: one deposed without
            // knowing it may have the same members from before others that
            // came and went.)
            return Ok(match self.leads_now(&raft, database, group) {
                true => Msg::Members { changed: false },
                false => Msg::NotLeader { leader: None },
            });
        }
        for n in members.iter().filter(|n| !current.contains(&n.id)) {
            let id = n.id;
            let deadline = Instant::now() + WRITE_TIMEOUT;
            let added = loop {
                let r = raft.clone();
                let added = self.run(async move {
                    tokio::time::timeout(WRITE_TIMEOUT, r.add_learner(id, BasicNode::default(), true)).await
                })?;
                match added {
                    Ok(Err(e)) if comes_too_soon(&e) && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    added => break added,
                }
            };
            match added {
                Ok(Ok(_)) => {}
                Ok(Err(RaftError::APIError(ClientWriteError::ForwardToLeader(f)))) => {
                    return Ok(Msg::NotLeader { leader: f.leader_id })
                }
                Ok(Err(e)) => {
                    return Err(io_err(format!("cannot add node {id} to {}: {e}", group_name(database, group))))
                }
                Err(_) => {
                    // (How far each member got, and whether this node
                    // still leads the group.)
                    let m = raft.metrics();
                    let m = m.borrow_watched();
                    return Err(io_err(format!(
                        "node {id} did not catch up with {} in time (leader {:?}, term {}, committed {:?}, last {:?}, membership {:?}, replication {:?})",
                        group_name(database, group),
                        m.current_leader,
                        m.current_term,
                        m.last_applied,
                        m.last_log_index,
                        m.membership_config.membership(),
                        m.replication
                    )));
                }
            }
        }
        // The learners' joint configuration may still be committing: wait it out.
        let deadline = Instant::now() + WRITE_TIMEOUT;
        // (A group goes by its new members once the change is in its leader's
        // log: where most of them do not answer it could never be taken back,
        // nor another made.)
        while let Some(silent) = self.most_silent(&raft, &wanted) {
            if self.leading(database, group).is_err() {
                return Ok(Msg::NotLeader { leader: None });
            }
            if Instant::now() >= deadline {
                let names: Vec<String> = silent
                    .iter()
                    .map(|id| self.node_name(*id).map_or_else(|| format!("number {id}"), |n| format!("node {n}")))
                    .collect();
                return Err(io_err(format!(
                    "the members of {} are not changed: it would have no majority, as {} does not answer for it",
                    group_name(database, group),
                    names.join(", ")
                )));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.stand_at(AddStep::Voters);
        if let Some(e) = self.take_the_joint_step(&raft, &group_name(database, group), &wanted, deadline)? {
            return Ok(e);
        }
        loop {
            let learners: BTreeSet<NodeId> = {
                let m = raft.metrics();
                let m = m.borrow_watched();
                let now = m.membership_config.membership();
                let extra = |id: &NodeId| !wanted.contains(id) && !now.voter_ids().any(|v| v == *id);
                now.nodes().map(|(id, _)| *id).filter(extra).collect()
            };
            let mut change = vec![openraft::ChangeMembers::ReplaceAllVoters(wanted.clone())];
            if !learners.is_empty() {
                change.push(openraft::ChangeMembers::RemoveNodes(learners));
            }
            let (r, change) = (raft.clone(), openraft::ChangeMembers::Batch(change));
            let changed =
                self.run(async move { tokio::time::timeout(WRITE_TIMEOUT, r.change_membership(change, false)).await })?;
            return match changed {
                Ok(Ok(_)) => Ok(Msg::Members { changed: true }),
                Ok(Err(RaftError::APIError(ClientWriteError::ForwardToLeader(f)))) => {
                    Ok(Msg::NotLeader { leader: f.leader_id })
                }
                Ok(Err(e)) if comes_too_soon(&e) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Ok(Err(e)) => {
                    let m = raft.metrics();
                    let m = m.borrow_watched();
                    Err(io_err(format!("cannot change the members of {}: {e} (committed {:?}, last {:?}, replication {:?}, voters {:?})", group_name(database, group), m.last_applied, m.last_log_index, m.replication, m.membership_config.membership().voter_ids().collect::<Vec<_>>())))
                }
                Err(_) => {
                    // (What the group was at: whether it has a leader, the
                    // configuration it is in, how far each member got.)
                    let m = raft.metrics();
                    let m = m.borrow_watched();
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

    /// Has a group whose voters change go by the voters of before and those
    /// wanted, both, and waits until that is committed: the first half of
    /// every change of its members. What it answers where this node does not
    /// lead the group any more.
    ///
    /// The consensus library leaves that step out wherever every majority of
    /// the voters of before meets every majority of the new ones: a node of a
    /// group of two that was left out, or put beside a third, was sent nothing
    /// of it, and the group went on without it, though its own log said for good
    /// that nothing is committed without it. With the step, no voter is passed
    /// over before most of the voters of before have it in their logs: one that
    /// every majority needs always has. That is what a node left alone
    /// goes by (see `lost`).
    fn take_the_joint_step(
        &self,
        raft: &Raft,
        group: &str,
        wanted: &BTreeSet<NodeId>,
        deadline: Instant,
    ) -> Result<Option<Msg>> {
        loop {
            let (at, joint, mut nodes) = {
                let m = raft.metrics();
                let m = m.borrow_watched();
                let members = m.membership_config.membership();
                let nodes: BTreeMap<NodeId, BasicNode> = members.nodes().map(|(id, n)| (*id, n.clone())).collect();
                (*m.membership_config.log_id(), members.get_joint_config().clone(), nodes)
            };
            // (Joint already: a change left halfway. Where that was to other
            // voters, those wanted now are put beside both.)
            if joint.contains(wanted) {
                return Ok(None);
            }
            wanted.iter().for_each(|id| _ = nodes.entry(*id).or_default());
            let both = openraft::Membership::new([joint, vec![wanted.clone()]].concat(), nodes)
                .map_err(|e| io_err(format!("cannot change the members of {group}: {e}")))?;
            let still = openraft::raft::Precondition::LastMembershipLogId { last_membership_log_id: at };
            let (r, blank) = (raft.clone(), openraft::EntryPayload::Blank);
            let step =
                async move { tokio::time::timeout(WRITE_TIMEOUT, r.append_membership(both, blank, [still])).await };
            match self.run(step)? {
                Ok(Ok(_)) => return Ok(None),
                Ok(Err(RaftError::APIError(ClientWriteError::ForwardToLeader(f)))) => {
                    return Ok(Some(Msg::NotLeader { leader: f.leader_id }))
                }
                Ok(Err(e)) if (comes_too_soon(&e) || is_overtaken(&e)) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(Err(e)) => return Err(io_err(format!("cannot change the members of {group}: {e}"))),
                Err(_) => {
                    let m = raft.metrics();
                    let m = m.borrow_watched();
                    return Err(io_err(format!(
                        "{group} did not reach a majority of the members it had for the change to its new ones (leader {:?}, term {}, applied {:?}, last {:?}, membership {:?}, replication {:?})",
                        m.current_leader,
                        m.current_term,
                        m.last_applied,
                        m.last_log_index,
                        m.membership_config.membership(),
                        m.replication
                    )));
                }
            }
        }
    }

    /// Those of the members a group is to have that have not answered its
    /// leader, this node, for a moment, where they are half of them or more.
    fn most_silent(&self, raft: &Raft, wanted: &BTreeSet<NodeId>) -> Option<Vec<NodeId>> {
        use openraft::Instant as _;
        let m = raft.metrics();
        let m = m.borrow_watched();
        let answers = |id: &NodeId| {
            let at = m.heartbeat.as_ref().and_then(|h| h.get(id).copied().flatten());
            *id == self.me() || at.is_some_and(|at| at.elapsed() < CONTACT_FRESH)
        };
        let silent: Vec<NodeId> = wanted.iter().filter(|id| !answers(id)).copied().collect();
        (silent.len() * 2 >= wanted.len()).then_some(silent)
    }

    /// Whether this node's member of a group has applied a change of members
    /// that leaves this node out (`Some`): the members the change ends
    /// with, or (not where it leads) the joint ones on the way there, whose
    /// new half leaves it out (`Some(true)`). (A follower voted out hears
    /// no more of the group once its leader has the new members: it kept
    /// the joint ones, still took itself for a voter, and called elections,
    /// its term rising, without end.)
    pub(super) fn left_out(&self, raft: &Raft) -> Option<bool> {
        let m = raft.metrics();
        let m = m.borrow_watched();
        if !members_applied(&m) {
            return None;
        }
        let members = m.membership_config.membership();
        let joint = members.get_joint_config();
        if joint.last().is_some_and(|v| v.contains(&self.me())) {
            return None;
        }
        if !members.nodes().any(|(id, _)| *id == self.me()) {
            return Some(false);
        }
        // (A leader on its way out still has the final members to commit.)
        let voted_out = joint.len() > 1 && joint.iter().any(|v| v.contains(&self.me()));
        (voted_out && m.state != openraft::ServerState::Leader).then_some(true)
    }

    /// The members of a group (its voters, and nodes being added to it) as
    /// this node's member last applied them, with the entry that made them
    /// so (see `Msg::GroupMembers`).
    pub(super) fn committed_members(&self, db: &str, group: Group) -> Option<(LogId, Vec<NodeId>)> {
        let raft = self.raft(db, group)?;
        let m = raft.metrics();
        let m = m.borrow_watched();
        let config = &m.membership_config;
        let at = (*config.log_id()).filter(|_| members_applied(&m))?;
        Some((at, config.membership().nodes().map(|(id, _)| *id).collect()))
    }

    /// Whether a member of a group the catalog places it on has applied
    /// members of the group that leave this node out: what a member here
    /// that never heard of the change learns from the others (its leader
    /// went on to the members without it before it had the joint ones
    /// committed, and sent it nothing more). Only members that came after
    /// those the member here knows count, or those very ones (the change is
    /// in its log, and nobody told it that it is committed): another node's
    /// may be from before this one was taken in. Nor does an answer of a
    /// member that has this node taken in anew, if only to be caught up,
    /// after those; nor is this one left out where nobody says so.
    /// (Every answer counted: a node that had yet to
    /// hear that the shard was placed back here left this one out, whose
    /// member shut down as a voter, or the leader, of the group. With one
    /// member fewer than it counted on, the group elected a node that was
    /// behind, and entries it had committed were gone.)
    pub(super) fn left_out_by_the_others(&self, db: &str, group: Group) -> bool {
        let known = self.raft(db, group).and_then(|raft| *raft.metrics().borrow_watched().membership_config.log_id());
        let msg = Msg::GroupMembers { db: db.to_string(), group };
        let mut last = known;
        let mut out = false;
        for n in self.members(group).into_iter().filter(|n| *n != self.me()) {
            if let Ok(Msg::MembersAt(Some((at, members)))) = self.call(n, &msg, true, Wait::For(CATALOG_ASK)) {
                // (The newest members told count.)
                if Some(at) >= last {
                    last = Some(at);
                    out = !members.contains(&self.me());
                }
            }
        }
        out
    }

    /// Shuts down this node's member of a group once the catalog no longer
    /// places the group here (an added node took a shard's replica over;
    /// for the catalog's group: the node was removed) and the group has
    /// committed a change of members that leaves this node out, as a member
    /// the catalog places the group on applied it. (What the member here
    /// applied itself does not say so: it may be a change of long ago, and the
    /// shard placed here again since, which this node has yet to read.)
    /// Left running, it named itself the leader where it had led (its
    /// requests for the shard waited for that leader until they gave up),
    /// and a member that missed the change kept calling elections. A
    /// shard's is started again as any group is, when the shard is placed
    /// here again. `true` once nothing is left to do (shut down, or the
    /// group placed here again).
    ///
    /// Also where the catalog here still has the node, but no election it
    /// calls brings a leader: a node removed while it was down or cut off is
    /// sent nothing any more, the catalog's record of it neither, and called
    /// elections nobody answers for good. (Numbers are not given twice: a
    /// group whose members were changed after the last this voter knows, and
    /// do not have it, is one it was taken out of.)
    ///
    /// A member that hears from a leader calls no election from the moment
    /// the catalog places the group elsewhere until the others were asked
    /// and none said that it is left out (the group has no leader then, and
    /// may need this one). Left out, it hears of the leader no more and is
    /// shut down a second or two later; by then it had called an election.
    /// The others refused it, but the vote for itself in a later term was in
    /// its folder: started again, as the group was placed here again
    /// (`RemoveNode` right after `AddNode`), it refused the group's leader,
    /// which stepped down, and the group elected another. With much to do
    /// that took longer than the change waited for it.
    pub(super) fn retire_if_removed(&self, db: &str, group: Group) -> bool {
        let placed = self.members(group).contains(&self.me());
        // (A node that was removed gives all of them up, also one it leads: it
        // is a stranger to the others, who tell it of no later term.)
        let removed = self.is_removed();
        if placed && !removed && !self.raft(db, group).is_some_and(|raft| self.calls_in_vain(&raft)) {
            return true;
        }
        let heard = |raft: &Raft| {
            use openraft::Instant as _;
            let at = raft.metrics().borrow_watched().last_leader_contact;
            at.is_some_and(|at| at.elapsed() < CONTACT_FRESH)
        };
        if !placed && self.raft(db, group).is_some_and(|raft| heard(&raft)) {
            self.leaves(db, group, true);
        }
        #[cfg(feature = "test-support")]
        while self.retire_held.load(Ordering::Acquire) && !self.stop.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let Some(raft) = self.raft(db, group) else { return true };
        // (A node a shard is placed on again reads in the logs it is brought
        // up to date with that it gave the shard up once: the leader writes to
        // it, which it does to no node left out. Shut down for it, the change
        // of the group's members waited out its time. Nor while nobody
        // can be asked: cut off, it asks again.)
        if heard(&raft) {
            return false;
        }
        if !self.left_out_by_the_others(db, group) {
            self.leaves(db, group, false);
            // (Placed here, it is asked again after its next election.)
            return placed && !removed;
        }
        let key = (db.to_string(), group);
        // (Under the lock groups are started with: the group is not started
        // again on the same files before this one is down. Members of a
        // group only move on: left out as found, it stays left out until
        // the catalog places the group here again.)
        let _starting = self.starting.lock();
        if self.stop.load(Ordering::Acquire) {
            return true;
        }
        let Some(raft) = self.raft(db, group) else { return true };
        if !placed && self.members(group).contains(&self.me()) {
            return true;
        }
        match group.filter(|_| placed && !removed) {
            // (A shard's alone: the shard was given to another node and back
            // to this one, say, and the group has yet to be changed again.)
            Some(_) => tracing::warn!(
                group = %group_name(db, group),
                node = %self.config.node_id,
                "the other members of the group leave this node out of it, as its members are being changed: its member here is shut down until they take it in again"
            ),
            // (The catalog's group has every node of the cluster, no node
            // is given back a number, and its members are changed last.)
            None if placed => tracing::error!(
                group = %group_name(db, group),
                node = %self.config.node_id,
                "this node was removed from the cluster while it was down or cut off: it takes no more part in it. Stop it. To add it again, send another node its removal once more first (RemoveNode, which finishes one that stopped halfway, and answers 404 where none did), then empty all its data folders, start it and add it (AddNode)"
            ),
            None => {}
        }
        if group.is_none() {
            self.taken_out();
        }
        self.groups.write().remove(&key);
        self.contact.lock().remove(&key);
        self.hints.lock().remove(&key);
        if let Some(log) = self.logs.lock().remove(&key) {
            log.stop();
        }
        tracing::info!(group = %group_name(db, group), "this node left a consensus group: its member here is shut down");
        let _ = self.run(async move { raft.shutdown().await });
        true
    }

    /// Has this node's member of a group call no elections as it is on its
    /// way out, or call them again (see `retire_if_removed`).
    fn leaves(&self, db: &str, group: Group, leaves: bool) {
        let campaign = self.campaigns.lock().get(&(db.to_string(), group)).cloned();
        let (Some(campaign), Some(raft)) = (campaign, self.raft(db, group)) else { return };
        if campaign.leaves.swap(leaves, Ordering::AcqRel) != leaves {
            campaign.let_library_call(&raft);
        }
    }

    /// Whether this node's member of a group is a voter that knows of no
    /// leader.
    pub(super) fn calls_in_vain(&self, raft: &Raft) -> bool {
        let m = raft.metrics();
        let m = m.borrow_watched();
        let known = elections::known_leader(&m, Duration::from_millis(self.config.election_timeout_ms));
        known.is_none() && m.membership_config.membership().voter_ids().any(|v| v == self.me())
    }

    /// Retires, on a thread of its own, this node's member of a group if it
    /// was left out (see `retire_if_removed`): asked from the consensus
    /// runtime, whose threads the shutdown needs.
    pub(super) fn retire_later(&self, db: &str, group: Group) {
        let Some(this) = self.this.upgrade() else { return };
        // (One thread a group: it asks again until it is done, and once more
        // where it was told to meanwhile. What it looked at last may be from
        // before: a member asking whether it is left out of a group it is
        // placed in still was through with it as the catalog placed the
        // group elsewhere, and went on calling elections.)
        match self.retiring.lock().entry((db.to_string(), group)) {
            std::collections::hash_map::Entry::Occupied(mut running) => {
                running.insert(true);
                return;
            }
            std::collections::hash_map::Entry::Vacant(none) => none.insert(false),
        };
        let db = db.to_string();
        let key = (db.clone(), group);
        let of = key.clone();
        let grace = Duration::from_millis(self.config.election_timeout_ms * 4);
        let started = std::thread::Builder::new().name("saltydb-retire".into()).spawn(move || loop {
            // Left out by joint members: given a few election timeouts first,
            // in which the leader commits the final members (were it to fail
            // before that, the next leader needs the old members' majority, this
            // node's vote among them).
            if this.raft(&db, group).and_then(|r| this.left_out(&r)).unwrap_or(false) {
                this.leaves(&db, group, true);
                std::thread::sleep(grace);
            }
            // Asked again while the catalog places the group elsewhere and
            // the change of its members is not known here to be made (the
            // catalog takes the placement first; a member that never hears
            // of the change learns it from the others).
            while !this.retire_if_removed(&db, group) && !this.stop.load(Ordering::Acquire) {
                std::thread::sleep(grace);
            }
            // (Kept, as the group is placed here again.)
            this.leaves(&db, group, false);
            let mut retiring = this.retiring.lock();
            match retiring.get_mut(&key) {
                Some(again) if *again && !this.stop.load(Ordering::Acquire) => *again = false,
                _ => {
                    retiring.remove(&key);
                    return;
                }
            }
        });
        if let Err(e) = started {
            self.retiring.lock().remove(&of);
            tracing::warn!(error = %e, "a group this node left is not shut down: its thread could not be started");
        }
    }
}
