//! What is deleted with an object and what a lock keeps from it: locked
//! dimensions and cubes.

use super::kit::*;
use serde_json::{json, Value};

fn there(s: &Server, at: &str) -> bool {
    s.get(ADMIN, &format!("{at}?$select=Name")).status == 200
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
    let s = staffed();
    s.admin("POST", &act("Cubes('C')", "Lock"), Value::Null);
    for who in ["da", ADMIN] {
        s.by(who, "DELETE", "Cubes('C')", Value::Null).refused(400, "146");
        assert!(!ran(&s, who, "CubeDestroy('C');"), "{who}");
        s.in_change_set(who, "DELETE", "Cubes('C')", Value::Null).refused(400, "146");
        assert!(there(&s, "Cubes('C')"));
    }
    assert_eq!(s.cell("a", "v"), 10);
    s.admin("POST", &act("Cubes('C')", "Unlock"), Value::Null);
    s.by("da", "DELETE", "Cubes('C')", Value::Null).ok();
    assert!(!there(&s, "Cubes('C')"));
}
