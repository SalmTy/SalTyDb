//! `any` and `all` over every navigation collection the filters know, mixed
//! with property predicates and boolean logic, on the shared OData fixture
//! (`odata_common`, whose table gives every expectation below).
//!
//! Checked against the reference server on a mirror of the hierarchy: any and
//! all over parents, components and an element's edges, `any()`, `all` over
//! nothing, `X/$count` in comparisons and arithmetic, a lambda inside an
//! expanded collection's `$filter`, the refusals of `Children` and of
//! `all()` without a variable, and an unknown name inside a lambda body that
//! `and` never reaches (200, nothing kept, there too). Where the reference
//! server refuses and this server answers (supersets, as in
//! `odata_nested_lambdas`): a property without a variable inside a lambda body
//! (the element filtered), an inner variable shadowing an outer one, and
//! lambdas over single-valued navigations (`Hierarchy`, an edge's `Parent`
//! and `Component`: 501 there). Two differences found there were fixed:
//! the tests at the end.

mod odata_common;

use odata_common::*;

/// The items of `QxItem`'s default hierarchy without those named, in `Index`
/// order.
fn items_but(left_out: &[&str]) -> Vec<String> {
    item_names().into_iter().filter(|n| !left_out.contains(&n.as_str())).collect()
}

/// The sixteen roots of `QxItem`'s default hierarchy, in `Index` order.
fn roots() -> Vec<String> {
    items_but(&["Kappa", "k1", "k2", "Shared", "Lambda", "l1", "Deep", "Deeper", "bottom", "loose"])
}

/// A list sorted (for collections whose order the fixture does not fix).
fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

/// The (parent, component) pairs of the edges of `QxItem` a filter keeps,
/// sorted.
#[track_caller]
fn edge_pairs(filter: &str) -> Vec<(String, String)> {
    let body = ok(&format!("{ITEM_EDGES}?$select=ParentName,ComponentName&$filter={}", q(filter)));
    let mut out: Vec<(String, String)> = body["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["ParentName"].as_str().unwrap().to_string(), e["ComponentName"].as_str().unwrap().to_string()))
        .collect();
    out.sort();
    out
}

fn pair(p: &str, c: &str) -> (String, String) {
    (p.to_string(), c.to_string())
}

/// A refused filter: 400 with the reference error code.
#[track_caller]
fn refused(collection: &str, filter: &str) -> Reply {
    let r = filter_status(collection, filter);
    assert_eq!(r.status, 400, "{collection} {filter}: {}", r.text);
    assert_eq!(r.code(), "278", "{filter}: {}", r.text);
    r
}

/// `any` and `all` over `Parents`, `Components` and `Edges`, alone and next
/// to plain property tests.
#[test]
fn any_and_all_over_parents_components_and_edges_mix_with_plain_properties() {
    // Kappa's components k1, k2 and Shared are the ones with Kappa as a parent.
    assert_eq!(filtered(ITEMS, "Parents/any(p: p/Name eq 'Kappa')"), ["k1", "k2", "Shared"]);
    // Every component at level 0: Kappa (k1, k2, Shared), Deeper (bottom),
    // Offset Pair (k1, l1) and Orphan Total (none) among the consolidations;
    // Root Sum (Kappa 1), Lambda (Deep 2) and Deep (Deeper 1) fail; every
    // leaf holds (no components at all).
    assert_eq!(filtered(ITEMS, "Components/all(c: c/Level eq 0)"), items_but(&["Root Sum", "Lambda", "Deep"]));
    assert_eq!(
        filtered(ITEMS, "Components/all(c: c/Level eq 0) and Type eq 3"),
        ["Kappa", "Deeper", "Offset Pair", "Orphan Total"]
    );
    // A negative weight under Lambda (l1 -1) and Offset Pair (l1 -1).
    assert_eq!(filtered(ITEMS, "Edges/any(e: e/Weight lt 0)"), ["Lambda", "Offset Pair"]);
    // A weight of 0 only under Deeper (bottom).
    assert_eq!(filtered(ITEMS, "Edges/any(e: e/Weight eq 0)"), ["Deeper"]);
    // Positive weights throughout: Root Sum (1, 1, 1), Kappa (1, 2, 0.5), Deep
    // (1) and Orphan Total (no edges); Lambda (-1), Deeper (0) and Offset Pair
    // (-1) fail.
    assert_eq!(
        filtered(ITEMS, "Type eq 3 and Edges/all(e: e/Weight gt 0)"),
        ["Root Sum", "Kappa", "Deep", "Orphan Total"]
    );
    // Shared hangs under Kappa (0.5) and Lambda (1): only Kappa's edge is not 1.
    assert_eq!(filtered(ITEMS, "Edges/any(e: e/ComponentName eq 'Shared' and e/Weight ne 1)"), ["Kappa"]);
    // Both edges to Shared together: Kappa and Lambda.
    assert_eq!(filtered(ITEMS, "Edges/any(e: e/ComponentName eq 'Shared')"), ["Kappa", "Lambda"]);
}

/// `any()` without a body asks whether there is an item at all.
#[test]
fn any_without_an_argument_finds_the_non_empty_and_its_negation_the_sixteen_roots() {
    // Consolidations with components: Orphan Total has none.
    let with_components = ["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair"];
    assert_eq!(filtered(ITEMS, "Components/any()"), with_components);
    assert_eq!(filtered(ITEMS, "not Parents/any()"), roots());
    let counted = ok(&format!("{ITEMS}?$select=Name&$count=true&$top=3&$filter={}", q("not Parents/any()")));
    assert_eq!(count(&counted), Some(16));
    assert_eq!(names(&counted), ["Root Sum", "Offset Pair", "Orphan Total"]);
    // `Edges/any()` is the same question as `Components/any()`.
    assert_eq!(filtered(ITEMS, "Edges/any()"), with_components);
    // Roots with components: Root Sum and Offset Pair.
    assert_eq!(filtered(ITEMS, "not Parents/any() and Components/any()"), ["Root Sum", "Offset Pair"]);
}

/// `all` over nothing holds, `any` over nothing does not: the two split the
/// hierarchy between them.
#[test]
fn all_over_an_empty_collection_holds_and_any_over_it_does_not() {
    // No component can answer `false`: the leaves (19) and the empty
    // consolidation Orphan Total, 20 in all.
    let empty = items_but(&["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair"]);
    assert_eq!(empty.len(), 20);
    assert_eq!(filtered(ITEMS, "Components/all(c: false)"), empty);
    assert!(empty.contains(&"Orphan Total".to_string()));
    // `any(c: true)`: exactly the other six.
    assert_eq!(
        filtered(ITEMS, "Components/any(c: true)"),
        ["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair"]
    );
    // Together the whole hierarchy, apart nothing.
    assert_eq!(filtered(ITEMS, "Components/all(c: false) or Components/any(c: true)"), item_names());
    assert!(filtered(ITEMS, "Components/all(c: false) and Components/any(c: true)").is_empty());
    // The only consolidation with an empty `all(false)`.
    assert_eq!(filtered(ITEMS, "Type eq 3 and Components/all(c: false)"), ["Orphan Total"]);
    // Roots answer any `all` over their parents, even an impossible one.
    assert_eq!(filtered(ITEMS, "Parents/all(p: p/Name eq p/Name and false)"), roots());
}

/// `not X/any(x: P)` and `X/all(x: not P)` keep the same items, for
/// predicates on set and unset attributes alike.
#[test]
fn not_any_keeps_what_all_not_keeps_for_set_and_unset_attributes() {
    let cases = [
        ("Components", "c", "c/Attributes/Score gt 2"),
        ("Components", "c", "c/Attributes/Flag eq 'Y'"),
        ("Components", "c", "c/Attributes/Color eq null"),
        ("Parents", "p", "p/Attributes/Flag eq 'Y'"),
        ("Edges", "e", "e/Weight ge 1"),
    ];
    for (nav, var, p) in cases {
        let not_any = filtered(ITEMS, &format!("not {nav}/any({var}: {p})"));
        let all_not = filtered(ITEMS, &format!("{nav}/all({var}: not ({p}))"));
        assert_eq!(not_any, all_not, "{nav}: {p}");
        // Every case keeps some items and leaves some out.
        assert!(!not_any.is_empty() && not_any.len() < 26, "{nav}: {p}: {not_any:?}");
    }
    // Score above 2: k1 (3), Shared (2.5), l1 (10), bottom (1000000); their
    // parents Kappa, Lambda, Offset Pair, Deeper drop out.
    assert_eq!(
        filtered(ITEMS, "not Components/any(c: c/Attributes/Score gt 2)"),
        items_but(&["Kappa", "Lambda", "Deeper", "Offset Pair"])
    );
    // Flag Y: k1, Shared, Kappa; their parents Root Sum (Kappa), Kappa,
    // Lambda (Shared) and Offset Pair (k1) drop out. An unset Flag is not 'Y'.
    let without_y = items_but(&["Root Sum", "Kappa", "Lambda", "Offset Pair"]);
    assert_eq!(filtered(ITEMS, "Components/all(c: not (c/Attributes/Flag eq 'Y'))"), without_y);
    // `ne` against an unset (null) value holds, so it reads the same.
    assert_eq!(filtered(ITEMS, "Components/all(c: c/Attributes/Flag ne 'Y')"), without_y);
    // Unset Color among the components: Root Sum (Lambda, loose), Lambda
    // (Deep), Deep (Deeper); Kappa's, Deeper's (bottom 'red ') and Offset
    // Pair's are all set.
    assert_eq!(filtered(ITEMS, "Components/any(c: c/Attributes/Color eq null)"), ["Root Sum", "Lambda", "Deep"]);
    // Ones whose every component has a Color: the three other consolidations
    // with components, Orphan Total and the leaves (nothing to fail).
    assert_eq!(
        filtered(ITEMS, "Components/all(c: c/Attributes/Color ne null)"),
        items_but(&["Root Sum", "Lambda", "Deep"])
    );
}

/// A name with no variable in front, inside a lambda, is the outer item's.
#[test]
fn a_lambda_body_reads_the_outer_item_through_a_bare_property() {
    // A consolidation is one above its highest component: each with
    // components has one lower.
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Level lt Level)"),
        ["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair"]
    );
    // Every item with a parent has an earlier one (each first parent comes
    // first); a later parent: Offset Pair (12) for k1 (3) and l1 (7), Lambda
    // (6) for Shared (5).
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Index lt Index)"),
        ["Kappa", "k1", "k2", "Shared", "Lambda", "l1", "Deep", "Deeper", "bottom", "loose"]
    );
    assert_eq!(filtered(ITEMS, "Parents/any(p: p/Index gt Index)"), ["k1", "Shared", "l1"]);
    // Every component exactly one level down: Kappa (1: 0, 0, 0), Deep (2: 1),
    // Deeper (1: 0), Offset Pair (1: 0, 0), Orphan Total (none); Root Sum (4:
    // 1, 3, 0) and Lambda (3: 0, 0, 2) fail.
    assert_eq!(
        filtered(ITEMS, "Type eq 3 and Components/all(c: c/Level eq Level sub 1)"),
        ["Kappa", "Deep", "Deeper", "Offset Pair", "Orphan Total"]
    );
    // The outer Name inside an edge test: no edge leads to its own parent.
    assert!(filtered(ITEMS, "Edges/any(e: e/ComponentName eq Name)").is_empty());
    assert_eq!(
        filtered(ITEMS, "Edges/all(e: e/ParentName eq Name) and Type eq 3"),
        ["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair", "Orphan Total"]
    );
}

/// `X/$count` compares as a number, beside levels and other counts.
#[test]
fn collection_counts_compare_as_numbers_beside_levels_and_other_counts() {
    // Two parents: k1 (Kappa, Offset Pair), Shared (Kappa, Lambda), l1
    // (Lambda, Offset Pair).
    assert_eq!(filtered(ITEMS, "Parents/$count ge 2"), ["k1", "Shared", "l1"]);
    // Three components: Root Sum, Kappa, Lambda; Root Sum is level 4, Lambda 3.
    assert_eq!(filtered(ITEMS, "Components/$count eq 3 and Level lt 4"), ["Kappa", "Lambda"]);
    assert_eq!(filtered(ITEMS, "Components/$count eq 3 and Level ne 3"), ["Root Sum", "Kappa"]);
    // No parents: the roots, as `not Parents/any()` finds them.
    assert_eq!(filtered(ITEMS, "Parents/$count eq 0"), roots());
    // An item has as many edges as components (every component is reached
    // by one edge).
    assert_eq!(filtered(ITEMS, "Edges/$count eq Components/$count"), item_names());
    // One component alone: Deep (Deeper) and Deeper (bottom); with the
    // lambda the one must sit under weight 0: Deeper.
    assert_eq!(filtered(ITEMS, "Components/$count eq 1"), ["Deep", "Deeper"]);
    assert_eq!(filtered(ITEMS, "Components/$count eq 1 and Edges/all(e: e/Weight eq 0)"), ["Deeper"]);
    // Counts in arithmetic: parents plus components of 3 or more: Kappa
    // (1 + 3), Lambda (1 + 3), Root Sum (0 + 3).
    assert_eq!(filtered(ITEMS, "Parents/$count add Components/$count ge 3"), ["Root Sum", "Kappa", "Lambda"]);
}

/// A single-valued navigation property is a collection of one for a lambda,
/// and no path.
#[test]
fn a_single_valued_navigation_is_a_lambda_collection_of_one_and_no_path() {
    assert_eq!(filtered(ITEMS, "Hierarchy/any(h: h/Name eq 'QxItem')"), item_names());
    assert_eq!(filtered(ITEMS, "Hierarchy/all(h: h/Name eq 'QxItem')"), item_names());
    // The elements of Alt Path belong to Alt Path, not to QxItem.
    assert!(filtered(ALT_ITEMS, "Hierarchy/any(h: h/Name eq 'QxItem')").is_empty());
    assert_eq!(
        filtered(ALT_ITEMS, "Hierarchy/any(h: h/Name eq 'Alt Path')"),
        ["Alt Root", "k1", "l1", "Shared", "alt only"]
    );
    // The one hierarchy, its own elements counted through it: 26.
    assert_eq!(filtered(ITEMS, "Hierarchy/any(h: h/Elements/$count eq 26) and Level ge 3"), ["Root Sum", "Lambda"]);
    assert!(filtered(ITEMS, "Hierarchy/any(h: h/Elements/$count eq 25)").is_empty());
    // (As a path, `Hierarchy/Name`: see the test at the end.)
}

/// An edge's `Parent` and `Component` are lambdas of one.
#[test]
fn an_edges_parent_and_component_take_lambdas_of_one() {
    // A component with two parents and a weight below 1: Kappa>Shared (0.5),
    // Lambda>l1 (-1), Offset Pair>l1 (-1); Lambda>Shared (1) and
    // Kappa/Offset Pair>k1 (1) fail on the weight.
    assert_eq!(
        edge_pairs("Component/any(c: c/Parents/$count ge 2) and Weight lt 1"),
        [pair("Kappa", "Shared"), pair("Lambda", "l1"), pair("Offset Pair", "l1")]
    );
    // A parent that has a parent, over a component with components:
    // Lambda>Deep and Deep>Deeper (Root Sum has no parent; Kappa's and
    // Deeper's components are leaves).
    assert_eq!(
        edge_pairs("Parent/any(p: p/Parents/any()) and Component/all(c: c/Components/any())"),
        [pair("Deep", "Deeper"), pair("Lambda", "Deep")]
    );
    // An edge whose parent is a root and whose component is a leaf: Root
    // Sum>loose, Offset Pair>k1, Offset Pair>l1.
    assert_eq!(
        edge_pairs("not Parent/any(p: p/Parents/any()) and Component/any(c: c/Level eq 0)"),
        [pair("Offset Pair", "k1"), pair("Offset Pair", "l1"), pair("Root Sum", "loose")]
    );
}

/// Lambda variables of several letters or in capitals, matched exactly.
#[test]
fn lambda_variables_may_be_long_or_capital_and_are_matched_by_case() {
    // Lambda's components: l1, Shared, Deep.
    assert_eq!(filtered(ITEMS, "Parents/any(abc: abc/Name eq 'Lambda')"), ["Shared", "l1", "Deep"]);
    // Offset Pair's components: k1, l1.
    assert_eq!(filtered(ITEMS, "Parents/any(P: P/Name eq 'Offset Pair')"), ["k1", "l1"]);
    // An inner variable of the same name hides the outer one: items with a
    // parent under Root Sum: under Kappa (k1, k2, Shared), under Lambda (l1,
    // Shared, Deep).
    assert_eq!(
        filtered(ITEMS, "Parents/any(x: x/Parents/any(x: x/Name eq 'Root Sum'))"),
        ["k1", "k2", "Shared", "l1", "Deep"]
    );
    // `P` is not the variable `p`: it falls to the outer item, which has no
    // property `P` (Kappa, the first item with a parent, evaluates it).
    refused(ITEMS, "Parents/any(p: P/Name eq 'Kappa')");
    // Roots never evaluate the body, and `and` stops before it for the
    // others: no error, nothing kept.
    assert!(filtered(ITEMS, "not Parents/any() and Parents/any(p: P/Name eq 'Kappa')").is_empty());
}

/// `Users` and `Groups` lambdas: memberships both ways, counted.
#[test]
fn lambdas_over_users_and_groups_follow_memberships_both_ways() {
    let users = |f: &str| sorted(filtered("Users", f));
    let groups = |f: &str| sorted(filtered("Groups", f));
    // Only qx_bob is in QxAuditors.
    assert_eq!(users("Groups/any(g: g/Name eq 'QxAuditors')"), ["qx_bob"]);
    // Every group named Qx: qx_ann, qx_bob, and qx_cy who has none at all.
    assert_eq!(
        users("startswith(Name,'qx_') and Groups/all(g: startswith(g/Name,'Qx'))"),
        ["qx_ann", "qx_bob", "qx_cy"]
    );
    assert_eq!(users("startswith(Name,'qx_') and not Groups/any()"), ["qx_cy"]);
    // Groups with a member in two groups (qx_bob): QxReaders and QxAuditors.
    assert_eq!(groups("startswith(Name,'Qx') and Users/any(u: u/Groups/$count gt 1)"), ["QxAuditors", "QxReaders"]);
    // qx_ann's group in which not every member has one group (qx_bob has two).
    assert_eq!(groups("Users/any(u: u/Name eq 'qx_ann') and not Users/all(u: u/Groups/$count eq 1)"), ["QxReaders"]);
    // A group through a member back to a group: QxAuditors' member qx_bob
    // is in QxReaders too, so both groups reach QxAuditors that way.
    assert_eq!(
        groups("startswith(Name,'Qx') and Users/any(u: u/Groups/any(g: g/Name eq 'QxAuditors'))"),
        ["QxAuditors", "QxReaders"]
    );
}

/// `Cubes`, `Dimensions` and `Hierarchies` lambdas.
#[test]
fn lambdas_over_cubes_dimensions_and_hierarchies() {
    let cubes = |f: &str| sorted(filtered("Cubes", f));
    let dims = |f: &str| sorted(filtered("Dimensions", f));
    // Only QxSales has views; all three model cubes are made of Qx dimensions.
    assert_eq!(cubes("Dimensions/all(d: startswith(d/Name,'Qx')) and Views/any()"), ["QxSales"]);
    assert_eq!(
        cubes("not startswith(Name,'}') and Dimensions/all(d: startswith(d/Name,'Qx'))"),
        ["QxCal", "QxPlan", "QxSales"]
    );
    // QxItem without views: QxPlan (QxSales has views, QxCal no QxItem).
    assert_eq!(
        cubes("not startswith(Name,'}') and Dimensions/any(d: d/Name eq 'QxItem') and not Views/any()"),
        ["QxPlan"]
    );
    // A view by its name, and a cube with a dimension holding Opening.
    assert_eq!(cubes(&format!("Views/any(v: v/Name eq '{VIEW_UNITS}')")), ["QxSales"]);
    assert_eq!(
        cubes("not startswith(Name,'}') and Dimensions/any(d: d/Hierarchies/any(h: h/Elements/any(e: e/Name eq 'Opening')))"),
        ["QxCal", "QxSales"]
    );
    // Dimensions with an element in some hierarchy: all but QxEmpty.
    assert_eq!(
        dims("startswith(Name,'Qx') and Hierarchies/any(h: h/Elements/any())"),
        ["QxItem", "QxMeasure", "QxWhen"]
    );
    assert_eq!(dims("startswith(Name,'Qx') and not Hierarchies/any(h: h/Elements/any())"), ["QxEmpty"]);
    // Every hierarchy with elements: QxItem fails on Void.
    assert_eq!(dims("startswith(Name,'Qx') and Hierarchies/all(h: h/Elements/any())"), ["QxMeasure", "QxWhen"]);
}

/// Subsets list their elements for a lambda, static or dynamic.
#[test]
fn subset_lambdas_see_the_elements_of_static_and_dynamic_subsets() {
    let subsets = format!("{ITEM_HIERARCHY}/Subsets");
    let of = |f: &str| sorted(filtered(&subsets, f));
    // Shared is in Static Three (k1, k2, Shared) and Lambda Kids (l1, Shared,
    // Deep).
    assert_eq!(of("Elements/any(e: e/Name eq 'Shared')"), ["Lambda Kids", "Static Three"]);
    assert_eq!(of("not Elements/any()"), ["Nothing"]);
    // Every element a child of Kappa: Static Three, and Nothing (empty).
    assert_eq!(of("Elements/all(e: e/Parents/any(p: p/Name eq 'Kappa'))"), ["Nothing", "Static Three"]);
    // A consolidation in it: Deep in Lambda Kids.
    assert_eq!(of("Elements/any(e: e/Type eq 3)"), ["Lambda Kids"]);
    // Three elements and not all of them leaves.
    assert_eq!(of("Elements/$count eq 3 and not Elements/all(e: e/Level eq 0)"), ["Lambda Kids"]);
    // QxWhen's one subset: M01-M03 have at least 28 days.
    assert_eq!(
        filtered("Dimensions('QxWhen')/Hierarchies('QxWhen')/Subsets", "Elements/all(e: e/Attributes/Days ge 28)"),
        ["Early Months"]
    );
    // M02 has 28 days: `all` above 28 fails, `any` below 29 holds.
    assert!(filtered("Dimensions('QxWhen')/Hierarchies('QxWhen')/Subsets", "Elements/all(e: e/Attributes/Days ge 29)")
        .is_empty());
    assert_eq!(
        filtered("Dimensions('QxWhen')/Hierarchies('QxWhen')/Subsets", "Elements/any(e: e/Attributes/Days lt 29)"),
        ["Early Months"]
    );
}

/// The same element has other parents and weights in another hierarchy.
#[test]
fn the_same_element_has_other_parents_and_weights_in_another_hierarchy() {
    // A parent whose edge to this item weighs 2: in QxItem Kappa>k2; in Alt
    // Path Alt Root>k1.
    let weighs_two = "Parents/any(p: p/Edges/any(e: e/ComponentName eq Name and e/Weight eq 2))";
    assert_eq!(filtered(ITEMS, weighs_two), ["k2"]);
    assert_eq!(filtered(ALT_ITEMS, weighs_two), ["k1"]);
    // Alt Root's components; there is no Alt Root in QxItem.
    assert_eq!(filtered(ALT_ITEMS, "Parents/any(p: p/Name eq 'Alt Root')"), ["k1", "l1", "alt only"]);
    assert!(filtered(ITEMS, "Parents/any(p: p/Name eq 'Alt Root')").is_empty());
    // No item of Alt Path has two parents; Shared is a root there.
    assert!(filtered(ALT_ITEMS, "Parents/$count ge 2").is_empty());
    assert_eq!(filtered(ALT_ITEMS, "not Parents/any()"), ["Alt Root", "Shared"]);
    // In both, k1 has a parent whose every edge is positive: Kappa (QxItem)
    // and Alt Root (2, 1, 1); Offset Pair's l1 edge is -1.
    let positive = "Name eq 'k1' and Parents/any(p: p/Edges/all(e: e/Weight gt 0))";
    assert_eq!(filtered(ITEMS, positive), ["k1"]);
    assert_eq!(filtered(ALT_ITEMS, positive), ["k1"]);
    assert!(filtered(ITEMS, "Name eq 'k1' and Parents/all(p: p/Edges/all(e: e/Weight gt 0))").is_empty());
}

/// Lambda predicates over the attributes of the items they reach.
#[test]
fn lambda_predicates_read_the_attributes_of_the_items_reached() {
    // Kappa alone among the parents has Flag Y: its components.
    assert_eq!(filtered(ITEMS, "Parents/any(p: p/Attributes/Flag eq 'Y')"), ["k1", "k2", "Shared"]);
    // Of those, a second parent without Y: k1 (Offset Pair, unset), Shared
    // (Lambda, unset); k2 has Kappa alone.
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Attributes/Flag eq 'Y') and not Parents/all(p: p/Attributes/Flag eq 'Y')"),
        ["k1", "Shared"]
    );
    // Exactly 'red': k1 only, under Kappa and Offset Pair.
    assert_eq!(filtered(ITEMS, "Components/any(c: c/Attributes/Color eq 'red')"), ["Kappa", "Offset Pair"]);
    // Any case: k2 'Red', l1 'RED' add Lambda; trimmed too, bottom 'red '
    // adds Deeper.
    assert_eq!(
        filtered(ITEMS, "Components/any(c: tolower(c/Attributes/Color) eq 'red')"),
        ["Kappa", "Lambda", "Offset Pair"]
    );
    assert_eq!(
        filtered(ITEMS, "Components/any(c: trim(tolower(c/Attributes/Color)) eq 'red')"),
        ["Kappa", "Lambda", "Deeper", "Offset Pair"]
    );
    // An unset alias reads as the name: components without a Code are
    // Kappa and loose (Root Sum), Deep (Lambda), Deeper (Deep), bottom
    // (Deeper); Kappa's and Offset Pair's all have one.
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Attributes/Code eq c/Name)"),
        ["Root Sum", "Lambda", "Deep", "Deeper"]
    );
    // A parent's numeric attribute below the item's own: Shared (2.5) and l1
    // (10) under Lambda (-0.5); Kappa, Root Sum, Offset Pair, Deep and Deeper
    // have no Score (null compares false), so no other item qualifies.
    assert_eq!(filtered(ITEMS, "Parents/any(p: p/Attributes/Score lt Attributes/Score)"), ["Shared", "l1"]);
}

/// Lambdas under `not`, `and`, `or` and parentheses, with paging and counts.
#[test]
fn lambdas_combine_under_not_and_or_parentheses_and_paging() {
    // (Children of Kappa or a negative edge) = k1, k2, Shared, Lambda, Offset
    // Pair, less (all components at level 0 and consolidated) = Kappa,
    // Deeper, Offset Pair, Orphan Total.
    assert_eq!(
        filtered(
            ITEMS,
            "(Parents/any(p: p/Name eq 'Kappa') or Edges/any(e: e/Weight lt 0)) and not (Components/all(c: c/Level eq 0) and Type eq 3)"
        ),
        ["k1", "k2", "Shared", "Lambda"]
    );
    // Without parentheses `and` goes first: the children of Kappa, or a
    // negative edge at level 1 (Offset Pair; Lambda is level 3).
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Name eq 'Kappa') or Edges/any(e: e/Weight lt 0) and Level eq 1"),
        ["k1", "k2", "Shared", "Offset Pair"]
    );
    // With components and not every component numeric (type 1): Root Sum
    // (Kappa), Lambda (Deep), Deep (Deeper).
    assert_eq!(
        filtered(ITEMS, "not (not Components/any() or Components/all(c: c/Type eq 1))"),
        ["Root Sum", "Lambda", "Deep"]
    );
    // `or` inside the body: loose (Root Sum), a negative Score (Lambda under
    // Root Sum, k2 under Kappa); Deep's Score is unset.
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Name eq 'loose' or c/Attributes/Score lt 0)"),
        ["Root Sum", "Kappa"]
    );
    // A grandparent: k1, k2, Shared (Kappa), l1, Deep (Lambda), Deeper
    // (Deep), bottom (Deeper): 7; paged.
    let f = q("Parents/any(p: p/Parents/any())");
    let first = ok(&format!("{ITEMS}?$select=Name&$count=true&$top=2&$filter={f}"));
    assert_eq!((names(&first), count(&first)), (strs(&["k1", "k2"]), Some(7)));
    let last = ok(&format!("{ITEMS}?$select=Name&$count=true&$skip=5&$filter={f}"));
    assert_eq!((names(&last), count(&last)), (strs(&["Deeper", "bottom"]), Some(7)));
    // Ordered by level, highest first, then name: Deep (2), Deeper (1),
    // then the leaves by name (ordinal: 'Shared' before lower case).
    let ordered = ok(&format!("{ITEMS}?$select=Name&$orderby=Level desc,Name&$filter={f}"));
    assert_eq!(names(&ordered), ["Deep", "Deeper", "Shared", "bottom", "k1", "k2", "l1"]);
}

/// A lambda in an expanded collection's own `$filter`.
#[test]
fn an_expanded_collection_takes_a_lambda_filter_of_its_own() {
    let filter = q("Components/any()");
    let expand = q("Components($select=Name;$filter=Parents/$count ge 2)");
    let body = ok(&format!("{ITEMS}?$select=Name&$filter={filter}&$expand={expand}"));
    let kids: Vec<(String, Vec<String>)> = body["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let c = e["Components"].as_array().unwrap().iter().map(|c| c["Name"].as_str().unwrap().into()).collect();
            (e["Name"].as_str().unwrap().to_string(), c)
        })
        .collect();
    // The multi-parent components under each consolidation with components.
    let expected = [
        ("Root Sum", vec![]),
        ("Kappa", vec!["k1", "Shared"]),
        ("Lambda", vec!["l1", "Shared"]),
        ("Deep", vec![]),
        ("Deeper", vec![]),
        ("Offset Pair", vec!["k1", "l1"]),
    ];
    let expected: Vec<(String, Vec<String>)> = expected.iter().map(|(n, c)| (n.to_string(), strs(c))).collect();
    assert_eq!(kids, expected);

    // Hierarchies holding k1 and a consolidation (QxItem, Alt Path), each
    // with its roots that have components: Root Sum, Offset Pair; Alt Root.
    let filter = q("Elements/any(e: e/Name eq 'k1') and Elements/any(e: e/Type eq 3)");
    let expand = q("Elements($select=Name;$filter=not Parents/any() and Components/any())");
    let body = ok(&format!("Dimensions('QxItem')/Hierarchies?$select=Name&$filter={filter}&$expand={expand}"));
    let got: Vec<(String, Vec<String>)> = body["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            let e: Vec<String> =
                h["Elements"].as_array().unwrap().iter().map(|e| e["Name"].as_str().unwrap().into()).collect();
            (h["Name"].as_str().unwrap().to_string(), e)
        })
        .collect();
    assert_eq!(
        got,
        [("QxItem".to_string(), strs(&["Root Sum", "Offset Pair"])), ("Alt Path".to_string(), strs(&["Alt Root"]))]
    );
}

/// Lambdas over what is no navigation collection are refused.
#[test]
fn lambdas_over_what_is_no_navigation_collection_are_refused() {
    // An element has no `Children`.
    let r = refused(ITEMS, "Children/any(c: c/Level eq 0)");
    assert_eq!(r.message(), "The request is not valid.");
    // A path of two steps from a variable (evaluated at Kappa).
    refused(ITEMS, "Parents/any(p: p/Parents/Components/any(c: true))");
    // `all` needs a variable: a syntax error.
    let r = refused(ITEMS, "Components/all()");
    assert!(r.message().contains("expecting a lambda variable"), "{}", r.message());
    // An unknown name in a lambda body is refused where it is reached; behind
    // a false `and` the reference server answers 200 too (nothing kept).
    assert!(filtered(ITEMS, "Name eq 'nope' and Parents/any(p: P/Name eq 'Kappa')").is_empty());
    // (Lambdas over a process's `Parameters`: the test
    // `lambdas_range_over_a_processes_parameters` in `odata_errors_security`.)
}

/// A path through a single-valued navigation property is a plain operand in
/// OData, and the reference server answers it: `Hierarchy/Name eq 'zopNest'`
/// kept every element of its mirror, `'zzz'` none, `and Level ge 3` the two
/// of level 3 and above; on edges `Component/Level eq 2` kept Lambda>Deep.
#[test]
fn a_path_through_a_single_valued_navigation_is_an_operand() {
    assert_eq!(filtered(ITEMS, "Hierarchy/Name eq 'QxItem'"), item_names());
    assert!(filtered(ITEMS, "Hierarchy/Name eq 'zzz'").is_empty());
    assert_eq!(filtered(ITEMS, "Hierarchy/Name eq 'QxItem' and Level ge 3"), ["Root Sum", "Lambda"]);
    assert_eq!(filtered(ALT_ITEMS, "Hierarchy/Name eq 'Alt Path'"), ["Alt Root", "k1", "l1", "Shared", "alt only"]);
    // Deep is the one level-2 component, under Lambda.
    assert_eq!(edge_pairs("Component/Level eq 2"), [pair("Lambda", "Deep")]);
    // Offset Pair's two edges.
    assert_eq!(edge_pairs("Parent/Name eq 'Offset Pair'"), [pair("Offset Pair", "k1"), pair("Offset Pair", "l1")]);
    // Inside a lambda: Kappa, Deeper and Offset Pair (level 1 with components).
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Hierarchy/Name eq 'QxItem') and Level eq 1"),
        ["Kappa", "Deeper", "Offset Pair"]
    );
    // Members through their element: those of the consolidations; `Type` is a
    // number, so `'Consolidated'` finds none (the reference server finds none
    // whatever the filter: a documented difference).
    let members = "Dimensions('QxItem')/Hierarchies('QxItem')/Members";
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    let consolidated = sorted(filtered(ITEMS, "Type eq 3"));
    assert!(!consolidated.is_empty());
    assert_eq!(sorted(filtered(members, "Element/Type eq 3")), consolidated);
    assert!(filtered(members, "Element/Type eq 'Consolidated'").is_empty());
}

/// An element has no `Children`: the reference server refuses the filter
/// whatever the data (400, code 278), even behind an `and` that is false
/// for every element.
#[test]
fn a_lambda_over_no_navigation_property_is_refused_even_where_not_reached() {
    refused(ITEMS, "Name ne Name and Children/any(c: true)");
    refused(ITEMS, "Level gt 10 and Children/all(c: c/Level eq 0)");
    let r = get_reply(&format!("{ITEMS}?$select=Name&$top=1&$filter={}", q("Name eq 'Root Sum' or Children/any()")));
    assert_eq!(r.status, 400, "{}", r.text);
}
