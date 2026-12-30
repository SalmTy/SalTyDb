//! Ways round the rights that are closed: each asked of who used it, and of
//! a neighbour whose work it must not stop.

use super::kit::*;
use saltydb_server::config::SecurityMode;
use serde_json::{json, Value};

// ----- a page that has its own name lead here -----

/// Without security, a request is answered that was sent to this machine by
/// its own name alone, whatever its method: a page whose name leads here is
/// to the browser of this very site, reads and changes.
#[test]
fn a_database_without_security_answers_to_its_own_names() {
    let started = |origins: &[&str], open: bool| {
        let origins: Vec<String> = origins.iter().map(|o| o.to_string()).collect();
        Server::start_as(
            &["db", "kept"],
            |d| {
                if d.name == "db" {
                    d.security.mode = SecurityMode::None
                }
            },
            |c| {
                c.server.allowed_origins = origins;
                c.server.allow_unauthenticated_access = open;
            },
        )
    };
    let send = |s: &Server, db: &str, method: &str, headers: &[(&str, &str)]| {
        let body = if method == "GET" { &b""[..] } else { br#"{"Name":"D"}"# };
        s.plain(db, headers, method, "Dimensions", body)
    };
    let s = started(&[], false);
    let other = [("Host", "pages.example:8080"), ("Origin", "http://pages.example:8080")];
    let read = send(&s, "db", "GET", &other[..1]);
    read.refused(403, "278").silent_of("\"value\"");
    for set in ["Server.AllowedOrigins", "Security.Mode", "Server.AllowUnauthenticatedAccess", "pages.example:8080"] {
        assert!(read.text.contains(set), "the refusal says what to set: {}", read.text);
    }
    send(&s, "db", "POST", &other).refused(403, "278");
    for ours in ["localhost", "LOCALHOST:9", "127.0.0.1:1", "[::1]:8080"] {
        send(&s, "db", "GET", &[("Host", ours)]).ok();
    }
    send(&s, "db", "POST", &[]).ok();
    // Where users sign in, the name says nothing: no session is of it.
    assert_eq!(send(&s, "kept", "GET", &other[..1]).status, 401);
    let signed = [("Host", "pages.example"), ("Authorization", &*basic(ADMIN, "pw"))];
    send(&s, "kept", "GET", &signed).ok();
    // A name of the configuration, behind a proxy or in a container.
    let s = started(&["https://cubes.example"], false);
    send(&s, "db", "GET", &[("Host", "cubes.example")]).ok();
    send(&s, "db", "POST", &[("Host", "cubes.example"), ("Origin", "https://cubes.example")]).ok();
    send(&s, "db", "GET", &other[..1]).refused(403, "278");
    let s = started(&[], true);
    send(&s, "db", "GET", &other[..1]).ok();
}

// ----- an old session and the work it leaves behind -----

#[test]
fn an_old_session_saves_no_process_and_no_chore() {
    let s = started_with(|d| d.security.reauth_minutes = 5);
    let chore = |name: &str| json!({ "Name": name, "Active": false, "Frequency": "P1D", "StartTime": "2030-01-01T00:00Z", "Tasks": [] });
    s.admin("POST", "Processes", json!({ "Name": "p" }));
    s.admin("POST", "Chores", chore("c"));
    s.registry.age_sign_ins(std::time::Duration::from_secs(600));
    let cookie = |s: &Server| s.raw(ADMIN, &[], "GET", "ActiveUser", b"").status;
    assert_eq!(cookie(&s), 200, "the session goes on");
    let changes: [(&str, &str, Value); 7] = [
        ("POST", "Processes", json!({ "Name": "q" })),
        ("PATCH", "Processes('p')", json!({ "PrologProcedure": "x = 1;" })),
        ("POST", "Chores", chore("d")),
        ("PATCH", "Chores('c')", json!({ "Active": true })),
        ("POST", &act("Chores('c')", "Activate"), json!({})),
        ("POST", &act("Chores('c')", "SetServerLocalStartTime"), json!({ "StartDate": "2030-01-02" })),
        ("POST", "Chores('c')/Tasks", json!({ "Process@odata.bind": "Processes('p')" })),
    ];
    for (method, path, body) in &changes {
        s.by(ADMIN, method, path, body.clone()).refused(401, "278");
        s.in_change_set(ADMIN, method, path, body.clone()).refused(401, "278");
    }
    // Runs, and taking one away, as before.
    s.by(ADMIN, "POST", &act("Processes('p')", "Execute"), json!({})).ok();
    assert_eq!(s.get(ADMIN, "Chores('c')").body["Active"], json!(false));
    // With the password again, all of it.
    s.sign_out(ADMIN);
    for (method, path, body) in changes {
        s.by(ADMIN, method, path, body).ok();
    }
    s.registry.age_sign_ins(std::time::Duration::from_secs(600));
    s.by(ADMIN, "DELETE", "Chores('c')", Value::Null).ok();
}

// ----- a data administrator who acts as a user -----

#[test]
fn a_data_administrator_acting_as_a_user_writes_no_rights() {
    let s = started();
    s.user("da", &["DataAdmin"]);
    s.user("boss", &["ADMIN"]);
    s.user("kim", &["G1"]);
    s.users_open_to("G1");
    s.rights("}CubeSecurity", "G1", "C:WRITE }ClientGroups:WRITE }CubeSecurity:WRITE");
    let right = |cube: &str, at: [&str; 2], value: &str| {
        (act(&at_cube(cube), "Update"), json!({ "Cells": [{ "Tuple": at }], "Value": value }))
    };
    let writes = [
        right("}ClientGroups", ["da", "ADMIN"], "ADMIN"),
        right("}ClientGroups", ["kim", "ADMIN"], "ADMIN"),
        right("}CubeSecurity", ["C", "G1"], "NONE"),
    ];
    for (path, body) in &writes {
        let r = s.acting("da", "kim", "POST", path, body.clone());
        assert!(r.status == 400 && r.code() == "63", "{path}: {} {}", r.status, r.text);
    }
    assert_eq!(s.get("da", "ActiveUser/Groups").text.matches("ADMIN").count(), 0);
    // What the user may write otherwise, as before; and the user themselves
    // and an administrator who acts as them, the rights too.
    let cell = json!({ "Cells": [{ "Tuple": ["a", "v"] }], "Value": 3 });
    s.acting("da", "kim", "POST", &act("Cubes('C')", "Update"), cell).ok();
    let (path, body) = right("}CubeSecurity", ["C", "G1"], "READ");
    s.by("kim", "POST", &path, body.clone()).ok();
    s.acting("boss", "kim", "POST", &path, body).ok();
}

/// Nor by a process the user may run: its security access is the user's to
/// use, not that of who acts as them.
#[test]
fn a_data_administrator_acting_as_a_user_runs_no_process_that_gives_rights() {
    let s = started();
    s.user("da", &["DataAdmin"]);
    s.user("boss", &["ADMIN"]);
    let process = |name: &str, to: &str| {
        json!({ "Name": name, "HasSecurityAccess": true,
        "PrologProcedure": format!("AssignClientToGroup('{to}', 'ADMIN');") })
    };
    s.user("ivy", &["G1"]);
    s.admin("POST", "Processes", process("raise", "da"));
    s.admin("POST", "Processes", process("raise ivy", "ivy"));
    s.rights("}ProcessSecurity", "G1", "raise:READ");
    s.put("}ProcessSecurity", &["raise ivy", "G1"], "READ");
    let run = |who: &str, name: &str| {
        s.acting(who, "u1", "POST", &act(&format!("Processes('{name}')"), "Execute"), json!({}))
    };
    assert_eq!(run("da", "raise").status, 400);
    assert!(!s.get(ADMIN, "Users('da')/Groups").text.contains("ADMIN"));
    s.by("u1", "POST", &act("Processes('raise%20ivy')", "Execute"), json!({})).ok();
    assert!(s.get(ADMIN, "Users('ivy')/Groups").text.contains("ADMIN"), "the user's own run");
    s.admin("PATCH", "Users('ivy')", json!({ "Groups@odata.bind": ["Groups('G1')"] }));
    run("boss", "raise%20ivy").ok();
    assert!(s.get(ADMIN, "Users('ivy')/Groups").text.contains("ADMIN"), "by an administrator");
}

// ----- the database's own files -----

/// A process reads, writes and deletes no file of the database in the
/// folder it may use, by any road to it; its own files there it does.
#[test]
fn a_process_does_not_reach_the_databases_files() {
    for anywhere in [false, true] {
        let s = Server::start(&["db", "other"], |d| d.processes.allow_files_outside_directory = anywhere);
        s.dim("A", "a", "");
        let folder = s.folder("db");
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::hard_link(folder.join("audit.ndjson"), folder.join("copy.txt")).unwrap();
        let log = std::fs::read(folder.join("audit.ndjson")).unwrap();
        let mut roads: Vec<String> = [
            "audit.ndjson",
            "AUDIT.ndjson",
            "sub/../audit.ndjson",
            "./audit.ndjson",
            "copy.txt",
            "txlog-00000000000000000001.sdtl",
            "database.lock",
        ]
        .map(String::from)
        .to_vec();
        roads.push(folder.join("audit.ndjson").display().to_string());
        if anywhere {
            roads.push(s.folder("other").join("audit.ndjson").display().to_string());
        }
        let lost = |road: &str| {
            let now = std::fs::read(folder.join("audit.ndjson")).unwrap_or_default();
            assert!(now.starts_with(&log), "{road}: the audit log was changed");
            assert!(s.folder("other").join("audit.ndjson").is_file(), "{road}");
            assert!(folder.join("copy.txt").is_file(), "{road}");
        };
        for road in &roads {
            s.unsaved(ADMIN, &format!("ASCIIOutput('{road}', 'x');"));
            lost(road);
            s.unsaved(ADMIN, &format!("ASCIIDelete('{road}');"));
            lost(road);
            let read = json!({ "Process": { "Name": "t",
                "DataSource": { "Type": "ASCII", "dataSourceNameForServer": road, "asciiDelimiterType": "Character", "asciiDelimiterChar": "," },
                "Variables": [{ "Name": "V1", "Type": "String", "Position": 1, "StartByte": 0, "EndByte": 0 }],
                "DataProcedure": "ASCIIOutput('taken.txt', V1);" } });
            let told = s.by(ADMIN, "POST", "ExecuteProcessWithReturn?$expand=*", read);
            assert!(!folder.join("taken.txt").exists(), "{road} was read");
            assert_eq!(told.body["ProcessExecuteStatusCode"], "Aborted", "{road}: {}", told.text);
            // (It is told from a file that is not there.)
            let log = told.body["ErrorLogFile"]["Filename"].as_str().unwrap_or_default().to_string();
            let log = s.get(ADMIN, &format!("ErrorLogFiles('{log}')/Content")).text;
            assert!(log.contains("Unable to open data source") && log.contains("database's own files"), "{log}");
        }
        // Files of a folder that has a name the database uses too.
        s.run("ASCIIOutput('runs/2026-12/sales.csv', 'mine');");
        assert!(folder.join("runs/2026-12/sales.csv").is_file());
        // Its own files, as before.
        s.run("ASCIIOutput('audit.csv', 'mine'); ASCIIOutput('sub/audit.ndjson.txt', 'mine');");
        assert!(std::fs::read_to_string(folder.join("audit.csv")).unwrap().contains("mine"));
        s.run("ASCIIDelete('audit.csv'); IF(FileExists('sub/audit.ndjson.txt') = 0); ProcessError; ENDIF;");
        assert!(!folder.join("audit.csv").exists());
    }
}

/// Regression: what is closed in the data folder was open in the folder of its
/// backups, last night's copy of it.
#[test]
fn a_process_does_not_reach_the_backups() {
    let root = tempfile::tempdir().unwrap();
    let s = Server::start(&["db"], |d| {
        d.processes.allow_files_outside_directory = true;
        d.storage.backup_directory = Some(root.path().join("backups"));
    });
    let backup = s.registry.get("db").unwrap().backup().unwrap().path;
    let files = || -> Vec<_> { std::fs::read_dir(&backup).unwrap().flatten().map(|e| e.path()).collect() };
    let own: Vec<_> = files().into_iter().filter(|f| f.is_file()).collect();
    assert!(own.len() >= 3, "{own:?}");
    for file in &own {
        let held = std::fs::read(file).unwrap();
        s.unsaved(ADMIN, &format!("ASCIIOutput('{}', 'x');", file.display()));
        s.unsaved(ADMIN, &format!("ASCIIDelete('{}');", file.display()));
        assert!(std::fs::read(file).ok() == Some(held), "{}", file.display());
    }
    // What is beside them is not the database's.
    let mine = root.path().join("backups").join("list.csv");
    s.run(&format!("ASCIIOutput('{}', 'mine');", mine.display()));
    assert!(mine.is_file());
}

// ----- what an answer tells -----

/// The lines of a run's error log (records, element names) are for who may
/// read the log.
#[test]
fn a_failed_run_shows_its_lines_to_administrators() {
    let s = secretum();
    s.admin("POST", "Processes", json!({ "Name": "fails", "PrologProcedure": "LogOutput('INFO', 'x'); CellPutN(1, 'D', 'Secretum', 'not there'); ProcessError;" }));
    s.admin("POST", "Processes", json!({ "Name": "}Drill_fails", "PrologProcedure": "CellPutN(1, 'D', 'Secretum', 'not there'); ProcessError;" }));
    s.rights("}ProcessSecurity", "G1", "fails:READ }Drill_fails:READ");
    let run = act("Processes('fails')", "Execute");
    let drill = json!({ "DrillthroughProcess@odata.bind": "Processes('}Drill_fails')", "Parameters": [] });
    let told = s.by("u1", "POST", &run, json!({}));
    told.silent_of("not there").silent_of("Secretum");
    assert_eq!((told.status, told.body["error"]["message"].as_str()), (400, Some("ProcessAborted")), "{}", told.text);
    assert!(told.text.contains("ProcessError_"), "which log it is: {}", told.text);
    let told = s.by("u1", "POST", "ExecuteRelationalDrillthrough", drill.clone());
    told.silent_of("not there").silent_of("Secretum");
    assert_eq!(told.status, 400, "{}", told.text);
    for r in [s.by(ADMIN, "POST", &run, json!({})), s.by(ADMIN, "POST", "ExecuteRelationalDrillthrough", drill)] {
        assert!(r.status == 400 && r.text.contains("not there"), "{}", r.text);
    }
}

#[test]
fn what_a_cube_is_made_of_is_for_who_changes_the_model() {
    let s = started();
    s.user("da", &["DataAdmin"]);
    s.rules("C", "['w'] = N: ['v'] * 2;");
    for action in ["StorageAdvice", "RuleWarnings"] {
        let path = format!("Cubes('C')/saltydb.{action}");
        s.by("u1", "POST", &path, json!({})).refused(400, "63").silent_of("Dimensions");
        s.by("da", "POST", &path, json!({})).ok();
        s.by(ADMIN, "POST", &path, json!({})).ok();
    }
    assert_eq!(s.cell_of("u1", "C", &[("A", "a"), ("M", "w")]), json!(20), "the cube itself as before");
}

/// A user an administrator enables signs in at once, whatever was sent under
/// the name while it was disabled. (That it is held off meanwhile, as any name
/// is, is asked in the server's `auth::outage_tests`: no answer shows it.)
#[test]
fn a_user_enabled_again_signs_in_at_once() {
    let s = started();
    s.user("gone", &["G1"]);
    s.admin("PATCH", "Users('gone')", json!({ "Enabled": false }));
    (0..9).for_each(|_| assert_eq!(s.sign_in("gone", "pw").status, 401));
    s.put("}ClientProperties", &["gone", "IsDisabled"], 0);
    s.sign_in("gone", "pw").ok();
}

// ----- security that would hold nothing -----

#[test]
fn cell_security_of_a_control_cube_is_refused() {
    let s = started();
    s.rights("}CubeSecurity", "G1", "C:WRITE");
    let make = |name: &str, dims: &[&str]| {
        let binds: Vec<String> = dims.iter().map(|d| format!("Dimensions('{d}')")).collect();
        s.by(ADMIN, "POST", "Cubes", json!({ "Name": name, "Dimensions@odata.bind": binds }))
    };
    let r = make("}CellSecurity_}ClientGroups", &["}Clients", "}Groups"]);
    assert!(r.status == 400 && r.text.contains("control cube"), "{} {}", r.status, r.text);
    s.attribute("A", "Code", "String");
    assert_eq!(make("} cellsecurity _}ElementAttributes_A", &["A", "}Groups"]).status, 400);
    let r = s.unsaved(ADMIN, "CellSecurityCubeCreate('}CubeSecurity', '1:0');");
    assert!(r.body["ProcessExecuteStatusCode"] != "CompletedSuccessfully", "{}", r.text);
    s.unsaved(ADMIN, "SecurityOverlayCreateGlobalDefault('}CubeSecurity', '1:0');");
    let cubes = s.names(ADMIN, "Cubes?$select=Name");
    assert!(!cubes.iter().any(|c| c.contains("SecurityOverlayGlobal") || c.contains("}CellSecurity_")), "{cubes:?}");
    s.cells("G1", &[("a", "v", "READ")]);
    let problems = || s.admin("POST", "saltydb.AccessReview", json!({})).body["Problems"].clone();
    assert_eq!(problems(), json!([]));
    // One of before (as a log holds it): it stays, and the review names it.
    let old = saltydb_core::Op::CreateCube {
        name: "}CellSecurity_}ClientGroups".into(),
        dimensions: vec!["}Clients".into(), "}Groups".into()],
    };
    let db = s.registry.get("db").unwrap();
    db.apply_catalog_entry(db.last_lsn() + 1, 1_700_000_000_000_000, &[old]).unwrap().unwrap();
    let found = problems();
    assert_eq!((found.as_array().unwrap().len(), &found[0]["Cube"]), (1, &json!("}CellSecurity_}ClientGroups")));
    assert!(found[0]["Message"].as_str().unwrap().contains("it restricts nothing"), "{found}");
    s.admin("DELETE", &at_cube("}CellSecurity_}ClientGroups"), Value::Null);
    assert_eq!(problems(), json!([]));
}

// ----- a name forgotten -----

#[test]
fn a_user_of_another_database_is_not_forgotten() {
    let s = Server::start(&["one", "two"], |_| {});
    s.user("ann@two", &[]);
    s.user("bob", &[]);
    let forget = |who: &str, name: &str| s.by(who, "POST", "saltydb.ForgetUser", json!({ "Name": name }));
    let r = forget(ADMIN, "Ann");
    assert!(r.status == 400 && r.text.contains("'two'"), "{} {}", r.status, r.text);
    s.by(ADMIN, "DELETE", "Users('bob')", Value::Null).ok();
    forget(ADMIN, "bob").ok();
    s.by("Admin@two", "DELETE", "Users('ann')", Value::Null).ok();
    forget("Admin@two", "ann").ok();
}
