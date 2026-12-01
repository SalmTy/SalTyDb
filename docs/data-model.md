# Data model

## Names

TM1 object names are case- and whitespace-insensitive: `Net Sales`, `netsales` and
`NET SALES` refer to the same object. SalTyDB keeps the original spelling for display and
uses a normalized key for lookups.

## Dimensions and hierarchies

* A dimension always has a default hierarchy with the same name and may have any number
  of alternate hierarchies.
* Elements are `Numeric`, `String` or `Consolidated`.
* **Leaf elements are shared** by all hierarchies of a dimension: `Jan` in hierarchy
  `Period` and in hierarchy `Fiscal` is the same cell coordinate. A leaf name has one type
  per dimension.
* **Consolidated elements belong to one hierarchy**; two hierarchies can each own a
  consolidation with the same name.
* Creating the first alternate hierarchy also creates an automatic `Leaves` hierarchy that
  lists every leaf element and, like in TM1, is kept from then on. A leaf's cells and
  attribute values exist as long as the leaf is in `Leaves`:
  * A leaf that the last other hierarchy drops stays in `Leaves` with its data
    (`[Dim].[Leaves].[x]`, `Leaves:x`); totals no longer hold it. Put back into a hierarchy
    it is the same leaf, data and all.
  * Deleting it from `Leaves` deletes it from every hierarchy, and its data with it.
  * A leaf can be put into `Leaves` itself. A consolidation, an edge or another order cannot.
  * One name is a leaf of the dimension or consolidations of its hierarchies, never both, and
    a name in `Leaves` keeps its type.
  * In a dimension without alternate hierarchies a deleted leaf's data is deleted.
* A cell address that names an element without its hierarchy (process functions, `DB`, a
  rule's area) means the default hierarchy's, else a leaf of `Leaves`. MDX and the element
  functions look in the hierarchy they name only.
* Edges carry a weight (default 1). Cycles and duplicate edges are rejected. An element
  reachable through several paths contributes once per path, as in TM1. Adding a child under
  a numeric element converts it to a consolidation (its stored cells are removed).
* `Level` is 0 for leaves and 1 + the highest child level for consolidations (an empty
  consolidation is level 1). `Structure` is 0 when all leaves sit at the same depth, else 2.
* Every element has an internal id that is never reused, so cells written to a deleted
  element can never reappear under a new element with the same name.

## Attributes

Attributes are typed `Numeric`, `String` or `Alias` and stored per element id, so values on
consolidated elements are fully supported. As in TM1, a dimension with attributes gets a
`}ElementAttributes_<dimension>` control dimension (one element per attribute) and a control
cube of the same name; writing that cube sets attribute values. Both are derived from the
dimension, removed with it, and never stored separately. Aliases are unique per dimension and
resolve like names.

The control cube may have rules (and views). Its cells are text to them, as in TM1: an `S:`
statement gives an attribute of leaves and consolidations alike, and what it gives a numeric
attribute is read as a number (0 where it is none); `N:`, `C:` and unqualified statements give
none. A value a rule gives is the attribute's wherever it is read (REST `Attributes`, MDX, rules,
processes, formats, picklists), and an alias a rule gives is a name of its element. A cell a rule
gives cannot be written. The value written stays beneath the rule, and is what `STET` gives.

## Cubes and cells

* A cube has two or more distinct dimensions.
* Cells are double-precision numbers or strings. Empty cells (0 / `""`) are not stored. A
  cell is a string cell when its element of the **last** dimension is a string element, as in
  TM1 (a string element of another dimension is a leaf like any: its cells are numbers where the
  last dimension's element is numeric); string cells may be stored at consolidated coordinates.
* **Memory layout:** numeric and string cells live in separate maps, so a numeric cell
  costs only its key plus 8 bytes and never any string storage. Coordinates are bit-packed
  into a single 128-bit key whenever the dimensions' id spaces fit (e.g. 8 dimensions of
  up to ~32k elements, or 12 of ~500). Each dimension gets headroom bits and the store
  repacks transparently when a dimension outgrows them; very wide cubes fall back to
  variable-length keys automatically.
* **Consolidations** are computed on read from each coordinate's weighted leaf expansion.
  The engine picks the cheaper strategy per query: probing every leaf combination when that
  set is small, or one filtered scan over the stored cells when it is large. Results are
  cached per cube and invalidated by any cell write or model change.
  A child of weight 0 is no part of its parent, as in TM1: its cells add nothing, an error cell
  beneath it does not make the total an error cell, and spreading into the total (or clearing
  it) leaves them as they are. A leaf whose weights cancel over two paths (1 and -1) is part of
  the total: it adds nothing, but an error cell there makes the total one.

## Transactions

Every request that changes data is one transaction: validated completely, appended to the
transaction log, then applied. If validation fails nothing changes. Writers to different
cubes run in parallel, and readers never wait for writers to other cubes.
