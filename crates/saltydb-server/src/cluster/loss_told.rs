//! What a declaration that a node is lost answers: which node is meant, why it
//! is refused, what is to be known before it is sent (see `lost`).

use super::copies::{plan, Copy, Doubt, Plan, Then, Why};
use super::lost::*;
use super::*;
use saltydb_core::time::iso_ms;
use serde_json::json;

/// A node heard this many seconds ago may be restarting.
const HEARD_LATELY: u64 = 15 * 60;
const DAY_MS: u64 = 24 * 3600 * 1000;

impl Cluster {
    /// The node a request names. A number is what counts: a name may have been
    /// given to another node since, and a group count the number of before.
    pub(super) fn which(&self, ask: &Declare, m: &ClusterMembership, told: &Told) -> Done<Lost> {
        let copies = all_copies(told);
        let best = furthest(&copies);
        let counted: BTreeSet<NodeId> = best.values().flat_map(|(_, c)| c.voters.iter().flatten().copied()).collect();
        let named = |id: NodeId| -> String {
            let name = m.node(id).map(|n| n.name.clone());
            let name = name.or_else(|| told.values().find_map(|t| t.names.get(&id).cloned()));
            name.unwrap_or_else(|| format!("number {id}"))
        };
        let is_it = |id: &NodeId| named(*id) == ask.id || format!("number {id}") == ask.id;
        let member = m.id_of(&ask.id);
        let left: Vec<NodeId> = counted.iter().copied().filter(|id| m.node(*id).is_none() && is_it(id)).collect();
        let before: Vec<NodeId> = told.values().flat_map(|t| &t.lost).map(|l| l.id).filter(is_it).collect();
        let none = || Err(NotDone { status: 404, message: format!("Node '{}' not found.", ask.id) });
        let id = match ask.number {
            Some(n) if left.contains(&n) || before.contains(&n) || member == Some(n) => n,
            Some(_) if member.is_none() && left.is_empty() && before.is_empty() => return none(),
            Some(n) => return refused(409, format!("Number {n} is not node {}.", ask.id)),
            None => match (left.as_slice(), member, before.last()) {
                ([one], ..) => *one,
                ([], Some(member), _) => member,
                ([], None, Some(before)) => *before,
                ([], None, None) => return none(),
                (several, ..) => {
                    let where_is = |id: &NodeId| {
                        let groups = best.iter().filter(|(_, (_, c))| counts(c, *id));
                        let groups: Vec<String> = groups.map(|((db, g), _)| group_name(db, *g)).collect();
                        format!("number {id} ({})", groups.join(", "))
                    };
                    let which: Vec<String> = several.iter().map(where_is).collect();
                    return refused(
                        409,
                        format!(
                            "Several nodes named {} are counted: {}. Say which with Number.",
                            ask.id,
                            which.join(" and ")
                        ),
                    );
                }
            },
        };
        Ok(Lost { id, name: named(id) })
    }

    /// Refuses where another node does not answer, or lacks a database: it may
    /// know more of the lost one, or have the copy that is left.
    pub(super) fn everyone_answers(&self, lost: &Lost, m: &ClusterMembership, told: &Told) -> Done<()> {
        if let Some(silent) = m.nodes.iter().find(|n| n.id != lost.id && !told.contains_key(&n.id)) {
            // (Slow is not gone: it is not to be removed for that.)
            if self.call(silent.id, &Msg::Number, true, Wait::For(CATALOG_ASK)).is_ok() {
                return refused(
                    409,
                    format!(
                        "Node {} answers, and has not told in time which copies it has. Send the request again.",
                        silent.name
                    ),
                );
            }
            let copies = all_copies(told);
            let up = |set: &BTreeSet<NodeId>| {
                set.iter().filter(|n| **n != lost.id && told.contains_key(n)).count() * 2 > set.len()
            };
            let best = furthest(&copies);
            let catalogs = best.iter().filter(|((_, g), _)| g.is_none()).all(|(_, (_, c))| c.voters.iter().all(up));
            let then = match catalogs {
                true => "Start it, or if it is gone for good too, remove it first (RemoveNode).".to_string(),
                false => format!(
                    "Start node {} or node {}. If neither can be started, the cluster cannot go on: restore it from copies of its data folders.",
                    lost.name, silent.name
                ),
            };
            return refused(
                409,
                format!(
                    "Node {} does not answer, and it may know more of node {} or have the copy that is left. {then}",
                    silent.name, lost.name
                ),
            );
        }
        let mine: BTreeSet<&String> = told.get(&self.me()).map(|t| t.databases.iter().collect()).unwrap_or_default();
        for n in &m.nodes {
            let Some(theirs) = told.get(&n.id) else { continue };
            if let Some(db) = theirs.databases.iter().find(|db| !mine.contains(db)) {
                return refused(
                    409,
                    format!(
                        "Node {} has database '{db}' of the cluster, and node {} has not. Send the request to a node that has every database.",
                        n.name, self.config.node_id
                    ),
                );
            }
            if let Some(db) = mine.iter().find(|db| !theirs.databases.contains(db)) {
                return refused(
                    409,
                    format!(
                        "Node {} runs without database '{db}', which this node has. Put the database back into that node's configuration and start it again; where its folder is gone, remove that node first (RemoveNode).",
                        n.name
                    ),
                );
            }
        }
        Ok(())
    }

    /// What was found of the node, and what to do.
    pub(super) fn found_text(&self, lost: &Lost, found: &Found, by: &str, copies: &[(NodeId, Copy)]) -> String {
        let name = &lost.name;
        match found {
            Found::Answers(at) => {
                let needs = plan(lost.id, copies, (&[], &[]));
                let then = match needs.iter().all(|p| p.then == Then::WithTheOthers) {
                    true => "If it is to go, remove it with RemoveNode.",
                    false => {
                        "If it is to go, stop it and send the request again. It is then out with all its databases."
                    }
                };
                format!("Node {name} answers at {at} (asked by node {by}). It is not lost. {then}")
            }
            Found::Something(at, why) => format!(
                "Something answers at {at}, where node {name} was, and does not say who it is (asked by node {by}: {why}). It may be node {name}: stop it. If the address belongs to something else now, make it unreachable from every node while this runs (a firewall rule)."
            ),
            Found::Asked(ago) => format!(
                "Node {name} sent a request to node {by} {ago} s ago: it works and is cut off from some nodes. Stop it, then send the request again."
            ),
        }
    }

    /// Refuses where a group cannot go on, or where every one can without it.
    pub(super) fn can_go_on(&self, lost: &Lost, m: &ClusterMembership, plans: &[Plan]) -> Done<()> {
        if let Some((group, why)) = plans.iter().find_map(|p| self.cannot(lost, p)) {
            return refused(409, format!("{group} cannot go on: {why}"));
        }
        if plans.iter().all(|p| p.then == Then::WithTheOthers) && m.node(lost.id).is_some() {
            let name = &lost.name;
            return refused(
                409,
                format!("Every group still has a majority without node {name}: remove it with RemoveNode."),
            );
        }
        Ok(())
    }

    /// Why a group cannot go on, if it cannot, and what is to be done.
    pub(super) fn cannot(&self, lost: &Lost, p: &Plan) -> Option<(String, String)> {
        let Then::Not(why, on) = &p.then else { return None };
        let restore = format!(
            "Start node {} if that is possible at all. Else restore the whole cluster from copies of its data folders (a cluster has no other backup; see Storage and recovery).",
            lost.name
        );
        let on = on.map_or(String::new(), |n| self.spoken_of(n));
        let why = match why {
                Why::OnlyCopy => format!("node {} had its only copy. {restore}", lost.name),
                Why::MostGone(n) => format!(
                    "it had {n} copies and most of them are gone. The copy on node {on} may lack changes that were acknowledged. {restore}"
                ),
                Why::Changed => format!(
                    "its copies were being changed or were changed since, and it cannot be shown that the copy on node {on} has every change that was acknowledged. {restore}"
                ),
                Why::NotWhole => {
                    format!("the copy on node {on} was not complete (it was being brought up to date). {restore}")
                }
                Why::Leaves => {
                    format!("node {on} was being removed from the cluster when node {} was lost. {restore}", lost.name)
                }
                Why::Damaged(what) => format!("on node {on}, {what}. {restore}"),
                Why::Stopped(e) => format!(
                    "the copy on node {on} has stopped ({e}). Mend the disk, start node {on} again and send the request again."
                ),
            };
        Some((group_name(&p.db, p.group), why))
    }

    /// Refuses a sentence that is not the one asked for: the longer one where
    /// a copy may lack the last changes, and only there. (Either, once the
    /// node is barred: that is the same request sent again.)
    pub(super) fn confirmed(
        &self,
        lost: &Lost,
        plans: &[Plan],
        confirm: &str,
        (doubts, barred): (bool, bool),
    ) -> Done<()> {
        let (short, long) = sentences(&lost.name);
        if barred && confirm == long {
            return Ok(());
        }
        if confirm == if doubts { &long } else { &short } {
            return Ok(());
        }
        if !doubts {
            return refused(400, format!("Send \"Confirm\": \"{short}\"."));
        }
        let first = plans.iter().find_map(|p| match p.then {
            Then::Alone(on, Some(doubt)) => Some((group_name(&p.db, p.group), self.doubtful(lost, on, doubt))),
            _ => None,
        });
        let (group, why) = first.unwrap_or_default();
        refused(409, format!("{group} cannot go on: {why}"))
    }

    fn lacking(&self, on: NodeId, doubt: Doubt) -> String {
        let on = self.spoken_of(on);
        let why = match doubt {
            Doubt::Unsynced => {
                format!("it was written under Storage.SyncMode Never, and node {on} was started again since")
            }
            Doubt::Cut => "the end of its log was damaged and cut away".to_string(),
        };
        format!("the copy on node {on} may lack the last changes that were acknowledged ({why})")
    }

    /// The groups that go on with a copy that may lack something, with why.
    pub(super) fn may_lack(&self, plans: &[Plan]) -> Vec<String> {
        let of = |p: &Plan| match p.then {
            Then::Alone(on, Some(doubt)) => {
                Some(format!("{}: {}", group_name(&p.db, p.group), self.lacking(on, doubt)))
            }
            _ => None,
        };
        plans.iter().filter_map(of).collect()
    }

    fn doubtful(&self, lost: &Lost, on: NodeId, doubt: Doubt) -> String {
        format!(
            "{}. Start node {} if that is possible at all. To go on without them, send \"Confirm\": \"{}\".",
            self.lacking(on, doubt),
            lost.name,
            sentences(&lost.name).1
        )
    }

    /// What is to be known of a request before it is made (`before`), or once
    /// it was.
    pub(super) fn warnings(
        &self,
        lost: &Lost,
        m: &ClusterMembership,
        told: &Told,
        plans: &[Plan],
        before: bool,
    ) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let name = &lost.name;
        let alone: Vec<&Plan> = plans.iter().filter(|p| matches!(p.then, Then::Alone(..))).collect();
        if before {
            out.push(format!(
                "This cannot be undone. Node {name} can never take part again with the data it has; empty its folders before the machine is used again."
            ));
            out.push(format!(
                "No node can tell a node that is gone from one that works and is cut off from all of them. Be sure that node {name} does not run."
            ));
            if alone.iter().any(|p| p.group.is_none()) {
                out.push("Never send this to both nodes: each would go on without the other, and the changes of one are then lost.".into());
            }
            if let Some(ago) = heard_ago(told, lost.id).filter(|ago| *ago < HEARD_LATELY) {
                out.push(format!(
                    "Node {name} was heard {ago} s ago. A machine that restarts is silent for minutes: wait, and look at it."
                ));
            }
            let now = saltydb_core::time::now_ms();
            if let Some(at) = newest_change(told).filter(|at| now.saturating_sub(*at) > DAY_MS) {
                let (day, days) = (iso_ms(at), now.saturating_sub(at) / DAY_MS);
                out.push(format!(
                    "The newest change in the copies left is from {}, {days} days ago. If the cluster was in use since, this is an old copy: do not go on.",
                    &day[..10]
                ));
            }
            for p in &alone {
                if let Then::Alone(on, Some(doubt)) = p.then {
                    out.push(format!("{}: {}", group_name(&p.db, p.group), self.doubtful(lost, on, doubt)));
                }
            }
        }
        if before {
            // (Refused, where the number is not barred yet.)
            let cannot = plans.iter().filter_map(|p| self.cannot(lost, p));
            out.extend(cannot.map(|(group, why)| format!("{group} cannot go on: {why}")));
        }
        if !before {
            let lacking = self.may_lack(plans).into_iter();
            out.extend(lacking.map(|l| format!("{l}. It went on with that copy: look at what was written last.")));
        }
        let open: u64 = alone.iter().filter_map(|p| p.copy.as_ref()).map(not_known).sum();
        if open > 0 {
            let will = if before { "will be" } else { "were" };
            out.push(format!(
                "{open} entries at the end of the copies left were not known to be committed. What they change {will} made: a request that was answered 503 may have been made after all."
            ));
        }
        if m.nodes.iter().filter(|n| n.id != lost.id).count() == 1 && !alone.is_empty() {
            let one: Vec<String> = alone.iter().map(|p| group_name(&p.db, p.group)).collect();
            out.push(format!(
                "One copy only from then on: {}. Add a node (AddNode) as soon as you can.",
                one.join(", ")
            ));
        }
        if self.config.catalog_node == *name && m.id_of(name).is_none_or(|id| id == lost.id) {
            out.push(format!("Cluster.CatalogNode names node {name}: name another in every node's configuration."));
        }
        out
    }

    pub(super) fn answer_of(
        &self,
        done: bool,
        lost: &Lost,
        told: &Told,
        looked: u64,
        plans: &[Plan],
        warnings: Vec<String>,
    ) -> serde_json::Value {
        let groups: Vec<serde_json::Value> = plans
            .iter()
            .map(|p| {
                let group = p.group.map_or("catalog".to_string(), |s| format!("shard {s}"));
                let (then, on) = match &p.then {
                    Then::Alone(on, _) => ("GoesOnAlone", Some(self.spoken_of(*on))),
                    Then::WithTheOthers => ("GoesOnWithTheOthers", None),
                    Then::Not(..) => ("CannotGoOn", None),
                };
                let mut of = json!({ "Database": p.db, "Group": group, "Then": then, "Copy": on });
                if let Some(c) = &p.copy {
                    of["LastEntry"] = json!(c.last.map_or(0, |l| l.index));
                    of["NotKnownCommitted"] = json!(not_known(c));
                }
                of
            })
            .collect();
        let mut answer = json!({
            "@odata.context": "$metadata#saltydb.NodeLost",
            "Done": done,
            "Node": { "Id": lost.name, "Number": lost.id, "LastHeardSeconds": heard_ago(told, lost.id) },
            "LookedForSeconds": looked,
            "NewestChange": newest_change(told).map(iso_ms),
            "Groups": groups,
            "Warnings": warnings,
        });
        if !done {
            // (Once the number is barred either sentence is taken.)
            let doubts = plans.iter().any(|p| matches!(p.then, Then::Alone(_, Some(_))));
            let (short, long) = sentences(&lost.name);
            let confirm = if doubts { long } else { short };
            answer["Send"] = json!({ "Id": lost.name, "Number": lost.id, "Confirm": confirm });
        }
        answer
    }
}

/// How many entries at a copy's end are not known to be committed.
fn not_known(c: &Copy) -> u64 {
    c.last.map_or(0, |l| l.index).saturating_sub(c.committed)
}

fn heard_ago(told: &Told, number: NodeId) -> Option<u64> {
    told.values().filter_map(|t| t.heard.get(&number).copied()).min()
}

/// When the newest change of any copy was made (milliseconds since 1970). One
/// date for all: a shard nobody writes to has an old one of its own.
fn newest_change(told: &Told) -> Option<u64> {
    told.values().flat_map(|t| &t.copies).filter_map(|c| c.changed_us).max().map(|us| us / 1000)
}
