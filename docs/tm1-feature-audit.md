# TM1 feature audit

The TM1 (Planning Analytics, TM1 Server 11.8 and v12) feature set compared with what SalTyDB
implements. Each status was checked against the code as of the `milestone-1-core-engine` branch
(Nov 2026). Paths are relative to the repository root.

Status: **Implemented**, **Partial**, **Missing**, **Intentionally different** (a deliberate
deviation or something SalTyDB has no need for). **Unverified** marks a claim about TM1, or about
SalTyDB, that was not confirmed.

Two failure modes matter most when you port a model:
* A process that calls a function SalTyDB does not know **does not compile**
  (`Invalid function name`, `crates/saltydb-ti/src/parse.rs`), so the whole process is
  unusable.
* A rule file with an unknown function **does not compile**, and the cube's rules stay
  inactive (`Unknown function`, `crates/saltydb-core/src/rules/eval.rs`).

Each missing TI or rules function below therefore blocks the whole process or rule file that
uses it, not just one statement.

## Summary: most significant gaps, ranked by porting value

| # | Gap | Why it matters |
| --- | --- | --- |
| 1 | **Missing TI functions**: none of those listed remain. Added since this audit, checked on the reference server: `CubeAttr*`/`DimensionAttr*`, `DimensionTopElementInsert`/`HierarchyTopElementInsert`, `HierarchyContainsAllLeaves`, `CubeTimeLastUpdated`, `CubeRuleAppend`, `DimensionUpdateDirect`, `ServerSandbox*`, `Get`/`SetUseActiveSandboxProperty`, `GetProcessErrorFilename`/`Directory`, `NewDateFormatter`, `ServerShutDown`. `DimensionElementInsertByAlias`, `CreateHierarchyByAttribute` and `CubeSetConnParams` were listed wrongly: the reference server does not know them. Earlier: `RunProcess`, `ViewCreateByMDX`/`ViewMDXSet`, the subset helpers, `ElementAttrInsert`/`Delete`, `HierarchyElementPrincipalName`, `ChoreQuit`, `ProcessExists`, session variables, the bulk-mode and lock no-ops, `DATES`/`TIME`/`TIMVL`/`CODEW`/`CHARW`, trig and financial functions (checked on the reference server) | Any process that uses one fails to compile |
| 2 | ~~**`ExecuteCommand`**~~: runs the command line through the shell (`Processes.AllowExecuteCommand`) | Real models call batch files and scripts for exports, archiving and integration |
| 3 | **Rules functions**: `UNDEFVALS` now makes rule zeros values, as on the reference server (which does not make empty cells undefined either). Earlier: all added since this audit and checked on the reference server (`NOW`, `TODAY`, `TIME`, `TIMVL`, `TABDIM`, `DNEXT`, `DNLEV`, `CODEW`, `CHARW`, trig, `FV`/`PV`/`PAYMT`). `SUBSIZ`, `SUBNM`, `ATTRSL`, `ATTRNL` were listed here wrongly: the reference server rejects them in rules too. | An unknown function makes the whole rule file inactive |
| 4 | ~~**Drill-through**~~: `DrillthroughRules` (`}CubeDrill_` cubes), `}Drill_` processes with `ReturnViewHandle`/`ReturnSQLTableHandle`, `HasDrillthrough`, `DrillthroughScripts` and their execution, `ExecuteCubeDrillthrough`/`ExecuteRelationalDrillthrough`; the port copies drill rules and drill processes. MDX `DRILLTHROUGH` is not offered (Unverified whether the reference server has it) | Common in reporting models |
| 5 | ~~**Audit / message log queries**~~: `AuditLogEntries` (`Engine.AuditLog`), `MessageLogEntries`. `TransactionLogEntries` reads the write-ahead logs (changes since the last checkpoint, with the user, without the old value): no separate transaction log is kept | Compliance reporting |
| 6 | **CAM, LDAP and integrated Windows login**, plus the CAM TI functions | Many on-premises installations log in this way; SalTyDB offers Basic and OAuth/OIDC only |
| 7 | ~~**Element `Format` attribute and localization**~~: `FormatString` from the members' `Format` attribute (checked on the reference server), cube and dimension attributes (localized attributes were implemented and later taken out: a deliberate deviation) | |
| 8 | ~~**MDX `TM1Member`, `TM1Ignore_BadTuples`**~~: both, checked on the reference server (`TM1IGNORE_BADTUPLES` is an axis keyword) | Generated MDX from TM1 clients uses them |
| 9 | **File manager and deployment REST**: `Contents` (`Blobs` documents as `.blb` files), `Loggers` and `StartupChores` added. Git deployment is not planned | Needed by PAW-style administration; startup chores initialize a model |
| 10 | ~~**Capability and application security**~~: `}Capabilities` (enforced for sandboxes, spreading, data reservation), `}ApplicationSecurity` (no applications to govern), `OperationsAdmin` rights, `PasswordMinimumLength`, `MaximumLoginAttempts` | Delegated administration and policy compliance |
| 11 | ~~**Minor-error controls**~~: `OnMinorErrorDoItemSkip`, `MinorErrorLogMax` and `DatasourceType` in the Prolog act as on the reference server | These change load behavior silently |
| 12 | **Sandbox dimension**: not offered, by choice (no user need); the sandbox TI functions are in. On the reference server (`EnableSandboxDimension=T`) every cube gets a first dimension `Sandboxes` (`Base` and the included sandboxes) in MDX and REST, not in processes, that reads and writes per sandbox | Needed for what-if comparison across sandboxes |
| 13 | **Performance monitor** (`}Stats*` cubes) | Operational dashboards read them |

Feeders are not on this list: the engine is feederless by design (spec).

## Server and administration

| Feature | TM1 | SalTyDB status | Notes |
| --- | --- | --- | --- |
| Configuration file | `tm1s.cfg` (INI), per server | Intentionally different | One JSON file for many databases (`docs/configuration.md`, `crates/saltydb-server/src/config.rs`; a database's own settings in `crates/saltydb-core/src/config.rs`) |
| `ServerName`, `DataBaseDirectory`, `LoggingDirectory` | Yes | Intentionally different | `Databases[].Name`, `Storage.DataDirectory`, `Logging.Directory` |
| `HTTPPortNumber`, `UseSSL` | Yes | Implemented | `Server.Port`, `Server.Tls` (TLS 1.2/1.3) |
| `IntegratedSecurityMode` 1–5 | Yes | Partial | `Security.Mode` `None`/`Basic`/`OAuth`/`Mixed`. Modes 2/3 (Windows), 4/5 (CAM) missing |
| `AllowSeparateNandCRules` | Yes | Always on (deliberate deviation) | No setting: a statement for another kind of cell is always passed over |
| `MTQ`, `MTFeeders`, `ParallelInteraction`, `ReadersBypassWriters`, `PersistentFeeders`, `VMM`/`VMT` | Yes | Intentionally different | Parallel kernels, snapshot reads and automatic caches; no tuning needed. Feeder settings do not apply |
| `MaximumViewSize` | Yes | Partial | A fixed 20M-tuple limit (code 88); `Server.CellsetMemoryMb` for stored cellsets |
| `HTTPSessionTimeoutMinutes`, `IdleConnectionTimeOutSeconds` | Yes | Implemented | `Security.SessionTimeoutMinutes` |
| `SaveTime` (periodic save), `DownTime` (scheduled shutdown) | Yes | Intentionally different / Missing | Always durable (WAL plus automatic checkpoints). `DownTime` missing |
| `StartupChores` | Yes | Implemented | `Processes.StartupChores`; the port report names it |
| `PasswordMinimumLength`, `MaximumLoginAttempts`, `PasswordSource` | Yes | Partial | The first two (`Security.*`); `PasswordSource` does not apply (no CAM) |
| `AuditLogOn`, `AuditLogMaxFileSize` | Yes | Implemented | `Engine.AuditLog` (on by default), `Engine.AuditLogMaxMb`, `Engine.AuditLogKeepDays`; entries hash-chained |
| `PerformanceMonitorOn` (`}Stats*`) | Yes | Missing | |
| `EnableTIDebugging` | Yes | Intentionally different | Always on for administrators |
| `DisableSandboxing`, `EnableSandboxDimension`, `JobQueuing`, `MaximumUserSandboxSize` | Yes | Partial | `DisableSandboxing` is reported only (`crates/saltydb-server/src/configuration.rs`); the others are missing |
| Dynamic configuration (`ActiveConfiguration` PATCH) | Most parameters | Partial | SalTyDB's own settings; only `Server.BatchParallelReads` can be changed |
| Transaction log (`tm1s.log`) for recovery | Yes | Intentionally different | CRC-framed CBOR WAL with group commit (`crates/saltydb-core/src/wal.rs`); always on |
| Transaction log as a query source (cell change history) | Yes (REST `TransactionLogEntries`) | Partial | From the write-ahead logs: changes since the last checkpoint, with the user, no old value |
| Message log (`tm1server.log`) | Yes (REST `MessageLogEntries`) | Implemented | NDJSON event log, rotated daily |
| Audit log | Yes (REST `AuditLogEntries`) | Implemented | Model changes, sign-ins (and refused ones), sign-outs; hash-chained |
| Logger levels (`tm1s-log.properties`, REST `Loggers`) | Yes | Implemented | Eight loggers of SalTyDB's own |
| Process error logs | Yes | Implemented | In memory, `Processes.MaxErrorLogs`; `ProcessError_*.log` name instead of `TM1ProcessError_*` |
| Sessions | Yes | Implemented | `crates/saltydb-server/src/sessions.rs`; JWT cookie `SalTyDBSessionToken` (`TM1SessionId` with `Server.ReferenceClients`) |
| Threads / top monitor, cancel | Yes | Implemented | `crates/saltydb-server/src/threads.rs`; lock counts are always 0 and system threads are not listed |
| Sandboxes | Yes | Implemented | Delta layer (`crates/saltydb-core/src/sandbox.rs`); see Other |
| `}` control dimensions `}Clients`, `}Groups`, `}Cubes`, `}Dimensions`, `}Processes`, `}Chores`, `}Hierarchies` | Yes | Implemented | `crates/saltydb-core/src/security.rs` |
| Control cubes `}ClientGroups`, `}CubeSecurity`, `}DimensionSecurity`, `}ElementSecurity_*`, `}CellSecurity_*`, `}ProcessSecurity`, `}ChoreSecurity`, `}CubeProperties`, `}DimensionProperties`, `}HierarchyProperties`, `}ClientProperties`, `}ElementAttributes_*`, `}PickList_*`, `}SecurityOverlayGlobal_*` | Yes | Implemented | Property cubes act on `LOCK`, `DATARESERVATIONMODE`, the sort properties, level names and default members, `ReadOnlyUser` and `IsDisabled`; other properties are stored only |
| `}CubeAttributes`, `}DimensionAttributes`, `}Capabilities`, `}ApplicationSecurity`, `}CubeDrill_*` | Yes | Implemented | |
| `}Stats*`, `}ClientCAMAssociatedGroups`, `}ClientSettings` | Yes | Missing | |
| Chores: definition, tasks, on-demand run, schedule | Yes | Implemented | `crates/saltydb-core/src/ti/chore.rs`, `crates/saltydb-server/src/chore.rs` |
| Chore `SingleCommit` | One commit at the end | Intentionally different | Each task commits when it ends |
| Chore `DSTSensitive` | Yes | Partial | Stored; `StartTime` is in UTC (Unverified whether DST shifts the schedule) |
| Restart and recovery | Loads `.cub` files, replays the log | Intentionally different | Newest valid checkpoint plus WAL replay; run files mapped from disk (`docs/storage-and-recovery.md`) |
| `SaveDataAll`, `CubeSaveData`, `CubeUnload`, load on demand | Yes | Intentionally different | No-ops: data is always persistent and loaded |
| Server shutdown from a process (`ServerShutDown`) | Yes | Implemented | The server stops once the run has ended |
| Multiple databases per server | v12 only | Implemented | `/{Database}/api/v1/` (`docs/multi-tenancy.md`) |
| Clustering, sharding, failover | No | Intentionally different (extension) | Raft groups, two-phase commit (`crates/saltydb-server/src/raft.rs`, `cluster.rs`) |

## Model objects

### Dimensions, hierarchies, levels, attributes, subsets

| Feature | TM1 | SalTyDB status | Notes |
| --- | --- | --- | --- |
| Numeric, string and consolidated elements; weighted edges; elements with several parents | Yes | Implemented | `crates/saltydb-core/src/dimension.rs` |
| Alternate hierarchies, shared leaves, automatic `Leaves` | Yes | Implemented | Deleting the default hierarchy is refused (deviation) |
| Levels; level names from `}HierarchyProperties` | Yes | Implemented | REST `Levels`; `RefreshMdxHierarchy` |
| Default member | Yes | Implemented | `}HierarchyProperties` `defaultMember`, otherwise the first root |
| Dimension sort (`SORTELEMENTSTYPE` and the others) | Yes | Implemented | Applied at the next structure change; `DimensionSortOrder` sets the properties and sorts |
| Numeric, string and alias attributes; values on consolidations | Yes | Implemented | `}ElementAttributes_*` cubes, which take rules |
| `Caption` attribute | Yes | Implemented | |
| Localized attributes (`}LocalizedElementAttributes_*`, `AttrSL`/`AttrNL`) | Yes | Not offered (deliberate deviation) | An attribute has one value; the `...L` functions give it; the cell `Language` property is always 1033 |
| `Format` element attribute applied to cells | Yes | Implemented | `FormatString`; `FormattedValue` differs (see compatibility) |
| `SwapAliasWithPrincipalName` | Yes | Missing | Compiles; reports a minor error when run |
| Cube and dimension attributes | Yes | Implemented | `}CubeAttributes`, `}DimensionAttributes`; REST `Attributes` shows them after `Caption` |
| Static and dynamic (MDX) public subsets | Yes | Implemented | REST and `TM1SubsetToSet` |
| Private subsets | Yes | Implemented | |
| Session subsets | Not in 11 (newer clients) | Implemented (extension) | `crates/saltydb-server/src/session_subsets.rs` |
| Subset display alias, expand-above, format style | Yes | Missing | `Alias` always reads as empty (`crates/saltydb-server/src/rest/graph.rs`) |
| User-defined consolidations | Yes (UDC) | Implemented | MDX `WITH MEMBER ... AS Aggregate(set)` |
| Object locks (`tm1.Lock`) | Yes | Implemented | Cubes, dimensions, elements |

### Views

| Feature | TM1 | SalTyDB status | Notes |
| --- | --- | --- | --- |
| Native views (rows, columns, titles, suppression, `FormatString`) | Yes | Implemented | Run as MDX (`crates/saltydb-core/src/view.rs`) |
| MDX views | Yes | Implemented | |
| Public and private views | Yes | Implemented | |
| View extract settings (skip zeros, calculations, rule values) | Yes | Implemented | `ViewExtractSkipConsolidatedStringsSet` missing |
| Zero suppression in native and MDX views | Yes | Implemented | Candidate tuples come from cells that can be non-zero |

### Cube properties

| Feature | TM1 | SalTyDB status | Notes |
| --- | --- | --- | --- |
| Picklists (`Picklist` attribute, `}PickList_*`; static, dimension, subset) | Yes | Implemented | `crates/saltydb-core/src/picklist.rs`; follows the TM1 docs (the reference server did not report picklists) |
| Cell formats | Yes | Implemented | See the `Format` attribute above |
| Drill-through rules, `}CubeDrill_*` cubes, drill processes | Yes | Implemented | `crates/saltydb-core/src/drill.rs`, `crates/saltydb-server/src/drill.rs` |
| Data reservation (`DATARESERVATIONMODE`, `CubeDataReservation*`) | Yes | Implemented | `crates/saltydb-core/src/reservation.rs`; process functions only (TM1 has no REST for it either: Unverified) |
| Annotations | Yes | Implemented | `crates/saltydb-server/src/annotations.rs` |
| `MEASURES_DIMENSION`, `TIME_DIMENSION`, `LOGGING`, `VMM`, `VMT` | Yes | Partial | Stored only |
| Virtual, SAP and replicated cubes | Yes (legacy) | Missing | Not planned |

### Element and cell security

See [Security](#security).

## Rules

| Feature | TM1 | SalTyDB status | Notes |
| --- | --- | --- | --- |
| Feeders, `FEEDERS;`, `SKIPCHECK;` | Required for sparse consolidation | Intentionally different | Feederless engine. Feeder sections are parsed and ignored (`crates/saltydb-core/src/rules/parser.rs`). `tm1.TraceFeeders`/`CheckFeeders` answer empty |
| `FEEDSTRINGS` | Yes | Intentionally different | Accepted, ignored |
| `UNDEFVALS` | Yes | Implemented | Rule zeros are values; the empty-leaf `FormattedValue` is not blanked |
| `N:`, `C:`, `S:`, unqualified statements | Yes | Implemented | |
| `STET`, `CONTINUE` | Yes | Implemented | Control flow anywhere in an expression |
| Areas: `'e'`, `'Dim':'e'`, `{'a','b'}`, unquoted qualifiers | Yes | Implemented | |
| `DB()` | Yes | Implemented | A missing cube reads as empty |
| `'Hierarchy:Element'` addressing, `'Dim:Hier'` in element functions | Yes | Implemented | `lookup` in `crates/saltydb-core/src/rules/compile.rs` |
| `ConsolidateChildren`, `ConsolidatedAvg`/`Count`/`Min`/`Max`/`CountUnique` | Yes | Implemented | |
| Arithmetic and logic: `+ - * / \ ^`, `\|`, comparisons, `@` comparisons, `& % ~` | Yes | Implemented | |
| `IF` | Yes | Implemented | |
| Math: `ABS`, `ROUND`, `ROUNDP`, `INT`, `MOD`, `SQRT`, `LN`, `EXP`, `LOG`, `MIN`, `MAX`, `SIGN`, `ISUND`, `UNDEF` | Yes | Implemented | `crates/saltydb-core/src/scalar.rs` |
| Trig: `SIN`, `COS`, `TAN`, `ASIN`, `ACOS`, `ATAN` | Yes | Implemented | `crates/saltydb-core/src/scalar.rs` |
| Financial: `FV`, `PV`, `PAYMT` | Yes | Implemented | A rate of 0 is an error cell on both |
| Text: `STR`, `NUMBR`, `SUBST`, `SCAN`, `LONG`, `TRIM`, `UPPER`, `LOWER`, `CAPIT`, `CHAR`, `CODE`, `FILL`, `DELET`, `INSRT` | Yes | Implemented | |
| Text: `CODEW`, `CHARW` | Yes | Implemented | |
| Dates: `DAYNO`, `DATE`, `DATES`, `DAY`, `MONTH`, `YEAR`, `TIMST` | Yes | Implemented | |
| Dates: `NOW`, `TODAY`, `TIME`, `TIMVL` | Yes | Implemented | The clock is UTC |
| Element: `ATTRS`, `ATTRN`, `ELLEV`, `ELPAR`, `ELPARN`, `ELCOMP`, `ELCOMPN`, `ELISANC`, `ELISPAR`, `ELISCOMP`, `ELWEIGHT`, `DIMIX`, `DIMNM`, `DIMSIZ`, `DTYPE`, `ISLEAF` | Yes | Implemented | |
| Element: `ATTRSL`, `ATTRNL` | No (rejected in rules) | Intentionally different | Not rule functions on the reference server; TI has them |
| Dimension and cube: `TABDIM`, `DNEXT`, `DNLEV` | Yes | Implemented | `SUBSIZ`, `SUBNM`: rejected in rules by the reference server too |
| Error cells, circular references | Yes | Implemented | Zero over zero is 0 (TM1 gives an error cell where fed) |
| Rules on control cubes (cell security, attributes) | Yes | Implemented | |
| `tm1.CheckRules`, `.RUX` header, `RuleLoadFromFile` | Yes | Implemented | |
| Rule tracing (`tm1.TraceCellCalculation`) | Yes | Implemented | |

## TurboIntegrator

### Structure, data sources, variables

| Feature | TM1 | SalTyDB status | Notes |
| --- | --- | --- | --- |
| Prolog, Metadata, Data, Epilog | Yes | Implemented | `crates/saltydb-ti/src/run/` |
| Metadata/Data batching; `...Direct` variants | Yes | Implemented | Changes in the wrong procedure are minor errors (TM1 ignores them silently: deviation) |
| Commit and rollback semantics, nested calls | Yes | Implemented | See `docs/tm1-compatibility.md` |
| Data source ASCII (delimited, fixed width) | Yes | Implemented | `crates/saltydb-ti/src/source.rs` |
| Data source ODBC; `ODBCOpen`/`ODBCOpenEx`/`ODBCOutput`/`ODBCClose` | Yes | Implemented | `crates/saltydb-ti/src/odbc.rs`; connection strings as an extension |
| Data source cube view (native and MDX) | Yes | Implemented | |
| Data source subset | Yes | Implemented | |
| Data source none | Yes | Implemented | |
| Data source ODBO/MDX, SAP, Cognos package | Yes (legacy) | Missing | |
| `Datasource*` variables changed in the Prolog | Yes | Implemented | `DatasourceType` included |
| `NValue`, `SValue`, `Value_Is_String` | Yes | Implemented | |
| `OnMinorErrorDoItemSkip`, `MinorErrorLogMax`, `*MinorErrorCount` | Yes | Implemented | The `*MinorErrorCount` variables are an extension (unknown to the reference server) |
| Parameters (string, numeric) | Yes | Implemented | |
| Global variables (`NumericGlobalVariable`, `StringGlobalVariable`) | Yes | Implemented | |
| Session variables (`NumericSessionVariable`, `StringSessionVariable`) | Yes | Partial | Declared as global variables: they live as long as the run |
| Exit-code constants (`ProcessExitNormal` and the others) | Yes | Implemented | |
| Process debugging | Yes | Implemented | Breakpoint `Expression` is not evaluated |
| Process security, `HasSecurityAccess` | Yes | Implemented | |

### TI functions by category

The "Implemented" lists come from `crates/saltydb-ti/src/functions.rs`.

| Category | TM1 | SalTyDB status | Notes |
| --- | --- | --- | --- |
| Flow: `ProcessQuit`, `ProcessBreak`, `ProcessError`, `ProcessRollback`, `ItemReject`, `ItemSkip`, `ExecuteProcess`, `Sleep`, `Synchronized` | Yes | Implemented | |
| Flow: `RunProcess` (asynchronous) | Yes | Implemented | Its own thread and transaction; returns 0 when started |
| Flow: `ChoreQuit` | Yes | Partial | Ends the run as `ProcessQuit` does |
| Flow: `ExecuteCommand` | Yes (dropped in v12) | Implemented | Through the system shell; `Processes.AllowExecuteCommand` |
| Flow: `ExecuteJavaN`/`ExecuteJavaS` | Yes | Intentionally different | Not planned (spec) |
| Flow: `GetProcessName`, `TM1User` | Yes | Implemented | |
| Flow: `ProcessExists` | Yes | Implemented | |
| Flow: `GetProcessErrorFilename`, `GetProcessErrorFileDirectory` | Yes | Implemented | The directory is the process file folder (logs are in memory) |
| Flow: `EnableBulkLoadMode`, `DisableBulkLoadMode`, `BatchUpdateStart`/`Finish`, `LockOn`/`LockOff`, `AllowExternalRequests` | Yes | Implemented | No effect; `DisableBulkLoadMode` outside the Epilog aborts, as there |
| Strings and numbers: `NumberToString(Ex)`, `StringToNumber(Ex)`, `Expand`, `SUBST`, `SCAN`, `LONG`, `TRIM`, `UPPER`, `LOWER`, `CAPIT`, `CHAR`, `CODE`, `FILL`, `DELET`, `INSRT`, `STR`, `NUMBR`, math functions, `ISUND`, `RAND` | Yes | Implemented | |
| Strings and numbers: `CODEW`, `CHARW`, trig, `FV`/`PV`/`PAYMT` | Yes | Implemented | Shared with rules |
| Dates: `NOW`, `TODAY`, `DATE`, `DAYNO`, `TIMST`, `DAY`, `MONTH`, `YEAR`, `ParseDate`, `FormatDate` | Yes | Implemented | |
| Dates: `DATES`, `TIME`, `TIMVL` | Yes | Implemented | |
| Dates: `NewDateFormatter` | Yes | Partial | Four locales; UTC and fixed-offset zones only |
| Cells: `CellGetN`/`S`, `CellPutN`/`S`, `CellIncrementN`, `CellPutProportionalSpread`, `CellIsUpdateable`, `CubeClearData` | Yes | Implemented | |
| Cubes: `CubeCreate`, `CubeDestroy`, `CubeExists`, `CubeDimensionCountGet`, `TABDIM`, `CubeRuleDestroy`, `RuleLoadFromFile` | Yes | Implemented | |
| Cubes: `CubeSetLogChanges`, `CubeGetLogChanges` | Yes | Implemented | Keep `}CubeProperties` `LOGGING` (no transaction log is kept) |
| Cubes: `CubeTimeLastUpdated`, `CubeRuleAppend` | Yes | Implemented | |
| Cubes: `CubeLockOverride` | Yes | Missing | `CubeSetConnParams` is not a function of the reference server |
| Cubes: `CubeProcessFeeders` | Yes | Intentionally different | No-op |
| Dimensions: `DimensionCreate`, `DimensionDestroy`, `DimensionExists`, `DimensionElementInsert`/`Delete`, `DimensionElementComponentAdd`/`Delete` (and `...Direct`), `DimensionDeleteAllElements`, `DimensionDeleteElements`, `HierarchyDeleteElements`, `DimensionElementPrincipalName` | Yes | Implemented | |
| Dimensions: `DimensionTopElementInsert(Direct)` | Yes | Implemented | A consolidation without children, added at once |
| Dimensions: `DimensionUpdateDirect` | Yes | Implemented | No effect needed |
| Element info: `DIMIX`, `DIMNM`, `DIMSIZ`, `DTYPE`, `ELLEV`, `ELPAR(N)`, `ELCOMP(N)`, `ELISANC`, `ELISPAR`, `ELISCOMP`, `ELWEIGHT`, `Element*` per hierarchy | Yes | Implemented | |
| Hierarchies: `HierarchyCreate`/`Destroy`/`Exists`, `HierarchyElementInsert`/`Delete`/`ComponentAdd`/`ComponentDelete` (and `...Direct`), `HierarchyDeleteAllElements`, `HierarchyElementExists`, `RefreshMdxHierarchy` | Yes | Implemented | |
| Hierarchies: `HierarchyElementPrincipalName` | Yes | Implemented | |
| Hierarchies: `HierarchyTopElementInsert`, `HierarchyContainsAllLeaves` | Yes | Implemented | `CreateHierarchyByAttribute` is not a function of the reference server |
| Attributes: `ATTRS`, `ATTRN`, `AttrPutS`/`N`, `AttrInsert`, `AttrDelete`, `ElementAttrS`/`N`, `ElementAttrPutS`/`N` | Yes | Implemented | |
| Attributes: `ElementAttrInsert`, `ElementAttrDelete` | Yes | Implemented | |
| Attributes: `CubeAttr*`, `DimensionAttr*` | Yes | Implemented | |
| Attributes: `AttrSL`/`AttrNL`/`ElementAttrSL`/`NL` | Yes | Implemented | |
| Subsets: `SubsetCreate`, `SubsetCreateByMDX`, `SubsetDestroy`, `SubsetExists`, `SubsetElementInsert`, `SubsetElementDelete`, `SubsetDeleteAllElements`, `SubsetMDXSet`, `SubsetGetSize`, `SubsetGetElementName`; `HierarchySubsetCreate`/`Destroy`/`Exists`/`ElementInsert`/`MDXSet`/`GetSize`/`GetElementName` | Yes | Implemented | |
| Subsets: `SubsetElementExists`, `SubsetElementGetIndex`, `SubsetIsAllSet`, `SubsetMDXGet`; `HierarchySubsetElementDelete`/`DeleteAllElements`/`ElementExists`/`ElementGetIndex`/`IsAllSet`/`MDXGet` | Yes | Implemented | `SubsetIsAllSet` lists every element (MDX reads empty, as there) |
| Subsets: `SubsetAliasSet`, `SubsetExpandAboveSet`, `SubsetFormatStyleSet`, `HierarchySubsetAliasSet` | Yes | Partial | Accepted, no effect: subsets hold no display settings |
| Views: `ViewCreate`, `ViewDestroy`, `ViewExists`, `ViewSubsetAssign`, `View{Column,Row,Title}DimensionSet`, `ViewTitleElementSet`, `ViewSuppressZeroesSet`, `ViewExtractSkip{Zeroes,Calcs,RuleValues}Set`, `ViewZeroOut` | Yes | Implemented | |
| Views: `ViewCreateByMDX`, `ViewMDXSet`, `ViewColumnSuppressZeroesSet`, `ViewRowSuppressZeroesSet` | Yes | Implemented | |
| Views: `ViewExtractSkipConsolidatedStringsSet` | Yes | Partial | No effect: text in consolidated cells is not extracted |
| Security: `AddClient`, `DeleteClient`, `AddGroup`, `DeleteGroup`, `AssignClientToGroup`, `RemoveClientFromGroup`, `AssignClientPassword`, `ElementSecurityPut`/`Get`, `CellSecurity*`, `SecurityOverlay*`, `SecurityRefresh` | Yes | Implemented | `SecurityRefresh` is a no-op (rights apply at commit) |
| Security: `AssociateCAMIDToGroup`, `RemoveCAMIDAssociation`, `RemoveCAMIDAssociationFromGroup` | Yes | Missing | No CAM |
| Data reservation: `CubeDataReservation*` | Yes | Implemented | |
| Files: `ASCIIOutput`, `TextOutput`, `ASCIIDelete`, `FileExists`, `WildcardFileSearch`, `LogOutput`, `SetOutputCharacterSet` | Yes | Implemented | Output is always UTF-8 |
| Files: `SetOutputEscapeDoubleQuote`, `SetInputCharacterSet` | Yes | Partial | `SetOutputEscapeDoubleQuote` doubles the quote character inside a field; `SetInputCharacterSet` is a no-op |
| Sandbox: `ServerActiveSandboxSet`/`Get` | Yes | Implemented | |
| Sandbox: `ServerSandboxExists`, `ServerSandboxGet`, `ServerSandboxListCountGet`, `ServerSandboxesDelete`, `GetUseActiveSandboxProperty`, `SetUseActiveSandboxProperty` | Yes | Implemented | `ServerSandboxesDelete` conditions: Unverified. Cell functions follow the active sandbox only while the property is 1, as there |
| Chores: `SetChoreVerboseMessages` | Yes | Intentionally different | No-op |
| Persistence: `SaveDataAll`, `CubeSaveData`, `CubeUnload` | Yes | Intentionally different | No-ops |
| Server: `ServerShutDown` | Yes | Implemented | |
| HTTP and JSON (`ExecuteHttpRequest`, `Json*`) | v12 (exact names Unverified) | Missing | |

## MDX

| Feature | TM1 | SalTyDB status | Notes |
| --- | --- | --- | --- |
| `SELECT ... ON` axes, `FROM`, `WHERE`, `NON EMPTY`, `CELL PROPERTIES`, `DIMENSION PROPERTIES` | Yes | Implemented | `crates/saltydb-core/src/mdx/parser.rs` |
| `WITH MEMBER` (`SOLVE_ORDER`, `FORMAT_STRING`), `WITH SET` | Yes | Implemented | |
| Sub-selects (`FROM (SELECT ...)`) | Unverified | Missing | |
| `CREATE MEMBER` / `CREATE SET` (session scope) | Unverified | Missing | |
| `DRILLTHROUGH` statement | Unverified | Missing | Drill-through is offered through REST |
| Member navigation (`Parent`, `Children`, siblings, `Lag`/`Lead`, `Ancestor`, `Cousin`, ...) | Yes | Implemented | `crates/saltydb-core/src/mdx/eval/` |
| Set functions (`Filter`, `Order`, `TopCount`/`Sum`/`Percent`, `Head`, `Tail`, `Subset`, `Generate`, `Descendants`, `Drilldown*`/`Drillup*`, `ToggleDrillState`, `Hierarchize`, `NonEmpty`, `NonEmptyCrossJoin`, `Exists`, `Extract`, `StrToSet`, ...) | Yes | Implemented | |
| Time: `LastPeriods`, `ParallelPeriod`, `PeriodsToDate`, `OpeningPeriod`, `ClosingPeriod` | Yes | Implemented | |
| Time: `YTD`, `QTD`, `MTD`, `WTD` | No (TM1 gives 501) | Missing | Deliberately left out (roadmap) |
| `VisualTotals` | No (501) | Missing | Deliberately left out |
| Values (`Sum`, `Aggregate`, `Avg`, `Count`, `Rank`, `IIF`, `CASE`, `CoalesceEmpty`, statistics, strings) | Yes | Implemented | |
| `TM1SubsetAll`, `TM1SubsetToSet`, `TM1FilterByLevel`, `TM1FilterByPattern`, `TM1Sort`, `TM1SortByIndex`, `TM1DrilldownMember` | Yes | Implemented | |
| `TM1Member` | Yes | Implemented | |
| `TM1Ignore_BadTuples` | Yes | Implemented | An axis keyword |
| `LookupCube`, `[cube].(tuple)` | Yes | Implemented | |
| `LinkMember`, `Format`, `Mid` | No (501) | Implemented (extension) | |
| `FROM [db].[cube]`, `ESCAPEMDX*`, `CASE` returning sets | No | Implemented (extension) | |
| Linear regression, KPI functions, `SetToArray` | Yes (MS) | Intentionally different | Excluded by the spec |
| Strict hierarchy-qualified names | Looser | Intentionally different | `Engine.MdxStrictNames` |
| Text comparison in MDX | Without regard to case | Intentionally different | By case; `Engine.MdxCaseSensitive: false` for TM1's |
| Security filtering after each set | Whole cellset | Intentionally different | Spec |
| MDX in subsets, views, TI sources | Yes | Implemented | |

## REST API

| Feature | TM1 | SalTyDB status | Notes |
| --- | --- | --- | --- |
| Service document, `$metadata` | Yes | Partial | Lists only implemented features (`crates/saltydb-server/src/metadata.rs`) |
| `$select`, `$expand`, `$filter`, `$orderby`, `$top`, `$skip`, `$count`, compact format | Yes | Implemented | `crates/saltydb-server/src/odata.rs`, `filter.rs` |
| `$search`, `$apply` | Partial | Missing | Rejected with 400 |
| `Dimensions`, `Hierarchies`, `Elements`, `Edges`, `Members`, `Levels`, `ElementAttributes`, `tm1.subList`, `tm1.SetComponent`, `tm1.SetElement`, `tm1.SaveAs` | Yes | Implemented | `crates/saltydb-server/src/rest/` |
| `Subsets`, `PrivateSubsets`, `SessionSubsets` | Yes | Implemented | |
| `Cubes`, `Rules`, `tm1.CheckRules`, `tm1.Lock`/`Unlock`, `tm1.TraceCellCalculation` | Yes | Implemented | |
| `Cubes('c')/tm1.Load`/`Unload` | Yes | Intentionally different | Not offered; always loaded |
| `Views`, `PrivateViews`, `tm1.Execute` (ExecuteView) | Yes | Implemented | |
| `ExecuteMDX`, `ExecuteMDXSetExpression`, `Cellsets`, `Axes`, `Cells`, `tm1.GetPartition` | Yes | Implemented | Streamed above 100,000 cells |
| `tm1.Update`, cube and cellset `tm1.UpdateCells`, `PATCH Cells`, spreading | Yes | Implemented | |
| `$batch` (JSON), parallel reads, OData 4.01 atomicity | Yes (serial) | Implemented | Multipart rejected, as in TM1 |
| `Prefer: respond-async`, `_async` | Yes | Implemented | |
| `Processes`, `tm1.Execute`, `tm1.ExecuteWithReturn`, `tm1.Compile`, `ExecuteProcessWithReturn`, `CompileProcess`, `ErrorLogFiles` | Yes | Implemented | `crates/saltydb-server/src/process.rs` |
| `ProcessDebugContexts`, breakpoints | Yes | Implemented | `crates/saltydb-server/src/debug.rs` |
| `Chores`, `Tasks`, `tm1.Execute`/`Activate`/`Deactivate`/`SetServerLocalStartTime` | Yes | Implemented | |
| `Sessions`, `ActiveSession`, `tm1.Close` | Yes | Implemented | |
| `Threads`, `tm1.CancelOperation` | Yes | Implemented | |
| `MessageLogEntries`, `AuditLogEntries` | Yes | Implemented | |
| `TransactionLogEntries` | Yes | Partial | From the write-ahead logs (see compatibility) |
| `Users`, `Groups`, `ActiveUser` | Yes | Implemented | |
| `Sandboxes`, `tm1.Publish`/`DiscardChanges`/`Merge`, `!sandbox`, `TM1-Sandbox` header | Yes | Implemented | Plus `saltydb.Share`/`CopyTo` |
| `Annotations`, `ApplicationContextFacets` | Yes | Implemented | `ApplicationContext` reads as empty, as on TM1 |
| `Configuration`, `Server`, `ActiveConfiguration`, `StaticConfiguration` | Yes | Partial | SalTyDB's configuration in its own shape; read-only apart from `Server.BatchParallelReads` |
| `Loggers` | Yes | Implemented | |
| `Contents` / `Files` (file manager, blobs), `Applications` | Yes | Partial | `Blobs` documents; `Applications` is always empty |
| Git deployment (`GitInit`, `GitDeploy`, `GitPush`, `GitPull`, `GitStatus`, `GitUninit`) | 11.x | Missing | |
| Cell drill-through actions | Yes | Implemented | `DrillthroughScripts`, `tm1.Execute` |
| Undo / redo (`TransactionLog/...Undo`) | Yes | Intentionally different | Excluded by the spec |
| Vendor extensions (`LoadCells`, `AddElements`, application tokens, cluster actions) | No | Implemented (extension) | |

## Security

| Feature | TM1 | SalTyDB status | Notes |
| --- | --- | --- | --- |
| Native users and groups (`}Clients`, `}Groups`, `}ClientGroups`) | Yes | Implemented | Argon2 password hashes |
| Built-in groups `ADMIN`, `DataAdmin`, `SecurityAdmin` | Yes | Implemented | `crates/saltydb-core/src/security.rs` |
| `OperationsAdmin` | Yes | Implemented | Threads, sessions, logs, loggers, configuration |
| Cube, dimension, element, process and chore security | Yes | Implemented | |
| Cell security (`}CellSecurity_*`, rule-driven) | Yes | Implemented | |
| Security overlays | Yes | Implemented | |
| `RESERVE`, `LOCK` rights | Yes | Partial | `LOCK` works; `RESERVE` grants what `WRITE` does |
| Capability security (`}Capabilities`) | Yes | Implemented | |
| Application security (`}ApplicationSecurity`) | Yes | Partial | The cube exists; there are no applications |
| `}ClientProperties` (`ReadOnlyUser`, `IsDisabled`) | Yes | Implemented | Other properties stored only |
| Password policy | Yes | Implemented | Minimum length, common passwords, history, age, days without use, login attempts |
| Basic (native) login | Yes | Implemented | |
| CAM / Cognos login | Yes (11) | Missing | |
| LDAP | Yes (11) | Missing | |
| Integrated Windows login (Kerberos/NTLM) | Yes (11) | Missing | |
| OAuth 2.0 / OIDC bearer tokens (JWKS), token groups | v12 IAM (different) | Implemented | Spec; tokens of ten providers' shapes, from a simulated authority |
| Security modes `None`/`Basic`/`OAuth`/`Mixed` | — | Implemented (SalTyDB) | `None` makes every request an administrator |
| Security rights in cross-database MDX | — | Implemented (SalTyDB) | The caller's rights in the target database apply |
| Element security in MDX after each set | Whole cellset | Intentionally different | Spec |

## Other

| Feature | TM1 | SalTyDB status | Notes |
| --- | --- | --- | --- |
| Spreading: `P`, `S`, `R`, `P%`, `C`, `LR`, `LS`, `RP`, `SL`, `GR`; `+`/`~`; directions | Yes | Implemented | `crates/saltydb-core/src/spread.rs`; validated against TM1 |
| Holds: `H`, `RH`, `HC`, `RC` | Yes | Implemented | Persistent, per user and cube |
| Relative percent adjustment | Client-side | Intentionally different | Not accepted over REST by TM1 either (`docs/rest-api.md`) |
| Spreading settings (`ProportionSpreadToZeroCells`, `SpreadingPrecision`) | Yes | Missing | |
| DBRW-style cell reads | Through REST/MDX | Implemented | `ExecuteMDX`, `tm1.Update`. Excel add-in traffic is not validated (Unverified) |
| Active Forms (TM1RPTVIEW/ROW, PAfE quick reports) | Client plus MDX | Partial | MDX, subsets, attributes and `DisplayInfo` are in place; not validated against an Excel client (Unverified) |
| Sandboxes: delta layer, publish, discard, merge, processes in a sandbox | Yes | Implemented | |
| Sandbox sharing and copying | No | Implemented (extension) | |
| Sandbox dimension (`IncludeInSandboxDimension`) | Yes | Intentionally different | Not offered; always false (see compatibility) |
| Sandbox queuing / loading | Yes | Intentionally different | Always loaded, never queued |
| Data reservation | Yes | Implemented | |
| C API, Architect, Perspectives, TM1 Web, Java | Yes (11) | Intentionally different | Excluded by the spec; v12 drops most of them too |
| v12: multiple databases per service | v12 | Implemented | |
| v12: `ExecuteCommand` dropped; HTTP/JSON TI functions added | v12 | Partial / Missing | `ExecuteCommand` is a stub; HTTP/JSON functions missing |
| v12: file access through the database's file store (REST blobs) | v12 | Missing | Processes read and write `Processes.FileDirectory` |
| v12: no CAM/LDAP/integrated login (IAM / API keys) | v12 | Partial | OAuth/OIDC covers token-based login; API keys missing (Unverified that v12 uses them for standalone) |
| v12: configuration through REST instead of `tm1s.cfg` | v12 (Unverified detail) | Partial | One JSON file; `ActiveConfiguration` is mostly read-only |
