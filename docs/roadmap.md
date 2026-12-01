# Roadmap

## Implemented

Everything implemented so far is in the [changelog](changelog.md), milestone by milestone.

## Next

1. Calculation engine and storage for cubes of tens of GB, per
   [the design](design/calculation-engine.md). Done: sorted columnar runs with tiered merges,
   zone maps and skip-scan, a store-wide key filter, checkpoints and consensus snapshots from
   packed runs with their indexes, checkpoints that write each run once (run files), runs mapped from their files on open, region-based slice survival and containment, dependency sets
   for slices, parallel slices and scans, reads first under saturation, large-cube measurements
   to one billion cells, element ordinals (idle stores re-laid out in hierarchy order, so the
   leaves of a consolidation are one key range), readers of large stores take no lock (writes
   to a cube under constant consolidating reads 165K to 844K cells/s). Partitioned stores are
   not needed for that and were dropped. Key filters go to files of their own, written again
   only when the store gained keys.
   The feederless rule engine plan is implemented (zero-propagation algebra, sorted candidate
   sets, parallel kernels, closed-form consolidation, element maps, roll-forward scans,
   incrementally maintained sets and values, dense evaluation by time budget, kernels across
   cubes and over consolidated references, dependency sets for maintained values, semi-naive
   fixpoint rounds, cardinality estimates for ranking sources)
2. Cluster read scaling: replicas now serve reads once they have applied the writes their node
   saw committed (read-your-writes per node); forwarded requests go through the serving node's
   admission (reads first). The load test spreads clients over `SALTYDB_LOAD_NODES` nodes
   (`SALTYDB_LOAD_SPREAD=1`); reads of one query are served from one place; increments are
   added where the write lands (no lost increments across nodes); a cube is owned at the leader
   of its shard, so a process's read-modify-write (`Synchronized`, or from its first write) is
   serialized across nodes and its reads on a replica first catch up with the leader. Needed:
   measurements on separate machines
3. Sharding (see [design/sharding.md](design/sharding.md)). Done: nodes join and leave a
   running cluster (`saltydb.AddNode` / `saltydb.RemoveNode`); online cube moves
   (`saltydb.MoveToShard`, the cube stays readable); rebalancing (`saltydb.Rebalance`:
   even cells per shard, rule-bound cubes together, few moves); rule batches prefetch the
   cells of cubes led by other nodes in one round trip per cube; edges weighed by the reads
   observed across nodes; replicas spread over failure domains (`FailureDomain` per node).
   Needed: measurements on separate machines
4. MDX completeness: `LinkMember` and `Format` are supported as extensions (TM1 answers 501
   for them). TM1 also answers 501 for `YTD`, `QTD`, `MTD` (they need time-typed levels, which
   hierarchies do not have; `PeriodsToDate` with a level does the same) and `VisualTotals`;
   these stay out
5. Releases: `tools/release.ps1` builds, checks and packs a release (a zip or a tar.gz per
   target, through `tools/package.ps1`). The migration tool and the setup wizard are separate
   products, kept outside this repository
6. Linux: NUMA pinning on real multi-socket machines (WSL exposes one node). (Release builds
   and packaging for Linux are done: milestone 35.)

7. Sandboxes on clusters: relative spreading inside a sandbox, and a process reading a cube
   through a sandbox, are answered only by the node that leads the cube's shard
8. The Windows service has been run by the tests only up to its registration being refused
   (they do not run as an administrator): registering, starting and stopping it under the
   service manager, and the systemd unit on Linux, are to be tried on a real installation.
   The cluster in containers runs on one machine: throughput on separate machines is still to
   be measured (the same image and compose file run there); a change in flight to a leader
   that dies is reported as not confirmed instead of being sent again (that needs leaders to
   recognize a change they already applied); cube ownership is not carried over a change of
   leader
9. The open findings of the performance audit
   ([design/performance-audit.md](design/performance-audit.md)). First: rule cells at the
   consolidated level evaluated one at a time on a first read, and `NON EMPTY` on cubes with
   (sampled against the reference server: the ledger, KPI, sales, depreciation and payroll
   queries 2 to 40 times slower the first time, all faster warm); empty axes and unique
   names answer differently; then consensus
   snapshots by log size and one sync per write on clusters, depreciation and payroll rules
   slower than the source on the ported test model (finding 8 of the rule engine: reads of
   other cubes repeated per leaf), candidate sets above four
   dimensions, buffered cell writes in processes, streaming re-encoding instead of
   `collapse`
10. Code hygiene: clippy reports nothing on the workspace and its tests; the workspace was
   formatted once and is not kept in rustfmt's format since (the release script reports
   both without failing). The findings of the technical debt audit are worked through from
   there: what is still open is the size of the four largest source files, the two TLS
   stacks, and a CI that runs the checks

Not planned (per spec): TM1 C API, Perspectives/Architect and other fat clients, Java
integrations. All access goes through the REST API.
