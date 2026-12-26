//! What is deleted with an object and what a lock keeps from it: locked
//! dimensions and cubes, the cubes that restrict a cube's cells, and those
//! left from before that restrict nothing.

use super::kit::*;
use saltydb_core::ops::LockTarget;
use saltydb_core::Op;
use serde_json::{json, Value};

const CELLS: &str = "}CellSecurity_C";
const OVERLAY: &str = "}SecurityOverlayGlobal_C";

fn there(s: &Server, at: &str) -> bool {
    s.get(ADMIN, &format!("{at}?$select=Name")).status == 200
}

fn guards(s: &Server) -> [bool; 2] {
    [CELLS, OVERLAY].map(|c| there(s, &at_cube(c)))
}

fn cube_of(name: &str, dims: &[&str]) -> Value {
    let binds: Vec<String> = dims.iter().map(|d| format!("Dimensions('{d}')")).collect();
    json!({ "Name": name, "Dimensions@odata.bind": binds })
}

fn completed(r: &Answer) -> bool {
    r.body["ProcessExecuteStatusCode"] == "CompletedSuccessfully"
}

/// Runs a process as a user, an administrator or not, who may: one without
/// security access.
fn ran(s: &Server, who: &str, code: &str) -> bool {
    s.by(ADMIN, "DELETE", "Processes('Do')", Value::Null);
    s.admin("POST", "Processes", json!({ "Name": "Do", "PrologProcedure": code }));
    s.rights("}ProcessSecurity", "G2", "Do:READ");
    let r = s.by(who, "POST", &act("Processes('Do')", "ExecuteWithReturn"), Value::Null);
    completed(r.ok())
}

/// [`started`] with a data administrator `da`, and a cube `Side` beside `C`.
fn staffed() -> Server {
    let s = started();
    s.group("G2");
    s.user("da", &["DataAdmin", "G2"]);
    s.cube("Side", &["A", "M"]);
    s
}

/// [`staffed`], cell `a, v` of `C` and of `Side` hidden from `G1` and `b, v`
/// locked by the overlay of each.
fn guarded() -> Server {
    let s = staffed();
    for c in ["C", "Side"] {
        s.run(&format!(
            "CellSecurityCubeCreate('{c}', '1:1'); CellSecurityPut('NONE', '{c}', 'a', 'v', 'G1');
             SecurityOverlayCreateGlobalDefault('{c}', '1:1'); SecurityOverlayGlobalLockCell(1, '{c}', 'b', 'v');"
        ));
    }
    s.put("Side", &["a", "v"], 7);
    held(&s, "C");
    held(&s, "Side");
    s
}

/// The two restrictions of [`guarded`] hold.
#[track_caller]
fn held(s: &Server, cube: &str) {
    assert_eq!(s.cell_of("u1", cube, &[("A", "a"), ("M", "v")]), Value::Null, "{cube}");
    s.write("u1", cube, &["b", "v"], 1).refused(400, "149");
}

/// None is left: neither cube is there, nor holds for a new `C`.
#[track_caller]
fn unguarded(s: &Server) {
    assert_eq!(guards(s), [false, false]);
    if !there(s, "Cubes('C')") {
        s.cube("C", &["A", "M"]);
    }
    s.put("C", &["a", "v"], 3);
    assert_eq!(s.cell_of("u1", "C", &[("A", "a"), ("M", "v")]), json!(3));
    s.write("u1", "C", &["b", "v"], 1).ok();
    held(s, "Side");
}

// ----- locks -----

#[test]
fn a_locked_dimension_is_deleted_by_no_road_until_it_is_unlocked() {
    let s = staffed();
    s.user("boss", &["ADMIN"]);
    for d in ["D", "E", "F"] {
        s.dim(d, "x y", "");
    }
    s.attribute("D", "Colour", "String");
    s.by("boss", "POST", &act("Dimensions('D')", "Lock"), Value::Null).ok();
    let destroy = |d: &str| format!("DimensionDestroy('{d}');");
    for who in ["boss", "da", ADMIN] {
        s.by(who, "DELETE", "Dimensions('D')", Value::Null).refused(400, "67");
        assert!(!ran(&s, who, &destroy("D")), "{who}");
        let cookie = s.session(who, "pw");
        let r = s.batch(
            &cookie,
            &[("g", "DELETE", "Dimensions('E')", Value::Null), ("g", "DELETE", "Dimensions('D')", Value::Null)],
        );
        assert!(r.iter().any(|(status, b)| *status == 400 && b["error"]["code"] == "67"), "{r:?}");
        assert!(there(&s, "Dimensions('D')") && there(&s, "Dimensions('E')"), "{who}");
        assert_eq!(s.names(ADMIN, &format!("{}/Elements", hier("D"))), ["x", "y"]);
    }
    // (Whoever may not delete a dimension at all is told that.)
    s.by("u1", "DELETE", "Dimensions('D')", Value::Null).refused(400, "63");
    // One that is not locked is deleted all the same.
    s.by("da", "DELETE", "Dimensions('E')", Value::Null).ok();
    assert!(ran(&s, "da", &destroy("F")));
    // And the locked one once unlocked, in the same change set too.
    let cookie = s.session("boss", "pw");
    let unlock = act("Dimensions('D')", "Unlock");
    let r = s.batch(&cookie, &[("g", "POST", &unlock, json!({})), ("g", "DELETE", "Dimensions('D')", Value::Null)]);
    assert!(r.iter().all(|(status, _)| *status < 300), "{r:?}");
    assert!(["D", "E", "F"].iter().all(|d| !there(&s, &format!("Dimensions('{d}')"))));
}

#[test]
fn a_dimension_is_not_deleted_with_its_attributes_locked() {
    let s = started();
    s.dim("D", "x y", "");
    s.attribute("D", "Colour", "String");
    let attributes = "}ElementAttributes_D";
    for at in [at_cube(attributes), format!("Dimensions('{}')", in_address(attributes))] {
        s.admin("POST", &act(&at, "Lock"), Value::Null);
        assert_eq!(s.by(ADMIN, "DELETE", "Dimensions('D')", Value::Null).status, 400, "{at}");
        assert!(there(&s, "Dimensions('D')"));
        s.admin("POST", &act(&at, "Unlock"), Value::Null);
    }
    s.admin("DELETE", "Dimensions('D')", Value::Null);
}

#[test]
fn a_locked_cube_is_deleted_by_no_road_until_it_is_unlocked() {
    let s = guarded();
    s.admin("POST", &act("Cubes('C')", "Lock"), Value::Null);
    for who in ["da", ADMIN] {
        s.by(who, "DELETE", "Cubes('C')", Value::Null).refused(400, "146");
        assert!(!ran(&s, who, "CubeDestroy('C');"), "{who}");
        s.in_change_set(who, "DELETE", "Cubes('C')", Value::Null).refused(400, "146");
        assert!(there(&s, "Cubes('C')"));
    }
    assert_eq!((s.cell("a", "v"), guards(&s)), (json!(10), [true, true]));
    s.admin("POST", &act("Cubes('C')", "Unlock"), Value::Null);
    // Nor with a cube that goes with it locked.
    s.admin("POST", &act(&at_cube(CELLS), "Lock"), Value::Null);
    s.by("da", "DELETE", "Cubes('C')", Value::Null).refused(400, "146").silent_of("CellSecurity");
    assert!(there(&s, "Cubes('C')"));
    s.admin("POST", &act(&at_cube(CELLS), "Unlock"), Value::Null);
    s.by("da", "DELETE", "Cubes('C')", Value::Null).ok();
    unguarded(&s);
}

// ----- the cubes that restrict a cube's cells -----

#[test]
fn a_cubes_restrictions_are_deleted_with_it_by_whoever_deletes_it() {
    // (The data administrator may delete no security cube by itself.)
    for road in ["address", "process", "change set"] {
        let s = guarded();
        s.by("da", "DELETE", &at_cube(CELLS), Value::Null).refused(400, "63");
        match road {
            "address" => assert_eq!(s.by("da", "DELETE", "Cubes('c')", Value::Null).status, 204),
            "process" => assert!(ran(&s, "da", "CubeDestroy('C');")),
            _ => assert_eq!(s.in_change_set("da", "DELETE", "Cubes('C')", Value::Null).status, 204),
        }
        assert!(!there(&s, "Cubes('C')"), "{road}");
        let listed = s.names(ADMIN, "Cubes");
        assert!(listed.iter().all(|c| c != CELLS && c != OVERLAY), "{road}: {listed:?}");
        assert_eq!(guards(&s), [false, false], "{road}");
        let s = s.restarted();
        unguarded(&s);
    }
}

#[test]
fn a_cube_made_again_in_one_change_is_not_restricted_as_the_one_before() {
    // By a process, and by a change set; over other dimensions too.
    let s = guarded();
    s.run("CubeDestroy('C'); CubeCreate('C', 'A', 'M');");
    unguarded(&s);
    let s = guarded();
    s.dim("Y", "y1 y2", "");
    let cookie = s.session(ADMIN, "pw");
    let r = s.batch(
        &cookie,
        &[("g", "DELETE", "Cubes('C')", Value::Null), ("g", "POST", "Cubes", cube_of("C", &["Y", "M"]))],
    );
    assert!(r.iter().all(|(status, _)| *status < 300), "{r:?}");
    assert_eq!(guards(&s), [false, false]);
    s.write("u1", "C", &["y1", "v"], 4).ok();
    // Its cell security is made again in the same run, over the new ones.
    s.run("CubeDestroy('C'); CubeCreate('C', 'A', 'Y'); CubeCreate('}CellSecurity_C', 'Y', '}Groups');");
    assert_eq!(guards(&s), [true, false]);
    held(&s, "Side");
}

#[test]
fn a_cubes_deletion_undone_leaves_its_restrictions_as_they_were() {
    let s = guarded();
    let cookie = s.session("da", "pw");
    let r = s.batch(
        &cookie,
        &[("g", "DELETE", "Cubes('C')", Value::Null), ("g", "DELETE", "Cubes('Nowhere')", Value::Null)],
    );
    assert!(r.iter().any(|(status, _)| *status == 404), "{r:?}");
    ran(&s, "da", "CubeDestroy('C'); ProcessRollback;");
    assert_eq!((s.cell("a", "v"), guards(&s)), (json!(10), [true, true]));
    held(&s, "C");
    let s = s.restarted();
    held(&s, "C");
}

#[test]
fn the_audit_log_says_that_a_cubes_restrictions_were_deleted() {
    let s = started_with(|d| d.engine.audit_log = true);
    s.cells("G1", &[("a", "v", "NONE")]);
    s.admin("DELETE", "Cubes('C')", Value::Null);
    let r = s.get(ADMIN, "AuditLogEntries");
    let deleted = |cube: &str| {
        let entries = r.body["value"].as_array().unwrap();
        entries.iter().any(|e| e["ObjectName"] == cube && e["Description"].as_str().unwrap().contains("deleted"))
    };
    assert!(deleted("C") && deleted(CELLS) && !deleted("M"), "{}", r.text);
}

// ----- a cube beside a cell security of before -----

#[test]
fn a_cube_that_an_old_cell_security_does_not_fit_is_not_made() {
    let s = staffed();
    s.dim("Y", "y1 y2", "");
    for (old, dims) in [("}CellSecurity_K", vec!["Y", "}Groups"]), ("}CellSecurity_L", vec!["A", "Y", "}Groups"])] {
        s.cube(old, &dims);
        let cube = &old[14..];
        let refused = s.by("da", "POST", "Cubes", cube_of(cube, &["A", "M"]));
        assert_eq!(refused.status, 400, "{}", refused.text);
        let said = refused.body["error"]["message"].as_str().unwrap();
        assert!(said.contains(&format!("delete '{old}' first")), "{said}");
        assert_eq!(s.in_change_set("da", "POST", "Cubes", cube_of(cube, &["A", "M"])).status, 400);
        assert!(!ran(&s, "da", &format!("CubeCreate('{cube}', 'A', 'M');")));
        assert!(!there(&s, &format!("Cubes('{cube}')")));
    }
    // One that it fits is made, and is restricted by it.
    s.put("}CellSecurity_K", &["y1", "G1"], "NONE");
    s.by("da", "POST", "Cubes", cube_of("K", &["A", "Y"])).ok();
    s.write("u1", "K", &["a", "y1"], 1).refused(400, "149");
    s.write("u1", "K", &["a", "y2"], 1).ok();
    // And the other once the old one is deleted, in one change too.
    let cookie = s.session(ADMIN, "pw");
    let old = at_cube("}CellSecurity_L");
    let r = s.batch(&cookie, &[("g", "DELETE", &old, Value::Null), ("g", "POST", "Cubes", cube_of("L", &["A", "M"]))]);
    assert!(r.iter().all(|(status, _)| *status < 300), "{r:?}");
    s.write("u1", "L", &["a", "v"], 1).ok();
}

/// A log of before in which a locked dimension and a locked cube were
/// deleted, a cube without its cell security, and another cube made beside
/// that, opens as it was.
#[test]
fn a_log_of_deletions_that_are_refused_now_opens() {
    let s = started();
    s.dim("D", "x y", "");
    s.dim("Y", "y1 y2", "");
    s.cube("Side", &["A", "M"]);
    s.cells("G1", &[("a", "v", "NONE")]);
    {
        let db = s.registry.databases().next().unwrap().clone();
        let lock = |target| Op::SetLock { target, owner: Some("ann".into()) };
        let ops = [
            lock(LockTarget::Dimension("D".into())),
            lock(LockTarget::Cube("Side".into())),
            Op::DeleteDimension { name: "D".into() },
            Op::DeleteCube { name: "Side".into() },
            Op::DeleteCube { name: "C".into() },
            Op::CreateCube { name: "C".into(), dimensions: vec!["Y".into(), "M".into()] },
        ];
        for op in ops {
            db.apply_catalog_entry(db.last_lsn() + 1, 1_700_000_000_000_000, &[op]).unwrap().unwrap();
        }
    }
    let s = s.restarted();
    assert!(!there(&s, "Dimensions('D')") && !there(&s, "Cubes('Side')"));
    assert!(there(&s, "Cubes('C')") && there(&s, &at_cube(CELLS)));
    // Deleted now, its cell security goes with it.
    s.admin("DELETE", "Cubes('C')", Value::Null);
    assert_eq!(guards(&s), [false, false]);
}

// ----- security cubes of a wrong shape from before -----

#[derive(Clone, Default)]
struct Logged(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Logged {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The server started again, and what it logged of each cube as it opened
/// its databases (in the form of its event log, that `MessageLogEntries`
/// reads: an operator of a database is shown the lines that name it).
fn reopened(s: Server) -> (Server, Vec<Value>) {
    let written = Logged::default();
    let to = written.clone();
    let subscriber = tracing_subscriber::fmt().json().with_writer(move || to.clone()).finish();
    // (Two subscribers: see `logged` in `cluster/tests.rs`.)
    let _beside = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let s = tracing::subscriber::with_default(subscriber, || s.restarted());
    let text = String::from_utf8(written.0.lock().unwrap().clone()).unwrap();
    let lines = text.lines().map(|l| serde_json::from_str::<Value>(l).unwrap());
    (s, lines.filter(|l| !l["fields"]["cube"].is_null()).collect())
}

#[test]
fn a_security_cube_of_a_wrong_shape_is_reported_as_its_database_opens() {
    let s = started();
    s.cells("G1", &[("b", "v", "NONE")]);
    let (s, lines) = reopened(s);
    assert_eq!(lines, Vec::<Value>::new());
    assert_eq!(s.admin("POST", "saltydb.AccessReview", json!({})).body["Problems"], json!([]));
    // As a log of before holds them: applied, not asked about.
    s.dim("Y", "y1 y2", "");
    s.cube("D", &["A", "M"]);
    let dims = |d: &[&str]| d.iter().map(|d| d.to_string()).collect::<Vec<_>>();
    {
        let db = s.registry.databases().next().unwrap().clone();
        let make = |name: &str, d: &[&str]| Op::CreateCube { name: name.into(), dimensions: dims(d) };
        let ops = [make("}CubeSecurity", &["}Groups", "}Cubes"]), make("}CellSecurity_D", &["A", "Y", "}Groups"])];
        db.apply_catalog_entry(db.last_lsn() + 1, 1_700_000_000_000_000, &ops).unwrap().unwrap();
    }
    let (s, lines) = reopened(s);
    let of = |cube: &str| {
        let line = lines.iter().find(|l| l["fields"]["cube"] == cube).unwrap_or_else(|| panic!("{cube}: {lines:?}"));
        assert_eq!((&line["level"], &line["fields"]["database"]), (&json!("WARN"), &json!("db")));
        line["fields"]["message"].as_str().unwrap().to_string()
    };
    assert_eq!(lines.len(), 2, "{lines:?}");
    let (turned, unfit) = (of("}CubeSecurity"), of("}CellSecurity_D"));
    assert!(turned.contains("are }Groups, }Cubes, not }Cubes, }Groups: rights are read by position"), "{turned}");
    assert!(unfit.contains("are A, Y, }Groups") && unfit.contains("it restricts nothing"), "{unfit}");
    // It is open as before, and an administrator's review names them.
    assert_eq!(s.cell("a", "v"), 10);
    let review = s.admin("POST", "saltydb.AccessReview", json!({}));
    let problems = review.body["Problems"].as_array().unwrap();
    let said: Vec<(&str, &str)> =
        problems.iter().map(|p| (p["Cube"].as_str().unwrap(), p["Message"].as_str().unwrap())).collect();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said.contains(&("}CubeSecurity", &*turned)) && said.contains(&("}CellSecurity_D", &*unfit)), "{said:?}");
    s.by("u1", "POST", "saltydb.AccessReview", json!({})).refused(400, "63");
    // Deleted and made again as it says, nothing is left to report.
    s.admin("DELETE", &at_cube("}CubeSecurity"), Value::Null);
    s.admin("DELETE", &at_cube("}CellSecurity_D"), Value::Null);
    s.cube("}CellSecurity_D", &["A", "}Groups"]);
    let (_s, lines) = reopened(s);
    assert_eq!(lines, Vec::<Value>::new());
}
