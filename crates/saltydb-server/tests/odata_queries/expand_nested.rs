//! Nested `$expand`: options inside expansions (`$filter`, `$select`,
//! `$orderby`, `$top`, `$skip`, `$count`), lambdas in an expansion's filter,
//! `*`, a property expanded twice, counts alone, an expansion's filter
//! naming no property, the nesting limit, literals that hold
//! the characters an expansion is split on, and expansions as a user who
//! sees part of a dimension. Every expectation is worked out from the
//! fixture's table (`odata_common`); the rules on elements were checked
//! against the reference server on a mirror of `QxItem`'s structure.

use crate::odata_common::*;
use serde_json::{json, Value};

/// The entities of `v[key]` (an expanded collection).
#[track_caller]
fn list<'a>(v: &'a Value, key: &str) -> &'a Vec<Value> {
    v[key].as_array().unwrap_or_else(|| panic!("no collection {key} in {v}"))
}

/// The `Name` of each entity of `v[key]`, in order.
#[track_caller]
fn names_of(v: &Value, key: &str) -> Vec<String> {
    list(v, key).iter().map(|x| x["Name"].as_str().unwrap_or_else(|| panic!("no Name in {x}")).to_string()).collect()
}

/// The entity of `v[key]` named `name`.
#[track_caller]
fn entry<'a>(v: &'a Value, key: &str, name: &str) -> &'a Value {
    list(v, key).iter().find(|x| x["Name"] == name).unwrap_or_else(|| panic!("no {name} in {key} of {v}"))
}

/// A `400` with the error code every refused query gives.
#[track_caller]
fn refused(path: &str) -> Reply {
    let r = get_reply(path);
    assert_eq!(r.status, 400, "{path}: {}", r.text);
    assert_eq!(r.code(), "278", "{path}: {}", r.text);
    r
}

/// The grid of the cell tests: Units, Price, Revenue across; k1, k2, Kappa
/// down; M01 in the slicer.
const GRID: &str = "SELECT {[QxMeasure].[QxMeasure].[Units],[QxMeasure].[QxMeasure].[Price],\
                    [QxMeasure].[QxMeasure].[Revenue]} ON 0, \
                    {[QxItem].[QxItem].[k1],[QxItem].[QxItem].[k2],[QxItem].[QxItem].[Kappa]} ON 1 \
                    FROM [QxSales] WHERE ([QxWhen].[QxWhen].[M01])";

#[test]
fn hierarchies_with_a_consolidation_expand_their_multi_parent_elements_in_descending_name_order() {
    let body = ok("Dimensions('QxItem')?$select=Name&$expand=Hierarchies($select=Name;\
                   $filter=Elements/any(e: e/Type eq 3);\
                   $expand=Elements($select=Name;$filter=Parents/$count gt 1;$orderby=Name desc;$count=true))");
    // Hierarchies holding a consolidated element: QxItem (Root Sum, ...) and
    // Alt Path (Alt Root); Void has no elements, Leaves (if listed) only
    // leaves.
    assert_eq!(names_of(&body, "Hierarchies"), ["QxItem", "Alt Path"]);
    // In QxItem the elements with two parents are k1 (Kappa, Offset Pair),
    // l1 (Lambda, Offset Pair) and Shared (Kappa, Lambda); descending by
    // code point: 'l' > 'k' > 'S'.
    let main = entry(&body, "Hierarchies", "QxItem");
    assert_eq!(names_of(main, "Elements"), ["l1", "k1", "Shared"]);
    assert_eq!(main["Elements@odata.count"], 3);
    // In Alt Path every element has at most the one parent Alt Root.
    let alt = entry(&body, "Hierarchies", "Alt Path");
    assert_eq!(names_of(alt, "Elements"), Vec::<String>::new());
    assert_eq!(alt["Elements@odata.count"], 0);
}

#[test]
fn four_levels_of_expansion_each_filter_and_select_on_their_own() {
    let body = ok("Dimensions('QxItem')?$select=Name&$expand=Hierarchies($select=Name;$filter=Name eq 'QxItem';\
                   $expand=Elements($select=Name;$filter=Type eq 3 and Level ge 2;\
                   $expand=Components($select=Name;$filter=Parents/$count eq 2 or Type eq 3;\
                   $expand=Parents($select=Name;$filter=Name ne 'Kappa' and Name ne 'Lambda'))))");
    let hierarchy = entry(&body, "Hierarchies", "QxItem");
    assert_eq!(names_of(&body, "Hierarchies"), ["QxItem"]);
    // Consolidations of level 2 or more: Root Sum (4), Lambda (3), Deep (2).
    assert_eq!(names_of(hierarchy, "Elements"), ["Root Sum", "Lambda", "Deep"]);
    let root = entry(hierarchy, "Elements", "Root Sum");
    // Root Sum's components: Kappa (C), Lambda (C), loose (N, one parent).
    assert_eq!(names_of(root, "Components"), ["Kappa", "Lambda"]);
    // Their one parent Root Sum is neither Kappa nor Lambda.
    assert_eq!(names_of(entry(root, "Components", "Kappa"), "Parents"), ["Root Sum"]);
    assert_eq!(names_of(entry(root, "Components", "Lambda"), "Parents"), ["Root Sum"]);
    // Lambda's components: l1 (two parents), Shared (two), Deep (C): all kept.
    let lambda = entry(hierarchy, "Elements", "Lambda");
    assert_eq!(names_of(lambda, "Components"), ["l1", "Shared", "Deep"]);
    // l1: Lambda, Offset Pair; Shared: Kappa, Lambda; Deep: Lambda.
    assert_eq!(names_of(entry(lambda, "Components", "l1"), "Parents"), ["Offset Pair"]);
    assert_eq!(names_of(entry(lambda, "Components", "Shared"), "Parents"), Vec::<String>::new());
    assert_eq!(names_of(entry(lambda, "Components", "Deep"), "Parents"), Vec::<String>::new());
    // Deep's one component Deeper is consolidated; its parent is Deep.
    let deep = entry(hierarchy, "Elements", "Deep");
    assert_eq!(names_of(deep, "Components"), ["Deeper"]);
    assert_eq!(names_of(entry(deep, "Components", "Deeper"), "Parents"), ["Deep"]);
    // Nothing beyond what was selected and expanded.
    assert!(entry(deep, "Components", "Deeper").get("Components").is_none());
}

#[test]
fn lambdas_inside_an_expansion_filter_see_the_expanded_entity() {
    let components = |filter: &str| {
        names_of(
            &ok(&format!("{ITEMS}('Root Sum')?$select=Name&$expand=Components($select=Name;$filter={filter})")),
            "Components",
        )
    };
    // Kappa: no negative edge, and every component is a numeric leaf with a
    // parent. Lambda: the edge to l1 weighs -1. loose: no edges (`any`
    // false, so `not` true) and no components (`all` of none holds).
    assert_eq!(
        components("not Edges/any(e: e/Weight lt 0) and Components/all(c: c/Type eq 1 and c/Parents/$count ge 1)"),
        ["Kappa", "loose"]
    );
    // A single-valued navigation inside a lambda over edges: Lambda's
    // negative edge leads to l1, Score 10.
    assert_eq!(components("Edges/any(e: e/Weight lt 0 and e/Component/any(c: c/Attributes/Score gt 5))"), ["Lambda"]);
    assert_eq!(
        components("Edges/any(e: e/Weight lt 0 and e/Component/any(c: c/Attributes/Score gt 50))"),
        Vec::<String>::new()
    );
    // Three lambdas deep: an element with a grandchild that has components.
    // Root Sum > Lambda > Deep (has Deeper); Lambda > Deep > Deeper (has
    // bottom); Deep > Deeper > bottom (none); Kappa's children are leaves.
    let body = ok(&format!(
        "{ITEM_HIERARCHY}?$select=Name&$expand=Elements($select=Name;\
         $filter=Components/any(c: c/Components/any(d: d/Components/any())))"
    ));
    assert_eq!(names_of(&body, "Elements"), ["Root Sum", "Lambda"]);
}

#[test]
fn paging_inside_an_expansion_counts_every_match_not_the_page() {
    // Root Sum has three components: Kappa, Lambda, loose.
    let body =
        ok(&format!("{ITEMS}('Root Sum')?$select=Name&$expand=Components($select=Name;$skip=1;$top=1;$count=true)"));
    assert_eq!(names_of(&body, "Components"), ["Lambda"]);
    assert_eq!(body["Components@odata.count"], 3);
    let body = ok(&format!("{ITEMS}('Root Sum')?$select=Name&$expand=Components($select=Name;$top=0;$count=true)"));
    assert_eq!(names_of(&body, "Components"), Vec::<String>::new());
    assert_eq!(body["Components@odata.count"], 3);
    let body = ok(&format!("{ITEMS}('Root Sum')?$select=Name&$expand=Components($select=Name;$skip=5;$count=true)"));
    assert_eq!(names_of(&body, "Components"), Vec::<String>::new());
    assert_eq!(body["Components@odata.count"], 3);
    // Without $count or $orderby there is no count.
    let body = ok(&format!("{ITEMS}('Root Sum')?$select=Name&$expand=Components($select=Name;$top=2)"));
    assert_eq!(names_of(&body, "Components"), ["Kappa", "Lambda"]);
    assert!(body.get("Components@odata.count").is_none(), "{body}");
    // Numeric elements with a Color: k1, k2, Shared, l1, bottom, O'Brien and
    // the Unicode one, in Index order (7; Kappa is consolidated). Skip 2,
    // take 2.
    let body = ok(&format!(
        "{ITEM_HIERARCHY}?$select=Name&$expand=Elements($select=Name;\
         $filter=Type eq 1 and Attributes/Color ne null;$skip=2;$top=2;$count=true)"
    ));
    assert_eq!(names_of(&body, "Elements"), ["Shared", "l1"]);
    assert_eq!(body["Elements@odata.count"], 7);
    // The same seven by Score descending: bottom 1000000, l1 10, O'Brien 7,
    // k1 3, Shared 2.5, Unicode 1, k2 -2. Skip 1, take 3.
    let body = ok(&format!(
        "{ITEM_HIERARCHY}?$select=Name&$expand=Elements($select=Name;\
         $filter=Type eq 1 and Attributes/Color ne null;$orderby=Attributes/Score desc;$skip=1;$top=3)"
    ));
    assert_eq!(names_of(&body, "Elements"), ["l1", "O'Brien", "k1"]);
    assert_eq!(body["Elements@odata.count"], 7, "an order brings the count");
}

#[test]
fn an_expansion_orders_on_an_expression_then_a_name() {
    let body = ok(&format!(
        "{ITEM_HIERARCHY}?$select=Name&$expand=Elements($select=Name;\
         $filter=Type eq 1 and length(Name) le 6;$orderby=length(Name) desc,Name)"
    ));
    // Numeric elements named in six characters or fewer, longest first,
    // then by code point: six: Shared, Straße (S, 'h' < 't'), bottom,
    // "x or y"; five: loose; four: null; three: 100, R&D, a+b, k_1; two:
    // k1, k2, kI ('1' < '2' < 'I'), l1. (O'Brien is 7, padded 10, the
    // Unicode one 9; note and memo A are strings.)
    let expected = strs(&[
        "Shared", STRASSE, "bottom", "x or y", "loose", "null", "100", "R&D", "a+b", "k_1", "k1", "k2", "kI", "l1",
    ]);
    assert_eq!(names_of(&body, "Elements"), expected);
    assert_eq!(body["Elements@odata.count"], 14);
}

#[test]
fn a_count_alone_is_expanded_with_and_without_a_filter() {
    let body = ok(&format!("{ITEMS}?$select=Name&$filter=Type eq 3&$expand=Components/$count"));
    // Consolidations in Index order and how many components each has.
    assert_eq!(names(&body), ["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair", "Orphan Total"]);
    assert_eq!(
        field(&body, "Components@odata.count"),
        [json!(3), json!(3), json!(3), json!(1), json!(1), json!(2), json!(0)]
    );
    assert!(body["value"].as_array().unwrap().iter().all(|e| e.get("Components").is_none()), "{body}");
    // Numeric components only: Root Sum loose; Kappa k1, k2, Shared;
    // Lambda l1, Shared (not Deep); Deep none (Deeper is consolidated);
    // Deeper bottom; Offset Pair k1, l1; Orphan Total none.
    let body = ok(&format!("{ITEMS}?$select=Name&$filter=Type eq 3&$expand=Components/$count($filter=Type eq 1)"));
    assert_eq!(
        field(&body, "Components@odata.count"),
        [json!(1), json!(3), json!(2), json!(0), json!(1), json!(2), json!(0)]
    );
}

#[test]
fn a_star_expands_every_navigation_and_merges_with_a_named_one() {
    let body = ok(&format!("{ITEMS}('Deeper')?$select=Name&$expand=*"));
    // Deeper: in hierarchy QxItem, under Deep, over bottom by weight 0.
    assert_eq!(body["Hierarchy"]["Name"], "QxItem");
    assert_eq!(names_of(&body, "Parents"), ["Deep"]);
    assert_eq!(names_of(&body, "Components"), ["bottom"]);
    let edges = list(&body, "Edges");
    assert_eq!(edges.len(), 1);
    assert_eq!(
        (&edges[0]["ParentName"], &edges[0]["ComponentName"], &edges[0]["Weight"]),
        (&json!("Deeper"), &json!("bottom"), &json!(0))
    );
    // (Values per language are not kept: one entry, the attributes' own
    // values; a documented deviation, the reference server lists none.)
    let locales = list(&body, "LocalizedAttributes");
    assert_eq!(locales.len(), 1, "{body}");
    assert_eq!(locales[0]["LocaleID"], "Default", "{body}");
    // The empty hierarchy Void: every navigation is there and empty, the
    // dimension is QxItem, there is no default member; its attributes (the
    // dimension's) are filtered by the named expansion merged into `*`:
    // not the alias Code (Type 2): Color, Score, Flag as created.
    let body = ok("Dimensions('QxItem')/Hierarchies('Void')?$select=Name&$expand=*,\
                   ElementAttributes($filter=Name ne 'Caption' and Type ne 2)");
    assert_eq!(body["Dimension"]["Name"], "QxItem");
    for empty in ["Elements", "Edges", "Subsets", "PrivateSubsets", "SessionSubsets", "Levels", "Members"] {
        assert_eq!(list(&body, empty).len(), 0, "{empty}: {body}");
    }
    assert_eq!(body["DefaultMember"], Value::Null);
    assert_eq!(names_of(&body, "ElementAttributes"), ["Color", "Score", "Flag"]);
    assert!(body.get("ElementAttributes@odata.count").is_none(), "{body}");
}

#[test]
fn an_order_given_by_the_second_expansion_of_a_property_is_kept() {
    // The first expansion of Components orders nothing, the second by Name:
    // the options add up (docs/rest-api.md), so Lambda's components l1,
    // Shared, Deep come in code-point order (D < S < l), with the count an
    // order brings. The reference server answers so too.
    let body =
        ok(&format!("{ITEMS}('Lambda')?$select=Name&$expand=Components($select=Name),Components($orderby=Name)"));
    assert_eq!(names_of(&body, "Components"), ["Deep", "Shared", "l1"]);
    assert_eq!(body["Components@odata.count"], 3);
    // The same through `*` and a named expansion of a hierarchy's attributes
    // (Color, Score, Flag; descending: Score, Flag, Color).
    let body = ok("Dimensions('QxItem')/Hierarchies('Void')?$select=Name&$expand=*,\
                   ElementAttributes($filter=Name ne 'Caption' and Type ne 2;$orderby=Name desc)");
    assert_eq!(names_of(&body, "ElementAttributes"), ["Score", "Flag", "Color"]);
}

#[test]
fn a_property_expanded_twice_adds_up_its_options() {
    // Two expansions of Components: the selections add up, the first one's
    // filter (numeric: l1, Shared) and the second's $top (1) both apply.
    let body = ok(&format!(
        "{ITEMS}('Lambda')?$select=Name&$expand=Components($select=Name;$filter=Type eq 1),\
         Components($select=Index;$top=1)"
    ));
    let components = list(&body, "Components");
    assert_eq!(components.len(), 1, "{body}");
    assert_eq!((&components[0]["Name"], &components[0]["Index"]), (&json!("l1"), &json!(7)));
    // One expansion naming an option twice: $select adds up, the last
    // $filter counts (numeric: l1, Shared, both Level 0).
    let body = ok(&format!(
        "{ITEMS}('Lambda')?$select=Name&$expand=Components($filter=Type eq 3;$select=Name;$filter=Type eq 1;$select=Level)"
    ));
    assert_eq!(names_of(&body, "Components"), ["l1", "Shared"]);
    assert_eq!(list(&body, "Components").iter().map(|c| c["Level"].clone()).collect::<Vec<_>>(), [json!(0), json!(0)]);
    // A count asked by one and a page by the other: every component counted
    // (l1, Shared, Deep), the first shown.
    let body =
        ok(&format!("{ITEMS}('Lambda')?$select=Name&$expand=Components($count=true),Components($select=Name;$top=1)"));
    assert_eq!(names_of(&body, "Components"), ["l1"]);
    assert_eq!(body["Components@odata.count"], 3);
}

#[test]
fn the_last_of_two_expansions_of_a_property_decides_an_option_both_give() {
    let components =
        |expand: &str| names_of(&ok(&format!("{ITEMS}('Lambda')?$select=Name&$expand={expand}")), "Components");
    // Lambda's components l1 (N), Shared (N), Deep (C). The second filter
    // keeps Deep alone (Index 8).
    let body = ok(&format!(
        "{ITEMS}('Lambda')?$select=Name&$expand=Components($select=Name;$filter=Type eq 1),\
         Components($select=Index;$filter=Type eq 3;$top=1)"
    ));
    let kept = list(&body, "Components");
    assert_eq!(kept.len(), 1, "{body}");
    assert_eq!((&kept[0]["Name"], &kept[0]["Index"]), (&json!("Deep"), &json!(8)));
    // $top 1 then 2: two; $skip 2 then 1: the last two.
    assert_eq!(components("Components($select=Name;$top=1),Components($top=2)"), ["l1", "Shared"]);
    assert_eq!(components("Components($select=Name;$skip=2),Components($skip=1)"), ["Shared", "Deep"]);
    // Descending then ascending: ascending.
    assert_eq!(
        components("Components($select=Name;$orderby=Name desc),Components($orderby=Name)"),
        ["Deep", "Shared", "l1"]
    );
}

#[test]
fn a_cube_expands_down_to_the_elements_of_its_subsets() {
    let body = ok("Cubes('QxSales')?$select=Name&$expand=Dimensions($select=Name;\
                   $filter=startswith(Name,'QxI') or Name eq 'QxWhen';\
                   $expand=Hierarchies($select=Name;$filter=Subsets/any();\
                   $expand=Subsets($select=Name;\
                   $expand=Elements($select=Name;$filter=Parents/any(p: p/Name eq 'Lambda') and not (Type eq 3)))))");
    // The cube's dimensions in order, QxMeasure left out.
    assert_eq!(names_of(&body, "Dimensions"), ["QxItem", "QxWhen"]);
    // Only the default hierarchies hold subsets.
    let item = entry(&body, "Dimensions", "QxItem");
    assert_eq!(names_of(item, "Hierarchies"), ["QxItem"]);
    let subsets = entry(item, "Hierarchies", "QxItem");
    assert_eq!(names_of(subsets, "Subsets"), ["Static Three", "Lambda Kids", "Nothing"]);
    // Children of Lambda that are not consolidated: of k1, k2, Shared only
    // Shared; of l1, Shared, Deep both leaves; of nothing nothing.
    assert_eq!(names_of(entry(subsets, "Subsets", "Static Three"), "Elements"), ["Shared"]);
    assert_eq!(names_of(entry(subsets, "Subsets", "Lambda Kids"), "Elements"), ["l1", "Shared"]);
    assert_eq!(names_of(entry(subsets, "Subsets", "Nothing"), "Elements"), Vec::<String>::new());
    // Early Months (M01-M03) sit under H1.
    let when = entry(entry(&body, "Dimensions", "QxWhen"), "Hierarchies", "QxWhen");
    assert_eq!(names_of(when, "Subsets"), ["Early Months"]);
    assert_eq!(names_of(entry(when, "Subsets", "Early Months"), "Elements"), Vec::<String>::new());
}

#[test]
fn users_expand_their_groups_and_the_groups_their_users() {
    let body = ok("Users?$select=Name&$filter=startswith(Name,'qx_')&$orderby=Name&$expand=Groups($select=Name;\
                   $filter=startswith(Name,'Qx');$orderby=Name;\
                   $expand=Users($select=Name;$orderby=Name desc))");
    assert_eq!(names(&body), ["qx_ann", "qx_bob", "qx_cy"]);
    let users = body["value"].as_array().unwrap();
    // qx_ann is in QxReaders, whose users are qx_ann and qx_bob.
    assert_eq!(names_of(&users[0], "Groups"), ["QxReaders"]);
    assert_eq!(users[0]["Groups@odata.count"], 1);
    assert_eq!(names_of(&list(&users[0], "Groups")[0], "Users"), ["qx_bob", "qx_ann"]);
    // qx_bob: QxAuditors (qx_bob alone) and QxReaders.
    assert_eq!(names_of(&users[1], "Groups"), ["QxAuditors", "QxReaders"]);
    assert_eq!(names_of(entry(&users[1], "Groups", "QxAuditors"), "Users"), ["qx_bob"]);
    assert_eq!(entry(&users[1], "Groups", "QxAuditors")["Users@odata.count"], 1);
    assert_eq!(names_of(entry(&users[1], "Groups", "QxReaders"), "Users"), ["qx_bob", "qx_ann"]);
    assert_eq!(entry(&users[1], "Groups", "QxReaders")["Users@odata.count"], 2);
    // qx_cy is in no group.
    assert_eq!(names_of(&users[2], "Groups"), Vec::<String>::new());
    assert_eq!(users[2]["Groups@odata.count"], 0);
}

#[test]
fn the_cells_of_a_cellset_are_filtered_ordered_and_counted() {
    // The grid (ordinal: value): k1 Units 0: 10, Price 1: 2, Revenue 2: 20
    // (rule); k2 5, 3, 15 at 3, 4, 5; Kappa (k1 + 2 k2 + 0.5 Shared, Shared
    // empty in M01) 20, 8, 50 at 6, 7, 8.
    let ordinals = |cs: &Value| list(cs, "Cells").iter().map(|c| c["Ordinal"].clone()).collect::<Vec<_>>();
    let cs =
        mdx(GRID, "Cells($select=Ordinal,Value;$filter=Value ne null and Value gt 5;$orderby=Value desc;$count=true)");
    // Over 5: 10, 20, 15, 20, 8, 50; descending, the tied 20s in ordinal order.
    assert_eq!(ordinals(&cs), [json!(8), json!(2), json!(6), json!(5), json!(0), json!(7)]);
    let values: Vec<Value> = list(&cs, "Cells").iter().map(|c| c["Value"].clone()).collect();
    assert_eq!(values, [json!(50), json!(20), json!(20), json!(15), json!(10), json!(8)]);
    assert_eq!(cs["Cells@odata.count"], 6);
    // Given by the rule at a leaf: Revenue of k1 and k2.
    let cs = mdx(GRID, "Cells($select=Ordinal;$filter=RuleDerived and not Consolidated)");
    assert_eq!(ordinals(&cs), [json!(2), json!(5)]);
    assert!(cs.get("Cells@odata.count").is_none(), "{cs}");
    // Kappa's cells outside 10..20: Price 8, Revenue 50 (Units 20 is in it).
    let cs = mdx(
        GRID,
        "Cells($select=Ordinal;$filter=Consolidated and not (Value ge 10 and Value le 20);$orderby=Ordinal desc)",
    );
    assert_eq!(ordinals(&cs), [json!(8), json!(7)]);
    assert_eq!(cs["Cells@odata.count"], 2);
    // Stored values of 3 or less: k1 Price 2, k2 Price 3; the second of them.
    let cs = mdx(
        GRID,
        "Cells($select=Ordinal,Value;$filter=Status eq 'Data' and Value le 3 and not RuleDerived;$skip=1;$top=1;$count=true)",
    );
    assert_eq!(ordinals(&cs), [json!(4)]);
    assert_eq!(cs["Cells@odata.count"], 2);
}

#[test]
fn axes_expand_tuples_and_members_each_filtered() {
    let cs = mdx(
        GRID,
        "Axes($select=Ordinal;$filter=Ordinal le 1;$expand=Tuples($select=Ordinal;\
         $filter=Members/any(m: startswith(m/Name,'k') or m/Name eq 'Price');\
         $expand=Members($select=Name;$filter=not endswith(Name,'2'))))",
    );
    let axes = list(&cs, "Axes");
    assert_eq!(axes.iter().map(|a| a["Ordinal"].clone()).collect::<Vec<_>>(), [json!(0), json!(1)]);
    // Columns Units, Price, Revenue: Price alone (tuple 1).
    let columns = list(&axes[0], "Tuples");
    assert_eq!(columns.iter().map(|t| t["Ordinal"].clone()).collect::<Vec<_>>(), [json!(1)]);
    assert_eq!(names_of(&columns[0], "Members"), ["Price"]);
    // Rows k1, k2, Kappa: lower-case k only (k1, k2); k2's member ends in 2.
    let rows = list(&axes[1], "Tuples");
    assert_eq!(rows.iter().map(|t| t["Ordinal"].clone()).collect::<Vec<_>>(), [json!(0), json!(1)]);
    assert_eq!(names_of(&rows[0], "Members"), ["k1"]);
    assert_eq!(names_of(&rows[1], "Members"), Vec::<String>::new());
}

#[test]
fn an_expansion_filter_naming_no_property_is_refused() {
    // Root Sum has components, and Kappa (second) a parent.
    for path in [
        format!("{ITEMS}?$select=Name&$top=1&$expand=Components($filter=Bogus eq 1)"),
        format!("{ITEMS}?$select=Name&$top=2&$expand=Parents($filter=Bogus eq 1)"),
    ] {
        assert_eq!(refused(&path).message(), "The request is not valid.", "{path}");
    }
    // Lambda's component Deep is consolidated: the right side is reached.
    refused(&format!("{ITEMS}('Lambda')?$select=Name&$expand=Components($filter=Type eq 3 and Bogus eq 1)"));
    // Three levels down: Lambda > Deep > Deeper > bottom.
    refused(&format!(
        "{ITEMS}('Lambda')?$select=Name&$expand=Components($filter=Type eq 3;\
         $expand=Components($filter=Type eq 3;$expand=Components($filter=Bogus eq 1)))"
    ));
    // A syntax error is refused before anything is worked out.
    let r = refused(&format!("{ITEMS}('Root Sum')?$select=Name&$expand=Parents($filter=Name eq)"));
    assert!(r.message().starts_with("Syntax error"), "{}", r.text);
}

#[test]
fn an_expansion_filter_naming_no_property_is_refused_where_nothing_reaches_it() {
    // Root Sum (the first element) has no parents; Kappa's components are
    // all numeric, so `and` would stop; Kappa's components are not
    // consolidated, so the third level is empty; a filter on a single-valued
    // navigation is not applied. The reference server refuses every one.
    for path in [
        format!("{ITEMS}?$select=Name&$top=1&$expand=Parents($filter=Bogus eq 1)"),
        format!("{ITEMS}('Kappa')?$select=Name&$expand=Components($filter=Type eq 3 and Bogus eq 1)"),
        format!(
            "{ITEMS}('Kappa')?$select=Name&$expand=Components($filter=Type eq 3;\
             $expand=Components($filter=Bogus eq 1))"
        ),
        format!("{ITEMS}('k1')?$select=Name&$expand=Hierarchy($select=Name;$filter=Bogus eq 1)"),
        format!(
            "{ITEMS}('k1')?$select=Name&$expand=Hierarchy($select=Name;\
             $expand=Dimension($select=Name;$filter=Bogus eq 1))"
        ),
    ] {
        refused(&path);
    }
}

#[test]
fn an_option_in_upper_case_inside_an_expansion_is_refused_as_at_the_top() {
    refused(&format!("{ITEMS}?$select=Name&$FILTER=Type eq 3"));
    // Passed over, it would show all three of Root Sum's components.
    refused(&format!("{ITEMS}('Root Sum')?$select=Name&$expand=Components($FILTER=Type eq 3)"));
}

#[test]
fn levels_is_refused_at_the_top_and_passed_over_inside_an_expansion() {
    let r = refused(&format!("{ITEMS}('Root Sum')?$select=Name&$levels=2"));
    assert_eq!(r.message(), "The query parameter '$levels' is not supported.");
    // Inside an expansion it is not read: one level of components, none of
    // theirs.
    for levels in ["2", "max"] {
        let body = ok(&format!("{ITEMS}('Root Sum')?$select=Name&$expand=Components($select=Name;$levels={levels})"));
        assert_eq!(names_of(&body, "Components"), ["Kappa", "Lambda", "loose"]);
        assert!(list(&body, "Components").iter().all(|c| c.get("Components").is_none()), "{body}");
    }
    // ($search inside an expansion is read, and refused.)
    let r = refused(&format!("{ITEMS}('Root Sum')?$select=Name&$expand=Components($search=k)"));
    assert!(r.message().contains("$search is not supported yet"), "{}", r.text);
}

#[test]
fn single_valued_navigations_expand_with_a_selection() {
    // k1's hierarchy QxItem, of dimension QxItem. A filter on a
    // single-valued navigation is not applied (as on the reference server):
    // the entity is shown though neither filter holds.
    let body = ok(&format!(
        "{ITEMS}('k1')?$select=Name&$expand=Hierarchy($select=Name;$filter=Name eq 'Nope';\
         $expand=Dimension($select=Name;$filter=Name eq 'Nope'))"
    ));
    assert_eq!(body["Hierarchy"]["Name"], "QxItem");
    assert_eq!(body["Hierarchy"]["Dimension"]["Name"], "QxItem");
    assert!(body["Hierarchy"].get("Cardinality").is_none(), "{body}");
    // The default hierarchy: its cardinality counts an element once per
    // place, so 26 elements and k1, l1, Shared once more each (a second
    // parent, no children) make 29. Its subsets of three
    // or more elements (Static Three, Lambda Kids; Nothing has none), each
    // back to its hierarchy.
    let body = ok("Dimensions('QxItem')?$select=Name&$expand=DefaultHierarchy($select=Name,Cardinality;\
                   $expand=Subsets($select=Name;$filter=Elements/$count ge 3;$expand=Hierarchy($select=Name)))");
    let default = &body["DefaultHierarchy"];
    assert_eq!((&default["Name"], &default["Cardinality"]), (&json!("QxItem"), &json!(29)));
    assert_eq!(names_of(default, "Subsets"), ["Static Three", "Lambda Kids"]);
    assert!(list(default, "Subsets").iter().all(|s| s["Hierarchy"]["Name"] == "QxItem"), "{body}");
    // Kappa's edges not of weight 1 (k2 2, Shared 0.5), heaviest first, each
    // with its component's name and score.
    let body = ok(&format!(
        "{ITEMS}('Kappa')?$select=Name&$expand=Edges($select=Weight;$filter=Weight ne 1;$orderby=Weight desc;\
         $expand=Component($select=Name,Attributes/Score))"
    ));
    let edges = list(&body, "Edges");
    assert_eq!(edges.iter().map(|e| e["Weight"].clone()).collect::<Vec<_>>(), [json!(2), json!(0.5)]);
    assert_eq!(
        (&edges[0]["Component"]["Name"], &edges[0]["Component"]["Attributes"]),
        (&json!("k2"), &json!({ "Score": -2 }))
    );
    assert_eq!(
        (&edges[1]["Component"]["Name"], &edges[1]["Component"]["Attributes"]),
        (&json!("Shared"), &json!({ "Score": 2.5 }))
    );
    assert_eq!(body["Edges@odata.count"], 2);
}

#[test]
fn sixteen_levels_of_expansion_are_taken_and_seventeen_refused() {
    // bottom > Parents (Deeper) > Components (bottom) > Parents ... : one
    // entity at every level, Deeper at the odd levels and bottom at the even.
    let prop = |i: usize| if i.is_multiple_of(2) { "Parents" } else { "Components" };
    let chain = |n: usize| {
        let mut s = format!("{}($select=Name)", prop(n - 1));
        for i in (0..n - 1).rev() {
            s = format!("{}($select=Name;$expand={s})", prop(i));
        }
        format!("{ITEMS}('bottom')?$select=Name&$expand={s}")
    };
    let body = ok(&chain(16));
    let mut at = &body;
    for i in 0..16 {
        let level = list(at, prop(i));
        assert_eq!(level.len(), 1, "level {i}: {at}");
        assert_eq!(level[0]["Name"], if i.is_multiple_of(2) { "Deeper" } else { "bottom" }, "level {i}");
        at = &level[0];
    }
    assert!(at.get("Parents").is_none(), "{at}");
    for n in [17, 40] {
        let r = refused(&chain(n));
        assert!(r.message().contains("nested too deeply"), "{n}: {}", r.text);
    }
}

#[test]
fn literals_in_an_expansion_filter_are_not_split() {
    let expansion = "Elements($select=Name;$filter=Name eq 'O''Brien' or Name eq 'x or y' or Name eq 'a;b' \
                     or Name eq 'k1,(k2)' or Name eq 'R&D' or Name eq 'a+b' or contains(Name,'),(');\
                     $orderby=Name;$count=true),Subsets($select=Name;$filter=Name eq 'Static Three' or Name eq ';')";
    let body = ok(&format!("{ITEM_HIERARCHY}?$select=Name&$expand={}", q(expansion)));
    // The names asked for that are there, by code point: O'Brien ('O'),
    // R&D ('R'), a+b ('a'), "x or y" ('x'); no element is named "a;b",
    // "k1,(k2)" or holds "),(".
    assert_eq!(names_of(&body, "Elements"), ["O'Brien", "R&D", "a+b", "x or y"]);
    assert_eq!(body["Elements@odata.count"], 4);
    // The expansion after the comma is a second one, filtered by its own.
    assert_eq!(names_of(&body, "Subsets"), ["Static Three"]);
}

#[test]
fn a_user_sees_in_expansions_only_the_elements_given_to_the_groups() {
    let path = format!(
        "{ITEMS}('Root Sum')?$select=Name&$expand=Components($select=Name;$count=true;\
         $filter=Components/any(c: c/Name eq 'Shared') or Components/$count eq 0)"
    );
    // qx_ann sees Kappa and loose under Root Sum (not Lambda): Kappa has
    // Shared, loose no components.
    let (status, body) = get_as("qx_ann", &path);
    assert_eq!(status, 200, "{body}");
    assert_eq!(names_of(&body, "Components"), ["Kappa", "loose"]);
    assert_eq!(body["Components@odata.count"], 2);
    // qx_bob sees Lambda as well, whose visible components are l1 and
    // Shared (Deep hidden).
    let (status, body) = get_as("qx_bob", &path);
    assert_eq!(status, 200, "{body}");
    assert_eq!(names_of(&body, "Components"), ["Kappa", "Lambda", "loose"]);
    assert_eq!(body["Components@odata.count"], 3);
    // qx_ann: Kappa's components k1, k2, Shared, their parents without
    // Offset Pair or Lambda.
    let (status, body) = get_as(
        "qx_ann",
        &format!("{ITEMS}('Kappa')?$select=Name&$expand=Components($select=Name;$expand=Parents($select=Name))"),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(names_of(&body, "Components"), ["k1", "k2", "Shared"]);
    for c in ["k1", "k2", "Shared"] {
        assert_eq!(names_of(entry(&body, "Components", c), "Parents"), ["Kappa"], "{c}");
    }
    // qx_bob: Lambda's components l1 (parents Lambda; Offset Pair hidden)
    // and Shared (Kappa, Lambda); its negative edge to l1.
    let (status, body) = get_as(
        "qx_bob",
        &format!(
            "{ITEMS}('Lambda')?$select=Name&$expand=Components($select=Name;$expand=Parents($select=Name)),\
             Edges($select=ComponentName,Weight;$filter=Weight lt 0)"
        ),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(names_of(&body, "Components"), ["l1", "Shared"]);
    assert_eq!(names_of(entry(&body, "Components", "l1"), "Parents"), ["Lambda"]);
    assert_eq!(names_of(entry(&body, "Components", "Shared"), "Parents"), ["Kappa", "Lambda"]);
    let edges = list(&body, "Edges");
    assert_eq!(edges.len(), 1);
    assert_eq!((&edges[0]["ComponentName"], &edges[0]["Weight"]), (&json!("l1"), &json!(-1)));
}

/// `$levels=max` inside an expansion is passed over with a lambda `$filter`
/// beside it, at two levels: each level is filtered and nothing deeper is
/// expanded.
#[test]
fn levels_max_beside_a_lambda_filter_is_passed_over_at_each_level() {
    // Root Sum's components (Kappa, Lambda, loose) with a consolidated
    // component: Lambda (Deep).
    let body = ok(&format!(
        "{ITEMS}('Root Sum')?$select=Name&$expand=Components($levels=max;$select=Name;\
         $filter=Components/any(c: c/Type eq 3))"
    ));
    assert_eq!(names_of(&body, "Components"), ["Lambda"]);
    assert!(entry(&body, "Components", "Lambda").get("Components").is_none(), "{body}");
    // Two levels: the consolidated components (Kappa, Lambda), each with its
    // components that have none: Kappa's k1, k2, Shared; Lambda's l1, Shared
    // (Deep has Deeper).
    let body = ok(&format!(
        "{ITEMS}('Root Sum')?$select=Name&$expand=Components($levels=max;$select=Name;$filter=Type eq 3;\
         $expand=Components($levels=max;$select=Name;$filter=not Components/any()))"
    ));
    assert_eq!(names_of(&body, "Components"), ["Kappa", "Lambda"]);
    assert_eq!(names_of(entry(&body, "Components", "Kappa"), "Components"), ["k1", "k2", "Shared"]);
    assert_eq!(names_of(entry(&body, "Components", "Lambda"), "Components"), ["l1", "Shared"]);
}

/// A lambda filter at the top level picks the elements; each one's
/// expansion orders, pages and counts its own components.
#[test]
fn an_ordered_page_inside_an_expansion_under_a_lambda_filter_at_the_top() {
    // Elements with a component that has a Color: Root Sum (Kappa), Kappa
    // (k1, k2, Shared), Lambda (l1, Shared), Deeper (bottom), Offset Pair
    // (k1, l1), in Index order.
    let body = ok(&format!(
        "{ITEMS}?$select=Name&$filter=Components/any(c: c/Attributes/Color ne null)\
         &$expand=Components($select=Name;$orderby=Name desc;$top=2)"
    ));
    assert_eq!(names(&body), ["Root Sum", "Kappa", "Lambda", "Deeper", "Offset Pair"]);
    // Names by code point, upper case first, reversed, two of each:
    // Root Sum loose, Lambda (of Kappa, Lambda, loose); Kappa k2, k1 (of
    // Shared, k1, k2); Lambda l1, Shared (of Deep, Shared, l1); Deeper
    // bottom; Offset Pair l1, k1.
    let pages: Vec<Vec<String>> = body["value"].as_array().unwrap().iter().map(|e| names_of(e, "Components")).collect();
    assert_eq!(
        pages,
        [
            strs(&["loose", "Lambda"]),
            strs(&["k2", "k1"]),
            strs(&["l1", "Shared"]),
            strs(&["bottom"]),
            strs(&["l1", "k1"])
        ]
    );
    // An order brings the count of every component, not of the page.
    assert_eq!(field(&body, "Components@odata.count"), [json!(3), json!(3), json!(3), json!(1), json!(2)]);
    // Skipping past the page leaves only Root Sum, Kappa and Lambda with a
    // third component: Kappa, Shared, Deep.
    let body = ok(&format!(
        "{ITEMS}?$select=Name&$filter=Components/any(c: c/Attributes/Color ne null)\
         &$expand=Components($select=Name;$orderby=Name desc;$skip=2;$top=2)"
    ));
    let pages: Vec<Vec<String>> = body["value"].as_array().unwrap().iter().map(|e| names_of(e, "Components")).collect();
    assert_eq!(pages, [strs(&["Kappa"]), strs(&["Shared"]), strs(&["Deep"]), vec![], vec![]]);
}

/// `$count` with `$filter` at two levels of expansion counts the matches of
/// each level under each entity, also where `$top` shortens the page.
#[test]
fn counts_with_filters_at_two_levels_of_expansion() {
    // Root Sum's consolidated components: Kappa, Lambda (2). Under Kappa,
    // consolidated or Score above 2: k1 (3), Shared (2.5), not k2 (-2): 2.
    // Under Lambda: l1 (10), Shared, Deep (consolidated): 3.
    let body = ok(&format!(
        "{ITEMS}('Root Sum')?$select=Name&$expand=Components($select=Name;$filter=Type eq 3;$count=true;\
         $expand=Components($select=Name;$filter=Type eq 3 or Attributes/Score gt 2;$count=true))"
    ));
    assert_eq!(names_of(&body, "Components"), ["Kappa", "Lambda"]);
    assert_eq!(body["Components@odata.count"], 2);
    let kappa = entry(&body, "Components", "Kappa");
    assert_eq!(names_of(kappa, "Components"), ["k1", "Shared"]);
    assert_eq!(kappa["Components@odata.count"], 2);
    let lambda = entry(&body, "Components", "Lambda");
    assert_eq!(names_of(lambda, "Components"), ["l1", "Shared", "Deep"]);
    assert_eq!(lambda["Components@odata.count"], 3);
    // A page of one at the inner level: the counts stay 2 and 3.
    let body = ok(&format!(
        "{ITEMS}('Root Sum')?$select=Name&$expand=Components($select=Name;$filter=Type eq 3;$count=true;\
         $expand=Components($select=Name;$filter=Type eq 3 or Attributes/Score gt 2;$count=true;$top=1))"
    ));
    let kappa = entry(&body, "Components", "Kappa");
    assert_eq!(names_of(kappa, "Components"), ["k1"]);
    assert_eq!(kappa["Components@odata.count"], 2);
    let lambda = entry(&body, "Components", "Lambda");
    assert_eq!(names_of(lambda, "Components"), ["l1"]);
    assert_eq!(lambda["Components@odata.count"], 3);
    // A third level counted alone: Deep's components (Deeper: 1).
    let body = ok(&format!(
        "{ITEMS}('Root Sum')?$select=Name&$expand=Components($select=Name;$filter=Name eq 'Lambda';\
         $expand=Components($select=Name;$filter=Type eq 3;$expand=Components/$count))"
    ));
    let deep = entry(entry(&body, "Components", "Lambda"), "Components", "Deep");
    assert_eq!(deep["Components@odata.count"], 1);
    assert!(deep.get("Components").is_none(), "{deep}");
}

/// Negated lambdas at the top level and lambdas mixed with `not` and `or`
/// in the expansion's filter.
#[test]
fn negated_lambdas_at_the_top_and_mixed_logic_inside_the_expansion() {
    // Consolidations whose components are not all numeric: Root Sum (Kappa,
    // Lambda), Lambda (Deep), Deep (Deeper). Orphan Total has none (`all`
    // holds), Kappa, Deeper and Offset Pair have only leaves.
    // Their components that are not numeric or sit under Offset Pair too:
    // Root Sum Kappa, Lambda (not loose); Lambda l1 (under Offset Pair),
    // Deep (not Shared); Deep Deeper.
    let body = ok(&format!(
        "{ITEMS}?$select=Name&$filter=Type eq 3 and not Components/all(c: c/Type eq 1)\
         &$expand=Components($select=Name;$filter=not (Type eq 1) or Parents/any(p: p/Name eq 'Offset Pair'))"
    ));
    assert_eq!(names(&body), ["Root Sum", "Lambda", "Deep"]);
    let pages: Vec<Vec<String>> = body["value"].as_array().unwrap().iter().map(|e| names_of(e, "Components")).collect();
    assert_eq!(pages, [strs(&["Kappa", "Lambda"]), strs(&["l1", "Deep"]), strs(&["Deeper"])]);
}

/// A literal with a doubled apostrophe inside a lambda at the top level and
/// inside an expansion's filter (where `;` and `)` also split options).
#[test]
fn doubled_apostrophes_in_a_top_lambda_and_an_expansion_filter() {
    // Shared's Code is `it's shared`; its parents are Kappa and Lambda.
    let body = ok(&format!(
        "{ITEMS}?$select=Name&$filter=Components/any(c: c/Attributes/Code eq 'it''s shared')\
         &$expand=Components($select=Name;$filter=Attributes/Code eq 'it''s shared' or Name eq 'a;b)')"
    ));
    assert_eq!(names(&body), ["Kappa", "Lambda"]);
    for parent in body["value"].as_array().unwrap() {
        assert_eq!(names_of(parent, "Components"), ["Shared"], "{parent}");
    }
    // The same literal inside a lambda in the expansion: Root Sum's
    // components with Shared among theirs.
    let body = ok(&format!(
        "{ITEMS}('Root Sum')?$select=Name&$expand=Components($select=Name;\
         $filter=Components/any(c: c/Attributes/Code eq 'it''s shared'))"
    ));
    assert_eq!(names_of(&body, "Components"), ["Kappa", "Lambda"]);
}
