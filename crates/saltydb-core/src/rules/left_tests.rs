//! How an evaluation comes to have something in each of its thread-locals:
//! rows for the tests of `kept_threads`.

use super::*;
use crate::kept_threads::tests::Row;

/// A router of nothing.
struct Nobody;

impl CellRouter for Nobody {
    fn read(&self, _: &Model, _: &Cube, _: &[ElementId]) -> Result<CellValue> {
        Ok(CellValue::Number(0.0))
    }
    fn read_total(&self, _: &Model, _: &Cube, _: &[ElementId], _: &Totals) -> Result<CellValue> {
        Ok(CellValue::Number(0.0))
    }
    fn local(&self, _: &Cube) -> bool {
        true
    }
}

fn frame(cube: usize) -> sparsity::Frame {
    sparsity::Frame {
        key: (cube, 1, false),
        parts: Vec::new(),
        single: Vec::new(),
        approx: None,
        reentered: false,
        round: 1,
    }
}

pub(crate) const ROWS: &[Row] = &[
    ("ASKED", |f| {
        let _asked = crate::Scoped::set(&ASKED, true);
        f()
    }),
    ("SPLITTING", |f| crate::scoped(&SPLITTING, true, f)),
    ("IN_HAND", |f| {
        let (flight, waited) = consolidate::Flight::join((usize::MAX, 1, 2, thread_number()))?;
        assert!(flight.is_some() && !waited);
        f()
    }),
    ("CHAIN", |f| {
        CHAIN.with_borrow_mut(|c| c.push(("Berths".into(), vec![1])));
        let _guard = eval::ChainGuard;
        f()
    }),
    ("DEPTH", |f| {
        let _evaluation = evaluation();
        f()
    }),
    ("ACTIVE_TOTALS", |f| {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::Database::open(crate::DatabaseConfig::in_dir("Totals", dir.path())).unwrap();
        let mut ops: Vec<crate::Op> = ["D", "M"].map(|d| crate::Op::CreateDimension { name: d.into() }).into();
        ops.push(crate::Op::CreateCube { name: "A".into(), dimensions: vec!["D".into(), "M".into()] });
        db.execute(ops).unwrap();
        let _total = eval::ActiveTotal::enter(db.model().cube("A").unwrap(), &[0, 0], &[None, None]).unwrap();
        f()
    }),
    ("FOR_A_RIGHT", |f| for_a_right(f)),
    ("FOLLOWED", |f| crate::scoped_ref(&undefined::FOLLOWED, Some(Arc::default()), f)),
    ("ASKING", |f| undefined::asking(f)),
    ("ACTIVE", |f| {
        let cell = (7, Box::from([1, 2]));
        ACTIVE.with_borrow_mut(|a| a.insert(cell.clone()));
        let _guard = eval::ActiveGuard(cell);
        f()
    }),
    ("SCRATCH", |f| {
        let _evaluation = evaluation();
        scratch_mut(|s| s.keep_cell(7, &[1, 2], 3.0, true, Rests::OnValues));
        f()
    }),
    ("SCRATCH_USED", |f| {
        let _evaluation = evaluation();
        scratch_mut(|s| s.snapshot_keys.push((1, 2, None)));
        f()
    }),
    ("ROUTER", |f| with_router(&Nobody, f)),
    ("HOP", |f| hopped(Hop::Unchecked, f)),
    ("CHECKED_HERE", |f| {
        with_router(&Nobody, || {
            CHECKED_HERE.set(true);
            f()
        })
    }),
    ("REMOTE_MEMO", |f| with_remote_memo(f)),
    ("COLLECTING", |f| {
        with_remote_memo(|| {
            // (The pass that notes what is wanted, and the one after it.)
            let said = std::cell::RefCell::new(None);
            remote::collecting_pass(|| *said.borrow_mut() = Some(f()));
            said.into_inner().expect("the pass ran")
        })
    }),
    ("DELTA", |f| sparsity::in_delta(FxHashMap::default(), false, &Upkeep::default().set_budget(0), f).0),
    ("IN_PROGRESS", |f| {
        let round = sparsity::Round::begin(frame(7));
        f()?;
        round.end();
        Ok(())
    }),
    ("CHOICES", |f| {
        let round = sparsity::Round::begin(frame(7));
        sparsity::CHOICES.with_borrow_mut(|c| c.insert((1, 2), 3));
        f()?;
        round.end();
        Ok(())
    }),
    ("FRAMES_USED", |f| {
        let round = sparsity::Round::begin(frame(7));
        sparsity::FRAMES_USED.with_borrow_mut(|u| u.push((7, 1, false)));
        f()?;
        sparsity::FRAMES_USED.with_borrow_mut(|u| u.truncate(round.mark));
        round.end();
        Ok(())
    }),
    ("SEEN_SEEDS", |f| {
        let _guard = sparsity::SeenSeedsGuard((7, 1, false));
        let empty = keyset::KeySet::empty(2);
        sparsity::SEEN_SEEDS.with_borrow_mut(|s| s.insert(((7, 1, false), 1, 2), empty));
        f()
    }),
];

/// (A flight's key is the process's: another one for each test.)
fn thread_number() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
