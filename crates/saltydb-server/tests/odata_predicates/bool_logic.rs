//! Boolean logic in `$filter` over the shared OData fixture (`odata_common`):
//! precedence, parentheses, negation, short-circuit, and the traps of `null`
//! (an unset attribute) in comparisons, over elements, members, edges, users
//! and groups. Every expected answer is worked out by hand from the fixture's
//! tables (the comment above each assertion says which elements qualify).

use crate::odata_common::*;
use serde_json::{json, Value};

/// The members of `QxItem`'s default hierarchy (a collection path).
fn members_path() -> String {
    format!("{ITEM_HIERARCHY}/Members")
}

/// The names of the members a filter keeps, in the hierarchy's order.
#[track_caller]
fn members(filter: &str) -> Vec<String> {
    filtered(&members_path(), filter)
}

/// The edges a filter keeps, as `parent>component`, sorted.
#[track_caller]
fn edges(filter: &str) -> Vec<String> {
    let v = ok(&format!("{ITEM_EDGES}?$select=ParentName,ComponentName&$filter={}", q(filter)));
    let mut out: Vec<String> = v["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| format!("{}>{}", e["ParentName"].as_str().unwrap(), e["ComponentName"].as_str().unwrap()))
        .collect();
    out.sort();
    out
}

/// `v` sorted (for collections whose order is not part of the test).
fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

/// Every element but those named.
fn all_but(left_out: &[&str]) -> Vec<String> {
    item_names().into_iter().filter(|n| !left_out.contains(&n.as_str())).collect()
}

/// The consolidations, in `Index` order.
const CONSOLIDATED: [&str; 7] = ["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair", "Orphan Total"];

/// The numeric leaves (Type 1, all Level 0), in `Index` order.
fn numeric_leaves() -> Vec<String> {
    all_but(&["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair", "Orphan Total", "note", "memo A"])
}

/// A refused filter: 400, code 278, the message given.
#[track_caller]
fn refused(filter: &str, message: &str) {
    let r = filter_status(ITEMS, filter);
    assert_eq!(r.status, 400, "{filter}: {}", r.text);
    assert_eq!(r.code(), "278", "{filter}: {}", r.text);
    assert_eq!(r.message(), message, "{filter}");
}

/// `and` binds tighter than `or`: `A or B and C` is `A or (B and C)`, which
/// differs from `(A or B) and C`.
#[test]
fn and_binds_tighter_than_or_and_parentheses_change_the_set() {
    // Level 1: Kappa, Deeper, Offset Pair, Orphan Total (all consolidated);
    // Flag Y and Type 1: k1, Shared (Kappa is Y but consolidated).
    assert_eq!(
        filtered(ITEMS, "Level eq 1 or Attributes/Flag eq 'Y' and Type eq 1"),
        ["Kappa", "k1", "Shared", "Deeper", "Offset Pair", "Orphan Total"]
    );
    // (Level 1 or Flag Y) and Type 1: the level-1 ones are all consolidated,
    // so only the numeric Flag-Y leaves are left.
    assert_eq!(filtered(ITEMS, "(Level eq 1 or Attributes/Flag eq 'Y') and Type eq 1"), ["k1", "Shared"]);
    // Consolidated above level 1: Root Sum, Lambda, Deep; Score below 0: k2
    // (-2), Lambda (-0.5).
    assert_eq!(
        filtered(ITEMS, "Type eq 3 and Level gt 1 or Attributes/Score lt 0"),
        ["Root Sum", "k2", "Lambda", "Deep"]
    );
    // Grouped, k2 (not consolidated) drops out.
    assert_eq!(filtered(ITEMS, "Type eq 3 and (Level gt 1 or Attributes/Score lt 0)"), ["Root Sum", "Lambda", "Deep"]);
    // `or` is left to right but its operands are whole `and` chains:
    // Name k1, or (Index above 20 and String): note, memo A.
    assert_eq!(filtered(ITEMS, "Name eq 'k1' or Index gt 20 and Type eq 2"), ["k1", "note", "memo A"]);
    assert_eq!(filtered(ITEMS, "(Name eq 'k1' or Index gt 20) and Type eq 2"), ["note", "memo A"]);
}

/// `not` negates one operand, not the rest of the `and` chain; it stacks,
/// and an even number of them cancel out. (A comparison under `not` is
/// written in parentheses here: see [`not_binds_tighter_than_a_comparison`].)
#[test]
fn not_negates_one_operand_and_stacks() {
    // (not Level 0) and Type 3: every consolidation (none is at level 0).
    assert_eq!(filtered(ITEMS, "not (Level eq 0) and Type eq 3"), CONSOLIDATED);
    // A boolean operand needs no parentheses: consolidated without
    // components: Orphan Total.
    assert_eq!(filtered(ITEMS, "not Components/any() and Type eq 3"), ["Orphan Total"]);
    // No element is both level 0 and consolidated: the negation keeps all.
    assert_eq!(filtered(ITEMS, "not (Level eq 0 and Type eq 3)"), item_names());
    // Consolidated, not at level 1: Root Sum (4), Lambda (3), Deep (2).
    assert_eq!(filtered(ITEMS, "not (Level eq 1) and Type eq 3"), ["Root Sum", "Lambda", "Deep"]);
    // Everything but the level-1 consolidations.
    assert_eq!(
        filtered(ITEMS, "not (Level eq 1 and Type eq 3)"),
        all_but(&["Kappa", "Deeper", "Offset Pair", "Orphan Total"])
    );
    // Double: as written; triple: negated (Level 0: 17 numeric leaves and the
    // two strings, 19; not Level 0: the 7 consolidations). (`not not` without
    // parentheses between is refused by the reference server: a superset.)
    let level0 = filtered(ITEMS, "Level eq 0");
    assert_eq!(level0.len(), 19);
    assert_eq!(filtered(ITEMS, "not not (Level eq 0)"), level0);
    assert_eq!(filtered(ITEMS, "not (not (Level eq 0))"), level0);
    assert_eq!(filtered(ITEMS, "not not not (Level eq 0)"), CONSOLIDATED);
    assert_eq!(filtered(ITEMS, "not (not (not (Level eq 0)))"), CONSOLIDATED);
    // Four nots over a two-part `or`: as written. Type 2 or Flag N: k2,
    // bottom, note, memo A.
    assert_eq!(
        filtered(ITEMS, "not not not not (Type eq 2 or Attributes/Flag eq 'N')"),
        ["k2", "bottom", "note", "memo A"]
    );
    // `not` before the first operand only: (not Type 2) and Index above 23:
    // a+b (24); note and memo A are Type 2.
    assert_eq!(filtered(ITEMS, "not (Type eq 2) and Index gt 23"), ["a+b"]);
}

/// `not` binds tighter than a comparison (OData operator precedence: unary
/// operators above the relational and equality ones), so `not Level eq 1` is
/// `(not Level) eq 1`: `not` of a number or a string, which the spec refuses
/// and the reference server reads as a truth value (`not Level eq 1 and Type
/// eq 3`, `not Name eq 'k1'`, `not Type eq 1 and Index gt 10`: none found
/// there). Either a refusal or the reference's empty answer is right.
#[test]
fn not_binds_tighter_than_a_comparison() {
    for filter in ["not Level eq 1 and Type eq 3", "not Name eq 'k1'", "not Type eq 2 and Index gt 23"] {
        let r = filter_status(ITEMS, filter);
        assert!(r.status == 400 || r.status == 200, "{filter}: {}", r.text);
        if r.status == 400 {
            assert_eq!(r.code(), "278", "{filter}");
        } else {
            assert_eq!(names(&r.body), Vec::<String>::new(), "{filter}");
        }
    }
    // For a boolean operand both readings agree: Orphan Total either way.
    assert_eq!(filtered(ITEMS, "not Components/any() and Type eq 3"), ["Orphan Total"]);
}

/// De Morgan: `not (A or B)` is `not A and not B`, `not (A and B)` is
/// `not A or not B`, on every collection (`null`s included), and
/// `not all(...)` is `any(not ...)`.
#[test]
fn de_morgan_pairs_agree_on_every_collection() {
    let pairs: [(String, &str, &str); 5] = [
        (ITEMS.to_string(), "Attributes/Score gt 2", "Parents/any(p: p/Name eq 'Kappa')"),
        (members_path(), "Weight lt 0", "startswith(Name,'k')"),
        (ITEM_EDGES.to_string(), "Weight eq 1", "ParentName eq 'Kappa'"),
        ("Users".to_string(), "Name eq 'Admin'", "Groups/any(g: g/Name eq 'QxAuditors')"),
        ("Groups".to_string(), "startswith(Name,'Qx')", "Users/any()"),
    ];
    let rows = |collection: &str, filter: &str| -> Vec<String> {
        let v = ok(&format!("{collection}?$filter={}", q(filter)));
        v["value"].as_array().unwrap().iter().map(|e| e.to_string()).collect()
    };
    for (collection, a, b) in &pairs {
        let nor = rows(collection, &format!("not ({a} or {b})"));
        assert_eq!(nor, rows(collection, &format!("not ({a}) and not ({b})")), "{collection}: {a} / {b}");
        let nand = rows(collection, &format!("not ({a} and {b})"));
        assert_eq!(nand, rows(collection, &format!("not ({a}) or not ({b})")), "{collection}: {a} / {b}");
        // Together they cover the collection (A or B, and not both, can
        // overlap; the two negations cannot both miss an entity).
        assert!(nor.len() <= nand.len(), "{collection}");
    }
    // By hand on the elements: Score above 2: k1, Shared, l1, bottom,
    // O'Brien; under Kappa: k1, k2, Shared; the union is 6, so 20 are left.
    let nor = filtered(ITEMS, "not (Attributes/Score gt 2 or Parents/any(p: p/Name eq 'Kappa'))");
    assert_eq!(nor, all_but(&["k1", "k2", "Shared", "l1", "bottom", "O'Brien"]));
    // Members (29: the 26 and Shared, k1, l1 again under their second
    // parents): below weight 0, l1 twice; starting with a lower-case k: k1,
    // k2, k1 again, kI, k_1 (not Kappa). 29 - 7 = 22.
    assert_eq!(members("not (Weight lt 0 or startswith(Name,'k'))").len(), 22);
    // Edges: weight 1 (8 of them) or under Kappa (adds Kappa>k2,
    // Kappa>Shared): the three left are the -1 and 0 edges.
    assert_eq!(edges("not (Weight eq 1 or ParentName eq 'Kappa')"), ["Deeper>bottom", "Lambda>l1", "Offset Pair>l1"]);
    // Users: neither Admin nor in QxAuditors: of ours, qx_ann and qx_cy.
    let users = filtered("Users", "not (Name eq 'Admin' or Groups/any(g: g/Name eq 'QxAuditors'))");
    let ours: Vec<String> = sorted(users.into_iter().filter(|u| u.starts_with("qx_")).collect());
    assert_eq!(ours, ["qx_ann", "qx_cy"]);
    // not all(Kappa) over the parents is any(not Kappa); all() over no
    // parents holds, so the roots drop out of both. A parent other than
    // Kappa: Kappa (Root Sum), k1 (Offset Pair), Shared (Lambda), Lambda,
    // l1, Deep, Deeper, bottom, loose; k2 has Kappa alone.
    let expected = ["Kappa", "k1", "Shared", "Lambda", "l1", "Deep", "Deeper", "bottom", "loose"];
    assert_eq!(filtered(ITEMS, "not Parents/all(p: p/Name eq 'Kappa')"), expected);
    assert_eq!(filtered(ITEMS, "Parents/any(p: not (p/Name eq 'Kappa'))"), expected);
}

/// An unset number is `null`: `gt 0` and `not (le 0)` differ by exactly the
/// elements without a Score, and the excluded middle does not hold.
#[test]
fn an_unset_score_is_neither_above_nor_at_most_zero() {
    // Score set: k1 3, k2 -2, Shared 2.5, l1 10, bottom 1000000, O'Brien 7,
    // Lambda -0.5, Ünïcode 1. Above 0: six of them.
    let above = filtered(ITEMS, "Attributes/Score gt 0");
    assert_eq!(above, strs(&["k1", "Shared", "l1", "bottom", "O'Brien", UNICODE]));
    // not (le 0) also keeps the 18 unset ones (null le 0 is false): all but
    // the two negative scores.
    let not_at_most = filtered(ITEMS, "not (Attributes/Score le 0)");
    assert_eq!(not_at_most, all_but(&["k2", "Lambda"]));
    let unset: Vec<String> = not_at_most.iter().filter(|n| !above.contains(n)).cloned().collect();
    let expected_unset = strs(&[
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
    ]);
    assert_eq!(unset, expected_unset);
    assert_eq!(filtered(ITEMS, "Attributes/Score eq null"), expected_unset);
    // `gt 0 or le 0` keeps only the eight that have a Score.
    assert_eq!(
        filtered(ITEMS, "Attributes/Score gt 0 or Attributes/Score le 0"),
        strs(&["k1", "k2", "Shared", "Lambda", "l1", "bottom", "O'Brien", UNICODE])
    );
    // Neither: the unset ones again.
    assert_eq!(filtered(ITEMS, "not (Attributes/Score gt 0) and not (Attributes/Score le 0)"), expected_unset);
    // `ne` with a number keeps null: all but the one scored exactly 10 (l1).
    assert_eq!(filtered(ITEMS, "Attributes/Score ne 10"), all_but(&["l1"]));
}

/// Strings: `ne null` and `not (eq null)` agree; `ne 'Y'` keeps the unset
/// ones; an unset alias is the name, never null.
#[test]
fn unset_strings_are_null_and_unset_aliases_are_the_name() {
    // Color set: Kappa, k1, k2, Shared, l1, bottom, O'Brien, Ünïcode.
    let colored = strs(&["Kappa", "k1", "k2", "Shared", "l1", "bottom", "O'Brien", UNICODE]);
    assert_eq!(filtered(ITEMS, "Attributes/Color ne null"), colored);
    assert_eq!(filtered(ITEMS, "not (Attributes/Color eq null)"), colored);
    // Flag Y: Kappa, k1, Shared. `ne 'Y'` keeps the other 23, unset ones too.
    assert_eq!(filtered(ITEMS, "Attributes/Flag ne 'Y'"), all_but(&["Kappa", "k1", "Shared"]));
    assert_eq!(filtered(ITEMS, "not (Attributes/Flag eq 'Y')"), all_but(&["Kappa", "k1", "Shared"]));
    // Set and not Y: the N ones, k2 and bottom.
    assert_eq!(filtered(ITEMS, "Attributes/Flag ne 'Y' and Attributes/Flag ne null"), ["k2", "bottom"]);
    // Color but no Score: Kappa; Score but no Color: Lambda.
    assert_eq!(filtered(ITEMS, "Attributes/Color ne null and Attributes/Score eq null"), ["Kappa"]);
    assert_eq!(filtered(ITEMS, "Attributes/Color eq null and Attributes/Score ne null"), ["Lambda"]);
    // An unset alias reads as the name: nothing has a null Code.
    assert_eq!(filtered(ITEMS, "Attributes/Code eq null"), Vec::<String>::new());
    // Code is the name where unset; with a Color too: Kappa, bottom, Ünïcode.
    assert_eq!(
        filtered(ITEMS, "Attributes/Code eq Name and Attributes/Color ne null"),
        strs(&["Kappa", "bottom", UNICODE])
    );
    // Code set (not the name) and no Flag: l1 (L-ONE), O'Brien (OB),
    // Lambda (LAM); in Index order.
    assert_eq!(filtered(ITEMS, "Attributes/Code ne Name and Attributes/Flag eq null"), ["Lambda", "l1", "O'Brien"]);
}

/// String equality is exact inside an `or` chain: `red`, `Red` and `RED`
/// match, `red ` (with its trailing space) does not.
#[test]
fn case_sensitive_or_chains_miss_the_trailing_space() {
    // k1 red, k2 Red, l1 RED; bottom's is `red `.
    assert_eq!(
        filtered(ITEMS, "Attributes/Color eq 'red' or Attributes/Color eq 'Red' or Attributes/Color eq 'RED'"),
        ["k1", "k2", "l1"]
    );
    assert_eq!(filtered(ITEMS, "tolower(Attributes/Color) eq 'red'"), ["k1", "k2", "l1"]);
    // Trimmed, bottom joins; less the exact three: bottom alone.
    assert_eq!(
        filtered(
            ITEMS,
            "trim(Attributes/Color) eq 'red' and not (Attributes/Color eq 'red' or Attributes/Color eq 'Red' or Attributes/Color eq 'RED')"
        ),
        ["bottom"]
    );
    // Starting with `red` (lower case): k1 and bottom.
    assert_eq!(filtered(ITEMS, "startswith(Attributes/Color,'red')"), ["k1", "bottom"]);
    // `and` inside the chain: k1, or (Red and Flag Y): k2's Flag is N.
    assert_eq!(
        filtered(ITEMS, "Attributes/Color eq 'red' or Attributes/Color eq 'Red' and Attributes/Flag eq 'Y'"),
        ["k1"]
    );
    // A Red-ish colour that is not lower-case red: k2, l1.
    assert_eq!(filtered(ITEMS, "tolower(Attributes/Color) eq 'red' and Attributes/Color ne 'red'"), ["k2", "l1"]);
}

/// `and`/`or` stop early, so an error in the part not evaluated goes
/// unseen; where it is evaluated the request is refused. Without `$count` or
/// `$orderby`, the filter stops once `$top` are found. The error is
/// arithmetic on an unset Score (`null add 1`), which is refused where it is
/// worked out, here and on the reference server alike. (A property that is
/// not there is a different case: the reference refuses it before
/// evaluating; see odata_queries::errors_security.)
#[test]
fn short_circuit_hides_errors_only_where_it_stops_early() {
    let bad = "Attributes/Score add 1 gt 0";
    // `Name eq 'zz'` is false everywhere: the sum is never worked out.
    assert_eq!(filtered(ITEMS, &format!("Name eq 'zz' and {bad}")), Vec::<String>::new());
    assert_eq!(filtered(ITEMS, &format!("true or {bad}")), item_names());
    assert_eq!(filtered(ITEMS, &format!("Type eq 3 or Type ne 3 or {bad}")), item_names());
    // Guarded: Score set and above -1: all eight but k2 (-2).
    assert_eq!(
        filtered(ITEMS, &format!("Attributes/Score ne null and {bad}")),
        strs(&["k1", "Shared", "Lambda", "l1", "bottom", "O'Brien", UNICODE])
    );
    // The guard inside a lambda: the one parent with a Score is Lambda
    // (-0.5): its children l1, Shared, Deep.
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Attributes/Score ne null and p/Attributes/Score add 1 gt 0)"),
        ["Shared", "l1", "Deep"]
    );
    // The sum first: worked out on Root Sum (no Score).
    refused(&format!("{bad} and false"), "The request is not valid.");
    // Root Sum (Type 3, no Score) gets to the sum.
    refused(&format!("Type eq 3 and {bad}"), "The request is not valid.");
    // For a Type-2 element `Type ne 2` is false, so `or` works it out.
    refused(&format!("not (Type ne 2 or {bad})"), "The request is not valid.");
    // Inside a lambda: Kappa's parent Root Sum is not named Kappa and has
    // no Score.
    refused("Parents/any(p: p/Name eq 'Kappa' or p/Attributes/Score add 1 gt 0)", "The request is not valid.");
    // $top 2: Root Sum and Kappa (Index 1, 2) match before the sum.
    let top = format!("{ITEMS}?$select=Name&$top=2&$filter={}", q(&format!("Index lt 3 or {bad}")));
    assert_eq!(names(&ok(&top)), ["Root Sum", "Kappa"]);
    // Counting or ordering reads every element: k1 (Index 3) has a Score,
    // Deep (Index 8) has none.
    for extra in ["&$count=true", "&$orderby=Name"] {
        let r = get_reply(&format!("{top}{extra}"));
        assert_eq!(r.status, 400, "{extra}: {}", r.text);
        assert_eq!(r.code(), "278", "{extra}");
    }
}

/// Literal filters, keywords in any case, and names that look like
/// keywords, null or numbers.
#[test]
fn literals_keywords_and_names_that_look_like_them() {
    assert_eq!(filtered(ITEMS, "true"), item_names());
    assert_eq!(filtered(ITEMS, "false"), Vec::<String>::new());
    assert_eq!(filtered(ITEMS, "1 eq 1 and 'a' lt 'b'"), item_names());
    assert_eq!(filtered(ITEMS, "1 eq 2 or 'b' lt 'a'"), Vec::<String>::new());
    assert_eq!(filtered(ITEMS, "not false and not not true"), item_names());
    assert_eq!(filtered(ITEMS, "TRUE and NOT FALSE"), item_names());
    // Keywords in upper or mixed case are refused by the reference server
    // (a superset here). (not Level 0 and consolidated) or k1: the
    // consolidations and k1.
    assert_eq!(
        filtered(ITEMS, "NOT (Level EQ 0) AND Type Eq 3 Or Name eq 'k1'"),
        ["Root Sum", "Kappa", "k1", "Lambda", "Deep", "Deeper", "Offset Pair", "Orphan Total"]
    );
    // Level above 0 and no negative Score: the consolidations but Lambda.
    assert_eq!(
        filtered(ITEMS, "Level Ne 0 aNd NOT (Attributes/Score Lt 0)"),
        ["Root Sum", "Kappa", "Deep", "Deeper", "Offset Pair", "Orphan Total"]
    );
    // A keyword inside a string is text.
    assert_eq!(filtered(ITEMS, "Name eq 'x or y'"), ["x or y"]);
    assert_eq!(filtered(ITEMS, "contains(Name,' or ')"), ["x or y"]);
    assert_eq!(filtered(ITEMS, "contains(Name,' or ') and not (Name eq 'x or y')"), Vec::<String>::new());
    // The name `null` against the literal null: Name is never null.
    assert_eq!(filtered(ITEMS, "Name eq 'null'"), ["null"]);
    assert_eq!(filtered(ITEMS, "Name eq null"), Vec::<String>::new());
    assert_eq!(filtered(ITEMS, "Name ne null"), item_names());
    assert_eq!(filtered(ITEMS, "Name eq 'null' or Name eq null"), ["null"]);
    // The name `100` against the number 100: a string never equals a number.
    assert_eq!(filtered(ITEMS, "Name eq '100'"), ["100"]);
    assert_eq!(filtered(ITEMS, "Name eq 100"), Vec::<String>::new());
    assert_eq!(filtered(ITEMS, "Name eq '100' or Name eq 100 or Name eq 'x or y' and Name eq null"), ["100"]);
}

/// Comparisons yield booleans that compare with booleans.
#[test]
fn booleans_compare_with_booleans() {
    // Same truth: Level 0 and Type 1 (the 17 numeric leaves), or neither
    // (the 7 consolidations); only the strings (Level 0, Type 2) differ.
    assert_eq!(filtered(ITEMS, "(Level eq 0) eq (Type eq 1)"), all_but(&["note", "memo A"]));
    assert_eq!(filtered(ITEMS, "(Level eq 0) ne (Type eq 1)"), ["note", "memo A"]);
    // Level 0: the 17 numeric leaves and the 2 strings.
    let mut level0 = numeric_leaves();
    level0.push("note".into());
    level0.push("memo A".into());
    let level0: Vec<String> = item_names().into_iter().filter(|n| level0.contains(n)).collect();
    assert_eq!(filtered(ITEMS, "(Level gt 0) ne true"), level0);
    assert_eq!(filtered(ITEMS, "(Level eq 0) eq true"), level0);
    assert_eq!(filtered(ITEMS, "false eq (Level gt 0)"), level0);
    // A boolean is not a number: nothing equals 1. (The reference server
    // compares it as 0 or 1 here; a one-sided quirk not copied, see
    // arithmetic_types.)
    assert_eq!(filtered(ITEMS, "(Level eq 0) eq 1"), Vec::<String>::new());
    // Boolean comparisons of lambdas: has a parent, has no components.
    assert_eq!(
        filtered(ITEMS, "Parents/any() eq true and Components/any() eq false"),
        ["k1", "k2", "Shared", "l1", "bottom", "loose"]
    );
}

/// Equality comparisons chain left to right (the OData grammar allows an
/// equality expression as an operand, and `eq`/`ne` are left-associative):
/// `Level eq 0 eq true` is `(Level eq 0) eq true`, as the reference server
/// answers it.
#[test]
fn equality_comparisons_chain_left_to_right() {
    let level0: Vec<String> = item_names().into_iter().filter(|n| !CONSOLIDATED.contains(&n.as_str())).collect();
    assert_eq!(filtered(ITEMS, "Level eq 0 eq true"), level0);
    assert_eq!(filtered(ITEMS, "Type eq 3 ne false"), CONSOLIDATED);
    // (not level 1) and consolidated: Root Sum, Lambda, Deep.
    assert_eq!(filtered(ITEMS, "Level eq 1 eq false and Type eq 3"), ["Root Sum", "Lambda", "Deep"]);
}

/// Wide `or`/`and` chains over Index ranges, Level, Type and attributes.
#[test]
fn wide_chains_of_ranges_levels_types_and_attributes() {
    // Index 3-7 at level 0: k1, k2, Shared, l1 (Lambda, 6, is level 3);
    // a string before Index 26: note; Flag N and Score above 100: bottom;
    // Index 21-22 but not `null`: x or y.
    let wide = "Index ge 3 and Index le 7 and Level eq 0 or Type eq 2 and Index lt 26 \
                or Attributes/Flag eq 'N' and Attributes/Score gt 100 \
                or Index gt 20 and Index lt 23 and not (Name eq 'null')";
    assert_eq!(filtered(ITEMS, wide), ["k1", "k2", "Shared", "l1", "bottom", "x or y", "note"]);
    // Index 3-25 and (Index up to 7 at level 0, or a string): k1, k2,
    // Shared, l1, note.
    assert_eq!(
        filtered(ITEMS, "Index ge 3 and (Index le 7 and Level eq 0 or Type eq 2) and Index lt 26"),
        ["k1", "k2", "Shared", "l1", "note"]
    );
    // Even Index (mod) among 1-12, or a negative Score, but not a leaf
    // under Kappa: even 2 Kappa, 4 k2, 6 Lambda, 8 Deep, 10 bottom, 12
    // Offset Pair; negative: k2, Lambda; k2 is under Kappa, out.
    assert_eq!(
        filtered(
            ITEMS,
            "(Index mod 2 eq 0 and Index le 12 or Attributes/Score lt 0) and not Parents/any(p: p/Name eq 'Kappa')"
        ),
        ["Kappa", "Lambda", "Deep", "bottom", "Offset Pair"]
    );
    // Five ranges, each with its own exclusion: 1-2 not Kappa: Root Sum;
    // 8-9 at level 2: Deep; 14-16 with a Color: O'Brien, Ünïcode; 18-19
    // starting with k: kI, k_1; 25-26 not memo A: note.
    assert_eq!(
        filtered(
            ITEMS,
            "Index le 2 and Name ne 'Kappa' or Index ge 8 and Index le 9 and Level eq 2 \
             or Index ge 14 and Index le 16 and Attributes/Color ne null \
             or Index ge 18 and Index le 19 and startswith(Name,'k') \
             or Index ge 25 and not (Name eq 'memo A')"
        ),
        strs(&["Root Sum", "Deep", "O'Brien", UNICODE, "kI", "k_1", "note"])
    );
}

/// Parentheses nested deep (but within the limit) give the flat form's
/// answer.
#[test]
fn deeply_nested_parentheses_match_the_flat_form() {
    let picked = ["memo A", "x or y", "R&D", "a+b", "null", "100", "O''Brien", "Deeper", "k_1", "kI", STRASSE, PADDED];
    let atoms: Vec<String> = picked.iter().map(|n| format!("Name eq '{n}'")).collect();
    let flat = atoms.join(" or ");
    // Right-nested: (a or (b or (c or ...))): 22 levels of parentheses.
    let mut nested = atoms.last().unwrap().clone();
    for a in atoms.iter().rev().skip(1) {
        nested = format!("({a} or ({nested}))");
    }
    // In Index order: Deeper 9, O'Brien 14, padded 15, Straße 17, kI 18,
    // k_1 19, 100 20, null 21, x or y 22, R&D 23, a+b 24, memo A 26.
    let expected =
        strs(&["Deeper", "O'Brien", PADDED, STRASSE, "kI", "k_1", "100", "null", "x or y", "R&D", "a+b", "memo A"]);
    assert_eq!(filtered(ITEMS, &flat), expected);
    assert_eq!(filtered(ITEMS, &nested), expected);
    // Thirty pairs of parentheses round one `or`: Level 2 and above (Root
    // Sum, Lambda, Deep) or loose.
    let wrapped = format!("{}Level ge 2 or Name eq 'loose'{}", "(".repeat(30), ")".repeat(30));
    assert_eq!(filtered(ITEMS, &wrapped), ["Root Sum", "Lambda", "Deep", "loose"]);
    // Alternating `not` and parentheses, twenty deep (an even number of
    // nots): as written. Consolidated and level 1: Kappa, Deeper, Offset
    // Pair, Orphan Total.
    let mut alternating = "Type eq 3 and Level eq 1".to_string();
    for _ in 0..20 {
        alternating = format!("not ({alternating})");
    }
    assert_eq!(filtered(ITEMS, &alternating), ["Kappa", "Deeper", "Offset Pair", "Orphan Total"]);
}

/// Precedence holds across lambdas, also for a user who sees part of the
/// hierarchy.
#[test]
fn precedence_across_lambdas() {
    // (has a parent and no components) or consolidated: the leaves with a
    // parent (k1, k2, Shared, l1, bottom, loose) and every consolidation:
    // Index 1-13.
    let first13: Vec<String> = item_names().into_iter().take(13).collect();
    assert_eq!(filtered(ITEMS, "Parents/any() and not Components/any() or Type eq 3"), first13);
    // has a parent and (no components or consolidated): every element with
    // a parent qualifies; the roots Root Sum, Offset Pair, Orphan Total drop.
    assert_eq!(
        filtered(ITEMS, "Parents/any() and (not Components/any() or Type eq 3)"),
        ["Kappa", "k1", "k2", "Shared", "Lambda", "l1", "Deep", "Deeper", "bottom", "loose"]
    );
    // has a parent and not (components or consolidated): the six leaves.
    assert_eq!(
        filtered(ITEMS, "Parents/any() and not (Components/any() or Type eq 3)"),
        ["k1", "k2", "Shared", "l1", "bottom", "loose"]
    );
    // A component with a Score above 5 (l1 10, bottom 1000000) or a parent
    // named Offset Pair, and not Lambda itself: Deeper (bottom), Offset Pair
    // (l1); Lambda has l1 but is left out.
    assert_eq!(
        filtered(
            ITEMS,
            "Components/any(c: c/Attributes/Score gt 5) and Name ne 'Lambda' or Parents/any(p: p/Name eq 'Offset Pair') and Name eq 'zz'"
        ),
        ["Deeper", "Offset Pair"]
    );
    // Nested lambdas: a component all of whose parents are consolidations
    // at level 1 (Kappa, Deeper, Offset Pair): k1 (Kappa, Offset Pair), k2
    // (Kappa), bottom (Deeper); Shared has Lambda (3), l1 has Lambda.
    // Their parents: Kappa (k1, k2), Deeper (bottom), Offset Pair (k1).
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Parents/all(p: p/Level eq 1 and p/Type eq 3))"),
        ["Kappa", "Deeper", "Offset Pair"]
    );
    // qx_bob sees Root Sum, Kappa, k1, k2, Shared, Lambda, l1, loose,
    // O'Brien. Under Lambda: Shared, l1; with no parent and consolidated:
    // Root Sum.
    assert_eq!(
        filtered_as("qx_bob", ITEMS, "Parents/any(p: p/Name eq 'Lambda') or not Parents/any() and Type eq 3"),
        ["Root Sum", "Shared", "l1"]
    );
    // Grouped: (under Lambda or no parent) and consolidated: Root Sum.
    assert_eq!(
        filtered_as("qx_bob", ITEMS, "(Parents/any(p: p/Name eq 'Lambda') or not Parents/any()) and Type eq 3"),
        ["Root Sum"]
    );
}

/// Over the members, Shared (and k1, l1) appear under each parent, and the
/// filter sees every occurrence with its own weight.
#[test]
fn members_logic_sees_each_occurrence() {
    // Members in order: Root Sum, Kappa, k1 (1), k2 (2), Shared (0.5),
    // Lambda, l1 (-1), Shared (1, under Lambda), Deep, Deeper, bottom (0),
    // loose, Offset Pair, k1 (1), l1 (-1), Orphan Total, then the other roots.
    assert_eq!(members("Name eq 'Shared'"), ["Shared", "Shared"]);
    let weights = ok(&format!("{}?$select=Name,Weight&$filter={}", members_path(), q("Name eq 'Shared'")));
    let weights: Vec<f64> = field(&weights, "Weight").iter().map(|w| w.as_f64().unwrap()).collect();
    assert_eq!(weights, [0.5, 1.0]);
    // A unique name below a root holds the path (parent^member): each
    // occurrence is named through its own parent.
    assert_eq!(members("Name eq 'Shared' and Weight eq 1 and contains(UniqueName,'Lambda^Shared')"), ["Shared"]);
    assert_eq!(members("Name eq 'Shared' and not contains(UniqueName,'Lambda^Shared')"), ["Shared"]);
    assert_eq!(
        members("contains(UniqueName,'Kappa^Shared') or contains(UniqueName,'Lambda^Shared')"),
        ["Shared", "Shared"]
    );
    // A member that occurs once is named alone: k2 has no path, Kappa's k1
    // has one.
    assert_eq!(members("(Name eq 'k2' or Name eq 'k1') and not contains(UniqueName,'^')"), ["k2"]);
    assert_eq!(members("Name eq 'k1' and contains(UniqueName,'Kappa^k1')"), ["k1"]);
    // Grouped: Shared 0.5, l1 -1, l1 -1.
    assert_eq!(members("(Name eq 'Shared' or Name eq 'k1' or Name eq 'l1') and Weight lt 1"), ["Shared", "l1", "l1"]);
    // Ungrouped: every Shared and k1, and the l1 below weight 1 (both).
    assert_eq!(
        members("Name eq 'Shared' or Name eq 'k1' or Name eq 'l1' and Weight lt 1"),
        ["k1", "Shared", "l1", "Shared", "k1", "l1"]
    );
    // Weight 0 but not bottom: the roots (no parent: weight 0), in order.
    assert_eq!(
        members("Weight eq 0 and not (Name eq 'bottom')"),
        strs(&[
            "Root Sum",
            "Offset Pair",
            "Orphan Total",
            "O'Brien",
            PADDED,
            UNICODE,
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
        ])
    );
    // A weight other than 1 and not a root: k2 (2), Shared (0.5), l1 (-1),
    // bottom (0), l1 (-1) under Offset Pair.
    assert_eq!(
        members("Weight ne 1 and not (Weight eq 0 and Name ne 'bottom')"),
        ["k2", "Shared", "l1", "bottom", "l1"]
    );
}

/// Over the edges: Weight and ParentName logic, grouped and not.
#[test]
fn edge_logic_over_weights_and_parents() {
    // Below weight 1 but not under Deeper: Kappa>Shared (0.5), Lambda>l1
    // and Offset Pair>l1 (-1); or the edge to loose.
    assert_eq!(
        edges("Weight lt 1 and not (ParentName eq 'Deeper') or ComponentName eq 'loose'"),
        ["Kappa>Shared", "Lambda>l1", "Offset Pair>l1", "Root Sum>loose"]
    );
    assert_eq!(
        edges("Weight lt 1 and not (ParentName eq 'Deeper' or ComponentName eq 'loose')"),
        ["Kappa>Shared", "Lambda>l1", "Offset Pair>l1"]
    );
    // Negative, or weight 0 to something other than bottom (none).
    assert_eq!(
        edges("not (Weight ge 0) or Weight eq 0 and ComponentName ne 'bottom'"),
        ["Lambda>l1", "Offset Pair>l1"]
    );
    // Strictly between 0 and 1, or above 1, under a parent starting with K:
    // Kappa>Shared (0.5), Kappa>k2 (2).
    assert_eq!(
        edges("(Weight gt 0 and Weight lt 1 or Weight gt 1) and startswith(ParentName,'K')"),
        ["Kappa>Shared", "Kappa>k2"]
    );
    // Weight 1 and the component is not a leaf named with a lower-case k
    // or l, nor under Root Sum: Lambda>Shared, Lambda>Deep, Deep>Deeper.
    assert_eq!(
        edges("Weight eq 1 and not (startswith(ComponentName,'k') or startswith(ComponentName,'l')) and ParentName ne 'Root Sum'"),
        ["Deep>Deeper", "Lambda>Deep", "Lambda>Shared"]
    );
}

/// Users and groups: names, membership lambdas and precedence.
#[test]
fn users_and_groups_logic() {
    assert_eq!(
        sorted(filtered("Users", "Name ne 'Admin' and (startswith(Name,'qx_') or Name eq 'x')")),
        ["qx_ann", "qx_bob", "qx_cy"]
    );
    // (qx_ and in QxReaders) or Admin: qx_ann, qx_bob, Admin.
    assert_eq!(
        sorted(filtered("Users", "startswith(Name,'qx_') and Groups/any(g: g/Name eq 'QxReaders') or Name eq 'Admin'")),
        ["Admin", "qx_ann", "qx_bob"]
    );
    // qx_ and (in QxReaders or Admin): the Admin branch needs qx_ too.
    assert_eq!(
        sorted(filtered(
            "Users",
            "startswith(Name,'qx_') and (Groups/any(g: g/Name eq 'QxReaders') or Name eq 'Admin')"
        )),
        ["qx_ann", "qx_bob"]
    );
    // qx_ in no group: qx_cy.
    assert_eq!(filtered("Users", "startswith(Name,'qx_') and not Groups/any()"), ["qx_cy"]);
    // In QxReaders but not QxAuditors: qx_ann.
    assert_eq!(
        filtered("Users", "Groups/any(g: g/Name eq 'QxReaders') and not Groups/any(g: g/Name eq 'QxAuditors')"),
        ["qx_ann"]
    );
    // Groups: a Qx group without qx_ann: QxAuditors.
    assert_eq!(filtered("Groups", "startswith(Name,'Qx') and not Users/any(u: u/Name eq 'qx_ann')"), ["QxAuditors"]);
    // (has qx_bob and not qx_ann) or QxReaders: QxAuditors, QxReaders.
    assert_eq!(
        sorted(filtered(
            "Groups",
            "Users/any(u: u/Name eq 'qx_bob') and not Users/any(u: u/Name eq 'qx_ann') or Name eq 'QxReaders'"
        )),
        ["QxAuditors", "QxReaders"]
    );
    // Every member of the group starts with qx_ and the group is a Qx one:
    // both (their members are qx_ann, qx_bob).
    assert_eq!(
        sorted(filtered("Groups", "Users/all(u: startswith(u/Name,'qx_')) and startswith(Name,'Qx')")),
        ["QxAuditors", "QxReaders"]
    );
}

/// `$filter` given twice: OData forbids giving a system query option more
/// than once, and the reference server uses the first (a refused first one
/// refuses the request, a refused last one is passed over). Either the
/// first's answer or a refusal is right.
#[test]
fn the_first_of_two_filters_counts_or_the_request_is_refused() {
    let twice =
        |first: &str, last: &str| get_reply(&format!("{ITEMS}?$select=Name&$filter={}&$filter={}", q(first), q(last)));
    // The first: k1 alone; or refused.
    let r = twice("Name eq 'k1'", "Level eq 0 and not (Type eq 2)");
    assert!(r.status == 400 || names(&r.body) == ["k1"], "{}", r.text);
    // The first: Type 2 or a+b; or refused.
    let r = twice("Type eq 2 or Name eq 'a+b'", "true");
    assert!(r.status == 400 || names(&r.body) == ["a+b", "note", "memo A"], "{}", r.text);
    // A first filter that is refused refuses the request.
    let r = twice("Attributes/Score add 1 gt 0 and false", "Type eq 2");
    assert_eq!(r.status, 400, "{}", r.text);
    assert_eq!(r.code(), "278");
    // One that is refused after the first is passed over, as on the reference
    // server.
    let r = twice("Type eq 2", "Attributes/Score add 1 gt 0 and false");
    assert_eq!(r.status, 200, "{}", r.text);
    assert_eq!(names(&r.body), ["note", "memo A"]);
}

/// Boolean logic inside a nested `$expand`, at each level.
#[test]
fn boolean_logic_inside_nested_expansions() {
    let expand = "Components($select=Name;$filter=Type eq 1 or Components/any() and not (Name eq 'Deep');\
                  $expand=Components($select=Name;$filter=not (Type eq 3) and Attributes/Score ne null or Name eq 'bottom'))";
    let v = ok(&format!("{ITEMS}?$select=Name&$filter={}&$expand={}", q("Type eq 3 and not (Level eq 1)"), q(expand)));
    // Outer: consolidated, not at level 1: Root Sum, Lambda, Deep.
    // First level: numeric, or with components and not Deep.
    //   Root Sum: Kappa, Lambda (have components), loose (numeric).
    //   Lambda: l1, Shared (numeric); Deep has components but is Deep.
    //   Deep: Deeper (has bottom).
    // Second level: not consolidated with a Score, or bottom.
    //   Kappa: k1, k2, Shared; Lambda: l1, Shared (Deep is consolidated);
    //   loose, l1, Shared: none; Deeper: bottom.
    let shape: Vec<Value> = v["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let inner: Vec<Value> = e["Components"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| {
                    assert!(c["Components"].is_array(), "{c}");
                    json!([c["Name"], names(&json!({ "value": c["Components"] }))])
                })
                .collect();
            json!([e["Name"], inner])
        })
        .collect();
    assert_eq!(
        shape,
        [
            json!(["Root Sum", [["Kappa", ["k1", "k2", "Shared"]], ["Lambda", ["l1", "Shared"]], ["loose", []]]]),
            json!(["Lambda", [["l1", []], ["Shared", []]]]),
            json!(["Deep", [["Deeper", ["bottom"]]]]),
        ]
    );
}

/// `null` on both sides of a comparison, directly and through booleans and
/// functions: two unset attributes are equal, two null tests compare as
/// booleans.
#[test]
fn null_on_both_sides_compares_equal_and_null_tests_compare_as_booleans() {
    // Color unset exactly where Score is unset, except Kappa (Color set,
    // Score unset) and Lambda (Color unset, Score set).
    assert_eq!(
        filtered(ITEMS, "(Attributes/Color eq null) eq (Attributes/Score eq null)"),
        all_but(&["Kappa", "Lambda"])
    );
    assert_eq!(filtered(ITEMS, "(Attributes/Color eq null) ne (Attributes/Score eq null)"), ["Kappa", "Lambda"]);
    // concat of an unset side is null: null where Color or Flag is unset,
    // so all but the five with both (Kappa, k1, k2, Shared, bottom).
    assert_eq!(
        filtered(ITEMS, "concat(Attributes/Color,Attributes/Flag) eq null"),
        all_but(&["Kappa", "k1", "k2", "Shared", "bottom"])
    );
    // A null against a null from another attribute: Score and Color both
    // unset (the 18 unset scores but Kappa) or equal (never: a number and a
    // text).
    assert_eq!(
        filtered(ITEMS, "Attributes/Score eq Attributes/Color"),
        all_but(&["Kappa", "k1", "k2", "Shared", "Lambda", "l1", "bottom", "O'Brien", UNICODE])
    );
    // Inside a lambda, a component's Flag against the element's: an element
    // without a Flag with a component without one (Root Sum: Lambda, loose;
    // Lambda: l1; Deep: Deeper; Offset Pair: l1), or with the Flag of a
    // component (Kappa Y: k1 Y). Deeper (unset) has only bottom (N).
    assert_eq!(
        filtered(ITEMS, "Components/any(c: c/Attributes/Flag eq Attributes/Flag)"),
        ["Root Sum", "Kappa", "Lambda", "Deep", "Offset Pair"]
    );
}
