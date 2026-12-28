//! The copies of the groups that are left once a node is lost: what each node
//! tells of its own, and which of them a group can go on with.
//!
//! A group goes on with one copy where that copy must have every change that
//! was ever acknowledged. It must where nothing could be committed without it:
//! where each set of voters in the last members its log has contains it and has
//! two of them at most. A group leaves such members by an entry that names both
//! the old voters and the new ones, which is committed by the old ones too (see
//! `Cluster::take_the_joint_step`): a copy that was left behind by such a change
//! has that entry in its log, and its members then have a set it is not in.

use super::*;

/// Why a copy may lack what it once acknowledged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Doubt {
    /// It was written under `SyncMode: Never`, and the node was started again
    /// since.
    Unsynced,
    /// The end of the log was damaged and cut away.
    Cut,
}

/// Whether a member started here is known to have all it once acknowledged:
/// it is once a leader that had committed an entry of its own found it as far
/// as that, or it led and applied one itself.
#[derive(Default)]
pub(super) struct Level {
    level: AtomicBool,
    why: Option<Doubt>,
    log: Option<LogStore>,
}

impl Level {
    pub(super) fn of(log: &LogStore) -> Arc<Level> {
        let why = match log.was_cut() {
            true => Some(Doubt::Cut),
            false => log.was_unsynced().then_some(Doubt::Unsynced),
        };
        Arc::new(Level { level: AtomicBool::new(false), log: why.map(|_| log.clone()), why })
    }

    pub(super) fn set_level(&self) {
        if self.why.is_some() && !self.level.swap(true, Ordering::AcqRel) {
            self.log.iter().for_each(LogStore::forget_doubt);
        }
    }

    fn doubt(&self) -> Option<Doubt> {
        self.why.filter(|_| !self.level.load(Ordering::Acquire))
    }
}

/// Why a group cannot go on with a copy whatever its members are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Stuck {
    /// It is being brought up to date, or its catalog never had the model.
    NotWhole,
    /// The group stopped on the node with an error.
    Stopped(String),
    /// A run file of the database is damaged.
    Damaged(String),
    /// The catalog's log has its node removed from the cluster.
    Leaves,
}

/// A copy of a group, as the node that has it tells.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Copy {
    pub(super) db: String,
    pub(super) group: Group,
    /// The sets of voters in the last members its log has, committed or not.
    pub(super) voters: Vec<BTreeSet<NodeId>>,
    pub(super) last: Option<LogId>,
    /// The last entry it knows to be committed.
    pub(super) committed: u64,
    /// It leads the group, and a majority acknowledges that.
    pub(super) leads: bool,
    pub(super) stuck: Option<Stuck>,
    pub(super) doubt: Option<Doubt>,
    pub(super) changed_us: Option<u64>,
}

/// What a node tells of the groups (see `Msg::CopiesLeft`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Copies {
    pub(super) databases: Vec<String>,
    pub(super) copies: Vec<Copy>,
    /// Every node it ever knew, by number.
    pub(super) names: BTreeMap<NodeId, String>,
    /// How many seconds ago it heard from each number last.
    pub(super) heard: BTreeMap<NodeId, u64>,
    pub(super) lost: Vec<LostNode>,
    /// The shards whose copy there the catalog there waits for: it cannot
    /// apply the move of a cube before that copy has the cube's cells.
    #[serde(default)]
    pub(super) waited_for: Vec<(String, u32)>,
}

/// Something found where a node that is said to be lost was looked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Found {
    /// The node itself, at this address.
    Answers(String),
    /// Something that takes connections there and does not say who it is.
    Something(String, String),
    /// A request of the node came in, so many seconds ago.
    Asked(u64),
}

/// Why a group cannot go on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Why {
    /// The lost node had its only copy.
    OnlyCopy,
    /// It had so many copies, most of which are gone.
    MostGone(usize),
    /// Its members were being changed, or were since.
    Changed,
    /// The copy is of no voter: it was being made.
    NotWhole,
    Stopped(String),
    Damaged(String),
    Leaves,
}

/// What becomes of a group that counts a lost node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Then {
    /// Most of its members are left.
    WithTheOthers,
    /// It goes on with the copy on this node, which may lack something.
    Alone(NodeId, Option<Doubt>),
    /// It cannot go on (the copy on the node named would have been the one).
    Not(Why, Option<NodeId>),
}

/// A group that counts a lost node, and what becomes of it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Plan {
    pub(super) db: String,
    pub(super) group: Group,
    pub(super) then: Then,
    /// The copy it goes on with alone.
    pub(super) copy: Option<Copy>,
}

/// Whether a group may go on with the copy of `node` alone, by the last
/// members that copy's log has (see the module).
pub(super) fn may_go_on(node: NodeId, voters: &[BTreeSet<NodeId>]) -> std::result::Result<(), Why> {
    if voters.iter().all(|set| !set.contains(&node)) {
        return Err(if voters.len() > 1 { Why::Changed } else { Why::NotWhole });
    }
    if voters.iter().any(|set| !set.contains(&node)) {
        return Err(Why::Changed);
    }
    match voters.iter().map(BTreeSet::len).max() {
        None => Err(Why::NotWhole),
        Some(n) if n > 2 && voters.len() == 1 => Err(Why::MostGone(n)),
        Some(n) if n > 2 => Err(Why::Changed),
        Some(_) => Ok(()),
    }
}

/// What becomes of every group that counts node `lost`, by the copies the
/// nodes that are up have; `placed`: the databases, and where the catalog
/// places their shards.
pub(super) fn plan(lost: NodeId, copies: &[(NodeId, Copy)], placed: (&[String], &[Vec<NodeId>])) -> Vec<Plan> {
    let mut groups: BTreeMap<(String, Group), Vec<(NodeId, &Copy)>> = BTreeMap::new();
    for db in placed.0 {
        for (s, on) in placed.1.iter().enumerate() {
            if on.contains(&lost) {
                groups.entry((db.clone(), Some(s as u32))).or_default();
            }
        }
    }
    // (Its own copies are not asked for: it may still run.)
    for (node, copy) in copies.iter().filter(|(node, _)| *node != lost) {
        groups.entry((copy.db.clone(), copy.group)).or_default().push((*node, copy));
    }
    let up: BTreeSet<NodeId> = copies.iter().map(|(n, _)| *n).filter(|n| *n != lost).collect();
    groups
        .into_iter()
        .filter_map(|((db, group), of)| {
            let (then, copy) = becomes(lost, &of, &up)?;
            Some(Plan { db, group, then, copy })
        })
        .collect()
}

/// `plan` for one group with these copies (`None`: nothing is to be done).
fn becomes(lost: NodeId, of: &[(NodeId, &Copy)], up: &BTreeSet<NodeId>) -> Option<(Then, Option<Copy>)> {
    let counts = |c: &Copy| c.voters.iter().any(|set| set.contains(&lost));
    // (Of one that leads, whatever the others have is behind.)
    let Some((node, best)) = of.iter().max_by_key(|(_, c)| (c.leads, c.last)) else {
        return Some((Then::Not(Why::OnlyCopy, None), None));
    };
    if !counts(best) {
        return None;
    }
    let left = |set: &BTreeSet<NodeId>| set.iter().filter(|n| up.contains(n)).count() * 2 > set.len();
    if best.voters.iter().all(left) {
        return Some((Then::WithTheOthers, None));
    }
    let can: Vec<_> = of.iter().filter(|(n, c)| may_go_on(*n, &c.voters).is_ok()).collect();
    let not = |why, on: &NodeId| Some((Then::Not(why, Some(*on)), None));
    match can.as_slice() {
        [] => not(may_go_on(*node, &best.voters).err()?, node),
        // (Of one group no two copies can both be the one: were there two, or
        // one that is further, what is known of the group is not true.)
        [(on, copy)] if copy.last == best.last => match &copy.stuck {
            None => Some((Then::Alone(*on, copy.doubt), Some((*copy).clone()))),
            Some(Stuck::NotWhole) => not(Why::NotWhole, on),
            Some(Stuck::Stopped(e)) => not(Why::Stopped(e.clone()), on),
            Some(Stuck::Damaged(e)) => not(Why::Damaged(e.clone()), on),
            Some(Stuck::Leaves) => not(Why::Leaves, on),
        },
        _ => not(Why::Changed, node),
    }
}

/// How often a node said to be lost is looked for.
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// How long a group's consensus is waited for to tell of itself.
const TELL_WAIT: Duration = Duration::from_secs(5);

/// What the consensus of a member here says of itself, all at one moment.
pub(super) struct Now {
    pub(super) vote: Vote,
    pub(super) last: Option<LogId>,
    pub(super) committed: Option<LogId>,
    pub(super) voters: Vec<BTreeSet<NodeId>>,
}

impl Cluster {
    /// See `Level`.
    pub(super) fn is_level(&self, db: &str, group: Group) {
        let level = self.campaigns.lock().get(&(db.to_string(), group)).map(|c| c.level.clone());
        if let Some(level) = level {
            level.set_level();
        }
    }

    pub(super) fn now_of(&self, raft: &Raft) -> Result<Now> {
        let raft = raft.clone();
        let told = self.run(async move {
            let now = raft.with_raft_state(|st| Now {
                vote: *st.vote_ref(),
                last: st.log_ids.last().copied(),
                committed: st.local_committed().copied(),
                voters: st.membership_state.effective().membership().get_joint_config().clone(),
            });
            tokio::time::timeout(TELL_WAIT, now).await
        })?;
        told.map_err(|_| io_err("its consensus does not answer"))?.map_err(io_err)
    }

    /// This node's copies of the groups, those its catalog places elsewhere
    /// and that do not run among them, and what else it knows (see
    /// `Msg::CopiesLeft`).
    pub(super) fn copies_here(&self) -> Copies {
        let now = saltydb_core::time::now_ms();
        let heard = self.heard.read().keys().copied().collect::<Vec<_>>();
        let ago = |n: NodeId| Some((n, now.saturating_sub(self.last_heard(n).0?) / 1000));
        let mut told = Copies {
            names: self.names.read().iter().map(|(id, n)| (*id, n.clone())).collect(),
            heard: heard.into_iter().filter_map(ago).collect(),
            lost: self.lost_nodes(),
            ..Copies::default()
        };
        let Ok(databases) = self.databases() else { return told };
        // (One wait for all: a node that led many groups with the lost one
        // waited this long for each, and its answer came too late.)
        let until = Instant::now() + LEASE_WAIT;
        for db in databases {
            told.databases.push(db.name().to_string());
            let shards = db.applying_waits_for().into_iter().filter_map(|(group, _)| group);
            told.waited_for.extend(shards.map(|s| (db.name().to_string(), s)));
            let started = self.places.lock().get(db.name()).map(|p| p.started.clone()).unwrap_or_default();
            told.copies.extend(started.into_iter().filter_map(|group| self.copy_here(&db, group, until)));
        }
        told
    }

    /// This node's copy of a group (`None`: nothing of it is left). `until`: how
    /// long a majority is waited for that acknowledges this node as its leader.
    fn copy_here(&self, db: &Arc<Database>, group: Group, until: Instant) -> Option<Copy> {
        let name = db.name().to_string();
        let empty = Copy {
            db: name.clone(),
            group,
            voters: Vec::new(),
            last: None,
            committed: 0,
            leads: false,
            stuck: None,
            doubt: None,
            changed_us: None,
        };
        let stopped = |e: String| Some(Copy { stuck: Some(Stuck::Stopped(e)), ..empty.clone() });
        let applied = db.applied_lsn(group);
        let log = self.logs.lock().get(&(name.clone(), group)).cloned();
        let (Some(raft), Some(log)) = (self.raft(&name, group), log) else {
            return match crate::raft::read_copy(&crate::raft::group_dir(db, group)) {
                Ok(None) => None,
                Ok(Some(kept)) => {
                    let doubt = if kept.cut { Some(Doubt::Cut) } else { kept.unsynced.then_some(Doubt::Unsynced) };
                    Some(Copy {
                        voters: kept.members.get_joint_config().clone(),
                        last: kept.last,
                        committed: applied,
                        doubt,
                        changed_us: kept.changed_us,
                        stuck: self.stuck_with(db, group, None),
                        ..empty
                    })
                }
                Err(e) => stopped(e.to_string()),
            };
        };
        let now = match self.now_of(&raft) {
            Ok(now) => now,
            // (With what its files say of the members: the group is one that
            // counts the lost node.)
            Err(e) => {
                let why =
                    raft.metrics().borrow_watched().running_state.as_ref().err().map_or(text_of(&e), |e| e.to_string());
                let kept = crate::raft::read_copy(&crate::raft::group_dir(db, group)).ok().flatten();
                let voters = kept.as_ref().map(|k| k.members.get_joint_config().clone()).unwrap_or_default();
                return Some(Copy {
                    voters,
                    last: kept.and_then(|k| k.last),
                    stuck: Some(Stuck::Stopped(why)),
                    ..empty
                });
            }
        };
        let committed = now.committed.map_or(0, |l| l.index).max(applied);
        Some(Copy {
            voters: now.voters,
            last: now.last,
            committed,
            leads: self.is_leader(&raft) && self.leads_by(&raft, &name, group, until),
            stuck: self.stuck_with(db, group, Some((&log, now.last))),
            doubt: self.doubt_of(&name, group),
            changed_us: log.changed_us().ok().flatten(),
            ..empty
        })
    }

    pub(super) fn doubt_of(&self, db: &str, group: Group) -> Option<Doubt> {
        self.campaigns.lock().get(&(db.to_string(), group)).and_then(|c| c.level.doubt())
    }

    /// Why no group may go on with the copy here alone (see `Stuck`).
    /// `runs`: its log, and the last entry of it.
    pub(super) fn stuck_with(
        &self,
        db: &Database,
        group: Group,
        runs: Option<(&LogStore, Option<LogId>)>,
    ) -> Option<Stuck> {
        if let Some(why) = db.damage() {
            return Some(Stuck::Damaged(why));
        }
        let key = (db.name().to_string(), group);
        let whole = self.places.lock().get(db.name()).is_some_and(|p| p.caught_up);
        // (Told of an entry past its end: a leader committed it with others.)
        let told = self.contact.lock().get(&key).map_or(0, |(_, committed)| *committed);
        let behind = runs.is_some_and(|(log, last)| log.installs() || told > last.map_or(0, |l| l.index));
        if !whole || behind || self.receiving.lock().contains_key(&key) {
            return Some(Stuck::NotWhole);
        }
        let (None, Some((log, _))) = (group, runs) else { return None };
        let nodes = match log.nodes_after(db.last_lsn()) {
            Ok(nodes) => nodes.or_else(|| db.model().cluster.clone()),
            Err(e) => return Some(Stuck::Stopped(e.to_string())),
        };
        nodes.is_some_and(|m| m.node(self.me()).is_none()).then_some(Stuck::Leaves)
    }

    /// Looks for a node that is said to be lost for so long (no time: once),
    /// at these addresses and in what comes in: what of it was found.
    pub(super) fn look_for(&self, number: NodeId, name: &str, at: &[String], most: Duration) -> Option<Found> {
        let (began, began_ms) = (Instant::now(), saltydb_core::time::now_ms());
        // (Also where this node's own list has it.)
        let at: BTreeSet<String> = at.iter().cloned().chain(self.addresses_of(number, name, None)).collect();
        loop {
            let found = std::thread::scope(|s| {
                let looks: Vec<_> = at.iter().map(|a| s.spawn(move || self.look_at(number, name, a))).collect();
                looks.into_iter().filter_map(|l| l.join().ok().flatten()).next()
            });
            let since = began_ms.saturating_sub(if most.is_zero() { 1000 } else { 0 });
            let asked = self.last_heard(number).1.filter(|at| *at >= since);
            let ago = |at: u64| saltydb_core::time::now_ms().saturating_sub(at) / 1000;
            if let Some(found) = found.or(asked.map(|at| Found::Asked(ago(at)))) {
                return Some(found);
            }
            let left = most.saturating_sub(began.elapsed());
            if left.is_zero() || self.stop.load(Ordering::Acquire) {
                return None;
            }
            std::thread::sleep(left.min(LOOK_EVERY));
        }
    }

    /// What is at an address where the node was: nothing that takes a
    /// connection, or a node with another number or none, is not it.
    fn look_at(&self, number: NodeId, name: &str, address: &str) -> Option<Found> {
        let peer = Peer::new(&MemberNode { id: 0, name: name.into(), address: address.into() }, None);
        let opened = peer
            .resolver
            .resolve(CONNECT_TIMEOUT)
            .ok()
            .and_then(|addr| TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).ok())?;
        drop(opened);
        match self.ask_whoever(&peer, &Msg::Number) {
            Ok(Msg::NumberIs(told)) => {
                let held = Numbered { number, ..self.held() };
                (told.held == held).then(|| Found::Answers(address.into()))
            }
            // (Declared lost already, or of a cluster that came apart: it is
            // there.)
            Err(_) if peer.barred.load(Ordering::Acquire) => Some(Found::Answers(address.into())),
            Ok(other) => Some(Found::Something(address.into(), format!("unexpected reply {}", other.kind()))),
            Err(e) => Some(Found::Something(address.into(), text_of(&e))),
        }
    }
}
