//! Start-up and the server side: the consensus groups started on a node, and the requests of other nodes served.

use super::*;

/// Starts the peer listener and this node's consensus groups.
pub fn start(registry: &Arc<Registry>, cluster: &Arc<Cluster>) -> Result<()> {
    let _ = cluster.registry.set(Arc::downgrade(registry));
    let cfg = cluster.config();
    // A membership recorded in a catalog (nodes joined or left since) is
    // what counts.
    let recorded = members::newest(registry.databases().cloned().collect());
    cluster.refuse_old_data(registry)?;
    // (Before this node listens: nobody declared lost is let in.)
    cluster.learn_the_lost();
    cluster.keep_known();
    for db in registry.databases().filter(|db| cluster.has_lost(db.name())) {
        tracing::error!("{}", cluster.lost(db.name()));
    }
    let listen = match &cfg.listen {
        Some(l) => l.clone(),
        None => cfg.node(&cfg.node_id).map(|n| n.address.clone()).unwrap_or_default(),
    };
    // (A certificate that cannot be read, or does not name this node, stops
    // the start.)
    let tls = cluster.peer_tls()?;
    // (Without TLS between machines the configuration was refused, unless
    // `Cluster.AllowUnencrypted` asked for it: said at every start.)
    let in_clear = cfg.unencrypted_addresses();
    if !in_clear.is_empty() {
        tracing::warn!(
            addresses = %in_clear.join(", "),
            "the nodes of the cluster speak without TLS (Cluster.AllowUnencrypted): what they send each other, the cells and the model, is readable on the network between them; give every node Cluster.Tls"
        );
    }
    cluster.refuse_a_copy(recorded.as_ref().unwrap_or(&cluster.membership()))?;
    let listener =
        TcpListener::bind(&listen).map_err(|e| Error::Config(format!("cannot bind peer address {listen}: {e}")))?;
    listener.set_nonblocking(true).map_err(io_err)?;
    tracing::info!(address = %listen, node = %cfg.node_id, "cluster peer protocol listening");
    // The other nodes' clocks, compared with this one's now and then.
    let watched = Arc::downgrade(cluster);
    let clocks = std::thread::Builder::new().name("saltydb-clocks".into()).spawn(move || loop {
        std::thread::sleep(CLOCK_EVERY);
        match watched.upgrade() {
            Some(c) if !c.stop.load(Ordering::Acquire) => {
                c.measure_clocks();
                c.meet_the_lost();
            }
            _ => return,
        }
    });
    if let Err(e) = clocks {
        tracing::warn!(error = %e, "the nodes' clocks are not compared: its thread could not be started");
    }
    // The cube ownerships of the shards this node comes to lead, taken up
    // as it does (a grant or write that comes first waits for them).
    let watched = Arc::downgrade(cluster);
    let owners = std::thread::Builder::new().name("saltydb-owners".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_millis(100));
        match watched.upgrade() {
            Some(c) if !c.stop.load(Ordering::Acquire) => {
                c.settle_led();
                c.open_databases();
            }
            _ => return,
        }
    });
    if let Err(e) = owners {
        tracing::warn!(error = %e, "ownerships are taken up by a new leader with its first write, and a database is open to its next start only once somebody asked for it: their thread could not be started");
    }
    let c = cluster.clone();
    let handshakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let peers = Arc::new(PeerSlots::default());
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
                    if peers.full() {
                        peers.refuse(Instant::now());
                        drop(stream);
                        continue;
                    }
                    if handshakes.fetch_add(1, Ordering::AcqRel) >= MAX_HANDSHAKES {
                        handshakes.fetch_sub(1, Ordering::AcqRel);
                        drop(stream);
                        continue;
                    }
                    let (c, handshakes, peers, tls) = (c.clone(), handshakes.clone(), peers.clone(), tls.clone());
                    // (On a thread used again: see `thread_pool`.)
                    let threads = c.peer_threads.clone();
                    let _ = threads.run(move || serve(stream, tls, c, handshakes, peers, PEER_FRAME_TIMEOUT));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => {
                    tracing::warn!(error = %e, "peer accept failed");
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        })
        .map_err(io_err)?;

    if let Some(why) = cluster.out_text() {
        tracing::error!("{why}.");
    }
    cluster.meet_the_others();
    if cluster.is_out() {
        return Ok(());
    }
    if let Some(m) = recorded {
        cluster.apply_membership(&m);
    }
    let started =
        registry.databases().filter(|db| cluster.has_place(db.name())).try_for_each(|db| cluster.start_groups(db));
    // (Found out meanwhile: it stands still.)
    if cluster.is_out() {
        return Ok(());
    }
    started?;
    cluster.found_or_wait(registry)?;
    // (Said here: who asks for the database is not told.)
    for db in registry.databases() {
        if let Some(why) = cluster.closed(db) {
            tracing::info!(database = db.name(), "the database is not served by this node yet: {why}");
        }
    }
    Ok(())
}

/// Longest wait for a node to acknowledge a piece of a snapshot (the last
/// one: to install it). A node that cannot be reached fails at once; this
/// only bounds one that accepted the piece and went silent.
pub(super) const SNAPSHOT_PIECE_TIMEOUT_MS: u64 = 10 * 60 * 1000;

/// Starts a consensus group of a database on this node; a fresh group is
/// set up with its members where this node is one that does so, otherwise its
/// leader fills it. The founder of the cluster sets up the catalog's, and
/// each of a shard's first nodes the shard's, all with the same first entry:
/// a node that is late, with that entry alone, gets no vote of one that has
/// more. (Set up by the first of them only, a shard had no leader ever where
/// that node died before it had spoken to the others.) It is set up before
/// any message reaches it.
/// `addressed`: the number the message is for that starts it. (Looked at
/// here once more: the node may have got another since the message came, and
/// the group would answer it under that one.)
pub(super) fn start_group(
    cluster: &Arc<Cluster>,
    db: &Arc<Database>,
    group: Group,
    addressed: Option<NodeId>,
) -> Result<()> {
    let cfg = cluster.config();
    // One group started at a time, and looked for again once it is this
    // one's turn: a node given a shard started its group as the membership
    // was applied and as the first entry for it came, both at once, two
    // groups writing the same files (a vote's file renamed away under the
    // other: the group stopped on the node, and the shard's change of
    // members waited out its time).
    let _starting = cluster.starting.lock();
    if cluster.is_out() {
        return Err(io_err("this node was declared lost for good, and takes part in nothing"));
    }
    let held = cluster.me();
    if let Some(to) = addressed.filter(|to| *to != held) {
        return Err(unsent(io_err(format!("this node is number {held} of its cluster, not number {to}"))));
    }
    if cluster.raft(db.name(), group).is_some() {
        return Ok(());
    }
    // (The node stops: its groups were taken, under this lock, and one
    // started now would not be stopped.)
    if cluster.stop.load(Ordering::Acquire) {
        return Err(io_err("cluster stopped"));
    }
    let raft_config = Arc::new(
        openraft::Config {
            cluster_name: format!("{} {}", cfg.node_id, group_name(db.name(), group)),
            // A follower looks for a new leader when it has not heard from
            // the leader for the lease (the longest election timeout) plus
            // its own election timeout, drawn between the two: 0.75 to 1 s
            // with the default of 250 ms. A heartbeat every 100 ms.
            heartbeat_interval: 100.min(cfg.election_timeout_ms * 2 / 5),
            election_timeout_min: cfg.election_timeout_ms,
            election_timeout_max: cfg.election_timeout_ms * 2,
            // By the size of the log unless a number of entries is
            // configured (see `watch_log_size`).
            snapshot_policy: match cfg.snapshot_every_entries {
                0 => openraft::SnapshotPolicy::Never,
                n => openraft::SnapshotPolicy::LogsSinceLast(n),
            },
            max_in_snapshot_log_to_keep: cfg.log_entries_to_keep,
            purge_batch_size: match cfg.snapshot_every_entries {
                0 => 256,
                n => n.min(256),
            },
            // How long a piece of a snapshot may take to be acknowledged.
            // The last piece is acknowledged once the receiver has installed
            // the snapshot (a shard's runs: seconds to minutes); with the
            // library's 200 ms the sender gave up, sent the piece again, was
            // told the stream did not match and started over, until an
            // install happened to finish in time (a replica three entries
            // behind took 7 to over 30 s to catch up, for 90,000 cells).
            install_snapshot_timeout: SNAPSHOT_PIECE_TIMEOUT_MS,
            snapshot_max_chunk_size: SNAPSHOT_PIECE_BYTES as u64,
            // A follower that lost entries it had acknowledged (the end of
            // a log that is not synced, `SyncMode: Never`, at a crash) is
            // sent them again; without this its leader stops on finding it
            // behind what it acknowledged.
            allow_log_reversion: Some(true),
            // A member that hears no leader asks the others first whether
            // they would vote for it, and raises its term only where a
            // majority would (see `elections`).
            enable_pre_vote: Some(true),
            ..Default::default()
        }
        .validate()
        .map_err(|e| Error::Config(format!("consensus configuration: {e}")))?,
    );
    // Not while the member shut down here before still applies what it had
    // begun: two of them writing the same files, one found a file of the
    // other's gone, and the group stopped on this node for good (the node
    // never caught up, and the change of members that placed the shard back
    // here waited out its time). It is started by its leader's next message.
    // (Not waited for: what it applies may wait for the catalog, whose
    // change of the membership is what may be starting the group here.)
    let key = (db.name().to_string(), group);
    let working = Arc::new(());
    {
        let mut members = cluster.working.lock();
        if members.get(&key).is_some_and(|w| w.strong_count() > 0) {
            return Err(io_err(format!("{} is still being shut down here", group_name(db.name(), group))));
        }
        members.insert(key, Arc::downgrade(&working));
    }
    #[cfg(test)]
    let dir = crate::raft::group_dir(db, group);
    let (log, first) = cluster.open_log(db, group)?;
    cluster.keep_known();
    if log.is_empty() && db.applied_lsn(group) > 0 {
        return Err(Error::Config(format!(
            "database '{}' holds data from before it joined the cluster; start cluster nodes with empty data directories",
            db.name()
        )));
    }
    // A shard is set up by the first of its nodes, which asks for the votes
    // of the others at once. The others write down what that one does, so
    // that it is as if they had it from there: were it to die before it
    // spoke to them, they elect another.
    let first = match first {
        Some(members) if group.is_some() && members.first() != Some(&held) => {
            log.begin(&members).map_err(io_err)?;
            None
        }
        first => first,
    };
    #[cfg(test)]
    STARTED.lock().push(dir.clone());
    let sized = (cfg.snapshot_every_entries == 0).then(|| (log.clone(), cfg.snapshot_after_log_bytes()));
    let sm = StateMachine { db: Arc::downgrade(db), group, log: log.clone(), working };
    let log_of_group = log.clone();
    let net = NetFactory { cluster: Arc::downgrade(cluster), db: db.name().to_string(), group };
    let id = cluster.me();
    let raft = cluster
        .run(async move { Raft::new(id, raft_config, net, log, sm).await })?
        .map_err(|e| io_err(format!("cannot start consensus group: {e}")))?;
    if let Some(members) = first {
        let members = crate::raft::members(&members);
        let r = raft.clone();
        use openraft::errors::InitializeError::NotAllowed;
        match cluster.run(async move { r.initialize(members).await })? {
            // (Set up already, as the node stopped after it.)
            Ok(()) | Err(RaftError::APIError(NotAllowed(_))) => {}
            Err(e) => return Err(io_err(format!("cannot set up {}: {e}", group_name(db.name(), group)))),
        }
    }
    if let Some((log, after)) = sized {
        cluster.handle.spawn(watch_log_size(raft.clone(), log, after));
    }
    let timeout = Duration::from_millis(cfg.election_timeout_ms);
    let campaign = Arc::new(elections::Campaign { level: lost::Level::of(&log_of_group), ..Default::default() });
    cluster.campaigns.lock().insert((db.name().to_string(), group), campaign.clone());
    let of = (db.name().to_string(), group);
    cluster.handle.spawn(elections::space_elections(
        Arc::downgrade(cluster),
        raft.clone(),
        log_of_group.clone(),
        campaign.clone(),
        timeout,
        of,
    ));
    // A group that stops on this node (a storage error) takes part in nothing
    // more until the server restarts: said, not left silent (robustness D1).
    let watched = raft.clone();
    let level = campaign.level.clone();
    let name = group_name(db.name(), group);
    let stopping = Arc::downgrade(cluster);
    let database = db.name().to_string();
    cluster.handle.spawn(async move {
        let mut metrics = watched.metrics();
        // (Whether this member was found left out of the group: see
        // `Cluster::retire_if_removed`. Asked as it is found left out, again
        // each time after it was taken back in; the catalog asks again when
        // it places the shard elsewhere after the group's change. A member
        // started from its log as the shard is placed back here is found
        // left out at once, and kept: were that the only time asked, a later
        // change dropping it again would leave it running.)
        let mut left = false;
        let mut was = None;
        loop {
            if metrics.changed().await.is_err() {
                return;
            }
            if let Some(c) = stopping.upgrade() {
                let m = metrics.borrow_watched();
                let now = Some((m.state, m.current_term, m.current_leader));
                if now != was {
                    c.story.tell(|| {
                        format!("{name}: {:?} in term {}, leader {:?}", m.state, m.current_term, m.current_leader)
                    });
                    was = now;
                }
                let own = m.last_applied.is_some_and(|at| at.leader_id.term == m.current_term);
                if own && m.state == openraft::ServerState::Leader {
                    level.set_level();
                }
            }
            let state = metrics.borrow_watched().running_state.clone();
            match state {
                Ok(()) => {
                    if let Some(c) = stopping.upgrade() {
                        let now = c.left_out(&watched).is_some();
                        if now && !left {
                            c.retire_later(&database, group);
                        }
                        left = now;
                    }
                }
                Err(openraft::errors::Fatal::Stopped) => return,
                // (The node stops: entries held for a snapshot's install
                // are refused, and the group ends with a storage error.)
                Err(_) if stopping.upgrade().is_none_or(|c| c.stop.load(Ordering::Acquire)) => {
                    #[cfg(test)]
                    WATCHED.lock().push((dir, None));
                    return;
                }
                Err(e) => {
                    #[cfg(test)]
                    WATCHED.lock().push((dir, Some(format!("{name}: {e}"))));
                    tracing::error!(group = %name, error = %e, "a consensus group stopped on this node: it serves and votes no more until the server restarts");
                    return;
                }
            }
        }
    });
    let held = log_of_group.held_flag();
    cluster.logs.lock().insert((db.name().to_string(), group), log_of_group);
    cluster.groups.write().insert((db.name().to_string(), group), (raft, held));
    Ok(())
}

/// The directories groups were started on (tests: how many times each).
#[cfg(test)]
pub(super) static STARTED: Mutex<Vec<std::path::PathBuf>> = Mutex::new(Vec::new());

/// The directories of the groups that stopped with an error, and what was
/// told of it, if it was (tests).
#[cfg(test)]
pub(super) static WATCHED: Mutex<Vec<(std::path::PathBuf, Option<String>)>> = Mutex::new(Vec::new());

#[cfg(test)]
pub(super) fn started_at(dir: &std::path::Path) -> usize {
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
        let (written, image) = crate::raft::on_disk(|| log.since_snapshot());
        if written >= after.max(image) {
            if raft.trigger().snapshot().await.is_err() {
                return;
            }
            // Time for it to be built before the log is looked at again.
            tokio::time::sleep(Duration::from_secs(4)).await;
        } else if raft.metrics().borrow_watched().running_state.is_err() {
            return;
        }
    }
}

impl Cluster {
    /// Takes a piece of a snapshot a group's leader sends (see
    /// `Msg::Snapshot`): written to the transfer's own files, and with the
    /// last piece the snapshot is handed to the group's consensus, which
    /// installs it (or does not: this node has its entries already) before
    /// the piece is answered. A transfer is given up, and its files
    /// removed, when a piece of it fails or does not follow the one before
    /// it, when another transfer for the group begins, and when its
    /// snapshot is not installed.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn receive_piece(
        &self,
        db: &str,
        group: Group,
        raft: Raft,
        id: u64,
        offset: u64,
        bytes: Vec<u8>,
        end: Option<Box<SnapshotEnd>>,
    ) -> Result<Msg> {
        use tokio::io::{AsyncSeekExt, AsyncWriteExt};
        let key = (db.to_string(), group);
        let mut transfer = if offset == 0 {
            let log = self.logs.lock().get(&key).cloned().ok_or_else(|| io_err("the group is not started here"))?;
            // (The one before it first: its files are closed and removed.)
            drop(self.receiving.lock().remove(&key));
            let data = log.receive_snapshot().map_err(io_err)?;
            let Some((d, p)) = data.received() else { return Err(io_err("a snapshot is received into files")) };
            let files = (d.to_path_buf(), p.to_path_buf());
            Transfer { id, next: 0, data: Some(data), files, log }
        } else {
            let mut receiving = self.receiving.lock();
            match receiving.remove(&key) {
                Some(t) if t.id == id && t.next == offset => t,
                // (A piece of a transfer given up for this one: this one goes on.)
                Some(t) if t.id != id => {
                    receiving.insert(key, t);
                    return Err(io_err(format!("transfer {id:x} of a snapshot was given up for a later one")));
                }
                Some(t) => {
                    drop(receiving);
                    let expected = t.next;
                    drop(t);
                    return Err(io_err(format!(
                        "a piece of a snapshot at offset {offset} where {expected} was expected: the transfer is given up"
                    )));
                }
                None => return Err(io_err(format!("no transfer {id:x} of a snapshot is under way"))),
            }
        };
        let Some(mut data) = transfer.data.take() else { return Err(io_err("the transfer was given up")) };
        let len = bytes.len() as u64;
        let last = end.is_some();
        let written = self.run(async move {
            data.seek(std::io::SeekFrom::Start(offset)).await?;
            data.write_all(&bytes).await?;
            if last {
                data.shutdown().await?;
            }
            std::io::Result::Ok(data)
        })?;
        // (An error drops the transfer: its files go.)
        let data = written.map_err(io_err)?;
        transfer.next = offset + len;
        let Some(end) = end else {
            transfer.data = Some(data);
            self.keep_receiving(key, transfer)?;
            return Ok(Msg::SnapshotPiece);
        };
        let SnapshotEnd { vote, meta, bytes } = *end;
        if bytes != transfer.next {
            return Err(io_err(format!(
                "a snapshot of {bytes} bytes arrived as {}: the transfer is given up",
                transfer.next
            )));
        }
        let installed =
            self.run(async move { raft.install_full_snapshot(vote, Snapshot { meta, snapshot: data }).await })?;
        // (Its files go unless they are the group's snapshot now.)
        drop(transfer);
        match installed {
            Ok(r) => Ok(Msg::SnapshotOk(r)),
            Err(e) => Err(io_err(e)),
        }
    }

    /// Puts a transfer back once a piece of it is written, unless another
    /// transfer for the group began while the piece was written (the
    /// leader gave up waiting for it): that one goes on, and this one is
    /// given up with its files. Put back over it, it gave up the later
    /// transfer, removing the files its pieces had been written to.
    pub(super) fn keep_receiving(&self, key: (String, Group), transfer: Transfer) -> Result<()> {
        let mut receiving = self.receiving.lock();
        if receiving.contains_key(&key) {
            drop(receiving);
            let id = transfer.id;
            drop(transfer);
            return Err(io_err(format!("transfer {id:x} of a snapshot was given up for a later one")));
        }
        receiving.insert(key, transfer);
        Ok(())
    }
}

/// The consensus of the group a message is for, started here if it is not
/// yet (a node added to a shard group hears from its leader first), with
/// its log's flag of entries held (see `Cluster::refuse_while_held`). `to`:
/// the number the message is for.
pub(super) fn raft_for(cluster: &Cluster, db: &str, group: Group, to: NodeId) -> Result<(Raft, Arc<AtomicBool>)> {
    if let Some(g) = cluster.group(db, group) {
        return Ok(g);
    }
    let database = cluster.database(db)?;
    let this = cluster.this.upgrade().ok_or_else(|| io_err("cluster stopped"))?;
    for group in cluster.begins(database.name()) {
        start_group(&this, &database, group, Some(to))?;
    }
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
    // Nor once the group is placed elsewhere (the catalog's: the node was
    // removed): a member shut down as it left the group
    // (`Cluster::retire_if_removed`) is not started again by a message sent
    // before the change.
    if !cluster.members(group).contains(&cluster.me()) {
        return Err(io_err(format!("{} is no longer held here", group_name(db, group))));
    }
    start_group(&this, &database, group, Some(to))?;
    cluster.group(db, group).ok_or_else(|| io_err(format!("{} is not running here", group_name(db, group))))
}

pub(super) const MAX_PEER_CONNECTIONS: usize = 512;
pub(super) const PEER_FRAME_TIMEOUT: Duration = Duration::from_secs(30);
/// How often at most a warning says peer connections were refused for
/// being past `MAX_PEER_CONNECTIONS` (a burst of them is one warning).
pub(super) const PEER_REFUSALS_WARN_EVERY: Duration = Duration::from_secs(60);

/// The peer connections being served (each holds a thread), and those
/// refused for being past `MAX_PEER_CONNECTIONS`.
#[derive(Default)]
pub(super) struct PeerSlots {
    active: std::sync::atomic::AtomicUsize,
    /// Refused since the last warning, and when that was.
    refused: Mutex<(u64, Option<Instant>)>,
}

impl PeerSlots {
    pub(super) fn active(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }

    fn full(&self) -> bool {
        self.active() >= MAX_PEER_CONNECTIONS
    }

    /// A slot for a connection that has shown the secret, kept while the
    /// answer lives; `None` (counted as refused) past the cap.
    pub(super) fn take(self: &Arc<Self>, now: Instant) -> Option<ActivePeer> {
        if self.active.fetch_add(1, Ordering::AcqRel) >= MAX_PEER_CONNECTIONS {
            self.active.fetch_sub(1, Ordering::AcqRel);
            self.refuse(now);
            return None;
        }
        Some(ActivePeer(self.clone()))
    }

    /// Counts a connection refused for the cap and warns of it, once in
    /// `PEER_REFUSALS_WARN_EVERY` with the number refused since the last
    /// warning. Whether it warned.
    pub(super) fn refuse(&self, now: Instant) -> bool {
        let mut refused = self.refused.lock();
        refused.0 += 1;
        if refused.1.is_some_and(|at| now.saturating_duration_since(at) < PEER_REFUSALS_WARN_EVERY) {
            return false;
        }
        tracing::warn!(
            refused = refused.0,
            limit = MAX_PEER_CONNECTIONS,
            "peer connections refused: this node serves this many other-node connections at once already (each holds a thread); a node that opens connections without end, or a cluster that needs more, is worth a look"
        );
        *refused = (0, Some(now));
        true
    }
}

pub(super) struct ActivePeer(Arc<PeerSlots>);

impl Drop for ActivePeer {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A connection of another node while it is served: closed when this node
/// stops, whatever its request waits for. (A request for a cube another
/// transaction held was waited out here after the node had stopped, for
/// `LockWaitSeconds`, by a process that went on: a node started again in it
/// led the shard again, the node that had asked saw no change of leader, and
/// its run went without the cube.)
struct Served<'a>(&'a Cluster, u64);

impl Served<'_> {
    /// `None`: the node stops, or the connection is gone.
    fn new<'a>(cluster: &'a Cluster, s: &TcpStream) -> Option<Served<'a>> {
        let s = s.try_clone().ok()?;
        let mut served = cluster.served.lock();
        // (Looked at under the lock: `stop` says so before it closes them.)
        if cluster.stop.load(Ordering::Acquire) {
            return None;
        }
        served.0 += 1;
        let id = served.0;
        served.1.insert(id, s);
        Some(Served(cluster, id))
    }
}

impl Drop for Served<'_> {
    fn drop(&mut self) {
        self.0.served.lock().1.remove(&self.1);
    }
}

/// Serves a connection another node opened: its handshake, then its
/// requests, each of whose frames must come whole within `frame_timeout`.
pub(super) fn serve(
    s: TcpStream,
    tls: Option<Arc<PeerTls>>,
    cluster: Arc<Cluster>,
    handshakes: Arc<std::sync::atomic::AtomicUsize>,
    peers: Arc<PeerSlots>,
    frame_timeout: Duration,
) {
    let _ = s.set_nonblocking(false);
    let _ = s.set_nodelay(true);
    watch_peer(&s);
    let served = Served::new(&cluster, &s);
    // (The TLS handshake and the secret's, within one deadline.)
    let deadline = Instant::now() + HANDSHAKE_DEADLINE;
    let wire = match tls {
        None => Ok(Wire::Plain(s)),
        Some(tls) => tls.accept(s, deadline),
    };
    let admitted = match wire {
        Ok(mut wire) => admit(&mut wire, &cluster, deadline).map(|caller| (wire, caller)),
        Err(_) => None,
    };
    handshakes.fetch_sub(1, Ordering::AcqRel);
    let (Some((mut s, caller)), Some(_served)) = (admitted, served) else { return };
    let Some(_active) = peers.take(Instant::now()) else { return };
    let mut stopped = || cluster.stop.load(Ordering::Acquire).then(|| io_err("the node stops"));
    loop {
        // (The next request waited for until the node stops; once it has
        // begun, its frame comes whole within the frame's time.)
        let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
        let mut len = [0u8; 4];
        if fill(&mut s, &mut len[..1], &mut stopped).is_err() {
            return;
        }
        let _ = s.set_read_timeout(Some(frame_timeout));
        let read =
            fill(&mut s, &mut len[1..], &mut timed_out).and_then(|()| read_body(&mut s, len, MAX_FRAME, timed_out));
        let Ok(msg) = read else { return };
        // (One declared lost since it connected is told so as it connects
        // again.)
        if cluster.stop.load(Ordering::Acquire) || cluster.is_lost(caller.number) {
            return;
        }
        cluster.heard_from(caller.number, true);
        // (Looked at with every request, not only as the connection is
        // opened: the connection stays as this node becomes another.)
        let reply = cluster.is_for_us(&caller, &msg).and_then(|()| match msg {
            Msg::Number => Ok(cluster.number_is()),
            Msg::TakeNumber { databases, number, membership, founding } => {
                cluster.take_number(&caller.node, &databases, number, &membership, founding).map(|()| Msg::Ok)
            }
            msg => handle(&cluster, msg, caller.to.number),
        });
        let reply = reply.unwrap_or_else(|e| Msg::Error(e.sent()));
        saltydb_core::kept_threads::handed_back("a thread that answers a node");
        if write_msg(&mut s, &reply).is_err() {
            return;
        }
    }
}

/// The model as a sandbox shows it on this node, once the node has applied
/// the changes the asking node saw (the sandbox's revision). (Asked for once
/// this node's catalog is as far as the asking node's: a sandbox that is not
/// there has been deleted since, and one made anew under the name is another.)
pub(crate) fn sandbox_view(db: &Arc<Database>, at: &SandboxAt) -> Result<Arc<saltydb_core::Model>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let model = db.model();
        match model.sandbox(&at.owner, &at.name).filter(|s| !s.made_after(at)) {
            // (Not one that asking again may mend.)
            None => {
                return Err(Error::Remote(format!(
                    "sandbox '{}' was deleted, or made anew, while a request was reading through it",
                    at.name
                )));
            }
            Some(s) if s.revision() >= at.revision => return Ok(db.through(&model, s)),
            _ if Instant::now() >= deadline => {
                return Err(io_err(format!("sandbox '{}' is not up to date on this node", at.name)));
            }
            _ => std::thread::sleep(Duration::from_millis(2)),
        }
    }
}

/// The model a request of another node reads: as its sandbox shows it, if it
/// names one. (Asked for once the node is known to serve the cube's reads: a
/// sandbox lies over the cells as they are when it is looked through.)
fn seen_model(
    db: &Arc<Database>,
    model: Arc<saltydb_core::Model>,
    sandbox: Option<SandboxAt>,
) -> Result<Arc<saltydb_core::Model>> {
    sandbox.map_or(Ok(model), |sandbox| sandbox_view(db, &sandbox))
}

/// The node whose vote a consensus message carries.
fn voter(msg: &Msg) -> Option<NodeId> {
    let vote = match msg {
        Msg::Append { req, .. } => &req.vote,
        Msg::Vote { req, .. } | Msg::PreVote { req, .. } => &req.vote,
        Msg::TransferLeader { req, .. } => req.from_leader(),
        Msg::Snapshot { end, .. } => &end.as_ref()?.vote,
        _ => return None,
    };
    Some(vote.leader_id.node_id)
}

impl Cluster {
    /// Why this node is not the one a connection is for, if it is another (one
    /// about numbers is for whichever node is there).
    pub(super) fn is_another(&self, to: Numbered) -> Option<String> {
        let (me, held) = (&self.config.node_id, self.held());
        if to == NO_NUMBER || to == held {
            return None;
        }
        Some(match held {
            NO_NUMBER => format!("node {me} has no number in a cluster, and is not number {}", to.number),
            _ if to.cluster != held.cluster => format!("node {me} is of another cluster than the one asked for"),
            _ => format!("node {me} is number {} of its cluster, not number {}", held.number, to.number),
        })
    }

    /// Stops the start of a node whose data folder is a copy of one that runs:
    /// a node that is configured at another address than the cluster has for
    /// it asks there, and is answered by a node of its own number. (Two would
    /// vote as one.) Before this node listens: the address may lead here, the
    /// same machine under another name.
    fn refuse_a_copy(&self, m: &ClusterMembership) -> Result<()> {
        let me = &self.config.node_id;
        let (Some(there), Some(here)) = (m.node(self.me()), self.config.node(me)) else { return Ok(()) };
        if there.address == here.address {
            return Ok(());
        }
        match self.ask_unnumbered(there, &Msg::Number) {
            Ok(Msg::NumberIs(told)) if told.held == self.held() => Err(Error::Config(format!(
                "node {me} runs already, as number {} of the cluster, at {} (this one is configured at {}): this data folder is a copy of the one it runs on. Stop that node first, or start this one on data folders of its own",
                there.id, there.address, here.address
            ))),
            _ => Ok(()),
        }
    }

    /// Whether this node does what another asks: it is the number of the
    /// cluster it is taken for, the other is one of the cluster's, and a vote
    /// it sends is its own. Else nothing is done, and the other is told so:
    /// it takes this node for one it could not reach.
    ///
    /// A member of a group that was away while a node was removed, emptied
    /// and added again counts it under its number of before. The node, with
    /// its empty log, gave that member the vote the number had given to
    /// others, and the member led without what they had committed.
    pub(super) fn is_for_us(&self, caller: &Caller, msg: &Msg) -> Result<()> {
        let (me, to) = (&self.config.node_id, caller.to);
        let not_done = |why: String| Err(unsent(io_err(format!("{why}: nothing was done with the request"))));
        if to == NO_NUMBER && !matches!(msg, Msg::Number | Msg::TakeNumber { .. }) {
            return not_done(format!("node {me} is asked {} over a connection for no number", msg.kind()));
        }
        if let Some(why) = self.is_another(to) {
            return not_done(why);
        }
        // (A number not known here passes: a node added while this one was
        // away may lead, and brings it up to date.)
        let node = &caller.node;
        if let Some((id, other)) = voter(msg).and_then(|id| Some((id, self.node_name(id).filter(|n| n != node)?))) {
            return not_done(format!("node {node} sends a vote of number {id}, which is node {other}"));
        }
        // (A node that has left, on a connection of before too, is told the
        // members of its groups, by which it shuts its own down.)
        // (And any node may ask for this one's number: one that founds a
        // cluster learns by it that this is no first start.)
        if !matches!(msg, Msg::GroupMembers { .. } | Msg::Number) && !self.counted(node) {
            // (Or it is back, which this node has yet to hear.)
            self.learn_later(node.clone());
            return Err(io_err(format!("node {node} has left the cluster")));
        }
        Ok(())
    }
}

/// Does what another node asks of this one, as number `to` of the cluster.
pub(super) fn handle(cluster: &Cluster, msg: Msg, to: NodeId) -> Result<Msg> {
    use crate::admission::Kind;
    // Forwarded requests take their place among this node's own: reads at
    // once, writes on the cores reads leave (see `admission`). Consensus
    // traffic is never held.
    let kind = match &msg {
        Msg::Execute { .. } | Msg::LockCube { .. } => Some(Kind::Write),
        Msg::ReadCells { .. }
        | Msg::ReadTotal { .. }
        | Msg::ReadCellsTelling { .. }
        | Msg::LeafCells { .. }
        | Msg::ExecuteMdx { .. }
        | Msg::CubeCells { .. }
        | Msg::CubeCount { .. }
        | Msg::CubeWritten { .. } => Some(Kind::Read),
        _ => None,
    };
    let admission = kind.and_then(|_| cluster.serving()).map(|r| r.admission.clone());
    let _permit = admission.as_ref().zip(kind).map(|(a, kind)| a.enter(kind));
    answer(cluster, msg, to)
}

/// The consensus of the group a consensus message is for (see `raft_for`
/// and `Cluster::refuse_while_held`).
fn consensus(cluster: &Cluster, db: &str, group: Group, to: NodeId) -> Result<Raft> {
    #[cfg(feature = "test-support")]
    if cluster.messages_held.lock().contains(&group) {
        return Err(io_err("the group's messages are held here"));
    }
    let (raft, held) = raft_for(cluster, db, group, to)?;
    Cluster::refuse_while_held(&held, db, group)?;
    Ok(raft)
}

/// A peer's message answered, once admitted (see `handle`). A read this
/// node routes to the leader of a group, and finds itself the leader
/// (elected while the read was routed), is answered here too.
pub(super) fn answer(cluster: &Cluster, msg: Msg, to: NodeId) -> Result<Msg> {
    Ok(match msg {
        #[cfg_attr(not(feature = "test-support"), allow(unused_mut))]
        Msg::Append { db, group, mut req } => {
            let raft = consensus(cluster, &db, group, to)?;
            #[cfg(feature = "test-support")]
            if cluster.commits_held.lock().contains(&group) {
                req.leader_commit = None;
            }
            // Word from the leader only once the consensus has taken the
            // request as its leader's (a heartbeat of an old term, refused
            // with a higher vote, is not): taken as sent when it came, and
            // the position committed never lowered by a late one.
            let (came, commit) = (Instant::now(), req.leader_commit);
            let led = commit.filter(|at| group.is_none() && at.leader_id.term == req.vote.leader_id.term);
            let own = commit.filter(|at| at.leader_id.term == req.vote.leader_id.term);
            let r = cluster.run(async move { raft.append_entries(req).await })?.map_err(io_err)?;
            let taken = !matches!(r, Err(AppendError::HigherVote(_)));
            if let (Some(own), Ok(Some(upto))) = (own, &r) {
                if upto.index >= own.index {
                    cluster.is_level(&db, group);
                }
            }
            if let Some(at) = led.filter(|_| taken) {
                cluster.catalog_led(&db, at.index);
            }
            if let Some(c) = commit.filter(|_| taken) {
                let mut contact = cluster.contact.lock();
                let kept = contact.entry((db.clone(), group)).or_insert((came, c.index));
                *kept = (kept.0.max(came), kept.1.max(c.index));
            }
            Msg::AppendOk(r.into())
        }
        Msg::Vote { db, group, req } => {
            let raft = consensus(cluster, &db, group, to)?;
            let (began, asked) = (Instant::now(), req.vote);
            #[cfg(feature = "test-support")]
            {
                // (Let go of first: the votes are late side by side.)
                let late = *cluster.votes_late.lock();
                std::thread::sleep(late);
            }
            let answer = cluster.run(async move { raft.vote(req).await })?.map_err(io_err)?;
            cluster.story.tell(|| {
                let (group, by) = (group_name(&db, group), asked.leader_id.node_id);
                let granted = if answer.vote_granted { "granted" } else { "refused" };
                format!(
                    "vote for term {} of {group} served to {by} in {:?}: {granted}",
                    asked.leader_id.term,
                    began.elapsed()
                )
            });
            Msg::VoteOk(answer)
        }
        Msg::PreVote { db, group, req } => {
            let raft = consensus(cluster, &db, group, to)?;
            Msg::VoteOk(cluster.run(async move { raft.pre_vote(req).await })?.map_err(io_err)?)
        }
        Msg::TransferLeader { db, group, req } => {
            let raft = consensus(cluster, &db, group, to)?;
            Msg::TransferLeaderOk(cluster.run(async move { raft.handle_transfer_leader(req).await })?.map_err(io_err)?)
        }
        Msg::Snapshot { db, group, id, offset, data, end } => {
            let raft = consensus(cluster, &db, group, to)?;
            cluster.receive_piece(&db, group, raft, id, offset, data.0, end)?
        }
        Msg::Execute { db, group, ops, holder, catalog, user } => {
            let db = cluster.database(&db)?;
            // (A shard's write: the catalog's own changes are proposed
            // where they are applied.)
            if group.is_some() {
                // (Asked first: one that does not lead says so at once. It
                // waited for its catalog, which may be behind just as it hears
                // of a new leader, and the node asking, which had heard of that
                // one meanwhile, took the write for one that may be made.)
                if let Err(leader) = cluster.leading(db.name(), group) {
                    return Ok(Msg::NotLeader { leader });
                }
                db.await_catalog(catalog)?;
            }
            saltydb_core::audit::acting_as(user, || cluster.write_local(&db, group, ops, &holder))?
        }
        Msg::AppliedHere { db, shard, index } => Msg::Applied(cluster.applied_here(&db, shard, index)),
        Msg::GroupMembers { db, group } => Msg::MembersAt(cluster.committed_members(&db, group)),
        Msg::CatalogPosition { db } => Msg::CatalogAt(cluster.catalog_reached(&*cluster.database(&db)?)),
        Msg::CatalogCommitted { db } => cluster.catalog_committed(&db)?,
        Msg::Clock => Msg::ClockAt(saltydb_core::time::now_ms()),
        Msg::LockCube { db, cube, holder, wait_ms, lease_ms, catalog } => {
            let db = cluster.database(&db)?;
            db.await_catalog(catalog)?;
            let (wait, lease) = (Duration::from_millis(wait_ms), Duration::from_millis(lease_ms));
            cluster.lock_local(&db, &cube, holder, wait, lease)?
        }
        Msg::RenewCube { db, cube, shard, holder, lease_ms } => {
            cluster.renew_local(&cluster.database(&db)?, &cube, shard, holder, Duration::from_millis(lease_ms))?
        }
        Msg::TransferCube { db, cube, shard, from, to, lease_ms } => {
            let lease = Duration::from_millis(lease_ms);
            cluster.transfer_local(&cluster.database(&db)?, &cube, shard, (from, to), lease)?
        }
        Msg::UnlockCube { db, cube, holder } => cluster.unlock_local(&cluster.database(&db)?, &cube, holder)?,
        Msg::CubeCells { db, cube, scan, start, limit } => {
            let db = cluster.database(&db)?;
            let model = db.model();
            let c = model.cube(&cube)?;
            if !cluster.serves_reads(db.name(), c.shard()) {
                return Ok(cluster.not_led(db.name(), c.shard()));
            }
            match c.cells_page_of(scan, start as usize, limit as usize)? {
                Some(page) => Msg::CellPage(page),
                None => Msg::Applied(false),
            }
        }
        Msg::CubeWritten { db, cube, shard, at } => {
            let db = cluster.database(&db)?;
            if !cluster.serves_reads(db.name(), shard) {
                return Ok(cluster.not_led(db.name(), shard));
            }
            Msg::Count(db.cube_written(shard, &cube, at))
        }
        Msg::CubeCount { db, cube } => {
            let db = cluster.database(&db)?;
            let model = db.model();
            let c = model.cube(&cube)?;
            if !cluster.serves_reads(db.name(), c.shard()) {
                return Ok(cluster.not_led(db.name(), c.shard()));
            }
            let (n, t) = c.stored_cells();
            Msg::Count((n + t) as u64)
        }
        Msg::ShardApplied { db, shard, index } => cluster.applied_everywhere_local(&db, shard, index)?,
        Msg::ChangeGroup { db, group, members, joining, catalog } => {
            cluster.change_group_local(&db, group, &members, joining, catalog)?
        }
        Msg::Nodes => {
            let nodes = cluster.membership().nodes;
            Msg::NodesAre(nodes.into_iter().chain(cluster.leaving()).collect())
        }
        Msg::ShardOwners { db, shard } => {
            let owners = cluster.database(&db)?.owners_of_shard(shard);
            Msg::Owners { owners, catalog: cluster.catalog_logged(&db)? }
        }
        Msg::ReadCells { db, cube, coords, sandbox, catalog } => {
            let refs = coords.refs();
            let db = cluster.database(&db)?;
            db.await_catalog(catalog)?;
            let pin = saltydb_core::ReadPin::default();
            let model = db.model();
            let c = model.cube(&cube)?;
            // (Asked of the leader, not of any copy that thinks itself
            // current: it may be behind what the asking node has seen.)
            if !db.leads(c) || !pin.run(|| db.serves_reads(c)) {
                return Ok(cluster.not_led(db.name(), c.shard()));
            }
            // (Routed: the cells' rules may read cubes led by other nodes.)
            let cells = pin.run(|| {
                let seen = seen_model(&db, model.clone(), sandbox)?;
                // (Together, also in a sandbox: totals of one request are
                // summed as a slice, not each alone.)
                db.routed(|| seen.read_many(seen.cube(&cube)?, &refs))
            })?;
            Msg::CellsAt { cells, positions: db.positions_read(&pin) }
        }
        Msg::ReadTotal { db, cube, coords, totals, telling, sandbox, catalog } => {
            let db = cluster.database(&db)?;
            db.await_catalog(catalog)?;
            let pin = saltydb_core::ReadPin::default();
            let model = db.model();
            let c = model.cube(&cube)?;
            if !db.leads(c) || !pin.run(|| db.serves_reads(c)) {
                return Ok(cluster.not_led(db.name(), c.shard()));
            }
            let model = pin.run(|| seen_model(&db, model.clone(), sandbox))?;
            let c = model.cube(&cube)?;
            let dims = model.cube_dimensions(c)?;
            if coords.len() != dims.len() || totals.len() != dims.len() {
                return Err(Error::WrongArity { expected: dims.len(), got: coords.len().min(totals.len()) });
            }
            for ((d, id), total) in dims.iter().zip(&coords).zip(&totals) {
                let members = total.iter().flat_map(|t| t.members.iter().chain(&t.of));
                if let Some(id) = members.chain([id]).find(|id| d.element(**id).is_none()) {
                    return Err(Error::not_found("Element", format!("{id} of {}", d.name())));
                }
            }
            let total = |told| {
                saltydb_core::rules::Total::from_parts(told)
                    .ok_or_else(|| Error::invalid("a total whose weights are not its members'"))
            };
            let totals = totals.into_iter().map(|t| t.map(total).transpose()).collect::<Result<Vec<_>>>()?;
            if telling {
                let read = || saltydb_core::rules::read_total_telling(&model, c, &coords, &totals);
                let (cell, none) = pin.run(|| db.routed(read))?;
                let undefined = if none { vec![0] } else { Vec::new() };
                return Ok(Msg::CellsToldAt { cells: vec![cell], undefined, positions: db.positions_read(&pin) });
            }
            let cell = pin.run(|| db.routed(|| saltydb_core::rules::read_total(&model, c, &coords, &totals)))?;
            Msg::CellsAt { cells: vec![cell], positions: db.positions_read(&pin) }
        }
        Msg::ReadCellsTelling { db, cube, coords, sandbox, catalog } => {
            let db = cluster.database(&db)?;
            db.await_catalog(catalog)?;
            let pin = saltydb_core::ReadPin::default();
            let model = db.model();
            let c = model.cube(&cube)?;
            if !db.leads(c) || !pin.run(|| db.serves_reads(c)) {
                return Ok(cluster.not_led(db.name(), c.shard()));
            }
            let model = pin.run(|| seen_model(&db, model.clone(), sandbox))?;
            let c = model.cube(&cube)?;
            let told = pin.run(|| db.routed(|| saltydb_core::rules::read_telling(&model, c, &coords.refs())))?;
            let undefined = told.iter().enumerate().filter(|(_, (_, none))| *none).map(|(i, _)| i as u32).collect();
            let cells = told.into_iter().map(|(v, _)| v).collect();
            Msg::CellsToldAt { cells, undefined, positions: db.positions_read(&pin) }
        }
        Msg::LeafCells { db, cube, under, sandbox, catalog } => {
            let db = cluster.database(&db)?;
            db.await_catalog(catalog)?;
            let pin = saltydb_core::ReadPin::default();
            let model = db.model();
            let c = model.cube(&cube)?;
            if !db.leads(c) || !pin.run(|| db.serves_reads(c)) {
                return Ok(cluster.not_led(db.name(), c.shard()));
            }
            let model = pin.run(|| seen_model(&db, model.clone(), sandbox))?;
            let c = model.cube(&cube)?;
            let leaves = pin.run(|| saltydb_core::spread::stored_leaves(&model, c, &under))?;
            let leaves = LeafCells::of(&leaves, c.dimensions().len())?;
            Msg::LeavesAt { leaves, positions: db.positions_read(&pin) }
        }
        Msg::ExecuteMdx { db, mdx: text, strict_names, cell_flags, identity, sandbox, session_subsets, catalog } => {
            let identity = identity.map_or_else(crate::auth::Identity::system, |(user, groups, admin)| {
                crate::auth::Identity { user, groups, admin, given: Vec::new() }
            });
            let db = cluster.database(&db)?;
            db.await_catalog(catalog)?;
            let query = mdx::parse_query(&text)?;
            let mut model = db.model();
            let pin = saltydb_core::ReadPin::default();
            let cube = model.cube(&query.cube.cube)?;
            if !db.leads(cube) || !pin.run(|| db.serves_reads(cube)) {
                return Ok(cluster.not_led(db.name(), cube.shard()));
            }
            model = pin.run(|| seen_model(&db, model.clone(), sandbox))?;
            if !session_subsets.is_empty() {
                model = Arc::new(model.with_session_subsets(&session_subsets));
            }
            let cube = model.cube(&query.cube.cube)?.clone();
            let opts = MdxOptions {
                strict_names,
                cell_flags,
                conceal_unknown_members: crate::config::security(&db).hide_unknown_members,
                ..Default::default()
            };
            let read = pin.clone();
            // (A query reading another database's cubes reads them here as
            // on the node that sent it.)
            let weak = cluster.registry.get().cloned().unwrap_or_default();
            // (One that is not served here yet is told apart from a node that
            // does not answer: the query is not to be sent once more.)
            let unserved = Arc::new(std::sync::OnceLock::new());
            let (found, me) = (unserved.clone(), cluster.config.node_id.clone());
            let served = move |name: &str| {
                let registry = weak.upgrade().ok_or_else(|| io_err("the node stops"))?;
                registry.served(name).inspect_err(|e| {
                    if is_transport(e) {
                        let _ = found.set(format!(
                            "The database '{name}' is not served yet by node {me}, which leads the shard of the query's cube and answers the query: that node's event log says what it waits for."
                        ));
                    }
                })
            };
            let others = Arc::new(crate::mdx::other_databases(&db, identity.clone(), Arc::new(served)));
            let result = match db.executor_for_cube(cube.name()) {
                Some(ex) => {
                    // (The snapshot here, not on the shard's worker: see
                    // mdx::take_snapshot.)
                    let taken = mdx::take_snapshot(&model, &query)?;
                    let (m, d) = (model.clone(), db.clone());
                    ex.run(move || {
                        pin.run(|| {
                            let p = identity.principal_in(&d);
                            let filter = saltydb_core::security::ElementFilter::new(&m, &p);
                            d.routed(|| {
                                mdx::execute_taken(&m, &query, opts, &filter, Some(&*d), Some(&*others), Some(taken))
                            })
                        })
                    })
                }
                None => pin.run(|| {
                    let p = identity.principal_in(&db);
                    let filter = saltydb_core::security::ElementFilter::new(&model, &p);
                    db.routed(|| mdx::execute_taken(&model, &query, opts, &filter, Some(&*db), Some(&*others), None))
                }),
            };
            let result = match (result, unserved.get()) {
                (Err(_), Some(why)) => return Ok(Msg::NotServed(why.clone())),
                (result, _) => result?,
            };
            // (Which of its cells the sandbox changed is known here, where the
            // cells beneath it are.)
            let mut result = result;
            if let Some(changes) = model.cube(&result.cube)?.sandbox_state() {
                changes.mark(&model.cube_dimensions(model.cube(&result.cube)?)?, &mut result.cells);
            }
            Msg::Cellset(Box::new(WireCellset { positions: db.positions_read(&read), ..result.into() }))
        }
        Msg::LookFor { number, name, addresses, for_ms } => {
            Msg::Looked(cluster.look_for(number, &name, &addresses, Duration::from_millis(for_ms)))
        }
        Msg::CopiesLeft => Msg::CopiesAre(Box::new(cluster.copies_here())),
        Msg::GoOn { db, group, lost, may_lack, doubted, by } => {
            Msg::WentOn(cluster.go_on_alone(&db, group, &lost, (may_lack, &doubted), &by)?)
        }
        other => return Err(io_err(format!("unexpected request {}", other.kind()))),
    })
}
