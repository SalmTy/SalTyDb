# MDX

SalTyDB executes MDX through the TM1 REST actions `ExecuteMDX` (cellsets) and
`ExecuteMDXSetExpression` (member sets). Results match the reference server for everything covered by
the blackbox suite (see [tm1-compatibility.md](tm1-compatibility.md)).

```json
POST /api/v1/ExecuteMDX?$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Ordinal,Value)
{ "MDX": "SELECT {[Month].[Month].[Jan],[Month].[Month].[Q1]} ON 0, {[Region].[Region].[Total].Children} ON 1 FROM [Sales] WHERE ([Measure].[Measure].[Sales])" }
```

## Queries

```
[WITH MEMBER [Dim].[Hier].[Name] AS <expr> [, SOLVE_ORDER = n] [, FORMAT_STRING = '0.0']
      SET [Name] AS <set>]
SELECT [NON EMPTY] <set> ON COLUMNS | ROWS | PAGES | SECTIONS | CHAPTERS | AXIS(n) | n, ...
FROM [cube] | [database].[cube]
[WHERE <tuple>]
[CELL PROPERTIES <property>, ...]
```

* Axes must be numbered consecutively from 0. `SELECT FROM [cube]` (no axes) returns one cell.
* Cube dimensions not placed on an axis take their member from `WHERE`, or else the first
  element of the dimension's default hierarchy. They are reported on an extra last axis (the
  slicer), in cube dimension order.
* A hierarchy is in one place of a query: on two axes, on an axis and in `WHERE`, or twice in a
  tuple it is refused, as in TM1 ("Dimension inconsistency", "Duplicate dimension in tuple").
  The tuples of a set are all of the same hierarchies in the same order ("Tuple has incorrect
  dimensionality for its set").
* Two hierarchies of one dimension may be used together: on two axes, on an axis and in
  `WHERE`, in one tuple, or in a tuple inside a calculated member. The cell is then that of the
  leaves under both members, each with the product of its weights under them, worked out as a
  total of the cube is (its rules apply); a leaf that is not under a total of the other
  hierarchy gives an empty cell. A hierarchy the query does not name restricts nothing. The
  slicer axis lists every member of the `WHERE` tuple. Such queries are worked out cell by cell.
  Leaves count by their weights: a rule is worked out once, of the weighted totals, as at a
  consolidation with those weights (a ratio of two totals of `3a - b` is the ratio of the two). The
  one leaf two members share is read as itself where it counts once; where it counts by another
  weight it is a total of one leaf, but where one of the two members is that leaf: its cell is a
  leaf's then (`N:` rules, its text), of its numbers times the weight. Such a cell is not written
  to, and is shown by the rights of the leaf, or of the members that meet
  ([security](security.md#cell-security)).
* Comments: `-- ...`, `// ...`, `/* ... */`. Strings: `'...'` or `"..."` (double the quote to
  escape it). Bracketed names escape `]` as `]]`.
* Old-style quoted formulas (`AS '[M].[M].[A] * 2'`) are accepted when single-quoted.

### Strict names

By default (`Engine.MdxStrictNames`, see [configuration.md](configuration.md)) member and
level references must name the hierarchy: `[Region].[Region].[North]`, not `[Region].[North]`.
Hierarchy references may use the dimension alone (`TM1SubsetAll([Region])`). Disable strict
names to run MDX written for TM1's looser syntax. Control dimensions (`}ElementAttributes_X`
and other `}` dimensions) have a single hierarchy and are exempt, so the common
`[}ElementAttributes_X].([}ElementAttributes_X].[Attr])` idiom works.

### Attributes and other cubes

* `[Dim].[Attr]` and `[Dim].[Hier].[Attr]` (when no member has that name) are the attribute
  value of the hierarchy's current member, e.g. `Filter(set, [Entities].[Region] = 'EMEA')`.
  In a value context the attribute wins over a hierarchy of the same name.
* The current member of a hierarchy is the row's member of its dimension, whichever hierarchy
  of the dimension the row is of: over members of `[Entities].[By Size]`, `[Entities].[Region]`,
  `[Entities].[Entities].[Region]`, `[Entities].[By Size].[Region]`,
  `[Entities].CurrentMember.Properties('Region')` and `.CurrentMember.Name` all read the row's
  member, a leaf or a consolidation. This is so in queries, set expressions, dynamic subsets and
  processes alike; navigation (`.Parent`, `.Children`) starts from that member and stays in the
  hierarchy it is of. In a row with members of several hierarchies of the dimension (a tuple, or
  one `Filter` within another) the hierarchy that is named decides; where the row has no member
  of that one, the last of the others: in `([Entities].[Entities].[Total],
  [Entities].[By Size].[Small])`, `[Entities].[Entities].[Region]` reads `Total` and
  `[Entities].[By Size].[Region]` reads `Small`, though the cell is that of `Small` alone. With no
  member of the dimension in the row it is the default member of the hierarchy named; in a query
  of a cube with that dimension, the member the cell has. A member written out is always that member.
* `.Properties('Attr')` returns text; `.Properties('Attr', TYPED)` returns numbers for numeric
  attributes. `Properties('MEMBER_UNIQUE_NAME')` leaves out the hierarchy when it is named like
  the dimension (`[Version].[Actual]`), as TM1 does.
* `[cube].(member, ...)` reads a cell of any cube of the database. Dimensions the tuple
  leaves out take the current member of the same dimension in the query context, otherwise
  their default member (everybody's: a user from whom it is hidden is shown an empty cell): `[}ElementAttributes_Entities].([}ElementAttributes_Entities].[Region])`,
  `[Rates].([Version].[Version].[Actual], [Period].[Period].CurrentMember)`. Where the row has
  members of several hierarchies of a dimension the tuple leaves out, none is named and they
  meet, in queries, set expressions and dynamic subsets alike: the cell is that of the leaves
  under all of them, empty where there are none. (The default member, where it has every leaf,
  counts as no member when another comes after it.) A member the tuple names takes the place of the
  row's member of the same hierarchy and meets those of the others, in queries of that cube, of
  another and in set expressions alike: over a row `[Entities].[Entities].[North]`,
  `[Sales].([Entities].[By Size].[Small], ...)` is the cell of the leaves of `Small` under
  `North`. The rules of the cube that is read apply to the total, whichever node of a cluster
  holds the cube. (An attribute is its element's
  own: `[}ElementAttributes_Entities].([Entities].[By Size].[Small], ...)` reads that of `Small`
  over every row, in a query of the attribute cube too. Where no element is named and the row's
  members share several leaves, a numeric attribute is the sum over them, and empty to a user from
  whom one of them is hidden.) For the query's
  own cube the tuple may hold calculated members of the query (named, or as a current
  member): the cell is then the tuple's as it is without the cube's name, the member's
  formula worked out there. In another cube that has the member's dimension too, the formula
  is worked out in that cube (a difference of two versions looked up in a cube of rates is
  the difference of their rates), by solve order where the tuple holds several. A member
  whose cell leads back to itself (by its own name, through a lookup, or through another
  member) shows `#error (recursion)` in that cell, as in TM1; the rest of the query is
  answered, and arithmetic on such a cell gives an empty cell.
* Comparing a number with a string is false for every operator (a numeric cell `<> ''` is
  false), as in TM1.

### Level names and default members

`}HierarchyProperties` (`}Dimensions` x `}Hierarchies` x `}HierarchyProperties`, element
`hierarchy0` for the default hierarchy) names levels (`level000` ... `level020`, by depth from
the root) and sets the `defaultMember`. As on the reference server they take effect at the
hierarchy's next structure change, or when a process calls `RefreshMdxHierarchy('dim')`. Then
`[D].[H].[Month].Members`, `.Level.Name`, `DefaultMember` and the default context member of the
hierarchy follow them. Alternate hierarchies keep the default names.

### Unique names and members

* Member unique names are written as TM1 writes them: the element alone when it occurs once
  in its hierarchy (`[Region].[Region].[West]`), otherwise the caret path up to the first
  ancestor that tells this occurrence from the element's others (`[Region].[Region].
  [Other^North]` and `[Region].[Region].[Total^North]` for North under two parents). Full
  caret paths from the root are accepted on input too.
* Members are path-aware, as in TM1: an element with several parents is a separate member
  under each parent (different unique name, parent and weight). Under its first parent (the
  one it is first met under, walking the hierarchy depth first from its roots) it is the same
  member as the plain reference `[D].[H].[X]`, so `Except`, `Intersect` and drill targets
  match it. `Union`, `Except`, `Intersect` and `+` compare elements, whichever parent each
  occurrence is under, and keep the first occurrence met (the leaves of a second root
  intersected with all leaves are those leaves), as the reference server does; `Distinct`
  and a set written out keep every occurrence.
* A level's members are in the hierarchy's depth-first order: `PrevMember`, `NextMember`,
  `Lag`, `Lead`, ranges and `LastPeriods` follow it. `Lag` and `Lead` past either end of a
  level stop at its first or last member, as in TM1; `PrevMember` and `NextMember` there give
  no member, which drops out of sets, and a tuple read for its value with one is read as if it
  were left out.
* An axis whose set comes out empty because it met a member that is not there (the children or
  first child of a leaf, the parent of a root, an item past the end, and sets made from these
  such as `Head(Leaf.Children, 5)`) is one tuple of no members, as in TM1: its cells are read
  at the context there. A set that is empty otherwise (`{}`, `StrToSet("{}")`, a filter
  nothing passes, `Except` of a set from itself, descendants of a leaf) is no tuples and no
  cells. Its own `NON EMPTY` leaves it; `NON EMPTY` on
  the other axis drops what is empty, and when nothing is left the empty axis goes too. Unlike
  TM1, a calculated member with a value is kept under `NON EMPTY` there (TM1 drops it).
* `DrilldownMember` leaves a member alone that is already followed by one of its children
  (it is drilled down already), as TM1 does, so drilling the same member twice lists its
  children once.
* The default member of a hierarchy is its first root element (TM1). `.Members` walks the
  hierarchy depth-first and therefore lists such elements once per parent; `TM1SubsetAll`
  lists every element once, in index order.

### Calculated members and named sets

* Calculated members may be built on one another, and may read themselves at another member (a
  running total by `.PrevMember`), up to 4,096 members deep; a member that leads back to its own
  cell shows `#error (recursion)`. A named set that is defined by itself, directly or through
  other sets, is an error. Expressions nest up to 512 deep (`IIF` ladders, parentheses).
* A cell whose coordinates include calculated members is computed by the calculated member
  with the highest `SOLVE_ORDER` (others are visible inside its expression). Between equal
  solve orders (none given is 0), the member of the cube's earlier dimension computes the cell,
  as TM1 does, whichever is defined first and whichever axis either is on: with a
  `[Version].[Bud vs Act]` difference and a `[Measure].[Per Unit]` ratio, Version before
  Measure in the cube, the cell is the difference of the two ratios.
* `FORMAT_STRING` controls `FormattedValue` (`0.00` is the default): digits (`0`, and `#` where
  there is one), thousands (`#,##0`; a comma after the digits divides by a thousand), `%`,
  exponents (`0.00E+00`), text (`"units"`, `\x`, `$`), sections for numbers above zero, below and
  zero (`#,##0.00;(#,##0.00);-`), `General`, and dates and times (`yyyy-mm-dd hh:nn:ss`, of a
  number that counts days). An empty format is the default. A number is rounded as it is written
  in decimals, halves away from zero (1.005 is `1.01`). An error cell is `#N/A`.
* What goes wrong in a calculated cell is the cell's value: a text that ends with the error's
  number (`"NOPE" : object not found (rte 77)`). The other cells of the query are there. A
  function that does not exist, or text that does not parse, fails the query.
* Calculated members are `Type: "Formula"`, have no `Element`, `RuleDerived: true`, and are
  numbered after the hierarchy (`Ordinal` = 2 × cardinality + 1, + 1 per further member).
* `WITH SET` sets are evaluated once per query (the first time something refers to them; a
  set nothing refers to is not evaluated) and can be referenced by name. Every reference
  shares the one set: a calculated member that counts it, takes an item of it, or sums over
  it reads it where it is, at every cell. A set is
  evaluated where the slicer puts the query: `TopCount`, `Order` or `Filter` inside it rank by
  the cells at the `WHERE` members, as on TM1. (A set the slicer itself is taken from, as in
  `WHERE [slice].Item(0)`, is evaluated before that, at the default members.)
* A set written out inside a condition or a calculated member (`FILTER(s, {...}.Item(0).Item(0)
  = x.CurrentMember)`, `SUM({...}, m)`) is evaluated at every tuple or cell. When it is the
  same wherever it is evaluated, it is kept from its second evaluation on and read from
  there: a set made of members named outright, the query's sets, hierarchies and levels,
  through `Head`, `Tail`, `Subset`, `Union`, `Except`, `Intersect`, `Distinct`, `Crossjoin`,
  `Hierarchize`, `Descendants`, `Ancestors`, `DrilldownMember`, `TM1SubsetAll`,
  `TM1FilterByLevel`, `TM1FilterByPattern`, `TM1Sort`, `TM1SubsetToSet`, and `.Members`,
  `.Children`, `.Siblings`, `.Parent`, `.Item` and the like. A set that reads the current
  member or a cell (`.CurrentMember`, `Filter`, `Order`, `TopCount`, `NonEmpty`, `Generate`,
  any arithmetic or comparison) is evaluated every time. Sets are told apart by how they
  are written, so the same set written twice is kept once.
* A calculated member that evaluates to zero is an empty cell, like a stored zero.
* **Grids with calculated members are read in blocks** when the calculated members are on one
  axis and each is a formula over cells: numbers, `+ - * /`, comparisons, `AND` / `OR` /
  `NOT`, `IIF`, and members or tuples named in the query (other such calculated members of
  the same hierarchy included), each naming a member of the calculated member's own
  hierarchy. The cells of the grid and the cells the formulas read are then read together
  as slices, and a calculated cell is worked out from the values read. Any other calculated
  member is evaluated cell by cell, with the same results: functions of the current member
  (`CurrentMember`, `PrevMember`, `Parent`), sets and aggregates, strings, calculated
  members on two axes or in the slicer. The tuples of elements of such a grid are still
  read as a block, and the calculated cells read their values from it (unless an axis is
  `NON EMPTY`). On 2,000 rows by 20 consolidated columns, three calculated columns (a
  difference, a ratio, a condition) cost 4 ms more than the 28 ms of the grid without them;
  evaluated cell by cell they cost 3.9 s. One column on the previous member, or a sum over
  three members, costs 16 to 24 ms more than the grid.
* **Zero suppression of large crossjoins keeps working with calculated members**: the
  candidate tuples are found from the cells the formulas read, when a formula is empty
  wherever those cells are (a difference or a ratio is; `x + 1` or `IIF(a > b, 1, -1)` is
  not, and such a grid is read in full). `NON EMPTY` over 4M row tuples with one calculated
  column: 46 s before, 0.15 s now.

### Aggregate

`Aggregate(<set>)` is not the sum of the set's cells: it is the cell at a
total of the set's members, one the dimension does not hold, worked out the
way a consolidated cell is. Without rules the two are the same number. With
rules they are not, and the difference is what `Aggregate` is for:

* A rule that holds at every level applies at the total. A margin
  `['Margin %'] = ['Margin'] \ ['Sales'];` aggregated over three months is the
  margin of the three months' amounts; `Sum` over the same set adds the three
  percentages up.
* The cell is a consolidated one: `C:` and unqualified statements apply, `N:`
  ones do not, and with no statement (or `STET`, or `CONTINUE` to the end) it
  is the sum of the leaf cells under it, each worked out by its own rules. The
  leaves of the total are the leaves of its members; a member named twice
  counts once, a leaf under two members (a member and its parent in one set)
  counts twice.
* A statement whose area names elements of the aggregated dimension does not
  hold the total: it is none of them.
* Inside a statement, `['x']` and `DB(..., !Dimension, ...)` read cells at
  the same total, in the rules' own cube or another one, so the amounts a
  ratio divides are the aggregated ones.
* The total has no name. `!Dimension` is the empty text there, and everything
  asked about the element is asked about no element: `ELLEV` and `ELCOMPN` are
  0, `DIMIX` is 0, `ELISANC` is 0, `ELCOMP`, `ELPAR` and `ATTRS` are empty.

That last point is what makes some rules meaningless at an aggregate. A rule
that works by the level of the period

```
['Days Outstanding'] = C: IF(ELLEV('Period', !Period) = 2, <the year's last month>,
                          IF(ELLEV('Period', !Period) = 1, <the quarter's last month>,
                          IF(ELLEV('Period', !Period) = 0, <the ratio, with the two months before>, CONTINUE)));
```

sees level 0 at an aggregate of months or of quarters, takes the branch
written for a single month, and finds no months before it (the attribute of
no element is empty): the figure is the ratio of the aggregated amounts over
one period's worth of days. It is the reference server's figure too, and no
figure a report should show; a rule like this needs a real consolidation.

Several aggregates in one cell (a rollup on the rows crossing one on the
columns, or one in the slicer) are one cell at all their totals. A set of
tuples is aggregated when it is every combination of its members
(`{a, b} * {x, y}`). An aggregate of a single member is that member.

The set is summed instead, tuple by tuple, in the cases that are no total:
tuples that are not every combination of their members, a set with a
calculated member in it, an aggregate beside a calculated member that is no
aggregate, `Aggregate(<set>, <expression>)`, a set over a hierarchy outside
the cube. A user who may not read the cell of every member of the set is
shown no value; cells hidden elsewhere in the cube, under a total in the set
too, change nothing. (Members hidden from the user are in no set: the
aggregate is the cell at the total of the others.)

`NON EMPTY` keeps an aggregate by its cells, like any other member, and gives
the same rows and columns on every run.

### Axes

* `NON EMPTY` before an axis's set (`NON EMPTY {...}` or `NON EMPTY({...})`) leaves out the
  axis tuples whose cells are all empty across the tuples the other axes keep. It works on the
  axis as a whole, unlike the `NonEmpty` set function. On a grid much larger than the cube's
  cells the tuples are found from the cells that can be non-zero, not by reading the grid.
* `DIMENSION PROPERTIES` on an axis (or after `WHERE`) limits each member's `Attributes` to the
  listed attributes of its dimension (see [properties](#member-and-cell-properties)).
* The slicer axis lists the `WHERE` members in their order, then the default members of
  dimensions that are on no axis.
* Text compares by case and with its spaces (`=`, `<>`, `<`, `<=`, `>`, `>=`, the `WHEN`s of a
  `CASE` with an operand): `"north" = "North"` is false, and a capital letter comes before
  every small one. TM1 compares without regard to case; `Engine.MdxCaseSensitive: false` (see
  [configuration.md](configuration.md)) does the same, letters compared as upper case. `Order`
  sorts without regard to case with either setting, as in TM1, and names are found without it;
  `InStr` regards case. `+` joins two texts; a text with a number,
  or in any other arithmetic, gives an empty value.
* A number and a text are never equal and neither is above the other: `=`, `<>`, `<`, `<=`, `>` and
  `>=` between them are all false, and `CASE x WHEN y` takes a branch where `x = y`
  (`CASE "10" WHEN 10` does not match).
* A text is not a number, whatever is written in it. `Sum`, `Avg`, `Min`, `Max`, `Median`, `Stdev`,
  `Var` and their variants, and `Aggregate(set, expression)`, leave texts out: over texts alone they
  give an empty value. A minus sign before a text gives an empty value, as other arithmetic with one
  does, and so do `Abs`, `Int`, `Fix`, `Round`, `Sqr` and `Sgn` of one. `Val` and `CDbl` read the
  number written in a text. (`.Properties('Size')` of a numeric attribute is a text: write
  `.Properties('Size', TYPED)` or `[Dim].[Hier].[Size]` to calculate with it.)
* `TopCount`, `BottomCount`, `TopSum`, `TopPercent`, `BottomSum`, `BottomPercent`, `Rank` by a value and
  the `Drilldown...Top` and `...Bottom` functions put values in the order `Order` does: numbers by
  number, texts as texts without regard to case (`"9"` above `"10"`), texts before numbers where a set
  has both, an empty value among texts as an empty text. A text adds nothing to the total of `TopSum`
  and the like: over texts alone `TopSum` gives the whole set (a target above 0 is never reached) and
  `TopPercent` nothing.
* A count, a place, a distance or a total to reach is a number: a text there (`Head(set, "2")`,
  `TopCount(set, [Dim].[Hier].[a].Properties('Size'), ...)`) is an error of the query (`400`), as in TM1,
  in `TopCount`, `TopSum` and their like, `Head`, `Tail`, `Subset`, `Item`, `Lag`, `Lead`,
  `LastPeriods`, `ParallelPeriod`, `Descendants`, `Ancestor`, `IsGeneration`, `TM1FilterByLevel`,
  `TM1Member`, `Drilldown...Top` and `...Bottom`. In a calculated member it is the text of the cell, as
  other errors are, also for `Left`, `Right`, `Mid` and `InStr`; `Round` to a text gives an empty value.
  `NULL` is 0.
* `Order(..., ASC)` and `DESC` order within the hierarchy, as in TM1: a member stands by the
  values of its ancestors, whether or not the set has them, ancestors first (`DESC`: the whole
  the other way round); of a tuple, every member but the last keeps its hierarchy's order. Ties
  stay in the hierarchy's order. A set with a calculated member stays as it is. `BASC` and
  `BDESC` order by the values alone.
* `TopCount(set, n)` without a value keeps the first `n` tuples as they come, and
  `BottomCount(set, n)` the last `n`, the last first, as in TM1.
* An element whose own name holds a caret is named as it is (`[x^y]`); otherwise a caret gives
  the path from a parent (`[Total^North]`).
* `Order` with `ASC`/`DESC` is hierarchical (members stay under their nearest ancestor in the
  set, siblings are sorted); `BASC`/`BDESC` sort flat.

### Member and cell properties

**Member attributes on the axes.** In a cellset every member carries an `Attributes` object.
Without `DIMENSION PROPERTIES` it holds every attribute of the member's dimension. With the
clause it holds exactly the attributes the clause lists for that dimension, `null` where the
element has no value:

```
SELECT {[Period].[Period].[Jan]} DIMENSION PROPERTIES MEMBER_NAME ON 0,
       {[Entities].[Entities].Members} DIMENSION PROPERTIES [Entities].[Entities].[Region], MEMBER_NAME ON 1
FROM [Sales]
```

Here the row members carry `"Attributes": {"Region": ...}` and the column members `{}`. The
intrinsic properties (`MEMBER_NAME`, `MEMBER_UNIQUE_NAME`, `MEMBER_CAPTION`, `LEVEL_NUMBER`, ...)
may be listed too; they select no attribute, since a member always carries its `Name`,
`UniqueName`, `Ordinal` and so on. A client that wants small responses for large axes lists
`MEMBER_NAME` alone. The slicer's members follow the clause after `WHERE`.

**Properties in expressions.** `member.Properties('name')` reads an attribute or an intrinsic
property, so both can filter and sort sets:

```
Filter([Entities].[Entities].Members, [Entities].[Entities].CurrentMember.Properties('Region') = 'EMEA')
Order(set, [Entities].[Entities].CurrentMember.Properties('Order', TYPED), BASC)
```

* Without `TYPED` the result is text: a string or alias attribute as it is, a numeric attribute
  with six decimals (`3.000000`), nothing (`''`) where the element has no value or the name is
  unknown. With `TYPED` a numeric attribute is a number, or empty. The second argument is the word
  `TYPED` (in any case, without quotes) or left out: anything else is a syntax error, as in TM1.
* An intrinsic property is read under its name also where the dimension has an attribute of the same
  name, in `.Properties` and as `[Dim].[Hier].[MEMBER_NAME]` (which needs the attribute: without one it
  names no member). The other way round, an attribute called `NAME`, `KEY`, `UNIQUE_NAME`,
  `MEMBER_KEY` or, unless there is an attribute `Caption`, `MEMBER_CAPTION` is read in place of the
  property. The attribute's own value is in the attribute cube:
  `[}ElementAttributes_Dim].([}ElementAttributes_Dim].[MEMBER_NAME])`.
* The intrinsic properties are text with or without `TYPED`:

| Property | Value |
| --- | --- |
| `MEMBER_NAME` | The element's name (a calculated member's name) |
| `MEMBER_UNIQUE_NAME` | With strict names: `[Dim].[Hier].[...]`, with the member named as on the axes (see Unique names). Without: TM1's text, `[Dim].[Member]`, with ancestors in front (`[Dim].[Parent^Member]`) only as far as needed to tell an element's occurrences apart. `.UniqueName`, `MemberToStr`, `TupleToStr` and `SetToStr` follow the same rule, so a comparison such as `CurrentMember.Properties("MEMBER_UNIQUE_NAME") = "[Period].[Jan]"` written for TM1 holds with `MdxStrictNames: false`. |
| `MEMBER_CAPTION` | The `Caption` attribute if set, else the name |
| `LEVEL_NUMBER`, `PARENT_LEVEL` | Depth from the root (root = 0) of the member / of its parent |
| `LEVEL_UNIQUE_NAME` | `[Dim].[level001]`, with the level's own name if `}HierarchyProperties` names it |
| `PARENT_UNIQUE_NAME` | The parent's unique name, `''` for a root |
| `CHILDREN_CARDINALITY` | Number of children |
| `PARENT_COUNT` | `1` |
| `MEMBER_TYPE` | `1` for an element, `4` for a calculated member |
| `MEMBER_ORDINAL`, `ELEMENT_INDEX` | The element's index in the hierarchy, from 1 |
| `ELEMENT_TYPE` | `1` numeric, `2` string, `3` consolidated |
| `ELEMENT_LEVEL` | The level counted from the leaves (leaf = 0) |
| `HIERARCHY_UNIQUE_NAME`, `DIMENSION_UNIQUE_NAME` | `[Dim]` (`[Dim].[Hier]` for an alternate hierarchy) |
| `MEMBER_KEY`, `KEY` | `''` |
| `NAME`, `UNIQUE_NAME` | As `MEMBER_NAME` and `MEMBER_UNIQUE_NAME` |

**Cell properties.** A cell has `Ordinal`, `Status`, `Value`, `FormatString`, `FormattedValue`,
`Updateable`, `RuleDerived`, `Annotated`, `Consolidated`, `NullIntersected`, `Language`,
`HasPicklist`, `PicklistValues` and `HasDrillthrough`. A request picks among them with
`$expand=Cells($select=...)`. When it selects none, a cell shows `Ordinal`, `Value` and
`FormattedValue`, unless the query has a `CELL PROPERTIES` clause: then the cellset's cells show
what the clause names, for this and every later read of the cellset.

| `CELL PROPERTIES` | Cell property |
| --- | --- |
| `VALUE` | `Value` |
| `FORMATTED_VALUE` | `FormattedValue` |
| `FORMAT_STRING` | `FormatString` |
| `CELL_ORDINAL` | `Ordinal` (without it cells are identified by `@odata.id`) |
| `UPDATEABLE` | `Updateable` |
| `LANGUAGE` | `Language` |
| `BACK_COLOR`, `FORE_COLOR`, `FONT_NAME`, `FONT_SIZE`, `FONT_FLAGS`, `FORMAT`, `ACTION_TYPE`, `CELL_EVALUATION_LIST`, `NON_EMPTY_BEHAVIOR`, `SOLVE_ORDER` | Accepted; cells have no such property |

Any other name is a syntax error. A calculated member's `FORMAT_STRING` (in `WITH MEMBER`)
sets the format of the cells it calculates.

### Security and performance

* **Security:** every set an operator produces is filtered for the executing user's
  visibility before any other operator sees it, so counts, heads and filters never see hidden
  members. A user sees the elements `}ElementSecurity_<dim>` lets them read, and the cells cube,
  element and cell security let them read (see [security.md](security.md)).
  An element the user may not read is no member where a query names it or reaches it
  (`[Region].[South]`, `.Parent`, `.NextMember`, `StrToMember`): a set is without it, a tuple
  read for its value is an empty cell, a slicer at it is an error, and a dimension the query
  leaves out stands at the first of its members the user may read (the slicer axis names it).
  In a formula or a condition `DefaultMember`, `CurrentMember` where the query has no member of
  the dimension, and a dimension `[cube].(tuple)` leaves out, are everybody's default member, or
  none where that is hidden from the user.
  A dimension the user may not read fails the query where it is named (`400`, code 65), and
  every query of a cube that has it, named or not.
* **One value for everybody:** a cell of the cube shows every user the value it shows the
  administrator, or none ([security](security.md#one-value-for-everybody)). The formula of a
  calculated member that reads a hidden cell, or asks something of a hidden member (`IS`,
  `IsAncestor`, `IsLeaf`, ...) or for the name, level or weight of a hidden parent
  (`PARENT_UNIQUE_NAME`, `PARENT_LEVEL`, `MEMBER_WEIGHT`), gives nothing, also where a function
  over a set reads it (`Sum(<set>, ...)`, `Count(Filter(<set>, ...))`). A formula can differ
  between users for one reason alone: a *set* holds the members the user may see, however it is
  made (named one by one, functions, named sets, subsets), and `Sum`, `Aggregate`, `Count`, `Avg`
  and the like are worked out over those. (So `Levels.Count` and `CHILDREN_CARDINALITY` count what
  the user may see, and a unique name names no hidden parent.) The conditions and orders that make
  an axis or a set of the query (`Filter`, `TopCount`, ...) take a hidden cell as empty. A formula
  that reads such a set of the query (`Count([Big])` over `WITH SET [Big] AS Filter(...)`) gives
  nothing where a hidden cell was met in making it: it would count the user's own rows. A dynamic
  subset is as such a set is: made once for a query, of the cells of the query's cube, and nothing
  to a formula where a hidden cell was met in making it. `Count(<set>)` of a set that no hidden
  cell made reads no cell and counts. A cube an expression names (`[cube].(tuple)`, `LookupCube`)
  is read with the same rights as the cube of a query: without `READ` on it and on each of its
  dimensions the query fails (`400`, code 65, `ObjectSecurityNoReadRights`), and a formula that
  reads a cell that cell security hides there gives nothing, by the query's own cube's name as
  well.
* **Short-circuiting:** operators that need only a prefix pass that limit down. For example,
  `Head(Filter(set, condition), 5)` stops evaluating `condition` after five matching members
  (counted after security filtering). `Subset` and literal sets behave the same way.
* Cell values are cached per query, so calculated members referenced many times are computed
  once.
* **Cell properties on demand:** whether a rule gives a cell (`RuleDerived`, `Updateable`) and
  the cell's picklist (`HasPicklist`, `PicklistValues`) are worked out with the query only
  when the request shows them (`$expand=Cells($select=...)`, or `CELL PROPERTIES`): a rule set
  asked about every cell of a grid is work a request for values never reads. A later request
  that selects them for the cellset (or filters or orders its cells by them) has them worked
  out then, each of the two once, with the rules as they are at that time. A query of another
  database's cube (`FROM [database].[cube]`) works them out with its cells.
* **Cell security** costs a query nothing where the user's groups are given `READ` or more
  wherever they are given anything: no cell is then asked about. A cellset is
  marked by the rights read in one pass over the security cube (kept for the next requests
  while the security cube does not change, by group: see [security](security.md#object-security)),
  not cell by cell.

## Functions

| Kind | Functions |
| --- | --- |
| Members | `.Parent`, `.Children`, `.FirstChild`, `.LastChild`, `.Siblings`, `.FirstSibling`, `.LastSibling`, `.NextMember`, `.PrevMember`, `.Lag(n)`, `.Lead(n)`, `.Ancestors` (the ancestors, the nearest first, each the first parent of the one before), `.Level`, `.Hierarchy`, `.Dimension`, `CurrentMember`, `DefaultMember`, `Ancestor`, `StrToMember` |
| Hierarchies and levels | `.Members`, `.AllMembers`, `.Levels(n)`, `.Levels.Count`, `[D].[H].[levelNNN]` or the level's `}HierarchyProperties` name (by depth, root = `level000`; as on the reference server, `.Levels('name')` gives level 0), `level.Members`, `level.Name`, `level.Ordinal` |
| Sets | `{...}`, `m1:m2`, `+` (union), `-` (except), `*` (crossjoin), `Union`, `Except`, `Intersect`, `Distinct`, `CrossJoin`, `NonEmptyCrossJoin`, `NonEmpty`, `Filter`, `Order` (`ASC`, `DESC`, `BASC`, `BDESC`), `TopCount`, `BottomCount`, `Head`, `Tail`, `Subset`, `Hierarchize` (`POST`), `Descendants` (distance or level, flags `SELF`, `AFTER`, `BEFORE`, `BEFORE_AND_AFTER`, `SELF_AND_AFTER`, `SELF_AND_BEFORE`, `SELF_BEFORE_AFTER`, `LEAVES`), `Ancestors`, `DrilldownMember` (`RECURSIVE`), `DrilldownMemberTop`, `DrilldownMemberBottom`, `DrilldownLevelTop`, `DrilldownLevelBottom`, `ToggleDrillState`, `Generate`, `StrToSet`, `StrToTuple`, `LookupCube(cube, "tuple")` |
| Consolidations made in a query | A calculated member that aggregates a set: `WITH MEMBER [D].[D].[Mine] AS Aggregate(TM1SubsetToSet([D].[D], "Mine"))` (see [`Aggregate`](#aggregate): the cube's rules apply to it as to a consolidation) |
| Cell formats | A cell's `FormatString` is its members' `Format` attribute: the first member that has one, the column axis's first, then the rows', then the slicer's (a type prefix such as `b:` is dropped), as on the reference server; a calculated member's `FORMAT_STRING` comes first |
| TM1 sets | `TM1SubsetAll`, `TM1SubsetToSet` (session, private and public subsets, see [rest-api.md](rest-api.md#subsets)), `TM1FilterByLevel` (TM1 levels, 0 = leaf), `TM1FilterByPattern` (`*`, `?`, optional attribute), `TM1Sort`, `TM1SortByIndex`, `TM1DrilldownMember`, `TM1Member(member or tuple, index)` (the member at an index, from 0; past the end: none). An axis written `TM1IGNORE_BADTUPLES {...} ON n` (after `NON EMPTY`, if any) leaves out the tuples that name members that do not exist, where the query would otherwise fail |
| More sets | `DrillupMember`, `DrilldownLevel` (the deepest level present by default), `DrillupLevel` (removes the deepest level by default), `StripCalculatedMembers`, `LastPeriods`, `ParallelPeriod`, `PeriodsToDate`, `OpeningPeriod`, `ClosingPeriod`, `Cousin`, `Ascendants`, `Extract`, `NameToSet`, `TopSum`, `TopPercent`, `BottomSum`, `BottomPercent` (items in value order until the running total reaches the target, the one crossing it included), `Exists` and `Unorder` (Microsoft MDX; the reference server lacks them), `AddCalculatedMembers` (after the last of the members with one parent, the query's calculated members under it) |
| Statistics | `Median`, `Stdev` (`Stddev`), `StdevP` (`StddevP`), `Var`, `VarP` (`VarianceP`), `Covariance` (population), `CovarianceN` (sample), `Correlation` (an empty value counts as 0, as in TM1), `DistinctCount` (distinct tuples) |
| Values | arithmetic, comparisons, `AND`/`OR`/`XOR`/`NOT`, `IS NULL`, `IS EMPTY`, `CASE` and `IIF` (both may also return sets, e.g. `GENERATE(set, CASE WHEN ... THEN {...} ELSE {...} END)`; the reference server answers 501 for that), `CoalesceEmpty`, `IsEmpty`, `Sum`, `Aggregate`, `Avg`, `Min`, `Max`, `Count` (`EXCLUDEEMPTY`), `Rank`, `UserName`, `IS` (members, levels, hierarchies), `IsLeaf`, `IsAncestor`, `IsSibling`, `IsGeneration` (0 = leaves), `.Name`, `.UniqueName`, `.Caption`, `.Member_Weight`, `.Properties('attr')`, `.Value`, `.Count`, `.Item(n)` |
| Strings and numbers | `Len`, `UCase`, `LCase`, `Left`, `Right`, `Mid`, `InStr`, `Trim`, `LTrim`, `RTrim`, `CStr`, `CDbl`, `Val`, `StrToValue`, `Abs`, `Int`, `Fix`, `Round`, `Sqr`, `Sgn`, `MemberToStr`, `TupleToStr`, `SetToStr`. (`Abs`, `Int`, `Fix`, `Round`, `Sqr` and `Sgn` go beyond the reference server, whose MDX answers a syntax error for each; an empty value stays empty.) |
| SalTyDB extensions | `LinkMember(member, hierarchy)` (the same element in another hierarchy, e.g. `LinkMember([Depot].[Depot].CurrentMember, [Depot].[By Size]).Parent`), `Format(value, 'format')` (a number as text, in the formats of `FORMAT_STRING`), `ESCAPEMDXSTRINGLITERAL(s)` (doubles quotes), `ESCAPEMDXLITERAL(s)` (doubles `]`), e.g. `StrToMember('[D].[D].[' + ESCAPEMDXLITERAL(name) + ']')` |

Empty numeric cells are null: `NON EMPTY`, `NonEmpty` and `IsEmpty` treat them (and empty
strings) as empty. A cell counts by its value, stored or calculated: `NON EMPTY` keeps a tuple for a
number or a string a rule gives as for a stored one (TM1 keeps a rule's cell only where it is fed; see
[tm1-compatibility.md](tm1-compatibility.md#zero-suppression)).
Error cells (an infinite or NaN rule result) show as null too. Arithmetic treats null as 0, except that `null + null` stays null; division
by zero gives null.

## Cross-database queries

`FROM [database].[cube]` queries a cube in another database hosted by the same server
(see [multi-tenancy.md](multi-tenancy.md)). The cellset is stored in the database that ran
the query; `tm1.UpdateCells` on it writes back to the database that owns the cube. Naming
the current database (`FROM [Self].[cube]`) is the same as `FROM [cube]`.

The query runs as the user of the caller's name in the other database, with the rights that
user has there. A database with security accepts callers of another database only when its
`Security.TrustUsersOf` lists that database (see [configuration.md](configuration.md)); a
caller it does not accept gets the "no read rights" error.

### Cells of another database inside an expression

`[database].[cube].(member, ...)` reads one cell of a cube in another database of the server,
anywhere a value is allowed: in a calculated member, a filter, a sort key.

```
WITH MEMBER [Measure].[Measure].[Value] AS
     [Measure].[Measure].[Units] * [Finance].[Rates].([Kind].[Kind].[rate])
SELECT {[Measure].[Measure].[Units], [Measure].[Measure].[Value]} ON 0,
       {[Period].[Period].Members} ON 1
FROM [Sales]
```

* The tuple is resolved in the other database: its dimensions, hierarchies, members, subsets.
* A dimension the tuple leaves out takes the query's current member of the dimension of the
  same name, when the other database's dimension has a member of that name in a hierarchy of the
  same name. Otherwise it takes its default member there (the cell is empty where that is hidden
  from the user there). Above, each period's rate is read at
  the same period of `Finance`'s `Period` dimension.
* Where the query's current member is an element hidden from the user in the other database, the
  dimension has no member there: the cell is empty, unless the tuple names a member of the
  dimension, and conditions within the tuple read nothing of it. (With
  `Security.HideUnknownMembers` a name that is no element there is answered the same way, in
  dimensions with element security there and in `}Clients`.)
* `CurrentMember` and the other functions inside the tuple work on the other database's
  hierarchies, starting from those current members.
* Naming the query's own database is the same as `[cube].(...)`.
* An unknown database answers `404`; an unknown cube or member is an MDX error (`400`).
* Not available inside a set expression run without a cube (`ExecuteMDXSetExpression`), nor in
  a query a cluster hands to another node.

The caller's rights in the other database apply, as described next. A formula that reads a
cell that cell security there hides gives nothing, and an expression within the tuple that names
another cube of that database is refused where the user may not read it, as in a query run there.

### Rights

The query and the write-back run as the caller's user in the target database, with that
database's groups and security cubes:
* a user missing from the target's `}Clients`, or disabled there, gets `400`, code `65`, as for a
  cube without `READ`;
* cube, element and cell security of the target apply to the cellset, and `tm1.UpdateCells`
  needs `WRITE` there (code `144` otherwise);
* a database without security (`Mode: None`) cannot query one with security; a target without
  security is open to every caller;
* OAuth token groups of the caller's database do not carry over; only the target's
  `}ClientGroups` memberships count.

## Cellsets

See [rest-api.md](rest-api.md#mdx-and-cellsets) for the REST resources. A cellset is a
snapshot taken when the query runs: later data changes, including `tm1.UpdateCells` on the
cellset itself, update the cube but not values the cellset already holds (TM1 behavior).
Cellsets are kept for `Server.CellsetRetentionSeconds` or until deleted.

Responses with more than 100,000 cells are streamed: `ExecuteMDX` and view `tm1.Execute` expanding
`Cells`, `GET Cellsets('id')?$expand=Cells` and `GET Cellsets('id')/Cells`. In each,
the cells are written to the response one by one as it is sent (chunked transfer encoding), so
the server never holds the whole JSON body. `$select`, `$top` and `$skip` on the cells apply;
a `$filter`, `$orderby` or `$count` on the cells uses the regular, buffered response.

## Errors

MDX errors return `400` with TM1 error code `501`, e.g. `"Nope" : member not found (rte 81)`.
`ExecuteMDXSetExpression` is lenient, as in TM1: unknown members are skipped.
