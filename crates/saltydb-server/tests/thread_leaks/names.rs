//! Whose name is written down: for each change the user who made it, on one
//! thread, whatever was done there before.

use crate::kit::*;
use crate::model::start;
use saltydb_server::compat::{IMPERSONATE_HEADER, SCHEMA_ALIAS};
use saltydb_server::testkit::RequestThreads;
use serde_json::{json, Value};

const D: &str = "north";

fn write(s: &Server, who: &[(&str, &str)], element: &str, value: u32) -> u16 {
    let body = json!({ "Cells": [{ "Tuple": [element, "v"] }], "Value": value });
    s.raw(D, who, "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update"), &body).0
}

/// (value written, user) of the cells written from 1000 on.
fn written(s: &Server) -> Vec<(u64, String)> {
    let v = s.ok(D, "GET", "TransactionLogEntries?$filter=Cube eq 'C'", Value::Null);
    let mut all: Vec<(u64, String)> = v["value"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| Some((e["NewValue"].as_f64()? as u64, e["User"].as_str()?.to_string())))
        .filter(|(v, _)| *v >= 1000)
        .collect();
    all.sort();
    all
}

#[test]
fn a_write_is_logged_for_who_made_it() {
    let s = start(RequestThreads::Kept(1));
    let password = basic("admin", ADMIN_PASSWORD);
    let cookies = ["admin", "a1", "b1"].map(|u| s.cookie(D, u));
    let mut want = Vec::new();
    for round in 0..4 {
        for (n, (user, element)) in [("Admin", "r1"), ("a1", "r1"), ("b1", "r3")].into_iter().enumerate() {
            let value = 1000 + round * 10 + n as u32;
            assert!(write(&s, &[("Cookie", &cookies[n])], element, value) < 300);
            want.push((u64::from(value), user.to_string()));
            // (Between them, a write that is refused and one that is undone.)
            assert!(write(&s, &[("Cookie", &cookies[1])], "r3", 5000) >= 400);
            s.ok_by(D, "b1", "POST", &format!("Processes('Rolls')/{SCHEMA_ALIAS}.ExecuteWithReturn"), json!({}));
        }
        let value = 1005 + round * 10;
        assert!(write(&s, &[("Authorization", &password), (IMPERSONATE_HEADER, "a1")], "r1", value) < 300);
        want.push((u64::from(value), "a1".into()));
    }
    want.sort();
    assert_eq!(written(&s), want);
}

#[test]
fn a_run_writes_for_who_runs_it() {
    let s = start(RequestThreads::Kept(1));
    let code = "CellPutN(pValue, 'C', pAt, 'v');";
    let parameters = json!([{ "Name": "pValue", "Value": 0, "Type": "Numeric" }, { "Name": "pAt", "Value": "r1", "Type": "String" }]);
    s.ok(D, "POST", "Processes", json!({ "Name": "Put", "PrologProcedure": code, "Parameters": parameters }));
    for group in ["GA", "GB"] {
        s.grant(D, "}ProcessSecurity", &["}Processes", "}Groups"], &["Put", group], "READ");
    }
    let mut want = Vec::new();
    for round in 0..4u64 {
        for (n, (user, at)) in [("a1", "r1"), ("b1", "r3"), ("Admin", "r2")].into_iter().enumerate() {
            let value = 1000 + round * 10 + n as u64;
            let given = json!({ "Parameters": [{ "Name": "pValue", "Value": value }, { "Name": "pAt", "Value": at }] });
            let v = s.ok_by(D, user, "POST", &format!("Processes('Put')/{SCHEMA_ALIAS}.ExecuteWithReturn"), given);
            assert_eq!(v["ProcessExecuteStatusCode"], "CompletedSuccessfully", "{v}");
            want.push((value, user.to_string()));
        }
    }
    want.sort();
    assert_eq!(written(&s), want);
}

/// The model's changes, in the audit log: each by who made it, those of a
/// change set that was undone by nobody.
#[test]
fn a_change_of_the_model_is_audited_for_who_made_it() {
    let s = start(RequestThreads::Kept(1));
    s.user(D, "second", &["ADMIN"]);
    for round in 0..4 {
        for user in ["admin", "second"] {
            let name = format!("by_{user}_{round}");
            s.ok_by(D, user, "POST", "Dimensions", dimension(&name, "x", ""));
            assert!(s.by(D, "a1", "POST", "Dimensions", dimension("by_a1", "x", "")).0 >= 400);
            let head = json!({ "Content-Type": "application/json" });
            let one = |id: &str, name: &str| json!({ "id": id, "atomicityGroup": "g", "method": "POST", "url": "Dimensions", "headers": head, "body": dimension(name, "x", "") });
            s.ok_by(D, user, "POST", "$batch", json!({ "requests": [one("1", "by_nobody"), one("2", &name)] }));
        }
    }
    let v = s.ok(D, "GET", "AuditLogEntries?$filter=ObjectType eq 'Dimension'", Value::Null);
    let mut seen = 0;
    for e in v["value"].as_array().unwrap() {
        let (name, user) = (e["ObjectName"].as_str().unwrap(), e["UserName"].as_str().or(e["User"].as_str()).unwrap());
        if let Some(by) = name.strip_prefix("by_") {
            assert_eq!(by.split('_').next().unwrap(), user.to_lowercase(), "{e}");
            seen += 1;
        }
    }
    assert!(seen >= 8, "{v}");
}

/// Two users' runs at once are listed to the administrator, each by its
/// name, and to each user their own alone.
#[test]
fn what_runs_is_listed_by_the_name_of_who_runs_it() {
    let s = start(RequestThreads::Kept(3));
    std::thread::scope(|scope| {
        let runs = ["a1", "b1"].map(|u| {
            let s = &s;
            scope.spawn(move || {
                s.by(D, u, "POST", &format!("Processes('Spins')/{SCHEMA_ALIAS}.ExecuteWithReturn"), json!({}))
            })
        });
        let spinning = |user: Option<&str>| -> Vec<(Value, String)> {
            let v = match user {
                Some(u) => s.ok_by(D, u, "GET", "Threads", Value::Null),
                None => s.ok(D, "GET", "Threads", Value::Null),
            };
            let all = v["value"].as_array().unwrap().iter();
            let all = all.filter(|t| t["Function"].as_str().unwrap().contains("Spins"));
            all.map(|t| (t["ID"].clone(), t["Name"].as_str().unwrap().to_string())).collect()
        };
        let mut both = spinning(None);
        while both.len() < 2 {
            both = spinning(None);
        }
        let mut names: Vec<&str> = both.iter().map(|b| b.1.as_str()).collect();
        names.sort();
        assert_eq!(names, ["a1", "b1"]);
        for user in ["a1", "b1", "a1"] {
            assert_eq!(spinning(Some(user)).into_iter().map(|t| t.1).collect::<Vec<_>>(), [user]);
        }
        assert!(spinning(Some("o1")).is_empty());
        for (id, _) in &both {
            s.ok(D, "POST", &format!("Threads({id})/{SCHEMA_ALIAS}.CancelOperation"), json!({}));
        }
        runs.into_iter().for_each(|r| drop(r.join().unwrap()));
    });
}
