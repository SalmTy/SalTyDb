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
/// two series on eight threads or twelve is not (one thread would take it
/// all), and is split in even chunks; on two threads or four its two series
/// are a thread's share each, or half of two threads', and it is split by
/// series. On one thread nothing is split. The totals are the leaves' sums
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
                // (By series, in even chunks, leaves gathered by their hash.)
                let want = match threads {
                    0 => got,
                    1 => (false, false, false),
                    _ if !hashed => (true, false, false),
                    _ if items == 2 && threads >= 8 => (false, true, true),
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
