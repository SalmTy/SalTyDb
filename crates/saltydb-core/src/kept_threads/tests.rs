//! Each kind of kept thread, made to do one work after another: nothing of
//! the one before is there for the next, however that one ended, and a part
//! of a work has its own work's context and no neighbour's.

use super::*;
use crate::error::{Error, Result};
use crate::executor::ShardExecutor;
use crate::par::{scope_in, spawn, together_in, Pool};
use std::sync::mpsc::channel;
use std::sync::{Arc, Barrier};
use std::thread::ThreadId;
use std::time::Duration;

/// A thread-local (by the last word of its name) and how a work comes to
/// have something in it: `f` runs while it has.
pub(crate) type Row = (&'static str, fn(&mut dyn FnMut() -> Result<()>) -> Result<()>);

const ROWS: &[Row] = &[
    ("ACTOR", |f| crate::audit::act_for("rowan", Some("ash"), f)),
    ("CURRENT", |f| {
        let _token = crate::cancel::installed(Some(crate::cancel::Token::new()));
        let _unreached = crate::unreached::Unreached::default().installed();
        f()
    }),
    ("MOST", |f| crate::columns::at_most(3, f)),
    ("READ_AT", |f| {
        let _at = crate::cube::reading_at(vec![(1, 7, None)]);
        f()
    }),
    ("READ_PIN", |f| crate::ReadPin::default().run(f)),
    ("CURRENT_HOLDER", |f| {
        let holder = crate::Holder { tx: 9, ..Default::default() };
        let _for = crate::ScopedRef::set(&crate::database::CURRENT_HOLDER, holder);
        f()
    }),
    ("WRITTEN_AT", |f| crate::database::owners::noting_writes(f).0),
    // (On the piece the floor is the piece's: seen to be wrong only after.)
    ("STACK_FLOOR", |f| crate::on_new_stack(1 << 22, || crate::with_stack(f))),
    ("KEEP_NONE", |f| crate::slice::keeping_none(f)),
    #[cfg(debug_assertions)]
    ("READING", |f| {
        let lock = crate::striped::ReadMostly::new(1, true);
        let _read = lock.read();
        f()
    }),
    ("CHECK_NOW", |f| saltydb_store::store::checking_run_files(f)),
];

fn rows() -> impl Iterator<Item = &'static Row> {
    ROWS.iter().chain(crate::rules::left_tests::ROWS)
}

/// The kinds of kept threads of this crate, each with one thread.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Executor,
    Parts,
    Together,
}

const KINDS: [Kind; 3] = [Kind::Executor, Kind::Parts, Kind::Together];

struct Kept {
    kind: Kind,
    executor: Arc<ShardExecutor>,
    pool: &'static Pool,
}

impl Kept {
    fn new(kind: Kind) -> Kept {
        let node = crate::numa::topology().nodes[0].clone();
        Kept { kind, executor: ShardExecutor::pinned(0, node, 1), pool: Box::leak(Box::new(Pool::new(1))) }
    }

    /// Runs `job` on the kept thread, and says which that was.
    fn run<T: Send + 'static>(&self, job: impl FnOnce() -> T + Send + 'static) -> (ThreadId, std::thread::Result<T>) {
        // (A thread rests a moment after its part is answered.)
        while !self.pool.rests() {
            std::thread::yield_now();
        }
        let (tell, on) = channel();
        let job = move || {
            tell.send(std::thread::current().id()).unwrap();
            job()
        };
        let done = match self.kind {
            Kind::Executor => {
                let run = std::panic::AssertUnwindSafe(|| self.executor.run(job));
                std::panic::catch_unwind(run)
            }
            Kind::Parts => scope_in(self.pool, |s| spawn(s, job).join()),
            Kind::Together => {
                // (The caller's own part lasts until the kept thread has the
                // other.)
                let (begun, begins) = channel::<()>();
                let begins = std::sync::Mutex::new(begins);
                let job = Box::new(move || {
                    begun.send(()).unwrap();
                    job()
                });
                let work: Vec<Option<Box<dyn FnOnce() -> T + Send>>> = vec![None, Some(job)];
                let mut done = together_in(self.pool, usize::MAX, work, |part| match part {
                    None => {
                        begins.lock().unwrap().recv_timeout(Duration::from_secs(60)).expect("the kept thread begins");
                        None
                    }
                    Some(job) => Some(job()),
                });
                done.pop().unwrap().map(|r| r.expect("the job's own part"))
            }
        };
        let on = on.recv().unwrap();
        assert_ne!(on, std::thread::current().id(), "{:?}: the work ran on its caller's thread", self.kind);
        (on, done)
    }
}

/// How a work ends.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ending {
    Well,
    Error,
    Panic,
    Cancelled,
    TimedOut,
    Nested,
}

const ENDINGS: [Ending; 6] =
    [Ending::Well, Ending::Error, Ending::Panic, Ending::Cancelled, Ending::TimedOut, Ending::Nested];

impl Ending {
    fn now(self) -> Result<()> {
        match self {
            Ending::Well => Ok(()),
            Ending::Error => Err(Error::RuleApplies),
            Ending::Panic => {
                let _quiet = crate::test_panics::Quiet::begin();
                panic!("the work fails")
            }
            Ending::Cancelled => {
                let token = crate::cancel::Token::new();
                let _token = crate::cancel::installed(Some(token.clone()));
                token.cancel();
                crate::cancel::check()
            }
            Ending::TimedOut => {
                let _waiting = crate::cancel::waiting_for(|| "a lock that is held".into());
                let lock = parking_lot::Mutex::new(());
                let _held = lock.lock();
                let had = lock.try_lock_for(Duration::from_millis(2)).is_some();
                if had {
                    Ok(())
                } else {
                    Err(Error::LockTimeout("a lock that is held".into()))
                }
            }
            Ending::Nested => {
                // (Work of its own: parts, done together, and on an executor.)
                let user = crate::audit::acting();
                let inner = ShardExecutor::pinned(1, crate::numa::topology().nodes[0].clone(), 1);
                let there = crate::par::scope(|s| spawn(s, || inner.run(crate::audit::acting)).join().unwrap());
                assert_eq!(there, user);
                let both = crate::par::together(vec![1, 2], |_| crate::audit::acting());
                assert!(both.into_iter().all(|u| u.unwrap() == user));
                Ok(())
            }
        }
    }

    fn answered(self, done: &std::thread::Result<Result<()>>) -> bool {
        match self {
            Ending::Well | Ending::Nested => matches!(done, Ok(Ok(()))),
            Ending::Panic => done.is_err(),
            _ => matches!(done, Ok(Err(_))),
        }
    }
}

fn local(name: &str) -> impl Iterator<Item = &'static Local> + '_ {
    LOCALS.iter().chain(crate::rules::LOCALS).filter(move |l| l.name.rsplit(' ').next() == Some(name))
}

/// Every thread-local of the lists has a row here, and every row one there.
#[test]
fn every_local_has_a_row() {
    let named: std::collections::BTreeSet<&str> = rows().map(|r| r.0).collect();
    let listed: std::collections::BTreeSet<&str> =
        LOCALS.iter().chain(crate::rules::LOCALS).map(|l| l.name.rsplit(' ').next().unwrap()).collect();
    assert_eq!(named, listed);
}

/// A work that has something in the thread-local `name` ends in each way on
/// each kind of kept thread, and the next work, on the same thread, finds
/// every thread-local as on a new one.
fn left_by(name: &str) {
    let row = rows().find(|r| r.0 == name).expect("a row");
    for kind in KINDS {
        let kept = Kept::new(kind);
        let mut thread = None;
        for ending in ENDINGS {
            let with = row.1;
            let (first, done) = kept.run(move || {
                with(&mut || {
                    let there = local(row.0).any(|l| !(l.empty)());
                    assert!(there || row.0 == "STACK_FLOOR", "{}: the row leaves it empty", row.0);
                    ending.now()
                })
            });
            assert!(ending.answered(&done), "{name}, {kind:?}, {ending:?}");
            let (next, left) = kept.run(left_here);
            assert_eq!(left.unwrap(), Vec::<&str>::new(), "left by a work that ended {ending:?} on {kind:?}");
            assert_eq!(first, next, "{kind:?}: not the same thread");
            assert_eq!(*thread.get_or_insert(first), first, "{kind:?}: not the same thread");
        }
    }
}

macro_rules! left_by {
    ($($test:ident $name:literal;)*) => { $(#[test] fn $test() { left_by($name) })* };
}

left_by! {
    a_user_does_not_stay "ACTOR";
    a_token_and_where_errors_go_do_not_stay "CURRENT";
    a_bound_on_columns_does_not_stay "MOST";
    a_snapshot_does_not_stay "READ_AT";
    a_pin_does_not_stay "READ_PIN";
    a_holder_does_not_stay "CURRENT_HOLDER";
    a_note_of_writes_does_not_stay "WRITTEN_AT";
    the_floor_of_another_stack_does_not_stay "STACK_FLOOR";
    keeping_no_slices_does_not_stay "KEEP_NONE";
    checking_run_files_does_not_stay "CHECK_NOW";
    asking_for_aliases_does_not_stay "ASKED";
    splitting_totals_does_not_stay "SPLITTING";
    a_registered_computation_does_not_stay "IN_HAND";
    a_chain_of_cells_does_not_stay "CHAIN";
    the_depth_of_an_evaluation_does_not_stay "DEPTH";
    cells_being_evaluated_do_not_stay "ACTIVE";
    totals_being_worked_out_do_not_stay "ACTIVE_TOTALS";
    working_out_a_right_does_not_stay "FOR_A_RIGHT";
    doubts_that_are_followed_do_not_stay "FOLLOWED";
    totals_asked_about_do_not_stay "ASKING";
    the_cells_of_an_evaluation_do_not_stay "SCRATCH";
    what_an_evaluation_worked_out_does_not_stay "SCRATCH_USED";
    a_router_does_not_stay "ROUTER";
    where_work_stands_to_a_router_does_not_stay "HOP";
    a_look_at_where_cubes_are_does_not_stay "CHECKED_HERE";
    cells_of_other_nodes_do_not_stay "REMOTE_MEMO";
    noting_cells_of_other_nodes_does_not_stay "COLLECTING";
    a_set_being_brought_up_to_date_does_not_stay "DELTA";
    a_set_being_computed_does_not_stay "IN_PROGRESS";
    chosen_parts_do_not_stay "CHOICES";
    approximations_used_do_not_stay "FRAMES_USED";
    seeds_seen_do_not_stay "SEEN_SEEDS";
}

#[cfg(debug_assertions)]
#[test]
fn a_lock_being_read_does_not_stay() {
    left_by("READING")
}

/// What goes with a work to its parts, in two kinds that are told apart.
struct Context {
    name: &'static str,
    /// Runs `f` with the first or the second of them.
    with: fn(usize, &mut dyn FnMut()),
    /// Which is there (`None`: neither).
    seen: fn() -> Option<usize>,
}

static TOKENS: std::sync::LazyLock<[crate::cancel::Token; 2]> = std::sync::LazyLock::new(Default::default);
static NOTES: std::sync::LazyLock<[crate::unreached::Unreached; 2]> = std::sync::LazyLock::new(|| {
    [0, 1].map(|n| {
        let notes = crate::unreached::Unreached::default();
        let _installed = notes.installed();
        let _ = crate::unreached::noted::<()>(Err(Error::Remote(format!("work {n}"))));
        notes.clone()
    })
});
static PINS: std::sync::LazyLock<[crate::ReadPin; 2]> = std::sync::LazyLock::new(Default::default);
static ROUTERS: std::sync::LazyLock<[Arc<Shared>; 2]> =
    std::sync::LazyLock::new(|| [0, 1].map(|_| Arc::new_cyclic(|me| Shared(me.clone()))));

/// A router that goes along with work.
struct Shared(std::sync::Weak<Shared>);

impl crate::rules::CellRouter for Shared {
    fn read(&self, _: &crate::Model, _: &crate::Cube, _: &[crate::ElementId]) -> Result<crate::CellValue> {
        Ok(crate::CellValue::Number(0.0))
    }
    fn read_total(
        &self,
        _: &crate::Model,
        _: &crate::Cube,
        _: &[crate::ElementId],
        _: &crate::rules::Totals,
    ) -> Result<crate::CellValue> {
        Ok(crate::CellValue::Number(0.0))
    }
    fn local(&self, _: &crate::Cube) -> bool {
        true
    }
    fn shared(&self) -> Option<Arc<dyn crate::rules::CellRouter + Send + Sync>> {
        self.0.upgrade().map(|me| me as Arc<dyn crate::rules::CellRouter + Send + Sync>)
    }
}

const CONTEXTS: &[Context] = &[
    Context {
        name: "user",
        // (The first with somebody who acts as the user: with that user alone.)
        with: |n, f| crate::audit::act_for(["rowan", "sorrel"][n], [Some("ash"), None][n], f),
        seen: || {
            let actor = crate::audit::carried()?;
            let first = actor.user == "rowan";
            assert_eq!(actor.by.as_deref(), first.then_some("ash"), "who acts, of {}'s work", actor.user);
            Some(usize::from(!first))
        },
    },
    Context {
        name: "token",
        with: |n, f| {
            let _token = crate::cancel::installed(Some(TOKENS[n].clone()));
            f()
        },
        seen: || crate::cancel::current().map(|t| usize::from(t.id() != TOKENS[0].id())),
    },
    Context {
        name: "snapshot",
        with: |n, f| {
            let _at = crate::cube::reading_at(vec![(n + 1, 7, None)]);
            f()
        },
        seen: || {
            let at = crate::cube::snapshot_entries();
            assert!(at.len() < 2, "one work's snapshots and another's: {}", at.len());
            at.first().map(|(cube, _, _)| cube - 1)
        },
    },
    Context {
        name: "pin",
        with: |n, f| PINS[n].run(f),
        seen: || crate::ReadPin::current().map(|p| usize::from(!p.is(&PINS[0]))),
    },
    Context {
        name: "notes of errors",
        with: |n, f| {
            let _notes = NOTES[n].installed();
            f()
        },
        seen: || {
            let told = crate::unreached::current()?.told().expect("noted before");
            Some(usize::from(!told.contains("work 0")))
        },
    },
    Context {
        name: "router",
        with: |n, f| crate::rules::with_router(&*ROUTERS[n], f),
        seen: || {
            let here = crate::rules::router_to_carry()?;
            Some(usize::from(Arc::as_ptr(&here).cast::<()>() != Arc::as_ptr(&ROUTERS[0]).cast()))
        },
    },
    Context {
        name: "work others wait for",
        with: |n, f| {
            let _in_hand = crate::rules::InHand::of_kind(n).installed();
            f()
        },
        seen: || crate::rules::InHand::here().kind(),
    },
];

fn seen_here() -> Vec<Option<usize>> {
    CONTEXTS.iter().map(|c| (c.seen)()).collect()
}

/// Work after work on one kept thread, each with the context `name` of one
/// kind, the other, or none, and each ending in another way: its part sees
/// its own, and of the other contexts nothing.
fn carried(kind: Kind, name: &str) {
    let at = CONTEXTS.iter().position(|c| c.name == name).expect("a context");
    let kept = Kept::new(kind);
    let mut thread = None;
    let mut check = |which: Option<usize>, ending: Ending| {
        let (on, seen) = {
            let (tell, told) = channel();
            let part = move || {
                tell.send(seen_here()).unwrap();
                ending.now()
            };
            let (on, done) = kept.run(part);
            assert!(ending.answered(&done), "{kind:?} {name} {ending:?}");
            (on, told.recv().unwrap())
        };
        let mut want = vec![None; CONTEXTS.len()];
        want[at] = which;
        assert_eq!(seen, want, "{kind:?}: a part of work {which:?} with a {name}, to end {ending:?}");
        assert_eq!(*thread.get_or_insert(on), on, "{kind:?}: not the same thread");
        assert_eq!(seen_here(), want, "{kind:?}: the caller's own after its part ended {ending:?}");
    };
    for ending in ENDINGS {
        (CONTEXTS[at].with)(0, &mut || check(Some(0), ending));
        check(None, ending);
        (CONTEXTS[at].with)(1, &mut || check(Some(1), ending));
        (CONTEXTS[at].with)(0, &mut || check(Some(0), Ending::Well));
    }
}

macro_rules! carried {
    ($($test:ident $kind:ident $name:literal;)*) => { $(#[test] fn $test() { carried(Kind::$kind, $name) })* };
}

carried! {
    an_executors_work_has_its_own_user Executor "user";
    an_executors_work_has_its_own_token Executor "token";
    an_executors_work_has_its_own_snapshot Executor "snapshot";
    an_executors_work_has_its_own_pin Executor "pin";
    an_executors_work_has_its_own_notes_of_errors Executor "notes of errors";
    an_executors_work_has_its_own_router Executor "router";
    an_executors_work_has_its_own_waits Executor "work others wait for";
    a_part_has_its_own_user Parts "user";
    a_part_has_its_own_token Parts "token";
    a_part_has_its_own_snapshot Parts "snapshot";
    a_part_has_its_own_pin Parts "pin";
    a_part_has_its_own_notes_of_errors Parts "notes of errors";
    a_part_has_its_own_router Parts "router";
    a_part_has_its_own_waits Parts "work others wait for";
    work_done_together_has_its_own_user Together "user";
    work_done_together_has_its_own_token Together "token";
    work_done_together_has_its_own_snapshot Together "snapshot";
    work_done_together_has_its_own_pin Together "pin";
    work_done_together_has_its_own_notes_of_errors Together "notes of errors";
    work_done_together_has_its_own_router Together "router";
    work_done_together_has_its_own_waits Together "work others wait for";
}

/// The parts of the work on aliases look names up as that work does, and no
/// part of another work does so.
#[test]
fn the_parts_of_work_on_aliases_are_parts_of_it() {
    use crate::rules::{as_working_out_aliases, working_out_aliases};
    for kind in [Kind::Executor, Kind::Parts, Kind::Together] {
        let kept = Kept::new(kind);
        for (is, ending) in [true, false, true, false].into_iter().flat_map(|is| ENDINGS.map(|e| (is, e))) {
            let (tell, told) = channel();
            let (_, done) = as_working_out_aliases(is, || {
                kept.run(move || {
                    tell.send(working_out_aliases()).unwrap();
                    ending.now()
                })
            });
            assert!(ending.answered(&done), "{kind:?} {ending:?}");
            assert_eq!((told.recv().unwrap(), working_out_aliases()), (is, false), "{kind:?} {ending:?}");
        }
    }
}

/// Everything a work has, taken to a thread that is in the middle of another
/// work: there it has its own, also where it has none of something the other
/// has, and the other has its own again after it.
#[test]
fn a_work_within_another_has_nothing_of_it() {
    for outer in 0..CONTEXTS.len() {
        for inner in 0..CONTEXTS.len() {
            let mut carried = None;
            std::thread::scope(|s| {
                let capture = || {
                    let mut carried = None;
                    (CONTEXTS[inner].with)(1, &mut || carried = Some(crate::context::Carried::capture()));
                    carried
                };
                carried = s.spawn(capture).join().unwrap();
            });
            (CONTEXTS[outer].with)(0, &mut || {
                let before = seen_here();
                let mut want = vec![None; CONTEXTS.len()];
                want[inner] = Some(1);
                let there = carried.take().unwrap().run(seen_here);
                assert_eq!(there, want, "a {} within a {}", CONTEXTS[inner].name, CONTEXTS[outer].name);
                assert_eq!(seen_here(), before);
            });
        }
    }
}

/// Requests of two users at once, their parts taking turns on the same few
/// threads: each part has its own request's contexts, all of them.
fn interleaved(kind: Kind) {
    let node = crate::numa::topology().nodes[0].clone();
    let executor = ShardExecutor::pinned(0, node, 2);
    let pool: &'static Pool = Box::leak(Box::new(Pool::new(2)));
    let start = Barrier::new(4);
    let parts = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for request in 0..4 {
            let (start, executor, parts) = (&start, &executor, &parts);
            s.spawn(move || {
                let which = request % 2;
                fn all(which: usize, from: usize, f: &mut dyn FnMut()) {
                    match CONTEXTS.get(from) {
                        Some(c) => (c.with)(which, &mut || all(which, from + 1, f)),
                        None => f(),
                    }
                }
                let look = move |round: usize| {
                    let before = seen_here();
                    if round.is_multiple_of(3) {
                        std::thread::sleep(Duration::from_micros(200));
                    }
                    std::thread::yield_now();
                    assert_eq!(before, seen_here());
                    before
                };
                all(which, 0, &mut || {
                    start.wait();
                    for round in 0..60 {
                        let seen: Vec<Vec<Option<usize>>> = match kind {
                            Kind::Executor => vec![executor.run(move || look(round))],
                            Kind::Parts => scope_in(pool, |s| {
                                let parts: Vec<_> = (0..3).map(|_| spawn(s, move || look(round))).collect();
                                parts.into_iter().map(|p| p.join().unwrap()).collect()
                            }),
                            Kind::Together => together_in(pool, usize::MAX, vec![(); 3], |()| look(round))
                                .into_iter()
                                .map(|r| r.unwrap())
                                .collect(),
                        };
                        for seen in seen {
                            assert_eq!(seen, vec![Some(which); CONTEXTS.len()], "{kind:?}: a neighbour's");
                            parts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                });
            });
        }
    });
    assert!(parts.into_inner() >= 240);
}

#[test]
fn requests_at_once_on_an_executor_have_their_own() {
    interleaved(Kind::Executor)
}

#[test]
fn requests_at_once_have_their_own_in_their_parts() {
    interleaved(Kind::Parts)
}

#[test]
fn requests_at_once_have_their_own_in_work_done_together() {
    interleaved(Kind::Together)
}

/// A router that stays on its thread is not there for a part, which knows
/// that it was not asked; the next part, of a work without one, knows nothing
/// of it.
#[test]
fn a_part_without_its_works_router_reads_blind_and_the_next_does_not() {
    struct Stays;
    impl crate::rules::CellRouter for Stays {
        fn read(&self, _: &crate::Model, _: &crate::Cube, _: &[crate::ElementId]) -> Result<crate::CellValue> {
            Ok(crate::CellValue::Number(0.0))
        }
        fn read_total(
            &self,
            _: &crate::Model,
            _: &crate::Cube,
            _: &[crate::ElementId],
            _: &crate::rules::Totals,
        ) -> Result<crate::CellValue> {
            Ok(crate::CellValue::Number(0.0))
        }
        fn local(&self, _: &crate::Cube) -> bool {
            true
        }
    }
    for kind in KINDS {
        let kept = Kept::new(kind);
        let (a, hop) = crate::rules::with_router(&Stays, || kept.run(crate::rules::hop_from_here));
        assert_eq!(hop.unwrap(), crate::rules::Hop::Unchecked, "{kind:?}");
        let (b, hop) = kept.run(crate::rules::hop_from_here);
        assert_eq!((hop.unwrap(), a), (crate::rules::Hop::Here, b), "{kind:?}");
    }
}

/// A request cancelled while its part runs ends that part, and not the next
/// request's on the same thread.
#[test]
fn a_cancelled_requests_token_is_not_the_next_ones() {
    for kind in KINDS {
        let kept = Kept::new(kind);
        let token = crate::cancel::Token::new();
        let (a, first) = {
            let _token = crate::cancel::installed(Some(token.clone()));
            kept.run(move || {
                token.cancel();
                crate::cancel::check().is_err()
            })
        };
        let _token = crate::cancel::installed(Some(crate::cancel::Token::new()));
        let (b, next) = kept.run(|| crate::cancel::check().is_err());
        assert_eq!((first.unwrap(), next.unwrap(), a), (true, false, b), "{kind:?}");
    }
}

/// What a work waits for is told by its own token alone.
#[test]
fn a_wait_is_told_by_the_token_of_the_work_that_waits() {
    for kind in KINDS {
        let kept = Kept::new(kind);
        let tokens = [(); 2].map(|()| crate::cancel::Token::new());
        for (n, mine) in tokens.iter().enumerate() {
            let (waits, other) = (mine.clone(), tokens[1 - n].clone());
            let _token = crate::cancel::installed(Some(mine.clone()));
            let (_, told) = kept.run(move || {
                let _waiting = crate::cancel::waiting_for(|| format!("lock {n}"));
                (waits.waiting().map(|w| w.0), other.waiting().map(|w| w.0))
            });
            assert_eq!(told.unwrap(), (Some(format!("lock {n}")), None), "{kind:?}");
            assert!(mine.waiting().is_none_or(|w| w.0.starts_with("a worker")), "{kind:?}");
        }
    }
}

/// Waits of two parts that cross are each told while they last, and neither
/// after it is over. (The one that ended last put back the other's.)
#[test]
fn waits_of_parts_that_cross_are_over_when_they_end() {
    let token = crate::cancel::Token::new();
    let _token = crate::cancel::installed(Some(token.clone()));
    let told = || token.waiting().map(|w| w.0);
    let first = crate::cancel::waiting_for(|| "first".into());
    let second = crate::cancel::waiting_for(|| "second".into());
    assert_eq!(told().as_deref(), Some("second"));
    drop(first);
    assert_eq!(told().as_deref(), Some("second"));
    drop(second);
    assert_eq!(told(), None);
}

/// The errors of the cluster one work's parts met are in its own notes.
#[test]
fn errors_are_noted_for_the_work_that_met_them() {
    for kind in KINDS {
        let kept = Kept::new(kind);
        let notes = [(); 3].map(|()| crate::unreached::Unreached::default());
        for (n, mine) in notes.iter().enumerate() {
            let _installed = mine.installed();
            let met = move || drop(crate::unreached::noted::<()>(Err(Error::Remote(format!("node {n}")))));
            kept.run(move || {
                if n != 1 {
                    met()
                }
            })
            .1
            .unwrap();
        }
        // (And nobody's, where nobody asked.)
        kept.run(|| drop(crate::unreached::noted::<()>(Err(Error::Remote("later".into()))))).1.unwrap();
        let told = notes.map(|n| n.told());
        assert!(told[0].as_deref().is_some_and(|t| t.contains("node 0")), "{kind:?}: {told:?}");
        assert_eq!(told[1], None, "{kind:?}");
        assert!(told[2].as_deref().is_some_and(|t| t.contains("node 2")), "{kind:?}: {told:?}");
    }
}

/// A work that left something stops the program at the end of it, naming
/// what (seen from a program of its own).
#[cfg(debug_assertions)]
#[test]
fn a_thread_handed_back_with_something_left_stops_the_program() {
    const CHILD: &str = "SALTYDB_TEST_LEFT_CHILD";
    const POOLS: [Kind; 3] = KINDS;
    if let Some(which) = std::env::var_os(CHILD).and_then(|v| v.to_str()?.parse::<usize>().ok()) {
        let kept = Kept::new(POOLS[which]);
        let _ = kept.run(|| crate::slice::KEEP_NONE.set(true));
        // (Not reached but where nothing looks: the next work would have it.)
        std::thread::sleep(Duration::from_secs(5));
        return;
    }
    for which in 0..POOLS.len() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "kept_threads::tests::a_thread_handed_back_with_something_left_stops_the_program",
                "--nocapture",
            ])
            .env(CHILD, which.to_string())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && said.contains("slice.rs KEEP_NONE"), "{:?}: {said}", POOLS[which]);
    }
}
