//! Few long series of a balance carried forward whose chains stored
//! balances cut short, on several threads: enough series for a thread each,
//! which are yet quicker in even chunks, every thread meeting other periods
//! (by series each thread walks every period from the first, and two series
//! fall to one thread). The first leaf of each chunk says which it is; the
//! totals are the leaves' sums, worked out here in a plain loop, whichever
//! way the leaves went, and the cells worked out are counted: no way does
//! the work of another over again.

#[path = "roll_forward/model.rs"]
mod model;

use model::*;
use saltydb_core::rules::{stats, tuning};
use saltydb_core::{CellWrite, ElementSpec, Op};

const RIPM: [D; 4] = [D::Region, D::Item, D::Period, D::Measure];

/// A cube of `items` series of `periods` periods, every leaf with a flow,
/// a stored balance every `every(item)` periods (0: none) that the chain
/// starts again from; `listed`: the statements name their items; `back`:
/// each period's opening is the next one's closing; `pool`: the flow is a
/// rule that reads another cube, and half of its total over every item
/// (a cube with rules and too many cells to walk: asked for and read
/// between rounds).
struct Cut {
    m: Model,
    every: Vec<usize>,
    listed: bool,
    back: bool,
    pool: bool,
}

impl Cut {
    fn new(order: &[D], rules: Rules, items: usize, periods: usize, every: impl Fn(usize) -> usize) -> Cut {
        let m = Model::build(&Shape { density: 100, regions: 1, ..Shape::new(order, items, periods) }, rules);
        m.drop_rules();
        let every: Vec<usize> = (0..items).map(every).collect();
        let mut cells = Vec::new();
        for (i, every) in every.iter().enumerate().filter(|(_, e)| **e > 0) {
            for p in (0..periods).step_by(*every) {
                let l = L { i, p, ..L::default() };
                cells.push(m.stored(l, "Flag", 1.0));
                cells.push(m.stored(l, "Alt", Self::balance(l)));
            }
        }
        if !cells.is_empty() {
            m.db.execute(vec![Op::WriteCells { cube: "Bal".into(), cells }]).unwrap();
        }
        Cut { m, every, listed: false, back: false, pool: false }
    }

    /// The balance stored at a cut.
    fn balance(l: L) -> f64 {
        (l.p % 50 + l.i) as f64
    }

    fn text(&self) -> String {
        let s = &self.m.shape;
        let first = "IF(DIMIX('Period', !Period) = 1, 0,";
        let mut text = self.m.rule_text();
        assert!(text.contains(first));
        if self.back {
            let own = self.m.db("Closing", &[]);
            let next = self.m.db("Closing", &[(D::Period, "DIMNM('Period', DIMIX('Period', !Period) + 1)")]);
            assert!(text.contains(&own));
            text = text.replacen(&own, &next, 1);
            text = text.replacen(first, &format!("IF(DIMIX('Period', !Period) = {}, 0,", s.periods), 1);
            text = text.replacen("['Opening'] = N: ", "['Opening'] = N: IF(['Flag'] > 0, ['Alt'], ", 1);
            text = text.replacen(");\n", "));\n", 1);
        } else {
            // (The first period's opening is 0 with or without a cut there.)
            text = text.replacen(first, &format!("IF(['Flag'] > 0, ['Alt'], {first}"), 1).replacen(");\n", "));\n", 1);
        }
        if self.pool {
            let own = "DB('Mov', !Item, !Period, 'All Lane')";
            assert!(text.contains(own));
            text = text.replacen(own, &format!("{own} + DB('Mov', 'All Item', !Period, 'All Lane') * 0.5"), 1);
        }
        if self.listed {
            let names = (0..s.items).map(|i| format!("'i{i}'")).collect::<Vec<_>>().join(", ");
            text = text.replace("['Opening'] = N", &format!("[{{{names}}}, 'Opening'] = N"));
            text = text.replace("['Closing'] = N", &format!("[{{{names}}}, 'Closing'] = N"));
        }
        text
    }

    /// The total of every closing balance, in a plain loop over the leaves,
    /// `with` a flow other than the stored one.
    fn want(&self, with: Option<(L, f64)>) -> f64 {
        self.want_of(with, |_| true)
    }

    /// The same of the leaves `under` a total.
    fn want_of(&self, with: Option<(L, f64)>, under: impl Fn(L) -> bool) -> f64 {
        let s = &self.m.shape;
        let flow = |l: L| self.m.expected(l, "Flow");
        let pool: Vec<f64> = (0..s.periods)
            .map(|p| {
                if self.pool {
                    (0..s.items).map(|i| flow(L { i, p, ..L::default() })).sum::<f64>() * 0.5
                } else {
                    0.0
                }
            })
            .collect();
        let mut want = 0.0;
        for i in 0..s.items {
            let mut balance = 0.0;
            for n in 0..s.periods {
                let l = L { i, p: if self.back { s.periods - 1 - n } else { n }, ..L::default() };
                if self.every[i] > 0 && l.p.is_multiple_of(self.every[i]) {
                    balance = Self::balance(l);
                }
                balance += match with {
                    Some((at, v)) if at == l => v,
                    _ => flow(l) + pool[l.p],
                };
                if under(l) {
                    want += balance;
                }
            }
        }
        want
    }

    /// The rules set anew (nothing kept of an earlier read), the total read
    /// and what was counted for it.
    fn read(&self, threads: usize) -> (f64, stats::Stats) {
        let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
        self.m.drop_rules();
        self.m.set_rules(&self.text());
        stats::take();
        let total = self.m.read(&[self.m.cell("Closing", &[])])[0];
        (total, stats::take())
    }

    /// The total as the cube is (what earlier reads left is kept).
    fn total(&self, threads: usize) -> f64 {
        let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
        self.m.read(&[self.m.cell("Closing", &[])])[0]
    }

    /// The total as a transaction sees it that wrote `v` to the flow at `l`
    /// and is then given up.
    fn total_within(&self, threads: usize, l: L, v: f64) -> f64 {
        let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
        let coords = |names: &[String]| {
            let specs: Vec<ElementSpec> = names.iter().map(ElementSpec::new).collect();
            let model = self.m.db.model();
            model.resolve(model.cube("Bal").unwrap(), &specs).unwrap()
        };
        let cells = vec![CellWrite { coords: coords(&self.m.names_of(l, "Flow")), value: v.into() }];
        let total = coords(&self.m.cell("Closing", &[]));
        let mut tx = self.m.db.begin();
        tx.execute(vec![Op::WriteCells { cube: "Bal".into(), cells }]).unwrap();
        let model = tx.model();
        let cube = model.cube("Bal").unwrap();
        number(model.read_many(cube, &[&total[..]]).unwrap().remove(0))
    }

    /// An opening and a closing a leaf.
    fn cells(&self) -> u64 {
        2 * (self.m.shape.items * self.m.shape.periods) as u64
    }
}

/// How the chained leaves of a block went: the first leaves of the chunks
/// tried, the times in even chunks, split by series.
fn way(s: &stats::Stats) -> (u64, u64, u64) {
    (s.kernel_series_firsts, s.kernel_series_uneven, s.kernel_series_splits)
}

/// Twelve to twenty-four series of 1,000 periods cut every 12 (a year of
/// months) or 30, the items listed in the statements or not, on two to
/// twelve threads: the first leaves are tried once, every leaf is worked
/// out in one pass of even chunks and none is left to a split by series,
/// at no more than a tenth over an opening and a closing a leaf where the
/// cut is a year (a chunk goes back to the cut before its start once a
/// series). By series, 12 listed items of 4,000 periods cut every 12 took
/// 660 ms on twelve threads where the chunks take 386: each thread worked
/// out what the rules need of a period for itself (865,461 times for
/// 163,666), and one had two series. On one thread the same totals.
#[test]
fn few_long_series_cut_short_go_in_even_chunks_once() {
    let _one = serial();
    let _held = small_blocks_on_threads();
    for (items, every, listed) in [(12, 12, true), (12, 12, false), (13, 12, true), (12, 30, true), (24, 12, true)] {
        let c = Cut { listed, ..Cut::new(&RIPM, Rules::Classic, items, 1_000, |_| every) };
        let want = c.want(None);
        for threads in [1, 2, 4, 8, 12] {
            let what = format!("{items}x1000 cut {every} listed {listed}, {threads} threads");
            let (total, s) = c.read(threads);
            assert_eq!(total, want, "{what}");
            if threads == 1 {
                assert_eq!(way(&s), (0, 0, 0), "{what}: {s:?}");
                continue;
            }
            assert_eq!(way(&s), (1, 1, 0), "{what}: {s:?}");
            let (cells, reads) = (c.cells(), s.kernel_series_reads);
            let most = cells + (2 * every * (items + 1) * threads) as u64;
            assert!(reads <= most, "{what}: {reads} cells, {most} at most");
            assert!(every > 12 || reads * 10 <= cells * 11, "{what}: {reads} cells of {cells}");
        }
    }
}

/// Where the chains are long the series stay a thread's work each, as they
/// were: not cut at all, cut every 400 periods of 1,000, and one item of
/// twelve not cut where the others are cut every year (a chunk starts in
/// it). The first leaves are tried and one is out of reach; no chunk goes
/// on, and no more than a twentieth over an opening and a closing a leaf is
/// worked out. Twenty-four series cut every 50 periods on eight and twelve
/// threads as well: down 100 cells of each from every chunk's start would
/// be more than half a series a chunk. (That far by the largest bucket,
/// which holds two of them, the chunks went: four times too far.)
#[test]
fn few_long_series_of_long_chains_stay_one_threads_work_each() {
    let _one = serial();
    let _held = small_blocks_on_threads();
    let cases: [(&str, usize, fn(usize) -> usize, &[usize]); 6] = [
        ("not cut", 12, |_| 0, &[2, 4, 8, 12]),
        ("not cut", 13, |_| 0, &[2, 4, 8, 12]),
        ("cut every 400", 12, |_| 400, &[2, 4, 8, 12]),
        ("cut every 50", 24, |_| 50, &[8, 12]),
        ("one not cut", 12, |i| if i == 5 { 0 } else { 12 }, &[12]),
        ("every other not cut", 12, |i| if i % 2 == 1 { 0 } else { 12 }, &[2, 4]),
    ];
    for (name, items, every, on) in cases {
        let c = Cut { listed: true, ..Cut::new(&RIPM, Rules::Classic, items, 1_000, every) };
        let want = c.want(None);
        for &threads in on {
            let what = format!("{items}x1000 {name}, {threads} threads");
            let (total, s) = c.read(threads);
            assert_eq!(total, want, "{what}");
            assert_eq!(way(&s), (1, 0, 1), "{what}: {s:?}");
            let (cells, reads) = (c.cells(), s.kernel_series_reads);
            assert!(reads * 20 <= cells * 21, "{what}: {reads} cells of {cells}");
        }
    }
}

/// Series cut short and series not cut in one cube, where no chunk starts
/// in one that is not (the first leaves are all within reach): the chunks
/// stop at the first leaf whose chain is long, the pass is repeated only
/// while it gets half of the leaves done, and the rest goes by series from
/// what the chunks worked out. The totals are the leaves' sums and no more
/// than a twentieth over an opening and a closing a leaf is worked out.
#[test]
fn chunks_that_meet_a_long_chain_leave_it_to_the_split_by_series() {
    let _one = serial();
    let _held = small_blocks_on_threads();
    let cases: [(&str, fn(usize) -> usize); 3] = [
        ("the first not cut", |i| if i == 0 { 0 } else { 12 }),
        ("the fifth not cut", |i| if i == 4 { 0 } else { 12 }),
        ("every other not cut", |i| if i % 2 == 1 { 0 } else { 12 }),
    ];
    let mut tried = 0;
    for (name, every) in cases {
        let c = Cut { listed: true, ..Cut::new(&RIPM, Rules::Classic, 12, 1_000, every) };
        let want = c.want(None);
        for threads in [1, 2, 4, 8, 12] {
            let what = format!("12x1000 {name}, {threads} threads");
            let (total, s) = c.read(threads);
            assert_eq!(total, want, "{what}");
            let (cells, reads) = (c.cells(), s.kernel_series_reads);
            assert!(reads * 20 <= cells * 21, "{what}: {reads} cells of {cells}");
            assert!(s.kernel_series_uneven <= 5, "{what}: {s:?}");
            // (Chunks first, and a rest by series.)
            tried += u64::from(way(&s) == (1, 1, 1));
        }
    }
    assert!(tried >= 6, "chunks that stopped: {tried} times");
}

/// Many short series are split by series as they were and no first leaf is
/// tried for them: 3,000 items of a year, 130 of 400 periods, 200 of 300
/// and 40 of 200. Every cell is worked out once.
#[test]
fn many_short_series_are_split_by_series_and_no_first_leaf_is_tried() {
    let _one = serial();
    let _held = small_blocks_on_threads();
    for (items, periods, listed) in [(3_000, 12, true), (130, 400, false), (200, 300, true), (40, 200, false)] {
        let c = Cut { listed, ..Cut::new(&RIPM, Rules::Classic, items, periods, |_| 0) };
        let want = c.want(None);
        for threads in [4, 8, 12] {
            let what = format!("{items}x{periods}, {threads} threads");
            let (total, s) = c.read(threads);
            assert_eq!(total, want, "{what}");
            assert_eq!(way(&s), (0, 0, 1), "{what}: {s:?}");
            let (cells, reads) = (c.cells(), s.kernel_series_reads);
            assert!(reads <= cells && reads * 10 >= cells * 9, "{what}: {reads} cells of {cells}");
        }
    }
}

/// The total read in even chunks follows what is written afterwards: a
/// flow, a flow written in a transaction (as the transaction sees it, with
/// and without what an earlier read kept, and as it was again once the
/// transaction is given up), and the stored balances of one item taken
/// away, whose chain is then as long as the periods (by series again).
#[test]
fn totals_of_chains_cut_short_follow_writes_and_transactions() {
    let _one = serial();
    let _held = small_blocks_on_threads();
    for threads in [8, 12] {
        let mut c = Cut { listed: true, ..Cut::new(&RIPM, Rules::Classic, 12, 1_000, |_| 12) };
        let (total, s) = c.read(threads);
        assert_eq!((total, way(&s)), (c.want(None), (1, 1, 0)), "{threads} threads: {s:?}");
        for (n, l) in [L { i: 3, p: 500, ..L::default() }, L { i: 11, p: 999, ..L::default() }].into_iter().enumerate()
        {
            c.m.write_flow(l, 7.5 + n as f64);
            assert_eq!(c.total(threads), c.want(None), "{threads} threads, after write {n}");
        }
        let at = L { i: 5, p: 17, ..L::default() };
        assert_eq!(c.total_within(threads, at, 3.25), c.want(Some((at, 3.25))), "{threads} threads, in a transaction");
        assert_eq!(c.total(threads), c.want(None), "{threads} threads, the transaction given up");
        // (Nothing kept: the transaction's read splits the leaves itself.)
        c.m.drop_rules();
        c.m.set_rules(&c.text());
        stats::take();
        assert_eq!(c.total_within(threads, at, -2.5), c.want(Some((at, -2.5))), "{threads} threads, cold in one");
        let s = stats::take();
        assert_eq!(way(&s), (1, 1, 0), "{threads} threads, cold in a transaction: {s:?}");
        assert_eq!(c.total(threads), c.want(None), "{threads} threads, after it");
        // The fifth item's balances taken away.
        let cells = (0..1_000).step_by(12).map(|p| c.m.stored(L { i: 5, p, ..L::default() }, "Flag", 0.0)).collect();
        c.m.db.execute(vec![Op::WriteCells { cube: "Bal".into(), cells }]).unwrap();
        c.every[5] = 0;
        assert_eq!(c.total(threads), c.want(None), "{threads} threads, a chain no longer cut");
        let (total, s) = c.read(threads);
        assert_eq!(total, c.want(None), "{threads} threads, a chain no longer cut, read anew: {s:?}");
        assert_eq!(s.kernel_series_splits, 1, "{threads} threads: {s:?}");
    }
}

/// Chains cut short in every place of the period and the measure among the
/// dimensions, read forwards and backwards (each opening the next period's
/// closing: a chunk's leaves then each go down to the next cut), and with
/// a flow that reads another cube and a total of it too large to walk, which
/// the leaves wait for (a first leaf that waits is not one out of reach:
/// the chunks are tried, in the round that has the totals too). The grand
/// total, half of the periods, every other item and one item, read together,
/// are the leaves' sums on one thread, eight and twelve.
#[test]
fn chains_cut_short_give_the_leaves_sums_in_every_order_and_direction() {
    let _one = serial();
    let _held = small_blocks_on_threads();
    let orders: [&[D]; 5] = [
        &RIPM,
        &[D::Item, D::Period, D::Measure],
        &[D::Period, D::Item, D::Measure],
        &[D::Measure, D::Item, D::Period],
        &[D::Measure, D::Period, D::Item],
    ];
    let (mut chunks, mut waited) = (0, 0);
    for order in orders {
        for (rules, back, pool) in [
            (Rules::Classic, false, false),
            (Rules::Classic, true, false),
            (Rules::ThroughTotal, false, false),
            (Rules::ThroughTotal, false, true),
            (Rules::ThroughTotal, true, true),
        ] {
            // (A total of 24 items' three lanes is too large to walk.)
            if pool && order.len() == 3 && order[0] != D::Measure {
                continue;
            }
            let (items, periods) = if pool { (24, 800) } else { (12, 600) };
            let c = Cut { back, pool, listed: !pool, ..Cut::new(order, rules, items, periods, |_| 12) };
            if pool {
                let rules = Some("[] = N: IF(DIMIX('Period', !Period) < 0, 1, CONTINUE);".into());
                c.m.db.execute(vec![Op::SetRules { cube: "Mov".into(), rules }]).unwrap();
            }
            let half = c.m.half();
            let cells = [
                c.m.cell("Closing", &[]),
                c.m.cell("Closing", &[(D::Period, "H1")]),
                c.m.cell("Closing", &[(D::Item, "Some Item")]),
                c.m.cell("Closing", &[(D::Item, "i7")]),
            ];
            let want = [
                c.want(None),
                c.want_of(None, |l| l.p < half),
                c.want_of(None, |l| l.i % 2 == 0),
                c.want_of(None, |l| l.i == 7),
            ];
            for threads in [1, 8, 12] {
                let what = format!("{order:?} {rules:?} backwards {back} pool {pool}, {threads} threads");
                let (total, s) = c.read(threads);
                assert_eq!(total, want[0], "{what}");
                chunks += u64::from(s.kernel_series_firsts > 0 && s.kernel_series_uneven > 0);
                waited += u64::from(s.kernel_series_firsts > 0 && s.kernel_rounds > 1);
                // (Together, nothing kept; then with what that read left.)
                let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
                c.m.drop_rules();
                c.m.set_rules(&c.text());
                assert_eq!(c.m.read(&cells), want, "{what}, together");
                assert_eq!(c.m.read(&cells[1..]), want[1..], "{what}, again");
            }
        }
    }
    assert!(chunks >= 30 && waited >= 12, "in chunks {chunks} times, waiting for totals {waited}");
}
