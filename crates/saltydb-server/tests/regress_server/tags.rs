//! `If-None-Match`: a read is told that what its client has is still good
//! (`304`) only where the same request of the same user is answered as it
//! was: after a change of anything the answer shows, or for another user,
//! the answer is given.

use super::*;

const A: &str = "Dimensions('A')/Hierarchies('A')";

/// The cookie of `user`'s session (signed in once a test).
fn session(s: &Server, user: &str) -> String {
    thread_local! {
        static OPEN: std::cell::RefCell<std::collections::HashMap<(String, String), String>> = Default::default();
    }
    let key = (s.base.clone(), user.to_string());
    if let Some(cookie) = OPEN.with(|o| o.borrow().get(&key).cloned()) {
        return cookie;
    }
    let a = s.by(user, "GET", "ActiveUser?$select=Name", Value::Null);
    let cookie = a.header("Set-Cookie").expect("a session").split(';').next().unwrap().to_string();
    OPEN.with(|o| o.borrow_mut().insert(key, cookie.clone()));
    cookie
}

/// An answer as `user` reads it, and its tag (none: "").
fn read(s: &Server, user: &str, path: &str) -> (String, String) {
    let a = s.send("GET", path, &[("Cookie", &session(s, user))], &Value::Null);
    assert_eq!(a.status, 200, "{path}: {}", a.text);
    let tag = a.header("ETag").expect("a tag").to_string();
    (a.text, tag)
}

/// Whether `user` is told that the answer of `tag` is still good.
#[track_caller]
fn known(s: &Server, user: &str, path: &str, tag: &str) -> bool {
    let a = s.send("GET", path, &[("Cookie", &session(s, user)), ("If-None-Match", tag)], &Value::Null);
    assert!(a.status == 200 || a.status == 304, "{path}: {} {}", a.status, a.text);
    a.status == 304
}

/// Cube C, users u1 (G1) and u2 (G2), a text attribute Note of A, and
/// element security of A: G1 reads all but c, G2 all.
fn noted() -> Server {
    let s = guarded();
    admin(&s, "POST", &format!("{A}/ElementAttributes"), json!({ "Name": "Note", "Type": "String" }));
    admin(&s, "POST", "Cubes", cube("}ElementSecurity_A", &["A", "}Groups"]));
    for e in ["Tot", "a", "b", "c"] {
        for g in ["G1", "G2"] {
            right(&s, "%7DElementSecurity_A", e, g, if e == "c" && g == "G1" { "NONE" } else { "READ" });
        }
    }
    s
}

fn note(s: &Server, element: &str, text: &str) {
    right(s, "%7DElementAttributes_A", element, "Note", text);
}

/// A listing of elements, of an element's components, and a hierarchy
/// with its elements: after an attribute's value, an element right or the
/// structure changed, and for a user of other rights, each is answered.
#[test]
fn a_listing_that_changed_is_answered_again() {
    let s = noted();
    let listing = format!("{A}/Elements");
    let paths = [
        listing.clone(),
        format!("{listing}?$select=Name,Attributes"),
        format!("{listing}?$filter=Attributes/Note eq 'x'"),
        format!("{listing}('Tot')/Components"),
        format!("{A}?$expand=Elements"),
        format!("{A}?$expand=Elements($select=Name)"),
        "Dimensions('A')?$expand=Hierarchies($expand=Elements)".to_string(),
    ];
    for path in &paths {
        let mut last = read(&s, "u1", path);
        let mut change = |what: &str, change: &dyn Fn()| {
            change();
            let now = read(&s, "u1", path);
            if now.0 != last.0 {
                assert!(!known(&s, "u1", path, &last.1), "{path}: told unchanged after {what}");
            }
            let changed = now.0 != last.0;
            last = now;
            changed
        };
        assert!(change("an attribute's value", &|| note(&s, "a", "x")), "{path}");
        assert!(change("a right taken away", &|| right(&s, "%7DElementSecurity_A", "a", "G1", "NONE")), "{path}");
        assert!(change("a right given", &|| right(&s, "%7DElementSecurity_A", "a", "G1", "READ")), "{path}");
        note(&s, "a", "y");
        // The other user, who reads c as well.
        let (mine, tag) = read(&s, "u1", path);
        let (theirs, _) = read(&s, "u2", path);
        if mine != theirs {
            assert!(!known(&s, "u2", path, &tag), "{path}: u2 is told that u1's answer is still good");
        }
    }
    // Asked again with nothing changed, the listing is known.
    let (_, tag) = read(&s, "u1", &listing);
    assert!(known(&s, "u1", &listing, &tag));
    // Another page of it is another answer.
    let (_, tag) = read(&s, "u1", &format!("{listing}?$top=1"));
    assert!(!known(&s, "u1", &format!("{listing}?$top=2"), &tag));
}

/// Attributes and rights that rules give change with the cells the rules
/// read: a listing of theirs is answered.
#[test]
fn a_listing_shaped_by_rules_is_answered_again() {
    let s = noted();
    let path = format!("{A}/Elements");
    let set = |v: i64| admin(&s, "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update"), update("a", "v", v));
    let rules = |cube: &str, text: &str| admin(&s, "PATCH", &format!("Cubes('{cube}')"), json!({ "Rules": text }));
    set(1);
    rules("%7DElementAttributes_A", "['a', 'Note'] = S: IF(DB('C', 'a', 'v') > 1, 'many', 'one');");
    let (before, tag) = read(&s, "u1", &path);
    set(2);
    assert_ne!(read(&s, "u1", &path).0, before);
    assert!(!known(&s, "u1", &path, &tag), "the attribute");
    rules("%7DElementAttributes_A", "");
    rules("%7DElementSecurity_A", "['b'] = S: IF(DB('C', 'a', 'v') > 2, 'NONE', 'READ');");
    let (before, tag) = read(&s, "u1", &path);
    set(3);
    assert_ne!(read(&s, "u1", &path).0, before);
    assert!(!known(&s, "u1", &path, &tag), "the right");
}

/// A cube and a dimension read alone: their attributes are part of what
/// the answer shows.
#[test]
fn an_objects_attribute_that_changed_is_answered_again() {
    let s = guarded();
    for (kind, path, name) in [("Cube", "Cubes('C')", "C"), ("Dimension", "Dimensions('A')", "A")] {
        admin(&s, "POST", "Dimensions", dimension(&format!("}}{kind}Attributes"), "Owner:S", ""));
        let of = format!("}}{kind}s");
        admin(&s, "POST", "Cubes", cube(&format!("}}{kind}Attributes"), &[&of, &format!("}}{kind}Attributes")]));
        let set = |v: &str| right(&s, &format!("%7D{kind}Attributes"), name, "Owner", v);
        set("ann");
        let (before, tag) = read(&s, "Admin", path);
        assert!(known(&s, "Admin", path, &tag), "{path}");
        set("bo");
        assert_ne!(read(&s, "Admin", path).0, before, "{path}");
        assert!(!known(&s, "Admin", path, &tag), "{path}: told unchanged");
    }
}
