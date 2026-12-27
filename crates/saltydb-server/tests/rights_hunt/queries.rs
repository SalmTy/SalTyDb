//! Queries: no set, name, order or value of a query tells a user what they
//! may not see, by whichever function it is asked.

use super::kit::*;
use saltydb_core::compat::NAME_PREFIX;
use serde_json::{json, Value};

/// Asks `question` with a hidden thing standing low and standing high: the
/// answers may not differ.
#[track_caller]
fn tells_nothing<T: PartialEq + std::fmt::Debug>(set: impl Fn(f64), question: impl Fn() -> T) -> T {
    set(-1000.0);
    let low = question();
    set(1000.0);
    assert_eq!(low, question(), "the answer goes by what is hidden");
    low
}

// ----- sets cut and ordered by a value -----

#[test]
fn drilling_to_the_top_children_ranks_the_readable_ones() {
    let s = c_hidden();
    let top = |who: &str| s.rows(who, "DRILLDOWNMEMBERTOP({[A].[A].[Tot]}, {[A].[A].[Tot]}, 1, [M].[M].[v])");
    let seen = tells_nothing(|v| s.put("C", &["c", "v"], v), || top("u1"));
    assert_eq!(seen, ["Tot", "b"]);
    assert_eq!(top(ADMIN), ["Tot", "c"]);
}

#[test]
fn drilling_a_level_to_its_bottom_children_ranks_the_readable_ones() {
    let s = c_hidden();
    let bottom = |who: &str| s.rows(who, "DRILLDOWNLEVELBOTTOM({[A].[A].[Tot]}, 1, , [M].[M].[v])");
    let seen = tells_nothing(|v| s.put("C", &["c", "v"], v), || bottom("u1"));
    assert_eq!(seen, ["Tot", "a"]);
    s.put("C", &["c", "v"], -5);
    assert_eq!(bottom(ADMIN), ["Tot", "c"]);
}

/// Cube `D` of `P` and `M`: `Hush` (hidden from `G1`) of `p1` and `p2`,
/// `Q` of `q1`; `p2` and `q1` hold 1 at v.
fn two_families() -> Server {
    let s = started();
    s.dim("P", "Hush:C Q:C p1 p2 q1", "Hush>p1 Hush>p2 Q>q1");
    s.cube("D", &["P", "M"]);
    s.put("D", &["q1", "v"], 1);
    s.elements("P", "G1", "Q:READ p1:READ q1:READ");
    s
}

fn order(s: &Server, who: &str, by: &str) -> Vec<String> {
    let q = format!("SELECT {{[M].[M].[v]}} ON 0, ORDER({{[P].[P].[q1], [P].[P].[p1]}}, {by}, DESC) ON 1 FROM [D]");
    let r = s.mdx(who, "$expand=Axes($expand=Tuples($expand=Members($select=Name)))", &q);
    assert_eq!(r.status, 201, "{}", r.text);
    r.body["Axes"][1]["Tuples"].as_array().unwrap().iter().map(|t| names(&t["Members"]).remove(0)).collect()
}

#[test]
fn a_hierarchical_order_goes_by_no_hidden_ancestors_value() {
    let s = two_families();
    // (p2 is hidden: its value shows in the hidden total alone.)
    tells_nothing(|v| s.put("D", &["p2", "v"], v), || order(&s, "u1", "[M].[M].[v]"));
    assert_eq!(order(&s, ADMIN, "[M].[M].[v]"), ["p1", "q1"]);
    s.put("D", &["p2", "v"], -1000);
    assert_eq!(order(&s, ADMIN, "[M].[M].[v]"), ["q1", "p1"]);
}

#[test]
fn a_hierarchical_order_goes_by_no_hidden_ancestors_attribute() {
    let s = two_families();
    s.attribute("P", "Rank", "Numeric");
    s.put("}ElementAttributes_P", &["Q", "Rank"], 1);
    let by = "[P].[P].CurrentMember.Properties(\"Rank\", TYPED)";
    tells_nothing(|v| s.put("}ElementAttributes_P", &["Hush", "Rank"], v), || order(&s, "u1", by));
    assert_eq!(order(&s, ADMIN, by), ["p1", "q1"]);
}

#[test]
fn the_top_of_a_set_is_the_top_of_what_is_seen_of_it() {
    let s = c_hidden();
    let leaves = "{[A].[A].[Tot].Children}";
    for (set, u1, all) in [
        (format!("TOPCOUNT({leaves}, 1, [M].[M].[v])"), vec!["b"], vec!["c"]),
        (format!("TOPSUM({leaves}, 15, [M].[M].[v])"), vec!["b"], vec!["c"]),
        // (Half of the 30 seen; half of all 70.)
        (format!("TOPPERCENT({leaves}, 60, [M].[M].[v])"), vec!["b"], vec!["c", "b"]),
        (format!("BOTTOMCOUNT({leaves}, 3, [M].[M].[v])"), vec!["a", "b"], vec!["a", "b", "c"]),
        (format!("TAIL({leaves}, 1)"), vec!["b"], vec!["c"]),
    ] {
        assert_eq!(s.rows("u1", &set), u1, "{set}");
        assert_eq!(s.rows(ADMIN, &set), all, "{set}");
    }
}

// ----- the cube's dimensions a tuple leaves out -----

/// Cube `Other` of `A` and `X`, whose first element `x0` is hidden from
/// `G1`: 7 there at `a`, 8 at `x1`.
fn other_cube() -> Server {
    let s = started();
    s.dim("X", "x0 x1", "");
    s.cube("Other", &["A", "X"]);
    s.put("Other", &["a", "x0"], 7);
    s.put("Other", &["a", "x1"], 8);
    s.elements("X", "G1", "x1:READ");
    s
}

#[test]
fn a_dimension_a_tuple_leaves_out_stands_at_everybodys_member_or_none() {
    let s = other_cube();
    for formula in ["[Other].([A].[A].[a])", "LookupCube(\"Other\", \"([A].[A].[a])\")"] {
        assert_eq!(s.formula(ADMIN, formula), 7, "{formula}");
        // (Not the value at the first element u1 may read, another cell.)
        assert_eq!(s.formula("u1", formula), Value::Null, "{formula}");
    }
}

#[test]
fn a_dimension_hidden_whole_gives_a_tuple_no_cell() {
    let s = other_cube();
    s.elements("X", "G1", "x1:NONE");
    let r = s.ask("u1", "[Other].([A].[A].[a])");
    let shown = &r.body["Cells"][0]["Value"];
    assert!(r.status >= 400 || shown.is_null(), "{}", r.text);
    s.elements("X", "G1", "x0:READ");
    assert_eq!(s.formula("u1", "[Other].([A].[A].[a])"), 7);
}

#[test]
fn a_member_reached_inside_a_tuple_is_a_readable_one() {
    let s = other_cube();
    // The tuple of a hidden member has no cell, however it is reached.
    for hidden in
        ["[X].[X].[x1].PrevMember", "[X].[X].[x1].Lag(1)", "[X].[X].[x1].FirstSibling", "StrToMember(\"[X].[X].[x0]\")"]
    {
        assert_eq!(s.formula(ADMIN, &format!("[Other].([A].[A].[a], {hidden})")), 7, "{hidden}");
        assert_eq!(s.formula("u1", &format!("[Other].([A].[A].[a], {hidden})")), Value::Null, "{hidden}");
    }
    assert_eq!(s.formula("u1", "[Other].([A].[A].[a], [X].[X].[x1])"), 8);
}

#[test]
fn a_dimension_a_query_leaves_out_stands_at_a_readable_member() {
    let s = started();
    s.elements("A", "G1", "b:READ c:READ");
    let q = "SELECT {[M].[M].[v]} ON 0 FROM [C]";
    assert_eq!((s.grid(ADMIN, q), s.grid("u1", q)), (vec![json!(70)], vec![json!(20)]));
    let default = |who: &str| s.get(who, &format!("{}/DefaultMember", hier("A"))).body["Name"].clone();
    assert_eq!((default(ADMIN), default("u1")), (json!("Tot"), json!("b")));
    // (A formula is told of everybody's, or of none.)
    assert_eq!(s.formula("u1", "[A].[A].DefaultMember.Name"), Value::Null);
    assert_eq!(s.formula(ADMIN, "[A].[A].DefaultMember.Name"), "Tot");
}

#[test]
fn a_cube_whose_every_element_is_hidden_shows_no_value() {
    let s = started();
    s.elements("A", "G1", "a:NONE");
    for q in ["SELECT {[M].[M].[v]} ON 0 FROM [C]", "SELECT {[A].[A].Members} ON 0 FROM [C]"] {
        let r = s.mdx("u1", "$expand=Cells($select=Value)", q);
        let empty = |c: &Value| c["Value"].is_null();
        assert!(r.status >= 400 || r.body["Cells"].as_array().unwrap().iter().all(empty), "{q}: {}", r.text);
    }
    s.elements("A", "G1", "a:READ");
    assert_eq!(s.grid("u1", "SELECT {[M].[M].[v]} ON 0 FROM [C]"), [json!(10)]);
}

// ----- dimensions -----

/// A dimension `Vault` that no cube of `u1`'s uses, hidden from `G1`.
fn vault() -> Server {
    let s = started();
    s.dim("Vault", "gold silver", "");
    s.attribute("Vault", "Note", "String");
    s.put("}ElementAttributes_Vault", &["gold", "Note"], "hush");
    s.rights("}DimensionSecurity", "G1", "A:READ M:READ");
    s
}

#[test]
fn a_hidden_dimension_gives_a_query_no_members() {
    let s = vault();
    let elements = json!({ "Name": "metals", "Expression": "{[Vault].[Vault].Members}" });
    s.admin("POST", &format!("{}/Subsets", hier("Vault")), elements);
    for set in [
        "{[Vault].[Vault].Members}",
        "{[Vault].[Vault].[gold]}",
        "[Vault].[Vault].[metals]",
        "FILTER([Vault].[Vault].Members, [Vault].[Vault].CurrentMember.Properties(\"Note\") = \"hush\")",
    ] {
        s.set_of("u1", set).silent_of("gold").refused(400, "65");
        assert!(s.set_of(ADMIN, set).ok().text.contains("gold"), "{set}");
    }
    assert_eq!(s.set("u1", "{[A].[A].Members}"), ["Tot", "a", "b", "c"]);
}

#[test]
fn a_hidden_dimension_gives_a_formula_nothing() {
    let s = vault();
    for formula in [
        "[Vault].[Vault].[gold].Properties(\"Note\")",
        "Count([Vault].[Vault].Members)",
        "[Vault].[Note]",
        "[Vault].[Vault].[Note]",
    ] {
        s.ask("u1", formula).silent_of("hush").refused(400, "65");
        s.ask(ADMIN, formula).ok();
    }
    assert_eq!(s.formula("u1", "Count([A].[A].Members)"), 4);
}

#[test]
fn a_hidden_dimension_is_not_read_by_way_of_a_note() {
    // A cell's note leads to its members, their level, and its members: a
    // note of a cube over the dimension is none of the user's.
    let s = started();
    s.rights("}DimensionSecurity", "G1", "A:READ");
    s.attribute("M", "Note", "String");
    s.put("}ElementAttributes_M", &["x", "Note"], "hush");
    let made = s.admin("POST", "Annotations", note("n", &[("A", "a"), ("M", "v")]));
    let at = format!("Annotations('{}')/DimensionalContext", made.body["ID"].as_str().unwrap());
    let all = format!("{at}?$expand=Level($expand=Members($select=Name,Attributes))");
    s.get("u1", &all).refused(400, "248").silent_of("hush");
    assert_eq!(s.get("u1", "Annotations").ok().body["value"], json!([]));
    assert!(s.get(ADMIN, &all).ok().text.contains("hush"));
    s.rights("}DimensionSecurity", "G1", "M:READ");
    let r = s.get("u1", &all);
    let members = |i: usize| names(&r.ok().body["value"][i]["Level"]["Members"]);
    assert_eq!((members(0), members(1).len()), (vec!["a".into(), "b".into(), "c".into()], 4));
}

// ----- names -----

/// `p1` under `Hush`, hidden from `G1`, and under `Open`; cube `D` of it.
fn two_parents() -> Server {
    let s = started();
    s.dim("P", "Hush:C Open:C p1 p2", "Hush>p1 Open>p1 Open>p2");
    s.cube("D", &["P", "M"]);
    s.elements("P", "G1", "Open:READ p1:READ p2:READ");
    s
}

#[test]
fn a_members_name_in_a_query_names_no_hidden_parent() {
    let s = two_parents();
    let expand = "$expand=Axes($expand=Tuples($expand=Members($select=Name,UniqueName))),Cells($select=Value)";
    let q = |set: &str| {
        format!(
            "WITH MEMBER [M].[M].[n1] AS [P].[P].CurrentMember.UniqueName \
             MEMBER [M].[M].[n2] AS MemberToStr([P].[P].CurrentMember) \
             MEMBER [M].[M].[n3] AS SetToStr({{[P].[P].CurrentMember}}) \
             MEMBER [M].[M].[n4] AS [P].[P].CurrentMember.Properties(\"MEMBER_UNIQUE_NAME\") \
             SELECT {{[M].[M].[n1],[M].[M].[n2],[M].[M].[n3],[M].[M].[n4]}} ON 0, {set} ON 1 FROM [D]"
        )
    };
    for set in ["{[P].[P].[p1]}", "{[P].[P].Members}", "{[P].[P].[Open].Children}"] {
        let r = s.mdx("u1", expand, &q(set));
        r.ok().silent_of("Hush");
        assert!(r.text.contains("p1"), "{}", r.text);
    }
    assert!(s.mdx(ADMIN, expand, &q("{[P].[P].Members}")).text.contains("Hush^p1"));
}

#[test]
fn a_hierarchys_members_name_no_hidden_parent() {
    let s = two_parents();
    let hidden_last = format!("{}/Members?$select=Name,UniqueName", hier("P"));
    let r = s.get("u1", &hidden_last);
    r.ok().silent_of("Hush");
    assert_eq!(names(&r.body["value"]).iter().filter(|n| *n == "p2").count(), 1);
    assert!(s.get(ADMIN, &hidden_last).text.contains("p1"));
    // The hidden parent second, too.
    s.dim("Q", "Open:C Hush:C p1", "Open>p1 Hush>p1");
    s.elements("Q", "G1", "Open:READ p1:READ");
    let second = format!("{}/Members?$select=Name,UniqueName", hier("Q"));
    s.get("u1", &second).ok().silent_of("Hush");
    assert!(s.get(ADMIN, &second).text.contains("Hush^p1"));
}

#[test]
fn a_members_properties_tell_of_no_hidden_parent_or_child() {
    let s = started();
    s.elements("A", "G1", "a:READ b:READ");
    let property = |who: &str, m: &str, p: &str| s.formula(who, &format!("[A].[A].[{m}].Properties(\"{p}\")"));
    assert_eq!(
        (property(ADMIN, "a", "PARENT_UNIQUE_NAME"), property("u1", "a", "PARENT_UNIQUE_NAME")),
        (json!("[A].[Tot]"), Value::Null)
    );
    assert_eq!(
        (property(ADMIN, "a", "MEMBER_WEIGHT"), property("u1", "a", "MEMBER_WEIGHT")),
        (json!("1.000000"), Value::Null)
    );
    assert_eq!((property(ADMIN, "a", "PARENT_LEVEL"), property("u1", "a", "PARENT_LEVEL")), (json!("0"), Value::Null));
    // In any case of letters, with `TYPED`, and in a sum by it.
    for f in ["Properties(\"member_weight\", TYPED)", "Properties(\"Parent_Level\", TYPED)"] {
        assert_eq!(s.formula("u1", &format!("[A].[A].[a].{f}")), Value::Null, "{f}");
    }
    let value = "([A].[A].[a], [M].[M].[v])";
    let times = format!("{value} * Val([A].[A].[a].Properties(\"MEMBER_WEIGHT\"))");
    assert_eq!((s.formula(ADMIN, &times), s.formula("u1", &times)), (json!(10), Value::Null));
    assert_eq!(s.formula("u1", value), 10);
    // An axis goes on: there it is a member without a parent.
    let unweighted = "FILTER([A].[A].Members, [A].[A].CurrentMember.Properties(\"MEMBER_WEIGHT\") = \"0.000000\")";
    assert_eq!(
        (s.set(ADMIN, unweighted), s.set("u1", unweighted)),
        (vec!["Tot".into()], vec!["a".to_string(), "b".into()])
    );
    // A set of the query made so is the user's own: nothing to a formula.
    let q =
        format!("WITH SET [S] AS {unweighted} MEMBER [M].[M].[f] AS Count([S]) SELECT {{[M].[M].[f]}} ON 0 FROM [C]");
    assert_eq!((s.grid(ADMIN, &q), s.grid("u1", &q)), (vec![json!(1)], vec![Value::Null]));
    let by_text = format!("{NAME_PREFIX}FILTERBYPATTERN([A].[A].Members, \"0.0*\", \"MEMBER_WEIGHT\")");
    let q = q.replace(unweighted, &by_text);
    assert_eq!((s.grid(ADMIN, &q), s.grid("u1", &q)), (vec![json!(1)], vec![Value::Null]), "{q}");
    // Of the children, as many as the user's own `Children` has.
    s.elements("A", "G1", "Tot:READ");
    assert_eq!(
        (property(ADMIN, "Tot", "CHILDREN_CARDINALITY"), property("u1", "Tot", "CHILDREN_CARDINALITY")),
        (json!("3"), json!("2"))
    );
    assert_eq!(property("u1", "a", "PARENT_UNIQUE_NAME"), "[A].[Tot]");
}

#[test]
fn a_members_weight_under_a_hidden_parent_is_not_told() {
    let s = started();
    s.dim("W", "Hush:C Open:C a b", "Hush>a*-3 Open>b*-2");
    s.cube("K", &["W", "M"]);
    s.elements("W", "G1", "Open:READ a:READ b:READ");
    let expand = "$expand=Axes($expand=Tuples($expand=Members($select=Name,Weight)))";
    let query = "SELECT {[W].[W].[a],[W].[W].[b]} ON 0 FROM [K]";
    let listed = format!("{}/Members?$select=Name,Weight", hier("W"));
    let member = format!("{}/Members('a')?$select=Name,Weight", hier("W"));
    let weights = |who: &str| {
        let axes = s.mdx(who, expand, query);
        let tuples = &axes.ok().body["Axes"][0]["Tuples"];
        let on_axis = [0, 1].map(|i| tuples[i]["Members"][0]["Weight"].as_f64().unwrap());
        let list = s.get(who, &listed);
        let of = |n: &str| {
            let all = list.ok().body["value"].as_array().unwrap();
            all.iter().find(|m| m["Name"] == n).unwrap()["Weight"].as_f64().unwrap()
        };
        let alone = s.get(who, &member).ok().body["Weight"].as_f64().unwrap();
        (on_axis, [of("a"), of("b")], alone)
    };
    assert_eq!(weights(ADMIN), ([-3.0, -2.0], [-3.0, -2.0], -3.0));
    assert_eq!(weights("u1"), ([0.0, -2.0], [0.0, -2.0], 0.0));
}

// ----- roads to a member -----

#[test]
fn no_function_leads_into_a_hidden_element() {
    let s = c_hidden();
    let sets = [
        "{[A].[A].[Tot].Children}",
        "{[A].[A].[b].NextMember}",
        "{[A].[A].[a].Lead(2)}",
        "{[A].[A].[a].Siblings}",
        "{[A].[A].[a].LastSibling}",
        "{[A].[A].[Tot].LastChild}",
        "{DESCENDANTS([A].[A].[Tot])}",
        "{GENERATE({[A].[A].[Tot]}, {[A].[A].CurrentMember.Children})}",
        "{CLOSINGPERIOD([A].[A].[level001], [A].[A].[Tot])}",
        "{LINKMEMBER([A].[A].[c], [A].[A])}",
        "{STRTOSET(\"{[A].[A].[b], [A].[A].[c]}\")}",
        "{STRTOMEMBER(\"[A].[A].[c]\")}",
        "{[A].[A].[level001].Members}",
        "{[A].[A].[a] : [A].[A].[c]}",
        "{EXCEPT([A].[A].Members, {[A].[A].[a]})}",
        "{DRILLDOWNLEVEL({[A].[A].[Tot]})}",
        "{HIERARCHIZE({[A].[A].[c], [A].[A].[b]})}",
        "{HEAD([A].[A].Members, 9)}",
    ];
    for set in sets {
        let seen = s.set("u1", set);
        assert!(!seen.contains(&"c".to_string()), "{set}: {seen:?}");
        assert!(s.set(ADMIN, set).contains(&"c".to_string()), "{set} leads there for who may see it");
    }
}

#[test]
fn what_is_counted_and_summed_is_what_is_seen() {
    let s = c_hidden();
    for (formula, u1, all) in [
        ("Count([A].[A].[Tot].Children)", 2, 3),
        ("[A].[A].[Tot].Children.Count", 2, 3),
        ("Sum([A].[A].[Tot].Children, [M].[M].[v])", 30, 70),
        ("Aggregate({[A].[A].[a], [A].[A].[c]}, [M].[M].[v])", 10, 50),
        ("Max([A].[A].[Tot].Children, [M].[M].[v])", 20, 40),
        ("Rank([A].[A].[b], Order([A].[A].[Tot].Children, [M].[M].[v], BDESC))", 1, 2),
        // (The total itself is the user's to read, whole.)
        ("([A].[A].[Tot], [M].[M].[v])", 70, 70),
    ] {
        assert_eq!((s.formula("u1", formula), s.formula(ADMIN, formula)), (json!(u1), json!(all)), "{formula}");
    }
}

#[test]
fn an_attribute_finds_no_hidden_element() {
    let s = c_hidden();
    s.attribute("A", "Note", "String");
    for e in ["b", "c"] {
        s.put("}ElementAttributes_A", &[e, "Note"], "same");
    }
    let by = "[A].[A].CurrentMember.Properties(\"Note\") = \"same\"";
    let set = format!("FILTER([A].[A].Members, {by})");
    assert_eq!((s.set("u1", &set), s.set(ADMIN, &set)), (vec!["b".into()], vec!["b".to_string(), "c".into()]));
    // By its name, whose attribute it is: nothing.
    assert_eq!(s.formula("u1", "[A].[A].[c].Properties(\"Note\")"), Value::Null);
    assert_eq!(s.formula("u1", "[A].[A].[b].Properties(\"Note\")"), "same");
}

#[test]
fn a_hidden_name_is_answered_as_one_that_is_none() {
    // With `Security.HideUnknownMembers`, the two are not to be told apart.
    let s = started_with(|d| d.security.hide_unknown_members = true);
    s.elements("A", "G1", "Tot:READ a:READ b:READ");
    let queries = [
        "SELECT {[A].[A].[c]} ON 0 FROM [C]",
        "SELECT {[A].[A].[a], [A].[A].[c]} ON 0 FROM [C]",
        "SELECT {[M].[M].[v]} ON 0 FROM [C] WHERE ([A].[A].[c])",
        "SELECT {[A].[A].[c].Children} ON 0 FROM [C]",
        "SELECT {[A].[A].[c].Lag(1)} ON 0 FROM [C]",
        "SELECT {STRTOMEMBER(\"[A].[A].[c]\")} ON 0 FROM [C]",
        "SELECT {STRTOSET(\"{[A].[A].[c]}\")} ON 0 FROM [C]",
        "SELECT {[A].[A].[c]:[A].[A].[b]} ON 0 FROM [C]",
        "WITH MEMBER [M].[M].[f] AS ([A].[A].[c], [M].[M].[v]) SELECT {[M].[M].[f]} ON 0 FROM [C]",
        "WITH MEMBER [M].[M].[f] AS [A].[A].[c].Name SELECT {[M].[M].[f]} ON 0 FROM [C]",
    ];
    let expand =
        "$select=Axes,Cells&$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Ordinal,Value)";
    for q in queries {
        let ask = |who: &str, name: &str| {
            let r = s.mdx(who, expand, &q.replace("[c]", &format!("[{name}]")));
            let mut body = r.body.clone();
            if let Some(m) = body.as_object_mut() {
                m.retain(|k, _| !k.starts_with("@odata"));
            }
            (r.status, body.to_string().replace(&format!("[{name}]"), "[?]").replace(&format!("'{name}'"), "'?'"))
        };
        assert_eq!(ask("u1", "c"), ask("u1", "zz"), "{q}");
        assert_eq!(ask("u1", "a").0, 201, "{q}");
    }
    let set = "{[A].[A].[c]}";
    assert_eq!(s.set_of("u1", set).status, s.set_of("u1", "{[A].[A].[zz]}").status);
}

// ----- subsets -----

#[test]
fn a_public_subset_of_a_hidden_cubes_values_is_not_shaped_by_them() {
    let s = started();
    s.cube("Pay", &["A", "M"]);
    s.rights("}CubeSecurity", "G1", "C:READ");
    let subsets = format!("{}/Subsets", hier("A"));
    let by = |cube: &str| format!("FILTER({{[A].[A].[Tot].Children}}, [{cube}].([M].[M].[v]) > 15)");
    s.admin("POST", &subsets, json!({ "Name": "paid", "Expression": by("Pay") }));
    s.admin("POST", &subsets, json!({ "Name": "large", "Expression": by("C") }));
    let read = |who: &str, subset: &str| {
        let r = s.get(who, &format!("{subsets}('{subset}')/Elements"));
        (r.status, names(&r.body["value"]))
    };
    tells_nothing(|v| s.put("Pay", &["a", "v"], v), || read("u1", "paid"));
    assert_eq!(read(ADMIN, "paid"), (200, vec!["a".to_string()]));
    assert_eq!(read("u1", "large"), (200, vec!["b".to_string(), "c".into()]));
    assert_eq!(s.set_of("u1", &format!("{{{}}}", by("Pay"))).code(), "65");
}

#[test]
fn a_users_private_subset_is_no_one_elses_name() {
    let s = started();
    s.user("u2", &["G1"]);
    let own = json!({ "Name": "mine", "Elements@odata.bind": bind(&[("A", "b")]) });
    s.by("u1", "POST", &format!("{}/PrivateSubsets", hier("A")), own).ok();
    let by_name = format!("{{{}SUBSETTOSET([A].[A], \"mine\")}}", saltydb_server::compat::SCHEMA_ALIAS);
    for set in ["{[A].[A].[mine]}", &by_name] {
        assert_eq!(s.set("u1", set), ["b"], "{set}");
        for who in ["u2", ADMIN] {
            let r = s.set_of(who, set);
            assert!(r.status >= 400 || r.body["Tuples"].as_array().unwrap().is_empty(), "{who} {set}: {}", r.text);
        }
    }
}
