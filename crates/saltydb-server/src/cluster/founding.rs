//! How a node gets its number: with the others as the cluster is founded, or as it is added to one that runs. A node without one takes part in nothing.
//!
//! One node founds the cluster, `Cluster.CatalogNode`. It numbers the nodes
//! of its list, tells each of the others its number, and once every one of
//! them has it on disk it writes down its own: with that the cluster is
//! founded. Before it, no number counts for anything, and another attempt
//! replaces them. Every node must answer: one that has lost its data folder
//! learns only from the others that this is no first start.

use super::*;

/// How often a cluster that is not founded yet is tried to be.
const FOUND_EVERY: Duration = Duration::from_millis(250);
/// How long a node is waited for that is asked for its number or given one
/// (it writes a file for each database).
const NUMBER_WAIT: Duration = Duration::from_secs(10);

/// The id of a cluster founded now: later ones are higher (a message of an
/// earlier attempt is told by it), and no two are the same.
pub(super) fn new_cluster(above: u64) -> u64 {
    let mut random = [0u8; 2];
    crate::auth::random_bytes(&mut random);
    let drawn = (saltydb_core::time::now_ms() << 16) | u64::from(u16::from_le_bytes(random));
    drawn.max(above.saturating_add(1))
}

impl Cluster {
    /// The cluster `cluster` as this node's list has it: the nodes numbered
    /// in its order.
    pub(super) fn listed(&self, cluster: u64) -> ClusterMembership {
        let config = &self.config;
        let id = |name: &str| config.nodes.iter().position(|n| n.id == name).map_or(0, |i| i as u64 + 1);
        ClusterMembership {
            cluster,
            next: config.nodes.len() as u64 + 1,
            nodes: config
                .nodes
                .iter()
                .map(|n| MemberNode { id: id(&n.id), name: n.id.clone(), address: n.address.clone() })
                .collect(),
            shards: (0..config.shard_count()).map(|s| config.replicas(s).iter().map(|n| id(&n.id)).collect()).collect(),
            lost: Vec::new(),
        }
    }

    /// Whether a database here is one of the cluster's: its groups run, or
    /// did, under this node's number.
    pub(super) fn has_place(&self, db: &str) -> bool {
        self.places.lock().get(db).is_some_and(Place::used)
    }

    /// Refuses databases that hold data although no group of theirs ran here.
    pub(super) fn refuse_old_data(&self, registry: &Registry) -> Result<()> {
        registry.databases().filter(|db| !self.has_place(db.name())).try_for_each(|db| refuse_data(db))
    }

    /// What this node waits for, where it is no node of a cluster yet, or a
    /// database of its is not founded.
    pub(crate) fn waiting(&self) -> String {
        let (me, founder) = (&self.config.node_id, &self.config.catalog_node);
        let why = self.waits.lock().clone();
        if !why.is_empty() {
            return why;
        }
        // (Told to be added, a node of a cluster would be emptied for nothing.)
        if self.held() != NO_NUMBER {
            return match self.membership.read().id_of(founder) {
                Some(_) => format!(
                    "the database is not founded yet: node {founder} (Cluster.CatalogNode) founds it once every node of the cluster runs and has it in its configuration, and its event log says which it waits for"
                ),
                None => format!(
                    "the database is not founded yet, and node {founder} (Cluster.CatalogNode), which would, is none of the cluster's nodes: name one of them as the CatalogNode in every node's configuration and start the nodes again"
                ),
            };
        }
        format!(
            "node {me} has no number in the cluster yet. Node {founder} (Cluster.CatalogNode) gives it one as the cluster starts for the first time, once every node runs; a cluster that runs already, as it is added (AddNode; a node whose data folders were emptied is removed first, RemoveNode)"
        )
    }

    /// Founds the cluster in the databases here that are in none, where this
    /// node is the one to: now if the others answer, else on a thread that
    /// tries until they do.
    pub(super) fn found_or_wait(self: &Arc<Self>, registry: &Arc<Registry>) -> Result<()> {
        if !self.config.is_catalog() {
            return Ok(());
        }
        let step = |cluster: &Arc<Cluster>, registry: &Registry| -> Result<bool> {
            let (founded, waits) = cluster.found(registry);
            for db in &founded {
                cluster.start_groups(db)?;
            }
            let why = waits.as_ref().map(text_of).unwrap_or_default();
            let was = std::mem::replace(&mut *cluster.waits.lock(), why.clone());
            if !why.is_empty() && why != was {
                tracing::warn!("the cluster is not founded yet: {why}");
            }
            Ok(waits.is_none())
        };
        if step(self, registry)? {
            return Ok(());
        }
        let (cluster, registry) = (Arc::downgrade(self), Arc::downgrade(registry));
        std::thread::Builder::new()
            .name("saltydb-founding".into())
            .spawn(move || loop {
                std::thread::sleep(FOUND_EVERY);
                let (Some(cluster), Some(registry)) = (cluster.upgrade(), registry.upgrade()) else { return };
                if cluster.stop.load(Ordering::Acquire) {
                    return;
                }
                match step(&cluster, &registry) {
                    Ok(true) => return,
                    Ok(false) => {}
                    Err(e) => tracing::error!(error = %e, "a consensus group could not be started"),
                }
            })
            .map(drop)
            .map_err(io_err)
    }

    /// Founds the cluster in every database here that is in none, with the
    /// nodes of this node's list, or those the cluster has by now where
    /// another database is founded already: those founded, and why others
    /// are not.
    fn found(&self, registry: &Registry) -> (Vec<Arc<Database>>, Option<Error>) {
        // (Not one that was, and is lost here.)
        let without: Vec<&Arc<Database>> =
            registry.databases().filter(|db| !self.has_place(db.name()) && !self.has_lost(db.name())).collect();
        if without.is_empty() {
            return (Vec::new(), None);
        }
        let m = match self.planned() {
            Ok(m) => m,
            Err(e) => return (Vec::new(), Some(e)),
        };
        let (mut founded, mut failed) = (Vec::new(), None);
        for db in without {
            match self.found_database(db, &m) {
                Ok(()) => founded.push(db.clone()),
                Err(e) => failed = Some(e),
            }
        }
        (founded, failed)
    }

    /// The nodes the cluster is to be founded with, once each has told that
    /// it is there.
    pub(super) fn planned(&self) -> Result<ClusterMembership> {
        let (used, joining) = {
            let places = self.places.lock();
            (places.values().any(Place::used), places.values().any(|p| p.joined && !p.used()))
        };
        if joining {
            return Err(io_err("this node is being added to a cluster that runs"));
        }
        let mut m = if used { self.membership() } else { self.listed(0) };
        let mut above = self.held().cluster;
        for (node, told) in self.each_other(&m, |_| Msg::Number)? {
            let Msg::NumberIs(told) = told else {
                return Err(io_err(format!("unexpected reply {}", told.kind())));
            };
            // (No first start: the others are told nothing. Told their
            // numbers all the same, a node that was just being added to the
            // cluster that runs, and was not in it yet, took this one.)
            if let Some(number) = told.used.filter(|_| !used) {
                return Err(io_err(format!("node {} is number {number} of a cluster already. {AFRESH}", node.name)));
            }
            above = above.max(told.held.cluster);
        }
        if !used {
            m.cluster = new_cluster(above);
        }
        Ok(m)
    }

    /// Founds the cluster `m` in one database: every other node has its
    /// number on disk before this one writes down its own.
    pub(super) fn found_database(&self, db: &Arc<Database>, m: &ClusterMembership) -> Result<()> {
        let me = &self.config.node_id;
        let number = m.id_of(me).ok_or_else(|| io_err(format!("node {me} is not one of the cluster's any more")))?;
        self.each_other(m, |n| Msg::TakeNumber {
            databases: vec![db.name().to_string()],
            number: n.id,
            membership: m.clone(),
            founding: true,
        })?;
        let _starting = self.starting.lock();
        self.unless_stopped()?;
        // (Changed while the others were told: planned again.)
        let (used, joining) = {
            let places = self.places.lock();
            (places.values().any(Place::used), places.values().any(|p| p.joined && !p.used()))
        };
        let now = self.membership();
        if joining || (used && (now.cluster, now.next) != (m.cluster, m.next)) {
            return Err(io_err("the cluster's nodes were changed meanwhile"));
        }
        refuse_data(db)?;
        let founds = m.shards_of(number).into_iter().map(Some).chain([None]).collect();
        self.write_down(std::slice::from_ref(db), number, m, false, &founds)
    }

    /// Asks every node of `m` but this one, all at once: what each answered,
    /// or what those that did not failed with. Where this node is one of a
    /// cluster already, so are they, and each is asked by its number,
    /// wherever it is found (see `Cluster::reach`): a node that moved was
    /// looked for at the address recorded only, where another one may run.
    fn each_other<'a>(
        &self,
        m: &'a ClusterMembership,
        msg: impl Fn(&MemberNode) -> Msg + Sync,
    ) -> Result<Vec<(&'a MemberNode, Msg)>> {
        let others: Vec<&MemberNode> = m.nodes.iter().filter(|n| n.name != self.config.node_id).collect();
        let numbered = self.places.lock().values().any(Place::used);
        let ask = |n: &MemberNode| match numbered {
            true => self.call(n.id, &msg(n), true, Wait::For(NUMBER_WAIT)),
            false => self.ask_unnumbered(n, &msg(n)),
        };
        let answers = saltydb_core::par::together(others.clone(), ask).into_iter();
        let answers: Vec<Result<Msg>> =
            answers.map(|a| a.unwrap_or_else(|_| Err(io_err("asking a node failed")))).collect();
        let failed: Vec<String> = others
            .iter()
            .zip(&answers)
            .filter_map(|(n, a)| {
                let (node, why) = (format!("node {}", n.name), text_of(a.as_ref().err()?));
                Some(if why.contains(&node) { why } else { format!("{node}: {why}") })
            })
            .collect();
        match failed.is_empty() {
            true => others.into_iter().zip(answers).map(|(n, a)| Ok((n, a?))).collect(),
            false => Err(io_err(failed.join("; "))),
        }
    }

    /// Asks a node about numbers, whichever it has, over a connection of its
    /// own.
    pub(super) fn ask_unnumbered(&self, node: &MemberNode, msg: &Msg) -> Result<Msg> {
        self.ask_whoever(&Peer::new(&MemberNode { id: 0, ..node.clone() }, None), msg)
    }

    /// Asks whichever node is at a peer's address, which has no number, about
    /// numbers.
    pub(super) fn ask_whoever(&self, peer: &Peer, msg: &Msg) -> Result<Msg> {
        let mut s = self.connect(peer).map_err(unsent)?;
        write_msg(&mut s, msg).map_err(unsent)?;
        let until = Instant::now() + NUMBER_WAIT;
        let over = || Instant::now() >= until || self.stop.load(Ordering::Acquire);
        let answer = read_reply(&mut s, || over().then(|| io_err("no answer in time")))?;
        match answer {
            Msg::Error(e) => Err(e),
            answer => Ok(answer),
        }
    }

    /// What this node answers `Msg::Number`.
    pub(super) fn number_is(&self) -> Msg {
        let registry = self.serving();
        let names = registry.iter().flat_map(|r| r.databases()).map(|db| db.name().to_string());
        let places = self.places.lock();
        let used = places.values().find(|p| p.used()).map(|p| p.number);
        let without = names.filter(|name| !places.contains_key(name)).collect();
        let of = |used| places.iter().filter(move |(_, p)| p.used() == used).map(|(name, _)| name.clone()).collect();
        let node = self.config.node_id.clone();
        Msg::NumberIs(NumberTold { node, held: self.held(), used, without, founded: of(true), given: of(false) })
    }

    /// Takes the number another node gives this one in these databases (see
    /// `Msg::TakeNumber`), which is on disk as this returns. No group is
    /// started: the first message for the number does that, and there is one
    /// only once the cluster was founded, or has the node. Refused where a
    /// group ran in such a database's folder already, whatever its number: a
    /// folder has one number for good, and never begins again.
    pub(super) fn take_number(
        &self,
        from: &str,
        databases: &[String],
        number: NodeId,
        m: &ClusterMembership,
        founding: bool,
    ) -> Result<()> {
        let me = &self.config.node_id;
        let refused = |why: String| Err(io_err(format!("node {me} takes no number from node {from}: {why}")));
        let registry = self.serving().ok_or_else(|| io_err("not serving"))?;
        let _starting = self.starting.lock();
        self.unless_stopped()?;
        m.may_follow(None)?;
        if m.node(number).is_none_or(|n| n.name != *me) {
            return refused(format!("number {number} is another node's"));
        }
        if founding && *from != self.config.catalog_node {
            return refused(format!(
                "the node that founds its cluster is node {} (Cluster.CatalogNode): every node must name the same one",
                self.config.catalog_node
            ));
        }
        if self.config.shards > 0 && self.config.shards as usize != m.shards.len() {
            return refused(format!(
                "its Cluster.Shards is {}, and the cluster has {}",
                self.config.shards,
                m.shards.len()
            ));
        }
        if let Some(db) = databases.iter().find(|db| self.has_lost(db)) {
            return refused(self.lost(db));
        }
        let (new, held) = (Numbered { cluster: m.cluster, number }, self.held());
        let mut given = Vec::new();
        {
            let places = self.places.lock();
            if places.values().any(Place::used) {
                if new != held {
                    return refused(format!("it is number {} of a cluster already. {AFRESH}", held.number));
                }
                let next = self.membership.read().next;
                if founding && m.next != next {
                    return refused(format!("the cluster's nodes were changed since ({next}, not {})", m.next));
                }
            } else if founding && places.values().any(|p| p.joined) {
                return refused("it is being added to a cluster that runs".into());
            } else if (founding && new.cluster < held.cluster)
                || (new.cluster == held.cluster && new.number < held.number)
            {
                return refused("it was given a later one".into());
            }
            for name in databases {
                let Some(db) = registry.get(name) else {
                    return refused(format!("it has no database '{name}'"));
                };
                match places.get(db.name()).filter(|p| p.used()) {
                    // (The same request once more.)
                    Some(_) if !founding => {}
                    Some(_) => return refused(format!("database '{name}' is in a cluster there. {AFRESH}")),
                    None => {
                        refuse_data(db)?;
                        given.push(db.clone());
                    }
                }
            }
        }
        let founds = if founding { m.shards_of(number).into_iter().map(Some).collect() } else { BTreeSet::new() };
        self.write_down(&given, number, m, !founding, &founds)
    }

    /// Writes a number down in the folders of databases that have none, or
    /// one of no use, and takes it up. (Under `starting`.)
    pub(super) fn write_down(
        &self,
        databases: &[Arc<Database>],
        number: NodeId,
        m: &ClusterMembership,
        joined: bool,
        founds: &BTreeSet<Group>,
    ) -> Result<()> {
        let new = Numbered { cluster: m.cluster, number };
        let counted = {
            let mut places = self.places.lock();
            let counted = places.values().any(Place::used);
            // (Those of another number, of no use, go first: found beside
            // this one at the next start, the node would have none.)
            let others: Vec<String> =
                places.iter().filter(|(_, p)| p.held() != new).map(|(name, _)| name.clone()).collect();
            for name in others {
                if let Ok(db) = self.database(&name) {
                    Place::remove(&db)?;
                }
                places.remove(&name);
            }
            for db in databases {
                self.catalogs_led.lock().remove(db.name());
                let place = Place {
                    name: self.config.node_id.clone(),
                    number,
                    membership: m.clone(),
                    joined,
                    founds: founds.clone(),
                    started: BTreeSet::new(),
                    caught_up: false,
                    counted: m.nodes.clone(),
                    gone: BTreeMap::new(),
                    had: BTreeSet::new(),
                    names: BTreeMap::new(),
                    lost: Vec::new(),
                    out: None,
                    removed: false,
                };
                place.write(db)?;
                places.insert(db.name().to_string(), place);
            }
            counted
        };
        if !counted {
            self.take_up(new, m, &m.nodes);
        }
        let m = self.membership();
        databases.iter().for_each(|db| self.place_shards(db, &m));
        Ok(())
    }

    /// Whether any database here is one of the cluster's (tests: see
    /// `testkit::node_started`).
    #[cfg(feature = "test-support")]
    pub(crate) fn has_places(&self) -> bool {
        self.places.lock().values().any(Place::used)
    }

    /// Whether nothing was written yet to the databases here.
    #[cfg(feature = "test-support")]
    pub(crate) fn is_new(&self, registry: &Registry) -> bool {
        let shards = self.membership().shards.len() as u32;
        registry.databases().all(|db| db.last_lsn() <= 2 && (0..shards).all(|s| db.applied_lsn(Some(s)) <= 2))
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    /// Whether every database here is founded, its catalog filled as far as
    /// a leader's first entry, and that leader known; `first`: and each shard
    /// here led by the first of its nodes, as after a founding.
    #[cfg(feature = "test-support")]
    pub(crate) fn is_ready(&self, registry: &Registry, first: bool) -> bool {
        let m = self.membership();
        let leader = |db: &Database, group| self.raft(db.name(), group).and_then(|r| self.raft_leader(&r));
        registry.databases().all(|db| {
            self.closed(db).is_none()
                && leader(db, None).is_some()
                && (!first
                    || m.shards_of(self.me())
                        .iter()
                        .all(|s| leader(db, Some(*s)) == m.shards[*s as usize].first().copied()))
        })
    }

    /// Why a database is not served by this node yet (`None`: it is). It
    /// is once its catalog was as far as its leader's one time, which the
    /// node's folder keeps: until then it is empty or half there, and its
    /// users are those of an empty one. (Served from a node on its way into
    /// the cluster, or one whose folder was emptied, it was a model without
    /// anything in it, and the first administrator signed in to it with the
    /// password of the configuration.) A node that was that far serves what
    /// it has, though nobody else runs.
    pub(crate) fn closed(&self, db: &Database) -> Option<String> {
        if self.is_out() {
            return self.out_text();
        }
        if self.is_removed() {
            return Some(self.removed_text());
        }
        // (One that has a number and is not founded has yet to hear of it.)
        let place = self.places.lock().get(db.name()).map(|p| (p.caught_up, p.number));
        let number = match place {
            None if self.has_lost(db.name()) => return Some(self.lost(db.name())),
            None => return Some(self.waiting()),
            Some((true, _)) => return None,
            Some((false, number)) => number,
        };
        if !self.catalog_is_whole(db) {
            return Some(format!(
                "node {} is number {number} of the cluster and has yet to get the model from the others",
                self.config.node_id
            ));
        }
        let mut places = self.places.lock();
        if let Some(place) = places.get_mut(db.name()) {
            place.caught_up = true;
            if let Err(e) = place.write(db) {
                // (Open for as long as this node runs.)
                tracing::warn!(database = db.name(), error = %e, "that this node has the model is not written down");
            }
        }
        None
    }

    /// Whether the catalog here is as far as its leader had committed when
    /// this node first heard so (see `catalog_led`), or this node leads it
    /// and has applied an entry of its own.
    fn catalog_is_whole(&self, db: &Database) -> bool {
        let Some(raft) = self.raft(db.name(), None) else { return false };
        let led = {
            let m = raft.metrics();
            let m = m.borrow_watched();
            let own = m.last_applied.filter(|at| at.leader_id.term == m.current_term);
            own.filter(|_| m.state == openraft::ServerState::Leader).map(|at| at.index)
        };
        let told = || self.catalogs_led.lock().get(db.name()).copied();
        led.or_else(told).is_some_and(|at| db.visible_catalog() >= at)
    }

    /// Notes how far a catalog's leader had committed as this node first took
    /// entries of it: all there was before is no further. Of a leader only
    /// that has committed an entry of its own term, as one just elected does
    /// not know how far the one before it got. (The first word counts: the
    /// last one runs ahead of this node while the model is changed.)
    pub(super) fn catalog_led(&self, db: &str, committed: u64) {
        let mut led = self.catalogs_led.lock();
        if !led.contains_key(db) {
            led.insert(db.to_string(), committed);
        }
    }

    /// Opens the databases that have come as far, asked for or not: a node
    /// that is stopped before anyone asked serves them at its next start.
    pub(super) fn open_databases(&self) {
        let behind = |db: &&Arc<Database>| self.places.lock().get(db.name()).is_some_and(|p| p.used() && !p.caught_up);
        let Some(registry) = self.serving() else { return };
        for db in registry.databases().filter(behind) {
            let _ = self.closed(db);
        }
    }

    fn unless_stopped(&self) -> Result<()> {
        match self.stop.load(Ordering::Acquire) {
            true => Err(io_err("the node stops")),
            false => Ok(()),
        }
    }

    /// Starts this node's groups of a database it has a number in.
    pub(super) fn start_groups(self: &Arc<Self>, db: &Arc<Database>) -> Result<()> {
        let shards = self.membership().shards_of(self.me());
        std::iter::once(None).chain(shards.into_iter().map(Some)).try_for_each(|g| start_group(self, db, g, None))
    }

    /// The groups of a database that the first message for this node's
    /// number starts: the catalog's, and those the node sets up. (No other
    /// node may have such a shard, and nobody would write to it here.)
    pub(super) fn begins(&self, db: &str) -> Vec<Group> {
        let places = self.places.lock();
        let Some(place) = places.get(db) else { return Vec::new() };
        let begins: BTreeSet<Group> = place.founds.iter().copied().chain([None]).collect();
        begins.difference(&place.started).copied().collect()
    }
}

/// An error's text, without the kind where it is one between nodes.
pub(super) fn text_of(e: &Error) -> String {
    match e {
        Error::Cluster { message, .. } => message.clone(),
        other => other.to_string(),
    }
}

/// What to do about a node whose folders are not those the cluster knows.
const AFRESH: &str = "Where one of the two lost its data folders, remove that node (RemoveNode), empty all its data folders, start it and add it again (AddNode); where that is refused because a group has lost one of its two copies: DeclareNodeLost, through another node";
