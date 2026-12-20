//! Cellsets made inside a change set (`$batch` atomicity group): kept
//! when it commits, let go when it is undone.

use super::kit::*;
use serde_json::{json, Value};

fn request(id: &str, method: &str, url: &str, body: Value) -> Value {
    let mut r = json!({ "id": id, "atomicityGroup": "g", "method": method, "url": url,
        "headers": { "Content-Type": "application/json" } });
    if !body.is_null() {
        r["body"] = body;
    }
    r
}

/// The requests of a group that makes C again with its dimensions swapped
/// and queries it, then (`fails`) makes it again a second time (refused:
/// it is there).
fn group(fails: bool) -> Value {
    let swapped = json!({ "Name": "C", "Dimensions@odata.bind": ["Dimensions('M')", "Dimensions('R')"] });
    let mut requests = vec![
        request("1", "DELETE", "Cubes('C')", Value::Null),
        request("2", "POST", "Cubes", swapped.clone()),
        request(
            "3",
            "POST",
            "ExecuteMDX?$select=ID",
            json!({ "MDX": "SELECT {[R].[R].[r1]} ON 0, {[M].[M].[v]} ON 1 FROM [C]" }),
        ),
    ];
    if fails {
        requests.push(request("4", "POST", "Cubes", swapped));
    }
    json!({ "requests": requests })
}

fn listed(s: &Server) -> Vec<Value> {
    s.get("Cellsets?$select=ID")["value"].as_array().unwrap().clone()
}

/// A query in a change set that is undone answers "not run" (424), and
/// leaves no cellset behind: none is listed (one of the cube the change
/// set made, and took back, was), and the user's others stay.
#[test]
fn a_cellset_made_in_a_change_set_undone_is_let_go() {
    let s = Server::open();
    model(&s);
    let mine = s.cellset(QUERY);
    let v = s.ok("POST", "$batch", group(true));
    let statuses: Vec<u64> = v["responses"].as_array().unwrap().iter().map(|r| r["status"].as_u64().unwrap()).collect();
    assert_eq!(statuses, [424, 424, 424, 400], "{v}");
    assert_eq!(listed(&s), [json!({ "ID": mine })]);
    // C is as it was.
    let v = s.get("Cubes('C')?$expand=Dimensions($select=Name)");
    assert_eq!(bare(&v["Dimensions"]), json!([{ "Name": "R" }, { "Name": "M" }]));
    assert_eq!(s.cells(&mine, "Value")[3]["Value"], json!(1));
}

/// A change set that commits keeps the cellset it made, of the cube as it
/// made it, and the cellset reads and writes as one made outside.
#[test]
fn a_cellset_made_in_a_change_set_that_commits_is_kept() {
    let s = Server::open();
    model(&s);
    let v = s.ok("POST", "$batch", group(false));
    let id = v["responses"][2]["body"]["ID"].as_str().expect("a cellset").to_string();
    assert_eq!(listed(&s), [json!({ "ID": id.clone() })]);
    let cells = s.cells(&id, "Ordinal,Value,Updateable");
    assert_eq!(bare(&json!(cells)), json!([{ "Ordinal": 0, "Value": null, "Updateable": PLAIN }]));
    let (st, v) = s.call("PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": 9 }]));
    assert_eq!(st, 204, "{v}");
    let v = s.ok(
        "POST",
        "ExecuteMDX?$expand=Cells($select=Value)",
        json!({ "MDX":
        "SELECT {[R].[R].[r1]} ON 0, {[M].[M].[v]} ON 1 FROM [C]" }),
    );
    assert_eq!(v["Cells"][0]["Value"], json!(9));
}

/// Queries outside any change set, in a batch whose change set failed,
/// keep their cellsets.
#[test]
fn a_cellset_made_beside_a_change_set_undone_is_kept() {
    let s = Server::open();
    model(&s);
    let mut body = group(true);
    let outside = json!({ "id": "0", "method": "POST", "url": "ExecuteMDX?$select=ID",
        "headers": { "Content-Type": "application/json" }, "body": { "MDX": QUERY } });
    body["requests"].as_array_mut().unwrap().insert(0, outside);
    let v = s.ok("POST", "$batch", body);
    let id = v["responses"][0]["body"]["ID"].as_str().expect("a cellset").to_string();
    assert_eq!(listed(&s), [json!({ "ID": id })]);
}
