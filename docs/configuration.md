# Configuration

SalTyDB is configured by a single JSON file, passed with `--config <path>` or the
`SALTYDB_CONFIG` environment variable. See [`config/saltydb.example.json`](../config/saltydb.example.json).

* Every section and field is optional; omitted values use the defaults below.
* Unknown fields are rejected at startup, so typos are reported instead of silently ignored.
* Relative paths are resolved against the directory that contains the config file (every path setting: data, backup, log, report and process file folders, certificate, key, secret and JWKS files), never against the folder the server was started in. On Windows `C:files` (a drive and no `\` after it) is relative too: to the config file's directory where that is on the drive named, else to the root of that drive.
* A setting given a value it cannot take (a count or a time of 0 where at least 1 is needed, a number out of its range) stops the start with the setting named; it is not taken as some other value.

Environment: `SALTYDB_NO_SIMD=1` makes the engine unpack stored cells with portable code
only (by default it uses AVX2 on processors that have it; the results are the same).

## `Server`

| Field | Default | Description |
| --- | --- | --- |
| `BindAddress` | `"127.0.0.1"` | Interface to listen on. Use `"0.0.0.0"` for all interfaces. |
| `Port` | `8080` | HTTP port. |
| `SecretKeyFile` | none | The server's secret key, a file kept apart from the data (`saltydb --new-secret-key`; `SALTYDB_SECRET_KEY_FILE` names it instead). It opens the configuration's sealed values (`sealed:v1:...`, made with `saltydb --seal`) and sealed files (`saltydb --seal-file`: a TLS private key, a file of a secret), and seals the processes' data-source passwords as they are stored. A file inside a database's data or backup folder is refused. See [security](security.md#secrets-at-rest). |
| `SecretKeyring` | none | Linux: the secret key kept in the kernel's keyrings instead of a file, a `user` key of this description (`SALTYDB_SECRET_KEYRING` names it instead), put there at each start with `saltydb --keyring-add-secret-key`. Not with `SecretKeyFile`. See [security](security.md#the-key-in-the-linux-kernel-keyrings). |
| `AllowUnauthenticatedAccess` | `false` | Start with a database without security (`Security.Mode` `None`) on an address other machines reach. Without it such a configuration is refused: every request to that database is an administrator's, who can change everything and run commands on the server. For a network nobody else is on (a container network, a test cluster). With it the name a request was sent to is not looked at either ([security.md](security.md#requests-from-web-pages)). The server logs no warning for it, and cannot tell that a proxy on this machine makes one bound to `127.0.0.1` reachable by others. |
| `WorkerThreads` | `0` | Async worker threads; `0` = one per logical CPU. |
| `RequestThreads` | `2048` | Most threads requests run on at once (at least 16). A request holds one while it runs and while it waits for its turn or for a lock; requests beyond the limit wait for a thread. Requests that change data hold three quarters of the threads at most, so that reads and logins always find one. A waiting thread costs little memory; raise it for more users who write at once than this. |
| `MaxRequestBytes` | `67108864` | Largest accepted request body (bytes). Larger requests get `413`. Not for the content of a document (`Contents('Blobs')`, for `ADMIN` and `DataAdmin`), which has no limit. |
| `RequestBodyIdleSeconds` | `60` | A request whose body stops arriving for this long gets `408` and its connection is closed. `0`: never. |
| `RequestHeaderSeconds` | `30` | A connection whose request line and headers have not all arrived this long after the request began is closed (also an idle connection kept open between requests). `0`: never. |
| `ShutdownSeconds` | `30` | How long a stopping server waits for the requests, processes and chores under way before it cancels them (they then have five seconds to end). `0`: it waits for as long as they take. Once the connections are closed no chore starts, and the work still running (chores, processes `RunProcess` started, requests answered later) is waited for again as long before the databases are shut down. |
| `MaxConnections` | `10000` | Most connections open at once; the ones beyond wait to be accepted until one closes. `0`: no limit. |
| `DefaultDatabase` | first database | Database served at the unprefixed `/api/v1` path. |
| `MaxBatchRequests` | `1000` | Maximum number of requests in one `$batch`. |
| `BatchParallelReads` | `8` | Most threads the reads of one `$batch` run on (1 to 64); `1` runs a batch's requests one after another. Changed while the server runs with `PATCH ActiveConfiguration`, and for one batch with `Prefer: saltydb.batch=serial` (see [rest-api.md](rest-api.md#batch-requests)). |
| `AsyncResultRetentionSeconds` | `3600` | How long `Prefer: respond-async` results are kept, from when their request ended. |
| `MaxAsyncJobs` | `10000` | Maximum pending or retained asynchronous requests per database (one deleted while it runs counts until it ends). |
| `AllowedOrigins` | `[]` | Origins (`"https://tools.example.com"`) whose pages may send requests that change something, beside the server's own address: a request naming any other `Origin` is refused (see [security.md](security.md#requests-from-web-pages)). Its hosts are also the names, beside this machine's own, by which a database without security (`Mode` `None`) is reached, for reads too: list the address of a proxy or container in front of one. |
| `TrustedProxies` | `[]` | The reverse proxies in front of the server: addresses (`"10.0.0.5"`) or networks (`"10.0.0.0/8"`). A request from one of them is taken as from the last address its `X-Forwarded-For` names that is not one of them: wrong passwords hold off that client, and the audit log and the access line name it. Empty: the header is never read (any client could name any address in it). |
| `CellsetRetentionSeconds` | `1200` | How long cellsets created by `ExecuteMDX` are kept. |
| `MaxCellsetCells` | `20000000` | Most cells one cellset may have; a larger one fails its query (`500`, code 88) before its cells are made. |
| `QueryMemoryMb` | `4096` | Most memory one query may hold for the sets of its axes and its cells, estimated from their number and size before they are made; one that would pass it fails (`500`, code 88). `0`: no limit. |
| `QueriesMemoryMb` | `16384` | Most memory the queries running may hold together, estimated the same way: one that would pass it fails while the others go on. `0`: no limit. |
| `UserQueriesMemoryMb` | `8192` | Most memory the queries of one user hold together in a database with security (not `None`), estimated the same way: one that would pass it fails (`500`, code 88) while the user's others go on, and other users' queries are not held back by it. `0`: no limit. |
| `CacheMemoryMb` | `4096` | Most memory the caches of every cube of every database hold together: consolidations and rule totals kept for later queries, slices, rule kernels' cells, rule leaves kept (`RuleLeafCacheMb`), who is in which group, the rights stored in security cubes by group. Checked every two seconds; past it, cubes give their caches up until nine tenths are left (they are worked out again when asked for), those worth least first: what the caches took to work out (the time the cube's reads took since they were last let go, less reads of other cubes inside them) for each byte they hold, divided by how many checks ago the cube was last read. Totals that took seconds stay over a larger cache of slices that took milliseconds; of two that cost alike, the one read longer ago goes first. A slice that alone would take more than an eighth of it is worked out and not kept. `0`: no limit. |
| `RuleSetCacheMb` | not set | Memory the rule engine keeps the sets of non-zero cells it has listed in, for every cube of every database together (they tell a consolidation over rules which leaves to evaluate; listed again when let go). Not set: it follows what the databases hold, 16 bytes for each stored cell and at least 64 MB, worked out again every 10 seconds. A number of MB fixes it. |
| `StatementSetCacheMb` | not set | Memory it keeps the sets of single rule statements in. Not set: 8 bytes for each stored cell, at least 32 MB. |
| `RuleLeafCacheMb` | not set | Memory the rule engine keeps the rule cells it worked out for a consolidation in, for every cube of every database together, so that totals of another shape over the same cells (the regions' totals after the months') add them up instead of working each out again. A kept cell is given only while nothing it was worked out from has changed (any write to its cube or to a cube its rules read, a rule change, a change of a dimension or attribute the rules read); a sandbox's and a transaction's own cells are never kept, nor those of rules that read the clock (`NOW`, `TODAY`, `TIME`, here or in a cube they read) or compute the name of a cube they read. It fills only as queries read; nothing is worked out ahead, and cells that took less than 250 ns each to work out are not kept (looked up again about as fast). A kept cell takes 24 bytes, and two to four more for a filter of which cells are kept. A cell kept here is not also kept among the rule kernels' cells (`CacheMemoryMb`), and the kernels look cells up here. Past it, the cells worked out together that took least time to work out for each byte they hold, over how long ago they were read, are let go first. Not set: it follows what the databases hold, 32 bytes for each stored cell (a kept cell takes 24) and at least 64 MB, but at most a quarter of `CacheMemoryMb` (1 GB with its default), worked out again every 10 seconds. A number of MB fixes it; `0` keeps none. |
| `MaxRequestsPerUser` | `64` | Most requests one user runs at once in a database with security (not `None`); the user's others wait for one to end. `0`: no limit. |
| `UserRequestBodiesMemoryMb` | `4096` | Most memory the bodies of one user's requests hold together in a database with security (not `None`): those still arriving, those waiting for the user's turn (`MaxRequestsPerUser`; a request answered later, `Prefer: respond-async`, waits with its body and without a connection) and those running. A body that would pass it gets `503` (code 278) and its connection is closed; the user's other requests go on, and other users' are not held back by it. Bodies of 64 KiB or less are not counted, a document's content goes to its file and is not either, and one body of `MaxRequestBytes` always fits. The default is as much as the 64 requests a user runs at once can bring. `0`: no limit. |
| `MaxSandboxCellsPerUser` | `20000000` | Most changed cells the sandboxes one user owns in a database with security (not `None`) hold together. A sandbox keeps about 36 bytes a changed cell (measured for a cube of three dimensions; 4 bytes more for each further dimension), so the default is about 0.7 GB a user. A write into a sandbox (also a merge into it, or a copy made for the user) that would pass it is refused (`500`, code 88) and changes nothing; the user's other sandboxes and other users are not held back by it. A cell counts once however often it is written, and for the sandbox's owner whoever writes it; publishing, discarding or deleting a sandbox frees its cells at once. On a cluster a write is checked before it is proposed, by the catalog's leader (a transaction's write also by the node that stages it), each with its own value, and every node applies what was accepted (writes proposed at the same moment may pass the limit together by what they add). `0`: no limit. |
| `AsyncResultMemoryMb` | `1024` | Most memory the finished results of `Prefer: respond-async` requests of one database hold together; past it the oldest are let go and answer `410` when read. `0`: no limit. |
| `MaxBatchResponseMb` | `1024` | Most bytes the streamed responses (cellsets) of one `$batch` hold together; a part that would pass it fails (`500`, code 88). `0`: no limit. |
| `MaxCellsets` | `10000` | Maximum stored cellsets per database (the oldest are evicted). |
| `CompressResponses` | `true` | Send responses of 1 KB or more compressed to clients that accept it (`Accept-Encoding`): brotli (`br`) where the client weights it at least as high as gzip, gzip otherwise (most client libraries send `gzip`; browsers send both). A cellset or other streamed response is compressed as it is written, a piece at a time, never held whole, and past its first megabyte on a thread beside the one that writes it (on at most half the processors at once), so a large response takes about as long as it did uncompressed; a body held in memory is written straight into the compressor. A cellset of a million cells (35 MB) shrinks to 6.2 MB with gzip in 0.09 s on one core, to 5.3 MB with brotli at quality 1 in 0.15 s: about what sending the difference takes at 1.5 Gbit/s. `false` sends every response as it is (on a fast local network the compressing may cost more time than it saves). |
| `BrotliQuality` | `1` | How hard brotli compresses, 0 to 11. On the cellset above: 0 gives 7.7 MB in 0.11 s, 1 gives 5.3 MB in 0.15 s, 2 gives 4.8 MB in 0.24 s, 5 gives 2.5 MB in 0.8 s. Raise it for clients on slow links; the levels above 5 cost far more time. |
| `CellsetMemoryMb` | `1024` | Most memory the stored cellsets of one database take together (a numeric cell takes 9 bytes and 4 per dimension of the cube, plus the axis members; cellsets read through a sandbox, until `Updateable` is first read, also what was changed there since the query, 4 bytes per dimension a cell). When a new cellset would pass it, the oldest are evicted; the newest is kept whatever its size. `0`: no limit. |
| `ReadPriority` | `true` | Reads first: requests that change data (cell writes, process runs, model changes) run only on the cores that running reads leave free, at least one at a time, in arrival order. Reads are never held back. A write holds its place while it works, not while it waits (for the disk, for a majority of its consensus group, for another node, for a lock). |
| `Tls` | none | HTTPS: `{ "CertificateFile": "...", "KeyFile": "..." }`. Without it the server speaks plain HTTP. |
| `ReferenceClients` | `false` | For clients written for TM1 that read the server's version or look for TM1's session cookie (see [Clients written for TM1](#clients-written-for-tm1)). On: `Configuration/ProductVersion` reads a TM1 version number, and the session cookie is named `TM1SessionId`. Off: SalTyDB's own version and its own cookie name. |

### Clients written for TM1

Some client programs decide what to send by the server's version, which they read as a TM1
version number (digits in fixed places), and find their session under TM1's cookie name only.
Such a client fails against a server that answers with another form of version: TM1py, and what
is built on it, cannot be started at all. `"ReferenceClients": true` in `Server` makes the
server answer as those clients expect:

| | `ReferenceClients` off (default) | on |
| --- | --- | --- |
| `Configuration/ProductVersion`, `Server/ProductVersion` | SalTyDB's version (such as `0.9.0-beta.27`) | `11.8.02900.0`: the level of TM1's REST API this build of SalTyDB is validated against, in TM1's form. It is below 12, so clients use the requests of TM1 11. It is fixed by the build, not a value to set |
| `Configuration/SalTyDBVersion` | SalTyDB's version | SalTyDB's version |
| Session cookie | `SalTyDBSessionToken` | `TM1SessionId` (the value is SalTyDB's signed token either way) |

Nothing else changes: the setting does not make the server behave as TM1 where the two
[differ on purpose](tm1-compatibility.md#deliberate-deviations), and a client that asks for a
feature of TM1 11.8 that SalTyDB does not have is answered as before.

* It is one setting for the whole server (every database), read at start: `PATCH
  ActiveConfiguration` does not change it. `StaticConfiguration/Server/ReferenceClients` shows it.
* The server reads the session cookie under one name only. Sessions do not outlive a restart
  whatever the setting, so changing it leaves nobody with a session of the other name.
* On a cluster, set it the same on every node. Sessions are each node's own, so nodes that
  differ still serve, but a client would be told one version by one node and another by the next.
* Clients that only return the cookie they are given and do not read the version (browsers, most
  HTTP libraries) work with either value.
* With the setting on, the cookie has the name a TM1 server on the same host gives its own.
  A browser keeps cookies by host, not by port: a program in a browser that talks to a TM1 server
  and to SalTyDB at the same host name (a migration side by side) sends each the other's
  cookie, and each sign-in replaces the other's session. Give the two different host names, or
  leave the setting off for that program. Programs that keep their own cookies for each
  connection (a script, a tool that asks through its own server) are not affected. (Worked out
  from how cookies are kept; not run with two servers.)

### HTTPS

```json
"Server": {
  "BindAddress": "0.0.0.0",
  "Port": 8443,
  "Tls": { "CertificateFile": "config/server.crt", "KeyFile": "config/server.key" }
}
```

`MinVersion` (`"1.2"`, the default, or `"1.3"`) is the oldest TLS version a client may use:
`"1.3"` refuses clients that speak TLS 1.2 only. The cipher suites are those of the TLS library
(rustls), all of them with forward secrecy and authenticated encryption.

* `CertificateFile` is the server certificate in PEM form, followed by its intermediate
  certificates if it has any. `KeyFile` is its private key in PEM form (PKCS#8, PKCS#1 or SEC1),
  not password protected.
* Every answer over HTTPS carries `Strict-Transport-Security: max-age=31536000`: a browser that has
  reached the server over HTTPS does not go back to plain HTTP for it within a year.
* The server then accepts only HTTPS on its port (TLS 1.2 and 1.3, or 1.3 alone). A certificate and key that
  cannot be read, or that do not belong together, stop the server at start with a message.
* Clients address it as `https://host:port/api/v1`. A certificate from your own authority has to
  be trusted by the clients; for a first look, a self-signed one works with clients told to
  accept it:

  ```bash
  openssl req -x509 -newkey rsa:2048 -nodes -days 365 -subj "/CN=localhost" -addext "subjectAltName=DNS:localhost" -keyout server.key -out server.crt
  ```
* The connections between the nodes of a cluster are configured apart (see `Cluster`).

## `Logging`

| Field | Default | Description |
| --- | --- | --- |
| `Directory` | `"logs"` | Directory for the server event log. |
| `Level` | `"info"` | Filter directive, e.g. `"debug"` or `"saltydb_core=debug,info"`. One that is not a filter stops the start. |
| `Console` | `true` | Also print human-readable log lines to stdout. |
| `KeepDays` | `90` | Daily event log files kept: today's and the days before it, by the date in each file's name (not its times). Older ones are deleted when the server starts and when a new day's file is begun; files of other names in the folder are left. `0`: all are kept. |

## `Reporting`

Fault reports: what the server writes down about a panic, a run that ended
without being stopped, an error it logged or a stall, and where it sends that
(see [fault-reports.md](fault-reports.md)).

| Field | Default | Description |
| --- | --- | --- |
| `Enabled` | `true` | Write reports. Nothing is sent anywhere unless `Email` or `Webhook` is set. |
| `Directory` | `reports` under `Logging.Directory` | Where reports are kept. |
| `Deployment` | `""` | A name for this installation, shown in every report (the host name is used when empty). |
| `Errors` | `true` | Report events logged at the error level, once an hour per message. |
| `StallSeconds` | `30` | Report when no request has been taken for this long. `0`: never. |
| `MaxPerHour` | `6` | Most reports of errors and stalls in an hour. Panics and unclean ends are always reported. |
| `KeepDays` | `30` | Reports older than this are deleted, sent or not. |
| `IncludeRequests` | `true` | List the requests running at the time (user, resource, seconds), and keep the access log's lines among the recent events. |
| `IncludeProcessOutput` | `false` | Keep what processes write with `LogOutput` among the recent events. |
| `Pseudonymize` | `false` | Name users by a stand-in (`user-3fa9c1d2e0`, the same for the same user of this installation in every report) in what is running and in the fields of logged lines. |
| `Email` | none | Send reports by email: `To` (a list), `From`, `Server`, `Port` (587), `Security` (`StartTls`, `Tls` or `None`), `User`, and `Password` or `PasswordFile`. Signing in with `User` under `Security` `None` is refused unless `Server` is this machine or `AllowUnencrypted` is `true`. |
| `Webhook` | none | Post reports as JSON: `Url`, `Headers`, and `HeadersFile` (a JSON object of headers in a file of its own, added to `Headers`: an `Authorization` kept out of the configuration). An `http://` address is refused unless it is this machine's or `AllowUnencrypted` is `true`. |

## `Databases`

An array with one entry per hosted database (at least one). See [multi-tenancy.md](multi-tenancy.md).

| Field | Default | Description |
| --- | --- | --- |
| `Name` | `"SalTyDB"` | 1-64 ASCII letters, digits, `_` or `-`. Unique (case-insensitive). `api` is reserved. |
| `Storage` | | See below. |
| `Engine` | | See below. |
| `Security` | | See below. |

### `Databases[].Storage`

| Field | Default | Description |
| --- | --- | --- |
| `DataDirectory` | `"data/SalTyDB"` | Checkpoints and transaction log. Must be unique per database. |
| `SyncMode` | `"Always"` | `Always`: every commit is on disk before it is acknowledged (commits waiting at the same time share one fsync, see [storage-and-recovery.md](storage-and-recovery.md)). `Never`: leave flushing to the OS; a power loss may lose acknowledged writes (a process crash loses nothing). Only for databases that can be thrown away, such as test databases. |
| `LogSegmentBytes` | `268435456` | Start a new log segment file after this size (minimum 4096). |
| `BackupDirectory` | none | Folder backups are written into, each in `<folder>/<database>/<time>-<position>` (see [storage-and-recovery](storage-and-recovery.md#backups)). Relative to the configuration file. Not inside the data folder. Without it, no backups are taken. |
| `BackupEveryHours` | `0` | Take a backup this often, the first that long after the newest one in the folder (or after the start). `0`: only when asked for (`saltydb.Backup`). |
| `BackupKeep` | `7` | Backups kept in the folder (at least 1); the oldest beyond this are removed once a new one is written. |
| `CheckpointAfterLogBytes` | `1073741824` | Write a checkpoint automatically once this much log has accumulated (at least as much as the last checkpoint image is large, so a load never spends most of its time rewriting images); `0` disables automatic checkpoints. |

### `Databases[].Engine`

| Field | Default | Description |
| --- | --- | --- |
| `ConsolidationCacheEntries` | `1048576` | Maximum cached consolidated values per cube (at least 1). |
| `LockWaitSeconds` | `60` | How long (at least 1 s) a writer waits for a transaction (a process run, an atomic batch) that holds a cube it wants to write; then it fails with `409`. |
| `LockLeaseSeconds` | `15` | On a cluster: how long (at least 1 s) a cube stays owned by a transaction on another node (`Synchronized`, or its first write) once that node has stopped renewing the ownership, because it died or is cut off. A live transaction renews it several times in this time and owns its cubes for as long as it runs. (A cube being moved to another shard is closed to writes at the end of its move whoever owns it: if the node that moves it dies in that moment, for about 30 s.) |
| `MdxStrictNames` | `true` | Require hierarchy-qualified MDX member references (`[Dim].[Hier].[Member]`). Disable to run MDX written for TM1's looser `[Dim].[Member]` syntax. Requests and processes follow it alike (the sets of subsets and of native views a process reads, and those it gives to `SubsetCreateByMDX` and `SubsetMDXSet`); the MDX of a view read as a process's data source takes both forms either way. |
| `MdxCaseSensitive` | `true` | Texts compared in MDX are told apart by case: `"north" = "North"` is false. It governs `=`, `<>`, `<`, `<=`, `>`, `>=` and the `WHEN`s of a `CASE` with an operand, wherever MDX runs (queries, subsets, views, process sources). `false`: compared without regard to case, as TM1 does; set it for MDX written for TM1 that relies on that. Names of members, dimensions and cubes are found without regard to case either way, and `Order` sorts without it. |
| `AuditLog` | `true` | Records model changes (objects created, changed, deleted; users and groups), sign-ins (how and from which address; a repeat of the same user, address and means within five minutes is not recorded again), refused sign-ins (ten a minute an address, the rest counted), accounts disabled after failed sign-ins, sign-outs, rights, memberships and `IsDisabled` written as cells of the security cubes (an entry a cube and transaction), changes of the loggers and the configuration, the administrator who acts as another user (at the sign-in and with each change), requests refused for their user's rights (`Refused: POST Groups`, ten a minute a user, the rest counted), and the programs processes start with `ExecuteCommand` or are refused (the program and the length of its command line, not the line: it may hold a password; settings before the program, `NAME=value`, are left out) in `audit.ndjson`, for `AuditLogEntries` (the reference server's `AuditLogOn`, which is off by default). Each entry carries a SHA-256 hash of itself and of the entry before it: `saltydb --verify-audit-log <data directory>` tells whether any entry was changed, removed or put in between. |
| `AuditLogMaxMb` | `100` | The audit log's file is renamed (`audit-<time>-<id>.ndjson`) past this size (at least 1) and a new one begun; the hash chain goes on across them, and `AuditLogEntries` reads them all. |
| `AuditLogKeepDays` | `0` | Files of the audit log put aside are deleted this many days after the time in their names (checked as a file is put aside). `0`: they are kept. |
| `LogOldValues` | `false` | Every cell write logs what each cell held before it beside its new value, so that `TransactionLogEntries` shows `OldValue` next to `User` (who changed a figure, and from what). Each write then reads the cells it replaces under its cubes' locks, and the write-ahead log grows by about as much again; the entries go with the log at each checkpoint, as the rest of it does. |
| `KeepNumericAttributeZeros` | `false` | Numeric attributes: a 0 written is kept, and shown as 0 among an element's attributes, where an attribute never written is left out, as the reference server shows them (an artefact of how it stores attribute values). Off: writing 0 clears the value, as writing 0 to any cell does, and the element shows none. Either way a rule or process reads 0. The port carries zeros over only to a database with this on. |
| `TrimText` | `false` | White space at the start and end of a text written to a cell or an attribute, and of a new element's name, is taken off, as on the reference server. Off: texts are kept as they were written. What is stored already is not changed by turning it on. |

### `Databases[].Processes`

| Field | Default | Description |
| --- | --- | --- |
| `FileDirectory` | the data directory | Folder that relative file names of processes (data sources, `ASCIIOutput`) resolve against, and where the documents (`Contents('Blobs')`) are kept. Relative to the configuration file. Processes reach none of the database's own files in the data directory (logs, checkpoints, the audit log: [security](security.md#process-security)); a folder of its own keeps their files, and what they fill, apart from it. |
| `MaxNesting` | `64` | Deepest nesting of `ExecuteProcess` calls. |
| `MaxErrorLogs` | `1000` | Process error logs kept in memory (oldest dropped first). |
| `DebugTimeoutSeconds` | `600` | A paused debugging session idle this long (at least 1 s) is aborted and rolled back (a paused run keeps the cubes it wrote locked). |
| `StartupChores` | `[]` | Chores run once when the server starts, one after another as an administrator, before it takes requests (the reference server's `StartupChores`). A missing chore is logged and passed over. |
| `AllowExecuteCommand` | `true` | Whether `ExecuteCommand` may start programs, through the system shell and as the server's own account. Anyone who may write processes can then run commands on the server, as on the reference server: switch it off where process authors are not trusted with that, together with `AllowFilesOutsideDirectory`. The example configuration (`config/saltydb.example.json`) switches both off: a new installation turns them on where its processes need them. |
| `ExecuteCommandInheritsEnvironment` | `true` | Whether a program `ExecuteCommand` starts has the server's environment, as on the reference server (variables the service was started with, credentials among them, are then readable by whatever a process starts), less the server's own `SALTYDB_*` variables, which a program never has (on Windows whatever their case). Off: it has only what a shell needs to find and run programs (`PATH`, `PATHEXT`, `SystemRoot`, `SystemDrive`, `windir`, `ComSpec`, `TEMP`, `TMP` on Windows; `PATH`, `LANG`, `TMPDIR` elsewhere). |
| `AllowFilesOutsideDirectory` | `true` | Whether the file functions of processes (`ASCIIOutput`, `TextOutput`, `ASCIIDelete`, `FileExists`, `WildcardFileSearch`, `RuleLoadFromFile`) and their file data sources may name files outside `FileDirectory`, as on the reference server. Off: a name that leads out of that directory (an absolute path elsewhere, `..` past it, a link pointing out of it) is a minor error of the process and nothing is read, written or deleted. While it is on, whoever may write processes can read and overwrite every file the server's account can, its configuration and programs included, which is as good as running commands: switch both off to host process authors who are not to have the server's account. The files of the server's databases are closed to these functions whatever this says. ODBC data sources are not files and are not covered: no setting closes them, and a file driver opens files. |

### `Databases[].Security`

Authentication and object security. See [security.md](security.md).

| Field | Default | Description |
| --- | --- | --- |
| `Mode` | `"None"` | `None`: no authentication, every request is an administrator. `Basic`: TM1 native users. `OAuth`: OAuth 2.0 / OIDC bearer tokens. `Mixed`: both. |
| `AdminUser` | `"Admin"` | Administrator created (in `ADMIN`) on its first Basic login while no such user exists, and an administrator whatever its groups, in every mode, as the reference server's built-in `Admin`: it may not be deleted (`20`), disabled (`67`) or taken out of `ADMIN` by a user's `PATCH` (`19`); a token never makes it. See [security](security.md#the-configured-administrator). |
| `AdminPassword` | `""` | Its initial password. Written in clear text, it is hashed when the server starts and the file is written again with `AdminPasswordHash` and the hash in its place, the rest of the file as it was (see [below](#a-password-in-clear-text-in-the-file)); or sealed (`sealed:v1:...`, made with `saltydb --seal`), which stays as it is. Change the password after the first login, and take a sealed one out of the file then: it serves only while the database has no administrator, and the server warns at start while it is still there. Empty: `SALTYDB_ADMIN_PASSWORD` in the environment, or the first line of the file `SALTYDB_ADMIN_PASSWORD_FILE` names; an empty password never makes the administrator, and a database in `Basic` or `Mixed` mode with no administrator and no password to make one with is refused at start. In `OAuth` mode passwords are not taken, so this one is of no use there: see [security](security.md#oauth--oidc) for its first administrator. |
| `AdminPasswordHash` | `""` | The initial password as an Argon2 hash, instead of `AdminPassword`: the file then holds no password. Make it with `saltydb --hash-password` (it reads the password from its input: `echo pw | saltydb --hash-password`, or type it), or let the server make it from a clear `AdminPassword` at its start. Both in one database's `Security` are refused at start. |
| `SessionTimeoutMinutes` | `60` | Idle minutes before a session (its cookie) expires. `0` counts as 1. |
| `SessionMaxHours` | `0` | Hours a session lasts however busy it is kept; its user then signs in again. `0`: as long as it is used. A credential sent with every request (an application token, an OAuth token) gets a new session. |
| `PasswordMinimumLength` | `12` | Shortest password accepted (0: any). It applies to passwords set over REST and by processes, and to an `AdminPassword` written in clear text in the file (a shorter one is refused at start); not to a sealed one, a hash or the environment's. |
| `PasswordChangeNeedsCurrent` | `false` | A user changing their own password gives the current one as `CurrentPassword` beside `Password` (`PATCH ActiveUser` or `PATCH Users('me')`); without it, or with a wrong one, the change is refused (`403`). An administrator setting another user's password gives none. Signed in with an application token it is asked for whatever this says. A user making an application token for themselves gives it the same way. A user without a password can do neither (nor set one with this off: an administrator gives it). A process that calls `AssignClientPassword` for who runs it does not ask. A wrong one counts as a wrong sign-in: it is slowed down, and counts towards `MaximumLoginAttempts`. Off by default: clients made for the reference server send the new password alone. |
| `PasswordDenyCommon` | `false` | Refuse the passwords tried first by anyone guessing (`password`, `123456`, `qwerty123` and their like, in any case of letters), whatever their length. |
| `ReauthMinutes` | `0` | Minutes since a session's user last gave their credentials within which it may change users, groups, memberships, control-cube cells or rules (rights), delete a control cube, change the elements of `}Clients` or `}Groups`, or application tokens, take a backup or a purge, change cluster nodes, declare one lost, rebalance the cluster or move a cube to another shard, replace a deleted user's name in the logs, set the event log's levels, save, change or activate processes and chores, or `PATCH ActiveConfiguration`; later such a request is answered `401` until it is sent again with the credentials. `0`: no such check. See [security.md](security.md). |
| `PasswordHistory` | `0` | How many of a user's last passwords, the current one included, a new one may not be: `3` refuses the current one and the two before it. `0`: none is asked about. At most 24. The earlier ones are kept with the user as Argon2 hashes, only as many as this asks for; each one asked about takes as long to check as a sign-in. |
| `PasswordMaxAgeDays` | `0` | Days a password lasts. A Basic sign-in with an older one is refused (`401`, written to the audit log) until an administrator sets a new one; the only enabled administrator is let in, with a warning. `0`: for good. |
| `MaxInactiveDays` | `0` | Days without use after which an account is disabled at its next sign-in with a password or an application token (written to the audit log); an administrator enables it again, which counts as a use. Use is a sign-in (noted at most once a day), the password set, the account made or enabled again. Sign-ins through the identity provider are noted but not judged: its own rules apply. The only enabled administrator is never disabled. `0`: never. |
| `MaximumLoginAttempts` | `0` | Failed Basic logins in a row after which an account is disabled (0: never). A wrong `CurrentPassword` (`PasswordChangeNeedsCurrent`) of the signed-in user is one of them. The only enabled administrator is never disabled. Anybody who reaches the port and knows a name can have that account disabled so. Counted by each node of a cluster for itself, and from 0 after a restart. Wrong passwords are slowed down whatever this is (see [security.md](security.md#password-policy)). |
| `TrustUsersOf` | `[]` | Names of databases of this server whose signed-in users are taken here for the users of the same names (never by an alias), with this database's groups and rights: what lets a query or a cell write sent to one of them reach this database (`FROM [Database].[Cube]`, `[Database].[Cube].(…)`). Each database has its own users, passwords and identity provider, so a name signed in elsewhere is nobody here unless its database is listed; list only databases whose administrators, security administrators (`SecurityAdmin`) among them, you would make administrators of this one: they can make a user there under the name of an administrator here. Not needed for a target without security. |
| `SecurityCubesByRights` | `true` | Users who are not `ADMIN` or `SecurityAdmin` read and write the security cubes (`}CubeSecurity`, `}ClientGroups`, `}ElementSecurity_*` and the others) as `}CubeSecurity` gives them, and `DataAdmin` reads them all, as on the reference server. Off: only `ADMIN` and `SecurityAdmin` see them, whatever `}CubeSecurity` says. See [security](security.md#users-and-groups). |
| `RulesTextForReaders` | `false` | Whoever reads a cube reads the text of its rules and drill rules (`Rules`, `DrillthroughRules`), the statement in a trace of a cell, and what is wrong with the rules. Off: only `ADMIN` and `DataAdmin` do, and `SecurityAdmin` for the security cubes; everybody else finds `null` and no statement. Turn it on where users are shown how figures are made. See [security](security.md#the-text-of-rules). |
| `HideUnknownMembers` | `false` | An MDX query that names a member no element has is answered as one naming an element hidden from the user (the name is left out of a set, and is no cell in a tuple), for users who are not administrators and in dimensions with element security (and in `}Clients`, whose other users are hidden from them without it too). Otherwise such a name is an error, as on TM1, and tells the user which names are elements they may not see. See [security](security.md). |
| `OAuth.Issuer` | `""` | The `iss` claim a token must carry. Must be set in `OAuth` and `Mixed` mode: the server does not start with an `OAuth` section without it (with no such section it starts, and refuses every token). A token without `iss` is refused. |
| `OAuth.Audience` | `""` | The `aud` claim a token must carry. Must be set, like `Issuer`: without the two, any token signed by a key of the set would sign in (at a provider of many tenants, any tenant's). |
| `OAuth.Algorithms` | `["RS256", "ES256"]` | The signature algorithms a token may be signed with. Symmetric ones (`HS256`, ...) are never taken. |
| `OAuth.JwksUrl` | | URL of the provider's JSON Web Key Set, `https://`; `http://` only at this machine, else the server does not start. Fetched when a token needs it, anew once 12 hours old. |
| `OAuth.JwksFile` | | Local JWKS file, instead of `JwksUrl`. Relative to the configuration file. Read again as the URL is. |
| `OAuth.UsernameClaim` | `"sub"` | Claim holding the user name (falls back to `sub`). The subject is with most providers an id that never changes (with Okta's access tokens it is the sign-in name); a readable name (`preferred_username`, `email`) is one some providers let their users change. |
| `OAuth.GroupsClaim` | `"groups"` | Claim holding group names; groups that exist in `}Groups` apply. |
| `OAuth.AutoCreateUsers` | `true` | Create unknown users on their first request: whoever the provider gives a token for this `Audience`, with a provider open to the public anybody. In a database without `}CubeSecurity` such a user reads and writes every ordinary cube. See [security](security.md#oauth--oidc). |
| `OAuth.AdministratorGroupsFromToken` | `false` | Whether a token's group claim may put its user in `ADMIN`, `DataAdmin`, `SecurityAdmin` or `OperationsAdmin`. Off: those memberships are given in the database, by an administrator, and a claim naming one is passed over. Turn it on only when whoever manages groups at the provider may administer this database. |


#### A password in clear text in the file

A new server can be given its administrator's first password in the file as it is:
`"Security": { "Mode": "Basic", "AdminPassword": "..." }`. When the server starts, before it
opens a database, it

1. checks the password against the database's `PasswordMinimumLength` and `PasswordDenyCommon`
   (a password they refuse stops the start; the file stays as it was);
2. hashes it (Argon2id, as `saltydb --hash-password` does);
3. writes the configuration file again with `"AdminPasswordHash": "<the hash>"` where
   `"AdminPassword": "<the password>"` stood. Every other byte of the file is kept: the order of
   its members, its spacing and its line ends. The new text is written to a file beside it
   (`<name>.<process id>.new`) with the file's permissions (on Windows its access control list,
   on Linux its mode, and its owner and group where the server's account may give files
   away), which then takes the file's place in one step: a reader sees the old file or the new
   one;
4. logs `Security.AdminPassword was in clear text in the configuration file: the file now holds
   its hash instead` with the database's name. The password is not logged.

From then on the file is as if `AdminPasswordHash` had been given, and the next start leaves it
alone. A file with several databases gets a hash for each clear password; the nodes of a cluster
each hash their own file (the hashes differ, the password they take is the same).

The server does not run on with a password in clear on the disk: where it cannot write the
file again (the file is marked read-only, its folder is not the server's to write, the file is
a read-only or single-file mount of a container), it does not start, and says so. Give such a
deployment `AdminPasswordHash`, a sealed `AdminPassword` or `SALTYDB_ADMIN_PASSWORD`
(`SALTYDB_ADMIN_PASSWORD_FILE`): none of them is rewritten. The password was in the file until
that start: copies of the file made before it (a backup, a deployment tool's history) still hold
it, and the file system does not overwrite the blocks the old file was in, so use a password
that is changed after the first login, as any first password is.

### `Databases[].Sharding`

Cube cell data is split into **shards**, each a group of whole cubes with its own
transaction log and worker threads. See [storage-and-recovery.md](storage-and-recovery.md)
and the [sharding design](design/sharding.md).

| Field | Default | Description |
| --- | --- | --- |
| `Shards` | `0` | Number of shards new cubes are spread over. `0` means one per NUMA node. Changing it later only affects cubes created afterwards: placement is recorded in the log. |
| `Executors` | `"Auto"` | Where shard work runs. `Auto`: on dedicated worker threads pinned to the shard's NUMA node when the machine has more than one node, otherwise on the request thread. `Dedicated`: always on pinned worker threads. `Inline`: always on the request thread. |
| `ThreadsPerShard` | `0` | Worker threads per shard with dedicated executors. `0` means the node's CPUs divided by the shards on that node. |

## `Cluster`

Optional. Spreads every database's cubes over several nodes and keeps every shard and the
catalog in consensus groups (Raft), so the cluster survives node failures. See the
[sharding design](design/sharding.md). Every node gets the same `Nodes` list and its own
`NodeId`; databases are configured identically on every node. Nodes must start with empty
data directories (moving an existing single-node database into a cluster comes later).

**The first start needs every node of the list.** The `CatalogNode` gives each node its number
and founds the cluster once all of them have answered, in whatever order they are started. Until
then every request is answered `503`, and the `CatalogNode`'s event log names the
node it waits for. A node that cannot
be started is taken off the `CatalogNode`'s list first, and added later. After that the `Nodes` list
no longer says who is in the cluster: nodes added or removed (`saltydb.AddNode`,
`saltydb.RemoveNode`) are recorded in the catalog, and each node keeps its number in its data
folders ([storage](storage-and-recovery.md#transaction-log-txlog-first-lsnsdtl)). **A node that was removed**
serves its users no more once it learns so, and the others do nothing for it, whatever their lists
say: stop it at once all the same, empty its data folders, and take it out of the other nodes' lists
at their next restart ([security](security.md#between-the-nodes-of-a-cluster)). A database
configured later is founded with the first start at which every node of the cluster has it. To begin
a database again, empty, take it out of every node's configuration, start each node once without it,
delete its data folders and put it back.

A joining node is started with empty data directories and the existing nodes and itself in its own
`Nodes`, then added from any running node. **A node that lost its data folders** is not one of the
cluster any more, whatever its list says, the `CatalogNode` neither: remove it
(`saltydb.RemoveNode`), start it with all its data folders empty, and add it again
(`saltydb.AddNode`). A majority of the nodes must be up for that, and of the nodes that hold each
shard. With two copies of a shard (`Replicas` 2, or a cluster of two nodes) both are needed for a
majority, so a shard that lost one takes no writes and serves no reads any more, `RemoveNode` and
`AddNode` answer `503` and name it, and in a cluster of two nodes no node can be removed at all: see
[A node is gone for good](#a-node-is-gone-for-good).

Remove a node that lost its folders before any other one: while a node runs without one of its data
folders, or without a database the others have, a change of the nodes that would leave that database
without a majority is refused (`503`), and the answer names the node and the database. The same goes
while a node does not answer: of three nodes one of which is down, or does not start any more, only
that one can be removed.

**A node moves to another address** with all its data folders: stop it, move it, give the new
address in every node's `Nodes` list, restart the nodes one after another, and ask any node to add
it at the new address (`saltydb.AddNode` with the `Id` it has). It keeps its number; the cluster
records the address. That request alone does too, without a change of the lists, where the node
itself is configured at its new address. A node started at a new address asks at the one recorded
first, and does not start where a node of its number answers: its data folder is a copy of one that
runs.

### A node is gone for good

A node may be **down for a while** (it restarts, its machine or its network is being mended): start
it again, and it catches up by itself. Nothing else is to be done, however long it was away. Or it is
**gone for good**: its disk is dead, its folder deleted, the machine lost. What that costs, and what
to do, goes by the copies each shard and the catalog have. (Every node of the cluster has a copy of
the catalog; a shard has `Replicas`.)

| Copies | One node gone | What to do |
| --- | --- | --- |
| three or more | nothing stands still, and nothing is lost | `saltydb.RemoveNode`, through any other node, then `saltydb.AddNode` of a new or emptied one |
| two | the shard stands still (`503`); in a cluster of two nodes everything does. No change that was acknowledged is lost: both copies had it | `saltydb.DeclareNodeLost`, as below |
| one | the shard and its cells are gone | start the node again if that is possible at all; else restore the whole cluster from copies of its data folders ([storage](storage-and-recovery.md#recovery)) |
| three or more, most of them gone at once | the group stands still, and the copy left may lack changes that were acknowledged | as with one |

**Three nodes with three copies are recommended.** They go on without anybody's help when a node
dies. Two copies protect the data, not the service, and going on with one of them takes a decision
only a person can make: no node can tell a node that is gone from one that works and is cut off.

How the case for `DeclareNodeLost` is known: the `503` of a write to such a shard, and that of
`RemoveNode`, name the request, and its preview (step 2) lists every group concerned, through
whichever node it is asked. `saltydb.ClusterStatus` shows a group with no `Leader` whose `Voters` are
two, one of them the node that is gone. Ask a node that has a copy of the group: `Voters` is `null` on
one that has none, and its `Leader` may be one of before. (`Members` is where the catalog places the
group. After a `RemoveNode` that ended in `503` the two differ: the node is no member any more and
is a voter still.)

**Declaring a node lost.** The request goes to any node that is left, from a full administrator
([REST API](rest-api.md)). In this example node b is gone, and node a is asked.

1. **Make sure that node b does not run and will not start.** Switch its machine off or unplug it,
   and stop its service from starting by itself. This is the one thing the server cannot check for
   you. The nodes that are left look for node b for 10 seconds on every address they know and refuse
   where anything answers there, but a node that works and is cut off from all of them looks like one
   that is gone.
2. **Ask what would be done**: `POST /api/v1/saltydb.DeclareNodeLost {"Id": "b", "Preview": true}`.
   It changes nothing. Read `LastHeardSeconds` (a machine that restarts is silent for minutes),
   `NewestChange` (when the newest change in the copies left was made: a date long past says that
   this is an old copy, and not the one to go on with), the groups and the `Warnings`.
3. **Send what `Send` says**: `{"Id": "b", "Number": 2, "Confirm": "b is lost for good"}`. The
   groups go on with the copy that is left. Where that copy may lack the last changes (it was
   written under `SyncMode: Never`, whatever the setting is now, and the node was started again
   since; or a damaged end of its log was cut away) the sentence is a longer one that says so; start
   node b instead if there is any way to.
4. **Empty or destroy the old data folders of node b** before its machine is used again.
5. **Get back to two copies.** With three nodes or more the shards get their second copy on the
   nodes that are left, as part of the request (sent again, where a warning says that a copy was not
   ready). With two nodes there is one copy until a node is added: start node b with empty data
   folders, or another node, and `AddNode` it. Do not stop the node that is left before that.
6. Look at `ClusterStatus`, on each node, until every group with a copy there has a `Leader` (one
   that a majority of the group acknowledges) and its voters: the nodes of `Members`, two for a
   shard with two copies, every node for the catalog.

A request that ends in `503`, or whose answer never came (a proxy or a client gave up), is sent again
as it was, through any node: it passes over what is done. Once the number of node b is barred, which
the answer says, the node can never come back with what it has, and finishing is the only way on.
Where a group cannot go on by then (the node with the copy that is left does not answer, or its copy
stopped with an error), the answer says why, and which node to start or mend before the request is sent
again.
The answer may also say that it is not known whether the number was barred, as the catalog's leader
did not confirm it in time. Take it as barred: do not start node b, and send the request again. Only
"Nothing was changed" leaves node b as it was. A copy that came into doubt after the number was barred
goes on all the same, as there is no better one any more; the answer then says what may be missing.

**Two nodes gone for good.** A second node that does not answer keeps the request from being made.
While the catalog has a majority without the two (three of five nodes left), `RemoveNode` the second
one first: that answers `503` where shards had one of two copies on it, and is recorded all the same.
Then declare the other one lost, and after it the one that was removed. The first of these two
requests is done although the removed node's shards stand still, and its `Warnings` say which and for
which node.

What becomes of changes that were under way: one that was answered with success is there. One that
was answered `503` with "whether it was made is not known" may have been made after all, as after
every change of a leader: read it back before it is sent again. What node b had taken and never
passed on was never acknowledged, and is gone. A cube that was being moved to another shard is on the
one or the other, whole. Where node b was making the move, or led one of the shards, the cube may take
no writes for up to 30 seconds more, as may cubes a transaction over several shards was writing.

Where another program has node b's address by now, the request is refused, as what answers there does
not say who it is. Make the address unreachable from the nodes while the request runs.

**If node b was not gone after all**, only cut off:

- Alone it had done nothing meanwhile: its groups of two copies need the other one, so it took no
  write and gave no cell. (It still signs its users in and shows them the model as it was, by the
  rights they had: also a user disabled since.)
- As soon as it reaches a node of the cluster, or one reaches it, it learns that it was declared
  lost, shuts its consensus groups down and answers every request `503`, also after a restart. Its
  event log says who declared it and when. Stop it, empty all its data folders, start it and add it
  (`AddNode`): it gets a new number.
- **In a cluster of two, never declare each node lost on the other**, and never start the old node
  and follow this procedure on it while the good one is down. Each would go on without the other and
  take changes, and one side's changes are lost in the end. No check can prevent it. The two never
  mix: neither speaks to the other, both log it as an error at once and every 10 minutes while they
  meet, and `Apart` in `ClusterStatus` shows it. Keep one, stop the other, empty its data folders
  and add it again.

### Settings of `Cluster`

| Field | Default | Description |
| --- | --- | --- |
| `NodeId` | required | This node's id (must appear in `Nodes`). |
| `CatalogNode` | required | Node that founds the cluster on its first start, with the numbers and shards of its own `Nodes` list. Every node must name the same one. Afterwards any node can lead the catalog. It founds a database that is configured later too: once it has been removed from the cluster for good, name another node as the `CatalogNode` in every node's configuration, or such a database is never founded. |
| `SecretFile` | none | A file whose first line is the secret, instead of `Secret`: the configuration then does not hold it. Read when the server starts. |
| `Secret` | required (or `SecretFile`) | Shared secret every peer connection proves first: at least 32 characters without `Tls`, 8 with it (`openssl rand -hex 32` makes one). Without `Tls` whoever reaches the port and names a node, or listens on the way, gets a proof to try secrets against on a machine of their own, so make it a random one. The secret itself never travels: each side proves it with an HMAC over fresh random numbers of both and the connecting node's name, the node reached first, so a node sent to the wrong address gives nothing away. A connection gets 5 s for that and nothing more than 64 KiB read; at most 64 connections are in that state at once, which a stranger who reaches the port can fill: admit the nodes only (a firewall). Without `Tls` the messages after it are neither encrypted nor signed (see `Tls` and `AllowUnencrypted`). |
| `Tls` | none (required when a node is on another machine) | TLS between the nodes, both sides showing a certificate: `CertificateFile` (this node's, which names its `NodeId`), `KeyFile`, `CaFile` (the certificate of the authority that signed every node's); relative paths are the configuration file's folder's. A node that connects checks that the certificate it is shown names the node it meant to reach; a node that is reached checks that the certificate names the node the other says it is, so a certificate taken from one node lets nobody be another. A certificate that does not name its node stops the start. Every node of a cluster has `Tls` or none does. A cluster with an address other machines reach (a node's `Address`, or `Listen`, that is not `127.0.0.1`, `::1` or `localhost`) does not start without `Tls` unless `AllowUnencrypted` is set, and a node at such an address is not added to it (`saltydb.AddNode`) nor spoken to (a member the catalog saved at such an address, added while it was allowed, is refused at each connection); a cluster of one machine starts without either. `saltydb --issue-node-certificate <id> [--ca <folder>] [--out <folder>]` makes the authority (once: `ca.pem`, and `ca.key`, which signs and is to be kept to yourself) and a node's `node.pem`, `node.key` and `ca.pem`. Node ids must then be names a certificate can hold (letters, digits, `-`, `_`, `.`). The certificates do not expire in practice (the authority is your own: replace a node's by issuing another). |
| `AllowUnencrypted` | `false` | Lets a cluster with nodes on other machines run without `Tls`: what the nodes send each other (cells, the model, forwarded requests) is then neither encrypted nor signed, for a network only the nodes reach. The server logs a warning at every start. Every node of a cluster has it or none does. |
| `Shards` | number of nodes | Shards per database. Overrides `Databases[].Sharding.Shards`. |
| `Replicas` | `min(3, nodes)` | Copies of every shard. A group of `r` copies tolerates `(r - 1) / 2` failed nodes: use 3 (or 5) to survive failures. With 2 the data survives the loss of either copy, and the service does not: the shard stands still until the node is back, or an administrator declares it lost ([A node is gone for good](#a-node-is-gone-for-good)). |
| `FollowerReads` | `true` | A node's replica of a shard serves reads once it has applied the writes that node has seen committed (reads wait up to 500 ms for it, then go to the leader). `false`: every read goes to the shard's leader. |
| `ElectionTimeoutMs` | `250` | How soon the nodes look for a new leader of a group once its leader has gone silent (at least 150). They wait twice this long, then between one and two times this long more, so that they do not all ask at once: 0.75 to 1 s by default. Leaders send a heartbeat every 100 ms. Raise it where the network or the disks can hold a node up for longer than twice this value, or groups change leaders without need. A leader answers reads only while a majority acknowledged it within 1.2 times this value. |
| `SnapshotAfterLogMb` | `64` | (At least 1.) A group builds a consensus snapshot once its log has grown by this much since the last one, and by at least what was written for that snapshot; the consensus log up to it is then purged. The catalog's snapshot is an image of the catalog; a shard's is a manifest and other names of its run files, so only the runs written since and the recent cells are written for it. Checked every second. |
| `SnapshotEveryEntries` | `0` | Build a consensus snapshot after this many log entries instead, whatever their size. `0`: by the size of the log (`SnapshotAfterLogMb`). |
| `LogEntriesToKeep` | `1000` | Log entries kept behind a snapshot, so briefly lagging replicas catch up from the log instead of a snapshot. |
| `Listen` | this node's `Address` | Address the peer protocol binds to. |
| `Nodes[].Id` | required | Node id. |
| `Nodes[].Address` | required | Peer protocol address (`host:port`). A node is looked for at the address the cluster has recorded, and at the one in this list where it is not reached there. |
| `Nodes[].Shards` | round robin | Shards this node is the first of, and leads at first; the next nodes in `Nodes` order hold the other copies. |

```json
"Cluster": {
  "NodeId": "a", "CatalogNode": "a", "SecretFile": "cluster.secret",
  "Tls": { "CertificateFile": "node.pem", "KeyFile": "node.key", "CaFile": "ca.pem" },
  "Nodes": [ { "Id": "a", "Address": "10.0.0.1:7101" },
             { "Id": "b", "Address": "10.0.0.2:7101" },
             { "Id": "c", "Address": "10.0.0.3:7101" } ]
}
```

A node may name what it fails together with, a rack, a zone or a host of virtual machines:
`{ "Id": "a", "Address": "10.0.0.1:7101", "FailureDomain": "rack-1" }`. The replicas of each
shard are then spread over different failure domains where the cluster allows: a shard takes a
second node of a domain only when every other domain already holds one of its replicas. A node
without a `FailureDomain` counts as a domain of its own. With HTTPS (`Server.Tls`) the session
cookie is marked `Secure`; behind a proxy that speaks HTTPS the proxy has to add the mark.

Behavior:

* Any node serves the REST API. Model changes commit through the catalog group (every node is
  a voter and keeps the full catalog); cell writes commit through the group of the cube's
  shard. Requests reaching a node that does not lead the group are forwarded to the leader.
* MDX runs on the leader of the queried cube's shard; cubes of other shards are read from
  their leaders.
* A node sees its own model changes immediately and changes made through other nodes once
  they replicate, normally within milliseconds.
* When a leader fails, the group elects a new one (after 0.75 to 1 s without its heartbeat by default: see `ElectionTimeoutMs`); requests are
  retried transparently, so clients typically see one slow request. A group without a quorum
  rejects writes after 15 seconds. A shard that gets a new leader while fewer than a majority of
  the cluster's nodes are up takes no writes until a majority is.
* A `503` whose text begins with `Not sent:` is of a request nothing was done of: it can be sent
  again. Any other of a write says that a leader took the change and did not confirm it, so that it
  may have been made, or (of a process run that commits in its middle) that a part of it was made
  before. A process run that does not reach a node it needs ends there and is rolled back
  whole ([processes.md](processes.md#execution-statuses-and-error-logs)).
* A transaction writing cubes of several shards, or mixing model changes and cell writes
  (process runs, atomic batches), commits with two-phase commit
  ([storage-and-recovery.md](storage-and-recovery.md#two-phase-commit-clusters)).
* Replicas that fall too far behind (or new copies) receive a snapshot from the leader: the catalog
  image (dimensions, cube definitions) or a shard's cells.
