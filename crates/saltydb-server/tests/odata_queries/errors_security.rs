//! OData requests the server refuses (status, code and message), filters
//! whose faults are never reached, and element security as filters,
//! lambdas, counts, expansions and edges see it (on the shared model of
//! `odata_common`).

use crate::odata_common::*;
use std::collections::BTreeSet;

/// `GET` as `user`, the whole answer.
fn as_user(user: &str, path: &str) -> Reply {
    send_as(user, "GET", path, None)
}

/// Asserts a refusal: status, code `278` and the message.
#[track_caller]
fn assert_refused(r: &Reply, status: u16, message: &str) {
    assert_eq!(r.status, status, "{}", r.text);
    assert_eq!(r.code(), "278", "{}", r.text);
    assert_eq!(r.message(), message, "{}", r.text);
}

/// A filter over the items that is refused as not valid where evaluated.
#[track_caller]
fn assert_invalid(filter: &str) {
    assert_refused(&filter_status(ITEMS, filter), 400, "The request is not valid.");
}

/// `(ParentName, ComponentName)` of every edge of a list.
fn edge_set(v: &serde_json::Value) -> BTreeSet<(String, String)> {
    v["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["ParentName"].as_str().unwrap().to_string(), e["ComponentName"].as_str().unwrap().to_string()))
        .collect()
}

fn pairs(list: &[(&str, &str)]) -> BTreeSet<(String, String)> {
    list.iter().map(|(p, c)| (p.to_string(), c.to_string())).collect()
}

const CONSOLIDATIONS: [&str; 7] = ["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair", "Orphan Total"];

/// `in` and `has` are not operators here: the parser stops at the word, at
/// the top level as well as inside a lambda body.
#[test]
fn in_and_has_are_refused_where_the_parser_meets_them() {
    // `Name` is read as a whole expression; the next word, at 5 in both, is
    // neither `and` nor `or`, so the input should have ended there.
    for filter in ["Name in ('k1','k2')", "Type has 'x'"] {
        assert_refused(
            &filter_status(ITEMS, filter),
            400,
            "Syntax error at position 5 in $filter: Expecting end of input.",
        );
    }
    // Inside a lambda the body ends at `in` (position 25) and the lambda's
    // `)` is wanted there.
    assert_refused(
        &filter_status(ITEMS, "Components/any(c: c/Name in ('k1'))"),
        400,
        "Syntax error at position 25 in $filter: expecting ')'.",
    );
    // Behind a valid `or` the same word is still a syntax error: syntax is
    // read whole before any element, so no short cut hides it.
    // Inside the parentheses the `)` is wanted where `in` stands.
    assert_refused(
        &filter_status(ITEMS, "Name eq 'k1' or (Level eq 0 and Name in ('k2'))"),
        400,
        "Syntax error at position 37 in $filter: expecting ')'.",
    );
}

/// `$search`, `$apply` and `$levels` each have their own refusal; `$levels`
/// inside an expansion is passed over, `$search` there is not.
#[test]
fn search_apply_and_levels_are_refused_with_their_own_messages() {
    assert_refused(&get_reply(&format!("{ITEMS}?$search=k1")), 400, "$search is not supported yet.");
    assert_refused(&get_reply(&format!("{ITEMS}?$apply=groupby((Level))")), 400, "$apply is not supported yet.");
    // A valid filter beside them does not save the request.
    assert_refused(&get_reply(&format!("{ITEMS}?$filter=Level eq 0&$search=k1")), 400, "$search is not supported yet.");
    assert_refused(&get_reply(&format!("{ITEMS}?$levels=2")), 400, "The query parameter '$levels' is not supported.");
    // Inside $expand only the documented options are read: $levels is left
    // out and Root Sum's components come as created (Kappa, Lambda, loose),
    // filtered to the consolidations (Kappa and Lambda).
    let v =
        ok(&format!("{ITEMS}('Root Sum')?$select=Name&$expand=Components($levels=2;$select=Name;$filter=Type eq 3)"));
    assert_eq!(names(&serde_json::json!({ "value": v["Components"] })), ["Kappa", "Lambda"]);
    // $search is checked at every level of an expansion.
    assert_refused(
        &get_reply(&format!("{ITEMS}('Root Sum')?$expand=Components($search=k1)")),
        400,
        "$search is not supported yet.",
    );
}

/// Functions the server does not have (rounding, dates, types; the list it
/// has is in docs/rest-api.md) are refused as the filter is read, whatever
/// the data, as the reference server refuses one it does not know. (The
/// reference server answers `round` and `now()`: a documented gap here,
/// not a fault.)
#[test]
fn functions_the_server_lacks_are_refused_wherever_they_are() {
    for (filter, function) in [
        ("round(Attributes/Score) eq 3", "round"),
        ("floor(Attributes/Score) eq 2", "floor"),
        ("ceiling(Attributes/Score) eq 3", "ceiling"),
        ("now() gt '2026-01-01'", "now"),
        ("year(Attributes/Color) eq 2026", "year"),
        ("date(Name) eq '2026-01-01'", "date"),
        ("cast(Attributes/Score, 'Edm.Int32') eq 3", "cast"),
        // (Three lambdas down.)
        ("Components/any(c: c/Components/any(g: round(g/Attributes/Score) eq 3))", "round"),
        // No level is above 4, so `and` would stop before the function.
        ("Level gt 10 and round(Attributes/Score) eq 3", "round"),
        ("Level ge 3 or now() gt '2026'", "now"),
        // A lambda over an empty collection never runs its body.
        ("Level eq 0 and Name eq 'k1' and not Components/any(c: floor(c/Level) eq 0)", "floor"),
    ] {
        assert_refused(
            &filter_status(ITEMS, filter),
            400,
            &format!("Function {function} unknown or currently not supported!"),
        );
    }
    // (`isof` is known: its type is named, not written as a text.)
    assert_refused(
        &filter_status(ITEMS, "isof(Name, 'Edm.String')"),
        400,
        "Syntax error at end of $filter: isof takes the name of a type.",
    );
    assert_eq!(filter_status(ITEMS, "isof(Name, Edm.String) and Level eq 99").status, 200);
}

/// Each kind of malformed filter names its fault and, where it has one,
/// its place.
#[test]
fn malformed_filters_name_the_fault_and_its_place() {
    let cases = [
        // An operator with nothing after it: the end is reached.
        ("Level eq 0 and", "Syntax error at end of $filter: expecting an expression."),
        // The lambda variable `p` (12) is followed by another `p` at 14.
        ("Parents/any(p p/Name eq 'Kappa')", "Syntax error at position 14 in $filter: expecting ':'."),
        // The opening parenthesis is never closed.
        ("(Level eq 0 or Level eq 1", "Syntax error at end of $filter: expecting ')'."),
        // The string opened at 8 never ends.
        ("Name eq 'k1", "Unterminated string at position 8."),
        // `''` inside a string is a quote, so this string never ends either.
        ("Name eq 'O''Brien''", "Unterminated string at position 8."),
        // Double quotes do not open a string.
        ("Name eq \"k1\"", "Unexpected character '\"' at position 8."),
        // `#` (sent as %23) after a whole comparison.
        ("Name eq 'k1' # comment", "Unexpected character '#' at position 13."),
        ("Level eq ~1", "Unexpected character '~' at position 9."),
        // A character error is found while reading the characters, before the
        // missing operand at the end is noticed.
        ("Level eq 0 and Name eq 'k1' or ~", "Unexpected character '~' at position 31."),
    ];
    for (filter, message) in cases {
        assert_refused(&filter_status(ITEMS, filter), 400, message);
    }
    // `-` before a number is a negative literal: only k2 has Score -2. (Before
    // anything else it negates: see odata_predicates::arithmetic_types.)
    assert_eq!(filtered(ITEMS, "Attributes/Score eq -2"), ["k2"]);
    // A doubled quote inside a string is one quote: O'Brien.
    assert_eq!(filtered(ITEMS, "Name eq 'O''Brien'"), ["O'Brien"]);
}

/// Option names are checked case and all; option values are checked before
/// any element is read, in the order the options are read.
#[test]
fn option_names_and_values_are_checked_before_any_element_is_read() {
    let cases = [
        ("$FILTER=Level eq 0", "The query parameter '$FILTER' is not supported."),
        ("$Top=1", "The query parameter '$Top' is not supported."),
        ("$count=yes", "$count must be true or false."),
        // Only the lower-case words are booleans here.
        ("$count=True", "$count must be true or false."),
        ("$top=1.5", "$top must be an integer."),
        ("$skip=two", "$skip must be an integer."),
        // $top is read before $count.
        ("$count=yes&$top=x", "$top must be an integer."),
        // $filter is read before $count: its error shows.
        ("$count=yes&$filter=Level eq", "Syntax error at end of $filter: expecting an expression."),
    ];
    for (options, message) in cases {
        assert_refused(&get_reply(&format!("{ITEMS}?$select=Name&{options}")), 400, message);
    }
    // A negative $top is ignored, so all 26 come.
    assert_eq!(names(&ok(&format!("{ITEMS}?$select=Name&$top=-1"))), item_names());
    // An empty or blank $filter is passed over: all 26 again.
    assert_eq!(names(&ok(&format!("{ITEMS}?$select=Name&$filter="))), item_names());
    assert_eq!(names(&ok(&format!("{ITEMS}?$select=Name&$filter=%20%20"))), item_names());
}

/// Expanding a property an element does not have is refused, at the top
/// and inside an expansion.
#[test]
fn expanding_a_property_that_is_not_there_is_refused() {
    assert_refused(
        &get_reply(&format!("{ITEMS}('Kappa')?$expand=Bogus")),
        400,
        "'Bogus' is not a navigation property of type 'Element'.",
    );
    // Kappa's components are elements too, which have no `Childs`.
    assert_refused(
        &get_reply(&format!("{ITEMS}('Kappa')?$expand=Components($expand=Childs)")),
        400,
        "'Childs' is not a navigation property of type 'Element'.",
    );
    // Beside a valid expansion the bad one still refuses the request.
    assert_refused(
        &get_reply(&format!("{ITEMS}?$expand=Parents,Bogus($select=Name)")),
        400,
        "'Bogus' is not a navigation property of type 'Element'.",
    );
}

/// Parentheses and `not` share one limit: an expression is refused when it
/// nests 64 below the top, and read when it nests 63.
#[test]
fn filters_nested_past_the_limit_are_refused_and_just_below_it_are_read() {
    let parens = |n: usize| format!("{}Level eq 4{}", "(".repeat(n), ")".repeat(n));
    // 63 parentheses: read; Level 4 is Root Sum alone.
    assert_eq!(filtered(ITEMS, &parens(63)), ["Root Sum"]);
    // The 64th parenthesis is one too many; the place given is that of the
    // token after it, `Level` at 64.
    assert_refused(
        &filter_status(ITEMS, &parens(64)),
        400,
        "Syntax error at position 64 in $filter: the expression is nested too deeply.",
    );
    // (`not` binds tighter than `eq`: the operand is a lambda.)
    let nots = |n: usize| format!("{}Components/any()", "not ".repeat(n));
    // 63 `not`s: an odd number, so those without components.
    assert_eq!(filtered(ITEMS, &nots(63)), filtered(ITEMS, "not Components/any()"));
    // 64: refused at `Components` (64 times four characters on).
    assert_refused(
        &filter_status(ITEMS, &nots(64)),
        400,
        "Syntax error at position 256 in $filter: the expression is nested too deeply.",
    );
    // Mixed: each `not (` nests twice. 31 of them (62 levels) are read: an
    // odd number of `not`s, the consolidations again; 32 (64) are refused
    // at `Level`, 32 times five characters on.
    let mixed = |n: usize| format!("{}Level eq 0{}", "not (".repeat(n), ")".repeat(n));
    assert_eq!(filtered(ITEMS, &mixed(31)), CONSOLIDATIONS);
    assert_refused(
        &filter_status(ITEMS, &mixed(32)),
        400,
        "Syntax error at position 160 in $filter: the expression is nested too deeply.",
    );
}

/// `$expand` nests 16 properties deep and no deeper.
#[test]
fn expansions_nest_sixteen_deep_and_no_deeper() {
    let nest = |n: usize| {
        format!("{}Components($select=Name){}", "Components($select=Name;$expand=".repeat(n - 1), ")".repeat(n - 1))
    };
    // 16 deep: read. Root Sum's second component is Lambda, whose
    // components are l1, Shared and Deep (as created).
    let v = ok(&format!("{ITEMS}('Root Sum')?$select=Name&$expand={}", nest(16)));
    let lambda = &v["Components"][1];
    assert_eq!(lambda["Name"], "Lambda");
    assert_eq!(names(&serde_json::json!({ "value": lambda["Components"] })), ["l1", "Shared", "Deep"]);
    // Deep > Deeper > bottom, and bottom has none.
    assert_eq!(lambda["Components"][2]["Components"][0]["Components"][0]["Name"], "bottom");
    assert_eq!(lambda["Components"][2]["Components"][0]["Components"][0]["Components"], serde_json::json!([]));
    // 17 deep: refused.
    assert_refused(
        &get_reply(&format!("{ITEMS}('Root Sum')?$select=Name&$expand={}", nest(17))),
        400,
        "$expand is nested too deeply.",
    );
}

/// A raw `&` ends the option; encoded, `&` and `+` are themselves.
#[test]
fn a_raw_ampersand_ends_the_option() {
    // Raw, `&` cuts the filter to `Name eq 'R`: its string, opened at 8,
    // never ends (`D'` becomes a parameter of its own).
    assert_refused(
        &get_reply(&format!("{ITEMS}?$select=Name&$filter=Name eq 'R&D'")),
        400,
        "Unterminated string at position 8.",
    );
    // Encoded (q() sends %26): R&D itself.
    assert_eq!(filtered(ITEMS, "Name eq 'R&D'"), ["R&D"]);
    // Encoded (%2B): a+b itself, and `x+or+y` is no element.
    assert_eq!(filtered(ITEMS, "Name eq 'a+b' or Name eq 'x+or+y'"), ["a+b"]);
}

/// A raw `+` in a URI is a plus (RFC 3986; OData's URL grammar has no
/// `+` for a space), and so the reference server reads it: `Name eq 'a+b'`
/// sent raw finds `a+b` there, `x+or+y` finds nothing and `Level+eq+4` is
/// refused (400, code 278).
#[test]
fn a_raw_plus_is_a_plus() {
    assert_eq!(names(&ok(&format!("{ITEMS}?$select=Name&$filter=Name eq 'a+b'"))), ["a+b"]);
    assert_eq!(names(&ok(&format!("{ITEMS}?$select=Name&$filter=Name eq 'x+or+y'"))), Vec::<String>::new());
    let r = get_reply(&format!("{ITEMS}?$select=Name&$filter=Level+eq+4"));
    assert_eq!(r.status, 400, "{}", r.text);
    assert_eq!(r.code(), "278", "{}", r.text);
}

/// A property that is not there is refused wherever evaluation reaches it:
/// behind a true `or`, by the count, by the order.
#[test]
fn a_property_that_is_not_there_is_refused_where_reached() {
    let hidden = "$filter=Name eq 'Root Sum' or Bogus eq 1&$top=1";
    // Counting reads Kappa after Root Sum, which reaches `Bogus`.
    assert_refused(&get_reply(&format!("{ITEMS}?$select=Name&{hidden}&$count=true")), 400, "The request is not valid.");
    // Ordering reads every element too.
    assert_refused(
        &get_reply(&format!("{ITEMS}?$select=Name&{hidden}&$orderby=Name")),
        400,
        "The request is not valid.",
    );
    // Without $top every element is read.
    assert_invalid("Name eq 'Root Sum' or Bogus eq 1");
    // An order by a property that is not there fails on the first match.
    assert_refused(
        &get_reply(&format!("{ITEMS}?$select=Name&$filter=Level eq 4&$orderby=Bogus")),
        400,
        "The request is not valid.",
    );
    // A user may not escape it either: qx_ann reads Root Sum first.
    assert_refused(
        &as_user("qx_ann", &format!("{ITEMS}?$select=Name&$filter=Level eq 0 or Bogus eq 1")),
        400,
        "The request is not valid.",
    );
}

/// A property that is not there makes the request invalid whatever the
/// data: the reference server refuses each of these (400, code 278), as
/// OData asks (a property is resolved against the type, not per entity):
/// behind a false `and`, behind a true `or` with `$top` filled, an order
/// with no match.
#[test]
fn a_property_that_is_not_there_is_refused_even_where_not_reached() {
    for options in [
        // No level is above 10: `and` stops on every element.
        "$filter=Level gt 10 and Bogus eq 1",
        "$filter=Level gt 10 and Bogus eq 1&$count=true&$orderby=Bogus",
        // Root Sum holds by its name and fills the page of one.
        "$filter=Name eq 'Root Sum' or Bogus eq 1&$top=1",
        // No element is called Nope: nothing to order.
        "$filter=Name eq 'Nope'&$orderby=Bogus",
    ] {
        let r = get_reply(&format!("{ITEMS}?$select=Name&{options}"));
        assert_eq!(r.status, 400, "{options}: {}", r.text);
        assert_eq!(r.code(), "278", "{options}: {}", r.text);
    }
    // qx_cy reads no element, so nothing reaches it at all.
    let r = as_user("qx_cy", &format!("{ITEMS}?$select=Name&$filter=Bogus eq 1"));
    assert_eq!(r.status, 400, "{}", r.text);
    let r = get_reply("Users?$select=Name&$filter=Name eq 'nope' and Bogus eq 1");
    assert_eq!(r.status, 400, "{}", r.text);
}

/// A missing element is 404; a bad option on it is 400 first; a filter
/// that finds nothing is 200; a filter on a property that is not there 400.
#[test]
fn a_missing_element_is_404_and_a_bad_filter_is_400() {
    assert_refused(&get_reply(&format!("{ITEMS}('Nope')")), 404, "Element 'Nope' does not exist.");
    // The options are read before the path: their errors come first.
    assert_refused(&get_reply(&format!("{ITEMS}('Nope')?$top=x")), 400, "$top must be an integer.");
    assert_refused(
        &get_reply(&format!("{ITEMS}('Nope')?$filter=Name eq 'x")),
        400,
        "Unterminated string at position 8.",
    );
    assert_eq!(filtered(ITEMS, "Name eq 'Nope'"), Vec::<String>::new());
    assert_invalid("Nope eq 'x'");
    // Paths the filter cannot walk: a property of a collection outside a
    // lambda, and a lambda over a path of two navigation steps from a
    // variable (Root Sum has no parents, so Kappa is the first to reach it).
    assert_invalid("Parents/Name eq 'Kappa'");
    assert_invalid("Parents/any(p: p/Parents/Components/any(g: g/Name eq 'k1'))");
    // One step from a variable is fine: the grandchildren of Root Sum are
    // Kappa's (k1, k2, Shared) and Lambda's (l1, Shared, Deep), in Index order.
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: p/Parents/any(g: g/Name eq 'Root Sum'))"),
        ["k1", "k2", "Shared", "l1", "Deep"]
    );
}

/// Processes and users have no `Bogus` property: such filters are refused.
#[test]
fn filters_on_processes_and_users_refuse_what_they_lack() {
    assert_refused(&get_reply("Processes?$select=Name&$filter=Bogus eq 1"), 400, "The request is not valid.");
    // No process is called `nope`: nothing.
    let v = ok("Processes?$select=Name&$filter=Name eq 'nope' and Parameters/any(p: p/Name eq 'pEpoch')");
    assert_eq!(names(&v), Vec::<String>::new());
    // Of `Qx Load` and `Qx Clear`, the one not ending in `Clear`.
    let v =
        ok(&format!("Processes?$select=Name&$filter={}", q("startswith(Name, 'Qx ') and not endswith(Name, 'Clear')")));
    assert_eq!(names(&v), ["Qx Load"]);
    assert_refused(&get_reply("Users?$select=Name&$filter=Bogus eq 1"), 400, "The request is not valid.");
    // The three users starting `qx_`, less qx_bob.
    let v = ok("Users?$select=Name&$filter=startswith(Name, 'qx_') and Name ne 'qx_bob'");
    let set: BTreeSet<String> = names(&v).into_iter().collect();
    assert_eq!(set, ["qx_ann", "qx_cy"].iter().map(|s| s.to_string()).collect());
}

/// `Parameters` is a collection of complex values, and OData lets a lambda
/// range over it; the reference server answers these (a process with a
/// parameter so named; `any()`: the processes with parameters).
#[test]
fn lambdas_range_over_a_processes_parameters() {
    let qx = |filter: &str| {
        let f = q(&format!("startswith(Name, 'Qx ') and ({filter})"));
        let r = get_reply(&format!("Processes?$select=Name&$filter={f}"));
        assert_eq!(r.status, 200, "{filter}: {}", r.text);
        names(&r.body)
    };
    // Qx Load has pEpoch and pKnob; Qx Clear none (processes by name).
    assert_eq!(qx("Parameters/any(p: p/Name eq 'pEpoch')"), ["Qx Load"]);
    assert_eq!(qx("Parameters/any(p: p/Name eq 'pNone')"), Vec::<String>::new());
    assert_eq!(qx("Parameters/any()"), ["Qx Load"]);
    assert_eq!(qx("not Parameters/any()"), ["Qx Clear"]);
    // `all` over no parameters holds: Qx Clear; Qx Load's names both start `p`.
    assert_eq!(qx("Parameters/all(p: startswith(p/Name, 'p'))"), ["Qx Clear", "Qx Load"]);
    assert_eq!(qx("Parameters/all(p: p/Name eq 'pEpoch')"), ["Qx Clear"]);
}

/// A lambda sees only the parents a user may read: Lambda is hidden from
/// qx_ann, readable by qx_bob; a filter naming it finds nothing, not an
/// error.
#[test]
fn lambdas_and_names_see_only_readable_elements() {
    let filter = "Parents/any(p: p/Name eq 'Lambda')";
    // Lambda's components: l1, Shared, Deep.
    assert_eq!(filtered(ITEMS, filter), ["Shared", "l1", "Deep"]);
    // qx_ann reads Shared but not Lambda, nor l1 or Deep.
    assert_eq!(filtered_as("qx_ann", ITEMS, filter), Vec::<String>::new());
    // qx_bob reads Lambda, Shared and l1, not Deep.
    assert_eq!(filtered_as("qx_bob", ITEMS, filter), ["Shared", "l1"]);
    // Grandchildren of Root Sum as qx_ann: Kappa's k1, k2, Shared (Lambda's
    // are hidden, as is Lambda); as qx_bob also l1 (Deep is hidden).
    let grand = "Parents/any(p: p/Parents/any(g: g/Name eq 'Root Sum'))";
    assert_eq!(filtered_as("qx_ann", ITEMS, grand), ["k1", "k2", "Shared"]);
    assert_eq!(filtered_as("qx_bob", ITEMS, grand), ["k1", "k2", "Shared", "l1"]);
    // Naming a hidden element is no error: it is simply not there.
    assert_eq!(filtered_as("qx_ann", ITEMS, "Name eq 'Lambda'"), Vec::<String>::new());
    assert_eq!(filtered_as("qx_ann", ITEMS, "Name eq 'Lambda' or Name eq 'Kappa'"), ["Kappa"]);
    assert_eq!(filtered_as("qx_cy", ITEMS, "Name eq 'Lambda' or Name eq 'Kappa'"), Vec::<String>::new());
    // k1's parents for qx_ann: Kappa only (Offset Pair is hidden), so `all`
    // of them being Kappa holds; for the administrator Offset Pair spoils it.
    let only_kappa = "Name eq 'k1' and Parents/all(p: p/Name eq 'Kappa')";
    assert_eq!(filtered_as("qx_ann", ITEMS, only_kappa), ["k1"]);
    assert_eq!(filtered(ITEMS, only_kappa), Vec::<String>::new());
}

/// `all` over components counts only the readable ones, so its answer can
/// differ from the administrator's.
#[test]
fn all_over_components_sees_only_what_the_user_may_read() {
    let filter = "Components/all(c: c/Level eq 0)";
    // Administrator: true for every leaf (no components) and for Kappa (k1,
    // k2, Shared), Deeper (bottom), Offset Pair (k1, l1) and Orphan Total
    // (none); false for Root Sum (Kappa is Level 1), Lambda (Deep, Level 2)
    // and Deep (Deeper, Level 1).
    let admin: Vec<String> =
        item_names().into_iter().filter(|n| !["Root Sum", "Lambda", "Deep"].contains(&n.as_str())).collect();
    assert_eq!(filtered(ITEMS, filter), admin);
    // qx_bob: Lambda's readable components are l1 and Shared, both leaves,
    // so Lambda holds; Root Sum (Kappa) does not.
    assert_eq!(
        filtered_as("qx_bob", ITEMS, filter),
        ["Kappa", "k1", "k2", "Shared", "Lambda", "l1", "loose", "O'Brien"]
    );
    // Root Sum with `le 1`: the administrator sees Lambda (Level 3) among
    // its components; qx_ann sees only Kappa (1) and loose (0).
    let low = "Name eq 'Root Sum' and Components/all(c: c/Level le 1)";
    assert_eq!(filtered(ITEMS, low), Vec::<String>::new());
    assert_eq!(filtered_as("qx_ann", ITEMS, low), ["Root Sum"]);
    // qx_cy sees no element at all, so nothing qualifies.
    assert_eq!(filtered_as("qx_cy", ITEMS, filter), Vec::<String>::new());
}

/// The count of the items, as a path and as `$count=true`, is that of the
/// readable ones, filtered or not, whatever `$top` keeps.
#[test]
fn counts_of_items_are_those_the_user_may_read() {
    for (user, n) in [("qx_ann", 7), ("qx_bob", 9), ("qx_cy", 0), ("Admin", 26)] {
        let r = as_user(user, &format!("{ITEMS}/$count"));
        assert_eq!(r.status, 200, "{user}: {}", r.text);
        assert_eq!(r.text.trim(), n.to_string(), "{user}");
        let r = as_user(user, &format!("{ITEMS}?$select=Name&$top=0&$count=true"));
        assert_eq!(r.status, 200, "{user}: {}", r.text);
        assert_eq!(count(&r.body), Some(n), "{user}");
        assert_eq!(names(&r.body), Vec::<String>::new(), "{user}");
    }
    // Readable leaves: qx_ann k1, k2, Shared, loose, O'Brien (5); qx_bob
    // also l1 (6); qx_cy none. $top=2 keeps the first two in Index order.
    for (user, n, first) in [("qx_ann", 5, vec!["k1", "k2"]), ("qx_bob", 6, vec!["k1", "k2"]), ("qx_cy", 0, vec![])] {
        let r = as_user(user, &format!("{ITEMS}?$select=Name&$filter=Level eq 0&$count=true&$top=2"));
        assert_eq!(r.status, 200, "{user}: {}", r.text);
        assert_eq!(count(&r.body), Some(n), "{user}");
        assert_eq!(names(&r.body), first, "{user}");
    }
}

/// `Components/$count` in a filter counts the readable components.
#[test]
fn component_counts_in_a_filter_follow_element_security() {
    let filter = "Components/$count gt 2";
    // Administrator: Root Sum, Kappa and Lambda have three each.
    assert_eq!(filtered(ITEMS, filter), ["Root Sum", "Kappa", "Lambda"]);
    // qx_ann: Root Sum keeps Kappa and loose (2); Kappa keeps all three.
    assert_eq!(filtered_as("qx_ann", ITEMS, filter), ["Kappa"]);
    // qx_bob: Root Sum keeps three; Lambda keeps l1 and Shared (2).
    assert_eq!(filtered_as("qx_bob", ITEMS, filter), ["Root Sum", "Kappa"]);
    assert_eq!(filtered_as("qx_cy", ITEMS, filter), Vec::<String>::new());
    // The same count inside a lambda: elements with a parent of exactly two
    // readable components. For qx_ann that is Root Sum (Kappa, loose): its
    // readable children are Kappa and loose.
    let two = "Parents/any(p: p/Components/$count eq 2)";
    assert_eq!(filtered_as("qx_ann", ITEMS, two), ["Kappa", "loose"]);
    // For the administrator: Offset Pair (k1, l1) is the only parent with
    // two, so k1 and l1.
    assert_eq!(filtered(ITEMS, two), ["k1", "l1"]);
}

/// Expansions show only the readable components, also with inner
/// options; an element hidden from a user is not there for them.
#[test]
fn expansions_show_only_readable_components() {
    let path = format!(
        "{ITEMS}('Root Sum')?$select=Name&$expand=Components($select=Name;$expand=Components($select=Name;$filter={}))",
        q("Attributes/Score gt 0")
    );
    let kids = |v: &serde_json::Value| names(&serde_json::json!({ "value": v["Components"] }));
    // qx_ann: Kappa and loose; Kappa's k1 (3) and Shared (2.5) score above
    // 0, k2 (-2) does not; loose has no components.
    let r = as_user("qx_ann", &path);
    assert_eq!(r.status, 200, "{}", r.text);
    assert_eq!(kids(&r.body), ["Kappa", "loose"]);
    assert_eq!(kids(&r.body["Components"][0]), ["k1", "Shared"]);
    assert_eq!(kids(&r.body["Components"][1]), Vec::<String>::new());
    // Administrator: also Lambda, whose l1 (10) and Shared score above 0,
    // Deep (unset, null) does not.
    let v = ok(&path);
    assert_eq!(kids(&v), ["Kappa", "Lambda", "loose"]);
    assert_eq!(kids(&v["Components"][0]), ["k1", "Shared"]);
    assert_eq!(kids(&v["Components"][1]), ["l1", "Shared"]);
    assert_eq!(kids(&v["Components"][2]), Vec::<String>::new());
    // qx_bob: Lambda too, but its Deep is hidden either way.
    let r = as_user("qx_bob", &path);
    assert_eq!(r.status, 200, "{}", r.text);
    assert_eq!(kids(&r.body), ["Kappa", "Lambda", "loose"]);
    assert_eq!(kids(&r.body["Components"][1]), ["l1", "Shared"]);
    // qx_cy cannot read Root Sum itself.
    assert_refused(&as_user("qx_cy", &path), 404, "Element 'Root Sum' does not exist.");
    // Hidden elements are missing, by name, for those who may not read them.
    assert_refused(&as_user("qx_cy", &format!("{ITEMS}('Kappa')")), 404, "Element 'Kappa' does not exist.");
    assert_refused(&as_user("qx_ann", &format!("{ITEMS}('Lambda')")), 404, "Element 'Lambda' does not exist.");
    // qx_ann reaches Shared, whose parents for them are Kappa alone.
    let r = as_user("qx_ann", &format!("{ITEMS}('Shared')?$select=Name&$expand=Parents($select=Name)"));
    assert_eq!(r.status, 200, "{}", r.text);
    assert_eq!(names(&serde_json::json!({ "value": r.body["Parents"] })), ["Kappa"]);
}

/// Edges show only where both ends are readable, filtered or not.
#[test]
fn edges_show_only_where_both_ends_are_readable() {
    let path = format!("{ITEM_EDGES}?$select=ParentName,ComponentName");
    let edges_of = |user: &str, path: &str| {
        let r = as_user(user, path);
        assert_eq!(r.status, 200, "{user}: {}", r.text);
        edge_set(&r.body)
    };
    // qx_ann reads Root Sum, Kappa, k1, k2, Shared, loose (and O'Brien, no
    // edges): Root Sum > Kappa, loose; Kappa > k1, k2, Shared.
    let ann = [("Root Sum", "Kappa"), ("Root Sum", "loose"), ("Kappa", "k1"), ("Kappa", "k2"), ("Kappa", "Shared")];
    assert_eq!(edges_of("qx_ann", &path), pairs(&ann));
    // qx_bob also reads Lambda and l1: Root Sum > Lambda, Lambda > l1, Shared.
    let mut bob = ann.to_vec();
    bob.extend([("Root Sum", "Lambda"), ("Lambda", "l1"), ("Lambda", "Shared")]);
    assert_eq!(edges_of("qx_bob", &path), pairs(&bob));
    assert_eq!(edges_of("qx_cy", &path), BTreeSet::new());
    // Weights other than 1: Kappa > k2 (2), Kappa > Shared (0.5), and for
    // qx_bob also Lambda > l1 (-1) (Offset Pair > l1 and Deeper > bottom
    // have a hidden end).
    let odd = format!("{path}&$filter=Weight ne 1");
    assert_eq!(edges_of("qx_ann", &odd), pairs(&[("Kappa", "k2"), ("Kappa", "Shared")]));
    assert_eq!(edges_of("qx_bob", &odd), pairs(&[("Kappa", "k2"), ("Kappa", "Shared"), ("Lambda", "l1")]));
    // Weights in [0, 1): the administrator has Kappa > Shared (0.5) and
    // Deeper > bottom (0); qx_ann the first alone.
    let fraction = format!("{path}&$filter=Weight ge 0 and Weight lt 1");
    assert_eq!(edges_of("Admin", &fraction), pairs(&[("Kappa", "Shared"), ("Deeper", "bottom")]));
    assert_eq!(edges_of("qx_ann", &fraction), pairs(&[("Kappa", "Shared")]));
}

/// Unbalanced parentheses around and inside lambdas are syntax errors, read
/// before any element: the place is the 0-based character where the parser
/// stopped, or the end.
#[test]
fn unbalanced_parentheses_around_and_inside_lambdas_are_syntax_errors() {
    let missing = "Syntax error at end of $filter: expecting ')'.";
    for filter in [
        // The body's own parenthesis is never closed, so the lambda's is not.
        "Components/any(c: (c/Level eq 0)",
        // An opening parenthesis before the lambda.
        "(Components/any(c: c/Level eq 0)",
        // The outer lambda of two is never closed.
        "Parents/any(p: p/Components/any(c: c/Name eq 'k1')",
        // The lambda itself is never closed.
        "Components/any(c: c/Level eq 0",
    ] {
        assert_refused(&filter_status(ITEMS, filter), 400, missing);
    }
    // One `)` too many after the lambda: `Components/any(` is 15 characters,
    // `c: c/Level eq 0` takes 15 to 29, the lambda's `)` is at 30, the extra
    // one at 31.
    assert_refused(
        &filter_status(ITEMS, "Components/any(c: c/Level eq 0))"),
        400,
        "Syntax error at position 31 in $filter: Expecting end of input.",
    );
    // After `and (Level eq 1)` (31 to 47) the extra `)` is at 48.
    assert_refused(
        &filter_status(ITEMS, "Components/any(c: c/Level eq 0) and (Level eq 1))"),
        400,
        "Syntax error at position 48 in $filter: Expecting end of input.",
    );
    // Behind a false `and` too: syntax is read whole first.
    assert_refused(&filter_status(ITEMS, "Level gt 10 and (Components/any(c: c/Level eq 0)"), 400, missing);
}

/// `in` with an empty list or a list of one is refused as `in` with more:
/// the parser stops at the word.
#[test]
fn in_with_an_empty_or_one_item_list_is_refused_at_the_word() {
    for filter in ["Name in ()", "Name in ('k1')", "Name in ( )"] {
        assert_refused(
            &filter_status(ITEMS, filter),
            400,
            "Syntax error at position 5 in $filter: Expecting end of input.",
        );
    }
    // Inside a lambda (`in` at 25) the lambda's `)` is wanted there.
    for filter in ["Components/any(c: c/Name in ())", "Components/any(c: c/Name in ('k1'))"] {
        assert_refused(&filter_status(ITEMS, filter), 400, "Syntax error at position 25 in $filter: expecting ')'.");
    }
}

/// A property the variable's type does not have, inside a lambda body, is
/// refused: where the body is reached and, as a name resolved against the
/// type, where nothing reaches it.
#[test]
fn a_property_inside_a_lambda_body_that_is_not_there_is_refused() {
    for filter in [
        // Reached at Root Sum.
        "Components/any(c: c/Colour eq 'red')",
        // Reached in the inner body at k1 (under Kappa).
        "Parents/any(p: p/Components/any(c: c/Bogus eq 1))",
        // No level is above 10: `and` stops before the lambda.
        "Level gt 10 and Components/any(c: c/Bogus eq 1)",
        // Orphan Total has no components: the body is never evaluated.
        "Name eq 'Orphan Total' and Components/all(c: c/Bogus eq 1)",
    ] {
        let r = filter_status(ITEMS, filter);
        assert_eq!(r.status, 400, "{filter}: {}", r.text);
        assert_eq!(r.code(), "278", "{filter}: {}", r.text);
    }
}

/// A lambda variable means nothing outside its lambda: at the top level it
/// is a property the element does not have, and an inner variable used in
/// the outer body after the inner lambda has closed is refused where
/// reached.
#[test]
fn a_lambda_variable_used_outside_its_lambda_is_refused() {
    for filter in [
        // At the top level, after the lambda, reached at Kappa.
        "Components/any(c: c/Level eq 0) and c/Name eq 'k1'",
        // At the top level where nothing reaches it.
        "Level gt 10 and Components/any(c: true) and c/Name eq 'k1'",
        // In the outer body after the inner lambda, reached at k1 (Kappa has
        // a leaf).
        "Parents/any(p: p/Components/any(c: c/Level eq 0) and c/Name eq 'k1')",
    ] {
        let r = filter_status(ITEMS, filter);
        assert_eq!(r.status, 400, "{filter}: {}", r.text);
        assert_eq!(r.code(), "278", "{filter}: {}", r.text);
    }
    // In scope the same names answer: Kappa and Offset Pair have k1.
    assert_eq!(filtered(ITEMS, "Components/any(c: c/Level eq 0 and c/Name eq 'k1')"), ["Kappa", "Offset Pair"]);
}
