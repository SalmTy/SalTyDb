//! Few long series of a balance carried forward whose chains stored
//! balances cut short, on several threads: enough series for a thread each,
//! which are yet quicker in even chunks, every thread meeting other periods
//! (by series each thread walks every period from the first, and two series
//! fall to one thread). A leaf of each series, tried where a chunk starts,
//! says which it is; the totals are the leaves' sums, worked out here in a
//! plain loop, whichever way the leaves went, and the cells worked out are counted: no way does
//! the work of another over again.

#[path = "roll_forward/model.rs"]
mod model;

use model::*;
use saltydb_core::rules::{stats, tuning};
use saltydb_core::Op;

/// Twelve to twenty-four series of 1,000 periods cut every 12 (a year of
/// months) or 30, the items listed in the statements or not, on two to
/// twelve threads: a leaf of each is tried once, every leaf is worked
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
/// twelve, or every other, not cut where the others are cut every year. A
/// leaf of each is tried and one is out of reach; no chunk goes on, and no
/// more than a twentieth over an opening and a closing a leaf is worked
/// out. Twenty-four series cut every 90 periods on eight and twelve
/// threads as well: 180 cells down each, where a twelfth of a series is 83.
/// (By the largest bucket, which holds two of them, the chunks went that
/// far: twice too far.)
#[test]
fn few_long_series_of_long_chains_stay_one_threads_work_each() {
    let _one = serial();
    let _held = small_blocks_on_threads();
    let cases: [(&str, usize, fn(usize) -> usize, &[usize]); 6] = [
        ("not cut", 12, |_| 0, &[2, 4, 8, 12]),
        ("not cut", 13, |_| 0, &[2, 4, 8, 12]),
        ("cut every 400", 12, |_| 400, &[2, 4, 8, 12]),
        ("cut every 90", 24, |_| 90, &[8, 12]),
        ("one not cut", 12, |i| if i == 5 { 0 } else { 12 }, &[2, 12]),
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

/// Stored balances every year up to a period and none after it, past every
/// place a leaf was tried: the later chunks stop at their first leaf, the
/// pass is repeated only while the chunks after the first get half of
/// their leaves done, and the rest goes by series from what the chunks
/// worked out. The totals are the leaves' sums, no more than a quarter over
/// an opening and a closing a leaf is worked out, and no thread does more
/// than two whole series' work besides its even share a pass.
#[test]
fn chunks_that_meet_a_long_chain_leave_it_to_the_split_by_series() {
    let _one = serial();
    let _held = small_blocks_on_threads();
    let mut stopped = 0;
    for until in [500, 600, 700, 800, 850] {
        let c = Cut { listed: true, ..Cut::new(&RIPM, Rules::Classic, 12, 1_000, |_| 12) }.until(until);
        let want = c.want(None);
        for threads in [1, 2, 4, 8, 12] {
            let what = format!("12x1000 cut until {until}, {threads} threads");
            let (total, s) = c.read(threads);
            assert_eq!(total, want, "{what}");
            let (cells, reads) = (c.cells(), s.kernel_series_reads);
            assert!(reads * 4 <= cells * 5, "{what}: {reads} cells of {cells}");
            let (passes, share) = (s.kernel_series_uneven, cells.div_ceil(threads as u64));
            assert!(passes <= 3, "{what}: {s:?}");
            let most = (passes + 1) * share + 4_000;
            assert!(s.kernel_series_busiest <= most, "{what}: {} of {most}", s.kernel_series_busiest);
            // (Chunks first, and a rest by series.)
            stopped += u64::from(s.kernel_series_tried == 1 && passes > 0 && s.kernel_series_splits == 1);
        }
    }
    assert!(stopped >= 6, "chunks that stopped: {stopped} times");
}

/// Many short series are split by series as they were and no leaf is
/// tried for them: 3,000 items of a year, 130 of 400 periods, 200 of 300
/// and 40 of 200. Every cell is worked out once.
#[test]
fn many_short_series_are_split_by_series_and_no_leaf_is_tried() {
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
/// the leaves wait for (a leaf tried that waits is not one out of reach:
/// the chunks are tried, in the round that has the totals too). The grand
/// total, half of the periods, every other item and one item, read together,
/// are the leaves' sums on one thread and on twelve.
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
            for threads in [1, 12] {
                let what = format!("{order:?} {rules:?} backwards {back} pool {pool}, {threads} threads");
                let (total, s) = c.read(threads);
                assert_eq!(total, want[0], "{what}");
                chunks += u64::from(s.kernel_series_tried > 0 && s.kernel_series_uneven > 0);
                waited += u64::from(s.kernel_series_tried > 0 && s.kernel_rounds > 1);
                // (Together, nothing kept; then with what that read left.)
                let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
                c.m.drop_rules();
                c.m.set_rules(&c.text());
                assert_eq!(c.m.read(&cells), want, "{what}, together");
                assert_eq!(c.m.read(&cells[1..]), want[1..], "{what}, again");
            }
        }
    }
    assert!(chunks >= 15 && waited >= 6, "in chunks {chunks} times, waiting for totals {waited}");
}
