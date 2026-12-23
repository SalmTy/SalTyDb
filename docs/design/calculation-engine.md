# Calculation engine and cell storage

Production models hold cubes of tens of GB. That rules out anything that copies a cube or
scans all of it to answer a query about a small part. This document records where the engine
stands, what we learned from measurements and from published designs, and the architecture we
are moving to.

## Where it stands

* **Storage.** Each cube's numeric cells are a hash map of recent writes (zero marks a removal) over
  immutable sorted runs, shared by reference (newest wins). Full buffers (64Ki cells) are frozen
  and sorted, and runs merged in tiers, by one writer at a time without the cube's lock. Runs
  carry a Bloom filter (about 10 bits per cell), so lookups of absent cells skip them. Region
  scans narrow each run to the key ranges of the requested ids, from the most significant
  position down. String cells stay in a hash map. Prior values: the values writes replace are kept
  while snapshots are open.
* **Checkpoints and consensus images** are framed (a header, then chunks of 64Ki cells per cube,
  each with a checksum): written from the stores' shared runs without copying cubes, and loaded
  a frame at a time.
* **Transactions** write into an overlay over the cubes they own (no copies).
* **Slices.** A query's grid of consolidations is computed as one slice. Per dimension, each
  leaf is mapped to the requested elements it rolls up to. Each stored leaf, or each non-zero
  rule leaf, is then visited once and added into every requested cell it belongs to.
* **Incremental slices.** Computed slices are cached per cube. A cached slice is brought to a
  newer version from a bounded list of recent changes (cell and old value), adding
  `(new − old) × weight`. For rules whose leaves read only their own cube at fixed offsets, plus
  other cubes that have not changed, only the leaves a changed cell can feed are re-evaluated.
  Otherwise the slice is recomputed. Slots are locked only while a slice is brought up to date.

Measured (load test, 6-core laptop, 21 client threads):

| | Before slices | Slices | Incremental slices | Now (lock-free scans, prefetch; 3-node cluster) |
| --- | --- | --- | --- | --- |
| Rule query alone, cold cache | 45 ms | 17 ms | 0.45 ms after a write | |
| 8 concurrent queries + a writer | 145 ms | 60 ms | 2–10 ms | |
| Mixed load, queries/s (single node / cluster) | 15 / 20 | 15 / 20 | 31 / 62 | 454 / 570 (p50 11 / 8 ms) |
| Mixed load, writes/s (single node / cluster) | 5,200 / 3,300 | 5,600 / 3,600 | 9,000 / 7,100 | 5,800 / 3,200 (20 cells each), plus 4,350 / 3,060 process runs/s |

Under the mixed load, queries and writers share the CPU, and writers are not throttled: when
queries got cheaper, writers took the time. Prioritizing reads under saturation is on the plan.

## What published designs do

Both research passes are summarized here. Product details come from public documentation only.

* **Planning engines compute consolidations on demand over leaf cells and cache the results.**
  They invalidate a cube's whole cache on any write, or a whole partition at best. Jedox's cache
  (a cache barrier, cleared per cube and by rule links) is one example. Our versioned slices with
  deltas already do better than invalidation.
* **Analytic stores** (Essbase ASO, Druid, ClickHouse) keep data in **immutable, sorted,
  compressed runs**, with small mutable layers merged in the background. Essbase ASO adds each
  load as an incremental slice that is summed at query time, and merges slices later.
  * [ASO data slices](https://docs.oracle.com/en/database/other-databases/essbase/21/essdm/data-load-differences.html)
  * [Druid segments](https://druid.apache.org/docs/latest/design/segments)
* **Block storage** (Essbase BSO) gives a dense block to each populated combination of sparse
  members. It is excellent for co-populated dimensions (periods × measures) and wasteful
  otherwise. Zhao, Deshpande and Naughton (SIGMOD 1997) is the basis for computing many
  aggregates over chunks in one pass.
* **Sparse hash maps** are about 29–57 bytes per cell for a u128 key and an f64 value, with
  1.5–3× peaks while they grow, no order and no pruning. Sorted columnar runs with bit-packed
  coordinates are estimated at **9–14 bytes per cell**. With a dense period tail it drops to
  about 9 bytes.
* **Persistent tries and copy-on-write trees** carry 30–65 bytes of overhead per entry: too much
  at 10⁹ cells. **Per-element bitmap indexes** cost about D × 2 bytes per cell, which is more
  than the data at 10 dimensions, so build them only lazily for selective, non-leading dimensions.
* **Hierarchy-ordered element numbering** (Markl and Bayer's multidimensional hierarchical
  clustering, and UB-trees) number the leaves in depth-first order of the primary hierarchy. "All
  leaves under C" then becomes one contiguous id range, so a region is a box of ranges that a
  sorted store can skip-scan instead of filtering everything.
* **Incremental view maintenance.** Weighted sums are linear, so `(new − old) × weight` is exact
  (DBSP's Z-sets, [VLDB 2023](https://www.vldb.org/pvldb/vol16/p1601-budiu.pdf)). Rules and
  dimension edits are the non-linear parts and need dependency mapping, with conservative
  fallback.
* **Materialized mid-level aggregates** (Harinarayan, Rajaraman and Ullman's view selection, and
  ASO aggregate views) help repeated top-level totals on cubes without rules, at a write cost. We
  defer them.

## Target architecture

### Storage: partitioned, sorted, columnar runs with a mutable buffer

1. **Element ordinals.** Number each dimension's leaves in depth-first order of the primary
   hierarchy, so the leaves under a consolidation are one key range. Done, per store (see
   below).
2. **Keys.** Keep the packed u128 keys. Order dimensions by how often queries constrain them
   (most constrained first), and put co-populated dimensions (periods, measures) last.
3. **Partitions.** A cube is split into 2^k partitions (about 4–16 per core) on its leading
   dimensions. Each partition has its own short write lock. Readers take no locks. Not done:
   readers of large stores take no lock as it is, and the writers of a cube are serialized by
   its log, not by the store (measured below).
4. **Inside a partition:**
   * immutable sorted runs, in blocks of about 4K cells;
   * coordinates stored per dimension with frame-of-reference bit-packing;
   * a value column;
   * per block, min/max per dimension (zone maps) and a fence index;
   * optionally, a dense vector for a co-populated last dimension.
5. **Mutable buffer** per partition: today's hash map, with version chains for open snapshots.
   It is frozen, sorted and merged into runs past a size threshold. Bulk loads write runs
   directly.
6. **Snapshots** are the partition's run list plus the buffer up to a version. Old runs are
   freed when the last reader drops them. Prior values are needed only for small cubes.
7. **Checkpoints** write runs as they are packed (run frames: a range of blocks copied, no
   cell decoded, with the Bloom filter, zone map and key filter) followed by the write buffer
   as cells (numbers frames: keys as differences, values per block of 128 at the least of ten
   decimal scales that holds them, as a run's blocks are); loading appends the blocks and
   indexes back without a pass over the keys.
   A shard's consensus snapshot refers to the same run files under names of its own and
   ships them as they are. Each run is written once, to a file of its own;
   a checkpoint refers to the files of the runs still held, writes the new runs, the key filter
   and the buffer, and removes the files of runs merged away. A run file holds the run's arrays as they are
   used, and a store opened from a checkpoint maps them instead of reading them: opening costs
   no pass over the cells, the system pages them in as they are read, and a background pass
   reads them once to check their checksums. The key filter goes to a file of its own as well,
   written again only once the store gained a key. Done. A store without writes for 30 s merges its runs into one in the background (a
   whole-cube scan follows a cursor per run). The key filter of a store over 4M cells is rebuilt on a background thread (the keys written
   meanwhile go into the new filter too).

### Element ordinals

Done, as a store-local layout rather than dimension-wide ordinals.

Region scans narrow by key range on each constrained position, from the most significant down,
and a run of consecutive ids at a position is one range. Elements created in hierarchy order
have consecutive ids and get that for free; elements created in any other order do not, and the
leaves of a consolidation then lie scattered through the keys.

* **A layout** is a store's own numbering of the elements, per position: a permutation table
  from element id to ordinal and back. Keys hold ordinals; the codec translates at the edges
  (writes, lookups, decoded scan results), so nothing above the store sees them. Elements
  beyond a table keep their id as their ordinal (the tables are extended, never rebuilt, when a
  dimension grows).
* **Idle buffers.** A region scan searches a run and visits every cell of the write buffer.
  A store idle for the idle-merge time therefore sorts a buffer of 1,024 cells or more into a
  run without waiting for it to fill (64Ki cells), and merges it with the others, except
  that the oldest run is left alone while everything newer is under an eighth of it (a few
  cells written to a large cube do not rewrite the cube). A cube of
  20,000 cells loaded by writes answered a region scan in 327 µs from its buffer and in 5 µs
  from the run.
* **When it is laid out.** The maintenance thread checks a store that has been idle for the
  idle-merge time, holds at least 64K cells and is down to one run, once per version of its
  dimensions: per position it takes the leaves of the default hierarchy in depth-first order and
  counts the hierarchy neighbours that are not neighbours in the current key order. At 64 or
  more such breaks (and more than one per 8 leaves) the store is re-laid out: a background job
  decodes every cell under the old layout, encodes it under the new and builds the run, giving
  way to writes (a write to the store cancels the job; it is retried when the store is idle
  again). Stores under continuous writes are never re-laid out, and never need to be: their
  cells are in small runs the scan cannot narrow much anyway.
* **What is persisted.** A run file header carries the id of the layout the run's keys use, and
  an image carries the tables once per store (a LAYOUT frame) before the store's runs. A store
  whose cells are all in the write buffer at a checkpoint loses its layout and is laid out again
  when idle.
* **What it buys.** A consolidation over leaves at the leading key position reads one stretch
  of the store instead of one per leaf; zone maps prune the stretches of lower positions where
  the stretch under one value of the positions above is long enough to hold several zones. The
  least significant position gains nothing from the order; a single sort order can serve only
  so many dimensions, which is what partitions on other leading dimensions are for.
* **Measured** (release, 12 cores, 10M cells, 3 dimensions of 2000 leaves in 20 groups, cold:
  6000 other cells written before each query, and a group not asked for before): with the leaves
  of a group scattered through the ids, a group of the leading position costs 8.5 ms, a group of
  the middle position 46 ms and of the last 46 ms, a group on every position 77 ms; in hierarchy
  order 6 ms, 24 ms, 21 ms and 1.8 ms. The last of those is the enumerate-or-scan decision, which
  now compares the leaf combinations against the cells the scan would actually span rather than
  the whole store.

### Performance pass (query_perf benchmarks, release, 12 cores)

| | before | after |
| --- | --- | --- |
| Rule consolidation over 1M cells, cold | 210 ms | 110 ms (leaf scan on all cores, kernels take the free cores, cursor reads of referenced cells) |
| Planning workloads W2 / W4 / W5b / W7a / W7b / W6, cold | 214 / 384 / 220 / 224 / 258 / 565 ms | 116 / 198 / 122 / 116 / 183 / 439 ms |
| MDX 2000 x 2000 leaf grid (4M cells) | 5.8 s | 0.48 s (grids of elements read as slices, leaf grids by one region scan) |
| MDX the same with NON EMPTY | 6.4 s | 0.5 s (folded into the grid read) |
| MDX FILTER of 2000 leaves by a consolidated value | 94 s | 0.1 s (cells read as one batch before the predicate runs; ORDER and TOPCOUNT alike) |
| MDX 40K-tuple crossjoin axis | 77 ms | 60 ms (weights and names once per member) |
| Region scan, group on the middle key position, 10M cells | 44 ms | 16 ms (each run of the leading position narrowed on its own) |

A second pass (same benchmarks, plus `write_path`, `process_loops`, `dimension_edits` and the
server's `rest_cellset_times` / `rest_bulk_times`):

| | before | after |
| --- | --- | --- |
| Planning workloads W2 / W4 / W5b / W7a / W7b / W6, cold | 123 / 220 / 133 / 122 / 185 / 456 ms | 96 / 181 / 105 / 95 / 162 / 230 ms (stored keys scanned on all cores and merged pairwise, key mapping through tables, runs decoded a block at a time) |
| Whole-store consolidation, 1M cells | 100 ms | 70 ms |
| Slice kept current after one write, 20 x 20 / 40K cells | 600 µs / 26 ms | 270 µs / 19 ms (the written cell applied to the slice directly) |
| MDX NON EMPTY 4M-tuple crossjoin x 1 column | 817 ms | 16 ms (tuples found from the cells that can be non-zero, not by reading the grid) |
| MDX NON EMPTY 400M-tuple crossjoin | fails (too large) | 1.3 s |
| REST ExecuteMDX with cells, 40K / 1M cells | 118 ms / 2.5 s | 18 ms / 0.27 s (cells written straight from the cellset, streamed from 1K cells) |
| 200K-element dimension built in one transaction | 9.2 s | 0.5 s (duplicate edges checked through the child's parents) |
| MDX member set of that dimension | 11.2 s | 0.5 s (child weights indexed per parent once) |
| UpdateCells of 100K cells | 650 ms | 350 ms (plain tuple bindings resolved without parsing a path) |
| One element or edge added to a 200K-element dimension, engine | 40 ms | 1.2 ms (see below) |
| The same over REST | 97 ms / 76 ms | 3.5 ms / 4.5 ms |
| REST first 100 of 200K elements / their `$count` | 66 ms / 51 ms | 1 ms / 1.4 ms (only the page listed; the hierarchy's structure worked out once) |
| Rule functions for an element's level and index | 7.7 µs | 1.2 µs (levels remembered per dimension version) |

**Dimension edits.** A committed dimension is immutable and an edit works on a copy, so every
single edit used to cost a copy of every element (names, name indexes, parent lists) and the
release of the old one. The element pool, the name indexes, the parent lists, the alias index
and the attribute values now live in parts of about a thousand entries shared between the
copies (`cow.rs`): a copy shares every part and a change copies the part it touches. Lookups
pay one extra hash to pick the part. What a hierarchy works out lazily (leaf expansions, its
structure) is forgotten whenever the dimension changes, including a second change inside the
same transaction, which edits the transaction's copy in place.

### SIMD and other hardware acceleration

The rule for this section: hardware-specific code goes in only where it is an obvious win,
meaning a measured difference of at least five standard errors that is also large for whole
queries, weighed against what it costs to keep. Everything here was measured on this code
(release, 12 cores; `scan_parts` in `saltydb-store`'s `store/tests.rs` repeats the measurements of scanning
and prints means, standard deviations and standard errors), after a survey of what other
engines publish.

**What the compiler does on its own.** The release build targets baseline x86-64 (SSE2). The
same code built for AVX2 machines (`-C target-cpu=x86-64-v3`) runs the planning workloads,
the rule consolidation over 1M cells, the region scans and the MDX grids within noise of the
baseline build (0–8 % either way). The hot loops unpack bit-packed keys at per-key offsets,
look ids up in tables and bitsets, and branch on the data, and the compiler may not reorder a
floating-point sum. A wider instruction set alone buys nothing; the shipped binary stays on
the baseline target.

**Where a scan's time goes** (one thread over a run of 4M cells, per stored cell):

| Part | Cost |
| --- | --- |
| Unpacking the keys, a block at a time | 1.5 ns |
| Unpacking the values, a block at a time | 1.6–2.5 ns |
| A bare loop: unpack both, test one field against a bitset, add | 4.1 ns |
| The scan through a region, at the start | 20 ns |
| ... handing the visitor ranges of keys, testing cells on the packed key | 12 ns |
| ... keys that fit in 64 bits handled with 64-bit shifts | 9.3 ns |

Unpacking, the part SIMD speeds up best, was a fifth of the scan. The rest was ordinary
overhead: one call per key, 128-bit shifts for keys that fit in 64 bits, ids unpacked for
cells the region then left out. Removing that halved the scan without a line of
hardware-specific code.

**AVX2 unpacking kernels: in the engine.** Blocks of packed keys and values are unpacked four
at a time on processors with AVX2: four 8-byte loads per group, a per-lane shift, a mask;
values converted exactly and divided by the same power of ten, so the results are the same
bits as the portable loops give (a test checks every key width, and values of every scale,
sign and size). The kernels are chosen at run time; the shipped binary still runs on any
x86-64 processor, and `SALTYDB_NO_SIMD=1` turns them off. Blocks the kernels do not cover
(keys wider than 56 bits per difference, integers of 2^51 and more, plain doubles) take the
portable loop.

| Kernel | Portable loop | AVX2, with gather | AVX2, plain loads | Sure by |
| --- | --- | --- | --- | --- |
| Keys | 1.45 ± 0.06 ns | 0.69 ± 0.02 ns (2.1x) | 0.87 ± 0.02 ns (1.7x) | 57 standard errors |
| Values | 1.45 ± 0.04 ns | 0.52 ± 0.02 ns (2.8x) | 0.81 ± 0.08 ns (1.8x) | 44 standard errors |

The plain-load form is the one in the engine: the gather form is faster here but slow on
processors with the Downfall mitigation. Whole scans with the kernels in place (one thread,
4M cells, three rounds each way, per cell visited):

| Scan | Kernels off | Kernels on | |
| --- | --- | --- | --- |
| A bare loop (unpack, test one field, add) | 4.0 ns | 2.9 ns | 1.38x |
| Every cell through a region | 9.1 ns | 8.0 ns | 1.14x |
| Half of the first position | 16.9 ns | 14.1 ns | 1.20x |
| One in sixty of the last position | 9.8 ns | 7.9 ns | 1.23x |
| Half of the middle position | 31.5 ns | 28.4 ns | 1.11x |

The first measurement of whole scans, with prototypes beside the engine, gave 1.02x to 1.17x
with two of four shapes inside the noise, and the kernels were left out. Measured in the
engine itself the gain is 11 to 23 percent on every shape in every round, at the cost of one
small module of unsafe code behind a run-time switch and one test.

**The survey's shortlist, and what became of it:**

| Candidate | Evidence elsewhere | Here |
| --- | --- | --- |
| Number formatting on the way out | Shortest-form writers 2–3x faster than naive formatting | Done differently: a cell's formatted text is worked out only when a request asks for it, and numbers are written straight into the response. A 1M-cell response 290 ms to 175 ms |
| Block shortcuts in scans (skip or accept by per-position ranges) | Standard in columnar engines | Zone maps already skip; the range visitor accepts whole ranges |
| Staged scan (filter to a selection, values only for survivors) | 1.1–1.4x on full queries in the literature | Partly done (keys tested packed, values and ids only for cells inside); a full batch pipeline is the remaining step |
| Batch-at-a-time rule evaluation | An order of magnitude over tuple-at-a-time interpreters | The kernels and slices already evaluate statements over key sets, not cell by cell; the interpreted path remains for statements they do not cover |
| SIMD set intersection, merge networks | Gains are for 32-bit keys | Keys are up to 128 bits wide: one key fills a register. Not pursued |
| Scatter-add with AVX-512 | Largely vanishes out of cache; engines do it scalar | Not pursued |
| Vector sums | Fast, but the order of additions changes | Ruled out: a consolidation must add its cells in the same order whichever path computes it |
| CRC32 with hardware instructions | About 10x over table code | Already in use (the checksum library detects it at run time) |
| Huge pages | 5–30 % on TLB-heavy workloads | Not measured: needs a privilege on Windows; a candidate for the Linux measurements |
| A second binary for AVX2 machines | Free to try | Measured above: no gain from compiling everything for AVX2; the unpacking kernels are chosen at run time instead |

**GPU.** No. The cubes are tens of gigabytes of sparse, bit-packed cells in host memory; a
query touches a small, data-dependent part of them through lookups and rule evaluation, which
is what GPUs do worst, and moving the cells over the bus costs more than scanning them where
they are. Published GPU wins are for dense columns resident in GPU memory and bandwidth-bound
scans; the one sparse planning engine with a GPU option reports little or no gain in its worst
cases. The servers and VMs this runs on rarely have a GPU, and every result would need the CPU
path anyway.

### Readers against writers

Measured (release, 12 cores, one cube of 10M cells, 4 threads reading point cells and one
group-of-each consolidation per 100 reads, 0/1/4 threads writing batches of 1000 cells for 4 s):

| | point reads p50 / p99 | consolidations p50 | writes |
|---|---|---|---|
| no writers | 0.5 µs / 1.7 µs | 2.3 ms | |
| 1 writer, before | 0.5 µs / 24 µs | 4.6 ms | 165K cells/s, 5.7 ms per batch |
| 4 writers, before | 0.5 µs / 25 µs | 5.3 ms | 147K cells/s, 27 ms per batch |
| 1 writer, after | 0.5 µs / 2.2 µs | 6.0 ms | 844K cells/s, 0.75 ms per batch |
| 4 writers, after | 0.6 µs / 2.8 µs | 9.5 ms | 879K cells/s, 3.5 ms per batch |

Before: a single consolidated cell was computed under the cells' read lock, so a writer waited
for the scan (2–5 ms) and every reader arriving meanwhile queued behind the writer; writes took
5 ms of a 5.7 ms batch waiting for the lock. After: a single consolidation that scans a store of
1M+ cells runs on a detached view like a grid does (the detach copies the write buffer, at most
64K cells), and only lookups and cache updates run under the lock. Writes to one cube do not
scale with writers: each goes through the cube's commit lock and log append in order, which is
what keeps the log and the store in step, and partitioning the store would leave that as it is.
The consolidations slow down under writers because the machine is busy (writers, merge workers
and scan threads share 12 cores), not because they wait: with four writers the store holds
nine runs and every scan follows a cursor per run.

Along the way: scans split their work by the key spans of the leading constrained position (not
by run), so the threads share the cells to visit evenly and a narrow scan takes as many threads
as its cells keep busy; a slice maps leaves to requested elements through dense id-indexed tables
and a mixed-radix grid of targets rather than hash maps; single consolidations take the region
scan too (they scanned the whole store serially before).

### Slices

1. **Requests are canonicalized** into, per dimension, the requested elements → leaf spans → a
   dense leaf-to-output map over the span.
2. **Skip-scan.** The store is skip-scanned over the box of spans: blocks outside it are skipped
   by their zone maps, and the scan seeks to the next key inside the box. A lazily built bitmap of
   a selective, non-leading dimension drives the scan when its estimated selectivity is under a
   few percent.
3. **Accumulation** goes into a dense array for grids up to a few million cells, otherwise into
   a hash map.
4. **Rule cells** are evaluated over the candidate set within the same box, in batches per rule,
   with `DB()` lookups memoized per query.
5. **Parallelism.** The box is split along block boundaries into about 8× as many chunks as
   threads, with thread-local accumulators that are merged at the end. Threads per query are
   capped, so concurrent queries share the machine.

### Slice cache

1. **Key and contents.** The key is the cube, rules and structure epochs, and the canonical
   element sets. An entry holds its version, per-dimension coverage (leaf spans), compute cost
   and size.
2. **Region-based survival.** A write records the leaves it touched per dimension. If an entry's
   coverage is disjoint from them in any dimension, the entry survives untouched and only its
   version moves. Otherwise deltas are applied (as today), or it is recomputed past a budget.
3. **Containment.** A request whose element sets are subsets of a cached entry's sets is answered
   from that entry.
4. **Admission and eviction.** Admission is by compute cost. Eviction is by cost per byte, under a
   per-cube and a global memory budget.
5. **Rules.** A static dependency graph is derived from parsed rules:
   * `!dim` passes the element through;
   * a constant element maps to a fixed region;
   * `DB()` creates a cross-cube edge.

   A changed cell re-evaluates the target leaves it can feed, at the old and the new snapshot.
   Where the mapping cannot be derived (computed names, attributes), the rule's whole target area
   is invalidated. A cached value is never served stale.
6. **Drift.** A delta-maintained entry is recomputed after K updates, to bound floating-point
   drift from the from-scratch value.

### Reads first

Under CPU saturation, query work gets priority over write work: separate executor queues, with
writes yielding when queries wait.

Large cube (`query_perf.rs` `large_cube`, 4 dimensions of 2,000 leaves, random cells valued 1 to 100;
measured once background merges settle):

| | 10M cells | 100M cells | 1B cells |
| --- | --- | --- | --- |
| Memory | ~7 bytes/cell (was 14) | 6.0 bytes/cell (6.8 with 5 runs still to merge) | 5.7 bytes/cell |
| Load | ~2.4M cells/s | 2.0M cells/s (was 1.2M) | 1.4–1.5M cells/s, 11–12 min (was 0.59M, 28 min) |
| 1M point reads of absent cells | 0.23 s | 0.24 s (was 0.38 s) | 0.31 s (was 0.61 s) |
| Slice over a small region (cold / warm) | 8–50 ms / 2.5 ms | 14 ms / 3 ms (was 20 ms) | 77 ms / 3 ms |
| Slice over the whole cube (cold / warm) | 0.31 s / 0.6 ms | 2.8 s / 0.8 ms (was 3.4 s; 12 scan threads) | 25 s with 3 runs, 42 s with 7 / 0.6 ms (was 72 s); an idle cube merges to one run |
| 4 cold whole-cube scans while writing | 0.73–0.8 s | 1.2 s (was 8.3 s); slowest write 26 ms (was 152 ms) | 9 s (was 173 s); 64k writes meanwhile, slowest 99 ms |
| Checkpoint | 0.2 s (was 1.3 s), 7.5 bytes/cell on disk with the indexes | 0.8 s, then 0.2 s after 10K more writes (run files; was 29 s) | 16 s (was 49 min), 6.7 bytes/cell |
| Reopen | 0.1 s (was 1.4 s) | 0.1 s with mapped runs (was 0.6–0.8 s reading them, 16 s before) | 7.6 s reading the runs (was 164 s); not measured mapped |

What made the difference between the two sets of numbers:

* The write buffer is sorted into a small run when full instead of being frozen as a hash map:
  with a large merge in flight, hundreds of frozen maps piled up, and every write looked its
  old value up in each of them (a checkpoint walked them too: 168 s at 100M).
* Merges are tiered (a run is merged into when what merges into it is at least half its size,
  up to 12 runs) with two workers per cube, so small runs keep merging while a large run is
  rewritten; a merge streams into packed blocks and fills the Bloom filter on the way.
* A store-wide key filter (blocked Bloom filter, one cache line per probe) answers at once
  that a written key was never stored, the common case of a load, and that a read cell is
  absent; per-run Bloom filters are blocked too.
* Checkpoints write runs as they are packed (run frames) with their Bloom filters, zone maps
  and the key filter; loading appends the blocks and indexes back without a pass over the keys.
* Each run goes to a file of its own once; later checkpoints refer to it. At 100M cells a
  checkpoint after 10K more writes takes 0.2 s (the key filter and the buffer) against 1.3 s for
  the first; reopen 0.6 s.
* Runs are mapped from their run files on open: reopen at 100M cells 0.18 s (the key filter
  and the recent cells are still read).
* A scan takes the cores other scans leave free (at least 2) instead of 4 at most.
* An automatic checkpoint waits for at least as much log as the last image is large, so a load
  does not rewrite the whole store every gigabyte of log.

Runs carry a zone map (per 1,024 keys and per position, the smallest and largest element id);
a region scan skips the zones holding no requested id on a constrained position, which the key
order cannot narrow below an unconstrained position. Consolidations of many cells enumerate
leaves one by one only when that costs under an eighth of a scan (a lookup is many scan
steps). `query_perf.rs` `zone_maps` (10M cells, products clustered by customer): one product
group over every customer 51 ms -> 37 ms; one product over every customer 752 ms -> 1.6 ms.

Scans of cubes with 1M+ cells copy the store (shared runs plus recent writes) and run without the
cube's lock; snapshots of such cubes copy the store the same way (no prior values kept). Merges run
on up to two background workers per cube that install their results; a full buffer is sorted
into a run at once, and merges are tiered (see above).

## Feederless rule engine

Rules stay feederless: sparsity comes from the rules alone (see
[feederless-research.md](feederless-research.md) for how other engines do it and why the gap to a
fed TM1 is in execution, not in hints). Order of work, from the research:

1. Zero-propagation algebra (research 6.1) with a soundness property test against dense
   evaluation. Done: division and `MOD` intersect, `MIN`/`MAX` unite, `SQRT` and positive powers
   follow their operand; comparisons with constants by whether they hold at 0; `IF` else-branches
   by the negated condition; `~` and `%`; comparisons and dimension-only expressions as values;
   recursion allows 5,000 nested evaluations and fixpoints a 5 s budget instead of 8 rounds. The
   property test (`sparsity_is_sound_for_random_rules`) checks 400 random rules against sums of
   every leaf. Left for later: a sign domain (`MIN` of non-negatives), string-store generators for
   `@=` tests, constant-folding of dimension-only conditions.
2. Supports as lazy sorted key streams (unions as k-way merges, intersections as leapfrog), free
   positions kept as boxes; no per-version `StoreIndex` (6.2). Done so far: candidate sets are
   flat sorted key lists in the store's order (`rules/keyset.rs`), united by merging and shared
   by reference from the cache; stored candidates come from the store's region scan, so the
   per-version index is gone. A 1M-cell consolidation over two rule measures (884k candidate
   cells) went from 2.2 s to 0.69 s. Left: sets are still materialized (not lazy streams), and
   free positions are still multiplied out instead of kept as boxes.
3. Statement kernels: batch evaluation over sorted chunks with forward-only cursors, in
   parallel (6.4.3); closed-form consolidation of constant, dimension-only and linear statements
   (6.5). Done so far: references to leaves no statement can calculate are marked at compile
   time and read straight from the store; consolidations over 4,096 or more leaves evaluate
   arithmetic, conditions and numeric functions against one detached view of the cells (no lock
   or statement dispatch per referenced cell), in blocks of 262,144 leaves on up to 4 threads.
   Closed forms: cells no leaf statement applies to are stored sums; statements linear in
   `[...]` references (same-cube `DB` included), with constant or dimension-only factors, are
   the same combination of the consolidations they read; partly covered consolidations are
   split (`closed_plan`). The 1M-cell benchmark: 0.69 s to 0.40 s, a 20 x 20 grid cold 0.54 s
   to 0.21 s; a constant over 75M leaves is immediate. The property test runs with kernels
   and threads forced on. Left: forward cursors instead of point lookups per reference, and
   bilinear closed forms (`['Units'] * DB('Price', !Product, ...)` grouped by the dimensions
   the price reads). Later: kernels follow `DB` references into the cubes the rules lead to
   (each with a kernel of its own, up to 16 cubes) and sum consolidated references from their
   leaves (memoized per cell), so allocation-from-total and cross-cube chains stay on the
   parallel path.
4. Element maps with inverses for computed references (`DIMNM(DIMIX±k)`, `ATTRS`) (6.3);
   semi-naive fixpoints, chain closure and scan evaluation for roll-forwards (6.4.1-6.4.2).
   Done so far: `DB` arguments that read one position are element maps, evaluated per element
   and inverted to carry source cells back (exact candidates for shifted periods and attribute
   lookups); a map that leads back to a set in progress with only its own position shifted is
   left open, so roll-forwards stay one fixpoint. Evaluation: per-evaluation memo of rule cells
   that read rule cells; dimension functions per element (`CExpr::PerElement`), in the general
   evaluator through a per-evaluation table and in kernels through shared lazy tables; kernels
   follow own-cube `DB` references and keep their own memo, so a roll-forward is a scan in
   store order. 1,000 periods x 2,000 accounts (2M closing balances): 9.7 s to 0.71 s, of
   which about 0.45 s is building the candidate sets. Left: semi-naive rounds (each round
   recomputes the whole set), orbit closure instead of opening the shifted position, kernels
   for `DB` references to other cubes, and evaluation ordered along the recurrence when the
   shifted dimension is not the fastest in the store's order (the memo then has to span one
   period of cells).
5. Materialized derived supports and rule results, maintained incrementally on writes (6.6).
   Done so far: candidate sets are kept per (cube, structure, region) with the data versions
   they hold for, and brought up to date by running the same set computation over only the
   cells that became non-zero since (`Delta`: every operation takes each cell from one source
   cell, so the additions of the new cells are all there is to add; removals leave a superset
   that is recomputed once a quarter stale). Single consolidations keep their last value:
   stored sums add the changed cells' differences, rule sums evaluate the leaves the changed
   cells can feed as they are and as they were (a kernel over the view with the old values
   written over it). Caches now follow every cube the rules lead to, not only the ones read
   directly (a write two cubes away used to leave totals stale). After one write: the 1M-cell
   rule consolidation 0.44 s to 34 µs; the roll-forward 0.74 s to 0.23 s (its set is reused,
   its values are evaluated again because the rule reads its own cube through `DB`). Left:
   survival of results whose region a write does not touch. Later: values are brought up to
   date through dependency sets (every cell a statement reads, followed through the rules of
   every cube they lead to, in the same delta machinery), so rules that read their own cube
   through `DB` and rules that read other cubes are maintained too: the roll-forward after one
   write 0.23 s to 4.8 ms.
6. Dense fallback by time budget instead of a cell count; statistics and a cost model (6.7-6.8);
   benchmarks against a fed TM1 (research section 7) from step 2 on. Done: areas of unknown
   sparsity above 262,144 cells are dense boxes walked block by block through the kernels (no
   key list), for as long as a 10 s budget per consolidation lasts, then an error naming the
   statement; `rules::describe` classifies every leaf statement (closed form, sources,
   elements, stored, dense; kernel-evaluable; reads its own cube) and `SALTYDB_RULE_TRACE`
   logs it at compile time. Later: fixpoint rounds are semi-naive (re-entry answers the cells
   the previous round added; results accumulate), the parts of an intersection are ranked by
   estimated cells (a kept set's size, else region cells times the cube's density), and the
   choice is held fixed within one computation so the accumulated rounds stay sound.

### Rule selection

The reference server decides a cell by the first statement whose area holds it; a qualifier
that does not fit the cell's kind leaves the cell consolidated or stored and later statements
are not tried (probed: `['A'] = N: 1; ['A'] = C: 5;` gives the leaf consolidation at a total).
`statement_for` implements this for evaluation, kernels, closed forms and read_many; candidate
sets still treat every leaf statement as applicable (a superset).

### Planning workloads

`query_perf::planning_workloads` (2,000 products x 24 periods x 50 entities, 961k stored Units
cells; release build): total of the cube, cold / again / after one write.

| workload | cold | again | after one write | fed reference: first / again / after a write |
|---|---|---|---|---|
| W2 FX through an attribute-driven rate lookup | 0.31 s | 9 us | 0.15 ms | 485 ms / 478 ms / 478 ms |
| W4 allocation from totals | 0.46 s | 7 us | 62 us | 1.87 s / 67 ms / 1.85 s |
| W5a constant broadcast (closed form) | 40 us | 4 us | 9 us |
| W5b attribute-scaled units | 0.29 s | 8 us | 70 us |
| W6 four-cube chain | 0.58 s | 9 us | 0.95 ms |
| W7a data condition | 0.31 s | 8 us | 60 us |
| W7b attribute condition | 0.37 s | 8 us | 68 us | |

The reference numbers come from the same model with exact feeders (its
feeding alone took 1.8 s). Kernels evaluate the attribute lookup into the rate cube and the
consolidated totals of the allocation themselves, so neither workload leaves the parallel path.

The six planning black-box scenarios (`27_planning_drivers`, `28_planning_time`,
`29_planning_structure`, `30_planning_functions`, `31_planning_processes`, `32_planning_cashflow`,
generated by the reference-server tooling kept outside this repository) hold the reference server's answers for driver-based,
time-based and structural planning models, the rule functions one by one, process-driven
planning (version copies, seeded forecasts, aborted writes into rule cells) and top-down
spreading into cubes with rules, working capital and cash flow, aging and unit conversion; the use-case catalog they draw on is
[planning-use-cases.md](planning-use-cases.md). Probing the functions fixed three semantics:
`ROUND`/`ROUNDP` round halves up on the decimal value, `INT` is the floor, `STR` rounds halves
away from zero and keeps the sign of a negative zero; `ISLEAF` is accepted bare. Values brought up to date by differences settle to zero when they are tiny
next to what moved (rounding dust). The randomized soundness test also runs every rule on the
same cube with its dimensions reversed (a different store order), and both totals must agree.

### Against a fed reference server

The two rule benchmarks of `query_perf.rs` were rebuilt on the reference server
with exact feeders (`SKIPCHECK`; `['Units'] => ['Revenue'], ['Margin']`; for the roll-forward
`['Move'] => ['Closing']`, `['Closing'] => DB(next period, 'Opening')`, `['Opening'] =>
['Closing']`), same sizes and the same random fill, and timed through its REST API (its
numbers include about 3 ms of REST; SalTyDB's are in-process, release build). Totals were
cross-checked: both engines give 1,452,000 and 1,452,240 for the roll-forward, and the fed
reference equals its own unfed (dense) evaluation for W1.

| | fed reference | SalTyDB |
|---|---|---|
| W1 `Revenue = Units * Price`, `Margin = Revenue - Units / 2`, 1M pairs over 2,000 x 2,000: feeding / first set | 135 ms feeding | 0.12 s candidate set (in the first read) |
| W1 total Margin, first read | 36 ms | 0.42 s |
| W1 total Margin, read again | 36 ms | 7 us |
| W1 total Margin, after one write | 34 ms | 34 us |
| W1 constant rule `['Flat'] = N: 3`, total | empty (unfed) | 12,000,000 (closed form) |
| W3 balance rolled forward, 120 periods x 2,000 accounts: feeding | 0.57 s | - |
| W3 total Closing, first read | 1.53 s | 89 ms |
| W3 total Closing, after one write | 1.68 s | 28 ms |
| W3 at 1,000 periods: feeding | 22.6 s | - |
| W3 at 1,000 periods, total Closing | no value after 24 s | 0.71 s (0.23 s after a write) |

Where the reference wins (W1 cold) its feeders were computed at write time and the read only
walks flagged cells; SalTyDB derives the candidate set at the first read (0.12 s of the 0.42 s)
and evaluates 884k leaves through point lookups. Once derived, the set is kept and brought up
to date, and the value is maintained from the changed cells, so later reads and reads after
writes are far ahead. Where SalTyDB wins outright, the reference recomputes the whole chain on
every read and its feeders cost more to compute than the SalTyDB answer; at 1,000 periods it
gives no value at all (recursion depth), while SalTyDB scans the chain in store order.

## Plan

1. Element ordinals (above), and dense leaf maps in slices. Done.
2. Partitioned stores: per-partition locks, and scans that hold one partition at a time.
   Settled without partitions (see "Readers against writers" below): on stores of 1M+ cells no
   scan holds the cells' lock, and writers to one cube are serialized by their log, which a
   split store would not change.
3. Columnar, bit-packed runs with zone maps; bulk loads that build runs directly (faster
   reopen); snapshots from run lists (done for cubes of 1M+ cells); consensus snapshots streamed from
   files. Done so far: keys packed per block of 128; values packed per block as scaled integers
   (exact multiples of 10^-k, k <= 4) at the bit width the block needs, else plain f64s. 10M random
   cells: 13.8 to 6.7-7.2 bytes per cell in memory, scans unchanged, checkpoints faster (merges
   decode only the winning value). Checkpoints and consensus snapshots pack cells too (coordinates
   as key differences, values as in memory): 14.5 to 4.5 bytes per cell on disk, reopen 2.6 s to
   1.6 s. Loads (reopen, snapshots) build runs as cells stream in; merges decode each
   head key once; region scans follow large newer runs with forward-only cursors instead of Bloom
   probes. 100M random cells: 6.2 bytes per cell, 4 cold whole-cube scans 67 s to 8.3 s,
   checkpoint 68 s to 29 s (3.9 bytes per cell on disk), reopen 24 s to 16 s. Still to do: zone
   maps; checkpoint time still grows faster than the cell count.
4. Region-based slice survival and containment; cost-aware cache budgets.
5. A rule dependency graph for incremental rule slices beyond own-cube offsets.
6. Parallel slices, and read priority under saturation.
7. Large-cube tests: a generated model of 10⁸–10⁹ cells. Measure bytes per cell, scan
   efficiency (cells scanned against cells contributing), delta-versus-recompute crossover, and
   drift.
