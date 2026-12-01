# SalTyDB

**A TM1-compatible, in-memory OLAP database, written in Rust: no feeders, consistent snapshots,
clustering, and 36× faster over a warm query workload than the server it replaces.**

Clients written for the TM1 OData v4 REST API talk to SalTyDB as they are. TM1 rules, MDX, processes
(TurboIntegrator), chores, sandboxes and security run on it unchanged, so a planning model keeps its
logic, its reports and its integrations. Underneath is a new engine: rules are evaluated without
feeders, readers never wait for writers, every change is durable before it is acknowledged, and a
database can span a cluster.

```bash
cargo build --release
target/release/saltydb --config config/saltydb.example.json
cargo test --workspace
```

## Performance

Measured against a leading commercial in-memory OLAP server (the reference server) on the same
machine and the same synthetic planning model: 15 cubes, about 5 million stored cells, a general
ledger fed by sales, payroll and depreciation rules, and KPIs computed over the ledger. Every
query shape was generated from each cube's dimensions and run three times on each server,
alternating.

| 171 requests (147 MDX queries, 14 long axes, 10 metadata reads) | Reference server | SalTyDB | |
| --- | --- | --- | --- |
| First run, every request | 65.3 s | 14.7 s | **4.4× faster** |
| Warm (best of two more runs) | 43.8 s | 1.2 s | **36× faster**; faster on 170 of 171 requests |
| Writing an input cell | 13 ms | 3 ms | **4× faster** |
| Sales total read right after that write (through rules) | 2.7–3.1 s | 12–50 ms | **60–230× faster** |
| KPI total read right after that write (rules over the ledger) | 1.6–1.9 s | 0.11–0.53 s | **3–15× faster** |
| Memory after the run (private bytes) | 3,082 MB | 941 MB | **69% less** |
| Peak working set | 2,847 MB | 996 MB | **65% less** |

Measured 2026-12-01 on an Intel Core i7-10750H (6 cores, 32 GB), Windows 11. Where the answers
differ, the reference server is the one that is off: totals over rule cells that its feeders do
not reach (1,791 cells of one payroll query), and sums taken in another order (the 16th
significant digit). SalTyDB is still behind on the first read of six of the 171 shapes, long
grids of rule-calculated measures (the slowest: 2.4 s there against 3.2 s here), and ahead on
every one of them warm.

On a second, generated stress model (measured 2026-11; ragged hierarchies 7 levels deep, elements under 12 parents,
weights from 1e-12 to 1e9, billions of rule-derived cells, a cube where every cell is calculated):

| 148 requests | Reference server | SalTyDB | |
| --- | --- | --- | --- |
| First run | 245.8 s | 29.9 s | **8.2× faster** |
| Best of two more runs | 21.1 s | 1.1 s | **19× faster** |

At scale, on one laptop (4 dimensions, random cells):

| | 10M cells | 100M cells | 1B cells |
| --- | --- | --- | --- |
| Memory | ~7 bytes/cell | 6.0 bytes/cell | 5.7 bytes/cell |
| Load | 2.4M cells/s | 2.0M cells/s | 1.4–1.5M cells/s |
| Slice over the whole cube, warm | 0.6 ms | 0.8 ms | 0.6 ms |
| Checkpoint | 0.2 s | 0.8 s | 16 s |
| Reopen | 0.1 s | 0.1 s (mapped) | 7.6 s |

Why it is faster:

* **No feeders.** The rule engine works out which cells can be non-zero from the rules
  themselves (sparsity algebra over sorted candidate sets), evaluates whole grids in parallel
  kernels, finds closed forms for consolidations and keeps computed totals up to date as cells
  change, instead of recomputing them on each request.
* **Columnar, sorted storage.** A cube's cells live in sorted runs with zone maps, skip-scans and a
  store-wide key filter, merged in tiers in the background; checkpoints write each run once and
  reopen by mapping the files.
* **Reads first.** Queries read consistent snapshots without locks; under saturation, query work
  is scheduled ahead of writes.
* **Profile-guided builds.** Releases are built from a profile recorded on the engine's own
  workloads (16% faster than a plain build).

Every figure above comes from tests in this repository or from the measurement tools beside it;
timings are wall-clock on a 6-core laptop and vary by 25–30% from run to run. The performance
baseline (`tools/perf`) re-runs 62 measurement tests and fails a change that does more than 10%
more work on any of 1,197 tracked counters.

## Beyond TM1

Extensions available to every client, on top of the compatible API:

| | |
| --- | --- |
| **Feederless rules** | No `FEEDERS`, no unfed cells, no over-feeding: every total is the sum of its leaves, always. Models that leaned on feeders are listed by `saltydb.RuleWarnings`. |
| **Consistent snapshots** | Readers never wait and never block writers; a query sees one point in time. A process locks only the cubes it writes; model changes run beside it. |
| **Clustering and sharding** | Raft-replicated shards with replicas across failure domains, reads from followers (read-your-writes), nodes joining and leaving a running cluster, online cube moves (`saltydb.MoveToShard`) and rebalancing (`saltydb.Rebalance`). |
| **Many databases, one server** | Isolated databases behind one port, and cross-database MDX: `FROM [Plan].[Sales]`, `[Actuals].[GL].(...)` in a formula. |
| **OData 4.01 batches** | `$batch` with atomicity groups, `dependsOn` and `$` references (multi-request transactions); consecutive reads run in parallel. |
| **Sandboxes as layers** | A sandbox is a layer of changed cells over live data, never a copy of the cube; sandboxes can be shared and copied between users (`saltydb.Share`, `saltydb.CopyTo`). |
| **Online backups** | `saltydb.Backup` or a schedule: taken while the server runs, every file checksummed and verified before it is kept; `saltydb --verify-backup` checks one again. |
| **Modern security** | OAuth 2.0 / OpenID Connect, Argon2 password hashes, signed session tokens, absolute session lifetimes, current-password checks, TLS 1.3-only mode, mutual TLS between cluster nodes. |
| **MDX additions** | Set subtraction (`a - b`), `LinkMember`, `Format`, `MID`, rounding and number functions, comparisons as values, `ESCAPEMDX...`, strict member names. |
| **Operations** | One JSON configuration file, Linux and Windows builds, a container image, Windows service and systemd support, fault reports kept on disk and sent by email or webhook, a process debugger for administrators. |

The full list, with every deliberate difference, is in
[docs/tm1-compatibility.md](docs/tm1-compatibility.md).

## Built for data integrity

A planning database holds the numbers a business closes its books on. SalTyDB is tested like it:

| | |
| --- | --- |
| **1,527 tests** | across the storage engine, the calculation engine, MDX, processes and the server, about 53,000 lines of integration tests beside the unit tests in the code |
| **4,880 REST contract steps** | 49 blackbox scenarios replayed request by request against a fresh server, each with an exact expected status and body; 41 of them (4,604 steps) have expectations recorded from the reference server, not from SalTyDB |
| **Crash and recovery** | torn log tails, failed writes after the cells went in, checkpoints interrupted half way, damaged files, recovery from the log and from checkpoints, verified backups taken under concurrent writes |
| **Adversarial suites** | malformed and hostile inputs, corrupted storage, isolation between databases and users, concurrency races, pathological MDX, rules and processes, on a single server and on clusters |
| **Cluster chaos** | a three-node cluster in containers under random faults (a leader cut off from its peers, nodes killed, frozen, dropping packets, taken off the network, two at once, rolling restarts) while clients write and read; it checks that no acknowledged write is lost, no increment is counted twice, no read comes from the past and every node agrees at the end |
| **Exact arithmetic** | totals summed with compensated summation (equal and opposite amounts cancel exactly); kept totals checked against totals summed afresh over random runs from 0.001 to 1e15 |
| **Accuracy before speed** | where the two servers disagree, the answer is worked out by hand from the cells, the rules and the hierarchy, and taken from neither server |

Every change is written to a CRC-framed write-ahead log before it is acknowledged, and
checkpoints are written beside the data they replace, never over it.

## Repository

| Path | Contents |
| --- | --- |
| `crates/saltydb-store` | Cell storage: a cube's cells in sorted runs, their merges and run files, cell values |
| `crates/saltydb-core` | Engine: dimensions, cubes, consolidation, rules, MDX, stored processes and chores, transactions, write-ahead log, checkpoints |
| `crates/saltydb-ti` | Processes: the process language's interpreter, data sources (text, views, subsets, ODBC), chores' runs, the debugger |
| `crates/saltydb-server` | HTTP server, OData/TM1 REST API, multi-database routing, clustering, blackbox tests |
| `crates/saltydb-train` | The workloads a profile-guided build is trained with (`saltydb-train`) |
| `config/` | Example configuration |
| `docs/` | User documentation ([start here](docs/README.md)) |
| `tools/release.ps1` | The release: checks, tests, profile-guided builds, and a package per target (packed by `tools/package.ps1`) |
| `tools/perf/` | The performance baseline: runs the measurement tests and compares them with the last accepted run |
| `tools/docker/` | Container configurations and the cluster-in-containers and chaos test harnesses |

A migration tool, which copies a running TM1 model into SalTyDB and compares the two servers
cell by cell, and a guided setup wizard are available separately under a commercial license.

All third-party dependencies carry permissive licenses (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, CC0-1.0, and CDLA-Permissive-2.0 for the root certificate data: the list in `deny.toml`), checked with `cargo deny check` where cargo-deny is installed. A package carries their license texts and copyright notices in `THIRD-PARTY-NOTICES.txt` (written by `tools/notices.mjs`).

## License

SalTyDB is free software: you can redistribute it and modify it under the terms of the GNU
Affero General Public License, version 3, as published by the Free Software Foundation
([LICENSE.txt](LICENSE.txt)). It is distributed in the hope that it will be useful, but
without any warranty; without even the implied warranty of merchantability or fitness for a
particular purpose. See the license for details.

The same code is offered under a commercial license, for uses the GNU Affero General Public
License does not suit: see [COMMERCIAL-LICENSE.md](COMMERCIAL-LICENSE.md). Contributions are
taken on the terms in [CONTRIBUTING.md](CONTRIBUTING.md), which keep both licenses possible.

## Notices

Copyright (c) 2026 Tyler Salminen.

IBM, TM1, Planning Analytics and Cognos are trademarks of International Business Machines
Corporation, registered in many jurisdictions. SalTyDB is an independent product: it is not
affiliated with, endorsed by or sponsored by IBM, and the names are used only to say what
SalTyDB is compatible with. Performance comparisons name no product: they were measured by the
author on one machine and one synthetic model, and other models and machines will differ.

Additional term under section 7(e) of the GNU Affero General Public License: the license does
not grant rights to use the name SalTyDB, or the names of its authors, as trademarks or to
endorse or promote other products, beyond saying truthfully where a work comes from.
