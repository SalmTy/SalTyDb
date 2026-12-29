# Sharding architecture (design)

Status: S1 (single machine), S2 (multiple machines) and S3 (openraft consensus for the catalog
and every shard, leader routing, failover, snapshots and log compaction) are implemented.
Rule edges are weighed by the reads observed across nodes, and replicas are spread over failure
domains. User-facing docs:
[storage-and-recovery.md](../storage-and-recovery.md), [configuration.md](../configuration.md).

## Goals (from the spec)

* Horizontal scaling and load balancing across machines.
* Implicit NUMA allocation within a machine.
* Cubes are not split across shards; groups of cubes that depend on each other through rules
  stay together where possible. Shards have memory limits, and real models usually have a
  central reporting cube that makes everything one dependency component, so placement is
  best-effort: cut the dependency graph where the fewest cell reads/writes cross the cut.
* Fast failover with a consensus mechanism.
* CBOR for inter-shard traffic (e.g. leaf cell updates).

## Core idea: one abstraction at two scales

A **shard** is the unit of data ownership: a set of whole cubes of one database, with

* its own **log** (the replication and recovery log for those cubes' cells),
* its own **executor**: a worker pool that applies the shard's cell writes and materializes
  cellsets (`ExecuteMDX`) of its cubes, when executors are pinned (REST cell reads and views read
  on the request thread),
* a **replica set** (leader + followers) and a **home**: a NUMA node on some server node.

The same abstraction serves both scales:

| Deployment | Shards map to | Replication |
| --- | --- | --- |
| One machine, one NUMA node | 1 shard (today's behavior) | none (group of 1) |
| One machine, N NUMA nodes | shards spread over NUMA nodes | none, or replicas on other NUMA nodes |
| Cluster of machines | shards spread over machines, then NUMA nodes within them | replicas on other machines |

### Implicit NUMA allocation

Each shard's executor threads are pinned to the CPUs of the shard's NUMA node. Writes are
applied on those threads, so the operating system's first-touch policy (Windows and Linux both
allocate pages on the node of the touching thread) places the write buffer on that node. Runs are
built by threads that are not pinned (merge workers, filter rebuilds, relayout, widening), scans
run on scoped threads, and run files are paged in by whoever reads them first: after the first
merge most of a cube's memory is placed by unpinned threads. No custom allocator is needed. Topology comes from the OS
(`GetNumaHighestNodeNumber` / `GetNumaNodeProcessorMaskEx` on Windows, `/sys/devices/system/node`
on Linux). Unknown topology falls back to one node.

## Data model split: catalog vs. shards

| Part | Contents | Replicated to | Log |
| --- | --- | --- | --- |
| **Catalog** (per database) | dimensions, hierarchies, attributes, cube definitions, shard map, cluster membership | every node | catalog log (consensus group spanning the voter nodes) |
| **Shard** | cell data of its cubes | its replica set | shard log (one consensus group per shard) |

Dimensions are needed everywhere (every node must parse MDX, resolve elements and
consolidate), and they are small compared with cell data, so they are fully replicated.
Cell writes record the catalog version they were validated against; a shard applies a catalog
change (for example an element deletion that purges cells) at a well-defined point in its own
log, so replay is deterministic.

Today's single database log becomes: catalog log + one log per shard. Checkpoints are taken
per shard (and for the catalog), which also makes shard snapshots the unit of transfer when a
shard moves or a new replica catches up.

## Placement

Inputs per database:
* each cube's **weight**: estimated memory (stored cells × bytes per cell + index overhead),
  updated from live statistics;
* a **dependency graph** between cubes: an edge per rule `DB()`/cross-cube reference (from the
  rules engine), weighted by how many cell reads cross it (static estimate first, then
  observed counts); later also process (TI) data flows;
* **capacities**: memory limit per shard and per NUMA node / machine.

Algorithm (best effort, deterministic; `POST /saltydb.Rebalance {"Apply": bool}`, admin,
returns the moves and carries them out as cube moves when applied):
1. Split the graph into connected components. Weights are stored cells, counted at each
   cube's shard leader; edges are the literal `DB()` references of compiling rules.
2. Components that fit in one shard (1.25x the average load) stay whole; heaviest first, each
   goes to the shard that already holds most of it among those it fits on, else the least
   loaded one.
3. Components too big for a shard are placed cube by cube, heaviest first, each where load
   plus cut edges cost least (its current shard preferred); then single-cube moves that lower
   imbalance plus cut are applied until none is left (a few passes).
4. Edges are weighed by traffic: every cell the rules of one cube read from a cube led by
   another node is counted for the pair (on the node that evaluated the rule; the node that
   plans uses what it saw). An edge weighs 1 per rule reference plus the order of magnitude of
   those reads, and observed reads make an edge where rules name the cube only at run time.
5. Replicas are spread over failure domains (`FailureDomain` per node): a shard's replicas are
   its owner and the next nodes, those of a domain the shard is not in yet first.

Rebalancing moves whole cubes between shards (`POST Cubes('c')/saltydb.MoveToShard
{"Shard": n}`, admin). The cube stays readable throughout; writers wait (the mover owns the
cube at the leader of its shard, as a read-modify-write does) and then write to the new shard:

1. A staging cube is created on the target shard, `Moving_~<cube>~` and a number of the move's own (of
   a name too long for that, the end is a number made of the whole name; no
   other move writes into it, however late what it sent arrives; nobody but an administrator has a
   right on it, whatever the cube's rights are), and the cube's cells are
   copied into it in pages of 100K through the target shard's own log, so every replica of
   that shard gets them in order. The pages are all of one scan, by the node that leads the cube's
   shard: every node has an order of the cells of its own. Where another node comes to lead that
   shard, it does not know the scan, and the copy begins again there. (Of a cube without cells a
   clear of the staging cube is logged: the end of the copy has a place in the log then too.)
2. The cube is closed on its old shard: the shard prepares, as it prepares the writes of a
   transaction over several shards, that no write of the cube is applied from this place in its
   log on. Its leader takes that only from who owns the cube there still. Then the leader is asked
   how far the shard's log had come as it last changed the cube: past the place the copy was begun
   from, the copy may lack a write, and the move is given up.
3. `MoveCube` goes through the catalog, together with the decision of that transaction, and is the
   move: on every node the cube takes the
   staging cube's shard and cells (one store from here on; no cells on a node that does not
   hold the shard, where the cube is an empty shell, as a remote cube is). The record names
   the position of the target shard's log the copy ends at, and a node that holds that shard
   applies the record once it has applied the shard's log that far: the catalog and a shard's
   log reach a node apart, and the cube is never there with a part of its cells. No entry of
   the shard's log up to the copy's end waits for the record in turn (each was taken before
   the record was asked for).
4. The end of the transaction goes to the old shard, whose leader takes it once its catalog has the
   record (until then the cube is closed there), and the staging cube is deleted.

Until the record of step 3 the cube is on its old shard, whole; from it, on its new shard,
whole. A move that stops anywhere (its node stopped, its hold on the cube lost) has moved the
cube or has not; what it leaves is a staging cube, hidden by its name, which the next move of
the cube clears. An answer to the record that does not come (a timeout) is not a refusal: the
record is asked for again, which changes nothing where it is made already, until the catalog says
how the transaction was decided.

Why step 2: the mover's hold on the cube is known to the leader of the shard, in its memory, and
to the nodes a new leader asks. A mover that reaches the catalog's leader and not the shard's new
one did not learn that its hold had run out there, for up to a lease, and switched the cube over
the writes that leader had acknowledged meanwhile. Nor does the hold itself say that nobody wrote
the cube: a leader that lost touch with the mover lets go of the cube and takes writes, and the next
one, told by the mover that it holds the cube, takes the close from it. So the shard's log is what is
asked, and once the cube is closed the answer stays true. (A node keeps in memory where the log
last changed each cube. Where it was started, or given a snapshot, since the copy began, it does not
know, and the move is given up too: it is answered `503` and can be asked for again.) What is prepared is in the shard's log: every
leader after it has it, each node applies it at the same place among the writes (one that a leader
let through before it knew is refused there, and sent again where the cube is), and it is in
the shard's snapshots, the checkpoints and the logs of every node, as any prepared transaction is.
And it always ends, as every prepared transaction does: a mover that is gone is outlived by the
shard's leader, which after 30 s (`docs/storage-and-recovery.md`) has the catalog record that the
transaction is aborted, and delete the staging cube with it, then opens the cube. (Also where the catalog has let go of decisions made
since the move began: a commit names the old shard and is kept until that shard has ended the
transaction, so one that is still prepared there was not committed.) The first decision stands, so the switch of a mover
that comes back later is refused, the decision with it, and nothing is moved; also once so many other
decisions were made that the catalog has let go of this one, as the staging cube is gone. While the catalog has
no majority nothing can be decided, and a cube closed just before that stays closed until it has.
The record names the cube and the staging cube by their creation times as well: a cube deleted or
made again under its name meanwhile is not switched.

Writes that a transaction over several shards has prepared for a cube are committed or aborted
before the cube is closed (its owner waits for them, and at one place of a log a cube is closed or
has writes prepared, not both), so the copy has them. A node that has the switch already as it
applies their commit leaves them out: they came with the copy. A transaction whose cube moved
before its writes were prepared is aborted by the shard the cube left, and committed again where it
is.

The mover's hold is a lease (`LockLeaseSeconds`) kept by a thread of its own every third of
its length, by a call that fails once the cube is not the mover's (the lease lapsed). A new leader
of the shard takes the hold up, told of it by the mover's node, or by the leader before it; a move
whose cube is not kept stops, and is not let close the cube. The hold keeps writers waiting, so that
a move seldom has to be given up; that no write is lost does not rest on it. A leader that takes ownership of a cube waits for the writes it has already taken
for the cube and not applied yet.

A cube's definition records the move that last brought it to its shard: the staging cube (name
and creation time), the shard, and the position of the shard's log the copy ends at. A node
that follows the catalog record by record does not need it. A node that is behind and takes an
image of the catalog in place of the records it missed does: for a cube moved in what it
missed, the cells it holds are those of the shard the cube left. Such a cube starts from what
the node has applied of the copy (in the staging cube, if the node has it), and as the node
applies the shard's log from where it was, the copy's records are written to the cube, and
what the log holds for the cube itself up to the copy's end (an earlier stay of the cube on
that shard) is left out. A snapshot of that shard is read the same way: one taken before the
switch has the copy under the staging cube's name, and the moved cube takes it, whether or not
this node still has the staging cube; cells of an earlier stay are left out.
A node writes a checkpoint with the image in it before the image is seen, and holds its writers
until the checkpoint is there: entries of a shard that waited for that catalog are in the shard's
log only once the catalog is on disk. (The checkpoint came after. A node stopped in between had
the cells written since the move, in its shard's log, and the cube on its old shard; given the
image again it had none of the cube's cells, for good, as the shard's log was applied.)

A write that was waiting on the old shard's leader when the cube moved, or that is applied
after the cube left, is refused as moved and sent again where the cube is (for up to five
seconds, while this node's catalog catches up). A cube of tens of GB copies at the shard log's
load rate (minutes); its writers wait that long (`LockWaitSeconds` bounds them).

Splitting a single cube is deliberately **not** supported at first (the spec prefers whole
cubes). The shard-id abstraction leaves room to add "cube partitions by dimension" later for
cubes that exceed one machine.

## Request flow

* **Writes** (`tm1.Update`, `UpdateCells`, ...) are routed to the leader of the shard owning the
  cube and committed through the shard log. A transaction touching cubes in several shards
  (rare: batch atomicity groups) uses two-phase commit coordinated through the catalog leader.
* **Model changes** go through the catalog log; every node applies them. A node learns of one made
  through another at the next entry or heartbeat (100 ms): a request that names what it does not
  know, or names as new what it still holds, is answered again once its catalog has come as far
  as the leader's, where that has brought a change. The answers retried so are a `404`, a query
  that fails, a `400` naming an element, member, subset or sandbox it could not find (an edge to
  an element made a moment before through another node, a subset or view naming one), and a `400`
  or `409` saying a name already exists (a view, process, chore, dimension, subset or other object
  made again right after it was deleted through another node). The status sent is the one the
  final answer carries; nothing on the wire tells a retried answer apart. A process or
  chore run that failed is never answered again, whatever it said: it may have committed or
  written files before it failed.
* **MDX** runs where the data is: `ExecuteMDX` is pushed down to the node owning the queried
  cube (its shard executor materializes the cellset next to the cells); the cellset id encodes
  its owner so `Cellsets('id')` routes there. Cross-shard cell reads (rules `DB()`,
  cross-database queries) use a batched CBOR cell-fetch call with a per-query cache, so a query
  fetches each remote region once rather than cell by cell.
* **Reads** are served by a node's own replica of the shard once it has applied every write that
  node has seen committed (the writes it forwarded, and what leaders answered it: an answer of
  another node carries the log positions of the shards it was read of; a two-phase commit it ran
  gives the position of its commit on each shard, or, when a commit got no answer, the node keeps a
  note of the transaction (on every node, a replica of the shard there or not): its next read of the
  shard sends the commit to the shard's leader again and is answered once it is made, from the
  replica or the leader, and none is answered while it cannot be made (the leader's own copy had the
  transaction only once its resolver finished it, seconds later); the node's resolver sends it again
  each second too, and the note goes once a commit sent again is made or the node's replica applies
  the transaction's end, so notes are kept no longer than the shard takes to make the commit); for 2 s
  after such a commit its reads of those shards go to the leaders all the same, which spares the
  replica the wait and is not what keeps them current) and everything its leader had committed as of the leader's
  last message to it (a replica out of touch for over a second, such as one just restarted,
  serves none). So a client that keeps talking to one node reads its own writes and never goes
  back in time, and a replica is at most one heartbeat (100 ms) behind the leader; a read
  arriving before the replica caught up waits up to 500 ms, then goes to the leader (which alone
  answers it: another replica may be behind what the asking node saw). `FollowerReads: false` sends
  every read to the leader.
  Where a query's reads are served is decided once per shard for the whole query, so a cellset
  never mixes the replica's state with the leader's.
  A leader serves reads under a **lease**: only while a majority of its group acknowledged it
  within the last 300 ms. The others may elect another leader no sooner than 500 ms after they
  last heard from this one (twice `Cluster.ElectionTimeoutMs`; the lease is three fifths of it),
  so no other node can have been elected in that time. A leader cut off from the others still takes
  itself for the leader; without the lease it would answer from the past while they go on.
  The lease is counted from when the request was sent that a majority last acknowledged, and its
  age is worked out as each read is served: a leader whose consensus task is held up for longer
  than the lease (a machine starved of CPU) finds the acknowledgement old and serves no read until
  a majority has acknowledged it again. (The age was worked out when the consensus task published
  its state: held up, the task left the last, fresh-looking age standing, and the leader could
  answer reads from before writes the others had committed under a new leader.)
  Known limit: the lease rests on clocks. A process or VM paused between the moment a read finds
  the lease good and the moment it is answered, for longer than what was left of the lease,
  answers from before what a new leader committed meanwhile. Confirming leadership with a majority
  before each read would close this at up to a heartbeat (about 100 ms) a read; it is not done, so
  that leader reads stay fast. A leader that a majority has not acknowledged for the longest
  election timeout (twice `Cluster.ElectionTimeoutMs`) takes no new writes either until one has
  (the writes it has in its log may still commit).
  A leader just elected serves reads once it has applied the first entry of its term, and with it
  everything committed before. Both are waited for up to 600 ms; then the read fails (`503`).
* **Increments** (`CellIncrementN`) are their own operation: the value is added where the write
  lands, so concurrent increments from any node are never lost, and a process takes no cube lock
  for one. Other read-modify-write patterns in processes (read a cell, write it back) take the
  cube's ownership at the leader of its shard (`Synchronized('cube')`, or the first write of
  the cube): the leader holds every other writer of the cube off until the owner commits, the
  owner's writes carry its id so they pass, and a node that locked a cube first waits for its
  replica to apply what the leader had applied at the grant, so its reads are current. An
  ownership held by another node lapses after `LockLeaseSeconds`. It is not replicated: a node
  newly elected leader of a shard, before it grants an ownership or takes a write in its term,
  asks every other node which cubes of the shard it knows to be owned (the old leader, if it is
  up, what it granted; every node, what its own transactions own there) and takes them up for
  what is left of their leases, so the next writer waits for the owner as it did at the old
  leader. This is done as soon as the node leads; a grant, a write or a cube given up
  that comes first waits for it.
  A hold that had lapsed at the old leader is so taken up again, as the owner's node does not know
  that it had, and another transaction may have written the cube between. So the owner keeps where
  the shard's log stood as it was granted the cube (or as its own work wrote it last), and its
  writes name the place: the leader refuses them where the log has changed the cube after it, once
  the writes prepared there are finished, or where a node was declared lost since. They are refused as
  well where a move has brought the cube to the shard after that place: what was written while the
  cube was on another shard is in that one's log. A node
  that comes to lead a shard has applied everything the leaders before it committed there before it
  grants a cube, so the place it names has every write that was acknowledged. A leader that was
  started again, or was given the shard as a snapshot, does not know which cubes the entries before
  that changed, and takes them all for changed: a hold older than that, with other entries after
  it, is refused too.
  A write that no owner makes waits, at the leader, for older cells of the cube that are yet to go
  in: those an owner has prepared or on their way, though its hold has run out since (they are made
  of what it read), and those of a transaction that was decided before the write came (its client
  may have the answer; the leader brings its catalog up to date to know, and finishes the
  transaction itself after 250 ms). How far the catalog is, only the catalog's leader says, and only
  while a majority acknowledges it: another node may lack the decision as well. Where the shard's
  leader does not learn it (it is cut off from the catalog's majority, or the catalog is electing a
  leader), it takes no write of a cube that has undecided cells prepared until it does; such a write
  is refused as not made after `Engine.LockWaitSeconds`. It does not wait for prepared cells of a transaction without a
  decision that owns no cube: two of those that each prepared a cube the other writes too would wait
  for each other.
  An owner gives its cube up at the shard's leader only, so a node that led the shard before
  may still have the ownership in its copy: with what it knows owned, each node tells which of
  its transactions have ended (for two leases), and the new leader takes none of those up and
  lets go of the ones its own copy has. Only a transaction's own node tells that it has ended,
  in a list of its own: an ownership told with no time left may be of a transaction that lives
  on. A transaction that took a cube on the node that led
  the shard, and ends when another node leads it, gives the cube up at that node. (A leader
  that held the cube of an ended transaction kept every writer of the cube waiting for the
  rest of the lease.)
  A node that does not answer within 2 s, or that the new leader could not reach a moment
  before, is not waited for: what its transactions own lapses then, as it does when such a node
  is cut off from the leader for longer than a lease. Where a connection has to be opened first,
  that takes up to 1 s to a node that is gone, and 3 s to one that is silent (it takes the
  connection and says nothing): the first write or cube taken through a new leader waits so
  long beyond the election, once.
  With what it knows owned, each node tells the last entry of its log of the catalog, committed as
  far as it knows or not. The new leader takes no write and grants no cube before a majority of the
  catalog's voters has told that (itself among them) and it has applied the catalog that far: every
  entry committed before it led is in the log of one of them, and by such an entry a cube may have
  left the shard. (It asked how far the others had applied the catalog, and took no answer for one
  that was not ahead. A cube moved by a node that led everything and died before the others heard
  that the move was committed was taken to be on the shard still: a write of it was acknowledged,
  and gone on every node once the move was applied.) The nodes are asked again until enough have
  answered; meanwhile a write is sent on for 10 s, then answered `503` with nothing done. So a shard
  whose copies have a majority, in a cluster whose catalog has none (three of five nodes down), goes
  on under the leader it has, and takes no write under a new one until the catalog's majority is back.
  A node that moves a cube and is cut off from the new leader of the cube's old shard, but not from
  the catalog's leader, cannot switch the cube over that leader's writes: see step 2 of a cube's
  move above on how the cube is closed first.
  A query through a node whose
  catalog lacks a move still reads the cube as it was on its old shard, as it reads the model of
  before a change it has yet to be told of.

## Consensus and failover

* Catalog: one Raft group per cluster (3 or 5 voters; other nodes are learners).
* Shards: one Raft group per shard (replication factor configurable, default 3 in a cluster,
  1 on a single machine). The shard log *is* the Raft log.
* Leader failure: a follower that has not heard from its leader for 0.75 to 1 s stands for
  election (twice `Cluster.ElectionTimeoutMs`, during which it would refuse another candidate
  too, plus a wait of its own drawn between one and two times that value). It asks the others
  first whether they would vote for it (a pre-vote: nothing is written and no term rises), and
  where a majority would, that majority elects it in one more round trip. They would not where
  they hear from a leader, or have more of the log; it asks again after the same wait. A round that
  fails all the same (two candidates at once, or votes that come too late) is followed by the next
  after the same wait, and by each after that after a
  longer one: two to four times `Cluster.ElectionTimeoutMs` after the second round without a
  leader, doubled up to eight to sixteen times (2 to 4 s), and on a disk that is slow eight to
  sixteen times as long as the member's last vote took to be written (40 s at most). The disk is
  timed again while a member waits for it (a small file written as a vote is, every half second or
  as often as the disk lets it, once for the groups of a database): once it is fast, the wait is the
  one of a fast disk, so that a disk slow for a moment costs a group seconds. A vote is
  written to disk on both nodes before it counts; where that and the message take longer than the
  time between two rounds, each round was ended by the next and no leader came for as long as the
  nodes were slow. A vote that comes late still counts while a member waits. A node is asked for
  one vote of a group at a time, and a late answer (to a vote for the longest wait, to a
  heartbeat for four election timeouts) is waited for on the connection it was asked on: given up
  sooner and asked again at once on a new connection, each cost the busy node a thread more. A
  member told that another refused its vote for one of its own, though it has less of the log,
  asks again within an election timeout: only one of the two can be elected. The threads that
  serve the other nodes' connections are used again (a new one can begin seconds late on a busy
  machine). Measured in containers: a new leader 0.9 to 2.3 s after a leader is killed, 1.6 s at
  the median, the kill itself included; it was 1.4 to 4.2 s (median 3.5 s) with timeouts of 400
  to 800 ms. Routing follows the catalog's leader hints, clients retry transparently on the
  server side.
* A node that was cut off comes back without unseating a leader: it asked for votes in vain and
  never gave itself one, so its terms are where they were, also where a shard was placed elsewhere
  and back on it meanwhile. (Each vote for itself raised its term. Back in touch, it refused its
  leaders for their lower one, and every one of them stepped down.) What it can still have is a
  vote of the moment it was cut off, for an election that a majority agreed to and it did not
  finish: then the group elects once more. No vote given is ever forgotten for this. A member that
  has not heard from its leader for a second names none (`ClusterStatus` and the requests it
  routes). Nor does `ClusterStatus` show a leader that no majority has acknowledged for a second: the
  consensus library lets one whose followers are gone take itself for the leader for good.
  It must also hear from its leaders at once, or it serves nothing: other nodes therefore never skip a node they failed to reach: they try it
  with a short timeout (100 ms instead of a second), and replication to it is tried again
  every 150 ms. A restarted node is caught up 0.4 s after it starts and no leader changes.
  (Before, a node that had failed was left alone for a second, renewed by every failed
  attempt: a node that came back heard nothing for 1.3 to 2.7 s, called elections in every
  group, and the cluster was without leaders for a second or more, three seconds after the
  node had started.)
  A request forwarded to a leader is given up when this node's own member of the group learns
  of another leader, or the connection notices a silent peer (three seconds). A read is then
  sent to the new leader. A change is not: the old leader may have applied it, so the client
  is told (`503`: sent and not confirmed) and decides. This stays so by design. Sending the
  change again safely needs a new leader to recognize a change already applied: every change
  would carry an id of its request, and every replica would keep the ids of the changes it
  applied as part of its replicated state (in the shard's log records, checkpoints, snapshots
  and catalog images, and dropped by the entries' times, as pieces of large commands are), so
  that every leader to come answers a change sent again from that table. That is a stored
  format of its own on every node and a lookup on every write, for a case the client is told
  about and can settle: most changes set cells to values, and sending one of those again is
  safe; an increment or a process that is not is for the client to look at first.
* Cube ownership (a process's cubes, `Synchronized`) held for a transaction on another node
  is a lease of `Engine.LockLeaseSeconds` (15) that the owning node renews several times per
  lease while the transaction lives: a node that dies frees its cubes within the lease.
  Ownership lives in the leader's memory; a new leader takes it up from the other nodes
  before it grants one or takes a write (see above).
* Recommended implementation: the `openraft` crate (MIT/Apache-2.0), with our own log storage
  (the existing CRC-framed CBOR segments) and network layer.

## Inter-node protocol

A dedicated peer port speaking length-prefixed CBOR frames over TLS (`Cluster.Tls`, both sides
showing a certificate; required when a node is on another machine, unless
`Cluster.AllowUnencrypted` lets the nodes speak plain TCP) or, on one machine, plain TCP: Raft
messages, cell fetch / cell update batches, snapshot streaming, forwarded REST requests and
cellset routing. JSON REST stays the client-facing API. A frame is decoded from the connection
as it arrives (never read into a buffer first), and a message larger than 1 MiB is written onto
the connection as it is encoded, its length counted by encoding it once before. A query's
result goes as its columns (`mdx::Cells`), and cells' places as one block of ids with a width.
Nodes of different versions do not talk to each other: a cluster is upgraded all at once.

**Cells as columns of bytes.** The numbers a message carries by the thousand
are not CBOR lists (read back a number at a time, each found by its kind: 15 to 25 ms for
100,000) but columns inside the CBOR message: the values of cells read (`CellsAt`), the places
asked for (`ReadCells`), leaves (`LeavesAt`), and the columns of a result (its numbers, ids,
places, formats and offsets; its flags are one byte string). A column is a CBOR array, of a
told length, of its count and then pieces of up to 500 numbers. The count is a byte string
holding a variable-length integer (so that no list of numbers reads as a column, not even
`[0]`); each piece is one byte string of at most 4,001 bytes:
a form byte, then the numbers in the form of the fewest bytes for that piece, little-endian.
Whole numbers (ids, offsets): 1, 2, 4 or 8 bytes each, or variable-length integers. Numbers:
eight bytes each; or each by itself in 0, 2, 4 or 8 bytes with two bits to say which; or, for
whole multiples of a power of ten down to 10^-10 (whole numbers, cents), the multiple as a
variable-length integer. A form is taken only if it holds every number of the piece bit for bit
(`-0.0`, infinities and every NaN come back as they went). The texts among the values of cells
go beside the numbers, each with its place (a list of a told count, of pairs each told to be
one: no other list, and no string of bytes, is read as the texts). A piece is read only as
its writer writes it: what
was read of it is written again and must be the same bytes, so a number in more bytes than it
needs, a wider or another form than the smallest, a multiple the writer does not take and a NaN
in four bytes are refused, as are a piece whose length is not what its form and its count take,
a column of fewer or more pieces than its count or of no told length, and a list where a column
belongs: the message does not decode and the connection is closed. Pieces are written and
read one at a time, so a large message still goes onto the connection as it is encoded and is
decoded as it arrives. A page of a cube's cells (cube moves) is a column too: each piece is the
frame of up to 500 cells that the logs use for a write (`cell_frame`), in the writer's form and
no other, so a page is written and read a piece at a time and neither node holds it as bytes
beside its cells.

What CBOR itself allows is not narrowed: a tag before an item, and a byte string's length in
more bytes than it needs, are read as the library reads them, in a column as in every other
part of a message. So is a byte string sent in segments of no told length where a piece may be
longer than four kilobytes (a piece of a page's cells, a result's flags); a piece of numbers
sent so is refused.

**How much room an answer gets.** A column makes room as its pieces arrive, and by its count
alone no more than a megabyte. Where the node asking knows how many cells it asked for, the
answer is read within that: the values of more places than `ReadCells` named, or a page of more
cells than `CubeCells` asked for, are refused by their count before room is made. The leaves
beneath a cell and the result of a query have no count known to the node asking: they are
bounded by the frame (1 GiB) and by what a column holds of it (a number that is nought takes two
bits, so a megabyte of frame can be 96 MB of values; an answer that is mostly nought is that
dense by design). Only a node that has shown the cluster's secret can send either.

**Wire version.** Every connection between nodes begins with eight bytes each way, in a form no
release changes: the mark `SDBW` and the wire version as a 32-bit number, low byte first. The
wire version (4 in this release) names everything that follows (the handshake's messages, the
frames and every message in them) and goes up by one with any change to them. It is told first
on the one handshake that every link between nodes shares: consensus messages, snapshots sent a
piece at a time, forwarded requests, cells and cube moves. Two nodes of different wire versions
exchange nothing else:

* The node reached tells its own version, closes the connection and writes a warning to its
  event log that names both versions and where the connection came from (one line a minute,
  with the number refused since the last). It reads what the other node still sends for up to
  a second before it closes, so that the version it told arrives.
* The node connecting fails the request with the same message (`node b (10.0.0.2:7101) speaks
  wire version 5 and this node speaks wire version 4: nodes of different releases do not talk
  to each other. Run the same release on every node (a cluster is upgraded all at once).`) and
  writes it to its event log once a minute for that node. It does not connect to that node again
  for 5 seconds; requests for it fail at once meanwhile, with the message and no connection.
  It connects again at once when that node reaches it speaking its version.
* While a node's wire version is not known (at the start, after it could not be reached, and
  each time the 5 seconds end) one request connects to it and the others made meanwhile wait
  for what that one finds: a node of another version is reached by one connection, not by one
  for every request under way, and when the attempt fails without a version told the requests
  that waited fail with its error. A node known to speak this version is connected to by as
  many requests at once as there are.
* A node of a release from before the wire version sends no mark: the node it reaches closes
  the connection and says so in its event log (one line a minute, counted apart from the line
  about nodes of another version, so that neither keeps the other out of the log), and a node
  that reaches it has the connection closed before a version is told. That error names the
  ordinary causes first (`the node closed the connection before it told its wire version (this
  node speaks wire version 4): it is restarting or has no room for another connection, or it
  runs a release from before nodes told theirs`): a node of this release that is restarting or
  full closes the same way. A node that accepts the connection and sends nothing in time is
  said to be busy or frozen, with no word of releases (one from before the version closes at
  once).
* The versions are told before the secret is proven (what follows cannot be read between two
  versions). In a cluster without TLS, whatever answers at a node's address with another
  version is therefore named as that node in the message and left alone for the 5 seconds; it
  could as well not answer at all.

**Which node a connection is for.** A node is asked under its number, never under its name: the
one connecting says in its proof of the secret (inside what the proof is over) which number of
which cluster the connection is for, and keeps its connections and what it knows of a node by
number. The node reached compares that with what it holds at every request, not only as the
connection is opened, and again under the lock a consensus group is started with. Where it holds
another number, or is of another cluster with the same secret and names, it does nothing with the
request and says which number it is; the one asking takes it for a node it could not reach (a
write goes to another node, and is not one of which it is not known whether it was made). A
consensus message that carries a vote with a number known here as another node's is refused in the
same way; a number not known here passes, as a node added while this one was away may lead and is
to bring it up to date.
The node connecting says its own number too, and each side tells which nodes it knows to be declared
lost (see [One copy left](#one-copy-left)): a request of a barred number is never done, by whatever
name it comes.
Before a node has a number, a connection to it is for number 0, and carries nothing but the
question for its number (`Number`) and the giving of one (`TakeNumber`); it is not kept.

**How a node gets its number.** One node founds the cluster, `Cluster.CatalogNode`:

1. It asks every other node of its `Nodes` list for its number.
2. It numbers the nodes in the order of its own list and draws the cluster's id (the time, and a
   random number; above any it was told of).
3. It gives each of the others its number (`TakeNumber`), which is on that node's disk when it
   answers. A node refuses where a consensus group ran in the database's folder already or the
   folder holds data, where the node asking is not its own `CatalogNode`, where it was given a later
   number, and where its `Cluster.Shards` is another.
4. Once all of them have answered it writes down its own number. With that the cluster is founded,
   and it starts its consensus groups; the others start theirs with the first message for their
   number.

Any failure begins it again from 1, every quarter of a second, and the reason is in the event log
once. Until 4 no number counts for anything: another attempt replaces them. Every node must
answer, a majority is not enough: a `CatalogNode` that lost its data folder learns only from the
others, which refuse, that this is no first start, and would found a second cluster over the
first. The order the nodes start in does not matter, nor the order of the other nodes' lists. A
database configured later is founded in the same way, with the nodes the cluster has by then.

The `CatalogNode` sets up the catalog's group. Each of the first nodes of a shard sets that
shard's group up before a message reaches it, all with the same first entry, the group's members;
a node that is late, with that entry alone, gets no vote from one that has more.
So a shard has a leader though the first of its nodes died before it spoke to the others. The
first of them asks for the votes at once, and the others only after an election timeout: a new
cluster's shards are led by a node each.

A node added to a cluster that runs is given its number by `AddNode`. A node whose data folders
were emptied has none, and takes part in nothing (no group, no vote) until it is removed
(`RemoveNode`) and added again: its number of before gave votes that it knows nothing of.

**When a node serves a database.** Every request for it is answered `503`, before
who asks is looked at, as is a query of another database's that reads it, until the node's catalog was as far as its leader's one time: the node
leads the catalog and has applied an entry of its own, or has applied all that a leader which had
committed an entry of its own had committed when this node first took entries from it. Until then
the database is empty or half there, and its users are those of an empty one. That it was so is
kept in `raft/node`, so a node that starts again serves what it has though the others are down.
No chore runs on a node that does not serve the database. Why it does not is in the node's event
log, and not in the answer: anyone may ask, and the reason names the other nodes and their addresses.
A query sent on to the leader of its cube's shard that reads a database which that node does not
serve yet is answered `503` at once, with the node named, and is not sent again: that lasts for as
long as the node takes to be added.

To upgrade a cluster, stop every node, install the release on every node, and start them: a
node left on another release stays out of the cluster until it runs the same one.

## S2 implementation notes

* Peer protocol: length-prefixed CBOR frames over TCP, wire-version and shared-secret handshake, pooled
  connections. Messages: `Execute` (transaction on the catalog or a shard owner), `ReadCells`
  (`ReadCellsTelling` for a right a rule gives: each cell with whether it rests on one that has no
  value), `ReadTotal` (a cell at a total made for a query, told likewise where a right reads it),
  `ExecuteMdx` (pushdown), lock and two-phase-commit messages, and the Raft messages of each
  consensus group (the catalog is a Raft group of its own; transactions over several shards
  commit by two-phase commit: a shard's prepare carries the transaction's cells as one frame
  of cells at the ids their elements had on the node that ran it, and once for each element
  its name, type and hierarchy there, by which every replica finds its own element). See the
  `Msg` enum in `server/src/cluster/mod.rs`.
* The engine routes in `Database::execute` through the `Remote` trait; MDX reads foreign cubes
  through `CellSource`. A grid's cells are read from another node in batches; a rule batch that
  reads cubes led elsewhere (`DB()`) is evaluated once with those cells reading as empty while
  their addresses are collected, fetched in one round trip per cube, then evaluated for real
  (a grid of 200 rule cells over a remote cube: 200 round trips to at most 4). Which cells of a
  cube led elsewhere are non-zero is not known here, so a rule reading such a cube enumerates
  the area it reads within the query's region, and the slice cache is not used for it (its
  changes do not show in the versions).
* Placement of new cubes counts cubes per shard on the catalog node (cell statistics of
  remote shards come with S4 rebalancing).

## S3 implementation notes

* One openraft group per database for the catalog (all nodes vote) and one per shard
  (`Cluster.Replicas` copies). Raft messages travel over the peer protocol (`Append`, `Vote`,
  `PreVote`, `TransferLeader`, and `Snapshot` for the pieces of a snapshot). A leader that a
  change of members leaves out hands the group to the member with the most of its log
  (`TransferLeader`) before it steps down, so the group is not without a leader for an election
  timeout.
* The database is the state machine: group entry `i` becomes record `i` of the catalog or
  shard log, so applied state, checkpoints and recovery are unchanged. A rejected transaction
  is recorded as an empty record on every replica (deterministic outcome).
* Shard entries carry the catalog position they were validated against and the creation time
  of every cube they write. A replica waits for its catalog to reach that position and drops
  writes to cubes that were deleted or re-created since (they would have been purged), so all
  replicas converge; the shard record is tagged with the catalog position at apply time,
  which is where recovery replays it.
* A clear of a data cube (`Op::ClearCube`) is an entry of its cube's shard, not of the catalog,
  though it names no cell: only the shard's log says which writes came before it. (As an entry of
  the catalog it was applied by a node that lagged behind on the shard before the writes it was to
  clear.) What a node leaves out of an entry as it applies it, for a change of the catalog it has
  already, it leaves out of its own log too, and a lock is asked where the write is taken, not as a
  log is replayed: the node's logs open again.
* Leaders prepare transactions (placement of new cubes, validation) before proposing them.
  A shard's leader checks a write of its cubes against their rules on the data the rules
  read: where those rules read a cube that another node leads (through `DB`, directly or
  through other cubes' rules, or attributes rules give), those reads are sent to that node, as
  a query's are; this node's copy of such a cube may be empty or behind. Rules that read only
  cubes this node serves, and cubes without rules, are checked here alone.
  Callers follow `NotLeader` hints and wait out elections; writes without a quorum fail after
  15 seconds.
* Snapshots: catalog image (dimensions and cube definitions) or a shard's cells, built once the group's
  log has grown by `SnapshotAfterLogMb` and by the size of the last snapshot (or every
  `SnapshotEveryEntries`, if set); installing one replaces that state, restarts the database log after
  the snapshot index and writes a checkpoint. Cubes that survive a catalog snapshot keep their
  cells (cells of deleted elements are purged). A shard snapshot carries the catalog position it
  was taken at and is installed once the replica's catalog has reached it (a cube move waiting
  for that shard's copy is let through: the snapshot holds the copy). The consensus log is
  purged up to an installed snapshot only once the install is durable, so a node stopped during
  one starts where its database is and is sent the snapshot again.
* Membership changes. The nodes and the shard placement are catalog state
  (`SetClusterMembership`; before the first change, what the cluster was founded with), so every node, a
  joining one included, learns every address and where each shard lives. `POST
  /saltydb.AddNode {"Id","Address"}` (admin, any node): the new node, started with empty
  data folders and a configuration naming the existing nodes and itself, is given its number,
  joins the catalog group, fills
  shards below the replica count and takes replicas over from the fullest nodes until it
  holds about as many as the others; each group change adds it as a learner first and makes
  it a voter once it has caught up, so quorums hold throughout (a node that runs without a
  database's folder counts for none: see below). `POST /saltydb.RemoveNode
  {"Id"}`: the shards the node held get another replica first, then it leaves every group
  (a leaving leader is still addressed, and let in by the others, until every group has
  committed the change) and its process can stop. The catalog's group takes the nodes
  that join first, as they learn from the catalog which shards they hold, then the shards' groups
  are changed, and the nodes that leave go from the catalog's group last: they may lead a shard's
  group still, and learn from the catalog that they leave. A shard's leader that is none of the
  nodes the shard is placed on now is looked for among the other nodes. A node that gets the
  catalog as a snapshot takes up the membership in it as it does from an entry. Each node watches a node on its way out until
  every member of every group has applied members without it, and answers it no more from then
  (but for the members of its groups, by which it shuts its own members down), unless its own
  configuration names it. Which nodes are on their way out, with their numbers and addresses, is
  kept in `raft/node`: a node started again reaches them and answers them until then. Those that
  have left are kept there too, by number and name: a node that was down as it was removed, and
  comes back after the others were started again, is told the members of its groups by them, and
  nothing else (a node added after it left does not know it). A node that is refused as a stranger, being neither in the configuration
  nor in the catalog of the one it speaks to, is asked for among the others (`Nodes`), and let in as
  it tries again where one of them knows it: a node on its way out that is unknown to one that
  started meanwhile, and a node added, which may lead the catalog, that is unknown to one that was
  away while it was.
  **AddNode** first asks the node at the address for its number: one that does not answer, or whose
  folder is a node's already, is refused before anything is changed. Then it reserves the next
  number: the membership is recorded with a higher counter and nothing else changed, in the
  catalog of every database the cluster is founded in, by name. Only then is the node told the
  number (`TakeNumber`), with the membership it will be one of, and only once every catalog has
  recorded that one are the groups changed. So a number is told to one node, once: a node cut off
  from the others can reserve none, one held up after it reserved one tells a number that nobody
  counts and that the catalogs refuse, and of two that reserve at once one is refused and begins
  again. A number whose adding failed is not used. (Told before it was reserved, a number could be
  given out by a node that had missed that it was in use before; its second holder, with an empty
  log, gave its vote for the second time.) Numbers end at 65,535, as a transaction's id has 16 bits
  for them: `AddNode` uses two, `RemoveNode` one, any other change of the nodes one.
  A node that is one of the cluster's already is told no number: where it holds the one the cluster
  knows it by, what is left of its adding is finished, and else it is refused (`400`): remove it,
  empty its data folders, add it again.
  It is also how a node's new address is recorded. A node is connected to at the address the
  catalog has for it, and where that fails, whatever it was that failed, at the one in the
  connecting node's own list: another node may answer at the first by now, and says so in the
  handshake, as the connection is for a number. The one that led to it last is tried first. A node
  that starts at another address than the recorded one asks there for its own number before it
  listens, and does not start where it is told: its folder is a copy of a node's that runs. (Not
  seen: a copy at the same address, or one started while the other is stopped.)
  A change is worked out from what the catalog records, by a node that has the whole catalog and is
  named in it: what a node was told as it took its number may never have been recorded.
  One that failed halfway is finished by asking for it again, through any node: every catalog is
  brought to the newest membership recorded, one that has yet to get the change before it
  included, and every group to its members. The next change of the nodes does so too. Databases
  that are not founded yet are left out.
  A group that cannot be changed keeps no other from it, in its database or in another: the answer
  (`503`) names those that were not, with the reason. A node that left and that such a shard still
  counts stays in the group of that database's catalog until the shard can be changed, unless it was
  added again under another number.
  **Two copies of a shard** (`Replicas` 2, or a cluster of two nodes) are no protection against the
  loss of one: a majority of two is both. The shard commits nothing without the lost one, the change
  of its own members neither, so `RemoveNode` and `AddNode` do not mend it, though the other copy has
  every entry that was committed; and every later request to change the nodes makes its change in the
  other groups and ends in `503` for that shard. In a cluster of two nodes that is so of the catalog
  too, and no node can be removed. An administrator can have it go on with the copy that is left: see
  [One copy left](#one-copy-left).
  A node that lost the folder of one of its databases (the
  folders of the others say that it had it), or that does not have one another node has, refuses a
  change of the nodes (`503`): that database would go on with the nodes of before.
  So does every other node, where the change would leave one of that database's groups without a
  majority that has it, or give the node that lacks it a group to take over: a group goes by its new
  members as soon as the change is in its leader's log, so it would commit nothing any more, the
  change included, and take no other. Every other node is asked first for its number and its
  databases (`Number`), and one that does not answer for its number whether it runs without it.
  Nothing is recorded then, and the answer names the node, the database and what to do: remove that
  node first, which is never refused for its sake. Of three nodes one of which lacks a database, no
  other can be removed; a fourth can be added.
  A node that does not answer at all may be down for a while, or have lost what it had and not start
  any more: nobody can tell. So a change that would take a group's majority of members that answer
  from it is refused too (`503`), with nothing recorded; the silent node is asked again for 4 s
  first. It is itself removed at any time. Before a leader changes its group's voters it waits for
  most of the new ones to have answered it within the last second, for as long as a write waits
  (15 s), and refuses the change otherwise: a node may have gone silent since, or the change be one
  the catalog has from before. The group goes on with the members it has, and the request, sent
  again, finishes it.
  Every change of a group's voters is two entries: the voters of before and the new ones, both, and
  once that is committed the new ones alone. The consensus library leaves the first out where every
  majority of the old voters meets every majority of the new ones: a group of two that gave one of its
  copies to a third node, or took a third in, committed the change and all after it without the node
  it left or put beside, whose log said for good that nothing is committed without it. With both
  entries a copy that every majority needed has the change in its log before anything is committed
  without it. A change left halfway is ended the same way, whatever voters it was to.
  A membership says which cluster it is and
  the next number to give (`cluster`, `next`), and every change raises that counter. The catalog
  takes a membership of its own cluster with a higher counter only, and no number goes from one
  node to another: of two changes made at once through two nodes, the later is refused and worked
  out again. Of the memberships several databases have, the one with the highest counter counts. A node takes up
  one with a lower counter than it knows no more: a node that joins reads those of before it was
  added in the catalog's log. A group's leader changes its members only to what its own catalog
  records, one change at a time.
  A node that gave a shard up keeps a stale copy that no read is served from; its member of
  the shard's group is shut down once the group has committed the change and the catalog
  places the shard elsewhere (a follower voted out, which hears nothing from the group once
  its leader has the new members, a few election timeouts after the joint members commit;
  left running, it kept calling elections). It takes no consensus message for the group after
  that, calls no elections, and is no leader hint (requests for the shard through that node go
  to the group's new leader), and starts again from its log if the shard is placed back on it.
  A follower voted out that never learns the change committed (cut off while it was made, or
  its leader moved on to the final members without telling it) learns it from the catalog,
  which every node follows: while the catalog places the shard elsewhere, the node asks the
  members the catalog names for the group's members as they applied them (`GroupMembers`, once
  every few election timeouts), and shuts its member down once one of them has members that
  leave it out (members that still count it, the joint ones on the way, keep it running: its
  vote may be needed; so do members from before those the node itself knows, told by a node
  that is behind). A member its group's leader writes to is never shut down: a node a shard is
  placed on again reads that it gave the shard up in the logs it is brought up to date with.
  From the moment the catalog places the shard elsewhere, a member that hears from a leader calls
  no elections until it is shut down, or until nobody says that it is left out and it has no
  leader: a vote for itself in a later term, saved in that time, deposed the group's leader once
  the shard was placed back on the node. (Since then a pre-vote comes before, see "Consensus and
  failover"; the others may still agree to one while the group changes its members.) A shard placed back on a node
  whose member is still being shut down is started there once that member has applied what it had
  begun. A removed node's member of the catalog's group is shut down the same
  way once the catalog's members leave the node out (its process is meant to stop; left
  running, it called elections and its own term rose). A node removed while it was down or cut
  off is sent neither: after 16 election timeouts (4 s) without a leader, and again after as long, a
  voter asks the group's other members
  the same question, and shuts its member down where members
  that came after those it knows leave it out. Of the catalog's group, that is a removed node: its
  event log says so, with an error, and what is to be done before its folders are emptied. Of a
  shard's, it may be one of the cluster's still (the shard given to another node and back while it
  was cut off, the group yet to be changed again): it warns that the member is down until its group
  takes it in again, and says nothing of the folders, which hold good copies. A group the catalog
  places elsewhere while it is asked about is asked about once more. A removed node still answering requests
  serves its catalog as it was when it left. A
  node that does not lead a group never takes itself for the leader from an old vote, nor a
  node the group's committed members leave out. Consensus groups a node is newly placed in
  start when their leader first writes to them. Followers may
  lose unsynced log entries on a crash (`SyncMode: Never`): the leader sends them again (openraft's
  `allow_log_reversion`; without it a leader stops on finding a follower behind what it
  acknowledged).

### One copy left

`saltydb.DeclareNodeLost` (`cluster/lost.rs`, `copies.rs`, `alone.rs`, `lineage.rs`): an administrator
states that node L is gone for good, and every group that lost its majority with it goes on with the
one copy left, on node S.

**Which copy can go on.** S may go on alone if every set of voters in the last members its log has,
committed or not, has S in it and at most two voters. While such members are in force nothing is
committed that is not on S's disk. To leave them the group first logs the old voters and the new
ones, both, which the old ones commit too, so S; the new ones alone are logged only after that. So S has
that entry before anything can be committed without it, and its last members then have a set without
S, or one of three, and do not pass. That is why every change of voters takes that step (see above).
Two copies of one group can never both pass; it is checked all the same, as is that no copy that is
told is further. A learner does not pass, nor a copy that was being sent a snapshot, one whose group
stopped or whose database is damaged, or a node the catalog's log has removed. Copies that do not run
(the shard was placed elsewhere) are read from their files.

Two cases in which S may lack what it acknowledged: a log written under `SyncMode: Never` and a start
since, and an end of it that was damaged and cut away. Both are kept in the group's folder (the files
`unsynced` and `cut`), so a start in another mode forgets neither. Both are over once a leader that has
committed an entry of its own finds S's log as far as that, or S has led and applied one. Else the request is refused, unless
its confirmation says that changes may be missing.

**How it goes on.** The consensus library changes members through a leader only, and S cannot be
elected. But a member takes what a leader sends it. S sends its own member, through the library's
`append_entries`:

1. An append without entries, with the vote of a leader in the next term. S follows it from then on,
   and a leader L could send it nothing more: S's log has an end that stays.
2. That end, and the members, are looked at once more; for a catalog L is looked for once more, and its
   number barred in S's folder.
3. One entry after that end: the members are S. No learners.
4. S calls an election, is its own majority, and with its first entry commits all before it.

A group that does not count L (any more) is left as it is, and the same is looked at in 2: a
request that was sent twice may come to S late, when the group has a new second copy.

No file is written but by the library, and no group is stopped. The leader's number in 1 and 3 is
2^32 and S's own: a number no node has (they end at 65,535). S's own would make S a leader at once, L may
have asked for votes in that very term, and two nodes that each did this would write different
entries under one id. The entry's term is above any L can have logged in: every leader of the group
needed S's vote. So S refuses L its vote by the logs alone, whatever becomes of the bar. An append that
is refused for a later vote begins again from 1. A crash leaves the entry whole or not at all.

**What was under way.** A cube's move and a transaction over several shards are held by the shards'
logs, and decided by the catalog's (see [Placement](#placement)), so they end as they do when any node
dies: S finishes what the catalog decided, and has the catalog record an abort, after 30 s, of what
it did not. A cube that was closed for a move takes writes again by then, on the shard the
catalog has it on. One thing needs more: the catalog on S cannot apply a cube's switch before S's
copy of the cube's new shard has the cells, and where L had them committed and S was not told, that
shard has them applied only once it goes on alone. So such a shard does not wait for the catalog to
have *applied* the record of the loss: that it is committed in S's log is enough (or, in a cluster of
two, that S is all the catalog has, and L barred). It is told so while the loss is being recorded, or
goes on together with S's catalog.

**Positions of a log that are gone.** The groups name positions of each other's logs: a switch the end
of the cells in the new shard's log, a shard's entry the entry of the catalog it was made on. S applies
neither before the other log is that far. All of these were committed, so they are in the log of
whoever leads that group, unless it went on with a copy that lacked its last changes. Then nothing
would ever come to those places, as writes wait for the catalog and the catalog for the shard. The leader of
such a group fills its log up with empty entries as far as is waited for (`cluster/gaps.rs`; a
warning in the event log says so). What was at those places is what the confirmation said may be missing.

Where S has applied the switch already and lost the end of the shard's log only (each log is a file of
its own), nothing waits, and writes at the places up to the one the switch names would be taken for
those of an earlier stay of the cube, and left out. So would every entry up to where S's database has
applied the group's log, were that further than the log itself. So whoever comes to lead a shard fills
its log up past both before the first write, and the leader of the catalog does so for the catalog.

Nor does such a shard take up who owned its cubes: a transaction may have read, or a move copied, what the
copy lacks, and "where was this cube last written" compares places of two logs that parted. Their
writes, and the end of the move, are refused, and nobody waits for them. (A file in the group's folder,
`unheld`, says so until S has led the shard and let go of them, also where S is started again before.)

**The bar.** `ClusterMembership.lost` lists the nodes declared lost, each with who, when and a random
mark, and only grows: the catalog refuses a membership that forgets one or has its number among the
nodes. Before a catalog without a majority can record it, the bar is in `raft/node` of S's folders. A
node knows it before it listens. The first database's folder that has it bars L, though another's
cannot be written: the request then ends as one that is barred and not finished. Each side of a
connection tells its number and its list inside the proof of the secret, and judges by itself:

| The two lists | Then |
| --- | --- |
| one begins with the other (or they are the same), and neither number is in them | they go on: one is only behind |
| one begins with the other, and one side's number is in it | that node is out: the other refuses it, and it takes itself out |
| neither begins with the other | the cluster came apart: both refuse, for good, and nobody is out |

A node that finds itself out writes that into `raft/node` of all its databases, shuts its groups down
and answers `503` for every database; started again it starts no group. A node that starts asks the
others once before it serves anybody. Every node looks once a minute at the addresses of the lost: one
that is back is told, and two sides find out about each other, though neither counts the other.

**The request**, on the node asked. It passes over every step that is done, so it is repeated after a
crash, through any node.

| Step | A crash right after leaves |
| --- | --- |
| The other nodes answer, have every database, and look for L for 10 s; every node tells its copies; the groups are planned, or the request refused. A preview ends here | nothing |
| **The decision**, after one more look. A catalog without a majority (a cluster of two): the bar in S's folder. Else: the record in the first catalog, which a majority takes | L barred |
| Catalogs without a majority go on alone, one after the other | some do; L barred |
| The cluster without L, L among the lost, each shard that goes on alone placed on its S: recorded in every catalog | the newest record counts, and the others are brought level. (Where no answer to the first record comes, the nodes are asked for 5 s whether one knows L as barred; if none does, the answer is that it is not known) |
| Those shards go on, each on its S, which does it only once its own catalog says that L is lost, by an entry that is committed there | the rest stands still as before |
| Every group gets its members, as after any change of the nodes | finished |

Of three nodes or more a majority of the catalog records the loss, so two sides cannot both do it. In
a cluster of two they can, if each node is told so while they do not reach each other: it cannot be
prevented, only shown (the table above), and one side's changes are lost. `AddNode` is refused while a
group counts a lost number; `RemoveNode` is not, as it may be what is needed to finish.

## Staging

| Stage | Contents | Result |
| --- | --- | --- |
| S1 | catalog/shard split, per-shard logs and checkpoints, placement planner, shard executors with NUMA pinning, single process | multi-shard single machine, NUMA-local data |
| S2 | peer protocol, multi-node configuration, routing, MDX pushdown, remote cell fetch | data spread across machines |
| S3 | Raft for catalog and shards, replication, failover, membership changes | survives node loss, grows and shrinks |
| S4 | online cube moves / rebalancing, cross-shard 2PC (done, see storage-and-recovery.md) | elastic cluster |

Each stage keeps the REST blackbox suite and the reference probe green.

## Sandboxes

A sandbox is catalog state: its changed cells are written through the catalog's consensus
group and every node holds them. A read through a sandbox lays those cells over the cube's
own cells, so it runs where the cube's cells are: a query sent to another node is pushed to
the leader of the cube's shard together with the sandbox's name and the revision the asking
node saw, and the leader waits until it has applied that revision. A single cell read through
a sandbox on a node without the cube's cells is sent to the leader the same way. Publishing writes the
changed cells and empties the sandbox in one transaction across the catalog and the shards. The
node that takes the publish works it out first, on its model, into the cell writes and the
discard it comes to (the cells a rule calculates left out: `Op::PublishSandbox`); those are
what the groups take and every node applies, so no node decides the rules' cells again. The
decision is exact at the prepare: the leader of each shard checks the writes as it takes the
prepare, as it checks a write of the shard (a cell a rule has come to calculate since the
publish was worked out refuses them, the transaction is aborted everywhere, and the publish is
worked out again, up to 16 times), and the replicas and the commit apply what the leader took
without asking again.

On a single node a write into a sandbox does not change the model: it holds the database's gate
shared and the sandbox's own lock, is logged to the catalog log and goes into the sandbox in
place, so cell writers and the writers of other sandboxes go on meanwhile. On a cluster the
catalog group applies its entries one after another as before.
