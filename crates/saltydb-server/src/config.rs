//! The server's configuration: one JSON file with the HTTP server, the logs,
//! fault reports, the cluster and the databases. (What a database is
//! configured with is the engine's, `saltydb_core::config`, but for how its
//! requests are authenticated: [`SecurityConfig`].)

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use saltydb_core::config::{EngineConfig, HostSettings, ProcessConfig, SecurityRules, ShardingConfig, StorageConfig};
use saltydb_core::{Error, NameKey, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Config {
    pub server: ServerConfig,
    pub logging: LoggingConfig,
    pub reporting: ReportingConfig,
    /// The databases hosted by this server. Each one is fully isolated: its
    /// own model, transaction log and checkpoints.
    pub databases: Vec<DatabaseConfig>,
    /// Multi-node deployment (see docs/design/sharding.md). Absent: a
    /// single node owning every shard.
    pub cluster: Option<ClusterConfig>,
}

/// One hosted database as the configuration file gives it: what the engine
/// is configured with (`saltydb_core::DatabaseConfig`) and, in `Security`,
/// how the server authenticates its requests.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct DatabaseConfig {
    pub name: String,
    pub storage: StorageConfig,
    pub engine: EngineConfig,
    pub sharding: ShardingConfig,
    pub security: SecurityConfig,
    pub processes: ProcessConfig,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        DatabaseConfig::from_core(&saltydb_core::DatabaseConfig::default())
    }
}

impl DatabaseConfig {
    /// A database storing its files under `dir` (handy for tests).
    pub fn in_dir(name: &str, dir: impl Into<PathBuf>) -> Self {
        DatabaseConfig::from_core(&saltydb_core::DatabaseConfig::in_dir(name, dir))
    }

    /// The engine's settings, with the `Security` section's defaults beside
    /// its password rules.
    fn from_core(c: &saltydb_core::DatabaseConfig) -> Self {
        DatabaseConfig {
            name: c.name.clone(),
            storage: c.storage.clone(),
            engine: c.engine.clone(),
            sharding: c.sharding.clone(),
            security: SecurityConfig::default().with_rules(&c.security),
            processes: c.processes.clone(),
        }
    }

    /// What the engine is given: its own settings, the password rules, and
    /// this configuration to keep with the database (see [`security`]).
    pub fn engine(&self) -> saltydb_core::DatabaseConfig {
        saltydb_core::DatabaseConfig {
            name: self.name.clone(),
            storage: self.storage.clone(),
            engine: self.engine.clone(),
            sharding: self.sharding.clone(),
            security: self.security.rules(),
            processes: self.processes.clone(),
            host: HostSettings::new(self.clone()),
            // (The server sets it where users sign in: see `Registry::open`.)
            max_sandbox_cells_per_user: 0,
        }
    }

    /// The configuration a database runs with, as the file would give it.
    pub fn of_engine(engine: &saltydb_core::DatabaseConfig) -> DatabaseConfig {
        engine.host.get::<DatabaseConfig>().cloned().unwrap_or_else(|| DatabaseConfig::from_core(engine))
    }

    /// Checked when the configuration is read, before any database is
    /// opened.
    pub fn validate(&self) -> Result<()> {
        self.engine().validate()?;
        if !self.security.admin_password.is_empty() && !self.security.admin_password_hash.is_empty() {
            return Err(Error::Config("Security takes AdminPassword or AdminPasswordHash, not both".into()));
        }
        if !self.security.admin_password_hash.is_empty()
            && !crate::auth::is_password_hash(&self.security.admin_password_hash)
        {
            return Err(Error::Config(format!(
                "database '{}': Security.AdminPasswordHash is not a password hash (make one with saltydb --hash-password)",
                self.name
            )));
        }
        // A token is this provider's, and meant for this server, by its
        // issuer and audience: without them any token signed by a key of
        // the set signs in (with a provider of many tenants, any tenant's).
        if matches!(self.security.mode, SecurityMode::OAuth | SecurityMode::Mixed) {
            if let Some(o) = &self.security.oauth {
                if o.issuer.is_empty() || o.audience.is_empty() {
                    return Err(Error::Config(format!(
                        "database {:?}: Security.OAuth.Issuer and Security.OAuth.Audience must both be set",
                        self.name
                    )));
                }
                // (Whoever can change what comes back signs in as anybody.)
                if let Some(url) = o.jwks_url.as_deref().filter(|_| o.jwks_file.is_none()) {
                    let in_clear = !url.trim_start().to_ascii_lowercase().starts_with("https://");
                    if in_clear && !loopback_host(url_host(url.trim_start())) {
                        return Err(Error::Config(format!(
                            "database {:?}: Security.OAuth.JwksUrl is not an https:// address and leads to another machine: whoever is on the way could put in keys of their own and sign in as anybody (use https://, or keep the key set in a file and name it in Security.OAuth.JwksFile)",
                            self.name
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

/// How the requests of a database are authenticated: the `Security` section
/// it was opened with by the server ([`DatabaseConfig::engine`]). One opened
/// without it (not by the server) is shut to every request: its section is
/// not known, and a database whose section were lost must not be served as
/// open to all (the file's default, `Mode` `None`). Basic sign-in with no
/// first password, so no one signs in to it.
pub fn security(db: &saltydb_core::Database) -> &SecurityConfig {
    static SHUT: std::sync::OnceLock<SecurityConfig> = std::sync::OnceLock::new();
    db.config().host.get::<DatabaseConfig>().map(|c| &c.security).unwrap_or_else(|| {
        SHUT.get_or_init(|| SecurityConfig { mode: SecurityMode::Basic, ..SecurityConfig::default() })
    })
}

/// Whether a database's requests are authenticated (its security is not
/// `None`).
pub fn secured(db: &saltydb_core::Database) -> bool {
    security(db).mode != SecurityMode::None
}

/// How requests are authenticated (see docs/security.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityMode {
    /// No authentication: every request runs as an administrator.
    None,
    /// The reference server native users (HTTP Basic, password hashes kept by SalTyDB).
    Basic,
    /// OAuth 2.0 / OpenID Connect bearer tokens (e.g. Okta).
    OAuth,
    /// Both Basic and OAuth bearer tokens.
    Mixed,
}

/// A database's `Security` section: how its requests are authenticated,
/// which only the server reads, and the rules a new password keeps
/// (`PasswordMinimumLength`, `PasswordDenyCommon`, `PasswordHistory`), which
/// the engine is given too ([`DatabaseConfig::engine`]: processes set
/// passwords).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct SecurityConfig {
    pub mode: SecurityMode,
    /// Administrator created on first login when the database has no such
    /// user yet (member of ADMIN), and an administrator whatever its groups
    /// (as the reference server's built-in `Admin`): it may not be deleted,
    /// disabled, or taken out of `ADMIN` by a user's `PATCH`.
    pub admin_user: String,
    /// Its initial password (change it after the first login): sealed
    /// (`saltydb --seal`), from `SALTYDB_ADMIN_PASSWORD`, or in clear text
    /// in the configuration file, where the server replaces it by its hash
    /// (`AdminPasswordHash`) when it starts.
    pub admin_password: String,
    /// Its initial password as an Argon2 hash (`saltydb --hash-password`),
    /// instead of `AdminPassword`: the configuration then does not hold
    /// the password itself.
    pub admin_password_hash: String,
    /// Idle minutes before a session (its cookie) expires.
    pub session_timeout_minutes: u64,
    /// Hours a session lasts however busy it is kept (0: as long as it is
    /// used): its user signs in again after that.
    pub session_max_hours: u64,
    /// A user who changes their own password gives the current one too
    /// (`CurrentPassword` beside `Password`): a session taken over by
    /// someone else then cannot be made the taker's for good. Off: as the
    /// reference server, whose clients send the new password alone.
    pub password_change_needs_current: bool,
    #[serde(rename = "OAuth")]
    pub oauth: Option<OAuthConfig>,
    /// Shortest password accepted (0: any), as the reference server's
    /// `PasswordMinimumLength`. 12 by default, as password standards ask
    /// (the reference server's 0 lets one letter be a password).
    pub password_minimum_length: usize,
    /// Refuse the passwords tried first by anyone guessing (`password`,
    /// `123456`, `qwerty` and their like: see
    /// `security::common_password`), whatever their length.
    pub password_deny_common: bool,
    /// Failed Basic logins in a row after which an account is disabled
    /// (0: never), as the reference server's `MaximumLoginAttempts`.
    pub maximum_login_attempts: u32,
    /// Days a password lasts (0: for good): a Basic sign-in with an older
    /// one is refused until an administrator sets a new one (the only
    /// administrator is let in).
    pub password_max_age_days: u32,
    /// How many of a user's last passwords, the current one included, a
    /// new one may not be (0: none is asked about; 1: the current one; at
    /// most 24). The earlier ones are kept as hashes.
    pub password_history: u32,
    /// Days without a sign-in after which an account is disabled at its
    /// next sign-in with a password or an application token (0: never; the
    /// only administrator never). Counted from the last sign-in, the
    /// password last set, the account made or enabled again, whichever
    /// came last.
    pub max_inactive_days: u32,
    /// Minutes since its user last gave their credentials within which a
    /// session may change users, groups, security cells or tokens, take a
    /// backup or a purge, or change the configuration (0: any time). A
    /// request that sends the credentials again always may.
    pub reauth_minutes: u64,
    /// A query that names a member no element has is answered, for a user
    /// elements of that dimension may be hidden from, as one naming a
    /// hidden element (the name is no member), not with an error: by
    /// which of the two a name was answered, the user learned which names
    /// are elements they may not see. Off: as the reference server (and a
    /// mistyped name is an error for everyone).
    pub hide_unknown_members: bool,
    /// Users who are not administrators of security read the security
    /// cubes as `}CubeSecurity` gives them, and `DataAdmin` reads them
    /// all, as on the reference server. Off: only `ADMIN` and
    /// `SecurityAdmin` see them.
    pub security_cubes_by_rights: bool,
    /// Whoever reads a cube reads the text of its rules (`Rules`,
    /// `DrillthroughRules`, the statements of a trace). Off: only `ADMIN`
    /// and `DataAdmin`, and `SecurityAdmin` those of the security cubes; to
    /// others the properties are null.
    pub rules_text_for_readers: bool,
    /// The databases of this server whose signed-in users are taken here
    /// for the users of the same names (queries and cell writes that reach
    /// this database from a request to one of them). Users, passwords and
    /// identity providers are each database's own: a name signed in to
    /// another database is nobody here unless that database is listed.
    pub trust_users_of: Vec<String>,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        SecurityConfig {
            mode: SecurityMode::None,
            admin_user: "Admin".into(),
            admin_password: String::new(),
            admin_password_hash: String::new(),
            session_timeout_minutes: 60,
            session_max_hours: 0,
            password_change_needs_current: false,
            oauth: None,
            password_minimum_length: 0,
            password_deny_common: false,
            maximum_login_attempts: 0,
            password_max_age_days: 0,
            password_history: 0,
            max_inactive_days: 0,
            reauth_minutes: 0,
            hide_unknown_members: false,
            security_cubes_by_rights: false,
            rules_text_for_readers: false,
            trust_users_of: Vec::new(),
        }
        .with_rules(&SecurityRules::default())
    }
}

impl SecurityConfig {
    /// The settings of the section the engine reads.
    pub fn rules(&self) -> SecurityRules {
        SecurityRules {
            password_minimum_length: self.password_minimum_length,
            password_deny_common: self.password_deny_common,
            password_history: self.password_history,
            security_cubes_by_rights: self.security_cubes_by_rights,
            rules_text_for_readers: self.rules_text_for_readers,
            admin_user: self.admin_user.clone(),
        }
    }

    /// The section with the engine's settings these.
    pub fn with_rules(self, rules: &SecurityRules) -> Self {
        SecurityConfig {
            password_minimum_length: rules.password_minimum_length,
            password_deny_common: rules.password_deny_common,
            password_history: rules.password_history,
            security_cubes_by_rights: rules.security_cubes_by_rights,
            rules_text_for_readers: rules.rules_text_for_readers,
            admin_user: rules.admin_user.clone(),
            ..self
        }
    }
}

/// Bearer token validation (RS256 / ES256 JWTs).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct OAuthConfig {
    /// Expected `iss` (e.g. `https://example.okta.com/oauth2/default`).
    pub issuer: String,
    /// Expected `aud`: the token's audience, or one of its several. A
    /// token with no `aud` is for here when its `client_id` is this.
    pub audience: String,
    /// JSON Web Key Set URL (fetched at start and when an unknown key id
    /// appears).
    pub jwks_url: Option<String>,
    /// Or a local JWKS file (relative paths are the configuration file's
    /// folder's).
    pub jwks_file: Option<PathBuf>,
    /// Claim holding the user name (the token's `sub` where it has none).
    /// `sub` by default: the subject is the one a provider never lets
    /// change, where a name a user can change would sign them in as
    /// another user.
    /// A claim inside another is named by a path with dots
    /// (`realm_access.roles`).
    pub username_claim: String,
    /// Claim holding group names: a list, or one name (mapped to the
    /// reference server groups of the same name; a name given as a path,
    /// `/name`, by the name). Named by a path with dots where it lies
    /// inside another claim.
    pub groups_claim: String,
    /// Create unknown users on first login.
    pub auto_create_users: bool,
    /// The signature algorithms a token may be signed with. Symmetric ones
    /// (`HS256`, ...) are never taken, listed or not: the keys are
    /// published.
    pub algorithms: Vec<String>,
    /// Whether a token's group claim may put its user in `ADMIN`,
    /// `DataAdmin`, `SecurityAdmin` or `OperationsAdmin`. Off: those are
    /// given here, by an administrator, and a claim naming one is passed
    /// over (whoever names groups at the provider would administer this
    /// database).
    pub administrator_groups_from_token: bool,
}

impl Default for OAuthConfig {
    fn default() -> Self {
        OAuthConfig {
            issuer: String::new(),
            audience: String::new(),
            jwks_url: None,
            jwks_file: None,
            username_claim: "sub".into(),
            groups_claim: "groups".into(),
            auto_create_users: true,
            algorithms: vec!["RS256".into(), "ES256".into()],
            administrator_groups_from_token: false,
        }
    }
}

/// Nodes of a cluster. Every node gets the same `Nodes` list and its own
/// `NodeId`. Each database's cubes are spread over `Shards` shards; shard
/// `s` lives on the node listing it in `Shards` (default: round robin).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct ClusterConfig {
    /// This node.
    pub node_id: String,
    /// Node that founds the cluster: it numbers the nodes of its list as
    /// they all run for the first time. Every node names the same one.
    pub catalog_node: String,
    /// Shared secret every peer connection must present.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub secret: String,
    /// Or the file that holds it (its first line), so that the
    /// configuration does not: read when the server starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret_file: Option<PathBuf>,
    /// Total shards per database (default: one per node).
    pub shards: u32,
    /// Copies of every shard, each kept by a consensus group (default:
    /// `min(3, nodes)`). The catalog is kept by every node.
    pub replicas: u32,
    /// Build a consensus snapshot after this many log entries; the log up
    /// to it is then purged. 0, the default: by the size of the log
    /// instead, see `snapshot_after_log_mb`.
    pub snapshot_every_entries: u64,
    /// A group builds a consensus snapshot once its log has grown by this
    /// much since the last one, in MB (default 64, at least 1), and by at least the
    /// size of that snapshot: a snapshot is an image of the whole shard,
    /// so a large shard is not written out again for a few small writes.
    pub snapshot_after_log_mb: u64,
    /// Log entries kept behind a snapshot, so briefly lagging replicas catch
    /// up from the log instead of a snapshot.
    pub log_entries_to_keep: u64,
    /// Address the peer protocol listens on (default: this node's
    /// `Address` from `Nodes`).
    pub listen: Option<String>,
    /// Replicas serve reads once they have applied the writes their node
    /// has seen committed (default true); false sends every read to the
    /// shard's leader.
    pub follower_reads: bool,
    /// How soon the nodes look for a new leader of a group once its leader
    /// has gone silent, in milliseconds (default 250, at least 150): they
    /// wait twice this long, then between one and two times this long more
    /// (so that they do not all ask at once), 0.75 to 1 s by default.
    /// Leaders send a heartbeat every 100 ms; on a network or disks that
    /// hold a node up for longer than twice this value, raise it, or the
    /// groups change leaders without need.
    pub election_timeout_ms: u64,
    /// TLS between the nodes, each showing the other a certificate that
    /// names its node id. Every node of a cluster has it or none does. A
    /// cluster with an address other machines reach does not start without
    /// it, unless `AllowUnencrypted` says so.
    pub tls: Option<ClusterTlsConfig>,
    /// Lets a cluster whose nodes are on different machines speak plain TCP
    /// (what the nodes send each other, the cells and the model, is
    /// readable on the way): for a network only the nodes reach. A warning
    /// is logged at each start. Every node of a cluster has it or none does.
    pub allow_unencrypted: bool,
    pub nodes: Vec<ClusterNode>,
}

/// A node's certificate for the connections between nodes, and the
/// authority the cluster's certificates are signed by (see
/// `saltydb --issue-node-certificate`). Relative paths are the
/// configuration file's folder's.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ClusterTlsConfig {
    /// This node's certificate (PEM), which names its `NodeId`.
    pub certificate_file: PathBuf,
    /// Its private key (PEM).
    pub key_file: PathBuf,
    /// The certificate of the authority every node's certificate is signed
    /// by (PEM).
    pub ca_file: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ClusterNode {
    pub id: String,
    /// Peer protocol address (`host:port`).
    pub address: String,
    #[serde(default)]
    pub shards: Vec<u32>,
    /// What the node fails together with (a rack, a zone, a host of VMs):
    /// the replicas of a shard are spread over different ones where the
    /// cluster allows. A node without one fails on its own.
    #[serde(default)]
    pub failure_domain: Option<String>,
}

impl Default for ClusterConfig {
    fn default() -> Self {
        ClusterConfig {
            node_id: String::new(),
            catalog_node: String::new(),
            secret: String::new(),
            secret_file: None,
            shards: 0,
            replicas: 0,
            snapshot_every_entries: 0,
            snapshot_after_log_mb: 64,
            log_entries_to_keep: 1000,
            listen: None,
            follower_reads: true,
            election_timeout_ms: 250,
            tls: None,
            allow_unencrypted: false,
            nodes: Vec::new(),
        }
    }
}

impl ClusterConfig {
    /// Bytes of log after which a snapshot is due under the size rule.
    pub fn snapshot_after_log_bytes(&self) -> u64 {
        self.snapshot_after_log_mb << 20
    }

    pub fn shard_count(&self) -> u32 {
        if self.shards > 0 {
            self.shards
        } else {
            self.nodes.len().max(1) as u32
        }
    }

    pub fn replica_count(&self) -> usize {
        let n = self.nodes.len().max(1);
        if self.replicas > 0 {
            (self.replicas as usize).min(n)
        } else {
            n.min(3)
        }
    }

    /// Nodes keeping a shard as the cluster is founded: its owner and the next nodes in `Nodes` order, those of a failure domain the
    /// shard is not in yet first (so losing one domain loses as few of a
    /// shard's replicas as the cluster allows).
    pub fn replicas(&self, shard: u32) -> Vec<&ClusterNode> {
        let owner = self.owner(shard);
        let start = self.nodes.iter().position(|n| n.id == owner.id).unwrap_or(0);
        let n = self.nodes.len();
        let wanted = self.replica_count();
        let in_order: Vec<&ClusterNode> = (0..n).map(|k| &self.nodes[(start + k) % n]).collect();
        let mut chosen: Vec<&ClusterNode> = Vec::with_capacity(wanted);
        // Rounds: each takes at most one more node per domain.
        while chosen.len() < wanted {
            let mut used: Vec<&str> = Vec::new();
            let before = chosen.len();
            for node in &in_order {
                if chosen.len() == wanted {
                    break;
                }
                if chosen.iter().any(|c| c.id == node.id) {
                    continue;
                }
                match node.failure_domain.as_deref() {
                    Some(d) if used.contains(&d) => continue,
                    Some(d) => used.push(d),
                    None => {}
                }
                chosen.push(node);
            }
            if chosen.len() == before {
                break;
            }
        }
        chosen
    }

    /// Node owning a shard (first replica).
    pub fn owner(&self, shard: u32) -> &ClusterNode {
        self.nodes
            .iter()
            .find(|n| n.shards.contains(&shard))
            .unwrap_or_else(|| &self.nodes[shard as usize % self.nodes.len()])
    }

    pub fn is_catalog(&self) -> bool {
        self.node_id == self.catalog_node
    }

    pub fn node(&self, id: &str) -> Option<&ClusterNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn validate(&self) -> Result<()> {
        if self.nodes.is_empty() {
            return Err(Error::Config("Cluster.Nodes must list at least one node".into()));
        }
        let mut ids = HashSet::new();
        for n in &self.nodes {
            if !ids.insert(n.id.clone()) {
                return Err(Error::Config(format!("duplicate cluster node id {:?}", n.id)));
            }
            if let Some(s) = n.shards.iter().find(|s| **s >= self.shard_count()) {
                return Err(Error::Config(format!(
                    "node {:?} lists shard {s} but Cluster.Shards is {}",
                    n.id,
                    self.shard_count()
                )));
            }
        }
        for (what, id) in [("NodeId", &self.node_id), ("CatalogNode", &self.catalog_node)] {
            if !ids.contains(id) {
                return Err(Error::Config(format!("Cluster.{what} {id:?} is not in Cluster.Nodes")));
            }
        }
        if self.election_timeout_ms < 150 {
            return Err(Error::Config("Cluster.ElectionTimeoutMs must be at least 150".into()));
        }
        if self.snapshot_after_log_mb == 0 {
            return Err(Error::Config("Cluster.SnapshotAfterLogMb must be at least 1".into()));
        }
        match (&self.secret_file, self.secret.is_empty()) {
            (Some(_), false) => return Err(Error::Config("Cluster takes Secret or SecretFile, not both".into())),
            // (Read, and its length looked at, when the server starts.)
            (Some(_), true) => {}
            // (A sealed one is looked at once it is opened.)
            (None, _) if saltydb_core::secrets::is_sealed(&self.secret) => {}
            (None, _) => self.long_enough("Cluster.Secret must be")?,
        }
        // What the nodes send each other is the data: not in clear between
        // machines, unless that is asked for.
        if !self.allow_unencrypted {
            if let Some(address) = self.unencrypted_addresses().first() {
                return Err(Error::Config(format!(
                    "Cluster has no Tls and the address {address:?} is reached from other machines: what the nodes send each other would be readable on the way. Give every node Cluster.Tls (certificates from `saltydb --issue-node-certificate`), or set Cluster.AllowUnencrypted to true on every node for a network only the nodes reach"
                )));
            }
        }
        Ok(())
    }

    /// Whether the secret is as long as it has to be; `what` begins what is
    /// said where it is not.
    fn long_enough(&self, what: &str) -> Result<()> {
        let least = if self.tls.is_some() { 8 } else { SECRET_WITHOUT_TLS };
        if self.secret.chars().count() >= least {
            return Ok(());
        }
        let why = match self.tls.is_some() {
            true => "",
            false => " where the nodes speak without TLS: whoever reaches a node's port is answered with a proof made with it, and tries short ones on a machine of their own (make one with `openssl rand -hex 32`, the same for every node)",
        };
        Err(Error::Config(format!("{what} at least {least} characters{why}")))
    }

    /// Whether a node at this address may be one of the cluster's: any
    /// with TLS or `AllowUnencrypted`, else one on this machine only.
    pub fn may_speak_to(&self, address: &str) -> bool {
        self.tls.is_some() || self.allow_unencrypted || loopback_address(address)
    }

    /// The addresses of the cluster (the nodes' `Address`, this node's
    /// `Listen`) that other machines reach, when the nodes speak without
    /// TLS: none with `Tls`, and none in a cluster of one machine.
    pub fn unencrypted_addresses(&self) -> Vec<&str> {
        if self.tls.is_some() {
            return Vec::new();
        }
        let addresses = self.nodes.iter().map(|n| n.address.as_str()).chain(self.listen.as_deref());
        addresses.filter(|a| !loopback_address(a)).collect()
    }
}

/// Characters of a cluster's secret where its nodes speak without TLS.
const SECRET_WITHOUT_TLS: usize = 32;

/// Whether a peer address (`host:port`) is this machine's own.
fn loopback_address(address: &str) -> bool {
    let address = address.trim();
    loopback_host(match address.rsplit_once(':') {
        // (An IPv6 address without a port has colons of its own.)
        Some((host, port)) if !port.contains(']') && !host.is_empty() => host,
        _ => address,
    })
}

/// Whether a host (a name, an address, an IPv6 address in brackets or not)
/// is this machine's own.
pub(crate) fn loopback_host(host: &str) -> bool {
    let host = host.trim();
    let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|a| a.is_loopback())
}

/// The host of an `http://` or `https://` address: no user before it, no
/// port, path, query or fragment after it.
fn url_host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            server: ServerConfig::default(),
            logging: LoggingConfig::default(),
            reporting: ReportingConfig::default(),
            databases: vec![DatabaseConfig::default()],
            cluster: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct ServerConfig {
    pub bind_address: String,
    pub port: u16,
    /// Start with a database without security on an address other machines
    /// reach (refused otherwise: every request to it is an administrator's).
    pub allow_unauthenticated_access: bool,
    /// The server's secret key: a file kept apart from the data, made with
    /// `saltydb --new-secret-key` (`SALTYDB_SECRET_KEY_FILE` names it
    /// instead). It opens what is sealed with it: `sealed:v1:` values of
    /// the configuration, sealed files (a TLS key, a file of a secret), and
    /// the processes' data-source passwords, which are sealed as they are
    /// stored (see docs/security.md).
    pub secret_key_file: Option<PathBuf>,
    /// Linux: the server's secret key kept in the kernel's keyrings instead
    /// of a file, a `user` key of this description (`SALTYDB_SECRET_KEYRING`
    /// names it instead): in kernel memory only, put there at each start
    /// with `saltydb --keyring-add-secret-key`. Not with `SecretKeyFile`.
    pub secret_keyring: Option<String>,
    /// Number of async worker threads; 0 = one per logical CPU.
    pub worker_threads: usize,
    /// Most threads requests run on at once (a request holds one while it
    /// runs and while it waits for its turn or for a lock); the requests
    /// beyond them wait for one.
    pub request_threads: usize,
    /// Maximum accepted request body size in bytes.
    pub max_request_bytes: usize,
    /// A request whose body stops arriving for this long is answered 408
    /// and its connection closed. 0: never.
    pub request_body_idle_seconds: u64,
    /// A connection whose request's head (its first line and headers) has
    /// not arrived whole this long after it began is closed. 0: never.
    pub request_header_seconds: u64,
    /// How long a stopping server waits for the requests under way before
    /// it cancels them. 0: for as long as they take.
    pub shutdown_seconds: u64,
    /// Most connections open at once; the ones beyond wait to be accepted.
    /// 0: no limit.
    pub max_connections: usize,
    /// Database served at the unprefixed `/api/v1` path (the reference server client
    /// compatibility). Defaults to the first configured database.
    pub default_database: Option<String>,
    /// Maximum number of requests in one `$batch`.
    pub max_batch_requests: usize,
    /// Most threads the reads of one `$batch` run on; 1: its requests run
    /// one after another. (Changed while running through
    /// `ActiveConfiguration`, and for one batch with `Prefer`.)
    pub batch_parallel_reads: usize,
    /// How long results of `Prefer: respond-async` requests are kept.
    pub async_result_retention_seconds: u64,
    /// Maximum number of pending or retained asynchronous requests.
    pub max_async_jobs: usize,
    /// Most memory the finished results of asynchronous requests of one
    /// database hold together, in MB: past it the oldest are let go (read
    /// afterwards, `410`). 0: no limit.
    pub async_result_memory_mb: usize,
    /// Most bytes, in MB, the streamed responses of one `$batch` hold
    /// together; a part that would pass it fails. 0: no limit.
    pub max_batch_response_mb: usize,
    /// Most cells one cellset may have.
    pub max_cellset_cells: usize,
    /// Most memory, in MB, one query may hold for the sets of its axes and
    /// its cells (estimated). 0: no limit.
    pub query_memory_mb: usize,
    /// Most memory, in MB, the queries running may hold together so; one
    /// that would pass it fails. 0: no limit.
    pub queries_memory_mb: usize,
    /// Most memory, in MB, the queries of one user hold together so, in a
    /// database with security; one that would pass it fails while the
    /// user's others go on. 0: no limit.
    pub user_queries_memory_mb: usize,
    /// Most memory, in MB, the caches of every cube of every database hold
    /// together (consolidations and rule totals kept, slices, rule
    /// kernels' cells); past it the cubes whose caches were used longest
    /// ago give theirs up first. 0: no limit.
    pub cache_memory_mb: usize,
    /// Memory, in MB, the rule engine keeps the sets of non-zero cells it
    /// has listed in (every cube of every database together). Not set: as
    /// much as the databases hold (see `server::rule_set_budgets`).
    pub rule_set_cache_mb: Option<usize>,
    /// Memory, in MB, it keeps the sets of single rule statements in. Not
    /// set: as much as the databases hold.
    pub statement_set_cache_mb: Option<usize>,
    /// Memory, in MB, the rule leaves consolidations worked out are kept
    /// in for later consolidations of other shapes (every cube of every
    /// database together; 0: none kept). Not set: as much as the databases
    /// hold, within a quarter of `cache_memory_mb` (see
    /// `server::rule_leaf_budget`).
    pub rule_leaf_cache_mb: Option<usize>,
    /// Most requests one user runs at once in a database with security;
    /// the user's others wait for one of them to end. 0: no limit.
    pub max_requests_per_user: usize,
    /// Most memory, in MB, the bodies of one user's requests hold together
    /// in a database with security, those still arriving, waiting for
    /// their turn and running; a body that would pass it is refused. One
    /// body of `max_request_bytes` always fits. 0: no limit.
    pub user_request_bodies_memory_mb: usize,
    /// Most changed cells one user's sandboxes in a database with security
    /// hold together; a write into a sandbox that would pass it is refused.
    /// 0: no limit.
    pub max_sandbox_cells_per_user: usize,
    /// Origins (`https://tools.example.com`) whose pages may send requests
    /// that change something, beside the server's own. A browser names the
    /// page a request comes from (`Origin`); one from another site is
    /// refused (see docs/security.md).
    pub allowed_origins: Vec<String>,
    /// The reverse proxies in front of the server: addresses, or networks
    /// as `address/bits`. A request that comes from one of them is taken
    /// as from the last address its `X-Forwarded-For` names that is not
    /// one of them: wrong passwords are held off, and sign-ins written to
    /// the audit log and the access log, by the client's address, not the
    /// proxy's. Empty: the header is never read (any client could name
    /// any address in it).
    pub trusted_proxies: Vec<String>,
    /// How long cellsets created by `ExecuteMDX` are kept.
    pub cellset_retention_seconds: u64,
    /// Maximum number of stored cellsets per database (oldest are evicted).
    pub max_cellsets: usize,
    /// Most memory the stored cellsets of one database take together, in
    /// MB (the oldest are evicted; the newest is kept whatever its size).
    /// 0: no limit.
    pub cellset_memory_mb: usize,
    /// Responses of a kilobyte or more are sent compressed to clients that
    /// accept it (`Accept-Encoding`); false sends every response as it is.
    pub compress_responses: bool,
    /// How hard brotli compresses (0 to 11), for clients that take it:
    /// 1, the default, is 15% smaller than gzip at 1.6 times its time; 5
    /// is 60% smaller at nine times (for slow links).
    pub brotli_quality: u32,
    /// Reads first: requests that change data run only on the cores
    /// running reads leave free (at least one at a time).
    pub read_priority: bool,
    /// HTTPS: the certificate and key to serve with (plain HTTP without).
    pub tls: Option<TlsConfig>,
    /// For clients written for the reference server that read its version
    /// and look for its session cookie: `Configuration/ProductVersion` is
    /// the level of the reference server's REST API this build is validated
    /// against, in the reference server's form
    /// ([`crate::compat::API_LEVEL`]), and the session cookie has the
    /// reference server's name. Off by default: the server's own version
    /// and cookie name. (The server's version is
    /// `Configuration/SalTyDBVersion` either way.)
    pub reference_clients: bool,
}

/// The server's certificate chain and private key, as PEM files.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct TlsConfig {
    /// The certificate, followed by its intermediates if any.
    pub certificate_file: PathBuf,
    /// The private key (PKCS#8, PKCS#1 or SEC1).
    pub key_file: PathBuf,
    /// The oldest TLS version a client may use: `1.2` (with 1.3; the
    /// default) or `1.3` (alone).
    pub min_version: TlsVersion,
}

/// A TLS version (`Server.Tls.MinVersion`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TlsVersion {
    #[default]
    #[serde(rename = "1.2")]
    V12,
    #[serde(rename = "1.3")]
    V13,
}

impl ServerConfig {
    /// Whether only this machine reaches the address the server listens on.
    pub fn binds_loopback(&self) -> bool {
        loopback_host(&self.bind_address)
    }

    /// `RequestThreads` (16 at least).
    pub fn request_threads(&self) -> usize {
        self.request_threads.max(16)
    }

    fn validate(&self) -> Result<()> {
        if !(1..=crate::batch::MAX_READERS).contains(&self.batch_parallel_reads) {
            return Err(Error::Config(crate::batch::readers_refused()));
        }
        if self.brotli_quality > 11 {
            return Err(Error::Config("Server.BrotliQuality is a number from 0 to 11".into()));
        }
        self.trusted_networks()?;
        Ok(())
    }

    /// `TrustedProxies`, parsed.
    pub(crate) fn trusted_networks(&self) -> Result<Vec<crate::server::Network>> {
        let parse = |p: &String| {
            crate::server::Network::parse(p).ok_or_else(|| {
                Error::Config(format!(
                    "Server.TrustedProxies: {p:?} is neither an address nor a network (address/bits)"
                ))
            })
        };
        self.trusted_proxies.iter().map(parse).collect()
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            bind_address: "127.0.0.1".into(),
            port: 8080,
            allow_unauthenticated_access: false,
            secret_key_file: None,
            secret_keyring: None,
            worker_threads: 0,
            request_threads: 2048,
            max_request_bytes: 64 * 1024 * 1024,
            request_body_idle_seconds: 60,
            request_header_seconds: 30,
            shutdown_seconds: 30,
            max_connections: 10_000,
            default_database: None,
            max_batch_requests: 1000,
            batch_parallel_reads: crate::batch::DEFAULT_READERS,
            async_result_retention_seconds: 3600,
            max_async_jobs: 10_000,
            async_result_memory_mb: 1024,
            max_batch_response_mb: 1024,
            max_cellset_cells: 20_000_000,
            query_memory_mb: 4096,
            queries_memory_mb: 16384,
            user_queries_memory_mb: 8192,
            max_requests_per_user: 64,
            user_request_bodies_memory_mb: 4096,
            max_sandbox_cells_per_user: 20_000_000,
            cache_memory_mb: 4096,
            rule_set_cache_mb: None,
            statement_set_cache_mb: None,
            rule_leaf_cache_mb: None,
            allowed_origins: Vec::new(),
            trusted_proxies: Vec::new(),
            cellset_retention_seconds: 1200,
            max_cellsets: 10_000,
            cellset_memory_mb: 1024,
            compress_responses: true,
            brotli_quality: 1,
            read_priority: true,
            tls: None,
            reference_clients: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct LoggingConfig {
    /// Directory for the server event log (NDJSON, rotated daily).
    pub directory: PathBuf,
    /// `tracing` filter directive, e.g. `info` or `saltydb_core=debug,info`.
    pub level: String,
    /// Also log human-readable lines to stdout.
    pub console: bool,
    /// Daily event log files kept, by the date in their names; older ones
    /// are deleted at start and when a new day's file is begun
    /// (`logs::PrunedEventLog`). 0: all are kept.
    pub keep_days: u32,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        LoggingConfig { directory: PathBuf::from("logs"), level: "info".into(), console: true, keep_days: 90 }
    }
}

/// Fault reports (see docs/fault-reports.md): what the server writes down
/// about a panic, a run that ended without being stopped, an error it
/// logged or a stall, and where it sends that. Reports are always written
/// to disk first; nothing leaves the machine unless `Email` or `Webhook`
/// is set.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct ReportingConfig {
    /// Write reports at all.
    pub enabled: bool,
    /// Where they are kept. Default: `reports` under the log directory.
    pub directory: Option<PathBuf>,
    /// A name for this installation, shown in every report.
    pub deployment: String,
    /// Report what the server logs as an error (once an hour per message).
    pub errors: bool,
    /// Report when requests are not being taken for this long. 0: never.
    pub stall_seconds: u64,
    /// Most reports of errors and stalls written in an hour (the rest are
    /// counted in the next one). Panics and unclean ends always are.
    pub max_per_hour: u32,
    /// Reports older than this are deleted, delivered or not.
    pub keep_days: u32,
    /// List the requests running at the time, with the users' names and
    /// the resources asked for (never a request's body or a cell's value).
    pub include_requests: bool,
    /// Keep what processes write with `LogOutput` among a report's recent
    /// events (text of the model's own making, which may hold its data).
    pub include_process_output: bool,
    /// Name users by a stand-in in a report (`user-3fa9c1d2e0`, the same
    /// for the same user of this installation in every report): where
    /// reports go to someone who should not learn who the users are.
    pub pseudonymize: bool,
    pub email: Option<EmailConfig>,
    pub webhook: Option<WebhookConfig>,
}

impl Default for ReportingConfig {
    fn default() -> Self {
        ReportingConfig {
            enabled: true,
            directory: None,
            deployment: String::new(),
            errors: true,
            stall_seconds: 30,
            max_per_hour: 6,
            keep_days: 30,
            include_requests: true,
            include_process_output: false,
            pseudonymize: false,
            email: None,
            webhook: None,
        }
    }
}

impl ReportingConfig {
    fn validate(&self) -> Result<()> {
        if let Some(e) = &self.email {
            e.validate()?;
        }
        if let Some(w) = &self.webhook {
            if !(w.url.starts_with("https://") || w.url.starts_with("http://")) {
                return Err(Error::Config("Reporting.Webhook.Url must be an http:// or https:// address".into()));
            }
            // (A report, and whatever `Headers` signs in with, readable on
            // the way.)
            if w.url.starts_with("http://") && !w.allow_unencrypted && !loopback_host(url_host(&w.url)) {
                return Err(Error::Config(
                    "Reporting.Webhook.Url is an http:// address on another machine: reports and Headers would be readable on the way (use https://, or set Reporting.Webhook.AllowUnencrypted)"
                        .into(),
                ));
            }
            if w.headers.iter().any(|(k, v)| k.is_empty() || k.chars().chain(v.chars()).any(char::is_control)) {
                return Err(Error::Config("Reporting.Webhook.Headers holds a name or value that no header can".into()));
            }
        }
        Ok(())
    }
}

/// How the connection to the mail server is protected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MailSecurity {
    /// Plain at first, then TLS on the same connection (port 587).
    #[default]
    StartTls,
    /// TLS from the first byte (port 465).
    Tls,
    /// No TLS: for a relay on the same machine or network only.
    None,
}

/// Reports by email, through a mail server (SMTP) the installation may use.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct EmailConfig {
    pub to: Vec<String>,
    pub from: String,
    /// The mail server's host name.
    pub server: String,
    pub port: u16,
    pub security: MailSecurity,
    /// Signs in with this name when it is not empty.
    pub user: String,
    pub password: String,
    /// The password's file, instead of `Password` (read at each sending).
    pub password_file: Option<PathBuf>,
    /// Sign in with `User` although `Security` is `None` and the mail
    /// server is another machine (the password is readable on the way).
    pub allow_unencrypted: bool,
}

impl Default for EmailConfig {
    fn default() -> Self {
        EmailConfig {
            to: Vec::new(),
            from: String::new(),
            server: String::new(),
            port: 587,
            security: MailSecurity::StartTls,
            user: String::new(),
            password: String::new(),
            password_file: None,
            allow_unencrypted: false,
        }
    }
}

/// (The password is not for a log line.)
impl std::fmt::Debug for EmailConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmailConfig")
            .field("to", &self.to)
            .field("from", &self.from)
            .field("server", &self.server)
            .field("port", &self.port)
            .field("security", &self.security)
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

impl EmailConfig {
    fn validate(&self) -> Result<()> {
        // (An address goes into the conversation with the mail server as
        // it is: none may bring a line of its own.)
        let address = |a: &str| {
            a.contains('@') && !a.chars().any(|c| c.is_control() || c.is_whitespace() || matches!(c, '<' | '>' | ','))
        };
        if self.to.is_empty() || !self.to.iter().all(|a| address(a)) {
            return Err(Error::Config("Reporting.Email.To needs one or more addresses (name@host)".into()));
        }
        if !address(&self.from) {
            return Err(Error::Config("Reporting.Email.From needs an address (name@host)".into()));
        }
        if self.server.trim().is_empty() || self.server.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(Error::Config("Reporting.Email.Server needs the mail server's host name".into()));
        }
        if !self.password.is_empty() && self.password_file.is_some() {
            return Err(Error::Config("Reporting.Email takes Password or PasswordFile, not both".into()));
        }
        if self.security == MailSecurity::None
            && !self.user.is_empty()
            && !self.allow_unencrypted
            && !loopback_host(self.server.trim())
        {
            return Err(Error::Config(
                "Reporting.Email signs in with User over a connection without TLS to another machine: the password would be readable on the way (set Security to StartTls or Tls, or Reporting.Email.AllowUnencrypted)"
                    .into(),
            ));
        }
        Ok(())
    }
}

/// Reports posted as JSON to an address (a chat channel's incoming
/// webhook, a ticket system, a collector of your own).
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct WebhookConfig {
    pub url: String,
    /// Sent with every report (an `Authorization`, say).
    pub headers: std::collections::BTreeMap<String, String>,
    /// Or the file that holds them, a JSON object of names and values, so
    /// that the configuration does not: read when the server starts, and
    /// added to `Headers`.
    pub headers_file: Option<PathBuf>,
    /// Post to an `http://` address on another machine (the report and
    /// the headers are readable on the way).
    pub allow_unencrypted: bool,
}

/// (The address and the headers may hold a secret.)
impl std::fmt::Debug for WebhookConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebhookConfig").finish_non_exhaustive()
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        let text =
            std::fs::read_to_string(path).map_err(|e| Error::Config(format!("cannot read {}: {e}", path.display())))?;
        Self::from_json(&text).map_err(|e| match e {
            Error::Config(msg) => Error::Config(format!("{}: {msg}", path.display())),
            other => other,
        })
    }

    pub fn from_json(text: &str) -> Result<Config> {
        let cfg: Config = serde_json::from_str(text).map_err(|e| Error::Config(e.to_string()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(c) = &self.cluster {
            c.validate()?;
        }
        self.reporting.validate()?;
        if self.databases.is_empty() {
            return Err(Error::Config("at least one entry in Databases is required".into()));
        }
        let mut names = HashSet::new();
        let mut dirs = HashSet::new();
        for db in &self.databases {
            db.validate()?;
            if !names.insert(NameKey::new(&db.name)) {
                return Err(Error::Config(format!("duplicate database name {:?}", db.name)));
            }
            if !dirs.insert(db.storage.data_directory.clone()) {
                return Err(Error::Config(format!(
                    "databases must not share a data directory ({})",
                    db.storage.data_directory.display()
                )));
            }
        }
        if let Some(def) = &self.server.default_database {
            if !names.contains(&NameKey::new(def)) {
                return Err(Error::Config(format!("Server.DefaultDatabase {def:?} is not configured")));
            }
        }
        self.server.validate()?;
        if let Err(e) = tracing_subscriber::EnvFilter::try_new(&self.logging.level) {
            return Err(Error::Config(format!("Logging.Level {:?} is not a log filter: {e}", self.logging.level)));
        }
        // Without security every request is an administrator's, and an
        // administrator changes everything and runs commands on the server:
        // not on an address other machines reach, unless that is asked for.
        if !self.server.allow_unauthenticated_access && !self.server.binds_loopback() {
            if let Some(open) = self.databases.iter().find(|db| db.security.mode == SecurityMode::None) {
                return Err(Error::Config(format!(
                    "database {:?} has no security (Security.Mode None) and Server.BindAddress {:?} is reached from \
                     other machines: anyone who reaches it would be its administrator. Give the database a \
                     Security.Mode, bind to 127.0.0.1, or set Server.AllowUnauthenticatedAccess to true",
                    open.name, self.server.bind_address
                )));
            }
        }
        Ok(())
    }

    /// The database served at the unprefixed `/api/v1` path:
    /// `Server.DefaultDatabase`, or the first one.
    pub fn default_database(&self) -> &str {
        self.server.default_database.as_deref().or(self.databases.first().map(|d| d.name.as_str())).unwrap_or("")
    }

    /// Reads the secrets the configuration names files for
    /// (`Cluster.SecretFile`, `Reporting.Webhook.HeadersFile`): once the
    /// paths are resolved, before the server starts. (The mail password's
    /// file is read when a mail is sent.)
    pub fn read_secret_files(&mut self) -> Result<()> {
        if let Some(c) = self.cluster.as_mut() {
            if let Some(file) = &c.secret_file {
                c.secret = saltydb_core::secrets::read_first_line(file)
                    .map_err(|e| Error::Config(format!("Cluster.SecretFile: cannot read {}: {e}", file.display())))?
                    .trim()
                    .to_string();
                if !saltydb_core::secrets::is_sealed(&c.secret) {
                    c.long_enough(&format!("Cluster.SecretFile: the secret in {} must be", file.display()))?;
                }
            }
        }
        if let Some(w) = self.reporting.webhook.as_mut() {
            if let Some(file) = &w.headers_file {
                let said =
                    |why: String| Error::Config(format!("Reporting.Webhook.HeadersFile: {}: {why}", file.display()));
                let text =
                    saltydb_core::secrets::read_text_file(file).map_err(|e| said(format!("cannot read it: {e}")))?;
                let headers: std::collections::BTreeMap<String, String> = serde_json::from_str(&text)
                    .map_err(|e| said(format!("not a JSON object of names and values: {e}")))?;
                w.headers.extend(headers);
            }
        }
        Ok(())
    }

    /// Makes the secret key file's key the server's (`SALTYDB_SECRET_KEY_FILE`,
    /// or `Server.SecretKeyFile`): once the paths are resolved, before the
    /// secrets are read. A key kept in a database's data or backup folder
    /// would go wherever the data goes: refused. Whether there is one.
    pub fn install_secret_key(&self) -> Result<bool> {
        let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let keyring = env("SALTYDB_SECRET_KEYRING").or_else(|| self.server.secret_keyring.clone());
        if let Some(description) = keyring {
            if env("SALTYDB_SECRET_KEY_FILE").is_some() || self.server.secret_key_file.is_some() {
                return Err(Error::Config("the secret key is in a file or in the kernel keyrings, not both (Server.SecretKeyFile, Server.SecretKeyring)".into()));
            }
            let key = saltydb_core::secrets::read_keyring(&description).map_err(|e| Error::Config(e.to_string()))?;
            saltydb_core::secrets::install(key);
            return Ok(true);
        }
        let file = match std::env::var_os("SALTYDB_SECRET_KEY_FILE") {
            Some(f) if !f.is_empty() => PathBuf::from(f),
            _ => match &self.server.secret_key_file {
                Some(f) => f.clone(),
                None => return Ok(false),
            },
        };
        let full = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let key_at = full(&file);
        for db in &self.databases {
            for (what, dir) in
                [("data", Some(&db.storage.data_directory)), ("backup", db.storage.backup_directory.as_ref())]
            {
                if let Some(dir) = dir {
                    if key_at.starts_with(full(dir)) {
                        return Err(Error::Config(format!(
                            "the secret key file {} is in the {what} folder of database '{}': keep it apart from the data, or it travels with every copy of it",
                            file.display(),
                            db.name
                        )));
                    }
                }
            }
        }
        let key = saltydb_core::secrets::read_key_file(&file).map_err(|e| Error::Config(e.to_string()))?;
        saltydb_core::secrets::install(key);
        Ok(true)
    }

    /// Opens the configuration's sealed values (`sealed:v1:...`, made with
    /// `saltydb --seal`): the cluster's secret, the mail password, the
    /// webhook's address and headers, the administrators' first passwords.
    pub fn open_sealed(&mut self) -> Result<()> {
        let open = |what: &str, v: &mut String| -> Result<()> {
            *v = saltydb_core::secrets::open(v).map_err(|e| Error::Config(format!("{what}: {e}")))?;
            Ok(())
        };
        if let Some(c) = self.cluster.as_mut() {
            open("Cluster.Secret", &mut c.secret)?;
            c.long_enough("Cluster.Secret must be")?;
        }
        if let Some(e) = self.reporting.email.as_mut() {
            open("Reporting.Email.Password", &mut e.password)?;
        }
        if let Some(w) = self.reporting.webhook.as_mut() {
            open("Reporting.Webhook.Url", &mut w.url)?;
            for (name, value) in w.headers.iter_mut() {
                open(&format!("Reporting.Webhook.Headers.{name}"), value)?;
            }
        }
        for db in &mut self.databases {
            open(&format!("database '{}': Security.AdminPassword", db.name), &mut db.security.admin_password)?;
        }
        Ok(())
    }

    /// Resolves relative paths against the directory containing the config
    /// file (see [`under`] for a path with a drive and no root).
    pub fn resolve_paths(&mut self, base: &Path) {
        let rebase = |p: &mut PathBuf| {
            if p.is_relative() {
                *p = under(base, p);
            }
        };
        let server = &mut self.server;
        server.secret_key_file.iter_mut().for_each(rebase);
        for tls in server.tls.iter_mut() {
            [&mut tls.certificate_file, &mut tls.key_file].into_iter().for_each(rebase);
        }
        for db in &mut self.databases {
            rebase(&mut db.storage.data_directory);
            db.storage.backup_directory.iter_mut().for_each(rebase);
            db.processes.file_directory.iter_mut().for_each(rebase);
            db.security.oauth.iter_mut().filter_map(|o| o.jwks_file.as_mut()).for_each(rebase);
        }
        rebase(&mut self.logging.directory);
        let reporting = &mut self.reporting;
        reporting.directory.iter_mut().for_each(rebase);
        reporting.email.iter_mut().filter_map(|e| e.password_file.as_mut()).for_each(rebase);
        reporting.webhook.iter_mut().filter_map(|w| w.headers_file.as_mut()).for_each(rebase);
        for c in self.cluster.iter_mut() {
            c.secret_file.iter_mut().for_each(rebase);
            for tls in c.tls.iter_mut() {
                [&mut tls.certificate_file, &mut tls.key_file, &mut tls.ca_file].into_iter().for_each(rebase);
            }
        }
    }
}

/// The path a relative one of the configuration is, `base` being the
/// folder of its file. On Windows a path can name a drive and no root
/// after it (`C:files`), which the system reads from whatever folder is the
/// process's on that drive, and which `join` leaves as it is: it is `base`'s
/// where it names `base`'s drive, and from the root of the drive it names
/// where that is another (no folder of the configuration's is there).
fn under(base: &Path, path: &Path) -> PathBuf {
    use std::path::{Component, Prefix};
    let drive = |p: &Path| match p.components().next() {
        Some(Component::Prefix(x)) => match x.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some(d.to_ascii_uppercase()),
            _ => None,
        },
        _ => None,
    };
    let Some(named) = drive(path) else { return base.join(path) };
    let rest: PathBuf = path.components().skip(1).collect();
    // (A configuration file given without its folder, or by a relative
    // one, is on the drive the server was started on.)
    let whole = std::env::current_dir().unwrap_or_default().join(base);
    if drive(&whole) == Some(named) {
        whole.join(rest)
    } else {
        PathBuf::from(format!("{}:\\", char::from(named))).join(rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example configuration that ships is read as it is, and its
    /// databases' processes start no programs and keep to their file
    /// directory (the server's own defaults allow both, as on the
    /// reference server).
    #[test]
    fn the_example_configuration_keeps_processes_in() {
        let cfg = Config::from_json(include_str!("../../../config/saltydb.example.json")).unwrap();
        assert!(cfg.databases.len() >= 2);
        for db in &cfg.databases {
            assert!(!db.processes.allow_execute_command, "{}", db.name);
            assert!(!db.processes.allow_files_outside_directory, "{}", db.name);
        }
        let defaults = saltydb_core::DatabaseConfig::in_dir("D", std::path::Path::new("d"));
        assert!(defaults.processes.allow_execute_command && defaults.processes.allow_files_outside_directory);
    }

    /// Relative `Server.Tls` certificate and key files are read from the
    /// configuration's folder, as the data directories are.
    #[test]
    fn relative_tls_files_are_read_from_the_configuration_folder() {
        let mut tls_cfg = Config::from_json(
            r#"{"Server":{"Tls":{"CertificateFile":"certs/server.pem","KeyFile":"certs/server.key"}},
                "Databases":[{"Name":"D","Storage":{"DataDirectory":"data"}}]}"#,
        )
        .unwrap();
        let base = Path::new("/etc/saltydb");
        tls_cfg.resolve_paths(base);
        let tls = tls_cfg.server.tls.unwrap();
        assert_eq!(tls.certificate_file, base.join("certs/server.pem"));
        assert_eq!(tls.key_file, base.join("certs/server.key"));
    }

    #[test]
    fn reporting() {
        let cfg = Config::default();
        assert!(cfg.reporting.enabled && cfg.reporting.email.is_none() && cfg.reporting.webhook.is_none());
        let mut cfg = Config::from_json(
            r#"{"Reporting":{"Deployment":"North Plant","StallSeconds":0,"Directory":"faults",
                "Email":{"To":["ops@example.org"],"From":"saltydb@example.org","Server":"mail.example.org",
                         "User":"saltydb","PasswordFile":"mail.secret"},
                "Webhook":{"Url":"https://hooks.example.org/x","Headers":{"Authorization":"Bearer t"}}}}"#,
        )
        .unwrap();
        let email = cfg.reporting.email.clone().unwrap();
        assert_eq!((email.port, email.security), (587, MailSecurity::StartTls));
        // (Neither the password nor the webhook's address is for a log line.)
        let shown = format!("{:?}", cfg.reporting);
        assert!(!shown.contains("hooks.example.org") && !shown.contains("Bearer"), "{shown}");
        cfg.resolve_paths(Path::new("/etc/saltydb"));
        assert_eq!(cfg.reporting.directory, Some(Path::new("/etc/saltydb").join("faults")));
        assert_eq!(cfg.reporting.email.unwrap().password_file, Some(Path::new("/etc/saltydb").join("mail.secret")));
        for bad in [
            r#"{"Reporting":{"Email":{"To":[],"From":"a@b","Server":"m"}}}"#,
            r#"{"Reporting":{"Email":{"To":["a@b
RCPT TO:<x@y>"],"From":"a@b","Server":"m"}}}"#,
            r#"{"Reporting":{"Email":{"To":["a@b"],"From":"nobody","Server":"m"}}}"#,
            r#"{"Reporting":{"Email":{"To":["a@b"],"From":"a@b","Server":""}}}"#,
            r#"{"Reporting":{"Email":{"To":["a@b"],"From":"a@b","Server":"m","Password":"p","PasswordFile":"f"}}}"#,
            r#"{"Reporting":{"Webhook":{"Url":"ftp://x"}}}"#,
            // Readable on the way to another machine.
            r#"{"Reporting":{"Webhook":{"Url":"http://hooks.example.org/x"}}}"#,
            r#"{"Reporting":{"Webhook":{"Url":"http://localhost@hooks.example.org/x"}}}"#,
            r#"{"Reporting":{"Email":{"To":["a@b"],"From":"a@b","Server":"m","Security":"None","User":"u","Password":"p"}}}"#,
            r#"{"Reporting":{"Emial":{}}}"#,
        ] {
            assert!(Config::from_json(bad).is_err(), "{bad}");
        }
        for good in [
            r#"{"Reporting":{"Webhook":{"Url":"http://127.0.0.1:9000/x"}}}"#,
            r#"{"Reporting":{"Webhook":{"Url":"http://[::1]:9000/x"}}}"#,
            r#"{"Reporting":{"Webhook":{"Url":"http://localhost/x"}}}"#,
            r#"{"Reporting":{"Webhook":{"Url":"http://hooks.example.org/x","AllowUnencrypted":true}}}"#,
            r#"{"Reporting":{"Email":{"To":["a@b"],"From":"a@b","Server":"m","Security":"None"}}}"#,
            r#"{"Reporting":{"Email":{"To":["a@b"],"From":"a@b","Server":"localhost","Security":"None","User":"u","Password":"p"}}}"#,
            r#"{"Reporting":{"Email":{"To":["a@b"],"From":"a@b","Server":"m","Security":"None","User":"u","Password":"p","AllowUnencrypted":true}}}"#,
        ] {
            assert!(Config::from_json(good).is_ok(), "{good}");
        }
    }

    /// Secrets kept out of the configuration: the cluster's in a file of
    /// its own, a webhook's headers in another, read once the paths are
    /// resolved; a secret given both ways, too short, or a file that is
    /// not there or not what it should be, is said.
    #[test]
    fn secrets_are_read_from_the_files_named() {
        let dir = tempfile::tempdir().unwrap();
        let cluster = |how: &str| {
            format!(
                r#"{{"Cluster":{{"NodeId":"a","CatalogNode":"a",{how}"Nodes":[{{"Id":"a","Address":"127.0.0.1:1"}}]}},
                   "Reporting":{{"Webhook":{{"Url":"https://hooks.example.test/x","Headers":{{"X-Kind":"fault"}},"HeadersFile":"hook.json"}}}},
                   "Databases":[{{"Name":"P","Storage":{{"DataDirectory":"x"}}}}]}}"#
            )
        };
        let mut cfg = Config::from_json(&cluster(r#""SecretFile":"cluster.secret","#)).unwrap();
        cfg.resolve_paths(dir.path());
        assert_eq!(cfg.cluster.as_ref().unwrap().secret_file, Some(dir.path().join("cluster.secret")));
        let missing = cfg.clone().read_secret_files().unwrap_err().to_string();
        assert!(missing.contains("Cluster.SecretFile") && missing.contains("cluster.secret"), "{missing}");
        std::fs::write(dir.path().join("cluster.secret"), "short\n").unwrap();
        assert!(cfg.clone().read_secret_files().unwrap_err().to_string().contains("at least 32 characters"));
        std::fs::write(
            dir.path().join("cluster.secret"),
            "a-secret-nobody-guesses-however-long\r\nand a note below it\n",
        )
        .unwrap();
        let no_headers = cfg.clone().read_secret_files().unwrap_err().to_string();
        assert!(no_headers.contains("Reporting.Webhook.HeadersFile"), "{no_headers}");
        std::fs::write(dir.path().join("hook.json"), r#"["not", "an object"]"#).unwrap();
        assert!(cfg.clone().read_secret_files().unwrap_err().to_string().contains("not a JSON object"));
        std::fs::write(dir.path().join("hook.json"), r#"{"Authorization":"Bearer t0ken"}"#).unwrap();
        cfg.read_secret_files().unwrap();
        assert_eq!(cfg.cluster.as_ref().unwrap().secret, "a-secret-nobody-guesses-however-long");
        let headers = &cfg.reporting.webhook.as_ref().unwrap().headers;
        assert_eq!(headers.get("Authorization").map(String::as_str), Some("Bearer t0ken"));
        assert_eq!(headers.get("X-Kind").map(String::as_str), Some("fault"), "beside the ones written out");
        // The secret is not written back with the configuration.
        let written =
            serde_json::to_string(&Config::from_json(&cluster(r#""SecretFile":"cluster.secret","#)).unwrap()).unwrap();
        assert!(written.contains("SecretFile") && !written.contains("\"Secret\""), "{written}");
        // Given both ways, or not at all.
        let both = Config::from_json(&cluster(
            r#""Secret":"0123456789abcdef0123456789abcdef","SecretFile":"cluster.secret","#,
        ));
        assert!(both.is_err_and(|e| e.to_string().contains("Secret or SecretFile, not both")));
        assert!(Config::from_json(&cluster("")).is_err_and(|e| e.to_string().contains("at least 32 characters")));
        assert!(Config::from_json(&cluster(r#""Secret":"0123456789abcdef0123456789abcdef","#)).is_ok());
    }

    /// Without TLS the secret is 32 characters at least, however it is given:
    /// in the file, in a file of its own or sealed; with TLS 8.
    #[test]
    fn a_clusters_secret_is_long_without_tls() {
        let cluster = |secret: &str, more: &str| {
            Config::from_json(&format!(
                r#"{{ "Databases": [{{ "Name": "d" }}], "Cluster": {{ "NodeId": "a", "CatalogNode": "a", {secret}, {more} "Nodes": [{{ "Id": "a", "Address": "127.0.0.1:7101" }}] }} }}"#
            ))
        };
        let tls = r#""Tls": { "CertificateFile": "n.pem", "KeyFile": "n.key", "CaFile": "ca.pem" },"#;
        let short = r#""Secret": "thirty-one-characters-are-short""#;
        let refused = cluster(short, "").unwrap_err().to_string();
        assert!(refused.contains("at least 32 characters") && refused.contains("without TLS"), "{refused}");
        assert!(cluster(short, r#""AllowUnencrypted": true,"#).is_err());
        assert!(cluster(short, tls).is_ok());
        assert!(cluster(r#""Secret": "thirty-two-characters-are-enough""#, "").is_ok());
        let seven = cluster(r#""Secret": "seven-c""#, tls).unwrap_err().to_string();
        assert!(seven.contains("at least 8 characters") && !seven.contains("without TLS"), "{seven}");
        // Its own file, and a value opened after the file was read.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("s"), "thirty-one-characters-are-short\n").unwrap();
        let of_file = |more: &str| {
            let mut cfg = cluster(r#""SecretFile": "s""#, more).unwrap();
            cfg.resolve_paths(dir.path());
            cfg.read_secret_files()
        };
        assert!(of_file("").unwrap_err().to_string().contains("at least 32 characters") && of_file(tls).is_ok());
        let mut opened = cluster(r#""Secret": "thirty-two-characters-are-enough""#, "").unwrap();
        assert!(opened.open_sealed().is_ok());
        opened.cluster.as_mut().unwrap().secret = "short, as it was sealed".into();
        assert!(opened.open_sealed().unwrap_err().to_string().contains("at least 32 characters"));
    }

    /// The provider's keys come over https, or from this machine or a file.
    #[test]
    fn a_key_set_in_clear_from_another_machine_is_refused() {
        let with = |mode: &str, keys: &str| {
            Config::from_json(&format!(
                r#"{{ "Databases": [{{ "Name": "d", "Security": {{ "Mode": "{mode}", "OAuth": {{ "Issuer": "i", "Audience": "a", {keys} }} }} }}] }}"#
            ))
        };
        for bad in [
            "http://id.example.org/keys",
            "HTTP://id.example.org/keys",
            "http://localhost@id.example.org/",
            "id.example.org/keys",
            " http://10.0.0.7/keys",
        ] {
            for mode in ["OAuth", "Mixed"] {
                let refused = with(mode, &format!(r#""JwksUrl": "{bad}""#)).unwrap_err().to_string();
                assert!(refused.contains("Security.OAuth.JwksUrl") && refused.contains("JwksFile"), "{refused}");
            }
        }
        for good in [
            "https://id.example.org/keys",
            "HTTPS://id.example.org/keys",
            "http://127.0.0.1:9/keys",
            "http://[::1]/keys",
            "http://localhost:8080/keys",
        ] {
            assert!(with("OAuth", &format!(r#""JwksUrl": "{good}""#)).is_ok(), "{good}");
        }
        assert!(with("Mixed", r#""JwksFile": "keys.json""#).is_ok());
        assert!(with("Basic", r#""JwksUrl": "http://id.example.org/keys""#).is_ok(), "not used");
    }

    #[test]
    fn defaults_and_partial_override() {
        let cfg = Config::from_json(
            r#"{"Server":{"Port":9000},"Databases":[
                {"Name":"Plan","Storage":{"DataDirectory":"data/plan","SyncMode":"Never"}},
                {"Name":"Actuals","Storage":{"DataDirectory":"data/act"}}]}"#,
        )
        .unwrap();
        assert_eq!(cfg.server.port, 9000);
        assert_eq!(cfg.server.bind_address, "127.0.0.1");
        // Without security, only where this machine alone reaches it, or
        // where it is asked for.
        let open = |server: &str| {
            Config::from_json(&format!(r#"{{ "Server": {{ {server} }}, "Databases": [{{ "Name": "d" }}] }}"#))
        };
        for loopback in ["127.0.0.1", "127.0.0.9", "::1", "[::1]", "localhost"] {
            assert!(open(&format!(r#""BindAddress": "{loopback}""#)).is_ok(), "{loopback}");
        }
        for reached in ["0.0.0.0", "::", "192.168.1.20", "db.example.com", ""] {
            let refused = open(&format!(r#""BindAddress": "{reached}""#));
            assert!(refused.is_err_and(|e| e.to_string().contains("AllowUnauthenticatedAccess")), "{reached}");
            assert!(open(&format!(r#""BindAddress": "{reached}", "AllowUnauthenticatedAccess": true"#)).is_ok());
        }
        let secured = Config::from_json(
            r#"{ "Server": { "BindAddress": "0.0.0.0" },
                 "Databases": [{ "Name": "d", "Security": { "Mode": "Basic", "AdminPassword": "sealed:v1:x" } }] }"#,
        );
        assert!(secured.is_ok());
        // The configurations the image and the test cluster start with.
        for file in ["single", "node-a", "node-b", "node-c"] {
            let path = format!("{}/../../tools/docker/{file}.json", env!("CARGO_MANIFEST_DIR"));
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(Config::from_json(&text).is_ok(), "{path}");
        }
        assert_eq!(cfg.databases.len(), 2);
        assert_eq!(cfg.databases[0].storage.sync_mode, saltydb_core::config::SyncMode::Never);
        assert_eq!(cfg.databases[1].storage.sync_mode, saltydb_core::config::SyncMode::Always);
    }

    /// The administrator's first password is read from the file as a hash,
    /// a sealed value or clear text, never as clear text and a hash both.
    #[test]
    fn a_clear_admin_password_in_the_file_is_read() {
        let with = |security: &str| {
            Config::from_json(&format!(r#"{{ "Databases": [{{ "Name": "d", "Security": {{ {security} }} }}] }}"#))
        };
        // (Read as it is; the server's start writes the file again with its
        // hash: `first_password`.)
        let clear = with(r#""Mode": "Basic", "AdminPassword": "harbour-key""#).unwrap();
        assert_eq!(clear.databases[0].security.admin_password, "harbour-key");
        let both = with(
            r#""Mode": "Basic", "AdminPassword": "harbour-key", "AdminPasswordHash": "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$AAAAAAAAAAAAAAAAAAAAAA""#,
        );
        assert!(both.is_err_and(|e| e.to_string().contains("AdminPassword or AdminPasswordHash, not both")));
        assert!(with(r#""Mode": "Basic", "AdminPassword": "sealed:v1:abc""#).is_ok());
        assert!(with(&format!(r#""Mode": "Basic", "AdminPasswordHash": "{HASH}""#)).is_ok());
        let not_a_hash = with(r#""Mode": "Basic", "AdminPasswordHash": "h""#).unwrap_err().to_string();
        assert!(not_a_hash.contains("Security.AdminPasswordHash is not a password hash"), "{not_a_hash}");
    }

    /// A cluster with an address other machines reach needs TLS between its
    /// nodes, or `AllowUnencrypted`; a cluster of one machine starts without
    /// either.
    #[test]
    fn a_cluster_reached_from_other_machines_needs_tls_or_the_opt_out() {
        let cluster = |nodes: &[&str], more: &str| {
            let nodes: Vec<String> =
                nodes.iter().enumerate().map(|(i, a)| format!(r#"{{ "Id": "n{i}", "Address": "{a}" }}"#)).collect();
            Config::from_json(&format!(
                r#"{{ "Databases": [{{ "Name": "d" }}],
                     "Cluster": {{ "NodeId": "n0", "CatalogNode": "n0", "Secret": "a-quay-secret-that-nobody-would-guess"{more}, "Nodes": [{}] }} }}"#,
                nodes.join(", ")
            ))
        };
        let tls = r#", "Tls": { "CertificateFile": "node.pem", "KeyFile": "node.key", "CaFile": "ca.pem" }"#;
        let allow = r#", "AllowUnencrypted": true"#;
        // One machine: as it was.
        for local in [
            &["127.0.0.1:7101", "127.0.0.1:7102"][..],
            &["localhost:7101", "LOCALHOST:7102", "[::1]:7103", "127.0.0.9:7104"],
        ] {
            let cfg = cluster(local, "").unwrap();
            assert!(cfg.cluster.unwrap().unencrypted_addresses().is_empty(), "{local:?}");
        }
        assert!(cluster(&["127.0.0.1:7101"], r#", "Listen": "127.0.0.1:7201""#).is_ok());
        // Any address of another machine, or a Listen every machine reaches.
        for (reached, more) in [
            (&["127.0.0.1:7101", "10.0.0.2:7101"][..], String::new()),
            (&["node-a:7101", "node-b:7101"], String::new()),
            (&["[2001:db8::1]:7101"], String::new()),
            (&["0.0.0.0:7101"], String::new()),
            (&["127.0.0.1:7101"], r#", "Listen": "0.0.0.0:7101""#.to_string()),
            (&["127.0.0.1:7101"], r#", "AllowUnencrypted": false, "Listen": "[::]:7101""#.to_string()),
        ] {
            let refused = cluster(reached, &more).unwrap_err().to_string();
            assert!(refused.contains("Cluster.Tls") && refused.contains("Cluster.AllowUnencrypted"), "{refused}");
            assert!(cluster(reached, &format!("{more}{tls}")).is_ok(), "{reached:?}");
            let more = more.replace(r#", "AllowUnencrypted": false"#, "");
            let allowed = cluster(reached, &format!("{more}{allow}")).unwrap().cluster.unwrap();
            assert!(allowed.allow_unencrypted && !allowed.unencrypted_addresses().is_empty(), "{reached:?}");
            let with_tls = cluster(reached, &format!("{more}{tls}")).unwrap().cluster.unwrap();
            assert!(with_tls.unencrypted_addresses().is_empty(), "with TLS nothing is in clear");
        }
        let refused = cluster(&["127.0.0.1:7101", "10.0.0.2:7101", "other:7101"], "").unwrap_err().to_string();
        assert!(refused.contains("\"10.0.0.2:7101\"") && !refused.contains("other:"), "{refused}");
        let local = cluster(&["127.0.0.1:7101"], "").unwrap().cluster.unwrap();
        assert!(local.may_speak_to("localhost:7102") && !local.may_speak_to("10.0.0.2:7101"));
        let secured = cluster(&["127.0.0.1:7101"], tls).unwrap().cluster.unwrap();
        let asked = cluster(&["127.0.0.1:7101"], allow).unwrap().cluster.unwrap();
        assert!(secured.may_speak_to("10.0.0.2:7101") && asked.may_speak_to("10.0.0.2:7101"));
        let warned = cluster(&["127.0.0.1:7101", "10.0.0.2:7101", "other:7101"], allow).unwrap().cluster.unwrap();
        assert_eq!(warned.unencrypted_addresses(), ["10.0.0.2:7101", "other:7101"]);
    }

    /// A shard's replicas go to different failure domains first.
    #[test]
    fn replicas_spread_over_failure_domains() {
        let cluster = |nodes: &str, replicas: u32| -> ClusterConfig {
            let cfg = Config::from_json(&format!(
                r#"{{"Cluster":{{"NodeId":"a","CatalogNode":"a","Secret":"0123456789abcdef0123456789abcdef","Replicas":{replicas},"Nodes":[{nodes}]}},
                    "Databases":[{{"Name":"P","Storage":{{"DataDirectory":"x"}}}}]}}"#
            ))
            .unwrap();
            cfg.cluster.unwrap()
        };
        let ids =
            |c: &ClusterConfig, shard: u32| -> Vec<String> { c.replicas(shard).iter().map(|n| n.id.clone()).collect() };
        let node = |id: &str, domain: Option<&str>| match domain {
            Some(d) => format!(r#"{{"Id":"{id}","Address":"127.0.0.1:1","FailureDomain":"{d}"}}"#),
            None => format!(r#"{{"Id":"{id}","Address":"127.0.0.1:1"}}"#),
        };
        // Two racks of two and a single node: three replicas, three domains.
        let nodes = [
            node("a", Some("r1")),
            node("b", Some("r1")),
            node("c", Some("r2")),
            node("d", Some("r2")),
            node("e", None),
        ]
        .join(",");
        let c = cluster(&nodes, 3);
        assert_eq!(ids(&c, 0), ["a", "c", "e"]);
        assert_eq!(ids(&c, 1), ["b", "c", "e"]);
        assert_eq!(ids(&c, 2), ["c", "e", "a"]);
        assert_eq!(ids(&c, 4), ["e", "a", "c"]);
        // More replicas than domains: a domain takes a second one last.
        assert_eq!(ids(&cluster(&nodes, 4), 0), ["a", "c", "e", "b"]);
        assert_eq!(ids(&cluster(&nodes, 5), 3), ["d", "e", "a", "b", "c"]);
        // Without domains: the owner and the next nodes, as before.
        let plain = [node("a", None), node("b", None), node("c", None), node("d", None)].join(",");
        let c = cluster(&plain, 3);
        assert_eq!(ids(&c, 1), ["b", "c", "d"]);
        assert_eq!(ids(&c, 3), ["d", "a", "b"]);
    }

    #[test]
    fn invalid_configs_rejected() {
        assert!(Config::from_json(r#"{"Server":{"Prot":9000}}"#).is_err());
        let dup = r#"{"Databases":[{"Name":"A","Storage":{"DataDirectory":"x"}},{"Name":"a","Storage":{"DataDirectory":"y"}}]}"#;
        assert!(Config::from_json(dup).is_err());
        let shared = r#"{"Databases":[{"Name":"A","Storage":{"DataDirectory":"x"}},{"Name":"B","Storage":{"DataDirectory":"x"}}]}"#;
        assert!(Config::from_json(shared).is_err());
        assert!(Config::from_json(r#"{"Databases":[{"Name":"bad name"}]}"#).is_err());
        assert!(Config::from_json(r#"{"Databases":[]}"#).is_err());
        assert!(Config::from_json(r#"{"Server":{"DefaultDatabase":"Nope"}}"#).is_err());
    }
    /// A password hash as `saltydb --hash-password` writes one (its form).
    const HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$AAAAAAAAAAAAAAAAAAAAAA";

    /// A database's `Security` section with every key given.
    const SECURITY_GIVEN: &str = r#"{"Mode":"Mixed","AdminUser":"Root","AdminPassword":"","AdminPasswordHash":"$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$AAAAAAAAAAAAAAAAAAAAAA","SessionTimeoutMinutes":7,"SessionMaxHours":3,"PasswordChangeNeedsCurrent":true,"OAuth":{"Issuer":"https://id.example.org","Audience":"api://db","JwksUrl":"https://id.example.org/keys","JwksFile":"keys.json","UsernameClaim":"email","GroupsClaim":"realm.roles","AutoCreateUsers":false,"Algorithms":["ES256"],"AdministratorGroupsFromToken":true},"PasswordMinimumLength":9,"PasswordDenyCommon":true,"MaximumLoginAttempts":4,"PasswordMaxAgeDays":90,"PasswordHistory":5,"MaxInactiveDays":30,"ReauthMinutes":15,"HideUnknownMembers":true,"SecurityCubesByRights":false,"RulesTextForReaders":true,"TrustUsersOf":["other"]}"#;

    /// The section as the defaults write it.
    const SECURITY_DEFAULT: &str = r#"{"Mode":"None","AdminUser":"Admin","AdminPassword":"","AdminPasswordHash":"","SessionTimeoutMinutes":60,"SessionMaxHours":0,"PasswordChangeNeedsCurrent":false,"OAuth":null,"PasswordMinimumLength":12,"PasswordDenyCommon":false,"MaximumLoginAttempts":0,"PasswordMaxAgeDays":0,"PasswordHistory":0,"MaxInactiveDays":0,"ReauthMinutes":0,"HideUnknownMembers":false,"SecurityCubesByRights":true,"RulesTextForReaders":false,"TrustUsersOf":[]}"#;

    fn with_security(security: &str) -> Result<Config> {
        Config::from_json(&format!(r#"{{"Databases":[{{"Name":"d","Security":{security}}}]}}"#))
    }

    /// The `Security` section of a database reads as it always did, whichever
    /// crate keeps each setting: every key to its value, the keys left out to
    /// their defaults, and it is written back key for key.
    #[test]
    fn the_security_section_reads_and_writes_as_before() {
        let cfg = with_security(SECURITY_GIVEN).unwrap();
        let db = &cfg.databases[0];
        let s = &db.security;
        assert_eq!(s.mode, SecurityMode::Mixed);
        assert_eq!(
            (s.admin_user.as_str(), s.admin_password.as_str(), s.admin_password_hash.as_str()),
            ("Root", "", HASH)
        );
        assert_eq!((s.session_timeout_minutes, s.session_max_hours, s.password_change_needs_current), (7, 3, true));
        assert_eq!((s.password_minimum_length, s.password_deny_common, s.password_history), (9, true, 5));
        assert_eq!((s.maximum_login_attempts, s.password_max_age_days, s.max_inactive_days), (4, 90, 30));
        assert_eq!((s.reauth_minutes, s.hide_unknown_members, s.security_cubes_by_rights), (15, true, false));
        assert!(s.rules_text_for_readers);
        assert_eq!(s.trust_users_of, ["other"]);
        let o = s.oauth.as_ref().unwrap();
        assert_eq!((o.issuer.as_str(), o.audience.as_str()), ("https://id.example.org", "api://db"));
        assert_eq!(o.jwks_url.as_deref(), Some("https://id.example.org/keys"));
        assert_eq!(o.jwks_file.as_deref(), Some(Path::new("keys.json")));
        assert_eq!((o.username_claim.as_str(), o.groups_claim.as_str()), ("email", "realm.roles"));
        assert!(!o.auto_create_users && o.administrator_groups_from_token);
        assert_eq!(o.algorithms, ["ES256"]);
        let written = |db: &DatabaseConfig| serde_json::to_value(db).unwrap();
        assert_eq!(written(db)["Security"].to_string(), SECURITY_GIVEN);
        let keys: Vec<String> = written(db).as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["Name", "Storage", "Engine", "Sharding", "Security", "Processes"]);

        // Nothing given: the defaults, and an OAuth section's own.
        for cfg in [with_security("{}").unwrap(), Config::from_json(r#"{"Databases":[{"Name":"d"}]}"#).unwrap()] {
            assert_eq!(written(&cfg.databases[0])["Security"].to_string(), SECURITY_DEFAULT);
        }
        let cfg = with_security(r#"{"OAuth":{}}"#).unwrap();
        assert_eq!(
            written(&cfg.databases[0])["Security"]["OAuth"].to_string(),
            r#"{"Issuer":"","Audience":"","JwksUrl":null,"JwksFile":null,"UsernameClaim":"sub","GroupsClaim":"groups","AutoCreateUsers":true,"Algorithms":["RS256","ES256"],"AdministratorGroupsFromToken":false}"#
        );
    }

    /// And what it refuses, it refuses in the same words.
    #[test]
    fn the_security_section_is_refused_as_before() {
        let said = |security: &str| with_security(security).unwrap_err().to_string();
        for (security, error) in [
            (r#"{"Mod":"Basic"}"#, "unknown field `Mod`, expected one of `Mode`, `AdminUser`, `AdminPassword`, `AdminPasswordHash`, `SessionTimeoutMinutes`, `SessionMaxHours`, `PasswordChangeNeedsCurrent`, `OAuth`, `PasswordMinimumLength`, `PasswordDenyCommon`, `MaximumLoginAttempts`, `PasswordMaxAgeDays`, `PasswordHistory`, `MaxInactiveDays`, `ReauthMinutes`, `HideUnknownMembers`, `SecurityCubesByRights`, `RulesTextForReaders`, `TrustUsersOf` at line 1 column 43"),
            (r#"{"Mode":"Token"}"#, "unknown variant `Token`, expected one of `None`, `Basic`, `OAuth`, `Mixed` at line 1 column 52"),
            (r#"{"OAuth":{"Isuer":"x"}}"#, "unknown field `Isuer`, expected one of `Issuer`, `Audience`, `JwksUrl`, `JwksFile`, `UsernameClaim`, `GroupsClaim`, `AutoCreateUsers`, `Algorithms`, `AdministratorGroupsFromToken` at line 1 column 54"),
            (r#"{"SessionTimeoutMinutes":"60"}"#, "invalid type: string \"60\", expected u64 at line 1 column 66"),
            (r#"{"PasswordHistory":25}"#, "Security.PasswordHistory is at most 24"),
            (r#"{"AdminPassword":"a","AdminPasswordHash":"b"}"#, "Security takes AdminPassword or AdminPasswordHash, not both"),
            (r#"{"Mode":"OAuth","OAuth":{"Issuer":"https://id.example.org"}}"#, "database \"d\": Security.OAuth.Issuer and Security.OAuth.Audience must both be set"),
            (r#"{"Mode":"Mixed","OAuth":{"Audience":"a"}}"#, "database \"d\": Security.OAuth.Issuer and Security.OAuth.Audience must both be set"),
            // (The first fault found is the one said: the order is kept.)
            (r#"{"PasswordHistory":25,"AdminPassword":"a","AdminPasswordHash":"b"}"#, "Security.PasswordHistory is at most 24"),
        ] {
            assert_eq!(said(security), format!("Configuration error: {error}."), "{security}");
        }
        // (An OAuth section without issuer and audience is no fault where
        // tokens are not taken, nor is the mode without the section.)
        with_security(r#"{"Mode":"Basic","OAuth":{}}"#).unwrap();
        with_security(r#"{"Mode":"OAuth"}"#).unwrap();
        with_security(r#"{"PasswordHistory":24}"#).unwrap();
        // A fault of the database outside the section comes first.
        let both = r#"{"Databases":[{"Name":"d","Storage":{"LogSegmentBytes":1},"Security":{"PasswordHistory":25}}]}"#;
        assert_eq!(
            Config::from_json(both).unwrap_err().to_string(),
            "Configuration error: Storage.LogSegmentBytes must be at least 4096."
        );
    }
    /// A database the server opens has its `Security` section with it: the
    /// password rules as the engine's own, the rest for the server to find
    /// again, and its configuration is shown as the file gave it.
    #[test]
    fn a_database_is_opened_with_its_security_section() {
        let dir = tempfile::tempdir().unwrap();
        let mut given = with_security(SECURITY_GIVEN).unwrap().databases.remove(0);
        given.storage.data_directory = dir.path().join("given");
        given.storage.sync_mode = saltydb_core::config::SyncMode::Never;
        let engine = given.engine();
        let rules = &engine.security;
        assert_eq!((rules.password_minimum_length, rules.password_deny_common, rules.password_history), (9, true, 5));
        assert!(!rules.security_cubes_by_rights && rules.rules_text_for_readers);
        let db = saltydb_core::Database::open(engine).unwrap();
        let kept = security(&db);
        assert_eq!((kept.mode, kept.reauth_minutes, kept.hide_unknown_members), (SecurityMode::Mixed, 15, true));
        assert_eq!(kept.oauth.as_ref().unwrap().audience, "api://db");
        let written = |db: &DatabaseConfig| serde_json::to_value(db).unwrap();
        assert_eq!(written(&DatabaseConfig::of_engine(db.config())), written(&given));
        assert_eq!(written(&DatabaseConfig::of_engine(db.config()))["Security"].to_string(), SECURITY_GIVEN);

        // The registry opens each database of the file with its section.
        let mut file =
            with_security(&format!(r#"{{"Mode":"Basic","AdminPasswordHash":"{HASH}","ReauthMinutes":3}}"#)).unwrap();
        file.databases[0].storage.data_directory = dir.path().join("registry");
        file.databases[0].storage.sync_mode = saltydb_core::config::SyncMode::Never;
        let registry = crate::Registry::open(&file).unwrap();
        let opened = registry.databases().next().unwrap();
        let kept = security(opened);
        assert_eq!((kept.mode, kept.admin_password_hash.as_str(), kept.reauth_minutes), (SecurityMode::Basic, HASH, 3));
    }

    /// A database opened without its `Security` section (not by the server)
    /// is not served as open to all, as the section's defaults would have
    /// it: it takes Basic sign-in, with no first password to sign in with.
    #[test]
    fn a_database_opened_without_its_security_section_is_shut() {
        let dir = tempfile::tempdir().unwrap();
        let bare = saltydb_core::DatabaseConfig::in_dir("bare", dir.path().join("bare"));
        let bare = saltydb_core::Database::open(bare).unwrap();
        let shut = security(&bare);
        assert_eq!(shut.mode, SecurityMode::Basic);
        assert!(shut.admin_password.is_empty() && shut.admin_password_hash.is_empty());
        // (The file's own default stays no authentication.)
        assert_eq!(SecurityConfig::default().mode, SecurityMode::None);
    }

    /// Settings that a value can only be wrong for are refused when the
    /// configuration is read, not taken as some other value.
    #[test]
    fn values_no_setting_can_take_are_refused() {
        let db = |section: &str| format!(r#"{{"Databases":[{{"Name":"d",{section}}}]}}"#);
        let cluster = |more: &str| {
            format!(
                r#"{{"Cluster":{{"NodeId":"a","CatalogNode":"a","Secret":"0123456789abcdef0123456789abcdef",{more}"Nodes":[{{"Id":"a","Address":"127.0.0.1:1"}}]}}}}"#
            )
        };
        for (text, error) in [
            (db(r#""Engine":{"LockWaitSeconds":0}"#), "Engine.LockWaitSeconds must be at least 1"),
            (db(r#""Engine":{"LockLeaseSeconds":0}"#), "Engine.LockLeaseSeconds must be at least 1"),
            (db(r#""Engine":{"ConsolidationCacheEntries":0}"#), "Engine.ConsolidationCacheEntries must be at least 1"),
            (db(r#""Engine":{"AuditLogMaxMb":0}"#), "Engine.AuditLogMaxMb must be at least 1"),
            (db(r#""Storage":{"BackupKeep":0}"#), "Storage.BackupKeep must be at least 1"),
            (db(r#""Processes":{"DebugTimeoutSeconds":0}"#), "Processes.DebugTimeoutSeconds must be at least 1"),
            (
                db(r#""Security":{"AdminPasswordHash":"not-a-hash"}"#),
                "Security.AdminPasswordHash is not a password hash",
            ),
            (cluster(r#""ElectionTimeoutMs":149,"#), "Cluster.ElectionTimeoutMs must be at least 150"),
            (cluster(r#""ElectionTimeoutMs":0,"#), "Cluster.ElectionTimeoutMs must be at least 150"),
            (cluster(r#""SnapshotAfterLogMb":0,"#), "Cluster.SnapshotAfterLogMb must be at least 1"),
            (r#"{"Server":{"BatchParallelReads":0}}"#.into(), "Server.BatchParallelReads is a number from 1"),
            (r#"{"Server":{"BatchParallelReads":65}}"#.into(), "Server.BatchParallelReads is a number from 1"),
            (r#"{"Server":{"BrotliQuality":12}}"#.into(), "Server.BrotliQuality is a number from 0 to 11"),
            (r#"{"Logging":{"Level":"saltydb=loudest"}}"#.into(), "Logging.Level"),
            (r#"{"Server":{"TrustedProxies":["10.0.0.0/99"]}}"#.into(), "Server.TrustedProxies"),
        ] {
            let said = Config::from_json(&text).unwrap_err().to_string();
            assert!(said.contains(error), "{text}: {said}");
        }
        for good in [
            db(
                r#""Engine":{"LockWaitSeconds":1,"LockLeaseSeconds":1,"ConsolidationCacheEntries":1,"AuditLogMaxMb":1}"#,
            ),
            db(r#""Storage":{"BackupKeep":1},"Processes":{"DebugTimeoutSeconds":1}"#),
            cluster(r#""ElectionTimeoutMs":150,"SnapshotAfterLogMb":1,"#),
            r#"{"Server":{"BatchParallelReads":64,"BrotliQuality":11},"Logging":{"Level":"saltydb_core=debug,info"}}"#
                .into(),
            r#"{"Server":{"BatchParallelReads":1,"BrotliQuality":0}}"#.into(),
        ] {
            Config::from_json(&good).unwrap();
        }
        // (A cluster's settings left out are the documented ones.)
        let c = Config::from_json(&cluster("")).unwrap().cluster.unwrap();
        assert_eq!((c.election_timeout_ms, c.snapshot_after_log_bytes(), c.log_entries_to_keep), (250, 64 << 20, 1000));
        assert!(c.follower_reads && c.snapshot_every_entries == 0);
        // (The fewest request threads.)
        let threads = |n| ServerConfig { request_threads: n, ..ServerConfig::default() }.request_threads();
        assert_eq!((threads(0), threads(16), threads(2048)), (16, 16, 2048));
    }

    /// A process's `FileDirectory` and a local `JwksFile` given as relative
    /// paths are the configuration file's folder's, as the data directory
    /// is; the documents are kept, and backed up, in that folder.
    #[test]
    fn relative_file_directory_and_jwks_file_are_the_configuration_folders() {
        let mut cfg = Config::from_json(
            r#"{"Databases":[{"Name":"d","Storage":{"DataDirectory":"data"},"Processes":{"FileDirectory":"files"},
                "Security":{"OAuth":{"JwksFile":"keys/jwks.json"}}},
                {"Name":"e","Storage":{"DataDirectory":"other"}}]}"#,
        )
        .unwrap();
        let base = Path::new("/etc/saltydb");
        cfg.resolve_paths(base);
        let d = &cfg.databases[0];
        assert_eq!(d.processes.file_directory.as_deref(), Some(base.join("files").as_path()));
        assert_eq!(
            d.security.oauth.as_ref().unwrap().jwks_file.as_deref(),
            Some(base.join("keys/jwks.json").as_path())
        );
        assert_eq!(d.engine().file_directory(), base.join("files"));
        // Without one: the data directory.
        assert_eq!(cfg.databases[1].engine().file_directory(), base.join("other"));
    }

    /// The forms Windows has of a path: one with a drive and no root after it
    /// is the configuration's folder's where that is on the drive, else from
    /// the root of the drive it names, never from the folder the process
    /// happens to be in; one from the root is so on the configuration's drive
    /// or share; a whole one is kept as given. Every path setting is read by
    /// the one rule.
    #[test]
    #[cfg(windows)]
    fn paths_of_every_form_are_found_without_the_working_directory() {
        let read = |base: &str, path: &str| {
            let at = serde_json::to_string(path).unwrap();
            let mut cfg = Config::from_json(&format!(
                r#"{{"Logging":{{"Directory":{at}}},"Databases":[{{"Name":"d",
                    "Storage":{{"DataDirectory":{at},"BackupDirectory":{at}}},
                    "Processes":{{"FileDirectory":{at}}},"Security":{{"OAuth":{{"JwksFile":{at}}}}}}}]}}"#
            ))
            .unwrap();
            cfg.resolve_paths(Path::new(base));
            let d = &cfg.databases[0];
            let found = d.processes.file_directory.clone().unwrap();
            assert_eq!(d.security.oauth.as_ref().unwrap().jwks_file.as_ref(), Some(&found));
            assert_eq!((&d.storage.data_directory, &cfg.logging.directory), (&found, &found));
            assert_eq!(d.storage.backup_directory.as_ref(), Some(&found));
            found
        };
        for (base, path, found) in [
            (r"C:\etc\db", "files", r"C:\etc\db\files"),
            (r"C:\etc\db", "./files", r"C:\etc\db\files"),
            (r"C:\etc\db", r"..\files", r"C:\etc\db\..\files"),
            (r"C:\etc\db", "C:files", r"C:\etc\db\files"),
            (r"C:\etc\db", "c:sub/files", r"C:\etc\db\sub\files"),
            (r"C:\etc\db", r"C:..\files", r"C:\etc\db\..\files"),
            (r"C:\etc\db", "C:", r"C:\etc\db"),
            (r"\\?\C:\etc\db", "C:files", r"\\?\C:\etc\db\files"),
            (r"C:\etc\db", "D:files", r"D:\files"),
            (r"C:\etc\db", "D:", r"D:\"),
            (r"\\server\share\db", "C:files", r"C:\files"),
            (r"\\server\share\db", "files", r"\\server\share\db\files"),
            (r"C:\etc\db", r"\files", r"C:\files"),
            (r"\\server\share\db", "/files", r"\\server\share\files"),
            (r"C:\etc\db", "E:/files", r"E:\files"),
            (r"C:\etc\db", r"\\server\share\files", r"\\server\share\files"),
            (r"C:\etc\db", r"\\?\D:\files", r"\\?\D:\files"),
        ] {
            assert_eq!(read(base, path), Path::new(found), "{path} beside a configuration in {base}");
        }
        // A configuration file named without its folder: the folder the
        // server was started in.
        let here = std::env::current_dir().unwrap();
        let letter = here.to_str().unwrap().chars().next().unwrap();
        assert_eq!(read("", &format!("{letter}:files")), here.join("files"));
        assert_eq!(read("conf", &format!("{letter}:files")), here.join("conf").join("files"));
        let other = if letter.eq_ignore_ascii_case(&'Q') { 'R' } else { 'Q' };
        assert_eq!(read("", &format!("{other}:files")), PathBuf::from(format!(r"{other}:\files")));
    }

    /// One reading of a host, for the address the server listens on, the
    /// cluster's addresses and a webhook's: IPv6 in brackets or not, any
    /// case of `localhost`, a user before the host passed over.
    #[test]
    fn hosts_are_read_one_way() {
        for local in ["127.0.0.1", "127.0.0.9", "::1", "[::1]", "localhost", "LocalHost", " [::1] ", "[localhost]"] {
            assert!(loopback_host(local), "{local:?}");
        }
        for other in ["0.0.0.0", "::", "[::]", "10.0.0.2", "[2001:db8::1]", "localhost.example.org", "", "[::1"] {
            assert!(!loopback_host(other), "{other:?}");
        }
        for (address, local) in [
            ("127.0.0.1:7101", true),
            ("[::1]:7101", true),
            ("localhost:7101", true),
            ("[2001:db8::1]:7101", false),
            ("2001:db8::1", false),
            ("node-a:7101", false),
        ] {
            assert_eq!(loopback_address(address), local, "{address}");
        }
        for (url, host) in [
            ("http://127.0.0.1:9000/x", "127.0.0.1"),
            ("http://[::1]:9000/x", "::1"),
            ("http://[::1]/x", "::1"),
            ("http://localhost?x=1", "localhost"),
            ("http://localhost#top", "localhost"),
            ("http://localhost@hooks.example.org/x", "hooks.example.org"),
            ("http://user:pw@[::1]:80/x", "::1"),
            ("https://hooks.example.org", "hooks.example.org"),
        ] {
            assert_eq!(url_host(url), host, "{url}");
        }
        // (The refusal of an open database on a reached address reads as one
        // sentence.)
        let said = Config::from_json(r#"{"Server":{"BindAddress":"0.0.0.0"}}"#).unwrap_err().to_string();
        assert!(said.contains("reached from other machines: anyone") && !said.contains("  "), "{said}");
    }

    /// What `ActiveConfiguration` shows of a database is the configuration
    /// it was opened with, as the server opened it: the shards it is spread
    /// over in a cluster, not the file's.
    #[test]
    fn a_database_shows_the_configuration_it_runs_with() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = DatabaseConfig::in_dir("d", dir.path().join("d"));
        file.storage.sync_mode = saltydb_core::config::SyncMode::Never;
        let mut running = file.clone();
        running.sharding.shards = 3;
        let db = saltydb_core::Database::open(running.engine()).unwrap();
        let shown = serde_json::to_value(DatabaseConfig::of_engine(db.config())).unwrap();
        assert_eq!((&shown["Sharding"]["Shards"], &shown["Name"]), (&serde_json::json!(3), &serde_json::json!("d")));
        assert_eq!(serde_json::to_value(&file).unwrap()["Sharding"]["Shards"], serde_json::json!(0));
        // Opened without the server: the engine's settings, and the
        // section's defaults beside its password rules.
        let mut bare = saltydb_core::DatabaseConfig::in_dir("bare", dir.path().join("bare"));
        bare.security.password_minimum_length = 20;
        let shown = DatabaseConfig::of_engine(&bare);
        assert_eq!((shown.name.as_str(), shown.security.password_minimum_length), ("bare", 20));
        assert_eq!(shown.security.mode, SecurityMode::None);
    }
}
