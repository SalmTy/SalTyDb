//! This node's place in the cluster: the number a data folder is counted under, kept in the folder. The number is the folder's, not the configuration's: a node votes and acknowledges under it, so no other folder ever does.

use super::*;
use crate::config::Config;
use crate::raft::{format_of, group_dir, read_kept, write_kept};
use std::path::Path;

/// A node by its number, and the cluster that gave the number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Numbered {
    pub cluster: u64,
    pub number: NodeId,
}

/// The file of a database's folder `raft` that says which node it is of.
const NODE_FILE: &str = "node";

/// What a database's folder keeps of the node it is of
/// (`<database folder>/raft/node`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Place {
    name: String,
    pub(super) number: NodeId,
    /// The cluster as the number was taken.
    pub(super) membership: ClusterMembership,
    /// The groups this node sets up: their first members are those of
    /// `membership`.
    pub(super) founds: BTreeSet<Group>,
    /// The groups that ever ran in this folder.
    started: BTreeSet<Group>,
}

impl Place {
    /// Whether the number was counted in a group, or may have been: it is
    /// this folder's for good.
    pub(super) fn used(&self) -> bool {
        !self.started.is_empty() || self.founds.contains(&None)
    }

    fn write(&self, db: &Database) -> Result<()> {
        let raft = db.config().storage.data_directory.join("raft");
        std::fs::create_dir_all(&raft).map_err(io_err)?;
        write_kept(&raft, NODE_FILE, self).map_err(io_err)
    }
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

impl Place {
    /// The number and the cluster it is one of.
    fn held(&self) -> Numbered {
        Numbered { cluster: self.membership.cluster, number: self.number }
    }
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
    let mut kept = false;
    for group in &groups {
        kept |= format_of(group).map_err(refused)?;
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
            "{}: consensus groups are here, and the file `{NODE_FILE}` that says which number they were counted under is gone: remove the node from the cluster (RemoveNode), empty its data folders, start it and add it again (AddNode)",
            raft.display()
        ))),
        (_, place) => Ok(place),
    }
}

/// Refuses a database that holds data of before this node had a number.
fn refuse_data(db: &Database) -> Result<()> {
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
    /// Gives every database's folder that has none its place in the cluster
    /// `m`. All of them are looked at first: nothing is written where one
    /// cannot be the cluster's.
    pub(super) fn take_places(&self, registry: &Registry, m: &ClusterMembership) -> Result<()> {
        let _starting = self.starting.lock();
        let mut places = self.places.lock();
        let without: Vec<&Arc<Database>> = registry.databases().filter(|db| !places.contains_key(db.name())).collect();
        without.iter().try_for_each(|db| refuse_data(db))?;
        for db in without {
            let mut founds: BTreeSet<Group> = (0..m.shards.len() as u32)
                .filter(|s| m.shards[*s as usize].first() == Some(&self.me()))
                .map(Some)
                .collect();
            if self.config.is_catalog() {
                founds.insert(None);
            }
            let place = Place {
                name: self.config.node_id.clone(),
                number: self.me(),
                membership: m.clone(),
                founds,
                started: BTreeSet::new(),
            };
            place.write(db)?;
            places.insert(db.name().to_string(), place);
        }
        Ok(())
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
                "{}: the state of {name} is gone from this folder, and this node has voted with it: remove the node from the cluster (RemoveNode), empty its data folders, start it and add it again (AddNode)",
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
