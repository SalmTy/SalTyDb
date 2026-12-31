//! What a database is configured with: its storage, engine, password
//! rules, processes and sharding. (The server's configuration file, which
//! holds these per database beside the server's own sections and how a
//! database's requests are authenticated, is `saltydb_server::config`.)
//! Every field is optional and falls back to the defaults below; unknown
//! fields are rejected so typos are caught at startup instead of being
//! silently ignored.

use std::any::Any;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::name::NameKey;
use crate::{Error, Result};

/// One hosted database.
#[derive(Debug, Clone)]
pub struct DatabaseConfig {
    pub name: String,
    pub storage: StorageConfig,
    pub engine: EngineConfig,
    pub sharding: ShardingConfig,
    /// The settings of the `Security` section the engine keeps: the rules
    /// a new password keeps, who reads the security cubes (the section's
    /// other settings, how requests are authenticated, are the server's).
    pub security: SecurityRules,
    pub processes: ProcessConfig,
    /// What the program hosting the database keeps with it.
    pub host: HostSettings,
    /// The most changed cells the sandboxes of one user hold together; a
    /// write into a sandbox that would pass it is refused. Set by the
    /// program hosting the database (the server's
    /// `Server.MaxSandboxCellsPerUser`, for databases with security). 0: no
    /// limit.
    pub max_sandbox_cells_per_user: usize,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        DatabaseConfig {
            name: "SalTyDB".into(),
            storage: StorageConfig::default(),
            engine: EngineConfig::default(),
            sharding: ShardingConfig::default(),
            security: SecurityRules::default(),
            processes: ProcessConfig::default(),
            host: HostSettings::default(),
            max_sandbox_cells_per_user: 0,
        }
    }
}

/// When the transaction log is forced to stable storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncMode {
    /// fsync before every commit is acknowledged.
    Always,
    /// Leave flushing to the OS: a power loss can lose acknowledged writes
    /// (a process crash cannot: records are handed to the OS first). For
    /// databases that can be thrown away, as in tests.
    Never,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct StorageConfig {
    /// Directory holding this database's checkpoints and transaction log.
    pub data_directory: PathBuf,
    pub sync_mode: SyncMode,
    /// Roll over to a new log segment after this many bytes.
    pub log_segment_bytes: u64,
    /// Write a checkpoint automatically after this many log bytes (0 = never).
    pub checkpoint_after_log_bytes: u64,
    /// Folder backups are written into (`<folder>/<database>/<time>-<position>`).
    pub backup_directory: Option<PathBuf>,
    /// Write a backup this often (0 = only when asked for).
    pub backup_every_hours: u32,
    /// Backups kept in the folder; older ones are removed after a new one.
    pub backup_keep: u32,
}

impl Default for StorageConfig {
    fn default() -> Self {
        StorageConfig {
            data_directory: PathBuf::from("data/SalTyDB"),
            sync_mode: SyncMode::Always,
            log_segment_bytes: 256 * 1024 * 1024,
            checkpoint_after_log_bytes: 1024 * 1024 * 1024,
            backup_directory: None,
            backup_every_hours: 0,
            backup_keep: 7,
        }
    }
}

/// Process execution settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct ProcessConfig {
    /// Folder that relative file names of processes (data sources,
    /// `ASCIIOutput`) resolve against. Default: the data directory.
    pub file_directory: Option<PathBuf>,
    /// Deepest nesting of `ExecuteProcess` calls.
    pub max_nesting: usize,
    /// Process error logs kept (oldest are dropped first).
    pub max_error_logs: usize,
    /// A paused debugging session idle this long is aborted (and rolled
    /// back): a paused run holds the database's write lock.
    pub debug_timeout_seconds: u64,
    /// Whether `ExecuteCommand` may start programs on the server (through
    /// the system shell, as the server's own account).
    pub allow_execute_command: bool,
    /// Whether a program `ExecuteCommand` starts has the server's whole
    /// environment, as on the reference server, or only what a shell needs
    /// to find and run programs (`ti::COMMAND_ENVIRONMENT`): the server's
    /// own variables (credentials it was started with among them) are then
    /// not handed to whatever a process starts.
    pub execute_command_inherits_environment: bool,
    /// Whether the file functions of processes (`ASCIIOutput`,
    /// `ASCIIDelete`, `FileExists`, `WildcardFileSearch`,
    /// `RuleLoadFromFile`) and their file data sources may name files
    /// outside `FileDirectory`.
    pub allow_files_outside_directory: bool,
    /// Chores run once when the server starts, before it takes requests
    /// (the reference server's `StartupChores`), in this order.
    pub startup_chores: Vec<String>,
}

impl Default for ProcessConfig {
    fn default() -> Self {
        ProcessConfig {
            file_directory: None,
            max_nesting: 64,
            max_error_logs: 1000,
            debug_timeout_seconds: 600,
            allow_execute_command: true,
            execute_command_inherits_environment: true,
            allow_files_outside_directory: true,
            startup_chores: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct EngineConfig {
    /// Maximum number of cached consolidated values per cube.
    pub consolidation_cache_entries: usize,
    /// Require hierarchy-qualified MDX member references
    /// (`[Dim].[Hier].[Member]`). Disable for porting the reference server MDX that uses
    /// `[Dim].[Member]`.
    pub mdx_strict_names: bool,
    /// How long a writer waits for a transaction (a process run, an atomic
    /// batch) that holds a cube it wants to write.
    pub lock_wait_seconds: u64,
    /// How long a cube stays owned by a transaction on another node of a
    /// cluster once that node has stopped renewing its ownership (it died,
    /// or is cut off): a live transaction renews it several times in this
    /// time and owns the cube for as long as it runs.
    pub lock_lease_seconds: u64,
    /// Numeric attributes: a 0 written is kept, and shown among an element's
    /// attributes, where one never written is left out (the reference
    /// server's behaviour, an artefact of how it stores attribute values).
    /// Off: writing 0 clears the value, as writing 0 to any cell does.
    pub keep_numeric_attribute_zeros: bool,
    /// White space at the start and end of a text written to a cell or an
    /// attribute, and of a new element's name, is taken off, as on the
    /// reference server. Off: texts are kept as they were written.
    pub trim_text: bool,
    /// Records model changes (objects created, changed, deleted), sign-ins
    /// and sign-outs in the audit log (`AuditLogEntries`), as the reference
    /// server's `AuditLogOn`. On by default (the reference server's is off).
    pub audit_log: bool,
    /// The audit log's file is put aside (renamed with the time) past this
    /// size, in MB, and a new one begun; the hash chain goes on across them.
    pub audit_log_max_mb: u64,
    /// Files of the audit log put aside are deleted after this many days.
    /// 0: they are kept.
    pub audit_log_keep_days: u32,
    /// Every cell write logs what each cell held before it beside its new
    /// value, so that `TransactionLogEntries` shows `OldValue` (who
    /// changed a cell, and from what, as the reference server's
    /// transaction log). Off by default: each write then reads the cells
    /// it replaces, and the log grows by about as much again.
    pub log_old_values: bool,
    /// Texts compared in MDX (`=`, `<>`, `<`, `<=`, `>`, `>=`, the
    /// `WHEN`s of a `CASE` with an operand) are told apart by case:
    /// `"north" = "North"` is false. On by default. Off: compared without
    /// regard to case, as on the reference server. (Names are found without
    /// regard to case either way, and `Order` sorts without it.)
    pub mdx_case_sensitive: bool,
}

impl EngineConfig {
    pub(crate) fn lock_wait(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.lock_wait_seconds)
    }

    pub(crate) fn lock_lease(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.lock_lease_seconds)
    }
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            consolidation_cache_entries: 1 << 20,
            mdx_strict_names: true,
            lock_wait_seconds: 60,
            lock_lease_seconds: 15,
            keep_numeric_attribute_zeros: false,
            trim_text: false,
            audit_log: true,
            audit_log_max_mb: 100,
            audit_log_keep_days: 0,
            log_old_values: false,
            mdx_case_sensitive: true,
        }
    }
}

/// What the program that hosts a database keeps with it, to find it again
/// wherever it has the database (the server: how the database's requests
/// are authenticated). The engine reads none of it.
#[derive(Clone, Default)]
pub struct HostSettings(Option<Arc<dyn Any + Send + Sync>>);

impl HostSettings {
    pub fn new<T: Any + Send + Sync>(settings: T) -> Self {
        HostSettings(Some(Arc::new(settings)))
    }

    /// The settings, where they are a `T`.
    pub fn get<T: Any>(&self) -> Option<&T> {
        self.0.as_deref().and_then(|s| s.downcast_ref())
    }
}

impl std::fmt::Debug for HostSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "HostSettings(..)" } else { "HostSettings()" })
    }
}

/// The settings of a database's `Security` section the engine reads: the
/// rules a new password keeps, whoever sets it (a request, or a process's
/// `AssignClientPassword`), and who reads the security cubes.
#[derive(Debug, Clone)]
pub struct SecurityRules {
    /// Shortest password accepted (0: any), as the reference server's
    /// `PasswordMinimumLength`. 12 by default, as password standards ask
    /// (the reference server's 0 lets one letter be a password).
    pub password_minimum_length: usize,
    /// Refuse the passwords tried first by anyone guessing (`password`,
    /// `123456`, `qwerty` and their like: see
    /// `security::common_password`), whatever their length.
    pub password_deny_common: bool,
    /// How many of a user's last passwords, the current one included, a
    /// new one may not be (0: none is asked about; 1: the current one; at
    /// most 24). The earlier ones are kept as hashes.
    pub password_history: u32,
    /// Users who are not administrators of security read the security
    /// cubes (`}CubeSecurity`, `}ClientGroups`, `}ElementSecurity_<dim>`
    /// and the others: see `security::is_security_cube`) as `}CubeSecurity`
    /// gives them, and `DataAdmin` reads them all, as on the reference
    /// server. Off: only `ADMIN` and `SecurityAdmin` see them.
    pub security_cubes_by_rights: bool,
    /// Whoever reads a cube reads the text of its rules and of its drill
    /// rules (see `security::Principal::reads_rules`). Off: only `ADMIN` and
    /// `DataAdmin`, and of the security cubes `SecurityAdmin`.
    pub rules_text_for_readers: bool,
    /// The configured administrator (the server's `Security.AdminUser`):
    /// an administrator whatever its groups, as the reference server's
    /// built-in `Admin` is (empty: none).
    pub admin_user: String,
}

impl Default for SecurityRules {
    fn default() -> Self {
        SecurityRules {
            password_minimum_length: 12,
            password_deny_common: false,
            password_history: 0,
            security_cubes_by_rights: true,
            rules_text_for_readers: false,
            admin_user: "Admin".into(),
        }
    }
}

/// The most passwords `Security.PasswordHistory` may remember (each earlier
/// one is a hash of about a hundred bytes kept with its user, and checking
/// a new password against one takes as long as a sign-in).
pub const MOST_PASSWORDS_REMEMBERED: u32 = 24;

/// See [`ShardingConfig::executors`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecutorMode {
    Auto,
    Dedicated,
    Inline,
}

/// How a database spreads its cubes over shards (see `docs/design/sharding.md`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct ShardingConfig {
    /// Number of shards new cubes are spread over (0 = one per NUMA node).
    pub shards: u32,
    /// Where shard work runs: `Auto` (dedicated worker threads pinned to the
    /// shard's NUMA node on multi-node machines, the caller's thread
    /// otherwise), `Dedicated` (always pinned worker threads) or `Inline`.
    pub executors: ExecutorMode,
    /// Worker threads per pinned shard (0 = the node's CPUs divided by the
    /// shards on that node).
    pub threads_per_shard: usize,
    /// Runtime role in a cluster (set by the server from `Cluster`, never
    /// read from the configuration file).
    #[serde(skip)]
    pub role: Option<ClusterRole>,
}

/// This node's part of a clustered database. (The shards placed here come
/// from the cluster's nodes as they are: see `Database::place_shards`.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterRole {
    /// Whether this node owns the catalog.
    pub catalog: bool,
    /// Whether a replica of a shard serves reads here once it has applied
    /// the writes this node has seen committed (otherwise only the leader).
    pub follower_reads: bool,
}

/// A node of a cluster as the cluster knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberNode {
    /// The number the cluster gave the node, or rather its data folder, for
    /// good: it is counted under it in the consensus groups, and no other
    /// folder is ever given it. Below the membership's `next`.
    pub id: u64,
    pub name: String,
    /// Peer protocol address.
    pub address: String,
}

/// A node that was declared lost for good: its number is barred. What it
/// holds may never be counted, led by or read again, whenever it turns up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LostNode {
    pub id: u64,
    pub name: String,
    pub address: String,
    pub declared_ms: u64,
    /// Who declared it.
    pub by: String,
    /// Drawn at random: two declarations of one number, each on a side of a
    /// cluster that came apart, are not the same.
    pub mark: u64,
}

/// Most nodes a cluster can declare lost: two nodes tell each other which, as
/// they connect.
const MOST_LOST: usize = 1000;

/// The nodes of a cluster and where each shard's replicas are: catalog
/// state (`Op::SetClusterMembership`), so a node that joins or leaves is
/// known everywhere; the configuration file only seeds it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(try_from = "StoredMembership")]
pub struct ClusterMembership {
    /// Which cluster it is, whatever its nodes are called: drawn once, and
    /// the same in every membership the cluster ever has.
    pub cluster: u64,
    /// The next number to give to a node. Every change raises it, so a
    /// change made to what the cluster was before another one is told by it
    /// (see `may_follow`).
    pub next: u64,
    pub nodes: Vec<MemberNode>,
    /// Per shard, the ids of the nodes holding it (the first leads it at
    /// first).
    pub shards: Vec<Vec<u64>>,
    /// The nodes declared lost for good, in the order they were: every later
    /// membership has the list as it was, and what was added to it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lost: Vec<LostNode>,
}

/// A membership as it is read. One stored before the cluster's nodes were
/// numbered by it has neither of the first two: it is refused, as the
/// numbers it was counted under are not known.
#[derive(Deserialize)]
struct StoredMembership {
    cluster: Option<u64>,
    next: Option<u64>,
    nodes: Vec<MemberNode>,
    shards: Vec<Vec<u64>>,
    #[serde(default)]
    lost: Vec<LostNode>,
}

impl TryFrom<StoredMembership> for ClusterMembership {
    type Error = &'static str;

    fn try_from(m: StoredMembership) -> std::result::Result<ClusterMembership, &'static str> {
        match (m.cluster, m.next) {
            (Some(cluster), Some(next)) => {
                Ok(ClusterMembership { cluster, next, nodes: m.nodes, shards: m.shards, lost: m.lost })
            }
            _ => Err("the cluster's nodes were stored by a release that did not number them: make the data folders of the cluster's nodes again with this version"),
        }
    }
}

impl ClusterMembership {
    pub fn node(&self, id: u64) -> Option<&MemberNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn id_of(&self, name: &str) -> Option<u64> {
        self.nodes.iter().find(|n| n.name == name).map(|n| n.id)
    }

    /// Whether the catalog takes this membership where it has `now`: of the
    /// same cluster, with a higher counter, and no number passed on to
    /// another node. (A change is worked out from the membership a node has
    /// read, and is written whole. Of two made at once through two nodes the
    /// later one put back the node the other had removed, or gave its node
    /// the number the other had just given out, and two nodes voted as one.
    /// The very same one is refused too: two nodes that each made it would
    /// both take themselves for the one that had.) Nor does it take one that
    /// forgets a node declared lost, or has it among the nodes again.
    pub fn may_follow(&self, now: Option<&ClusterMembership>) -> Result<()> {
        if let Some(now) = now {
            let passed_on = self.nodes.iter().any(|n| now.node(n.id).is_some_and(|was| was.name != n.name));
            if self.next <= now.next || self.cluster != now.cluster || passed_on {
                return Err(Error::invalid("the cluster's nodes were changed meanwhile: send the request again"));
            }
            if !self.lost.starts_with(&now.lost) {
                return Err(Error::invalid("the cluster's nodes are not changed: a node declared lost is forgotten"));
            }
        }
        if let Some(l) = self.lost.iter().find(|l| self.node(l.id).is_some()) {
            return Err(Error::invalid(format!(
                "the cluster's nodes are not changed: number {} was declared lost for good",
                l.id
            )));
        }
        if self.lost.len() > MOST_LOST {
            return Err(Error::invalid(format!("the cluster has declared {MOST_LOST} nodes lost, and no more can be")));
        }
        let ids: BTreeSet<u64> = self.nodes.iter().map(|n| n.id).collect();
        let names: BTreeSet<&str> = self.nodes.iter().map(|n| n.name.as_str()).collect();
        if ids.len() < self.nodes.len() || names.len() < self.nodes.len() {
            return Err(Error::invalid("the cluster's nodes are not changed: two of them have one number or one name"));
        }
        if let Some(id) = ids.iter().find(|id| **id == 0 || **id >= self.next) {
            return Err(Error::invalid(format!(
                "the cluster's nodes are not changed: {id} is no number given before {}",
                self.next
            )));
        }
        if let Some(id) = self.shards.iter().flatten().find(|id| !ids.contains(id)) {
            return Err(Error::invalid(format!(
                "the cluster's nodes are not changed: a shard is placed on node {id}, which is none of them"
            )));
        }
        Ok(())
    }

    /// Shards a node holds.
    pub fn shards_of(&self, id: u64) -> Vec<u32> {
        (0..self.shards.len() as u32).filter(|s| self.shards[*s as usize].contains(&id)).collect()
    }
}

impl Default for ShardingConfig {
    fn default() -> Self {
        ShardingConfig { shards: 0, executors: ExecutorMode::Auto, threads_per_shard: 0, role: None }
    }
}

impl DatabaseConfig {
    /// A database storing its files under `dir` (handy for tests).
    pub fn in_dir(name: &str, dir: impl Into<PathBuf>) -> Self {
        let mut c = DatabaseConfig { name: name.into(), ..Default::default() };
        c.storage.data_directory = dir.into();
        c
    }

    /// The folder relative file names of processes and the documents
    /// resolve against: `Processes.FileDirectory`, or the data directory.
    pub fn file_directory(&self) -> &std::path::Path {
        self.processes.file_directory.as_deref().unwrap_or(&self.storage.data_directory)
    }

    pub fn validate(&self) -> Result<()> {
        if self.name.is_empty()
            || self.name.len() > 64
            || !self.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(Error::Config(format!(
                "database name {:?} must be 1-64 ASCII letters, digits, '_' or '-'",
                self.name
            )));
        }
        if NameKey::new(&self.name).as_str() == "api" {
            return Err(Error::Config("'api' is reserved and cannot be a database name".into()));
        }
        if self.storage.log_segment_bytes < 4096 {
            return Err(Error::Config("Storage.LogSegmentBytes must be at least 4096".into()));
        }
        for (setting, value) in [
            ("Engine.LockWaitSeconds", self.engine.lock_wait_seconds),
            ("Engine.LockLeaseSeconds", self.engine.lock_lease_seconds),
            ("Engine.ConsolidationCacheEntries", self.engine.consolidation_cache_entries as u64),
            ("Engine.AuditLogMaxMb", self.engine.audit_log_max_mb),
            ("Storage.BackupKeep", u64::from(self.storage.backup_keep)),
            ("Processes.DebugTimeoutSeconds", self.processes.debug_timeout_seconds),
        ] {
            if value == 0 {
                return Err(Error::Config(format!("{setting} must be at least 1")));
            }
        }
        if self.security.password_history > MOST_PASSWORDS_REMEMBERED {
            return Err(Error::Config(format!("Security.PasswordHistory is at most {MOST_PASSWORDS_REMEMBERED}")));
        }
        Ok(())
    }
}
