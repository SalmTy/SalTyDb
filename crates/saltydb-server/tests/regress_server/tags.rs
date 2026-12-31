//! `If-None-Match`: a read is told that what its client has is still good
//! (`304`) only where the same request of the same user is answered as it
//! was: after a change of anything the answer shows, or for another user,
//! the answer is given.

use super::*;

const A: &str = "Dimensions('A')/Hierarchies('A')";

/// The cookie of `user`'s session (signed in once a test).
pub(super) fn session(s: &Server, user: &str) -> String {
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

/// Runs `change` with 0, 1, 2, ... beside `read`, until that has run
/// `times` times.
fn beside(times: usize, change: impl Fn(usize) + Sync, mut read: impl FnMut()) {
    use std::sync::atomic::{AtomicBool, Ordering};
    /// Says so when it goes, by a panic too (the other thread would go on).
    struct Done<'a>(&'a AtomicBool);
    impl Drop for Done<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for n in 0.. {
                if done.load(Ordering::Relaxed) {
                    break;
                }
                change(n);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
        let _done = Done(&done);
        (0..times).for_each(|_| read());
    });
}

/// Reads `path` with a change made while it is read, a little later in it
/// each time, and once more when all is quiet: where both answers have one
/// tag, they are one answer. (One made as something is written may have the
/// tag of before: it is given again.)
fn a_change_within_the_read_shows(s: &Server, user: &str, path: &str, rounds: usize, change: impl Fn(usize)) {
    use std::time::{Duration, Instant};
    let cookie = session(s, user);
    let get = || {
        let a = s.send("GET", path, &[("Cookie", &cookie)], &Value::Null);
        assert_eq!(a.status, 200, "{path}: {}", a.text);
        (a.header("ETag").map(String::from), a.text)
    };
    let took = |_| {
        let began = Instant::now();
        get();
        began.elapsed()
    };
    let usual: Duration = (0..10).map(took).min().unwrap();
    for n in 0..rounds {
        let (tag, text) = std::thread::scope(|scope| {
            let reader = scope.spawn(get);
            let began = Instant::now();
            // (Not slept: a sleep takes longer than the read.)
            while began.elapsed() < usual.mul_f64((n % 50) as f64 / 40.0) {
                std::hint::spin_loop();
            }
            change(n);
            reader.join().unwrap()
        });
        let (now, after) = get();
        assert!(now.is_some(), "{path}: no tag");
        assert!(tag != now || text == after, "{path}: one tag, two answers, {} and {}", text.len(), after.len());
    }
}

/// A listing read while a right of its reader is written: one tag is one
/// answer's, whichever of the rights it was made with.
#[test]
fn a_tag_is_of_the_rights_the_listing_was_made_with() {
    let s = guarded();
    let many: Vec<String> = (0..400).map(|i| format!("e{i}")).collect();
    let edges: Vec<String> = many.iter().skip(1).map(|e| format!("e0>{e}")).collect();
    let elements = many.join(" ").replacen("e0", "e0:C", 1);
    admin(&s, "POST", "Dimensions", dimension("Big", &elements, &edges.join(" ")));
    admin(&s, "POST", "Cubes", cube("}ElementSecurity_Big", &["Big", "}Groups"]));
    let cookie = session(&s, "Admin");
    let set = |element: &str, level: &str| {
        let cell = json!({ "Cells": [{ "Tuple": [element, "G1"] }], "Value": level });
        let path = format!("Cubes('%7DElementSecurity_Big')/{SCHEMA_ALIAS}.Update");
        assert_eq!(s.send("POST", &path, &[("Cookie", &cookie)], &cell).status, 204);
    };
    many.iter().for_each(|e| set(e, "READ"));
    let of = "Dimensions('Big')/Hierarchies('Big')";
    let binds: Vec<String> = many.iter().map(|e| format!("{of}/Elements('{e}')")).collect();
    admin(&s, "POST", &format!("{of}/Subsets"), json!({ "Name": "s", "Elements@odata.bind": binds }));
    for path in [format!("{of}/Subsets('s')/Elements"), format!("{of}/Elements('e0')/Edges")] {
        a_change_within_the_read_shows(&s, "u1", &path, 300, |n| set("e399", if n % 2 == 0 { "NONE" } else { "READ" }));
    }
}

/// An object read while an attribute of it is written: the tag in the
/// header is that of the answer beside it.
#[test]
fn the_tag_in_the_header_is_that_of_the_answer() {
    let s = guarded();
    admin(&s, "POST", "Dimensions", dimension("}CubeAttributes", "Owner:S", ""));
    admin(&s, "POST", "Cubes", cube("}CubeAttributes", &["}Cubes", "}CubeAttributes"]));
    let plain = "Cubes('C')?$format=application/json;odata.metadata=none";
    let cookie = session(&s, "Admin");
    let owner = |n: usize| {
        let cell = json!({ "Cells": [{ "Tuple": ["C", "Owner"] }], "Value": format!("o{n}") });
        let path = format!("Cubes('%7DCubeAttributes')/{SCHEMA_ALIAS}.Update");
        assert_eq!(s.send("POST", &path, &[("Cookie", &cookie)], &cell).status, 204);
    };
    beside(1500, owner, || {
        let (text, tag) = read(&s, "Admin", "Cubes('C')");
        let shown: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(shown["@odata.etag"], json!(tag), "{text}");
    });
    // Without the tag in the answer. (Two owners in turn: a tag comes back.)
    a_change_within_the_read_shows(&s, "Admin", plain, 1000, |n| owner(n % 2));
}

/// The elements of a dimension reached through a cellset: its reader's
/// right on the dimension taken away or given back is a change.
#[test]
fn a_listing_of_a_dimension_not_readable_any_more_is_answered_again() {
    let s = guarded();
    let cookie = session(&s, "u1");
    let mdx = json!({ "MDX": "SELECT {[A].[A].[a]} ON 0 FROM [C]" });
    let made = s.send("POST", "ExecuteMDX", &[("Cookie", &cookie)], &mdx);
    let id = made.body["ID"].as_str().unwrap().to_string();
    let path = format!("Cellsets('{id}')/Axes(0)/Tuples(0)/Members('a')/Hierarchy/Elements");
    admin(&s, "POST", "Cubes", cube("}DimensionSecurity", &["}Dimensions", "}Groups"]));
    let set = |level: &str| right(&s, "%7DDimensionSecurity", "A", "G1", level);
    set("READ");
    let (full, tag) = read(&s, "u1", &path);
    assert!(known(&s, "u1", &path, &tag));
    set("NONE");
    assert!(!known(&s, "u1", &path, &tag), "told unchanged");
    let (empty, tag) = read(&s, "u1", &path);
    assert_ne!(empty, full);
    set("READ");
    assert!(!known(&s, "u1", &path, &tag), "told unchanged");
}

/// `If-Match` with the tag of a listing: a write is made while the
/// hierarchy (the subset) is as it was, whatever the query the listing was
/// read with and whatever gives its attributes, and is not once it changed.
#[test]
fn a_write_may_name_the_tag_of_a_listing() {
    let s = noted();
    let bind = format!("{A}/Elements('a')");
    admin(&s, "POST", &format!("{A}/Subsets"), json!({ "Name": "s", "Elements@odata.bind": [bind] }));
    let write = |method: &str, path: &str, header: &str, tag: &str, body: Value| {
        s.send(method, path, &[("Cookie", &session(&s, "Admin")), (header, tag)], &body).status
    };
    let elements = format!("{A}/Elements");
    let subset = format!("{A}/Subsets('s')");
    let mut n = 0;
    for rules in ["", "['a', 'Note'] = S: 'x';"] {
        admin(&s, "PATCH", "Cubes('%7DElementAttributes_A')", json!({ "Rules": rules }));
        for query in ["", "?$select=Name", "?$top=1&$expand=Parents"] {
            let what = format!("{rules} {query}");
            let tag = read(&s, "Admin", &format!("{elements}{query}")).1;
            n += 1;
            let new = |name: &str| json!({ "Name": format!("{name}{n}"), "Type": "Numeric" });
            assert_eq!(write("POST", &elements, "If-None-Match", &tag, new("n")), 412, "{what}");
            assert_eq!(write("POST", &elements, "If-Match", &tag, new("n")), 201, "{what}");
            assert_eq!(write("POST", &elements, "If-Match", &tag, new("m")), 412, "the elements changed: {what}");
            // The hierarchy and the subset themselves.
            let listed = read(&s, "Admin", &format!("{subset}/Elements{query}")).1;
            let same = json!({ "Name": "A" });
            assert_eq!(write("PATCH", A, "If-Match", &tag, same.clone()), 412, "{what}");
            let tag = read(&s, "Admin", &format!("{elements}{query}")).1;
            assert_eq!(write("PATCH", A, "If-Match", &tag, same), 200, "{what}");
            let binds: Vec<String> = ["a", "b"].iter().skip(n % 2).map(|e| format!("{A}/Elements('{e}')")).collect();
            let other = json!({ "Elements@odata.bind": binds });
            assert_eq!(write("PATCH", &subset, "If-Match", &listed, other.clone()), 200, "{what}");
            assert_eq!(write("PATCH", &subset, "If-Match", &listed, other), 412, "the subset changed: {what}");
        }
    }
}
