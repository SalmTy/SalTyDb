//! Rights in models of any shape: security cubes over other dimensions
//! than theirs, dimensions hidden whole and reached another way, elements
//! hidden above, below and beside those that are read, names with signs.

use super::kit::*;
use serde_json::{json, Value};

fn made(s: &Server, who: &str, name: &str, dims: &[&str]) -> Answer {
    let binds: Vec<String> = dims.iter().map(|d| format!("Dimensions('{d}')")).collect();
    s.by(who, "POST", "Cubes", json!({ "Name": name, "Dimensions@odata.bind": binds }))
}

fn there(s: &Server, cube: &str) -> bool {
    s.get(ADMIN, &at_cube(cube)).status == 200
}

// ----- security cubes over other dimensions than theirs -----

#[test]
fn a_cube_of_rights_is_over_its_objects_and_the_groups_in_that_order() {
    // (Rights are read by position: turned round, a right given to one
    // group on one cube would be another's on another.)
    let s = started();
    for (cube, objects) in [
        ("}CubeSecurity", "}Cubes"),
        ("}DimensionSecurity", "}Dimensions"),
        ("}ElementSecurity_A", "A"),
        ("}elementsecurity_m", "M"),
    ] {
        for dims in [
            vec!["}Groups", objects],
            vec!["}Clients", "}Groups"],
            vec![objects, "M ", "}Groups"],
            vec![objects, "}Clients"],
        ] {
            let r = made(&s, ADMIN, cube, &dims);
            assert_eq!((r.status, there(&s, cube)), (400, false), "{cube} {dims:?}: {}", r.text);
        }
        assert_eq!(made(&s, ADMIN, cube, &[objects, "}Groups"]).status, 201, "{cube}");
    }
    s.put("}CubeSecurity", &["C", "G1"], "READ");
    s.put("}ElementSecurity_A", &["a", "G1"], "READ");
    s.put("}ElementSecurity_M", &["v", "G1"], "READ");
    s.put("}DimensionSecurity", &["A", "G1"], "READ");
    assert_eq!(s.names("u1", "ModelDimensions()"), ["A"]);
    s.put("}DimensionSecurity", &["M", "G1"], "READ");
    assert_eq!(s.grid("u1", "SELECT {[M].[M].Members} ON 0 FROM [C] WHERE ([A].[A].[a])"), [json!(10)]);
}

#[test]
fn cell_security_that_no_cell_could_go_by_is_not_made() {
    // `docs/security.md`: some of the cube's dimensions, then `}Groups`.
    let s = started();
    s.dim("Y", "y1 y2", "");
    let cube = "}CellSecurity_C";
    for dims in [
        vec!["}Groups", "A", "M"],
        vec!["A", "Y", "}Groups"],
        vec!["A", "M"],
        vec!["A", "}Groups", "M"],
        vec!["A", "}Clients"],
    ] {
        let r = made(&s, ADMIN, cube, &dims);
        assert_eq!((r.status, there(&s, cube)), (400, false), "{dims:?}: {}", r.text);
    }
    s.cells("G1", &[("a", "v", "NONE")]);
    assert_eq!(s.cell_of("u1", "C", &[("A", "a"), ("M", "v")]), Value::Null);
}

#[test]
fn a_process_makes_no_cube_of_rights_turned_round() {
    let s = started();
    for (cube, turned, right) in [
        ("}CubeSecurity", "'}Groups', '}Cubes'", "'}Cubes', '}Groups'"),
        ("}CellSecurity_C", "'}Groups', 'A', 'M'", "'A', 'M', '}Groups'"),
    ] {
        let r = s.unsaved(ADMIN, &format!("CubeCreate('{cube}', {turned});"));
        assert_ne!(r.body["ProcessExecuteStatusCode"], "CompletedSuccessfully", "{}", r.text);
        assert!(!there(&s, cube), "{cube}");
        s.run(&format!("CubeCreate('{cube}', {right});"));
        assert!(there(&s, cube), "{cube}");
    }
}

#[test]
fn a_cube_of_rights_refused_in_a_change_set_takes_the_rest_with_it() {
    let s = started();
    let cookie = s.session(ADMIN, "pw");
    let cube = |name: &str, dims: [&str; 2]| {
        let binds: Vec<String> = dims.iter().map(|d| format!("Dimensions('{d}')")).collect();
        ("g", "POST", "Cubes", json!({ "Name": name, "Dimensions@odata.bind": binds }))
    };
    let r = s.batch(&cookie, &[cube("Twin", ["A", "M"]), cube("}CubeSecurity", ["}Groups", "}Cubes"])]);
    assert!(r.iter().any(|(status, _)| *status == 400), "{r:?}");
    assert!(!there(&s, "Twin") && !there(&s, "}CubeSecurity"));
    let r = s.batch(&cookie, &[cube("Twin", ["A", "M"]), cube("}CubeSecurity", ["}Cubes", "}Groups"])]);
    assert!(r.iter().all(|(status, _)| *status == 201), "{r:?}");
    s.get("u1", "Cubes('Twin')").refused(404, "278");
}

#[test]
fn cell_security_over_dimensions_in_another_order_hides_the_same_cells() {
    let s = started();
    s.dim("Y", "y1 y2", "");
    s.cube("K", &["A", "Y", "M"]);
    for (i, a) in ["a", "b", "c"].iter().enumerate() {
        for (j, y) in ["y1", "y2"].iter().enumerate() {
            s.put("K", &[a, y, "v"], (10 * i + j) as i32 + 1);
        }
    }
    s.cube("}CellSecurity_K", &["M", "A", "}Groups"]);
    s.put("}CellSecurity_K", &["v", "b", "G1"], "NONE");
    s.put("}CellSecurity_K", &["v", "c", "G1"], "READ");
    let q = "SELECT {[A].[A].[a], [A].[A].[b], [A].[A].[c]} * {[Y].[Y].Members} ON 0 FROM [K] WHERE ([M].[M].[v])";
    assert_eq!(s.grid("u1", q), [json!(1), json!(2), Value::Null, Value::Null, json!(21), json!(22)]);
    for y in ["y1", "y2"] {
        s.write("u1", "K", &["a", y, "v"], 5).ok();
        s.write("u1", "K", &["b", y, "v"], 5).refused(400, "149");
        s.write("u1", "K", &["c", y, "v"], 5).refused(400, "149");
        s.write("u1", "K", &["b", y, "w"], 5).ok();
    }
}

// ----- entries on totals -----

#[test]
fn cell_security_on_a_total_is_that_of_the_total_alone() {
    let s = started();
    s.cells("G1", &[("Tot", "v", "NONE"), ("b", "w", "NONE")]);
    s.put("C", &["b", "w"], 5);
    let q = |m: &str| format!("SELECT {{[A].[A].Members}} ON 0 FROM [C] WHERE ([M].[M].[{m}])");
    assert_eq!(s.grid("u1", &q("v")), [Value::Null, json!(10), json!(20), json!(40)]);
    // (The other way: a total goes on including a hidden leaf.)
    assert_eq!(s.grid("u1", &q("w")), [json!(5), Value::Null, Value::Null, Value::Null]);
    s.write("u1", "C", &["a", "v"], 11).ok();
    assert_eq!(s.cell("Tot", "v"), 71);
}

// ----- elements hidden above, below and beside -----

/// Cube `D` of `P` (`Top` of `Mid` and `z`, `Mid` of `x` and `y`) and `M`,
/// 1, 2 and 4 at v in x, y and z; `Mid` hidden from `G1`.
fn hidden_between() -> Server {
    let s = started();
    s.dim("P", "Top:C Mid:C x y z", "Top>Mid Top>z Mid>x Mid>y");
    s.cube("D", &["P", "M"]);
    for (p, v) in [("x", 1), ("y", 2), ("z", 4)] {
        s.put("D", &[p, "v"], v);
    }
    s.elements("P", "G1", "Top:WRITE x:WRITE y:WRITE z:WRITE");
    s
}

#[test]
fn a_hidden_element_between_two_read_ones_is_in_no_listing_and_they_are() {
    let s = hidden_between();
    let p = hier("P");
    assert_eq!(s.names("u1", &format!("{p}/Elements")), ["Top", "x", "y", "z"]);
    let edges = s.get("u1", &format!("{p}/Edges"));
    let pairs: Vec<(&str, &str)> = edges.ok().body["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["ParentName"].as_str().unwrap(), e["ComponentName"].as_str().unwrap()))
        .collect();
    assert_eq!(pairs, [("Top", "z")]);
    let whole = "$expand=Hierarchies($expand=Elements($expand=Parents,Components,Edges),Edges,Members,DefaultMember)";
    let r = s.get("u1", &format!("Dimensions('P')?{whole}"));
    r.ok().silent_of("Mid");
    assert!(r.text.contains("\"x\""), "{}", r.text);
    assert_eq!(s.names("u1", &format!("{p}/Elements('x')/Parents")), Vec::<String>::new());
    assert_eq!(s.names("u1", &format!("{p}/Elements('Top')/Components")), ["z"]);
    assert_eq!(s.names(ADMIN, &format!("{p}/Elements('x')/Parents")), ["Mid"]);
}

#[test]
fn a_total_counts_what_lies_beneath_a_hidden_element() {
    // `docs/security.md`: consolidations still include what is hidden.
    let s = hidden_between();
    let q = "SELECT {[P].[P].Members} ON 0 FROM [D] WHERE ([M].[M].[v])";
    assert_eq!(s.grid("u1", q), [json!(7), json!(1), json!(2), json!(4)]);
    s.write("u1", "D", &["x", "v"], 11).ok();
    assert_eq!(s.grid("u1", q)[0], 17);
    s.write("u1", "D", &["Mid", "v"], "P30").refused(404, "278");
    assert_eq!(s.grid(ADMIN, q), [json!(17), json!(13), json!(11), json!(2), json!(4)]);
}

#[test]
fn a_consolidation_of_another_hierarchy_is_hidden_by_its_own_entry() {
    let s = started();
    s.admin("POST", "Dimensions('A')/Hierarchies", hierarchy("Region", "West:C East:C a b c", "West>a West>b East>c"));
    s.elements("A", "G1", "Tot:READ a:READ b:READ c:READ Region:East:READ");
    let region = "Dimensions('A')/Hierarchies('Region')";
    let mut listed = s.names("u1", &format!("{region}/Elements"));
    listed.sort();
    assert_eq!(listed, ["East", "a", "b", "c"]);
    s.get("u1", &format!("{region}/Elements('West')")).refused(404, "278");
    assert!(!s.set("u1", "{[A].[Region].Members}").contains(&"West".to_string()));
    let sliced = |who: &str, e: &str| {
        s.mdx(who, "$expand=Cells", &format!("SELECT {{[M].[M].[v]}} ON 0 FROM [C] WHERE ([A].[Region].[{e}])"))
    };
    assert_eq!(sliced("u1", "West").status, 400);
    assert_eq!(sliced("u1", "East").ok().body["Cells"][0]["Value"], 40);
    assert_eq!(sliced(ADMIN, "West").ok().body["Cells"][0]["Value"], 30);
}

#[test]
fn an_element_is_hidden_in_whichever_dimension_of_a_cube() {
    // Every dimension has an element h; it is hidden in one at a time.
    let s = started();
    let dims = ["D0", "D1", "D2", "D3"];
    for d in dims {
        s.dim(d, "h k", "");
    }
    s.cube("K", &dims);
    s.put("K", &["h", "h", "h", "h"], 1);
    let update = |body: Value| s.by("u1", "POST", &act("Cubes('K')", "Update"), body);
    for hidden in dims {
        s.elements(hidden, "G1", "h:NONE k:WRITE");
        let mut names = ["k"; 4];
        let place = dims.iter().position(|d| *d == hidden).unwrap();
        // (The others not yet closed or opened again: h is theirs to use.)
        update(json!({ "Cells": [{ "Tuple": names }], "Value": 2 })).ok();
        names[place] = "h";
        let cell: Vec<(&str, &str)> = dims.iter().copied().zip(names).collect();
        update(json!({ "Cells": [{ "Tuple": names }], "Value": 3 })).refused(404, "278");
        update(json!({ "Cells": [{ "Tuple@odata.bind": bind(&cell) }], "Value": 3 })).refused(404, "278");
        let sets: Vec<String> = dims.iter().map(|d| format!("{{[{d}].[{d}].Members}}")).collect();
        let r = s.mdx("u1", "$expand=Cells($select=Ordinal)", &format!("SELECT {} ON 0 FROM [K]", sets.join("*")));
        assert_eq!(r.ok().body["Cells"].as_array().unwrap().len(), 8, "{hidden}");
        s.put(&format!("}}ElementSecurity_{hidden}"), &["h", "G1"], "WRITE");
        update(json!({ "Cells": [{ "Tuple": names }], "Value": 4 })).ok();
    }
}

#[test]
fn an_element_hidden_in_one_dimension_is_read_by_its_name_in_another() {
    let s = started();
    s.dim("Buy", "x y", "");
    s.dim("Sell", "x y", "");
    s.cube("K", &["Buy", "Sell"]);
    s.put("K", &["y", "x"], 9);
    s.put("K", &["x", "y"], 8);
    s.elements("Buy", "G1", "y:WRITE");
    assert_eq!(s.set("u1", "{[Buy].[Buy].Members}"), ["y"]);
    assert_eq!(s.set("u1", "{[Sell].[Sell].Members}"), ["x", "y"]);
    assert_eq!(s.cell_of("u1", "K", &[("Buy", "y"), ("Sell", "x")]), 9);
    s.write("u1", "K", &["y", "x"], 10).ok();
    s.write("u1", "K", &["x", "y"], 10).refused(404, "278");
    s.get("u1", &format!("{}/Elements('x')", hier("Sell"))).ok();
    s.get("u1", &format!("{}/Elements('x')", hier("Buy"))).refused(404, "278");
}

#[test]
fn a_hidden_default_member_is_not_where_a_query_stands() {
    let s = started();
    s.run("CellPutS('c', '}HierarchyProperties', 'A', 'hierarchy0', 'defaultMember'); ");
    s.run("RefreshMdxHierarchy('A');");
    let q = "SELECT {[M].[M].[v]} ON 0 FROM [C]";
    let default = |who: &str| s.get(who, &format!("{}/DefaultMember", hier("A"))).ok().body["Name"].clone();
    assert_eq!((s.grid("u1", q), default("u1")), (vec![json!(40)], json!("c")));
    s.elements("A", "G1", "a:READ b:READ");
    assert_eq!((s.grid("u1", q), default("u1")), (vec![json!(10)], json!("a")));
    assert_eq!(s.set("u1", "{[A].[A].DefaultMember}"), ["a"]);
    assert_eq!(s.grid(ADMIN, q), [json!(40)]);
}

// ----- names -----

#[test]
fn names_with_signs_are_hidden_as_plain_ones() {
    let s = started();
    // (An object's name may hold brackets and braces, an element's anything.)
    let (d, open, shut) = ("Pier [x]^y", "a;b/c", "it's]a%27");
    let elements = json!([{ "Name": open, "Type": "Numeric" }, { "Name": shut, "Type": "Numeric" }]);
    s.admin("POST", "Dimensions", json!({ "Name": d, "Hierarchies": [{ "Name": d, "Elements": elements }] }));
    s.cube("K [1]", &[d, "M"]);
    s.put("K [1]", &[open, "v"], 1);
    s.put("K [1]", &[shut, "v"], 2);
    s.cube(&format!("}}ElementSecurity_{d}"), &[d, "}Groups"]);
    s.put(&format!("}}ElementSecurity_{d}"), &[open, "G1"], "WRITE");
    let at = hier(d);
    assert_eq!(s.names("u1", &format!("{at}/Elements")), [open]);
    s.get("u1", &format!("{at}/Elements('{}')", in_address(open))).ok();
    s.get("u1", &format!("{at}/Elements('{}')", in_address(shut))).refused(404, "278");
    s.get(ADMIN, &format!("{at}/Elements('{}')", in_address(shut))).ok();
    let m = d.replace(']', "]]");
    let q =
        |e: &str| format!("SELECT {{[{m}].[{m}].[{}]}} ON 0 FROM [K [1]]] WHERE ([M].[M].[v])", e.replace(']', "]]"));
    assert_eq!((s.grid("u1", &q(open)), s.grid(ADMIN, &q(shut))), (vec![json!(1)], vec![json!(2)]));
    assert!(!s.grid("u1", &q(shut)).contains(&json!(2)));
    let update = act(&at_cube("K [1]"), "Update");
    let write = |e: &str| s.by("u1", "POST", &update, json!({ "Cells": [{ "Tuple": [e, "v"] }], "Value": 5 }));
    write(open).ok();
    write(shut).refused(404, "278");
}

#[test]
fn cell_security_reaches_a_cube_whose_name_has_signs() {
    let s = started();
    s.cube("K [1]]", &["A", "M"]);
    s.put("K [1]]", &["a", "v"], 1);
    s.put("K [1]]", &["b", "v"], 2);
    s.cube("}CellSecurity_K [1]]", &["A", "M", "}Groups"]);
    s.put("}CellSecurity_K [1]]", &["a", "v", "G1"], "NONE");
    let q = "SELECT {[A].[A].[a], [A].[A].[b]} ON 0 FROM [K [1]]]]] WHERE ([M].[M].[v])";
    assert_eq!(s.grid("u1", q), [Value::Null, json!(2)]);
    s.write("u1", "K [1]]", &["a", "v"], 3).refused(400, "149");
    s.write("u1", "K [1]]", &["b", "v"], 3).ok();
}

#[test]
fn a_hidden_thing_is_hidden_under_every_spelling_of_its_name() {
    // Names are the same in any case and with any spaces, outside ASCII too.
    let s = started();
    s.dim("Kai", "Änderung über", "");
    s.cube("Umsätze", &["Kai", "M"]);
    s.cube("Offen", &["Kai", "M"]);
    s.put("Offen", &["Änderung", "v"], 3);
    s.elements("Kai", "G1", "über:WRITE");
    s.rights("}CubeSecurity", "G1", "Offen:WRITE");
    for e in ["Änderung", "änderung", "ÄNDE RUNG", " änderung "] {
        s.write("u1", "Offen", &[e, "v"], 1).refused(404, "278");
        assert_eq!(
            s.grid("u1", &format!("SELECT {{[Kai].[Kai].[{e}],[Kai].[Kai].[über]}} ON 0 FROM [Offen]")),
            [Value::Null]
        );
        s.write(ADMIN, "Offen", &[e, "v"], 3).ok();
    }
    s.write("u1", "Offen", &["ÜBER", "v"], 1).ok();
    for cube in ["Umsätze", "umsätze", "UMSÄTZE", "Um sätze"] {
        s.mdx("u1", "", &format!("SELECT {{[M].[M].[v]}} ON 0 FROM [{cube}]")).refused(400, "65");
        s.mdx(ADMIN, "", &format!("SELECT {{[M].[M].[v]}} ON 0 FROM [{cube}]")).ok();
        s.write("u1", cube, &["über", "v"], 1).refused(404, "278");
    }
    s.mdx("u1", "", "SELECT {[M].[M].[v]} ON 0 FROM [OF FEN]").ok();
}

#[test]
fn a_right_written_under_another_spelling_is_the_elements() {
    let s = started();
    s.attribute("A", "Code", "Alias");
    s.put("}ElementAttributes_A", &["b", "Code"], "BB");
    s.cube("}elementsecurity_a", &["a", "}groups"]);
    s.put("}ElementSecurity_A", &["bb", "g 1"], "write");
    assert_eq!(s.names("u1", &format!("{}/Elements", hier("A"))), ["b"]);
    s.write("u1", "C", &["b", "v"], 21).ok();
    s.write("u1", "C", &["a", "v"], 21).refused(404, "278");
}

// ----- attributes -----

#[test]
fn an_attribute_of_a_hidden_element_is_not_written_nor_told_by_a_clash() {
    let s = started();
    s.dim("P", "north Secretum", "");
    s.cube("}CubeSecurity", &["}Cubes", "}Groups"]);
    s.attribute("P", "Code", "Alias");
    s.attribute("P", "Note", "String");
    s.put("}ElementAttributes_P", &["Secretum", "Code"], "P77");
    s.elements("P", "G1", "north:WRITE");
    let write = |e: &str, a: &str, v: &str| s.write("u1", "}ElementAttributes_P", &[e, a], v);
    write("Secretum", "Note", "x").refused(404, "278");
    write("north", "Note", "x").ok();
    // (The alias is taken: by whom is not said.)
    let r = write("north", "Code", "P77");
    assert!(r.status >= 400, "{}", r.text);
    r.silent_of("Secretum");
    write("north", "Code", "P01").ok();
    assert_eq!(s.get(ADMIN, &format!("{}/Elements('Secretum')", hier("P"))).body["Attributes"]["Code"], "P77");
}

// ----- a dimension hidden whole -----

/// [`started`], and `Vault` of `gold` and `lead`, hidden from `G1`; with
/// the subset `metals`, and `V`, a view with it, of cube `S` of it and `M`.
fn vault() -> Server {
    let s = started();
    s.dim("Vault", "gold lead", "");
    s.attribute("Vault", "Note", "String");
    s.put("}ElementAttributes_Vault", &["gold", "Note"], "hush");
    s.cube("S", &["Vault", "M"]);
    let subsets = format!("{}/Subsets", hier("Vault"));
    s.admin("POST", &subsets, json!({ "Name": "metals", "Elements@odata.bind": bind(&[("Vault", "gold")]) }));
    s.admin("POST", &subsets, json!({ "Name": "all", "Expression": "{[Vault].[Vault].Members}" }));
    s.rights("}DimensionSecurity", "G1", "A:READ M:READ");
    s
}

#[test]
fn a_hidden_dimension_is_not_listed_by_a_view_that_has_it() {
    let s = vault();
    let named = |d: &str, n: &str| json!({ "Subset@odata.bind": format!("{}/Subsets('{n}')", hier(d)) });
    let own = |d: &str| json!({ "Subset": { "Hierarchy@odata.bind": hier(d), "Expression": format!("{{[{d}].[{d}].Members}}") } });
    let kind = format!("#{}.NativeView", saltydb_server::compat::TYPE_NAMESPACE);
    let mut title = own("Vault");
    title["Selected@odata.bind"] = bind(&[("Vault", "gold")])[0].clone();
    for (name, rows, titles) in [
        ("Named", json!([named("Vault", "metals")]), json!([])),
        ("Dynamic", json!([named("Vault", "all")]), json!([])),
        ("Own", json!([own("Vault")]), json!([])),
        ("Titled", json!([]), json!([title])),
    ] {
        let view = json!({ "@odata.type": kind, "Name": name, "Columns": [own("M")], "Rows": rows, "Titles": titles });
        s.admin("POST", "Cubes('S')/Views", view);
        let axis = if name == "Titled" { "Titles" } else { "Rows" };
        for path in [
            format!("Cubes('S')/Views('{name}')/{axis}?$expand=Subset($expand=Elements)"),
            format!("Cubes('S')/Views('{name}')/{axis}?$expand=Subset($expand=Elements($select=Attributes))"),
        ] {
            s.get("u1", &path).ok().silent_of("gold").silent_of("hush");
            assert!(s.get(ADMIN, &path).ok().text.contains("hush"), "{path}");
        }
        // The other dimension of the view is shown as ever.
        let columns = s.get("u1", &format!("Cubes('S')/Views('{name}')/Columns?$expand=Subset($expand=Elements)"));
        assert_eq!(names(&columns.body["value"][0]["Subset"]["Elements"]), ["v", "w", "x", "s"], "{}", columns.text);
    }
    let selected = "Cubes('S')/Views('Titled')/Titles?$expand=Selected";
    s.get("u1", selected).ok().silent_of("gold");
    assert_eq!(s.get(ADMIN, selected).body["value"][0]["Selected"]["Name"], "gold");
}

#[test]
fn a_picklist_offers_nothing_of_a_hidden_dimension() {
    let s = vault();
    s.attribute("M", "Picklist", "String");
    let offered = |who: &str| {
        let q = "SELECT {[M].[M].[s]} ON 0 FROM [C] WHERE ([A].[A].[a])";
        s.mdx(who, "$expand=Cells($select=PicklistValues)", q).ok().body["Cells"][0]["PicklistValues"].clone()
    };
    for (list, all) in [
        ("dimension:Vault", json!(["gold", "lead"])),
        ("subset:Vault:metals", json!(["gold"])),
        ("subset:Vault:all", json!(["gold", "lead"])),
    ] {
        // (The attribute's own cell is held to the list too: emptied first.)
        s.put("}ElementAttributes_M", &["s", "Picklist"], "");
        s.put("}ElementAttributes_M", &["s", "Picklist"], list);
        assert_eq!(offered(ADMIN), all, "{list}");
        let shown = offered("u1");
        assert!(shown.as_array().is_none_or(Vec::is_empty), "{list}: {shown}");
    }
    s.put("}ElementAttributes_M", &["s", "Picklist"], "");
    s.put("}ElementAttributes_M", &["s", "Picklist"], "dimension:A");
    assert_eq!(offered("u1"), json!(["Tot", "a", "b", "c"]));
}

#[test]
fn a_hidden_dimensions_attributes_and_subsets_are_as_those_of_none() {
    let s = vault();
    let v = hier("Vault");
    for path in [
        "Dimensions('Vault')".to_string(),
        v.clone(),
        format!("{v}/Elements('gold')"),
        format!("{v}/Elements/$count"),
        format!("{v}/Subsets('metals')/Elements"),
        format!("{v}/ElementAttributes"),
        "Cubes('S')/Dimensions('Vault')".to_string(),
    ] {
        s.get("u1", &path).refused(404, "278");
        s.get(ADMIN, &path).ok();
        s.get(
            "u1",
            &path
                .replace("Vault", "A")
                .replace("gold", "a")
                .replace("/Subsets('metals')", "")
                .replace("('S')", "('C')"),
        )
        .ok();
    }
    let subset = json!({ "Name": "Mine", "Expression": "{[Vault].[Vault].Members}" });
    s.by("u1", "POST", &format!("{v}/PrivateSubsets"), subset.clone()).refused(404, "278");
    s.by("u1", "POST", &act(&v, "CreateSessionSubset"), json!({ "Subset": subset })).refused(404, "278");
    assert_eq!(s.names("u1", "ModelDimensions()"), ["A", "M"]);
}

#[test]
fn a_dimension_to_read_is_no_right_to_change_it() {
    // (Rights on a dimension show it: its elements are changed by the
    // administrators of the model alone.)
    let s = vault();
    s.put("}DimensionSecurity", &["A", "G1"], "ADMIN");
    let a = hier("A");
    s.by("u1", "POST", &format!("{a}/Elements"), json!({ "Name": "d", "Type": "Numeric" })).refused(400, "63");
    s.by("u1", "DELETE", &format!("{a}/Elements('a')"), Value::Null).refused(400, "63");
    s.by("u1", "DELETE", "Dimensions('A')", Value::Null).refused(400, "63");
    s.by("u1", "POST", &format!("{a}/Subsets"), json!({ "Name": "n", "Expression": "{[A].[A].Members}" }))
        .refused(400, "63");
    s.by("u1", "POST", &act("Dimensions('A')", "Lock"), json!({})).ok();
    s.by("u1", "POST", &act("Dimensions('A')", "Unlock"), json!({})).ok();
    assert_eq!(s.names("u1", &format!("{a}/Elements")).len(), 4);
}
