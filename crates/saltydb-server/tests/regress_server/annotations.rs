//! Annotations through REST: their cells, errors, rights and what becomes of
//! them when the model changes.

use crate::*;

fn note(text: &str, members: &[(&str, &str)]) -> Value {
    let m: Vec<String> =
        members.iter().map(|(d, e)| format!("Dimensions('{d}')/Hierarchies('{d}')/Members('{e}')")).collect();
    json!({ "Text": text, "ApplicationContext": [{ "Facet@odata.bind": "ApplicationContextFacets('}Cubes')", "Value": "C" }], "DimensionalContext@odata.bind": m })
}

/// A note is changed by who reads its cube; its creator stays, who changed
/// it is named.
#[test]
fn a_changed_note_names_who_changed_it() {
    let s = guarded();
    let a = s.by("u1", "POST", "Annotations", note("mine", &[("A", "a"), ("M", "v")]));
    assert_eq!(a.status, 201, "{}", a.text);
    let id = a.body["ID"].as_str().unwrap().to_string();
    let b = s.by("u2", "PATCH", &format!("Annotations('{id}')"), json!({ "Text": "ours" }));
    assert_eq!(b.status, 200, "{}", b.text);
    assert_eq!(
        (&b.body["Creator"], &b.body["LastUpdatedBy"], &b.body["Text"]),
        (&json!("u1"), &json!("u2"), &json!("ours"))
    );
}

/// Notes of a cube the user may not read are not listed nor found.
#[test]
fn notes_of_a_hidden_cube_are_hidden() {
    let s = guarded();
    let a = admin(&s, "POST", "Annotations", note("secret", &[("A", "a"), ("M", "v")]));
    let id = a.body["ID"].as_str().unwrap().to_string();
    admin(&s, "POST", "Cubes", cube("}CubeSecurity", &["}Cubes", "}Groups"]));
    let l = s.by("u1", "GET", "Annotations", Value::Null);
    assert!(!l.text.contains("secret"), "{}", l.text);
    assert!(s.by("u1", "GET", &format!("Annotations('{id}')"), Value::Null).status >= 400);
    assert!(s.by("u1", "DELETE", &format!("Annotations('{id}')"), Value::Null).status >= 400);
    assert_eq!(admin(&s, "GET", "Annotations/$count", Value::Null).text, "1");
}

/// A note goes with its element and with its cube.
#[test]
fn notes_go_with_what_they_are_about() {
    let s = serve();
    small(&s);
    for e in ["a", "b"] {
        s.ok("POST", "Annotations", note(e, &[("A", e), ("M", "v")]));
    }
    s.ok("DELETE", "Dimensions('A')/Hierarchies('A')/Elements('a')", Value::Null);
    assert_eq!(s.get("Annotations/$count").text, "1");
    s.ok("DELETE", "Cubes('C')", Value::Null);
    assert_eq!(s.get("Annotations/$count").text, "0");
}
