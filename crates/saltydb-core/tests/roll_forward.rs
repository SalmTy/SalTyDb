//! Balances carried forward (Opening is last period's Closing, Closing is
//! Opening plus the period's Flow) in any order of their dimensions, of any
//! size around the kernels' block and thread thresholds, sparse and dense:
//! every total equals the sum of its leaves worked out in plain Rust (see
//! `roll_forward/model.rs`), however the leaves are split into blocks and
//! between threads, with the chained cells of one block left to the next or
//! not. These guard what the split of the leaves by series assumes: that it
//! decides which kernel works a cell out, never its value.

#[path = "roll_forward/model.rs"]
mod model;

use model::*;
use saltydb_core::rules::{stats, tuning};

const IPM: [D; 3] = [D::Item, D::Period, D::Measure];

fn bit(s: &Shape, d: D) -> u64 {
    1 << s.pos(d).unwrap()
}

/// The series each kind of chain falls into: the period stepped along, the
/// measure (and the version where the statements pin one) left out of the
/// series' identity; none where a chain reads another item's series (a
/// named item, or the item before).
#[test]
fn each_kind_of_chain_falls_into_the_series_it_keeps_to() {
    let _one = serial();
    for order in orders(&[D::Item, D::Period, D::Version, D::Measure]) {
        let s = Shape::new(&order, 3, 4);
        let pinned = bit(&s, D::Period) | bit(&s, D::Measure);
        for rules in [Rules::Classic, Rules::Alternating, Rules::ThroughTotal] {
            assert_eq!(
                Model::build(&s, rules).series(),
                Some((s.pos(D::Period).unwrap(), pinned)),
                "{order:?} {rules:?}"
            );
        }
        assert_eq!(
            Model::build(&s, Rules::Versions).series(),
            Some((s.pos(D::Period).unwrap(), pinned | bit(&s, D::Version))),
            "{order:?} versions"
        );
        for rules in [Rules::LiteralItem, Rules::TwoSteps] {
            assert_eq!(Model::build(&s, rules).series(), None, "{order:?} {rules:?}");
        }
    }
    // Without a measure: the period and the item, each period one more than
    // the last (the smallest cube has two dimensions).
    for order in orders(&[D::Item, D::Period]) {
        let s = Shape::new(&order, 3, 5);
        assert_eq!(Model::build(&s, Rules::Counter).series(), Some((s.pos(D::Period).unwrap(), bit(&s, D::Period))));
    }
    // The period and the measure alone: every cell of one series.
    for order in orders(&[D::Period, D::Measure]) {
        let s = Shape::new(&order, 1, 5);
        assert_eq!(Model::build(&s, Rules::Classic).series(), Some((s.pos(D::Period).unwrap(), 0b11)), "{order:?}");
    }
}

/// Rules written other ways: the chain stepped by named periods (no
/// position worked out), both ways at once, a version named where no
/// chained statement pins one, the measure worked out, and no chain.
#[test]
fn chains_written_other_ways_fall_into_series_only_where_they_keep_to_one() {
    let _one = serial();
    let order = [D::Item, D::Period, D::Version, D::Measure];
    let s = Shape::new(&order, 3, 4);
    let m = Model::build(&s, Rules::Classic);
    let first = "DIMIX('Period', !Period) = 1";
    let prev = |measure: &str| m.db(measure, &[]);
    let cases: Vec<(String, Option<(usize, u64)>)> = vec![
        // Named periods alone: nothing stepped along.
        ("['p1', 'Opening'] = N: DB('Bal', !Item, 'p0', !Version, 'Closing');\n['Closing'] = N: ['Opening'] + ['Flow'];"
            .into(), None),
        // Named periods and the period before: one series, the period
        // pinned by the named statement left out as well.
        (format!("['p1', 'Opening'] = N: DB('Bal', !Item, 'p0', !Version, 'Closing');\n['Opening'] = N: IF({first}, 0, {});\n['Closing'] = N: ['Opening'] + ['Flow'];", prev("Closing")),
            Some((1, 0b1010))),
        // Items and a version the statements list, their reads the cell's
        // own: they tell series apart (the items were left out, all of them
        // one series). The version left out where a read names it.
        (format!("[{{'i0', 'i1'}}, 'Actual', 'Opening'] = N: IF({first}, 0, {});\n[{{'i0', 'i1'}}, 'Closing'] = N: ['Opening'] + ['Flow'];", prev("Closing")),
            Some((1, 0b1010))),
        (format!("[{{'i0', 'i1'}}, 'Actual', 'Opening'] = N: IF({first}, 0, {});\n[{{'i0', 'i1'}}, 'Closing'] = N: ['Opening'] + ['Flow'];",
            m.db("Closing", &[(D::Version, "'Actual'")])), Some((1, 0b1110))),
        // Plan read from Actual by a statement that pins no version.
        (format!("['Opening'] = N: IF({first}, 0, {});\n['Closing'] = N: ['Opening'] + ['Flow'];",
            m.db("Closing", &[(D::Version, "'Actual'")])), None),
        // The measure worked out besides the period before.
        (format!("['Opening'] = N: IF({first}, 0, {});\n['Closing'] = N: ['Opening'] + ['Flow'];",
            m.db("", &[(D::Measure, "IF(['Flag'] > 0, 'Closing', 'Alt')")])), None),
        // The item before and the period before in one read.
        (format!("['Opening'] = N: IF({first}, 0, {});\n['Closing'] = N: ['Opening'] + ['Flow'];",
            m.db("Closing", &[(D::Item, "DIMNM('Item', DIMIX('Item', !Item) - 1)")])), None),
        // No chain.
        ("['Closing'] = N: ['Opening'] + ['Flow'];\n['Alt'] = N: ['Closing'] * 2;".into(), None),
        // A consolidated part beside the chain (the engine keeps N: and C:
        // apart): the leaf statements decide.
        (format!("['Opening'] = N: IF({first}, 0, {});\n['Opening'] = C: 0;\n['Closing'] = N: ['Opening'] + ['Flow'];", prev("Closing")),
            Some((1, 0b1010))),
    ];
    for (text, want) in cases {
        m.set_rules(&text);
        assert_eq!(m.series(), want, "{text}");
    }
}

/// The classic chain in each of the six orders of three dimensions (the
/// period first, between, last; the measure last and not), read together
/// and alone, under every mode: as the server runs, without kernels, blocks
/// of 1, 7 and 64 leaves on one thread, and blocks on 2 to 8 threads.
#[test]
fn a_balance_carried_forward_equals_its_leaves_in_every_order_and_mode() {
    let _one = serial();
    for order in orders(&IPM) {
        for mode in modes() {
            let _held = mode.hold();
            for together in [true, false] {
                let m = Model::build(&Shape::new(&order, 9, 12), Rules::Classic);
                m.check(together, 40, &format!("{order:?} {mode:?} together {together}"));
            }
        }
    }
}

/// Two to six dimensions: period and item (no measure), period and measure,
/// then item, version, region and channel added.
#[test]
fn a_balance_carried_forward_equals_its_leaves_in_two_to_six_dimensions() {
    let _one = serial();
    let shapes: Vec<(Vec<D>, Rules)> = vec![
        (vec![D::Period, D::Item], Rules::Counter),
        (vec![D::Item, D::Period], Rules::Counter),
        (vec![D::Period, D::Measure], Rules::Classic),
        (vec![D::Measure, D::Period], Rules::Classic),
        (vec![D::Item, D::Period, D::Measure], Rules::Classic),
        (vec![D::Item, D::Period, D::Version, D::Measure], Rules::Versions),
        (vec![D::Region, D::Item, D::Period, D::Version, D::Measure], Rules::Classic),
        (vec![D::Period, D::Region, D::Measure, D::Item, D::Version], Rules::Alternating),
        (vec![D::Region, D::Item, D::Channel, D::Period, D::Version, D::Measure], Rules::Classic),
        (vec![D::Measure, D::Channel, D::Version, D::Period, D::Item, D::Region], Rules::Classic),
    ];
    for (order, rules) in shapes {
        for mode in [Mode::DEFAULT, Mode::NO_KERNELS, Mode::blocks(5), Mode::threads(32, 4)] {
            let _held = mode.hold();
            let m = Model::build(&Shape::new(&order, 5, 7), rules);
            m.check(true, 30, &format!("{order:?} {mode:?}"));
            let m = Model::build(&Shape::new(&order, 5, 7), rules);
            m.check(false, 10, &format!("{order:?} {mode:?} alone"));
        }
    }
}

/// All 24 orders of item, period, version and measure, for the classic
/// chain and for two measures carried forward from each other.
#[test]
fn every_order_of_four_dimensions_gives_the_leaves_sums() {
    let _one = serial();
    for order in orders(&[D::Item, D::Period, D::Version, D::Measure]) {
        for rules in [Rules::Classic, Rules::Alternating] {
            for mode in [Mode::blocks(11), Mode::threads(48, 6)] {
                let _held = mode.hold();
                let m = Model::build(&Shape::new(&order, 6, 8), rules);
                m.check(true, 20, &format!("{order:?} {rules:?} {mode:?}"));
            }
        }
    }
}

/// Blocks just below, at and above the number of leaves a total reads
/// (one block, one block and one more leaf, two blocks), and the thread
/// threshold just below, at and above a block: the split between blocks
/// and threads gives the same totals.
#[test]
fn blocks_and_threads_around_the_leaves_of_a_total_give_the_same_totals() {
    let _one = serial();
    for order in [[D::Item, D::Period, D::Measure], [D::Period, D::Item, D::Measure], [D::Item, D::Measure, D::Period]]
    {
        let s = Shape { density: 100, ..Shape::new(&order, 8, 9) };
        // The non-zero leaves of the grand total of Closing: every item and
        // period (each has a Flow or a balance by the second period).
        let n = s.items * s.periods;
        for block in [n - 1, n, n + 1, n / 2, n / 2 + 1, 2 * n + 1] {
            for (parallel, thread_cells) in [(block - 1, 1), (block, 2), (block + 1, 3), (1, block / 4 + 1)] {
                let mode = Mode { parallel: parallel.max(1), thread_cells, ..Mode::blocks(block) };
                let _held = mode.hold();
                let m = Model::build(&s, Rules::Classic);
                m.check(true, 10, &format!("{order:?} {mode:?}"));
            }
        }
    }
}

/// Sparse (few series with any Flow, most items empty) and dense models.
#[test]
fn sparse_and_dense_balances_give_the_leaves_sums() {
    let _one = serial();
    for (items, density) in [(120, 2), (60, 10), (12, 100)] {
        for order in [[D::Item, D::Period, D::Measure], [D::Measure, D::Period, D::Item]] {
            for mode in [Mode::DEFAULT, Mode::blocks(16), Mode::threads(64, 8)] {
                let _held = mode.hold();
                let s = Shape { density, ..Shape::new(&order, items, 10) };
                let m = Model::build(&s, Rules::Classic);
                m.check(true, 25, &format!("{order:?} {items} items {density}% {mode:?}"));
            }
        }
    }
}

/// Stock carried forward where the period's movement is another cube's
/// total over its lanes: the totals read for the kernels between rounds.
#[test]
fn stock_carried_forward_through_another_cubes_total_gives_the_leaves_sums() {
    let _one = serial();
    for order in orders(&IPM) {
        for mode in [Mode::DEFAULT, Mode::NO_KERNELS, Mode::blocks(9), Mode::threads(40, 5)] {
            let _held = mode.hold();
            let m = Model::build(&Shape::new(&order, 7, 10), Rules::ThroughTotal);
            m.check(true, 20, &format!("{order:?} {mode:?}"));
        }
    }
    // Period alone with the lanes.
    let m = Model::build(&Shape::new(&[D::Period, D::Measure], 1, 15), Rules::ThroughTotal);
    m.check(false, 15, "period and measure");
}

/// Plan carried forward from Actual's and its own last balance, a Side
/// where a stored flag says: every total in every order.
#[test]
fn a_chain_across_versions_gives_the_leaves_sums_in_every_order() {
    let _one = serial();
    for order in orders(&[D::Item, D::Period, D::Version, D::Measure]) {
        let _held = Mode::threads(32, 4).hold();
        let s = Shape { density: 30, ..Shape::new(&order, 7, 11) };
        Model::build(&s, Rules::Versions).check(true, 20, &format!("{order:?}"));
    }
}

/// Chains that read another item's series (item i0 named, or the item
/// before): no series is taken, and the totals are the leaves' sums however
/// the leaves are split.
#[test]
fn chains_across_series_give_the_leaves_sums() {
    let _one = serial();
    for rules in [Rules::LiteralItem, Rules::TwoSteps] {
        for order in orders(&IPM) {
            for mode in [Mode::blocks(1), Mode::blocks(13), Mode::threads(30, 3), Mode::NO_KERNELS] {
                let _held = mode.hold();
                let m = Model::build(&Shape::new(&order, 8, 9), rules);
                assert_eq!(m.series(), None);
                m.check(true, 20, &format!("{rules:?} {order:?} {mode:?}"));
            }
        }
    }
}

/// Where the period is not the first position, a consolidation of more
/// than one block leaves the chained cells its kernels worked out to the
/// later blocks: they are found there (the counter), and the totals are
/// still the leaves' sums. Where it is the first, a block takes the rest of
/// its last series in.
#[test]
fn chained_cells_are_left_to_later_blocks_and_found_there() {
    let _one = serial();
    for order in [[D::Item, D::Period, D::Measure], [D::Measure, D::Period, D::Item], [D::Item, D::Measure, D::Period]]
    {
        let _held = Mode::blocks(10).hold();
        let m = Model::build(&Shape { density: 100, ..Shape::new(&order, 10, 12) }, Rules::Classic);
        stats::take();
        let total = m.cell("Closing", &[]);
        assert_eq!(m.read(&[total])[0], m.sum("Closing", &[]));
        let s = stats::take();
        assert!(s.kernel_rounds > 0, "kernels ran: {order:?}");
        if m.shape.pos(D::Period) != Some(0) {
            assert!(s.kernel_run_chain_hits > 0, "{order:?}: {s:?}");
            // The chained cells a kernel keeps apart are left: those that
            // read others through no kernel's memo, one per item and period
            // (also keeping those the chain is read through, 230 here, took
            // longer and more memory on long chains).
            assert_eq!(s.kernel_run_chain_cells, 10 * 12, "{order:?}");
        } else {
            assert_eq!(s.kernel_run_chain_cells, 0, "{order:?}");
        }
        m.check(true, 30, &format!("{order:?}"));
    }
}

/// The chained cells left to later blocks take no more room than the
/// consolidation's leaves times its chained statements: a total of the
/// last period alone (a leaf per item, each the end of a chain of twelve
/// periods, which no other block reads) leaves none, every kernel's chain
/// being longer than that room. The totals are the leaves' sums all the
/// same.
#[test]
fn chained_cells_left_to_later_blocks_take_room_by_the_leaves() {
    let _one = serial();
    for order in [[D::Item, D::Period, D::Measure], [D::Measure, D::Item, D::Period]] {
        let _held = Mode::blocks(4).hold();
        let m = Model::build(&Shape { density: 100, ..Shape::new(&order, 10, 12) }, Rules::Classic);
        stats::take();
        let at = [(D::Period, "p11")];
        assert_eq!(m.read_one(&m.cell("Closing", &at)), m.sum("Closing", &at));
        let s = stats::take();
        assert!(s.kernel_rounds > 0, "kernels ran: {order:?}");
        // (10 leaves, Opening and Closing chained: room for 20 cells, fewer
        // than the chains of the four items of a block.)
        assert!(s.kernel_run_chain_cells <= 10 * 2, "{order:?}: {s:?}");
        m.check(true, 30, &format!("{order:?}"));
    }
}

/// A chain whose period ids run against the chain's direction (a series
/// walked from its end deepens the recursion, not the values).
#[test]
fn a_chain_walked_against_its_ids_gives_the_leaves_sums() {
    let _one = serial();
    for order in orders(&IPM) {
        let _held = Mode::threads(24, 3).hold();
        let m = Model::build(&Shape::new(&order, 6, 10), Rules::Classic);
        // Opening from the next period's Closing instead, the last period's
        // Opening 0: checked against the leaves read alone.
        let next = m.db("Closing", &[(D::Period, "DIMNM('Period', DIMIX('Period', !Period) + 1)")]);
        m.set_rules(&format!(
            "['Opening'] = N: IF(DIMIX('Period', !Period) = 10, 0, {next});\n['Closing'] = N: ['Opening'] + ['Flow'];"
        ));
        m.check_against_leaves(&["Opening", "Closing"], &format!("backwards {order:?}"));
    }
}

/// The same totals asked for in different orders (leaves first, totals
/// first, a period's total before the item's), with one thread and with
/// several: what an earlier query left cached does not change a later one.
#[test]
fn totals_do_not_depend_on_the_order_they_are_asked_for_in() {
    let _one = serial();
    for order in [[D::Item, D::Period, D::Measure], [D::Measure, D::Period, D::Item]] {
        for mode in [Mode::DEFAULT, Mode::threads(16, 2)] {
            let _held = mode.hold();
            let probe = Model::build(&Shape::new(&order, 7, 9), Rules::Classic);
            let mut asks: Vec<Vec<String>> = probe
                .totals()
                .iter()
                .map(|(m, p)| {
                    let at: Vec<(D, &str)> = p.iter().map(|(d, n)| (*d, n.as_str())).collect();
                    probe.cell(m, &at)
                })
                .collect();
            asks.extend((0..7).map(|i| probe.names_of(L { i, p: 8, ..L::default() }, "Closing")));
            let want: Vec<f64> = asks.iter().map(|c| probe.read_one(c)).collect();
            let mut h = 1u64;
            for round in 0..5 {
                let m = Model::build(&Shape::new(&order, 7, 9), Rules::Classic);
                let mut idx: Vec<usize> = (0..asks.len()).collect();
                for k in (1..idx.len()).rev() {
                    h = h.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    idx.swap(k, (h >> 33) as usize % (k + 1));
                }
                for k in idx {
                    assert_eq!(m.read_one(&asks[k]), want[k], "{order:?} {mode:?} round {round}: {:?}", asks[k]);
                }
            }
        }
    }
}

/// A set that is not bounded (every set held so here, as a fixpoint not
/// settled in its rounds or time, or a cube led by another node, leaves
/// one): the total then sums every leaf of its region. (It was taken as no
/// leaf: a total read alone came out 0.)
#[test]
fn a_total_whose_set_is_not_bounded_sums_every_leaf() {
    let _one = serial();
    let _unbounded = tuning::hold_flag(&tuning::UNBOUNDED_SETS, true);
    for order in orders(&IPM) {
        for mode in [Mode::DEFAULT, Mode::blocks(7)] {
            let _held = mode.hold();
            let m = Model::build(&Shape::new(&order, 5, 6), Rules::Classic);
            let cell = m.cell("Opening", &[(D::Item, "i1")]);
            assert_eq!(m.read_one(&cell), m.sum("Opening", &[(D::Item, "i1")]), "{order:?} {mode:?}");
            m.check(false, 5, &format!("{order:?} {mode:?} alone"));
            let m = Model::build(&Shape::new(&order, 5, 6), Rules::Classic);
            m.check(true, 5, &format!("{order:?} {mode:?} together"));
        }
    }
}

/// The figures a 60-period chain is worked out with stay within bounds:
/// the cycle through the cube's own cells is taken at once, not unrolled
/// level by level, and no statement is enumerated densely for a sparse
/// model (the period measure first and last).
#[test]
fn a_long_sparse_chain_lists_few_sets_and_no_dense_area() {
    let _one = serial();
    for order in [[D::Item, D::Period, D::Measure], [D::Measure, D::Period, D::Item]] {
        let s = Shape { density: 1, ..Shape::new(&order, 300, 60) };
        let m = Model::build(&s, Rules::Classic);
        stats::take();
        let total = m.cell("Closing", &[(D::Period, "p5")]);
        assert_eq!(m.read_one(&total), m.sum("Closing", &[(D::Period, "p5")]));
        let st = stats::take();
        assert!(st.dense_by_rule.is_empty(), "{order:?}: {:?}", st.dense_by_rule);
        // (5 sets with the cycle taken at once, 8 when unrolled.)
        assert!(st.nonzero_sets <= 6, "{order:?}: {} sets", st.nonzero_sets);
        // At most a leaf per item (those with a Flow up to p5), and the
        // keys listed few (447 with the cycle taken at once, 1052 unrolled).
        assert!(st.consolidated_cells <= 300, "{order:?}: {} cells", st.consolidated_cells);
        assert!(st.nonzero_keys <= 600, "{order:?}: {} keys", st.nonzero_keys);
        m.check(true, 20, &format!("{order:?}"));
    }
}

/// A block of many series on several threads is split by series (by hash
/// where the period is not the first position, in runs where it is); one of
/// two series on eight threads or twelve (a thread a series would take it
/// all) in even chunks first, as far as chains are short, and what is left,
/// their middles, by series; on two threads or four its two series are a
/// thread's share each, or half of two threads', and it is split by series
/// at once. On one thread nothing is split. The totals are the leaves' sums
/// either way. The threads are held, as a machine of 1, 2, 4, 8 and 12
/// processors gives them, and once left to the machine the test runs on
/// (the totals alone: what it splits depends on its processors. Held to
/// none, the two series were expected in even chunks on any machine, which
/// one of four processors does not do).
#[test]
fn leaves_are_split_between_threads_by_series_where_there_are_enough() {
    let _one = serial();
    let _held = Mode::threads(4096, 8).hold();
    for threads in [1, 2, 4, 8, 12, 0] {
        let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
        for order in
            [[D::Item, D::Period, D::Measure], [D::Period, D::Item, D::Measure], [D::Measure, D::Item, D::Period]]
        {
            for (items, periods) in [(40, 12), (2, 200)] {
                let what = format!("{threads} threads {order:?} {items}x{periods}");
                let m = Model::build(&Shape { density: 100, ..Shape::new(&order, items, periods) }, Rules::Classic);
                stats::take();
                let total = m.cell("Closing", &[]);
                assert_eq!(m.read(&[total])[0], m.sum("Closing", &[]), "{what}");
                let s = stats::take();
                let hashed = m.shape.pos(D::Period) != Some(0);
                let got = (s.kernel_series_splits > 0, s.kernel_series_uneven > 0, s.kernel_series_cells > 0);
                // (By series, in even chunks first, leaves gathered by hash.)
                let want = match threads {
                    0 => got,
                    1 => (false, false, false),
                    _ if !hashed => (true, false, false),
                    _ if items == 2 && threads >= 8 => (true, true, true),
                    _ => (true, false, true),
                };
                assert_eq!(got, want, "{what}: {s:?}");
                m.check(true, 20, &what);
            }
        }
    }
}

/// Leaves no chain can hold (the stored flows, which a statement over
/// every leaf passes on) are split between threads in even chunks, in the
/// store's order, not gathered by their series; the chained measures'
/// leaves are. (Gathered by series, a balance carried forward over two
/// months took 21.1 ms on 12 threads against 18.0 ms in even chunks.) The
/// totals are the leaves' sums either way. The threads are held, as a
/// machine of 2, 4, 8 and 12 processors gives them; on one thread nothing
/// is split.
#[test]
fn leaves_no_chain_holds_are_not_split_by_series() {
    let _one = serial();
    let _held = Mode::threads(4096, 8).hold();
    for threads in [1, 2, 4, 8, 12] {
        let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
        for order in [[D::Item, D::Period, D::Measure], [D::Measure, D::Item, D::Period]] {
            let what = format!("{threads} threads {order:?}");
            let m = Model::build(&Shape { density: 100, ..Shape::new(&order, 40, 12) }, Rules::Classic);
            m.set_rules(&format!("[] = N: IF(DIMIX('Period', !Period) < 0, 1, CONTINUE);\n{}", m.rule_text()));
            assert!(m.series().is_some(), "{what}");
            stats::take();
            let flow = m.cell("Flow", &[]);
            assert_eq!(m.read(&[flow])[0], m.leaf_sum("Flow", &[]), "{what}");
            let s = stats::take();
            assert_eq!(s.kernel_series_cells, 0, "{what}: {s:?}");
            let closing = m.cell("Closing", &[]);
            assert_eq!(m.read(&[closing])[0], m.leaf_sum("Closing", &[]), "{what}");
            let s = stats::take();
            let split = threads > 1;
            assert_eq!((s.kernel_series_cells > 0, s.kernel_series_splits > 0), (split, split), "{what}: {s:?}");
            assert_eq!(s.kernel_series_uneven, 0, "{what}: {s:?}");
        }
    }
}

/// The settings that split small blocks between threads, and no other.
fn small_blocks_on_threads() -> Vec<tuning::Held> {
    Mode { min_cells: 1, parallel: 2, thread_cells: 8, ..Mode::DEFAULT }.hold()
}

/// Few series of more periods than a kernel follows a chain down
/// (8,192 steps of two cells): their totals are the leaves' sums on any
/// number of threads, and the threads do not work each other's cells out
/// again. (On eight threads or twelve the leaves were in even chunks, and
/// each chunk worked the chain out from its first period: over twice the
/// cells, and the total "recursive" once a chunk started past the 8,192nd.)
/// One series and two, and a cube of the period and the measure alone.
#[test]
fn totals_of_few_long_series_are_read_on_any_number_of_threads() {
    let _one = serial();
    let _held = small_blocks_on_threads();
    let shapes: [(&[D], usize); 4] =
        [(&IPM, 1), (&IPM, 2), (&[D::Measure, D::Period], 1), (&[D::Period, D::Measure], 1)];
    for (order, items) in shapes {
        let m = Model::build(&Shape { density: 100, ..Shape::new(order, items, 9_000) }, Rules::Classic);
        let want = m.sum("Closing", &[]);
        for threads in [1, 2, 4, 8, 12] {
            let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
            let what = format!("{threads} threads {order:?} {items}x9000");
            // (Nothing is kept of the read before.)
            m.drop_rules();
            m.set_rules(&m.rule_text());
            stats::take();
            assert_eq!(m.read(&[m.cell("Closing", &[])])[0], want, "{what}");
            let s = stats::take();
            // An opening and a closing a leaf, and as many more at most
            // (what the chunks go down before they leave their leaves).
            let cells = 2 * 9_000 * items as u64;
            assert!(s.kernel_series_reads <= cells * 2, "{what}: {} of {cells}", s.kernel_series_reads);
            if threads > 1 {
                assert!(s.kernel_series_reads >= cells * 9 / 10, "{what}: {} of {cells}", s.kernel_series_reads);
            }
        }
    }
}

/// Writes a stored balance (`Alt`, where `Flag` is set) every `every`
/// periods of each item, which the rules given back start the chain again
/// from, with what the closing balances then come to.
fn cut_chains(m: &mut Model, every: usize) -> (String, f64) {
    let mut want = 0.0;
    for i in 0..m.shape.items {
        let mut balance = 0.0;
        for p in 0..m.shape.periods {
            let l = L { i, p, ..L::default() };
            if p % every == 0 {
                m.write_stored(l, "Flag", 1.0);
                m.write_stored(l, "Alt", (p + i) as f64);
                balance = (p + i) as f64;
            }
            balance += m.expected(l, "Flow");
            want += balance;
        }
    }
    let text = m.rule_text().replacen("IF(DIMIX('Period', !Period) = 1, 0,", "IF(['Flag'] > 0, ['Alt'],", 1);
    assert_ne!(text, m.rule_text());
    (text, want)
}

/// Few series whose chains stored balances cut: the even chunks work every
/// leaf out, each going back once a series to the cut before it, and
/// nothing is left to be split by series, which would be one thread's work
/// a series: cut every 12 periods, every 100 (a chunk of 1,500 leaves on
/// twelve threads is 125: the limit was a quarter of that), and every 700
/// of 9,000 (the limit was 1,024 cells, 512 periods). Cut every 188, some
/// chunks start further from the cut than they go, but the chunk before
/// them does not: they are done the next time. Cut every 700 of 1,500, the
/// chains are too long for that and the rest goes by series. The totals
/// are the leaves' sums every time.
#[test]
fn chains_cut_short_by_stored_balances_are_shared_by_every_thread() {
    let _one = serial();
    let _held = small_blocks_on_threads();
    // Items, periods, cut every, the times in even chunks (0: any), and
    // whether any is left for the split by series, on twelve threads.
    let cases = [
        (2, 1_500, 12, 1, false),
        (1, 1_500, 100, 1, false),
        (1, 9_000, 700, 1, false),
        (1, 1_500, 188, 2, false),
        (2, 1_500, 700, 0, true),
    ];
    for (items, periods, every, times, left) in cases {
        let mut m = Model::build(&Shape { density: 100, ..Shape::new(&IPM, items, periods) }, Rules::Classic);
        let (text, want) = cut_chains(&mut m, every);
        for threads in [1, 2, 4, 8, 12] {
            let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
            let what = format!("{threads} threads, {items}x{periods} cut every {every}");
            m.drop_rules();
            m.set_rules(&text);
            stats::take();
            assert_eq!(m.read(&[m.cell("Closing", &[])])[0], want, "{what}");
            let s = stats::take();
            if threads == 12 {
                assert!(times == 0 && s.kernel_series_uneven > 0 || s.kernel_series_uneven == times, "{what}: {s:?}");
                assert_eq!(s.kernel_series_splits > 0, left, "{what}: {s:?}");
            }
            // (An opening and a closing a leaf, and what a chunk goes back
            // for: to the cut before, once a series.)
            let most = 2 * (items * periods) as u64 + 2 * (threads * items * every.min(periods / 4)) as u64;
            assert!(s.kernel_series_reads <= most, "{what}: {} of {most}", s.kernel_series_reads);
        }
    }
}

/// One series so long that a thread's even share of it is more than a
/// kernel follows a chain down (8,192 steps of two cells): the threads that
/// take what the even chunks left go on from what those worked out. (Each
/// started from nothing at the first leaf left, a share down the chain:
/// "recursive" on three and four threads, right on one, two and eight.)
/// The same where a stretch of the periods lies after the others in the
/// store's order.
#[test]
fn a_series_whose_shares_are_longer_than_a_kernel_goes_down_is_read() {
    let _one = serial();
    let _held = small_blocks_on_threads();
    let m = Model::build(&Shape { density: 100, ..Shape::new(&IPM, 1, 33_000) }, Rules::Classic);
    let step = "DIMIX('Period', !Period) - 1";
    // Periods 11,001 to 11,599 come after the 8,001st, then the 8,002nd.
    let moved = "IF(DIMIX('Period', !Period) = 8002, 11599, IF(DIMIX('Period', !Period) = 11001, 8001, \
                 IF(DIMIX('Period', !Period) = 11600, 11000, DIMIX('Period', !Period) - 1)))";
    let in_order: Vec<usize> = (0..33_000).collect();
    let out_of_order: Vec<usize> =
        (0..8_001).chain(11_000..11_599).chain(8_001..11_000).chain(11_599..33_000).collect();
    for (step_by, order) in [(step, in_order), (moved, out_of_order)] {
        let text = m.rule_text().replacen(step, step_by, 1);
        let (mut want, mut balance) = (0.0, 0.0);
        for p in order {
            balance += m.expected(L { p, ..L::default() }, "Flow");
            want += balance;
        }
        for threads in [1, 3, 4, 12] {
            let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
            m.drop_rules();
            m.set_rules(&text);
            assert_eq!(m.read(&[m.cell("Closing", &[])])[0], want, "{threads} threads, step {step_by}");
        }
    }
}

/// A chunk that stops part of the way leaves what it worked out as well:
/// the 2,001st period comes 2,400 after the 2,000th here, further than a
/// chunk of 9,000 periods on four threads goes down.
#[test]
fn what_a_chunk_worked_out_before_it_stopped_is_not_worked_out_again() {
    let _one = serial();
    let _held = small_blocks_on_threads();
    let _threads = tuning::hold(&tuning::KERNEL_THREADS, 4);
    let m = Model::build(&Shape { density: 100, ..Shape::new(&IPM, 1, 9_000) }, Rules::Classic);
    let moved = "IF(DIMIX('Period', !Period) = 2001, 8400, IF(DIMIX('Period', !Period) = 6001, 2000, \
                 IF(DIMIX('Period', !Period) = 8401, 6000, DIMIX('Period', !Period) - 1)))";
    let text = m.rule_text().replacen("DIMIX('Period', !Period) - 1", moved, 1);
    assert_ne!(text, m.rule_text());
    let (mut want, mut balance) = (0.0, 0.0);
    for p in (0..2_000).chain(6_000..8_400).chain(2_000..6_000).chain(8_400..9_000) {
        balance += m.expected(L { p, ..L::default() }, "Flow");
        want += balance;
    }
    m.drop_rules();
    m.set_rules(&text);
    stats::take();
    assert_eq!(m.read(&[m.cell("Closing", &[])])[0], want);
    let s = stats::take();
    // (18,000 cells, and what the four chunks go down for nothing, 4,500
    // each: not the first 2,000 periods a second time, 4,000 more.)
    assert!(s.kernel_series_reads <= 38_000, "{} cells of 18000: {s:?}", s.kernel_series_reads);
}

/// Items the statements list are each a series of their own (they were one
/// all together, so that one thread took them all, or each chunk worked out
/// what the others did), and the leaves of the items not listed, stored
/// and passed on by a statement over every item, are no chain's.
#[test]
fn items_listed_in_the_statements_are_split_as_series_of_their_own() {
    let _one = serial();
    let _held = small_blocks_on_threads();
    let order = [D::Region, D::Item, D::Period, D::Measure];
    let mut m = Model::build(&Shape { density: 100, regions: 1, ..Shape::new(&order, 30, 60) }, Rules::Classic);
    m.drop_rules();
    let mut want = 0.0;
    for i in 0..30 {
        let mut balance = 0.0;
        for p in 0..60 {
            let l = L { i, p, ..L::default() };
            if i < 24 {
                balance += m.expected(l, "Flow");
            } else {
                balance = (i + p) as f64;
                m.write_stored(l, "Closing", balance);
            }
            want += balance;
        }
    }
    let names = (0..24).map(|i| format!("'i{i}'")).collect::<Vec<_>>().join(", ");
    let text = m.rule_text().replace("['Opening'] = N", &format!("[{{{names}}}, 'Opening'] = N"));
    let text = text.replace("['Closing'] = N", &format!("[{{{names}}}, 'Closing'] = N"));
    let text = format!("['Closing'] = N: IF(DIMIX('Period', !Period) < 0, 1, CONTINUE);\n{text}");
    for threads in [1, 2, 4, 8, 12] {
        let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
        m.drop_rules();
        m.set_rules(&text);
        stats::take();
        assert_eq!(m.read(&[m.cell("Closing", &[])])[0], want, "{threads} threads");
        let s = stats::take();
        let split = u64::from(threads > 1);
        assert_eq!((s.kernel_series_splits, s.kernel_series_uneven), (split, 0), "{threads} threads: {s:?}");
        // The listed items' leaves alone (but those before a first flow),
        // and every leaf's opening and closing once.
        let (leaves, reads) = (s.kernel_series_cells, s.kernel_series_reads);
        assert!(leaves <= 24 * 60 && reads <= 2 * 24 * 60, "{threads} threads: {leaves} leaves, {reads} cells");
        assert!(leaves >= split * 1_300 && reads >= split * 2_600, "{threads} threads: {leaves} leaves, {reads} cells");
    }
}
