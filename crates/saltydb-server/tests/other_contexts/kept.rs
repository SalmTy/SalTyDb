//! A kept cellset read again by its user after the model and the rights
//! under it changed: its members' parents, children and attributes, its
//! hierarchies and cells, never another user's view nor a 500.

use super::kit::*;
use super::readers::{model, strs, D, ROWS};
use serde_json::{json, Value};

const MEMBERS: &str =
    "Axes($expand=Tuples($expand=Members($select=Name;$expand=Parent($select=Name),Children($select=Name))))";

/// A cellset of `ROWS` made by `user`.
fn kept(s: &Server, user: &str) -> String {
    s.ok_by(D, user, "POST", "ExecuteMDX?$select=ID", json!({ "MDX": ROWS }))["ID"].as_str().unwrap().to_string()
}

/// Each row's member, its parent and its children, as `user` reads the
/// kept cellset `id` again: `name<parent>[children]`.
fn family(s: &Server, user: &str, id: &str) -> (u16, Vec<String>) {
    let (st, v) = s.by(D, user, "GET", &format!("Cellsets('{id}')?$expand={MEMBERS}"), Value::Null);
    if st != 200 {
        return (st, vec![v.to_string()]);
    }
    let rows = v["Axes"][1]["Tuples"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            let m = &t["Members"][0];
            let children: Vec<&str> = m["Children"]
                .as_array()
                .map(|c| c.iter().map(|c| c["Name"].as_str().unwrap()).collect())
                .unwrap_or_default();
            format!(
                "{}<{}>[{}]",
                m["Name"].as_str().unwrap(),
                m["Parent"]["Name"].as_str().unwrap_or(""),
                children.join(",")
            )
        })
        .collect();
    (st, rows)
}

/// Read again by each user, a1's and b1's cellsets show each its own
/// user's children of Tot; once b1's group may see r1 too, b1's kept
/// cellset's Tot shows r1 among its children (its rows stay those of the
/// query).
#[test]
fn a_kept_cellsets_children_are_its_users_as_their_rights_are_now() {
    let s = model();
    let (a, b) = (kept(&s, "a1"), kept(&s, "b1"));
    for _ in 0..2 {
        assert_eq!(family(&s, "a1", &a), (200, strs(&["Tot<>[r1,r2]", "r1<Tot>[]", "r2<Tot>[]"])));
        assert_eq!(family(&s, "b1", &b), (200, strs(&["Tot<>[r2,r3]", "r2<Tot>[]", "r3<Tot>[]"])));
    }
    s.put(D, "}ElementSecurity_R", &["r1", "GB"], json!("READ"));
    assert_eq!(family(&s, "b1", &b), (200, strs(&["Tot<>[r1,r2,r3]", "r2<Tot>[]", "r3<Tot>[]"])));
    assert_eq!(family(&s, "a1", &a), (200, strs(&["Tot<>[r1,r2]", "r1<Tot>[]", "r2<Tot>[]"])));
}

/// Its cube and R deleted and made again (R of one element, its security
/// cube again, other ids), a kept cellset read again by its user: its rows
/// as the query had them, its cells as they were, and no 500 from the
/// members' parents and children.
#[test]
fn a_kept_cellset_read_by_its_user_after_its_dimension_was_made_again() {
    let s = model();
    let id = kept(&s, "b1");
    let cells = |s: &Server| {
        let (st, v) = s.by(D, "b1", "GET", &format!("Cellsets('{id}')?$expand=Cells($select=Value)"), Value::Null);
        assert_eq!(st, 200, "{v}");
        v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect::<Vec<_>>()
    };
    let before = cells(&s);
    assert_eq!(before, [json!(6), json!(2), json!(3)]);
    s.ok(D, "DELETE", "Cubes('C')", Value::Null);
    s.ok(D, "DELETE", "Cubes('%7DElementSecurity_R')", Value::Null);
    s.ok(D, "DELETE", "Dimensions('R')", Value::Null);
    s.dim(D, "R", "q1", "");
    s.cube(D, "C", &["R", "M"]);
    s.grant(D, "}ElementSecurity_R", &["R", "}Groups"], &["q1", "GB"], "READ");
    s.put(D, "C", &["q1", "v"], json!(9));
    for _ in 0..2 {
        let (st, rows) = family(&s, "b1", &id);
        assert_eq!(st, 200, "{rows:?}");
        // (Tot, r2 and r3 are no elements of R now: none is shown as a
        // parent or a child.)
        assert_eq!(rows, ["Tot<>[]", "r2<>[]", "r3<>[]"]);
        assert_eq!(cells(&s), before);
    }
    let (st, v) = s.by(D, "b1", "GET", &format!("Cellsets('{id}')/Axes(1)/Hierarchies?$select=Name"), Value::Null);
    assert_eq!(st, 200, "{v}");
}

/// A kept cellset read again by its user after another user's
/// rights and their own private subset of the same name changed: its rows
/// and values stay those of its query.
#[test]
fn a_kept_cellset_stays_its_queries_after_others_changed() {
    let s = model();
    let id = kept(&s, "a1");
    let read = |s: &Server| {
        let v = s.ok_by(
            D,
            "a1",
            "GET",
            &format!(
                "Cellsets('{id}')?$expand=Cells($select=Value),Axes($expand=Tuples($expand=Members($select=Name)))"
            ),
            Value::Null,
        );
        let cells: Vec<Value> = v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect();
        (tuple_names(&v["Axes"][1]), cells)
    };
    let want = (strs(&["Tot", "r1", "r2"]), vec![json!(6), json!(1), json!(2)]);
    assert_eq!(read(&s), want);
    s.put(D, "}ElementSecurity_R", &["r1", "GB"], json!("WRITE"));
    s.ok_by(
        D,
        "b1",
        "POST",
        "Dimensions('R')/Hierarchies('R')/PrivateSubsets",
        json!({ "Name": "Mine", "Expression": "{[R].[R].[r3]}" }),
    );
    let _ = kept(&s, "b1");
    assert_eq!(read(&s), want);
    // A cell written meanwhile: a new query reads it, the kept cellset not.
    s.put(D, "C", &["r1", "v"], json!(100));
    assert_eq!(read(&s), want);
    assert_eq!(s.values_as(D, Some("a1"), "", ROWS), [json!(105), json!(100), json!(2)]);
}

/// R made again with other elements at the ids its elements had (n0 at
/// Tot's, n1 at r1's, both of them readable by b1's group): b1's kept
/// cellset shows neither Tot as r2's parent nor r1 (which b1 never saw) as
/// Tot's child, judged by the rights of the elements now at their ids.
/// Made again with its own elements in another order, each is judged by
/// its own rights now.
#[test]
fn a_kept_cellsets_members_are_judged_as_the_elements_of_their_names() {
    for (elements, seen, want) in [
        ("n0 n1", &["n0", "n1"][..], ["Tot<>[]", "r2<>[]", "r3<>[]"]),
        // r1 now at Tot's old id, r3 at r1's; b1's group sees r1 and Tot
        // now, not r2 nor r3.
        ("r1 r3 Tot:C r2", &["r1", "Tot"][..], ["Tot<>[r1]", "r2<Tot>[]", "r3<Tot>[]"]),
    ] {
        let s = model();
        let id = kept(&s, "b1");
        s.ok(D, "DELETE", "Cubes('C')", Value::Null);
        s.ok(D, "DELETE", "Cubes('%7DElementSecurity_R')", Value::Null);
        s.ok(D, "DELETE", "Dimensions('R')", Value::Null);
        let edges = if elements.contains("Tot") { "Tot>r1 Tot>r2 Tot>r3" } else { "" };
        s.dim(D, "R", elements, edges);
        s.cube(D, "C", &["R", "M"]);
        for e in elements.split_whitespace().map(|e| e.split(':').next().unwrap()) {
            let level = if seen.contains(&e) { "READ" } else { "NONE" };
            s.grant(D, "}ElementSecurity_R", &["R", "}Groups"], &[e, "GB"], level);
        }
        assert_eq!(family(&s, "b1", &id), (200, strs(&want)), "{elements}");
    }
}
