Catalog and shard logs, checkpoints, crash recovery, event log |
| [design/sharding.md](design/sharding.md) | Sharding architecture: shards, NUMA placement, consensus, stages S1-S4 |# SalTyDB Documentation

SalTyDB is an in-memory, multidimensional database written in Rust. It serves the TM1
OData v4 REST API, and TM1 rules, MDX and processes run on it. Which client programs were run
with it, with what result, is in [clients.md](clients.md); a program not listed there was not run.

| Document | Contents |
| --- | --- |
| [installation.md](installation.md) | The release package: install, secure, run as a service, containers |
| [getting-started.md](getting-started.md) | Build, run, first cube in six requests |
| [configuration.md](configuration.md) | The central `saltydb.json` file and every setting |
| [multi-tenancy.md](multi-tenancy.md) | Hosting several databases on one server |
| [rest-api.md](rest-api.md) | Every implemented REST resource, action and query option |
| [mdx.md](mdx.md) | MDX queries, functions, calculated members, cellsets, cross-database queries |
| [data-model.md](data-model.md) | Dimensions, hierarchies, elements, attributes, cubes and cells |
| [rules.md](rules.md) | Cube rules: language, feeder-less consolidation, caching |
| [processes.md](processes.md) | Processes: language, functions, data sources, statuses, commit and rollback |
| [security.md](security.md) | Authentication (Basic, OAuth/OIDC), users, groups, cube / dimension / element security |
| [storage-and-recovery.md](storage-and-recovery.md) | Transaction log, checkpoints, crash recovery, event log |
| [fault-reports.md](fault-reports.md) | Reports of panics, unclean ends, errors and stalls, kept on disk and sent by email or to a webhook |
| [tm1-compatibility.md](tm1-compatibility.md) | Compatibility behaviors, error codes, deliberate deviations |
| [clients.md](clients.md) | The client products SalTyDB was run with (TM1py, RushTI, bedrock, Arc), how, and what does not work |
| [testing.md](testing.md) | Unit and engine tests, the REST blackbox suite, clusters, load and chaos tests |
| [roadmap.md](roadmap.md) | What comes next |
| [changelog.md](changelog.md) | What each milestone brought |
| [tm1-feature-audit.md](tm1-feature-audit.md) | TM1's features one by one: which SalTyDB has, has in part, or leaves out |
| [design/concurrency.md](design/concurrency.md) | Lock order, what may be held across a hop to another thread, the thread-locals and who sets them |
| [design/calculation-engine.md](design/calculation-engine.md) | How consolidations and rules are evaluated without feeders |
| [design/feederless-research.md](design/feederless-research.md) | The research behind the feederless engine: approaches weighed, and proposals not built |
| [design/planning-use-cases.md](design/planning-use-cases.md) | Planning models the engine is measured against |
| [design/performance-audit.md](design/performance-audit.md) | Measured weaknesses and what was done about each |

## Notices

Copyright (c) 2026 Tyler Salminen. SalTyDB is licensed under the GNU Affero General Public
License, version 3 (`LICENSE.txt`), or under a commercial license (`COMMERCIAL-LICENSE.md`).

IBM, TM1, Planning Analytics and Cognos are trademarks of International Business Machines
Corporation, registered in many jurisdictions. SalTyDB is an independent product: it is not
affiliated with, endorsed by or sponsored by IBM, and the names are used only to say what
SalTyDB is compatible with. Using SalTyDB with IBM software, for example bringing a model over
from a TM1 server, is subject to your own license for that software.

Additional term under section 7(e) of the GNU Affero General Public License: the license does
not grant rights to use the name SalTyDB, or the names of its authors, as trademarks or to
endorse or promote other products, beyond saying truthfully where a work comes from.
