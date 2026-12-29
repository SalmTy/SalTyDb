# Storage and recovery

All data lives in memory. Durability comes from **transaction logs** plus periodic
**checkpoints** in the database's `DataDirectory`.

## Concurrency

* **Reads** use snapshots and never wait.
* **Plain cell writes** (`UpdateCells`, spreading) lock only the cubes they write, for the
  instant of their commit.
* **Model changes** take the database's write lock for the instant of their commit.
* **Queries** return one consistent snapshot of the cubes they read (the query's cube, cubes it
  names, and cubes their rules read). The query takes the cubes' versions with their writers
  held off for an instant, then reads those versions while writers carry on: while any snapshot
  of a cube is open, its writes keep the values they replace (prior values), and snapshot reads
  see the older values; they are dropped as snapshots end. Cubes of 1M+ cells are snapshotted by
  copying their store instead, and their writers keep nothing. The copy shares everything with
  the store (its runs, its buffer of recent writes, its string cells), so it costs a few
  reference counts; the first write after a snapshot was taken copies the buffer (at most
  65,536 cells) or, when it writes a string, the string cells.
* **Large transactions**: a transaction of a million cell writes (1,048,576) or more, held as the
  cells written (plain writes, and increments to cubes it only increments), does not put
  them in its log record (a record is encoded whole, and read back whole on replay) but in a file
  beside the log, in frames of 262,144 cells,
  `cells-<transaction>.spill`, written and synced before the record that names it is
  appended, and before the commit takes the database's gate and its cubes' commit locks (other
  writers and readers go on meanwhile); with `Engine.LogOldValues` the old values go into each
  frame beside the cells, so that file is written under the locks. Recovery applies the file where the record stands; a checkpoint that covers the
  record removes the file, and a file no record names (its transaction never committed) is
  removed when the database opens. A file a record names that is missing or damaged stops
  the database from opening, as a damaged log segment before the last does.
* **Caches** of consolidations, rule results and stored-cell indexes are kept for a few data
  versions at once, so concurrent queries on slightly different snapshots share them.
* **On a cluster**, the consensus log keeps its most recent entries in memory, so applying and
  replicating them never reopens the log file. A query prefetches the cells of its grid from the
  node holding the cube's shard in batches, and rules reading cubes held elsewhere fetch each
  remote cell once per query.
* **Caches** of consolidations and rules are keyed by the structure they depend on: the versions
  of the cube's dimensions, of the cubes and dimensions the rules read, and the rule texts.
  Changes to unrelated dimensions keep them.
* **Transactions** (process runs, atomic `$batch` groups):
  * work on a snapshot; their cell writes are kept in an overlay over each cube they write
    (never a copy of the cube, whatever its size), so their own reads see them;
  * own those cubes from the first write until they end (other writers of them wait up to
    `Engine.LockWaitSeconds`, then fail with `409`; the wait is cancellable);
  * commit cell writes without the database's write lock when no model change was committed
    meanwhile (logged and applied under the written cubes' commit locks);
  * otherwise take the write lock only to commit, re-applying their operations on the newer
    model.

## Two-phase commit (clusters)

A transaction that spans consensus groups (model changes and cell writes, or cells of several
shards) commits in three steps:
1. **Prepare**: each shard group logs the transaction's writes to its cubes (the cells at the
   ids their elements had where the transaction wrote them, as one frame of cells, and once for
   each of those elements its name, type and hierarchy there, by which a node finds the element
   it has under that name) and keeps them without applying them. The shard's leader first refuses
   what a write of the cells is refused for (a cell a rule calculates, a lock, a total, a value
   the cell cannot take), on its model and data as it takes the prepare; the replicas, and the
   commit, do not ask again.
2. **Decide**: the catalog group logs the model changes together with the commit decision in one
   entry. That entry is the commit point.
3. **Commit**: each shard group logs a commit record that applies the prepared writes, in that
   shard's log order (a cell of an element that no longer has that name, type and hierarchy is
   left out). Where a shard's leader is not reached the transaction is answered all the same, and
   its cells go in once there is one; a later write of the cube waits for them.

A cube a run clears (`CubeClearData`) is cleared the same way: the clear is an entry of its shard's
log, or part of what is prepared there, at its place among the run's writes to that shard. Every
node applies a shard's log in its order, so what was written before the clear is gone and what was
written after it stays, on every node.

A failure before the decision (a shard refuses its writes, a model change fails) records an abort
decision and drops the prepared writes everywhere (asked for again for up to 30 seconds where the
catalog has no leader just then). A commit that got no answer (the
catalog's leader stopped with it) is asked about by such an abort, at once: whichever of the two
the catalog's log has first stands, and the other is refused. The client is told that the
transaction is committed, that nothing of it is, or, where the catalog answers neither, that it is
not known. Prepared writes are logged, checkpointed and
part of shard snapshots, so they survive restarts. If the node running the transaction stops
midway, the leader of each shard with prepared writes finishes them: after 5 seconds it commits or
aborts as the catalog decided, and with no decision after 30 seconds it records an abort (the
first decision stands, so a late commit then fails). The catalog keeps a decision until every
shard that held the transaction prepared has acknowledged it (the leader of each shard tells the
catalog, within a second or so, of the decisions whose transactions its shard no longer holds
prepared); of the decisions acknowledged it keeps the latest 100,000 commits and the latest 100,000
aborts. A shard that was without a
quorum for a long time so still finds the decision on what it holds. Where it finds none, the
transaction was not committed, however many decisions were let go since: a commit names every shard
that prepared, and is kept until each of them has ended the transaction. So whatever is prepared
ends, 30 to 35 seconds after it was prepared, or as soon as the shard and the catalog have a
majority of their nodes again. Until then nobody comes to own a cube it writes, and where it owned
the cube, no other write of the cube is taken: a writer waits, for `Engine.LockWaitSeconds` at most,
and is then answered `409` with nothing written. The log says which transaction a shard's leader
ends (`two-phase commit: finishing a prepared transaction`). There is nothing for an administrator
to do but to bring nodes back, or to declare one lost that is gone for good. (In a shard that went on
from a copy without its last changes, once a node was declared lost, the commit may be among
these: the transaction's cells of that shard are missing then as the others are, and the log names
the cubes.) A cube's move to another shard ends as such a transaction, with no cells:
what its old shard has prepared is that the cube takes no writes there. The
answer says which it was: a transaction that is known not to be
committed, though a shard or the catalog did not answer, is `Not sent: ... nothing of the
transaction is committed`; only one whose decision was sent and neither confirmed nor found in the
catalog, nor followed by an abort the catalog took, is said to be unknown. Readers may see one shard's part of a committed transaction a moment
before another's.

## Cell storage

A cube's numeric cells are a hash map of recent writes over immutable sorted runs (see
[the design](design/calculation-engine.md)). Full buffers are sorted into runs, and runs merged,
without the cube's lock. Runs pack keys and values per block of 128 cells: values that are
integers or decimals with up to ten places take only the bits their range needs (amounts from 1
to 100: 7 bits), which about halves the memory per cell. Each newer run has a Bloom filter; the
oldest, which holds most cells, has none: the store's key filter answers for it (also for the
copies of the cells readers hold, which share it). `POST Cubes('c')/saltydb.StorageAdvice`
estimates what a cell would take with the dimensions in other orders. Checkpoints are framed images written from the runs (no copy of the
cube) and read back a frame at a time; their numeric cells are packed the same way, those in
no run yet to four places (about 4.7 to 5.3 bytes per cell on disk).

## Logs and shards

Each database has one **catalog log** in `DataDirectory` and one log per **shard** in
`DataDirectory/shards/<id>/`. A shard is a group of whole cubes (see
[configuration.md](configuration.md#databasessharding)).

* The catalog log records model changes: dimensions, hierarchies, attributes, cubes, and
  which shard each cube belongs to. It also records the rare transactions that write cells
  in cubes on different shards, so those stay atomic.
* A shard log records cell writes to that shard's cubes. Each record carries the catalog
  LSN it was validated against.
* All shard work (applying writes, rebuilding stores during recovery, materializing MDX
  cellsets) runs on the shard's executor. On multi-NUMA machines its threads are pinned to
  one node, so the shard's memory is allocated there (first touch).
* New cubes go to the least loaded shard. The choice is logged, so replay is deterministic.
  Cubes holding data are not moved yet; that comes with rebalancing.

## Clusters

On a cluster (see [configuration.md](configuration.md#cluster)) the catalog and every shard are
consensus groups. Each group's Raft log lives in `DataDirectory/raft/<group>/` (CRC-framed
entries plus the current vote; a frame holds its entry's index, term and leading node, 8 bytes
each, before the entry's payload as CBOR, so that a node opening the log reads the ids and
decodes no entry: a log of 64 MB of single-cell writes opens in about 50 ms where decoding
its 321,000 entries took 0.6 s). Entry `i` of the catalog group becomes catalog record `i`
and entry `i` of a shard group becomes record `i` of that shard's log (blank and membership
entries become empty records, as do the entries that hold the pieces of a large command, see
below; an entry holding several cell writes, which a shard's leader
makes of the writes that were waiting for the group, becomes one record with the cells of
those of them that were accepted), so every node's own logs and checkpoints hold the applied state
and recover exactly as described below. On restart the node recovers its databases, then its
groups re-apply any committed entries it had not applied yet and catch up from the leaders.

A command too large for one entry (a transaction of many cells, written, written into a
sandbox, held or prepared, a dimension of many elements:
more than 512 KB as an entry would hold it) goes as several entries, a piece in each. The
consensus library gives a follower one heartbeat (100 ms) to take an entry, and a node that
is logging a large one neither sends nor hears heartbeats, so an entry's size has to be
bounded: before this a transaction of 900,000 cells never reached its replicas. Each node
keeps the pieces as their entries are applied (`raft/<group>/staged/`, a file per piece) and
applies the command with the last piece, as one transaction at that entry's position. A
command whose last piece has not come an hour after its first (its node stopped half way) is
dropped, on every replica at the same entry; its last piece, should it still come, is
refused.

Once its log has grown by `Cluster.SnapshotAfterLogMb` (64 MB) and by at least the size of
its last snapshot (or every `Cluster.SnapshotEveryEntries` entries, if that is set), a group
writes a snapshot and purges its consensus log up to it.

* The catalog's snapshot is one image file (`snapshot-<id>.data`, in the checkpoint format).
* A shard's snapshot is made the way a checkpoint is: a *manifest* (`snapshot-<id>.data`: an
  image that refers to run files and holds the recent cells) and, in a directory beside it
  (`parts-<n>/`), other names (hard links) of the run and filter files it refers to. Building
  one writes what a checkpoint would write, the runs that have no file yet and the recent
  cells, and not the shard; the runs it writes are the files the next checkpoint refers to.
  The parts keep their files alive when merges and checkpoints remove them from `runs/`, so
  a snapshot costs disk only for runs the stores no longer hold. (On a file system without
  hard links the parts are copies.)
* No snapshot is built while the pieces of a large command are still coming, so a snapshot's
  position never lies between them.

A snapshot is sent to a replica as one stream, in pieces of 4 MB at most, each acknowledged
before the next is read: the manifest, then each part's bytes. The last piece carries what the
snapshot is of and its length, and is answered once the replica has installed the snapshot. The
replica writes the stream out as it arrives, the manifest into a file
(`snapshot.receiving-<n>`) and each part into a file of its own (so a shard received is written
once), all of them new for the transfer: a transfer that fails (a piece lost, the leader
changed, a length that does not match) is given up with its files and begun again from its
start, and one begun for a group gives up the one before it, so two transfers never write into
one file. It takes the parts as run files of its own (other names of them, under its own ids),
maps them as the runs of its stores, and keeps the manifest and the parts as its own
snapshot; nothing holds a whole snapshot in memory. It then continues its database log after the snapshot position and writes a
database checkpoint (which refers to the same run files), so the installed state is durable.

A snapshot whose image is of another format than this version reads is refused before anything
of it is read or taken: the format is looked at first, and no part of the snapshot is put into
the data folder. A snapshot that is refused, for its format or because it is damaged, is not
installed, and the node's member of that group then stops until the server is restarted.
Meanwhile the node answers from what it holds (for the catalog, the catalog it had), and its
status shows the group's applied index behind its last log index. Nodes of one version send each
other no image of another format: the consensus folder's format and the wire version change with
the image's.

A shard's snapshot records the catalog position of the node it was taken on, and a replica
installs it once its own catalog has reached that position, as a shard's log entry waits for
the catalog position it was validated against: the snapshot's cubes are taken by name and
incarnation, so a cube made, made again or moved while the replica was behind is there when its
cells arrive. (A cube move waiting in the catalog for the shard's copy to catch up does not wait
for such a snapshot: the snapshot holds the copy.)

An install can be stopped at any point. The consensus log is purged up to the snapshot only
once the install is done (the purge is taken in memory meanwhile), so a node stopped half way
starts at the position its database holds and is sent the snapshot again. Entries appended after
the snapshot meanwhile (a leader elected during the install sends them) are acknowledged only once
the install is done: those a node stopped half way cuts at its start were never counted toward a
commit. Until then the node's member of that group refuses the group's consensus messages at once
(told by a flag kept beside the group, read without a lock by every message); its leader tries
again after a pause. A shard group with no other member to make up a quorum
with its leader takes no writes until the install is done (seconds to minutes for a large
shard). A node stopped meanwhile refuses the entries held and stops at once. The parts it took
as run files before the checkpoint naming them are listed first (`runs.unnamed`, see
[Recovery](#recovery)).

**Clocks.** The times in the audit log, the event log and the transaction log are each server's system
clock's: keep every machine's clock synchronized with a time service. A server logs a warning when
its clock is set by 5 s or more while it runs; on a cluster each node also asks the others their time
every minute and logs a warning when one is 2 s or more off (and again when it is back in step).
`saltydb.ClusterStatus` shows each node's offset as last measured (`ClockOffsetMs`).

## Transaction log (`txlog-<first LSN>.sdtl`)

Each committed transaction is one record, appended before the change becomes visible.

```text
segment := "SDTXLOG\0" version:u32le  record*
record  := length:u32le  crc32:u32le  payload[length]
payload := CBOR { lsn, timestamp_us, ops: [operation...], catalog_lsn }
```

The log's version is 7 (a log of another version is refused). The record and its operations are
CBOR. The cells of a cell write (`WriteCells`, `IncrementCells`, a sandbox write, the writes a
shard keeps of a transaction over shards) are one CBOR byte string holding a frame of their own, the same in the log, in the files of a large
transaction and between the nodes of a cluster:

```text
frame  := 0x01  cells:varint  arity:varint (n + 1; 0: the cells differ)  values:u8  coords  values
coords := per cell: [arity:varint when the cells differ]  an element id (varint) per position
values := 2: per cell f32le (every value a number an f32 holds exactly)
          1: per cell f64le (every value a number)
          0: per cell kind:u8, then f64le (kind 0) or length:varint and UTF-8 text (kind 1)
```

A million cells of six coordinates take 15 MB and 23 ms to write and 98 ms to read this way,
against 19 MB, 46 ms and 366 ms as a list of `[coordinates, value]` pairs (the form JSON keeps).

**Formats are not kept across versions while SalTyDB is in beta.** A log, checkpoint or key filter
of another version is refused when a database opens, not read: a data directory is made again by
the version that uses it (port the model in again), and the nodes of a cluster are upgraded
together. The same holds for a consensus group's folder (`raft/<group>/`): the file `format` in
it names the version of what the folder keeps (7), and a folder of another version, or one with
consensus state and no such file, stops the node's start with an error that names the folder and
both versions. What the nodes send each other has a version too (wire version 4), told first on
every connection between them: nodes of different wire versions refuse each other with a message
that names both, in the event log of each ([sharding](design/sharding.md#inter-node-protocol)).

**A cluster node's folder is that node's.** `DataDirectory/raft/node` keeps the node's `NodeId`, the
number it is counted under in the consensus groups, the cluster as it was when the number was
taken, the groups that ever ran in the folder, which databases the node has, and the
nodes of the cluster with those on their way out of it. The node gets it as the cluster is founded, or
as it is added ([sharding](design/sharding.md#inter-node-protocol)). A node votes under the number of its folder,
whatever its `Nodes` list has become since. A start is refused, with nothing written to the
folder but in the last case, where:

* the folder is another node's (another `NodeId`), or the folders of two databases were counted
  under two numbers;
* consensus groups are there and `raft/node` is not, or cannot be read;
* the configuration has no `Cluster` section. To go on with such a folder as a single server remove
  its `raft` folder: the last writes, acknowledged ones too, may then be missing, and the folder
  cannot go back to the cluster. (So too where it has gone on as one already, under 0.9.0-beta.27 or
  earlier, and the error names the format of its consensus groups: what was written since stays;)
* the database holds data and was no cluster node's. (This is seen once the database is open: its
  recovery and the `Started` line of its audit log are written as at any start, no number and no
  group is, and it still opens without a `Cluster` section.)

A folder that was a cluster node's and went on as a single server's under 0.9.0-beta.27 or earlier
does not open, nor does a backup of it, where nodes had been added to that cluster or removed: its
model holds the cluster's nodes without the numbers this version needs.

A group that ran in the folder and whose own folder (`raft/<group>/`) is gone stops the start as
well: begun again empty, the node would give votes it has given.

* Records are streamed sequentially and carry a monotonically increasing LSN.
* Length and CRC framing let recovery detect a torn final write after a crash or power
  loss. The damaged tail of the newest segment is truncated and every intact record before
  it is replayed. Corruption anywhere else stops startup instead of silently losing data.
* Segments roll over at `LogSegmentBytes`. Each server start begins a fresh segment.
* `SyncMode` controls when records are fsynced (see [configuration.md](configuration.md)).
* **Group commit** (`SyncMode` `Always`). A commit writes its record to the log file, applies
  it, releases its locks and only then waits for the record to be on disk. Of the commits
  waiting, one syncs the file, for every record written so far, and the others wait for that
  sync: the commits that arrive while a sync runs share the next one. A writer that is about to
  sync waits a moment for the writers the sync before let go, where that one showed there are
  others: for all of them, at most half of what a sync takes and a millisecond, and not for a
  while after a wait that did not gather them (a longer while each time in a row). (Without it
  the writers fall into two halves that take turns.) A lone writer never waits. The records of
  writers that arrive together are written to the file as one write. No commit is
  acknowledged before its record is on disk. Another request may read a change in the moment
  between its being applied and its being on disk; a crash in that moment loses only commits
  that were never acknowledged. Durable single-cell commits on the development machine:

  | Writers | One sync each | Grouped | Gathered |
  | --- | --- | --- | --- |
  | 1 | 1,374/s | 1,296/s | 1,275/s |
  | 4 on one cube | 1,301/s | 3,105/s | 5,024/s |
  | 16 on one cube | 1,210/s | 10,643/s | 16,420/s |
  | 64 on one cube | | 44,325/s | 44,007/s |
  | 16, a cube each | 1,272/s | 12,260/s | 16,472/s |
  | 16, a cube each, every fourth writing into a sandbox | 1,275/s | 3,569/s | 17,611/s |
  | 64, a cube each, every fourth writing into a sandbox | | 3,944/s | 31,463/s |

  (The last two rows also have a cell write no longer wait, under its locks, for the model
  change before it to be on disk.)

  (`durable_writes` in `tests/query_perf.rs`. One writer is bound by one sync per commit,
  about 0.7 ms here. On Windows the file is synced through a handle of its own: operations on
  one handle wait for each other, and an append would wait for the sync it should overlap.)

## Checkpoints (`checkpoint-<LSN>.sdcp`)

A checkpoint is a complete image of the model (dimensions, hierarchies, attributes,
cubes, cells) as of an LSN, including each cube's shard and the last LSN of every
shard log it covers: a sequence of frames, each with a CRC32 of its own. The model is
written a piece at a time from where it lies (a dimension goes as pieces of at most 65,536
elements, members, edges or attribute values; a sandbox's cells likewise) and is made from
those pieces as they are read, so neither a checkpoint nor the opening of a database holds
the model a second time, and no part of it is limited to one 4 GB frame. The image format is
15 (a prepared transaction's cells stand there once, at their ids, without a name for every
position of every cell, and the catalog position is in every header). An image of another format is refused, never read. Most of the model
is CBOR; what there is one of for every element or cell is packed by hand, as the cells are: a dimension's elements (a byte for the type, whether it is alive and
whether a hierarchy owns it, then the names' lengths and the names), a hierarchy's edges
(parents and children as differences from the one before, a weight only where one is not 1),
an attribute's values (the ids as differences, then the texts, or the numbers as the log's
cell frame packs them) and a sandbox's cells (cell frames: its numbers a single holds, its
other numbers, its texts). An element of a 13-byte name takes 15 bytes where it took 52 as a
CBOR map of its fields, and 65,536 of them are read in under a quarter of the time. Every part
of a piece is there in every piece: one that is cut, counts more than it holds or has bytes
left over is refused. It is written to a temporary file,
fsynced and atomically renamed, so a crash mid-checkpoint never damages the previous one.
Once a checkpoint is written, older checkpoints and the log segments it covers are deleted.

The sorted runs of large cubes are not part of the checkpoint file. A run never changes once
built, so each is written once to a file of its own (`runs/run-<id>.sdrun`, fsynced before the
checkpoint that refers to it) and every later checkpoint refers to that file for as long as the
cube holds the run. A store's key filter (the Bloom filter over every key it holds, which answers reads of absent
cells and writes of new ones without a search) goes to a file of its own the same way
(`runs/filter-<id>.sdflt`), and the next checkpoint refers to that file for as long as no key
was added to the store (cells overwritten do not count). A checkpoint therefore writes the runs
made since the one before (new writes, merge results), the key filters of the stores that
gained keys, each cube's recent cells (their number first, so that the store they are read into
makes room for them once) and, for a store keyed in hierarchy order, the element
order its runs use (each order once a checkpoint: the stores of cubes that share a dimension
refer to it), not the whole cube: a model whose cubes mostly sit still writes little.
Files no checkpoint refers to any more are removed after the next checkpoint. A data directory
is copied or backed up as a whole: the checkpoint file together with `runs/` (see
[Backups](#backups)).

A run file is a header (the key layout, the id of the element order the keys use, and the
offset, length and CRC32 of each section, under a CRC32 of its own) followed by the run's arrays as the engine uses them, little-endian, each at
a 16-byte boundary. On startup the files are mapped into memory rather than read: only the
headers are checked before the database opens, the operating system pages the arrays in as
queries touch them and may drop them again under memory pressure, and a background thread
reads each file once to verify the section checksums. A mismatch means the file is damaged and
the cells read from it are not what was stored: it is logged as an error, and from then on the
database takes no change, merges nothing, writes no checkpoint (which would carry the damaged
cells into new files with checksums that match) and answers every request with an error naming
the file. Restore the data folder from a backup, or on a cluster remove the node
(`RemoveNode`), empty its data folders, start it and add it again (`AddNode`; where a group has two
copies and the other node is gone too, see [configuration](configuration.md#a-node-is-gone-for-good)). Runs built after startup live on the heap until the next restart. A mapped
file cannot be deleted on Windows while a reader still holds its run; the next checkpoint
removes it.

A disk that fails to read a page of a mapped file does not give the server an error to answer
with: the operating system ends the process there (a bus error on Linux, an in-page error on
Windows). The server starts again as after any stop, replays its log, and the background check
of the run files then finds whether the file is damaged. Treat such a stop as a failing disk:
look at the system's log before the server is started again on the same volume.

Checkpoints are written automatically after `CheckpointAfterLogBytes` of log. Writers are
paused only while cube storage is copied in memory; serialization to disk runs alongside
normal traffic.

## Recovery

On startup each database loads its newest checkpoint and replays the log records after it.
A checkpoint that cannot be read (a damaged byte, a missing run file) stops the open, naming
the file: the logs before it were deleted when it was written, so an older checkpoint or none
would open the database without its data, and the next checkpoint would overwrite the damaged
one. The same holds when the checkpoint is missing while run files remain, or when a log starts
after LSN 1 with no checkpoint before it. Restore the data folder from a backup; to start from
what is left anyway, move the damaged file aside. Run files written while the folder has no
checkpoint at all (by the first checkpoint, by a cluster snapshot built before it, or taken from
a snapshot being installed) are listed in `runs.unnamed` before they are written; a database
stopped before a checkpoint names them removes the listed files at the next open and starts from
its logs (nothing it holds was only in them), and the list goes with the next checkpoint.

A write that a crash cut short leaves a frame at the end of the newest log segment that is not
whole: recovery cuts the segment back to its last whole record. That is only done at the end.
When whole records follow a bad frame, the segment is damaged in its middle: cutting it there
would drop records that were acknowledged, so the open stops and the file is left as it is (the
same holds for a consensus group's log). A tail that is cut because its bytes are wrong, not
because it is short, is kept beside the segment as `<segment>.damaged`; these files are not
read again and can be removed once looked at. (Of a consensus group's log the end is cut and not
kept; the file `cut` in the group's folder says so until a leader has found the copy to be level with
the group again, and the file `unsynced` says the same of a log that was written under `SyncMode:
Never` once the node is started again: until then the group does not go on with this copy alone
without a confirmation that says what may be missing, see [configuration](configuration.md#a-node-is-gone-for-good).)

In a consensus group's log a frame of zeros (a length and a checksum of zero, as a file grown and
not yet written leaves it) is no entry: zeros at the end are cut away as a write cut short is,
zeros before whole entries stop the start. A frame whose index is not after the one before it,
or whose term is before the term of the one before it, or a vote or purged-position file that
cannot be read, stops the start too. A start reads the ids of a log's entries and decodes only
the last, so a frame that passes its checksum and is no entry (its payload cannot be decoded, or
bytes follow the payload in the frame) is refused where it is read: at the start when it is the
log's last entry or the node has not applied it yet, and otherwise when the node leads its group
and has to send the entry to a node that is behind. The group then stops on that node until the
server restarts; the node passes requests on to the others, which go on once a majority of them
is up.

A last entry that is no entry stops the start, and is not cut away as a write cut short is. The
two differ in what the node may have promised. A tail that fails its checksum was never written
whole, and an entry is acknowledged only once it is whole on disk, so nothing another node counts
on is lost by cutting it. An entry that passes its checksum was written whole: the node may have
acknowledged it, the leader may have counted that toward a majority, and the node's vote is given
or refused by the id of its last entry. Cut away, an entry the node promised to hold would be
gone, and with one more such node an entry the cluster committed could be lost. Started with it,
the node would vote and could be elected by the id of an entry it cannot send to a node that is
behind, and its group would stop where the entry is read. A node that
does not start is, to the others, a node that is down: they go on while a majority of them is up,
and nothing that was promised is lost. Only the last entry is decoded at a start (no vote rests
on an earlier one, and decoding every entry is what made a start slow); an earlier one is found
where it is read, as above. No writer of this log writes such an entry: it takes a damaged file
whose checksum still matches, or a file written by something else.
An entry is checked against its checksum again whenever it, or its id alone, is read from the
file. Every such refusal names the file (and, in a log, the offset) and what to do: remove
the node from the cluster (`RemoveNode`), empty its data folders, start it and add it again
(`AddNode`); where that is refused because a group has lost one of its two copies, declare the node
lost (`DeclareNodeLost`: [configuration](configuration.md#a-node-is-gone-for-good)). The log takes no entry whose index is
not after its last entry's, and none of an earlier term than its last entry's: such an append is
refused and nothing of it is written.

A data folder is opened by one server at a time: the file `database.lock` in it is locked while
the database is open (the system lets it go when the process ends, however it ends), and a second
server started on the folder does not open it. A database that is shut down takes no more changes.

**A cluster node is not restored from a backup of its own data folder.** An older copy holds an
older vote and a shorter log than the node has already acknowledged to the others, and nothing
reports it. To bring a node back, remove it from the cluster (`RemoveNode`), empty its data
folders, start it and add it again (`AddNode`): it gets a number no node had, and is sent a
snapshot. Started on emptied folders alone it takes part in nothing. Where a group of two copies
lost one of them, the other goes on once the node is declared lost
([configuration](configuration.md#a-node-is-gone-for-good)). The entries at the end of that copy which
were not known to be committed are kept and made: the node cannot tell them from committed ones, and
dropping them could drop a change that was acknowledged. So a change answered `503` may be made after
all.

`<database folder>/raft/node` keeps, beside the node's number, the nodes it ever knew by their
numbers, those this node declared lost before a catalog could record it, and whether the node was
declared lost itself. A node that was starts no consensus group and serves nothing, whatever else is
in its folder.

**A whole cluster is restored** from copies of all its nodes' data folders, all made while every
node was stopped. Put each node's copy in the place of its folder; no node goes on with the folder
it had, a node added since the copies neither (empty its folders and add it again). Give the
cluster a new `Cluster.Secret` in every node's configuration before the first start. Without one, a
node left on its own folder, or a node of the cluster the copies were made of that still runs, is
taken for one of the restored cluster: its number and its log are genuine, of a history that was
given up, and it could bring that back over what was committed since. Nothing detects it. The same
goes for a copy of a cluster that is to run beside it.

The catalog log and the shard logs are merged on the
catalog LSN tag: a shard record tagged `L` is applied after catalog record `L` and before
`L + 1`. That reproduces the original commit order, for example a cell write before the
deletion of its cube and a write after the cube was re-created. A cell write is acknowledged once
both its own record and the catalog record it is tagged with are on disk. The two are in files of
their own, so a crash may keep the first and lose the second: such a write was never acknowledged
(nor was anything after it in its cube), and recovery on a single server leaves it out. It then
writes a checkpoint before the database opens, so that the log no longer holds the record when a
later catalog record takes the number it was tagged with. (On a cluster a shard record is written
once the catalog record is applied.) Recovery time is proportional to the log written since
the last checkpoint.

## Backups

A backup is written while the database takes writes, into a folder that is a data folder of its
own: the database as of one log position, whole.

* **What it holds.** An image written the way a checkpoint is (the model, every cube's recent
  cells, sandboxes, users), the run and key-filter files the image refers to, the audit log, the
  documents kept in the data folder (`*.blb`, where `Processes.FileDirectory` is left out or
  names the data folder, however it is spelled; a folder of their own is backed up as the folder
  it is), and `backup.json`: the position, the version that wrote it, and
  the length and CRC-32 of every file. It holds no log and no consensus state.
* **What it costs.** Writers wait only while the cubes' stores are taken, as for a checkpoint.
  Checkpoints wait while the image is written and the files it refers to are given other names
  in the data folder (`backup-staging-*`, hard links: a merge or checkpoint that drops a file
  meanwhile leaves it to the backup). The files are then copied with checkpoints going on (on the
  same volume they are linked, not copied). A cube's run files are written once and never
  change, so a backup copies each whole.
* **Checked before it is one.** The backup is written under `<folder>.partial`, read back and
  checked, and only then renamed to `<folder>`: a folder of that name is a whole backup. The check
  compares every file with its length and CRC-32, reads the image whole, and reads every run file
  through against its own section checksums (a run file damaged in the data folder is found
  here, not carried into the backup unnoticed). `saltydb --verify-backup <folder>` makes the
  same check later and changes nothing.
* **Taking one.** `POST /api/v1/saltydb.Backup` (full administrators), or every
  `Storage.BackupEveryHours`. Backups go to `<Storage.BackupDirectory>/<database>/<time>-<position>`;
  the newest `Storage.BackupKeep` are kept. One backup of a database is written at a time.
* **Restoring.** Stop the server, put a copy of the backup folder in place of the data folder (or
  point `Storage.DataDirectory` at it) and start. It opens at the backup's position; writes made
  after the backup are not in it. `backup.json` is not read when it opens and may stay.
* **Not encrypted.** A backup is plain files, as the data folder is (the server encrypts
  neither the log, the checkpoints nor the run files; only the processes' data-source passwords
  are in it sealed with the server's secret key: see [data at rest](security.md#data-at-rest)):
  write it to an encrypted volume (BitLocker, LUKS/dm-crypt, a cloud provider's disk
  encryption), or encrypt it when it is moved off the machine.
* **Clusters.** A backup is taken on a single server. A cluster node is brought back by
  removing and adding it (see above), not from a backup.

A copy of the data folder made file by file while the server runs is not a backup: files copied
later are newer than those copied first. Copy the folder with the server stopped, from a snapshot
of the volume, or take a backup as above.

## Removing deleted data from disk

A cell written over or cleared, a deleted cube or element, stays in files of the data folder
until they are written anew: in the log segments until the next checkpoint, in run files until
their runs are merged and a checkpoint drops the old files, in the previous checkpoint until a
new one is written. `POST /api/v1/saltydb.PurgeDeleted` (full administrators) does that at once:
it merges every cube's runs into one, which leaves out the cells removed, writes a checkpoint,
and removes the log segments, run files and image that held the old values, and the damaged log
tails kept beside log segments (`*.damaged`). It answers with the files that could not be removed
yet (on Windows a run file a reader still has mapped; the next checkpoint removes it).

It is taken on a single server, not on a cluster (whose consensus logs hold the changes too).
What it does not reach: backups (remove those that hold the data, or let `BackupKeep` age them
out), sandboxes (a user's own copy of cells), the audit log (a deleted user's name is replaced in
it by `saltydb.ForgetUser`: see [security](security.md#forgetting-a-deleted-user)), and the blocks of the files removed,
which the operating system frees but does not overwrite. Where data must not be readable from
the disk after it is deleted, keep the data folder and the backups on an encrypted volume; on
solid-state disks overwriting a file in place does not reach the blocks it was in anyway.

## Server event log

Server events (startup, recovery, checkpoints, HTTP requests, errors) are written to
`<Logging.Directory>/saltydb-events.ndjson.<date>`: newline-delimited JSON, one event per
line, rotated daily (UTC). Files older than `Logging.KeepDays` by the date in their names are
deleted at start and as each day begins. This format streams well and is ingested directly by common log
pipelines. Human-readable lines are also printed to stdout when `Logging.Console` is `true`.
