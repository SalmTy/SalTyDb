//! Which thread-locals there are, and that a request leaves none of its own on
//! the thread it was served on.

use super::*;
use crate::thread_pool::Threads;
use saltydb_core::kept_threads::{left_here, lists};
use saltydb_core::security::Principal;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::Duration;

/// The thread-locals that may stay on a thread from one work to the next, and
/// why nothing of the one is told to the other by it.
const MAY_STAY: &[(&str, &str)] = &[
    ("saltydb-core/src/checkpoint.rs AT_STEP", "a hook of the tests"),
    ("saltydb-core/src/cube.rs STORED_NOW_READS", "a count for the tests"),
    ("saltydb-core/src/cube.rs INNER_READS_NS", "a time, taken off what a cube's caches are said to have cost"),
    ("saltydb-core/src/database/apply.rs BEFORE_PUBLISH", "a hook of the tests"),
    ("saltydb-core/src/database/entering.rs GONE_THROUGH", "a count for the tests"),
    ("saltydb-core/src/database/moves.rs MOVING", "a hook of the tests"),
    ("saltydb-core/src/database/moves.rs PAGE", "a setting of the tests"),
    ("saltydb-core/src/database/transaction.rs PUBLISH_RESOLVED", "a hook of the tests"),
    ("saltydb-core/src/database/transaction.rs BEFORE_GATE", "a hook of the tests"),
    ("saltydb-core/src/database/transaction.rs SPILLED", "a hook of the tests"),
    ("saltydb-core/src/database/transaction.rs PUBLISHES_KEPT", "a count for the tests"),
    ("saltydb-core/src/database/transaction.rs PUBLISHES_WORKED_OUT", "a count for the tests"),
    ("saltydb-core/src/database/transaction.rs STAGED_UNDER_GATE", "a count for the tests"),
    ("saltydb-core/src/database/transaction.rs ADDRESSES_NAMED", "a count for the tests"),
    ("saltydb-core/src/database/transaction.rs FOR_CLUSTER_FAILS", "a setting of the tests"),
    ("saltydb-core/src/database/twophase.rs BEFORE_PREPARE", "a hook of the tests"),
    ("saltydb-core/src/database/twophase.rs READ_BACKS", "a count for the tests"),
    ("saltydb-core/src/executor.rs CURRENT_EXECUTOR", "the executor a worker is of, for as long as it lives"),
    ("saltydb-core/src/mdx/eval/display.rs NESTED_RUNS", "a count for the tests"),
    ("saltydb-core/src/mdx/eval/grid.rs CALC_CACHE_TAKEN", "a count for the tests"),
    ("saltydb-core/src/mdx/eval/grid.rs CALC_CACHE_OFF", "a setting of the tests"),
    ("saltydb-core/src/mdx/eval/grid.rs CALC_GRIDS", "a count for the tests"),
    ("saltydb-core/src/mdx/eval/grid.rs CALC_GRID_THREADS", "a setting of the tests"),
    ("saltydb-core/src/mdx/eval/hiding.rs WORKED_OUT", "a count for the tests, asked for as a difference"),
    ("saltydb-core/src/mdx/eval/hiding.rs ASKED_HIDING", "a count for the tests, asked for as a difference"),
    ("saltydb-core/src/mdx/eval/mod.rs NAMED_SETS_MADE", "a count for the tests, asked for as a difference"),
    ("saltydb-core/src/mdx/eval/mod.rs INLINE_SETS_KEPT", "a count for the tests, asked for as a difference"),
    ("saltydb-core/src/model.rs DIMS", "by the cube's own number, each looked at against the model asked of"),
    ("saltydb-core/src/model.rs KEPT_FOR", "the generation DIMS was filled at: another empties it"),
    ("saltydb-core/src/name.rs KEYS_MADE", "a count for the tests, asked for as a difference"),
    ("saltydb-core/src/name.rs LAST", "a name and its place in the process's table of names, never another's"),
    ("saltydb-core/src/places.rs ONES_MADE", "a count for the tests"),
    ("saltydb-core/src/rules/deps.rs REACH", "by which rules and which cubes the model has, and the rules asked about"),
    ("saltydb-core/src/rules/deps.rs STRUCTURES", "by the model's generation, the cube's own number and its rules'"),
    ("saltydb-core/src/rules/deps.rs ANY_CLOCK", "by which rules the model has"),
    (
        "saltydb-core/src/rules/eval.rs SNAPSHOT_READS",
        "by the cube's own number, its data, its dimensions and what its rules read; cells are the same for everyone",
    ),
    (
        "saltydb-core/src/rules/eval.rs FIGURE_BEFORE",
        "by the cube's own number, its data, its dimensions and what its rules read; cells are the same for everyone",
    ),
    ("saltydb-core/src/rules/mod.rs STATS", "counts for the tests and the trace"),
    ("saltydb-core/src/rules/mod.rs READS", "a count, asked for as a difference"),
    ("saltydb-core/src/sandbox/changes.rs WALKS", "a count for the tests"),
    ("saltydb-core/src/sandbox/changes.rs AFTER_OTHERS", "a hook of the tests"),
    ("saltydb-core/src/rules/mod.rs UNDEFINED", "a count, asked for as a difference"),
    ("saltydb-core/src/rules/mod.rs UNTOLD", "a count, asked for as a difference"),
    ("saltydb-core/src/security/by_group.rs AFTER_A_PASS", "a hook of the tests"),
    ("saltydb-core/src/security.rs HERE", "nothing: its address tells threads apart"),
    ("saltydb-core/src/striped.rs READ_STRIPE", "which stripe of the locks the thread reads by"),
    ("saltydb-core/src/test_alloc.rs ON", "a count for the tests"),
    ("saltydb-core/src/test_alloc.rs HELD", "a count for the tests"),
    ("saltydb-core/src/test_alloc.rs PEAK", "a count for the tests"),
    ("saltydb-core/src/test_panics.rs QUIET", "a setting of the tests"),
    ("saltydb-server/src/auth.rs CHECKS_SPENT", "a count for the tests"),
    ("saltydb-server/src/auth.rs MEMBERSHIPS_READ", "a count for the tests, asked for as a difference"),
    ("saltydb-server/src/batch.rs SLOW_READS", "a count for the tests"),
    ("saltydb-server/src/drill.rs READABLE_ASKED", "a count for the tests"),
    ("saltydb-server/src/peer_wire.rs SYNCED", "a count for the tests"),
    ("saltydb-server/src/raft/kept_tests.rs AS_SNAPSHOT_IS_READ", "a hook of the tests"),
    ("saltydb-server/src/raft/staged_tests.rs STOPS_AFTER_APPLYING", "a setting of the tests"),
    ("saltydb-server/src/raft/staged_tests.rs STOPS_BEFORE_APPLYING", "a setting of the tests"),
    ("saltydb-server/src/raft/staged_tests.rs DONE_KEPT", "a setting of the tests"),
    ("saltydb-server/src/rest/mod.rs BUF", "room, emptied before each use"),
    ("saltydb-ti/src/run/cut_off_tests.rs TOLD", "a count for the tests"),
    ("saltydb-ti/src/run/extensions.rs IN_A_LOT", "a hook of the tests"),
];

/// The names of the thread-locals a source declares.
fn declared(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("thread_local!") {
        rest = &rest[at + "thread_local!".len()..];
        // (In a comment or a string: no block follows.)
        let Some(open) = rest.find(['{', '(']).filter(|open| rest[..*open].trim().is_empty()) else { continue };
        let (mut depth, mut end) = (0, rest.len());
        for (i, c) in rest[open..].char_indices() {
            match c {
                '{' | '(' | '[' => depth += 1,
                '}' | ')' | ']' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                end = open + i;
                break;
            }
        }
        // (A static inside another's first value is no thread-local.)
        let mut depth = 0;
        for line in rest[open + 1..end].lines() {
            let line = line.trim();
            if line.starts_with("//") {
                continue;
            }
            let said = line.split_whitespace().collect::<Vec<_>>();
            if let Some(name) = said.iter().position(|w| *w == "static").and_then(|i| said.get(i + 1)) {
                if depth == 0 {
                    names.push(name.trim_end_matches(':').to_string());
                }
            }
            depth += line.matches(['{', '(', '[']).count() as i32 - line.matches(['}', ')', ']']).count() as i32;
        }
        rest = &rest[end..];
    }
    names
}

fn sources(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

/// A new thread-local is a work's own, and stands in a list that is looked
/// through as a kept thread is handed back, or it may stay, and says above
/// why. One that is gone is in neither.
#[test]
fn every_thread_local_is_listed_or_may_stay_for_a_reason() {
    look_after_requests();
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(crates).unwrap() {
        let src = entry.unwrap().path().join("src");
        if src.is_dir() {
            sources(&src, &mut files);
        }
    }
    let me = std::path::Path::new("saltydb-server").join("src").join("kept_threads").join("tests.rs");
    let mut there = BTreeSet::new();
    for file in files.iter().filter(|f| !f.ends_with(&me)) {
        let from = file.strip_prefix(crates).unwrap().to_string_lossy().replace('\\', "/");
        for name in declared(&std::fs::read_to_string(file).unwrap()) {
            assert!(there.insert(format!("{from} {name}")), "{from} {name}: declared twice");
        }
    }
    assert!(there.len() > 80, "{} found", there.len());
    let listed: BTreeSet<String> = lists().into_iter().flatten().map(|l| l.name.to_string()).collect();
    let stays: BTreeMap<String, &str> = MAY_STAY.iter().map(|(name, why)| (name.to_string(), *why)).collect();
    let unknown: Vec<&String> = there.iter().filter(|n| !listed.contains(*n) && !stays.contains_key(*n)).collect();
    assert!(unknown.is_empty(), "neither listed nor said to be harmless: {unknown:?}");
    let gone: Vec<&String> = listed.iter().chain(stays.keys()).filter(|n| !there.contains(*n)).collect();
    assert!(gone.is_empty(), "listed and not there: {gone:?}");
    let both: Vec<&String> = listed.iter().filter(|n| stays.contains_key(*n)).collect();
    assert!(both.is_empty(), "listed and said to be harmless: {both:?}");
    assert!(stays.values().all(|why| !why.is_empty()));
}

#[test]
fn a_thread_local_is_found_however_it_is_written() {
    let text =
        "// thread_local! in a comment\nthread_local! {\n    /// static OF: a comment\n    pub(crate) static A: X = \
                const { X { a: 1 } };\n    static B: usize = {\n        static NEXT: Y = Y;\n        1\n    };\n}\n\
                fn f() { std::thread_local!(static C: u8 = 0); }\n";
    assert_eq!(declared(text), ["A", "B", "C"]);
}

/// A thread-local (by the last word of its name) and how a request comes to
/// have something in it.
type Row = (&'static str, fn(&mut dyn FnMut()));

const ROWS: &[Row] = &[
    ("PLACE", |f| {
        let admission = crate::admission::Admission::new(true);
        let _permit = admission.enter(crate::admission::Kind::Long);
        // (And while it waits: its place is given up, and taken again.)
        let _waiting = saltydb_core::cancel::waiting_for(|| "a lock".into());
        f()
    }),
    ("MADE", |f| {
        crate::batch::noting_cellsets(|| {
            crate::batch::made_in_change_set("c1");
            f()
        });
    }),
    ("NESTED", |f| {
        crate::batch::one_level_down(f).expect("the first level");
    }),
    ("PRINCIPAL", |f| crate::rest::with_principal(Principal::new("rowan".into(), Vec::new(), true), f)),
    ("SESSIONS", |f| {
        let sessions = Arc::new(crate::auth::Sessions::new(20));
        let _scope = crate::rest::RequestScope::enter(Rc::new(nobody()), Some(sessions), None);
        f()
    }),
    ("ATTRIBUTES", |f| {
        let attributes = Some(crate::rest::Attributes { model: Arc::default(), db: None });
        let _scope = crate::rest::RequestScope::enter(Rc::new(nobody()), None, attributes);
        f()
    }),
    ("NOT_READ", |f| crate::rest::noting_not_read(f).0),
    ("PUT_OFF", |f| {
        let (_, put_off) = crate::rest::ended::sessions_put_off(f);
        put_off.end(false)
    }),
    ("PLAIN", |f| crate::rest::with_plain(true, f)),
    ("COMPACT", |f| crate::rest::with_compact(true, f)),
    ("COMPACT_WRITTEN", |f| {
        let _written = saltydb_core::Scoped::set(&crate::rest::COMPACT_WRITTEN, false);
        crate::rest::COMPACT_WRITTEN.set(true);
        f()
    }),
];

fn nobody() -> Principal {
    Principal::new(String::new(), Vec::new(), false)
}

/// Runs `job` and gives what it left on its thread, and which that was.
type Pool = Box<dyn Fn(Box<dyn FnOnce() + Send>)>;

fn pools() -> Vec<(&'static str, Pool)> {
    let threads = Threads::new("test-kept", Duration::from_secs(60));
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).max_blocking_threads(1).build().unwrap();
    vec![
        ("threads that answer nodes", Box::new(move |job| threads.run(job).unwrap())),
        ("the runtime's request threads", {
            Box::new(move |job| {
                let _ = runtime.block_on(async { blocking(job).await });
            })
        }),
    ]
}

/// A request that has something in a thread-local ends well, or panics, on
/// each kind of the server's kept threads; the next one, on the same thread
/// (where the thread outlives a panic), finds each as on a new one.
fn left_by(name: &str) {
    look_after_requests();
    let row = ROWS.iter().find(|r| r.0 == name).expect("a row");
    for (kind, run) in pools() {
        let mut thread = None;
        for panics in [false, true, false] {
            let (tell, told) = channel();
            let (with, listed) = (row.1, LOCALS.iter().find(|l| l.name.ends_with(&format!(" {}", row.0))).unwrap());
            run(Box::new(move || {
                let work = std::panic::AssertUnwindSafe(|| {
                    with(&mut || {
                        assert!(!(listed.empty)(), "{}: the row leaves it empty", listed.name);
                        if panics {
                            panic!("on purpose")
                        }
                    })
                });
                let done = std::panic::catch_unwind(work);
                tell.send((std::thread::current().id(), done.is_err())).unwrap();
            }));
            let (on, panicked) = told.recv_timeout(Duration::from_secs(60)).unwrap();
            assert_eq!(panicked, panics, "{name} on {kind}");
            // (A thread counts as waiting a moment after it has answered.)
            std::thread::sleep(Duration::from_millis(20));
            let (tell, told) = channel();
            run(Box::new(move || tell.send((std::thread::current().id(), left_here())).unwrap()));
            let (next, left) = told.recv_timeout(Duration::from_secs(60)).unwrap();
            assert_eq!(left, Vec::<&str>::new(), "left on {kind} by one that panicked: {panics}");
            assert_eq!(on, next, "{kind}: not the same thread");
            assert_eq!(*thread.get_or_insert(on), on, "{kind}: not the same thread");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

macro_rules! left_by {
    ($($test:ident $name:literal;)*) => {
        $(#[test] fn $test() { left_by($name) })*
        #[test]
        fn every_local_of_a_request_has_a_row() {
            let named: BTreeSet<&str> = [$($name),*].into();
            assert_eq!(named, ROWS.iter().map(|r| r.0).collect());
            assert_eq!(named, LOCALS.iter().map(|l| l.name.rsplit(' ').next().unwrap()).collect());
        }
    };
}

left_by! {
    a_writes_place_does_not_stay "PLACE";
    the_cellsets_of_a_change_set_do_not_stay "MADE";
    a_batch_in_a_batch_does_not_stay "NESTED";
    who_asks_does_not_stay "PRINCIPAL";
    the_sessions_of_a_database_do_not_stay "SESSIONS";
    where_attributes_come_from_does_not_stay "ATTRIBUTES";
    what_could_not_be_read_does_not_stay "NOT_READ";
    what_waits_for_a_change_set_does_not_stay "PUT_OFF";
    metadata_left_out_does_not_stay "PLAIN";
    the_compact_format_does_not_stay "COMPACT";
    an_answer_written_compact_does_not_stay "COMPACT_WRITTEN";
}
