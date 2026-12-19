//! OData `$filter` arithmetic (`add`, `sub`, `mul`, `div`, `mod`), its
//! precedence and errors, number literals, and comparisons across types
//! (numbers, strings, booleans, `null` and enums) on the shared model of
//! `odata_common`. Every expectation is worked out by hand from the
//! fixture's tables (`Index`, `Level`, `Score`, `Days`, weights, cells).

mod odata_common;

use odata_common::*;
use serde_json::{json, Value};

/// A filter over `collection` that must be refused: 400, code 278; the
/// message.
#[track_caller]
fn refused(collection: &str, filter: &str) -> String {
    let r = filter_status(collection, filter);
    assert_eq!(r.status, 400, "{filter}: {}", r.text);
    assert_eq!(r.code(), "278", "{filter}: {}", r.text);
    r.message().to_string()
}

/// A refusal at evaluation (not at parsing).
const NOT_VALID: &str = "The request is not valid.";

/// Every item name but `leave_out`, in `Index` order.
fn items_but(leave_out: &[&str]) -> Vec<String> {
    item_names().into_iter().filter(|n| !leave_out.contains(&n.as_str())).collect()
}

/// The edges a filter keeps, as `parent>child`, in the answer's order.
#[track_caller]
fn edges_where(filter: &str, orderby: Option<&str>) -> Vec<String> {
    let order = orderby.map(|o| format!("&$orderby={}", q(o))).unwrap_or_default();
    let v = ok(&format!("{ITEM_EDGES}?$select=ParentName,ComponentName,Weight&$filter={}{order}", q(filter)));
    v["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| format!("{}>{}", e["ParentName"].as_str().unwrap(), e["ComponentName"].as_str().unwrap()))
        .collect()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

/// `mul` and `div` bind before `add` and `sub`, parentheses override that,
/// and a run of `sub`s is read from the left.
#[test]
fn multiplication_binds_before_addition_and_subtraction_reads_from_the_left() {
    // Index + 2*3 = 11 at Index 5 (Shared); (Index + 2)*3 = 15 at Index 3
    // (k1). Read the other way round each would pick the other element.
    assert_eq!(filtered(ITEMS, "Index add 2 mul 3 eq 11"), ["Shared"]);
    assert_eq!(filtered(ITEMS, "(Index add 2) mul 3 eq 15"), ["k1"]);
    assert_eq!(filtered(ITEMS, "Index add 2 mul 3 eq 11 or (Index add 2) mul 3 eq 15"), ["k1", "Shared"]);
    // (Index - 1) - 1 = 1 at Index 3 (k1); Index - (1 - 1) = 1 at Index 1.
    assert_eq!(filtered(ITEMS, "Index sub 1 sub 1 eq 1"), ["k1"]);
    assert_eq!(filtered(ITEMS, "Index sub (1 sub 1) eq 1"), ["Root Sum"]);
    // 2*Index - trunc(Index/2) = 15: Index 10 gives 20 - 5 (bottom); 9
    // gives 14 and 11 gives 17.
    assert_eq!(filtered(ITEMS, "Index mul 2 sub Index div 2 eq 15"), ["bottom"]);
    // not (Index + 2 > 6) keeps Index <= 4; with Index >= 3: k1, k2.
    assert_eq!(filtered(ITEMS, "not (Index add 1 mul 2 gt 6) and Index ge 3"), ["k1", "k2"]);
}

/// `div` of two integers (`Index`, an `Edm.Int32`) keeps the whole part,
/// towards zero; with a fraction on either side the quotient is exact.
#[test]
fn division_of_integers_truncates_towards_zero_and_keeps_fractions_otherwise() {
    // trunc(Index/2) = 1 for Index 2 and 3.
    assert_eq!(filtered(ITEMS, "Index div 2 eq 1"), ["Kappa", "k1"]);
    // trunc(Index/3) = 8 for Index 24, 25, 26.
    assert_eq!(filtered(ITEMS, "Index div 3 eq 8"), ["a+b", "note", "memo A"]);
    // (Index - 10)/4 is -1 towards zero for Index - 10 from -7 to -4 (Index 3
    // to 6); a floor would give -1 for -4 to -1 (Index 6 to 9).
    assert_eq!(filtered(ITEMS, "(Index sub 10) div 4 eq -1"), ["k1", "k2", "Shared", "Lambda"]);
    // Shared's Score 2.5 is not whole: 2.5/2 = 1.25 exactly.
    assert_eq!(filtered(ITEMS, "Attributes/Score ne null and Attributes/Score div 2 eq 1.25"), ["Shared"]);
    // 10/2 = 5 and 1000000/2 = 500000 whichever way a double is divided.
    assert_eq!(
        filtered(ITEMS, "Attributes/Score ne null and (Attributes/Score div 2 eq 5 or Attributes/Score div 2 eq 5e5)"),
        ["l1", "bottom"]
    );
}

/// A numeric attribute, an edge weight and a cell value are doubles
/// (`Edm.Double`): `div` of two of them is exact even where both are whole
/// (only two integers truncate). The reference server agrees (3 div 2 is
/// 1.5, -2 div 4 is -0.5, a cell's 5 div 4 is 1.25, a weight's 1 div 2 is
/// 0.5).
#[test]
#[ignore = "bug: div truncates any two whole numbers, also doubles (Score 3 div 2 gives 1, not 1.5)"]
fn division_of_whole_doubles_is_exact() {
    // 3/2 = 1.5 (k1); nothing divides to exactly 1.
    assert_eq!(filtered(ITEMS, "Attributes/Score ne null and Attributes/Score div 2 eq 1.5"), ["k1"]);
    assert_eq!(filtered(ITEMS, "Attributes/Score ne null and Attributes/Score div 2 eq 1"), Vec::<String>::new());
    // -2/4 = -0.5 (k2); 3/4, 1/4 are fractions, not 0.
    assert_eq!(filtered(ITEMS, "Attributes/Score ne null and Attributes/Score div 4 eq -0.5"), ["k2"]);
    assert_eq!(filtered(ITEMS, "Attributes/Score ne null and Attributes/Score div 4 eq 0"), Vec::<String>::new());
    // 31/2 = 15.5: M01, M03, M05.
    assert_eq!(filtered(WHEN, "Attributes/Days ne null and Attributes/Days div 2 eq 15.5"), ["M01", "M03", "M05"]);
    // A weight of 1 halves to 0.5: the eight edges of weight 1.
    assert_eq!(edges_where("Weight div 2 eq 0.5", None).len(), 8);
    // Cells of the grid of `cell_values_take_arithmetic_with_empty_cells_guarded`:
    // 5/4 = 1.25 (ordinal 3); only 4 (ordinal 5) divides to 1.
    let grid = mdx(GRID, "Cells($select=Ordinal;$filter=Value ne null and Value div 4 eq 1.25)");
    assert_eq!(field(&json!({ "value": grid["Cells"] }), "Ordinal"), [json!(3)]);
    let grid = mdx(GRID, "Cells($select=Ordinal;$filter=Value ne null and (Value lt 0 or Value div 4 eq 1))");
    assert_eq!(field(&json!({ "value": grid["Cells"] }), "Ordinal"), [json!(5), json!(6), json!(7)]);
}

/// `mod` keeps the sign of the dividend and works on fractions. (OData
/// defines `mod` on integral operands; the reference server cuts fractions
/// off first, so `2.5 mod 1` is 0 there. A remainder of the fractions
/// themselves is kept here as a superset.)
#[test]
fn modulo_keeps_the_sign_of_the_dividend_and_works_on_fractions() {
    // Even Index up to 8: 2, 4, 6, 8.
    assert_eq!(filtered(ITEMS, "Index mod 2 eq 0 and Index le 8"), ["Kappa", "k2", "Lambda", "Deep"]);
    // -2 mod 3 = -2 (k2 only; a floored modulo would give 1).
    assert_eq!(filtered(ITEMS, "Attributes/Score ne null and Attributes/Score mod 3 eq -2"), ["k2"]);
    // Remainder 1 by 3: l1 (10), bottom (1000000 = 3*333333 + 1),
    // O'Brien (7), Ünïcode-Ω (1). k1 0, Shared 2.5, Lambda -0.5, k2 -2.
    assert_eq!(
        filtered(ITEMS, "Attributes/Score ne null and Attributes/Score mod 3 eq 1"),
        ["l1", "bottom", "O'Brien", UNICODE]
    );
    // A fraction left over by 1: Shared (0.5) and Lambda (-0.5).
    assert_eq!(filtered(ITEMS, "Attributes/Score ne null and Attributes/Score mod 1 ne 0"), ["Shared", "Lambda"]);
    assert_eq!(filtered(ITEMS, "Attributes/Score ne null and Attributes/Score mod 1 eq -0.5"), ["Lambda"]);
}

/// Division or `mod` by zero is refused where it is evaluated; a false
/// `and` before it, a true `or` before it, or `$top` reached first, keep it
/// from being evaluated.
#[test]
fn division_by_zero_is_refused_only_where_it_is_evaluated() {
    assert_eq!(refused(ITEMS, "Index div 0 eq 1"), NOT_VALID);
    assert_eq!(refused(ITEMS, "Index mod 0 eq 1"), NOT_VALID);
    // Index - Index is 0 for every element.
    assert_eq!(refused(ITEMS, "Index div (Index sub Index) eq 1"), NOT_VALID);
    // No Index is 0: the division is never reached.
    assert_eq!(filtered(ITEMS, "Index eq 0 and Index div 0 eq 1"), Vec::<String>::new());
    // Every Index is above 0: the `or` stops before the division.
    assert_eq!(filtered(ITEMS, "Index gt 0 or Index mod 0 eq 1"), item_names());
    // k1 passes the first test, so its division is evaluated.
    assert_eq!(refused(ITEMS, "Index eq 3 and Index div 0 eq 1"), NOT_VALID);
    // Root Sum (Index 1) is kept by the first test; with $top=1 the filter
    // stops there. With $count every element is looked at, and Kappa
    // (Index 2) reaches the division.
    let filter = q("Index ne 2 or Index div 0 eq 0");
    assert_eq!(names(&ok(&format!("{ITEMS}?$select=Name&$top=1&$filter={filter}"))), ["Root Sum"]);
    let r = get_reply(&format!("{ITEMS}?$select=Name&$top=1&$count=true&$filter={filter}"));
    assert_eq!((r.status, r.code()), (400, "278"), "{}", r.text);
}

/// Arithmetic on an unset attribute (null) is refused unless an earlier
/// test in an `and` leaves the element out; the guard must come first.
#[test]
fn arithmetic_on_an_unset_attribute_needs_a_guard_in_front_of_it() {
    // Root Sum has no Score and comes first.
    assert_eq!(refused(ITEMS, "Attributes/Score mul 2 gt 5"), NOT_VALID);
    assert_eq!(refused(ITEMS, "Attributes/Score mul 2 gt 5 and Attributes/Score ne null"), NOT_VALID);
    // Score > 2.5: k1 3, l1 10, bottom 1000000, O'Brien 7 (Shared's 2.5
    // makes exactly 5, not more).
    assert_eq!(
        filtered(ITEMS, "Attributes/Score ne null and Attributes/Score mul 2 gt 5"),
        ["k1", "l1", "bottom", "O'Brien"]
    );
    assert_eq!(
        filtered(ITEMS, "Attributes/Score ne null and Attributes/Score mul 2 ge 5"),
        ["k1", "Shared", "l1", "bottom", "O'Brien"]
    );
    // Unset (guarded by the `or`) or doubled above 5: everything but the
    // set scores at or under 2.5: k2 -2, Shared 2.5, Lambda -0.5, Ünïcode-Ω 1.
    assert_eq!(
        filtered(ITEMS, "not (Attributes/Score eq null or Attributes/Score mul 2 gt 5)"),
        ["k2", "Shared", "Lambda", UNICODE]
    );
}

/// Number literals: exponent form, decimals, negative literals, on either
/// side of a comparison and as an operand.
#[test]
fn number_literals_in_exponent_decimal_and_negative_forms() {
    assert_eq!(filtered(ITEMS, "Attributes/Score eq 1e6"), ["bottom"]);
    assert_eq!(filtered(ITEMS, "1E6 eq Attributes/Score"), ["bottom"]);
    assert_eq!(filtered(ITEMS, "Attributes/Score eq 2.5"), ["Shared"]);
    assert_eq!(filtered(ITEMS, "Attributes/Score eq -2"), ["k2"]);
    assert_eq!(filtered(ITEMS, "-0.5 eq Attributes/Score"), ["Lambda"]);
    // Below -0.25: k2 -2, Lambda -0.5; at or above a million: bottom.
    assert_eq!(filtered(ITEMS, "Attributes/Score lt -0.25 or Attributes/Score ge 1e6"), ["k2", "Lambda", "bottom"]);
    // Index - (-2) = 5 at Index 3.
    assert_eq!(filtered(ITEMS, "Index sub -2 eq 5"), ["k1"]);
    // (Index * 0.5) div 1: whole at even Index (1 at Index 2, 2 at 4, ...),
    // a fraction left as it is at odd Index (0.5, 1.5, ...): 1 only at 2.
    assert_eq!(filtered(ITEMS, "Index mul 0.5 div 1 eq 1"), ["Kappa"]);
    assert_eq!(filtered(ITEMS, "Index mul 0.5 div 1 eq 1.5"), ["k1"]);
}

/// A literal with a signed exponent (`25e-1`, `1e+6`) is a number in OData
/// (`doubleValue = decimalValue [ "e" [ SIGN ] 1*DIGIT ]`); the server
/// takes `1e6` but stops a number at the sign of its exponent.
#[test]
#[ignore = "bug: the tokenizer stops a number at the sign of its exponent, so 25e-1 is refused as '25e'"]
fn a_number_literal_with_a_signed_exponent_is_read_whole() {
    // 25e-1 = 2.5 (Shared); 1e+6 = 1000000 (bottom); 5E-1 = 0.5 (no Score).
    assert_eq!(filtered(ITEMS, "Attributes/Score eq 25e-1"), ["Shared"]);
    assert_eq!(filtered(ITEMS, "Attributes/Score eq 1e+6"), ["bottom"]);
    assert_eq!(filtered(ITEMS, "Attributes/Score lt -5E-1 or Attributes/Score eq 1E+0"), ["k2", UNICODE]);
}

/// Operators missing an operand are syntax errors (before any element is
/// looked at).
#[test]
fn dangling_operators_are_syntax_errors() {
    for dangling in
        ["Index add eq 1", "Index mul", "mod 2 eq 0", "Index div div 2 eq 0", "Index sub eq 1 and Index eq 0"]
    {
        let m = refused(ITEMS, dangling);
        assert!(m.starts_with("Syntax error"), "{dangling}: {m}");
    }
}

/// `-` negates any numeric expression (OData `negateExpr`), not only a
/// number literal; the reference server agrees.
#[test]
#[ignore = "bug: '-' before a path or a parenthesis is refused; only negative number literals are read"]
fn minus_negates_a_path_or_a_parenthesised_expression() {
    // -Score > 0: k2 (-2) and Lambda (-0.5).
    assert_eq!(filtered(ITEMS, "Attributes/Score ne null and -Attributes/Score gt 0"), ["k2", "Lambda"]);
    // -Index * Index = -1 at Index 1.
    assert_eq!(filtered(ITEMS, "Index mul -Index eq -1"), ["Root Sum"]);
    // -(Index + 1) = -3 at Index 2.
    assert_eq!(filtered(ITEMS, "-(Index add 1) eq -3"), ["Kappa"]);
    // Every Index is above 0.
    assert_eq!(filtered(ITEMS, "-Index lt 0"), item_names());
    assert_eq!(filtered(ITEMS, "Index eq 0 and -Index lt 0"), Vec::<String>::new());
}

/// Values of different types never compare equal: `eq` and the ordering
/// operators are false, `ne` is true.
#[test]
fn comparisons_across_types_are_false_and_ne_is_true() {
    // A name that reads as a number is still text.
    assert_eq!(filtered(ITEMS, "Name eq 100"), Vec::<String>::new());
    assert_eq!(filtered(ITEMS, "Name eq '100'"), ["100"]);
    assert_eq!(filtered(ITEMS, "Name ne 100"), item_names());
    assert_eq!(filtered(ITEMS, "Name gt 0 or Name lt 0 or Name ge 0"), Vec::<String>::new());
    // A number against text: never equal, `ne` everywhere (unset ones too).
    assert_eq!(filtered(ITEMS, "Attributes/Score eq '3'"), Vec::<String>::new());
    assert_eq!(filtered(ITEMS, "Attributes/Score ne '3'"), item_names());
    assert_eq!(filtered(ITEMS, "Level eq '0' or Level ge '0'"), Vec::<String>::new());
    // The element named `null` is text, not null.
    assert_eq!(filtered(ITEMS, "Name eq null"), Vec::<String>::new());
    // Score set but Color unset: Lambda alone.
    assert_eq!(filtered(ITEMS, "Attributes/Color eq null and Attributes/Score ne null"), ["Lambda"]);
    // A number against a boolean. (The reference server reads a boolean as
    // 0 or 1 against a number on the right, `(Level eq 0) eq 0` keeping the
    // consolidations, yet finds `Index eq true` false at Index 1; that
    // one-sided reading is not copied.)
    assert_eq!(filtered(ITEMS, "Index eq true or (Level eq 0) eq 0"), Vec::<String>::new());
    assert_eq!(filtered(ITEMS, "Index eq 1 and Index eq true"), Vec::<String>::new());
}

/// An enum (`Type`) compares as its number: 1 numeric, 2 string, 3
/// consolidated; its name finds nothing; it takes arithmetic.
#[test]
fn an_enum_compares_as_its_number_and_takes_arithmetic() {
    let consolidated = ["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair", "Orphan Total"];
    assert_eq!(filtered(ITEMS, "Type eq 3"), consolidated);
    assert_eq!(filtered(ITEMS, "Type ne 1 and Type lt 3"), ["note", "memo A"]);
    assert_eq!(filtered(ITEMS, "Type eq 2"), ["note", "memo A"]);
    assert_eq!(
        filtered(ITEMS, "Type eq 'Numeric' or Type eq 'Consolidated' or Type eq 'String'"),
        Vec::<String>::new()
    );
    // 2T = T + 3 only for T = 3.
    assert_eq!(filtered(ITEMS, "Type mul 2 eq Type add 3"), consolidated);
    // Type - 1 = Level: numeric leaves (1 - 1 = 0) and Deep (3 - 1 = 2);
    // strings give 1 against Level 0, other consolidations 2 against 1, 3, 4.
    assert_eq!(
        filtered(ITEMS, "Type sub 1 eq Level"),
        items_but(&["Root Sum", "Kappa", "Lambda", "Deeper", "Offset Pair", "Orphan Total", "note", "memo A"])
    );
    // An attribute's type by name finds nothing either.
    assert_eq!(filtered(ATTRIBUTES, "Type eq 'Numeric' or Type eq 'String' or Type eq 'Alias'"), Vec::<String>::new());
}

/// The element attributes of `QxItem`, in the order they were made: Color,
/// Score, Code, Flag.
const ATTRIBUTES: &str = "Dimensions('QxItem')/Hierarchies('QxItem')/ElementAttributes";

/// An attribute's `Type` is the enum `AttributeType`, whose numbers on the
/// reference server (in its `$metadata` and in filters) are Numeric 0,
/// String 1, Alias 2.
#[test]
#[ignore = "bug: AttributeType numbers Numeric 1, String 2, Alias 3; the reference has 0, 1, 2"]
fn an_attribute_type_compares_as_the_reference_servers_number() {
    assert_eq!(filtered(ATTRIBUTES, "Type eq 0"), ["Score"]);
    assert_eq!(filtered(ATTRIBUTES, "Type eq 1"), ["Color", "Flag"]);
    assert_eq!(filtered(ATTRIBUTES, "Type eq 2"), ["Code"]);
    assert_eq!(filtered(ATTRIBUTES, "Type eq 3"), Vec::<String>::new());
    assert_eq!(filtered(ATTRIBUTES, "Type add 1 eq 1"), ["Score"]);
}

/// `null` against `null` is equal (so `ge` and `le` hold too); against
/// anything else only `ne` holds.
#[test]
fn null_equals_null_and_nothing_else() {
    let unset_score = [
        "Root Sum",
        "Kappa",
        "Deep",
        "Deeper",
        "loose",
        "Offset Pair",
        "Orphan Total",
        PADDED,
        STRASSE,
        "kI",
        "k_1",
        "100",
        "null",
        "x or y",
        "R&D",
        "a+b",
        "note",
        "memo A",
    ];
    assert_eq!(filtered(ITEMS, "Attributes/Score eq null"), unset_score);
    assert_eq!(filtered(ITEMS, "Attributes/Score ge null"), unset_score);
    assert_eq!(filtered(ITEMS, "Attributes/Score gt null or Attributes/Score lt null"), Vec::<String>::new());
    assert_eq!(filtered(ITEMS, "null eq null"), item_names());
    assert_eq!(filtered(ITEMS, "null ne null or not (null le null)"), Vec::<String>::new());
    // Score unset, Color set: Kappa alone.
    assert_eq!(filtered(ITEMS, "Attributes/Score eq null and Attributes/Color ne null"), ["Kappa"]);
    // Flag and Color equal only where both are unset (no set pair is
    // equal): all but the ones with either set.
    assert_eq!(
        filtered(ITEMS, "Attributes/Flag eq Attributes/Color"),
        items_but(&["Kappa", "k1", "k2", "Shared", "l1", "bottom", "O'Brien", UNICODE])
    );
}

/// Booleans compare with booleans (false before true), not with numbers,
/// and take no arithmetic.
#[test]
fn booleans_compare_with_booleans_only_and_take_no_arithmetic() {
    let consolidated = ["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair", "Orphan Total"];
    assert_eq!(filtered(ITEMS, "(Level eq 0) eq false"), consolidated);
    assert_eq!(filtered(ITEMS, "true gt false"), item_names());
    assert_eq!(filtered(ITEMS, "false ge true"), Vec::<String>::new());
    // Every consolidation has Level 1 or more, every other element Level 0.
    assert_eq!(filtered(ITEMS, "(Type eq 3) ne (Level gt 0)"), Vec::<String>::new());
    // Both true: note, memo A (Index 25, 26, strings); both false: Index 1
    // to 20 (none a string). Index 21 to 24 are numeric past 20.
    assert_eq!(filtered(ITEMS, "(Index gt 20) eq (Type eq 2)"), items_but(&["null", "x or y", "R&D", "a+b"]));
    assert_eq!(filtered(ITEMS, "(Level eq 0) ne 1"), item_names());
    assert_eq!(refused(ITEMS, "(Level eq 0) mul 2 eq 0"), NOT_VALID);
}

/// Edge weights take arithmetic: halves, negatives, zero.
#[test]
fn edge_weights_take_arithmetic() {
    assert_eq!(edges_where("Weight mul 2 eq 1", None), ["Kappa>Shared"]);
    assert_eq!(sorted(edges_where("Weight lt 0", None)), ["Lambda>l1", "Offset Pair>l1"]);
    assert_eq!(edges_where("Weight eq 0", None), ["Deeper>bottom"]);
    assert_eq!(sorted(edges_where("Weight add 1 eq 0", None)), ["Lambda>l1", "Offset Pair>l1"]);
    // Not 1 and not negative: 2, 0.5, 0.
    assert_eq!(
        sorted(edges_where("Weight ne 1 and not (Weight lt 0)", None)),
        ["Deeper>bottom", "Kappa>Shared", "Kappa>k2"]
    );
    // 2/2 = 1; 1/2, -1/2, 0.5/2 and 0/2 are not 1 however a double is
    // divided.
    assert_eq!(edges_where("Weight div 2 eq 1", None), ["Kappa>k2"]);
    // 1 mod 2 = 1: the eight edges of weight 1 (-1 mod 2 is -1).
    assert_eq!(
        sorted(edges_where("Weight mod 2 eq 1", None)),
        [
            "Deep>Deeper",
            "Kappa>k1",
            "Lambda>Deep",
            "Lambda>Shared",
            "Offset Pair>k1",
            "Root Sum>Kappa",
            "Root Sum>Lambda",
            "Root Sum>loose"
        ]
    );
    // Ordered by weight, then parent: -1 Lambda, -1 Offset Pair, 0, 0.5, 2.
    assert_eq!(
        edges_where("Weight ne 1", Some("Weight,ParentName")),
        ["Lambda>l1", "Offset Pair>l1", "Deeper>bottom", "Kappa>Shared", "Kappa>k2"]
    );
    // A weight times a name is refused once an edge of Kappa is reached.
    let r =
        get_reply(&format!("{ITEM_EDGES}?$filter={}", q("ParentName eq 'Kappa' and Weight mul ComponentName gt 0")));
    assert_eq!((r.status, r.code(), r.message()), (400, "278", NOT_VALID), "{}", r.text);
    // Never reached where no edge is Kappa's under that name.
    assert_eq!(edges_where("ParentName eq 'kappa' and Weight mul ComponentName gt 0", None), Vec::<String>::new());
}

/// The members of a hierarchy carry the weight under each parent: a shared
/// member is listed under each, with that parent's weight.
#[test]
fn members_carry_the_weight_under_each_parent() {
    let members = |filter: &str| -> (Vec<String>, Vec<Value>) {
        let v = ok(&format!("{ITEM_HIERARCHY}/Members?$select=Name,Weight&$filter={}", q(filter)));
        (names(&v), field(&v, "Weight"))
    };
    // In hierarchy order (each parent before its children, a member under
    // each parent): k2 (2 under Kappa), Shared (0.5 under Kappa), l1 (-1
    // under Lambda), l1 (-1 under Offset Pair). Shared under Lambda is 1.
    assert_eq!(
        members("Weight ne 1 and Weight ne 0"),
        (strs(&["k2", "Shared", "l1", "l1"]), vec![json!(2), json!(0.5), json!(-1), json!(-1)])
    );
    // `and` binds before `or`: a half anywhere, or Shared at weight 1.
    assert_eq!(
        members("Weight mul 2 eq 1 or Weight eq 1 and Name eq 'Shared'"),
        (strs(&["Shared", "Shared"]), vec![json!(0.5), json!(1)])
    );
    assert_eq!(members("Name eq 'l1' and Weight add 1 eq 0").0, ["l1", "l1"]);
    // bottom is the one member under a parent at weight 0 that is not a root.
    assert_eq!(members("Name eq 'bottom' and Weight mul 1000 eq 0").0, ["bottom"]);
}

/// Arithmetic inside lambdas mixes the variable's properties with the
/// outer element's.
#[test]
fn arithmetic_inside_lambdas_mixes_the_variable_and_the_element() {
    // A component right after the element: Root Sum (1) > Kappa (2), Kappa
    // (2) > k1 (3), Lambda (6) > l1 (7), Deep (8) > Deeper (9), Deeper (9)
    // > bottom (10). Offset Pair (12) has k1 (3) and l1 (7).
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Index sub Index eq 1)"),
        ["Root Sum", "Kappa", "Lambda", "Deep", "Deeper"]
    );
    // A parent three or more levels up: Kappa (4 - 1), Shared (Lambda 3 -
    // 0), l1 (Lambda 3 - 0), loose (Root Sum 4 - 0).
    assert_eq!(filtered(ITEMS, "Parents/any(p: p/Level sub Level ge 3)"), ["Kappa", "Shared", "l1", "loose"]);
    // A grandchild right after its parent: Root Sum (Kappa 2 > k1 3),
    // Lambda (Deep 8 > Deeper 9), Deep (Deeper 9 > bottom 10).
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Components/any(g: g/Index sub c/Index eq 1))"),
        ["Root Sum", "Lambda", "Deep"]
    );
    // Consolidations whose every component has a score doubling to 5 or
    // more: Deeper (bottom), Offset Pair (k1 3, l1 10), Orphan Total (no
    // components). Kappa has k2 -2, Lambda Deep unset, Root Sum Kappa unset.
    assert_eq!(
        filtered(
            ITEMS,
            "Type eq 3 and Components/all(c: c/Attributes/Score ne null and c/Attributes/Score mul 2 ge 5)"
        ),
        ["Deeper", "Offset Pair", "Orphan Total"]
    );
    // Unguarded, Root Sum's component Kappa has no Score.
    assert_eq!(refused(ITEMS, "Components/any(c: c/Attributes/Score mul 2 gt 5)"), NOT_VALID);
}

/// Arithmetic in the filter of an expanded collection, ordered by it.
#[test]
fn expanded_components_are_filtered_and_ordered_by_arithmetic() {
    let expand = q("Components($select=Name;\
         $filter=Attributes/Score ne null and Attributes/Score mul 2 ge 5;\
         $orderby=Attributes/Score desc)");
    let filter = q("Type eq 3 and Components/any()");
    let v = ok(&format!("{ITEMS}?$select=Name&$filter={filter}&$expand={expand}"));
    // Consolidations with components; of those, components scoring 2.5 or
    // more, highest first.
    assert_eq!(names(&v), ["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair"]);
    let kids: Vec<Vec<String>> =
        v["value"].as_array().unwrap().iter().map(|e| names(&json!({ "value": e["Components"] }))).collect();
    let none = Vec::<String>::new();
    assert_eq!(
        kids,
        [
            none.clone(),            // Root Sum: Kappa, Lambda (-0.5), loose
            strs(&["k1", "Shared"]), // Kappa: k1 3, Shared 2.5 (k2 -2)
            strs(&["l1", "Shared"]), // Lambda: l1 10, Shared 2.5 (Deep unset)
            none,                    // Deep: Deeper unset
            strs(&["bottom"]),       // Deeper: bottom 1000000
            strs(&["l1", "k1"]),     // Offset Pair: l1 10, k1 3
        ]
    );
}

/// `Days` doubled above 60 on the months; the consolidations and Opening
/// have no Days and must be guarded.
#[test]
fn days_arithmetic_on_the_months_needs_a_guard_for_the_others() {
    assert_eq!(refused(WHEN, "Attributes/Days add Attributes/Days gt 60"), NOT_VALID);
    // 31-day months: M01, M03, M05.
    assert_eq!(
        filtered(WHEN, "Attributes/Days ne null and Attributes/Days add Attributes/Days gt 60"),
        ["M01", "M03", "M05"]
    );
    // Halves with an even month whose months all have Days: H1 (M02 28),
    // H2 (M04 30, M06 30). FY's components (H1, H2) have no Days.
    assert_eq!(
        filtered(
            WHEN,
            "Components/any(m: m/Attributes/Days ne null and m/Attributes/Days mod 2 eq 0) \
             and Components/all(m: m/Attributes/Days ne null)"
        ),
        ["H1", "H2"]
    );
    // A grandchild of 28 days: FY (H1 > M02).
    assert_eq!(filtered(WHEN, "Components/any(h: h/Components/any(m: m/Attributes/Days sub 28 eq 0))"), ["FY"]);
    // Dates are text: from April on (ordinal), shorter than 31 days.
    assert_eq!(
        filtered(WHEN, "Attributes/Start ne null and Attributes/Start ge '2026-04' and Attributes/Days lt 31"),
        ["M04", "M06"]
    );
}

/// Cell values in a filtered `Cells` expansion: arithmetic on an empty
/// (null) cell is refused unless guarded.
#[test]
fn cell_values_take_arithmetic_with_empty_cells_guarded() {
    // Rows k1, k2, Shared, l1, bottom, loose; columns Revenue, Units; FY.
    // Ordinals: 0 k1 Rev 20, 1 k1 Units 10, 2 k2 Rev 15, 3 k2 Units 5,
    // 4 Shared Rev 40, 5 Shared Units 4, 6 l1 Rev -3, 7 l1 Units -3,
    // 8 bottom Rev 0 (7 * no price: empty), 9 bottom Units 7, 10 loose Rev
    // empty, 11 loose Units empty.
    let cells = |filter: &str| -> (Vec<Value>, Vec<Value>) {
        let grid = mdx(GRID, &format!("Cells($select=Ordinal,Value;$filter={filter})"));
        let c = json!({ "value": grid["Cells"] });
        (field(&c, "Ordinal"), field(&c, "Value"))
    };
    // Doubled above 30: k1 Revenue 20 and Shared Revenue 40 (k2's 15 makes
    // exactly 30).
    assert_eq!(cells("Value ne null and Value mul 2 gt 30"), (vec![json!(0), json!(4)], vec![json!(20), json!(40)]));
    assert_eq!(cells("Value eq null").0, [json!(8), json!(10), json!(11)]);
    // Odd: 15 (2), 5 (3), 7 (9); -3 mod 2 is -1.
    assert_eq!(cells("Value ne null and Value mod 2 eq 1").0, [json!(2), json!(3), json!(9)]);
    // Negative, or v/10 = 2 (20 alone, however a double is divided): -3 (6,
    // 7), 20 (0).
    assert_eq!(
        cells("Value ne null and (Value lt 0 or Value div 10 eq 2)"),
        (vec![json!(0), json!(6), json!(7)], vec![json!(20), json!(-3), json!(-3)])
    );
    // Sums and differences of a cell with itself: v + v - v = v, so v = 15
    // at ordinal 2 only.
    assert_eq!(cells("Value ne null and Value add Value sub Value eq 15").0, [json!(2)]);
    // Unguarded, the empty cell 8 is reached.
    let r = send_as(
        "Admin",
        "POST",
        &format!("ExecuteMDX?$expand={}", q("Cells($select=Value;$filter=Value mul 2 gt 30)")),
        Some(&json!({ "MDX": GRID })),
    );
    assert_eq!((r.status, r.code(), r.message()), (400, "278", NOT_VALID), "{}", r.text);
}

/// Rows k1, k2, Shared, l1, bottom, loose; columns Revenue, Units; at FY.
const GRID: &str = "SELECT {[QxMeasure].[QxMeasure].[Revenue],[QxMeasure].[QxMeasure].[Units]} ON 0, \
     {[QxItem].[QxItem].[k1],[QxItem].[QxItem].[k2],[QxItem].[QxItem].[Shared],\
     [QxItem].[QxItem].[l1],[QxItem].[QxItem].[bottom],[QxItem].[QxItem].[loose]} ON 1 \
     FROM [QxSales] WHERE ([QxWhen].[QxWhen].[FY])";
