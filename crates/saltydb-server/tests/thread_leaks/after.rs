//! What a request may have just before it on its thread: one that asks for
//! more, fails, is undone, cancelled, given up by its client, or panics.
//! After each, every question is answered as it is alone.

use crate::kit::*;
use crate::model::{one_thread, start, DBS};
use crate::questions::{ask_with, questions, same_as_alone, ROWS};
use saltydb_server::compat::{IMPERSONATE_HEADER, SCHEMA_ALIAS};
use saltydb_server::testkit::{self, RequestThreads};
use serde_json::{json, Value};
use std::io::{Read, Write};

fn update(element: &str, value: Value) -> Value {
    json!({ "Cells": [{ "Tuple": [element, "v"] }], "Value": value })
}

fn update_path() -> String {
    format!("Cubes('C')/{SCHEMA_ALIAS}.Update")
}

fn execute(process: &str) -> String {
    format!("Processes('{process}')/{SCHEMA_ALIAS}.ExecuteWithReturn")
}

/// Asks `before` and then each question, by users of both databases, on the
/// server's one request thread.
fn after(name: &str, before: impl Fn(&Server, &str)) {
    after_each(1, name, before);
}

/// `after`, with one question of so many: where a password is checked, which
/// takes its time on purpose.
fn after_each(of: usize, name: &str, before: impl Fn(&Server, &str)) {
    let s = one_thread();
    for (i, q) in questions().iter().enumerate().step_by(of) {
        for (n, user) in ["a1", "b1", "admin"].into_iter().enumerate() {
            // (Of the other database every other time.)
            before(&s, DBS[(i + n) % 2]);
            same_as_alone(&s, DBS[i / 2 % 2], user, q, name);
        }
    }
}

#[test]
fn after_an_administrators_query() {
    after("an administrator's query", |s, db| {
        s.rows_as(db, None, "SELECT {[M].[M].Members} ON 0, {[R].[R].Members} ON 1 FROM [H]", 1);
    });
}

#[test]
fn after_an_administrator_who_acts_as_another() {
    after_each(6, "an administrator acting as o1", |s, db| {
        // (Told with the password: a session stays its own user's.)
        let password = basic("admin", ADMIN_PASSWORD);
        let who = [("Authorization", password.as_str()), (IMPERSONATE_HEADER, "o1")];
        for q in questions().iter().filter(|q| ["rows", "who I am"].contains(&q.name)) {
            assert_eq!(ask_with(s, db, &who, q), crate::questions::alone(db, "o1", q), "{}", q.name);
        }
    });
}

#[test]
fn after_a_password_that_is_wrong() {
    after_each(6, "a wrong password", |s, db| {
        let header = basic("c1", "not this");
        let (st, _) = s.raw(db, &[("Authorization", &header)], "GET", "ActiveUser", &Value::Null);
        assert_eq!(st, 401);
    });
}

#[test]
fn after_a_request_by_a_token() {
    let s = one_thread();
    let tokens = DBS.map(|db| {
        let v = s.ok_by(db, "o1", "POST", "ActiveUser/saltydb.CreateApiToken", json!({ "Name": "nightly" }));
        format!("Bearer {}", v["Token"].as_str().unwrap())
    });
    for q in questions().iter().filter(|q| q.name != "a subset of the session") {
        for (n, db) in DBS.into_iter().enumerate() {
            let by_token = ask_with(&s, db, &[("Authorization", &tokens[n])], q);
            assert_eq!(by_token, crate::questions::alone(db, "o1", q), "{} by a token", q.name);
            same_as_alone(&s, db, "a1", q, "o1's token");
        }
    }
}

#[test]
fn after_a_query_that_is_wrong() {
    after("a wrong query", |s, db| {
        for mdx in ["SELECT {[M].[M].[v]} ON 0 FROM", "SELECT {[M].[M].[none]} ON 0 FROM [C]", "WITH"] {
            assert_eq!(s.by(db, "o1", "POST", "ExecuteMDX", json!({ "MDX": mdx })).0, 400);
        }
    });
}

#[test]
fn after_a_compact_answer_that_fails() {
    after("a compact answer that fails", |s, db| {
        let cookie = s.cookie(db, "o1");
        let accept = concat!("application/json;", saltydb_server::schema_alias!(), ".compact=v0");
        let (st, _) = s.raw(db, &[("Cookie", &cookie), ("Accept", accept)], "GET", "Cubes('Nowhere')", &Value::Null);
        assert_eq!(st, 404);
    });
}

#[test]
fn after_a_write_that_is_refused() {
    after("a refused write", |s, db| {
        let (st, _) = s.by(db, "o1", "POST", &update_path(), update("r1", json!(5)));
        assert!((400..500).contains(&st), "{st}");
    });
}

#[test]
fn after_a_write_in_a_sandbox_that_is_undone() {
    after("a sandbox's write", |s, db| {
        let sandbox = "Sandboxes('Passing')";
        s.ok_by(db, "o1", "POST", "Sandboxes", json!({ "Name": "Passing" }));
        let rows = "ExecuteMDX?!sandbox=Passing&$expand=Cells($select=Value)";
        s.ok_by(db, "o1", "POST", rows, json!({ "MDX": ROWS }));
        s.ok_by(db, "o1", "DELETE", sandbox, Value::Null);
    });
}

fn change_set(last: Value) -> Value {
    let head = json!({ "Content-Type": "application/json" });
    let one = |id: &str, url: String, body: Value| json!({ "id": id, "atomicityGroup": "g", "method": "POST", "url": url, "headers": head, "body": body });
    json!({ "requests": [
        one("1", update_path(), update("r2", json!(777))),
        one("2", "ExecuteMDX".into(), json!({ "MDX": ROWS })),
        one("3", "Dimensions".into(), dimension("Passing", "x", "")),
        one("4", update_path(), last),
    ]})
}

#[test]
fn after_a_change_set_that_is_undone() {
    after("a change set undone", |s, db| {
        let v = s.ok(db, "POST", "$batch", change_set(update("nobody", json!(1))));
        let statuses: Vec<u64> =
            v["responses"].as_array().unwrap().iter().map(|r| r["status"].as_u64().unwrap()).collect();
        assert!(statuses.iter().all(|s| *s >= 400), "{statuses:?}");
    });
}

#[test]
fn after_a_batch_in_a_batch() {
    after("a batch in a batch", |s, db| {
        let inner = json!({ "requests": [{ "id": "1", "method": "GET", "url": "$batch" }] });
        let head = json!({ "Content-Type": "application/json" });
        let outer = json!({ "id": "1", "method": "POST", "url": "$batch", "headers": head, "body": inner });
        s.ok_by(
            db,
            "o1",
            "POST",
            "$batch",
            json!({ "requests": [outer.clone(), { "id": "2", "method": "GET", "url": "Cubes" }] }),
        );
    });
}

/// (The errors of one's run are not another's either.)
#[test]
fn after_a_process_that_fails_amid_its_work() {
    after("a process that fails", |s, db| {
        for (user, process, ends) in [
            ("a1", "Fails", "Aborted"),
            ("b1", "Fine", "CompletedSuccessfully"),
            ("a1", "Rolls", "RollbackCalled"),
            ("a1", "Minor", "HasMinorErrors"),
            ("b1", "Fine", "CompletedSuccessfully"),
        ] {
            let v = s.ok_by(db, user, "POST", &format!("{}?$expand=ErrorLogFile", execute(process)), json!({}));
            assert_eq!(v["ProcessExecuteStatusCode"], ends, "{process}: {v}");
            assert_eq!(v["ErrorLogFile"].is_null(), process == "Fine", "{process}: {v}");
        }
    });
}

#[test]
fn after_a_request_answered_later() {
    after("a request answered later", |s, db| {
        let cookie = s.cookie(db, "o1");
        let headers = [("Cookie", cookie.as_str()), ("Prefer", "respond-async")];
        let (st, v) = s.raw(db, &headers, "POST", "ExecuteMDX", &json!({ "MDX": ROWS }));
        assert_eq!(st, 202, "{v}");
    });
}

/// A run is cancelled by an administrator: the thread that works on it is
/// one of two, and the questions share both.
#[test]
fn after_a_request_that_is_cancelled() {
    let s = start(RequestThreads::Kept(2));
    for (i, q) in questions().iter().enumerate() {
        let db = DBS[i % 2];
        std::thread::scope(|scope| {
            let run = scope.spawn(|| s.by(db, "a1", "POST", &execute("Spins"), json!({})));
            loop {
                let v = s.ok(db, "GET", "Threads", Value::Null);
                let runs =
                    v["value"].as_array().unwrap().iter().find(|t| t["Function"].as_str().unwrap().contains("Spins"));
                let Some(run) = runs else { continue };
                assert_eq!(run["Name"], "a1", "{v}");
                s.ok(db, "POST", &format!("Threads({})/{SCHEMA_ALIAS}.CancelOperation", run["ID"]), json!({}));
                break;
            }
            let (st, v) = run.join().unwrap();
            assert!(st >= 400 || v["ProcessExecuteStatusCode"] != "CompletedSuccessfully", "{st} {v}");
        });
        // (Twice each: whichever of the two threads takes it.)
        for user in ["b1", "a1", "b1", "admin"] {
            same_as_alone(&s, db, user, q, "a cancelled run of a1's");
        }
    }
}

/// A client that goes away amid an answer.
#[test]
fn after_a_client_that_goes_away() {
    after("a client gone", |s, db| {
        let address = s.origin.strip_prefix("http://").unwrap();
        let mut stream = std::net::TcpStream::connect(address).unwrap();
        let cookie = s.cookie(db, "o1");
        let body = json!({ "MDX": ROWS }).to_string();
        write!(
            stream,
            "POST /{db}/api/v1/ExecuteMDX?$expand=Cells HTTP/1.1\r\nHost: {address}\r\nCookie: {cookie}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut some = [0; 16];
        let _ = stream.read(&mut some);
        drop(stream);
    });
}

/// A request that panics amid its work, with everything it has on its thread
/// there: alone and in a batch, whose readers are others' threads too.
#[test]
fn after_a_request_that_panics() {
    testkit::panic_at("PanicOnPurpose");
    after("a panic", |s, db| {
        for path in ["Cubes('PanicOnPurpose')", "Dimensions('PanicOnPurpose')?!sandbox=Plan"] {
            let cookie = s.cookie(db, "o1");
            let accept = concat!("application/json;", saltydb_server::schema_alias!(), ".compact=v0");
            let (st, v) = s.raw(db, &[("Cookie", &cookie), ("Accept", accept)], "GET", path, &Value::Null);
            assert_eq!(st, 500, "{v}");
        }
        let head = json!({ "Content-Type": "application/json" });
        let grouped = json!({ "requests": [
            { "id": "1", "atomicityGroup": "g", "method": "POST", "url": "ExecuteMDX", "headers": head, "body": { "MDX": ROWS } },
            { "id": "2", "atomicityGroup": "g", "method": "POST", "url": "Cubes('PanicOnPurpose')", "headers": head, "body": {} },
        ]});
        assert_eq!(s.by(db, "o1", "POST", "$batch", grouped).0, 500);
        let get = |id: &str, url: &str| json!({ "id": id, "method": "GET", "url": url });
        let alongside =
            json!({ "requests": [get("1", "Cubes"), get("2", "Cubes('PanicOnPurpose')"), get("3", "Cubes")] });
        assert_eq!(s.by(db, "o1", "POST", "$batch", alongside).0, 500);
    });
}
