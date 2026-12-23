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
  (never printed). The folder is removed afterwards (`--keep` leaves it). pytest's temporary
  folders are inside it (`--basetemp`), so what a suite writes for its client goes with it.
* Interrupted (Ctrl+C, or the signal a cancelled job sends), it stops the suite and the server and
  removes the folder all the same. A driver that is killed outright cannot: its folder stays in the
  system's temporary folder (`saltydb-clients-*`, with the configuration and the data) and is to be
  removed by hand.
* The suites are told where the server is through `SALTYDB_CLIENT_ADDRESS`, `_PORT`, `_BASE_URL`,
  `_USER`, `_PASSWORD`, `_DATABASE`, `_CUBE`, `_DIMENSIONS`.
* It stops the server it started and no other process.
* `--record <file>` puts `record.mjs`, a logging proxy, between the clients and the server: every
  request and answer is written as a line of JSON, without credentials.

`node --test tools/clients/run.test.mjs` tests the driver and the proxy; it needs neither a client
nor a server.

## Recordings and replays

`--record <file>` writes every request of the run. In the recording a request says who asked
without what signs him in (`user`: the name of a Basic sign-in; `session`: a digest of the session
cookie), and the suites mark where each of their scenarios begins (a request to `/__mark`, which
the proxy answers itself).

```
node tools/clients/replay.mjs <first.jsonl> <second.jsonl> --out crates/saltydb-server/tests/blackbox --from 53 [--summary <file.json>]
```

turns two recordings of the TM1py scenarios into the replay scenarios of the server's own test
suite (`53_scripting_*.json` onward): the requests in the order they were sent, each with the
answer TM1py was given, without TM1py's name: every request that changes something, every read of
a shape not replayed before, and what TM1py read after a change, each shape once up to the next
change. Two recordings, because what differs between them is not expected. It prints, and writes into the summary, what it left out and why. After a new
recording the files are written again (the old ones deleted first), and the list of scenarios in
`tests/blackbox.rs` follows the files. See [docs/clients.md](../../docs/clients.md) for what the
replays hold and do not hold.

`node --test tools/clients/replay.test.mjs` tests it.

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

### RushTI

```
<tools>/venv/Scripts/python -m pip install --require-hashes --no-deps -r tools/clients/rushti/requirements.txt
```

on top of TM1py's packages. `rushti/test_tasks.py` makes a cube and a process, writes a task file
of 20 tasks with dependencies (five ranks of four; the last task needs its whole rank), runs
`rushti run --max-workers 4` on it and checks, from what the process wrote, that every task ran,
that none ran before a task it needed, and, by the times each task wrote when it began and ended
(each waits a second), that several ran at the same time and never more than the workers. It does
not measure how long the run took: that is the machine's load as much as the workers. RushTI's
configuration with the run's password is deleted when RushTI has ended; its other files of the
run (its logs) are in the test's temporary folder, inside the driver's.

### bedrock

bedrock's license does not allow publishing its text, so it is not here and nothing of it is.
Fetch the asset of its release into its own folder of the tools folder:

```
<tools>/bedrock-4.1.4/processes-all.json    from https://github.com/cubewise-code/bedrock/releases/download/v4.1.4/processes-all.json
```

(or name the file with `SALTYDB_BEDROCK`). `bedrock/run.mjs` uses it only when its SHA-256 is the
recorded one. It posts all 91 processes, compiles each, lists those that do not compile by cause,
and runs one scenario of each of nine families on the driver's model, each with a result worked
out by hand (`SCENARIOS` in the file). It fails when a process is not posted, when fewer compile
than at the last run (`COMPILE_AT_LEAST`), or when a scenario does not give its result.
`SALTYDB_BEDROCK_DETAIL=<file>` writes the compile errors in full, for looking into a cause.

### Arc

Arc is not run by the driver: it is a program with a browser's screens, and its license is per
machine. It was walked by hand once (docs/clients.md). To walk it again: unzip Arc into its own
folder of the tools folder, start a SalTyDB with `Server.ReferenceClients` on,
start `node tools/clients/record.mjs --to http://127.0.0.1:<port> --out arc.jsonl`, write Arc's
`settings.yml` beside its program

```
portno: <a free port>
connections:
  - url: http://127.0.0.1:<the proxy's port>
    name: Zorblat
```

start Arc, open `http://127.0.0.1:<portno>` and walk the screens. The recording becomes the
replay scenario with

```
node tools/clients/replay.mjs arc.jsonl arc.jsonl --out crates/saltydb-server/tests/blackbox --from 77 --prefix developer_tool --whole screens --open --what "a developer tool" --leave BeginChangeSet
```

(`--open` for a server that asked for no sign-in, as the one walked; `--leave` for requests the
server does not answer yet, which are listed and not replayed). Starting a trial, accepting its
terms and signing in are the owner's to do.
