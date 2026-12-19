//! Lambdas inside lambdas over the shared OData fixture (`odata_common`):
//! grandparents and deeper, a variable shadowed by an inner one, the inner
//! body reading an outer variable or the element filtered, `all` inside `any`
//! and the other way round, `$count` and `any()` inside a body, lambdas from
//! one entity set into another, edges, element security, and lambdas over
//! empty collections at depth. Every expectation is worked out by hand from
//! the fixture's table (see `odata_common/mod.rs`) and the answers not
//! about names, shadowing or single-valued navigations were checked against
//! the reference server on a mirror of the hierarchy.
//!
//! Where the reference server refuses and this server answers (supersets):
//! a lambda variable declared again inside a nested lambda (400, "A lambda
//! variable with name ... has already been declared."; here the inner one
//! shadows the outer), a property without a variable inside a lambda body
//! (400, "Unqualified property in lambda expression."; here the element
//! filtered, as `$it`), and lambdas over single-valued navigations (501).
//! OData 4.01 forbids none of the first two.

use crate::odata_common::*;

/// `item_names()` without the names given.
fn items_except(left_out: &[&str]) -> Vec<String> {
    item_names().into_iter().filter(|n| !left_out.contains(&n.as_str())).collect()
}

/// `v` sorted (for collections whose order the test does not fix).
fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

/// A parent's parent: the elements whose grandparent is Root Sum, with the
/// inner variable named apart or the same as the outer one.
#[test]
fn a_grandparent_is_found_whether_or_not_the_inner_variable_shadows_the_outer() {
    // Root Sum's consolidated children are Kappa and Lambda (loose is a
    // leaf); their children: Kappa > k1, k2, Shared; Lambda > l1, Shared,
    // Deep. Shared once, in Index order.
    let grandchildren = strs(&["k1", "k2", "Shared", "l1", "Deep"]);
    assert_eq!(filtered(ITEMS, "Parents/any(p: p/Parents/any(g: g/Name eq 'Root Sum'))"), grandchildren);
    // The inner `p` hides the outer one inside its body: the same question.
    assert_eq!(filtered(ITEMS, "Parents/any(p: p/Parents/any(p: p/Name eq 'Root Sum'))"), grandchildren);
    // Shadowed: `p/Name eq 'Kappa'` asks of the grandparent, and Kappa is
    // nobody's grandparent (its children are leaves).
    assert_eq!(filtered(ITEMS, "Parents/any(p: p/Parents/any(p: p/Name eq 'Kappa'))"), Vec::<String>::new());
    // Named apart, `p/Name` inside the inner body is the parent: Kappa's
    // children (Kappa has a parent).
    assert_eq!(filtered(ITEMS, "Parents/any(p: p/Parents/any(g: p/Name eq 'Kappa'))"), strs(&["k1", "k2", "Shared"]));
    // Not shadowed: the parent is Kappa (k1, k2, Shared all have Root Sum
    // two up).
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Parents/any(g: g/Name eq 'Root Sum') and p/Name eq 'Kappa')"),
        strs(&["k1", "k2", "Shared"])
    );
}

/// Once the inner lambda closes, its variable's name means the outer one
/// again.
#[test]
fn after_a_shadowing_lambda_closes_the_outer_variable_is_back() {
    // The second `p/Name` is outside the inner lambda: it is the parent.
    // Parents with Root Sum above them: Kappa and Lambda; the parent Lambda:
    // l1, Shared, Deep.
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Parents/any(p: p/Name eq 'Root Sum') and p/Name eq 'Lambda')"),
        strs(&["Shared", "l1", "Deep"])
    );
    // A grandchild named bottom, the inner `c` shadowing the outer: bottom's
    // parent is Deeper, whose parent is Deep.
    assert_eq!(filtered(ITEMS, "Components/any(c: c/Components/any(c: c/Name eq 'bottom'))"), strs(&["Deep"]));
    // ... and the outer `c` back after it: a child named Deeper that has
    // bottom under it: Deep again; a child named Kappa with a leaf under it:
    // Root Sum.
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Components/any(c: c/Name eq 'bottom') and c/Name eq 'Deeper')"),
        strs(&["Deep"])
    );
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Components/any(c: c/Level eq 0) and c/Name eq 'Kappa')"),
        strs(&["Root Sum"])
    );
}

/// The inner body compares with the element filtered (a bare `Name`) and
/// with the variables of every lambda around it.
#[test]
fn an_inner_body_reads_the_element_filtered_and_every_outer_variable() {
    // A child that has another parent than the element itself: the
    // multi-parent leaves k1 (Kappa, Offset Pair), l1 (Lambda, Offset Pair)
    // and Shared (Kappa, Lambda) are under Kappa, Lambda and Offset Pair.
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Parents/any(q: q/Name ne Name))"),
        strs(&["Kappa", "Lambda", "Offset Pair"])
    );
    // `q/Name ne c/Name`: no element is its own parent, so any child with a
    // parent holds: every consolidation with a child (not Orphan Total).
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Parents/any(q: q/Name ne c/Name))"),
        strs(&["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair"])
    );
    // A child whose parents are all the element itself (only one parent):
    // Root Sum (Kappa), Kappa (k2), Lambda (Deep), Deep (Deeper), Deeper
    // (bottom); Offset Pair's children both have a second parent.
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Parents/all(q: q/Name eq Name))"),
        strs(&["Root Sum", "Kappa", "Lambda", "Deep", "Deeper"])
    );
}

/// Siblings: a child of one of the element's parents other than itself.
#[test]
fn siblings_are_the_other_children_of_a_parent() {
    // A consolidated sibling: under Root Sum, Kappa has Lambda, Lambda has
    // Kappa, loose has both; under Lambda, l1 and Shared have Deep. Kappa's
    // and Offset Pair's children are leaves; Deep and Deeper have one child.
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Components/any(s: s/Name ne Name and s/Type eq 3))"),
        strs(&["Kappa", "Shared", "Lambda", "l1", "loose"])
    );
    // A parent whose other children are all not consolidated: Kappa's
    // children (k1, k2, Shared), Offset Pair's (l1; k1 already in), Lambda's
    // Deep (its siblings l1, Shared are leaves), the only children Deeper and
    // bottom. Not Kappa, Lambda, loose (Root Sum has two consolidations).
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Components/all(s: s/Name eq Name or s/Type ne 3))"),
        strs(&["k1", "k2", "Shared", "l1", "Deep", "Deeper", "bottom"])
    );
    // No sibling at all (every child of every parent is the element): Deeper
    // and bottom; and the roots, vacuously, as they have no parent.
    let only_children = filtered(ITEMS, "Parents/all(p: p/Components/all(s: s/Name eq Name))");
    assert_eq!(only_children, items_except(&["Kappa", "k1", "k2", "Shared", "Lambda", "l1", "Deep", "loose"]));
}

/// Three and four levels of lambdas, down and up.
#[test]
fn lambdas_three_and_four_deep_follow_the_ragged_branch() {
    // bottom < Deeper < Deep < Lambda < Root Sum.
    assert_eq!(filtered(ITEMS, "Components/any(a: a/Components/any(b: b/Name eq 'bottom'))"), strs(&["Deep"]));
    assert_eq!(
        filtered(ITEMS, "Components/any(a: a/Components/any(b: b/Components/any(c: c/Name eq 'bottom')))"),
        strs(&["Lambda"])
    );
    assert_eq!(
        filtered(
            ITEMS,
            "Components/any(a: a/Components/any(b: b/Components/any(c: c/Components/any(d: d/Name eq 'bottom'))))"
        ),
        strs(&["Root Sum"])
    );
    // Up four: only bottom has Root Sum four parents above it (Deeper's
    // chain stops at Root Sum three up).
    assert_eq!(
        filtered(ITEMS, "Parents/any(a: a/Parents/any(b: b/Parents/any(c: c/Parents/any(d: d/Name eq 'Root Sum'))))"),
        strs(&["bottom"])
    );
    // Four down to anything: Root Sum > Lambda > Deep > Deeper > bottom.
    assert_eq!(
        filtered(ITEMS, "Components/any(a: a/Components/any(b: b/Components/any(c: c/Components/any())))"),
        strs(&["Root Sum"])
    );
    // Five down: nothing is that deep.
    assert_eq!(
        filtered(
            ITEMS,
            "Components/any(a: a/Components/any(b: b/Components/any(c: c/Components/any(d: d/Components/any()))))"
        ),
        Vec::<String>::new()
    );
}

/// `all` inside `any`, `any` inside `all`, and `all` over no components.
#[test]
fn all_inside_any_and_any_inside_all() {
    // Parents whose children are all leaves: Kappa, Offset Pair, Deeper (not
    // Root Sum, Lambda, Deep). Their children: k1, k2, Shared, l1, bottom.
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Components/all(c: c/Level eq 0))"),
        strs(&["k1", "k2", "Shared", "l1", "bottom"])
    );
    // Every child under Offset Pair: Offset Pair itself (k1, l1), and every
    // element without children, vacuously; Root Sum, Kappa (k2), Lambda
    // (Shared), Deep and Deeper fail.
    assert_eq!(
        filtered(ITEMS, "Components/all(c: c/Parents/any(p: p/Name eq 'Offset Pair'))"),
        items_except(&["Root Sum", "Kappa", "Lambda", "Deep", "Deeper"])
    );
    // With at least one child: Offset Pair alone.
    assert_eq!(
        filtered(ITEMS, "Components/any() and Components/all(c: c/Parents/any(p: p/Name eq 'Offset Pair'))"),
        strs(&["Offset Pair"])
    );
}

/// `not any` inside `all` is `all` of the negation inside `all`, and the
/// whole is the negation of `any` inside `any`.
#[test]
fn not_any_inside_all_equals_all_inside_all_and_not_any_inside_any() {
    // Children with a consolidated child: Lambda (under Root Sum) has Deep,
    // Deep (under Lambda) has Deeper. So Root Sum and Lambda fail; every
    // other element holds (leaves and Orphan Total vacuously).
    let expected = items_except(&["Root Sum", "Lambda"]);
    assert_eq!(filtered(ITEMS, "Components/all(c: not c/Components/any(g: g/Type eq 3))"), expected);
    assert_eq!(filtered(ITEMS, "Components/all(c: c/Components/all(g: g/Type ne 3))"), expected);
    assert_eq!(filtered(ITEMS, "not Components/any(c: c/Components/any(g: g/Type eq 3))"), expected);
    assert_eq!(filtered(ITEMS, "Components/any(c: c/Components/any(g: g/Type eq 3))"), strs(&["Root Sum", "Lambda"]));
    // `not` binds to the lambda only: `not ... and Level gt 0` keeps the
    // consolidations among them: Kappa, Deep, Deeper, Offset Pair, Orphan Total.
    assert_eq!(
        filtered(ITEMS, "not Components/any(c: c/Components/any(g: g/Type eq 3)) and Level gt 0"),
        strs(&["Kappa", "Deep", "Deeper", "Offset Pair", "Orphan Total"])
    );
}

/// `$count` of a variable's collection inside a body, with ordering, paging
/// and a count of the whole.
#[test]
fn a_count_inside_a_lambda_body_counts_the_variables_collection() {
    // Parents with more than two children: Root Sum, Kappa, Lambda (three
    // each; Offset Pair two). Their children: Kappa, Lambda, loose; k1, k2,
    // Shared; l1, Shared, Deep.
    let filter = "Parents/any(p: p/Components/$count gt 2)";
    assert_eq!(filtered(ITEMS, filter), strs(&["Kappa", "k1", "k2", "Shared", "Lambda", "l1", "Deep", "loose"]));
    // Ordinal descending (lower case after upper case): loose, l1, k2, k1,
    // Shared, Lambda, Kappa, Deep; the first three, of eight.
    let page = ok(&format!("{ITEMS}?$select=Name&$filter={}&$orderby=Name desc&$top=3&$count=true", q(filter)));
    assert_eq!(names(&page), strs(&["loose", "l1", "k2"]));
    assert_eq!(count(&page), Some(8));
    // A child with two parents and no children, under an element with fewer
    // than three children: Offset Pair (k1, l1); Kappa and Lambda have three.
    assert_eq!(
        filtered(
            ITEMS,
            "Components/any(c: c/Parents/$count eq 2 and c/Components/$count eq 0) and Components/$count lt 3"
        ),
        strs(&["Offset Pair"])
    );
}

/// `any()` (is there one) inside a body, in a filter and in a nested
/// `$expand`.
#[test]
fn an_empty_any_inside_a_body_asks_whether_the_inner_collection_has_items() {
    // A child that has children: Kappa under Root Sum, Deep under Lambda,
    // Deeper under Deep (Kappa's children and bottom have none).
    assert_eq!(filtered(ITEMS, "Components/any(c: c/Components/any())"), strs(&["Root Sum", "Lambda", "Deep"]));
    // A parent that is a root: Root Sum (Kappa, Lambda, loose) and Offset
    // Pair (k1, l1).
    assert_eq!(filtered(ITEMS, "Parents/any(p: not p/Parents/any())"), strs(&["Kappa", "k1", "Lambda", "l1", "loose"]));
    // Root Sum's children that have a child with children: Lambda only (Kappa
    // has leaves, loose nothing); Lambda's children with two parents: l1 and
    // Shared (Deep has one), in the order they were put under Lambda.
    let path = format!(
        "{ITEMS}('Root Sum')?$select=Name&$expand={}",
        q("Components($select=Name;$filter=Components/any(c: c/Components/any());\
           $expand=Components($select=Name;$filter=Parents/$count eq 2))")
    );
    let root = ok(&path);
    assert_eq!(names(&serde_json::json!({ "value": root["Components"] })), strs(&["Lambda"]));
    let grandchildren = &root["Components"][0]["Components"];
    assert_eq!(names(&serde_json::json!({ "value": grandchildren })), strs(&["l1", "Shared"]));
}

/// From cubes to dimensions to hierarchies to elements and their attributes.
#[test]
fn lambdas_reach_from_cubes_through_dimensions_and_hierarchies_to_elements() {
    // bottom's Score is 1,000,000: the cubes over QxItem (QxSales, QxPlan),
    // not QxCal (QxWhen and QxMeasure have no Score). Control cubes left out.
    let cubes = filtered(
        "Cubes",
        "not startswith(Name, '}') and \
         Dimensions/any(d: d/Hierarchies/any(h: h/Elements/any(e: e/Attributes/Score gt 100)))",
    );
    assert_eq!(sorted(cubes), strs(&["QxPlan", "QxSales"]));
    // Score above the largest (1,000,000): none.
    let none = filtered(
        "Cubes",
        "not startswith(Name, '}') and \
         Dimensions/any(d: d/Hierarchies/any(h: h/Elements/any(e: e/Attributes/Score gt 1000000)))",
    );
    assert_eq!(none, Vec::<String>::new());
    // A month of 28 days (M02 of QxWhen): QxSales and QxCal.
    let cubes = filtered(
        "Cubes",
        "not startswith(Name, '}') and \
         Dimensions/any(d: d/Hierarchies/any(h: h/Elements/any(e: e/Attributes/Days eq 28)))",
    );
    assert_eq!(sorted(cubes), strs(&["QxCal", "QxSales"]));
    // 'alt only' sits in hierarchy Alt Path of QxItem alone.
    assert_eq!(
        filtered("Dimensions", "Hierarchies/any(h: h/Elements/any(e: e/Name eq 'alt only'))"),
        strs(&["QxItem"])
    );
}

/// An element's edges (to its children) inside lambdas, and edges whose
/// parent and component are lambdas of one.
#[test]
fn edges_inside_lambdas_carry_the_weights() {
    // A child with a zero-weight edge below it: Deeper (Deeper > bottom 0),
    // whose parent is Deep.
    assert_eq!(filtered(ITEMS, "Components/any(c: c/Edges/any(e: e/Weight eq 0))"), strs(&["Deep"]));
    // A negative edge: Lambda > l1 and Offset Pair > l1.
    assert_eq!(filtered(ITEMS, "Edges/any(e: e/Weight lt 0)"), strs(&["Lambda", "Offset Pair"]));
    // A parent with a weight-2 edge to another child: Kappa > k2 (2); its
    // other children k1 and Shared.
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Edges/any(e: e/Weight eq 2 and e/ComponentName ne Name))"),
        strs(&["k1", "Shared"])
    );
    // A weight-1 edge to a consolidation: Root Sum (Kappa, Lambda), Lambda
    // (Deep), Deep (Deeper).
    assert_eq!(
        filtered(ITEMS, "Edges/any(e: e/Weight eq 1 and e/Component/any(c: c/Type eq 3))"),
        strs(&["Root Sum", "Lambda", "Deep"])
    );
    // The hierarchy's edges whose parent has Root Sum above it (Kappa,
    // Lambda) and whose component is a leaf: Kappa > k1, k2, Shared; Lambda >
    // l1, Shared.
    let edges = ok(&format!(
        "{ITEM_EDGES}?$filter={}",
        q("Parent/any(p: p/Parents/any(g: g/Name eq 'Root Sum')) and Component/any(c: c/Level eq 0)")
    ));
    let pairs: Vec<String> = edges["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| format!("{}>{}", e["ParentName"].as_str().unwrap(), e["ComponentName"].as_str().unwrap()))
        .collect();
    assert_eq!(sorted(pairs), strs(&["Kappa>Shared", "Kappa>k1", "Kappa>k2", "Lambda>Shared", "Lambda>l1"]));
}

/// A lambda over two navigation steps from a variable is refused; over one
/// step it works; refused only where it is evaluated.
#[test]
fn a_lambda_over_two_steps_from_a_variable_is_refused_where_it_is_evaluated() {
    let r = filter_status(ITEMS, "Parents/any(p: p/Parents/Components/any(c: c/Name eq 'k1'))");
    assert_eq!(r.status, 400, "{}", r.text);
    assert_eq!(r.code(), "278");
    assert_eq!(r.message(), "The request is not valid.");
    // One step: a parent with k1 among its children (Kappa, Offset Pair):
    // their children k1, k2, Shared, l1.
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Components/any(c: c/Name eq 'k1'))"),
        strs(&["k1", "k2", "Shared", "l1"])
    );
    // Only Orphan Total passes the first test, and it has no parents: the
    // bad body is never evaluated.
    assert_eq!(
        filtered(ITEMS, "Name eq 'Orphan Total' and Parents/any(p: p/Parents/Components/any(c: c/Name eq 'k1'))"),
        Vec::<String>::new()
    );
    // (Negated, Orphan Total is kept: the filter was answered, not dropped.)
    assert_eq!(
        filtered(ITEMS, "Name eq 'Orphan Total' and not Parents/any(p: p/Parents/Components/any(c: c/Name eq 'k1'))"),
        strs(&["Orphan Total"])
    );
    // ... but under k1 (two parents) it is.
    let r = filter_status(ITEMS, "Name eq 'k1' and Parents/any(p: p/Parents/Components/any(c: c/Name eq 'k1'))");
    assert_eq!(r.status, 400, "{}", r.text);
    assert_eq!(r.code(), "278");
    assert_eq!(r.message(), "The request is not valid.");
    // (The reference server refuses it too, with 501 "Bound functions are
    // not currently supported.": its parser takes the path for a function.)
}

/// `and`, `or` and `not` inside the innermost body, between bodies and
/// outside, with the innermost body reading the outermost variable.
#[test]
fn boolean_logic_at_every_level_of_nested_lambdas() {
    // A parent other than Kappa and Lambda (Root Sum, Offset Pair, Deep,
    // Deeper) with another child that is consolidated or has that parent
    // alone. Root Sum: Kappa and Lambda are consolidated, so Kappa (sibling
    // Lambda), Lambda (Kappa) and loose hold. Offset Pair: k1's sibling l1
    // and l1's sibling k1 are leaves with a second parent. Deep, Deeper:
    // one child each. Then `or` Orphan Total (no parents, no children).
    let filter = "Parents/any(p: not (p/Name eq 'Kappa' or p/Name eq 'Lambda') and \
                  p/Components/any(c: c/Name ne Name and (c/Type eq 3 or not c/Parents/any(q: q/Name ne p/Name)))) \
                  or Name eq 'Orphan Total' and not Components/any()";
    assert_eq!(filtered(ITEMS, filter), strs(&["Kappa", "Lambda", "loose", "Orphan Total"]));
    // Leaves without Root Sum two up and without the parent Deeper: not k1,
    // k2, Shared, l1 (grandparent Root Sum) nor bottom (parent Deeper):
    // loose and the thirteen roots from O'Brien on.
    let mut expected = strs(&["loose"]);
    expected.extend(item_names().into_iter().skip(13));
    assert_eq!(
        filtered(
            ITEMS,
            "Level eq 0 and not Parents/any(p: p/Parents/any(g: g/Name eq 'Root Sum') or p/Name eq 'Deeper')"
        ),
        expected
    );
}

/// Hierarchies of one dimension told apart by their elements' parents.
#[test]
fn nested_lambdas_tell_the_hierarchies_of_a_dimension_apart() {
    let hierarchies = "Dimensions('QxItem')/Hierarchies";
    // Alt Root is a parent in Alt Path alone.
    assert_eq!(filtered(hierarchies, "Elements/any(e: e/Parents/any(p: p/Name eq 'Alt Root'))"), strs(&["Alt Path"]));
    // Root Sum is a parent in QxItem alone.
    assert_eq!(filtered(hierarchies, "Elements/any(e: e/Parents/any(p: p/Name eq 'Root Sum'))"), strs(&["QxItem"]));
    // A parent of k1 other than Kappa: Offset Pair in QxItem, Alt Root in
    // Alt Path.
    assert_eq!(
        sorted(filtered(hierarchies, "Elements/any(e: e/Components/any(c: c/Name eq 'k1') and e/Name ne 'Kappa')")),
        strs(&["Alt Path", "QxItem"])
    );
    // In Alt Path, Shared is a root and Alt Root's children are k1, l1 and
    // alt only: those whose parent has no child named Shared.
    assert_eq!(
        filtered(ALT_ITEMS, "Parents/any(p: p/Components/all(c: c/Name ne 'Shared'))"),
        strs(&["k1", "l1", "alt only"])
    );
    assert_eq!(filtered(ALT_ITEMS, "not Parents/any()"), strs(&["Alt Root", "Shared"]));
}

/// Over empty collections at depth: `all` holds, `any` does not.
#[test]
fn nested_lambdas_over_empty_collections_are_vacuously_true_or_false() {
    // Orphan Total has no children: `all` of anything holds, `any` fails.
    assert_eq!(
        filtered(ITEMS, "Name eq 'Orphan Total' and Components/all(c: c/Components/any(g: g/Name eq 'nothing'))"),
        strs(&["Orphan Total"])
    );
    assert_eq!(
        filtered(ITEMS, "Name eq 'Orphan Total' and Components/any(c: c/Components/all(g: true))"),
        Vec::<String>::new()
    );
    assert_eq!(
        filtered(ITEMS, "Name eq 'Orphan Total' and not Components/any(c: c/Components/all(g: true))"),
        strs(&["Orphan Total"])
    );
    // A child without children (`all(false)` holds only over none): Root Sum
    // (loose), Kappa, Lambda (l1), Deeper (bottom), Offset Pair; not Deep
    // (Deeper has bottom).
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Components/all(g: false))"),
        strs(&["Root Sum", "Kappa", "Lambda", "Deeper", "Offset Pair"])
    );
    // The Void hierarchy has no elements: `all` holds for it alone.
    assert_eq!(
        filtered("Dimensions('QxItem')/Hierarchies", "Elements/all(e: e/Parents/any(p: p/Name eq 'nothing'))"),
        strs(&["Void"])
    );
    // A dimension with an empty hierarchy: QxItem (Void) and QxEmpty.
    assert_eq!(
        sorted(filtered(
            "Dimensions",
            "not startswith(Name, '}') and Hierarchies/any(h: h/Elements/all(e: e/Level gt 5))"
        )),
        strs(&["QxEmpty", "QxItem"])
    );
    // An element with a parent in every hierarchy: QxWhen (M01 under H1) and
    // QxMeasure (Revenue under Margin); not QxItem (Void) nor QxEmpty.
    assert_eq!(
        sorted(filtered(
            "Dimensions",
            "not startswith(Name, '}') and Hierarchies/all(h: h/Elements/any(e: e/Parents/any()))"
        )),
        strs(&["QxMeasure", "QxWhen"])
    );
}

/// Single-valued navigation (`Hierarchy`) as a lambda inside a lambda.
#[test]
fn a_single_valued_navigation_inside_a_lambda_is_a_collection_of_one() {
    // A parent named Offset Pair in hierarchy QxItem: k1, l1.
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Hierarchy/any(h: h/Name eq 'QxItem') and p/Name eq 'Offset Pair')"),
        strs(&["k1", "l1"])
    );
    // Its dimension through the hierarchy, two single-valued steps as two
    // lambdas: every element with a parent (the dimension is QxItem).
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Hierarchy/any(h: h/Dimension/any(d: d/Name eq 'QxItem')))"),
        strs(&["Kappa", "k1", "k2", "Shared", "Lambda", "l1", "Deep", "Deeper", "bottom", "loose"])
    );
    // `all` over a collection of one that fails: nobody.
    assert_eq!(filtered(ITEMS, "Hierarchy/all(h: h/Name eq 'Alt Path')"), Vec::<String>::new());
    // ... and one that holds: every element of Alt Path.
    assert_eq!(
        filtered(ALT_ITEMS, "Hierarchy/all(h: h/Name eq 'Alt Path')"),
        strs(&["Alt Root", "k1", "l1", "Shared", "alt only"])
    );
}

/// Element security hides parents and children inside lambdas too.
#[test]
fn hidden_elements_are_left_out_of_nested_lambdas() {
    // qx_ann reads Root Sum, Kappa, k1, k2, Shared, loose, O'Brien: Kappa's
    // children have Root Sum two up; l1 and Deep are hidden.
    assert_eq!(
        filtered_as("qx_ann", ITEMS, "Parents/any(p: p/Parents/any(g: g/Name eq 'Root Sum'))"),
        strs(&["k1", "k2", "Shared"])
    );
    // qx_bob also reads Lambda and l1: l1 joins (Deep is hidden).
    assert_eq!(
        filtered_as("qx_bob", ITEMS, "Parents/any(p: p/Parents/any(g: g/Name eq 'Root Sum'))"),
        strs(&["k1", "k2", "Shared", "l1"])
    );
    // Every child with one parent. For qx_ann k1 (Offset Pair hidden) and
    // Shared (Lambda hidden) have one, so all seven hold. For the
    // administrator Kappa (k1), Lambda (l1) and Offset Pair (k1) fail.
    let filter = "Components/all(c: c/Parents/$count eq 1)";
    assert_eq!(
        filtered_as("qx_ann", ITEMS, filter),
        strs(&["Root Sum", "Kappa", "k1", "k2", "Shared", "loose", "O'Brien"])
    );
    assert_eq!(filtered(ITEMS, filter), items_except(&["Kappa", "Lambda", "Offset Pair"]));
}

/// A lambda variable named like a property takes precedence over it (OData
/// 4.01, lambda operators), at every level.
#[test]
fn a_lambda_variable_named_like_a_property_is_the_variable() {
    // `Name/Level`: the child's level. A leaf child: Root Sum (loose),
    // Kappa (k1), Lambda (l1), Deeper (bottom), Offset Pair (k1); not Deep
    // (Deeper is consolidated).
    assert_eq!(
        filtered(ITEMS, "Components/any(Name: Name/Level eq 0)"),
        strs(&["Root Sum", "Kappa", "Lambda", "Deeper", "Offset Pair"])
    );
    // Nested: a parent (`Name`) with a child (`Level`) named k2: Kappa's
    // children.
    assert_eq!(
        filtered(ITEMS, "Parents/any(Name: Name/Components/any(Level: Level/Name eq 'k2'))"),
        strs(&["k1", "k2", "Shared"])
    );
}

/// Three levels, each lambda over the previous variable's own collection,
/// the innermost comparing a literal with a doubled apostrophe and reading
/// the middle variable.
#[test]
fn three_levels_over_each_variables_own_collection_with_a_quoted_literal() {
    // d is Shared (`Code` `it's shared`), a child of p (Kappa or Lambda);
    // c is another child of p (k1, k2, l1 or Deep: Shared itself fails
    // `d/Name ne c/Name`), and the element is a parent of c: Kappa (k1,
    // k2), Lambda (l1, Deep), Offset Pair (k1, l1).
    assert_eq!(
        filtered(
            ITEMS,
            "Components/any(c: c/Parents/any(p: p/Components/any(d: \
             d/Attributes/Code eq 'it''s shared' and d/Name ne c/Name)))"
        ),
        strs(&["Kappa", "Lambda", "Offset Pair"])
    );
    // Without the middle variable the innermost body keeps c = Shared too,
    // whose parents are Kappa and Lambda: no new element.
    assert_eq!(
        filtered(
            ITEMS,
            "Components/any(c: c/Parents/any(p: p/Components/any(d: d/Attributes/Code eq 'it''s shared')))"
        ),
        strs(&["Kappa", "Lambda", "Offset Pair"])
    );
    // A name holding an apostrophe that no element's code has: nothing.
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Parents/any(p: p/Components/any(d: d/Attributes/Code eq 'it''s')))"),
        Vec::<String>::new()
    );
}

/// The innermost of three bodies reads the outermost variable: a
/// grandparent with another consolidated child than the parent.
#[test]
fn the_innermost_of_three_bodies_compares_with_the_outermost_variable() {
    // Grandparents: Root Sum (over Kappa, Lambda), Lambda (over Deep), Deep
    // (over Deeper). Root Sum's consolidated children are Kappa and Lambda:
    // each is "another" for the other, so the children of Kappa and Lambda
    // qualify (k1, k2, Shared, l1, Deep). Lambda's only consolidated child
    // is Deep itself (so Deeper fails), Deep's is Deeper itself (bottom
    // fails).
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Parents/any(g: g/Components/any(c: c/Name ne p/Name and c/Level gt 0)))"),
        strs(&["k1", "k2", "Shared", "l1", "Deep"])
    );
    // `eq` instead: a grandparent whose consolidated child is the parent:
    // the children of Kappa and Lambda again, and Deeper and bottom.
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Parents/any(g: g/Components/any(c: c/Name eq p/Name and c/Level gt 0)))"),
        strs(&["k1", "k2", "Shared", "l1", "Deep", "Deeper", "bottom"])
    );
    // The element itself read at the third level (as `$it`, by a bare
    // property): an element that is a child as well as a grandchild of the
    // same grandparent. Root Sum's grandchildren (k1, k2, Shared, l1, Deep)
    // are not its children (Kappa, Lambda, loose), nor is Lambda's (Deeper)
    // nor Deep's (bottom): none.
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Parents/any(g: g/Components/any(c: c/Name eq Name)))"),
        Vec::<String>::new()
    );
}

/// `not any` and `all not` agree at the third level, for set and unset
/// attributes alike, and each is the complement of `any`.
#[test]
fn not_any_and_all_not_agree_three_levels_down() {
    let any = "Components/any(a: a/Components/any(b: b/Components/any(c: c/Attributes/Score gt 5)))";
    let not_any = format!("not {any}");
    let all_not = "Components/all(a: a/Components/all(b: b/Components/all(c: not (c/Attributes/Score gt 5))))";
    // Score above 5: l1 (10), bottom (1000000), O'Brien (7, no parents).
    // Three down to l1: none (l1 is two under Root Sum); to bottom: Lambda
    // (Lambda > Deep > Deeper > bottom).
    assert_eq!(filtered(ITEMS, any), strs(&["Lambda"]));
    assert_eq!(filtered(ITEMS, &not_any), items_except(&["Lambda"]));
    assert_eq!(filtered(ITEMS, all_not), items_except(&["Lambda"]));
    // An unset score: `not (null gt 5)` holds, so an unset leaf three down
    // never makes `all not` fail: the two are complements on every element.
    assert_eq!(filtered(ITEMS, &format!("{any} or {all_not}")), item_names());
    assert_eq!(filtered(ITEMS, &format!("{any} and {all_not}")), Vec::<String>::new());
}
