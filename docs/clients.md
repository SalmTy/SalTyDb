# Client products

What SalTyDB was run with, how, and what does not work. Each line says what was run, not more:
"run with" is not "certified", and a product that was not run is said not to have been.

The clients below were written for TM1. They need `"ReferenceClients": true` in `Server`
([configuration](configuration.md#clients-written-for-tm1)): it is off by default, and without it
TM1py cannot be started at all. Every run and every replay below has it on, except where said.

| Client | Version | What was run | Result (2026-12-22, SalTyDB 0.9.0-beta.26) |
| --- | --- | --- | --- |
| TM1py | 2.7.0, Python 3.12 | 473 scenarios of our own (`tools/clients/tm1py`) against a server started for the run | 445 pass; 28 are calls SalTyDB does not answer as TM1py needs, each marked with the request and the answer |
| mdxpy | 1.3.2 | every set function it builds, executed (in the TM1py scenarios, `test_run_mdxpy.py`, 89 scenarios) | all pass |
| RushTI | 2.4.0 | a task file of 20 tasks of one process with dependencies, in five ranks of four, on four workers (`tools/clients/rushti`) | all 20 ran, none before a task it needed, and several at the same time, never more than the four workers (by the times the processes wrote) |
| bedrock | 4.1.4 | all 91 processes posted and compiled; one scenario of nine families run and its result checked by hand (`tools/clients/bedrock`) | 91 posted, 88 compile, 9 of 9 scenarios give their result |
| Arc | 6.1.0, Community Edition (no license, no trial) | walked by hand once, against a server that asks for no sign-in: the tree, the cube viewer, the subset editor, the lists of processes and chores, the sessions | reads work; **a cell written in the cube viewer is not written** (below) |

Not run:

| Product | Why | What is known |
| --- | --- | --- |
| Planning Analytics for Microsoft Excel | no Excel and no add-in here, and by its documentation it connects through Planning Analytics Workspace, not to a database | requests of the shapes it is documented to send are answered (below); that is all that is known |
| Planning Analytics Workspace | not available here | by its documentation it finds databases through an admin host, which SalTyDB does not have. Not tried |
| Reporting and BI tools (Power BI and others), and any program not named on this page | not run | nothing |
| Architect, Perspectives and other programs of TM1's own protocol | cannot connect | they do not speak REST |
| A client that signs in only through CAM or integrated Windows login | cannot sign in | SalTyDB has Basic sign-in, application tokens and OAuth 2.0 / OpenID Connect tokens |

## How the claims are kept true

Two layers:

* **The clients themselves**, run against a server started for the run by
  [`tools/clients/run.mjs`](../tools/clients/README.md): once a week and on demand
  (`.github/workflows/clients.yml`), and by hand. This is what says a client works.
* **What the clients sent, replayed** by the normal test suite on every change, with no client
  present: the scenarios `53` to `79` of `crates/saltydb-server/tests/blackbox`, each on one node and
  on a two-node cluster. This is what keeps a change of the server from breaking a client between
  two runs of the first layer. A replay that passes while the client's own run fails means the
  client changed.

| Replayed | Scenarios | Steps | Made from |
| --- | --- | --- | --- |
| TM1py with mdxpy (`53`-`76`, "scripting") | 24 | 5,894 | two recordings of the 473 scenarios (9,520 requests, 693 shapes). Of the 473, 100 sent no shape not already replayed and changed nothing but what they made themselves, and 8 did not send the same requests in both recordings (they wait for something, or ask by the time of day): those are not replayed |
| Arc (`77`, "developer tool") | 1 | 50 | the one walk by hand (223 requests, 38 shapes) |
| The Excel add-in (`78`, "documented") | 1 | 40 | no recording: shapes written by hand from public sources (below) |
| The default (`79`) | 1 | 6 | the scripting client's sign-in against a server with the setting off: the session has the server's own cookie name and is read under that name alone (the same session sent under TM1's cookie name is refused), and `ProductVersion` reads the server's own version |

A shape is a request without the names it asks of: its method, its path, its query options, the
properties of its body (with the text of an MDX statement, of a process and of rules), its status.
Every request that changes something is replayed, every read of a shape not replayed before, and
what the client read after a change (each shape once, up to the next change): without those a
change would be held to its status alone. The expected answer is the one the client was given by
this server. It is the server's answer, not a proof that it is right: where SalTyDB answers
otherwise than the client asked (the zeros below), the replay holds what SalTyDB answered. Of the
5,990 steps of these scenarios 4,189 hold a body; most of the others are changes answered without
content, which the reads after them hold. Where the client read nothing back after
a change, the replay still holds that change to its status only. What differed between
the two recordings (a cellset's name, a time, a session's number) is not expected; what is the
recorded server's own surroundings (its whole configuration, its event log, which a server inside a
test does not have) is expected by its status or its properties only. `tools/clients/replay.mjs`
writes the scenarios, and says which of these applied where.

RushTI and bedrock have no replay of their own: RushTI sends TM1py's requests, and bedrock is
process code, whose forms have tests in `tests/regress_server/process_library.rs`.

## What does not work

### TM1py

The 28 marked scenarios are in `tools/clients/tm1py` (`xfail`), each with its reason: among them
applications (the folders of references), what an editor keeps with a process (`UIData`), the
loggers' names and levels, the message log followed as it grows, `$expand` nested without an end
under a consolidation, and the description of the API asked for as JSON.

Two of them are a difference in what comes back, not a refusal: `execute_mdx_csv` and
`execute_mdx_dataframe` with `use_blob=True` leave zeros out by default (`skip_zeros=True`; TM1py
has a process set `ViewExtractSkipZeroesSet` on a view it makes of the MDX and write the view to a
file). SalTyDB feeds a process whose source is an MDX view every cell of its cellset
([processes](processes.md#data-sources)), so the empty cells come back as rows with 0. Without
`use_blob` the same calls leave them out. What TM1 does with that setting on an MDX view was not
checked against a TM1 server.

TM1py's own test suite (1,436 tests written against TM1) is run as a measurement and is no gate
(`tools/clients/README.md` says how). On 2026-12-22: 846 passed, 185 failed, 342 errors and 63
skipped with the driver's settings. One of its files (`ProcessService_test`, 51 tests) makes a
subset in a dimension it picks by chance, and its setup fails when the pick is an attribute
control dimension, where SalTyDB refuses subsets: run again alone, 47 of its tests passed, which
makes 893, the count of the run before. With `Engine.MdxStrictNames` off and no minimum length of
passwords (the suite writes `[Dimension].[Element]` and uses short passwords): 986 passed, 95
failed, 291 errors, 64 skipped. The largest causes of what does not pass: process code TM1py sends
with a line break after every character (243 tests of one file), applications (42), and a
dimension that cannot be deleted while a cube uses it (50).

TM1py itself sends process code with a line break after every character in a few of its calls
(`security_refresh`, `save_data` and three more): TM1 reads a name across line breaks, SalTyDB does
not. Those calls fail.

### bedrock

Three processes do not compile:

| Process | Cause |
| --- | --- |
| `}bedrock.cube.data.import` | `ChoreAttrPutS`: chores, processes, subsets and views have no attributes here |
| `}bedrock.server.localize` | `SubsetAttrInsert`: the same |
| `}bedrock.server.util.string.validate` | its Prolog, as published in the release, ends inside a `WHILE` loop with no `END`. Whether TM1 takes it is not established |

Compiling is not running: of the 88, nine were run. Functions SalTyDB takes and does nothing for
(feeders, bulk load mode) compile too. A process that names a language for an attribute compiles
and fails when it runs: values per language are not kept.

### Arc

Arc 6.1.0 started with no license ("Community Edition") and connected to a server that asks for no
sign-in, listed in its `settings.yml` by its address. No terms were accepted, no trial started, no
account made and no password typed. What it did:

| Screen | Result |
| --- | --- |
| The tree (dimensions, cubes, processes, chores, applications) | works |
| Cube viewer: a cube's default view, recalculated | works; the values are the cube's |
| Cube viewer: a value typed into a cell | **not written.** Arc first asks for the cell with `DrillthroughScripts`, then asks for `/api/v1/undefined` three times (something it looked for in the answer was not there), then sends `POST BeginChangeSet`, which SalTyDB does not have (404), and stops. The cell keeps its value |
| Subset editor: all elements of a hierarchy | works |
| Lists of processes and of chores | work (empty in the model walked) |
| Sessions | works: the session and its thread are listed |
| Settings, MDX Lab | "Developer License Required": not walked. So are the rule, process and hierarchy editors, the debugger and the logs, by Arc's list of what its license covers |

Also asked and answered 404, with no visible effect: `StaticConfiguration/Modelling/EnableNewHierarchyCreation`,
the dimension `}Cultures`, the cube `}CubeProperties`.

Not established: Arc with a server that asks for a sign-in (its sign-in form was not used); every
screen behind the license; whether Arc's license terms, which are shown when a trial is started
and are not in its download, allow this use.

### Planning Analytics for Microsoft Excel

Not run. These are the request shapes of scenario `78`, each with where it is documented. They are
the REST API's documented forms for what the add-in's documentation says it does (it "requires the
use of TM1 REST APIs"); what the add-in really sends, in what order and with which options, is not
public and was not seen.

| Shape | Source |
| --- | --- |
| `GET Configuration` | named in the connection error of another IBM client (XTR-ERR-0007); the REST API's entity model |
| `POST ExecuteMDX?$expand=Cells/$count` | a log line of the add-in quoted in an IBM community thread (the thread was not recorded when it was read) |
| `POST Cubes('c')/Views('v')/tm1.Execute?$expand=...`, `GET Cellsets('id')?$expand=Cells(...)`, `PATCH Cellsets('id')/Cells` with `[{"Ordinal": n, "Value": v}]`, `DELETE Cellsets('id')` | IBM, *TM1 REST API*, "Cellsets": <https://www.ibm.com/docs/en/SSD29G_2.0.0/com.ibm.swg.ba.cognos.tm1_rest_api.2.0.0.doc/t_tm1_rest_api_cellsets.html> |
| `POST ExecuteMDX`, `POST ExecuteMDXSetExpression`, `POST Cubes('c')/tm1.Update` | IBM, *TM1 REST API*, the actions of the entity model: <https://www.ibm.com/support/knowledgecenter/SSD29G_2.0.0/com.ibm.swg.ba.cognos.tm1_rest_api.2.0.0.doc/r_restapi_v1_csdl_actions.html>; the body of `tm1.Update` (`Cells` with `Tuple@odata.bind`, `Value`) as in the IBM community thread "REST API - update a single cell value": <https://community.ibm.com/community/user/discussion/rest-api-update-a-single-cell-value> |
| Lists for pickers: `Cubes`, `Dimensions`, `.../Elements` with `$select`, `$top`, `$skip` and `$count`, `.../Components`, `.../Parents`, `.../ElementAttributes`, `.../Subsets('s')?$expand=Elements`, `Cubes('c')/Views('v')?$expand=tm1.NativeView/...` | the same entity model (the sets and their navigation properties) with OData's query options |
| That the add-in uses the REST API at all, and through what | IBM support, "Planning Analytics for Microsoft Excel no longer requires PMHub": <https://www.ibm.com/support/pages/node/883120>; conformance requirements: <https://www.ibm.com/support/pages/ibm-planning-analytics-microsoft-excel-conformance-requirements> |

One answer of that scenario is worth knowing: after cells are written through a cellset, the
cellset read again holds the values it was executed with; a new query shows what was written.
Whether the add-in depends on the other behaviour is not established.

To test the add-in itself, someone with desktop Excel, the add-in and a Workspace would record one
session through `tools/clients/record.mjs`; the recording becomes a replay as Arc's did.

## Not affiliated

TM1py, mdxpy, RushTI, bedrock and Arc are of Cubewise; Planning Analytics for Microsoft Excel and
Planning Analytics Workspace are IBM's; Excel is Microsoft's. SalTyDB is not affiliated with,
endorsed by or sponsored by any of them. None of these products is in this repository: the tests
fetch what their licenses allow fetching, and bedrock's text, which its license does not allow
publishing, is used and never copied.
