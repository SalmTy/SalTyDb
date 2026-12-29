//! Two databases of the same names and other data, and users of other
//! rights in each.

use crate::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use saltydb_server::testkit::RequestThreads;
use serde_json::{json, Value};

pub const DBS: [&str; 2] = ["north", "south"];
/// a1 and b1 of a group each may be shared with others, o1 with a group of
/// their own, c1 of one that may read nothing; a2 has a1's group and d1 both
/// a1's and b1's.
pub const USERS: [&str; 7] = ["admin", "a1", "b1", "o1", "c1", "a2", "d1"];

/// In both: C (R x M), H (R x M) hidden from all but administrators, with v
/// of r_k k (in `south` a hundred times that), w ten times v by a rule. In
/// `north` a1's group sees r1 and r2 and b1's r2 and r3; in `south` the other
/// way round. K (R x M) as C, where a rule gives the right on r1 by the total
/// of Gate, whose r2 and r3 are hidden from some (it is open in `north` alone),
/// the right on r3 rests on a cell round in a circle beneath a total, and r2
/// has a right written by group.
pub fn start(threads: RequestThreads) -> Server {
    let s = Server::start_on(&DBS, true, None, &[], threads);
    for (n, db) in DBS.into_iter().enumerate() {
        fill(&s, db, n);
    }
    s
}

/// The server of one request thread the tests take turns at (a server takes
/// seconds to fill, most of it passwords): the requests of each come after
/// those of whichever test was there before, too.
pub fn one_thread() -> std::sync::MutexGuard<'static, Server> {
    static ONE: std::sync::OnceLock<std::sync::Mutex<Server>> = std::sync::OnceLock::new();
    ONE.get_or_init(|| start(RequestThreads::Kept(1)).into()).lock().unwrap_or_else(|e| e.into_inner())
}

fn fill(s: &Server, db: &str, n: usize) {
    let times = [1, 100][n];
    s.dim(db, "R", "Tot:C r1 r2 r3", "Tot>r1 Tot>r2 Tot>r3");
    s.dim(db, "M", "v w p:S drillable", "");
    for cube in ["C", "H", "K"] {
        s.cube(db, cube, &["R", "M"]);
        for k in 1..=3 {
            s.put(db, cube, &[&format!("r{k}"), "v"], json!(k * times));
        }
    }
    s.rules(db, "C", "['w'] = N: ['v'] * 10;");
    s.cube(db, "Gate", &["R", "M"]);
    s.put(db, "Gate", &["r2", "v"], json!([5, 0][n]));
    s.cube(db, "Ring", &["R", "M"]);
    s.rules(db, "Ring", "['r2','w'] = N: ['w'];\n['r2','v'] = N: IF(['w'] > 0, 9, 5);");
    // (Queries of W are answered with bodies written after the request ran, on
    // another thread.)
    let days: Vec<String> = (1..=400).map(|d| format!("d{d}")).collect();
    s.dim(db, "Day", &days.join(" "), "");
    s.cube(db, "W", &["Day", "R", "M"]);
    s.rules(db, "W", "['v'] = N: DB('C', !R, 'v');\n['w'] = N: DB('C', !R, 'w');");
    s.attribute(db, "M", "Picklist");
    s.put(db, "}ElementAttributes_M", &["p", "Picklist"], json!("dimension:R"));
    for a in ["Label", "Told"] {
        s.attribute(db, "R", a);
    }
    for (e, l) in [("r1", "one"), ("r2", "two"), ("r3", "three")] {
        s.put(db, "}ElementAttributes_R", &[e, "Label"], json!(format!("{db} {l}")));
    }
    // (An attribute rules give: rendered from the request's own model.)
    s.rules(db, "}ElementAttributes_R", "['Told'] = S: 'v ' | STR(DB('C', !R, 'v'), 5, 0);");
    s.ok(
        db,
        "POST",
        "Processes",
        json!({
            "Name": "}Drill_Detail",
            "Parameters": [
                { "Name": "cube", "Value": "", "Type": "String" },
                { "Name": "R", "Value": "", "Type": "String" },
                { "Name": "M", "Value": "", "Type": "String" }
            ],
            "EpilogProcedure": "ReturnViewHandle('C', 'All');"
        }),
    );
    s.ok(db, "PATCH", "Cubes('C')", json!({ "DrillthroughRules": "['drillable'] = S: 'Detail';" }));
    s.ok(db, "POST", "Cubes('C')/Views", mdx_view("All", crate::questions::ROWS));
    for (name, code) in [
        // Fails amid its work, with cells written and an error of each kind.
        ("Fails", "CellPutN(999, 'C', 'r2', 'v'); CellPutN(1, 'C', 'nobody', 'v'); ProcessError;"),
        ("Rolls", "CellPutN(998, 'C', 'r2', 'v'); ProcessRollback;"),
        ("Minor", "CellPutN(1, 'C', 'nobody', 'v');"),
        ("Fine", "x = CellGetN('C', 'Tot', 'v');"),
        ("Spins", "i = 0; WHILE(i < 1000000000); i = i + 1; END;"),
    ] {
        s.ok(db, "POST", "Processes", json!({ "Name": name, "PrologProcedure": code }));
    }
    // (In the other database each user is of the other group.)
    let [a, b] = [["a1", "b1"], ["b1", "a1"]][n];
    let with_a1 = ["GA", "GB"][n];
    for group in ["GA", "GB", "own_o1", "GC"] {
        s.group(db, group, &[]);
    }
    for (group, user) in [("GA", a), ("GB", b), ("own_o1", "o1"), ("GC", "c1"), (with_a1, "a2"), ("GA", "d1")] {
        s.user_by_token(db, user, group);
    }
    s.put(db, "}ClientGroups", &["d1", "GB"], json!("GB"));
    let cubes = ["}Cubes", "}Groups"];
    for (group, level) in [("GA", "WRITE"), ("GB", "WRITE"), ("own_o1", "READ")] {
        s.grant(db, "}CubeSecurity", &cubes, &["C", group], level);
        s.grant(db, "}CubeSecurity", &cubes, &["W", group], level);
        s.grant(db, "}CubeSecurity", &cubes, &["K", group], level);
    }
    let seen = [("GA", ["Tot", "r1", "r2"]), ("GB", ["Tot", "r2", "r3"]), ("own_o1", ["r1", "r3", "r3"])];
    for (group, seen) in seen {
        for e in ["Tot", "r1", "r2", "r3"] {
            let level = if seen.contains(&e) { "WRITE" } else { "NONE" };
            s.grant(db, "}ElementSecurity_R", &["R", "}Groups"], &[e, group], level);
        }
        for p in ["Fails", "Rolls", "Minor", "Fine", "Spins"] {
            s.grant(db, "}ProcessSecurity", &["}Processes", "}Groups"], &[p, group], "READ");
        }
    }
    s.grant(db, "}CellSecurity_C", &["R", "M", "}Groups"], &["r2", "v", "GA"], "NONE");
    s.grant(db, "}CellSecurity_K", &["R", "M", "}Groups"], &["r2", "v", "GB"], "NONE");
    s.rules(
        db,
        "}CellSecurity_K",
        "['r1','v'] = S: IF(DB('Gate', 'Tot', 'v') > 0, 'WRITE', 'NONE');\n\
         ['r3','v'] = S: IF(DB('Ring', 'Tot', 'v') > 0, 'WRITE', 'WRITE');",
    );
    // What each user has of their own, by one name.
    for (i, user) in ["a1", "b1", "o1"].into_iter().enumerate() {
        let element = ["r1", "r3", "r1"][(i + n * usize::from(i < 2)) % 3];
        let h = "Dimensions('R')/Hierarchies('R')";
        let mine = json!({ "Name": "Mine", "Expression": format!("{{[R].[R].[{element}]}}") });
        s.ok_by(db, user, "POST", &format!("{h}/PrivateSubsets"), mine.clone());
        let now = json!({ "Subset": { "Name": "Now", "Expression": mine["Expression"] } });
        s.ok_by(db, user, "POST", &format!("{h}/{SCHEMA_ALIAS}.CreateSessionSubset"), now);
        s.ok_by(db, user, "POST", "Sandboxes", json!({ "Name": "Plan" }));
    }
    // (o1 is shown a1's sandbox of the name, b1 has one of their own.)
    for (user, value) in [("a1", 71), ("b1", 81)] {
        s.ok_by(db, user, "POST", "Sandboxes", json!({ "Name": "Common" }));
        let cell =
            json!({ "Cells": [{ "Tuple": [if user == a { "r1" } else { "r3" }, "v"] }], "Value": value * times });
        s.ok_by(db, user, "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update?!sandbox=Common"), cell);
    }
    s.ok_by(db, "a1", "POST", "Sandboxes('Common')/saltydb.Share", json!({ "Users": ["o1"] }));
    for (user, value) in [(a, 70), (b, 80)] {
        let cell =
            json!({ "Cells": [{ "Tuple": [if user == a { "r1" } else { "r3" }, "v"] }], "Value": value * times });
        let path = format!("Cubes('C')/{}.Update?!sandbox=Plan", SCHEMA_ALIAS);
        s.ok_by(db, user, "POST", &path, cell);
    }
}

/// An answer with what differs from run to run taken out: the ids of
/// cellsets, wherever they stand, times, and entity tags.
pub fn told((status, body): (u16, Value)) -> String {
    fn ids(v: &Value, found: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                if let Some(id) = m.get("ID").and_then(Value::as_str) {
                    found.push(id.to_string());
                }
                m.values().for_each(|v| ids(v, found));
            }
            Value::Array(a) => a.iter().for_each(|v| ids(v, found)),
            _ => {}
        }
    }
    fn times(v: &mut Value) {
        match v {
            Value::Object(m) => {
                m.retain(|k, _| !k.ends_with("etag") && !["etag", "location"].contains(&k.as_str()));
                for (k, v) in m.iter_mut() {
                    if ["ElapsedTime", "WaitTime", "LastActive", "Filename"].contains(&k.as_str())
                        || k == "ID" && v.is_number()
                    {
                        *v = json!("(another each time)");
                    }
                    times(v);
                }
            }
            Value::Array(a) => a.iter_mut().for_each(times),
            _ => {}
        }
    }
    let (mut found, mut body) = (Vec::new(), body);
    ids(&body, &mut found);
    // (In the compact format, the first value of a cellset.)
    if body["@odata.context"].as_str().is_some_and(|c| c.contains("#Cellsets")) {
        found.extend(body["value"][0].as_str().map(str::to_string));
    }
    times(&mut body);
    let text = found.iter().fold(body.to_string(), |text, id| text.replace(id.as_str(), "(id)"));
    format!("{status} {text}")
}
