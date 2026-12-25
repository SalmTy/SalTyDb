//! The cluster's nodes as they come and go: the membership the catalog records, the consensus groups brought to it, the nodes on their way out, and the members of groups this node left.

use super::*;

/// How long the other nodes are asked for the nodes on their way out (see
/// `Cluster::learn_leaving`).
const LEAVING_ASK: Duration = Duration::from_secs(1);

/// The groups as a change of the membership left them.
#[derive(Default)]
pub(super) struct Settled {
    /// Every group with the entry of its log that made its members the ones
    /// the membership gives it.
    pub(super) groups: Vec<(String, Group, LogId)>,
    /// Whether a catalog or a group had others.
    pub(super) changed: bool,
}

/// A membership with a node more, which takes over its share of the shards.
fn with_node(m: &ClusterMembership, node: MemberNode, config: &ClusterConfig) -> ClusterMembership {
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
fn without_node(m: &ClusterMembership, id: NodeId) -> ClusterMembership {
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
fn raised(m: &ClusterMembership) -> ClusterMembership {
    ClusterMembership { next: m.next + 1, ..m.clone() }
}

/// The recorded membership with the highest counter in these databases'
/// catalogs, of equals the first database's by name (`None`: no change was
/// ever recorded).
pub(super) fn newest(mut databases: Vec<Arc<Database>>) -> Option<ClusterMembership> {
    databases.sort_by(|a, b| b.name().cmp(a.name()));
    databases.iter().filter_map(|db| db.model().cluster.clone()).max_by_key(|m| m.next)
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
        {
            let mut peers = self.peers.write();
            for n in m.nodes.iter().filter(|n| n.id != self.me()) {
                if peers.get(&n.id).is_none_or(|p| p.address != n.address || p.name != n.name) {
                    peers.insert(n.id, Peer::new(n));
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
        let gone: Vec<(String, Group)> =
            self.groups.read().keys().filter(|(_, g)| g.map_or(removed, |s| !local.contains(&s))).cloned().collect();
        for (db, group) in gone {
            self.retire_later(&db, group);
        }
        self.see_off();
    }

    /// Adds a node to the cluster: it joins the catalog group and takes
    /// over replicas of shards until the nodes hold about as many each, and
    /// fills shards below the replica count. The node must be running at
    /// `address`, with empty data folders and a configuration naming this
    /// cluster's nodes, and is given its number first. Asked for
    /// again after it failed halfway, the change is finished.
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
            if let Some(there) = m.nodes.iter().find(|n| n.name == name) {
                if there.address == address && self.settle(&m)?.1.changed {
                    return Ok(());
                }
                return Err(Error::invalid(format!("node '{name}' is in the cluster already")));
            }
            // (A change that failed halfway first: nothing else works at it,
            // and the groups it did not reach count a node removed for good.)
            let (m, settled) = self.settle(&m)?;
            let id = m.next;
            // (A node removed before had the number: see `forgotten`.)
            if let Some(behind) = self.forgotten(id, &m, &settled) {
                return Err(io_err(format!(
                    "{behind} has yet to take the members the group has now, and may still count node {id}, a number that was a removed node's. Add the node once it has caught up"
                )));
            }
            let node = MemberNode { id, name: name.into(), address: address.into() };
            let joined = with_node(&m, node.clone(), &self.config);
            self.give_number(&node, &joined)?;
            #[cfg(feature = "test-support")]
            while self.adding_held.load(Ordering::Acquire) && !self.stop.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(10));
            }
            match self.record(&joined) {
                Ok(_) => return self.change_groups(&joined).map(drop),
                // (Changed through another node since it was read: the
                // catalog refuses the change made to what it was. Begun
                // again on what it is.)
                Err(e) if self.recorded()? == m => return Err(e),
                Err(_) => {}
            }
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
            let Some(id) = m.id_of(name) else {
                let known = self.leaving().into_iter().find(|n| n.name == name).map(|n| n.id);
                let Some(id) = known.or_else(|| self.learn_leaving(name)) else {
                    return Err(Error::not_found("Node", name));
                };
                let (m, settled) = self.settle(&m)?;
                self.left(id, name, &m, &settled);
                return Ok(());
            };
            if m.nodes.len() < 2 {
                return Err(Error::invalid("the last node cannot leave"));
            }
            let left = without_node(&m, id);
            match self.record(&left) {
                Ok(_) => {
                    let settled = self.change_groups(&left)?;
                    self.left(id, name, &left, &settled);
                    return Ok(());
                }
                // (As in `add_node`.)
                Err(e) if self.recorded()? == m => return Err(e),
                Err(_) => {}
            }
        }
    }

    /// A node removed: every group is changed. Waits for the members to have
    /// heard so.
    fn left(&self, id: NodeId, name: &str, m: &ClusterMembership, settled: &Settled) {
        match self.forgotten(id, m, settled) {
            Some(behind) => tracing::warn!(node = %name, "{behind} has yet to hear that the node was removed"),
            None => self.gone_for_good(id),
        }
    }

    /// Waits until every member of a group that can be reached has applied
    /// the members its group was brought to (`settled`), which do not have
    /// node `id`; the first that has not when the time is over. A node added
    /// gets the number of one removed before, and starts with empty logs: a
    /// member that was behind when that one was removed asks it for its vote
    /// as one of the members it knows, and has a majority of them with its
    /// own. (It led the group against the members that had gone on: entries
    /// they had committed were gone, and their groups stopped on finding
    /// them gone.) A member that has not applied the members it has (it
    /// installs a snapshot, say, of before the removal) has not heard of it
    /// either, nor one that names members of before the removed node was
    /// added, which do not have it: it has yet to hear of both.
    ///
    /// Each node is asked on a thread of its own: one that accepts
    /// connections and does not answer costs its own time only, once.
    pub(super) fn forgotten(&self, id: NodeId, m: &ClusterMembership, settled: &Settled) -> Option<String> {
        let deadline = Instant::now() + WRITE_TIMEOUT;
        let on = |n: NodeId, group: Group| match group {
            None => m.node(n).is_some(),
            Some(s) => m.shards.get(s as usize).is_some_and(|on| on.contains(&n)),
        };
        let behind = |n: NodeId| {
            // (One that cannot be reached is not waited for: since when.)
            let mut out_of_reach: Option<Instant> = None;
            for (db, group, at) in settled.groups.iter().filter(|(_, group, _)| on(n, *group)) {
                loop {
                    let asked = Instant::now();
                    match self.members_told(n, db, *group) {
                        Ok(Some((told, voters))) if told >= *at && !voters.contains(&id) => {
                            out_of_reach = None;
                            break;
                        }
                        // (Nothing reached it. One that was asked and gave no
                        // answer in time is up, and busy.)
                        Err(Error::Cluster { sent: false, .. }) => {
                            if out_of_reach.get_or_insert(asked).elapsed() >= CATALOG_ASK {
                                return None;
                            }
                        }
                        _ => out_of_reach = None,
                    }
                    if Instant::now() >= deadline || self.stop.load(Ordering::Acquire) {
                        let node = self.node_name(n).unwrap_or_else(|| n.to_string());
                        return Some(format!("the member of {} on node {node}", group_name(db, *group)));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            None
        };
        std::thread::scope(|s| {
            let asking: Vec<_> = m.nodes.iter().map(|n| s.spawn(|| behind(n.id))).collect();
            let told: Vec<Option<String>> = asking.into_iter().filter_map(|a| a.join().ok()).collect();
            told.into_iter().flatten().next()
        })
    }

    /// The members of a group as the member on node `n` last applied them
    /// (see `Msg::GroupMembers`).
    fn members_told(&self, n: NodeId, db: &str, group: Group) -> Result<Option<(LogId, Vec<NodeId>)>> {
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
    /// of them).
    fn recorded(&self) -> Result<ClusterMembership> {
        if self.stop.load(Ordering::Acquire) {
            return Err(io_err("the node stops"));
        }
        let databases = self.databases()?;
        for db in &databases {
            self.catch_up_catalog(db);
        }
        Ok(newest(databases).unwrap_or_else(|| self.membership()))
    }

    /// The databases the cluster is founded in. (One that is not yet has no
    /// leader, and no node could be removed for it, though it may be the one
    /// that keeps it from being founded.)
    fn databases(&self) -> Result<Vec<Arc<Database>>> {
        let registry = self.serving().ok_or_else(|| io_err("not serving"))?;
        let databases: Vec<_> = registry.databases().filter(|db| self.has_place(db.name())).cloned().collect();
        match databases.is_empty() {
            true => Err(io_err(self.waiting())),
            false => Ok(databases),
        }
    }

    /// Records a membership in the catalog of every database that has
    /// another: whether one had. Every node learns it so (the leader of a
    /// group needs a new node's address to add it). A catalog refuses one
    /// whose counter is not above that of the one it has (see
    /// `ClusterMembership::may_follow`).
    fn record(&self, m: &ClusterMembership) -> Result<bool> {
        let mut changed = false;
        for db in self.databases()? {
            if db.model().cluster.as_ref() != Some(m) {
                db.execute(vec![Op::SetClusterMembership { membership: m.clone() }])?;
                changed = true;
            }
        }
        Ok(changed)
    }

    /// Brings the catalogs a change did not reach to the recorded membership
    /// `m`: the one they have then, and whether one had another. (None has
    /// one where the configuration's is still what counts.) Where another
    /// change was recorded with the same counter in one of them, `m` is
    /// recorded in all of them with a higher one: that catalog refused it.
    fn level(&self, m: &ClusterMembership) -> Result<(ClusterMembership, bool)> {
        let there: Vec<ClusterMembership> =
            self.databases()?.iter().filter_map(|db| db.model().cluster.clone()).collect();
        if there.is_empty() {
            return Ok((m.clone(), false));
        }
        let m = if there.iter().any(|t| t != m && t.next >= m.next) { raised(m) } else { m.clone() };
        let changed = self.record(&m)?;
        Ok((m, changed))
    }

    /// Finishes a change to the membership `m` that was left halfway, if
    /// there is one: every catalog has it and every group its members.
    pub(super) fn settle(&self, m: &ClusterMembership) -> Result<(ClusterMembership, Settled)> {
        let (m, recorded) = self.level(m)?;
        let mut settled = self.change_groups(&m)?;
        settled.changed |= recorded;
        Ok((m, settled))
    }

    /// Brings every consensus group to the members a recorded membership
    /// gives it: new members are added as learners, caught up, then made
    /// voters, so each group keeps its quorum throughout. The catalog's
    /// group takes the nodes added first, as they learn from the catalog
    /// which shards they hold, and lets those that leave go last: they may
    /// lead a shard's group still, and are told by the catalog what that
    /// group's members are to be. (Changed once, last where a node left: a
    /// node whose adding had failed halfway had no catalog, refused its
    /// shards, and no other node could be removed.)
    fn change_groups(&self, m: &ClusterMembership) -> Result<Settled> {
        let mut settled = Settled::default();
        for db in self.databases()? {
            let (_, joined) = self.change_group(db.name(), None, m.nodes.clone(), true)?;
            settled.changed |= joined;
            for (s, on) in m.shards.iter().enumerate() {
                let on = on.iter().filter_map(|id| m.node(*id).cloned()).collect();
                let (at, changed) = self.change_group(db.name(), Some(s as u32), on, false)?;
                settled.changed |= changed;
                settled.groups.push((db.name().to_string(), Some(s as u32), at));
            }
            let leaving: Vec<NodeId> = self.raft(db.name(), None).map_or(Vec::new(), |raft| {
                let now = raft.metrics().borrow_watched().membership_config.clone();
                now.membership().voter_ids().filter(|v| m.node(*v).is_none()).collect()
            });
            leaving.iter().for_each(|n| self.told_to_leave(&db, *n));
            let (at, changed) = self.change_group(db.name(), None, m.nodes.clone(), false)?;
            settled.changed |= changed;
            settled.groups.push((db.name().to_string(), None, at));
        }
        Ok(settled)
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

    /// Whether what another node asks is answered: one of the cluster's (the
    /// configuration's among them), or one on its way out. A node that has
    /// left every group is a stranger, whatever connections it kept.
    pub(super) fn counted(&self, node: &str) -> bool {
        if self.config.node(node).is_some() {
            return true;
        }
        let member = self.membership.read().id_of(node).is_some();
        member || self.leaving().iter().any(|n| n.name == node)
    }

    /// Asks the other nodes whether a node this one does not know is on its
    /// way out: its number, if so. (A node that starts while another is
    /// removed finds that one neither in its configuration nor in the
    /// catalog. It refused it, which led a shard's group and was to bring
    /// this node up to date with the shard: the removal could not be made.)
    /// Not of one this node saw leave: others may have yet to.
    pub(super) fn learn_leaving(&self, name: &str) -> Option<NodeId> {
        if self.names.read().values().any(|known| known == name) {
            return None;
        }
        let others = self.members(None).into_iter().filter(|n| *n != self.me() && !self.is_down(*n));
        let ask = |node: NodeId| match self.call(node, &Msg::Leaving, true, Wait::For(LEAVING_ASK)) {
            Ok(Msg::LeavingNodes(nodes)) => nodes.into_iter().find(|n| n.name == name),
            _ => None,
        };
        let told = std::thread::scope(|s| {
            let asking: Vec<_> = others.map(|n| s.spawn(move || ask(n))).collect();
            let told: Vec<Option<MemberNode>> = asking.into_iter().filter_map(|a| a.join().ok()).collect();
            told.into_iter().flatten().next()
        })?;
        {
            let m = self.membership.read();
            if m.node(told.id).is_some() || m.id_of(&told.name).is_some() {
                return None;
            }
            self.names.write().insert(told.id, told.name.clone());
            self.gone.write().remove(&told.id);
        }
        if !told.address.is_empty() {
            self.peers.write().entry(told.id).or_insert_with(|| Peer::new(&told));
        }
        self.see_off();
        Some(told.id)
    }

    /// Asks for a node that was refused as a stranger (see
    /// `learn_leaving`), on a thread of its own: one at a time and no more
    /// than one a second, as anyone may give a name.
    pub(super) fn learn_later(&self, name: String) {
        if self.learning.swap(true, Ordering::AcqRel) {
            return;
        }
        let this = self.this.clone();
        let started = std::thread::Builder::new().name("saltydb-stranger".into()).spawn(move || {
            if let Some(c) = this.upgrade().filter(|c| !c.stop.load(Ordering::Acquire)) {
                c.learn_leaving(&name);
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
    pub(super) fn gone_for_good(&self, id: NodeId) {
        let m = self.membership.read();
        if m.node(id).is_none() {
            self.gone.write().insert(id);
            self.peers.write().remove(&id);
        }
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

    /// Changes a group's members at its leader: the entry of the group's log
    /// that made them so, and whether they were others before. `joining`:
    /// the voters it has that are to leave stay for now.
    fn change_group(
        &self,
        database: &str,
        group: Group,
        members: Vec<MemberNode>,
        joining: bool,
    ) -> Result<(LogId, bool)> {
        let catalog = self.catalog_seen(database);
        let msg = || Msg::ChangeGroup { db: database.into(), group, members: members.clone(), joining, catalog };
        self.route(database, group, true, &msg(), msg, |m| match m {
            Msg::Members { at, changed } => Some((at, changed)),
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
        if placed != wanted {
            return Err(io_err(format!(
                "the catalog has other members for {} by now: the cluster's nodes were changed again meanwhile",
                group_name(database, group)
            )));
        }
        if joining {
            wanted.extend(raft.metrics().borrow_watched().membership_config.membership().voter_ids());
        }
        // (The members it has, and the entry that made them so: not joint
        // ones on the way, whose voters may be the same, nor with a learner
        // left by a node added that did not catch up, and removed since.)
        let has = || {
            let m = raft.metrics();
            let m = m.borrow_watched();
            let (config, members) = (&m.membership_config, m.membership_config.membership());
            let current: BTreeSet<NodeId> = members.voter_ids().collect();
            let same = current == wanted
                && members.get_joint_config().len() == 1
                && members.nodes().all(|(id, _)| wanted.contains(id));
            (current, same, (*config.log_id()).filter(|_| members_applied(&m)))
        };
        // (Made a moment ago, they may have yet to be seen as applied.)
        let until = Instant::now() + CATALOG_ASK;
        let (current, made) = loop {
            match has() {
                (_, true, None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
                (current, same, at) => break (current, at.filter(|_| same)),
            }
        };
        if let Some(at) = made {
            // (Of a leader that a majority acknowledges: one deposed without
            // knowing it may have the same members from before others that
            // came and went.)
            return Ok(match self.leads_now(&raft, database, group) {
                true => Msg::Members { at, changed: false },
                false => Msg::NotLeader { leader: None },
            });
        }
        for n in members.iter().filter(|n| !current.contains(&n.id)) {
            let (r, id) = (raft.clone(), n.id);
            let added = self.run(async move {
                tokio::time::timeout(WRITE_TIMEOUT, r.add_learner(id, BasicNode::default(), true)).await
            })?;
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
                Ok(Ok(made)) => Ok(Msg::Members { at: made.log_id, changed: true }),
                Ok(Err(RaftError::APIError(ClientWriteError::ForwardToLeader(f)))) => {
                    Ok(Msg::NotLeader { leader: f.leader_id })
                }
                // (A change before this one still committing, or a leader
                // just elected whose first entry has yet to commit.)
                Ok(Err(RaftError::APIError(ClientWriteError::ChangeMembershipError(
                    openraft::errors::ChangeMembershipError::InProgress(_)
                    | openraft::errors::ChangeMembershipError::UncommittedLeaderLog(_),
                )))) if Instant::now() < deadline => {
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
    /// applied itself does not say so: it may be a removal of long ago, of
    /// a node added again since that has yet to read so.)
    /// Left running, it named itself the leader where it had led (its
    /// requests for the shard waited for that leader until they gave up),
    /// and a member that missed the change kept calling elections. A
    /// shard's is started again as any group is, when the shard is placed
    /// here again. `true` once nothing is left to do (shut down, or the
    /// group placed here again).
    fn retire_if_removed(&self, db: &str, group: Group) -> bool {
        if self.members(group).contains(&self.me()) {
            return true;
        }
        #[cfg(feature = "test-support")]
        while self.retire_held.load(Ordering::Acquire) && !self.stop.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let Some(raft) = self.raft(db, group) else { return true };
        // (A node added again reads in the log it is brought up to date with
        // that it was removed once: the leader writes to it, which it does
        // to no node left out. Shut down for it, its member of the catalog's
        // group was never started again, as the catalog it had stopped at
        // had no such node: `AddNode` waited out its time. Nor while nobody
        // can be asked: cut off, it asks again.)
        use openraft::Instant as _;
        let heard = raft.metrics().borrow_watched().last_leader_contact;
        if heard.is_some_and(|at| at.elapsed() < CONTACT_FRESH) {
            return false;
        }
        if !self.left_out_by_the_others(db, group) {
            return false;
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
        if self.members(group).contains(&self.me()) {
            return true;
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

    /// Retires, on a thread of its own, this node's member of a group if it
    /// was left out (see `retire_if_removed`): asked from the consensus
    /// runtime, whose threads the shutdown needs.
    pub(super) fn retire_later(&self, db: &str, group: Group) {
        let Some(this) = self.this.upgrade() else { return };
        // (One thread a group: it asks again until it is done.)
        if !self.retiring.lock().insert((db.to_string(), group)) {
            return;
        }
        let db = db.to_string();
        let key = (db.clone(), group);
        // Left out by joint members: given a few election timeouts first,
        // in which the leader commits the final members (were it to fail
        // before that, the next leader needs the old members' majority, this
        // node's vote among them).
        let joint = self.raft(&db, group).and_then(|r| self.left_out(&r)).unwrap_or(false);
        let grace = Duration::from_millis(self.config.election_timeout_ms * 4);
        let started = std::thread::Builder::new().name("saltydb-retire".into()).spawn(move || {
            if joint {
                std::thread::sleep(grace);
            }
            // Asked again while the catalog places the group elsewhere and
            // the change of its members is not known here to be made (the
            // catalog takes the placement first; a member that never hears
            // of the change learns it from the others).
            while !this.retire_if_removed(&db, group) && !this.stop.load(Ordering::Acquire) {
                std::thread::sleep(grace);
            }
            this.retiring.lock().remove(&(db, group));
        });
        if let Err(e) = started {
            self.retiring.lock().remove(&key);
            tracing::warn!(error = %e, "a group this node left is not shut down: its thread could not be started");
        }
    }
}
