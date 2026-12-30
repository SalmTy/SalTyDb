//! Which nodes were declared lost, as two nodes that connect compare it: a
//! node of a cluster that went on without another, and that other one, tell
//! each other so before anything else is said.
//!
//! Each node keeps the list of the nodes that were declared lost, in the order
//! they were. Within one cluster the lists only grow, so of two nodes the one
//! that is behind has the beginning of the other's. A node that finds its own
//! number in a list that carries on its own is out. Two lists of which neither
//! begins with the other are of a cluster that came apart: both sides went on,
//! each without the other. Nobody is out then, and the two never speak.

use super::*;

/// What a node tells of itself as a connection begins.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Side {
    /// Its number, and the cluster that gave it (0: none yet).
    pub(super) cluster: u64,
    pub(super) number: NodeId,
    /// The nodes declared lost as it knows: their numbers, and the mark of
    /// each declaration.
    pub(super) lost: Vec<(NodeId, u64)>,
    /// The last of them, with who said so and when.
    pub(super) last: Vec<LostNode>,
}

/// How many declarations are told whole.
const TOLD_WHOLE: usize = 20;

/// What comes of two nodes that meet, for one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Meets {
    /// They go on (one of them may have yet to hear of a declaration).
    GoesOn,
    /// This node was declared lost by a cluster that carries on its own.
    IAmLost,
    /// The other one was.
    TheyAreLost,
    /// The cluster came apart: each side went on without some of the other.
    Apart,
}

impl Side {
    pub(super) fn of(held: Numbered, lost: &[LostNode]) -> Side {
        Side {
            cluster: held.cluster,
            number: held.number,
            lost: lost.iter().map(|l| (l.id, l.mark)).collect(),
            last: lost[lost.len().saturating_sub(TOLD_WHOLE)..].to_vec(),
        }
    }

    /// What it is, for this side, to meet the other. (A node that has no
    /// number yet has nothing to compare, nor one of another cluster.)
    pub(super) fn meets(&self, other: &Side) -> Meets {
        if self.number == 0 || other.number == 0 || self.cluster != other.cluster {
            return Meets::GoesOn;
        }
        let (longer, shorter) = match self.lost.len() >= other.lost.len() {
            true => (&self.lost, &other.lost),
            false => (&other.lost, &self.lost),
        };
        if !longer.starts_with(shorter) {
            return Meets::Apart;
        }
        let is_lost = |number| longer.iter().any(|(id, _)| *id == number);
        match (is_lost(self.number), is_lost(other.number)) {
            (true, _) => Meets::IAmLost,
            (_, true) => Meets::TheyAreLost,
            _ => Meets::GoesOn,
        }
    }
}

/// The nodes declared lost as a node knows: the longest list of its catalogs
/// (`recorded`), and after it those only its folders have (`barred`: declared
/// before a catalog could record it).
pub(super) fn all_lost(recorded: impl IntoIterator<Item = Vec<LostNode>>, barred: &[LostNode]) -> Vec<LostNode> {
    let mut all = recorded.into_iter().max_by_key(Vec::len).unwrap_or_default();
    for l in barred {
        if all.iter().all(|a| a.id != l.id) {
            all.push(l.clone());
        }
    }
    all
}

/// A node that was declared lost, as it learned it: kept in its folders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Out {
    /// The declaration, where the node that told it had it whole.
    pub(super) declared: Option<LostNode>,
    /// Which node told it.
    pub(super) told_by: String,
}

/// A node of a cluster that came apart, as it was met.
#[derive(Debug, Clone)]
pub(super) struct Stranger {
    pub(super) name: String,
    pub(super) number: NodeId,
    /// When it was met last, and when it was logged last.
    met_ms: u64,
    logged: Instant,
    /// Whom its side went on without.
    without: Vec<LostNode>,
}

/// How often it is logged that the cluster came apart.
const APART_EVERY: Duration = Duration::from_secs(600);

/// When a node was heard last, and when it asked for something last
/// (milliseconds since 1970, 0: never).
#[derive(Default)]
pub(super) struct Heard {
    any: std::sync::atomic::AtomicU64,
    asked: std::sync::atomic::AtomicU64,
}

fn who(l: &LostNode) -> String {
    format!("node {} (number {}, declared by {} at {})", l.name, l.id, l.by, saltydb_core::time::iso_ms(l.declared_ms))
}

impl Cluster {
    /// What this node tells of itself as a connection begins.
    pub(super) fn side(&self) -> Side {
        Side::of(self.held(), &self.lost.read())
    }

    /// The nodes declared lost for good, as this node knows.
    pub(super) fn lost_nodes(&self) -> Vec<LostNode> {
        self.lost.read().clone()
    }

    /// Whether a number is barred.
    pub(super) fn is_lost(&self, number: NodeId) -> bool {
        self.lost.read().iter().any(|l| l.id == number)
    }

    /// Looks up which nodes are declared lost by now, in the catalogs and in
    /// the folders. What they are known by goes: nobody speaks to a lost
    /// number any more, nor waits for it to leave.
    pub(super) fn learn_the_lost(&self) {
        let registry = self.serving();
        let recorded = registry.iter().flat_map(|r| r.databases()).filter_map(|db| db.model().cluster.clone());
        let mut lists: Vec<Vec<LostNode>> = recorded.map(|m| m.lost).collect();
        lists.push(self.membership.read().lost.clone());
        let barred: Vec<LostNode> = {
            let places = self.places.lock();
            lists.extend(places.values().map(|p| p.membership.lost.clone()));
            places.values().flat_map(|p| p.lost.clone()).collect()
        };
        let all = all_lost(lists, &barred);
        {
            let (mut gone, mut peers, mut names) = (self.gone.write(), self.peers.write(), self.names.write());
            for l in &all {
                gone.insert(l.id);
                peers.remove(&l.id);
                names.entry(l.id).or_insert_with(|| l.name.clone());
            }
        }
        *self.lost.write() = all;
    }

    /// Bars a number for good in this node's own folders, on disk as this
    /// returns: before the catalog can record it. One folder that has it bars
    /// it: where another one's could not be written the number is barred, and
    /// what comes after is not done. (Taken for not barred, the two nodes went
    /// on together until this one was started again and read it.)
    pub(super) fn bar(&self, lost: &LostNode) -> Result<()> {
        let registry = self.serving().ok_or_else(|| io_err("not serving"))?;
        let mut databases: Vec<_> = registry.databases().collect();
        databases.sort_by_key(|db| db.name().to_ascii_lowercase());
        let written = databases.into_iter().try_for_each(|db| {
            let mut places = self.places.lock();
            let Some(place) = places.get_mut(db.name()).filter(|p| p.used()) else { return Ok(()) };
            if place.lost.iter().any(|l| l.id == lost.id) {
                return Ok(());
            }
            place.lost.push(lost.clone());
            place.write(db).inspect_err(|_| {
                // (What the folder has is what counts. One that cannot be read
                // may have it.)
                if let Ok(kept) = Place::kept(db) {
                    place.lost = kept.map(|p| p.lost).unwrap_or_default();
                }
            })
        });
        self.learn_the_lost();
        written
    }

    /// Notes that a node was heard; `asked`: it asked this one for something.
    pub(super) fn heard_from(&self, number: NodeId, asked: bool) {
        if number == 0 {
            return;
        }
        let now = saltydb_core::time::now_ms();
        let note = |h: &Heard| {
            h.any.store(now, Ordering::Relaxed);
            if asked {
                h.asked.store(now, Ordering::Relaxed);
            }
        };
        if let Some(h) = self.heard.read().get(&number) {
            return note(h);
        }
        note(self.heard.write().entry(number).or_default());
    }

    /// When a number was heard last, and when it last asked for something
    /// (milliseconds since 1970).
    pub(super) fn last_heard(&self, number: NodeId) -> (Option<u64>, Option<u64>) {
        let of = |at: &std::sync::atomic::AtomicU64| Some(at.load(Ordering::Relaxed)).filter(|at| *at > 0);
        self.heard.read().get(&number).map_or((None, None), |h| (of(&h.any), of(&h.asked)))
    }

    /// What this node does as it meets another one, both of which proved the
    /// secret: takes itself out where it was declared lost, and says so where
    /// the cluster came apart. The node may be spoken to only where they go on.
    pub(super) fn meet(&self, name: &str, theirs: &Side) -> Meets {
        let met = self.side().meets(theirs);
        match met {
            Meets::GoesOn | Meets::TheyAreLost => {}
            Meets::IAmLost => {
                let me = self.me();
                let declared = theirs.last.iter().find(|l| l.id == me).cloned();
                self.go_out(Out { declared, told_by: name.to_string() });
            }
            Meets::Apart => self.note_apart(name, theirs),
        }
        met
    }

    /// Why the other node of a connection is not spoken to.
    pub(super) fn not_spoken_to(&self, name: &str, theirs: &Side, met: Meets) -> String {
        match met {
            Meets::Apart => format!(
                "node {name} is of a cluster that went on without some of this one's nodes, as this one did without some of its: nothing passes between the two"
            ),
            Meets::IAmLost => self.out_text().unwrap_or_default(),
            _ => format!(
                "node {name}, number {}, was declared lost for good: nothing it holds counts any more. To use its machine again stop the server there, empty all its data folders, start it and add it (AddNode)",
                theirs.number
            ),
        }
    }

    fn note_apart(&self, name: &str, theirs: &Side) {
        let mine = self.lost_nodes();
        let only = |of: &[LostNode], other: &[(NodeId, u64)]| -> Vec<LostNode> {
            of.iter().filter(|l| !other.contains(&(l.id, l.mark))).cloned().collect()
        };
        let here: Vec<String> = only(&mine, &theirs.lost).iter().map(who).collect();
        let there = only(&theirs.last, &Side::of(self.held(), &mine).lost);
        let (now, key) = (Instant::now(), theirs.number);
        {
            let mut apart = self.apart.lock();
            let known = apart.get(&key).filter(|s| now.duration_since(s.logged) < APART_EVERY).map(|s| s.logged);
            let stranger = Stranger {
                name: name.to_string(),
                number: theirs.number,
                met_ms: saltydb_core::time::now_ms(),
                logged: known.unwrap_or(now),
                without: there.clone(),
            };
            apart.insert(key, stranger);
            if known.is_some() {
                return;
            }
        }
        let there: Vec<String> = there.iter().map(who).collect();
        tracing::error!(
            "this cluster came apart: it went on without {}, and the one node {name} (number {}) is of went on without {}. Both may have taken changes since, and nothing passes between them. Keep one: stop every node of the other, empty their data folders and add them again (AddNode). What was changed there since is lost.",
            here.join(", "),
            theirs.number,
            there.join(", ")
        );
    }

    /// Whether this node was declared lost.
    pub(crate) fn is_out(&self) -> bool {
        self.is_out.load(Ordering::Acquire)
    }

    /// Whether this node was removed from the cluster, and has learned it.
    pub(crate) fn is_removed(&self) -> bool {
        self.is_removed.load(Ordering::Acquire)
    }

    /// What is said of this node once it was removed.
    pub(super) fn removed_text(&self) -> String {
        format!(
            "this node ({}, number {}) was removed from the cluster (RemoveNode): it serves nothing more. Stop it. To use the machine again: empty all its data folders, start it and add it (AddNode)",
            self.config.node_id,
            self.me()
        )
    }

    /// This node was removed from the cluster: it answers no user from now
    /// on, and keeps that in its folders. (Users, memberships and rights are
    /// here as they were when it was removed, for as long as it runs: one
    /// disabled since went on through it.)
    pub(super) fn taken_out(&self) {
        if self.is_removed.swap(true, Ordering::AcqRel) {
            return;
        }
        tracing::warn!("{}.", self.removed_text());
        let registry = self.serving();
        let mut places = self.places.lock();
        for db in registry.iter().flat_map(|r| r.databases()) {
            let Some(place) = places.get_mut(db.name()) else { continue };
            place.removed = true;
            if let Err(e) = place.write(db) {
                tracing::warn!(database = db.name(), error = %e, "the folder does not keep that this node was removed: it learns so again at its next start");
            }
        }
        drop(places);
        // (Each of its members of the groups asks whether it is left out.)
        let groups: Vec<_> = self.groups.read().keys().cloned().collect();
        groups.iter().for_each(|(db, group)| self.retire_later(db, *group));
    }

    /// What is said of this node once it was declared lost.
    pub(super) fn out_text(&self) -> Option<String> {
        let out = self.out.read().clone()?;
        let by = out
            .declared
            .map_or(String::new(), |l| format!(" by {} at {}", l.by, saltydb_core::time::iso_ms(l.declared_ms)));
        let (me, number) = (&self.config.node_id, self.me());
        Some(format!(
            "this node ({me}, number {number}) was declared lost for good{by}, as node {} says: the cluster went on without it. It takes part in nothing and serves nothing. To use this machine again: stop the server, empty all its data folders, start it and add it (AddNode); it gets a new number. What this folder holds and the others do not is not taken over",
            out.told_by
        ))
    }

    /// This node was declared lost: it shuts its groups down, serves nothing
    /// from now on, and keeps that in its folders.
    pub(super) fn go_out(&self, out: Out) {
        {
            let mut now = self.out.write();
            if now.is_some() {
                return;
            }
            *now = Some(out.clone());
        }
        self.is_out.store(true, Ordering::Release);
        tracing::error!("{}.", self.out_text().unwrap_or_default());
        let registry = self.serving();
        {
            let mut places = self.places.lock();
            for db in registry.iter().flat_map(|r| r.databases()) {
                let Some(place) = places.get_mut(db.name()) else { continue };
                place.out = Some(out.clone());
                if let Err(e) = place.write(db) {
                    tracing::warn!(database = db.name(), error = %e, "the folder does not keep that this node was declared lost: it asks again at its next start");
                }
            }
        }
        // (On a thread of its own: found out on a connection's, or within the
        // consensus runtime, whose threads the shutdown needs.)
        let this = self.this.clone();
        let ends = std::thread::Builder::new().name("saltydb-out".into()).spawn(move || {
            if let Some(c) = this.upgrade() {
                c.end_groups();
            }
        });
        if let Err(e) = ends {
            tracing::warn!(error = %e, "the groups of this node, which was declared lost, are not shut down: their thread could not be started. The others do not answer it");
        }
    }

    /// Asks after every node declared lost, where it was: one that turned up
    /// learns that it is out, and where the cluster came apart both sides say
    /// so. (Nobody would dial it else: neither side counts the other.)
    pub fn meet_the_lost(&self) {
        let nodes = self.membership().nodes;
        let mut at: BTreeSet<(String, String)> = BTreeSet::new();
        for l in self.lost_nodes() {
            let listed = self.config.node(&l.name).map(|n| n.address.clone());
            at.extend([Some(l.address), listed].into_iter().flatten().map(|a| (l.name.clone(), a)));
        }
        at.retain(|(_, address)| !address.is_empty() && nodes.iter().all(|n| n.address != *address));
        self.meet_at(at);
    }

    /// Opens a connection to each of these nodes, all at once: what comes of
    /// it is seen as they meet.
    fn meet_at(&self, at: BTreeSet<(String, String)>) {
        saltydb_core::par::together(at.into_iter().collect(), |(name, address)| {
            drop(self.ask_unnumbered(&MemberNode { id: 0, name, address }, &Msg::Number));
        });
    }

    /// Asks the other nodes once, as this one starts again, whether it was
    /// declared lost while it was down: before it takes part in anything or
    /// serves anybody.
    pub(super) fn meet_the_others(&self) {
        if self.is_out() || self.held() == NO_NUMBER || !self.places.lock().values().any(Place::used) {
            return;
        }
        let me = self.me();
        let others = self.membership().nodes.into_iter().filter(|n| n.id != me).map(|n| (n.name, n.address)).collect();
        self.meet_at(others);
        self.meet_the_lost();
    }

    /// `Lost` and `Apart` of `saltydb.ClusterStatus`.
    pub(super) fn lost_status(&self) -> (serde_json::Value, serde_json::Value) {
        use saltydb_core::time::iso_ms;
        let of = |l: &LostNode| serde_json::json!({ "Id": l.name, "Number": l.id, "Since": iso_ms(l.declared_ms), "By": l.by });
        let apart: Vec<serde_json::Value> = self
            .apart
            .lock()
            .values()
            .map(|s| {
                serde_json::json!({
                    "Id": s.name,
                    "Number": s.number,
                    "Met": iso_ms(s.met_ms),
                    "WentOnWithout": s.without.iter().map(of).collect::<Vec<_>>(),
                })
            })
            .collect();
        (self.lost.read().iter().map(of).collect::<Vec<_>>().into(), apart.into())
    }
}
