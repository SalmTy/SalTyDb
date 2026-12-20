//! What a server may keep from one read for the next (members, sets,
//! subsets, totals, attributes, kept cellsets) over two databases whose
//! cubes, dimensions and elements have the same names: read in turns,
//! warm, then one database edited (a dimension made again, a weight, a
//! cell, an attribute, an element) and both read again. Each answer is
//! its own database's as it is now.

use super::kit::*;
use super::twins::{east_values, twins, west_values, E, VW, W};
use saltydb_server::compat::SCHEMA_ALIAS;
use serde_json::{json, Value};

fn nums(v: &[i64]) -> Vec<Value> {
    v.iter().map(|v| json!(v)).collect()
}

const ALL: &str = "SELECT {[M].[M].[v]} ON 0, {[R].[R].Members} ON 1 FROM [C]";

fn warm(s: &Server) {
    for _ in 0..2 {
        assert_eq!(s.values(E, VW), east_values());
        assert_eq!(s.values(W, VW), west_values());
        assert_eq!(s.rows_as(E, None, ALL, 1), ["Tot", "r1", "r2", "r3"]);
        assert_eq!(s.rows_as(W, None, ALL, 1), ["Tot", "r3", "r2", "r1"]);
    }
}

/// East's C and R deleted and made again with other elements (r9 and r1,
/// other ids) and cells: east's members and cells are the new ones, west's
/// as they were, read warm before and in turns after.
#[test]
fn a_dimension_made_again_in_one_leaves_the_others_members_and_cells() {
    let s = twins(false);
    warm(&s);
    s.ok(E, "DELETE", "Cubes('C')", Value::Null);
    s.ok(E, "DELETE", "Dimensions('R')", Value::Null);
    s.dim(E, "R", "r9 r1 Tot:C", "Tot>r1 Tot>r9");
    s.cube(E, "C", &["R", "M"]);
    s.rules(E, "C", "['w'] = N: ['v'] * DB('Mults', 'rate', 'v');");
    s.put(E, "C", &["r1", "v"], json!(5));
    s.put(E, "C", &["r9", "v"], json!(4));
    let mdx = "SELECT {[M].[M].[v], [M].[M].[w]} ON 0, {[R].[R].[Tot], [R].[R].[r1], [R].[R].[r9]} ON 1 FROM [C]";
    for _ in 0..2 {
        assert_eq!(s.rows_as(E, None, ALL, 1), ["Tot", "r1", "r9"]);
        assert_eq!(s.rows_as(W, None, ALL, 1), ["Tot", "r3", "r2", "r1"]);
        assert_eq!(s.values(E, mdx), nums(&[9, 18, 5, 10, 4, 8]));
        assert_eq!(s.values(W, VW), west_values());
    }
    let (st, _) = s.call(E, "POST", "ExecuteMDX", json!({ "MDX": VW }));
    assert_eq!(st, 400, "east has no r2 now");
    let (st, _) = s.call(W, "POST", "ExecuteMDX", json!({ "MDX": mdx }));
    assert_eq!(st, 400, "west has no r9");
}

/// A weight of Tot's r2 changed in one database, then in the other: each
/// total changes with its own weights alone.
#[test]
fn a_weight_changed_in_one_changes_its_totals_alone() {
    let s = twins(false);
    warm(&s);
    let edge = "Dimensions('R')/Hierarchies('R')/Edges(ParentName='Tot',ComponentName='r2')";
    s.ok(E, "PATCH", edge, json!({ "Weight": 7 }));
    let tot = "SELECT {[M].[M].[v], [M].[M].[w]} ON 0, {[R].[R].[Tot]} ON 1 FROM [C]";
    for _ in 0..2 {
        // 1 + 7 * 2 + 3; w 2 + 7 * 4 + 6.
        assert_eq!(s.values(E, tot), nums(&[18, 36]));
        assert_eq!(s.values(W, tot), nums(&[500, 1500]));
    }
    s.ok(W, "PATCH", edge, json!({ "Weight": 1 }));
    for _ in 0..2 {
        assert_eq!(s.values(E, tot), nums(&[18, 36]));
        // 100 + 200 + 2 * 300.
        assert_eq!(s.values(W, tot), nums(&[900, 2700]));
    }
}

/// A dynamic subset of one name filtering on the cube's cells in both
/// databases: each keeps the members its own cells give, before and after
/// a cell of each is written.
#[test]
fn a_dynamic_subset_of_one_name_filters_each_databases_cells() {
    let s = twins(false);
    let expression = "{FILTER({[R].[R].Members}, [C].([M].[M].[v]) > 2.5)}";
    for db in [E, W] {
        s.ok(
            db,
            "POST",
            "Dimensions('R')/Hierarchies('R')/Subsets",
            json!({ "Name": "Big", "Expression": expression }),
        );
    }
    let mdx = format!("SELECT {{[M].[M].[v]}} ON 0, {} ON 1 FROM [C]", subset_set("R", "Big"));
    let listed = |db: &str| {
        let v = s.ok(db, "GET", "Dimensions('R')/Hierarchies('R')/Subsets('Big')/Elements?$select=Name", Value::Null);
        names(&v)
    };
    for _ in 0..2 {
        assert_eq!(s.rows_as(E, None, &mdx, 1), ["Tot", "r3"]);
        assert_eq!(s.rows_as(W, None, &mdx, 1), ["Tot", "r3", "r2", "r1"]);
        assert_eq!(listed(E), ["Tot", "r3"]);
        assert_eq!(listed(W), ["Tot", "r3", "r2", "r1"]);
    }
    s.put(E, "C", &["r1", "v"], json!(50));
    for _ in 0..2 {
        assert_eq!(s.rows_as(E, None, &mdx, 1), ["Tot", "r1", "r3"]);
        assert_eq!(s.rows_as(W, None, &mdx, 1), ["Tot", "r3", "r2", "r1"]);
    }
    s.put(W, "C", &["r1", "v"], json!(1));
    for _ in 0..2 {
        assert_eq!(s.rows_as(E, None, &mdx, 1), ["Tot", "r1", "r3"]);
        // Tot = 1 - 200 + 600.
        assert_eq!(s.rows_as(W, None, &mdx, 1), ["Tot", "r3", "r2"]);
        assert_eq!(listed(W), ["Tot", "r3", "r2"]);
    }
}

/// One set expression's text in both databases, before and after an
/// element is added under east's total: each database's members.
#[test]
fn set_expressions_of_one_text_are_each_databases_own() {
    let s = twins(false);
    let set = |db: &str| {
        let v = s.ok(
            db,
            "POST",
            "ExecuteMDXSetExpression?$expand=Tuples($expand=Members($select=Name))",
            json!({ "MDX": "{[R].[R].[Tot].Children}" }),
        );
        tuple_names(&v)
    };
    for _ in 0..2 {
        assert_eq!(set(E), ["r1", "r2", "r3"]);
        assert_eq!(set(W), ["r3", "r2", "r1"]);
    }
    s.ok(E, "POST", "Dimensions('R')/Hierarchies('R')/Elements", json!({ "Name": "r4", "Type": "Numeric" }));
    s.ok(
        E,
        "POST",
        "Dimensions('R')/Hierarchies('R')/Edges",
        json!({ "ParentName": "Tot", "ComponentName": "r4", "Weight": 1 }),
    );
    for _ in 0..2 {
        assert_eq!(set(E), ["r1", "r2", "r3", "r4"]);
        assert_eq!(set(W), ["r3", "r2", "r1"]);
    }
}

/// `NON EMPTY` rows of one query text in both databases, after a cell of
/// one and then of the other is cleared: each its own non-empty members.
#[test]
fn non_empty_rows_follow_each_databases_cells() {
    let s = twins(false);
    let mdx = "SELECT {[M].[M].[v]} ON 0, NON EMPTY {[R].[R].Members} ON 1 FROM [C]";
    for _ in 0..2 {
        assert_eq!(s.rows_as(E, None, mdx, 1), ["Tot", "r1", "r2", "r3"]);
        assert_eq!(s.rows_as(W, None, mdx, 1), ["Tot", "r3", "r2", "r1"]);
    }
    s.put(E, "C", &["r2", "v"], json!(0));
    for _ in 0..2 {
        assert_eq!(s.rows_as(E, None, mdx, 1), ["Tot", "r1", "r3"]);
        assert_eq!(s.rows_as(W, None, mdx, 1), ["Tot", "r3", "r2", "r1"]);
    }
    s.put(W, "C", &["r3", "v"], json!(0));
    for _ in 0..2 {
        assert_eq!(s.rows_as(E, None, mdx, 1), ["Tot", "r1", "r3"]);
        assert_eq!(s.rows_as(W, None, mdx, 1), ["Tot", "r2", "r1"]);
        // Tot = 100 - 200.
        assert_eq!(s.values(W, "SELECT {[M].[M].[v]} ON 0, {[R].[R].[Tot]} ON 1 FROM [C]"), nums(&[-100]));
    }
}

/// A filter of elements on an attribute of one name: each database's
/// elements, before and after east's values change.
#[test]
fn attribute_filters_of_one_name_are_each_databases_own() {
    let s = twins(false);
    for db in [E, W] {
        s.attribute(db, "R", "Label");
    }
    s.put(E, "}ElementAttributes_R", &["r1", "Label"], json!("x"));
    s.put(W, "}ElementAttributes_R", &["r2", "Label"], json!("x"));
    let x = |db: &str| {
        names(&s.ok(
            db,
            "GET",
            "Dimensions('R')/Hierarchies('R')/Elements?$select=Name&$filter=Attributes/Label eq 'x'",
            Value::Null,
        ))
    };
    for _ in 0..2 {
        assert_eq!(x(E), ["r1"]);
        assert_eq!(x(W), ["r2"]);
    }
    s.put(E, "}ElementAttributes_R", &["r1", "Label"], json!("y"));
    s.put(E, "}ElementAttributes_R", &["r3", "Label"], json!("x"));
    for _ in 0..2 {
        assert_eq!(x(E), ["r3"]);
        assert_eq!(x(W), ["r2"]);
    }
}

/// Attributes a query asks for (`DIMENSION PROPERTIES`) of one dimension
/// name: each database's, and east's new value once east's changes.
#[test]
fn dimension_properties_are_each_databases_own_after_an_edit() {
    let s = twins(false);
    for (db, label) in [(E, "east"), (W, "west")] {
        s.attribute(db, "R", "Label");
        for r in ["r1", "r2"] {
            s.put(db, "}ElementAttributes_R", &[r, "Label"], json!(format!("{label} {r}")));
        }
    }
    let mdx =
        "SELECT {[M].[M].[v]} ON 0, {[R].[R].[r1], [R].[R].[r2]} DIMENSION PROPERTIES [R].[R].[Label] ON 1 FROM [C]";
    let labels = |db: &str| -> Vec<Value> {
        let v = s.ok(
            db,
            "POST",
            "ExecuteMDX?$expand=Axes($expand=Tuples($expand=Members($select=Name,Attributes)))",
            json!({ "MDX": mdx }),
        );
        v["Axes"][1]["Tuples"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["Members"][0]["Attributes"]["Label"].clone())
            .collect()
    };
    for _ in 0..2 {
        assert_eq!(labels(E), [json!("east r1"), json!("east r2")]);
        assert_eq!(labels(W), [json!("west r1"), json!("west r2")]);
    }
    s.put(E, "}ElementAttributes_R", &["r2", "Label"], json!("east two"));
    for _ in 0..2 {
        assert_eq!(labels(E), [json!("east r1"), json!("east two")]);
        assert_eq!(labels(W), [json!("west r1"), json!("west r2")]);
    }
}

/// A kept cellset of each database, read again after east's cell and
/// attribute were written and an element was added there: west's cellset
/// as it was made; east's cells as they were when made (a cellset keeps
/// the values its query read) and its members east's.
#[test]
fn kept_cellsets_of_both_read_again_after_one_database_changed() {
    let s = twins(false);
    for db in [E, W] {
        s.attribute(db, "R", "Label");
        s.put(db, "}ElementAttributes_R", &["r1", "Label"], json!(format!("{db} one")));
    }
    let id =
        |db: &str| s.ok(db, "POST", "ExecuteMDX?$select=ID", json!({ "MDX": VW }))["ID"].as_str().unwrap().to_string();
    let (e, w) = (id(E), id(W));
    let read = |db: &str, id: &str| -> (Vec<Value>, Vec<String>) {
        let v = s.ok(
            db,
            "GET",
            &format!(
                "Cellsets('{id}')?$expand=Cells($select=Value),Axes($expand=Tuples($expand=Members($select=Name,Attributes/Label)))"
            ),
            Value::Null,
        );
        let cells = v["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect();
        let members = v["Axes"][1]["Tuples"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                let m = &t["Members"][0];
                format!("{} {}", m["Name"].as_str().unwrap(), m["Attributes"]["Label"].as_str().unwrap_or(""))
            })
            .collect();
        (cells, members)
    };
    let west_members = ["Tot ", "r1 west one", "r2 ", "r3 "];
    assert_eq!(read(W, &w), (west_values(), west_members.map(String::from).to_vec()));
    s.put(E, "C", &["r1", "v"], json!(40));
    s.put(E, "}ElementAttributes_R", &["r1", "Label"], json!("east again"));
    s.ok(E, "POST", "Dimensions('R')/Hierarchies('R')/Elements", json!({ "Name": "r0", "Type": "Numeric" }));
    for _ in 0..2 {
        assert_eq!(read(W, &w), (west_values(), west_members.map(String::from).to_vec()));
        let (cells, members) = read(E, &e);
        assert_eq!(cells, east_values());
        // (Its members' stored attributes as the query found them, or as
        // they are now: which one is for the reference server to show.
        // Never west's.)
        assert!(
            members == ["Tot ", "r1 east one", "r2 ", "r3 "] || members == ["Tot ", "r1 east again", "r2 ", "r3 "],
            "{members:?}"
        );
    }
    // New queries read the new values.
    assert_eq!(s.values(E, "SELECT {[M].[M].[v]} ON 0, {[R].[R].[Tot]} ON 1 FROM [C]"), nums(&[45]));
    assert_eq!(s.values(W, "SELECT {[M].[M].[v]} ON 0, {[R].[R].[Tot]} ON 1 FROM [C]"), nums(&[500]));
}

/// A process of one name reading an attribute and a cell by name in each
/// database: each writes its own database's values, run in turns.
#[test]
fn a_process_reading_attributes_and_cells_reads_its_own_databases() {
    let s = twins(false);
    for db in [E, W] {
        s.attribute(db, "R", "Label");
        s.put(db, "}ElementAttributes_R", &["r1", "Label"], json!(format!("{db} one")));
        s.ok(
            db,
            "POST",
            "Processes",
            json!({ "Name": "Copy", "PrologProcedure":
                "CellPutS(ATTRS('R', 'r1', 'Label'), 'C', 'r1', 'p');\r\nCellPutN(CellGetN('C', 'Tot', 'v'), 'Mults', 'rate', 'w');\r\n" }),
        );
    }
    let run = |db: &str| {
        let v = s.ok(db, "POST", &format!("Processes('Copy')/{SCHEMA_ALIAS}.ExecuteWithReturn"), json!({}));
        assert_eq!(v["ProcessExecuteStatusCode"], "CompletedSuccessfully", "{db}: {v}");
    };
    let mdx = "SELECT {[M].[M].[p]} ON 0, {[R].[R].[r1]} ON 1 FROM [C]";
    let total = "SELECT {[M].[M].[w]} ON 0, {[Mk].[Mk].[rate]} ON 1 FROM [Mults]";
    run(E);
    run(W);
    assert_eq!(s.values(E, mdx), [json!("east one")]);
    assert_eq!(s.values(W, mdx), [json!("west one")]);
    assert_eq!(s.values(E, total), nums(&[6]));
    assert_eq!(s.values(W, total), nums(&[500]));
    s.put(W, "}ElementAttributes_R", &["r1", "Label"], json!("west again"));
    run(W);
    run(E);
    assert_eq!(s.values(E, mdx), [json!("east one")]);
    assert_eq!(s.values(W, mdx), [json!("west again")]);
}

/// A hierarchy's members listed through the REST elements of both
/// databases, after one's element was deleted: each its own count and
/// names.
#[test]
fn element_listings_after_one_database_deleted_an_element() {
    let s = twins(false);
    let listed = |db: &str| {
        let v = s.ok(db, "GET", "Dimensions('R')/Hierarchies('R')/Elements?$select=Name&$count=true", Value::Null);
        (v["@odata.count"].clone(), names(&v))
    };
    for _ in 0..2 {
        assert_eq!(listed(E), (json!(4), ["Tot", "r1", "r2", "r3"].map(String::from).to_vec()));
        assert_eq!(listed(W), (json!(4), ["r3", "r2", "r1", "Tot"].map(String::from).to_vec()));
    }
    s.ok(W, "DELETE", "Dimensions('R')/Hierarchies('R')/Elements('r3')", Value::Null);
    for _ in 0..2 {
        assert_eq!(listed(E), (json!(4), ["Tot", "r1", "r2", "r3"].map(String::from).to_vec()));
        assert_eq!(listed(W), (json!(3), ["r2", "r1", "Tot"].map(String::from).to_vec()));
        assert_eq!(s.rows_as(W, None, ALL, 1), ["Tot", "r2", "r1"]);
        assert_eq!(s.values(E, VW), east_values());
    }
}
