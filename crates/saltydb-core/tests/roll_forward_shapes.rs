//! Balances carried forward in the shapes that the split of their leaves
//! between threads could get wrong: a chunk that stops part of the way down
//! a chain and hands its cells on, a series another thread goes on with,
//! passes of chunks that repeat, series told apart by less than their whole
//! place, chains as deep as a kernel follows, and many series in few
//! buckets. Each shape is read from nothing on 1, 2, 3, 4, 5, 6, 8 and 12
//! threads, its cells together and each alone, and some leaves one at a
//! time; what every cell must hold is worked out here from what was stored,
//! in a plain loop, never read back from the engine. Every stored number is
//! a small multiple of a power of two, so a sum is the same in any order
//! and a difference in the last digit is a fault.
//!
//! A rule that leads back to itself gives an error cell (NaN) that poisons
//! its totals, as it does without kernels; only a chain deeper than the
//! evaluation follows is refused as recursive.

#[path = "roll_forward/model.rs"]
mod model;

use model::*;
use saltydb_core::mdx::{self, AllowAll, MdxOptions};
use saltydb_core::rules::{stats, tuning};
use saltydb_core::{AttrValue, AttributeKind, ElementType, Op};
use std::collections::HashMap;

const IPM: [&str; 3] = ["Item", "Period", "Measure"];
const RECURSIVE: &str = "rule evaluation is recursive";

/// Blocks of any size on several threads (8 leaves a thread at least), the
/// kernels as deep as the server's.
fn small() -> Vec<tuning::Held> {
    small_blocks_on_threads()
}

/// The same with kernels that follow a chain `cells` down and no further:
/// a chain of a few hundred periods is then as deep to them as one of tens
/// of thousands is to the server's.
fn shallow(cells: usize) -> Vec<tuning::Held> {
    let mut held = small();
    held.push(tuning::hold(&tuning::KERNEL_DEPTH_CELLS, cells));
    held
}

/// A cube of `items` by `periods` with a flow at every leaf.
fn full(order: &[&'static str], items: usize, periods: usize) -> Bal {
    let mut b = Bal::new(order, items, periods);
    b.flow(quarter);
    b
}

/// The cells a classic chain is read at, and what they must hold: the
/// grand total of the closings and, for series of 2,000 periods at most,
/// that of the openings, the last item's closings and the last period's
/// (whose leaves are each the end of a whole chain).
fn classic_cells(b: &Bal, step: usize) -> (Vec<Vec<String>>, Vec<f64>) {
    let (opening, closing) = b.balances(step);
    let (i, p) = (b.items - 1, b.periods - 1);
    let mut cells = vec![b.total("Closing")];
    let mut want = vec![sum_all(&closing)];
    // (The longest series: their closings alone.)
    if b.periods <= 2_000 {
        cells.extend([b.total("Opening"), b.cell(&format!("i{i}"), "All Period", "Closing")]);
        want.extend([sum_all(&opening), closing[i].iter().sum::<f64>()]);
        cells.push(b.cell("All Item", &format!("p{p}"), "Closing"));
        want.push(closing.iter().map(|c| c[p]).sum());
    }
    (cells, want)
}

/// A classic chain read every way (see `Lab::every_way`), and three leaves
/// of the last item one at a time from nothing. How the leaves went.
fn classic(b: &Bal, step: usize, area: &str, what: &str) -> (u64, u64, u64, u64) {
    let (cells, want) = classic_cells(b, step);
    let rules = b.classic(step, area);
    let counted = b.lab.every_way("Bal", &rules, &cells, &want, what);
    let closing = b.closings(step);
    let i = b.items - 1;
    // (A leaf alone is followed 2,500 periods back at most.)
    let at: Vec<usize> = [0, b.periods / 2, b.periods - 1].into_iter().map(|p| p.min(2_400)).collect();
    let leaves: Vec<Vec<String>> = at.iter().map(|p| b.leaf(i, *p, "Closing")).collect();
    let values: Vec<f64> = at.iter().map(|p| closing[i][*p]).collect();
    b.lab.alone("Bal", &rules, &leaves, &values, what);
    ways(&counted)
}

/// Series not cut, of each of `lengths` periods.
fn lengths(items: usize, lengths: &[usize]) -> (u64, u64, u64, u64) {
    let mut went = (0, 0, 0, 0);
    for &periods in lengths {
        let w = classic(&full(&IPM, items, periods), 1, "", &format!("{items} series of {periods}"));
        went = (went.0 + w.0, went.1 + w.1, went.2 + w.2, went.3 + w.3);
    }
    went
}

/// Roll-ups of a dimension's leaves `tag0..`, made in a cube's database
/// and kept here as the weight each leaf has under each of them, added up
/// along every path (a leaf under two children of a roll-up counts twice).
struct Tree {
    dim: &'static str,
    tag: &'static str,
    n: usize,
    weights: HashMap<String, Vec<f64>>,
}

impl Tree {
    fn new(dim: &'static str, tag: &'static str, n: usize) -> Tree {
        let mut weights = HashMap::new();
        for k in 0..n {
            let mut w = vec![0.0; n];
            w[k] = 1.0;
            weights.insert(format!("{tag}{k}"), w);
        }
        weights.insert(format!("All {dim}"), vec![1.0; n]);
        Tree { dim, tag, n, weights }
    }

    /// A roll-up over elements made before it, each at a weight.
    fn add(&mut self, lab: &Lab, parent: &str, children: &[(String, f64)]) {
        lab.rollup(self.dim, parent, children);
        let mut w = vec![0.0; self.n];
        for (child, weight) in children {
            for (k, x) in self.weights[child].iter().enumerate() {
                w[k] += weight * x;
            }
        }
        self.weights.insert(parent.to_string(), w);
    }

    /// A roll-up over the leaves numbered, at weight 1.
    fn over(&mut self, lab: &Lab, parent: &str, leaves: impl Iterator<Item = usize>) {
        let children: Vec<(String, f64)> = leaves.map(|k| (format!("{}{k}", self.tag), 1.0)).collect();
        self.add(lab, parent, &children);
    }

    fn w(&self, name: &str) -> &[f64] {
        &self.weights[name]
    }
}

/// What a cell of a table by item and period holds under a roll-up of each.
fn weighed(table: &[Vec<f64>], items: &[f64], periods: &[f64]) -> f64 {
    let mut sum = 0.0;
    for (row, wi) in table.iter().zip(items) {
        for (v, wp) in row.iter().zip(periods) {
            sum += v * wi * wp;
        }
    }
    sum
}

// Lengths around every limit of the split.

/// One series of as many periods as a thread takes leaves at least, one
/// fewer and one more, and of twice as many: the block goes to one thread,
/// then to two.
#[test]
fn one_series_around_the_fewest_leaves_a_thread_takes() {
    let _one = serial();
    let _held = small();
    lengths(1, &[1, 2, 7, 8, 9, 15, 16, 17, 23, 24, 25]);
}

/// One series whose chunks are 32 leaves on three threads and on twelve
/// (64 cells: the least a chunk goes down a chain), one leaf fewer and one
/// more: the chunks stop, hand their cells on and the series is one
/// thread's from there.
#[test]
fn one_series_around_the_least_a_chunk_goes_down_a_chain() {
    let _one = serial();
    let _held = small();
    let went = lengths(1, &[95, 96, 97, 383, 384, 385]);
    assert!(went.1 > 0 && went.2 > 0 && went.3 > 0, "chunks, a rest by series, cells handed on: {went:?}");
}

/// Twelve series cut every year of as many periods as make a leaf of each
/// worth trying (24 cells down, a twelfth of the periods) and of one
/// fewer, and one series of as many, not cut.
#[test]
fn series_around_the_shortest_chain_a_leaf_of_each_is_tried_for() {
    let _one = serial();
    let _held = small();
    let mut tried = 0;
    for periods in [287, 288] {
        let mut b = full(&IPM, 12, periods);
        b.cut(|i, p| (p % 12 == 0).then_some((i + p % 7) as f64));
        tried += classic(&b, 1, "", &format!("12 series of {periods} cut every 12")).0;
    }
    tried += lengths(1, &[287, 288]).0;
    assert!(tried > 0, "a leaf of each tried");
}

/// One series of 1,022, 1,024 and 1,026 cells (511 to 513 periods), and of
/// 1,024 periods: around the 1,024 cells a chunk went down at most before
/// it went as far as it is long.
#[test]
fn one_series_around_1024_cells_and_of_1024_periods() {
    let _one = serial();
    let _held = small();
    let went = lengths(1, &[511, 512, 513, 1_024]);
    assert!(went.1 > 0 && went.3 > 0, "{went:?}");
}

/// Two and three series around 1,024 cells each.
#[test]
fn two_and_three_series_around_1024_cells() {
    let _one = serial();
    let _held = small();
    lengths(2, &[511, 512, 513]);
    lengths(3, &[341, 342, 512]);
}

/// One series of 8,192 periods, an opening and a closing each: the 16,384
/// cells a kernel follows a chain down, and no deeper for any thread
/// (a chunk goes no further than it is long, the rest goes on from what
/// was handed on).
#[test]
fn one_series_of_as_many_cells_as_a_kernel_follows() {
    let _one = serial();
    let _held = small();
    let went = lengths(1, &[8_192]);
    assert!(went.3 > 0, "{went:?}");
}

/// A closing carried forward alone, one cell a period: 16,384 periods, what
/// a kernel follows, on one, three and twelve threads, and one more on
/// three (one fewer too, and each on every thread count, in
/// `the_longest_shapes_on_every_thread_count`).
#[test]
fn one_cell_a_period_around_the_depth_a_kernel_follows() {
    let _one = serial();
    let _held = small();
    for (periods, on) in [(16_384, &[1, 3, 12][..]), (16_385, &[3][..])] {
        let (b, rules, want) = one_cell_a_period(periods);
        let what = format!("one cell a period, {periods} periods");
        b.lab.together_on(on, "Bal", &rules, &[b.total("Closing")], &[want], &what);
    }
}

/// A closing that is last period's and the flow: one series of `periods`,
/// its rules and the total of its closings.
fn one_cell_a_period(periods: usize) -> (Bal, String, f64) {
    let b = full(&IPM, 1, periods);
    let rules = format!("['Closing'] = N: IF(DIMIX('Period', !Period) = 1, 0, {}) + ['Flow'];\n", b.prev("Closing", 1));
    let (mut balance, mut want) = (0.0, 0.0);
    for p in 0..periods {
        balance += b.flows[0][p];
        want += balance;
    }
    (b, rules, want)
}

/// With kernels that follow 1,024 cells: one series at that depth and an
/// opening and a closing over it, of twice and of three times the depth; two series of twice the depth each, three just over it. No
/// total is refused and none differs.
#[test]
fn series_around_the_depth_and_of_two_and_three_times_it() {
    let _one = serial();
    let _held = shallow(1_024);
    let went = lengths(1, &[512, 513, 1_024, 1_537]);
    assert!(went.1 > 0 && went.2 > 0 && went.3 > 0, "{went:?}");
    lengths(2, &[1_024]);
    lengths(3, &[513]);
}

/// With kernels that follow 256 cells (128 periods), one series whose
/// share a thread is a period under that depth on three threads and on
/// twelve, and one over it on three and on five; each on every other
/// thread count too.
#[test]
fn a_threads_share_just_under_and_over_the_depth() {
    let _one = serial();
    let _held = shallow(256);
    let went = lengths(1, &[383, 385, 641, 1_535]);
    assert!(went.1 > 0 && went.2 > 0 && went.3 > 0, "{went:?}");
}

/// One series of 20,000 periods on twelve threads, and of
/// twice what a kernel follows (16,384 periods) on three: totals that were
/// refused as recursive when every thread worked the chain out from its
/// first period.
#[test]
fn one_series_of_more_than_twice_the_depth_is_read() {
    let _one = serial();
    let _held = small();
    for (periods, on) in [(20_000, &[12][..]), (16_384, &[3][..])] {
        let b = full(&IPM, 1, periods);
        let closing = b.closings(1);
        let rules = b.classic(1, "");
        let what = format!("one series of {periods}");
        let counted = b.lab.together_on(on, "Bal", &rules, &[b.total("Closing")], &[sum_all(&closing)], &what);
        let went = ways(&counted);
        assert!(went.1 > 0 && went.2 > 0 && went.3 > 0, "{what}: {went:?}");
    }
}

/// With kernels that follow a chain 1,024 cells, one series of 10,400
/// periods on three and on four threads: a chunk is more periods than a
/// leaf read alone is followed back (2,500), and the first leaf it leaves
/// is further than that from the first period. The thread that takes the
/// rest goes on from what the chunks hand on and from nothing else: without
/// it the rest is out of a kernel's reach and of a read one leaf at a time,
/// and the total is refused as recursive. On twelve threads as well, and
/// on three in a transaction that wrote a flow.
#[test]
fn a_series_is_gone_on_with_from_what_the_chunks_hand_on() {
    let _one = serial();
    let _held = shallow(1_024);
    let mut b = full(&IPM, 1, 10_400);
    let rules = b.classic(1, "");
    let cell = [b.total("Closing")];
    let want = sum_all(&b.closings(1));
    let counted = b.lab.together_on(&[3, 4, 12], "Bal", &rules, &cell, &[want], "10,400 periods");
    let went = ways(&counted);
    assert!(went.1 >= 3 && went.2 >= 3 && went.3 > 0, "chunks, the rest by series, cells handed on: {went:?}");
    b.flows[0][10_399] += 2.0;
    let within = sum_all(&b.closings(1));
    let _threads = anew(&b, &rules, 3);
    let mut tx = b.lab.db.begin();
    let flow = b.lab.cell_write("Bal", &b.leaf(0, 10_399, "Flow"), b.flows[0][10_399]);
    tx.execute(vec![Op::WriteCells { cube: "Bal".into(), cells: vec![flow] }]).unwrap();
    assert_eq!(read_in(&b, &tx.model(), &cell), [within], "3 threads, in a transaction");
    drop(tx);
    assert_eq!(b.lab.read("Bal", &cell), [want], "3 threads, after it");
    // (As in a total of 262,144 leaves or more: kernels keep what they
    // worked out to their consolidation.)
    let _kept = tuning::hold(&tuning::KEEP_GIVEN_CELLS, 0);
    b.lab.together_on(&[3, 12], "Bal", &rules, &cell, &[want], "10,400 periods, kept to the consolidation");
}

/// The longest shapes on every thread count: one cell a period around the
/// 16,384 a kernel follows, one series around half of that and around it
/// with an opening and a closing a period, of two and of three times that
/// depth, a share a thread of just under and over it on three threads, and
/// a chain against the order of its periods as long as is read at all.
#[test]
#[ignore = "minutes without optimisation"]
fn the_longest_shapes_on_every_thread_count() {
    let _one = serial();
    let _held = small();
    for periods in [16_383, 16_384, 16_385] {
        let (b, rules, want) = one_cell_a_period(periods);
        b.lab.every_way("Bal", &rules, &[b.total("Closing")], &[want], &format!("one cell a period, {periods}"));
    }
    lengths(1, &[4_095, 4_096, 4_097, 8_191, 8_193, 16_384, 24_575, 24_576, 24_577, 40_000]);
    lengths(2, &[20_000]);
    lengths(3, &[16_385]);
    against_the_order(BACKWARDS_MOST, &THREADS);
}

/// One series of 30,000 periods among 3,500 of a year: 72,000 leaves in
/// one block (more than 16 bits tell apart), as the server splits them.
#[test]
#[ignore = "a minute without optimisation"]
fn one_series_of_30000_periods_among_3500_of_a_year() {
    let _one = serial();
    let went = uneven_lengths(30_000, 3_500);
    assert!(went.1 > 0 && went.2 > 0 && went.3 > 0, "{went:?}");
}

// The periods: their order, gaps, their place among the dimensions, their
// roll-ups.

/// The flows written from the last period to the first, and in an order
/// of no pattern: what is stored is the same, and so are the totals.
#[test]
fn flows_stored_from_the_last_period_to_the_first() {
    let _one = serial();
    let _held = small();
    for scrambled in [false, true] {
        let mut b = Bal::new(&IPM, 5, 300);
        let mut cells = Vec::new();
        for i in 0..5 {
            for p in 0..300 {
                b.flows[i][p] = quarter(i, p);
                if b.flows[i][p] != 0.0 {
                    cells.push((b.leaf(i, p, "Flow"), b.flows[i][p]));
                }
            }
        }
        cells.reverse();
        if scrambled {
            cells.sort_by_key(|(c, v)| mix_of(&c.join("/"), *v));
        }
        // (A few at a time: no write holds the whole cube.)
        for part in cells.chunks(97) {
            b.lab.write("Bal", part);
        }
        classic(&b, 1, "", &format!("stored backwards, scrambled {scrambled}"));
    }
}

/// A number of no pattern for a name and a value.
fn mix_of(name: &str, v: f64) -> u64 {
    name.bytes().fold(v.to_bits() | 1, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// The last hundred periods put first in their dimension, the last of them
/// first, after every cell was stored: the chain follows the dimension's
/// order (the period before by its place), against the order the periods
/// were made in for a hundred of them and past where that order starts
/// again.
#[test]
fn periods_put_in_another_order_after_their_cells_were_stored() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 3, 400);
    let order: Vec<usize> = (300..400).rev().chain(0..300).collect();
    let moved: Vec<String> = order[..100].iter().map(|p| format!("p{p}")).collect();
    b.lab.run(vec![Op::ReorderElements { dimension: "Period".into(), hierarchy: String::new(), names: moved }]);
    let (mut all, mut last_item, mut at_p0) = (0.0, 0.0, 0.0);
    for i in 0..3 {
        let mut balance = 0.0;
        for &p in &order {
            balance += b.flows[i][p];
            all += balance;
            if i == 2 {
                last_item += balance;
            }
            if p == 0 {
                at_p0 += balance;
            }
        }
    }
    let cells = [b.total("Closing"), b.cell("i2", "All Period", "Closing"), b.cell("All Item", "p0", "Closing")];
    b.lab.every_way("Bal", &b.classic(1, ""), &cells, &[all, last_item, at_p0], "periods reordered");
}

/// The period before named by an attribute, in an order of no pattern over
/// 300 periods: still one series an item, stepped along the periods, with
/// leaves that come in another order than their chain.
#[test]
fn a_chain_that_follows_an_attribute_in_an_order_of_no_pattern() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 4, 300);
    let mut order: Vec<usize> = (0..300).collect();
    order.sort_by_key(|p| mix_of("order", *p as f64));
    let mut ops =
        vec![Op::AddAttribute { dimension: "Period".into(), name: "Before".into(), kind: AttributeKind::String }];
    for pair in order.windows(2) {
        ops.push(Op::SetAttribute {
            dimension: "Period".into(),
            hierarchy: String::new(),
            element: format!("p{}", pair[1]),
            attribute: "Before".into(),
            value: Some(AttrValue::Text(format!("p{}", pair[0]))),
        });
    }
    b.lab.run(ops);
    let before = "ATTRS('Period', !Period, 'Before')";
    let rules = format!(
        "['Opening'] = N: IF({before} @= '', 0, {});\n['Closing'] = N: ['Opening'] + ['Flow'];\n",
        b.db("!Item", before, "'Closing'")
    );
    let mut closing = vec![vec![0.0; 300]; 4];
    for i in 0..4 {
        let mut balance = 0.0;
        for &p in &order {
            balance += b.flows[i][p];
            closing[i][p] = balance;
        }
    }
    let cells = [b.total("Closing"), b.cell("i3", "All Period", "Closing"), b.cell("All Item", "p150", "Closing")];
    let want = [sum_all(&closing), closing[3].iter().sum(), closing.iter().map(|c| c[150]).sum()];
    let counted = b.lab.every_way("Bal", &rules, &cells, &want, "by an attribute");
    assert!(ways(&counted).2 > 0, "split by series: {:?}", ways(&counted));
}

/// Flows at few periods, far apart, and items with none at all: the
/// balance stands between them, and an item with nothing adds nothing.
#[test]
fn flows_at_few_periods_and_items_with_none() {
    let _one = serial();
    let _held = small();
    let mut b = Bal::new(&IPM, 9, 400);
    b.flow(|i, p| if i % 3 != 1 && p % 97 == 5 * i { quarter(i, p) + 3.0 } else { 0.0 });
    b.cut(|i, p| (i == 6 && p == 201).then_some(40.0));
    classic(&b, 1, "", "gaps");
}

/// What `orders` reads of a cube in each order of its dimensions.
fn in_orders(orders: [[&'static str; 3]; 2]) {
    for order in orders {
        let mut b = full(&order, 6, 240);
        b.cut(|i, p| (i % 2 == 0 && p % 40 == 0).then_some(p as f64 * 0.5));
        classic(&b, 1, "", &format!("{order:?}"));
    }
}

/// The period the first dimension (the least significant in the store's
/// order: a series is a run of leaves), the measure last and not.
#[test]
fn the_period_first_among_the_dimensions() {
    let _one = serial();
    let _held = small();
    in_orders([["Period", "Item", "Measure"], ["Period", "Measure", "Item"]]);
}

/// The period between the item and the measure, either way round.
#[test]
fn the_period_in_the_middle_of_the_dimensions() {
    let _one = serial();
    let _held = small();
    in_orders([["Item", "Period", "Measure"], ["Measure", "Period", "Item"]]);
}

/// The period last (the most significant: a series' leaves are as far
/// apart as can be).
#[test]
fn the_period_last_among_the_dimensions() {
    let _one = serial();
    let _held = small();
    in_orders([["Item", "Measure", "Period"], ["Measure", "Item", "Period"]]);
}

/// A cube of 4 items by 240 periods cut every 60 for two of them, with
/// roll-ups of its periods made by `tree`, every one read for every item
/// and for all, in one read. What each read counted.
fn rolled_up(tree: impl Fn(&Lab, &mut Tree) -> Vec<&'static str>, what: &str) -> Vec<(usize, stats::Stats)> {
    let mut b = full(&IPM, 4, 240);
    b.cut(|i, p| (i < 2 && p % 60 == 0).then_some((p / 60 + i) as f64));
    let mut t = Tree::new("Period", "p", 240);
    let tops = tree(&b.lab, &mut t);
    let closing = b.closings(1);
    let (mut cells, mut want) = (Vec::new(), Vec::new());
    for top in tops {
        for i in 0..4 {
            cells.push(b.cell(&format!("i{i}"), top, "Closing"));
            want.push(weighed(&closing[i..=i], &[1.0], t.w(top)));
        }
        cells.push(b.cell("All Item", top, "Closing"));
        want.push(weighed(&closing, &[1.0; 4], t.w(top)));
    }
    b.lab.every_way("Bal", &b.classic(1, ""), &cells, &want, what)
}

/// Periods under twelve quarters, the quarters under three years, the
/// years under a total, and a second roll-up of the halves of every year.
#[test]
fn periods_under_several_roll_ups() {
    let _one = serial();
    let _held = small();
    rolled_up(
        |lab, t| {
            for q in 0..12 {
                t.over(lab, &format!("Q{q}"), q * 20..q * 20 + 20);
            }
            for y in 0..3 {
                let quarters: Vec<(String, f64)> = (0..4).map(|q| (format!("Q{}", y * 4 + q), 1.0)).collect();
                t.add(lab, &format!("Y{y}"), &quarters);
            }
            t.add(lab, "Years", &[("Y0".into(), 1.0), ("Y1".into(), 1.0), ("Y2".into(), 1.0)]);
            t.over(lab, "First Halves", (0..240).filter(|p| p % 80 < 40));
            vec!["Q0", "Q5", "Q11", "Y0", "Y2", "Years", "First Halves", "All Period"]
        },
        "several roll-ups",
    );
}

/// One series of 1,500 periods cut every 188: on several threads the
/// chunks take what they left a second time, from what the first pass
/// handed on.
#[test]
fn chunks_that_take_what_they_left_again() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 1, 1_500);
    b.cut(|_, p| (p % 188 == 0).then_some(p as f64 * 0.5));
    let (cells, want) = classic_cells(&b, 1);
    let counted = b.lab.every_way("Bal", &b.classic(1, ""), &cells, &want, "cut every 188");
    assert!(counted.iter().any(|(_, s)| s.kernel_series_uneven > s.kernel_series_splits + 1), "{:?}", ways(&counted));
}

/// A period under two parents of one total, where it counts twice, and
/// under a total a second time by another path.
#[test]
fn a_period_under_two_parents() {
    let _one = serial();
    let _held = small();
    rolled_up(
        |lab, t| {
            t.over(lab, "Early", 0..130);
            t.over(lab, "Middle", 110..200);
            t.add(lab, "Both", &[("Early".into(), 1.0), ("Middle".into(), 1.0)]);
            t.add(lab, "Thrice", &[("Both".into(), 1.0), ("p120".into(), 1.0), ("p239".into(), 1.0)]);
            vec!["Early", "Middle", "Both", "Thrice"]
        },
        "two parents",
    );
}

/// Roll-ups with weights other than 1: a half, a quarter, two, and a
/// weight on a roll-up of weighted roll-ups.
#[test]
fn periods_under_roll_ups_with_weights() {
    let _one = serial();
    let _held = small();
    rolled_up(
        |lab, t| {
            let halves: Vec<(String, f64)> = (0..240).map(|p| (format!("p{p}"), [0.5, 2.0, 0.25][p % 3])).collect();
            t.add(lab, "Weighted", &halves);
            t.over(lab, "Late", 200..240);
            t.add(lab, "Scaled", &[("Weighted".into(), 0.5), ("Late".into(), 4.0)]);
            vec!["Weighted", "Scaled"]
        },
        "weights",
    );
}

/// Negative weights: the second half less the first, a total that comes
/// to nothing (every period once and once taken away), and the change
/// over a year.
#[test]
fn periods_under_roll_ups_with_negative_weights() {
    let _one = serial();
    let _held = small();
    rolled_up(
        |lab, t| {
            t.over(lab, "H1", 0..120);
            t.over(lab, "H2", 120..240);
            t.add(lab, "Growth", &[("H2".into(), 1.0), ("H1".into(), -1.0)]);
            t.add(lab, "Nothing", &[("All Period".into(), 1.0), ("H1".into(), -1.0), ("H2".into(), -1.0)]);
            t.add(lab, "Change", &[("p239".into(), 1.0), ("p0".into(), -1.0), ("p100".into(), -0.5)]);
            vec!["Growth", "Nothing", "Change"]
        },
        "negative weights",
    );
}

// Stored balances that cut a chain.

/// One series of 1,200 periods and twelve of 240, a balance stored where
/// `at` says (by period and the periods in all), read every way. How the
/// leaves went.
fn cut_at(at: impl Fn(usize, usize) -> bool, what: &str) -> (u64, u64, u64, u64) {
    let mut went = (0, 0, 0, 0);
    for (items, periods) in [(1, 1_200), (12, 240)] {
        let mut b = full(&IPM, items, periods);
        b.cut(|i, p| at(p, periods).then_some(((p % 9) as f64 - 3.0) * 0.5 + i as f64));
        let w = classic(&b, 1, "", &format!("{what}, {items}x{periods}"));
        went = (went.0 + w.0, went.1 + w.1, went.2 + w.2, went.3 + w.3);
    }
    went
}

/// A balance stored at the first period alone: the chain starts from it.
#[test]
fn a_balance_stored_at_the_first_period() {
    let _one = serial();
    let _held = small();
    cut_at(|p, _| p == 0, "cut at the first period");
}

/// A balance stored at the last period alone: every chunk but the last is
/// as deep as before.
#[test]
fn a_balance_stored_at_the_last_period() {
    let _one = serial();
    let _held = small();
    cut_at(|p, n| p == n - 1, "cut at the last period");
}

/// A balance stored at every period: no cell reads another period's.
#[test]
fn a_balance_stored_at_every_period() {
    let _one = serial();
    let _held = small();
    cut_at(|_, _| true, "cut at every period");
}

/// Whether a period is where a chunk of one of the thread counts starts,
/// moved by `by`: the periods split in 2, 3, 4, 5, 6, 8 and 12.
fn chunk_start(p: usize, periods: usize, by: isize) -> bool {
    [2, 3, 4, 5, 6, 8, 12].iter().any(|t| (1..*t).any(|k| (periods.div_ceil(*t) * k) as isize + by == p as isize))
}

/// A balance stored at the first leaf of every chunk, for every thread
/// count: each chunk starts a chain of its own.
#[test]
fn balances_stored_where_the_chunks_start() {
    let _one = serial();
    let _held = small();
    let went = cut_at(|p, n| chunk_start(p, n, 0), "cut at the chunks' starts");
    assert!(went.1 > 0, "in chunks: {went:?}");
}

/// A balance stored one period before each chunk starts: the first leaf
/// of a chunk reads the last of the chunk before it and no further.
#[test]
fn balances_stored_one_period_before_the_chunks_start() {
    let _one = serial();
    let _held = small();
    cut_at(|p, n| chunk_start(p, n, -1), "cut before the chunks' starts");
}

/// A balance stored one period after each chunk starts: the first leaf of
/// a chunk is the last of a chain as long as a chunk.
#[test]
fn balances_stored_one_period_after_the_chunks_start() {
    let _one = serial();
    let _held = small();
    cut_at(|p, n| chunk_start(p, n, 1), "cut after the chunks' starts");
}

/// A balance of zero stored against none: where the mark of a balance is
/// set and its amount was written as 0, or never written, the chain starts
/// again from 0; where an amount is stored without the mark, or the mark
/// was written as 0, there is no balance and the chain goes on.
#[test]
fn a_balance_of_zero_stored_and_no_balance_stored() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 4, 300);
    let mut cells = Vec::new();
    for p in (25..300).step_by(50) {
        // Item 0: the mark and a zero written. Item 1: the mark alone.
        cells.push((b.leaf(0, p, "Flag"), 1.0));
        cells.push((b.leaf(0, p, "Alt"), 0.0));
        cells.push((b.leaf(1, p, "Flag"), 1.0));
        b.cuts[0][p] = Some(0.0);
        b.cuts[1][p] = Some(0.0);
        // Item 2: an amount and no mark. Item 3: an amount and a mark of 0.
        cells.push((b.leaf(2, p, "Alt"), 500.0));
        cells.push((b.leaf(3, p, "Alt"), 500.0));
        cells.push((b.leaf(3, p, "Flag"), 0.0));
    }
    b.lab.write("Bal", &cells);
    classic(&b, 1, "", "zero balances");
    let closing = b.closings(1);
    assert_ne!(closing[0][299], (0..300).map(|p| b.flows[0][p]).sum::<f64>(), "the zero cuts");
    assert_eq!(closing[2][299], (0..300).map(|p| b.flows[2][p]).sum::<f64>(), "no cut without the mark");
}

/// The opening left as it is stored where a mark is set (`STET`), the
/// stored opening 0, another number, or never written.
#[test]
fn an_opening_left_as_stored_where_it_is_marked() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 3, 360);
    let rules = format!(
        "['Opening'] = N: IF(['Flag'] > 0, STET, IF(DIMIX('Period', !Period) = 1, 0, {}));\n\
         ['Closing'] = N: ['Opening'] + ['Flow'];\n",
        b.prev("Closing", 1)
    );
    b.lab.rules("Bal", &rules);
    let (mut flags, mut openings) = (Vec::new(), Vec::new());
    for i in 0..3 {
        for p in (30 + i..360).step_by(45) {
            let stored = [Some(0.0), Some(12.5), None][(p / 45 + i) % 3];
            flags.push((b.leaf(i, p, "Flag"), 1.0));
            if let Some(v) = stored {
                openings.push((b.leaf(i, p, "Opening"), v));
            }
            b.cuts[i][p] = Some(stored.unwrap_or(0.0));
        }
    }
    b.lab.write("Bal", &flags);
    b.lab.write("Bal", &openings);
    let (cells, want) = classic_cells(&b, 1);
    b.lab.every_way("Bal", &rules, &cells, &want, "openings as stored");
}

/// Balances stored at periods of no pattern, other ones for every item,
/// some items with none.
#[test]
fn balances_stored_at_periods_of_no_pattern() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 10, 300);
    b.cut(|i, p| {
        (i % 4 != 3 && mix_of("cut", (i * 1_000 + p) as f64).is_multiple_of(23)).then_some((p % 11) as f64 * 0.25)
    });
    classic(&b, 1, "", "cuts of no pattern");
}

// Chains of other kinds.

/// An opening that is the closing two periods before: two chains an item,
/// one in the even periods and one in the odd, in one series.
#[test]
fn a_chain_that_steps_two_periods() {
    let _one = serial();
    let _held = small();
    classic(&full(&IPM, 3, 500), 2, "", "step 2");
    classic(&full(&IPM, 1, 1_001), 2, "", "step 2, one series");
}

/// Three periods back, with balances stored at some periods of some of
/// the three chains an item has.
#[test]
fn a_chain_that_steps_three_periods_cut_by_stored_balances() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 5, 420);
    b.cut(|i, p| (p % 50 == i * 7).then_some(p as f64 * 0.25));
    classic(&b, 3, "", "step 3, cut");
}

/// Twelve periods back (the same month a year before): twelve chains in
/// each series, each a twelfth as deep as the series is long.
#[test]
fn a_chain_that_steps_a_year_of_months() {
    let _one = serial();
    let _held = small();
    classic(&full(&IPM, 6, 600), 12, "", "step 12");
    classic(&full(&IPM, 1, 1_200), 12, "", "step 12, one series");
}

/// Two chains in one cube with different steps: the classic one, and a
/// second balance that is its own five periods before and twice the flow.
#[test]
fn two_chains_in_one_cube_with_different_steps() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 5, 400);
    let rules = format!(
        "{}['Second'] = N: IF(DIMIX('Period', !Period) <= 5, 0, {}) + ['Flow'] * 2;\n",
        b.classic(1, ""),
        b.prev("Second", 5)
    );
    let mut second = vec![vec![0.0; 400]; 5];
    for i in 0..5 {
        for p in 0..400 {
            second[i][p] = if p < 5 { 0.0 } else { second[i][p - 5] } + b.flows[i][p] * 2.0;
        }
    }
    let closing = b.closings(1);
    let cells = [b.total("Closing"), b.total("Second"), b.cell("i4", "All Period", "Second")];
    let want = [sum_all(&closing), sum_all(&second), second[4].iter().sum()];
    b.lab.every_way("Bal", &rules, &cells, &want, "two steps");
}

/// Two measures carried forward from each other: the opening is last
/// period's alternate, the alternate last period's opening and the flow.
#[test]
fn two_chained_measures_that_read_each_other() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 5, 400);
    let first = "DIMIX('Period', !Period) = 1";
    let rules = format!(
        "['Opening'] = N: IF({first}, 0, {});\n['Alt'] = N: IF({first}, 0, {}) + ['Flow'];\n",
        b.prev("Alt", 1),
        b.prev("Opening", 1)
    );
    let (mut opening, mut alt) = (vec![vec![0.0; 400]; 5], vec![vec![0.0; 400]; 5]);
    for i in 0..5 {
        for p in 0..400 {
            opening[i][p] = if p == 0 { 0.0 } else { alt[i][p - 1] };
            alt[i][p] = if p == 0 { 0.0 } else { opening[i][p - 1] } + b.flows[i][p];
        }
    }
    let cells = [b.total("Alt"), b.total("Opening"), b.cell("All Item", "p399", "Alt")];
    let want = [sum_all(&alt), sum_all(&opening), alt.iter().map(|a| a[399]).sum()];
    b.lab.every_way("Bal", &rules, &cells, &want, "two measures");
}

/// Three chained measures a period: the opening is last period's third,
/// the second the opening and the flow, the third the second less last
/// period's second.
#[test]
fn three_chained_measures_a_period() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 5, 400);
    let first = "DIMIX('Period', !Period) = 1";
    let rules = format!(
        "['Opening'] = N: IF({first}, 0, {});\n['Second'] = N: ['Opening'] + ['Flow'];\n\
         ['Third'] = N: ['Second'] - IF({first}, 0, {});\n",
        b.prev("Third", 1),
        b.prev("Second", 1)
    );
    let (mut second, mut third) = (vec![vec![0.0; 400]; 5], vec![vec![0.0; 400]; 5]);
    for i in 0..5 {
        for p in 0..400 {
            let opening = if p == 0 { 0.0 } else { third[i][p - 1] };
            second[i][p] = opening + b.flows[i][p];
            third[i][p] = second[i][p] - if p == 0 { 0.0 } else { second[i][p - 1] };
        }
    }
    let cells = [b.total("Third"), b.total("Second"), b.cell("i0", "All Period", "Third")];
    let want = [sum_all(&third), sum_all(&second), third[0].iter().sum()];
    b.lab.every_way("Bal", &rules, &cells, &want, "three measures");
}

/// A chain whose flow is a rule that reads another cube, cell for cell.
#[test]
fn a_chain_whose_flow_reads_another_cube() {
    let _one = serial();
    let _held = small();
    let mut b = Bal::new(&IPM, 5, 400);
    b.lab.cube("Mov", &["Item", "Period"]);
    let mut cells = Vec::new();
    for i in 0..5 {
        for p in 0..400 {
            b.flows[i][p] = quarter(i + 3, p);
            cells.push((names(&[&format!("i{i}"), &format!("p{p}")]), b.flows[i][p]));
        }
    }
    b.lab.write("Mov", &cells);
    let rules = format!("{}['Flow'] = N: DB('Mov', !Item, !Period);\n", b.classic(1, ""));
    let (cells, want) = classic_cells(&b, 1);
    b.lab.every_way("Bal", &rules, &cells, &want, "flow of another cube");
}

/// A cube whose closing adds half of another cube's balance each period,
/// itself carried forward in that cube: its rules, its own chain read
/// first or the other's, and what every closing must hold.
fn through_a_chain_of_another_cube(items: usize, periods: usize) -> (Bal, [String; 2], Vec<Vec<f64>>) {
    let b = Bal::new(&IPM, items, periods);
    b.lab.cube("Src", &IPM);
    let (mut cells, mut closing) = (Vec::new(), vec![vec![0.0; periods]; items]);
    for (i, closing) in closing.iter_mut().enumerate() {
        let (mut source, mut balance) = (0.0, 0.0);
        for (p, closing) in closing.iter_mut().enumerate() {
            let flow = quarter(i, p + 1_000);
            cells.push((b.leaf(i, p, "Flow"), flow));
            source += flow;
            balance += source * 0.5;
            *closing = balance;
        }
    }
    b.lab.write("Src", &cells);
    b.lab.also.lock().unwrap().push(("Src".into(), b.classic(1, "").replace("DB('Bal'", "DB('Src'")));
    let opening = format!("['Opening'] = N: IF(DIMIX('Period', !Period) = 1, 0, {});\n", b.prev("Closing", 1));
    let half = "DB('Src', !Item, !Period, 'Closing') * 0.5";
    let rules = [
        format!("{opening}['Closing'] = N: ['Opening'] + {half};\n"),
        format!("{opening}['Closing'] = N: {half} + ['Opening'];\n"),
    ];
    (b, rules, closing)
}

/// A chain that reads a chain of another cube: both are worked out from
/// nothing on every thread count.
#[test]
fn a_chain_that_reads_a_chain_of_another_cube() {
    let _one = serial();
    let _held = small();
    let (b, rules, closing) = through_a_chain_of_another_cube(5, 400);
    let cells = [b.total("Closing"), b.cell("i2", "All Period", "Closing"), b.cell("All Item", "p399", "Closing")];
    let want = [sum_all(&closing), closing[2].iter().sum(), closing.iter().map(|c| c[399]).sum()];
    for rules in &rules {
        b.lab.every_way("Bal", rules, &cells, &want, "a chain of another cube");
    }
}

/// The same with one series of 9,000 periods and kernels that follow a
/// chain 5,671 cells (26,000 periods at the server's depth), either chain
/// read first: what the chunks worked out of the other cube's chain is
/// handed on with the cube's own, so the thread that takes the rest goes
/// on with both. (With the cube's own alone it walked the other's from its
/// first period, further than it goes, and the total was refused as
/// recursive.) The cells worked out are counted, two totals of each cube
/// to a read: no more than twice one thread's work.
#[test]
fn a_long_chain_that_reads_a_long_chain_of_another_cube() {
    let _one = serial();
    let _held = shallow(5_671);
    let (b, rules, closing) = through_a_chain_of_another_cube(1, 9_000);
    let cells = [b.total("Closing")];
    let want = [sum_all(&closing)];
    for rules in &rules {
        let counted = b.lab.together_on(&[3, 12], "Bal", rules, &cells, &want, "a long chain of another cube");
        for (threads, s) in counted {
            assert_eq!((s.kernel_series_uneven, s.kernel_series_splits), (2, 2), "{threads} threads: {s:?}");
            assert!(s.kernel_series_handed > 0, "{threads} threads: {s:?}");
            assert!(s.kernel_series_reads <= 2 * 4 * 9_000, "{threads} threads: {} cells", s.kernel_series_reads);
        }
    }
}

/// A step that depends on a stored cell: two periods back where a rate is
/// stored, else one.
#[test]
fn a_chain_whose_step_is_conditional() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 5, 400);
    let two = |i: usize, p: usize| p >= 2 && mix_of("rate", (i * 1_000 + p) as f64).is_multiple_of(5);
    let mut cells = Vec::new();
    for i in 0..5 {
        for p in 0..400 {
            if two(i, p) {
                cells.push((b.leaf(i, p, "Rate"), 1.0));
            }
        }
    }
    b.lab.write("Bal", &cells);
    let rules = format!(
        "['Opening'] = N: IF(DIMIX('Period', !Period) = 1, 0, IF(['Rate'] > 0, {}, {}));\n\
         ['Closing'] = N: ['Opening'] + ['Flow'];\n",
        b.prev("Closing", 2),
        b.prev("Closing", 1)
    );
    let mut closing = vec![vec![0.0; 400]; 5];
    for i in 0..5 {
        for p in 0..400 {
            let opening = match p {
                0 => 0.0,
                _ if two(i, p) => closing[i][p - 2],
                _ => closing[i][p - 1],
            };
            closing[i][p] = opening + b.flows[i][p];
        }
    }
    let cells = [b.total("Closing"), b.cell("i1", "All Period", "Closing")];
    b.lab.every_way("Bal", &rules, &cells, &[sum_all(&closing), closing[1].iter().sum()], "conditional step");
}

/// The rules of a chain that runs from the last period to the first (each
/// opening the next period's closing), a stored balance starting it again.
fn backwards(b: &Bal) -> String {
    format!(
        "['Opening'] = N: IF(['Flag'] > 0, ['Alt'], IF(DIMIX('Period', !Period) = {}, 0, {}));\n\
         ['Closing'] = N: ['Opening'] + ['Flow'];\n",
        b.periods,
        b.db("!Item", "DIMNM('Period', DIMIX('Period', !Period) + 1)", "'Closing'")
    )
}

/// What `backwards` gives for every closing.
fn backwards_closings(b: &Bal) -> Vec<Vec<f64>> {
    let mut closing = vec![vec![0.0; b.periods]; b.items];
    for i in 0..b.items {
        for p in (0..b.periods).rev() {
            let opening = match b.cuts[i][p] {
                Some(balance) => balance,
                None if p + 1 == b.periods => 0.0,
                None => closing[i][p + 1],
            };
            closing[i][p] = opening + b.flows[i][p];
        }
    }
    closing
}

/// A chain against the order of its periods: every leaf a chunk starts
/// with is the deepest of its chunk. Cut every 25 periods for half of six
/// items, and one series of 600 not cut.
#[test]
fn a_chain_from_the_last_period_to_the_first() {
    let _one = serial();
    let _held = small();
    for (items, periods) in [(6, 300), (1, 600)] {
        let mut b = full(&IPM, items, periods);
        b.cut(|i, p| (items > 1 && i % 2 == 0 && p % 25 == 24).then_some(i as f64));
        let closing = backwards_closings(&b);
        let cells = [b.total("Closing"), b.cell("All Item", "p0", "Closing")];
        let want = [sum_all(&closing), closing.iter().map(|c| c[0]).sum()];
        b.lab.every_way("Bal", &backwards(&b), &cells, &want, &format!("backwards {items}x{periods}"));
    }
}

/// One balance carried forward and one carried backward in one cube.
#[test]
fn a_chain_forwards_and_a_chain_backwards_in_one_cube() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 4, 300);
    let rules = format!(
        "{}['Second'] = N: IF(DIMIX('Period', !Period) = 300, 0, {}) + ['Flow'];\n",
        b.classic(1, ""),
        b.db("!Item", "DIMNM('Period', DIMIX('Period', !Period) + 1)", "'Second'")
    );
    let mut second = vec![vec![0.0; 300]; 4];
    for i in 0..4 {
        for p in (0..300).rev() {
            second[i][p] = if p == 299 { 0.0 } else { second[i][p + 1] } + b.flows[i][p];
        }
    }
    let cells = [b.total("Closing"), b.total("Second")];
    b.lab.every_way("Bal", &rules, &cells, &[sum_all(&b.closings(1)), sum_all(&second)], "both ways");
}

/// A flow that reads a total of another cube too large to walk, which the
/// leaves wait for: asked for in one round and read between rounds, with
/// the chunks, the split by series and what was handed on in the round
/// after.
#[test]
fn a_chain_whose_flow_waits_for_a_total_of_another_cube() {
    let _one = serial();
    let _held = small();
    let mut b = Bal::new(&["Measure", "Item", "Period"], 24, 200);
    b.lab.dim("Lane", "l", 3);
    b.lab.all("Lane", "l", 3);
    b.lab.cube("Mov", &["Item", "Period", "Lane"]);
    b.lab.also.lock().unwrap().push(("Mov".into(), "[] = N: IF(DIMIX('Period', !Period) < 0, 1, CONTINUE);".into()));
    let mut cells = Vec::new();
    let mut pool = vec![0.0; 200];
    for i in 0..24 {
        for p in 0..200 {
            for lane in 0..3 {
                let v = (mix_of("lane", (i * 10_000 + p * 10 + lane) as f64) % 5) as f64 * 0.25;
                cells.push((names(&[&format!("i{i}"), &format!("p{p}"), &format!("l{lane}")]), v));
                b.flows[i][p] += v;
                pool[p] += v * 0.5;
            }
        }
    }
    b.lab.write("Mov", &cells);
    for row in b.flows.iter_mut() {
        for (flow, pool) in row.iter_mut().zip(&pool) {
            *flow += pool;
        }
    }
    b.cut(|i, p| (i % 3 == 0 && p % 12 == 0).then_some(i as f64));
    let rules = format!(
        "{}['Flow'] = N: DB('Mov', !Item, !Period, 'All Lane') + DB('Mov', 'All Item', !Period, 'All Lane') * 0.5;\n",
        b.classic(1, "")
    );
    let closing = b.closings(1);
    let cells = [b.total("Closing"), b.cell("i23", "All Period", "Closing")];
    let counted = b.lab.every_way("Bal", &rules, &cells, &[sum_all(&closing), closing[23].iter().sum()], "pool");
    assert!(counted.iter().any(|(_, s)| s.kernel_rounds > 1), "a round that waited for totals");
    // With a cell of one item that reads itself at the second period, met
    // before anything is waited for: what only waits for the totals is not
    // given up with it, and no other item's leaves are read one by one.
    // The same where the total waited for is read through a rule of a total
    // of this cube, which every item's flow reads.
    b.lab.write("Bal", &[(b.leaf(4, 1, "Side"), 1.0)]);
    let rules = rules.replacen("'Flow'] = N: ", "'Flow'] = N: IF(['Side'] > 0, ['Closing'], 0) + ", 1);
    let rules = rules.replacen("['Opening'] + ['Flow']", "['Flow'] + ['Opening']", 1);
    let pool = "DB('Mov', 'All Item', !Period, 'All Lane') * 0.5";
    let through = rules.replacen(pool, "['All Item', 'Side']", 1) + &format!("['All Item', 'Side'] = C: {pool};\n");
    let want = [f64::NAN, closing[23].iter().sum()];
    for (rules, what) in [(rules, "pool, a cell that reads itself"), (through, "pool through a total's rule")] {
        for (threads, s) in b.lab.together_on(&[1, 3, 12], "Bal", &rules, &cells, &want, what) {
            assert!(s.kernel_rounds > 1 && s.reads <= 2_000, "{what}, {threads} threads: {s:?}");
        }
    }
}

// What tells one series from another.

/// The statements' areas as a list of the items `from..to`.
fn listed(from: usize, to: usize) -> String {
    format!("{{{}}}, ", (from..to).map(|i| format!("'i{i}'")).collect::<Vec<_>>().join(", "))
}

/// Every item named in the statements' areas: each is a series of its own.
#[test]
fn items_listed_in_the_rules() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 12, 300);
    b.cut(|i, p| (i % 2 == 0 && p % 12 == 0).then_some(i as f64 * 0.5));
    let went = classic(&b, 1, &listed(0, 12), "listed");
    assert!(went.2 > 0, "by series: {went:?}");
    classic(&full(&IPM, 3, 500), 1, &listed(0, 3), "three listed");
}

/// A run of the items listed, the others with no rule: their closings are
/// what is stored for them, at a few periods, and no chain holds them.
#[test]
fn a_run_of_the_items_listed_and_the_others_stored() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 10, 300);
    let mut closing = b.closings(1);
    let mut cells = Vec::new();
    for i in (0..2).chain(8..10) {
        for p in 0..300 {
            closing[i][p] = if p % 7 == i { (p % 13) as f64 - 2.5 } else { 0.0 };
            if closing[i][p] != 0.0 {
                cells.push((b.leaf(i, p, "Closing"), closing[i][p]));
            }
        }
    }
    b.lab.write("Bal", &cells);
    let cells = [b.total("Closing"), b.cell("i1", "All Period", "Closing"), b.cell("i7", "All Period", "Closing")];
    let want = [sum_all(&closing), closing[1].iter().sum(), closing[7].iter().sum()];
    b.lab.every_way("Bal", &b.classic(1, &listed(2, 8)), &cells, &want, "a run listed");
}

/// One item named alone in a statement of its own (its chain adds one a
/// period), the others listed in another.
#[test]
fn one_item_named_alone_among_listed_ones() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 8, 300);
    let first = "DIMIX('Period', !Period) = 1";
    let rules = format!(
        "['i0', 'Opening'] = N: IF({first}, 5, {} + 1);\n[{}'Opening'] = N: IF({first}, 0, {});\n\
         ['Closing'] = N: ['Opening'] + ['Flow'];\n",
        b.prev("Closing", 1),
        listed(1, 8),
        b.prev("Closing", 1)
    );
    let mut closing = b.closings(1);
    let mut balance = 0.0;
    for p in 0..300 {
        balance = if p == 0 { 5.0 } else { balance + 1.0 } + b.flows[0][p];
        closing[0][p] = balance;
    }
    let cells = [b.total("Closing"), b.cell("i0", "All Period", "Closing"), b.cell("i7", "All Period", "Closing")];
    let want = [sum_all(&closing), closing[0].iter().sum(), closing[7].iter().sum()];
    b.lab.every_way("Bal", &rules, &cells, &want, "one named alone");
}

/// The listed items all take one named item's last closing from their own
/// (the named item is left with its flow): no item tells series apart, and
/// every leaf is of one series.
#[test]
fn listed_items_that_all_read_one_named_item() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 8, 300);
    let rules = format!(
        "[{}'Opening'] = N: IF(DIMIX('Period', !Period) = 1, 0, {} - {});\n\
         [{}'Closing'] = N: ['Opening'] + ['Flow'];\n",
        listed(0, 8),
        b.prev("Closing", 1),
        b.db("'i0'", &Bal::before(1), "'Closing'"),
        listed(0, 8)
    );
    let mut closing = vec![vec![0.0; 300]; 8];
    for p in 0..300 {
        for i in 0..8 {
            let opening = if p == 0 { 0.0 } else { closing[i][p - 1] - closing[0][p - 1] };
            closing[i][p] = opening + b.flows[i][p];
        }
    }
    let cells = [b.total("Closing"), b.cell("i0", "All Period", "Closing"), b.cell("i7", "All Period", "Closing")];
    let want = [sum_all(&closing), closing[0].iter().sum(), closing[7].iter().sum()];
    let counted = b.lab.every_way("Bal", &rules, &cells, &want, "all read one named");
    assert!(ways(&counted).1 > 0, "one series: in chunks first, {:?}", ways(&counted));
}

/// References that name the measure twice (the last one is read), in the
/// chain's own statements.
#[test]
fn a_position_named_twice_in_a_chains_references() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 4, 300);
    b.cut(|i, p| (i == 1 && p % 60 == 30).then_some(9.0));
    let rules = format!(
        "['Opening'] = N: IF(['Alt', 'Flag'] > 0, ['Flag', 'Alt'], IF(DIMIX('Period', !Period) <= 1, 0, {}));\n\
         ['Closing'] = N: ['Flow', 'Opening'] + ['Opening', 'Flow'];\n",
        b.prev("Closing", 1)
    );
    let (cells, want) = classic_cells(&b, 1);
    b.lab.every_way("Bal", &rules, &cells, &want, "named twice");
    // (Read alone, a leaf's `['Flow', 'Opening']` was the opening as stored,
    // not the rule's: every closing was its own flow.)
    let closing = b.closings(1);
    let leaves = [b.leaf(0, 1, "Closing"), b.leaf(1, 31, "Closing"), b.leaf(3, 299, "Closing")];
    b.lab.alone("Bal", &rules, &leaves, &[closing[0][1], closing[1][31], closing[3][299]], "named twice");
}

/// Statements whose areas overlap: the first that holds a cell gives it.
/// Items 0 to 2 carry their closing forward, items 2 and 3 are told to add
/// a quarter each period (item 2 is the first statement's), the rest a
/// half, and one item passes its statement on to the next.
#[test]
fn chained_statements_whose_areas_overlap() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 7, 300);
    let first = "DIMIX('Period', !Period) = 1";
    let prev = b.prev("Closing", 1);
    let rules = format!(
        "[{}'Opening'] = N: IF({first}, 0, {prev});\n[{}'Opening'] = N: IF({first}, 0, {prev} + 0.25);\n\
         ['Opening'] = N: IF(!Item @= 'i5', CONTINUE, IF({first}, 0, {prev} + 0.5));\n\
         ['Opening'] = N: IF({first}, 1, {prev} - 1);\n['Closing'] = N: ['Opening'] + ['Flow'];\n",
        listed(0, 3),
        listed(2, 4)
    );
    let mut closing = vec![vec![0.0; 300]; 7];
    for i in 0..7 {
        for p in 0..300 {
            let last = if p == 0 { 0.0 } else { closing[i][p - 1] };
            let opening = match (i, p) {
                (5, 0) => 1.0,
                (_, 0) => 0.0,
                (0..=2, _) => last,
                (3, _) => last + 0.25,
                (5, _) => last - 1.0,
                _ => last + 0.5,
            };
            closing[i][p] = opening + b.flows[i][p];
        }
    }
    let cells: Vec<Vec<String>> =
        (0..7).map(|i| b.cell(&format!("i{i}"), "All Period", "Closing")).chain([b.total("Closing")]).collect();
    let want: Vec<f64> = closing.iter().map(|c| c.iter().sum()).chain([sum_all(&closing)]).collect();
    b.lab.every_way("Bal", &rules, &cells, &want, "overlapping areas");
}

/// A text stored beside the balances says where a chain starts again.
#[test]
fn a_chain_cut_where_a_stored_text_says_so() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 4, 300);
    b.lab.element("Measure", "Note", ElementType::String);
    let mut notes = Vec::new();
    for i in 0..4 {
        for p in (10 + i * 5..300).step_by(40) {
            notes.push(b.lab.cell_write("Bal", &b.leaf(i, p, "Note"), if p % 80 < 40 { "anew" } else { "on" }));
            if p % 80 < 40 {
                b.cuts[i][p] = Some(0.0);
            }
        }
    }
    b.lab.run(vec![Op::WriteCells { cube: "Bal".into(), cells: notes }]);
    let rules = format!(
        "['Opening'] = N: IF(['Note'] @= 'anew', 0, IF(DIMIX('Period', !Period) = 1, 0, {}));\n\
         ['Closing'] = N: ['Opening'] + ['Flow'];\n",
        b.prev("Closing", 1)
    );
    let (cells, want) = classic_cells(&b, 1);
    b.lab.every_way("Bal", &rules, &cells, &want, "cut by a text");
}

/// The text is itself a rule's: the chain starts again where the flow is
/// more than one.
#[test]
fn a_chain_cut_where_a_text_from_a_rule_says_so() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 4, 300);
    b.lab.element("Measure", "Note", ElementType::String);
    for i in 0..4 {
        for p in 0..300 {
            if b.flows[i][p] > 1.0 {
                b.cuts[i][p] = Some(0.0);
            }
        }
    }
    let rules = format!(
        "['Note'] = S: IF(['Flow'] > 1, 'anew', '');\n\
         ['Opening'] = N: IF(['Note'] @= 'anew', 0, IF(DIMIX('Period', !Period) = 1, 0, {}));\n\
         ['Closing'] = N: ['Opening'] + ['Flow'];\n",
        b.prev("Closing", 1)
    );
    let (cells, want) = classic_cells(&b, 1);
    b.lab.every_way("Bal", &rules, &cells, &want, "cut by a rule's text");
}

/// Items under several parents: two groups that share items, a total of
/// both (the shared items twice), and a group at a negative weight; every
/// one for all periods and for a half of them, in one read.
#[test]
fn an_item_under_several_parents() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 9, 200);
    b.cut(|i, p| (i % 3 == 0 && p % 50 == 0).then_some(1.5));
    let mut items = Tree::new("Item", "i", 9);
    items.over(&b.lab, "East", 0..6);
    items.over(&b.lab, "West", 4..9);
    items.add(&b.lab, "Both", &[("East".into(), 1.0), ("West".into(), 1.0)]);
    items.add(&b.lab, "Apart", &[("East".into(), 1.0), ("West".into(), -1.0), ("i4".into(), 2.0)]);
    let mut periods = Tree::new("Period", "p", 200);
    periods.over(&b.lab, "Half", 0..100);
    let closing = b.closings(1);
    let (mut cells, mut want) = (Vec::new(), Vec::new());
    for item in ["East", "West", "Both", "Apart", "All Item", "i4"] {
        for period in ["All Period", "Half", "p199"] {
            cells.push(b.cell(item, period, "Closing"));
            want.push(weighed(&closing, items.w(item), periods.w(period)));
        }
    }
    b.lab.every_way("Bal", &b.classic(1, ""), &cells, &want, "several parents");
}

/// 800 series of six periods: many more series than the 16 to 96 buckets
/// they are gathered in, so every bucket holds many.
#[test]
fn many_series_in_few_buckets() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 800, 6);
    b.cut(|i, p| (i % 5 == 0 && p == 3).then_some(2.0));
    let went = classic(&b, 1, "", "800 series of 6");
    assert_eq!(went, (0, 0, 7, 0), "by series alone, on every thread count but one");
}

/// One series of `long` periods among `short` of twelve: the short items'
/// statements name the first twelve periods, past which they have no rule
/// and nothing stored. Read every way.
fn uneven_lengths(long: usize, short: usize) -> (u64, u64, u64, u64) {
    let mut b = Bal::new(&IPM, short + 1, long);
    b.flow(|i, p| if i == 0 || p < 12 { quarter(i, p) } else { 0.0 });
    let year = (0..12).map(|p| format!("'p{p}'")).collect::<Vec<_>>().join(", ");
    let chain = format!("IF(DIMIX('Period', !Period) = 1, 0, {})", b.prev("Closing", 1));
    let rules = format!(
        "['i0', 'Opening'] = N: {chain};\n[{}{{{year}}}, 'Opening'] = N: {chain};\n\
         ['Closing'] = N: ['Opening'] + ['Flow'];\n",
        listed(1, short + 1)
    );
    let (mut all, mut first) = (0.0, 0.0);
    for i in 0..=short {
        let mut balance = 0.0;
        for p in 0..if i == 0 { long } else { 12 } {
            balance += b.flows[i][p];
            all += balance;
            if i == 0 {
                first += balance;
            }
        }
    }
    let cells = [b.total("Closing"), b.cell("i0", "All Period", "Closing")];
    let what = format!("one series of {long} among {short} of 12");
    ways(&b.lab.every_way("Bal", &rules, &cells, &[all, first], &what))
}

/// One series of 3,000 periods among 200 of twelve.
#[test]
fn series_of_very_uneven_lengths() {
    let _one = serial();
    let _held = small();
    let went = uneven_lengths(3_000, 200);
    assert!(went.1 > 0 && went.2 > 0, "{went:?}");
}

/// Every total and some leaves of a model of `roll_forward/model.rs` (its
/// own plain loop says what they hold), from nothing on every thread count.
fn model_every_way(order: &[D], rules: Rules, items: usize, periods: usize) {
    let m = Model::build(&Shape::new(order, items, periods), rules);
    for threads in THREADS {
        let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
        m.drop_rules();
        m.set_rules(&m.rule_text());
        m.check(true, 24, &format!("{order:?} {rules:?}, {threads} threads"));
        m.drop_rules();
        m.set_rules(&m.rule_text());
        m.check(false, 0, &format!("{order:?} {rules:?}, {threads} threads, alone"));
    }
}

/// A version named in the chained reads where the statements pin one: the
/// plan carried forward from the actual and from half of itself, and a
/// side balance where a stored mark is set. The version is left out of
/// what tells series apart, both versions of an item one series.
#[test]
fn a_version_the_chained_reads_name() {
    let _one = serial();
    let _held = small();
    model_every_way(&[D::Item, D::Period, D::Version, D::Measure], Rules::Versions, 9, 12);
    model_every_way(&[D::Version, D::Measure, D::Period, D::Item], Rules::Versions, 9, 12);
}

/// Chains that keep to no series: every item reads the first item's, or
/// the item before's (stepped along two dimensions). Their leaves go in
/// even chunks with no limit.
#[test]
fn chains_that_keep_to_no_series() {
    let _one = serial();
    let _held = small();
    model_every_way(&[D::Item, D::Period, D::Measure], Rules::LiteralItem, 7, 30);
    model_every_way(&[D::Period, D::Item, D::Measure], Rules::TwoSteps, 7, 40);
}

/// Two dimensions (no measure: each period one more than the last) and
/// six, in two orders each.
#[test]
fn chains_in_two_and_in_six_dimensions() {
    let _one = serial();
    let _held = small();
    model_every_way(&[D::Period, D::Item], Rules::Counter, 6, 120);
    model_every_way(&[D::Item, D::Period], Rules::Counter, 6, 120);
    let six = [D::Region, D::Item, D::Channel, D::Period, D::Version, D::Measure];
    model_every_way(&six, Rules::Classic, 4, 30);
    model_every_way(&[D::Measure, D::Channel, D::Version, D::Period, D::Item, D::Region], Rules::Alternating, 4, 30);
}

// Rules that lead back to themselves, and chains as deep as is followed.

/// A cell that reads itself where a rate is stored: an error cell there,
/// and in every total over it, on every thread count; every other cell
/// and total as its leaves say.
#[test]
fn a_cell_that_reads_itself_is_an_error_cell_and_poisons_its_totals_alone() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 2, 60);
    b.lab.write("Bal", &[(b.leaf(1, 40, "Rate"), 1.0)]);
    let rules = format!("{}['Side'] = N: IF(['Rate'] > 0, ['Side'] + 1, ['Closing']);\n", b.classic(1, ""));
    let closing = b.closings(1);
    // (One total over the cell: a total that holds an error cell takes some
    // tenths of a second to read here, whatever the size of the cube.)
    let cells = [
        b.total("Side"),
        b.leaf(1, 40, "Side"),
        b.cell("i0", "All Period", "Side"),
        b.cell("All Item", "p39", "Side"),
        b.cell("All Item", "p41", "Side"),
        b.total("Closing"),
    ];
    let at = |p: usize| closing.iter().map(|c| c[p]).sum::<f64>();
    let nan = f64::NAN;
    let want = [nan, nan, closing[0].iter().sum(), at(39), at(41), sum_all(&closing)];
    b.lab.every_way("Bal", &rules, &cells, &want, "a cell that reads itself");
}

/// Two measures that read each other where a rate is stored, 680 periods
/// down the chain of one item of two: that closing and every one after it
/// are error cells, and so is the total over them (the grand total; that
/// of the item's last periods with the shallow kernels), on every thread count
/// (the chunks that meet it stop, the series is gone on with from what
/// they hand on, and no number is made up for it); the periods before it,
/// the other item and the totals over those alone are as their leaves
/// say. With kernels as deep as the server's, and on three and on twelve
/// threads with kernels that follow 256 cells.
#[test]
fn a_cycle_far_down_a_long_chain_poisons_what_follows_it_alone() {
    let _one = serial();
    let _held = small();
    for depth in [16_384, 256] {
        let _depth = tuning::hold(&tuning::KERNEL_DEPTH_CELLS, depth);
        let b = full(&IPM, 2, 700);
        b.lab.write("Bal", &[(b.leaf(1, 680, "Rate"), 1.0)]);
        let mut periods = Tree::new("Period", "p", 700);
        periods.over(&b.lab, "Before", 0..680);
        periods.over(&b.lab, "After", 680..700);
        let rules = format!(
            "['Opening'] = N: IF(DIMIX('Period', !Period) = 1, 0, {});\n\
             ['Closing'] = N: ['Opening'] + ['Flow'] + IF(['Rate'] > 0, ['Side'], 0);\n['Side'] = N: ['Closing'];\n",
            b.prev("Closing", 1)
        );
        let closing = b.closings(1);
        let over = if depth == 256 { b.cell("i1", "After", "Closing") } else { b.total("Closing") };
        let cells = [
            over,
            b.leaf(1, 680, "Closing"),
            b.leaf(1, 699, "Opening"),
            b.cell("All Item", "Before", "Closing"),
            b.cell("i1", "Before", "Closing"),
            b.cell("i0", "All Period", "Closing"),
            b.leaf(1, 679, "Closing"),
        ];
        let nan = f64::NAN;
        let want = [
            nan,
            nan,
            nan,
            weighed(&closing, &[1.0; 2], periods.w("Before")),
            weighed(&closing[1..2], &[1.0], periods.w("Before")),
            closing[0].iter().sum(),
            closing[1][679],
        ];
        let on = if depth == 256 { &[3, 12][..] } else { &THREADS[..] };
        b.lab.every_way_on(on, "Bal", &rules, &cells, &want, &format!("a cycle far down, kernels {depth} deep"));
    }
}

/// Two versions of a balance, each statement naming its version in the
/// cell it reads, so both are one series to the split: the actual cut by a
/// stored balance every 12 periods, with a cell at its sixth period that
/// reads itself, and the plan not cut. The total over both is an error
/// cell and the plan's totals are its leaves' sums, over 8,000 periods on
/// five and on twelve threads: a kernel that gives up at the circular
/// cell goes on with the leaves after it. (It gave up all the rest of its
/// thread's: the plan's last periods, read one by one from further down
/// than a leaf alone is followed, refused the total as recursive.) What
/// is read one by one is the leaves the circular cell leads to alone.
#[test]
fn a_cycle_in_one_version_leaves_the_leaves_of_another_to_the_kernels() {
    let _one = serial();
    let _held = small();
    const N: usize = 8_000;
    let lab = Lab::new();
    lab.dim_of("Version", &["Actual", "Plan"], ElementType::Numeric);
    lab.rollup("Version", "Both", &[("Actual".into(), 1.0), ("Plan".into(), 1.0)]);
    lab.dim("Period", "p", N);
    lab.all("Period", "p", N);
    lab.dim_of("Measure", &BAL_MEASURES, ElementType::Numeric);
    lab.cube("Bal", &["Version", "Period", "Measure"]);
    let at = |v: &str, p: usize, m: &str| names(&[v, &format!("p{p}"), m]);
    let (mut cells, mut plan) = (vec![(at("Actual", 5, "Side"), 1.0)], Vec::new());
    let mut balance = 0.0;
    for p in 0..N {
        balance += quarter(1, p);
        plan.push(balance);
        cells.push((at("Actual", p, "Flow"), quarter(0, p)));
        cells.push((at("Plan", p, "Flow"), quarter(1, p)));
        if p % 12 == 0 {
            cells.extend([(at("Actual", p, "Flag"), 1.0), (at("Actual", p, "Alt"), 2.0)]);
        }
    }
    lab.write("Bal", &cells);
    let before = |v: &str| {
        let last = format!("DB('Bal', '{v}', {}, 'Closing')", Bal::before(1));
        format!("IF(DIMIX('Period', !Period) = 1, 0, {last})")
    };
    let rules = format!(
        "['Actual', 'Opening'] = N: IF(['Flag'] > 0, ['Alt'], IF(['Side'] > 0, ['Closing'], {}));\n\
         ['Plan', 'Opening'] = N: {};\n['Closing'] = N: ['Opening'] + ['Flow'];\n",
        before("Actual"),
        before("Plan")
    );
    let cells = [names(&["Both", "All Period", "Closing"]), names(&["Plan", "All Period", "Closing"])];
    let want = [f64::NAN, plan.iter().sum()];
    for (threads, s) in lab.together_on(&[1, 5, 12], "Bal", &rules, &cells, &want, "a cycle in one version") {
        // (The circular cell's year: 7 closings, and what they read.)
        assert!(s.reads <= 40, "{threads} threads: {} cells read one by one", s.reads);
    }
}

/// A cell that reads itself in every one of 40 items, at its sixth period
/// of 300, chains not cut: every item's later leaves are error cells, and
/// the kernels tell so without going round each circle as far as they
/// follow a chain: the cells they work out are counted, no more than a
/// few whole descents a thread over what the chains hold.
#[test]
fn a_cycle_in_every_series_is_not_gone_round_from_every_leaf() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 40, 300);
    let marks: Vec<(Vec<String>, f64)> = (0..40).map(|i| (b.leaf(i, 5, "Side"), 1.0)).collect();
    b.lab.write("Bal", &marks);
    let rules = b.classic(1, "").replace("'Opening'] = N: ", "'Opening'] = N: IF(['Side'] > 0, ['Closing'], ");
    let rules = rules.replacen(");\n", "));\n", 1);
    let mut periods = Tree::new("Period", "p", 300);
    periods.over(&b.lab, "Before", 0..5);
    let closing = b.closings(1);
    let cells = [b.total("Closing"), b.cell("All Item", "Before", "Closing")];
    let want = [f64::NAN, weighed(&closing, &[1.0; 40], periods.w("Before"))];
    for (threads, s) in b.lab.together_on(&[1, 3, 12], "Bal", &rules, &cells, &want, "a cycle in every series") {
        let most = 24_000 + 2 * threads as u64 * 16_384;
        assert!(s.kernel_series_reads <= most, "{threads} threads: {} cells, {most} at most", s.kernel_series_reads);
    }
}

/// A total over a chained measure and one that no chain holds, where one
/// cell of the latter reads itself: the threads that work out the leaves
/// no chain holds, beside the split by series, go on past it with the
/// leaves after it. (One that gave up there would leave the rest of its
/// part to be read one by one.)
#[test]
fn a_cycle_beside_the_chains_leaves_the_leaves_after_it_to_the_kernels() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 40, 300);
    b.lab.write("Bal", &[(b.leaf(5, 5, "Side"), 1.0)]);
    b.lab.rollup("Measure", "Either", &[("Closing".into(), 1.0), ("Second".into(), 1.0)]);
    let rules = format!("{}['Second'] = N: IF(['Side'] > 0, ['Second'], ['Flow'] * 2);\n", b.classic(1, ""));
    let twice = (0..300).map(|p| 2.0 * quarter(7, p)).sum::<f64>();
    let cells = [b.total("Either"), b.cell("i7", "All Period", "Either")];
    let want = [f64::NAN, b.closings(1)[7].iter().sum::<f64>() + twice];
    for (threads, s) in b.lab.together_on(&[1, 3, 12], "Bal", &rules, &cells, &want, "a cycle beside the chains") {
        assert!(threads == 1 || s.kernel_series_splits > 0, "{threads} threads: {:?}", way(&s));
        assert!(s.reads <= 8, "{threads} threads: {} cells read one by one", s.reads);
    }
}

/// A cycle through another cube: the closing adds a cell of a second cube
/// where a rate is stored, and that cell is the closing itself.
#[test]
fn a_cycle_through_another_cube_is_an_error_cell() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 2, 100);
    b.lab.cube("Src", &IPM);
    b.lab.also.lock().unwrap().push(("Src".into(), "['Closing'] = N: DB('Bal', !Item, !Period, 'Closing');".into()));
    b.lab.write("Bal", &[(b.leaf(0, 70, "Rate"), 1.0)]);
    let rules = format!(
        "['Opening'] = N: IF(DIMIX('Period', !Period) = 1, 0, {});\n\
         ['Closing'] = N: ['Opening'] + ['Flow'] + IF(['Rate'] > 0, DB('Src', !Item, !Period, 'Closing'), 0);\n",
        b.prev("Closing", 1)
    );
    let closing = b.closings(1);
    let cells = [
        b.total("Closing"),
        b.leaf(0, 70, "Closing"),
        b.leaf(0, 99, "Opening"),
        b.cell("i1", "All Period", "Closing"),
        b.leaf(0, 69, "Closing"),
    ];
    let want = [f64::NAN, f64::NAN, f64::NAN, closing[1].iter().sum(), closing[0][69]];
    b.lab.every_way("Bal", &rules, &cells, &want, "a cycle through another cube");
}

/// A statement that names its own cell under a condition that never
/// holds is no cycle: every total is read, on every thread count.
#[test]
fn a_cell_named_in_its_own_rule_where_no_cell_reads_it_is_no_cycle() {
    let _one = serial();
    let _held = small();
    let b = full(&IPM, 4, 300);
    let rules = format!(
        "['Opening'] = N: IF(DIMIX('Period', !Period) = 1, 0, {});\n\
         ['Closing'] = N: ['Opening'] + ['Flow'] + IF(['Rate'] > 1000, ['Closing'], 0);\n",
        b.prev("Closing", 1)
    );
    let (cells, want) = classic_cells(&b, 1);
    b.lab.every_way("Bal", &rules, &cells, &want, "no cycle");
}

/// A leaf read alone is followed 2,500 periods back and no further: the
/// 2,500th closing of a chain is read, the 2,501st is refused as recursive
/// (or read right: never another number), as before the leaves of few long
/// series were split another way; the total over all 2,501 is read on
/// every thread count.
#[test]
fn a_leaf_alone_at_the_depth_it_is_followed_and_one_deeper() {
    let _one = serial();
    let _held = small();
    let mut b = Bal::new(&IPM, 1, 2_501);
    b.flow(|_, p| (p % 4) as f64 + 1.0);
    let closing = b.closings(1);
    let rules = b.classic(1, "");
    for threads in [1, 12] {
        let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
        b.lab.rules("Bal", &rules);
        assert_eq!(b.lab.try_one("Bal", &b.leaf(0, 2_499, "Closing")), Ok(closing[0][2_499]), "{threads} threads");
        b.lab.rules("Bal", &rules);
        match b.lab.try_one("Bal", &b.leaf(0, 2_500, "Closing")) {
            Err(e) => assert!(e.contains(RECURSIVE), "{threads} threads: {e}"),
            Ok(v) => assert_eq!(v, closing[0][2_500], "{threads} threads"),
        }
    }
    b.lab.every_way("Bal", &rules, &[b.total("Closing")], &[sum_all(&closing)], "2,501 periods");
}

/// The longest chain against the order of its periods that is read at all
/// on one thread: 8,193 periods, the first leaf 16,386 cells from the end
/// of its chain.
const BACKWARDS_MOST: usize = 8_193;

/// One series of `periods` that runs from its last period to its first,
/// its total read from nothing on the thread counts given.
fn against_the_order(periods: usize, on: &[usize]) {
    let b = full(&IPM, 1, periods);
    let want = sum_all(&backwards_closings(&b));
    let what = format!("backwards, {periods} periods");
    b.lab.together_on(on, "Bal", &backwards(&b), &[b.total("Closing")], &[want], &what);
}

/// A chain against the order of its periods, as long as one thread reads
/// it: read on one thread, three and twelve as well (on every thread count
/// in `the_longest_shapes_on_every_thread_count`). One period longer it is
/// refused as recursive on one thread, as it was, and on twelve refused or
/// read right: the chunks hand on the end of the chain, which is as much
/// less to follow.
#[test]
fn a_chain_against_the_order_of_its_periods_as_deep_as_is_followed() {
    let _one = serial();
    let _held = small();
    against_the_order(BACKWARDS_MOST, &[1, 3, 12]);
    let b = full(&IPM, 1, BACKWARDS_MOST + 1);
    let want = sum_all(&backwards_closings(&b));
    for threads in [1, 12] {
        let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
        b.lab.rules("Bal", &backwards(&b));
        match b.lab.try_read("Bal", &[b.total("Closing")]) {
            Err(e) => assert!(e.contains(RECURSIVE), "{threads} threads: {e}"),
            Ok(v) => assert_eq!((v[0], threads), (want, 12), "read right, and only where the chunks help"),
        }
    }
}

// What was written, and who reads.

/// The rules set anew for a read on `threads` threads.
fn anew(b: &Bal, rules: &str, threads: usize) -> tuning::Held {
    let held = tuning::hold(&tuning::KERNEL_THREADS, threads);
    b.lab.rules("Bal", rules);
    held
}

/// Cells as a model of the cube sees them (a transaction's, a snapshot's).
fn read_in(b: &Bal, model: &saltydb_core::Model, cells: &[Vec<String>]) -> Vec<f64> {
    let coords: Vec<Vec<u32>> = cells.iter().map(|c| b.lab.coords("Bal", c)).collect();
    let refs: Vec<&[u32]> = coords.iter().map(Vec::as_slice).collect();
    model.read_many(model.cube("Bal").unwrap(), &refs).unwrap().into_iter().map(number).collect()
}

/// A cube of 6 items by 300 periods, a balance stored every 50, with a
/// roll-up of every 25 periods; the cells read: each roll-up over every
/// item, the grand total, one item.
fn spans() -> (Bal, Tree, Vec<Vec<String>>) {
    let mut b = full(&IPM, 6, 300);
    b.cut(|i, p| (p % 50 == 0).then_some((i + p / 50) as f64));
    let mut t = Tree::new("Period", "p", 300);
    let mut cells = Vec::new();
    for k in 0..12 {
        t.over(&b.lab, &format!("S{k}"), k * 25..k * 25 + 25);
        cells.push(b.cell("All Item", &format!("S{k}"), "Closing"));
    }
    cells.push(b.total("Closing"));
    cells.push(b.cell("i2", "All Period", "Closing"));
    (b, t, cells)
}

/// What the cells of `spans` hold as the cube is.
fn spans_want(b: &Bal, t: &Tree) -> Vec<f64> {
    let closing = b.closings(1);
    let mut want: Vec<f64> = (0..12).map(|k| weighed(&closing, &[1.0; 6], t.w(&format!("S{k}")))).collect();
    want.push(sum_all(&closing));
    want.push(closing[2].iter().sum());
    want
}

/// A balance written in the middle of a chain, then a flow, after the
/// totals were read: the totals of the periods from the write to the next
/// stored balance change, those before it and after that balance are the
/// very numbers they were.
#[test]
fn a_write_in_the_middle_of_a_chain_changes_what_follows_it_alone() {
    let _one = serial();
    let _held = small();
    let (mut b, t, cells) = spans();
    let rules = b.classic(1, "");
    for threads in THREADS {
        let _threads = anew(&b, &rules, threads);
        let before = b.lab.read("Bal", &cells);
        assert_eq!(before, spans_want(&b, &t), "{threads} threads, before");
        // The balance of item 2 at period 150: periods 150 to 199 follow.
        let balance = b.cuts[2][150].unwrap() + threads as f64;
        b.cuts[2][150] = Some(balance);
        b.lab.write("Bal", &[(b.leaf(2, 150, "Alt"), balance)]);
        let after = b.lab.read("Bal", &cells);
        assert_eq!(after, spans_want(&b, &t), "{threads} threads, a balance written");
        for k in 0..12 {
            assert_eq!(after[k] != before[k], k == 6 || k == 7, "{threads} threads, periods {}..", k * 25);
        }
        // A flow of item 4 at period 110: periods 110 to 149 follow.
        b.flows[4][110] += 0.75;
        b.lab.write("Bal", &[(b.leaf(4, 110, "Flow"), b.flows[4][110])]);
        let last = b.lab.read("Bal", &cells);
        assert_eq!(last, spans_want(&b, &t), "{threads} threads, a flow written");
        for k in 0..12 {
            assert_eq!(last[k] != after[k], k == 4 || k == 5, "{threads} threads, periods {}..", k * 25);
        }
    }
}

/// A flow and a balance written in a transaction that is then given up:
/// the transaction sees them, and the totals read afterwards, with what
/// was kept and from nothing, are as before it.
#[test]
fn a_write_given_up_leaves_the_totals_as_they_were() {
    let _one = serial();
    let _held = small();
    let (mut b, t, cells) = spans();
    let rules = b.classic(1, "");
    for threads in THREADS {
        let _threads = anew(&b, &rules, threads);
        let want = spans_want(&b, &t);
        assert_eq!(b.lab.read("Bal", &cells), want, "{threads} threads, before");
        let (flow, balance) = (b.flows[1][60], b.cuts[3][100]);
        b.flows[1][60] = flow + 2.5;
        b.cuts[3][100] = Some(-4.0);
        let writes = vec![
            b.lab.cell_write("Bal", &b.leaf(1, 60, "Flow"), flow + 2.5),
            b.lab.cell_write("Bal", &b.leaf(3, 100, "Alt"), -4.0),
        ];
        {
            let mut tx = b.lab.db.begin();
            tx.execute(vec![Op::WriteCells { cube: "Bal".into(), cells: writes }]).unwrap();
            assert_eq!(read_in(&b, &tx.model(), &cells), spans_want(&b, &t), "{threads} threads, in the transaction");
        }
        b.flows[1][60] = flow;
        b.cuts[3][100] = balance;
        assert_eq!(b.lab.read("Bal", &cells), want, "{threads} threads, given up");
        b.lab.rules("Bal", &rules);
        assert_eq!(b.lab.read("Bal", &cells), want, "{threads} threads, given up, from nothing");
    }
}

/// In a transaction, read from nothing: a flow, a balance stored where
/// there was none and one taken away are seen there and not outside until
/// it commits; then outside as well.
#[test]
fn a_transaction_reads_its_own_writes_from_nothing_and_commits_them() {
    let _one = serial();
    let _held = small();
    let (mut b, t, cells) = spans();
    let rules = b.classic(1, "");
    for (n, threads) in THREADS.into_iter().enumerate() {
        let _threads = anew(&b, &rules, threads);
        let outside = spans_want(&b, &t);
        // (Another place each time: what is committed stays.)
        let (i, p) = (n % 6, 7 + n * 31);
        let taken = 50 * (n % 5 + 1);
        b.flows[i][p] += 1.25;
        b.cuts[i][p + 3] = Some(8.0);
        b.cuts[5][taken] = None;
        let writes = vec![
            b.lab.cell_write("Bal", &b.leaf(i, p, "Flow"), b.flows[i][p]),
            b.lab.cell_write("Bal", &b.leaf(i, p + 3, "Flag"), 1.0),
            b.lab.cell_write("Bal", &b.leaf(i, p + 3, "Alt"), 8.0),
            b.lab.cell_write("Bal", &b.leaf(5, taken, "Flag"), 0.0),
        ];
        let mut tx = b.lab.db.begin();
        tx.execute(vec![Op::WriteCells { cube: "Bal".into(), cells: writes }]).unwrap();
        let inside = spans_want(&b, &t);
        assert_ne!(inside, outside);
        assert_eq!(read_in(&b, &tx.model(), &cells), inside, "{threads} threads, in the transaction");
        assert_eq!(b.lab.read("Bal", &cells), outside, "{threads} threads, outside it");
        assert_eq!(read_in(&b, &tx.model(), &cells), inside, "{threads} threads, in the transaction again");
        tx.commit().unwrap();
        assert_eq!(b.lab.read("Bal", &cells), inside, "{threads} threads, committed");
    }
}

/// Through a sandbox that holds a flow and a balance of its own: its view
/// from nothing and after a read of the cube, the cube itself unchanged,
/// and a flow written to the cube afterwards seen through both.
#[test]
fn a_sandbox_over_the_cube_reads_its_own_cells_and_the_cubes() {
    let _one = serial();
    let _held = small();
    let (mut b, t, cells) = spans();
    let rules = b.classic(1, "");
    for threads in THREADS {
        let (owner, name) = (String::from("ann"), format!("Sketch {threads}"));
        let base = spans_want(&b, &t);
        let (flow, balance) = (b.flows[0][20], b.cuts[4][200]);
        b.flows[0][20] = flow - 3.0;
        b.cuts[4][200] = Some(77.0);
        let own = spans_want(&b, &t);
        let writes = vec![
            b.lab.cell_write("Bal", &b.leaf(0, 20, "Flow"), flow - 3.0),
            b.lab.cell_write("Bal", &b.leaf(4, 200, "Alt"), 77.0),
        ];
        b.lab.run(vec![Op::CreateSandbox { owner: owner.clone(), name: name.clone() }]);
        b.lab.run(vec![Op::SandboxWrite {
            owner: owner.clone(),
            name: name.clone(),
            cube: "Bal".into(),
            cells: writes,
        }]);
        let through = |b: &Bal| {
            let model = b.lab.db.model();
            let view = model.sandbox(&owner, &name).unwrap().view(&model);
            read_in(b, &view, &cells)
        };
        let _threads = anew(&b, &rules, threads);
        assert_eq!(through(&b), own, "{threads} threads, through the sandbox from nothing");
        assert_eq!(b.lab.read("Bal", &cells), base, "{threads} threads, the cube");
        assert_eq!(through(&b), own, "{threads} threads, through the sandbox again");
        // A flow written to the cube under the sandbox.
        b.flows[3][260] += 0.5;
        b.lab.write("Bal", &[(b.leaf(3, 260, "Flow"), b.flows[3][260])]);
        assert_eq!(through(&b), spans_want(&b, &t), "{threads} threads, through the sandbox after a write");
        b.flows[0][20] = flow;
        b.cuts[4][200] = balance;
        assert_eq!(b.lab.read("Bal", &cells), spans_want(&b, &t), "{threads} threads, the cube after a write");
        b.lab.run(vec![Op::DeleteSandbox { owner, name }]);
    }
}

/// With a snapshot installed that a flow and a balance were written
/// after: the totals of the cells as they were, from nothing; without it,
/// as they are.
#[test]
fn a_snapshot_reads_the_cells_as_they_were() {
    let _one = serial();
    let _held = small();
    let (mut b, t, cells) = spans();
    let rules = b.classic(1, "");
    for threads in THREADS {
        let _threads = anew(&b, &rules, threads);
        let before = spans_want(&b, &t);
        let model = b.lab.db.model();
        let taken = saltydb_core::cube::Snapshot::capture(std::slice::from_ref(model.cube("Bal").unwrap()));
        b.flows[5][threads] += 1.5;
        b.cuts[1][250] = Some(threads as f64 * 0.5 - 20.0);
        let writes =
            [(b.leaf(5, threads, "Flow"), b.flows[5][threads]), (b.leaf(1, 250, "Alt"), b.cuts[1][250].unwrap())];
        b.lab.write("Bal", &writes);
        {
            let _at = taken.install();
            assert_eq!(read_in(&b, &model, &cells), before, "{threads} threads, at the snapshot");
        }
        let now = spans_want(&b, &t);
        assert_ne!(now, before);
        assert_eq!(b.lab.read("Bal", &cells), now, "{threads} threads, after the snapshot");
    }
}

/// Four readers at once, each of other cells of the cube, from nothing:
/// every one gets the leaves' sums, on every thread count.
#[test]
fn readers_at_once_all_get_the_leaves_sums() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 6, 400);
    b.cut(|i, p| (i % 2 == 0 && p % 100 == 50).then_some(i as f64));
    let (opening, closing) = b.balances(1);
    let reads: [(Vec<Vec<String>>, Vec<f64>); 4] = [
        (vec![b.total("Closing")], vec![sum_all(&closing)]),
        (vec![b.total("Opening"), b.total("Closing")], vec![sum_all(&opening), sum_all(&closing)]),
        (
            (0..6).map(|i| b.cell(&format!("i{i}"), "All Period", "Closing")).collect(),
            closing.iter().map(|c| c.iter().sum()).collect(),
        ),
        (vec![b.cell("All Item", "p399", "Closing")], vec![closing.iter().map(|c| c[399]).sum()]),
    ];
    for threads in THREADS {
        let _threads = anew(&b, &b.classic(1, ""), threads);
        let start = std::sync::Barrier::new(reads.len());
        std::thread::scope(|s| {
            for (cells, want) in &reads {
                let (lab, start) = (&b.lab, &start);
                s.spawn(move || {
                    start.wait();
                    for round in 0..2 {
                        assert_eq!(&lab.read("Bal", cells), want, "{threads} threads, round {round}: {cells:?}");
                    }
                });
            }
        });
    }
}

/// Cells of the cube as a query reads them: as of one version of it.
fn consistent(lab: &Lab, cells: &[Vec<String>]) -> Vec<f64> {
    let model = lab.db.model();
    let _at =
        saltydb_core::cube::Snapshot::capture_consistent(std::slice::from_ref(model.cube("Bal").unwrap())).install();
    lab.read("Bal", cells)
}

/// A reader beside a writer: a flow early in one chain is written twenty
/// times, one commit each, while the total is read over and over, each
/// read as of one version of the cube, as a query's is. Every total read is the leaves' sum with one of the flows written (never a
/// mix of two), and the last one that of the last.
#[test]
fn a_reader_beside_a_writer_sees_one_write_or_the_next() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 3, 300);
    let rules = b.classic(1, "");
    let totals: Vec<f64> = (0..=20)
        .map(|k| {
            if k > 0 {
                b.flows[1][10] = k as f64 * 0.5;
            }
            sum_all(&b.closings(1))
        })
        .collect();
    let (cell, at) = ([b.total("Closing")], b.leaf(1, 10, "Flow"));
    for threads in THREADS {
        b.lab.write("Bal", &[(at.clone(), quarter(1, 10))]);
        let _threads = anew(&b, &rules, threads);
        let done = std::sync::atomic::AtomicUsize::new(0);
        let lab = &b.lab;
        let seen = std::thread::scope(|s| {
            let reader = s.spawn(|| {
                let mut seen = Vec::new();
                while done.load(std::sync::atomic::Ordering::SeqCst) < 20 {
                    seen.push(consistent(lab, &cell)[0]);
                }
                seen.push(consistent(lab, &cell)[0]);
                seen
            });
            for k in 1..=20 {
                lab.write("Bal", &[(at.clone(), k as f64 * 0.5)]);
                done.store(k, std::sync::atomic::Ordering::SeqCst);
                std::thread::yield_now();
            }
            reader.join().unwrap()
        });
        for (n, total) in seen.iter().enumerate() {
            assert!(totals.contains(total), "{threads} threads, read {n}: {total} is no total of one write");
        }
        assert_eq!(seen.last(), totals.last(), "{threads} threads, after the last write");
    }
}

/// Periods added to the dimension after the totals were read, before its
/// total and with flows of their own: the chain goes on into them.
#[test]
fn periods_added_to_the_dimension_carry_the_chain_on() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 4, 200);
    b.cut(|i, p| (i == 3 && p % 64 == 0).then_some(2.0));
    let rules = b.classic(1, "");
    for threads in THREADS {
        let _threads = anew(&b, &rules, threads);
        let (cells, want) = classic_cells(&b, 1);
        assert_eq!(b.lab.read("Bal", &cells), want, "{threads} threads, {} periods", b.periods);
        let mut ops = Vec::new();
        for p in b.periods..b.periods + 5 {
            ops.push(Op::AddElement {
                dimension: "Period".into(),
                hierarchy: String::new(),
                name: format!("p{p}"),
                element_type: ElementType::Numeric,
            });
            ops.push(Op::AddEdge {
                dimension: "Period".into(),
                hierarchy: String::new(),
                parent: "All Period".into(),
                child: format!("p{p}"),
                weight: 1.0,
            });
            ops.push(Op::PlaceElements {
                dimension: "Period".into(),
                hierarchy: String::new(),
                places: vec![(format!("p{p}"), "All Period".into())],
            });
        }
        b.lab.run(ops);
        let mut flows = Vec::new();
        for i in 0..4 {
            for p in b.periods..b.periods + 5 {
                b.flows[i].push(quarter(i, p));
                b.cuts[i].push(None);
                flows.push((b.leaf(i, p, "Flow"), quarter(i, p)));
            }
        }
        b.periods += 5;
        b.lab.write("Bal", &flows);
        let (cells, want) = classic_cells(&b, 1);
        assert_eq!(b.lab.read("Bal", &cells), want, "{threads} threads, {} periods, added", b.periods);
        b.lab.rules("Bal", &rules);
        assert_eq!(b.lab.read("Bal", &cells), want, "{threads} threads, {} periods, from nothing", b.periods);
    }
}

/// A balance stored where there was none, and one taken away, after the
/// totals were read: the chain starts again there, and goes on where it
/// was cut.
#[test]
fn a_balance_stored_and_one_taken_away_after_a_read() {
    let _one = serial();
    let _held = small();
    let (mut b, t, cells) = spans();
    let rules = b.classic(1, "");
    for (n, threads) in THREADS.into_iter().enumerate() {
        let _threads = anew(&b, &rules, threads);
        assert_eq!(b.lab.read("Bal", &cells), spans_want(&b, &t), "{threads} threads, before");
        let (i, p) = (n % 6, 20 + n * 30);
        b.cuts[i][p] = Some(31.0);
        b.lab.write("Bal", &[(b.leaf(i, p, "Flag"), 1.0), (b.leaf(i, p, "Alt"), 31.0)]);
        assert_eq!(b.lab.read("Bal", &cells), spans_want(&b, &t), "{threads} threads, a balance stored");
        let taken = 50 * (n % 5 + 1);
        b.cuts[(n + 1) % 6][taken] = None;
        b.lab.write("Bal", &[(b.leaf((n + 1) % 6, taken, "Flag"), 0.0)]);
        assert_eq!(b.lab.read("Bal", &cells), spans_want(&b, &t), "{threads} threads, a balance taken away");
    }
}

// Totals of several kinds in one read.

/// A grid of totals: every item and all of them by ten spans of periods
/// and all of those, in one read.
#[test]
fn a_grid_of_totals_in_one_read() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 10, 200);
    b.cut(|i, p| (i % 4 == 1 && p % 30 == 0).then_some(p as f64 * 0.25));
    let mut t = Tree::new("Period", "p", 200);
    for k in 0..10 {
        t.over(&b.lab, &format!("S{k}"), k * 20..k * 20 + 20);
    }
    let closing = b.closings(1);
    let (mut cells, mut want) = (Vec::new(), Vec::new());
    for i in 0..=10 {
        for k in 0..=10 {
            let span = if k == 10 { "All Period".to_string() } else { format!("S{k}") };
            let (item, rows) =
                if i == 10 { ("All Item".to_string(), &closing[..]) } else { (format!("i{i}"), &closing[i..=i]) };
            cells.push(b.cell(&item, &span, "Closing"));
            want.push(weighed(rows, &vec![1.0; rows.len()], t.w(&span)));
        }
    }
    b.lab.every_way("Bal", &b.classic(1, ""), &cells, &want, "a grid");
}

/// Totals of totals: items in pairs, the pairs in two halves, the halves
/// in a top; periods in spans, the spans in years, the years in a top.
#[test]
fn a_total_of_totals() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 8, 240);
    b.cut(|i, p| (i == 6 && p % 48 == 47).then_some(-5.0));
    let mut items = Tree::new("Item", "i", 8);
    for k in 0..4 {
        items.over(&b.lab, &format!("Pair{k}"), k * 2..k * 2 + 2);
    }
    items.add(&b.lab, "Left", &[("Pair0".into(), 1.0), ("Pair1".into(), 1.0)]);
    items.add(&b.lab, "Right", &[("Pair2".into(), 1.0), ("Pair3".into(), 1.0)]);
    items.add(&b.lab, "Top", &[("Left".into(), 1.0), ("Right".into(), 1.0)]);
    let mut periods = Tree::new("Period", "p", 240);
    for k in 0..12 {
        periods.over(&b.lab, &format!("S{k}"), k * 20..k * 20 + 20);
    }
    for y in 0..3 {
        let spans: Vec<(String, f64)> = (0..4).map(|k| (format!("S{}", y * 4 + k), 1.0)).collect();
        periods.add(&b.lab, &format!("Y{y}"), &spans);
    }
    periods.add(&b.lab, "Years", &[("Y0".into(), 1.0), ("Y1".into(), 1.0), ("Y2".into(), 1.0)]);
    let closing = b.closings(1);
    let (mut cells, mut want) = (Vec::new(), Vec::new());
    for item in ["Top", "Left", "Right", "Pair3", "All Item"] {
        for period in ["Years", "Y1", "S7", "All Period"] {
            cells.push(b.cell(item, period, "Closing"));
            want.push(weighed(&closing, items.w(item), periods.w(period)));
        }
    }
    assert_eq!(want[0], sum_all(&closing), "the top of both is every leaf once");
    b.lab.every_way("Bal", &b.classic(1, ""), &cells, &want, "totals of totals");
}

/// Leaves and totals mixed in one read: openings and closings of leaves
/// early and late in their chains between the totals over them.
#[test]
fn leaves_and_totals_mixed_in_one_read() {
    let _one = serial();
    let _held = small();
    let mut b = full(&IPM, 5, 400);
    b.cut(|i, p| (i == 2 && p % 90 == 45).then_some(6.5));
    let (opening, closing) = b.balances(1);
    let (mut cells, mut want) = (Vec::new(), Vec::new());
    for i in 0..5 {
        for p in [0, 1, 46, 200, 399] {
            cells.push(b.leaf(i, p, "Closing"));
            want.push(closing[i][p]);
            cells.push(b.leaf(i, p, "Opening"));
            want.push(opening[i][p]);
        }
        cells.push(b.cell(&format!("i{i}"), "All Period", "Closing"));
        want.push(closing[i].iter().sum());
        cells.push(b.leaf(i, 399, "Flow"));
        want.push(b.flows[i][399]);
    }
    cells.insert(7, b.total("Closing"));
    want.insert(7, sum_all(&closing));
    cells.push(b.total("Opening"));
    want.push(sum_all(&opening));
    b.lab.every_way("Bal", &b.classic(1, ""), &cells, &want, "leaves and totals");
}

/// A cube with nothing stored, and one where most items have no flow:
/// some nothing at all, one a stored balance alone, one a single flow at
/// its last period.
#[test]
fn empty_series_add_nothing() {
    let _one = serial();
    let _held = small();
    classic(&Bal::new(&IPM, 6, 200), 1, "", "nothing stored");
    let mut b = Bal::new(&IPM, 8, 200);
    b.flow(|i, p| match i {
        0 | 5 => quarter(i, p),
        3 if p == 199 => 4.0,
        _ => 0.0,
    });
    b.cut(|i, p| (i == 6 && p == 120).then_some(2.5));
    classic(&b, 1, "", "mostly empty");
    classic(&b, 1, &listed(0, 8), "mostly empty, listed");
}

/// Series of one period: a dimension of one period (the first, which
/// reads none before it) under 1, 30 and 300 items, a stored balance for
/// some; and of two periods, the least a chain has.
#[test]
fn series_of_one_period() {
    let _one = serial();
    let _held = small();
    for items in [1, 30, 300] {
        let mut b = full(&IPM, items, 1);
        b.cut(|i, _| (i % 7 == 3).then_some(i as f64));
        classic(&b, 1, "", &format!("{items} series of one period"));
    }
    classic(&full(&IPM, 40, 2), 1, "", "40 series of two periods");
}

/// Rows left out where their total is zero: an item with nothing stored,
/// one whose closings cancel over the periods, one with a stored balance
/// of nothing, one whose balance is taken back at once, beside items with
/// a total, by a query that suppresses zeros, from nothing on every thread
/// count.
#[test]
fn rows_whose_totals_are_zero_are_suppressed() {
    let _one = serial();
    let _held = small();
    let mut b = Bal::new(&IPM, 8, 120);
    b.flow(|i, p| match (i, p) {
        (0..=2, _) => quarter(i, p),
        // (Closings 1, -1 and then 0: a total of nothing.)
        (4, 0) | (4, 2) => 1.0,
        (4, 1) => -2.0,
        // (A closing of 1 at one period.)
        (5, 60) => 1.0,
        (5, 61) => -1.0,
        (7, 5) => -3.0,
        _ => 0.0,
    });
    // (Item 7: a balance of 3 and a flow of -3 at the same period.)
    b.cut(|i, p| ((i, p) == (7, 5) || (i, p) == (6, 30)).then_some(if i == 7 { 3.0 } else { 0.0 }));
    let closing = b.closings(1);
    let mut want: Vec<String> =
        (0..8).filter(|i| closing[*i].iter().sum::<f64>() != 0.0).map(|i| format!("i{i}")).collect();
    assert_eq!(want, names(&["i0", "i1", "i2", "i5"]));
    want.push("All Item".into());
    let query = concat!(
        "SELECT {[Measure].[Measure].[Closing]} ON 0, NON EMPTY {",
        saltydb_core::name_prefix!(),
        "SUBSETALL([Item].[Item])} ON 1 FROM [Bal] WHERE ([Period].[Period].[All Period])"
    );
    let parsed = mdx::parse_query(query).unwrap();
    for threads in THREADS {
        for cell_by_cell in [false, true] {
            let _threads = anew(&b, &b.classic(1, ""), threads);
            let options = MdxOptions { cell_by_cell, ..MdxOptions::default() };
            let result = mdx::execute(&b.lab.db.model(), &parsed, options, &AllowAll).unwrap();
            let rows: Vec<String> = result.axes[1].tuples.iter().map(|t| t[0].name.to_string()).collect();
            assert_eq!(rows, want, "{threads} threads, cell by cell {cell_by_cell}");
        }
    }
}

// Models of no pattern.

/// A number of no pattern after another.
fn next(h: &mut u64) -> usize {
    *h = h.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
    (*h >> 33) as usize
}

/// A model made from `seed`: the order of its dimensions, up to `items` by
/// `periods`, the step of its chain, how many leaves have a flow, where
/// balances are stored, whether the statements list the items, how deep
/// the kernels go, a roll-up of some items and one of some periods with
/// weights; its totals and three leaves read every way against the sums
/// worked out here.
fn model_of_no_pattern(seed: u64, items: usize, periods: usize) {
    let mut h = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let orders = [
        ["Item", "Period", "Measure"],
        ["Item", "Measure", "Period"],
        ["Period", "Item", "Measure"],
        ["Period", "Measure", "Item"],
        ["Measure", "Item", "Period"],
        ["Measure", "Period", "Item"],
    ];
    let order = orders[next(&mut h) % 6];
    let (items, periods) = (1 + next(&mut h) % items, 1 + next(&mut h) % periods);
    let step = 1 + next(&mut h) % 3;
    let density = [25, 60, 100][next(&mut h) % 3];
    let every = [0, 0, 5, 12, 40, 150][next(&mut h) % 6];
    let is_listed = next(&mut h).is_multiple_of(3);
    let depth = [64, 256, 1_024, 16_384, 16_384][next(&mut h) % 5];
    let salt = (next(&mut h) % 1_000) as f64 * 1e7;
    let what = format!(
        "seed {seed}: {order:?} {items}x{periods} step {step} density {density} cut {every} listed {is_listed} \
         depth {depth}"
    );
    let _held = shallow(depth);
    let mut b = Bal::new(&order, items, periods);
    b.flow(|i, p| {
        if mix_of("flow", salt + (i * 100_000 + p) as f64) % 100 < density {
            quarter(i + seed as usize, p)
        } else {
            0.0
        }
    });
    if every > 0 {
        b.cut(|i, p| {
            let at = mix_of("cut", salt + (i * 100_000 + p) as f64);
            (at.is_multiple_of(every) && at % 7 != i as u64 % 7).then_some((at % 13) as f64 * 0.5 - 2.0)
        });
    }
    let weights = [1.0, 1.0, -1.0, 0.5, 2.0];
    let mut some_items = Tree::new("Item", "i", items);
    let mut picked: Vec<(String, f64)> = Vec::new();
    for i in 0..items {
        if next(&mut h).is_multiple_of(2) {
            picked.push((format!("i{i}"), weights[next(&mut h) % 5]));
        }
    }
    some_items.add(&b.lab, "Some Items", &picked);
    let mut some_periods = Tree::new("Period", "p", periods);
    let mut picked: Vec<(String, f64)> = Vec::new();
    for p in 0..periods {
        if !next(&mut h).is_multiple_of(3) {
            picked.push((format!("p{p}"), weights[next(&mut h) % 5]));
        }
    }
    some_periods.add(&b.lab, "Some Periods", &picked);
    let (opening, closing) = b.balances(step);
    let (mut cells, mut want) = (Vec::new(), Vec::new());
    for item in ["All Item", "Some Items"] {
        for period in ["All Period", "Some Periods"] {
            for (measure, table) in [("Closing", &closing), ("Opening", &opening)] {
                cells.push(b.cell(item, period, measure));
                want.push(weighed(table, some_items.w(item), some_periods.w(period)));
            }
        }
    }
    for _ in 0..3 {
        let (i, p) = (next(&mut h) % items, next(&mut h) % periods);
        cells.push(b.leaf(i, p, "Closing"));
        want.push(closing[i][p]);
        cells.push(b.cell(&format!("i{i}"), "Some Periods", "Closing"));
        want.push(weighed(&closing[i..=i], &[1.0], some_periods.w("Some Periods")));
    }
    let area = if is_listed { listed(0, items) } else { String::new() };
    b.lab.every_way("Bal", &b.classic(step, &area), &cells, &want, &what);
}

/// Twelve models of no pattern, the same every run, of up to 14 items by
/// 300 periods.
#[test]
fn models_of_no_pattern_give_the_leaves_sums() {
    let _one = serial();
    for seed in 1..=12 {
        model_of_no_pattern(seed, 14, 300);
    }
}

/// Sixty more, of up to 30 items by 1,500 periods.
#[test]
#[ignore = "minutes without optimisation"]
fn more_and_larger_models_of_no_pattern_give_the_leaves_sums() {
    let _one = serial();
    for seed in 100..160 {
        model_of_no_pattern(seed, 30, 1_500);
    }
}
