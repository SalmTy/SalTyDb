//! A cellset made by a user, then security or the user changed, the
//! cellset read and written again.

use super::kit::*;
use saltydb_server::compat::SCHEMA_ALIAS;
use serde_json::{json, Value};

/// `model`, group G and user u (G), who may write C (and read R and M).
fn secured_model() -> Server {
    let s = Server::secured();
    model(&s);
    s.ok("POST", "Groups", json!({ "Name": "G" }));
    s.user("u", &["G"]);
    s.cube("}CubeSecurity", &["}Cubes", "}Groups"]);
    s.put("}CubeSecurity", &["C", "G"], json!("WRITE"));
    s
}

/// A cellset of `QUERY` made by u.
fn cellset_of_u(s: &Server) -> String {
    let (st, v) = s.by("u", "POST", "ExecuteMDX?$select=ID", json!({ "MDX": QUERY }));
    assert_eq!(st, 201, "{v}");
    v["ID"].as_str().unwrap().to_string()
}

/// Every route to a cellset by its id, for its user.
fn routes(id: &str) -> Vec<(&'static str, String)> {
    vec![
        ("GET", format!("Cellsets('{id}')")),
        ("GET", format!("Cellsets('{id}')/Cells?$select=Ordinal,Value")),
        ("GET", format!("Cellsets('{id}')/Cells(3)")),
        ("GET", format!("Cellsets('{id}')/{SCHEMA_ALIAS}.GetPartition(Begin=0,End=17)")),
        ("GET", format!("Cellsets('{id}')/Axes(1)/Tuples?$expand=Members($select=Name)")),
        ("GET", format!("Cellsets('{id}')/Cube")),
        ("GET", format!("Cellsets('{id}')/Cells(3)/DrillthroughScripts")),
    ]
}

/// A user deleted and made again under the same name is another user: the
/// cellsets of the one deleted are not theirs to list, read, write through
/// or delete (they read the values the deleted user was allowed to read,
/// and wrote through them).
#[test]
fn a_user_made_again_does_not_find_the_cellsets_of_the_one_deleted() {
    for groups in [&["G"][..], &[][..]] {
        let s = secured_model();
        let id = cellset_of_u(&s);
        let (st, v) = s.by("u", "GET", "Cellsets?$select=ID", Value::Null);
        assert_eq!((st, v["value"].as_array().map(Vec::len)), (200, Some(1)), "{v}");
        s.delete("Users('u')");
        s.user("u", groups);
        let (st, v) = s.by("u", "GET", "Cellsets?$select=ID", Value::Null);
        assert_eq!((st, v["value"].clone()), (200, json!([])), "{groups:?}");
        let (st, v) = s.by("u", "GET", "Cellsets/$count", Value::Null);
        assert_eq!((st, v), (200, json!(0)), "{groups:?}");
        for (method, path) in routes(&id) {
            let (st, v) = s.by("u", method, &path, Value::Null);
            assert_eq!(st, 404, "{groups:?} {path}: {v}");
        }
        let (st, v) = s.by("u", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 3, "Value": 77 }]));
        assert_eq!(st, 404, "{groups:?}: {v}");
        let (st, v) = s.by(
            "u",
            "POST",
            &format!("Cellsets('{id}')/{SCHEMA_ALIAS}.UpdateCells"),
            json!({ "Updates": [{ "Ordinal": 3, "Value": 77 }] }),
        );
        assert_eq!(st, 404, "{groups:?}: {v}");
        let (st, v) = s.by("u", "DELETE", &format!("Cellsets('{id}')"), Value::Null);
        assert_eq!(st, 404, "{groups:?}: {v}");
        // Nothing was written.
        let v = s.ok(
            "POST",
            "ExecuteMDX?$expand=Cells($select=Value)",
            json!({ "MDX":
            "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]" }),
        );
        assert_eq!(v["Cells"][0]["Value"], json!(1), "{groups:?}");
        // Their own cellsets are theirs.
        if !groups.is_empty() {
            let mine = cellset_of_u(&s);
            let (st, v) = s.by("u", "GET", "Cellsets?$select=ID", Value::Null);
            assert_eq!((st, v["value"].clone()), (200, json!([{ "ID": mine }])), "{groups:?}");
        }
    }
}

/// The same user, renamed nowhere and edited (another group, another
/// password): still theirs.
#[test]
fn a_user_edited_keeps_their_cellsets() {
    let s = secured_model();
    let id = cellset_of_u(&s);
    s.ok("POST", "Groups", json!({ "Name": "H" }));
    s.ok("PATCH", "Users('u')", json!({ "Groups@odata.bind": ["Groups('G')", "Groups('H')"] }));
    let (st, v) = s.by("u", "GET", &format!("Cellsets('{id}')/Cells(3)"), Value::Null);
    assert_eq!((st, v["Value"].clone()), (200, json!(1)), "{v}");
    let (st, v) = s.by("u", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 3, "Value": 77 }]));
    assert_eq!(st, 204, "{v}");
}

/// Another user never finds a user's cellset, by any route; the
/// administrator neither.
#[test]
fn another_user_does_not_find_a_cellset() {
    let s = secured_model();
    s.user("x", &["G"]);
    let id = cellset_of_u(&s);
    for (method, path) in routes(&id) {
        let (st, v) = s.by("x", method, &path, Value::Null);
        assert_eq!(st, 404, "x {path}: {v}");
        let (st, v) = s.call(method, &path, Value::Null);
        assert_eq!(st, 404, "admin {path}: {v}");
    }
    let (st, v) = s.by("x", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 3, "Value": 77 }]));
    assert_eq!(st, 404, "{v}");
    let (st, _) = s.by("x", "DELETE", &format!("Cellsets('{id}')"), Value::Null);
    assert_eq!(st, 404);
    let (st, _) = s.by("u", "GET", &format!("Cellsets('{id}')"), Value::Null);
    assert_eq!(st, 200, "still there for u");
}

/// Writes through a cellset are checked against the rights as they are at
/// the write, not as they were at the query: cell, element and cube
/// security changed since, and the user's groups.
#[test]
fn writes_through_a_cellset_follow_the_rights_now() {
    let cases: Vec<(&str, fn(&Server), [u16; 3])> = vec![
        ("nothing", |_| {}, [204, 204, 204]),
        (
            "cell security",
            |s| {
                s.cube("}CellSecurity_C", &["R", "M", "}Groups"]);
                s.put("}CellSecurity_C", &["r1", "v", "G"], json!("READ"));
                s.put("}CellSecurity_C", &["r2", "v", "G"], json!("NONE"));
            },
            [400, 400, 204],
        ),
        (
            "element security",
            |s| {
                s.cube("}ElementSecurity_R", &["R", "}Groups"]);
                s.put("}ElementSecurity_R", &["r1", "G"], json!("READ"));
                s.put("}ElementSecurity_R", &["r3", "G"], json!("WRITE"));
            },
            // (r2, given nothing, is none of G's.)
            [400, 404, 204],
        ),
        ("cube security read", |s| s.put("}CubeSecurity", &["C", "G"], json!("READ")), [400, 400, 400]),
        ("cube security none", |s| s.put("}CubeSecurity", &["C", "G"], json!("NONE")), [400, 400, 400]),
        (
            "u out of G",
            |s| {
                s.ok("PATCH", "Users('u')", json!({ "Groups@odata.bind": [] }));
            },
            [400, 400, 400],
        ),
    ];
    for (name, change, want) in cases {
        let s = secured_model();
        let id = cellset_of_u(&s);
        change(&s);
        // (r1, v), (r2, v), (r3, v).
        for (o, want) in [3, 6, 9].into_iter().zip(want) {
            let (st, v) =
                s.by("u", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": o, "Value": 77 }]));
            assert_eq!(st, want, "{name}: ordinal {o}: {v}");
            let r = ["r1", "r2", "r3"][o / 3 - 1];
            let v = s.ok(
                "POST",
                "ExecuteMDX?$expand=Cells($select=Value)",
                json!({ "MDX":
                format!("SELECT {{[M].[M].[v]}} ON 0, {{[R].[R].[{r}]}} ON 1 FROM [C]") }),
            );
            let kept = if want == 204 { json!(77) } else { json!(o / 3) };
            assert_eq!(v["Cells"][0]["Value"], kept, "{name}: ordinal {o}");
        }
    }
}

/// A picklist of a dimension's elements, worked out by its first reader
/// after the query: the elements the reader may read then (element
/// security changed since the query counts); one the query showed keeps
/// what it showed.
#[test]
fn a_picklist_worked_out_after_element_security_changed() {
    let s = secured_model();
    s.dim("K", "k1 k2 k3", "");
    s.picklist("M", "p", "dimension:K");
    let lazy = cellset_of_u(&s);
    let (st, v) =
        s.by("u", "POST", "ExecuteMDX?$expand=Cells($select=Ordinal,PicklistValues)", json!({ "MDX": QUERY }));
    assert_eq!(st, 201, "{v}");
    assert_eq!(v["Cells"][5]["PicklistValues"], json!(["k1", "k2", "k3"]));
    let eager = v["ID"].as_str().unwrap().to_string();
    s.cube("}ElementSecurity_K", &["K", "}Groups"]);
    s.put("}ElementSecurity_K", &["k1", "G"], json!("READ"));
    s.put("}ElementSecurity_K", &["k3", "G"], json!("READ"));
    let lists = |id: &str| {
        let (st, v) = s.by("u", "GET", &format!("Cellsets('{id}')/Cells?$select=Ordinal,PicklistValues"), Value::Null);
        assert_eq!(st, 200, "{v}");
        v["value"][5]["PicklistValues"].clone()
    };
    assert_eq!(lists(&lazy), json!(["k1", "k3"]));
    assert_eq!(lists(&eager), json!(["k1", "k2", "k3"]));
}

/// `Updateable` says what the user could write when the query ran as far
/// as cell security goes (worked out with the cells, as their values);
/// the other reasons a write is refused (element and cube security, locks
/// and the rest) are worked out with the cells where the query shows
/// `Updateable`, else by its first reader, with the rights then. A write
/// is checked against the rights at the write. (Holds alone are as they
/// are at each read.)
#[test]
fn updateable_keeps_the_rights_of_the_query() {
    let s = secured_model();
    let id = cellset_of_u(&s);
    s.cube("}CellSecurity_C", &["R", "M", "}Groups"]);
    s.put("}CellSecurity_C", &["r1", "v", "G"], json!("READ"));
    let (st, v) = s.by("u", "GET", &format!("Cellsets('{id}')/Cells(3)?$select=Updateable"), Value::Null);
    assert_eq!((st, v["Updateable"].as_u64()), (200, Some(PLAIN)), "{v}");
    let (st, v) = s.by("u", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 3, "Value": 9 }]));
    assert_eq!((st, v["error"]["code"].as_str()), (400, Some("149")), "{v}");
    // A new query shows the cell read-only.
    let (_, v) = s.by("u", "POST", "ExecuteMDX?$expand=Cells($select=Updateable)", json!({ "MDX": QUERY }));
    assert_eq!(v["Cells"][3]["Updateable"].as_u64(), Some(0x1000_0101), "{v}");
    // Element security changed after a query that showed values alone
    // counts at its first reader; after one that showed `Updateable`, not.
    let lazy = cellset_of_u(&s);
    let (st, v) = s.by("u", "POST", "ExecuteMDX?$expand=Cells($select=Ordinal,Updateable)", json!({ "MDX": QUERY }));
    assert_eq!(st, 201, "{v}");
    let eager = v["ID"].as_str().unwrap().to_string();
    s.cube("}ElementSecurity_R", &["R", "}Groups"]);
    for (e, level) in
        [("Tot", "WRITE"), ("r1", "WRITE"), ("r2", "READ"), ("r3", "WRITE"), ("r4", "WRITE"), ("r5", "WRITE")]
    {
        s.put("}ElementSecurity_R", &[e, "G"], json!(level));
    }
    let r2_v = |id: &str| {
        let (st, v) = s.by("u", "GET", &format!("Cellsets('{id}')/Cells(6)?$select=Updateable"), Value::Null);
        assert_eq!(st, 200, "{v}");
        v["Updateable"].as_u64()
    };
    assert_eq!(r2_v(&lazy), Some(0x1000_0101), "values alone");
    assert_eq!(r2_v(&eager), Some(PLAIN), "Updateable shown");
}

/// Which cells a user may not write, left by a query that showed values
/// alone to its first reader of `Updateable`, is worked out of the cells
/// the cube still has: one of an element deleted since keeps what the
/// query left it (its id is of no element now: element security read it
/// as none of the user's and showed it read-only), and those it still has
/// are read-only where element security says so.
#[test]
fn write_checks_left_to_a_reader_skip_the_cells_the_cube_no_longer_has() {
    let s = secured_model();
    s.cube("}ElementSecurity_R", &["R", "}Groups"]);
    for (e, level) in
        [("Tot", "WRITE"), ("r1", "WRITE"), ("r2", "WRITE"), ("r3", "READ"), ("r4", "WRITE"), ("r5", "WRITE")]
    {
        s.put("}ElementSecurity_R", &[e, "G"], json!(level));
    }
    let id = cellset_of_u(&s);
    s.delete("Dimensions('R')/Hierarchies('R')/Elements('r2')");
    let (st, v) = s.by("u", "GET", &format!("Cellsets('{id}')/Cells?$select=Ordinal,Updateable"), Value::Null);
    assert_eq!(st, 200, "{v}");
    let read_only: Vec<u64> = v["value"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["Updateable"].as_u64().unwrap() & 0x01 != 0)
        .map(|c| c["Ordinal"].as_u64().unwrap())
        .collect();
    // (r3's cells alone: ordinals 9 to 11.)
    assert_eq!(read_only, [9, 10, 11], "{v}");
}
