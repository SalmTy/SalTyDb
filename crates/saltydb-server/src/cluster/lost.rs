//! A node is lost for good: an administrator says so, and the groups that had
//! two copies, one of them there, go on with the copy that is left
//! (`saltydb.DeclareNodeLost`).
//!
//! With two copies a majority is both, so nothing of such a group can be
//! changed any more, its members neither, though the copy left has everything
//! that was ever acknowledged. The request, through any node that is left:
//!
//! 1. Every other node looks for the lost one for a while. Where anything of
//!    it is found nothing is changed.
//! 2. Every node tells which copies it has, and what becomes of each group is
//!    worked out (`copies`). Where one cannot go on, nothing is changed.
//! 3. The lost node's number is barred for good: from then on it is refused by
//!    every node that knows, and takes itself out (`lineage`). This is the
//!    decision: before it nothing has happened, after it the same request again
//!    finishes what was left. Where the catalogs have a majority still it is
//!    their record; in a cluster of two the node left writes it into its own
//!    folder first, then its catalogs go on alone (`alone`).
//! 4. The cluster is recorded without the node, the shards go on, and every
//!    group gets its members as at any change of the nodes.

use super::copies::{plan, Copy, Plan, Then};
use super::members::{raised, without_node};
use super::*;

pub(super) use super::alone::WentOn;
pub(super) use super::copies::{Copies, Found, Level};

/// Added where an operator is sent to `RemoveNode`.
pub(super) const LOST_ONE: &str =
    "Where that is refused because a group has lost one of its two copies: DeclareNodeLost, through another node.";

/// How long a node is looked for before it is taken to be lost.
const LOOK_FOR: Duration = Duration::from_secs(10);
/// How long the other nodes are asked for what they have.
const TELL: Duration = Duration::from_secs(20);
/// How long a node is waited for that has a group go on alone.
const GO_ON: Duration = Duration::from_secs(60);
/// How long the groups are waited for at the end to have their leaders.
const LED: Duration = Duration::from_secs(5);

/// Where a declaration stands before it goes on (see `stop_before`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "test-support"), allow(dead_code))]
pub enum LossStep {
    /// Before the nodes look for the lost one a last time.
    LastLook,
    /// Before the number is barred in the folder of a node left alone; its
    /// member of a catalog follows by then.
    Bar,
    /// Before a member's entry is written with which it is alone.
    Write,
    /// Before such a member calls its election.
    Lead,
    /// Before the cluster is recorded without the node.
    Record,
    /// Before the shards go on.
    Shards,
    /// Before the groups get their new members.
    Groups,
}

/// `saltydb.DeclareNodeLost`, as it is asked for.
#[derive(Debug, Clone, Default)]
pub struct Declare {
    /// The node's name.
    pub id: String,
    pub number: Option<u64>,
    /// `None`: only what would be done is asked for.
    pub confirm: Option<String>,
    /// Who asks.
    pub user: String,
}

/// Why it was not done: the status of the answer and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotDone {
    pub status: u16,
    pub message: String,
}

pub(super) type Done<T> = std::result::Result<T, NotDone>;

pub(super) fn refused<T>(status: u16, why: impl std::fmt::Display) -> Done<T> {
    Err(NotDone { status, message: format!("Nothing was changed. {why}") })
}

/// What the nodes told, by number.
pub(super) type Told = BTreeMap<NodeId, Copies>;

/// The node a request is about.
pub(super) struct Lost {
    pub(super) id: NodeId,
    pub(super) name: String,
}

impl std::fmt::Display for Lost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (number {})", self.name, self.id)
    }
}

/// The sentences that confirm a request: the second also takes a copy that may
/// lack the last changes.
pub(super) fn sentences(name: &str) -> (String, String) {
    let first = format!("{name} is lost for good");
    let second = format!("{first} and the last changes may be missing");
    (first, second)
}

pub(super) fn all_copies(told: &Told) -> Vec<(NodeId, Copy)> {
    told.iter().flat_map(|(n, t)| t.copies.iter().map(|c| (*n, c.clone()))).collect()
}

/// The copy of each group that is furthest.
pub(super) fn furthest(copies: &[(NodeId, Copy)]) -> BTreeMap<(String, Group), &(NodeId, Copy)> {
    let mut best: BTreeMap<(String, Group), &(NodeId, Copy)> = BTreeMap::new();
    for c in copies {
        let at = best.entry((c.1.db.clone(), c.1.group)).or_insert(c);
        if (c.1.leads, c.1.last) > (at.1.leads, at.1.last) {
            *at = c;
        }
    }
    best
}

pub(super) fn counts(c: &Copy, number: NodeId) -> bool {
    c.voters.iter().any(|set| set.contains(&number))
}

impl Cluster {
    /// Declares a node lost for good, or tells what that would do: the answer
    /// as the REST API gives it. What is refused is logged as well.
    pub fn declare_lost(&self, ask: &Declare) -> Done<serde_json::Value> {
        self.declare(ask).inspect_err(|e| {
            tracing::info!(
                node = %ask.id, number = ask.number, user = %ask.user, through = %self.config.node_id,
                preview = ask.confirm.is_none(), status = e.status, why = %e.message,
                "node declared lost for good: not done"
            );
        })
    }

    fn declare(&self, ask: &Declare) -> Done<serde_json::Value> {
        let me = &self.config.node_id;
        let preview = ask.confirm.is_none();
        // (One at a time; a preview changes nothing and needs no turn.)
        let _one =
            match self.reshaping.try_lock() {
                Some(one) => Some(one),
                None if preview => None,
                None => return refused(
                    409,
                    "Another change of the nodes is running through this node. Send the request again when it is done.",
                ),
            };
        let m = self.recorded().or_else(|e| refused(503, text_of(&e)))?;
        let told = self.ask_for_copies(&m);
        let lost = self.which(ask, &m, &told)?;
        if lost.id == self.me() {
            return refused(
                400,
                format!("This is node {me} itself: a node that answers is not lost. Send the request to another node."),
            );
        }
        let barred = told.values().any(|t| t.lost.iter().any(|l| l.id == lost.id));
        let counted = m.node(lost.id).is_some() || all_copies(&told).iter().any(|(_, c)| counts(c, lost.id));
        if barred && !counted {
            let (open, second) = self.not_done(&lost, &m);
            if open.is_empty() && second.is_empty() {
                return Ok(self.answer_of(true, &lost, &told, 0, &[], Vec::new()));
            }
        }
        // (Once its number is barred it does not matter whether it answers, nor
        // who else does not: what can be finished is.)
        let mut looked = 0;
        if !barred {
            self.everyone_answers(&lost, &m, &told)?;
            let began = Instant::now();
            self.found_nowhere(&lost, &m, &told, self.look_time())?;
            looked = began.elapsed().as_secs();
        }
        let told = self.ask_for_copies(&m);
        let databases = told.get(&self.me()).map(|t| t.databases.clone()).unwrap_or_default();
        let plans = plan(lost.id, &all_copies(&told), (&databases, &m.shards));
        if !barred {
            self.can_go_on(&lost, &m, &plans)?;
        }
        let doubts = !barred && plans.iter().any(|p| matches!(p.then, Then::Alone(_, Some(_))));
        let Some(confirm) = &ask.confirm else {
            tracing::info!(node = %lost.name, number = lost.id, user = %ask.user, through = %me, "node declared lost for good: preview");
            let warnings = self.warnings(&lost, &m, &told, &plans, true);
            return Ok(self.answer_of(false, &lost, &told, looked, &plans, warnings));
        };
        self.confirmed(&lost, &plans, confirm, (doubts, barred))?;
        self.carry_out(ask, &lost, &m, told, plans, barred, looked)
    }

    /// The change itself, once nothing speaks against it.
    #[allow(clippy::too_many_arguments)]
    fn carry_out(
        &self,
        ask: &Declare,
        lost: &Lost,
        m: &ClusterMembership,
        told: Told,
        plans: Vec<Plan>,
        barred: bool,
        looked: u64,
    ) -> Done<serde_json::Value> {
        let alone: Vec<String> =
            plans.iter().filter(|p| matches!(p.then, Then::Alone(..))).map(|p| group_name(&p.db, p.group)).collect();
        let alone = alone.join(", ");
        let (user, by) = (&ask.user, format!("{} through node {}", ask.user, self.config.node_id));
        let said = |what: &str, more: &str| {
            tracing::warn!(
                node = %lost.name, number = lost.id, user = %user, through = %self.config.node_id,
                "node declared lost for good: {what}{more}"
            );
            for db in self.databases().iter().flatten() {
                db.audit_event(user, "Node", &lost.name, format!("Node {lost} declared lost for good: {what}{more}"));
            }
        };
        let going_on = format!("; going on with one copy: {}", if alone.is_empty() { "none" } else { &alone });
        said(if barred { "begun again" } else { "begun" }, &going_on);
        if !barred {
            self.before(LossStep::LastLook).or_else(|e| refused(503, text_of(&e)))?;
            self.found_nowhere(lost, m, &told, Duration::ZERO)?;
        }
        let failed = self.make_it_so(lost, &self.record_of(lost, m, &told, user), &plans, &by);
        if let (false, Some((group, why))) = (self.is_lost(lost.id), failed.first()) {
            // (Not even barred: nothing has happened.)
            return refused(503, format!("{group}: {why}. Send the request again."));
        }
        // (What counts is what became of the groups: one that waits for its
        // second copy only is done.)
        let m = self.membership();
        let (mut open, second) = self.not_done(lost, &m);
        for (group, why) in &failed {
            match open.iter_mut().find(|(g, _)| g == group) {
                Some(o) => o.1.clone_from(why),
                None if m.lost.iter().all(|l| l.id != lost.id) => open.push((group.clone(), why.clone())),
                None => {}
            }
        }
        if !open.is_empty() {
            let groups: Vec<String> = open.iter().map(|(g, why)| format!("{g} ({why})")).collect();
            let groups = groups.join("; ");
            said("not finished", &format!(": {groups}"));
            let message = format!(
                "Node {lost} is declared lost and barred for good, but these groups are not done: {groups}. Send the same request again to finish."
            );
            return Err(NotDone { status: 503, message });
        }
        said("done", "");
        let mut warnings = self.warnings(lost, &m, &told, &plans, false);
        if !second.is_empty() {
            warnings.push(format!(
                "The second copy of {} is still being made: {} serves and takes writes meanwhile. Nothing finishes this by itself: send the same request again.",
                second.join(", "),
                if second.len() == 1 { "it" } else { "each" }
            ));
        }
        Ok(self.answer_of(true, lost, &told, looked, &plans, warnings))
    }

    /// The declaration of a node: the one that was made already, where one
    /// was.
    fn record_of(&self, lost: &Lost, m: &ClusterMembership, told: &Told, user: &str) -> LostNode {
        if let Some(known) = told.values().flat_map(|t| &t.lost).find(|l| l.id == lost.id) {
            return known.clone();
        }
        let mut mark = [0u8; 8];
        crate::auth::random_bytes(&mut mark);
        let address = m.node(lost.id).map(|n| n.address.clone());
        LostNode {
            id: lost.id,
            name: lost.name.clone(),
            address: address.or_else(|| Some(self.peer(lost.id)?.address.clone())).unwrap_or_default(),
            declared_ms: saltydb_core::time::now_ms(),
            by: user.chars().take(100).collect(),
            mark: u64::from_le_bytes(mark),
        }
    }

    /// Steps 3 and 4 (see the module): each passes over what is done. The
    /// groups something failed for, with why.
    fn make_it_so(&self, lost: &Lost, record: &LostNode, plans: &[Plan], by: &str) -> Vec<(String, String)> {
        let go_on = |p: &Plan| -> std::result::Result<(), (String, String)> {
            let Then::Alone(on, doubt) = p.then else { return Ok(()) };
            let msg = Msg::GoOn {
                db: p.db.clone(),
                group: p.group,
                lost: record.clone(),
                may_lack: doubt.is_some(),
                by: by.to_string(),
            };
            let done = self.ask_node(on, msg, GO_ON).map(drop);
            done.map_err(|e| (group_name(&p.db, p.group), text_of(&e)))
        };
        // (One after the other: the first bars the number.)
        for p in plans.iter().filter(|p| p.group.is_none()) {
            if let Err(e) = go_on(p) {
                return vec![e];
            }
        }
        let on: BTreeMap<u32, NodeId> = plans
            .iter()
            .filter_map(|p| match p.then {
                Then::Alone(on, _) => Some((p.group?, on)),
                _ => None,
            })
            .collect();
        let recorded = self.before(LossStep::Record).and_then(|()| self.record_without(lost, record, &on));
        let m = match recorded {
            Ok(m) => m,
            Err(e) => return vec![("the catalog".into(), text_of(&e))],
        };
        if let Err(e) = self.before(LossStep::Shards) {
            return vec![("the shards".into(), text_of(&e))];
        }
        let go_on = &go_on;
        let mut failed: Vec<(String, String)> = std::thread::scope(|s| {
            let shards = plans.iter().filter(|p| p.group.is_some());
            let asked: Vec<_> = shards.map(|p| s.spawn(move || go_on(p))).collect();
            asked.into_iter().filter_map(|a| a.join().ok()?.err()).collect()
        });
        if let Err(e) = self.before(LossStep::Groups).and_then(|()| self.settle(&m)) {
            failed.push(("the groups' new members".into(), text_of(&e)));
        }
        failed
    }

    /// Records the cluster without the node, its number among the lost, and
    /// each shard that goes on alone on the node that has its copy.
    fn record_without(&self, lost: &Lost, record: &LostNode, on: &BTreeMap<u32, NodeId>) -> Result<ClusterMembership> {
        for _ in 0..10 {
            let now = self.recorded()?;
            let mut m = if now.node(lost.id).is_some() { without_node(&now, lost.id) } else { raised(&now) };
            for l in self.lost_nodes().iter().chain([record]) {
                if m.lost.iter().all(|k| k.id != l.id) {
                    m.lost.push(l.clone());
                }
            }
            for (s, node) in on {
                let Some(shard) = m.shards.get_mut(*s as usize).filter(|on| !on.contains(node)) else { continue };
                if m.nodes.iter().any(|n| n.id == *node) {
                    let copies = shard.len().max(1);
                    shard.insert(0, *node);
                    shard.truncate(copies);
                }
            }
            if (&m.nodes, &m.shards, &m.lost) == (&now.nodes, &now.shards, &now.lost) {
                return self.level(&now).map(|(m, _)| m);
            }
            if self.record(&m)?.is_some() {
                return Ok(m);
            }
        }
        Err(io_err("the cluster's nodes are being changed through another node"))
    }

    /// The groups that count the node still or that nobody leads, with why,
    /// and those that have yet to get their second copy; looked at for a
    /// moment.
    fn not_done(&self, lost: &Lost, m: &ClusterMembership) -> (Vec<(String, String)>, Vec<String>) {
        let deadline = Instant::now() + LED;
        loop {
            let copies = all_copies(&self.ask_for_copies(m));
            let best = furthest(&copies);
            let (mut open, mut second) = (Vec::new(), Vec::new());
            for db in self.databases().iter().flatten() {
                for group in std::iter::once(None).chain((0..m.shards.len() as u32).map(Some)) {
                    let name = group_name(db.name(), group);
                    let placed = group.map_or(m.nodes.len(), |s| m.shards[s as usize].len());
                    match best.get(&(db.name().to_string(), group)) {
                        None => open.push((name, "no copy of it was found".into())),
                        Some((_, c)) if counts(c, lost.id) => {
                            open.push((name, format!("it counts node {} still", lost.name)));
                        }
                        Some((_, c)) if !c.leads => open.push((name, "nobody leads it yet".into())),
                        Some((_, c)) if c.voters.len() > 1 || c.voters.iter().any(|v| v.len() < placed) => {
                            second.push(name);
                        }
                        Some(_) => {}
                    }
                }
            }
            if open.is_empty() || Instant::now() >= deadline {
                return (open, second);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Asks a node, this one too, to do something.
    pub(super) fn ask_node(&self, node: NodeId, msg: Msg, most: Duration) -> Result<Msg> {
        match node == self.me() {
            true => serve::answer(self, msg, node),
            false => self.call(node, &msg, true, Wait::For(most)),
        }
    }

    /// What every node tells of its copies, those on their way out too. (One
    /// that does not answer is missing.) The databases are named as here: the
    /// nodes' configurations may write a name in other letters.
    fn ask_for_copies(&self, m: &ClusterMembership) -> Told {
        let leaving = self.leaving();
        let nodes: BTreeSet<NodeId> = m.nodes.iter().chain(&leaving).map(|n| n.id).chain([self.me()]).collect();
        std::thread::scope(|s| {
            let asked: Vec<_> =
                nodes.into_iter().map(|n| s.spawn(move || (n, self.ask_node(n, Msg::CopiesLeft, TELL)))).collect();
            let answers = asked.into_iter().filter_map(|a| a.join().ok());
            let told = answers.filter_map(|(n, told)| match told {
                Ok(Msg::CopiesAre(told)) => Some((n, self.named_as_here(*told))),
                _ => None,
            });
            told.collect()
        })
    }

    pub(super) fn named_as_here(&self, mut told: Copies) -> Copies {
        let here: Vec<String> = self.databases().iter().flatten().map(|db| db.name().to_string()).collect();
        let name = |db: &mut String| {
            if let Some(same) = here.iter().find(|h| h.eq_ignore_ascii_case(db)) {
                db.clone_from(same);
            }
        };
        told.databases.iter_mut().for_each(name);
        told.copies.iter_mut().map(|c| &mut c.db).for_each(name);
        told
    }

    fn look_time(&self) -> Duration {
        #[cfg(feature = "test-support")]
        if let Some(only) = *self.look_for.lock() {
            return only;
        }
        LOOK_FOR.max(Duration::from_millis(self.config.election_timeout_ms) * 40)
    }

    /// Has every node look for the lost one, for so long: refused where
    /// anything of it is found.
    fn found_nowhere(&self, lost: &Lost, m: &ClusterMembership, told: &Told, most: Duration) -> Done<()> {
        let addresses = self.addresses_of(lost.id, &lost.name, m.node(lost.id).map(|n| n.address.as_str()));
        let msg = || Msg::LookFor {
            number: lost.id,
            name: lost.name.clone(),
            addresses: addresses.clone(),
            for_ms: most.as_millis() as u64,
        };
        let looked: Vec<(NodeId, Result<Msg>)> = std::thread::scope(|s| {
            let asks = told.keys().map(|n| (*n, msg()));
            let asked: Vec<_> = asks.map(|(n, msg)| s.spawn(move || (n, self.ask_node(n, msg, most + TELL)))).collect();
            asked.into_iter().filter_map(|a| a.join().ok()).collect()
        });
        for (node, found) in looked {
            let by = self.spoken_of(node);
            let why = match found {
                Ok(Msg::Looked(None)) => continue,
                Ok(Msg::Looked(Some(found))) => self.found_text(lost, &found, &by, &all_copies(told)),
                other => {
                    let why = other.err().map_or("an unexpected reply".into(), |e| text_of(&e));
                    format!("Node {by} could not look for node {}: {why}. Send the request again.", lost.name)
                }
            };
            return refused(409, why);
        }
        Ok(())
    }

    /// Refuses to add a node while a group counts a lost number still: that
    /// is finished first.
    pub(super) fn refuse_while_a_lost_one_counts(&self, m: &ClusterMembership) -> Result<()> {
        let lost = self.lost_nodes();
        if lost.is_empty() {
            return Ok(());
        }
        let copies = all_copies(&self.ask_for_copies(m));
        let best = furthest(&copies);
        match lost.iter().find(|l| best.values().any(|(_, c)| counts(c, l.id))) {
            None => Ok(()),
            Some(l) => Err(io_err(format!(
                "no node is added: finish declaring node {} (number {}) lost first (DeclareNodeLost)",
                l.name, l.id
            ))),
        }
    }

    /// Added to the answer where a group of two has no majority. (Its voters
    /// count where a member of it is here: the catalog may place it on two of
    /// three it has still.)
    pub(super) fn where_one_of_two_is_lost(&self, db: &str, group: Group) -> &'static str {
        let copies = self.raft(db, group).map(|raft| {
            let m = raft.metrics().borrow_watched().membership_config.clone();
            m.membership().get_joint_config().iter().map(BTreeSet::len).max().unwrap_or(0)
        });
        match copies.unwrap_or_else(|| self.members(group).len()) {
            2 => " It has two copies and needs both: where one of its nodes is gone for good, an administrator can have it go on with the other (DeclareNodeLost).",
            _ => "",
        }
    }

    /// A declaration comes to a step of its (tests: see `stop_before`).
    pub(super) fn before(&self, step: LossStep) -> Result<()> {
        #[cfg(feature = "test-support")]
        if *self.loss_stops.lock() == Some(step) {
            return Err(io_err(format!("stopped before {step:?}")));
        }
        let _ = step;
        Ok(())
    }

    /// Ends a declaration before a step, through this node or on it, as if the
    /// node had died there (tests).
    #[cfg(feature = "test-support")]
    pub fn stop_before(&self, step: Option<LossStep>) {
        *self.loss_stops.lock() = step;
    }

    /// How long a lost node is looked for (tests; `None`: as long as ever).
    #[cfg(feature = "test-support")]
    pub fn look_for_only(&self, most: Option<Duration>) {
        *self.look_for.lock() = most;
    }
}
