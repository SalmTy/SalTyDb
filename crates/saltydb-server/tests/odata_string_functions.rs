//! OData string functions nested in filters and lambdas: case folding,
//! characters beyond ASCII, padding, bounds, `null` arguments, arity and
//! names, over the shared model (`odata_common`).
//!
//! Every expectation is worked out by hand from the tables of
//! `odata_common`; the comment above each assertion says which elements
//! qualify and why.

mod odata_common;

use odata_common::*;
use serde_json::Value;

/// The `Name`s of a navigation property's items in an expanded entity.
fn nav_names(entity: &Value, nav: &str) -> Vec<String> {
    entity[nav]
        .as_array()
        .unwrap_or_else(|| panic!("no {nav} in {entity}"))
        .iter()
        .map(|x| x["Name"].as_str().unwrap_or("").to_string())
        .collect()
}

/// The count of matches of `filter` over the default hierarchy's elements.
#[track_caller]
fn matches(filter: &str) -> u64 {
    let body = ok(&format!("{ITEMS}?$select=Name&$top=0&$count=true&$filter={}", q(filter)));
    count(&body).expect("a count")
}

/// An evaluation error: 400, code 278, "The request is not valid.".
#[track_caller]
fn refused(filter: &str) {
    let r = filter_status(ITEMS, filter);
    assert_eq!(r.status, 400, "{filter}: {}", r.text);
    assert_eq!(r.code(), "278", "{filter}: {}", r.text);
    assert_eq!(r.message(), "The request is not valid.", "{filter}");
}

/// A filter refused as it is read, with the reason given.
#[track_caller]
fn refused_as_read(collection: &str, filter: &str, message: &str) {
    let r = filter_status(collection, filter);
    assert_eq!((r.status, r.code()), (400, "278"), "{filter}: {}", r.text);
    assert_eq!(r.message(), message, "{filter}");
}

/// The reason a function given `n` arguments it does not take is refused.
fn arity(function: &str) -> String {
    format!("Incorrect number of parameters specified to function {function}.")
}

/// The reason a function that is not there is refused.
fn unknown(function: &str) -> String {
    format!("Function {function} unknown or currently not supported!")
}

/// Folding case before `contains` finds every spelling of red; without it
/// only the exact spelling, and a trailing space is still there to find.
#[test]
fn case_folded_contains_finds_every_spelling_and_trailing_space_tells_one_apart() {
    // Colors: k1 red, k2 Red, l1 RED, bottom "red " fold to hold "red";
    // Shared blue, O'Brien green, Kappa mixed, Ünïcode ÄÖÜ do not; unset
    // colors are null and `contains` of null is false.
    assert_eq!(filtered(ITEMS, "contains(tolower(Attributes/Color),'red')"), ["k1", "k2", "l1", "bottom"]);
    // Only bottom's color ends with a space.
    assert_eq!(filtered(ITEMS, "endswith(Attributes/Color,' ')"), ["bottom"]);
    // Folded red but not the exact lower-case "red": k2 (Red), l1 (RED),
    // bottom ("red " differs from "red").
    assert_eq!(
        filtered(ITEMS, "contains(tolower(Attributes/Color),'red') and not (Attributes/Color eq 'red')"),
        ["k2", "l1", "bottom"]
    );
    // Upper-cased starting with RED (k1, k2, l1, bottom), less those holding
    // the exact "red" (k1, bottom).
    assert_eq!(
        filtered(ITEMS, "startswith(toupper(Attributes/Color),'RED') and not contains(Attributes/Color,'red')"),
        ["k2", "l1"]
    );
}

/// `tolower` and `toupper` fold letters beyond ASCII.
#[test]
fn case_folding_reaches_beyond_ascii() {
    // Ü to ü, ï stays, Ω to ω: only Ünïcode-Ω.
    assert_eq!(filtered(ITEMS, "tolower(Name) eq '\u{fc}n\u{ef}code-\u{3c9}'"), [UNICODE]);
    // Ünïcode-Ω's color ÄÖÜ is upper case already; lower-cased it is äöü.
    assert_eq!(filtered(ITEMS, &format!("toupper(Attributes/Color) eq '{UMLAUTS}'")), [UNICODE]);
    assert_eq!(filtered(ITEMS, "tolower(Attributes/Color) eq '\u{e4}\u{f6}\u{fc}'"), [UNICODE]);
    // Lower-casing leaves Straße as it is but for the S (the reference server
    // agrees); upper-casing ß is checked apart (it differs there).
    assert_eq!(filtered(ITEMS, "tolower(Name) eq 'stra\u{df}e'"), [STRASSE]);
}

/// `toupper` maps one character to one, as the reference server does: `ß`
/// stays `ß` (`toupper('Straße')` is `STRAßE` there; `STRASSE` finds
/// nothing), so no name changes length when upper-cased.
#[test]
fn toupper_keeps_sharp_s_as_the_reference_server_does() {
    assert_eq!(filtered(ITEMS, "toupper(Name) eq 'STRA\u{df}E'"), [STRASSE]);
    assert_eq!(filtered(ITEMS, "toupper(Name) eq 'STRASSE'"), Vec::<String>::new());
    assert_eq!(filtered(ITEMS, "length(toupper(Name)) ne length(Name)"), Vec::<String>::new());
}

/// `length` counts characters, not bytes.
#[test]
fn length_counts_characters_not_bytes() {
    // Ü n ï c o d e - Ω: 9 characters (12 bytes); no other name has 9.
    assert_eq!(filtered(ITEMS, "length(Name) eq 9"), [UNICODE]);
    // Six characters and starting with S: Shared and Straße (7 bytes).
    assert_eq!(filtered(ITEMS, "length(Name) eq 6 and startswith(Name,'S')"), ["Shared", STRASSE]);
    // The padded name is 10 characters, 6 once trimmed; no other name
    // changes length when trimmed.
    assert_eq!(filtered(ITEMS, "length(Name) eq 10"), [PADDED]);
    assert_eq!(filtered(ITEMS, "length(trim(Name)) eq 6 and length(Name) ne 6"), [PADDED]);
}

/// `trim` takes the spaces off both sides; the padded name is the only one
/// with a space at either end.
#[test]
fn trim_strips_both_ends_and_only_the_padded_name_has_spaces_there() {
    assert_eq!(filtered(ITEMS, "trim(Name) eq 'padded'"), [PADDED]);
    assert_eq!(filtered(ITEMS, "Name eq 'padded'"), Vec::<String>::new());
    assert_eq!(filtered(ITEMS, "startswith(Name,' ') or endswith(Name,' ')"), [PADDED]);
    // Trimmed colors that read red: k1 (red) and bottom ("red ").
    assert_eq!(filtered(ITEMS, "trim(Attributes/Color) eq 'red'"), ["k1", "bottom"]);
    // The padded name, or a color without outer spaces ending in a lower-case
    // d: Kappa (mixed), k1 (red), k2 (Red). l1 (RED) ends in D; bottom's color
    // changes when trimmed; an unset color trims to null (null eq null holds)
    // but `endswith` of null is false.
    assert_eq!(
        filtered(
            ITEMS,
            "startswith(Name,' ') or (trim(Attributes/Color) eq Attributes/Color and endswith(Attributes/Color,'d'))"
        ),
        ["Kappa", "k1", "k2", PADDED]
    );
}

/// `indexof` gives a character index, or -1 where the text is not there.
#[test]
fn indexof_gives_a_character_index_or_minus_one() {
    // a+b: the plus at 1.
    assert_eq!(filtered(ITEMS, "indexof(Name,'+') eq 1"), ["a+b"]);
    // Ω is the 9th character of Ünïcode-Ω: index 8 (its byte offset is 10).
    // (The reference server gives -1 for a needle beyond ASCII though
    // `contains` finds it; its `indexof(Name,'e-')` is 6, a character index.)
    assert_eq!(filtered(ITEMS, "indexof(Name,'\u{3a9}') eq 8"), [UNICODE]);
    assert_eq!(filtered(ITEMS, "indexof(Name,'e-') eq 6"), [UNICODE]);
    // The hyphen at 1: K-ONE, K-TWO, L-ONE. An unset alias reads as the
    // name, so Ünïcode-Ω's code has its hyphen at 7.
    assert_eq!(filtered(ITEMS, "indexof(Attributes/Code,'-') eq 1"), ["k1", "k2", "l1"]);
    assert_eq!(filtered(ITEMS, "indexof(Attributes/Code,'-') eq 7"), [UNICODE]);
    // A lower-case e at 1: red, Red, "red " (blue at 3, green 2, mixed 3).
    assert_eq!(filtered(ITEMS, "indexof(Attributes/Color,'e') eq 1"), ["k1", "k2", "bottom"]);
    // No lower-case e: RED and ÄÖÜ; an unset color gives null, not -1.
    assert_eq!(filtered(ITEMS, "indexof(Attributes/Color,'e') eq -1"), ["l1", UNICODE]);
}

/// `substring` with two and three arguments, its bounds clamped, and a
/// start that is not a number refused.
#[test]
fn substring_clamps_its_bounds_and_refuses_a_start_that_is_not_a_number() {
    // Kappa from 1 is appa, from 2 ppa.
    assert_eq!(filtered(ITEMS, "substring(Name,1) eq 'appa'"), ["Kappa"]);
    assert_eq!(filtered(ITEMS, "substring(Name,2) eq 'ppa'"), ["Kappa"]);
    // The first character a lower-case k: k1, k2, kI, k_1.
    assert_eq!(filtered(ITEMS, "substring(Name,0,1) eq 'k'"), ["k1", "k2", "kI", "k_1"]);
    // The second character 1: k1, l1 (k_1 has _ there).
    assert_eq!(filtered(ITEMS, "substring(Name,1,1) eq '1'"), ["k1", "l1"]);
    // Past the end: empty for every name (26).
    assert_eq!(matches("substring(Name,50) eq '' and substring(Name,50,3) eq ''"), 26);
    // A text start: refused when evaluated.
    refused("substring(Name,'1') eq 'appa'");
    refused("substring(Name,1,'2') eq 'ap'");
}

/// A negative start gives the empty text, for every name and both arities,
/// as on the reference server (`substring(Name,-3,2) eq ''` holds for every
/// element there; `substring(Name,-1) eq '1'` for none).
#[test]
fn a_negative_substring_start_gives_the_empty_text() {
    assert_eq!(matches("substring(Name,-3,2) eq '' and substring(Name,-1) eq ''"), 26);
    assert_eq!(filtered(ITEMS, "substring(Name,-3,2) eq 'k_'"), Vec::<String>::new());
    assert_eq!(filtered(ITEMS, "substring(Name,-1) eq 'k1' or substring(Name,-2) eq '1'"), Vec::<String>::new());
}

/// `concat` nests, reads an unset alias as the name and gives null when one
/// side is null.
#[test]
fn concat_nests_and_gives_null_when_a_side_is_null() {
    assert_eq!(filtered(ITEMS, "concat(concat(Name,'/'),Attributes/Code) eq 'k1/K-ONE'"), ["k1"]);
    // loose has no code set: its alias reads as its name.
    assert_eq!(filtered(ITEMS, "concat(concat(Name,'/'),Attributes/Code) eq 'loose/loose'"), ["loose"]);
    // Colors are set on 8 elements (Kappa, k1, k2, Shared, l1, bottom,
    // O'Brien, Ünïcode-Ω): concat with the other 18 is null.
    assert_eq!(matches("concat(Name,Attributes/Color) eq null"), 18);
    assert_eq!(matches("concat(Attributes/Color,Name) ne null"), 8);
    // Nested on the left as well: "k" + "2" + "/" + "Red".
    assert_eq!(
        filtered(
            ITEMS,
            "concat(concat(substring(Name,0,1),substring(Name,1)),concat('/',Attributes/Color)) eq 'k2/Red'"
        ),
        ["k2"]
    );
}

/// `substringof` (listed in docs/rest-api.md; the reference server does not
/// know it) takes the needle first, `contains` the haystack first.
#[test]
fn substringof_takes_its_arguments_the_other_way_round_from_contains() {
    // "red" inside the color: red (k1) and "red " (bottom).
    assert_eq!(filtered(ITEMS, "substringof('red',Attributes/Color)"), ["k1", "bottom"]);
    assert_eq!(filtered(ITEMS, "contains(Attributes/Color,'red')"), ["k1", "bottom"]);
    // The color inside "red": only red itself ("red " is longer).
    assert_eq!(filtered(ITEMS, "substringof(Attributes/Color,'red')"), ["k1"]);
    assert_eq!(filtered(ITEMS, "contains('red',Attributes/Color)"), ["k1"]);
}

/// Functions of an unset attribute give null (the reference server refuses
/// such a filter with 400 once it reaches an element without the value, a
/// harmless superset): they compare equal to null,
/// and `contains` of null is false (so `not contains` is true).
#[test]
fn string_functions_of_an_unset_attribute_give_null() {
    // 18 elements have no color.
    assert_eq!(matches("tolower(Attributes/Color) eq null"), 18);
    assert_eq!(matches("length(Attributes/Color) eq null and trim(Attributes/Color) eq null"), 18);
    assert_eq!(matches("length(Attributes/Color) gt 0"), 8);
    // Only mixed (Kappa) holds an x; `not` of false for the 18 unset holds.
    assert_eq!(filtered(ITEMS, "contains(Attributes/Color,'x')"), ["Kappa"]);
    assert_eq!(matches("not contains(Attributes/Color,'x')"), 25);
    // A null length is not greater, not less and not equal to 0.
    assert_eq!(matches("length(Attributes/Color) ge 0 or length(Attributes/Color) lt 0"), 8);
}

/// A doubled apostrophe is one apostrophe, in a function argument and in a
/// lambda body.
#[test]
fn doubled_apostrophes_work_in_function_arguments_and_lambda_bodies() {
    // Codes holding an apostrophe: it's shared (Shared). O'Brien's code is OB.
    assert_eq!(filtered(ITEMS, "contains(Attributes/Code,'''')"), ["Shared"]);
    // The only name holding one is O'Brien, whose code (OB) does not.
    assert_eq!(filtered(ITEMS, "contains(Name,'''') and not contains(Attributes/Code,'''')"), ["O'Brien"]);
    // Parents of Shared, by its code: Kappa, Lambda.
    assert_eq!(filtered(ITEMS, "Components/any(c: c/Attributes/Code eq 'it''s shared')"), ["Kappa", "Lambda"]);
    // Consolidations with no component named O'Brien or k1: all but Kappa and
    // Offset Pair (Root Sum, Lambda, Deep, Deeper, Orphan Total).
    assert_eq!(
        filtered(ITEMS, "Type eq 3 and Components/all(c: c/Name ne 'O''Brien' and c/Name ne 'k1')"),
        ["Root Sum", "Lambda", "Deep", "Deeper", "Orphan Total"]
    );
}

/// Function names are read in any case (the reference server knows them in
/// lower case only and refuses `TOLOWER`: a harmless superset).
#[test]
fn function_names_are_read_in_any_case() {
    // Lower-cased kappa, starting with K: Kappa.
    assert_eq!(filtered(ITEMS, "TOLOWER(Name) eq 'kappa' and StartsWith(Name,'K')"), ["Kappa"]);
    // Holding "Ka": Kappa only; no name ends with an upper-case K.
    assert_eq!(filtered(ITEMS, "Contains(Name,'Ka') or ENDSWITH(Name,'K')"), ["Kappa"]);
    assert_eq!(filtered(ITEMS, "Length(Trim(Name)) eq 6 and IndexOf(Name,' ') eq 0"), [PADDED]);
}

/// A wrong number of arguments and a function that is not there are 400.
#[test]
fn a_wrong_arity_or_an_unknown_function_is_refused() {
    refused_as_read(ITEMS, "contains(Name)", &arity("contains"));
    refused_as_read(ITEMS, "startswith(Name,'k','x')", &arity("startswith"));
    refused_as_read(ITEMS, "length(Name,Name) eq 1", &arity("length"));
    refused_as_read(ITEMS, "tolower() eq 'x'", &arity("tolower"));
    refused_as_read(ITEMS, "concat(Name,'a','b') eq 'x'", &arity("concat"));
    refused_as_read(ITEMS, "reverse(Name) eq 'appaK'", &unknown("reverse"));
}

/// An unknown function or a wrong number of arguments is refused whatever
/// the data: also where `and` would stop before it, and over a hierarchy
/// with no elements (the reference server refuses all of these: "Function
/// 'reverse' unknown", "Incorrect number of parameters").
#[test]
fn an_unknown_function_is_refused_even_where_it_is_not_evaluated() {
    refused_as_read(ITEMS, "Name eq 'nobody' and reverse(Name) eq 'x'", &unknown("reverse"));
    refused_as_read(ITEMS, "Name eq 'nobody' and contains(Name)", &arity("contains"));
    refused_as_read(ITEMS, "Name ne 'nobody' or concat(Name,'a','b') eq 'x'", &arity("concat"));
    let void = "Dimensions('QxItem')/Hierarchies('Void')/Elements";
    refused_as_read(void, "reverse(Name) eq 'x'", &unknown("reverse"));
    refused_as_read(void, "length(Name,Name) eq 1", &arity("length"));
}

/// An unset alias reads as the element's name, also inside functions.
#[test]
fn an_unset_alias_reads_as_the_name_inside_functions() {
    // Codes are set on k1, k2, Shared, l1, O'Brien, Lambda: the 20 others.
    assert_eq!(
        filtered(ITEMS, "Attributes/Code eq Name"),
        [
            "Root Sum",
            "Kappa",
            "Deep",
            "Deeper",
            "bottom",
            "loose",
            "Offset Pair",
            "Orphan Total",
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
        ]
    );
    // Set codes that start with the name's first letter upper-cased: k1
    // (K-ONE), k2 (K-TWO), Lambda (LAM), l1 (L-ONE), O'Brien (OB); not Shared
    // (it's shared).
    assert_eq!(
        filtered(ITEMS, "Attributes/Code ne Name and startswith(Attributes/Code,toupper(substring(Name,0,1)))"),
        ["k1", "k2", "Lambda", "l1", "O'Brien"]
    );
}

/// String functions inside lambdas, nested lambdas included.
#[test]
fn string_functions_work_inside_nested_lambdas() {
    // Children of Kappa: k1, k2, Shared.
    assert_eq!(filtered(ITEMS, "Parents/any(p: startswith(p/Name,'K'))"), ["k1", "k2", "Shared"]);
    // Parents of k1 or l1: Kappa, Lambda, Offset Pair.
    assert_eq!(filtered(ITEMS, "Components/any(c: endswith(tolower(c/Name),'1'))"), ["Kappa", "Lambda", "Offset Pair"]);
    // A component under Offset Pair whose color is all upper case: l1
    // (RED); its parents Lambda and Offset Pair.
    assert_eq!(
        filtered(
            ITEMS,
            "Components/any(c: c/Parents/any(p: p/Name eq 'Offset Pair') and c/Attributes/Color eq toupper(c/Attributes/Color))"
        ),
        ["Lambda", "Offset Pair"]
    );
    // Some parent with a space in its name (Root Sum, Offset Pair) but not
    // every parent: k1 (Kappa, Offset Pair) and l1 (Lambda, Offset Pair);
    // Kappa, Lambda and loose have only Root Sum.
    assert_eq!(
        filtered(ITEMS, "Parents/any(p: indexof(p/Name,' ') gt 0) and not Parents/all(p: indexof(p/Name,' ') gt 0)"),
        ["k1", "l1"]
    );
}

/// Strings compare by code point: upper case sorts before lower case.
#[test]
fn strings_compare_by_code_point_with_upper_case_first() {
    // Between k and l: the lower-case k names (Kappa's K sorts before k).
    assert_eq!(filtered(ITEMS, "Name gt 'k' and Name lt 'l'"), ["k1", "k2", "kI", "k_1"]);
    // Before a: names starting with a space, a digit or an upper-case ASCII
    // letter (Ü is past a; a+b is past a).
    assert_eq!(
        filtered(ITEMS, "Name lt 'a'"),
        [
            "Root Sum",
            "Kappa",
            "Shared",
            "Lambda",
            "Deep",
            "Deeper",
            "Offset Pair",
            "Orphan Total",
            "O'Brien",
            PADDED,
            STRASSE,
            "100",
            "R&D",
        ]
    );
    // Ordered by name descending inside an expansion: kI (I is 0x49) before
    // k2 and k1 (digits are 0x3x).
    let h = ok(&format!(
        "{ITEM_HIERARCHY}?$select=Name&$expand=Elements($select=Name;$filter={};$orderby=Name desc)",
        q("startswith(Name,'k') and length(Name) eq 2")
    ));
    assert_eq!(nav_names(&h, "Elements"), ["kI", "k2", "k1"]);
}

/// Look-alike names are told apart: kI and k1, k_1 and k1, Kappa and k.
#[test]
fn look_alike_names_are_told_apart() {
    // Two characters starting with a lower-case k: k1, k2, kI.
    assert_eq!(filtered(ITEMS, "startswith(Name,'k') and length(Name) eq 2"), ["k1", "k2", "kI"]);
    assert_eq!(filtered(ITEMS, "Name eq 'k1'"), ["k1"]);
    // Folded to lower case: kI reads ki, k1 stays k1.
    assert_eq!(filtered(ITEMS, "tolower(Name) eq 'ki'"), ["kI"]);
    assert_eq!(filtered(ITEMS, "toupper(Name) eq 'K1' or toupper(Name) eq 'K_1'"), ["k1", "k_1"]);
    // Names that read as a number or null are text: '100' and 'null'.
    assert_eq!(filtered(ITEMS, "Name eq '100' or Name eq 'null'"), ["100", "null"]);
    assert_eq!(filtered(ITEMS, "length(Name) eq 4 and Name ne 'note'"), ["Deep", "null"]);
}

/// Dates kept as text compare as text: a range on the start strings.
#[test]
fn date_strings_compare_as_text() {
    // Starts in March or April: M03 (2026-03-01), M04 (2026-04-01).
    assert_eq!(filtered(WHEN, "Attributes/Start ge '2026-03-01' and Attributes/Start lt '2026-05-01'"), ["M03", "M04"]);
    // The month part 06: M06.
    assert_eq!(filtered(WHEN, "substring(Attributes/Start,5,2) eq '06'"), ["M06"]);
    // '2026-0' sorts before '2026-1': every month; FY, H1, H2, Opening have no
    // start (null), and null is not less than anything.
    assert_eq!(filtered(WHEN, "Attributes/Start lt '2026-1'"), ["M01", "M02", "M03", "M04", "M05", "M06"]);
    // Months of H1 starting after January, by their parent in a lambda.
    assert_eq!(
        filtered(WHEN, "Parents/any(p: p/Name eq 'H1') and not endswith(Attributes/Start,'01-01')"),
        ["M02", "M03"]
    );
}

/// String filters inside nested expansions: the components of Root Sum's
/// components that spell red in any case.
#[test]
fn string_filters_apply_inside_nested_expansions() {
    // Root Sum > Kappa (k1 red, k2 Red; Shared blue), Lambda (l1 RED; Shared
    // blue, Deep unset), loose (no components).
    let root = ok(&format!(
        "{ITEMS}('Root Sum')?$select=Name&$expand={}",
        q("Components($select=Name;$expand=Components($select=Name;$filter=contains(tolower(Attributes/Color),'red')))")
    ));
    assert_eq!(nav_names(&root, "Components"), ["Kappa", "Lambda", "loose"]);
    let inner: Vec<Vec<String>> =
        root["Components"].as_array().unwrap().iter().map(|c| nav_names(c, "Components")).collect();
    assert_eq!(inner, vec![strs(&["k1", "k2"]), strs(&["l1"]), vec![]]);
}
