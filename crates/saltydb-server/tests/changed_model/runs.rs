//! A process run, or debugged, in the sandbox its request names: what it
//! reads and writes is the sandbox's, as the sandbox is when it runs.

use super::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use serde_json::{json, Value};

/// (r1, v) in the base data and in sandbox S.
fn r1_v(s: &Server) -> (Value, Value) {
    let mdx = json!({ "MDX": "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]" });
    let base = s.ok("POST", "ExecuteMDX?$expand=Cells($select=Value)", mdx.clone());
    let boxed = s.ok("POST", "ExecuteMDX?!sandbox=S&$expand=Cells($select=Value)", mdx);
    (base["Cells"][0]["Value"].clone(), boxed["Cells"][0]["Value"].clone())
}

/// `model`, sandbox S with 5 at (r1, v), and process P that adds 100 to
/// (r1, v) as it reads it and keeps what it read in (r2, v).
fn with_process() -> Server {
    let s = Server::open();
    model(&s);
    s.ok("POST", "Sandboxes", json!({ "Name": "S" }));
    s.ok(
        "POST",
        &format!("Cubes('C')/{SCHEMA_ALIAS}.Update?!sandbox=S"),
        json!({ "Cells": [{ "Tuple": ["r1", "v"] }], "Value": 5 }),
    );
    s.ok(
        "POST",
        "Processes",
        json!({ "Name": "P", "PrologProcedure":
            "x = CellGetN('C', 'r1', 'v');\nCellPutN(x + 100, 'C', 'r1', 'v');\nCellPutN(x, 'C', 'r2', 'v');" }),
    );
    s
}

/// Executed in S, the process reads and writes S; outside one, the base.
#[test]
fn a_process_executed_in_a_sandbox_works_there() {
    let s = with_process();
    s.ok("POST", &format!("Processes('P')/{SCHEMA_ALIAS}.ExecuteWithReturn?!sandbox=S"), json!({}));
    assert_eq!(r1_v(&s), (json!(1), json!(105)));
    let v = s.ok(
        "POST",
        "ExecuteMDX?!sandbox=S&$expand=Cells($select=Value)",
        json!({ "MDX":
        "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r2]} ON 1 FROM [C]" }),
    );
    assert_eq!(v["Cells"][0]["Value"], json!(5));
    s.ok("POST", &format!("Processes('P')/{SCHEMA_ALIAS}.ExecuteWithReturn"), json!({}));
    assert_eq!(r1_v(&s), (json!(101), json!(105)));
}

/// Debugged in S and continued to its end, the process does what it does
/// executed there: it reads and writes the sandbox (it read and wrote the
/// base data).
#[test]
fn a_process_debugged_in_a_sandbox_works_there() {
    let s = with_process();
    let v = s.ok("POST", &format!("Processes('P')/{SCHEMA_ALIAS}.Debug?!sandbox=S"), json!({ "Parameters": [] }));
    let id = v["ID"].as_str().unwrap().to_string();
    let mut status = v["Status"].as_str().unwrap_or("").to_string();
    for _ in 0..20 {
        if status == "Complete" {
            break;
        }
        let v = s.ok("POST", &format!("ProcessDebugContexts('{id}')/{SCHEMA_ALIAS}.Continue"), json!({}));
        status = v["Status"].as_str().unwrap_or("").to_string();
    }
    assert_eq!(status, "Complete");
    assert_eq!(r1_v(&s), (json!(1), json!(105)), "base, sandbox");
    let v = s.ok(
        "POST",
        "ExecuteMDX?!sandbox=S&$expand=Cells($select=Value)",
        json!({ "MDX":
        "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r2]} ON 1 FROM [C]" }),
    );
    assert_eq!(v["Cells"][0]["Value"], json!(5), "what it read");
}

/// A process executed in a sandbox that is not there is refused, and
/// writes nothing anywhere.
#[test]
fn a_process_in_a_sandbox_deleted() {
    let s = with_process();
    s.delete("Sandboxes('S')");
    for action in ["ExecuteWithReturn", "Debug"] {
        let (st, v) =
            s.call("POST", &format!("Processes('P')/{SCHEMA_ALIAS}.{action}?!sandbox=S"), json!({ "Parameters": [] }));
        assert!((400..500).contains(&st), "{action}: {st} {v}");
    }
    let v = s.ok(
        "POST",
        "ExecuteMDX?$expand=Cells($select=Value)",
        json!({ "MDX":
        "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1], [R].[R].[r2]} ON 1 FROM [C]" }),
    );
    assert_eq!(bare(&v["Cells"]), json!([{ "Value": 1 }, { "Value": 2 }]));
}

/// A process paused in sandbox S while S is deleted and made again: the
/// run's sandbox is gone, and the new S of the name is another one; the
/// run's writes go into neither it nor the base data (they went into the
/// new sandbox).
#[test]
fn a_process_paused_in_a_sandbox_made_again() {
    let s = with_process();
    let v = s.ok("POST", &format!("Processes('P')/{SCHEMA_ALIAS}.Debug?!sandbox=S"), json!({ "Parameters": [] }));
    let id = v["ID"].as_str().unwrap().to_string();
    assert_eq!(v["Status"], json!("Paused"));
    s.delete("Sandboxes('S')");
    s.ok("POST", "Sandboxes", json!({ "Name": "S" }));
    s.ok(
        "POST",
        &format!("Cubes('C')/{SCHEMA_ALIAS}.Update?!sandbox=S"),
        json!({ "Cells": [{ "Tuple": ["r1", "v"] }], "Value": 7 }),
    );
    // (Its writes go nowhere: the run ends refused.)
    let mut status = String::new();
    for _ in 0..20 {
        let v = s.ok("POST", &format!("ProcessDebugContexts('{id}')/{SCHEMA_ALIAS}.Continue"), json!({}));
        status = v["Status"].as_str().unwrap_or("").to_string();
        if status == "Complete" {
            break;
        }
    }
    assert_eq!(status, "Complete");
    assert_eq!(r1_v(&s), (json!(1), json!(7)), "base, the new sandbox");
    let v = s.ok(
        "POST",
        "ExecuteMDX?!sandbox=S&$expand=Cells($select=Value)",
        json!({ "MDX": "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r2]} ON 1 FROM [C]" }),
    );
    assert_eq!(v["Cells"][0]["Value"], json!(2), "r2 of the new sandbox");
}
