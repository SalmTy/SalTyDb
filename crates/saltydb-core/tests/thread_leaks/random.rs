//! Works of every kind, in an order of chance, on one thread: on two
//! databases of the same names, on the base data and in two users' sandboxes,
//! in transactions that are committed, rolled back or fail; each value read is
//! the one worked out here from what was written.

use crate::keys::RATES;
use crate::kit::{clean, open, read, rules, sandbox_write, seen_in, write, Kit};
use saltydb_core::{Model, Op};

const LEAVES: [&str; 4] = ["q1", "q2", "q3", "q4"];
const USERS: [&str; 2] = ["rowan", "sorrel"];

/// What a database holds: the cells of Z and Y, the weights of the total, the
/// rates (an attribute) by which X multiplies Y, and by what the rules of Y
/// multiply Z (0: Y has none).
#[derive(Clone, Default)]
struct State {
    z: [f64; 4],
    y: [f64; 4],
    weights: [f64; 4],
    rates: [f64; 4],
    factor: f64,
    /// Cells of Z changed in each user's sandbox.
    sand: [[Option<f64>; 4]; 2],
}

impl State {
    fn y(&self, q: usize, user: Option<usize>) -> f64 {
        let z = user.and_then(|u| self.sand[u][q]).unwrap_or(self.z[q]);
        if self.factor == 0.0 {
            self.y[q]
        } else {
            self.factor * z
        }
    }

    fn total(&self, user: Option<usize>) -> f64 {
        (0..4).map(|q| self.weights[q] * self.y(q, user)).sum()
    }

    fn rated_total(&self, user: Option<usize>) -> f64 {
        (0..4).map(|q| self.weights[q] * self.rates[q] * self.y(q, user)).sum()
    }

    fn most(&self, user: Option<usize>) -> f64 {
        (0..4).map(|q| self.y(q, user)).fold(0.0, f64::max)
    }
}

struct Chance(u64);

impl Chance {
    fn of(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

fn check(kit: &Kit, model: &Model, state: &State, user: Option<usize>, chance: &mut Chance, what: &str) {
    for _ in 0..3 {
        let q = chance.of(4);
        let (at, want) = match chance.of(4) {
            0 => ([LEAVES[q], "w"], state.rates[q] * state.y(q, user)),
            1 => (["QT", "w"], state.rated_total(user)),
            2 => ([LEAVES[q], "x"], state.total(user) * 1000.0 + state.most(user)),
            _ => (["QT", "x"], (state.total(user) * 1000.0 + state.most(user)) * state.weights.iter().sum::<f64>()),
        };
        let got = if chance.of(2) == 0 { kit.query_of(model, "X", at) } else { read(model, "X", at) };
        assert_eq!(got, want, "{what}: {at:?} as {user:?}");
    }
}

fn run(seed: u64, steps: usize) {
    let mut chance = Chance(seed);
    let kits = [open("East", &LEAVES, &["X", "Y", "Z"]), open("West", &LEAVES, &["X", "Y", "Z"])];
    let mut states = [(); 2].map(|()| State { weights: [1.0; 4], rates: [1.0; 4], ..State::default() });
    for kit in &kits {
        let kind = saltydb_core::AttributeKind::Numeric;
        kit.run(vec![Op::AddAttribute { dimension: "Q".into(), name: "Rate".into(), kind }]);
        LEAVES.iter().for_each(|q| kit.put(RATES, [q, "Rate"], 1.0));
        kit.run(vec![rules(
            "X",
            "['w'] = N: DB('Y', !Q, 'v') * ATTRN('Q', !Q, 'Rate');\n\
             ['x'] = N: DB('Y','QT','v') * 1000 + CONSOLIDATEDMAX(0, 'Y', 'QT', 'v');\n\
             ['v'] = N: IF(['QT','w'] > 1000000000, 1, CONTINUE);",
        )]);
        USERS.iter().for_each(|u| kit.sandbox(u, "Plan"));
    }
    for step in 0..steps {
        let what = format!("seed {seed}, step {step}");
        let of = chance.of(2);
        let (kit, model) = (&kits[of], kits[of].db.model());
        // A change, to a copy of what is known until it is committed.
        let mut next = states[of].clone();
        let mut ops = Vec::new();
        for _ in 0..1 + chance.of(3) {
            let (q, value) = (chance.of(4), (1 + chance.of(50)) as f64);
            match chance.of(6) {
                5 => {
                    next.rates[q] = value;
                    ops.push(write(&model, RATES, [LEAVES[q], "Rate"], value));
                }
                0 => {
                    next.z[q] = value;
                    ops.push(write(&model, "Z", [LEAVES[q], "v"], value));
                }
                1 => {
                    next.factor = chance.of(3) as f64;
                    let text = format!("['v'] = N: DB('Z', !Q, 'v') * {};", next.factor);
                    ops.push(rules("Y", if next.factor == 0.0 { "" } else { &text }));
                }
                2 => {
                    next.weights[q] = value;
                    ops.push(Op::UpdateEdge {
                        dimension: "Q".into(),
                        hierarchy: String::new(),
                        parent: "QT".into(),
                        child: LEAVES[q].into(),
                        weight: value,
                    });
                }
                3 if next.factor == 0.0 => {
                    next.y[q] = value;
                    ops.push(write(&model, "Y", [LEAVES[q], "v"], value));
                }
                _ => {
                    let u = chance.of(2);
                    next.sand[u][q] = Some(value);
                    ops.push(sandbox_write(&model, USERS[u], "Plan", "Z", [LEAVES[q], "v"], value));
                }
            }
        }
        // (A write of X, for which its rules are asked.)
        ops.push(write(&model, "X", [LEAVES[0], "v"], 1.0));
        match chance.of(4) {
            // Done.
            0 | 1 => {
                kit.run(ops);
                states[of] = next;
            }
            // Read in the transaction, and rolled back.
            2 => {
                let mut tx = kit.db.begin();
                tx.execute(ops).unwrap();
                check(kit, &tx.model(), &next, None, &mut chance, &format!("{what}, in the transaction"));
            }
            // Fails at its end.
            _ => {
                ops.push(Op::DeleteCube { name: "Nowhere".into() });
                assert!(kit.db.execute(ops).is_err());
            }
        }
        clean();
        for _ in 0..3 {
            let of = chance.of(2);
            let (kit, model) = (&kits[of], kits[of].db.model());
            match chance.of(3) {
                2 => check(kit, &model, &states[of], None, &mut chance, &what),
                u => check(kit, &seen_in(&model, USERS[u], "Plan"), &states[of], Some(u), &mut chance, &what),
            }
        }
        clean();
    }
}

#[test]
fn works_in_an_order_of_chance_on_one_thread_read_their_own() {
    for seed in [3, 17, 2024, 918_273] {
        run(seed, 250);
    }
}
