//! What the audit log says of who may do what: rights written as cells, an
//! administrator acting as a user, the loggers and the configuration.

use super::kit::*;
use serde_json::{json, Value};

/// The descriptions of the entries of an object that came after the first
/// `before` entries.
fn of(s: &Server, before: usize, object: &str) -> Vec<String> {
    s.audited("db").into_iter().skip(before).filter(|(_, o, _)| o == object).map(|(_, _, d)| d).collect()
}

/// Checks the log's hash chain, and what an audit entry costs an ordinary
/// write: none is made.
#[track_caller]
fn whole(s: &Server) {
    let checked = saltydb_core::audit::verify(&s.folder("db").join(saltydb_core::audit::FILE));
    assert_eq!(checked, Ok(s.audited("db").len()));
}

#[test]
fn a_right_written_as_a_cell_is_in_the_audit_log() {
    let s = started();
    s.rights("}CubeSecurity", "G1", "C:WRITE");
    let before = s.audited("db").len();
    // By a cell, by an increment, by a cellset, by a process and by a load.
    s.put("}ClientGroups", &["u1", "DataAdmin"], "DataAdmin");
    assert_eq!(of(&s, before, "}ClientGroups"), ["Cells written: ('u1', 'DataAdmin') = 'DataAdmin'"]);
    s.put("}ClientGroups", &["u1", "DataAdmin"], "");
    assert_eq!(of(&s, before, "}ClientGroups")[1], "Cells written: ('u1', 'DataAdmin') = ''");
    s.run("CellPutS('READ', '}CubeSecurity', 'C', 'G1');");
    assert_eq!(of(&s, before, "}CubeSecurity"), ["Cells written: ('C', 'G1') = 'READ'"]);
    s.run("CellPutN(1, '}ClientProperties', 'u1', 'IsDisabled');");
    s.run("CellIncrementN(-1, '}ClientProperties', 'u1', 'IsDisabled');");
    let account = of(&s, before, "}ClientProperties");
    assert_eq!(account[0], "Cells written: ('u1', 'IsDisabled') = 1");
    assert_eq!(account.len(), 2, "{account:?}");
    let cs =
        s.cellset(ADMIN, "SELECT {[}Groups].[}Groups].[G1]} ON 0, {[}Cubes].[}Cubes].[C]} ON 1 FROM [}CubeSecurity]");
    s.admin("PATCH", &format!("Cellsets('{cs}')/Cells(0)"), json!({ "Value": "WRITE" }));
    assert_eq!(of(&s, before, "}CubeSecurity")[1], "Cells written: ('C', 'G1') = 'WRITE'");
    // By the names however they are spelled.
    s.run("CellPutS('NONE', ' } cube security', 'C', 'G1');");
    assert_eq!(of(&s, before, "}CubeSecurity")[2], "Cells written: ('C', 'G1') = 'NONE'");
    s.run("CubeClearData(' }CubeSecurity');");
    assert_eq!(of(&s, before, "}CubeSecurity")[3], "All cells cleared");
    let users: Vec<_> = s.audited("db").into_iter().skip(before).map(|(u, ..)| u).collect();
    assert!(users.iter().all(|u| u == ADMIN), "{users:?}");
    whole(&s);
}

/// The body of `saltydb.LoadCells` that gives a group one right on elements.
fn rights_load(elements: &[&str], group: &str, right: &str) -> Vec<u8> {
    let text = |b: &mut Vec<u8>, s: &str| {
        b.extend_from_slice(&(s.len() as u32).to_le_bytes());
        b.extend_from_slice(s.as_bytes());
    };
    let mut b = b"SDLC\x01".to_vec();
    b.extend_from_slice(&2u32.to_le_bytes());
    for names in [elements, &[group]] {
        b.extend_from_slice(&(names.len() as u32).to_le_bytes());
        names.iter().for_each(|n| text(&mut b, n));
    }
    b.extend_from_slice(&(elements.len() as u32).to_le_bytes());
    for i in 0..elements.len() as u32 {
        b.extend_from_slice(&i.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.push(1);
        text(&mut b, right);
    }
    b
}

/// Rights written by the thousand are one entry, with the first and the
/// count; a write of an ordinary cube is none.
#[test]
fn a_load_of_rights_is_one_entry() {
    let s = started();
    // (A binary load: the rights of two cubes' cells in one body.)
    s.dim("N", "n1 n2", "");
    s.elements("N", "G1", "");
    let before = s.audited("db").len();
    let octets = [("Content-Type", "application/octet-stream")];
    let body = rights_load(&["n1", "n2"], "G1", "WRITE");
    s.raw(ADMIN, &octets, "POST", "Cubes('%7DElementSecurity_N')/saltydb.LoadCells", &body).ok();
    let entries = of(&s, before, "}ElementSecurity_N");
    assert_eq!(entries, ["Cells written: ('n1', 'G1') = 'WRITE', ('n2', 'G1') = 'WRITE'"]);
    s.dim("E", "", "");
    s.run(
        "n = 1; WHILE(n <= 3000); DimensionElementInsertDirect('E', '', 'e' | NumberToString(n), 'N'); n = n + 1; END;",
    );
    s.elements("E", "G1", "");
    let before = s.audited("db").len();
    s.run(
        "n = 1; WHILE(n <= 3000); CellPutS('READ', '}ElementSecurity_E', 'e' | NumberToString(n), 'G1'); n = n + 1; END; CellPutN(5, 'C', 'a', 'v');",
    );
    let entries = of(&s, before, "}ElementSecurity_E");
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert!(entries[0].starts_with("Cells written: ('e") && entries[0].ends_with(", and 2995 more"), "{entries:?}");
    assert_eq!(entries[0].matches("'READ'").count(), 5, "{entries:?}");
    let before = s.audited("db").len();
    s.put("C", &["a", "v"], 7);
    s.run("CellPutN(5, 'C', 'a', 'v'); CubeClearData('C');");
    assert_eq!(s.audited("db").len(), before, "an ordinary cube's cells are not in the audit log");
    whole(&s);
}

/// What a change set changes is recorded for its user (it was for `Admin`,
/// whoever sent it), a process and a chore among it.
#[test]
fn a_change_set_is_recorded_for_its_user() {
    let s = started();
    s.user("sa", &["SecurityAdmin"]);
    s.user("boss", &["ADMIN"]);
    s.rights("}CubeSecurity", "G1", "C:READ");
    let cookie = s.session("sa", "pw");
    let before = s.audited("db").len();
    let write = json!({ "Cells": [{ "Tuple": ["C", "G1"] }], "Value": "WRITE" });
    let set = s.batch(
        &cookie,
        &[
            ("g", "POST", &act("Cubes('%7DCubeSecurity')", "Update"), write),
            ("g", "POST", "Groups", json!({ "Name": "G2" })),
        ],
    );
    // (So does the write-ahead log, which named nobody.)
    let mut by = Vec::new();
    let log = s.registry.get("db").unwrap().clone();
    log.logged_changes(|c| {
        by.extend((c.cube == "}CubeSecurity").then_some(c.user));
        true
    })
    .unwrap();
    assert_eq!(by.last(), Some(&Some("sa".to_string())), "{by:?}");
    assert!(set.iter().all(|(status, _)| *status < 300), "{set:?}");
    let entries = s.audited("db").split_off(before);
    let cells = entries.iter().find(|(_, o, _)| o == "}CubeSecurity").unwrap();
    assert_eq!(cells.2, "Cells written: ('C', 'G1') = 'WRITE'");
    assert!(entries.iter().any(|(_, o, d)| o == "G2" && d == "Group created"), "{entries:?}");
    let by = |entries: &[(String, String, String)], who: &str| entries.iter().all(|(u, ..)| u == who);
    assert!(by(&entries, "sa"), "{entries:?}");
    let cookie = s.session("boss", "pw");
    let before = s.audited("db").len();
    let set = s.batch(
        &cookie,
        &[
            ("g", "POST", "Processes", json!({ "Name": "p" })),
            (
                "g",
                "POST",
                "Chores",
                json!({ "Name": "c", "Frequency": "P1D", "StartTime": "2030-01-01T00:00Z", "Tasks": [] }),
            ),
        ],
    );
    assert!(set.iter().all(|(status, _)| *status < 300), "{set:?}");
    let entries = s.audited("db").split_off(before);
    assert!(entries.len() == 2 && by(&entries, "boss"), "{entries:?}");
}

/// The administrator who acts as a user is named at the sign-in and with each
/// change, also of a run, of a change set and of one that is refused; the
/// user's own changes name nobody.
#[test]
fn who_acts_as_a_user_is_named() {
    let s = started();
    s.user("boss", &["ADMIN"]);
    s.user("kim", &["DataAdmin"]);
    let before = s.audited("db").len();
    s.acting("boss", "kim", "POST", "Dimensions", json!({ "Name": "D1" })).ok();
    let by = "(by 'boss', acting as 'kim') ";
    let entries = s.audited("db").split_off(before);
    let signed = entries.iter().find(|(_, _, d)| d.contains("Signed in with a password from ")).unwrap();
    assert!(signed.0 == "kim" && signed.2.starts_with(by), "{signed:?}");
    let made = entries.iter().find(|(_, o, _)| o == "D1").unwrap();
    assert_eq!((made.0.as_str(), made.2.as_str()), ("kim", &*format!("{by}Dimension created")));
    // By the cookie of that session, a run and a change set as well.
    let r = s.acting("boss", "kim", "GET", "ActiveUser", Value::Null);
    let cookie = cookie_of(r.ok());
    s.admin("POST", "Processes", json!({ "Name": "makes", "PrologProcedure": "DimensionCreate('D2');" }));
    s.admin("POST", "Processes", json!({ "Name": "makes later", "PrologProcedure": "DimensionCreate('D6');" }));
    s.admin("POST", "Processes", json!({ "Name": "starts", "PrologProcedure": "RunProcess('makes later');" }));
    s.rights("}ProcessSecurity", "G1", "makes:READ starts:READ");
    s.user("lee", &["G1", "DataAdmin"]);
    let lee = cookie_of(s.acting("boss", "lee", "GET", "ActiveUser", Value::Null).ok());
    let before = s.audited("db").len();
    s.with(&lee, "POST", &act("Processes('makes')", "Execute"), json!({})).ok();
    let set = s.batch(&cookie, &[("g", "POST", "Dimensions", json!({ "Name": "D3" }))]);
    assert!(set[0].0 < 300, "{set:?}");
    // (A run on a thread of its own, which the request does not wait for.)
    s.with(&lee, "POST", &act("Processes('starts')", "Execute"), json!({})).ok();
    let later = || s.audited("db").into_iter().find(|(_, o, _)| o == "D6");
    (0..400).take_while(|_| later().is_none()).for_each(|_| std::thread::sleep(std::time::Duration::from_millis(25)));
    assert_eq!(later().unwrap().2, "(by 'boss', acting as 'lee') Dimension created");
    let refused = s.with(&cookie, "POST", "Groups", json!({ "Name": "G9" }));
    assert!(refused.status >= 400, "{}", refused.text);
    let entries = s.audited("db").split_off(before);
    let said = |user: &str, what: &str| entries.iter().any(|(u, _, d)| u == user && d == what);
    assert!(said("lee", "(by 'boss', acting as 'lee') Dimension created"), "{entries:?}");
    assert!(said("kim", &format!("{by}Dimension created")), "{entries:?}");
    assert!(said("kim", &format!("{by}Refused: POST Groups")), "{entries:?}");
    // The user themselves, and the administrator as nobody else.
    let before = s.audited("db").len();
    s.by("kim", "POST", "Dimensions", json!({ "Name": "D4" })).ok();
    s.by("boss", "POST", "Dimensions", json!({ "Name": "D5" })).ok();
    let entries = s.audited("db").split_off(before);
    assert!(entries.iter().all(|(_, _, d)| !d.contains("acting")), "{entries:?}");
    whole(&s);
}

/// Regression: who acts was said at the end of an entry, after text the sender
/// of a refused request chose: an ordinary user wrote there that an
/// administrator had made the request as them. It is said first, and how much
/// is kept of that text is not the sender's choice.
#[test]
fn nobody_writes_that_somebody_acted_as_them() {
    let s = started();
    s.user("kim", &["G1"]);
    let claims = "(by 'boss', acting as 'kim')";
    let cookie = s.session("kim", "pw");
    let before = s.audited("db").len();
    s.acting("kim", &format!("x {claims}"), "GET", "Cubes", Value::Null);
    s.acting("kim", &format!("{claims} Refused: x"), "GET", "Cubes", Value::Null);
    s.acting("kim", &"y".repeat(40_000), "GET", "Cubes", Value::Null);
    let set = s.batch(&cookie, &[("g", "POST", &format!("Groups?x= {claims}"), json!({ "Name": "G9" }))]);
    assert!(set[0].0 >= 400, "{set:?}");
    s.with(&cookie, "POST", &format!("Groups?x=%20{}", claims.replace(' ', "%20")), json!({ "Name": "G9" }));
    let entries = s.audited("db").split_off(before);
    assert!(entries.iter().filter(|(_, _, d)| d.contains(claims)).count() >= 3, "{entries:?}");
    for (user, object, said) in &entries {
        assert!(user == "kim" && said.starts_with("Refused: "), "{said}");
        assert!(object.chars().count() <= 1010 && said.chars().count() <= 1100, "{} characters", said.len());
    }
    whole(&s);
}

#[test]
fn a_change_of_a_logger_or_the_configuration_is_in_the_audit_log() {
    let s = started();
    s.user("op", &["OperationsAdmin"]);
    s.sign_in("op", "pw");
    let before = s.audited("db").len();
    // (The event log does not run in the tests: a switch does without it.)
    s.by("op", "PATCH", "Loggers('SalTyDB.Diagnostics.Rules')", json!({ "Level": "Off" }));
    let loggers = s.get("op", "Loggers");
    let switches: Vec<String> = names(&loggers.body["value"]);
    let switch = switches
        .iter()
        .rev()
        .find(|n| s.by("op", "PATCH", &format!("Loggers('{n}')"), json!({ "Level": "Off" })).status == 204);
    let switch = switch.unwrap_or_else(|| panic!("no logger could be set: {switches:?}"));
    let entries = s.audited("db").split_off(before);
    assert!(entries.iter().any(|e| *e == ("op".into(), switch.clone(), "Level set to Off".into())), "{entries:?}");
    s.by("op", "PATCH", "ActiveConfiguration", json!({ "Server": { "BatchParallelReads": 3 } })).ok();
    let last = s.audited("db").pop().unwrap();
    assert_eq!((last.0.as_str(), last.1.as_str()), ("op", "Server.BatchParallelReads"));
    assert!(last.2.ends_with(" to 3"), "{last:?}");
}

/// The configuration that can change is the whole server's: an operator of a
/// database that is not its default one changes none of it, and reads it.
#[test]
fn the_configuration_is_changed_from_the_default_database_alone() {
    let s = Server::start(&["one", "two"], |_| {});
    let body = json!({ "Server": { "BatchParallelReads": 2 } });
    s.user("op", &["OperationsAdmin"]);
    s.user("op@two", &["OperationsAdmin"]);
    s.by("op@two", "PATCH", "ActiveConfiguration", body.clone()).refused(403, "63");
    s.by("Admin@two", "PATCH", "ActiveConfiguration", body.clone()).refused(403, "63");
    let read = |who: &str| s.get(who, "ActiveConfiguration/Server/BatchParallelReads").body["value"].clone();
    assert_ne!(read("op@two"), json!(2));
    s.by("op", "PATCH", "ActiveConfiguration", body).ok();
    assert_eq!((read("op"), read("op@two")), (json!(2), json!(2)));
}
