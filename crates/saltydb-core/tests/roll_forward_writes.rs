//! Totals of balances carried forward read, then written under, then read
//! again: a non-zero set or a total brought up to date from the cells
//! written must come out as the one worked out afresh. Each total is
//! compared with the sum of its leaves worked out in plain Rust (see
//! `roll_forward/model.rs`).

#[path = "roll_forward/model.rs"]
mod model;

use model::*;
use saltydb_core::rules::tuning;

/// Two items over four periods, Opening and Alt carried forward from each
/// other: a total of each over the periods read before a Flow is written
/// at the first period and after. Brought up to date, a set listing an
/// unbounded source as adding nothing kept the totals at the first step of
/// the chain (1000 where the leaves hold 2000), in every order of the
/// dimensions.
#[test]
fn opening_and_alternate_totals_follow_a_write_in_every_dimension_order() {
    let _one = serial();
    for order in orders(&[D::Item, D::Period, D::Version, D::Measure]) {
        let mut s = Shape::new(&order, 2, 4);
        s.density = 0;
        let mut m = Model::build(&s, Rules::Alternating);
        let alt = m.cell("Alt", &[(D::Item, "i1")]);
        let opening = m.cell("Opening", &[(D::Item, "i1")]);
        assert_eq!((m.read_one(&alt), m.read_one(&opening)), (0.0, 0.0));
        m.write_flow(L { i: 1, ..L::default() }, 1000.0);
        let (a, o) = (m.read_one(&alt), m.read_one(&opening));
        assert_eq!((a, o), (2000.0, 2000.0), "{order:?}");
        assert_eq!((a, o), (m.sum("Alt", &[(D::Item, "i1")]), m.sum("Opening", &[(D::Item, "i1")])));
        // Read together too.
        m.write_flow(L { i: 1, p: 1, ..L::default() }, 10.0);
        let got = m.read(&[alt.clone(), opening.clone()]);
        assert_eq!(got, vec![m.sum("Alt", &[(D::Item, "i1")]), m.sum("Opening", &[(D::Item, "i1")])], "{order:?}");
    }
}

/// Plan carried forward from Actual and from half of its own last Closing,
/// a Side taken where a stored Flag is set: Plan's Side over every period
/// of one item read, Actual's first Flow written, read again. The set of
/// the total, brought up to date where a self-reading source was left open
/// in a frame above it (the cycle taken at once), lost the write: 81.98
/// where the leaves and a fresh database hold 89.92.
#[test]
fn a_plan_total_follows_a_write_under_a_chain_of_versions_in_every_dimension_order() {
    let _one = serial();
    for order in orders(&[D::Item, D::Period, D::Version, D::Measure]) {
        let mut s = Shape::new(&order, 11, 13);
        s.density = 35;
        s.seed = 11;
        let mut m = Model::build(&s, Rules::Versions);
        let side = m.cell("Side", &[(D::Item, "i0"), (D::Version, "Plan")]);
        let at = [(D::Item, "i0"), (D::Version, "Plan")];
        assert_eq!(m.read_one(&side), m.sum("Side", &at), "{order:?} before");
        m.write_flow(L::default(), 5.0);
        assert_eq!(m.read_one(&side), m.sum("Side", &at), "{order:?} after");
        // And as a fresh database with the same cells gives it.
        let mut fresh = Model::build(&s, Rules::Versions);
        fresh.write_flow(L::default(), 5.0);
        assert_eq!(fresh.read_one(&side), m.read_one(&side), "{order:?} fresh");
    }
}

/// Writes one after another under every kind of chain, each followed by
/// every total and some leaves, against the sums worked out here: with the
/// sets of wide regions kept for those inside them or not, and leaves
/// kept or not.
#[test]
fn totals_follow_a_run_of_writes_under_every_kind_of_chain() {
    let _one = serial();
    let kinds: [(Rules, &[D]); 5] = [
        (Rules::Classic, &[D::Item, D::Period, D::Measure]),
        (Rules::Alternating, &[D::Measure, D::Period, D::Item]),
        (Rules::ThroughTotal, &[D::Period, D::Item, D::Measure]),
        (Rules::Versions, &[D::Item, D::Version, D::Period, D::Measure]),
        (Rules::LiteralItem, &[D::Period, D::Measure, D::Item]),
    ];
    for (wide, kept) in [(0, 0), (u64::MAX, u64::MAX)] {
        let _w = tuning::hold_time(&tuning::WIDE_SET_MICROS, wide);
        let _k = tuning::hold_time(&tuning::KEPT_LEAF_NANOS, kept);
        for (rules, order) in kinds {
            let mut s = Shape::new(order, 6, 9);
            s.density = 25;
            let mut m = Model::build(&s, rules);
            m.check(false, 20, "before");
            let mut h = 0x9e37_79b9u64;
            for n in 0..8 {
                h = h.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                let l = L {
                    i: (h >> 33) as usize % 6,
                    p: (h >> 40) as usize % 9,
                    v: (h >> 50) as usize % 2 * usize::from(s.has(D::Version)),
                    ..L::default()
                };
                m.write_flow(l, ((h >> 20) % 7) as f64 - 3.0);
                m.check(n % 2 == 0, 10, &format!("{rules:?} write {n} wide {wide}"));
            }
        }
    }
}

/// The same writes under kernels in small blocks on several threads: the
/// totals brought up to date equal the leaves.
#[test]
fn totals_follow_writes_with_kernels_in_small_blocks() {
    let _one = serial();
    for mode in [Mode::blocks(5), Mode::threads(16, 4)] {
        let _held = mode.hold();
        for order in
            [[D::Item, D::Period, D::Measure], [D::Period, D::Measure, D::Item], [D::Measure, D::Item, D::Period]]
        {
            let mut m = Model::build(&Shape::new(&order, 12, 10), Rules::Classic);
            m.check(true, 30, "before");
            for (k, p) in [(3usize, 0usize), (7, 4), (11, 9), (0, 0)] {
                m.write_flow(L { i: k, p, ..L::default() }, 1.5);
                m.check(k % 2 == 0, 30, &format!("{mode:?} {order:?} after i{k} p{p}"));
            }
        }
    }
}
