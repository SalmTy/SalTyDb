//! A work that ends amid the evaluation of rules, at each place where it may:
//! by a panic, an error or a cancellation. The next work on the thread reads
//! what it should.

use crate::kit::{clean, open, rules, Kit};
use saltydb_core::cancel::Token;
use saltydb_core::places::Places;
use saltydb_core::rules::{self, CellRouter, Totals};
use saltydb_core::{CellValue, Cube, ElementId, Error, Model, Result};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    Panic,
    Error,
    Cancel,
}

/// A router for which one cube is another node's, and which fails at the
/// `at`th thing asked of it.
pub struct Elsewhere {
    cube: &'static str,
    reads: AtomicUsize,
    calls: AtomicUsize,
    fault: Option<(usize, Fault, Token)>,
    /// What every cell of the cube holds there, where not what it holds here.
    holds: Option<AtomicUsize>,
}

impl Elsewhere {
    pub fn of(cube: &'static str) -> Elsewhere {
        Elsewhere { cube, reads: AtomicUsize::new(0), calls: AtomicUsize::new(0), fault: None, holds: None }
    }

    /// A cube whose cells all hold `value` at the other node.
    pub fn holding(cube: &'static str, value: usize) -> Elsewhere {
        Elsewhere { holds: Some(AtomicUsize::new(value)), ..Elsewhere::of(cube) }
    }

    pub fn now_holding(&self, value: usize) {
        self.holds.as_ref().unwrap().store(value, SeqCst);
    }

    fn cell(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> Result<CellValue> {
        match self.holds.as_ref().filter(|_| cube.name() == self.cube) {
            Some(value) => Ok(CellValue::Number(value.load(SeqCst) as f64)),
            None => model.read_cell(cube, coords),
        }
    }

    pub fn asked(&self) -> usize {
        self.reads.load(SeqCst)
    }

    fn call(&self) -> Result<()> {
        let n = self.calls.fetch_add(1, SeqCst);
        match &self.fault {
            Some((at, Fault::Panic, _)) if *at == n => panic!("on purpose, at {n}"),
            Some((at, Fault::Error, _)) if *at == n => Err(Error::Remote("on purpose".into())),
            Some((at, Fault::Cancel, token)) if *at == n => {
                token.cancel();
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

impl CellRouter for Elsewhere {
    fn read(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> Result<CellValue> {
        self.call()?;
        if cube.name() == self.cube {
            self.reads.fetch_add(1, SeqCst);
        }
        self.cell(model, cube, coords)
    }

    fn read_many(&self, model: &Model, cube: &Cube, coords: Places) -> Result<Vec<CellValue>> {
        self.call()?;
        coords.rows().map(|c| self.cell(model, cube, c)).collect()
    }

    fn read_total(&self, model: &Model, cube: &Cube, at: &[ElementId], totals: &Totals) -> Result<CellValue> {
        self.call()?;
        rules::read_total(model, cube, at, totals)
    }

    fn local(&self, cube: &Cube) -> bool {
        let _ = self.call();
        cube.name() != self.cube
    }
}

const LEAVES: [&str; 12] = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"];

/// X rolls forward over Y and Z; `v` of X reads itself through `w`.
fn ledger(name: &str) -> Kit {
    let kit = open(name, &LEAVES, &["X", "Y", "Z"]);
    kit.run(vec![
        rules(
            "X",
            "['v'] = N: IF(DIMIX('Q', !Q) <= 2, 0, DB('X', DIMNM('Q', DIMIX('Q', !Q) - 1), 'v')) + DB('Y', !Q, 'v');\n\
             ['w'] = N: IF(['v'] > 5, DB('Z', !Q, 'v') * ['v'], 0) + DB('Y','QT','v');",
        ),
        rules("Z", "['v'] = N: DB('Y', !Q, 'v') * 2;"),
    ]);
    for (i, leaf) in LEAVES.iter().enumerate() {
        kit.put("Y", [leaf, "v"], (i + 1) as f64);
    }
    kit
}

/// The totals and leaves of X, together, as a query reads them.
fn grid(kit: &Kit) -> Result<Vec<CellValue>> {
    let model = kit.db.model();
    let cube = model.cube("X")?;
    let mut cells = Vec::new();
    for m in ["w", "v"] {
        for q in ["QT"].iter().chain(&LEAVES) {
            cells.push(model.resolve(cube, &[(*q).into(), m.into()])?);
        }
    }
    let refs: Vec<&[ElementId]> = cells.iter().map(Vec::as_slice).collect();
    let cubes: Vec<_> = model.cubes().cloned().collect();
    let _snapshot = saltydb_core::cube::Snapshot::take(&cubes);
    let _evaluation = rules::evaluation();
    model.read_many(cube, &refs)
}

fn faulted(fault: Fault, elsewhere: &'static str) {
    // (A panic is told on the test's output, which shows it only if it fails.)
    let kit = ledger("Faults");
    let want = std::thread::scope(|s| s.spawn(|| grid(&kit).unwrap()).join().unwrap());
    let run = |router: &Elsewhere, token: Token| {
        let _token = saltydb_core::cancel::installed(Some(token));
        rules::with_router(router, || rules::with_remote_memo(|| grid(&kit)))
    };
    let whole = Elsewhere::of(elsewhere);
    assert!(want.iter().all(|v| matches!(v, CellValue::Number(n) if *n > 0.0)), "{want:?}");
    assert_eq!(run(&whole, Token::new()).unwrap(), want);
    let calls = whole.calls.load(SeqCst);
    assert!(calls > 20, "asked {calls} times only");
    let mut ended = 0;
    // (Every place at first, then some of the rest.)
    let mut at = 0;
    while at < calls {
        // (Something is worked out anew each time.)
        kit.put("Y", ["a", "v"], 1.0);
        let token = Token::new();
        let router = Elsewhere { fault: Some((at, fault, token.clone())), ..Elsewhere::of(elsewhere) };
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&router, token)));
        ended += usize::from(!matches!(done, Ok(Ok(_))));
        clean();
        assert_eq!(grid(&kit).unwrap(), want, "after a {fault:?} at {at}, on this node alone");
        assert_eq!(run(&Elsewhere::of(elsewhere), Token::new()).unwrap(), want, "after a {fault:?} at {at}");
        clean();
        at += if at < 40 { 1 } else { 1 + calls / 60 };
    }
    assert!(ended > 0, "no {fault:?} ended a read");
}

#[test]
fn a_panic_amid_rules_that_read_another_node_leaves_nothing() {
    faulted(Fault::Panic, "Y");
}

#[test]
fn a_panic_amid_rules_that_read_rules_of_another_node_leaves_nothing() {
    faulted(Fault::Panic, "Z");
}

#[test]
fn a_panic_amid_rules_read_on_this_node_leaves_nothing() {
    faulted(Fault::Panic, "Nowhere");
}

#[test]
fn an_error_amid_rules_leaves_nothing() {
    faulted(Fault::Error, "Y");
}

#[test]
fn a_cancellation_amid_rules_leaves_nothing() {
    faulted(Fault::Cancel, "Y");
}
