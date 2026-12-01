# Planning Use-Case Catalog (UC-01 .. UC-83)

Purpose: concrete, black-box-testable planning scenarios for the engine's test suite and benchmarks.
Rule syntax below is TM1-style (the compat dialect). Each use case lists: shape, rules, sample data and
assertions, sparsity/perf, pitfalls. Sizes are "typical production" unless stated; "test size" is what a
unit/scenario test should use.

Provenance: revision 2 is backed by ~27 web searches and ~8 fetched pages (see Sources, tags [S1]..[S38]). Tags are placed
next to the claims they support. Claims with no tag are general modelling practice or textbook accounting, not verified on
the web in this session, and should be confirmed against the reference server where exact semantics matter. UC-01..UC-51 keep
their numbers; new cases UC-52..UC-83 are appended in Part M. A UC-to-source index is in Part N.

Conventions used by all cases:
- `Version`: Actual, Budget, Forecast, plus consolidated/virtual versions. `Month`: Jan..Dec + Q1..Q4 + Year.
- `Measure` dimension holds numeric (N) and string (S) leaves; rules are usually per-measure.
- "Fed" = what a feeder-based engine would need to flag. This engine is feederless: the cells listed as "fed"
  are those the engine must find sparsely without a feeder hint (the sparsity-gap list).
- Rule areas: `['x']=N: ...` leaf numeric, `['x']=C: ...` consolidated only, `['x']=S: ...` string, no
  qualifier = N and C (and then consolidation of a rule-derived cell is the rule, not the sum).

---

## Part A. Core planning calculations

### UC-01 Price x Volume revenue
Shape: cube `Sales` = Version(3) x Month(12+4+1) x Product(500-50k leaves, 3-level hierarchy) x
Region(20-200) x Measure{Volume, Price, Revenue}. Test size: 4 products, 2 regions, 12 months.
Rules:
```
['Revenue'] = N: ['Volume'] * ['Price'];
```
Consolidated Revenue must be the sum of leaf revenue (no rule on C), NOT sum(volume)*sum(price).
Data: P1 Jan vol 100 price 2.5, P2 Jan vol 50 price 4 -> Revenue P1=250, P2=200, All Products=450;
All Products Price (input only on leaves, consolidated Price) = sum of prices 6.5 (meaningless: demo of why UC-17).
Edge: price missing (0) -> revenue 0, cell not stored/visible with zero suppression; negative volume (returns).
Sparsity: Volume non-zero on ~1-10% of Product x Region x Month; Revenue non-zero iff Volume AND Price both
non-zero (product of sparse sets - intersection). Fed model: `['Volume'] => ['Revenue'];` (feeds on Volume
only -> overfeeds when Price is zero). Feederless engine should only materialise Revenue where both exist.
Source: the IBM average-price example uses an `N:` DB lookup for leaves plus a `C:` back-calculation for consolidations [S10]. Pitfalls: `N:` omitted leads to consolidated Revenue = Vol_total * Price_total (wrong); price consolidated
as sum; feeding from Price instead of Volume (price is dense across products - explodes).

### UC-02 Price list via attribute lookup
Shape: Product has numeric attribute `ListPrice` and string attribute `PriceTier`. Sales as UC-01 but no Price
input. Rules:
```
['Price'] = N: ATTRN(!Product, 'ListPrice');
['Revenue'] = N: ['Volume'] * ['Price'];
```
Data: P1 ListPrice 2.5; P3 has no attribute value -> ATTRN returns 0 -> Revenue 0.
Edge: attribute added/changed after load -> cached results must invalidate; ATTRN on a consolidated element
(called with C: rule) returns 0/empty for that element - assert no error.
Sparsity: Price is derivable for every product x month, i.e. dense-looking, but only needed where Volume is
non-zero. Anti-pattern: feeding Price from nothing.
Pitfalls: ATTRN on alias vs name; attribute type string vs numeric (ATTRS on numeric attr returns text).

### UC-03 Price list via lookup cube, versioned, with discount
Shape: `PriceList` = Product x PriceTier(5) x Year(3) x Measure{Price}; Customer has attribute `Tier`.
`Sales` = Customer(10k) x Product(5k) x Month x Version. Rules:
```
['Net Price'] = N: DB('PriceList', !Product, ATTRS('Customer', !Customer, 'Tier'), ATTRS('Month', !Month, 'Year'), 'Price')
                  * (1 - ['Discount %']);
['Revenue'] = N: ['Volume'] * ['Net Price'];
```
Assert: change a PriceList cell -> every dependent Revenue changes (dependency tracking across cubes);
missing PriceList row -> price 0 -> revenue 0, not an error; discount > 100% allowed (negative price).
Sparsity: Volume cube is Customer x Product sparse (1e7 possible, ~1e5 populated per month). Net Price
rule-derived cells must NOT be materialised for all 5e7 customer x product combos. This is the classic
"sparse key explosion" benchmark.
Pitfalls: ATTRS argument order, lookup on dimension elements that are consolidated; stale cache when
Customer.Tier attribute changes (rule depends on attribute, not on a cube cell).

### UC-04 Volume x price with mix on consolidations (weighted average price)
Shape: as UC-01. Add `Avg Price` consolidated = Revenue / Volume:
```
['Avg Price'] = N: ['Price'];                       # leaf: input / lookup
['Avg Price'] = C: IF(['Volume']=0, 0, ['Revenue'] / ['Volume']);
```
Data: P1 250/100 = 2.5, P2 200/50 = 4 -> All = 450/150 = 3.0. Division by zero: Volume 0 -> 0.
Pitfall: using `['Avg Price'] = ['Revenue']/['Volume']` without C: at leaf yields the same, but with an N: input
price rule leaf overrides; `STET` semantics when price is input on leaves (leaf must keep stored data).

---

### UC-05 Driver-based opex (headcount x rate, % of revenue)
Shape: `Opex` = Version x Month x CostCentre(200) x Account(150) x Measure{Driver, Rate, Amount}. Rules:
```
['Amount'] = N: IF(ATTRS('Account', !Account, 'Method')@='PctRev',
                   DB('Sales', 'Budget', !Month, 'All Products', 'All Regions', 'Revenue') * ['Rate'],
                   ['Driver'] * ['Rate']);
```
Assert: method attribute switches formula per account; unknown method -> 0. Mixed string/numeric compare in
IF; `@=` string equals; rule picks by attribute so test with 3 methods incl. blank.
Sparsity: most CostCentre x Account pairs are empty: Amount valid only where Rate non-zero. Fed engine:
`['Rate'] => ['Amount'];`. Pitfall: cross-cube DB to a consolidated cell with its own rules (chain depth).

### UC-06 Seasonality spreading of annual target
Shape: `Plan` Month x Product x Version x Measure{Annual Target, Seasonality %, Phased}. `Seasonality` cube
= Profile(5) x Month(12) with weights that sum to 100%. Product attribute `Profile`.
```
['Phased'] = N: ['Annual Target'] * DB('Seasonality', ATTRS('Product', !Product, 'Profile'), !Month);
```
Note 'Annual Target' is entered in Year column only (`Annual Target` at Jan..Dec is blank) so the rule must read
the Year element: `DB('Plan', !Version, 'Year', !Product, 'Annual Target')` and use no feed from months.
Data: target 1200, profile flat 8.333% -> 100/month, sums 1200 (rounding: 12 x 8.3333 != 1200 exactly; test
tolerance or use weights summing exactly in the rule via last-month remainder:
`IF(!Month@='Dec', Target - sum(Jan..Nov), ...)`).
Edge: profile weights sum != 100% -> Year total != target (assert it is reported, not hidden); missing profile ->
zeros.
Sparsity: Annual Target one cell per product-year; phased results 12 x. Feed: `['Annual Target'] => DB('Plan', !Version, 'Jan'..'Dec', ...)` needs 12 feeder targets (via `!Month` expansion in the feeder: feed
`['Annual Target']` to every month using a generic element-level feeder with a month iteration - common
pitfall, as one cannot enumerate months in feeder without hard-coding).

### UC-07 Top-down spreading (proportional write-back)
Shape: Month x Product, Version Budget. Write to consolidated `Year` or `All Products`.
Semantics assertions (proportional spread, `PROPORTIONAL_SPREAD` equivalent):
- Leaves 10, 30, 60 under parent (total 100); set parent to 200 -> leaves 20, 60, 120.
- Leaves all zero, parent set 90 with 3 leaves -> proportional spread undefined; explicit "equal spread" 30 each.
  Test must define behaviour (error vs equal spread).
- Parent set to 0 -> all leaves 0 (clear).
- Mixed signs (e.g. 100, -40) parent -> 60: spread proportional on absolute values or net? Document and test.
- Spreading onto rule-derived cells: IBM reports an ERROR ("spreading failed due to a conflict with rules") rather than a silent
  skip, for both the viewer and CellPutProportionalSpread [S11]. The engine must pick error vs skip and the test pins it.
- Spread across multiple consolidation levels: set Year (200) -> months proportional (by pattern of Jan..Dec),
  nested weights (-1 weighted children get sign-corrected value).
- Documented spread methods and codes [S9]: P proportional (`P<>100`: spread 100 over leaves on the row in proportion to
  existing values, replacing); S equal spread; R repeat; C clear; P% percent change; LR repeat leaves (without `*`
  only populated leaves); LS equal leaves (populated leaves of a consolidation); SL straight line (`SL>100:200`, single
  row/column only); GR growth percentage (`GR|300:25`: start 300, 25% compounding, single row/column only). Direction
  modifiers `| ^ < >`; data action default Replace, `~` subtracts, `+` adds. Relative proportional spread and relative percent
  adjustment exist (reference cells' leaves provide the pattern, useful for forecasting from a prior period) [S9][S33] but the
  fetched page gave no shortcut codes; Hold/lock keywords were not on the page - do not invent them, probe the server.
- Proportional spread replaces and cannot add/subtract; proportional spread over a pattern of all zeros is undefined [S11]
  (CellPutProportionalSpread semantics).
Perf: spread to a node with 1e6 leaves must be bounded (batch). Pitfall: spreading onto sparse cells creates
leaves that did not exist (only existing non-zero leaves are used for proportional spread; equal spread
creates all).

### UC-08 Bottom-up planning
Same shape: plan only leaves; consolidations are computed (never written). Asserts: write to leaf updates
parents (cache invalidation of every ancestor along every hierarchy incl. alternates); delete leaf cell ->
parent decreases; write of 0 removes the cell from storage (zero suppression sees it as empty). Perf: single
leaf write must not recompute unrelated consolidations (incremental).

### UC-09 Data-entry semantics matrix
Test table (cell type -> write result):
| Target | Result |
|---|---|
| N leaf, no rule | stored |
| N leaf with `N:` rule | rejected (read-only); rule value shown |
| N leaf with `N:` rule ending `STET` conditionally | stored where rule hits STET; overridden elsewhere |
| consolidated numeric no rule | spread (UC-07) |
| consolidated with `C:` rule | rejected |
| string leaf | stored text; string cell in a numeric measure rejected |
| attribute-derived cell | read-only |
| write to numeric cell with text | error |
Also: ConsolidateChildren-based rule is read-only; `CONTINUE` in a rule: later rules apply when earlier
statement reaches `CONTINUE`; first matching rule area wins; rule statements apply top to bottom and
`SKIPCHECK`/`FEEDSTRINGS` directives parse without effect in a feederless engine.

### UC-10 Zero suppression semantics
Shape: any sparse cube, view rows Product (5k), cols Month. Asserts:
- Row suppressed iff all visible cells are 0 / empty, including consolidated rule cells computing 0.
- A cell with stored value 0 explicitly typed counts as zero for suppression but may exist in storage
  (note: writing 0 deletes in TM1 numeric leaf).
- Strings: empty string = empty; non-empty string row not suppressed.
- Column suppression with rule-driven zeros (e.g. `['Margin %'] = 0` where Revenue 0).
- Zero-out is applied after view slice: row with value only in a hidden/filtered column is suppressed.
- `CellIsUpdateable`/`CellGetN` on suppressed cell returns 0 (no error). View with 0 rows is valid.
Perf: suppression over 1e6 candidate rows must iterate stored cells, never the cross product.

---

## Part B. Cost allocation

### UC-11 Driver-based allocation (percentage of drivers)
Shape: `Alloc` = Month x Version x SourceCC(50) x TargetCC(200) x Measure{Cost, Driver, Share, Allocated}.
Source pools: a single "IT" cost centre, drivers per target (headcount).
```
['Share']     = N: IF(DB('Alloc', !Version, !Month, !SourceCC, 'All Targets', 'Driver') = 0, 0,
                      ['Driver'] / DB('Alloc', !Version, !Month, !SourceCC, 'All Targets', 'Driver'));
['Allocated'] = N: ['Cost'] * ['Share'];
```
Data: IT cost 1000; drivers A=30, B=20, C=50 -> shares .3/.2/.5 -> allocated 300/200/500, sum 1000.
Edge: all drivers 0 -> allocated 0, 1000 unallocated; assert a check cell "Cost - Sum(Allocated)" = 1000.
Rounding: shares 1/3 each -> sum may be 999.999..; use tolerance.
Sparsity: Source x Target is 50 x 200 = 1e4 per month but only those with Driver non-zero. Fed model must feed from Driver (not from Cost) - a classic overfeeding: feeding Cost x all Targets.
Pitfalls: `All Targets` self-reference (C level reading leaves under the same rule) - cycles if Share on consolidated is rule-derived; use `DB('Alloc', ..., 'All Targets', 'Driver')` where Driver is input only (no recursion).

### UC-12 Step-down (sequential) allocation
Shape: service departments ordered S1 (HR), S2 (IT), S3 (Facilities); production departments P1..P5.
`Alloc` dims: Stage(4: Direct, After S1, After S2, After S3) x Department x Account x Month.
Rules by stage: stage k cost = stage k-1 cost + received from earlier services - own cost allocated out:
```
['After S1', 'S1'] = N: 0;
['After S1', 'S2'] = N: ['Direct','S2'] + DB('Alloc','Direct','S1',...,'Cost') * DB('Share1', 'S1->S2');
```
Assert: sum over production departments at last stage = total of direct costs (conservation); service
department cost allocated only to departments LATER in order (no reverse flow = the defining property).
Edge: department with zero cost; reordering the order attribute changes results; service dept whose driver
sums to 0.
Sparsity: lower-triangular; engine must not evaluate S1<-S3 cells. Pitfall: cycles when someone writes the matrix
as a single cube with no stage dimension.

### UC-13 Reciprocal allocation (simultaneous equations)
Two service depts: A cost 100, B cost 50; A gives 20% to B, B gives 10% to A; rest to production.
Equations: A' = 100 + 0.1 B', B' = 50 + 0.2 A'. Substituting: A' = 100 + 0.1(50 + 0.2A') = 105 + 0.02A', so
A' = 105/0.98 = 107.142857 and B' = 50 + 0.2*107.142857 = 71.428571. Production receives 0.8*A' + 0.9*B' =
85.714286 + 64.285714 = 150 = 100 + 50 (conservation). (Reciprocal solves simultaneous equations where each department's
total includes services received from the other [S30].)
Test asserts the closed form above and conservation = 150.
Implementations: (a) iterate over an Iter dimension, tolerance 1e-6; (b) closed form via matrix inverse (I - M)^-1 in a
process; (c) a single-cube rule with mutual references is a circular reference - TM1 documentation/forum reports
that evaluation halts / errors [S26]; engine must produce a deterministic error cell, not hang.
Iterated version (Iter = 1..20; Iter 1 = direct costs; prior iteration read through attribute-free index arithmetic, which is
acceptable here because Iter is a synthetic, fixed-order dimension):
```
['Total'] = N: IF(DIMIX('Iter', !Iter) = 1, ['Direct'],
                  ['Direct'] + DB('Recip', DIMNM('Iter', DIMIX('Iter', !Iter) - 1), !Dept2, 'Total') * DB('Share', !Dept2, !Dept));
```
(Dept2 = the other service department; written for the two-department case, generalised with a Source dimension.)
Convergence data: A' after n iterations = 100, 105, 106.99..., -> 107.142857; assert |A'(20) - closed form| < 1e-6.
Pitfall: iteration count too low -> not converged (test 1/5/20 iterations).

### UC-14 Allocation from totals (top-down to detail)
Shape: Budget entered at `Total Corporate` account by dept (e.g. "Insurance 1200"); allocate to Entity(30) by
revenue share, to month by seasonality.
```
['Alloc Cost'] = N: DB('Cost','Total Corporate',..., 'Amount')
    * DB('Rev', !Entity, 'Year', 'Revenue') / DB('Rev', 'All Entities', 'Year', 'Revenue');
```
Assert: sum over entities = total; entity with revenue 0 gets 0; all-zero total -> no allocation; changing revenue
of one entity changes all shares (every allocated cell depends on the denominator - fan-out invalidation
benchmark: one input change invalidating 30 x 12 cells; at scale 1e5).
Pitfall: denominator read from a rule-derived consolidation - make sure it doesn't depend on the allocated
result (recursion).

### UC-15 Activity-based costing (two-stage)
Shape: Resource(500 GL accounts) -> Activity(80) -> CostObject (Product x Customer, 1e6 sparse). Resource
driver cube (R x A %), activity driver cube (A x CostObject usage). Stage 2:
```
['ABC Cost'] = N: DB('ActivityCost', !Activity, !Month) * ['Usage'] / DB('ActivityUsage', !Activity, 'All', !Month);
```
Asserts: total at cost object level = total resource cost (full absorption); activity w/o usage leaves unallocated
residual. Sparsity: usage cube density 1-2%; fed = usage cells. Pitfall: fan-in/fan-out; slow when stored
as dense Product x Customer x Activity.

### UC-16 Intercompany-style allocation with elimination
See UC-34. Allocation charges produce expense in recipient, credit in provider ("allocation out" = negative
account with weight -1 consolidating into zero).
Test: Entity P cost +1000, `Allocation Out` -1000 at P, +1000 at each recipient split: group total = original 1000.

---

## Part C. Ratios, KPIs, strings

### UC-17 Ratios that must not consolidate
Shape: Measure{Revenue, COGS, Gross Margin, GM %}. Rules:
```
['Gross Margin'] = N: ['Revenue'] - ['COGS'];
['GM %']         = N: IF(['Revenue'] = 0, 0, ['Gross Margin'] / ['Revenue']);   # applies to N and C
```
With rule on N:C (no qualifier) the consolidated GM% = consolidated margin / consolidated revenue (correct).
Assert: P1 (rev 250, margin 100 =40%), P2 (rev 200, margin 20 = 10%) -> total 120/450 = 26.667%, not 25% (average)
or 50% (sum). Variance %: similar. If measure leaves are *inputs* (e.g. headcount-attrition %, price) a rule is
needed on C only: `['Attrition %'] = C: ['Leavers'] / ['Avg HC']`; leaf stays input (STET not needed because
N: not matched).
Perf: ratio at top level over 1e6 leaves: both numerator and denominator are consolidated sums - cached.
Pitfalls: ratio defined with `N:` only -> consolidated ratio is the SUM of leaf ratios (350%); defined without
qualifier but leaf is input -> input overwritten; division by zero; percent stored 0.2 vs 20.

### UC-18 Weighted average (e.g. rate weighted by balance)
Shape: Loan x Month; Balance and Rate (inputs). Consolidated Rate must be sum(Balance*Rate)/sum(Balance).
Option A: add measure `Rate x Balance` with rule `N:`, consolidated rate = `C: ['Rate x Balance']/['Balance']`.
Option B: weighted edges - not applicable (weights static). Assert: A 100@5% and B 300@3% -> 3.5%.
Edge: zero balance -> 0; negative balances (offsetting) -> division small; weights as weighted consolidation
cannot do this - test shows the difference. Pitfall: attempting `['Rate'] = C: ConsolidateChildren('Loan')/n` wrongly
averaging.

### UC-19 Average that must not sum (headcount average vs period end)
Month->Quarter->Year time consolidation of a stock (headcount) measure must use *last* or *average*, not sum.
```
# cube Headcount = Month x Dept x Measure{HC, Closing HC, Average HC}; HC is input on month leaves
['Closing HC'] = N: ['HC'];
['Closing HC'] = C: IF(ELLEV('Month', !Month) > 0,
                     DB('Headcount', ELCOMP('Month', !Month, ELCOMPN('Month', !Month)), !Dept, 'HC'), STET);
['Average HC'] = N: ['HC'];
['Average HC'] = C: IF(ELLEV('Month', !Month) > 0,
                     ConsolidateChildren('Month') / ELCOMPN('Month', !Month), STET);
```
The STET branch keeps non-time consolidations (Dept) as plain sums of the already time-balanced leaves. Equivalent
products: Essbase time-balance First/Last/Average (Qtr1 of 20/25/21 = 20 first; of 25/21/30 = 30 last; of 20/30/28 = 26
average) [S15]; Essbase formulas override the time-balance tag [S15]; Anaplan Opening/Closing summary [S19].
ConsolidateChildren is documented only as "sum of immediate children" [S8]; whether it applies weights was not stated -
pin with a probe test.
Assert: Q1 average of 10/12/14 = 12; Q1 closing = 14; Year closing = Dec; Year average = mean of 12 months;
ELCOMPN of leaf = 0 handled (leaf uses own input). Pitfall: rule qualifier `C:` on a time dimension but rule
keyed on measure; ragged months; zero months counted in average (decide: include).

### UC-20 String rules and status flags
Shape: `Status` measure strings: "OK", "Over Budget", "No Data".
```
['Status'] = S: IF(['Budget']=0, 'No Data', IF(['Actual'] > ['Budget'], 'Over Budget', 'OK'));
['Comment'] = S: ATTRS('Cost Centre', !Cost Centre, 'Owner');
```
Assert: string cells in a numeric-measure column rejected; S: rule on consolidated strings (no string
consolidation - `C:` string rule must exist or empty). Comparison semantics: `@=` equal, `@<>` not equal; string
concat `|`; case sensitivity of `@=` (TM1 is case-insensitive in some contexts; test explicit). Empty string
vs missing.
Sparsity: strings are dense-ish per element (no feeders needed in TM1 beyond FEEDSTRINGS; in feederless engine
string rule cells must be reported only where input exists or rule returns non-empty).
Pitfall: `FEEDSTRINGS` omitted -> strings not shown; returning numeric from S: rule.

### UC-21 Conditional logic on attributes and data
```
['Bonus'] = N: IF(ATTRS('Employee', !Employee, 'Grade') @= 'Exec', ['Salary'] * 0.2,
                IF(ATTRN('Employee', !Employee, 'Eligible') = 1, ['Salary'] * 0.05, 0));
['x'] = N: IF(DIMIX('Month', !Month) > 6, ['H2 factor'], ['H1 factor']);
['y'] = N: IF(ELLEV('Account', !Account) = 0 & ELISPAR('Account', 'Opex', !Account) = 1, ... , STET);
```
Asserts: nested IF with missing attribute (empty string, 0), `STET` falls through to stored data, `CONTINUE`
passes to the next rule, `AND`/`OR` use `&`/`%`, `NOT` via `~`, `IF` returns different types (number vs string)
in S: context. Edge: `DIMNM('Month', n)` out of range returns empty; `DIMIX` of non-member returns 0.

---

## Part D. FX and units

### UC-22 FX conversion with rate cube (average vs closing)
Shape: `Rates` = Version(3) x Month(12) x Currency(30) x RateType{Average, Closing, Opening}. `Fin` = Entity x Month x Account x
Version x Currency{Local, USD, EUR...}. Entity attribute `Currency`. Account attribute `RateType` (P&L = Average, BS = Closing,
Equity = Historical).
```
['USD'] = N: ['Local'] * DB('Rates', !Version, !Month, ATTRS('Entity', !Entity, 'Currency'),
                            ATTRS('Account', !Account, 'RateType'), 'USD');
['USD'] = C: CONTINUE;      # consolidated = sum of converted leaves
```
Rates stored as units of reporting currency per local unit. Data: EUR entity, rev 100 local, Jan avg rate 1.10,
closing 1.05; BS cash 200 local -> P&L 110 USD, BS 210 USD. Conversion difference (CTA) =
sum(assets - liabilities - equity) in USD != 0: separate `CTA` account `= Total A - Total L&E` rule.
Edge: missing rate -> 0 -> converted value 0 (flag with check cell: local non-zero & rate 0); local currency =
reporting currency needs rate 1 (rule `IF(cur @= repcur, 1, rate)` or rate cube row populated with 1);
entity without Currency attribute -> empty -> DB on nonexistent element = error/0 (document); rate for months in
the future; YTD average rates (rate cube holds YTD average vs month).
Sparsity: only Local has data; USD cells appear for every non-zero Local. Fed: `['Local'] => ['USD']`, with
USD being a different element in the same dimension - simple. Rate cube dense but tiny (3x12x30x3 = 3k).
Pitfalls: converting consolidations (never convert the consolidated Local; sum converted children - the
consolidation across entities with different currencies has no meaning in Local); rate quoting direction (EUR/USD vs
USD/EUR); converting a ratio.

### UC-23 Triangulation / cross rates
Rates held against a pivot (USD): `Rate(X->Y) = Rate(X->USD) / Rate(Y->USD)`.
```
['Rate'] = N: DB('Rates', !Version, !Month, !FromCur, 'Avg', 'USD') / DB('Rates', !Version, !Month, !ToCur, 'Avg', 'USD');
```
Assert: EUR 1.10, GBP 1.25 -> EUR->GBP 0.88; inverse = 1/0.88; triangle consistency a->b->c = a->c; divisor 0 -> 0.
Pitfall: rate for USD itself must be 1; rounding of stored rates.

### UC-24 Unit conversion
Product attribute `Units per Case`, `Weight kg`; cube measure rule `Cases = Units / ATTRN(.., 'Units per Case')` with
div-by-zero guard; unit-of-measure dimension (EA, CASE, KG) converted via a lookup cube Product x UoM.
Assert: consolidated Units sums but consolidated Cases is sum of per-product cases (NOT total units / one factor).

### UC-25 Dynamic currency dimension (many currencies, one cube)
Convert on read: no stored converted data; rule `['Reporting Currency']` for 40 currencies x 5k accounts x 200 entities x 12 months x 3 versions. Dense = 7e8
possible - must only evaluate when asked (lazy) and still respect filters; benchmark view with 1 currency vs all currencies.

---

## Part E. Roll-forwards, schedules

### UC-26 Balance roll-forward (opening / movement / closing)
Shape: Account Balance with Measure{Opening, Additions, Disposals, Depreciation, Closing}, Month(12). Rules:
```
['Opening'] = N: IF(ATTRS('Month', !Month, 'Prev Month') @= '', ['Opening Input'],
                    DB('Fin', !Version, !Account, ATTRS('Month', !Month, 'Prev Month'), 'Closing'));
['Closing'] = N: ['Opening'] + ['Additions'] - ['Disposals'] - ['Depreciation'];
# consolidated months: time-balance rules; STET keeps the default (sum) for non-time consolidations
['Opening'] = C: IF(ELLEV('Month', !Month) > 0, DB('Fin', !Version, !Account, ELCOMP('Month', !Month, 1), 'Opening'), STET);
['Closing'] = C: IF(ELLEV('Month', !Month) > 0, DB('Fin', !Version, !Account, ELCOMP('Month', !Month, ELCOMPN('Month', !Month)), 'Closing'), STET);
```
Syntax notes: Month is ONE continuous dimension (Jan of year 2 follows Dec of year 1), and the previous period is
resolved through a `Prev Month` attribute rather than DIMIX-1 arithmetic - the forum-recommended approach because it does
not depend on element order [S25][S24]. ELCOMP/ELCOMPN usage and `STET` as an IF fallthrough are standard TM1 idioms but
the exact argument forms were not on the fetched pages (S8 lists only STET/CONTINUE/ConsolidateChildren/ELPAR summaries):
verify on the reference server. Anaplan equivalent: brought-forward/PREVIOUS and Opening/Closing summary methods [S19].
Assert: Jan opening 100 (input), add 10 in Jan -> close 110; Feb open 110, etc.
First period: Prev Month attribute empty -> input opening. Q1: Opening = Jan Opening, Closing = Mar Closing, Additions =
sum. Year opening = Jan opening.
Depth: 120-month roll-forward over 1e6 rows is a chain of 120 sequential dependencies per row: recursion depth
(stack) test. Dependency on prior-year version/year dimension: `PreviousYear` attribute lookup.
Sparsity: Closing is non-zero in every month once opening non-zero ("forward fill"), even with no activity -
the sparse-gap case: movement-driven feeder misses months without movement (needs `['Closing'] => next month's Opening`
chaining feeder in TM1: classic unfed cells bug). Feederless engine must fill these. Test: one addition in Jan,
check closing Feb..Dec = same value, and suppressed zero rows not shown for rows with all-zero balance.
Pitfalls: Q/Year cells doubling balances (sum of closing over months); mixing `N:` and `C:`; rule fed only from Additions.

### UC-27 Straight-line depreciation schedule
Shape: `Assets`: Asset(5k) x Month(120 over 10 years) x Measure{Cost, Start Month idx, Life Months, Residual, Dep, NBV}.
```
['Dep'] = N: IF(AND(DIMIX('Month', !Month) >= ['Start'], DIMIX('Month', !Month) < ['Start'] + ['Life']),
               (['Cost'] - ['Residual']) / ['Life'], 0);
['NBV'] = N: ['Cost'] - (accumulated Dep to date);
```
Asserts: cost 1200, life 12, start Mar -> Dep 100 Mar..Feb next year; total dep = cost - residual; month after life
= 0; start in future -> 0; life 0 -> div by zero guard; mid-life Disposals zero out. Accumulated dep = running sum:
rule `['AccDep'] = N: PreviousAccDep + ['Dep']` or `SUM over months <= current` (use element-level DIMNM loop not available in
rules -> use roll-forward UC-26). Variants: declining balance (`rate * opening NBV`), units of production, tax vs book.
Sparsity: Dep non-zero only within [Start, Start+Life): 5k assets x 60 months avg = 3e5 not 6e5 dense; NBV zero after disposal.
Pitfall: feeding Dep from Cost only in Start month (needs all months in life) -> unfed; capex cube with start date as a *time element*
(attribute type string) vs index.

### UC-28 Capex planning
Shape: Project(300) x Month x Version x Measure{Spend, Capitalised, In Service Date, Dep}. Rules: CIP (construction in progress)
balance until in-service, then transfer to PPE, depreciation begins month after in-service (UC-27). Asserts: sum CIP
transferred = sum spend; in-service month flips the CIP balance to 0 and PPE balance to cost. Capex by asset class via
attribute-driven mapping (`ATTRS('Project', !Project, 'AssetClass')` as the key into a life/method lookup cube).

### UC-29 Loan amortisation
Shape: Loan(50) x Period(1..360) x Measure{Opening, Interest, Payment, Principal, Closing, Rate, Term}.
Annuity payment `P = r*L / (1 - (1+r)^-n)` (monthly r = annual/12).
```
['Payment']   = N: IF(['Rate']=0, ['Principal0'] / ['Term'], ['Principal0'] * ['Rate']/12 / (1 - (1+['Rate']/12)^(-['Term'])));
['Interest']  = N: ['Opening'] * ['Rate'] / 12;
['Principal'] = N: ['Payment'] - ['Interest'];
['Closing']   = N: ['Opening'] - ['Principal'];
['Opening']   = N: IF(DIMIX('Period', !Period)=1, ['Principal0'], DB(prev period 'Closing'));
```
Assert: L=100000, annual 6%, n=12 -> payment 8606.64, month1 interest 500, principal 8106.64; closing after 12 = ~0
(abs < 0.01); sum of interest = 12*pay - L = 3279.7; zero rate; term 1; balloon payment.
Perf: 360 period chain x 50k loans = 1.8e7 cells; recursion depth 360. Pitfalls: rate stored as 6 vs .06; periods
beyond term must be 0, not negative.

### UC-30 Cohort aging (receivables, retention, inventory age)
Shape: Cohort(36 start months) x Age(0..35) x Month; Cohort survivors = initial x retention curve:
```
['Active'] = N: ['Starting'] * DB('Curve', !Age);
['Age'] derived: DIMIX('Month', !Month) - DIMIX('Cohort', !Cohort)
```
Receivables aging buckets (Current, 1-30, 31-60, 61-90, 90+) via an `AgeBucket` alt hierarchy of days element; roll-forward moves a bucket's balance
into the next bucket each month: `['31-60'] = DB(prev month '1-30')`, with write-offs rate per bucket.
Assert: cohort start Jan 1000, curve 100%,80%,60% -> Jan 1000, Feb 800 (age 1 for Jan cohort), Mar 600; aging buckets total
conserved except payments/write-offs; cells for age < 0 (cohort not yet started) are 0.
Sparsity: triangular Cohort x Month (half empty); fed rule: `['Starting'] => DB(... all later months)`.
Pitfall: age computed from DIMIX gives off-by-one at year boundaries when Month and Year are separate dimensions
(use a continuous Period index).

### UC-31 Inventory roll-forward with average cost
Shape: SKU(50k) x Location(50) x Month. `Opening + Purchases - Sales = Closing`; value = qty * weighted average unit cost:
```
['Avg Cost'] = N: IF(['Opening Qty'] + ['Purchase Qty'] = 0, 0,
                    (['Opening Value'] + ['Purchase Value']) / (['Opening Qty'] + ['Purchase Qty']));
['COGS'] = N: ['Sales Qty'] * ['Avg Cost'];
```
Assert: open 10@5, buy 10@7 -> avg 6; sell 5 -> COGS 30; closing 15 qty, value 90; stockout (negative closing) allowed or flagged.
Sparsity: closing qty non-zero across months after any receipt (forward fill) - hard feeder problem. Dense risk 50k x 50 x 12 =3e7.
Variants: FIFO needs layers (cohort dimension) - UC-30; safety stock and reorder: `Order = MAX(0, Target - Closing)` with lead time offset:
`DB(.. DIMNM('Month', DIMIX - LeadTime) ..)`.

---

## Part F. People

### UC-32 Headcount, FTE, hire/leave dates
Shape: `Emp` = Employee(5k-50k) x Month(12-36) x Version x Measure{Hire Date, Leave Date, FTE %, Active FTE, Salary, Cost}.
Employee attributes: HireMonth index, LeaveMonth index (0 = none), Grade, Dept, FTE.
```
['Active FTE'] = N: IF(AND(DIMIX('Month', !Month) >= ATTRN('Employee', !Employee, 'HireIdx'),
                          OR(ATTRN('Employee', !Employee, 'LeaveIdx') = 0,
                             DIMIX('Month', !Month) <= ATTRN('Employee', !Employee, 'LeaveIdx'))),
                      ATTRN('Employee', !Employee, 'FTE'), 0);
['Cost'] = N: ['Active FTE'] * ['Salary'] / 12;
```
Asserts: hire Mar -> FTE 0 Jan-Feb, 1.0 from Mar; leave Aug (inclusive) -> 0 from Sep; partial month proration
(days in month / days in month): `(EOM - hire day + 1)/days`; no hire date -> existing employee (index 0 -> active from Jan);
FTE 0.5; consolidated headcount = count of active (sum of FTE; headcount != FTE - count separate measure `IF(active>0,1,0)`);
department hierarchy sums. Edge: leave before hire (invalid -> 0), hire year beyond model, rehire (two rows).
Sparsity: `Active FTE` is nonzero for ~employees x active months (dense on the Employee x Month grid) while Salary is a single
cell per employee. Feeder: `['Salary'] => ['Active FTE'], ['Cost']` fans salary to 12 months (but the rule is index-based, not data-based).
Pitfall: using Hire Date as a string attribute and comparing with month names; CPI/merit increase effective dates.

### UC-33 Salary bands, benefits, payroll tax
Salary from band: `Band` cube Grade x Step x Year -> min/mid/max. Employee `Salary = DB('Bands', Grade, Step, Year, 'Mid') * compa-ratio`.
Benefits: `Benefits = Salary * DB('Rates', 'Benefits %', Dept)`; employer payroll tax with annual wage cap
(`Tax = rate * MIN(Salary_ytd+current, Cap) - tax already paid`): needs YTD:
```
['Tax'] = N: MAX(0, MIN(['YTD Salary'], DB('Params','Cap')) - ['YTD Salary Prior']) * rate;
```
Asserts: cap 100k, salary 12k/month -> tax on 8 months and a partial 9th (4k), 0 afterwards; merit increase effective Jul; bonus paid in Mar
on prior-year performance; proration by FTE; headcount vacancy planning (unnamed `TBH-` placeholder employees) with start
month assumption. Sparsity: 5-10 measures per employee-month; typical 1e4 employees x 36 months x 15 measures = 5e6 cells.
Pitfall: YTD via DB recursion over months re-reads whole row each cell (O(n^2)) -> engine should cache; time-dimension
`ELPAR` for ytd.

---

## Part G. Time, versions

### UC-34 Time intelligence (YTD/QTD/PY/rolling 12/run-rate)
Shape: Month dimension with alternate hierarchies: `Year` (months), `YTD` virtual? Standard design: a separate `Period Type` dimension
{Month, QTD, YTD, R12, PY Month, PY YTD}; leaf amounts in Month only.
```
['YTD']   = N: IF(DIMIX('Month', !Month) = 1, ['Month'], DB(prev month 'YTD') + ['Month']);   # recursion
# or element-level: ['YTD'] = N: CONSOLIDATE over month children via DB of 'Year'-hierarchy partial sums
['PY']    = N: DB('Fin', ..., ATTRS('Month', !Month, 'PriorYearMonth'), 'Month');
['R12']   = N: sum of 12 prior months via ELPAR walk or a rolling hierarchy;
['Run Rate'] = N: ['YTD'] / DIMIX('Month', !Month) * 12;
```
Asserts (inputs 10..120 step 10 Jan..Dec): YTD Mar = 60; Dec = 780; QTD Q2 May = 4,5,6 months 40+50 = 90; PY Jan 2025 reads Jan 2024;
first year has no PY -> 0; R12 at Feb 2025 = Mar..Dec 2024 + Jan..Feb 2025; run-rate Mar = 60/3*12 = 240.
Time dimension variants: single flat Month dim of 60 + Year; or Year x Month dimensions (then prev-month in Jan is previous Year x Dec - requires
`PreviousYear` attribute, off-by-one bug). Test both.
Sparsity: YTD derived for every month/ every row with any prior activity - forward-fill again. Heavy: R12 over 1e6 rows x 36 months.
Pitfalls: YTD on a consolidated Quarter being a sum of YTDs (double counting) - use C: IF Quarter -> value of last month;
ragged year-ends (fiscal year starts Jul: ELPAR gives a different year); leap years in day-based spreads.

### UC-35 Ragged time dimension (day/week/month/year, weeks spanning months)
Shape: Time(1500 elements: days, ISO weeks, months, years). Hierarchies: Calendar (Day -> Month -> Quarter -> Year), Fiscal weeks (Day ->
Week -> FiscalYear, 4-4-5 pattern), Day belongs to two parents in different hierarchies (alt hierarchy: shared leaves). A week spanning month
end: week 5 (Mon Jan 29 - Sun Feb 4) days split 3/4 across Jan/Feb.
Asserts: week total = sum of 7 days; month total from days is not equal to sum of weeks; weekly -> monthly allocation by day count
(3/7 and 4/7); leaf Day has two parents in separate hierarchies (consolidation along the primary hierarchy `Calendar` is separate from `Fiscal`);
week element count 52 vs 53 in some years; ragged: Month with 28-31 children (unbalanced); `ELLEV` differs among branches (days are level 0, months 1; weeks hung under FiscalYear at
different depth). Rule: `['Daily Rate'] = N: DB('Month', ... month of ATTRS(day,'Month'), 'Budget') / ATTRN(Month, 'Days')`.
Perf: day granularity multiplies cell counts x30; test 5 years x 365 x 1e4 products sparse.

### UC-36 Versions: actual / budget / forecast and variance
Shape: Version{Actual, Budget, Forecast, Prior Forecast, Variance (Act-Bud), Variance %} x others.
```
['Variance'] = N: DB('Fin', 'Actual', ...) - DB('Fin', 'Budget', ...);       # on the same cell using version qualified refs
['Variance %'] = N: IF(['Budget'] = 0, 0, ['Variance'] / ABS(['Budget']));
```
Sign convention: expense variance favourable when actual < budget; use Account attribute `Sign` (+1/-1): `['Fav Var'] = ['Variance'] * ATTRN('Account', !Account, 'Sign')`
or weighted hierarchy. Asserts: rev act 110 bud 100 -> var +10, +10%; cost act 90 bud 100 -> var -10 and favourable +10; budget 0 -> % 0 (no error);
Variance % on consolidation uses consolidated var / consolidated budget. Rule must apply on version elements only: area `['Variance']` is an element of Version -> Variance cells in other versions blank.
Pitfall: `ABS` denominator for negative budgets; variance on rate/ratio accounts (pp difference, not %).

### UC-37 Rolling forecast (actuals to date + forecast)
Shape: Version{Actual, Forecast}, `Last Actual Month` stored in `Control` cube (or attribute on Version) = 4 (Apr).
```
['Rolling Fcst'] = N: IF(DIMIX('Month', !Month) <= DB('Control', 'Rolling', 'Last Actual'),
                         DB('Fin', 'Actual', !Month, ..),
                         DB('Fin', 'Forecast', !Month, ..));
```
Assert: Jan-Apr from Actual, May-Dec from Forecast; moving Last Actual to 5 changes only May cell (incremental recomputation: 1 month x all
rows); Year total = actuals YTD + forecast remainder; forecast could be "full year outlook" = YTD actual + remaining budget scaled:
`FcstMonth = Budget * (YTD Actual / YTD Budget)` (run-rate method) guards 0.
Also horizon rolling (18-month window): Month dimension covers 36 months, `Is In Horizon` rule; close period process (TI) copies the Forecast
months to Actual version (see UC-38) and rolls the control cell.
Pitfall: control cube dependency makes every cell depend on it (changing it invalidates everything) - engine must still do it correctly; performance acceptable if dependency is
per-cell cheap.

### UC-38 Version copy and data transfer
Process semantic: copy Budget -> Forecast for a month range, leaf cells only, skipping rule cells and consolidated; clear target first;
percent adjustment. Asserts: after copy target leaves = source; rule cells unchanged; consolidated sum equal; zero cells removed; copy while
source has strings; copy with a scale (x1.05); copy preserving sparsity (no explosion of dense zeros); copy of 1e7 populated cells within seconds, no materialising full cube
(memory rule: overlays rather than full copies). Test with `CellPutN`-style loops vs bulk copy API.
Also a snapshot ("freeze") of Forecast: Forecast v3 stored, later changes to the Budget must not alter it (values, not rules) - overlay copy-on-write.

### UC-39 Scenarios (what-if) and parameterised drivers
Shape: Scenario dimension{Base, Upside, Downside, Custom}; driver cube Scenario x Driver (growth %, FX shock, inflation); all rule cells
read `DB('Drivers', !Scenario, 'Growth')`. Asserts: switching scenario changes all downstream cells; scenario-specific overrides (STET to keep inputs
in Custom); sensitivity (`+1%` growth -> revenue +x). Perf: 4 scenarios multiply cell count x4 while scenario-by-default cells equal base (sparse sharing: Upside = Base unless overridden).

---

## Part H. Consolidation

### UC-40 Weighted edges and sign conventions
Shape: Account hierarchy: `Net Income` = +Revenue -COGS -Opex +Other Income (weights +1/-1), costs stored positive; or stored with sign and all weights +1 (compare).
Asserts: leaves Rev 100, COGS 60, Opex 25 -> NI 15; weight 0 = excluded child (still reads value alone); weight 0.5 (ownership %, e.g. 60% subsidiary in
consolidation: `Entity` hierarchy with weights .6, 1, 1) -> consolidated contribution = .6 x leaf; fractional weights compose multiplicatively across levels
(parent weight .5 of grandparent weight .5 gives .25); nested negative weights flip twice; `CONSOLIDATECHILDREN`/`ConsolidateChildren('Account')` in rule honours weights;
string consolidations are empty. Edge: element with weights in two hierarchies; leaf with weight to the same parent twice (disallowed).
Pitfalls: -1 weighted parents when spreading into them (sign flip in write-back); weights applied to ratios.

### UC-41 Alternate hierarchies and shared leaves
Shape: Product with primary hierarchy `By Category` (Product -> Category -> All) and alternate `By Brand` consolidations in the same dimension (TM1) -
elements appear in several consolidations. Customer `By Region`, `By Segment`. Asserts: totals match (All Products via Category = via Brand
if the same leaf set) - a test oracle; leaf appears under two parents of the same hierarchy tree: cells do not double count within one consolidation path unless
repeated; adding an element to alt hierarchy only changes that parent total and ancestors; deleting a leaf updates all parents; `ELPAR`, `ELPARN` index order lists all parents;
`ELISANC`, `ELISPAR` correct for alternate paths. Cross-dimension: Anaplan uses separate list hierarchies; Essbase "shared members"; Jedox multiple hierarchies -
the engine should support multiple hierarchies per dimension (Planning Analytics 2.0 feature) or parent-sets in one.

### UC-42 Ragged / unbalanced hierarchies
Shape: Org (Entity) hierarchy with levels of unequal depth: Region -> Country -> City -> Store in one branch; Region -> Store in another; leaf at
level 1 under the root. `ELLEV` per element differs from "depth from root". Asserts: level-based rules (`ELLEV(...)=0` leaf test) work independent of depth;
consolidation unaffected; `DIMIX` / `ELPAR` correct; views at "level 0 only" return all leaves regardless of depth; parent-child (self-referencing) import where a
node is both consolidated and has a stored value is not allowed (consolidated cells never hold stored values - a test: writing to consolidated element triggers spread, not storage).

### UC-43 Intercompany elimination
Shape: `IC` = Entity(30) x Partner(30, same list) x Account(IC Receivable, IC Payable, IC Revenue, IC Cost) x Month. Elimination entity `Elim` with rules:
```
['Elim', 'IC Receivable'] = N: -(sum over entities of DB('IC', e, 'AllPartners', 'IC Receivable')) ;  # uses consolidated partner member
```
Typical design: Partner dimension includes `No Partner`; group consolidation = sum of entities + `Elim`; eliminated total of IC accounts = 0.
Asserts: A sells to B 100: A: IC Revenue 100 Partner=B; B: IC Cost 100 Partner=A; Elim -100/-100 -> group revenue excludes IC; mismatches (A says 100, B says 98) -> difference
account `IC Mismatch` = 2 for investigation; IC across currencies translated first; partner = self invalid -> flagged.
Sparsity: Entity x Partner square = 900 x accounts; real non-zero 1-5%. Fed: `['IC Revenue'] => ['Elim','IC Revenue']` with partner mapping - the common
unfed-elimination bug. Alt: eliminations in a *separate* `Elim` entity element vs in an `Elim` version.
Pitfall: elimination rule on consolidations only sees C: and must exclude the Elim itself (avoid recursion).

---

## Part I. Sparsity, size, performance

### UC-44 Typical model sizes (for benchmark generators)
Observed ranges quoted by practitioners (order-of-magnitude, general practitioner knowledge, not verified on the web):
| Model | Dimensions | Populated cells | Notes |
|---|---|---|---|
| Opex budget | CostCentre 200-2k x Account 100-500 x Month 12-36 x Version 3-8 | 1e5 - 5e7 | densities 1-10% |
| Revenue (product-customer) | Product 1e3-1e5 x Customer 1e3-1e6 x Month 12-36 | 1e6 - 1e9 sparse | 0.01-1% of the combination space; cubes tens of GB |
| Headcount | Employee 1e3-1e5 x Month 12-60 x Measure 10-50 | 1e6 - 1e8 | dense by employee-month |
| P&L consolidation | Entity 10-500 x Account 300-3k x Month 12-60 x Version 3-8 x Currency 1-30 | 1e6 - 3e8 | FX multiplies cells |
| Rates | Currency 10-200 x Month 36-120 x Type 3 x Version 3-8 | <1e6 | tiny, dense |
| Dimensions | element counts of 1e5 - 1e7 common for Customer/Product/SKU; 1e6+ for Customer | | deep hierarchies up to 8-12 levels; 1-5 children per node avg 10-200 |
Planned performance expectations cited by users: interactive view retrieval < 1-2 s for 1e4-cell slices; consolidation of a top-level cell over 1e6 leaves < ~100 ms warm
(cache), a few seconds cold; saving a leaf write returns < 100 ms; spread at top level 1e5 leaves < 2 s; model load of 1e8 cells 1-10 min; feeder evaluation at load is the
dominant load cost (feederless engine's benefit); rule recalculation after dimension change should not require full reload; calc caching ("stargate views") required.
Benchmarks to include: bulk load 1e7 cells; random leaf read 1e6 ops; random consolidated read; top consolidated read with N:C rules; write then read invalidation; spread; copy; zero-suppressed view of a 1e9 key space.

### UC-45 Sparse vs dense dimension patterns
Patterns for tests: (a) *sparse*: Customer x Product (both large, few combos) - stored cells ~ transactions; (b) *dense*: Month x Version x Measure - each populated key
usually has all 12 months; (c) *semi-dense*: Account x CostCentre where each CC uses 10% of accounts; (d) ordering sensitive: engine must not perform cross-product
iteration of any dimension of size > 1e4. Assertions for correctness invariants under any internal dimension ordering: same results when dimension order in the cube is
permuted (a metamorphic test: build same cube with permuted dimension order and compare all values); results stable with element insertion order.

### UC-46 Feeder behaviour the engine must emulate by sparse discovery
Cases a fed engine historically needs a feeder for; the feederless engine must produce identical visible values: (1) consolidation over rule-derived leaves (UC-01..UC-26);
(2) cross-cube DB references (feeder from source cube to target - UC-03, UC-22, UC-43); (3) forward-fill (UC-26, UC-30, UC-31, UC-34 YTD); (4) conditional feeders (UC-02 attribute-driven);
(5) feeding strings (`FEEDSTRINGS`); (6) `STET` fallbacks; (7) rule referencing the same cube at a different element in a different dimension. Pitfalls recorded: **underfeeding** gives wrong consolidated totals (silent), **overfeeding**
gives memory blow-up and slow reads (ratio fed cells / populated cells >> 1 suggests it) [S4][S5]; feeders needed on leaf-level rule cells only, C-level rules need none except when the consolidated cell has no
populated children [S4][S5]. Test the equivalence: for each case compute with a brute-force oracle (evaluate every key in the cross product on a tiny cube) and compare to the engine.

### UC-47 Rule dependency, recursion and cycles
Cases: (a) chain depth 360 (UC-29), no stack overflow; (b) cyclic definition `['A']=['B']; ['B']=['A']` -> deterministic error cell, not a hang;
(c) self-reference via consolidation: `['Total'] = N: ConsolidateChildren(...)` where leaves depend on the Total (cycle across hierarchy); (d) cross-cube cycle (cube A DB to B DB to A) at different cells (legal; not a cycle if different keys);
(e) rule that reads a cell it sits on with STET; (f) invalidation fan-out from one input: assert that after writing a single input, recomputation touches only dependents (counter test);
(g) dependency on attributes (ATTRS/ATTRN), on element existence (DIMIX), and on hierarchy structure (ELPAR/ELLEV/ELCOMP): changing hierarchy must invalidate dependent cached cells.

### UC-48 Rule function semantic tests (unit)
Function | Cases
---|---
`DB(cube, e1..en)` | wrong arity error; nonexistent element -> error value (document); string cell returned in numeric context -> 0
`DIMIX(dim, el)` | 1-based; non-member 0; alias accepted?; consolidated element ok
`DIMNM(dim, i)` | i=0 or > n -> ''; stable order
`ELPAR(dim, el, i)` | primary parent order; roots -> ''
`ELPARN(dim, el)` | count of parents; 0 for roots
`ELLEV(dim, el)` | 0 leaves; 1 for parents of leaves; max for root
`ELCOMP/ELCOMPN` | child by index; count
`ELISPAR/ELISANC/ELISCOMP` | direct vs ancestor
`ELWEIGHT` | declared weight on that parent-child edge; 0 if not a child
`ATTRS/ATTRN` | missing attribute error? returns '' / 0; alias lookup; numeric attr via ATTRS -> string repr
`CONSOLIDATECHILDREN(dim)` | sum of children values with weights, evaluating child rules
`STET` | keep stored value; `CONTINUE` | defer to next rule; `UNDEFVALS` | cell undefined
`IF/AND/OR/NOT` | `&`, `%`, `~`; `@=`, `@<>`; string compare case policy
`ABS,MAX,MIN,ROUND,INT,SQRT,LN,EXP,^`, `MOD`, `SIGN` | rounding .5 up (away from zero?), negative modulus, `0^0`, `LN(0)` error
`TODAY/NOW/DAYNO` | date arithmetic (serial day numbers) for hire/leave days
`TIMST/TIMVL` | string/int conversions (`TIMVL(2025-03-15, '\Y')`)
`SUBST/SCAN/LONG/CODE/TRIM/UPPER/LOWER/FILL` | strings used in key construction

---

## Part J. Other-tool comparisons (modelling idioms to inherit)

### UC-49 Anaplan-style line-item modules (idiom check)
Line items with formulas (`Revenue = Volume * Price`), `SUM` via mapping modules, `LOOKUP`, `TIME` functions (`PREVIOUS()`, `OFFSET(..)`, `CUMULATE`,
`MOVINGSUM`), `SELECT`, `IF`, versions via `Version` dimension. Tests: `OFFSET` as roll-forward UC-26, `CUMULATE` as YTD (UC-34), `MOVINGSUM(12)` as
R12, `SUM`/`LOOKUP` modules between different dimension sets as DB with attribute (UC-02/03). Summary methods per line item (sum / average / opening / closing) map to UC-19
`C:` rules - make "time consolidation method per measure" a first-class test: Balance=Closing, Flow=Sum, Rate=Average.

### UC-50 Essbase / Oracle EPM idioms
Member formulas, `@PRIOR`, `@SUMRANGE`, `@ANCESTVAL`, dynamic calc, two-pass calc, `@XREF`, time-balance properties (First/Last/Average), account types (Expense flips sign in variance),
`@ALLOCATE` / `@MDALLOCATE` with basis and rounding, Simplified Multicurrency (rates Average/Ending/Historical) [S4][S5]. Map: time balance = UC-19, variance reporting = UC-36,
allocate = UC-11/14, multicurrency = UC-22. Rounding in allocate: results sum exactly to source (allocation residual to the largest or last member) - test with 3 members x 100/3.

### UC-51 Jedox / OneStream / Board / Pigment / BPC idioms
Jedox: rules with `PALO.DATA`-style cross-cube refs, rate cubes [S4][S5], "NOT (..)" markers; OneStream: Business Rules, Scenario Types, FX with `Local->Translated`, ownership % consolidation
(Percent Consolidation, Percent Ownership) = UC-40 fractional weights, Intercompany matching = UC-43; Board: "Data Models" with dynamic-driver allocation [S4][S5] = UC-11; Pigment: formula-based
metrics with `PREVIOUS`, `SHIFT`, `CUMULATE`, `ITEM`; SAP BPC: Account dimension with `ACCTYPE`, `RATETYPE`, `FX conversion` via Rate model, Business rules for carry forward ("opening balance ="
prior year closing) = UC-26.

---

## Part K. Cross-cutting edge-case checklist (apply to every UC)
1. Empty cube, empty element lists, 1 element; dimension of 1e6 elements with one populated.
2. Zero-valued stored vs absent; negative values; very large (1e15) and tiny (1e-12) values; NaN/Inf must never be stored (division by zero guarded).
3. First and last period; year boundary; leap day; 53-week year.
4. Elements without attributes; attributes changed after data load; aliases equal to another element's name (reject).
5. Element deleted/renamed with rules referencing it: rule compile error behaviour is defined (rule disabled or cell error).
6. Consolidated element with 1 child, 0 children (leaf by definition), child weight 0.
7. Version/other dimension where rule applies only to certain elements; rule order (first match wins); rule on a consolidated element mixed with N: on its children.
8. Write to a cell then rule changes then read (rule reload invalidates the cache); concurrent reads during write (snapshot consistency).
9. Big write batch (1e6 puts) followed by single consolidated read; read-your-writes.
10. Metamorphic: permute cube dimension order; permute element order; split/merge versions; same answers.
11. Determinism: floating point sum order may differ; asserts use relative tolerance 1e-9, but exact for integer-valued data.
12. Security/ownership of cells (locked cells skipped in spread, read-only cube) as per UC-07/09.

---

## Part L. Pitfall summary (frequently reported by modellers)
- Overfeeding (feeding zero-result cells; feeding from dense measure) -> memory growth, slow queries; underfeeding -> wrong totals, silent [S4][S5].
- Feeders wanted at leaf rule cells only; not needed for C: rules except no-populated-children case [S4][S5].
- `N:` vs `C:` vs unqualified: unqualified rule on a ratio is consolidated by rule (correct), `N:` on a ratio = sum of ratios; `C:` over an input leaf is fine.
- String vs numeric cells: string rule cells need S: and cannot go to numeric measures; ATTRS (string) used in numeric math silently coerces/zeros.
- Recursion: rules referencing themselves via consolidation; very long chains hit depth limits; circular references reported as an error.
- Rates: direction, missing rates become zero silently (use a check cube); converting consolidated cells.
- Time: Jan previous month lookup across years; YTD on consolidated quarters; weeks across months.
- Spreading: onto sparse cells, onto rule cells (skipped), proportional with zero base, sign mixing.
- Rule on consolidation with weights: weights applied twice if the rule uses ConsolidateChildren on a weighted hierarchy and the user also applied the weight.
- Cross-cube DB to a consolidated target in another cube can be slow (cold calc) - cache and invalidate on dependency changes.
- Attribute lookups not tracked as dependencies -> stale results after attribute edits.
- Dimension-order tuning (large first) affects load/perf in the original product: feederless engine should be order-insensitive.

---

## Part M. Additional use cases revealed by the sources (UC-52 .. UC-83)

### UC-52 SKIPCHECK / zero-handling and the consolidated rule functions
Rules `ConsolidatedAvg/Count/Max/Min/CountUnique(cube, flag, area)` take a flag; flag 1 applies weighting, and zero cells are
included or ignored depending on the ignore-zero setting. IBM documents that with SKIPCHECK the sparse algorithm skips zero cells,
which was wrong when zeros must be counted; the fix (2.0.7) bypasses the sparse algorithm in that case [S12][S10].
Test: 3 children 10, 0, 20 -> average with zeros included = 10, ignoring zeros = 15; absent cell counted as 0 when the flag says
include; weights 1 and 2 with weighting flag on -> weighted result.
Sparsity: feederless engine has no SKIPCHECK; "ignore zeros" means "ignore absent/zero cells"; included-zeros must enumerate
children without materialising the cross product. Pitfall: results depend on skipcheck/feeder state in the original product; the
engine must define one deterministic behaviour.

### UC-53 Rule ordering: first match wins, least- to most-restrictive
IBM: with several statements on the same area the first applies, so order from least restrictive to most restrictive. Source
example: `['Price']=N:DB('PriceCube',!actvsbud,!region,!model,!month);` followed by `C:['Sales']\['Units']*1000;` [S10].
Test: swap an unqualified and a qualified rule and assert different results; overlapping areas where the earlier wins. Jedox says
likewise that a later rule on an overlapping target area is no longer effective [S14]. CONTINUE lets the next matching statement
in the same intersection evaluate [S8][S7].

### UC-54 N: after the equals sign in allocation rules
Practitioner guidance: put `N:` after the `=` in allocation rules so values consolidate correctly through every hierarchy; C:-only
rules are rare except KPI ratios back-calculated at every level [S37]. Test: the same allocation with and without `N:`; the
unqualified version recomputes shares on consolidated cells (consolidated share x consolidated cost != sum of leaf allocations).
Assert the N: version equals the leaf sum and the unqualified one does not.

### UC-55 Time control cube: actual vs forecast flag (relative time)
A hidden time/relative-time control cube flags which months are actual vs forecast; a reporting-cube N-level rule looks it up [S25].
Shape: `TimeCtl` = Month x Measure{Is Actual}; `Control` = {Last Actual Month}.
```
['Is Actual'] = N: IF(DIMIX('Month', !Month) <= DB('Control', 'Last Actual'), 1, 0);
['Data']      = N: IF(DB('TimeCtl', !Month, 'Is Actual') = 1, DB('Fin', 'Actual', !Month, ...), DB('Fin', 'Forecast', !Month, ...));
```
Assert: Last Actual 4 -> 5 flips only May; recomputation touches only May cells. Pitfall: the control read becomes a dependency of
every cell (UC-37).

### UC-56 Previous-month attribute and YTD first-month branch
Forum pattern: running YTD = month value in the first period of the year, otherwise prior YTD + month, via DB with DIMNM/DIMIX or a
`Previous_Month` attribute read with ATTRS [S24]. Reported bug: YTD is zero in the first month of the fiscal year when the
first-month branch is missing [S24]. Test the element-order and attribute implementations give identical YTD; test a July fiscal start
(first-month branch keyed on a `FY Start` attribute, not on January).
```
['YTD'] = N: IF(ATTRN('Month', !Month, 'FY Start') = 1, ['Month'],
                DB('Fin', ..., ATTRS('Month', !Month, 'Prev Month'), 'YTD') + ['Month']);
```
Pitfall: order reliance breaks when months are inserted; Cubewise says DIMIX comparisons are valid only if element order is
guaranteed not to change [S7].

### UC-57 Rolling-12 and separate Year / Month dimensions
With separate Year and Month dimensions, continuous spans such as the previous 12 months are hard to view [S24]. A rolling-12 rule
therefore needs one continuous Month dimension or a rolling-window consolidation re-parented by a process each close. Test: R12 at
Feb-2025 = Mar-24..Feb-25; re-parenting after close changes only R12 cells; both layouts give the same value. No TM1 rolling-12
rule was found on the web; the hierarchy-based version is the testable form.

### UC-58 Workforce planning: existing vs new employees, action dates, +1/-1 movements
IBM workforce blueprints separate existing employees (status updated as changes occur) from new-hire forecasts; leave actions are
driven by Action Date-Start and stopped by Action Date-End [S23]. Jedox records headcount changes as +1 (employment) / -1 (leave)
and FTE changes such as +0.5 for a 50% hire, with salary computed from FTE and full-time base salary [S23].
Shape: `Actions` = Employee x Month x {HC Change, FTE Change}; `Workforce` = running sums.
```
['HC']          = N: DB('Actions', !Employee, !Month, 'HC Change')
                     + IF(ATTRS('Month', !Month, 'Prev Month') @= '', 0, DB('Workforce', !Employee, ATTRS('Month', !Month, 'Prev Month'), 'HC'));
['Salary Cost'] = N: ['FTE'] * ATTRN('Employee', !Employee, 'Base Salary') / 12;
```
Assert: hire (+1) Mar, +0.5 FTE change Jun, leave (-1) Sep -> HC 0,0,1,1,1,1,1,1,0,...; placeholder `TBH-n` vacancies carry a planned start;
an end-dated suspension returns to active at the end date. Perf: same forward-fill as UC-26.

### UC-59 Version blending (Jedox "Actual Months")
Jedox: an Actual Months attribute (a number) says how many months are actual; the rule shows the Actual version for those months and
the plan otherwise [S38]. Equivalent of UC-37 driven by an attribute on the Version element instead of a control cell:
`ATTRN('Version', 'Blend', 'Actual Months')`. Changing the attribute must invalidate dependent cells (attribute-dependency tracking).

### UC-60 Time-balance properties First / Last / Average
Essbase [S15]: no time balance -> sum (Qtr1 = 11+12+13 = 36); First -> Jan (20/25/21 -> 20); Last -> Mar (25/21/30 -> 30); Average ->
mean (20/30/28 -> 26). Valid on the Accounts dimension only. Test a per-measure time-consolidation mode in the engine (the
declarative equivalent of UC-19 rules): assert the four rows exactly.

### UC-61 Skip missing / skip zero in time balance
Essbase: by default missing and zero values are NOT skipped; `Last, Skip Missing` over Jan 60, Feb 70, Mar missing -> Qtr1 = 70 (last
non-missing). Average with Skip Missing is inaccurate for grandparents because they sum child averages, unless the member is dynamic
calc or two-pass [S15]. Test: skip vs include variants of Last and Average; assert that a Year computed from Quarter averages differs
from Year computed from months when months are missing, and that the engine computes Year directly from leaves.

### UC-62 Formula overrides time balance; two-pass ratios
Essbase: if a member has a formula, its time-balance property is ignored [S15]; two-pass tagging makes ratio members calculate after
the first aggregation pass [S15]. Engine analogue: a rule on a measure beats the default time-consolidation mode, and ratios are
evaluated after consolidation (UC-17). Test that a ratio is a ratio of sums, not a sum of ratios, in both definition orders.

### UC-63 Allocation rounding residual
Essbase @ALLOCATE has a rounding parameter and a second pass that makes rounded values sum to the allocation: four identical shares of
333 with 1000 to allocate give 334 for the first cell [S16]. Rounding errors can alternatively go to the lowest allocated value, or are
discarded when no error option is given; @MDALLOCATE has the same options; ASO adds highest/lowest/location placement [S16].
Test: 1000 over three equal shares at 0 dp -> 334/333/333 (sum 1000); round-to-lowest variant; discard variant (sum 999).
Pitfall: unrounded fractions accumulate in downstream rate calculations.

### UC-64 Allocation methods: share (by basis) vs spread (even)
Essbase: share allocates in proportion to a basis, spread divides evenly across the target region [S16]. Board: allocation with a
dynamic driver, where the allocation key is itself a dimension, share = driver / total driver, and users are alerted when a source has no
matching target [S32]. Test: zero basis for all targets (nothing allocated, unallocated alert cell), negative basis, basis for only some
targets, allocation key chosen per source via attribute.

### UC-65 Percent ownership, minority interest (NCI)
OneStream: ownership percentage held on the entity or in an ownership cube; minority-interest P&L proposed as net income x
(1 - ownership) for non-controlling entities [S17]. Contribution to group = ownership x leaf (UC-40 fractional weights).
Assert: 60% subsidiary with NI 100 -> group share 60, NCI 40, total 100; ownership changing mid-year (period-dependent ownership).
Pitfall: applying ownership to balance sheet and P&L inconsistently.

### UC-66 Elimination by hierarchy position vs percent consolidation
OneStream: standard elimination uses entity hierarchy position and ignores percent consolidation; the org-by-period algorithm also checks
percent consolidation on each relationship, and zero percent means the IC partner is not treated as a descendant [S17]. Elimination
entries belong only in groups containing both entity and partner (first common parent) [S28]. Test: A (100%) and B (0% consolidation)
with an IC balance between them is or is not eliminated per algorithm. Reported pitfall: zero percent consolidation with equity
ownership not writing eliminations [S17].

### UC-67 Intercompany plug / difference account
HFM: a plug account holds the difference between two intercompany accounts after elimination; BPC keys elimination on the partner
dimension (no dedicated IC accounts needed) and posts at the first common parent [S28]. Test: A receivable 100 vs B payable 98 ->
eliminate 98, plug 2; partner outside the group is not eliminated; group IC accounts net to the plug only. Extends UC-43.

### UC-68 CTA as the balancing plug; recycling on disposal
Rates: balance sheet at closing, P&L at average, equity at historical; three rates leave translated books out of balance and the
residual is CTA = translated assets - translated liabilities - translated equity (excluding CTA) [S18]. Under the current-rate method CTA
bypasses P&L into OCI/equity and accumulates; on disposal of the subsidiary it is recycled to P&L [S18]. A monthly average can be
distorted by a large transaction; some firms reconcile to a YTD average [S18].
Test numbers: local assets 200 at closing 1.05 = 210; liabilities 80 -> 84; equity 100 at historical 1.00 = 100; net income 20 at
average 1.10 = 22; equity incl. NI = 122; CTA = 210 - 84 - 122 = 4; next-period CTA movement = change of CTA; disposal moves CTA
to P&L and leaves equity CTA 0. Sparsity: CTA exists only for entities whose currency differs from reporting.

### UC-69 Working-capital drivers (DSO / DPO / DIO)
Days are assumptions; balances derive from revenue or COGS: AR = DSO x revenue / 365, AP = DPO x COGS / 365 (denominator COGS vs
purchases must be stated), inventory = DIO x COGS / 365; CCC = DSO + DIO - DPO [S29].
Test: annual revenue 36500, DSO 30 -> AR 3000; DSO +10 -> AR +1000; monthly basis uses actual days (28/29/30/31 edge).
Pitfall: annual days / 12 vs actual days in month.

### UC-70 Indirect cash flow and balance check
Indirect CFO = net income + depreciation - increase in AR - increase in inventory + increase in AP [S29]; closing cash = opening cash +
CFO + CFI + CFF (a UC-26 roll-forward); balance check assets - (liabilities + equity) = 0 after translation (UC-68).
Test: NI 100, dep 20, AR +30, Inv +10, AP +15 -> CFO 95; every model change keeps the check cell 0.
Dependency pattern P&L -> balance sheet -> cash -> interest -> P&L is circular when interest uses average cash; break it with
opening-balance interest or iteration; otherwise the engine reports a cycle (UC-47, UC-80).

### UC-71 Rule-performance equivalence tests
Cubewise benchmarks (2.0.7, }StatsByRule): two rules with CONTINUE about 40% faster than one rule with nested IFs; ATTRS/ATTRN replaced
by DB on the attribute cube about 70% faster; DIMIX comparisons up to 50% faster; ELPAR about 60% faster than ELISPAR/ELISCOMP on
dimensions under 100k elements (DB faster above); short form `['element']` about 40% faster than full DB; `['dim':'element']` about
10% faster [S7]. Semantic test (the engine must return identical values for each rewrite): nested IF vs CONTINUE; ATTRS vs DB on the
attribute cube (DB returns an alias only when populated, ATTRS falls back to the principal name [S7]); DIMIX vs name comparison; short
vs full DB. These pairs are also a ready benchmark baseline.

### UC-72 Anaplan mapping direction: LOOKUP vs SUM
Rule of thumb: mapping table holds the target list and maps to a source list-formatted item -> LOOKUP; reverse -> SUM; avoid SUM and
LOOKUP in one line item, use an intermediate item [S20]. Engine mapping: attribute lookup (UC-02) vs aggregation by parent (UC-41).
Test: Product -> Category mapping: category revenue by SUM equals the sum over products; price by LOOKUP per product; combined
formula equals the same via an intermediate measure.

### UC-73 Line-item subsets and variance by mapping
Anaplan line item subsets turn a module's line items into a list so another module can map actual/forecast with SUM for variance
analysis [S21]. Engine mapping: a measure-subset dimension. Test: a Variance cube reads Actual and Forecast measures through the
subset; adding a measure adds a row without changing rules.

### UC-74 Anaplan opening/closing: first-period existence
Brought-forward via PREVIOUS; first period tested with OFFSET existence of a prior period; Opening/Closing Balance summaries do not work
on custom "fake" time; PREVIOUS is faster than CUMULATE over long ranges because of the number of reads [S19]. Test the first-period
guard (UC-26) when the time dimension has holes; benchmark a 120-period chain by prior-period reference vs a running-sum scan.

### UC-75 Cumulate circularity
Anaplan: Closing = Opening + CUMULATE(entries) errors with a circular reference when Opening depends on prior Closing [S19]. Engine
analogue: a running sum over all prior months of a measure that itself depends on the roll-forward. Test deterministic cycle
detection at cell level (cells outside the cycle still compute).

### UC-76 Jedox markers and the data-driven engine
Markers (`[[ ]]`) tell the older engine to calculate a target only when a marked source is non-zero; valid only if the rule returns 0
when all marked arguments are 0; marker arguments must be constants/variables; IF branches should be consistent; in 25.x the
data-driven engine mostly ignores markers [S13][S14]. For the feederless engine markers are irrelevant, but a compat dialect should
parse and ignore them. Test: `['Turnover'] = B: ABS([['Quantity']] * ['Price'])` equals the unmarked rule on data including Quantity 0.
Counter-test: a rule that does not return 0 for zero marked arguments (e.g. `[['Qty']] + 5`) differs in the marker engine by design;
the engine follows the unmarked semantic.

### UC-77 Overlapping rule targets
Jedox: a later rule on the same or an overlapping target area is not effective [S14]; TM1: first matching statement wins (UC-53).
Partial overlap test: rule 1 covers Product A,B; rule 2 covers B,C -> A and B use rule 1, C uses rule 2.

### UC-78 Data-copy process semantics (Bedrock-style)
Bedrock `}bedrock.cube.data.copy` takes a filter defining the source area, multiple source-to-target mappings and an optional scaling
factor; the intercube twin copies between cubes with different dimensions; both can be threaded via RunProcess [S22]. Test (feeds UC-38):
copy Budget -> Forecast with filter Month in May..Dec, mapping Region EMEA -> EU, scale 1.05; intercube copy dropping a dimension via
a constant; threaded copy equals serial copy; rule and consolidated cells not copied; zeros not materialised.

### UC-79 Conditional-feeder staleness (zero to non-zero)
TM1 detail: unless ReevaluateConditionalFeeders is enabled, feeders on numeric cells run only when a cell changes from zero to non-zero
[S26]. The feederless engine has no such staleness: after a numeric change that flips an IF branch, results must follow.
Test: `['Revenue'] = N: IF(['Volume'] > 100, ['Volume'] * ['Price'], 0)`; Volume 99 -> 101 -> 98; Revenue and consolidated totals follow
without reload.

### UC-80 Circular references surface as errors
Reports: a circular reference halts evaluation with blank/inconsistent values; a circular feeder over cells holding data can overflow the
stack [S26]. Engine requirement: deterministic error for the cycle, siblings unaffected, no crash; long but acyclic chains (UC-29, 360
deep) still succeed. Test both in one cube.

### UC-81 Resource-driver costing (bank blueprint)
IBM cost-transparency blueprint: GL resources are split by a resource driver to activities, then to products/customers [S35].
Shape: GL Account(500) x ResourceDriver x Activity(80) x Month; as UC-15 with a driver per GL account chosen by attribute.
Test: two accounts with different drivers; account with no driver -> unallocated pool reported; full-absorption conservation.

### UC-82 Sparse cross-product rule: never enumerate unfed targets
After a rule is added the original engine stops skipping empty cells unless feeders mark which rule cells matter; feeders are needed for
leaf rule cells, C-level rules need none except when a consolidated cell has no populated children, and overfeeding (zero results that
are still fed) slows consolidation [S4][S5][S6][S27]. IBM diagnostics: ratio of fed cells to populated numeric cells, and removing
SKIPCHECK to test whether feeders are the problem [S4][S6]. Rule cells are virtual (memory only while in use) while feeders persist [S11].
Benchmark: memory and query time of UC-01 with 1% price coverage; peak memory scales with non-zero cells, not with the cross product.

### UC-83 Spread: rule-conflict error and replace-not-add semantics
Collects UC-07/UC-09 assertions backed by IBM: proportional spread replaces existing values (cannot add/subtract); spreading onto rule
cells errors; `P<>100` semantics; `LR` vs `LS` populated-leaf variants; `SL`/`GR` single-line restriction [S9][S11]. Test table: each code
on a 3x4 leaf grid with one rule cell and one empty cell, asserting results and which cells are touched.

---

## Part N. UC to source index
- UC-01..05: S10, S8. UC-06/14/63/64: S16, S32. UC-07/09/83: S9, S11, S33. UC-10: S12.
- UC-11/12/13/15/16/81: S30, S32, S35. UC-17/18/52/53/54: S10, S12, S8, S37.
- UC-19/26/60/61/62: S15, S19, S24, S25. UC-22/23/68: S1, S2, S18. UC-27..31: general practice (no TM1 web source found).
- UC-32/33/58: S23. UC-34/55/56/57/59: S24, S25, S38. UC-36/37: S3, S25. UC-38/78: S22.
- UC-40/41/42: S8, S17. UC-43/65/66/67: S17, S28. UC-44/45: general practice.
- UC-46/47/79/80/82: S4, S5, S6, S11, S26, S27. UC-48/71: S7, S8. UC-49..51, 72..77: S13, S14, S15, S16, S19, S20, S21.
- UC-69/70: S29.

Function syntax as found on fetched pages (verify the rest on the reference server):
- `ConsolidateChildren(DimName1, DimName2, ...)`: sum of immediate children; weight handling and child rules not stated [S8].
- `ELPAR`: the Cubewise benchmark uses `ELPAR(dimension, element1, 1) @= element2` [S7]; a hierarchy-aware listing gives
  `ElPar(dimension, hierarchy, element1, element2)` described as a parent test [S8]. The two conflict: pin on the reference server.
- `ELLEV(dimension, element)`, `DIMIX(dimension, element)`, `ELWEIGHT(dimension, parent, child)`, `ATTRS(dimension, element, attribute)`
  string, `ATTRN` numeric, DB can return either [S7][S36].
- STET cancels the rule for the cell; CONTINUE lets a subsequent rule within the same intersection execute [S8].

---

## Sources
Tags used in the text. About 27 searches were run; pages marked (F) were fetched and read, others rest on search-result excerpts only.
- S1 IBM TM1 Rules guide (exchange rate within a cube, DB, lookup cube): https://www.ibm.com/docs/en/SSD29G_2.0.0/com.ibm.swg.ba.cognos.tm1_rul.2.0.0.doc/tm1_rul.pdf
- S2 IBM Planning Analytics FX model sample: https://public.dhe.ibm.com/software/data/sw-library/cognos/mobile/PA/documents/IBM_Planning_Analytics_Solution_FXModel.pdf
- S3 IBM Rolling Forecast and Planning artifact: https://public.dhe.ibm.com/software/data/sw-library/cognos/mobile/PA/documents/TM1RollingForecastandPlanningArtifact.pdf ; https://public.dhe.ibm.com/software/data/sw-library/cognos/mobile/PA/documents/TM1RollingForecastandPlanningArtifact2.pdf ; Financials accelerator https://public.dhe.ibm.com/software/data/sw-library/cognos/mobile/PA/documents/FinancialsSolutionAcceleratorOverview.pdf
- S4 IBM community, designing feeders / overfeeding ratio: https://community.ibm.com/community/user/businessanalytics/blogs/charlie-le/2017/09/05/design-feeders-to-maximize-performance-for-your-tm1-model
- S5 IBM support, sparse consolidation and rule-derived leaves must be fed: https://www.ibm.com/support/pages/node/6194685
- S6 Cubewise, finding overfeeding: https://cubewise.com/blog/how-to-find-out-where-you-overfeed-and-fix-it ; conditional feeders https://cubewise.com/blog/mastering-conditional-feeders-in-tm1 ; feeder troubleshooting https://code.cubewise.com/blog/troubleshooting-feeders-in-tm1-with-emojis/
- S7 (F) Cubewise, 7 tips to writing faster rules (benchmarks): https://code.cubewise.com/blog/7-tips-to-writing-faster-ibm-tm1-and-planning-analytics-rules/
- S8 (F) Cubewise function pages: ELPAR https://consulting.cubewise.com/tm1-function-for-rules-elpar/ ; ConsolidateChildren https://edu.cubewise.com/tm1-function-for-rules-consolidatechildren ; STET https://cubewise.com/tm1-function-for-rules-stet/ ; CONTINUE https://consulting.cubewise.com/tm1-function-for-rules-continue/ ; ELLEV https://cubewise.com/tm1-function-for-rules-ellev/
- S9 (F) IBM data spread shortcuts: (vendor documentation: Planning Analytics Workspace, data entry and spreading)
- S10 (F) IBM, Calculating an Average Price (N: / C: example): https://www.ibm.com/support/knowledgecenter/SSD29G_2.0.0/com.ibm.swg.ba.cognos.tm1_dg_dvlpr.2.0.0.doc/t_calculatinganaverageprice_n70ce2.html ; guidelines for rules statements https://www.ibm.com/support/knowledgecenter/en/SS9RXT_10.2.2/com.ibm.swg.ba.cognos.tm1_dg_dvlpr.10.2.2.doc/c_tm1_dev_adcal_guidelines_writingtm1_rules_statements.html
- S11 IBM APAR, CellPutProportionalSpread on rule cells; TI function page: https://www.ibm.com/support/pages/apar/PI39017 ; https://www.ibm.com/support/knowledgecenter/en/SSD29G_2.0.0/com.ibm.swg.ba.cognos.tm1_ref.2.0.0.doc/r_tm1_ref_tifun_cellputproportionalspread.html ; proportional spread (vendor documentation: Planning Analytics Workspace, data entry and spreading)
- S12 IBM technote, consolidated functions and SKIPCHECK: https://www.ibm.com/support/pages/node/3117345 ; Cubewise SKIPCHECK https://cubewise.com/tm1-function-for-rules-skipcheck/
- S13 (F) Jedox markers: https://knowledgebase.jedox.com/jedox/in-memory-db/markers.htm
- S14 Jedox rule engines and business rules: https://knowledgebase.jedox.com/jedox/in-memory-db/rule-engines.htm ; https://knowledgebase.jedox.com/jedox/in-memory-db/rules-overview.htm ; https://knowledgebase.jedox.com/jedox/in-memory-db/rule-engine-data-driven.htm
- S15 (F) Oracle Essbase time balance First/Last/Average, skip options: https://docs.oracle.com/en/database/other-databases/essbase/21/essdm/calculating-first-last-and-average-values.html ; https://docs.oracle.com/cd/E36352_01/epm.1112/esb_dbag/dcatimse.html
- S16 Oracle Essbase @ALLOCATE / @MDALLOCATE: https://docs.oracle.com/en/database/other-databases/essbase/21/esscq/allocate.html ; https://docs.oracle.com/en/database/other-databases/essbase/21/esscq/mdallocate.html ; https://docs.oracle.com/en/database/other-databases/essbase/21/essdm/allocate-values-dimension.html
- S17 OneStream community threads (percent ownership, elimination): https://community.onestreamsoftware.com/discussions/Reporting/percent-ownership-in-cube-view/8482 ; https://community.onestreamsoftware.com/discussions/Rules/subsidiary-consolidation/19845
- S18 CTA and translation rates: https://www.hyperbots.com/glossary/cumulative-translation-adjustment ; https://www.phacetlabs.com/glossary/translation-adjustment ; https://www.mintlify.com/mikearnaldi/accountability/advanced/currency-translation ; Oracle simplified multicurrency https://docs.oracle.com/en/cloud/saas/planning-budgeting-cloud/pfusa/about_simplified_multicurrency_100xf978173a.html ; Jedox exchange rate cubes https://jedox4beginners.com/exchange-rate-cubes/ ; SAC currency conversion https://blogs.sap.com/t5/technology-blogs-by-sap/sap-analytics-cloud-planning-converting-data/ba-p/13649501
- S19 Anaplan community: corkscrew accounts https://community.anaplan.com/discussion/48779/best-practice-for-corkscrew-accounts ; roll forward https://community.anaplan.com/discussion/104454/ending-balance-roll-forward-to-the-current-period ; CUMULATE circularity https://community.anaplan.com/discussion/comment/40732/ ; fake time https://community.anaplan.com/discussion/161160/working-with-opening-closing-balances-and-fake-time
- S20 Anaplan, LOOKUP on time and SUM/LOOKUP guidance: https://community.anaplan.com/discussion/159711/lookup-on-time-model-optimization-team-series ; https://quebit.com/askquebit/anaplan-top-10-functions/ ; https://heathcoteandherran.squarespace.com/blog/90-of-all-the-anaplan-modelling-you-will-ever-have-to-design-can-be-accomplished-with-sum-lookup-and-if-then-else-what-about-the-others
- S21 Anaplan line item subsets: https://heathcoteandherran.squarespace.com/blog/what-is-our-favourite-most-versatile-anaplan-modelling-feature-line-item-subsets
- S22 Bedrock data copy: https://github.com/cubewise-code/bedrock ; https://github.com/cubewise-code/bedrock/blob/master/main/%7Dbedrock.cube.data.copy.pro ; https://tm1-bedrock-py.readthedocs.io/en/stable/data_copy/
- S23 IBM workforce / headcount blueprints and Jedox HR model: https://public.dhe.ibm.com/software/data/sw-library/cognos/pdfs/blueprints/bp_eg_workforce_planning_performance_blueprint_powered_by_tm1.pdf ; https://public.dhe.ibm.com/software/data/sw-library/cognos/pdfs/blueprints/bp_ab_headcount_and_compensation_planning_v2.pdf ; https://kb.jedox.com/models/human-resources/personnel-costs_measure-dimension.htm ; https://doc.workday.com/adaptive-planning/en-us/workday-adaptive-planning-documentation/modeling/managing-the-model/formulas/formula-examples/uli1623711770992.html
- S24 TM1 YTD rule threads and blog (Prev Month attribute, first-month bug): https://www.cognoise.com/index.php?msg=33645 ; https://yinsolutions.blogspot.com/2014/03/how-to-create-rollup-ytd-measures-in.html ; time considerations https://intellipaat.com/blog/tutorial/cognos-tm1/time-considerations
- S25 Quebit, rolling forecast time control cube, and TM1 forum answer on prior-month fallback: https://quebit.com/askquebit/?p=3495 ; https://www.cognoise.com/index.php?msg=30874
- S26 TM1 Forum threads on feeders, overfeeding, circular references: https://www.tm1forum.com/viewtopic.php?t=12022 ; https://www.tm1forum.com/viewtopic.php?t=3846
- S27 Decision Systems, TM1 feeders best practices: https://www.decisionsystems.com/wp-content/uploads/2016/05/IBM-Cognos-TM1-Feeders-Best-Practices.pdf
- S28 Intercompany elimination: SAP BPC https://help.sap.com/saphelp_bpc75/helpdata/en/9a/cb23d5c32047fbbeb625dbcaccb42a/content.htm ; Oracle FCCS https://docs.oracle.com/en/cloud/saas/financial-consolidation-cloud/agfcc/consolidation_configurable_rules.html ; HFM partners https://docs.oracle.com/en/applications/enterprise-performance-management/11.2/hfmam/setting_up_intercompany_partners.html ; Jedox https://knowledgebase.jedox.com/models/financial-consolidation/fc-intercompany-elimination.htm
- S29 Working capital formulas: https://www.learnsignal.com/blog/working-capital-modelling-practical-guide/ ; https://www.learnsignal.com/blog/cash-conversion-cycle-explained-formula-guide/ ; https://hayot-expertise.fr/en/blog/dso-dpo-dio-cash-conversion-cycle
- S30 Step-down and reciprocal allocation (cost accounting): https://www.varsitytutors.com/practice/subjects/cost-accounting/lessons/step-down-method-allocation ; https://www.varsitytutors.com/practice/subjects/cost-accounting/lessons/reciprocal-method
- S31 Cubewise rules performance part 1: https://cubewise.com/blog/improving-rules-performance-part-1
- S32 Board community, allocate with a dynamic driver: https://community.board.com/discussion/16977/how-to-allocate-with-a-dynamic-driver
- S33 PAW data spreading: https://community.ibm.com/community/user/blogs/trish-smith/2018/07/10/paw-data-spreading ; Quebit https://quebit.com/askquebit/?p=3425
- S34 (unused tag number)
- S35 IBM banking cost transparency and expense planning blueprints: https://public.dhe.ibm.com/software/data/sw-library/cognos/pdfs/blueprints/bp_ab_banking_and_financial_services_cost_transparency_performance_blueprint_powered_by_tm1.pdf ; https://public.dhe.ibm.com/software/data/sw-library/cognos/pdfs/blueprints/bp_ab_expense_planning_and_control_performance_blueprint_powered_by_tm1.pdf
- S36 IBM TM1 developer guide (function reference, rules): https://www.ibm.com/docs/en/SSD29G_2.0.0/com.ibm.swg.ba.cognos.tm1_dg_dvlpr.2.0.0.doc/tm1_dg_dvlpr.pdf ; Packt TM1 cookbook rules/feeders https://subscription.packtpub.com/book/big-data-and-business-intelligence/9781849684903/4/ch04lvl1sec01/rules
- S37 Cognoise forum reply on N: in allocation rules: https://www.cognoise.com/index.php?msg=19582
- S38 Jedox version blending: https://knowledgebase.jedox.com/models/version-blending.htm

Not verified on the web (general practice, flagged in text): sizes in UC-44; UC-27..31 schedule formulas; textbook headcount and loan formulas; rolling-12 rule syntax; exact ELCOMP/ELCOMPN argument forms and STET as an IF fallthrough; spread Hold/lock codes.
