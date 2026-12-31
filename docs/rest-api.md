# REST API

SalTyDB implements the TM1 REST API (OData v4) for the features that are ported. Resources
of features that are not ported are intentionally absent and return `404`.

Service root: `/api/v1/` (default database) or `/{Database}/api/v1/`.

## Conventions

* Responses carry `OData-Version: 4.0` and
  `Content-Type: application/json; odata.metadata=minimal; odata.streaming=true`.
* Object names are compared case- and space-insensitively, as in TM1
  (`Dimensions('net sales')` finds `Net Sales`).
* String keys use OData quoting: `Elements('It''s')`. Percent-encode spaces and `/`.
* Integral numbers are returned without a fraction (`10`, not `10.0`).
* Entities carry `@odata.etag`, and `@odata.context` URLs are relative, as in TM1. Single-entity
  responses also send an `ETag` header; `201 Created` responses send `ETag` and a relative
  `Location` (e.g. `../../Dimensions('D')/Hierarchies('D')/Elements('e')`).
* Errors use TM1 status codes and error codes: `{"error":{"code":"278","message":"..."}}`.
  See [tm1-compatibility.md](tm1-compatibility.md) for the full table.
* Every write is one atomic, durable transaction: if any part fails, nothing is applied.
* Collections without expansions are streamed (chunked transfer encoding; the whole JSON body
  is never held in memory) whatever their length, views and the compact format excepted; other
  collections from 50,000 entities on (after `$filter`, `$skip` and `$top`). So are a single entity
  or collection whose expansions, at any depth, return that many (e.g.
  `Dimensions('d')?$expand=Hierarchies($expand=Elements)`), and cellsets with more than 100,000 cells (see [mdx.md](mdx.md)); a cellset's long axes are written as it is sent too.

## Query options

| Option | Support |
| --- | --- |
| `$select` | Entities and collections, including inside `$expand`. A path selects parts of a complex property: `$select=Name,Attributes/Region` gives `"Attributes": {"Region": ...}` (null where the element has none). |
| `$expand` | Any depth, with nested `$select`, `$expand`, `$top`, `$skip`, `$count` (separated by `;`). `$expand=*` expands all navigation properties. A property expanded twice, and `$expand` given twice among the options of one expansion, add up; of a `$filter`, `$orderby`, `$top` or `$skip` both expansions give, the last one's counts. A system option written in another case (`$FILTER`) is refused there as at the top. |
| `$format` | `application/json;odata.metadata=none`: no `@odata.etag` and no `@odata.id` (the `@odata.context` stays, as in TM1); the response's `Content-Type` says so. `application/json;tm1.compact=v0`: the [compact format](#compact-format). |
| `$top`, `$skip` | Yes (a negative `$top` is ignored and a negative `$skip` skips everything, the count still counting, as in TM1). |
| `$count=true` | Adds `@odata.count`; `$count` named alone (`...&$count`) is the same. The `/$count` path segment returns the count as plain text. |
| `$filter` | `and`, `or`, `not`, `eq`, `ne`, `gt`, `ge`, `lt`, `le`; `startswith`, `endswith`, `contains`, `substringof`, `tolower`, `toupper`, `trim`, `length`, `indexof`, `substring`, `concat`, `replace` (every occurrence, case-sensitive); `add`, `sub`, `mul`, `div` (of two integers, the whole part), `mod` and `-` of any number; paths such as `Attributes/Caption`, also through a single-valued navigation property (`Hierarchy/Name`); lambdas such as `Parents/any(p: p/Name eq 'Q1')`, `Components/any()` and `Components/$count gt 1`, also over a list of plain values (`Tuple/any(e: e eq 'Jan')` on a transaction log entry: the variable is the value); `isof(value, Edm.String)` (also `Edm.Double`, `Edm.Int32`, `Edm.Int64`, `Edm.Boolean`) and `isof(tm1.NativeView)` (the kind of a view: `NativeView`, `MDXView`), and a path read through a type (`tm1.NativeView/Rows/any(r: r/Subset/Name eq 's')`: the entries of a native view's `Rows`, `Columns` and `Titles`, each with its `Subset`). What is not of the type has no value there (`tm1.MDXView/Name eq 'v'` finds no native view named `v`; the path is null) and nothing to range over (`any` is false, `all` true). String comparison is case-sensitive; enums compare by number (`Type eq 3`). A date and time in UTC may be written bare (`TimeStamp ge 2026-03-01T08:00:00Z`, with or without a fraction of a second); two of them are compared as times. Comparisons chain left to right, and `not` and `-` bind tighter than a comparison (write `not (Level eq 1)`: `not Level eq 1` is `(not Level) eq 1`). A property, a lambda's navigation property or a function the type does not have (or a function given the wrong number of arguments) is refused whatever the data, also in an expansion's options and in `$orderby`. A `+` in the query is a plus, not a space. Given twice, the first `$filter` counts. Also allowed inside `$expand`. |
| `$orderby` | One or more keys (`Level desc,Name`), each any `$filter` value expression with optional `asc`/`desc`. Strings sort ordinally (case-sensitive), nulls first. Applied after `$filter`, before `$skip`/`$top`. Also allowed inside `$expand`. |
| `$search`, `$apply` | Not yet (rejected with `400`). |

A path may end in a property (`.../Elements('e')/Type`: `{"@odata.context", "value"}`; `.../Type/$value`:
as plain text; `.../Attributes/Region`), and a key may name its property (`Dimensions(Name='d')`).

### Compact format

`$format=application/json;tm1.compact=v0` returns values without their names, as TM1 does; so
does `Accept: application/json;tm1.compact=v0` where the request has no `$format`. The
response is `{"@odata.context": ..., "value": ...}`; an entity is the array of its values in
the order of its properties, an expanded entity or collection an array inside it, and a
collection response an array of such arrays:

```
POST ExecuteMDX?$expand=Axes($select=Cardinality),Cells($select=Value,FormatString)&$format=application/json;tm1.compact=v0
{"@odata.context": "...", "value": ["<cellset id>", [[3], [4]], [[47, "0.00"], [null, "0.00"], ...]]}
```

Of an element's `Attributes` the format carries the caption alone (as TM1 does). Large cell
responses are streamed in this form too; it is about half the size of the named form.

## Service

| Request | Description |
| --- | --- |
| `GET /api/v1/` | Service document |
| `GET /api/v1/$metadata` | CSDL (XML) of the service: its entity types with their properties and navigation properties, its entity sets and singletons. Made from the same schema the server expands navigation properties from, and checked against live entities by a test; of the operations only the common ones are declared so far |
| `GET /api/v1/` | The service document: every entity set and singleton |
| `GET Configuration`, `GET Server` | Which server this is: `ServerName` (the database), `ProductVersion` (SalTyDB's version; with [`Server.ReferenceClients`](configuration.md#clients-written-for-tm1) a TM1 version number, for clients that decide by it), `SalTyDBVersion` (SalTyDB's version, always), `HTTPPortNumber`, `UsingSSL`, `SecurityMode` (`None`, `Basic`, `OAuth` or `Mixed`), `Clustered`, `AdminHost` (empty: there is none). Anyone signed in. Operations administrators also read `DataBaseDirectory`, the database's data folder (for anyone else there is no such property). `$select`, `Configuration/ProductVersion` and `.../$value` work |
| `GET StaticConfiguration`, `GET ActiveConfiguration` | The configuration, shaped as the configuration file is ([configuration.md](configuration.md)): `Server`, `Logging`, `Reporting`, `Cluster`, and this database's entry as `Database`. `StaticConfiguration` is the file as read at start; `ActiveConfiguration` the values in effect now. Passwords, secrets and a webhook's address and headers read `(set)`. A setting is read by its path (`StaticConfiguration/Database/Storage/SyncMode`, `.../$value`). Operations administrators only. `ActiveConfiguration` also answers two questions clients written for TM1 ask when they connect, under TM1's names, for anyone signed in: `ActiveConfiguration/Administration/DisableSandboxing` (`false`: sandboxes cannot be switched off) and `ActiveConfiguration/Modelling/EnableNewHierarchyCreation` (`true`: a dimension takes further hierarchies). They say what the server does and are not settings (`PATCH` of them is `400`) |
| `PATCH ActiveConfiguration` | The settings that can change while the server runs, in the same shape: `{"Server": {"BatchParallelReads": n}}` (1 to 64; 1: a batch's requests run one after another). Operations administrators only, on a server of several databases those of the default one: `200` with the configuration. It holds until the server stops, on the node that was asked; any other setting is `400`, naming it (change it in the file). `PATCH` on the other three resources is `405` |
| `GET ModelCubes()`, `ControlCubes()`, `ModelDimensions()`, `ControlDimensions()` | The cubes or dimensions whose names do not, or do, begin with `}` (query options as for the collections) |

## Dimensions

| Request | Description |
| --- | --- |
| `GET Dimensions` | List dimensions |
| `POST Dimensions` | Create a dimension. Body: `{"Name", "Hierarchies":[<hierarchy>]}`. The hierarchy with the dimension's name is the default hierarchy; others become alternate hierarchies. Like TM1, a dimension posted without its same-named hierarchy has **no hierarchy** (`"DefaultHierarchy": null`) until one is created with `POST Dimensions('d')/Hierarchies`. |
| `GET Dimensions('d')` | Properties: `Name`, `UniqueName`, `AllLeavesHierarchyName`, `Attributes`. Navigation: `Hierarchies`, `DefaultHierarchy` |
| `DELETE Dimensions('d')` | Fails (`400`, code `31`) while a cube uses it, and (`400`, code `67`) while it or its attributes are locked. Also deletes its attribute control objects. |

## Hierarchies

| Request | Description |
| --- | --- |
| `GET Dimensions('d')/Hierarchies` | List hierarchies |
| `POST Dimensions('d')/Hierarchies` | Create an alternate hierarchy from a `<hierarchy>` body |
| `GET .../Hierarchies('h')` | Properties: `Name`, `UniqueName`, `Cardinality` (members counted once per place in the hierarchy: an element under two parents counts twice, as in TM1; only the members the caller may read, under the parents they may read), `Structure`, `Visible`, `Attributes`. Navigation: `Dimension`, `Elements`, `Edges`, `ElementAttributes` |
| `POST .../Hierarchies('h')/tm1.SetElement` | `{"Element@odata.bind": ".../Elements('e')"}`: the element (of any hierarchy of the dimension) is in this hierarchy too; `204` |
| `POST .../Hierarchies('h')/tm1.SaveAs` | `{"Name": "copy", "Overwrite": bool}`: a copy of the hierarchy (elements and edges) in its dimension; `201` with the copy. An existing hierarchy of that name is replaced only with `Overwrite` |
| `POST Dimensions('d')/tm1.SaveAs` | The same for a dimension: its hierarchies, attributes and attribute values |
| `PATCH .../Hierarchies('h')` | `{"Elements": [...], "Edges": [...]}`: `Elements` replaces the element set (missing elements are deleted, types updated, order as listed) and `Edges` all edges; with `Elements` alone the hierarchy keeps no edges. The replacement is worked out on the hierarchy as it is when the change lands: what others added or took out meanwhile, through any node of a cluster, is replaced too. An edge naming an unknown element fails the whole request (`400`). As on the reference server, the answer shows the hierarchy as it was before (`Structure` 0). |
| `GET .../Hierarchies('h')/Levels`, `.../Levels(n)` | `Number` (depth, root = 0), `Name`, `UniqueName`, `Cardinality` (the members the caller may read), `Type`; navigation `Hierarchy`, `Members`. The levels go down to the deepest with a member the caller may read. A key that is not a number answers `400`. |
| `GET .../Hierarchies('h')/DefaultMember` | The default member (`}HierarchyProperties`, else the first root) |
| `DELETE .../Hierarchies('h')` | The default hierarchy and `Leaves` cannot be deleted |

Creating the first alternate hierarchy also creates the automatic `Leaves` hierarchy, which lists every leaf element and is kept from then on. A leaf dropped by every other hierarchy stays there with its cells; `DELETE .../Hierarchies('Leaves')/Elements('x')` deletes it everywhere, `POST .../Hierarchies('Leaves')/Elements` adds a leaf (a consolidation is refused: `275`). A name that is a leaf cannot become a consolidation of another hierarchy, or the other way round (`272`), nor a leaf of another type (`271`). See [data-model.md](data-model.md).

`<hierarchy>` body:

```json
{
  "Name": "h",
  "Elements": [{ "Name": "Total", "Type": "Consolidated" }, { "Name": "A" }],
  "Edges": [{ "ParentName": "Total", "ComponentName": "A", "Weight": 1 }]
}
```

`Type` is `Numeric` (default), `String` or `Consolidated`. `Weight` defaults to 1. As in TM1,
attributes cannot be defined or set inside a hierarchy body.

## Elements

| Request | Description |
| --- | --- |
| `GET .../Hierarchies('h')/Elements` | Elements in hierarchy order |
| `POST .../Hierarchies('h')/Elements` | `{"Name", "Type"}`, or a list of them: all are made or none (`201` with `{"value": [...]}`). The same for `Edges` and `ElementAttributes` |
| `GET .../Elements('e')` | Lookup by name or alias. Properties: `Name`, `UniqueName`, `Type`, `Level`, `Index` (1-based), `Attributes`. Navigation: `Hierarchy`, `Parents`, `Components`, `Edges` (those above it and below it), `LocalizedAttributes` |
| `DELETE .../Elements('e')` | Removes the element from the hierarchy; once it exists in no hierarchy, its cube cells are deleted |
| `POST .../Elements/tm1.subList()` | `{"Keys": ["e1", "e2", ...]}`: those elements in that order (`$select`, `$expand` apply); a name that is not there is a `null` in its place |
| `POST .../Elements('p')/tm1.SetComponent` | `{"Element@odata.bind": ".../Elements('c')", "Weight": 1}`: `c` becomes a component of `p`, or its weight changes; `204` |

Leaf elements are shared between all hierarchies of a dimension (as in TM1); consolidated
elements belong to one hierarchy.

## Edges

| Request | Description |
| --- | --- |
| `GET .../Hierarchies('h')/Edges` | `ParentName`, `ComponentName`, `Weight` |
| `POST .../Hierarchies('h')/Edges` | `{"ParentName", "ComponentName", "Weight"?}`. A cycle or an existing edge is rejected (`400`). A numeric parent becomes a consolidation. |
| `GET/PATCH/DELETE .../Edges(ParentName='p',ComponentName='c')` | `PATCH` body: `{"Weight": 0.5}`; returns the updated edge. Navigation: `Parent`, `Component`. The same under the parent: `.../Elements('p')/Edges(ParentName='p',ComponentName='c')` |

## Element attributes

An `Accept-Language` header changes nothing: attribute values per language are not kept (a
[deliberate deviation](tm1-compatibility.md#deliberate-deviations)); `LocalizedAttributes` of an
element gives its attributes' own values.

| Request | Description |
| --- | --- |
| `GET .../Hierarchies('h')/ElementAttributes` | `Name`, `Type` (`Numeric`, `String`, `Alias`) |
| `POST .../ElementAttributes` | `{"Name", "Type"}` |
| `DELETE .../ElementAttributes('a')` | Deletes the attribute and its values |

Attributes are defined per dimension and shared by its hierarchies. As in TM1, values are set
by writing cells of the `}ElementAttributes_<dimension>` control cube with `tm1.Update`. Its
dimensions are the dimension itself and a `}ElementAttributes_<dimension>` dimension with one
element per attribute. Values can be set on any element, **including consolidated elements**.
Alias values must be unique and can be used wherever an element name is accepted.

```json
POST Cubes('}ElementAttributes_Period')/tm1.Update
{ "Cells": [{ "Tuple@odata.bind": [
    "Dimensions('Period')/Hierarchies('Period')/Elements('Year')",
    "Dimensions('}ElementAttributes_Period')/Hierarchies('}ElementAttributes_Period')/Elements('Days')" ] }],
  "Value": 365 }
```

## Subsets

| Request | Description |
| --- | --- |
| `GET .../Hierarchies('h')/Subsets`, `.../Subsets('s')` | `Name`, `UniqueName`, `Expression` (null for static subsets), `Attributes` |
| `POST .../Hierarchies('h')/Subsets` | Dynamic: `{"Name", "Expression": "<MDX set>"}`; static: `{"Name", "Elements@odata.bind": ["Dimensions('d')/Hierarchies('h')/Elements('e')", ...]}` |
| `GET .../Subsets('s')/Elements` | Members of the subset, in order (dynamic subsets are evaluated) |
| `PATCH .../Subsets('s')` | `Expression` replaces the definition; `Elements@odata.bind` adds to a static subset's elements (as in TM1), to the list as it is when the change lands: elements added at once by others, through any node of a cluster, stay. Answers with the subset |
| `DELETE .../Subsets('s')` | Deletes the subset |
| `DELETE .../Subsets('s')/Elements('e')`, `.../Elements('e')/$ref` | Takes the element out of the subset (every time it is listed; `404` when it is not), never out of its dimension. `DELETE .../Subsets('s')/Elements/$ref` takes them all out. Out of a static subset as it is when the change lands: elements added at once by others, through any node of a cluster, stay. A subset of an expression lists its members from then on |
| `POST .../Subsets('s')/tm1.SaveAs` (also on `PrivateSubsets('s')`) | `{"Name": "copy", "MakePrivate": bool, "MakeStatic": bool}`: the subset kept under `Name` (its own when none is given) among the public subsets, or the caller's own with `MakePrivate`; with `MakeStatic` a subset of an expression is kept as the list of what the expression gives the caller now. A subset already there under that name is replaced. `201` with the subset |
| `PUT .../Subsets('s')/Elements/$ref` | `[{"@odata.id": "Dimensions('d')/Hierarchies('h')/Elements('e')"}, ...]`: the subset becomes the static list of these elements, in this order (`204`) |
| `.../Hierarchies('h')/PrivateSubsets` | The same requests for the caller's private subsets. An element the caller may not read is `404`, as one that is not there |

**Session subsets** belong to one session:

| Request | Description |
| --- | --- |
| `POST .../Hierarchies('h')/tm1.CreateSessionSubset` | `{"Subset": {"Name"?, "Expression" \| "Elements@odata.bind"}}`: `201` with the subset (a name is made up when none is given); an element the caller may not read is `404` |
| `GET .../Hierarchies('h')/SessionSubsets`, `SessionSubsets('s')` | The session's subsets; `Elements` as for other subsets |
| `DELETE .../SessionSubsets('s')` | Deletes it |

Only its session sees a session subset. In MDX it is found before a private or public subset
of the same name. It is not part of the database: it is gone when the session ends or the
server stops. Requests without a session (no security) share one set per user.

MDX reads subsets with `TM1SubsetToSet([Dim].[Hier], "name")` or as `[Dim].[Hier].[name]`
when no member has that name. Dynamic subsets are evaluated at query time.

**Private subsets** belong to the user who created them. Only that user sees them.
* A private subset may share its name with a public subset or with another user's private subset.
* In MDX, the caller's private subset takes precedence over a public subset with the same name.
* Another user's private subset cannot be resolved: `248`.

## Cubes

Cube rules (their text is for `ADMIN` and `DataAdmin`, and that of the security cubes for `SecurityAdmin`;
**to other readers of the cube `Rules` and `DrillthroughRules` are `null`**, which so may mean "not shown" as well as "no rules", in
`$filter` and `$orderby` too: see [security.md](security.md#the-text-of-rules), and `Security.RulesTextForReaders` to show it to them): `PATCH Cubes('c') {"Rules": "..."}`, `POST Cubes('c')/tm1.CheckRules`; see
[rules.md](rules.md).


| Request | Description |
| --- | --- |
| `GET Cubes` | List cubes (including attribute control cubes). Properties: `Name`, `Rules`, `DrillthroughRules` (both `null` without rules, or where they are not shown to the user), `LastSchemaUpdate`, `LastDataUpdate`, `Attributes`. Navigation: `Dimensions` |
| `POST Cubes` | `{"Name": "c", "Dimensions@odata.bind": ["Dimensions('a')", "Dimensions('b')"]}` (two or more dimensions), with `"Rules"` if it has any |
| `PATCH Cubes('c')` | `Rules`, `DrillthroughRules`. `Name` and `Dimensions@odata.bind` are taken when they are the cube's own (a client sending back what it read); other dimensions are `400` |
| `GET Cubes('c')/MeasuresDimension` | The dimension the measures are in: the one the cube's `MEASURES_DIMENSION` property names, else its last |
| `PATCH Cubes('c') {"MeasuresDimension@odata.bind": "Dimensions('d')"}`, `{"TimeDimension@odata.bind": ...}` | Names one of the cube's dimensions as the one of its measures, or of its time: written to the cube's `MEASURES_DIMENSION` or `TIME_DIMENSION` property in `}CubeProperties` (by whoever may write it). A dimension the cube does not have is `400`; so is the change in a database whose users do not sign in (its cubes have no properties) |
| `GET Cubes('c')/TimeDimension` | The dimension the cube's `TIME_DIMENSION` property names; `204` when it names none |
| `DELETE Cubes('c')` | Deletes the cube and its data, with its picklists, drill rules, cell security (`}CellSecurity_c`) and security overlay. Fails (`400`, code `146`) while it is locked. |

### Drill-through

As on the reference server:

* **Drill rules.** `PATCH Cubes('c') {"DrillthroughRules": "['Units'] = S: 'Detail';"}` sets them
  (`""` or `null` clears them). They are kept as the rules of the control cube `}CubeDrill_c`
  (the cube's dimensions and `}CubeDrillString`), so drill rules can use anything rules can. A
  statement's text names the drills of the cells in its area, several separated by `&`.
* **Drill processes.** The drill `Detail` is the process `}Drill_Detail`. Its first parameter
  takes the cube's name and the others the cell's elements, one per dimension in the cube's order.
  A cube drill ends with `ReturnViewHandle('cube', 'view')` (a public view), a relational drill
  with `ReturnSQLTableHandle` (the rows of its data source, at most 100,000).

| Request | Description |
| --- | --- |
| `HasDrillthrough` (cell property) | Whether the cell has a drill whose process exists |
| `GET Cellsets('id')/Cells(n)/DrillthroughScripts` | The cell's drills the user may run (see [process security](security.md#process-security)): `Name` and `@odata.type` `CubeDrillthrough` or `RelationalDrillthrough`; none: `204`, and a script of such a cell is `400` (code 278) |
| `POST Cellsets('id')/Cells(n)/DrillthroughScripts('name')/tm1.Execute` | Runs the drill process for the cell. A cube drill answers with the view's cellset (`$expand` as for `ExecuteMDX`), a relational drill with `{"value": [{"<variable>": value, ...}, ...]}` |
| `POST ExecuteCubeDrillthrough`, `POST ExecuteRelationalDrillthrough` | `{"DrillthroughProcess@odata.bind": "Processes('}Drill_x')", "Parameters": [{"Name": ..., "Value": ...}]}`: the same, with the parameters given |

## Picklists

Cells report `HasPicklist` and `PicklistValues` (select them in the cellset `$expand`). A cell's
picklist comes from the `}PickList_<cube>` control cube (the cube's dimensions plus `}PickList`
with element `Value`) when it defines one for the cell, otherwise from the `Picklist` attribute of
the first coordinate element that has one. Definitions: `static:A:B` (the character after
`static` is the separator), `dimension:Dim`, `subset:Dim:Subset`. A list of a dimension or a
subset offers the elements the user who asks may read (element security applies, to a dynamic
subset's query too), and a value one may not read is refused as one not in the list. A list of a
dimension they may not read offers none and refuses every value, whether or not the dimension has
an element of the name. A value
written to such a cell that is not in its list is refused (`tm1.Update`, `tm1.UpdateCells`: `285`
for text, `243` for a number; through a cellset's `tm1.Update` action `278 ValueNotInPickList`,
its `PATCH` `243 ValueNotInPickList`); an empty value is taken. Not asked are the values a process
writes, those a spread leaves in cells other than the one written to, and those loaded with
`Cubes('c')/saltydb.LoadCells`, a bulk load of cells in a binary body: who may write the cells may
store there what a list does not have. On a cluster a list may go by cells of a cube that another
node leads (a rule of the control cube or of the attribute, a dynamic subset): they are read there.
Where that node does not answer, the value cannot be checked and is refused with `503`, and nothing
of the request is written; an empty value is taken all the same. So it is with any list that cannot
be worked out: where the rule that gives it fails, a value is refused with `400` (code `278`, the
text says why), and where a dynamic subset's query is refused for want of memory, with `500` (code
`88`). A dynamic subset whose query itself fails for everybody (it names a cube that is not there)
is no list, and any value is taken.

As on the reference server, a cell shows its list (`HasPicklist` true, `PicklistValues` the
values, `Updateable` bit `0x08`) only where the reader may write it: a leaf no rule gives (a cell
a rule leaves to its value with `STET` is one) that no calculated member is part of. A
consolidation, a rule's cell and a cell the reader may not write (security, a lock, a data
reservation) show `false` and `[]`, a list of their own or not. A user who may not read the
cube's `}PickList_<cube>` control cube is shown no list of the cube's cells, from the attribute,
a dimension or a subset neither; the values they write are held to the lists all the same.
As on the reference server, a control cube is read only by the groups given `READ` on it (see
[security.md](security.md#users-and-groups)): without it a user is shown no list. The groups
with `WRITE` or more on the cube when its `}PickList_<cube>` is made are given `READ` on it
then; to show another group the lists, give it `READ` on the control cube in `}CubeSecurity`
(control cubes are listed in `}Cubes`). `DataAdmin` reads it without an entry;
`SecurityAdmin`, which reads its values masked, is shown no list. A cube deleted (by REST or by
a process) takes its `}PickList_<cube>` with it, as on the reference server.

## Views

| Request | Description |
| --- | --- |
| `GET Cubes('c')/Views` | Public views: native views by name, then MDX views by name (TM1's order) |
| `POST Cubes('c')/Views` | A name that is taken is `409`. MDX view: `{"@odata.type": "ibm.tm1.api.v1.MDXView", "Name", "MDX"}`; native view: `{"@odata.type": "ibm.tm1.api.v1.NativeView", "Name", "Columns", "Rows", "Titles", "SuppressEmptyColumns", "SuppressEmptyRows", "FormatString"}` |
| `GET` / `DELETE Cubes('c')/Views('v')` | Definition / delete. Native axes render as `{}` entries unless expanded (below). |
| `GET .../Views('v')/tm1.NativeView/Columns` (`Rows`, `Titles`) | One axis, with `$expand=Subset`, `Selected` |
| `POST Cubes('c')/Views('v')/tm1.Execute` | Runs the view and returns a cellset (same `$expand` options as `ExecuteMDX`) |
| `.../PrivateViews`, `.../PrivateViews('v')` | The same requests for the caller's private views. A private view may share its name with a public view. A duplicate private view returns `409`. |
| `PATCH .../Views('v')`, `.../PrivateViews('v')` | Replaces an MDX view's `MDX`; of a native view, what is given of `Columns`, `Rows`, `Titles`, `SuppressEmptyColumns`, `SuppressEmptyRows` and `FormatString` (a dimension put on an axis given leaves the others; an empty `Columns` or `Rows` is `400`, code 94). Other properties are passed over. A view, public or private, gets the parts given put into it as it is when the change lands: parts changed at once by others, through any node of a cluster, stay |

Native view axes list one entry per dimension: `{"Subset@odata.bind": ".../Subsets('s')"}` (public
subset) or `{"Subset": {"Hierarchy@odata.bind": "...", "Elements@odata.bind": [...]}}` /
`{"Subset": {"Hierarchy@odata.bind": "...", "Expression": "<MDX set>"}}`; titles add
`"Selected@odata.bind"`. Native views run as MDX: entries of an axis are crossjoined, suppression
becomes `NON EMPTY`, titles form the slicer (default: first subset member). An axis without
dimensions holds one empty tuple, as in TM1 (`{()}` in MDX). Views are part of the catalog
(logged, checkpointed, replicated).

A view that could never run is refused (`400`), as in TM1: a native view that leaves out a
dimension of the cube or has a hierarchy twice, an MDX view whose query does not parse or is
`FROM` another cube. Elements that a saved view names and that have been deleted since are left
out when it runs. A title stands at its `Selected` element while its subset has it, else at the
subset's first; with no element left the view cannot run (`400`).

A native view's axes are complex properties, so they are expanded through their navigation
properties, with or without the type cast:

```text
GET Cubes('c')/Views('v')?$expand=tm1.NativeView/Columns/Subset($expand=Elements),tm1.NativeView/Titles/Selected
GET Cubes('c')/Views?$expand=tm1.NativeView/Rows/Subset($select=Name)
```

* A named subset renders as the public subset.
* An unnamed one has an empty `Name` and `UniqueName`, and `Expression` is `null` for a static
  subset. Without `Name` selected it is identified as
  `Dimensions('d')/Hierarchies('h')/ViewPrivateSubsets('Cubes(''c'')/Views(''v'')')`, like TM1.
* `$expand=Columns` without a navigation property, or an axis expansion on an MDX view, is a
  `400`. In a view list, type-cast expansions skip MDX views.

A native view's axis subsets can be had by reference:
`$expand=tm1.NativeView/Columns/Subset/$ref` gives each subset's `@odata.id` alone. An
unnamed subset shows `Alias` (empty) when it is selected.

### Declaring a node lost

What it is for, and how to make sure that a node is gone, is in
[configuration](configuration.md#a-node-is-gone-for-good). `POST /api/v1/saltydb.DeclareNodeLost`,
through any node that is left and whichever database the address names, takes one of

```json
{ "Id": "b", "Preview": true }
{ "Id": "b", "Number": 2, "Confirm": "b is lost for good" }
{ "Id": "b", "Number": 2, "Confirm": "b is lost for good and the last changes may be missing" }
```

and no other property. `Preview` does all the checks and changes nothing; its `Send` is the request
to send. `Number` is the node's number: a node added later under the same name has another one, so the
request found in a shell's history months later does nothing to it. The longer sentence is taken only
where the preview asks for it (once the node's number is barred, either is). The request takes ten
seconds at least. An answer:

```json
{
  "@odata.context": "$metadata#saltydb.NodeLost",
  "Done": false,
  "Node": { "Id": "b", "Number": 2, "LastHeardSeconds": 5400 },
  "LookedForSeconds": 10,
  "NewestChange": "2026-12-27T09:58:12.000Z",
  "Groups": [
    { "Database": "Plan", "Group": "catalog", "Then": "GoesOnWithTheOthers", "Copy": null },
    { "Database": "Plan", "Group": "shard 1", "Then": "GoesOnAlone", "Copy": "a", "LastEntry": 4711, "NotKnownCommitted": 2 }
  ],
  "Warnings": ["..."],
  "Send": { "Id": "b", "Number": 2, "Confirm": "b is lost for good" }
}
```

`Groups` are those that count the node, in every database: `GoesOnAlone` with the copy on node
`Copy`, `NotKnownCommitted` of whose entries at its end were not known to be committed (they are
made), or `GoesOnWithTheOthers`. `LastHeardSeconds` is `null` where no node heard of it since it was
started. `NewestChange` is one date for all groups.

| Status | When |
| --- | --- |
| `200` | The preview, or it is done (`Done`): none counts the node, and every group has a leader but those that stand still for another node that does not answer: a warning names them. A second copy that is still being made is a warning too: send the same request again to finish it. So is a copy a group went on with that may lack the last acknowledged changes. Sent again when all is done, it answers `200` with no groups |
| `400` | `Nothing was changed.` The request is not whole, has another property, both `Preview` and `Confirm`, or not the sentence asked for; or it names the node that was asked. Also (code 63) where the user is no full administrator, as for `RemoveNode` |
| `401` | `Security.ReauthMinutes`: the credentials are to be sent again |
| `404` | No node of that name or number |
| `409` | `Nothing was changed.` The node answers, or something at its address does, or it was heard; every group has a majority without it (`RemoveNode` is the way); another node does not answer, or not in time, or lacks a database; a group cannot go on: its only copy was there, it had three copies and most are gone, its copies were being changed, the copy left was not complete, is damaged or has stopped, or may lack the last changes (the answer has the longer sentence); another change of the nodes is running through the node asked. The answer says what can be done instead |
| `503` | `Nothing was changed.`: this node cannot change the nodes for now, with the reason. Or: the number is barred for good, and the groups named are not done: send the same request again, through any node. Or: whether the number was barred is not known, as nobody confirmed it in time: do not start the node, and send the same request again |

## Cell actions

A cell address is either TM1's `Tuple@odata.bind` (one element path per dimension, any
order) or the SalTyDB shorthand `Tuple` (element names in cube dimension order; a leaf outside the
default hierarchy by its name, a consolidation of another hierarchy as `Hierarchy:Element`):

```json
{ "Tuple@odata.bind": ["Dimensions('Region')/Hierarchies('Region')/Elements('North')",
                       "Dimensions('Measure')/Hierarchies('Measure')/Elements('Sales')"] }
{ "Tuple": ["North", "Sales"] }
```

| Request | Description |
| --- | --- |
| `POST Cubes('c')/tm1.Update` | `{"Cells":[<address>...], "Value": v}`. Like TM1, every address is validated but only the **first** cell is written. A list of such objects writes each one's value to its first cell: all of them, or none when one cannot be written. |
| `POST Cubes('c')/tm1.UpdateCells` | `{"Updates":[{"Tuple@odata.bind":[...], "Value": v}, ...]}` writes individual values in one transaction. Other properties are rejected. The body is read update by update as it comes (no tree of the whole body); a body that is not JSON is refused as such wherever it goes wrong, and otherwise the first update refused is the answer. |
| `POST saltydb.AddNode` | `{"Id": "d", "Address": "host:port"}` adds a running node, started with empty data folders, to the cluster (administrators, `ADMIN`, only; not data administrators; an address other machines reach is refused (`400`) unless the cluster has `Cluster.Tls` or `Cluster.AllowUnencrypted`); `POST saltydb.RemoveNode {"Id": "d"}` removes one. Both answer `204` once every consensus group has its new members. A request that was answered `503` may be half made: the same request again, to any node of the cluster, finishes it (`204`; `RemoveNode` answers `404` once nothing is left to do). Where the shards or the catalog of a database could not be changed, the answer (`503`) names them, with the reason, and every other one has its new members; a shard that lost one of two copies for good is not changed any more until the node is declared lost (`DeclareNodeLost`). `AddNode` answers `400` where the node's data folders are those of a node that was removed: empty them first; and where the cluster has a node of that name that is not the one running there; and where the address is another member's, which it names (that one's folders are to be left as they are); and where the new node's own `Nodes` list does not name the node the request was sent to: send it to one that is named there; and where what runs there was declared lost. While a group counts a node that was declared lost it answers `503`: finish that first. A node that lost its data folders, or one database's, is removed and added again: until it is, a change of the other nodes that would leave a database without a majority of nodes that have it is answered `503`, with the node and the database named, and nothing is changed; so is one that would leave most of a group's members with nodes that do not answer (the node that does not answer is itself removed). A node of a cluster that has no number yet, or has yet to get the model (the cluster's first start, a node being added), answers every request for the database with `503`, without a sign-in (the reason is in its event log): a health probe through the REST API sees it. See [sharding](design/sharding.md). |
| `POST saltydb.DeclareNodeLost` | A node is gone for good, and groups that had one of their two copies there go on with the other (full administrators, `ADMIN`, only; see [Declaring a node lost](#declaring-a-node-lost)). |
| `POST saltydb.AccessReview` | `{}`: who may do what, for a periodic review of access (administrators and security administrators): `Users`, each with `Name`, `Enabled`, `Groups`, `Roles` (the administrator groups it is in), `ApplicationTokens` (how many), `LastActive` (its last use: a sign-in, noted at most once a day, its password set, or being made or enabled again) and `PasswordSet` (`null` without a password), as UTC times, and the right its groups give on each of `Cubes`, `Dimensions`, `Processes` and `Chores` (`READ` to `ADMIN`; objects without a right and control objects are left out); `ElementSecurity` and `CellSecurity`: the dimensions and cubes whose rights are set finer, per element or cell, in their security cubes; `Problems`: the security cubes an earlier version made over other dimensions than they are read by, each with `Cube` and `Message` (what is wrong, and that it restricts nothing or holds for other names) |
| `POST saltydb.ClusterStatus` | `{}`: the cluster as the node asked knows it (administrators and operations administrators): `Node` (the node asked), `Nodes` (`Id`, `Address`, `ClockOffsetMs`: how far that node's clock was from the node asked's when last compared, every minute; positive when ahead), and `Groups`, one for the catalog and one per shard, each with its `Members` (where the catalog places it), its `Voters` (the nodes it counts, as the node asked last knew: another thing while its members could not be changed; `null` where that node has no copy), its `Leader` (`null` where the node asked votes in the group and knows of none, or leads it itself and no majority has acknowledged that for a second; a node without a copy tells the last it knew), `LedHere` (whether the node asked leads it, with a majority that acknowledges it), and how far the node asked has got in it: `Term`, `LastLogIndex` and `AppliedIndex`; `Lost`: the nodes declared lost (`Id`, `Number`, `Since`, `By`); `Apart`: nodes met of the other side of a cluster of two whose nodes were each declared lost on the other (`Id`, `Number`, `Met`, `WentOnWithout`), empty in a cluster that is well. `400` on a server that is not part of a cluster. |
| `POST saltydb.Backup` | `{}`: writes a backup of the database into `Storage.BackupDirectory`, checks it and answers with `Path`, `Position`, `Files`, `Bytes` and `ElapsedMs` (full administrators only; `400` without a backup folder, on a cluster, or while another backup of the database is being written). See [storage-and-recovery](storage-and-recovery.md#backups). |
| `POST saltydb.ForgetUser` | `{"Name": "..."}`: replaces a deleted user's name by a stand-in made for the occasion in the audit log (whose chain is made again), the event log's files but the newest, and as the author of annotations; answers with `StandIn`, `AuditLogEntries` (changed), `ChainFrom` (the first entry changed), `EventLogLines`, `EventLogLeft` (the file being written, not reached) and `Annotations`. Full administrators only; `400` while a user of the name exists in any database of the server, and on a cluster. See [security](security.md#forgetting-a-deleted-user). |
| `POST saltydb.PurgeDeleted` | `{}`: removes deleted and overwritten cell values from the data folder's files at once (merges every cube's runs, writes a checkpoint, removes the files that held them); answers with `Position`, `Cubes` (merged), `Removed`, `Left` (files that could not be removed yet) and `ElapsedMs`. Full administrators only; `400` on a cluster. See [storage-and-recovery](storage-and-recovery.md#removing-deleted-data-from-disk). |
| `POST saltydb.Rebalance` | `{"Apply": true}` plans (and, when applied, carries out) cube moves that even the shards out while keeping rule-bound cubes together (administrators, `ADMIN`, only); returns the moves. |
| `POST Cubes('c')/saltydb.CalculatedAreas` | `{"Rules": "..."}` (without `Rules`: the cube's own): the areas of statements that give every leaf cell (or, `Strings`, every cell of text) of theirs a value, as `{"value": [{"Strings", "Area": [{"Dimension", "Elements"}]}]}`. Nothing is stored there that can be seen. For those who may change rules (else `400`, code `63`). Vendor extension. |
| `POST Cubes('c')/saltydb.StorageAdvice` | (`ADMIN` and `DataAdmin`: it names every dimension of the cube.) The bytes a cell's key and value would take with the cube's dimensions in other orders, fewest first, as `{"BytesPerCell", "value": [{"Dimensions", "Current", "BytesPerCell", "KeyBytesPerCell", "ValueBytesPerCell"}]}` (`BytesPerCell` beside `value`: what the cells take now, filters included). Every order for up to five dimensions, else the order as it is with each dimension moved to either end; worked out on a copy of at most 65,536 cells taken evenly, while writes go on. The first dimension varies fastest in the stored order; a measure dimension last keeps each block of values to one measure. Advice only: nothing changes. Vendor extension. |
| `POST Cubes('c')/saltydb.RuleWarnings` | (`ADMIN` and `DataAdmin`.) Statements of the cube's rules that compile but are likely programmed wrong, as `{"value": [{"LineNumber", "Message"}]}` (a leaf statement reading a dimension only through a total of it, or not zero where the cells it reads are empty; see [rules](rules.md)). Vendor extension. |
| `POST Cubes('c')/saltydb.MoveToShard` | `{"Shard": n}` moves the cube to shard `n` (full administrators only: `400`, code 63; the cube stays readable, writers wait). Vendor extension; see [sharding](design/sharding.md). |

A cell is a string cell when any of its elements is a `String` element. String cells can be
written even at consolidated coordinates; numeric consolidated cells cannot (`400`, code `148`)
and are computed from their weighted leaves. Numeric cells accept numbers or numeric strings
(otherwise `400`, code `143`). Writing `0` or `""` clears a cell.

### Tracing a cell

| Request | Description |
| --- | --- |
| `POST Cubes('c')/tm1.TraceCellCalculation` | `{"Tuple@odata.bind": [...]}`: how the cell gets its value. `Type` is `Simple` (stored), `Consolidation` or `Rule`; `Value`; `Statements` holds the rule statement that calculates the cell (empty where the user does not read the cube's rules, though `Type` is `Rule`; of a cell cell security hides, the first statement for it, whether or not that gives its value, and `Rule` where there is one); `Status`, `Components`. The cell is read as a query reads it: a cube read masked is refused (`400`, `65`), an element the user may not read is not found (`404`), a cell that cell security hides gives `""` |
| `POST Cubes('c')/tm1.TraceFeeders`, `tm1.CheckFeeders` | Answered for clients that call them: no cell feeds another and no cell is unfed (`FedCells`, `Statements` and the list of unfed cells are empty), because consolidations need no feeders here |

### Entity tags

A single dimension, hierarchy, element, subset, view, cube or process is answered with its tag
(`ETag`, `@odata.etag`), which changes when the object does (a hierarchy's with its elements,
edges and weights, a subset's with its elements). It is the same whoever reads the object, and does
not change with their rights (a hierarchy's `Cardinality` may). Every request may name tags:

* `If-Match: W/"..."` (several separated by commas, or `*`): the request is run only if the object
  has one of them, else it is `412`. Nothing has a tag that is not there, is a collection (but
  listings of elements, below) or an action. A change may name the tag of a listing of elements: it
  is made while the hierarchy listed (of a subset's elements, the subset) has the tag it had then,
  whatever query the listing was read with. Of two changes that name one tag at once, one is made (on one node; nodes of a cluster do
  not wait for each other).
* `If-None-Match` on a read: `304` without content if the object still has one of them; on a
  change: `412`. A read with `$expand` is always answered: the tag is the object's, not that of
  what is shown with it.
* A listing of a hierarchy's or a subset's elements, and of an element's `Components`, `Parents`
  and `Edges`, has a tag of its own in the `ETag` header, good for the same request of the same
  user: it changes when the dimension does (elements, edges, attribute values), when the element
  rights do and when the user may read the dimension no more, or again. It is not the tag of the
  hierarchy (which it begins with). A listing that hangs on more (attributes or
  element rights given by rules, a dynamic subset, `$expand`) has another tag with every answer, so
  it is always given.
* In a `$batch`, the `headers` of a request may hold both.

### Data spreading

A TM1 spreading command written as the value of a numeric cell (with `tm1.Update`, cube
`tm1.UpdateCells` or cellset `tm1.UpdateCells`) is expanded into leaf writes in one
transaction:

| Command | Leaf cell | Consolidated cell |
| --- | --- | --- |
| `P n` (proportional) | sets `n` | scales the non-empty leaves so the cell becomes `n`; when all leaves are empty, spreads `n` equally (by weight) over every leaf |
| `S n` (equal), `R n` (repeat) | sets `n` | like `P n` when leaves hold data, otherwise `400` code `188` |
| `P% p` | multiplies by `p / 100` | like `S`, with the cell's value times `p / 100` |
| `C` | clears | clears every leaf |
| `LR n` | refused (`143`) | every non-empty leaf becomes `n` (with `+`/`~`: `n` added or subtracted); all empty: no change |
| `LS n` | refused (`143`) | every non-empty leaf gets an equal share of `n`, whatever it weighs (with `+`/`~`: that share added or subtracted); all empty: `188`; a held consolidation beneath: `184` |
| `SL a:b`, `GR a:g` | sets `a` | like `S a` |
| `RP n` | refused (`143`) | with a reference cell: spreads `n` in proportion to the reference's leaves; without: like `P n`, but `188` when the leaves are empty |

Syntax: `<code>[+|~][<directions>][<parameters>]`. Codes are case-insensitive and may be
followed by spaces. `+` adds the result to the current values, `~` subtracts it.
Malformed commands fail with code `143`. `RA` is not a TM1 code and is malformed too.
On cellsets, every spreading failure is code `278`, with a message that says what went wrong.

**Rules.** A leaf a rule gives is left as it is: a new total is what the other leaves make up
beside it (`S100` over a leaf of 10 and a rule's 99 makes the first 1), and `LS` and `LR` reach
the others only. Where rules give every leaf, what would change the cell fails with `188` (`C` and
`LR` change nothing). A consolidation a rule gives takes no new total (`185`); its leaves can be
cleared, repeated (`LR`) and levelled (`LS`). Ranges leave out the leaves a rule gives.

**Relative spreading.** Cube `tm1.UpdateCells` updates may name a reference cell for `RP`:

```json
{"Updates": [{"Tuple@odata.bind": ["...('Tot')", "...('M3')"], "Value": "RP100",
  "ReferenceCube@odata.bind": "Cubes('Plan')",
  "ReferenceCell@odata.bind": ["...('Tot')", "...('M2')"]}]}
```

* The reference cube must have the target cube's dimensions. `ReferenceCube` defaults to the
  target cube.
* Where the target is consolidated, the reference must use the same element. Where the target
  is a leaf, the reference may use another leaf, but not a consolidation (`185
  SpreadConsolidationRuleFailed`).
* Each target leaf receives a share of `n` proportional to the matching reference leaf. Leaves
  without a reference value are cleared.
* An empty reference fails with `143`.
* Held leaves keep their values and are subtracted from `n`.
* The caller needs `READ` on the reference cube.

**Directional spreading** (cellset `tm1.UpdateCells` only; `tm1.Update` ignores directions).
Directions (refused with `LS`, `RP` or `LR`, `143`) spread over a range of the cellset grid that starts at the written cell: `>` right,
`<` left, `|` down, `^` up. Two directions cover a rectangle, for example `R>|5`.

| Command | Range effect |
| --- | --- |
| `R n` | every cell becomes `n` |
| `S n` | every cell becomes `n / cells` |
| `P n` | the cells are scaled to total `n` (all empty: `278 SpreadTotalZero`) |
| `P% p` | every cell is multiplied by `p / 100` |
| `C` | every cell is cleared |
| `SL a:b` | straight line from `a` to `b`, from the written cell outwards |
| `GR a:g` | `a`, then growing by `g` % per cell |

Cells that are consolidated along a direction's axis (for example a total row when spreading
down) are skipped, unless the range is only the written cell. Other consolidated cells in the
range are spread into their leaves (proportionally, or equally when empty).

**Holds** belong to the user and the cube, and persist.

| Command | Effect |
| --- | --- |
| `H` | Holds the leaf, or every leaf beneath a consolidated cell. With directions: the range. |
| `RH` | Releases the leaf holds at or beneath the cell (or range). |
| `HC` | Holds a consolidated cell's value (of a leaf: nothing). |
| `RC` | Releases the consolidation hold of exactly that cell. |

* Spreading into a consolidation keeps held leaves, and the leaves of held consolidations,
  unchanged. The remainder goes to the other leaves.
* If every leaf is held, the spread fails with `Attempt to update a non-updatable cell`.
* Writing a leaf beneath a held consolidation adjusts its unheld siblings proportionally, so the
  total stays the same.
* Writing to the held consolidation itself fails: `184` through the cube, `278` through a
  cellset.
* Direct writes to held leaves are allowed, as in TM1.

Behavior is validated against TM1 (`10_spreading.json`, `13_spreading_grid.json`).

## Annotations

An annotation is a note on one cell of a cube, consolidated or not. Cells report it through
their `Annotated` property.

| Request | Result |
| --- | --- |
| `GET Annotations`, `GET Cubes('c')/Annotations` | All annotations / a cube's, by `ID`. `$select`, `$filter`, `$top`, `$skip`, `$count`, `/$count`. |
| `POST Annotations` | Creates one: `201`, the annotation, `Location: Annotations('id')`. A list of annotations creates them all, or none: `201`, the annotations as `value` |
| `GET Annotations('id')` | One annotation. `$expand=DimensionalContext($select=Name,UniqueName),ApplicationContext` |
| `GET Annotations('id')/DimensionalContext` | The members of its cell, in cube dimension order |
| `PATCH Annotations('id')` | Changes `Text` and the client's own properties: `200`, the annotation, with `LastUpdatedBy` and `LastUpdated` set |
| `DELETE Annotations('id')` | `204` |
| `GET ApplicationContextFacets` | The facets: `}Cubes` |
| `GET ApplicationContextFacets('}Cubes')/Values` | The cubes that have annotations (`$expand=Values` on the facet gives the same) |

```json
POST /api/v1/Annotations
{
  "Text": "Checked with the regional office",
  "ApplicationContext": [{ "Facet@odata.bind": "ApplicationContextFacets('}Cubes')", "Value": "Sales" }],
  "DimensionalContext@odata.bind": [
    "Dimensions('Region')/Hierarchies('Region')/Members('North')",
    "Dimensions('Month')/Hierarchies('Month')/Members('Jan')",
    "Dimensions('Measure')/Hierarchies('Measure')/Members('Sales')"
  ]
}
```

* The `}Cubes` facet names the cube; the dimensional context names the cell, one member for
  every dimension of the cube, in any order.
* Properties: `ID` (assigned by the server), `Text`, `Creator`, `Created`, `LastUpdatedBy`,
  `LastUpdated`. The entity is open: any other property in the body (`commentValue`,
  `commentType`, `objectName`, ...) is stored and returned as it was sent, after the declared
  ones.
* `ApplicationContext` reads as an empty collection, as on TM1; the cube is found through
  `Cubes('c')/Annotations` and the facet's values.
* Errors follow TM1: an unknown id is `400`, code `248`, `Invalid annotation id!`; no cube
  facet, a member for a dimension the cube lacks or two members of one dimension are `400`,
  `248`; a missing dimension is `400`, `248`; an unknown member is `404`, `278`; a cube
  the user cannot read is `400`, `248`.
* Whoever can read a cube sees, creates, changes and deletes its annotations. Annotations are
  logged, checkpointed and replicated with the catalog, and are deleted with their cube. An
  annotation whose cell lost an element is no longer listed.

## Users, groups and sessions

See [security.md](security.md). Reading other users needs `ADMIN` or `SecurityAdmin`; everyone
may read their own user. Changes need `ADMIN` or `SecurityAdmin` (else `400`, code `63`); of the administrators, and of who
comes into `DataAdmin` or a group with `WRITE` on `}ClientGroups`, or is in one, `ADMIN` ([which](security.md#who-makes-a-data-administrator)).

| Request | Description |
| --- | --- |
| `GET Users`, `GET Users(u)` | `Name`, `FriendlyName`, `Password` (always `null`), `Type` (the administrative group the user is in: `Admin`, else `SecurityAdmin`, else `DataAdmin`, else `OperationsAdmin`; `User` for one in none of them), `IsActive`, `Enabled`; navigation `Groups` |
| `POST Users` | `{"Name", "Password", "FriendlyName", "Enabled", "Groups@odata.bind": ["Groups(g)"]}` |
| `PATCH Users(u)` | Change `Password`, `FriendlyName`, `Enabled`; `Groups@odata.bind` replaces the memberships |
| `DELETE Users(u)/Groups?$id=Groups(g)` | Takes the user out of that group (`204`; `404` when not in it) |
| `POST Users(u)/tm1.Disconnect` | Ends every session of the user (`204`): for `ADMIN`, and who is in both `OperationsAdmin` and `SecurityAdmin`. To an operations administrator alone another user is not there (`404`): it ends their sessions one by one, `POST Sessions(n)/tm1.Close` |
| `DELETE Users(u)` | |
| `GET Groups`, `GET Groups(g)` | `Name`; navigation `Users`. `ADMIN` and `SecurityAdmin` are shown all of them, everybody else (`DataAdmin` too) the groups they are in |
| `POST Groups`, `DELETE Groups(g)` | Built-in groups cannot be deleted |
| `GET ActiveUser` | The authenticated user; `Groups` include those the provider's token they signed in with gives (`GET Users(u)` of another user: those of the database) |
| `POST ActiveUser/saltydb.CreateApiToken`, `POST Users(u)/saltydb.CreateApiToken` | `{"Name", "ExpiresInDays", "CurrentPassword"}`: an [application token](security.md#application-tokens). `Expires` in the answer is when it ends: no later than the token the request signed in with |
| `GET ActiveSession`, `POST ActiveSession/tm1.Close` | The current session; `tm1.Close` ends it |

Security cubes (`}CubeSecurity`, `}ElementSecurity_<dim>`, ...) are ordinary cubes: create them with
`POST Cubes` and write rights with `tm1.Update`. The rights that lead to the administrators are given by `ADMIN` alone, by whatever
request (else `400`, code `285`): `WRITE` or more on `}ClientGroups`, and `READ` on a process that has `HasSecurityAccess`, on one
that calls such a process, on a chore of either, or on a name in `}Processes` or `}Chores` that has no process or chore yet; and the rules of `}CubeSecurity`, `}ProcessSecurity` and `}ChoreSecurity`
(`63`; [all of it](security.md#who-makes-a-data-administrator)).

## Logs

For `ADMIN` and `OperationsAdmin`; `TransactionLogEntries` for `ADMIN` alone (else `403`, code `63`): it is not
held to the rights on cubes, elements and cells and shows every value written. `$filter`, `$orderby`, `$top`,
`$skip` and `$count` apply.

| Request | Description |
| --- | --- |
| `GET TransactionLogEntries` | (`ADMIN` alone.) The cell changes still in the write-ahead logs (since the last checkpoint), with only what a log record holds: `LSN`, `Shard` (for a shard's log), `TimeStamp` (to the microsecond), `Cube`, `Tuple` (element names), and `NewValue`, or `Increment` for an amount added, and `User`: who made the change (left out for changes made by no user, and for records of releases before 0.9.0-beta.11). `OldValue`, what the cell held before the change, where the write logged it (`Engine.LogOldValues`; writes of one process run to one cell are one change, from the value before the run to the value it left). No transaction log is kept beside the write-ahead log. Pull deltas with `$filter=TimeStamp gt '...'`; a query that would gather more than 1,000,000 entries asks for a narrower `$filter` |
| `GET AuditLogEntries` | Model changes, rights written as cells, sign-ins and sign-outs, programs started by processes ([what it holds](security.md#what-the-audit-log-holds)), when `Engine.AuditLog` is on (the default): `ID`, `TimeStamp`, `UserName`, `Description`, `ObjectType`, `ObjectName` |
| `GET MessageLogEntries`, `GET MessageLog()` | The server's event log: `ID`, `ThreadID` and `SessionID` (0), `Level`, `TimeStamp`, `Logger` (the module), `Message`. The entries of the latest 100,000 lines (an `ID` is the entry's line in the whole log, from 0); older ones are in the log's files |
| `GET Loggers` (`$filter`, `$select`, `$top`, `$skip`), `PATCH Loggers('SalTyDB.Process') {"Level": "Debug"}` | The event log's levels (`Off`, `Fatal`, `Error`, `Warning`, `Info`, `Debug`; in a `PATCH` also by number, as TM1's clients send them: 0 Fatal, 1 Error, 2 Warning, 3 Info, 4 Debug, 6 Off), changed while the server runs: `SalTyDB` (everything) and `SalTyDB.Server`, `.Process`, `.Chore`, `.Rules`, `.Storage`, `.Cluster`, `.Security`; and the engine's diagnostic switches `SalTyDB.RuleTrace`, `.RuleChain`, `.CacheReport` (`Debug` on, any other level off; see [rules](rules.md)) |

## File manager

`Contents` holds the folders `Applications` (empty) and `Blobs`. A document in `Blobs` is the
file `<ID>.blb` in the process file folder (`Processes.FileDirectory`, else the data folder), as on
the reference server, so a process reads it as a file.

| Request | Description |
| --- | --- |
| `GET Contents`, `GET Contents('Blobs')?$expand=Contents` | Folders, with their documents: `ID`, `Name`, `Size`, `LastUpdated` |
| `GET Contents('Blobs')/Contents` | The documents (`$filter`, `$orderby`, `$select`, `$top`, `$skip`) |
| `POST Contents('Blobs')/Contents` | `{"@odata.type": "#ibm.tm1.api.v1.Document", "ID": "tariffs.csv", "Name": "tariffs.csv"}`: an empty document |
| `PUT Contents('Blobs')/Contents('id')/Content` | The document's bytes (the request body) |
| `GET Contents('Blobs')/Contents('id')/Content` | The bytes, `application/octet-stream` |
| `DELETE Contents('Blobs')/Contents('id')` | Deletes the document |

## Processes

| Request | Description |
| --- | --- |
| `GET Processes` | Processes by name (`$select`, `$filter`, `$top`, `$skip`, `$count`) |
| `POST Processes` | Create: `Name`, `PrologProcedure`, `MetadataProcedure`, `DataProcedure`, `EpilogProcedure`, `HasSecurityAccess`, `DataSource`, `Parameters`, `Variables`. A duplicate name is `400`. |
| `GET` / `PATCH` / `DELETE Processes('p')` | Definition / change (only the given properties, put into the process as it is when the change lands: properties changed at once by others, through any node of a cluster, stay) / delete |
| `POST Processes('p')/tm1.ExecuteWithReturn` | Run: `{"Parameters": [{"Name", "Value"}]}`. Returns `201` with `ProcessExecuteStatusCode`; with `$expand=ErrorLogFile`, also the error log's `Filename` when there is one. |
| `GET Processes('p')?$expand=ErrorLogs($select=Timestamp;$top=1)` | The process with the error logs of its runs |
| `POST Processes('p')/tm1.Execute` | Run, `204`. Aborted or rolled back: `400`, with the lines of the error log in `error.details.ProcessError` for `ADMIN`; anybody else is told which log it is |
| `POST Processes('p')/tm1.Compile` | The first compile error (`Procedure`, `LineNumber`, `Message`), or an empty list |
| `POST ExecuteProcess`, `POST ExecuteProcessWithReturn`, `POST CompileProcess` | The same for an unsaved definition: `{"Process": {...}, "Parameters": [...]}` |
| `GET Processes('p')/ErrorLogs` | Timestamps of the process's error logs (`$filter`, `$orderby`, `$top`, `$skip`) |
| `GET Processes('p')/ErrorLogs('<Timestamp>')/Content` | The text of that error log |
| `GET ErrorLogFiles`, `GET ErrorLogFiles('f')/Content` | Error log files and their text |

* **Data source.** `DataSource` is an open type: `Type` plus the source's properties.
  * `ASCII` requires `asciiDelimiterType`.
  * At creation it gets `asciiDecimalSeparator`, `asciiQuoteCharacter`,
    `asciiThousandSeparator` and `dataSourceNameForClient` defaults.
* **Parameters.** A parameter without `Type` takes the type of its `Value`.
* **Who may.** Users outside `ADMIN` see and run the processes for which one of their groups has
  `READ` in `}ProcessSecurity`, and find no other (`404`); so too the chores of `}ChoreSecurity`. Making,
  changing, deleting and debugging them, running or compiling one that is not kept
  (`ExecuteProcess`, `ExecuteProcessWithReturn`, `CompileProcess`) and the error logs need `ADMIN`
  ([process security](security.md#process-security)).

| `GET` / `POST Chores`, `GET` / `PATCH` / `DELETE Chores('c')` | Chores: `Name`, `StartTime`, `DSTSensitive`, `Active`, `ExecutionMode`, `Frequency`, `Tasks` (`Step`, `Process@odata.bind`, `Parameters`); `$expand=Tasks($expand=Process)`. A `PATCH`, `tm1.Activate`, `tm1.Deactivate` and `tm1.SetServerLocalStartTime` change only what they give (tasks given are appended), on the chore as it is when the change lands |
| `GET Chores('c')/Tasks`, `Chores('c')/Tasks(n)`, `Chores('c')/Tasks/$count` | A chore's tasks (`$expand=Process`, `Chore` or `*`) and how many |
| `POST Chores('c')/Tasks`, `PATCH` / `DELETE Chores('c')/Tasks(n)` | A task put after the others (`{"Process@odata.bind", "Parameters"}`), replaced, or taken out (those after it move up) |
| `POST Chores('c')/tm1.Execute` / `tm1.Activate` / `tm1.Deactivate` / `tm1.SetServerLocalStartTime` | Run now (`204`, or `500` when a task failed) / schedule / stop scheduling / set the start |
| `POST Processes('p')/tm1.Debug` | Start a debugging run, paused (`201`, the context) |
| `GET ProcessDebugContexts`, `GET ProcessDebugContexts('id')` | Contexts: `Status`, `Result`, `$expand=CallStack($expand=Variables,Process)`, `CurrentBreakpoint`, `Breakpoints`. The variables of a frame take `$filter`, `$orderby`, `$top`, `$skip` and `$select` (`Variables($filter=tolower(Name) eq 'nb';$select=Value)`: a variable has its name in capitals) |
| `POST ProcessDebugContexts('id')/tm1.Continue` / `tm1.StepIn` / `tm1.StepOver` / `tm1.StepOut` | Resume until the next pause or the end (`201`, the context) |
| `GET` / `POST .../Breakpoints`, `GET` / `PATCH` / `DELETE .../Breakpoints(n)` | Line and data breakpoints; `POST` takes one or a list (all added, or none) |

See [processes.md](processes.md) for the language, data sources, chores, debugging and execution
semantics.

## Threads

| Request | Description |
| --- | --- |
| `GET Threads`, `GET Threads('id')` | Running work: requests (`Type` `User`) and scheduled chore runs (`Chore`), with `Name` (the user), `Function` (`POST /api/v1/...`), `State` and `ElapsedTime`. A request that waits for something outside itself has `State` `Wait`, `WaitTime` (how long) and `Info` (what for): another node's answer, the leader of a shard, a majority to take a change, a cube owned by a running transaction, this node's copy of a shard catching up. Administrators see everything, other users their own work. |
| `POST Threads('id')/tm1.CancelOperation` | Cancel it (`204`). The cancelled request fails with `500`, code 174; a process run rolls back. Keys may be quoted or numeric. |

## Sessions

| Request | Description |
| --- | --- |
| `GET Sessions`, `GET Sessions(n)` | Sessions by number, with `$expand=User`, `Threads` (their running requests). Administrators see every session, other users their own. |
| `GET ActiveSession` | The caller's session (`ID`, `Context`, `Active`). `Context` is what the client called itself in the `TM1-SessionContext` header of the request that opened the session (its first 256 characters), empty when it sent none |
| `GET ActiveSession/Threads`, `GET Sessions(n)/Threads` | The running requests of the session (`$filter`, `$select`, `$top`, `$skip`) |
| `POST Sessions(n)/tm1.Close`, `POST ActiveSession/tm1.Close` | End a session |

The session cookie is `SalTyDBSessionToken` (`TM1SessionId` with [`Server.ReferenceClients`](configuration.md#clients-written-for-tm1)) and holds a signed JWT. Session numbers are
public; the token never appears in responses.

## Batch requests

`POST $batch` with `Content-Type: application/json` runs several requests in one round trip
(OData 4.01 JSON batch). Multipart batches are rejected with `400`, as in TM1.

Requests that only read run in parallel: a stretch of consecutive reads (`GET`s, MDX and
view executions, `tm1.subList()`) without `dependsOn` is spread over up to 8 threads. A
request that writes waits for the reads before it and runs alone, so every request sees the
writes of those before it, and the responses are always in the order of the requests. Eight
queries of a million cells each take 270 ms as one batch, against 780 ms one after another.
Large responses inside a batch are written as the bytes they were produced as: four queries
with a million cells each in their answers take 0.23 s as one batch, 0.47 s one after another.
The batch's answer is streamed, a response at a time, each response held once until it is
written.

Whether reads run in parallel can be chosen, the results being the same either way:

| Where | How |
| --- | --- |
| One batch | `Prefer: saltydb.batch=serial` on the `$batch` request runs its requests strictly one after another; `Prefer: saltydb.batch=parallel` runs its reads in parallel on a server set to serial |
| The running server | `PATCH ActiveConfiguration` with `{"Server": {"BatchParallelReads": 1}}` (serial) or the number of threads (up to 64); `GET ActiveConfiguration/Server/BatchParallelReads` shows it. Operations administrators only; until the server stops |
| The configuration file | `Server.BatchParallelReads` (default `8`; `1`: serial) |

```json
POST /api/v1/$batch
{ "requests": [
    { "id": "1", "method": "GET",  "url": "Dimensions('Region')?$select=Name" },
    { "id": "2", "method": "POST", "url": "Dimensions", "body": { "Name": "New" } } ] }
```

```json
{ "responses": [
    { "id": "1", "status": 200, "body": { "@odata.context": "...", "Name": "Region" } },
    { "id": "2", "status": 201, "headers": { "etag": "W/\"...\"", "location": "Dimensions('New')" }, "body": { ... } } ] }
```

* `id`, `method` (`GET`, `POST`, `PATCH`, `PUT`, `DELETE`) and `url` are required. URLs are
  relative to the service root or absolute paths (`/api/v1/...`, `/{Database}/api/v1/...`).
* Requests run in order. A failed request does not stop the batch. Error responses carry a
  `content-type` header; created entities carry `etag` and `location`.
* A batch may hold a batch (`POST $batch`, one level down at most), which answers with its status
  alone.
* At most `Server.MaxBatchRequests` requests per batch.

SalTyDB extensions (TM1 rejects these, OData 4.01 defines them):

* `"dependsOn": ["id", ...]`: if a dependency failed, the request is answered with `424` instead
  of running. Dependencies must refer to earlier requests or atomicity groups.
* `"url": "$<id>/..."`: refers to the `Location` of an earlier request.
* `"atomicityGroup": "g"`: adjacent requests of the same group run in one transaction. Later
  requests see earlier ones, and the group is logged as a single record. If any request fails,
  nothing in the group is applied: the failing request keeps its error and the others get `424`.
  Others see what the group has written once it commits. A right that a rule gives goes
  by the changes the group has made before the request, also on a cluster where another node leads
  the cube the rule reads.

  On a cluster a group may be sent to any node, and reads (queries, cellsets, views, sets, subsets,
  picklists, drills, traced cells, spreading) what a single server would give. A node that keeps no
  copy of a cube's cells asks the node that leads them, and lays the group's own writes over what
  it is told. It cannot do that for a total, or for a cell a rule gives, that rests on what the
  group has changed: such a read is refused with `503`, and the group with it. The answer names the
  shard: send the group to a node that holds it (`saltydb.ClusterStatus`), or read after the group.
  A right that rests on such a cell is refused the same way, without the cube's name: no write is
  taken, and no cell shown or hidden, by a right that is not known. Where every node keeps a copy
  of every shard (`Replicas` no fewer than the nodes) nothing is refused so. Read through a sandbox,
  a cube the sandbox had changed before the group, and that the group has changed nothing of, is
  read as any other the group has not changed: cells whose rules read cubes of other nodes go by the
  sandbox there too. A sandbox lies over the group's own writes to the data beneath it. What the
  group has discarded of a sandbox, or deleted with it, it reads as the base has it.

  What a cellset leaves for its first reader (`RuleDerived`, `Updateable`, the picklists) is not
  kept where it could not be worked out: a group refused for it, or a `503` or `500` because another
  node did not answer, leaves it to the next reader. One thing is not a single server's: where the
  group has changed something before a query it sends through a sandbox, on a node that keeps no copy
  of the queried cube, the `Updateable` mark of a cell changed in the sandbox (`0x10`) goes by an
  empty base. (Outside a group, and before a group's first change, it is right at every node.)

## Headers of answers

* An `Accept` that leaves JSON out (`text/plain`, `application/http`) is refused with `400` before
  the request does anything, where the answer is JSON or empty, as in TM1 (a process asked for so
  does not run). A `$batch` is refused so as a whole, by its own `Accept`. `$metadata`, `/$count`,
  `/$value` and a document's or log's `Content` are given (listing, making and deleting documents
  is not `Content`);
  `$format` stands before the header. No `Accept`, `*/*` and `application/*` take JSON.
* `Cache-Control: no-cache` is on every answer but those of an action without content (a run of
  `ExecuteProcess`, a sign-out), and of text and documents.
* `204` has `Content-Type: text/plain`.
* A query's or view's new cellset says where it is: `Location: Cellsets('id')`, relative to the
  address asked (`../../Cellsets('id')` for a view's `Execute`).

## Asynchronous requests

Any request (including `$batch`) sent with `Prefer: respond-async` returns immediately:

```
HTTP/1.1 202 Accepted
Location: _async('6f1c...')
Preference-Applied: respond-async
```

| Request | Result |
| --- | --- |
| `GET _async('id')` (no `Accept`, `*/*` or `application/http`) | `202` while running (`Content-Type: text/plain`, no content, `Location: _async('id')`); then `200` with `Content-Type: application/http` and `Content-Transfer-Encoding: binary`, whose body is the complete original response (status line, headers, body) |
| `GET _async('id')` with `Accept: application/json` (or `text/plain`) | `202` while running; then the original response itself, as in TM1: always `200`, with the status the request ended with in the header `AsyncResult` (`AsyncResult: 204 No Content`, `201 Created`, `404 Not Found`), and the request's own headers and body. A request that failed is `200` too: read `AsyncResult` to tell. One that answered without content has `Content-Type: text/plain` and `Content-Length: 0`. Parameters of the media type are allowed (`application/json;charset=utf-8`). With `odata.metadata=none` among them (`application/json;charset=utf-8;odata.metadata=none`) the body and headers come without entity tags. |
| `DELETE _async('id')` | `204`; the result is discarded and later reads get `410 Gone`. A request still running goes on to its end (its changes are made) and holds its place among `MaxAsyncJobs` until then; cancel it through `Threads` to end it sooner |
| unknown id | `404` |

The `Location` is relative to the address the request was sent to, by its slashes as sent (a
`/` inside a quoted key counts, as a client resolving it counts it). The form of a result is
chosen by the `Accept` of each request for it, not by the request that started it. A request to delete
something that is not there (in `Dimensions` or `Cubes`, found by its name; not a member of a subset) is answered `404` at once, as in TM1. Results can be read
repeatedly and are kept for `Server.AsyncResultRetentionSeconds` from when their request ended;
read after that they answer `404`. At most `Server.MaxAsyncJobs` requests may be pending or
retained at a time per database. A result is its sender's: a user made later under the name of
a deleted one does not read it (the deleted user's results are never served; they are kept until their retention ends or the memory bound lets them go). Results of 1 KB or more
go compressed to clients that accept it, as other answers do (`CompressResponses`).

## MDX and cellsets

See [mdx.md](mdx.md) for the language.

| Request | Description |
| --- | --- |
| `POST ExecuteMDX` | `{"MDX": "SELECT ..."}` runs a query and returns `201` with the new cellset (`{"ID": ...}`); use `$expand=Axes(...),Cells(...)` to get results in the same call |
| `POST ExecuteMDXSetExpression` | `{"MDX": "{set}"}` returns `201` with a member set: `Ordinal`, `Cardinality`, navigation `Hierarchies`, `Tuples` |
| `GET Cellsets('id')` | Properties: `ID`. Navigation: `Cube` (as it is now; none once the user may not read it), `Axes`, `Cells` |
| `GET Cellsets('id')/Axes(n)` | `Ordinal`, `Cardinality`; navigation `Hierarchies`, `Tuples` → `Members`. The last axis is the slicer |
| `GET Cellsets('id')/Cells`, `Cells(n)` | Cells in ordinal order (axis 0 varies fastest); supports `$select`, `$top`, `$skip` |
| `POST Cellsets('id')/tm1.Update` | `{"BeginOrdinal": 0, "Value": v}`: the value, or a spreading command, written at the cell of that place, as `Cubes('c')/tm1.UpdateCells` writes at a cell named by its elements; with `"ReferenceCell@odata.bind": [elements]` (and `"ReferenceCube@odata.bind"`) a relative spread (`RP`) takes its proportions from that cell. `204`; a place the cellset does not have, a cell a calculation of the query gives, or a cellset of another database's cube is `400` |
| `POST Cellsets('id')/tm1.UpdateCells` | `{"Updates":[{"Ordinal":0,"Value":5}, ...]}` writes leaf cells in one transaction. Calculated or consolidated numeric cells and unknown ordinals give `400` |
| `PATCH Cellsets('id')/Cells` | `[{"Ordinal":0,"Value":5}, ...]`: the same write; an unknown ordinal is code 90, a total given a number 148, text for a number 143 (as on the reference server; the action's codes are 278) |
| `PATCH Cellsets('id')/Cells(n)` | `{"Value": v}`: one cell (no value, or null, empties it) |
| `GET Cellsets('id')/tm1.GetPartition(Begin=b,End=e)` | The cells of the box between the cells with ordinals `b` and `e` (its corners), in ordinal order; `$select` applies. Written straight from the cells (250,000 cells in 20 ms) |
| `DELETE Cellsets('id')` | Discards the cellset (later reads give `404`) |

Member properties: `Name`, `UniqueName` (caret path), `Type` (`Regular` or `Formula`),
`Ordinal`, `IsPlaceholder`, `Weight`, `Attributes`, and for tuple members `DisplayInfo` and
`DisplayInfoAbove` (TM1's tree-drawing flags, below). Navigation: `Hierarchy`, `Element`, `Parent`,
`Children`.

`DisplayInfo` describes a tuple member relative to the members before it on the axis;
`DisplayInfoAbove` is the same reading the axis backwards (for children shown above their
parent). Both are 32-bit integers, as the reference server's `$metadata` describes them on
`TupleMember`:

| Bits | Mask | Meaning (`DisplayInfo`; `DisplayInfoAbove` with "before" and "after" swapped) |
|---|---|---|
| 0-7 | `0x000000FF` | Drill level: how many of the member's ancestors are shown before it without the ancestry being broken (each of them an ancestor of every member between it and this one) |
| 8-15 | `0x0000FF00` | The member's depth below the outermost of those ancestors (0 when there are none) |
| 16 | `0x00010000` | Drilled down: the next member is a descendant of this one |
| 17 | `0x00020000` | The previous member is a different member with the same parent |
| 18 | `0x00040000` | An ancestor is shown before the member, and the first member after its own descendants is a sibling (the member itself shown again counts) |
| 19-31 | | Not used (0) |

On an axis of several hierarchies each column is read within the runs of tuples whose outer
members are the same, and a member repeated in consecutive tuples counts once. A member
with several parents is under the parent it was reached through (`.Members`, `Children` of
that parent), under its first parent otherwise, and so is everything below it reached from
there (`DESCENDANTS` of `K` has `K^Q1^r1` under `K^Q1`); a member named by itself is its first
occurrence. A calculated member is under no parent, even
one named in its definition. `ExecuteMDXSetExpression` gives its tuples the same flags.

Cell properties: `Ordinal`, `Status` (`Data` or `Null`), `Value`, `FormatString`,
`FormattedValue`, `Updateable`, `RuleDerived`, `Annotated`, `Consolidated`, `NullIntersected`,
`Language`, `HasPicklist`, `HasDrillthrough`. Without `$select`, cells show `Ordinal`, `Value`
and `FormattedValue`. When the key (`Ordinal` for cells, `Name` for members) is not selected,
the entity carries an `@odata.id` instead.

`Updateable` is a set of bits, as on the reference server:

| Bit | Meaning |
| --- | --- |
| `0x01` | The caller may not write the cell: cell, element or cube security, a read-only user, the security overlay, a lock, another user's data reservation or a required one not held |
| `0x02` | The caller may write the cell |
| `0x04` | A rule or a calculated member gives the cell, whoever reads it (a cell a rule leaves its stored value with `STET` is an input, to a reader who may not write it too). Of a cell hidden from the caller: a statement of the rules is for it, whatever that gives |
| `0x08` | The cell has a picklist: as `HasPicklist` shows it (see [Picklists](#picklists)), a writable leaf no rule gives only |
| `0x10` | The cell was changed in the sandbox the query read (written there to other than the base's value), or is a consolidation with such a leaf beneath it in every dimension |
| `0x0F00` | The caller's hold on the cell, as it is when the cell is read (a cellset read again after a hold was set or released shows it so; shown on read-only cells too): `0x100` none, `0x200` a leaf hold, `0x800` a consolidated hold |
| `0x10000000` | The cell takes no writes (read-only, or a rule's) |

So a plain leaf is 258 (`0x102`), one with a picklist 266 (`0x10A`), a leaf changed in the
sandbox read 274 (`0x112`), a held leaf 514 (`0x202`), a held consolidation 2050 (`0x802`), a
rule's cell 268435716 (`0x10000104`), a read-only cell 268435713 (`0x10000101`), a read-only
rule's cell 268435717 (`0x10000105`) and a calculated member's cell 268435460 (`0x10000004`, no
hold nor sandbox bit). Reading it works out the cells' picklists as `HasPicklist` does. Which
cells a sandbox changed is worked out by the first reader of `Updateable`, as of the query (what
was written, published or discarded since makes no difference, as for the values); the holds as
each reader comes (those on another database's cube, `FROM [db].[cube]`,
when the query runs). Not followed: the reference server marks `0x10` on
a rule's cell whose rule read a changed cell (here a rule's cell is never marked; whether its
value is the base's is not asked either), and on a changed cell under a lock (here a locked cell
is not shown through the sandbox: see [Sandboxes](#sandboxes)).

Cells expand their `Members` (`$expand=Cells($select=Value;$expand=Members($select=Name))`):
the members of the cell's tuples, the last axis (the slicer) first.

`$format=application/json;odata.metadata=none` drops entity tags and `@odata.id`s (TM1 keeps
`@odata.context`); `tm1.compact=v0` gives the [compact format](#compact-format).

## Sandboxes

A sandbox holds a user's what-if changes to cells, apart from the data everyone sees. It is a
layer over the cubes: making one copies nothing, it stores only the cells written into it, and
a read through it shows those cells over the base data as that data is at the moment of the
read, consolidations and rules included. Sandboxes are part of the database: they survive
restarts and are replicated with the catalog.

A request works inside a sandbox when it names one, with the query parameter
`!sandbox=<name>` or the header `TM1-Sandbox: <name>` (`[Base]` or no name: the base data).
Its reads (MDX, views, cellsets, cell reads, spreading) see the sandbox; its cell writes stay
in the sandbox. What the base data would refuse, a sandbox refuses (a consolidated cell, a
cell a rule calculates, a cube the user may not write). Processes and chores always work on
the base data.

| Request | Description |
| --- | --- |
| `GET Sandboxes`, `Sandboxes('s')` | The caller's sandboxes and those shared with them: `Name`, `IsLoaded`, `IsActive`, `IsQueued`, `IncludeInSandboxDimension`; on `$select` also `Owner`, `SharedWith`, `ChangedCells` |
| `POST Sandboxes` | `{"Name"}` creates an empty sandbox of the caller; a duplicate name is `400` |
| `DELETE Sandboxes('s')` | Deletes it (its owner only) |
| `POST Sandboxes('s')/tm1.Publish` | Writes the changed cells to the base data in one transaction and empties the sandbox. A changed cell that a rule calculates at that moment is left out and discarded with the rest (see below). If the base refuses any other cell (a locked cube or element, a cell that has become a total, a value the cell cannot take), or the caller may not write one of the changed cells (those a rule calculates included), nothing is published and the sandbox stays as it is |
| `POST Sandboxes('s')/tm1.DiscardChanges` | Empties the sandbox |
| `POST Sandboxes('s')/tm1.Merge` | `{"Target@odata.bind": "Sandboxes('t')"}` writes the changes into another sandbox; this one keeps them. A changed cell that a rule calculates at that moment is not written into the other sandbox, as publishing leaves it out |
| `POST Sandboxes('s')/saltydb.Share` | `{"Users": ["u1", ...]}`: the users who read and write the sandbox with its owner (an empty list ends the sharing). They see it in `Sandboxes` and name it as the owner does |
| `POST Sandboxes('s')/saltydb.CopyTo` | `{"User": "u", "Name": "n"?}`: a copy of the sandbox for another user (or for oneself under another name); the copy goes its own way |

A user's own sandbox takes precedence over a shared one of the same name. A sandbox keeps each
changed cell once, packed (about 36 bytes a cell of a cube of three dimensions), and the reads
through it share them. A changed cell that no longer fits its cube once a model change is
made (its element was deleted or became a consolidation, a rule now calculates it whatever
the data) is dropped from the sandbox for good: it is not shown or published, and it does not
come back when the rule or the consolidation is taken away again. A cell that a rule
calculates only while a condition holds (a statement with `STET`, or with `CONTINUE` where no
statement after it calculates the cell whatever the data) stays, as does, on a cluster, one of a
cube whose rules name aliases that rules give by the cells of a cube: while the rule calculates it
a read shows the rule's value, the sandbox refuses a new write of the cell, and publishing
leaves it out (below). A cell whose element is locked stays in the sandbox and is not shown
while the lock lasts; publishing it is refused while the lock lasts. Deleting a cube drops its
changes from every sandbox; deleting a user drops their sandboxes.

**Publishing leaves out the cells a rule calculates.** The other changed cells are written,
and the sandbox is emptied, those cells with the rest; the base then shows the rule's value at
them, as the sandbox did. Nothing of a cell left out is written: once the rule lets go of it,
the cell shows what the base held before. A text cell that a text rule (`S:`) calculates is
left out the same way. Which cells a rule calculates is decided as the publish commits, on
the base data as it is just before the publish's own cells go in: a cell the publish writes
does not decide it for another cell it publishes. (It is worked out first while other writers
go on, and kept once they are held off only where nothing it depends on has changed meanwhile:
the cubes the rules read, the rules, the dimensions, the sandbox; otherwise, and for rules that
read the clock, it is worked out again then. A publish on its own, as `Publish` sends it, is
worked out only so: a sandbox that is gone or changed since, a lock, a total or a value a cell
cannot take refuses it then, before other writers are held off.) (A sandbox that
changes a condition and a cell the condition governs publishes that cell if the rule left it
alone before the publish, and the rule's value shows over it afterwards; it leaves the cell out
if the rule calculated it before the publish, and the cell keeps the base's value, where
the sandbox, its condition cleared there, showed the value written.) The reply
is `204` either way; how many cells of each cube were left out, with the first of them, goes
to the server's log (`INFO`). A merge leaves out the same cells, decided as it writes into
the other sandbox. On a cluster the cells are worked out on the node that takes the request, on its copy
of the data as it sends the publish on, and the decision is exact at the prepare: the leader of
each shard checks the writes as it takes them, as it checks any write, and a cell that a rule
has come to calculate by then refuses them; nothing is written, and the publish is worked out
again and leaves the cell out (up to 16 times). A cell whose rule lets go of it in that moment
stays left out.

The changed cells one user's sandboxes in a database hold together are limited by
`Server.MaxSandboxCellsPerUser` (20,000,000 by default, about 0.7 GB; see
[configuration](configuration.md#server)): a write into a sandbox, a merge into it or a copy for
the user that would pass it is refused (`500`, code 88) and changes nothing. The cells of a
sandbox count for its owner, whoever writes them into it; a cell written twice counts once.
Publishing (the cells left out for a rule included), discarding or deleting a sandbox gives
its cells back at once, as does a model change that drops cells. Databases without security
(`Mode` `None`) have no such limit.

On a cluster a sandbox is known to every node (it is part of the catalog). A query through a
sandbox may be sent to any node: it runs where the cube's cells are, with the sandbox as the
asking node saw it. Single cell reads through a sandbox are answered from any node too: a
node without the cube's cells asks the node that has them, which answers through its copy of
the sandbox. So are values spread inside a sandbox, by every method: the cells the sandbox shows
are what they are spread by, at every node. Where a node's own copy of a cube has not come up to
its leader in half a second, a request through a sandbox reads that cube from the leader. A sandbox
that is deleted, or made anew under its name, while a request reads through it is not read on from
other nodes: the request is refused (`500`, in a group `503`).

**Processes inside a sandbox.** A process executed or debugged (`tm1.Debug`) with `!sandbox=<name>` (or the sandbox
header) works in that sandbox: `CellGetN`/`CellGetS` and a view data source read the data as
the sandbox shows it, and `CellPutN`, `CellPutS`, `CellIncrementN` and `ViewZeroOut` change
the sandbox, not the base data. Everything else a process does (dimensions, attributes,
security, files) is not part of a sandbox and happens as always. A process can also choose
its sandbox itself: `ServerActiveSandboxSet('name')` (`''`: the base data) and
`ServerActiveSandboxGet()`. `CubeClearData` is refused inside a sandbox (a minor error).
Chores run on the base data. On a cluster, a process reads a cube through a sandbox on the
node that leads the cube's shard.
