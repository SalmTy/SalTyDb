//! The shared OData fixture (`odata_common`) builds and holds what its
//! table says.

mod odata_common;

use odata_common::*;
use serde_json::{json, Value};

/// The elements of `QxItem`, in their order, with the types, levels and
/// places the table gives.
#[test]
fn the_items_are_as_the_table_says() {
    let all = ok(&format!("{ITEMS}?$select=Name,Type,Level,Index"));
    assert_eq!(names(&all), item_names());
    let index: Vec<u64> = field(&all, "Index").iter().map(|v| v.as_u64().unwrap()).collect();
    assert_eq!(index, (1..=26).collect::<Vec<u64>>());
    let levels: Vec<u64> = field(&all, "Level").iter().map(|v| v.as_u64().unwrap()).collect();
    assert_eq!(levels, [4, 1, 0, 0, 0, 3, 0, 2, 1, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    let of_type = |t: &str| -> Vec<String> {
        let v = &all["value"];
        v.as_array().unwrap().iter().filter(|e| e["Type"] == t).map(|e| e["Name"].as_str().unwrap().into()).collect()
    };
    assert_eq!(
        of_type("Consolidated"),
        ["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair", "Orphan Total"]
    );
    assert_eq!(of_type("String"), ["note", "memo A"]);
    assert_eq!(count(&ok(&format!("{ITEMS}?$select=Name&$top=0&$count=true"))), Some(26));
}

/// The edges and their weights, the other hierarchies and the empty ones.
#[test]
fn the_edges_and_hierarchies_are_as_the_table_says() {
    let edges = ok(&format!("{ITEM_EDGES}?$select=ParentName,ComponentName,Weight"));
    let edges = edges["value"].as_array().unwrap();
    assert_eq!(edges.len(), 13);
    let weight = |p: &str, c: &str| {
        edges.iter().find(|e| e["ParentName"] == p && e["ComponentName"] == c).map(|e| e["Weight"].as_f64().unwrap())
    };
    assert_eq!(weight("Kappa", "k2"), Some(2.0));
    assert_eq!(weight("Kappa", "Shared"), Some(0.5));
    assert_eq!(weight("Offset Pair", "l1"), Some(-1.0));
    assert_eq!(weight("Deeper", "bottom"), Some(0.0));
    let hierarchies = names(&ok("Dimensions('QxItem')/Hierarchies?$select=Name"));
    for h in ["QxItem", "Alt Path", "Void"] {
        assert!(hierarchies.contains(&h.to_string()), "{hierarchies:?}");
    }
    assert_eq!(names(&ok(&format!("{ALT_ITEMS}?$select=Name"))), ["Alt Root", "k1", "l1", "Shared", "alt only"]);
    for empty in
        ["Dimensions('QxItem')/Hierarchies('Void')/Elements", "Dimensions('QxEmpty')/Hierarchies('QxEmpty')/Elements"]
    {
        assert_eq!(count(&ok(&format!("{empty}?$count=true"))), Some(0), "{empty}");
    }
    assert_eq!(names(&ok(&format!("{WHEN}?$select=Name"))).len(), 10);
    assert_eq!(names(&ok(&format!("{MEASURES}?$select=Name"))).len(), 6);
}

/// Attributes as set, and as they read when unset.
#[test]
fn the_attributes_are_as_the_table_says() {
    let attributes = |path: &str| ok(&format!("{path}?$select=Attributes"))["Attributes"].clone();
    assert_eq!(
        attributes(&format!("{ITEMS}('k1')")),
        json!({ "Caption": "k1", "Color": "red", "Score": 3, "Code": "K-ONE", "Flag": "Y" })
    );
    assert_eq!(
        attributes(&format!("{ITEMS}('Shared')")),
        json!({ "Caption": "Shared", "Color": "blue", "Score": 2.5, "Code": "it's shared", "Flag": "Y" })
    );
    // (Unset: string and numeric attributes are left out, an alias is the name.)
    assert_eq!(attributes(&format!("{ITEMS}('loose')")), json!({ "Caption": "loose", "Code": "loose" }));
    assert_eq!(
        attributes(&format!("{ITEMS}('O''Brien')")),
        json!({ "Caption": "O'Brien", "Color": "green", "Score": 7, "Code": "OB" })
    );
    assert_eq!(attributes(&format!("{ITEMS}('{UNICODE}')"))["Color"], UMLAUTS);
    assert_eq!(
        attributes(&format!("{WHEN}('M02')")),
        json!({ "Caption": "M02", "Days": 28, "Start": "2026-02-01", "Short": "Feb" })
    );
    assert_eq!(attributes(&format!("{MEASURES}('Price')")), json!({ "Caption": "Price", "Unit": "usd" }));
}

/// Cubes, their views, the rule's values, subsets and processes.
#[test]
fn the_cubes_subsets_and_processes_are_there() {
    let cubes =
        ok("Cubes?$select=Name&$filter=startswith(Name,'Qx')&$expand=Dimensions($select=Name),Views($select=Name)");
    assert_eq!(names(&cubes), ["QxSales", "QxPlan", "QxCal"]);
    assert_eq!(names(&json!({ "value": cubes["value"][0]["Dimensions"] })), ["QxItem", "QxWhen", "QxMeasure"]);
    assert_eq!(names(&json!({ "value": cubes["value"][0]["Views"] })), [VIEW_REVENUE, VIEW_UNITS]);
    let grid = mdx(
        "SELECT {[QxMeasure].[QxMeasure].[Revenue]} ON 0, \
         {[QxItem].[QxItem].[k1],[QxItem].[QxItem].[Shared],[QxItem].[QxItem].[l1]} ON 1 \
         FROM [QxSales] WHERE ([QxWhen].[QxWhen].[FY])",
        "Cells($select=Value)",
    );
    let values: Vec<Value> = grid["Cells"].as_array().unwrap().iter().map(|c| c["Value"].clone()).collect();
    assert_eq!(values, [json!(20), json!(40), json!(-3)]);
    let subsets = ok(&format!("{ITEM_HIERARCHY}/Subsets?$select=Name&$expand=Elements($select=Name)"));
    assert_eq!(names(&subsets), ["Static Three", "Lambda Kids", "Nothing"]);
    assert_eq!(names(&json!({ "value": subsets["value"][1]["Elements"] })), ["l1", "Shared", "Deep"]);
    assert_eq!(names(&json!({ "value": subsets["value"][2]["Elements"] })), Vec::<String>::new());
    assert_eq!(names(&ok("Processes?$select=Name&$filter=startswith(Name,'Qx')")), ["Qx Clear", "Qx Load"]);
}

/// Element security: each user sees the elements of the groups.
#[test]
fn each_user_sees_the_elements_of_the_groups() {
    let seen = |user: &str| {
        let (status, body) = get_as(user, &format!("{ITEMS}?$select=Name"));
        assert_eq!(status, 200, "{user}: {body}");
        names(&body)
    };
    assert_eq!(seen("qx_ann"), ["Root Sum", "Kappa", "k1", "k2", "Shared", "loose", "O'Brien"]);
    assert_eq!(seen("qx_bob"), ["Root Sum", "Kappa", "k1", "k2", "Shared", "Lambda", "l1", "loose", "O'Brien"]);
    assert_eq!(seen("qx_cy"), Vec::<String>::new());
    assert_eq!(seen("Admin").len(), 26);
}

/// Literals with the characters a query string gives a meaning to are sent
/// encoded by `q`: each finds its element.
#[test]
fn literals_are_sent_as_written() {
    for name in ["R&D", "a+b", "O'Brien", PADDED, UNICODE, STRASSE, "x or y", "null", "100"] {
        let literal = name.replace('\'', "''");
        assert_eq!(filtered(ITEMS, &format!("Name eq '{literal}'")), [name], "{name}");
    }
}

/// Keys ignore case and spaces, filters do not.
#[test]
fn keys_ignore_case_and_filters_do_not() {
    assert_eq!(ok(&format!("{ITEMS}('kappa')?$select=Name"))["Name"], "Kappa");
    assert_eq!(ok(&format!("{ITEMS}('padded')?$select=Name"))["Name"], PADDED);
    assert_eq!(filtered(ITEMS, "Name eq 'kappa'"), Vec::<String>::new());
    assert_eq!(filtered(ITEMS, "Name eq 'padded'"), Vec::<String>::new());
}
