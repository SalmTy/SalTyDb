//! This node's place in the cluster: the number a data folder is counted under, kept in the folder. The number is the folder's, not the configuration's: a node votes and acknowledges under it, so no other folder ever does.

use super::*;
use crate::config::Config;
use crate::raft::{format_of, group_dir, read_kept, write_kept, ADD_AGAIN};
use std::path::Path;

/// A node by its number, and the cluster that gave the number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Numbered {
    pub cluster: u64,
    pub number: NodeId,
}

/// No number: what a node has that was given none yet, and what a connection
/// is for that is only to talk about numbers.
pub(super) const NO_NUMBER: Numbered = Numbered { cluster: 0, number: 0 };

/// What a node says of its number (see `Msg::Number`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct NumberTold {
    /// The node's name.
    pub(super) node: String,
    /// The number it has (`NO_NUMBER`: none).
    pub(super) held: Numbered,
    /// That number, where it is the node's for good (see `Place::used`).
    pub(super) used: Option<NodeId>,
    /// Its databases that have none.
    pub(super) without: Vec<String>,
    /// Those the cluster is founded in there.
    pub(super) founded: Vec<String>,
    /// Those that have the number, and no group ran in yet: the first message
    /// for it starts them.
    pub(super) given: Vec<String>,
}

/// The file of a database's folder `raft` that says which node it is of.
const NODE_FILE: &str = "node";

/// What a database's folder keeps of the node it is of
/// (`<database folder>/raft/node`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Place {
    pub(super) name: String,
    pub(super) number: NodeId,
    /// The cluster as the number was taken.
    pub(super) membership: ClusterMembership,
    /// Whether the node was added to a cluster that ran (`AddNode`), and is
    /// not one of those it was founded with.
    pub(super) joined: bool,
    /// The groups this node sets up: their first members are those of
    /// `membership`.
    pub(super) founds: BTreeSet<Group>,
    /// The groups that ever ran in this folder.
    pub(super) started: BTreeSet<Group>,
    /// Whether the catalog here was once as far as its leader's (see
    /// `Cluster::closed`).
    pub(super) caught_up: bool,
    /// The nodes the groups may count, as this node last knew: the
    /// cluster's, and those on their way out of it (see `Cluster::leaving`).
    pub(super) counted: Vec<MemberNode>,
    /// Those that have left every group, by number: they are told the members
    /// of their groups still, and nothing else (see `Cluster::is_for_us`).
    pub(super) gone: BTreeMap<NodeId, String>,
    /// The databases of the node that are founded, this one among them, in
    /// lower case: what the others' folders say of one whose own is gone
    /// (see `Cluster::has_lost`).
    pub(super) had: BTreeSet<String>,
    /// Every node this one ever knew, by number: a group may count the number
    /// a node had before it was added again.
    #[serde(default)]
    pub(super) names: BTreeMap<NodeId, String>,
    /// The nodes this one declared lost before a catalog could record it (see
    /// `Cluster::bar`).
    #[serde(default)]
    pub(super) lost: Vec<LostNode>,
    /// This node was declared lost itself.
    #[serde(default)]
    pub(super) out: Option<Out>,
    /// This node was removed from the cluster, and knows it (see
    /// `Cluster::taken_out`).
    #[serde(default)]
    pub(super) removed: bool,
}

impl Place {
    /// Whether the number was counted in a group, or may have been: it is
    /// this folder's for good. One that is not used may be replaced.
    pub(super) fn used(&self) -> bool {
        !self.started.is_empty() || self.founds.contains(&None)
    }

    pub(super) fn write(&self, db: &Database) -> Result<()> {
        let raft = db.config().storage.data_directory.join("raft");
        std::fs::create_dir_all(&raft).map_err(io_err)?;
        write_kept(&raft, NODE_FILE, self).map_err(io_err)
    }

    /// What a database's folder keeps now.
    pub(super) fn kept(db: &Database) -> Result<Option<Place>> {
        read_kept(&db.config().storage.data_directory.join("raft").join(NODE_FILE)).map_err(io_err)
    }

    /// Takes the number of a database's folder away.
    pub(super) fn remove(db: &Database) -> Result<()> {
        match std::fs::remove_file(db.config().storage.data_directory.join("raft").join(NODE_FILE)) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(io_err(e)),
            _ => Ok(()),
        }
    }

    /// The number and the cluster it is one of.
    pub(super) fn held(&self) -> Numbered {
        Numbered { cluster: self.membership.cluster, number: self.number }
    }
}

/// Of the places the databases' folders keep, those of the number the node
/// has: the one a folder is used under, or the one all of them have. (Folders
/// of no use yet that differ: the node was stopped while it was given a
/// number, which nobody counts then.)
pub(super) fn keep_one(places: &mut HashMap<String, Place>) -> Numbered {
    let used = places.values().find(|p| p.used()).map(Place::held);
    let mut each = places.values().map(Place::held);
    let one = used.or_else(|| each.next().filter(|first| each.all(|other| other == *first)));
    let held = one.unwrap_or(NO_NUMBER);
    places.retain(|_, p| p.held() == held);
    held
}

/// The places the databases' folders keep, by database. Refuses, and writes
/// nothing, where one is not this node's: the folder of another node, or of
/// a cluster's node where the configuration has no cluster; consensus groups
/// of another format, or without the number they were counted under; the
/// folders of two nodes as two databases of one.
pub(crate) fn check_folders(config: &Config) -> Result<HashMap<String, Place>> {
    let me = config.cluster.as_ref().map(|c| c.node_id.as_str());
    let mut places: HashMap<String, Place> = HashMap::new();
    for db in &config.databases {
        let Some(place) = check_folder(&db.storage.data_directory, me)? else { continue };
        let other = places.iter().find(|(_, p)| p.used() && place.used() && p.held() != place.held());
        if let Some((name, p)) = other {
            return Err(Error::Config(format!(
                "the data folders of databases '{name}' and '{}' are of two nodes: number {} and number {} of a cluster. Start each node on its own data folders",
                db.name, p.number, place.number
            )));
        }
        places.insert(db.name.clone(), place);
    }
    Ok(places)
}

/// The place one database's folder keeps, as node `me` finds it (`None`: a
/// server that is no cluster's).
fn check_folder(folder: &Path, me: Option<&str>) -> Result<Option<Place>> {
    let refused = |e: std::io::Error| Error::Config(e.to_string());
    let raft = folder.join("raft");
    let mut groups: Vec<std::path::PathBuf> = match std::fs::read_dir(&raft) {
        Ok(entries) => entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect(),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::Config(format!("{}: {e}", raft.display()))),
    };
    groups.sort();
    // (A server of no cluster may have gone on with the folder of a node of an
    // earlier version, which could be done: told to make it again, it would
    // have thrown away what was written since.)
    let of_a_group = |e: std::io::Error| {
        match (me, e.kind()) {
        (None, ErrorKind::InvalidData) => Error::Config(format!(
            "{e}. That is for the nodes of a cluster. No `Cluster` section is configured here: to go on with {} as a single server, with what was written to it as one, remove its `raft` folder. The last writes it was given as a cluster's node, acknowledged ones too, may be missing, and it cannot go back to the cluster",
            folder.display()
        )),
        _ => refused(e),
    }
    };
    let mut kept = false;
    for group in &groups {
        kept |= format_of(group).map_err(of_a_group)?;
    }
    let place: Option<Place> = read_kept(&raft.join(NODE_FILE)).map_err(refused)?;
    match (me, place) {
        (None, place) if kept || place.is_some() => {
            let node = place.map_or("a node".to_string(), |p| format!("node {}", p.name));
            Err(Error::Config(format!(
                "{}: this is the data folder of {node} of a cluster. To go on with it as a single server remove its `raft` folder: the last writes, acknowledged ones too, may then be missing, and it cannot go back to the cluster",
                folder.display()
            )))
        }
        (Some(me), Some(p)) if p.name != me => Err(Error::Config(format!(
            "{}: this is the data folder of node {} of a cluster, and not of node {me} (Cluster.NodeId): a node starts on its own data folders only",
            folder.display(),
            p.name
        ))),
        (Some(_), None) if kept => Err(Error::Config(format!(
            "{}: consensus groups are here, and the file `{NODE_FILE}` that says which number they were counted under is gone: {ADD_AGAIN}",
            raft.display()
        ))),
        (_, place) => Ok(place),
    }
}

/// Refuses a database that holds data of before this node had a number.
pub(super) fn refuse_data(db: &Database) -> Result<()> {
    let shards = db.shard_info().into_iter().map(|s| Some(s.id));
    if std::iter::once(None).chain(shards).any(|group| db.applied_lsn(group) > 0) {
        return Err(Error::Config(format!(
            "database '{}' holds data from before it joined the cluster; start cluster nodes with empty data directories",
            db.name()
        )));
    }
    Ok(())
}

impl Cluster {
    /// Whether a database was founded here and its folder has nothing of it
    /// any more, as the folders of the node's other databases say. (Taken
    /// for one that is not founded yet, it was passed over as the cluster's
    /// nodes were changed, and counted a node that was gone; and the node
    /// that founds the cluster, once the others were removed, founded it
    /// again, empty.)
    pub(super) fn has_lost(&self, db: &str) -> bool {
        let (places, name) = (self.places.lock(), db.to_ascii_lowercase());
        !places.get(db).is_some_and(Place::used) && places.values().any(|p| p.used() && p.had.contains(&name))
    }

    /// What is to be done about a database that is lost here.
    pub(super) fn lost(&self, db: &str) -> String {
        let me = &self.config.node_id;
        format!(
            "node {me} has lost the data folder of database '{db}', which was founded: through another node remove it from the cluster (RemoveNode), empty all its data folders, start it and add it again (AddNode). {} (A database that is to begin again empty is taken out of every node's configuration, and put back once each node was started without it.)",
            lost::LOST_ONE
        )
    }

    /// Brings what the folders keep of the cluster's nodes and of the node's
    /// databases up to date. A database that is configured no more is
    /// forgotten.
    pub(super) fn keep_known(&self) {
        let Some(registry) = self.serving() else { return };
        let mut places = self.places.lock();
        let counted: Vec<MemberNode> = self.membership().nodes.into_iter().chain(self.leaving()).collect();
        let names: BTreeMap<NodeId, String> = self.names.read().iter().map(|(id, n)| (*id, n.clone())).collect();
        let gone: BTreeMap<NodeId, String> = {
            let gone = self.gone.read().clone();
            gone.into_iter().filter_map(|id| Some((id, self.node_name(id)?))).collect()
        };
        let lower = |db: &Arc<Database>| db.name().to_ascii_lowercase();
        let configured: BTreeSet<String> = registry.databases().map(lower).collect();
        let used = || places.iter().filter(|(_, p)| p.used());
        let mut had: BTreeSet<String> = used().map(|(name, _)| name.to_ascii_lowercase()).collect();
        had.extend(used().flat_map(|(_, p)| p.had.intersection(&configured).cloned()));
        for db in registry.databases() {
            let Some(place) = places.get_mut(db.name()).filter(|p| p.used()) else { continue };
            if (&place.had, &place.counted, &place.gone, &place.names) == (&had, &counted, &gone, &names) {
                continue;
            }
            place.had.clone_from(&had);
            place.counted.clone_from(&counted);
            place.gone.clone_from(&gone);
            place.names.clone_from(&names);
            if let Err(e) = place.write(db) {
                tracing::warn!(database = db.name(), error = %e, "the folder does not keep the cluster's nodes and the node's databases of now");
            }
        }
    }

    /// Opens a group's log, and notes the group as one that ran in this
    /// folder: one that did before and whose own folder has nothing any more is
    /// refused. (Begun again empty it would give the votes it gave before
    /// once more, to others.) With it the members this node sets the group
    /// up with, if it does.
    pub(super) fn open_log(&self, db: &Database, group: Group) -> Result<(LogStore, Option<Vec<NodeId>>)> {
        let mut places = self.places.lock();
        let name = group_name(db.name(), group);
        let place = places
            .get_mut(db.name())
            .filter(|p| p.held() == self.held())
            .ok_or_else(|| io_err(format!("{name} is not started: this node has no number for the database")))?;
        let dir = group_dir(db, group);
        let ran = place.started.contains(&group);
        if ran && !format_of(&dir).map_err(io_err)? {
            return Err(Error::Config(format!(
                "{}: the state of {name} is gone from this folder, and this node has voted with it: {ADD_AGAIN}",
                dir.display()
            )));
        }
        let log = LogStore::open(&dir, db.config().storage.sync_mode).map_err(io_err)?;
        // (After the folder has its mark, and before anything votes: a stop
        // between leaves a group that never ran.)
        if !ran {
            place.started.insert(group);
            if let Err(e) = place.write(db) {
                place.started.remove(&group);
                return Err(e);
            }
        }
        let first = log.is_empty() && place.founds.contains(&group);
        let members = || match group {
            None => place.membership.nodes.iter().map(|n| n.id).collect(),
            Some(s) => place.membership.shards.get(s as usize).cloned().unwrap_or_default(),
        };
        Ok((log, first.then(members)))
    }
}
