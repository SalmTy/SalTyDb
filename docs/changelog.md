# Changelog

What each milestone of SalTyDB brought, in milestone order. What comes next is in the
[roadmap](roadmap.md).

**Milestone 1: core vertical slice**
* Central JSON configuration with multiple isolated databases per server
* Dimensions, alternate hierarchies (shared leaves), weighted consolidations, element
  attributes (numeric/string/alias, including numeric values on consolidations)
* Sparse cubes with type-separated numeric/string cell storage and packed keys
* Consolidation engine with adaptive enumerate/scan strategy and per-cube caching
* Atomic, durable transactions: CRC-framed CBOR transaction log, checkpoints, crash recovery
* NDJSON server event log
* OData v4 REST: Dimensions, Hierarchies, Elements, Edges, ElementAttributes, Cubes,
  `tm1.Update`, `$select`, nested `$expand`, `$top`, `$skip`, `$count`
* REST blackbox test suite with fixed expected outputs, validated against a reference server
* TM1-aligned payloads, context URLs, entity tags and error codes; `$filter`;
  `}ElementAttributes` control cubes; automatic `Leaves` hierarchies

**Milestone 2: batch and async**
* OData JSON `$batch` (with OData 4.01 atomicity groups, `dependsOn`, `$` references),
  `Prefer: respond-async` with `_async('id')`, `$orderby`, `ETag`/`Location` headers,
  hierarchy-less dimensions

**Milestone 3: MDX core**
* MDX parser and evaluator: `WITH MEMBER`/`WITH SET`, `NON EMPTY`, slicers, ~70 functions
  including TM1 set functions, path-aware members, strict hierarchy-qualified names, caret-path
  unique names
* Security filtering after every set materialization (hook in place), short-circuited inner
  sets (`Head(Filter(...))`), per-query cell cache
* `ExecuteMDX` cellsets, `ExecuteMDXSetExpression`, cellset and cube `tm1.UpdateCells`,
  `DisplayInfo` flags, `odata.metadata=none`
* Cross-database `FROM [database].[cube]`, `ESCAPEMDXSTRINGLITERAL` / `ESCAPEMDXLITERAL`
* Blackbox step timing report with MDX totals

**MDX: client corpus**
* A corpus of the MDX a reporting client generates, validated against the reference server (`08_mdx_client.json`, expectations captured
  from TM1)
* Public subsets (static and dynamic) and `TM1SubsetToSet`; cube-qualified tuples
  `[cube].(...)`; attribute shorthands; `Properties(..., TYPED)`; `DIMENSION PROPERTIES`;
  hierarchical `Order`; `DrillupMember`, `LastPeriods`, `ParallelPeriod`,
  `StripCalculatedMembers`, statistics

**Milestone 4: sharding on one machine (S1)**
* Catalog log plus one log per shard, merged recovery on catalog-LSN tags, checkpoints
  covering every shard
* Shard executors with NUMA topology detection and thread pinning (Windows, Linux):
  NUMA-local cell memory through first touch
* Least-loaded placement of new cubes (logged); min-cut placement planner for
  dependency-connected cube groups under shard capacity
* MDX cellsets materialized on the owning shard's executor

**Milestone 5: sharding across machines (S2)**
* `Cluster` configuration, CBOR peer protocol, catalog replication with catch-up
* Routing of model changes, cell writes and atomicity groups; MDX pushdown; remote cell reads
* Blackbox suite verified through a two-node cluster

**Milestone 6: consensus and failover (S3)**
* openraft groups for the catalog and every shard (configurable replicas), state machine on the
  database's own logs, leader routing and transparent failover
* Consensus snapshots and log compaction; lagging replicas catch up from snapshots
* Failover, catch-up and snapshot tests; blackbox suite verified on a consensus cluster

**Milestone 7: rules**
* TM1 rule language with feeder-less evaluation: sparsity analysis instead of feeders,
  consolidations over rule leaves, per-cube caches invalidated by dependent data
* `Rules` property, `tm1.CheckRules`, write protection, `RuleDerived` cellsets
* TM1-validated rules scenario (`09_rules.json`)

**Milestone 8: data spreading**
* TM1 spreading commands (`P`, `S`, `R`, `P%`, `C`, `LR`) on leaf and consolidated cells
  through every write API, validated against TM1

**Milestone 9: public cube views**
* MDX and native views (subsets, suppression, titles), `tm1.Execute`, validated against TM1

**Milestone 10: picklists, dynamic subset members**
* `HasPicklist` / `PicklistValues` from `Picklist` attributes and `}PickList_<cube>`;
  `Subsets('s')/Elements` evaluates dynamic subsets

**Milestone 11: security**
* Users, groups and memberships in TM1 control objects; Basic, OAuth 2.0 / OIDC bearer tokens
  (JWKS) and session cookies; admin bootstrap
* Cube, dimension and element security from security cubes; MDX element filtering (also for
  pushed-down MDX in a cluster); TM1 error codes 63, 65, 144, 149
* Security scenario validated against TM1 and run on a consensus cluster

**Milestone 12: directional spreading and holds**
* Directional spreading over cellset grids (`R`, `S`, `P`, `P%`, `C`, `SL`, `GR` with `<>^|`), `+` / `~`
  modifiers
* Leaf and consolidation holds per user and cube (logged, checkpointed, replicated); cluster-aware
  spreading reads from shard leaders
* Relative spreading: `LS` (equal over populated leaves) and `RP` with reference cells
  (`ReferenceCube@odata.bind`, `ReferenceCell@odata.bind`)
* 286-step scenario validated against TM1, also run on the consensus cluster

**Milestone 13: private views and subsets**
* Per-user private views and subsets (REST, MDX resolution with private-over-public precedence,
  subset names as sets), MDX view PATCH; logged, checkpointed, replicated
* 48-step scenario with two users validated against TM1, also run on the consensus cluster

**Milestone 14: porting tool and real-model validation**
* `saltydb-port`: copies a running TM1 model over REST (users and groups, dimensions, cubes,
  data including stored values inside rule areas, rules, subsets, MDX views)
* Differential comparison against TM1, with TM1 feeder gaps told apart from real differences
* Validated on two migrated models (not part of the repository): every object ports, and the
  generated queries match except a handful of known cases
* Rule engine:
  - TM1 compatibility: `CONSOLIDATECHILDREN`, `Hierarchy:Element` addressing, nested `CONTINUE`,
    `NUMBR`, `.RUX` headers
  - sparsity: conditions, dimension predicates, fixpoints, store index
  - performance: the slowest query of one real model went from 13.5 s to 0.27 s

**Milestone 15: native view axes**
* `$expand` of native view axes (`Columns/Subset`, `Titles/Selected`), axis property paths,
  unnamed view subsets with TM1's identifiers, view list order; validated against TM1
* TM1's execution semantics for views without column or row dimensions and fully suppressed axes
* Queries over 20 million tuples fail like TM1 (code 88) instead of exhausting memory
* `saltydb-port` copies native views; every native view of both real models ports and returns the
  same axes as TM1 (where data was copied)

**Milestone 16: processes**
* Process language (static types, `IF` / `WHILE`, inline `IF`, global variables), about 200
  functions, file / view / subset data sources, parameters, nesting
* Execution as one transaction that reads its own writes (copy-on-write cube copies), with
  TM1's status, exit code, error log and commit/rollback semantics for top-level and called
  processes, deferred dimension changes; cluster commit in steps
* REST: `Processes` CRUD, `tm1.Execute` / `ExecuteWithReturn` / `Compile`, unbound
  `ExecuteProcessWithReturn` / `CompileProcess`, `ErrorLogFiles`
* `saltydb-port` copies processes: every process of two real models that TM1 compiles also
  compiles in SalTyDB
* 244-step scenario captured from the reference server, also run on the consensus cluster

**Milestone 17: chores and process debugging**
* Chores: definition, tasks with parameters, on-demand execution with TM1's task semantics,
  activation and a scheduler (catalog node only on a cluster); ported (inactive) by
  `saltydb-port`; 61-step scenario captured from the reference server
* Process debugging: `tm1.Debug`, stepping (over, in, out), continue, line and data breakpoints
  with hit counts, call stack with variables, idle-session timeout with rollback

**Milestone 18: threads, cancellation and finer locking**
* `Threads` (running requests and chore runs) and `tm1.CancelOperation`; cancellation reaches
  process runs (rolled back, code 174), chores, MDX cell materialization and consolidations
* Transactions no longer hold the database-wide write lock: they lock only the cubes they write,
  commit under a brief exclusive lock and re-apply their operations over concurrent model
  changes; waits are bounded (`LockWaitSeconds`) and cancellable

**Milestone 19: sessions, load tests, consistent queries**
* `Sessions` (by number, with users and threads); session cookie `SalTyDBSessionToken` holding a
  signed JWT
* Load test (writers, consolidating readers over rules, concurrent processes, model churn; single
  node and cluster) with consistency checks and latency reports
* Consistent cellsets under concurrent writes (optimistic, with early stop and a writer-paused
  final run); increments in processes lock before reading (no lost updates)
* Consolidation and rule caches keyed by the structure they depend on (unrelated model changes
  no longer clear them: 42 ms to 2 ms per query in the load test)
* Fixed: a snapshot install could leave a shard checkpoint behind its restarted log

**Milestone 20: cluster throughput**
* Consensus writes: 163/s to about 6,500/s on two nodes. The log keeps recent entries in memory;
  apply used to reopen the log file for every entry, which cost about 5 ms each.
* Queries on a cluster prefetch their grid's cells in batches from the shard's node, and rules
  fetch each remote cell once per query (1.9 s to 0.1 s per query in the load test)
* Fixed: a node could answer a forwarded model change before publishing it (read-your-writes);
  truncating the consensus log failed on Windows

**Milestone 21: snapshot reads**
* Queries read multi-version snapshots (prior values kept while snapshots are open) instead of
  retrying or pausing writers; caches keep a few data versions at once
* Cell-only transactions commit without the database's write lock
* Faster rule evaluation: name lookups without allocation, `DB(..., !Dim, ...)` passes element
  ids through, per-thread dimension lists and snapshot lookups; mimalloc as the allocator
* Mixed load on one node: writes 520/s to 5,200/s, process runs 290/s to 2,500/s, ahead of the
  reference server on every operation (see [testing](testing.md))
* Transactions keep an overlay of their cell writes instead of copying each cube they write: a
  one-cell process run on a 1M-cell cube takes ~8 µs

**Milestone 22: slices**
* A query's grid of consolidations is computed as one slice (each leaf visited once and added
  into every requested cell; rule leaves found and evaluated once)
* Cached slices are brought up to date from the recent changes of each cube (rules: only the
  leaves a changed cell can feed); randomized tests against brute-force sums
* Mixed load: queries 15/s to 31/s on one node and 20/s to 62/s on a cluster, writes 5,200/s to
  9,000/s, process runs 2,500/s to 5,400/s; a rule query after a write 17 ms to 0.45 ms

**Milestone 23: storage for large cubes**
* Cell store: recent writes in a hash map over immutable, shared sorted runs with Bloom
  filters; merges without the cube's lock; region scans narrowed by key ranges
* Checkpoints and consensus images framed and streamed from the runs (no cube copies); loaded a
  frame at a time
* Large-cube test (10M cells): ~26 bytes/cell, small-region slice 450 ms to 16 ms, absent-cell
  reads 1.5 µs to 0.35 µs, checkpoint 1.2 s

**Milestone 24: compact runs, reads first**
* Run keys stored in 128-key blocks of bit-packed differences: 26 to 14 bytes/cell
* Checkpoint loads build runs directly: reopen of 10M cells 7.7 s to 2.2 s
* Reads first (`Server.ReadPriority`): writes take only the cores reads leave, in arrival order;
  mixed-load queries ~20/s to ~130/s on one node, ~50/s to ~72/s on a cluster

**Milestone 25: large cubes without blocking**
* Region scans in parallel parts (up to 4 threads); scans and snapshots of cubes with 1M+ cells
  copy the store (shared runs) and run without the cube's lock; merges on a background worker
* 10M cells: whole-cube slice 1.4 s to 0.37 s; slowest write during cold scans 2.6 s to 15 ms

**Milestone 26: streaming, security and Linux**
* Large responses streamed: collections of 50,000+ entities, single entities with large
  `$expand`ed collections, cellset reads (`GET Cellsets('id')/Cells`, `$expand=Cells`)
* Cross-database MDX and cellset write-back run as the caller's user in the target database
* Data reservations: `CubeDataReservation*` process functions, `DATARESERVATIONMODE`
  (`OFF`, `ALLOWED`, `REQUIRED`, `REQUIREDSHARED`), oracle-validated
* MDX: `DrilldownMemberTop/Bottom`, `DrilldownLevelTop/Bottom`, `ToggleDrillState`,
  `LookupCube`, `.Levels.Count`, `CASE` returning sets in `GENERATE`
* Linux: the workspace builds and passes all tests on Ubuntu 24.04 (WSL 2)
* Two-phase commit on clusters: transactions spanning the catalog and shard groups commit
  atomically; prepared writes survive restarts; shard leaders finish or abort transactions whose
  coordinator stopped
* Packed run values (integers and short decimals at the bits they need): 13.8 to ~7 bytes per
  cell for 10M cells in memory; packed checkpoints: 14.5 to 4.5 bytes per cell on disk, reopen
  2.6 s to 1.6 s; streamed loads, scans following large runs by cursor: at 100M cells, 4 cold
  scans 67 s to 8 s, checkpoint 68 s to 29 s, reopen 24 s to 16 s
* ODBC data sources and `ODBCOpen` / `ODBCOutput` / `ODBCClose` (driver manager loaded at run time;
  oracle-validated on Windows, tested with unixODBC and SQLite on Linux)

**Milestone 27: sandboxes and a dashboard client's REST surface**
* Sandboxes: a layer of changed cells over the live base data (nothing is copied; reads see
  consolidations and rules over both; base changes show through); `!sandbox` and the sandbox
  header; publish (one transaction), discard, merge; shared between users and copied to a user
  (`saltydb.Share`, `saltydb.CopyTo`); persisted and replicated with the catalog. 20K cells
  written into a sandbox in 5 ms and published in 14 ms; a 1M-cell grid through a sandbox in
  200 ms (155 ms without)
* An audit of a reporting client's requests against the reference server (172 captured steps): the compact
  format, `odata.metadata=none` without ids, `$select` paths, `tm1.subList()`,
  `tm1.GetPartition`, `PATCH` of cellset cells and subsets, cells with their members,
  `tm1.SetComponent`, `tm1.SetElement`, `tm1.SaveAs`, cell and feeder traces, process error
  logs by expansion, subsets by `$ref`, asynchronous results as `200`
* Found and fixed on the way: `Descendants(m, n, LEAVES)` returned consolidations at depth
  `n`; a hierarchy's `Cardinality` ignored shared members; the active user showed as inactive
  without sessions; requests naming a sandbox wrote to the base data
* A grid's cell coordinates in one shared buffer instead of a vector per cell: time to the
  first byte of a 1M-cell response 135 ms to 85 ms; whole responses 150 ms to 105-120 ms in
  every format (writing the cells is 20 ms of that, compact or not)
* AVX2 kernels unpack packed keys and values (chosen at run time, same bits as the portable
  loops, `SALTYDB_NO_SIMD=1` turns them off): scans 11 to 23 percent faster
* Found by the first run of the tests in release mode: a replica could answer a cell read
  between logging an applied write and writing its cells, so a read-modify-write on that node
  could lose an update. A replica now counts an entry as applied once its cells are written
* Compact responses and partitions written straight from the cells: 1M cells compact 795 ms
  to 150 ms (half the bytes of the named form); a 250K-cell partition 1.5 s to 21 ms

**Milestone 28: the spec's remaining REST and MDX items**
* `$batch` reads in parallel (consecutive reads over up to 8 threads; responses in order;
  writes are barriers): eight 1M-cell queries 780 ms one by one, 270 ms as one batch
* Session subsets (`tm1.CreateSessionSubset`, `SessionSubsets`): per session, found in MDX
  before private and public subsets, sent along with queries pushed to another node
* User-defined consolidations: `UserDefinedRollup(<set>, "<name>")` makes a consolidation in the
  query from any set or subset
* `Configuration`, `Server`, `ActiveConfiguration`, `StaticConfiguration` (read-only)
* Rule statements indexed by element: single-cell reads through 2,000 statements 4.3 µs to
  0.46 µs
* Release pipeline (`tools/release.ps1`) and version 0.9.0-beta.2

**Milestone 29: services, batch control, sandboxes for processes, long rule files**
* The server as a service: `saltydb --service` runs under the Windows service manager (stops
  in order when told to); the setup wizard registers it (`InstallService`: starts with the
  machine, restarted after a failure) or writes `install-service.cmd` / `uninstall-service.cmd`
  for an administrator; on Linux a systemd unit, installed when run as root; the server stops
  in order on a termination signal
* `$batch`: parallel or serial by choice. `Prefer: saltydb.batch=serial|parallel` for one
  batch, `PATCH ActiveConfiguration {"Batch": {"ParallelReads": n}}` for the running server,
  `Server.BatchParallelReads` in the configuration file
* `TM1Rollup` renamed `UserDefinedRollup` (it is not a TM1 function)
* Processes inside a sandbox (`!sandbox=`, `ServerActiveSandboxSet` / `Get`); single cell
  reads through a sandbox from any node of a cluster
* Idle stores sort their write buffer into a run (a region scan over 20,000 buffered cells
  327 µs, over the run 5 µs); a consolidation asks only the rule statements its region can
  overlap. A cube with 1,100 statements: 2,000 uncached consolidated reads 652 ms to 100 ms

**Milestone 30: performance audit**
* Five sections of the architecture read for performance gaps and against public sources
  ([design/performance-audit.md](design/performance-audit.md)); the findings confirmed and
  cheap to fix are fixed, the rest are listed there
* `$batch` writes large sub-responses as the bytes they were produced as: four 1M-cell
  responses in one batch 2.4 s to 0.23 s
* `Order` keeping the hierarchy over 30,000 members 4.2 s to 0.12 s; `Except` and
  `Intersect` 30,000 by 15,000 about 450 ms to 27 ms
* A process building a dimension of 40,000 elements 14.2 s to 0.15 s (changes applied in one
  step, the model no longer copied per change); cell reads in a long transaction no longer
  walk its staged writes
* First reads of consolidations under 2,000 rule statements 86 µs to 6 µs
* An idle store no longer rewrites its large run for a few cells written since

**Milestone 31: group commit**
* With the default sync mode, a commit writes its record, applies it, releases its locks and
  then waits for the disk; the commits waiting share one sync of the log. 16 writers on one
  cube: 1,210 to 11,157 durable commits per second; one writer unchanged (one sync each)
* The default sync mode is now measured (`durable_writes`); recovery after concurrent
  commits is tested

**Milestone 32: calculated members in blocks**
* A grid with calculated members on one axis that are formulas over cells (arithmetic,
  comparisons, `IIF`, members and tuples named in the query) is read in blocks, the cells
  the formulas read with it: 2,000 rows by 23 columns, three of them calculated, 3.9 s to
  32 ms on first read
* Large zero-suppressed crossjoins find their candidates from the cells the formulas read:
  4M row tuples with one calculated column 46 s to 0.15 s
* Every shape is checked against the cell-by-cell interpreter
  (`calculated_members_in_blocks_equal_the_interpreter`)

**Milestone 33: a cluster in containers**
* `Dockerfile` (the server as a Linux image) and `tools/docker/compose.yaml` (three nodes);
  `tools/docker/cluster-test.mjs` kills nodes, takes the leading node off the network, makes
  it drop every packet, adds delay and loss, stops nodes in order, and checks after each that
  all nodes agree
* Found and fixed: a request forwarded to a leader that went silent waited for the peer read
  timeout (over 60 s observed). Connections between nodes now notice a silent peer in about
  three seconds; failed nodes are left alone for a second instead of tried by every request
* `POST saltydb.ClusterStatus`: the nodes, and who leads the catalog and each shard
* The termination signal stops the server in order on Linux (checked in a container)

**Milestone 34: the cluster under random faults**
* `tools/docker/cluster-chaos.mjs`: clients write, increment and read through every node
  while nodes are killed, frozen, cut off (also from their peers only) and restarted at
  random; acknowledged writes must survive, increments count once, reads must not come from
  the past, nothing may hang, and all nodes must agree afterwards
* Found and fixed: a leader cut off from its peers answered reads from the past (leaders now
  read under a lease); a cube owned by a process on a node that died stayed owned for 300 s
  (the lease is 15 s, renewed while the transaction lives); requests forwarded to a frozen
  leader waited until it thawed (given up when another leader is known); a change sent to a
  leader that failed was sent again to the next (now reported as not confirmed)
* Cluster errors are `503` with the reason
* `Threads` says what a request waits for (`State` `Wait`, `WaitTime`, `Info`); the test
  scripts start the Docker daemon and the cluster themselves (`tools/docker/daemon.mjs`)

**Milestone 35: the wizard for several databases, sharding plans, releases per target**
* The setup wizard asks for the *TM1 server to migrate from* in so many words, reads passwords
  without showing them and never prints one it was given; a source that cannot be reached or
  refuses the user is explained (host, port, TLS, service root, credentials) and asked for
  again, before anything is installed
* Several databases in one installation, each migrated from a TM1 server of its own; run on
  an existing installation, the wizard adds databases to it (configuration kept as `.bak`,
  the server restarted, a cluster's other configurations updated)
* Sharding from the hardware (`saltydb_port::sharding`, `saltydb-port --plan-sharding`, and
  in the wizard): shards per socket, three copies on three or more machines, a memory check
  against the source's size, one configuration per machine of a cluster
* `tools\release.ps1` builds every target of `tools\release-targets.psd1`: Windows x64
  natively, Linux x64 in a container; each archive is verified and gets its checksum

**Milestone 36: failover time**
* A new leader 1.6 s after a leader is killed (median of 24 kills in containers, the kill
  included; 0.9 to 2.3 s), from 3.5 s (1.4 to 4.2 s): election timeouts of 250 to 500 ms
  (`Cluster.ElectionTimeoutMs`), the read lease following them
* A node that comes back no longer unseats the healthy leaders: nodes that failed to reach
  it probe it with a short timeout instead of skipping it, and replication to it is retried
  every 150 ms; it is caught up 0.4 s after its start
* `saltydb.ClusterStatus` shows each group's term, last log entry and last applied entry on
  the node asked

**Milestone 37: second pass over the performance audit**
* Eight of the open findings measured and fixed (see
  [the audit](design/performance-audit.md)): called processes compiled once per run (26 to
  6.5 µs per call); a process holds 202 bytes per cell it writes, from 587 (consecutive
  writes join one operation; a transaction of cell writes keeps no second form of them);
  level numbers of a hierarchy kept between queries (42 to 0.06 ms per query over 1M
  elements); snapshots of large cubes share the string cells and the write buffer (24 to
  0.016 ms per query); scans follow newer runs block by block, without a branch (144 to 35 ns
  per cell over seven runs); a byte budget for stored cellsets (`Server.CellsetMemoryMb`);
  the logs synced on time while a checkpoint is written; consensus snapshots by the size of
  the log (`Cluster.SnapshotAfterLogMb`) instead of every 10,000 entries

**Milestone 38: every finding of the performance audit taken up**
* Each open finding measured, then fixed or left with its measurement
  ([the audit](design/performance-audit.md)). Processes: numbers to text and string handling
  in the interpreter (`CellPutN` 3.5 to 1.6 µs, `CellGetN` 2.6 to 0.95 µs per loop); text
  and view sources read record by record (a 28 MB file: 118 MB held to none, 2.2 to 0.83 s)
* Queries: members named in per-tuple expressions looked up once (`TopCount` over 30,000
  tuples 58 to 22 ms); long axes rendered directly (200,000 rows 1.78 to 0.73 s to the first
  byte); grids with calculated members the block path does not take split into a block and
  the calculated cells (57 to 24 ms); `Server.CompressResponses`
* Rules: the parallel scan for cubes of more than four dimensions (250 to 124 ms); non-zero
  sets kept for two versions (744 to 5 MB under a stream of writes); maintained values that
  follow writes to the cubes their rules read (20 to 0.4 ms per read); one computation for
  concurrent requests (0.85 to 0.15 s for eight readers); no second evaluation per grid cell
* Storage and logs: deletes by region (twenty elements of a 1.9M-cell cube 4.4 s to 39 ms);
  keys packed without room to grow where they only fit so; cell writes logged as pairs (34
  to 13 bytes); a byte bound for the consensus log's tail
* Found: a cluster commits one write per sync (130 to 300 commits/s in containers against
  11,000 on one node); a flusher for the consensus log cannot change that under the
  consensus library and was taken out. Solved in milestone 39 by sharing log entries
* Seen once in five runs of the in-process cluster tests and not again in twelve under load:
  `nodes_join_and_leave` got a 404 for a cube from a write sent right after the cube was
  made. Not explained

**Milestone 39: cluster write throughput, and the rest of the audit**
* The cell writes waiting for a shard group share one entry of its log, each applied or
  rejected by itself; a write no longer holds a place among its node's running writes while
  it waits. Three nodes in containers: 2,830 commits/s with 64 writers (from 309), 1,134
  with 16 (from 290); one node through REST: 19,700 with 64 clients
* Filters sized to their keys (2.75 bytes per cell from 4.1); view sources take their cells in
  one pass (1.4 to 0.79 s per million)
* The container harness starts from empty data when it rebuilds the image
* A process holds 86 bytes per cell it writes (202 before, 587 at the start of the audit):
  plain writes are kept only as the cells written and logged from them at commit
* Transactions of 8M cell writes or more log their cells in a file beside the log (a record
  holds 1 GB); a query's cells are made and kept by column (21 bytes for a numeric cell of three
  dimensions, from 112)
* A dimension that outgrows its bits has the runs written again as they stand (0.39 s for
  5.1M cells from 1.02 s, without the boxed copy of the store); a cube move reads the cube
  in one scan (a scan per page of 100,000 cells before)
* A transaction's cells are packed (keys and values in blocks, a table of positions): a
  process holds 51 bytes per cell it writes (86) and writes 10% faster; a cube a transaction
  only increments holds a sum per cell (78 bytes from 110, and no more for further increments
  of the same cells)
* Short writes are admitted beside long ones (a load no longer holds cell writes behind it
  when reads take every core); a process run through `tm1.Execute` is admitted as a write
* Copies of a hierarchy share its members and child lists: one element added to a dimension
  of 200,000 takes 0.36 ms in the engine (2.4)
* A process writes a cell in 710 ns and reads one in 790 (1,563 and 977, in a loop that
  builds the cell's two names): single cells go straight to the transaction's cells
* A grid of leaf cells of a cube with rules is read by the kernels: 100,000 cells in 14 to
  19 ms (43 stored, 55 calculated); a sparse grid of a cube without rules on several
  threads, 12 ms (22)
* 1M cells with their formatted values answer in 143 ms (280): plain formats are written in
  whole-number arithmetic, and a large grid's cells are made on several threads (57 ms to the
  first byte from 91)
* A view source holds 16 bytes per stored cell while its process runs (117)
* Long lists through REST are written straight to the response: 200,000 element names in
  0.085 s (0.66), 200,000 edges in 0.03 s (0.18), a set of 200,000 members in 0.20 s (0.60), 200,000 rows with a cellset's
  cells in 0.24 s (0.65; 0.52 s from 1.89 with all properties); filters and orders over
  elements 0.08 s (0.34); the first page of a large hierarchy 0.8 ms (6)
* A command too large for one entry of the consensus log goes as several (512 KB each) and
  is applied as one: a transaction of 900,000 cells commits on three nodes, where it never
  reached a quorum (an entry is replicated within a heartbeat or not at all)
* A shard's consensus snapshot is a manifest and other names of its run files: building one
  writes the runs made since the last and the recent cells, not the shard; a replica that
  receives one maps the files as its runs
* A cube whose dimension has used three quarters of the room its keys have for it gets wider
  keys from a background job: 1.9 ms under the cube's lock for 5.1M cells, where a write that
  overflowed the field held it for 0.39 s
* A grid of rule totals read again after a write is found as the slice it was summed as
  before its cells are looked at: 40,000 totals in 9 to 10 ms after one cell was written
  (25 to 27)
* A balance rolled forward over 1,000 periods reads in 0.46 s the first time (0.78): a
  rule's dimension predicates are worked out per element, not per cell
* A replica writes a snapshot it receives once (each part straight to its run file); a
  command in pieces is cut and put together without a second copy
* A grid of totals no rule touches, in a cube with rules: 10.3 ms for 40,000 after a write (13)
* A result cell is 80 bytes (104): a million-cell grid in 54.9 ms (61.1); string cells are
  held to 65,535 bytes
* The release pipeline tags the release and pushes the branch and the tag
* A query's sets are shared by everything that refers to them: 1,000 cells counting a set of
  20,000 tuples in 7 ms (358)
* Sets written out inside conditions and calculated members are kept when they cannot
  change within the query: a filter whose condition reads one, 14.6 ms (7.9 s)
* Releases and images are built profile-guided: 16% faster on the training workloads, a
  sixth smaller; the tests run the training workloads, and the cluster tests the guided image
* MDX shapes from the audit: `Generate` over 30,000 tuples in 31 ms (50.6 s), the previous
  member at 5,000 cells in 22 ms (2.9 s), the difference of two sets and `DistinctCount` by
  lookup, a query's cubes found without printing it, `Rank` over a set of the query
* Migrations read cubes' stored cells from the TM1 server's cube files (`--cube-files`, the
  wizard's question): 3.2 million cells in 26 s with the port holding 119 MB, where through REST
  it had not finished after 9 minutes and held 13 GB. Elements renamed since a cube was saved are
  found through the dimension file's renames, then by name, then by alias. Through REST, cells
  are read a slice at a time; `UpdateCells` takes a cell by its element names (`Tuple`)
* A rule whose candidate cells widen past 33M (another cube read by a few of the reading cube's
  dimensions) is no longer listed whole: a query on such a cube asked for 1 TB at once and the
  server aborted
* Ports send cells to SalTyDB as a binary bulk load (`saltydb.LoadCells`): the test model's
  4.95 million cells in 4 s (34 s as JSON), the whole port in 8 s
* Ports from cube files read several cubes at once and write each cube's batches by several
  requests (`--parallel-cubes`, `--writers-per-cube`); attribute values come from the attribute
  cube files; SalTyDB sorts a large batch of numbers into a run and encodes its log record before
  taking the cube's lock, and skips the change log past its size. Dimensions are read several at
  once, a dimension too large for one request is created in parts (`saltydb.AddElements`), and a
  source at `localhost` is reached over IPv4 first (200 ms a connection otherwise). The whole
  test-model port in 1.8 s (8 s before); SalTyDB takes in 4 million cells a second per cube, 6.7
  million over six; a dimension of a million elements ports in 9 s
* What the test model's migration still lacked on the server: `Engine.AllowSeparateNandCRules`
  (statements for other kinds of cells passed over, as the source's setting of that name has it;
  the wizard copies it), `ConsolidatedAvg` and the others over the rules' own cube (`''`), the
  rule date functions (`DAYNO`, `DATE`, `DATES`, `DAY`, `MONTH`, `YEAR`, `TIMST`), and in
  processes `CellPutProportionalSpread`, `HierarchySortOrder`, the exit codes written as calls and
  a view source's `NValue`, `SValue`, `Value_Is_String`. Ports from cube files read control
  dimensions (`}Groups`) for cubes that use them, the REST path loads cells in bulk, and text a
  legacy server sends in its code page is read. Every step of the test model now ports, and its
  comparison differs only where the source's feeders leave cells out
* Cold reads of rules over other cubes' totals, on the ported test model: one KPI cell in 3.3 s
  (50 s; the source takes 4.4 s), the KPI totals in 11.4 s (105 s; source 11.6 s), by year in
  11.9 s (53 s). Scans pinned below the positions a cube's keys sort by come from one scan of
  their shape once they repeat; a dimension predicate tying one position to others
  (`ATTRS('Cost Center', !Cost Center, 'Entity') @= !Entity`) narrows the candidate cells as
  they are listed, an equality by looking its element up; an intersection whose most selective
  part is large intersects it with the next; a source with more positions than its arguments
  tie is mapped without its repeats; region scans of a few hundred cells run on one thread
* A performance baseline per machine (`tools/perf/run.mjs`): the measurement tests and queries
  on a local model are run and their figures compared with the last accepted run; more work
  counted by the rule engine fails it, slower times and rates fail it on request
* What the baseline's first comparison found the cold KPI work had cost elsewhere, given back:
  products of measures over the same cells listed both (a rule consolidation over 1M cells
  100 to 129 ms, now 93 ms), rates every cell has were spread and intersected (130 to 330 ms,
  now 137 ms), an allocation's totals were spread over every entity to be intersected (190 to
  283 ms, now 166 ms), a chain of cubes made a set of every key per cube (233 to 404 ms, now
  241 ms), a roll-forward 375 to 597 ms (now 382 ms). The 72 queries of the ported test model
  take 61 s (83 s). Idle stores with a large oldest run are keyed in hierarchy order again (an
  idle merge leaves such a run apart, and a relayout took one run only)
* The ported test model's sales queries as fast as the source: the totals in 0.7 s over HTTP
  (7.2 s; the source takes 1 s to 2.3 s). The server installed the cluster router on a database
  on its own, so rules over other cubes were evaluated one leaf at a time (9.6M evaluations);
  kernels now also take `STET`, a text comparison of one dimension's elements, and an `IF`
  choosing a `DB` argument. The 72 queries take 44 s (61 s)
* A replica catches up from a snapshot at the first try (a piece of a snapshot had the
  consensus library's 200 ms to be acknowledged, the last one including its installation: the
  transfer started over until an install happened to be fast enough)
* The ported test model's payroll and depreciation queries in 0.1 to 0.6 s (0.9 to 5.2 s), its
  KPI totals in 5.1 s (7.9 s; the source 5.1 s cold): kernels take `CONTINUE`, the statements
  of a total a rule reads, names put together from elements as `DB` arguments, and leave text
  over several dimensions and text cells to the general evaluation one sub-expression at a
  time; what a kernel worked out is kept for the next over the same snapshot (a depreciation
  schedule by year 3 s to 0.4 s); a full cache of candidate sets drops its small sets, not the
  sets of a million cells. The 72 queries take 27 s (44 s; the source 22 s cold)
* The ported test model's 72 queries in 13 s over HTTP (27 s; the source 22 s cold), its KPI
  totals in 1.5 s (5.1 s; the source 5.0 s cold) and its KPI and sales breakdowns in 0.8 to
  1.2 s (1.8 to 3.5 s): the candidates of a region inside one already listed are taken from
  that set (each year of a total listed its sources again); a condition over dimension
  elements is asked before the cells a `DB` under it reads are listed (a year that is not
  the forecast's listed 300,000 actual cells to find none passes); the large totals of
  another cube that the leaves of a consolidation read are read together in one pass (a
  ledger read 1,500 monthly sales totals one at a time: 3.2 s, now 0.5 s); kernels evaluate
  consolidations from 256 leaves (4,096)
* Conditions over dimension elements are taken apart and their parts worked out once per
  element combination, in candidate lists, closed forms and kernels (whether an employee is
  active in a month put the month's last day together from text and read it as a date for
  each of 150,000 employee months: 84 dates). The ported test model's payroll totals in
  0.26 s in process (0.96 s), its KPI totals in 1.4 s (2.3 s), its 72 queries in 12 s (20 s)
* What kernels work out is kept from all their threads (those of large blocks kept nothing:
  they have no snapshot of their own) in one map per cube, and an empty source leads to no
  cells where the region leaves a position open. The ported test model's depreciation
  queries in 1 to 4 ms (0.3 to 0.4 s; the version compared has no capex, and every line's
  every month was evaluated to zero), a depreciation schedule by year after its total in
  27 ms (0.46 s; the source 50 ms), its sales queries in 0.2 to 0.4 s (1.1 s), its 72
  queries in 4.6 s in process (12.3 s)
* A statement's candidates are kept by statement and the part of its area, and conditions
  over elements are asked in one buffer: the ported test model's payroll queries by year and
  half year in 67 and 47 ms in process (116 and 170 ms), its first totals query in 0.32 s
  (0.38 s); its six queries 0.23 s over HTTP (0.47 s; the source 0.28 s), and the 72 queries
  3.9 s (4.3 s; the source 22 s cold)
* Answers that differed from the reference server, each checked by hand: level order on
  uneven hierarchies, elements under two parents, missing members in tuples, Lag and Lead
  past a level's ends, totals of cancelling amounts (compensated summation), percent-encoded
  element paths; `NON EMPTY` on cubes whose rules give text or totals of other measures finds
  its candidates from the cells (8.4M sales tuples: 10.3 to 0.55 s, peak memory 4.4 to
  0.95 GB). The comparison reads memory: SalTyDB ends a run at 1.7 GB private against 2.4
  for the reference server
* Ports bring the leaves outside the default hierarchies with their cells, string cells and
  attribute values at the consolidations of alternate hierarchies (both were left out), subsets of
  `Leaves`, and the order of `Leaves`; the comparison queries the alternate hierarchies too
* Rules over alternate hierarchies, as on the reference server: `'Dim':'Hierarchy':'Element'`, the
  consolidations of other hierarchies by name, references met with the totals of another
  hierarchy, the `Element...` functions, and `!Dim` in the `Consolidated...` functions
* Ports through the REST API read a cube's cells 50,000 at a time, leave out what its rules
  always calculate, and hold two million cells of rule areas at most (a ledger translated into
  three currencies by rules took more than 10 GB for one slice)
* Clusters: a cube moved to another shard could stay empty on a replica that was slow to apply
  the move (its copy was deleted once every replica had the record, not once each had applied
  it); a request that names something made through another node a moment before is no longer
  answered `404`; a rebalance is planned from where the cubes are now
* Attribute cubes take rules, as on the reference server, aliases included; their rules and views
  are kept in checkpoints (views were lost with the first one) and ported by the migration tool
* Wrong totals fixed: of a leaf statement that reads an attribute of a fixed element as a cell
  (`DB('}ElementAttributes_Rates', 'Base', 'Rate')` added up to 0), and of one that reads
  `Consolidated...` figures (the total was not worked out again after a write)
* `DELETE Subsets('s')/Elements('e')` deleted the element from its dimension, with its cells: it
  takes it out of the subset now, as on the reference server, and so does `.../Elements('e')/$ref`
  (`Elements/$ref`: all of them)
* `PATCH` of native views and of one cellset cell (`Cells(n)`); a view posted under a taken name is
  `409`; cellset `PATCH` errors have the reference server's codes (90, 143, 148)
* A server could hang under load: the thread that measures the caches waited, holding a cube's
  slice cache, for a slice being worked out by a query that waited for that cache; every request
  then waited behind them (seen in about one run in 13 of the load test on two cores). A wait
  for one of the engine's locks, the database's gate or a shard's worker shows among the
  server's threads now
* MDX as on the reference server: `IsSibling` of a member with itself is true, `ParallelPeriod` past either end of
  its level is the member itself, member ordinals count members under each of their parents; errors for a range
  over two levels, a level the hierarchy does not have, `StrToMember` of no member, a set given as a count,
  `Except`/`Intersect` of two hierarchies, calculated members whose names are taken, and a query of white space
* REST error codes as on the reference server: a cube of one dimension (14) or of one dimension
  twice (11), an element without a name (248), an alias another element has (285), an edge to
  what is not an element of a dimension posted (400)
* A cube move that failed before the catalog switched the cube over (no shard leader for a
  moment, under load) left its staging cube, a copy of every cell, until the cube was moved
  again: it is taken away now
* REST as on the reference server: `tm1.Update` without cells or tuples, or naming a dimension
  of another cube, is code 500; an element named without its hierarchy 404; a subset or process
  name with a quote or slash 54; a subset a view uses is not deleted (75); a parameter the
  process does not have is passed over; `!sandbox=` naming none is 400 (248)
* OData requests the reference server refuses are refused: a system query option it does not
  have or written in another case (`$bogus`, `$SELECT`), a collection named in another case
  (`dimensions`), a double or trailing slash, `DELETE` of a collection and `GET` of an action
  (400, not 405), and an `Accept` naming only content the service does not give (`text/csv`)
* Clusters: a sandbox read on a node a moment after a base write made through it could show the
  value before the write (the sandbox's overlay was made over this node's copy before it had
  taken the write in); the copies a sandbox lies over now catch up first
* A `$select` of a property the entity does not have is 400 (dimensions, hierarchies, elements,
  edges, attributes, subsets, cubes); an empty `$filter` is passed over
* A hierarchy's `Members` lists a member under each of its parents, as the reference server
  does (one met again under another parent named `[parent^member]`, its `Parent` that one)
* Rules as on the reference server: a `Consolidated...` function whose elements are all leaves is
  empty; `DB` with too few elements compiles and reads as empty, and elements past the cube's
  last dimension are passed over
* An edge selected without its whole key (`ParentName` and `ComponentName`) carries its
  `@odata.id`, as on the reference server
* `GET .../Elements('e')/$ref` (and of a subset, hierarchy, dimension or cube) gives the entity's
  id; `$expand=Components/$count` gives the number alone
* A member's `Level` is that of the place it is first met walking its hierarchy from the roots
  (not its shortest path from a root), and members can be filtered by `Level/Number`
* `Leaves` is listed among a dimension's hierarchies where it was made (with the first
  alternate), not moved last; a selected attribute a member's dimension does not have is left
  out of its `Attributes` (one it has but without a value is null)
* The context of a member's `Children` names the hierarchy's `Members`; a subset's `Elements`
  carry the subset's entity tag
* Fixed-width data sources read as the reference server reads them: the bytes between two
  fields that no variable has are a column of their own, which a variable's position counts
* A `$batch` request inside a `$batch` is run (one level down at most), as on the reference
  server: its answer there is its status alone
* A change of a user's password closes the user's other sessions (the one that changed it goes
  on)
* Cluster: a piece of a large command lost from one replica's disk stops that replica's group
  with a storage error instead of being refused there alone (the others applied the command);
  the pieces' new files and directories are synced
* On Windows, checkpoint, run, key-filter and consensus snapshot files are renamed again for a
  second while another program (a virus scanner, a backup agent) holds them
* A rule with a long ladder of nested `IF` calls no longer runs off the stack (the evaluators
  checked the stack at operators only); unoptimized builds keep more stack in reserve
* Rule kernels call numeric functions (`MAX`, `ROUND`, `ABS`, ...) found when the rules are
  compiled, not by name for every cell
* `NON EMPTY` over a large crossjoin no longer lists every string cell of the cube (none of a
  cube without text, otherwise those at the members asked for) and reuses its buffers per cell
* A crossjoin makes one allocation per tuple instead of two; a union without `ALL` no longer
  copies each tuple; key-set filters and differences are sized once instead of grown
* The leaf expansion of a leaf element is no longer allocated per coordinate asked about
* A grid of totals in a cube with rules takes the cache of rule totals once per batch of cells
  instead of once per total, and no longer allocates a key per total to ask what covers it
* A batch of cell writes looks up the cube's rules once instead of once per cell
* Rules outside the kernels compare strings and read function arguments without copying them
* **Removed:** localized attributes. An attribute has one value: `Accept-Language` is passed
  over, `AttrSL`/`AttrNL`/`ElementAttrSL`/`ElementAttrNL` give the attribute's own value, and
  `AttrPutS`/`AttrPutN` with a language is a minor error that writes nothing. A deliberate
  deviation, to keep the database simple
* **Removed:** `Engine.AllowSeparateNandCRules`. Rules always select their statement as with
  the setting on (a statement for another kind of cell is passed over and the next tried): a
  deliberate deviation from the reference server's default. A configuration file that still has
  the setting is refused as having an unknown one: take the line out. The port's check points
  out a source that has it off
* The cells of a write are one binary frame in the log, in the files of a large transaction and
  between nodes, in place of a CBOR list of pairs: about a quarter smaller, written in half the
  time and read back in under a third of it (a million cells: 23 ms and 98 ms against 46 ms and
  366 ms). Records written before are read as they are. **A version from before this change does
  not read what this one writes:** upgrade the nodes of a cluster together, and do not go back to
  an older version on the same data directory
* `$metadata` and the service document are made from one schema of the service (`schema.rs`),
  which the server expands navigation properties from as well: 19 entity sets, 6 singletons and
  33 entity types (2 sets and 16 types before). A test reads live entities and fails on a
  property the schema does not declare. Of the operations, the nine declared before are there;
  the others are still to be listed
* `GET Cellsets` lists the ids of the cellsets the user holds (it was not found)
* The audit log holds every start of the server (with its version) and every change of the
  configuration over REST (who, the value before and after)
* A package carries its software bill of materials, `sbom.cdx.json` (CycloneDX 1.5): the crates
  its programs are built from for its target, with versions, licenses and checksums
* `POST saltydb.AccessReview`: every user with its groups, administrator roles and rights on
  each cube, dimension, process and chore, for a periodic review of access
* A list of sandboxes no longer copies every changed cell of each to count them; the memo of
  cells rules read from other cubes keeps no text over 256 bytes
* A cell read by itself checks the cube's dimensions by place and pointer, not by a lookup by
  name per dimension; a REST cell update and a spread no longer list the cube's dimensions anew
* A cube's rules are found on a cell read without folding the cube's name (cells read one by
  one: about a quarter faster with the dimension check above)
* Over HTTPS every answer carries `Strict-Transport-Security: max-age=31536000`
* The operations of every log record are encoded before the log is taken, a small cell write's
  before the cubes' locks as well (concurrent writers waited on one another's encoding)
* The order of a dimension's elements that large cubes key their cells by is held once for all
  the cubes of the dimension, not once per cube (8 bytes an element per cube before: a
  dimension of 2M elements in 40 cubes, 640 MB)
* `TransactionLogEntries` with `$orderby` and `$top` keeps only the entries that can be on the page
  while the logs are read (every match was held, up to a million)
* The leaf values a rule slice keeps to be brought up to date are held by packed coordinates
  (a boxed key each before: about 70 bytes a leaf, up to a million a slice)
* What the rule caches keep about a cube deleted from a running database is let go (it stayed
  until other sets pushed it out)
* A large dimension holds over 40% less per element: a leaf's name is keyed once for the
  dimension and all its hierarchies, an element's parent is in a table by element, and membership
  of a hierarchy is a bit an element (531 to 305 bytes an element for 200,000 leaves in two
  hierarchies)
* A single total of a rule cube whose leaves each count once makes no weight tables and takes no
  leaf's key apart to weigh it (a total of a million leaves in six dimensions: 120 ms to 104)
* `NON EMPTY` over a crossjoin far larger than the cube finds each cell's tuples through a table
  by element (two searches a set for every cell before): 6 to 11% faster on such queries
* A rule that reads another cube with rules of its own through `DB`, for cells the general
  evaluation works out (text cells, computed cube names), works out what that cube's cells are
  remembered under once an evaluation, not once a read: 100,000 such text cells, 63 to 50 ms
* A grid showing picklists finds where they come from once, and makes a list given as a dimension
  or a subset once (a dynamic subset's query ran for every cell having it): about ten times faster
  on such a grid
* **Checkpoint and snapshot format 8: a database written by an earlier version does not open, and
  the nodes of a cluster are upgraded together.** The model goes into an image a piece at a time
  (a dimension as pieces of at most 65,536 elements, members, edges or attribute values) instead
  of as one copy of all of it in one frame of at most 4 GB: a checkpoint of a dimension of 300,000
  elements with a text attribute holds 16 MB while it is written (96 MB before), and opening the
  database from it 13 MB over the model (58 MB before)
* Process functions of SalTyDB's own ([processes.md](processes.md#extensions)): `CubeSliceCopy`
  moves a slice of a cube onto other elements in the engine, a lot of 100,000 cells at a time, each
  committed by itself (what an export to a file and a second process reading it back do on TM1);
  `ProcessCommit` commits what a run has changed so far; `AsyncExecuteProcess` starts a process
  beside the run and `JoinAsyncExecuteProcess` waits for several of them, for a number of seconds
  at most if one is given; arrays of numbers and of texts (`ArrayCreateN`, `ArrayPushS`, ...)
* The process functions above, guarded against hanging a server: a run that waits with
  `JoinAsyncExecuteProcess` for a process that itself waits for a cube or a `Synchronized` lock
  the run holds is refused at once (it aborts, naming the process) instead of both waiting;
  `Synchronized` locks stay held through `ProcessCommit` and through the lots of `CubeSliceCopy`
  without a gap; a run that committed in its middle reads the model as committed, and its
  temporary views and subsets are removed however it ends
* A slice of 130,000 cells rolled forward by a process: 1.5 µs a cell read and written one by one,
  0.31 µs with `CubeSliceCopy` (`slice_rollforward_in_a_process`); a total read after every write
  costs about 80 µs each time, the cube's totals being worked out anew after each write
* A process that writes a cell and reads a total of the same cube, over and over, has the total
  brought up to date from the cells written instead of summed from its leaves every time
  (2,000 writes each followed by a read of a total over 130,000 leaves: 80 µs each before,
  2.3 µs now); the totals are the same to the bit
* Spreading into a total lists the stored leaves beneath it from the total's region of the cube
  instead of visiting every stored cell (a proportional spread over 1,000 leaves in a cube of
  2.4 million cells: 78 ms before, 0.8 ms now), lists a held total's leaves once a spread, and
  shares out in one order whatever way the cells were written
* A process reading a view with zeros and calculations skipped takes the numbers of the view's
  region only (one period of 24 in a cube of 2.4 million cells: 195 ms before, 34 ms now)
* Totals of a cube with rules that are split into parts, read from stored cells alone or given
  by a closed form are kept in the rule cache a batch per lock, not a lock per total; a block of
  attribute-cube cells is read straight from the attribute store (not timed yet)
* A zero-suppressed query of a cube without rules takes each stored cell of its region to its
  tuples as the scan meets it, without first listing every non-zero key (4 bytes a dimension per
  cell); the time is the same
* Totals of a small part of a large cube without rules, read together, share their work: leaf
  cells under several of them are read once (by one scan of the stretch they span where that is
  cheaper than lookups, then added in the order of the lookups), and totals that each scanned
  their own stretch are summed by one scan. Each total is the same to the bit as read alone.
  440 cells of days and groups of days in a cube of 2.4 million: 20 → 6.4 ms; 8 totals of
  25,000 cells each: 8.0 → 2.5 ms
* A rule that reads a total of a cube without rules at every leaf (`DB('Lookup', 'All', !Item)`):
  the total is summed once for a block of leaves, not once by every worker of the block, and
  where its cells lie together in the store they are read by one scan. A 20 x 20 grid of totals
  over 571,000 such leaves: 1.65 s → 0.33 s (2.2 s → 0.40 s where the cells lie apart). Reading
  a leaf of the lookup cube in the same place takes 0.05 s: the gap is open
* A product of two parts neither of which lists few cells (units times a lookup total by item)
  lists its candidate cells from the part that surely makes fewer, and does not list the other
  to narrow them when that would make more keys than there are to narrow: what a listing under
  the cap would make is counted, not made. The grid above: 0.33 s → 0.13 s (0.40 → 0.22 s where
  the lookup cells lie apart); the leaf read takes 0.05 s
* `NonEmpty` and `NonEmptyCrossJoin` over leaf members of a cube without rules take the tuples
  the stored cells give as they are: each is one stored cell that holds a value, so none is read
  again as a cell to be tested. 885,000 tuples of customers by products: 0.82 → 0.27 s, what the
  same set takes on a `NON EMPTY` axis
* A filter, a median, a standard deviation or a variance over a set of the query, inside a
  member, is worked out once per context outside the set's hierarchies, as sums and ordered sets
  already were, not once per cell. 100 cells each counting a filter of a set of 20,000:
  0.78 s → 0.02 s; each its median: 0.33 s → a single one
* An item of an ordered or top-count set of the query (`ORDER(set, ...).Item(0)`), taken at
  every cell of a member, copies as much of the kept result as the item asked for needs, not the
  whole of it. 1,000 cells each the first of a set of 20,000 in reverse order: 173 → 18 ms
* An item at a place written out (`set.Item(0)`) stops more of the functions it is taken from
  where the item is reached: `Filter` reads cells ahead only as far as it has got and keeps its
  whole result from the second cell on, `Except` and `Intersect` stop at the item, `CrossJoin`
  and `*` multiply only the first tuples of each set, and `Generate` reads a set of the query
  where it is held. 200 cells each the first of a filter of 30,000: 1.4 s → 0.06 s; of an
  `Except`: 0.1 s (0.4 s over tuples of two hierarchies) → 2 ms; of a `Generate`: 52 → 1–2 ms
* `Except` and `Intersect` of a set of the query made of tuples of several hierarchies no longer
  look for doubles in what is left at every cell: whether the set has any is found once. 200
  cells each counting all but their own of 30,000 pairs: 0.43 s → 0.10 s, what members take.
  A figure `set_functions_over_tuples` sets each function over 30,000 pairs beside the same over
  30,000 members
* The count of a set compared with a number written out (`Count(Filter(...)) > 0`,
  `{...}.Count = 0`) makes the set only as far as one tuple past the number, which settles the
  comparison. 200 cells each asking whether any of 30,000 pairs but its own is left:
  99 → 2.4 ms; 300 items filtered by whether any of 100 sides is over a value: 27 → 17 ms
* More of what an item or a head is taken from stops where it is reached: a drill-down
  (recursive ones too: 200 cells each the first of 30,000 members drilled down, 174 → 1 ms),
  `Union` (the later sets are not made once the earlier ones give enough), `Unorder`, and an
  item at a place worked out (`set.Item(n - 1)`), which is worked out before the set
* A function that drops tuples (`Filter`, `Except`, `Intersect`, `Distinct`, `Union`, `+`, `-`,
  `TM1FilterByLevel`) and is asked for its first tuples asks the set under it for its first
  ones too, and for four times as many while those are not enough, where that set stops early
  itself; `Descendants` walks as far as is asked for, and `Hierarchize` keeps each hierarchy's
  order for the query. 200 cells each the first of 30,000 with the cell's own added, taken out
  or made distinct: 0.23–0.40 s → 1–2 ms; the first leaf under a parent of 30,000: 173 → 1.3 ms
* A `Filter` asked for its first tuples no longer notes the cells of its whole set for reading
  ahead (while cells are noted nothing passes, and it ran to the end at every cell), and what
  it finds is kept for the same asked again. 200 cells each the first of a filter of 30,000:
  64 → 1.7 ms (1.4 s two commits ago); of a filter of a filter or of a difference: 70–95 → 2 ms
* Cluster: cells read through a sandbox on the node that leads their cube are read together,
  totals summed as one slice, as outside a sandbox; each was read alone
* A package and the image carry `THIRD-PARTY-NOTICES.txt`: the open-source components linked
  into the programs with their license texts and copyright notices (`tools/notices.mjs`; a
  package is not made without it), and the image says what its Debian base holds. The bill of
  materials marks what only the build uses and names the standard library and the bundled C
  sources. SalTyDB is described as compatible with IBM TM1 models through its migration tool,
  with a trademark and non-affiliation notice; the license names its licensor
* Release builds for Windows link the C runtime in again (the profile-guided build's flags had
  replaced the configuration's, and a release asked for `vcruntime140.dll`), and keep the
  build machine's folders out of the programs and nearly all of them out of the symbols
* Single sign-on is tested against a simulated authority with the tokens of ten providers
  (Okta, Microsoft Entra ID v1.0 and v2.0, Auth0, Keycloak, Google, Amazon Cognito, PingOne,
  OneLogin, AD FS): `single_sign_on`, with the settings for each in `docs/security.md`. What
  the tests found: a token was taken before its `nbf`; a token with no audience but the client
  it was issued to (Cognito's access tokens) could not be taken; a claim inside another
  (Keycloak's `realm_access.roles`) could not be named; a group sent as a path (`/name`) was
  not found. All four are fixed
* The migration tool writes an assessment: `saltydb-port --assess FILE.html --from URL` copies a
  model into a scratch database, compares the two and writes what it found as one page to read
  (how much was copied, what needs a decision and why, where the two servers answer
  differently, with examples). Without a target it starts a server of its own for the run and
  removes it afterwards; nothing is written to the source
* For regulated deployments: `Cluster.SecretFile` and `Reporting.Webhook.HeadersFile` keep the
  cluster's secret and a webhook's credentials out of the configuration; `Reporting.Pseudonymize`
  names users by a stand-in in fault reports; `Security.PasswordDenyCommon` refuses the
  passwords tried first by anyone guessing; and a clock set while the server runs is logged
  (the times in the logs are the system's: keep it synchronized with a time service)
* Cluster: rules whose cubes are all on one node are read there as on a single database (the
  kernels across cubes, kept sets and totals brought up to date after a write). Asked only
  whether the database had other nodes, every rule cube of a cluster took the general paths: a
  cube reading two lookup cubes evaluated 11,520 rule leaves one by one for a grid of totals a
  single database evaluates none for
* Cluster: a shard's log entry takes the writes of whoever is waiting, and its record says whose
  each operation is (`TransactionLogEntries` names each change's user as before). Held to one
  user an entry, 32 planners saving at once under their own names made 380 commits a second
  with every commit synced; 10,000 now, as when they share a name. **A log record of several
  users is not read by earlier versions: the nodes of a cluster are upgraded together**
* Cluster: a result sent between nodes carries each member of an axis once and the tuples as
  rows of indexes (an axis of 20,000 tuples of two members out of 300: 7.2 MB on the wire,
  0.2 MB now); the shards of a transaction over several prepare, and then commit, at the same
  time (two shards, every commit synced: 9.4 → 7.6 ms); the cells of several cubes of other
  nodes that rules read are asked for at the same time; followers are asked whether they
  applied, and leases renewed, several at a time
* SalTyDB is free software under the GNU Affero General Public License, version 3 (`LICENSE.txt`),
  and is offered under a commercial license as well (`COMMERCIAL-LICENSE.md`); contributions are
  taken on terms that keep both possible (`CONTRIBUTING.md`). The setup wizard says so and no
  longer asks for an agreement to be accepted
* A zero-suppressed query of a cube without rules takes the stored cells to their tuples on the
  cores other scans leave free, as the totals that follow it do; one thread did it before.
  884,607 non-empty rows of customers by products: 283 → 247 ms (`NON EMPTY`), 265 → 225 ms
  (`NonEmptyCrossJoin`), 281 → 235 ms (`NonEmpty`), medians of five rounds taken in turn
* A zero-suppressed query of a rule cube walks the rule's set of non-empty cells where it is held,
  in parts on the free cores, instead of copying it flat first. 4M tuples of a rule cube, 1.33M of
  them non-empty: 646 → 622 ms the first time, 515 → 478 ms after (medians of five rounds taken
  in turn), and 16 MB less held while it runs
* What only data of earlier builds needed is gone, and such data is refused, not read: logs of
  version 1 (leaves that went with the last hierarchy holding them), cell writes as maps, key
  filters sized as powers of two, audit entries without a hash (an entry without one now breaks
  the chain), and the wizard's guess at the service of an installation without notes.
  **Checkpoint format 9, key filter format 2: a data directory of an earlier build does not open;
  make it again with this one.** `--accept-license` and `AcceptLicense` are no longer taken
* A write into a sandbox is no longer a model change: what a sandbox holds is under its own
  lock and is written in place, with the database's gate taken shared as a cell write takes it,
  so cell writers and the writers of other sandboxes go on meanwhile and the model is not copied
  for each write. A model change that copied a sandbox (a share, a copy, a discard, a cube
  deleted) is staged again if the sandbox was written in the meantime. On a cluster, sandbox
  writes still go through the catalog group in turn. No gain in commits a second was measured
  for it (39.6k against 39.3-39.8k for 64 durable writers with every fourth writing into a sandbox;
  the same without syncs). `durable_writes` takes `SALTYDB_WRITE_SYNC=never` to measure without
  syncs and `SALTYDB_WRITE_OBJECTS=n` for a model with n more dimensions and cubes.
* The log writes the records of the writers that arrive together to its file as one write: a
  record is framed into a buffer under the log's lock, and one writer at a time hands the buffer
  to the file for all that wait. A commit still returns only once its record is in the file, and
  a write that fails leaves nothing of the records it held or of those behind it. (Each record
  was written to the file under the log's lock: 3 of the 4.5 microseconds of a single-cell
  commit, and the step the writers of a shard took turns at.) Without syncs, writers of a cube
  each: 166k commits/s for 4 (96k before), 304k for 16 (93k), 312k for 64 (69k); writers of one
  cube and a lone writer as before (the cube's lock is held across the write). Durable: 16
  writers of a cube each 18.6-20.0k/s (16.7k), 64 of them 39-40k/s (43k: slower, not yet
  explained), one cube and the sandbox mix as before.
* With the log's writes shared, a write into a sandbox that does not take the database's gate
  alone shows: every fourth writer writing into a sandbox, without syncs, 205k commits/s for 4
  writers (92k where a sandbox write is a model change), 272k for 16 (59k), 272k for 64 (51k).
* A sync of the log waits for all the writers the sync before showed, not for twice as many as
  there are processors at most: with the log's writes shared they arrive within a third of a
  sync, and 64 writers no longer fall into two halves that take turns. A wait that does not
  gather them (writers that arrive one after another through a cube's lock) is followed by
  syncs that do not wait, twice as many each time. Durable commits a second: 64 writers of a
  cube each 58.0k (39.2k before, 43k before the log's writes were shared), 32 of them 35.5k
  (29.0k); 64 writers with every fourth writing into a sandbox 47.4k (39.8k); writers of one
  cube as before.
* **Cell writes acknowledged on a cluster could be lost when their cube was moved to another
  shard.** A write that had waited for the move was taken for the shard the cube had left, and
  a write dropped for that when it was applied was acknowledged all the same: such a write is
  refused now and written again where the cube is. A move began copying a cube with writes to
  it still on their way: it waits for them. A move held up for longer than its hold on the cube
  lasts (15 seconds by default, renewed every 30) copied and switched the cube with writers let
  in again: the hold is renewed within a third of its length, and a move that finds it may have
  lapsed stops with nothing moved. And a wait for this node's catalog to reach a record could
  wait for the record after it instead, for 30 seconds where no other catalog change came (a
  move stood still that long after making its staging cube).
* A cube move keeps its cube, and says so when it cannot: its hold is kept by a thread of its
  own every third of a lease for as long as the move takes, by a call that fails once the cube
  is not the move's any more (its hold lapsed, or the shard has another leader), where taking
  the cube again succeeded without a word; a move that is not keeping its cube stops with
  nothing moved. Once its copy is adopted a move is not given up: the catalog's switch is asked
  for again for up to five minutes, and the staging cube is left in place. A write that was not
  confirmed in time stays counted as on its way to its cube until it is applied or cannot be.
  A write whose cube moved is sent again for up to five seconds, where this node's catalog
  says the cube is by then. Tests of acknowledged writes beside owners, moves, model changes,
  checkpoints, published sandboxes, a node stopped and a server killed.
* A cube move is made by one record: the catalog's `MoveCube` gives the cube its new shard and
  the copied cells on every node, and a node that holds the new shard applies it once it has
  applied the shard's log as far as the copy goes. The shard-log record that gave the cube its
  cells before the catalog switched it (`AdoptCells`) is gone: a move that stopped between
  the two left the cube on its new shard on some nodes only. A move that stops has moved the
  cube or has not. The mover keeps the cube until the leader of its old shard has the record.
  **A log that holds an `AdoptCells` record, or a `MoveCube` record without `pages`, does
  not open: write a checkpoint with the build before this one first, or make the data folder
  again.**
* **A node that had fallen behind could hold wrong cells for a cube moved to another shard
  meanwhile.** Given an image of the catalog in place of the records it missed, it kept the
  cells it had for the cube (those of the shard the cube had left) and let the records of the
  move's copy go: its cube lacked what only the copy carried and kept what had been cleared
  since. A cube's definition now says which move last brought it to its shard; a node that
  takes an image starts a cube moved in what it missed from what it has applied of the copy,
  and takes the rest from the shard's log. **Checkpoint format 10: a data directory of an
  earlier build does not open; make it again with this one.**
* What a cube's caches hold is counted in bytes, from their maps' capacities and the cube's
  number of dimensions, for `Server.CacheMemoryMb`: the count of 90 bytes an entry said 1.2 to
  3.2 times what the caches held (measured), so the caches were let go long before the budget
  was reached. And a cube told to let its caches go kept the tables of its kept totals (about
  60 MB for a million): they are let go now.
* Error texts are SalTyDB's own: an object that is not there is "Dimension 'X' does not exist.",
  a write to a consolidation says to write its leaves or spread over them, and the status names
  that stood as texts are sentences. HTTP statuses and error codes are unchanged, and clients
  act on those. The notices say that using SalTyDB with IBM software is under your own license
  for it, and add a term under section 7(e) of the AGPL for the SalTyDB name; the commercial
  license says what every agreement includes (copyright only, your own licenses for other
  software, indemnity only as written and not for compatibility claims).
* Online backups: `POST saltydb.Backup`, or every `Storage.BackupEveryHours` into
  `Storage.BackupDirectory` (the newest `BackupKeep` kept), writes the database as of one log
  position while writes go on, into a folder that opens as a data folder. Writers wait only as
  for a checkpoint; the run files are kept by hard links, not copied under a lock. Every backup
  is read back and checked (each file against the length and CRC-32 in `backup.json`, every
  run file through its own checksums) before it gets its name; `saltydb --verify-backup
  <folder>` checks one again. A folder opened from a backup, or from any image without its log,
  restarted its shard logs at 1: writes made after it opened were skipped at the next recovery.
  They go on from the image's position now.
* `POST saltydb.PurgeDeleted` removes cleared and overwritten cell values from the data
  folder at once: every cube's runs are merged into one, a checkpoint is written, and the log
  segments, older image, run files and damaged log tails that held them are removed. It
  answers with the files it could not remove yet.
* Writers of one cube no longer hold the cube while their record is written to the log's file:
  the record takes its place in the log under the cube's lock and is written after it is let go
  (a write to the file that fails then takes the database out of writing until a restart). Four
  to 64 writers of one cube commit 1.8 times as fast without syncs (about 180 thousand commits a
  second against 104), and 32 durable writers half as fast again.
* A model change that writes cells (a process that adds elements and loads data) holds every
  other writer off only while its record is written and its model published; its cells go in
  with writers of other cubes going on. With model changes of 200,000 cells, the slowest commit
  of writers of other cubes went from 40 ms to 4 ms.
* A cell write no longer waits for writes into sandboxes made just before it to be on disk (it
  does not depend on them): 64 writers with every fourth writing into a sandbox commit 55
  thousand times a second, from 35. Recovery keeps a cell write whose sandbox write before it
  was lost in a crash.
* The engine is three crates: `saltydb-store` (a cube's cells, run files and cell values, below
  the engine) and `saltydb-ti` (the process interpreter, data sources, chores' runs and the
  debugger, above it) beside `saltydb-core`. Nothing changes for a user; the compiler keeps the
  layers apart.
* `Security.SessionMaxHours` ends a session at that age however busy it is kept;
  `Security.PasswordChangeNeedsCurrent` makes users give their current password
  (`CurrentPassword`) to change it; `Server.Tls.MinVersion` `1.3` refuses clients that speak TLS
  1.2 only. All three are off by default.
* A query of a small cube that runs while the cube is written no longer makes every value written
  meanwhile be kept for it: past 262,144 such values it reads a copy of the cells as of its start,
  and nothing more is kept (a load of millions of cells under a slow query held gigabytes).
  Clearing a cube under such a query no longer copies every cell for it one by one.
* Cluster nodes compare their clocks every minute: a node 2 s or more off is logged as a warning,
  and `saltydb.ClusterStatus` shows each node's offset (`ClockOffsetMs`).
* The migration tool (`saltydb-port`), the setup wizard (`saltydb-setup`) and the tooling that
  checks SalTyDB against a reference server (the scenario generators, the reference probe, the
  sampling tools) are separate products, under their own license, and no longer in this
  repository or its releases. A release is the server; [installation](installation.md) says how
  to configure it, register it as a service and run it in a container by hand.
* `Engine.LogOldValues`: every cell write logs what each cell held before it, and
  `TransactionLogEntries` shows `OldValue` beside `User` (who changed a figure, and from what),
  on one server and on every node of a cluster. Off by default.
* The server's secret key (`Server.SecretKeyFile`, a file kept apart from the data; on Windows
  optionally protected by the system for the machine) seals processes' data-source passwords as
  they are stored, so the model, its log, checkpoints and backups hold none, and opens sealed
  configuration values and sealed TLS private keys: `saltydb --new-secret-key`,
  `--protect-secret-key`, `--seal` and `--seal-file`. On Linux the key can be kept in the kernel
  keyrings instead of a file (`Server.SecretKeyring`, `saltydb --keyring-add-secret-key`), loaded
  at each start from a TPM-sealed systemd credential or a vault.
* Less memory kept between queries: the caches key cells packed into one number (consolidations,
  kept totals, rule kernels, the evaluation's cells) and keep a slice's cells flat; a slice too
  large for `Server.CacheMemoryMb` is not kept; a rule kernel's cells are let go by the next write
  to the cube. Merges reserve their runs at their final size instead of growing them. A cell
  `$filter`, `$orderby` or `$count` on a large cellset is streamed like the rest of it.
* The HTTP client of the server's calls out is ureq 3: it trusts the system's certificates only
  (the bundled list of authorities is gone) and brings 36 fewer crates into a Linux build (the
  URL parser's internationalisation tables among them). Nothing else changes for those calls.
* `Server.UserQueriesMemoryMb` (8 GB): what the queries of one user hold together in a database
  with security is bounded beside what one query and all of them hold; a query past it fails while
  the user's others and other users' go on.
* Spreading asks what it needs of a range together: the current values in one read (one message
  to a leader on another node), whether rules give the cells in one pass, and the leaves beneath a
  row or a column of totals in one scan. A view extract asks whether rules give its cells a block
  at a time, and without rule values reads its cells a block at a time too. The log works out the
  checksum of a large record before it takes its lock, and storing a cell no longer reads the clock.
* MDX comments (`/* */`, `//`, `--`) in a native view's subset expressions: one ending in a line
  comment no longer takes the closing brace of the query the view is run as. Comments were already
  skipped in set expressions, dynamic subsets, queries and MDX views; a test now covers them all.
* Readers of one cube no longer queue for its caches on machines of many cores: the consolidation
  and rule caches and the totals kept to bring up to date are split into stripes by cell (a quarter
  of the cores, 8 to 64), each a reader-writer lock on a cache line of its own, made at the first
  write. A grid reads every stripe once and shares it (it held the cube's one cache mutex for its
  whole loop); a total kept for the current version is answered without the cells' lock. The
  cells' lock spreads its readers over stripes too, each thread keeping to one, so reads no longer
  bounce one count of readers between cores and sockets; a transaction's own copy keeps one stripe.
  The process's cache of `Consolidated...` figures is striped, and kept non-empty sets are searched
  outside the cache's lock. On 12 threads a grid of 400 totals runs 48% faster (plain cube) and 14%
  (rule cube); `readers_at_once` now counts threads up to the machine's own.
* A request refused before its body was read (from a page of another site, without credentials,
  to no resource) has the body read and thrown away first, up to 1 MB and two seconds, or the
  refusal says the connection closes; a request whose body is too large is answered so too. A
  refusal sent before the body had come kept the connection open in the client's eyes while the
  server dropped it, and the client's next request on it was aborted ("an established connection
  was aborted" on Windows).
* The rule engine's kept non-empty sets and statement sets are looked up under a shared lock: the
  clock of their use moves as sets are kept, and a set asked for takes it, written only when it
  changed (every lookup moved one clock of the process). The sets kept to be brought up to date
  are read under a shared lock too. The database's model is held behind the striped reader lock,
  and the model a change replaces is let go of after the lock. A query's memory is counted 64 KB
  at a time, so a small query changes the process's count once as it starts holding and once as
  it ends; near a limit only what is wanted is taken, and a query that took nothing changes
  nothing.
* Process debugging holds up under many clients: a debugged run is listed in `Threads` while it
  lives (paused, it shows waiting for its client) and cancelling it there aborts and rolls it back
  at once, freeing the cubes it held (before, it worked under the starting request's token, which
  nothing could cancel); a request waiting on a debugged run gives up its place among the running
  writes, and cancelling it cancels the run. Commands sent to one context together are applied
  one after another instead of all but one being refused. Breakpoint conditions (`Expression`)
  are checked where the breakpoint is reached (they were kept and never looked at, so a
  conditional breakpoint paused on every hit) and refused when they do not parse; a breakpoint
  given a taken ID is refused (409) rather than renumbered, and a PATCH changes the breakpoint it
  addresses whatever ID its body names.
* A query's result is stored among a database's cellsets without looking at every cellset kept:
  the oldest is found at the front of a queue and the bytes kept are counted as cellsets come and
  go (made exact at the sweep once a second). Every query added up the bytes of every cellset
  kept, and looked among them for the oldest at the limit, under the lock all of the database's
  queries store their results through: with clients that delete no cellsets, a millisecond a
  query, the database's queries one at a time. Over HTTP, 12 users' clients read twice as many
  queries a second on one database (now as many as on a database each).
* Concurrency measurements (`concurrency_perf`, in the engine's tests and the server's, run by
  the performance baseline): users of different rights (element security on two dimensions,
  cell security by version, administrators) reading their own slices and shared ones of a chain
  of rule cubes (attribute lookups, allocations from totals, string rules, two hierarchies), on
  threads doubling up to the machine's own, beside writers of single cells and batches, of
  their own and of shared cells, sandboxes and process runs; each against the same work on a
  database per thread, with readers' latencies (p50, p99, slowest) while others write.
* A subset made or deleted leaves its dimension's version as it was: totals and rule values of every cube over the dimension stay cached (a process making subsets for its view read a trial balance cold on every run, 24 s against 0.07 s now; seeding a version 180 s against 4.4 s, the reference server 11 s).
* The leaves of a slice of totals read the large totals their rules refer to together between rounds, as a grid's leaves do, not combination by combination (a ledger's trial balance beside an earnings balance carried forward month by month over every cost center's net income: 26 s cold, now 0.14 s, the reference server 0.46 s).
* `Union`, `Except`, `Intersect` and `+` compare an element under two parents as one member, keeping the first occurrence, as the reference server does (the leaves of a second root intersected with all leaves gave none).
* A debugged run's error logs are stored as it ends, however it ends: a run ended by its timeout
  or cancelled from `Threads`, with no command after it, left none (they were stored only as a
  command answered).
* Reads are admitted without the server's admission lock: their count is atomic, and a read that
  ends takes the lock only when writes wait for a place (every read request passed through the
  one mutex twice).
* A total of a cube with rules that rules of another cube read, of 4,096 leaf combinations or
  more, is taken from what its cube keeps as a value brought up to date after writes is worked
  out: as the cells were, the value kept for the version they were at (the leaves as they were
  are evaluated first, before the total is brought forward); as they are, read as any read of it
  is. An allocation dividing each leaf by a world total of revenue walked the total's 23,000
  rule leaves twice after one cell of the sales was written: a margin read through it after the
  write, 30 ms to 3.7.
* A total brought up to date after a write of a cube its rules reach through another (a price,
  read by the sales' revenue, read by an allocation) evaluates its leaves as they were with
  every cube between as it was. A cube whose own cells had not changed was read as it is now,
  through the cells kept with it and its large totals, so the leaves as they were already held
  the write: a margin read through the allocation after a price was written was off by what
  the price moved (2,376,629.30 against 2,376,628.06 worked out afresh).
* A large total of another cube read as the cells were and not kept for the version it was at
  (a territory not read for a few writes) is the total now less what its leaves moved by since,
  worked out as a total is brought up to date; each source's versions then are known for that.
  A margin read after a write of its slice, 96 users reading beside writers: 119 ms to 28.
* A query takes the snapshot of the cubes it reads without their commit locks when it can: the
  versions are read when no write is applying its cells and kept when none applied any
  meanwhile (writes mark the time they apply theirs, one mark across every cube of a write, and
  a model change from before its model is published); after a few tries they are taken with the
  writers paused, as before. Every query took the commit lock of every cube it read, one after
  another (six for a query of a chain of rule cubes), queueing behind the other queries and the
  writers. Even at 12 threads; meant for machines of many more cores.
* The writer that writes the log's pending records to the file writes those taken meanwhile too,
  up to eight writes in a row, and a writer whose record another is writing looks for it for up
  to 50 microseconds before it sleeps. Each write of the file was handed to a writer that had
  gone to sleep and had to be woken first: twelve writers of a cube each, in one database,
  committed 305,000 single cells a second (1.3 times one writer), now 650,000 to 719,000 (2.8
  times; 4.1 on databases of their own). Batches on a cube each: 3.3 to 3.9 times.
* A node given shards by a change of members starts each shard's consensus group once: the
  membership being applied and the first entry for the shard arriving both started it, and two
  groups wrote the same files at times (a vote's file renamed away under the other, the group
  stopped on the node, and the change of members waited out its 15 s: `nodes_join_and_leave`
  failed about once in twenty runs under load). Nor does an entry start a shard's group before
  the database keeps the shard: applied before the catalog record giving the node the shard, it
  was refused and stopped the group there; the leader now tries again a moment later. A change
  of members that times out says what the group was at (leader, configuration, how far each
  member got).
