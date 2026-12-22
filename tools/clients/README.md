# Client products run against SalTyDB

`run.mjs` starts a SalTyDB server for the run, puts a small model into it, runs each client
product's suite against it and stops the server again. The suites prove that a real client works;
the request shapes they send are replayed by the server's own test suite on every change.

```
node tools/clients/run.mjs [--bin <saltydb>] [--build] [--tools <folder>] [--python <python>]
                           [--only <client>]... [--require <client>]... [--record <file.jsonl>] [--keep]
```

| Exit status | Meaning |
| --- | --- |
| 0 | every suite that ran passed |
| 1 | a suite failed, a client named with `--require` is not on this machine, or the server did not start |
| 77 | nothing ran: no client is on this machine |

A client that is not on the machine prints `NOT RUN: <reason>` and is no failure unless it is
named with `--require`.

## The server must have `Server.ReferenceClients` on

These clients read a TM1 version number out of `Configuration/ProductVersion` and look for their
session under TM1's cookie name. SalTyDB answers so only with
[`"ReferenceClients": true`](../../docs/configuration.md#clients-written-for-tm1) in `Server`; it
is off by default. The driver's server has it on. Without it TM1py cannot be constructed at all
(its version check fails on SalTyDB's own version text).

## What the driver does

* Server binary: `--bin`, else `SALTYDB_BIN`, else the newest of `target/release` and
  `target/debug`. `--build` builds the release binary first (`SALTYDB_CARGO_FLAGS` adds arguments).
* A free port of this machine, a new temporary folder with the configuration and the data, one
  database (`Zorblat`), Basic sign-in, the administrator `Admin` with a password made for the run
  (never printed). The folder is removed afterwards (`--keep` leaves it).
* The suites are told where the server is through `SALTYDB_CLIENT_ADDRESS`, `_PORT`, `_BASE_URL`,
  `_USER`, `_PASSWORD`, `_DATABASE`, `_CUBE`, `_DIMENSIONS`.
* It stops the server it started and no other process.
* `--record <file>` puts `record.mjs`, a logging proxy, between the clients and the server: every
  request and answer is written as a line of JSON, without credentials.

`node --test tools/clients/run.test.mjs` tests the driver and the proxy; it needs neither a client
nor a server.

## The clients are not in the repository

They live in a tools folder outside it: `--tools <folder>`, else `SALTYDB_CLIENT_TOOLS`, else a
folder `saltydb-client-tools` beside the repository.

### TM1py

Python 3.12 and the pinned packages of [`tm1py/requirements.txt`](tm1py/requirements.txt) (every
file by its hash), in a virtual environment of the tools folder:

```
python -m venv <tools>/venv
<tools>/venv/Scripts/python -m pip install --require-hashes -r tools/clients/tm1py/requirements.txt
```

(`<tools>/venv/bin/python` on Linux.) Or name any Python that has the packages with `--python`.
The scenarios are `tm1py/test_*.py`, run with pytest. They create and delete objects: never point
them at a server whose data matters.

| Scenario file | What it runs |
| --- | --- |
| `test_connect.py` | sign in, the version, who am I, the server's name, the session cookie, a list of cubes and dimensions, sign out, a wrong password |
| `test_model_*.py` (7 files) | dimensions, hierarchies, elements, edges, attributes, subsets and element security: created, read back, changed and deleted through TM1py |
| `test_cells_*.py` (7 files) | cubes, cell reads (MDX, views, cellsets, data frames), cell writes and spreading, views, rules, sandboxes |
| `test_run_*.py` (9 files) | processes, chores, users and groups, sessions, files, logs, applications; `test_run_mdxpy.py` executes every set function mdxpy builds; `test_run_roundtrips.py` writes one way and reads back another (a user's type, an attribute of a consolidated element, a text with a line break through a file, a dimension sorted by a process, several annotations at once) |

A scenario marked `xfail(strict=True)` is a call SalTyDB does not answer as TM1py needs; its reason
names the request and the answer. It fails the run on the day it starts passing, so the mark is
removed with the fix.

#### TM1py's own test suite, as a measurement

TM1py's source has a test suite of its own (`Tests/`, about 1,400 tests written against TM1). It is
not in this repository and is no gate; run against SalTyDB it says how much of TM1py as a whole
is answered:

```
node tools/clients/tm1py-suite.mjs <saltydb> <TM1py source>/Tests <python> <out folder> [minutes a file] [files] [relaxed]
node tools/clients/tm1py-suite-stats.mjs <out folder> [--list]
```

The first starts a server of its own as `run.mjs` does (the suite closes sessions, disconnects
users and deletes objects by fixed names), writes a `config.ini` with the run's password into the
`Tests` folder for the run and removes it again, and runs the suite file by file; the second
prints the counts and the failures by cause. `relaxed` starts the server with
`Engine.MdxStrictNames` off and `Security.PasswordMinimumLength` 0: TM1py's tests write
`[Dimension].[Element]` in MDX and use short passwords, which SalTyDB refuses by default.
