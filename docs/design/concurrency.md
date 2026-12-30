# Concurrency: locks, hops and thread-locals

What a contributor needs before touching code that takes a lock, crosses to another thread, or
reads per-request state. Written from the code as of the overnight debt work of 2026-11-21; where
the code changes, change this.

## Lock order

Take locks in this order, never the other way round, and release them before waiting for anything
that may need one of them:

1. `Database::gate` (shared by every cell write, exclusive for a model change).
2. The commit locks of the cubes written (`Cube::commit`), **in cube-name order** (`NameKey`).
3. A cube's cells lock (`Cube::store`), then its owner (`Cube::owner`).
4. Caches' mutexes (consolidation caches, slice caches, rule caches): innermost, held briefly,
   never while calling back into the engine.

What each holds them for:

* **A cell write** holds the gate shared and its cubes' commit locks while it gives its record a
  place in its shard's log (`Wal::take_encoded`) and applies its cells; it then lets the commit
  locks go and writes the record to the file (`Wal::write_taken`) with the gate still shared, so
  a checkpoint finds every record applied in the file. The place is taken under the cubes' locks:
  the log holds a cube's writes in the order memory took them. A write to the file that fails
  after the cells went in takes the database out of writing (`Database::break_down`) until a
  restart replays the log. A write of several shards goes through the catalog's log, and is
  written to the file under the locks: the next writer of those cubes tags its record with the
  catalog's last position in the file. Before it is acknowledged a write waits for the catalog
  to be on disk up to the last record it depends on (`Wal::dependent_lsn`): writes into
  sandboxes are logged aside (`Wal::append_encoded_aside`) and not waited for; the record names
  that position (`LogRecord::depends`), and recovery leaves the record out only when that one is
  missing.
* **A model change** holds the gate exclusive while it writes its catalog record to the file,
  takes the commit locks of the cubes it writes and publishes its model; it then downgrades the
  gate to shared and applies its cells. Writers of other cubes go on with the new model while
  its cells go in; writers of its cubes, and queries that read them, wait for its commit locks.

Logical locks are separate: cube ownership by a transaction (`acquire_owner`, waited for with a
timeout) and the named locks of `Synchronized`. Waits for them are written down while they last;
a wait that closes a cycle fails at once with `Error::Deadlock` (`core/src/deadlock.rs`) and the
server writes a `Deadlock` fault report.

## What may be held across a hop

A hop is work handed to another thread that the caller waits for: a shard executor's `run`, a
remote call to another node, a `std::thread::scope`, the blocking pool.

* **Nothing that the other side may want.** A writer applies its cells on the shard's executor
  while it holds its cubes' commit locks, so a job on that executor must never take a commit
  lock. An MDX query takes its snapshot (which pauses the cubes' writers for a moment) on the
  request thread (`mdx::take_snapshot`) and reads it on the worker (`mdx::execute_taken`);
  architecture A1 is what happens otherwise.
* Remote calls are made with no engine lock held.
* Raft log writes and fsyncs run in `block_in_place` on the consensus runtime (`server/src/raft.rs`
  `on_disk`), so a slow disk does not hold the runtime's other groups.
* A request runs on a thread of the runtime's blocking pool (`Server.RequestThreads`), and a
  streamed body is written on another of them. Requests that change data hold at most three
  quarters of those threads; one beyond that waits without a thread, so that reads and logins are
  not held up behind writes that wait.
* Parts of one work (scans, kernels, merges) start through `par::spawn` inside a `par::scope`.
  They run on the threads of one pool (`saltydb-part`, twice the processors at most, a thread ends
  after ten seconds without a part). A part the pool has no thread for runs on the calling thread,
  there and then: parts must not wait for each other.
* What waits for other nodes (the shards of a transaction, the renewals of a shard's leases,
  questions to several nodes) is done with `par::together`, on threads of another pool, which take
  no processor. The reads of a `$batch` are whole requests: `par::requests_together`, on a third
  pool (four times the processors, at least 32). In both the caller does its own share, and
  whatever no thread has begun: nobody waits for a thread to begin, which takes 50 ms and more
  where the processors are all taken, nor for one that another work holds.
* The leases of cubes owned elsewhere are renewed a shard at a time beside each other
  (`par::beside`, on the threads that wait for other nodes), and no round waits for a shard whose
  leader does not answer: it is left out until its renewals are over.
* The threads that answer the other nodes, and those that compress large responses, are kept too
  (`server/src/thread_pool.rs`).

## Threads that are used again

Every thread above does one work after another, of one user and then of another. What a work has
in a thread-local must be gone when it ends, also by a panic:

* Set it for a scope (`Scoped`, `ScopedRef`), never with a plain set and a reset after.
* Enter it in the list of its crate (`core/src/kept_threads.rs`, `core/src/rules/mod.rs`,
  `ti/src/run/extensions.rs`, `server/src/kept_threads.rs`), with how it is told that it is as on
  a new thread, and give it a row in that list's tests. In a build with assertions every kind of
  kept thread looks through the lists when a work is done, and stops the program where something
  was left. A thread-local that stands in no list and is not said to be harmless, with the reason
  (`server/src/kept_threads/tests.rs`), fails a test.
* If the parts of a work need it, it goes with `context::Carried`.
* What a thread keeps on purpose from one work to the next is kept by all it depends on: a cube by
  its own number (not its name or address), its data by the version read **and** its dimensions, a
  model by its generation. A model that is being staged has a generation of its own at every
  change (`stage::stage`), the cells of an attribute cube included, which are a dimension's; it
  shares none with the model it was copied from. Who is in which group, and what the groups have
  in a security cube, is kept with that cube by the version of its cells, never of a
  transaction's own copy, and by group: whose request it is, is asked of the memberships.
* A generation says that nothing at all has changed, and a load that adds elements and writes their
  cells in turn has a new one at every step. So what costs more than a look at a few dimensions is
  kept by what it rests on, not by the generation (next section).

### What is kept about rules, and by what

| What | Kept by | Found again |
| --- | --- | --- |
| What a cube's rules lead to (`REACH` in `core/src/rules/deps.rs`): the cubes, their places in the model, the dimensions of them all | which rules there are (`Rules::stamp`), which cubes over which dimensions (`Cubes::shape`), and the rules asked about | when rules are set, or a cube is made or deleted |
| Whether any rules read the clock (`ANY_CLOCK`) | `Rules::stamp` | when rules are set |
| The structure rules depend on (`STRUCTURES`): one number of the versions of those dimensions, which cube has which of them, which cubes they are, and the rules; and, where rules give one of those dimensions aliases, of which aliases they give | the generation, the cube's number, the rules (the last part is asked each time) | at every generation: a look at each dimension once, however many cubes have it, and at the number of each cube |
| Compiled rules (`CubeRules::compiled`) | that structure; and where it is another, taken over if the model tells their compilation the same (`Told` in `core/src/rules/facts.rs`) | when a name they ask for may mean something else, a cube is made or deleted, or attributes come to be given by rules; where rules give aliases, also at the model published after what those rest on has changed |

Why no model is given what is another's:

* The numbers of `core/src/model/kept.rs` and the versions and `names` of a dimension are each taken
  from one count of the process at every change that matters, and go with the copy of a model. Two
  models with the same one hold the same there, whichever they are: a staged model, the one it was
  copied from, a sandbox's view, another database with the same names. What a transaction changed and
  gave up (rolled back, failed, or one set of several that failed) has numbers nobody has again. The
  maps can be changed only through functions that renew them.
* What rules lead to is told from their texts (`Facts`), so it rests on the texts and the cubes alone,
  not on whether some rules compile in the model at hand.
* A compilation asks the model for the cubes named, for attributes given by rules, and for the
  meaning of names in the dimensions of those cubes: which element, of which type. `Dimension::names`
  is another number after any change that may change a meaning. An element added, an edge, a weight,
  an attribute's value change none but that of the names given: those are kept by a hash, the last
  32 with the number that stood before each, and compiled rules are taken over only along that line,
  and only if the text asks for none of them. A dimension changed in another transaction from the same
  state is on another line. Where a change fails half way, nothing is taken as known.
* An alias that rules give is looked up in the database's model as published last, not in the model
  that is compiled for: a transaction that adds an element does not find the alias rules give it, and
  everybody does once it is committed, though no dimension has another version then. So the structure
  and `Told` hold a number of the aliases (`Dimension::aliases_from`), for the dimensions whose rules
  give an alias attribute and for no others. It is asked for once in every model published, and is
  another where anything the aliases rest on is another than when it was given: the structure of the
  rules that give them, or the data version of a cube those read (`CubeRules::published_at`). So an
  element of another dimension, a subset or a sandbox leaves compiled rules and totals as they are, and
  so does a write. An alias that comes from a cell written later is found by compiled rules at the next
  change of the model, of whatever kind, not at the write. Where it cannot be told (the clock; a cube of
  a shard that not every node of a cluster holds) the number is another in every model.
* Compiled rules are everybody's, so what compiles them looks aliases up in the cells of now, also amid
  a query that reads an older snapshot or was told cells of other nodes before. A change of the model
  that writes cells the aliases may come from as well is published once they are in, the gate held
  alone until then, not before them (`aliases_come_from`). And a thread of a cluster's node without a router (one that
  applies the catalog's entries) has a number of its own where the aliases rest on another node's
  cells: it reads this node's copies alone, and what it compiles is no reader's.
* While aliases are worked out (`ASKED`, carried to the threads that do part of it) names are looked up
  without those that rules give, and the number is one of its own: what is compiled and added up then is
  not found by who reads the same cubes, and has a place of its own. The cells read are not left to
  the evaluation in which the alias was asked for, either.
* A model's aliases are its own before its sandboxes are looked through (`Database::publish`, and as
  recovery replays a change): which changed cells a rule calculates is asked by them. On a cluster they
  are not asked where cells of a cube give the aliases (`aliases_settled`): the nodes have those at
  different moments, and would keep different cells. All are kept, and a read shows the rule's value.
* Values (totals, sets of cells, leaves) are kept by the structure and the data's versions, as they
  were: an element added is another structure to them.

What it holds: per thread at most 4,096 entries of each table, and none is added by a step of a load
but in `STRUCTURES` (32 bytes); per cube with rules three compiled forms at most, most often one
  shared (the database's models have one place, those staged or shown in a sandbox another, so that a
  long load and the readers beside it do not take turns compiling, and the work on aliases, with that
  of a cluster's node by itself, the third).

`core/tests/load_work.rs` counts the work of such loads, `core/tests/thread_leaks/links.rs` reads models
that differ in one part of a key alone, and `core/tests/load_in_turns.rs` measures them.

`tests/thread_leaks` of the engine and of the server ask the same of whole requests: one after
another on one thread, and many at once on few, each answer against the one given alone, for
users who share groups, have one of their own, or change them between two requests.

## Thread-locals

Per-request and per-evaluation state lives in thread-locals. A thread that serves a request
**does not inherit** them from the thread that hands it work: whoever hops must carry what the
other side needs, and code that reads one outside the scope that sets it gets the default.

| Thread-local | Where | Set by | Default outside a scope |
| --- | --- | --- | --- |
| `PRINCIPAL`, `SESSIONS` | `server/rest/mod.rs` | `RequestScope` (each request, and the stream thread re-enters it) | nobody: no rights (architecture A11) |
| `NOT_READ` | `server/rest/mod.rs` | `noting_not_read`: why a request could not read what it shows as nothing | not noted |
| `PUT_OFF` | `server/rest/ended.rs` | `sessions_put_off`: what a change set does to sessions once it is over | done at once |
| `PLAIN`, `COMPACT`, `BUF` | `server/rest/mod.rs` | the rendering of one response | off / empty |
| `PLACE` | `server/admission.rs` | `Admission::enter` | not admitted (waits are not counted) |
| `CURRENT` (cancellation token) | `core/src/cancel.rs` | `cancel::install` around a request or chore | not cancellable |
| `ACTOR` | `core/src/audit.rs` | the request's user, for the audit log | none |
| `READ_AT` | `core/src/cube.rs` | `Snapshot` / `Taken::install` | reads the latest state |
| `READ_PIN`, `CURRENT_HOLDER` | `core/src/database/mod.rs` | `ReadPin::run`; a transaction's lock holder | no pin; no holder |
| `CURRENT_SHARD` | `core/src/executor.rs` | a shard executor's worker | none (a call to `run` hops) |
| `STACK_FLOOR` | `core/src/lib.rs` | the stack guard of deep evaluation | no guard |
| `DIMS` | `core/src/model.rs` | a model's dimension lists, cached per thread | rebuilt |
| `STATS`, `DEPTH`, `READS`, `CHAIN`, `SNAPSHOT_READS`, `REMOTE_MEMO`, `REACH`, `DELTA`, `IN_PROGRESS`, `SEEN_SEEDS`, `SPLITTING`, `FLYING` | `core/src/rules/` | rule evaluation of one query or write | empty |
| `FOR_A_RIGHT` | `core/src/rules/mod.rs` | `for_a_right`: the cells read decide a right, and must not rest on one without a value | off |
| `ACTIVE_TOTALS`, `FOLLOWED`, `ASKING` | `core/src/rules/` | the totals being worked out, or asked whether they rest on a cell without a value | empty |
| `UNDEFINED`, `UNTOLD` | `core/src/rules/mod.rs` | counts of the cells without a value that were read, asked for as a difference | any number |
| `NAMED_SETS_MADE`, `INLINE_SETS_KEPT` | `core/src/mdx/eval/mod.rs` | counters of one query (measurements) | 0 |

The rules' thread-locals are re-entrant only as the rule evaluator nests them; a rule kernel run
on a scan thread reads none of them (architecture A4 lists where that bites). Carrying the request
context explicitly instead of in thread-locals is architecture A4 and B3.
