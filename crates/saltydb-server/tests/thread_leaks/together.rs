//! Many users' requests at once on few threads, each answered as it is
//! alone.

use crate::kit::Server;
use crate::model::{start, DBS, USERS};
use crate::questions::{alone, ask, questions, ROWS};
use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::testkit::RequestThreads;
use serde_json::json;

struct Chance(u64);

impl Chance {
    fn of(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// `clients` at once, each asking `each` questions by chance as users by
/// chance, among them requests that fail or are undone.
fn mixed(seed: u64, threads: usize, clients: usize, each: usize, only: &[&str]) {
    let s = start(RequestThreads::Kept(threads));
    // (Signed in first: by the time they ask, all may ask.)
    DBS.iter().for_each(|db| USERS.iter().for_each(|u| drop(s.cookie(db, u))));
    let all: Vec<_> = questions().iter().filter(|q| only.is_empty() || only.contains(&q.name)).collect();
    // (Lists what others do at that moment, to the administrator.)
    let steady = |user: &str, name: &str| !(user == "admin" && name == "what runs");
    std::thread::scope(|scope| {
        for client in 0..clients {
            let (s, all) = (&s, &all);
            scope.spawn(move || {
                let mut chance = Chance((seed + 1) * 0x9E37_79B9 + client as u64 * 7919);
                for step in 0..each {
                    let (db, user) = (DBS[chance.of(2)], USERS[chance.of(USERS.len())]);
                    if only.is_empty() && chance.of(4) == 0 {
                        disturb(s, db, &mut chance);
                    }
                    let q = all[chance.of(all.len())];
                    if steady(user, q.name) && q.name != "what runs" {
                        let got = ask(s, db, user, q);
                        let want = alone(db, user, q);
                        assert!(
                            got == want,
                            "seed {seed}, client {client}, step {step}: {} by {user} at {db}:\n{got}\n{want}",
                            q.name
                        );
                    }
                }
            });
        }
    });
}

/// A request that leaves nothing in the database, as it must on its thread.
fn disturb(s: &Server, db: &str, chance: &mut Chance) {
    let run = |p: &str| format!("Processes('{p}')/{SCHEMA_ALIAS}.ExecuteWithReturn");
    let (st, v) = match chance.of(7) {
        // (Rights changed and asked by, and undone: nobody else sees it.)
        5 => s.by(db, "admin", "POST", "$batch", crate::after::rights_undone()),
        6 => {
            crate::after::a_session_ends(s, db, ["a2", "d1"][chance.of(2)]);
            return;
        }
        // (Rolled back; it writes cells of C, which nobody sees.)
        0 => s.by(db, "a1", "POST", &run("Fails"), json!({})),
        1 => s.by(db, "b1", "POST", &run("Minor"), json!({})),
        2 => s.by(db, "o1", "POST", "ExecuteMDX", json!({ "MDX": "SELECT {[M].[M].[none]} ON 0 FROM [C]" })),
        3 => {
            let head = json!({ "Content-Type": "application/json" });
            let one = |id: &str, url: &str, body| json!({ "id": id, "atomicityGroup": "g", "method": "POST", "url": url, "headers": head, "body": body });
            let requests = [one("1", "ExecuteMDX", json!({ "MDX": ROWS })), one("2", "Cubes", json!({ "Name": "C" }))];
            s.by(db, "admin", "POST", "$batch", json!({ "requests": requests }))
        }
        _ => s.by(db, "c1", "GET", "Cubes('H')", json!(null)),
    };
    assert!(st < 500, "{st} {v}");
}

#[test]
fn requests_of_every_kind_by_chance_on_one_thread() {
    mixed(5, 1, 6, 60, &[]);
}

#[test]
fn requests_of_every_kind_by_chance_on_three_threads() {
    for seed in [11, 12] {
        mixed(seed, 3, 12, 60, &[]);
    }
}

/// One batch after another: their reads run on the thread of the batch and on
/// threads kept for them, not on new ones for each.
#[test]
fn the_reads_of_batches_are_made_on_the_same_threads() {
    let s = start(RequestThreads::Kept(1));
    let get = |i: usize| json!({ "id": i.to_string(), "method": "GET", "url": "Cubes('Counted')" });
    let body = json!({ "requests": (0..8).map(get).collect::<Vec<_>>() });
    saltydb_server::testkit::note_threads("Counted");
    for _ in 0..40 {
        s.ok_by("north", "a1", "POST", "$batch", body.clone());
    }
    let ran = saltydb_server::testkit::threads_noted();
    let threads: std::collections::HashSet<_> = ran.iter().collect();
    assert_eq!(ran.len(), 320);
    // (Those of other tests' batches at the time are among them: as many as
    // there may be, and the batch's own.)
    let most = (saltydb_core::numa::cores() * 4).max(32) + 1;
    assert!(threads.len() <= most, "{} threads for {} reads", threads.len(), ran.len());
}

/// Batches of different users at the same time: the threads their parts are
/// read on are shared.
#[test]
fn batches_of_different_users_at_once() {
    mixed(21, 8, 10, 30, &["a batch"]);
}

#[test]
fn queries_of_different_users_at_once() {
    let only = ["rows", "cells", "a member that reads one hidden", "a picklist", "a sandbox", "elements"];
    mixed(31, 2, 12, 60, &only);
}

/// Users of the same groups, of both, and of one of their own, at once: rights
/// kept by group, given by rules, and what sums make of the cells they hide.
#[test]
fn rights_of_different_users_at_once() {
    let only = [
        "cells",
        "rights given by rules",
        "sums over cells hidden by rules",
        "the total over hidden cells",
        "a sandbox that is shared",
        "members",
    ];
    mixed(41, 2, 12, 60, &only);
}
