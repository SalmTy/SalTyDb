# SalTyDB

An in-memory, multidimensional database. It serves the TM1 OData v4 REST API, and TM1 rules, MDX
and processes run on it. Which client programs were run with it, with what result and with which
setting, is in [docs/clients.md](docs/clients.md); a program not listed there was not run.

Start with [INSTALL.md](INSTALL.md): configuring, securing and starting the server, and
registering it to start with the machine.

| In this package | |
| --- | --- |
| `bin/saltydb` | The server |
| `config/saltydb.example.json` | An example configuration |
| `LICENSE.txt` | The license agreement |
| `sbom.cdx.json` | The software bill of materials (CycloneDX 1.5) |

| Document | Contents |
| --- | --- |
| [docs/installation.md](docs/installation.md) | Installing, securing, starting with the machine |
| [docs/configuration.md](docs/configuration.md) | The configuration file and every setting |
| [docs/multi-tenancy.md](docs/multi-tenancy.md) | Several databases on one server |
| [docs/security.md](docs/security.md) | Authentication, users, groups, cube, dimension, element and cell security |
| [docs/rest-api.md](docs/rest-api.md) | Every REST resource, action and query option |
| [docs/mdx.md](docs/mdx.md) | MDX queries, functions, calculated members, cellsets |
| [docs/data-model.md](docs/data-model.md) | Dimensions, hierarchies, elements, attributes, cubes and cells |
| [docs/rules.md](docs/rules.md) | Cube rules |
| [docs/processes.md](docs/processes.md) | Processes: language, functions, data sources |
| [docs/storage-and-recovery.md](docs/storage-and-recovery.md) | The write-ahead log, checkpoints, crash recovery, the event log |
| [docs/fault-reports.md](docs/fault-reports.md) | Reports of faults, kept on disk and sent by email or to a webhook |
| [docs/tm1-compatibility.md](docs/tm1-compatibility.md) | Compatibility behaviors, error codes, deliberate differences |
| [docs/clients.md](docs/clients.md) | The client products the server was run with, how, and what does not work with each |

## Notices

Copyright (c) 2026 Tyler Salminen. SalTyDB is licensed under the GNU Affero General Public
License, version 3 ([LICENSE.txt](LICENSE.txt)), or under a commercial license
([COMMERCIAL-LICENSE.md](COMMERCIAL-LICENSE.md)).

IBM, TM1, Planning Analytics and Cognos are trademarks of International Business Machines
Corporation, registered in many jurisdictions. SalTyDB is an independent product: it is not
affiliated with, endorsed by or sponsored by IBM, and the names are used only to say what
SalTyDB is compatible with. Using SalTyDB with IBM software is subject to your own license for
that software.

Additional term under section 7(e) of the GNU Affero General Public License: the license does
not grant rights to use the name SalTyDB, or the names of its authors, as trademarks or to
endorse or promote other products, beyond saying truthfully where a work comes from.

The open-source components the programs are built from, with their license texts and copyright
notices, are listed in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).
