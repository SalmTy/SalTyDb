# Feeder-less rule calculation: research and guidance

Research note (November 2026). It covers how other engines and published techniques compute sparse
rule (formula) results without hand-written feeders, and what SalTyDB should change. Product
details come from public documentation and practitioner write-ups, which are cited. Where a
statement comes from general knowledge of a product and not from a cited page, it is marked
*(background)*.

## 1. Summary

* **The field has converged on the same idea SalTyDB uses.** Each expression has a *default*
  (fill) value, normally empty or zero, and operators propagate it: `*` and `/` give the
  intersection of their operands' populated spaces, and `+` gives the union. Engines that do this
  are SSAS Multidimensional 2008+ ("block" or "subspace" computation), Jedox's Data-Driven Engine,
  Anaplan Polaris ("One-to-One" calculations), Pigment, Essbase's bottom-up and hybrid calculation,
  and Infor d/EPM's triejoin engine. Jedox and Infor document their feeder equivalents (markers and
  accelerators) as legacy and say rules often run *faster* without them. That is good evidence
  that feeder-less can match feeders.
* **The engines that win evaluate in streams over sorted data, not one cell at a time.** Jedox's
  Data-Driven Engine streams results sorted by coordinates through source, arithmetic and
  aggregation processors. Infor's engine runs a leapfrog triejoin that sweeps the sparse indexes
  of all referenced cubes at once. Polaris drives each formula from the populated cells of its
  sparse input. SalTyDB today *derives* a candidate set (a hash set of boxed keys), then evaluates
  each candidate through the cell-at-a-time interpreter (`read()` for each key, point lookups for
  each operand). The analysis is sound, but the execution model and the set representation are
  where most of the remaining gap to a fed TM1 lies.
* **Where TM1 wins today** is mostly not the algebra. It is *when* the work is done. TM1 pays for
  feeders at write time and at startup, incrementally and monotonically, so a query only reads
  flags. SalTyDB re-derives supports at query time, and every data change invalidates the derived
  sets (`NZ_CACHE` is keyed by data stamp) and the per-cube `StoreIndex` (rebuilt in O(cube) on
  the next constrained query). For write-heavy planning on 10s of GB this is the largest risk.
  The fix is to maintain derived supports incrementally. In effect these are "compiled feeders":
  derived automatically, kept insert-only like TM1's, and compacted in the background.
* **The hardest cases** are:
  * computed element references (`DB(..., ATTRS(...))`, `DIMNM(DIMIX(...)-1)`), which are
    unbounded today;
  * long recursive time chains (balances), which hit the limits of 8 fixpoint rounds and 200 nested
    evaluations;
  * constants and assumptions that are broadcast across the cube;
  * cross-cube chains deeper than 16;
  * allocations that are truly dense in one dimension.

  Section 6 gives a concrete strategy for each. Two of them let SalTyDB *beat* a fed TM1:
  closed-form consolidation of statements that are linear or depend only on dimensions, and scan
  evaluation of time recursion.

## 2. Current design: what the code does, and gaps found

Read from `docs/rules.md`, `docs/design/calculation-engine.md` and
`crates/saltydb-core/src/rules/`.

* `support()` maps each leaf statement to a `Support`: `Empty | All | Stored | Gen(Vec<Gen>) |
  Inter(Vec<Support>) | Pred{positions, expr}`, where `Gen = Same(subst) | Other{cube, args} |
  Bounded(..)`.
* `nonzero_keys()` materializes a `FxHashSet<Key>` per (cube, region). It is memoized in
  `NZ_CACHE`, keyed by the rules-structure generation and the data stamp. Self-reference uses a
  naive fixpoint: re-entry returns the current approximation, the computation reruns until the
  set *size* stops changing, and after `MAX_FIXPOINT_ROUNDS = 8` the set is treated as unbounded.
  Depth above 16 is also unbounded.
* Unbounded statements are enumerated densely when they hold at most `DENSE_LIMIT = 20M` cells.
  Above that, the query fails with "cannot be consolidated".
* `read_many()` evaluates every key of the derived set by `read()`, which matches statements,
  walks the tree and does a point lookup for each operand, and adds the result into the slice.

Gaps, in order of impact:

| # | Gap | Where | Effect |
|---|---|---|---|
| G1 | Derived sets and `StoreIndex` are invalidated by **any** write to the cube or its `DB` sources | `dependency_stamp`, `store_index` keyed by `read_version` | After each write, the next query re-derives supports. `StoreIndex` rebuilds postings for **every stored cell × every dimension** (about 4·D bytes per cell plus keys), which cannot be done at 10⁹ cells |
| G2 | Supports are materialized as `FxHashSet<Box<[ElementId]>>` | `support_keys`, `expand`, `fill` | About 50–80 bytes per candidate plus hashing. `fill()` takes a cross product with free dimensions, so `DB('Rates', !Region, 'Rate')` alone becomes \|Region\| × every other free dimension |
| G3 | One interpreted `read()` for each candidate, one point lookup for each operand | `read_many` | Bloom filter and binary search for each operand cell. No reuse of the sorted order |
| G4 | Computed `DB` arguments become `DbArg::Any`, which leaves that position unconstrained, and the source keys cannot be mapped back | `support()` for `CExpr::Db` | Time offsets, attribute lookups (currency, mapping) and string-built names lose all correlation and can end up dense |
| G5 | Naive fixpoint with a limit of 8 rounds, compared by size only | `nonzero_keys` | A balance roll-forward over 24+ periods does not converge, so it falls back to dense or fails |
| G6 | Recursive evaluation depth limit of 200 | `DepthGuard` | Opening = previous closing over more than about 100 periods hits the limit while *evaluating*, even when the support is known |
| G7 | Missing zero-propagation rules | `support()`, `condition()` | Division is treated as `support(a)`, but because x/0 = 0 here, it is an intersection. `MIN`/`MAX`/`MOD`/`SQRT`/`^`, comparisons used as values, `~`, `%` (or), `>=`, `<`, string conditions and numeric expressions that depend only on dimensions are all `All` |
| G8 | `Inter` materializes the *single* most selective bounded part (ranked by region size, not data) and filters only by predicates | `support_keys` | A superset, often a much larger one than the real intersection |
| G9 | Feeder hints can produce **wrong** totals if the feeders are wrong | `feeder_gens` | Same risk SSAS saw with NON_EMPTY_BEHAVIOR (see 3.5). Should be visible and opt-in |

## 3. Commercial engines

### 3.1 IBM Planning Analytics / TM1 (the baseline)

*(background, plus the cited pages)*

* **`SKIPCHECK`** turns on the sparse consolidation algorithm, which skips empty leaves. Without
  it, consolidations visit every leaf and feeders are ignored. With it, a rule-calculated leaf is
  included in a consolidation only if it is *fed*.
  ([SKIPCHECK](https://edu.cubewise.com/tm1-function-for-rules-skipcheck/),
  [IBM: Design feeders](https://community.ibm.com/community/user/businessanalytics/blogs/charlie-le/2017/09/05/design-feeders-to-maximize-performance-for-your-tm1-model))
* **Feeders** run when a source cell becomes non-zero (and at load). They set a *fed flag* on the
  target cells. Flags are monotone: they are cleared only by a restart or `CubeProcessFeeders`.
  Fed flags take memory even for cells that evaluate to zero, so overfeeding costs both memory and
  consolidation time.
  ([Cubewise: overfeeding](https://code.cubewise.com/blog/how-to-find-out-where-you-overfeed-and-fix-it))
* **Conditional feeders** (`IF` or `DB` inside the feeder) feed less. They are evaluated when the
  feed happens and are not re-evaluated when the condition changes later, so they go stale. IBM
  recommends avoiding them.
  ([Cubewise: conditional feeders](https://code.cubewise.com/blog/mastering-conditional-feeders-in-tm1/),
  [IBM support](https://www.ibm.com/support/pages/node/6194685))
* **Persistent feeders** save the flags to disk to speed up startup. Because flags only grow,
  overfeeding accumulates. **MTFeeders** (v11) computes feeders on several threads. It does not
  support conditional feeders whose condition reads a fed value.
  ([IBM community thread](https://community.ibm.com/community/user/discussion/conditional-feeders-planning-analytics))
* **What "correctly fed" costs.** Query cost is O(stored + fed cells in the region) with no
  derivation at all. The derivation cost moves to writes (feeding is O(fan-out) per write that
  turns a cell non-zero) and to startup (all feeders). An *unfed* rule cell reads as 0 in
  consolidations. That is wrong, but TM1 users rely on it for assumptions they never want summed.

**Mechanisms to carry over:** monotone, insert-only fed sets maintained at write time, with
periodic rebuild. Compare against "fed cells" and "memory used for feeders" (from `}StatsByCube`)
when benchmarking.

### 3.2 Jedox (Palo): markers, then automatic engines

* **Four engines** compete for each query's calculation plan, and the fastest estimate wins
  ([Rule Engines in Jedox](https://knowledgebase.jedox.com/jedox/in-memory-db/rule-engines.htm)):
  * the Structure-Driven Engine evaluates cell by cell, about 10–100 µs per cell, and is the
    fallback;
  * the Static Marker-Driven Engine is legacy and caches marked source coordinates at startup;
  * the Dynamic Marker-Driven Engine keeps a *Marker Index* of slices to skip, updated
    incrementally on every cell change;
  * the **Data-Driven Engine** turns the plan into source, arithmetic, transformation and
    aggregation processors that **stream results sorted by coordinates**. It requires shared
    dimensions to appear *in the same order* in every cube. It falls back when unsupported
    functions meet more than 10,000 parameter combinations (the product of the sizes of
    unrestricted dimensions).
* **Markers** (`[['Quantity']]`, `PALO.MARKER(...)`) are TM1 feeders written inline. They are
  correct only if the rule is 0 whenever all marked arguments are 0
  ([Markers](https://knowledgebase.jedox.com/jedox/in-memory-db/markers.htm)). From 25.x the docs
  say markers are seldom needed: the engine "often ignores them".
* **Planner:** null arises from empty cells, from `*` or `/` with a null operand, and from false
  comparisons. A constant `IF` condition prunes to one branch. Aggregating many constant rule cells
  is folded into a single multiplication. Plans stop at 64 nodes for recursive or chained rules
  ([Data-Driven Engine](https://knowledgebase.jedox.com/jedox/in-memory-db/rule-engine-data-driven.htm)).

**Mechanisms to carry over:**
* processors over sorted streams (co-iteration);
* constant folding of aggregates (closed-form consolidation, section 6.5);
* a Marker Index maintained incrementally (auto-feeders, section 6.6);
* explicit cost-based engine choice with a cell-by-cell fallback;
* the same-dimension-order requirement, which says to reorder or hash when cubes differ.

### 3.3 Infor d/EPM (formerly MIS Alea): accelerators, pre-fetching, triejoin

* **Accelerators** were TM1-style flags set at load and on write. The rule writer was responsible
  for them, and incomplete accelerators gave wrong results. Infor now advises creating them only
  for backward compatibility. Its newer pre-fetching engine does not need them, and it notes that
  performance *without* accelerators can be better.
  ([Accelerators](https://docs.infor.com/bi/11.0.x/en-us/bioplusolh/lsm1431935973426.html),
  [Rules, accelerators, and calculation](https://docs.infor.com/depm/2022.x/en-us/depmolh/olap_rules_engine/yqa1510174478019.html))
* **Leapfrog triejoin engine** (on by default; `RulesTriejoinUsage`): it evaluates rules without
  going cell by cell, by sweeping the compressed sparse index structures of all referenced cubes at
  the same time.
  ([Leapfrog triejoin Rules Engine](https://docs.infor.com/depm/2023.x/en-us/depmolh/olap_rules_engine/wup1611754323589.html))

**Mechanism to carry over:** a planning OLAP vendor shipping worst-case optimal join co-iteration
(section 4.2) as its default rule engine. This is the most direct precedent for co-iterating
SalTyDB's sorted runs.

### 3.4 Oracle Essbase

* **BSO dense/sparse.** Each populated combination of sparse members gets a dense block. Formulas
  on dense members run inside existing blocks, so sparsity comes from the block index. Formulas
  that assign to sparse members create new blocks only under `SET CREATEBLOCKONEQ` (non-constant
  assignment) or `SET CREATENONMISSINGBLK`. The second one computes *potential* blocks in memory,
  keeps only those with data, and turns Intelligent Calculation off.
  ([CREATEBLOCKONEQ](https://docs.oracle.com/en/database/other-databases/essbase/21/esscq/set-createblockoneq.html),
  [CREATENONMISSINGBLK](https://docs.oracle.com/en/database/other-databases/essbase/21/esscq/set-createnonmissingblk.html))
* **Bottom-up vs top-down.** Bottom-up first determines which blocks need calculating from known
  dependencies, so `A = B + C` is calculated only where B or C exists. Formulas with
  cross-dimensional references (`A = B->D + C->D`) are compiled *top-down*: every potential block
  is examined.
  ([Bottom-Up and Top-Down Calculation](https://docs.oracle.com/en/database/other-databases/essbase/21/essdm/bottom-and-top-calculation.html))
  This is exactly SalTyDB's `Gen::Same` with a substitution. Essbase gives up there, and SalTyDB
  does not.
* **Intelligent Calculation.** Dirty-block flags mean only changed blocks and their dependent
  parents are recalculated. Formulas that cross blocks limit it.
  ([About Intelligent Calculation](https://docs.oracle.com/en/database/other-databases/essbase/21/essdm/intelligent-calculation.html),
  [Limitations](https://docs.oracle.com/en/database/other-databases/essbase/21/essdm/limitations-intelligent-calculation.html))
* **Hybrid mode** (default in 21c/19c) calculates dynamic sparse members at query time, ordered by
  solve order (stored 0, sparse 10, dense accounts 30, time 40, ...). Bottom-up query processing
  identifies the required intersections, so query time scales with the input data.
  ([Hybrid mode](https://docs.oracle.com/en/database/other-databases/essbase/21/essdm/hybrid-mode-fast-analytic-processing.html),
  [Solve order](https://docs.oracle.com/en/database/other-databases/essbase/21/ugess/solve-order-hybrid-mode.html))
  ASO evaluates MDX member formulas at query time over its sorted, compressed store.

**Mechanisms to carry over:**
* dirty-region tracking for incremental recalculation;
* a "potential blocks" warning threshold, like `DENSE_LIMIT` (Essbase logs a warning above 20M
  potential blocks);
* a dense inner block for co-populated dimensions (the period tail in SalTyDB's plan) as the unit
  of vectorized evaluation.

### 3.5 SSAS Multidimensional: block (subspace) computation in detail

SSAS MD is the most thoroughly engineered public example of feeder-less sparse calculation over a
cube with a rule language (the MDX script), so it is described at length.

**Architecture** *(background)*. The *storage engine* returns non-empty fact data for a
*subcube*, which is a granularity (a set of attributes) plus slices, sparsely and quickly. The
*formula engine* evaluates calculated members and `SCOPE` assignments of the MDX script. It caches
results in the calculation cache (block mode) or the flat cache (cell by cell).
([Expert Cube Development: MDX calculation performance](https://www.oreilly.com/library/view/expert-cube-development/9781849689908/ch08s05.html))

**2005: cell by cell.** For each cell of the query space (the cross join of the axes) the formula
engine evaluates the expression recursively. Sparsity could be used only through the
**`NON_EMPTY_BEHAVIOR`** (NEB) property: "this calculation is empty wherever measure X is empty".
NON EMPTY and evaluation then iterate X's storage-engine data instead of the full cross join
([Mosha Pasumansky, Budget Variance: evaluation modes and NON_EMPTY_BEHAVIOR](https://ssas-info.com/analysis-services-articles/50-mdx/429-budget-variance-a-study-of-mdx-optimizations-evaluation-modes-and-nonemptybehavior)).
NEB is a hand-written feeder with the same failure mode: if it is wrong, rows vanish
([Chris Webb: The dangers of NON_EMPTY_BEHAVIOR](https://blog.crossjoin.co.uk/2013/03/11/the-dangers-of-non_empty_behavior/)).

**2008+: block / subspace computation.** The key concepts, from Microsoft's
[MDX performance improvements in SSAS 2008](https://learn.microsoft.com/en-us/previous-versions/sql/sql-server-2008-r2/bb934106(v=sql.105)),
the [SSAS 2008 R2 Performance Guide](https://ssas-info.com/65-papers/papers/3084-analysis-services-2008-r2-performance-guide)
(sections "Subspace computation", "Expression sparsity", "Default values"), and background:

1. **Space and arbitrary shapes.** An expression is evaluated over a *space*. A space that cannot
   be written as a cross join of sets is an *arbitrary shape* (for example
   `{(Drink,USA),(Food,Canada)}`). Plans prefer cross-join-shaped (box) subspaces.
2. **Default value and expression sparsity.** Every expression has a *default value*, the value
   it takes over most of the space, usually null. A *sparse* expression has few cells that differ
   from its default. The engine computes the non-default space from its operands:
   * `a * b` is null where either operand is null (intersection);
   * `a + b` is null only where both are (union);
   * a constant, `a + 1`, or an `IIF` that returns 0 where it could return null is **dense**.

   Practitioners' rule "return NULL, not 0, from IIF branches" comes from this.
3. **Bulk evaluation.** A sparse expression is computed by iterating the non-empty storage-engine
   cells of its sparse operands and evaluating in bulk over that subspace, filling the rest with the
   default. A dense one is computed over the whole subspace.
4. **Varying attributes.** A sub-expression is evaluated once per distinct combination of the
   attributes it actually depends on, then broadcast. `Customer.CurrentMember.Properties("x")` is
   evaluated per customer, not per (customer × product) cell. This is SalTyDB's `Pred` evaluated
   over the combinations of the positions it reads.
5. **Static vs dynamic expressions.** Expressions that are invariant over the space (constants,
   `.Count`) are computed once.
6. **What forces cell-by-cell:**
   * functions not on the optimized list;
   * **dynamic member references**: `(IIF(e, m1, m2), Sales)` blocks bulk mode, while
     `IIF(e, (m1,Sales), (m2,Sales))` does not;
   * dynamic dimensionality;
   * named sets inside `Sum`/`Aggregate`;
   * forward references between script statements;
   * cell security.

   Structural navigation functions (`PrevMember`, `Lag`, `ParallelPeriod`, `Parent`, `Ancestor`,
   ...) *are* optimized. They are known element maps.
7. **Time recursion is the weak spot.** When `PrevMember`-style shifts produce overlapping
   subspaces, or a calculation recurses sideways at the same granularity, the engine cannot rule
   out infinite recursion. It falls back to cell-by-cell, and that decision propagates to parent
   calculations, so sparsity is lost.
   ([Jeffrey Wang, MDX/DAX blog, April 2011](https://mdxdax.blogspot.com/2011/04))
   Precise ("exact") subspaces were found to hurt more often than help, because arbitrary shapes
   cache poorly (private setting `SpaceDecomposition`).
8. **NEB deprecated.** Once the engine inferred emptiness itself, NEB became mostly useless and
   dangerous. Microsoft deprecated it ("setting it incorrectly increases the chances of returning
   invalid results").
   ([Deprecated SSAS functionality](https://technet.microsoft.com/library/ms143346(v=sql.110)),
   [Chris Webb on constants and NEB](https://blog.crossjoin.co.uk/2018/09/13/performance-problems-with-mdx-calculated-measures-that-return-constants-in-analysis-services-multidimensional/))

**Lessons for SalTyDB:**
* (a) The `Support` algebra is SSAS's default-value algebra. Keep it, but make the *execution*
  bulk, not cell-by-cell.
* (b) The main thing that blocks bulk evaluation is a dynamic member reference. SSAS's answer was
  a vocabulary of structural functions with known element maps, which is G4 and section 6.3.
* (c) SSAS never solved recursive time shifts. SalTyDB can, using chain closure and scan
  evaluation (section 6.4).
* (d) Prefer box-shaped subspaces for caching and planning.
* (e) User sparsity hints that can be wrong give wrong answers. SalTyDB's feeder hints share this
  risk (G9).

### 3.6 Anaplan (Hyperblock, Polaris)

* **Classic Hyperblock** is dense: memory and calculation scale with the full cell count of each
  line item.
* **Polaris** is "natively sparse": only non-default cells (blank, false, zero) are stored and
  calculated
  ([Polaris overview](https://help.anaplan.com/8b466778-42b2-4e35-b318-e5e4128b63b7)).
  Each formula is classified by **calculation complexity**:
  * **One-to-One**: driven from populated source cells. `Units × Price` touches only populated
    Units.
  * **One-to-Many(x)**: each source cell fans out to x targets, for example spreading quarter to
    month.
  * **All Cells**: for example `Units + 1`, or constants. Every target cell is computed.

  Anaplan's guidance: avoid All Cells and high fan-out in large line items, use `IF` guards only
  where the engine cannot infer sparsity, and `ROUND` final values so floating-point residues
  become true zeros.
  ([Polaris calculation complexity](https://support.anaplan.com/eccb1b4a-e2a1-499e-b189-52d81b8a35f5),
  [Formula guards](https://community.anaplan.com/discussion/160808/anaplan-polaris-applying-formula-guards-to-optimize-calculations))
  Blueprint Insights shows populated cells and calculation effort for each line item.

**Mechanisms to carry over:**
* a per-statement classification (one-to-one / fan-out(x) / dense), shown to users through
  `CheckRules` or a statistics endpoint;
* the `ROUND`-to-zero trick, which means values within ε of 0 should count as zero when supports
  are materialized.

### 3.7 Pigment

Pigment's sparse engine leaves blanks unfilled ([How Pigment handles blank
cells](https://kb.pigment.com/docs/how-pigment-handles-blank-cells)):
* with the same dimensions, blank + number gives the number (union), and blank × or / number gives
  blank (intersection);
* when the inputs' dimensions differ, blanks in the input with the extra dimension stay blank;
* `IF(c, TRUE)` stays sparse, but `IF(c, TRUE, FALSE)` and `ISNOTBLANK` densify.

Recalculation is scoped to the parts of the model a change affects
([Leverage sparsity](https://kb.pigment.com/docs/leverage-sparsity-for-optimal-performance)).

**Mechanism to carry over:** Pigment distinguishes *blank* from *0*. SalTyDB's cubes cannot (a
stored 0 is a removal), so the algebra has to work with "zero" as the fill value. That is fine,
but `IF(c, x, 0)` must be treated as sparse, and SalTyDB already does that.

### 3.8 Others (brief)

* **Workday Adaptive Planning, Elastic Hypercube.** Public material says only that it identifies
  empty cells where calculation is not needed, and calculates model elements in parallel with
  elastic compute
  ([Workday press release](https://newsroom.workday.com/2023-07-11-Workday-Introduces-the-Next-Generation-Elastic-Hypercube-Technology-for-Workday-Adaptive-Planning)).
  No published mechanism.
* **Board (HBMP).** A bitwise, compressed in-memory store. No published rule-sparsity mechanism
  ([Board engine technology](https://help.board.com/Engine_Technology.htm)).
* **SAP BPC embedded / HANA planning engine.** FOX formulas and disaggregation are pushed down to
  HANA where possible, with fallback to ABAP for unsupported constructs
  ([SAP blog: FOX on HANA](https://blogs.sap.com/2018/07/06/bpc-planning-for-s4hana-fox-formulas-part-2/)).
  Calculations run over the *records present* in the planning buffer. This is SQL-style sparsity:
  a join over existing rows, which makes it inherently feeder-less.
* **Planful, Vena, Kaufman.** No public engine internals were found. Vena and Planful users
  generally model through spreadsheet-style or Essbase-like calculation scripts.
* **Cubewise** builds TM1 tooling (feeder and overfeed analysis, Pulse/Arc), not an engine. Its
  overfeed diagnostics are a useful *reference* for measuring TM1 feeder quality in benchmarks.

## 4. Database and academic techniques

### 4.1 Sparse tensor algebra compilers: TACO, merge lattices, fill values, Finch

* **TACO** ([Kjolstad et al., OOPSLA 2017](https://commit.csail.mit.edu/papers/2017/kjolstad-oopsla17-tensor-compiler.pdf))
  compiles an index expression into one pass over the *sparse iteration space*. **Merge lattices**
  describe how to co-iterate the operands:
  * `*` iterates the *intersection* (advance whichever operand is behind);
  * `+` iterates the *union* (emit at the smaller coordinate, with sub-cases where only one
    operand is present).

  This is exactly `Support::Inter` and `Gen` union, but executed as a merge over sorted coordinate
  streams instead of being materialized.
* **Arbitrary fill values and user functions.** [Henry et al., "Compilation of Sparse Array
  Programming Models", OOPSLA 2021](https://commit.csail.mit.edu/papers/2021/oopsla2021-array-programming.pdf)
  derives iteration spaces for *any* function from algebraic properties annotated on it
  (annihilator, identity) and how they interact with each operand's fill value. For example, the
  fill of `f(a, b)` is `f(fill_a, fill_b)`. If that equals the result's fill wherever one operand
  is at its fill, the function annihilates, and the space is an intersection. This is the
  principled generalization of SalTyDB's ad-hoc `support()` cases (section 6.1).
* **Finch** ([Ahrens et al., Looplets, CGO 2023](https://arxiv.org/abs/2209.05250);
  [Finch, 2024](https://arxiv.org/abs/2404.16730)) supports structured sparsity: runs, bands,
  constant blocks. It supports control flow (`if`) inside co-iteration and arbitrary background
  values. Run-length looplets matter for planning data, where a value often repeats across a
  dense tail (a constant rate across 12 months).
* **Vectorized co-iteration.** Intersection co-iteration can be SIMD-vectorized with a predicated
  fast path ([Splyce, arXiv 2609.19410](https://arxiv.org/pdf/2609.19410)).
* **Join planning for sparse programs.** [Galley (Deeds et al., 2024)](https://arxiv.org/abs/2408.14706)
  treats sparse tensor programs as queries: it reorders loops, picks which intermediates to
  materialize and estimates sparsity with a cost model. This applies to choosing the most selective
  generator inside an `Inter`, which SalTyDB currently ranks by region size only.

### 4.2 Worst-case optimal joins and factorized databases

* **Leapfrog triejoin** ([Veldhuizen, ICDT 2014](https://arxiv.org/abs/1210.0481)) intersects k
  sorted iterators one variable at a time with `seek(lower_bound)`. It is worst-case optimal
  ([Ngo et al., PODS 2012](https://arxiv.org/abs/1203.1952)). Infor ships it as its rule engine
  (3.3). For SalTyDB:
  * an `Inter` of several bounded parts is a multiway join on the cube's coordinates;
  * leapfrogging the sorted runs of each part, using the forward-only seekable cursors that region
    scans already have, gives the *true* intersection without materializing any part (fixes G8).
* **Factorized representations** ([Olteanu & Schleich, SIGMOD Record 2016](https://sigmodrecord.org/publications/sigmodRecord/1606/pdfs/04_principles_Olteanu.pdf))
  keep a relation as a product of smaller relations instead of a flat list.
  * A support such as `{source keys} × {every leaf of free dimensions}` (G2) should stay
    factorized as (relation over mapped positions) × (box over free positions), and only be
    expanded when iterated, if at all.
  * **FAQ / aggregates over factorized joins** ([Abo Khamis, Ngo, Rudra, PODS 2016](https://arxiv.org/abs/1504.04044)):
    sums distribute over products, so Σ_{d} a(x)·b(x,d) = a(x)·Σ_d b(x,d). This is the basis for
    closed-form consolidation of rules (section 6.5).

### 4.3 Datalog: semi-naive evaluation and magic sets

* Supports are a positive (monotone), recursive Datalog program over key relations:
  * union of statements is rule disjunction;
  * `Inter` is a join;
  * `Gen::Same(subst)` is projection plus selection;
  * `DB` is a join through an argument map;
  * `Pred` is a filter on a dimension-only relation.

  A least fixpoint therefore exists and is reached by **semi-naive evaluation**: each round joins
  only the *new* tuples (Δ) from the previous round, so the total work is proportional to the
  output, not rounds × output. See [Abiteboul, Hull, Vianu, *Foundations of Databases*, ch. 13](http://webdam.inria.fr/Alice/)
  and [Bancilhon & Ramakrishnan 1986](https://doi.org/10.1145/16894.16859). SalTyDB's naive loop
  recomputes everything each round and stops at 8 rounds (G5).
* **Magic sets** ([Bancilhon et al., PODS 1986](https://doi.org/10.1145/6012.15399)) rewrite a
  recursive program so it computes only the facts relevant to a query's bindings. SalTyDB already
  restricts by `region`. Magic sets formalize pushing the region *through* recursion and `DB`
  edges: the consolidation's box becomes a seed relation, propagated backwards to each source
  cube's needed region.

### 4.4 Incremental view maintenance: DBSP, differential dataflow, DRed

* **DBSP** ([Budiu et al., VLDB 2023](https://www.vldb.org/pvldb/vol16/p1601-budiu.pdf)) turns
  any query, recursive ones included, into an incremental one over Z-sets, which are weighted
  multisets.
  * Linear operators (sums, projections) are incremental for free.
  * Joins need the "Δa ⋈ b + a ⋈ Δb + Δa ⋈ Δb" form.
  * Recursion uses nested time.
* **Differential dataflow** ([McSherry et al., CIDR 2013](https://www.cidrdb.org/cidr2013/Papers/CIDR13_Paper111.pdf))
  does the same with partially ordered timestamps and arrangements (shared, indexed,
  multi-versioned collections), which is close to SalTyDB's runs.
* **DRed / counting** ([Gupta, Mumick, Subrahmanian, SIGMOD 1993](https://doi.org/10.1145/170035.170066))
  maintains recursive views under deletes.

  For SalTyDB, *over-approximate* supports are allowed (a stale key costs one evaluation that
  returns 0). So deletions can be ignored, as TM1 does, and the derived support maintained
  insert-only, with periodic compaction. That is far simpler than exact maintenance (section 6.6).

### 4.5 Provenance semirings and zero-propagation as abstract interpretation

* **Provenance semirings** ([Green, Karvounarakis, Tannen, PODS 2007](https://web.cs.ucdavis.edu/~green/papers/pods07.pdf))
  annotate tuples with elements of a commutative semiring (K, ⊕, ⊗, 0, 1). The **Boolean
  semiring** ({⊥,⊤}, ∨, ∧) answers "can this be non-zero?", so the `Support` computation is
  Boolean provenance. The [SDQL / semi-ring dictionaries](https://doi.org/10.1145/3563291) line of
  work runs the same programs over different semirings.
* **Abstract interpretation** ([Cousot & Cousot, POPL 1977](https://doi.org/10.1145/512950.512973)).
  Zero-ness analysis is an abstract domain. A richer domain gives tighter supports:
  * **sign**: {0, +, −, ≥0, ≤0, ≠0, ⊤};
  * **finiteness**: whether a value can be ±∞ or NaN.

  With signs:
  * `MIN(a, b)` with a, b ≥ 0 is an intersection;
  * `MAX(a, 0)` is ⊆ supp(a);
  * `a - b` with a = b structurally is empty;
  * `x > k` for k ≥ 0 implies x ≠ 0.

  Signs come from the *data*: per-run min/max statistics, which zone maps already plan to keep.

### 4.6 Spreadsheet engines

Excel builds a dependency tree and a *calculation chain*, marks changed precedents' dependents
*dirty*, and reorders the chain as it discovers dependencies during recalculation. Since 2007 it
runs independent parts of the chain on several threads
([Excel Recalculation](https://learn.microsoft.com/en-us/previous-versions/office/developer/office-2007/bb687891(v=office.12)),
[Multithreaded recalculation](https://learn.microsoft.com/en-us/office/client-developer/excel/multithreaded-recalculation-in-excel)).
Spreadsheets are dense, cell-addressed graphs. The transferable parts are *dirty marking through a
static dependency graph* and *discovering the order lazily*, not the sparsity handling. Excel's
graph is per cell. SalTyDB's must be per statement × region, which is what keeps it small.

### 4.7 Array databases

* **TileDB** ([Papadopoulos et al., VLDB 2016](https://www.vldb.org/pvldb/vol10/p349-papadopoulos.pdf))
  stores sparse arrays as immutable, sorted, compressed *fragments* with minimum bounding
  rectangles, merged by consolidation. This matches SalTyDB's runs plus zone maps.
* **SciDB** ([Brown, SIGMOD 2010](https://doi.org/10.1145/1807167.1807271)) chunks arrays with
  overlap and runs operators chunk by chunk.

The transferable part is to execute rules **per tile**: a chunk of the key space, with its
operands' run blocks co-iterated. Tile results can be cached and invalidated per tile.

### 4.8 GraphBLAS masks

GraphBLAS operations take a **mask**, structural or valued, possibly complemented, that limits
which output entries are computed: `C<M> = A*B` computes only where M is set
([GraphBLAS spec](https://graphblas.org/), [SuiteSparse:GraphBLAS](https://github.com/DrTimothyAldenDavis/GraphBLAS)).
For SalTyDB:
* the consolidation's box together with the output-relevant leaf map (`sums.covers`) is a mask that
  should be pushed *into* support generation, not checked afterwards;
* `IF(pred, x, 0)` is a valued mask on x;
* `IF(pred, 0, x)` is a complemented mask.

### 4.9 Lazy vs eager calculated members

| Approach | Example | Cost profile |
|---|---|---|
| Eager, materialized | Essbase BSO calculation scripts, TM1 TI-written values | Reads are cheap. Writes need recalculation, and storage grows |
| Lazy, on demand per cell | MDX calculated members in cell-by-cell mode, Jedox SDE, TM1 rules | Cheap writes. Reads are slow without sparsity knowledge |
| Lazy, bulk by subspace, cached | SSAS block mode, Jedox DDE, Polaris, Essbase hybrid | Reads close to eager when the cache is warm |

SalTyDB is in the third group (slices plus the slice cache). The remaining work is the *bulk*
part (section 6.4) and *invalidation granularity* (section 6.6).

## 5. Synthesis

| Concern | Converged practice | SalTyDB today | Direction |
|---|---|---|---|
| Sparsity inference | Fill-value or default-value algebra over operators | Yes (`Support`) | Generalize with annihilator properties and signs (6.1) |
| Element shifts and mappings | Known structural functions (SSAS `PrevMember`, `Lag`) | `DbArg::Any` | Element maps (6.3) |
| Recursion | Mostly unsolved (SSAS falls back to cell-by-cell, Jedox caps at 64 nodes) | Naive fixpoint, 8 rounds | Semi-naive, chain closure, scans (6.4) |
| Execution | Streaming co-iteration over sorted data (Jedox, Infor, TACO) | Materialize, then `read()` for each cell | Statement kernels over sorted cursors (6.4) |
| Aggregation of rules | Constant folding (Jedox) | Sum leaf by leaf | Closed form and factorization (6.5) |
| Incremental | Dirty blocks (Essbase), Marker Index (Jedox), fed flags (TM1), scoped recalculation (Pigment) | Invalidate on any write, except own-cube offset rules | Incremental derived supports and tile caches (6.6) |
| Hints | Deprecated (NEB, accelerators) or rarely needed (markers) | Feeder hints for unknown sparsity | Keep as a fallback, but report and verify (6.7) |

## 6. Implementation guidance for SalTyDB (prioritized)

The ordering is by (impact on fed-TM1 parity) ÷ (effort). Each item says *what*, *how* and
*how to test*.

### 6.1 P0: tighten the zero-propagation algebra (small, local to `support()` and `condition()`)

Define the analysis once, generically: for an n-ary operator f, `supp(f(x₁..xₙ))` is

* the **intersection** of the operands in A, if f(…, 0ᵢ, …) = 0 for every i in a set A
  (annihilating positions);
* the **union** of all operands, if f(0, …, 0) = 0 (zero-preserving);
* **All** otherwise.

Take care with finiteness: 0·∞ = NaN. Values produced by `LN`/`LOG`/`EXP`/`^` can be infinite.
Treat their results as "may be ±∞", and do not let them annihilate. In practice, keep the
intersection rule for `*` and document that stored ±∞ or NaN are not supported.

Concrete table, verified against `eval()` and `scalar.rs` semantics:

| Expression | Today | Should be | Why |
|---|---|---|---|
| `a / b`, `a \ b` | supp(a) | **supp(a) ∩ supp(b)** | x/0 = 0 in SalTyDB (`eval`: `if d == 0.0 {0.0}`) |
| `a ^ k`, constant k > 0 | All | supp(a) | 0^k = 0 |
| `a ^ b` | All | All (0^0 = 1) | |
| `MOD(a, b)` | All | supp(a) ∩ supp(b) | `MOD(x, 0) = 0` in `scalar.rs` |
| `SQRT(a)` | All | supp(a) | sqrt(max(0, x)). It is also 0 for a < 0, so with sign info it is ⊆ {a > 0} |
| `MIN(a, b)`, `MAX(a, b)` | All | supp(a) ∪ supp(b) | f(0, 0) = 0 |
| `MAX(a, 0)`, `MIN(a, 0)` | All | supp(a) | |
| `MIN(a, b)` with a, b ≥ 0 (sign domain) | All | supp(a) ∩ supp(b) | |
| `LN`, `LOG`, `EXP`, `a + k` (k ≠ 0) | All | All | Not zero-preserving |
| Comparison used as a value, e.g. `['x'] > 0` | All | condition(e) | The value is 1 or 0 |
| `~c` used as a condition | All | Push the negation inward: `~(x = 0)` becomes `x <> 0`. A predicate that depends only on dimensions is negated inside `Pred` | |
| `c1 % c2` (or) | All | cond(c1) ∪ cond(c2) | |
| `x >= k` (k > 0), `x < k` (k ≤ 0), `x <= k` (k < 0), `x <> k`... | All | supp(x) whenever the test is false at x = 0 | General rule: if `test(0)` is false, cond ⊆ supp(x) |
| `IF(c, x, y)` | (cond(c) ∩ sx) ∪ sy | (cond(c) ∩ sx) ∪ (**cond(¬c)** ∩ sy) | For example `IF(['Units'] = 0, 0, y)` gives supp(Units) ∩ sy |
| Numeric expression that depends only on dimensions, used as a value (`ATTRN(...)`, `IF(ELLEV(...)=0, 1, 0)`) | All | `Pred{positions, e}` | Same machinery as conditions, so it is "dense only in the dimensions it reads" |
| String condition `s @= 'lit'` with a non-empty literal, s a string cell | All | stored strings at s | An empty string never equals a non-empty literal. Needs a string-store generator |
| `NUMBR(s)`, `LONG(s)`, `SCAN(..., s)` over string cells | All | stored strings at s | All are 0 on the empty string |
| `CONTINUE` | Empty | (unchanged) | Correct |

Also apply the test `IF(cond, …)` with a condition that is the **constant** result of a
dimension-only predicate over the whole area: prune it to one branch at compile time, as Jedox
does.

**Test:** a property test that generates random expressions over random sparse cubes and checks
that `supp` is a superset of the true non-zeros, comparing derived supports against dense
evaluation. That is the soundness oracle for every later change.

### 6.2 P0: stop materializing supports into hash sets, and replace `StoreIndex`

**Problem:** G1 and G2. At 10 GB, `StoreIndex` (postings for every stored cell × every dimension,
rebuilt per data version) and `FxHashSet<Box<[ElementId]>>` candidate sets are the first things
to fail.

**Change:**

1. **Supports become lazy sorted key streams** (iterators that support `seek`), not sets.
   * `Stored` is a region scan over the runs. The skip-scan and forward-only cursors already
     exist.
   * `Gen::Same(subst)` is the source region's stream with constants written into `subst`
     positions. **Substituting constants preserves lexicographic order**: two keys that differ
     only at non-substituted positions keep their relative order. So the stream stays sorted if
     the substituted positions are projected out and then re-filled from the target region. When a
     target position takes *several* elements (`expand`), emit the products in order. The
     substituted position is fixed in the source, so the expansion is a nested loop in key order.
   * Union of generators is a k-way merge with adjacent duplicate removal (TACO's union lattice).
   * `Inter` is a leapfrog intersection of the parts' streams (true intersection, fixes G8).
     A `Pred` is a filter applied per distinct value of its positions, memoized.
2. **Factorized form for free positions.** A support is represented as
   `(stream over bound positions) × (box over free positions)`. `fill()` disappears: the box
   is iterated only when the support has to be enumerated. When it only *filters* another stream
   (in an `Inter`), the box is a range test.
3. **Remove `StoreIndex`.** Most-selective-position postings are replaced by the run skip-scan
   over the box, plus the planned lazily built bitmaps for selective non-leading dimensions (from
   the calculation-engine plan, Slices step 2). The bitmaps are built per run, are immutable, and
   are shared across versions, so a write never invalidates them. Only the mutable buffer is
   scanned directly.
4. **Dedupe across statements** only where statement areas overlap, which is known statically
   from the areas. Disjoint areas can be concatenated in key order with no deduplication.

**Test:**
* the soundness property test above;
* memory per candidate, with a target of no per-candidate allocation;
* `large_cube` with `Units*Price` rules at 10⁸ cells, warm and cold, after 1 write.

### 6.3 P1: element maps for computed references (fixes G4)

**Problem:** these rule shapes are among the most common in finance models:
* `DB('PL', !Version, ATTRS('Period', !Period, 'Prior'), 'Closing')`;
* `DIMNM('Period', DIMIX('Period', !Period) - 1)`;
* `DB('FX', ATTRS('Entity', !Entity, 'Currency'), !Period, 'Rate')`;
* `!Year | '-' | !Month`.

All of them become `DbArg::Any`. The source position becomes unconstrained and the correlation
with the target is lost.

**Change:** add `DbArg::Map { from: Vec<usize>, table: Arc<ElementMap> }`.

* At compile time, an argument that depends only on dimensions (`dim_only`) and reads the
  positions `from` is evaluated for every element combination of `from`, up to `PRED_LIMIT`. The
  result is a table from element to the target cube's element (or none). It is rebuilt when the
  structure stamp or the attributes change, which `rules_structure` already tracks. One position
  is by far the most common case: a `Vec<Option<ElementId>>` indexed by the element.
* **Support:** the source region at that argument is the image of the target region under the
  map. Source keys are mapped back through the **inverse** map, which is one-to-many: several
  entities share a currency.
* **Order:** if the map is monotone in element ordinal, such as prior period under hierarchy-order
  ordinals, the mapped stream stays sorted and co-iteration still works. Otherwise use sort-based
  reordering per chunk, or a hash probe when the source is small (FX rates).
* **Execution:** the same table replaces evaluating the string expression and doing a name lookup
  per cell. Today every evaluation of `ATTRS(...)` and `lookup()` builds strings.
* Apply the same treatment to `Cell` references whose element is computed through
  `DB(own cube)`. TM1 has no computed elements inside `[...]`, so `DB` on its own cube is the
  idiom.

**Test:** FX conversion (Entity → Currency attribute), prior-period and balance rules, and a
lookup cube (a mapping table from cost centre to department). The derived support should equal the
true support, with no `Any` arguments.

### 6.4 P1: recursion and execution

#### 6.4.1 Semi-naive fixpoints and chain closure (fixes G5)

* Replace the naive loop with **semi-naive** evaluation. Each round re-derives only from Δ (the keys
  added in the previous round). With lazy streams, Δ is a small sorted run that is merged into the
  accumulating set. Compare sets by content (or Δ empty), not by size. Raise the round limit to
  the length of the longest chain in the map involved (for example, the number of periods), and
  bound it by work, not by rounds.
* **Recognize the roll-forward pattern statically.** Consider a strongly connected component of
  statements whose only self-dependency goes through an element map m on one position t, where m
  is acyclic (prior period). Example:

  ```
  Closing = Opening + Movement
  Opening = DB(…, prior(!Period), 'Closing')
  ```

  Its least fixpoint is the **forward closure** along m: for every key of the non-recursive base
  support (Movement, stored Opening), add that key's successors along m⁻¹ (all later periods).
  Compute it in one sorted pass. Group by all positions except t, then for each group emit
  t ≥ the group's minimum base t (in chain order). This is O(output), and it matches what a TM1
  modeller writes by hand (`['Closing'] => DB(…, next period, 'Opening')`).

#### 6.4.2 Scan evaluation of recursive values (fixes G6)

Once the support is known, *evaluating* `Closing[t]` should not recurse `t` levels deep:

* Order the candidate keys of the SCC by (other positions, t in map order). Co-populated dimensions
  are planned to be innermost, so this is close to the natural key order when t is the last
  position.
* Evaluate t in ascending map order within each group, memoizing `Closing[t-1]` in a per-group
  register. This turns 2·T nested evaluations into T sequential steps. It is a prefix scan. For
  the pure additive case (`Closing = prior Closing + Movement`) it is literally `cumsum`.
* Fall back to the recursive evaluator only for SCCs that do not fit the pattern. Keep the 200
  limit there.

SSAS falls back to cell-by-cell exactly here (3.5, item 7). Doing this well beats both SSAS and
TM1. TM1 evaluates the chain recursively per cell, with stack-depth issues on long chains
*(background)*.

#### 6.4.3 Statement kernels: vectorized co-iteration (fixes G3)

Compile each leaf statement into a **kernel** over a *chunk* of sorted candidate keys (about
1–4K keys, aligned with run blocks):

1. **Operands.** Each `Cell(subst)` operand is gathered as a value column by a forward-only cursor
   over the source runs, plus the mutable buffer and transaction overlay. Probe keys are sorted
   because substitution preserves order (6.2). This replaces a Bloom check and binary search per
   operand per cell with one merge pass. `DB` operands with `Dim` or monotone `Map` arguments are
   the same. Non-monotone maps or reordered dimensions sort the probe keys per chunk. Small cubes
   (rates, mappings) get a dense array or hash lookup.
2. **Rule operands.** An operand that itself has rules is computed by *its* kernel over the probe
   keys, memoized per query in a chunk-keyed cache. That gives a DAG of kernels per chunk, like
   Jedox's processor graph and SSAS calc nodes.
3. **Arithmetic** runs on columns (`f64` slices) and auto-vectorizes. `IF` with a data condition
   computes both branches only where needed: compute the mask, then evaluate each branch on its
   compacted selection. `Pred` conditions are looked up per distinct element tuple and memoized.
4. **First-match semantics.** A candidate key may belong to an earlier statement's area. Statement
   areas are boxes, so precompute, per statement, the boxes that earlier statements shadow. Route
   keys to the first matching statement's kernel, and route `CONTINUE` results to the next one.
   This replaces the per-key `statement_matches` loop.
5. **Accumulate** straight into the slice (`sums.add`) from the kernel's output column.
6. **Parallelism.** Split the outer box along run-block boundaries into about 8 × threads chunks,
   with thread-local accumulators. This is already planned for stored-cell slices. Kernels make
   rule slices fit the same plan. `rayon`'s work stealing handles skew.

**Test:**
* compare cells evaluated per second against today's `read()` path on `Units*Price` and on
  three-level rule chains (target: 10–50× better);
* profile with `profile_query.rs`.

### 6.5 P1: closed-form and factorized consolidation of rules (where SalTyDB can beat TM1)

TM1 consolidates rule leaves by summing them one by one over fed cells. Many statements allow
**algebraic** consolidation instead. All of it is exact up to floating-point association, and
none of it needs a candidate set:

* **Statements that depend only on dimensions** (`ATTRN(...)`, `IF(ELLEV(...)...)`, constants
  such as `['Inflation'] = N: 0.03`). The value depends only on the positions P. The weighted
  consolidation over a box is

  ```
  Σ_{x ∈ box} w(x) f(x_P) = [Π_{q ∉ P} W_q] · Σ_{x_P} w_P(x_P) f(x_P)
  ```

  where W_q is the total weight of the box's leaves on dimension q. This is O(|box_P|), not
  O(|box|). It turns the worst case of the dense fallback into the cheapest case. Today these
  statements hit the 20M dense limit or fail, and a TM1 user would leave them unfed (and see 0).
  Shadowing by earlier statements is handled by subtracting their boxes.
* **Linear factorization** (FAQ, 4.2). If a statement is `a(x_{¬D}) · b(x)` where a does not
  depend on the consolidated dimension D, then Σ_{d ∈ leaves(C)} a·b = a · Σ_d b(…, d). Σ_d b is
  itself a consolidation of b, which the slice machinery and caches already provide.

  Typical case: allocations. `['Alloc'] = ['Cost', 'Total Dept'] * ['Driver'] \ ['Driver',
  'Total Dept']` consolidated over Dept is Cost_total × (Σ_d Driver_d / Driver_total), and that
  ratio is 1 on the total. Truly dense allocations, which TM1 must feed and evaluate cell by cell,
  then consolidate in O(cells of the other dimensions).

  This applies when the factors that *do* depend on D are stored or are themselves consolidatable
  (linear). Detect it statically from the expression tree:
  * a product whose factors depend on disjoint sets of positions;
  * a `\` whose denominator does not depend on D.
* **Sums of statements** consolidate termwise: Σ(a + b) = Σa + Σb.
* **Constant folding,** as in Jedox (3.2).

Guardrails:
* use it only when every leaf in the box is decided by the same statement after shadowing (box
  arithmetic on areas);
* add a debug mode (`SALTYDB_RULE_VERIFY`) that compares against leaf-by-leaf evaluation
  (a proposal: not built; the tests compare the two instead).

### 6.6 P2: incremental maintenance of derived supports ("auto-feeders") and rule results (fixes G1)

This is what matches a fed TM1 under writes.

* **Which statements to materialize.** For each leaf statement whose support is *not* a cheap
  stream, materialize its support as a key-only store with the same run format (keys bit-packed,
  about 2–4 bytes per key, no values). Candidates:
  * recursive SCCs;
  * cross-cube chains through maps;
  * `Pred`-generated sets;
  * feeder-hint sets.

  `Units*Price`-style supports are just the store's own Units slice and need nothing. The
  analysis already knows which case applies (`free_cells` and the structure of `Support`).
* **Maintenance is insert-only, as in TM1.** A write that makes a source cell non-zero is pushed
  through the **inverse** of each generator edge:
  * `Same(subst)`: the target keys are k with the `subst` positions replaced by the statement area
    elements whose substitution maps to k;
  * `Other`: through the arguments, with `Map` inverted;
  * `Inter`: insert only if the other parts also hold at that key. Probe them; if a part is
    unknown, insert anyway.
  * Recursion: propagate Δ semi-naively.

  This is DBSP's incrementalization of a monotone program, restricted to insertions. It is
  sound because extra keys only cost an evaluation that returns 0. Cells that turn zero leave the
  derived support stale. A **background compaction** re-derives it from scratch when the stale
  fraction, estimated from evaluations that return 0, exceeds a threshold. This is like TM1's
  `CubeProcessFeeders`, but automatic and run off the read path.
* **Versioning.** The derived support has its own buffer and runs, versioned like the cube, so a
  snapshot at version v sees a superset of the true support at v. Writes in a transaction overlay
  push Δ into an overlay of the derived store.
* **Rule result caches.** Extend the incremental slice logic, which today covers only own-cube
  fixed-offset rules, to the general static dependency graph from the calculation-engine plan. A
  changed cell maps through the same inverse edges to the target leaves it can affect. Re-evaluate
  only those leaves at the old and new versions and add `(new − old) × weight`. Recursive SCCs
  propagate along the chain closure: a change at t affects t' ≥ t. Where the inverse is unknown,
  invalidate the statement's area intersected with the write's box. Region-based survival
  (calculation-engine plan) then keeps unrelated cached slices alive.
* **Cost accounting.** Write cost is about TM1's feeder cost, the fan-out per inserted key. Report
  it per statement, so a statement with huge fan-out (a spread from a top-level total to every
  leaf) can be switched to query-time derivation or to closed-form consolidation.

### 6.7 P2: dense fallback policy and feeder hints

> **Decision (2026-11-09):** SalTyDB stays fully feederless. Feeder hints (step 3 below) and a
> `trust-feeders` mode are not pursued: they add migration machinery, and wrong hints give wrong
> totals silently. `FEEDERS` sections are parsed and ignored. The remaining `All` cases are
> closed by the algebra (6.1), element maps (6.3), closed-form consolidation (6.5) and
> materialized dense evaluation (step 4).

Order of attempts for a statement whose support is unknown (`All`):

1. Closed form (6.5), if the statement depends only on dimensions or is linear.
2. Element maps (6.3) and the tightened algebra (6.1). With these, most `All` cases should
   disappear.
3. **Feeder hints**, if present. Make their use visible:
   * `tm1.CheckRules` warnings or a statistics field listing statements that rely on hints;
   * in `SALTYDB_RULE_VERIFY` mode, sample the hinted area and compare against dense evaluation to
     detect *underfeeding*.

   The SSAS NEB experience (3.5) says hints that can be wrong will eventually produce wrong
   totals, so they must not be silent.
4. **Vectorized dense evaluation per chunk** (6.4.3 kernels over a dense box iterator), with the
   result's non-zero keys *materialized and maintained* as in 6.6, so the dense cost is paid once
   per invalidation, not once per query.
5. Above the limit, keep failing loudly (correct, unlike a silently unfed TM1). Consider a
   per-model setting `RuleSparsity = trust-feeders` for migration only. It reproduces TM1
   semantics exactly (unfed reads as 0 in consolidations), which also gives an apples-to-apples
   benchmark mode.

Raise `DENSE_LIMIT` per statement based on kernel throughput. With vectorized kernels at
roughly 50–200M simple evaluations per second per core, 20M cells is under a second on one core.
The limit should be a *time* budget, not a cell count.

### 6.8 P2: statistics and a cost model

* Keep per run and per dimension: distinct counts (HyperLogLog), min/max (zone maps) and value
  sign. These feed:
  * `Inter` generator ranking, by estimated cardinality instead of region size (G8);
  * the sign domain (6.1);
  * the choice between query-time derivation, a materialized support and closed form.
* Classify statements the way Anaplan does (one-to-one / fan-out(x) / dense / closed-form /
  recursive-scan) and expose the classification through a REST statistics endpoint or the trace
  output (`SALTYDB_RULE_TRACE`).

### 6.9 The hardest cases (where TM1 feeders win today) and the strategy for each

| Case | Why it is hard | Why TM1 wins today | Strategy |
|---|---|---|---|
| Computed references (`ATTRS`, `DIMNM(DIMIX±k)`, string-built names) in `DB` | Position becomes `Any`, so the support is unbounded or overly wide | The modeller writes an exact feeder with the inverse mapping | **Element maps** with inverse (6.3) |
| Balance roll-forward, depreciation, cohort aging (recursion over time) | Naive fixpoint needs T rounds (limit 8); evaluation depth is 2T (limit 200) | Feeders (`Closing => next Opening`) are evaluated once at write time; reads only check flags | **Chain closure** for the support, **scan evaluation** for the values (6.4.1, 6.4.2), **incremental** Δ along the chain (6.6) |
| Constants and assumptions broadcast across the cube | Support is All, so dense or failure | Left unfed, so consolidations show 0 (wrong but cheap) | **Closed-form consolidation** (6.5). Exact and O(\|box_P\|) |
| Allocations from top-level totals (dense in one dimension) | The support is truly dense: every target leaf is non-zero | Same density, but cost paid at feed time and cached | **Linear factorization** of the consolidation (6.5). Candidate count becomes irrelevant |
| Cross-cube chains (FX → P&L → BS → CF), depth > 16 | Re-derived per query; any write in any source cube invalidates everything | Feeders are propagated across cubes at write time | **Materialized auto-feeders with insert-only maintenance** (6.6). Magic-set region propagation; raise the depth limit |
| Write-heavy planning sessions | `NZ_CACHE` and `StoreIndex` invalidated per write | Feeding is incremental per write | 6.2 (no `StoreIndex`) plus 6.6 (incremental supports and result deltas) |
| Data-dependent conditions that do not imply non-zero (`IF(['Units'] < 10, 1, 0)`, string statuses) | `x < k` with k > 0 is true at x = 0, so the support is genuinely the area | The modeller uses a conditional feeder that knows the business invariant | (a) String-store generator for `@=` with a literal. (b) Sign and zone-map domain. (c) Otherwise feeder hint plus verification, or materialized dense with maintenance (6.7) |
| Rules reading consolidated values per leaf (`['Sales'] \ ['Sales','Total']`) | Each leaf needs a consolidation | Same | Kernel DAG memoizes per chunk. The consolidation is one slice query per distinct non-D tuple (6.4.3) |

## 7. Benchmarking fairly against a fed TM1

Use the reference server, with synthetic models made for the comparison.

1. **Workloads** (synthetic generators, parameterized by size and density):
   * W1 `Revenue = Units * Price`;
   * W2 FX conversion through an attribute lookup into a rates cube;
   * W3 balance roll-forward over 36–120 periods;
   * W4 allocation from totals by a driver;
   * W5 assumptions broadcast (constants or `ATTRN`) multiplied into measures;
   * W6 a 4-cube chain (Sales → P&L → BS → CF);
   * W7 conditional rules (`IF` on data and on attributes, string statuses).

   Sizes: 10⁷, 10⁸ and 10⁹ stored cells. Densities: 0.01%–5%.
2. **Make TM1 "correctly fed."**
   * Write the minimal exact feeders for each workload.
   * Validate them by comparing consolidated results with `SKIPCHECK` (fed) against results
     without `SKIPCHECK`, or with feeders removed and the rules evaluated densely on a small
     instance. Also compare against SalTyDB's exact results.
   * Record `}StatsByCube` fed-cell counts and feeder memory. The overfeed ratio is fed cells ÷
     true non-zeros. Report TM1 both with exact feeders and with a typical overfed variant (feeding
     from consolidations, unconditional feeders where conditional ones would be exact), because
     real models are overfed.
3. **Measure the same phases on both:**
   * cold load, including TM1 feeder processing at startup, with and without persistent feeders,
     against SalTyDB reopen plus first derivation;
   * write latency and throughput including feeding, against SalTyDB with incremental support
     maintenance;
   * first query after a write (uncached);
   * warm repeated query (TM1 calculation cache and stargate views, against the SalTyDB slice
     cache);
   * a mixed concurrent workload (N readers plus a writer);
   * memory: TM1 cube memory plus feeder memory, against SalTyDB store plus derived supports plus
     caches.
4. **Controls.**
   * Same hardware and thread count. Match TM1 `MTQ` and `MTFeeders` to SalTyDB's thread caps.
   * Equalize caching: run uncached measurements with TM1 `VMM`/`VMT` thresholds set so that no
     stargate view is kept, and with the SalTyDB caches cleared. Report warm runs separately.
   * Use the same element order and hierarchy.
   * Run each measurement at least 5 times and report the median and p95.
5. **Correctness gate.** Every benchmark query is cross-checked: SalTyDB against TM1 without
   `SKIPCHECK` (truth). Any difference in fed TM1 is reported as a TM1 feeder defect, not as noise.
6. **SalTyDB counters to report:**
   * candidates derived ÷ true non-zeros (precision of the analysis);
   * cells evaluated per second;
   * dense cells (`dense_by_rule`);
   * fixpoint rounds;
   * derived-support write fan-out;
   * the closed-form hit rate.

   Track them per workload in `query_perf.rs`-style tests so that regressions show up.

## 8. Suggested order of work

1. 6.1 algebra fixes plus the soundness property test. Small, and it immediately removes `All`
   cases.
2. 6.2 lazy sorted streams, factorized free positions, and removal of `StoreIndex`. This is
   required at 10 GB.
3. 6.4.3 statement kernels with sorted cursors (the biggest throughput gain) and 6.5 closed form
   for constants and dimension-only statements.
4. 6.3 element maps, then 6.4.1 and 6.4.2 recursion (semi-naive, chain closure, scans).
5. 6.6 incremental derived supports and general incremental rule slices.
6. 6.7 and 6.8 fallback policy, statistics and cost model. Section 7 benchmarks run throughout,
   starting after step 2.

## Sources

Commercial:
* IBM/TM1:
  [SKIPCHECK](https://edu.cubewise.com/tm1-function-for-rules-skipcheck/),
  [FEEDERS](https://cubewise.com/tm1-function-for-rules-feeders/),
  [Design feeders (IBM community)](https://community.ibm.com/community/user/businessanalytics/blogs/charlie-le/2017/09/05/design-feeders-to-maximize-performance-for-your-tm1-model),
  [Conditional feeders (Cubewise)](https://code.cubewise.com/blog/mastering-conditional-feeders-in-tm1/),
  [IBM support note on feeders](https://www.ibm.com/support/pages/node/6194685),
  [MTFeeders thread](https://community.ibm.com/community/user/discussion/conditional-feeders-planning-analytics),
  [Overfeeding](https://code.cubewise.com/blog/how-to-find-out-where-you-overfeed-and-fix-it)
* Jedox:
  [Rule engines](https://knowledgebase.jedox.com/jedox/in-memory-db/rule-engines.htm),
  [Data-Driven Engine](https://knowledgebase.jedox.com/jedox/in-memory-db/rule-engine-data-driven.htm),
  [Markers](https://knowledgebase.jedox.com/jedox/in-memory-db/markers.htm)
* Infor d/EPM:
  [Accelerators](https://docs.infor.com/bi/11.0.x/en-us/bioplusolh/lsm1431935973426.html),
  [Rules, accelerators, and calculation](https://docs.infor.com/depm/2022.x/en-us/depmolh/olap_rules_engine/yqa1510174478019.html),
  [Leapfrog triejoin Rules Engine](https://docs.infor.com/depm/2023.x/en-us/depmolh/olap_rules_engine/wup1611754323589.html)
* Essbase:
  [CREATEBLOCKONEQ](https://docs.oracle.com/en/database/other-databases/essbase/21/esscq/set-createblockoneq.html),
  [CREATENONMISSINGBLK](https://docs.oracle.com/en/database/other-databases/essbase/21/esscq/set-createnonmissingblk.html),
  [Bottom-up / top-down](https://docs.oracle.com/en/database/other-databases/essbase/21/essdm/bottom-and-top-calculation.html),
  [Intelligent Calculation](https://docs.oracle.com/en/database/other-databases/essbase/21/essdm/intelligent-calculation.html),
  [Hybrid mode](https://docs.oracle.com/en/database/other-databases/essbase/21/essdm/hybrid-mode-fast-analytic-processing.html),
  [Solve order in hybrid mode](https://docs.oracle.com/en/database/other-databases/essbase/21/ugess/solve-order-hybrid-mode.html)
* SSAS:
  [MDX performance improvements in SSAS 2008](https://learn.microsoft.com/en-us/previous-versions/sql/sql-server-2008-r2/bb934106(v=sql.105)),
  [SSAS 2008 R2 Performance Guide](https://ssas-info.com/65-papers/papers/3084-analysis-services-2008-r2-performance-guide),
  [Budget Variance (Pasumansky)](https://ssas-info.com/analysis-services-articles/50-mdx/429-budget-variance-a-study-of-mdx-optimizations-evaluation-modes-and-nonemptybehavior),
  [Jeffrey Wang, subspaces and cell-by-cell](https://mdxdax.blogspot.com/2011/04),
  [Dangers of NON_EMPTY_BEHAVIOR](https://blog.crossjoin.co.uk/2013/03/11/the-dangers-of-non_empty_behavior/),
  [Constants and NEB](https://blog.crossjoin.co.uk/2018/09/13/performance-problems-with-mdx-calculated-measures-that-return-constants-in-analysis-services-multidimensional/),
  [Deprecated SSAS features (2012)](https://technet.microsoft.com/library/ms143346(v=sql.110)),
  [Expert Cube Development ch. 8](https://www.oreilly.com/library/view/expert-cube-development/9781849689908/ch08s05.html)
* Anaplan:
  [Polaris](https://help.anaplan.com/8b466778-42b2-4e35-b318-e5e4128b63b7),
  [Calculation complexity](https://support.anaplan.com/eccb1b4a-e2a1-499e-b189-52d81b8a35f5),
  [Formula guards](https://community.anaplan.com/discussion/160808/anaplan-polaris-applying-formula-guards-to-optimize-calculations)
* Pigment:
  [Blank cells](https://kb.pigment.com/docs/how-pigment-handles-blank-cells),
  [Leverage sparsity](https://kb.pigment.com/docs/leverage-sparsity-for-optimal-performance)
* Others:
  [Workday Elastic Hypercube](https://newsroom.workday.com/2023-07-11-Workday-Introduces-the-Next-Generation-Elastic-Hypercube-Technology-for-Workday-Adaptive-Planning),
  [Board engine](https://help.board.com/Engine_Technology.htm),
  [SAP FOX on HANA](https://blogs.sap.com/2018/07/06/bpc-planning-for-s4hana-fox-formulas-part-2/)

Academic and technical:
* Sparse tensor compilers:
  [TACO (OOPSLA 2017)](https://commit.csail.mit.edu/papers/2017/kjolstad-oopsla17-tensor-compiler.pdf),
  [Sparse array programming models (OOPSLA 2021)](https://commit.csail.mit.edu/papers/2021/oopsla2021-array-programming.pdf),
  [Looplets (CGO 2023)](https://arxiv.org/abs/2209.05250),
  [Finch](https://arxiv.org/abs/2404.16730),
  [Splyce](https://arxiv.org/pdf/2609.19410),
  [Galley](https://arxiv.org/abs/2408.14706)
* Joins and factorization:
  [Leapfrog Triejoin](https://arxiv.org/abs/1210.0481),
  [Worst-case optimal joins](https://arxiv.org/abs/1203.1952),
  [Factorized databases](https://sigmodrecord.org/publications/sigmodRecord/1606/pdfs/04_principles_Olteanu.pdf),
  [FAQ](https://arxiv.org/abs/1504.04044)
* Datalog:
  [Foundations of Databases](http://webdam.inria.fr/Alice/),
  [Semi-naive evaluation (Bancilhon & Ramakrishnan 1986)](https://doi.org/10.1145/16894.16859),
  [Magic sets](https://doi.org/10.1145/6012.15399)
* Incremental maintenance:
  [DBSP](https://www.vldb.org/pvldb/vol16/p1601-budiu.pdf),
  [Differential dataflow](https://www.cidrdb.org/cidr2013/Papers/CIDR13_Paper111.pdf),
  [DRed / counting](https://doi.org/10.1145/170035.170066)
* Semirings and abstract interpretation:
  [Provenance semirings](https://web.cs.ucdavis.edu/~green/papers/pods07.pdf),
  [Semi-ring dictionaries](https://doi.org/10.1145/3563291),
  [Abstract interpretation](https://doi.org/10.1145/512950.512973)
* Spreadsheets:
  [Excel recalculation](https://learn.microsoft.com/en-us/previous-versions/office/developer/office-2007/bb687891(v=office.12)),
  [Multithreaded recalculation](https://learn.microsoft.com/en-us/office/client-developer/excel/multithreaded-recalculation-in-excel)
* Array databases:
  [TileDB](https://www.vldb.org/pvldb/vol10/p349-papadopoulos.pdf),
  [SciDB](https://doi.org/10.1145/1807167.1807271)
* GraphBLAS:
  [GraphBLAS](https://graphblas.org/),
  [SuiteSparse:GraphBLAS](https://github.com/DrTimothyAldenDavis/GraphBLAS)
