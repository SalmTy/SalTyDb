//! `$orderby` on several keys and on expressions, where nulls go, how ties
//! keep their order, and paging (`$top`, `$skip`) and counting (`$count`,
//! `/$count`) with filters, inside `$expand` and for a restricted user, on
//! the shared model of `odata_common`.

use crate::odata_common::*;
use serde_json::Value;

/// The `Name`s of a collection under the given query options (without the
/// `?`), as the administrator.
#[track_caller]
fn ordered(collection: &str, options: &str) -> Vec<String> {
    names(&ok(&format!("{collection}?$select=Name&{options}")))
}

/// `Name` of every entity of `list` (an array of entities), in order.
fn names_of(list: &Value) -> Vec<String> {
    list.as_array().unwrap().iter().map(|x| x["Name"].as_str().unwrap().to_string()).collect()
}

/// Two keys, both descending: the highest level first, and within a level
/// the later elements first.
#[test]
fn level_descending_then_index_descending_puts_the_tallest_and_latest_first() {
    // Level 4: Root Sum; 3: Lambda; 2: Deep; 1: Kappa (2), Deeper (9),
    // Offset Pair (12), Orphan Total (13), by Index descending; 0: the other
    // nineteen from memo A (26) back to k1 (3).
    assert_eq!(
        ordered(ITEMS, "$orderby=Level desc,Index desc"),
        strs(&[
            "Root Sum",
            "Lambda",
            "Deep",
            "Orphan Total",
            "Offset Pair",
            "Deeper",
            "Kappa",
            "memo A",
            "note",
            "a+b",
            "R&D",
            "x or y",
            "null",
            "100",
            "k_1",
            "kI",
            STRASSE,
            UNICODE,
            PADDED,
            "O'Brien",
            "loose",
            "bottom",
            "l1",
            "Shared",
            "k2",
            "k1",
        ])
    );
}

/// `Type` sorts as its number (numeric 1, string 2, consolidated 3), then the
/// name ordinally within each type.
#[test]
fn type_then_name_lists_leaves_then_strings_then_consolidations() {
    // Numeric (17), ordinally: space, digit, upper case (O' R& Sh St), lower
    // case (a+b, bottom, k1 k2 kI k_1 by '1'<'2'<'I'<'_', l1, loose, null,
    // x or y), and the non-ASCII Ü last. Strings: memo A, note.
    // Consolidated: Deep < Deeper (a prefix first), Offset < Orphan ('f'<'r').
    assert_eq!(
        ordered(ITEMS, "$orderby=Type,Name"),
        strs(&[
            PADDED,
            "100",
            "O'Brien",
            "R&D",
            "Shared",
            STRASSE,
            "a+b",
            "bottom",
            "k1",
            "k2",
            "kI",
            "k_1",
            "l1",
            "loose",
            "null",
            "x or y",
            UNICODE,
            "memo A",
            "note",
            "Deep",
            "Deeper",
            "Kappa",
            "Lambda",
            "Offset Pair",
            "Orphan Total",
            "Root Sum",
        ])
    );
    // Descending type but ascending name, cut to a page that straddles the
    // strings: the 7 consolidations, then memo A, note, then the leaves.
    assert_eq!(
        ordered(ITEMS, "$orderby=Type desc,Name asc&$skip=5&$top=5"),
        strs(&["Orphan Total", "Root Sum", "memo A", "note", PADDED])
    );
}

/// An unset string attribute reads null and nulls sort first ascending; the
/// colors set sort ordinally (upper case before lower, a trailing space
/// after the bare word).
#[test]
fn color_then_name_puts_the_unset_colors_first_in_name_order() {
    // 18 elements have no Color, ordered by Name; then RED (l1) < Red (k2)
    // ('E' < 'e'), blue (Shared), green (O'Brien), mixed (Kappa), red (k1),
    // 'red ' (bottom: longer, same start), ÄÖÜ (Ünïcode-Ω: not ASCII).
    assert_eq!(
        ordered(ITEMS, "$orderby=Attributes/Color,Name"),
        strs(&[
            PADDED,
            "100",
            "Deep",
            "Deeper",
            "Lambda",
            "Offset Pair",
            "Orphan Total",
            "R&D",
            "Root Sum",
            STRASSE,
            "a+b",
            "kI",
            "k_1",
            "loose",
            "memo A",
            "note",
            "null",
            "x or y",
            "l1",
            "k2",
            "Shared",
            "O'Brien",
            "Kappa",
            "k1",
            "bottom",
            UNICODE,
        ])
    );
    // Only those with a color, descending, with a count: the reverse of the
    // last eight above; nulls are filtered out (null ne null is false).
    let v = ok(&format!(
        "{ITEMS}?$select=Name&$count=true&$filter=Attributes/Color ne null&$orderby=Attributes/Color desc"
    ));
    assert_eq!(count(&v), Some(8));
    assert_eq!(names(&v), strs(&[UNICODE, "bottom", "k1", "Kappa", "O'Brien", "Shared", "k2", "l1"]));
}

/// Descending puts the nulls last, and ties among the nulls keep Index
/// order (the tie break is not reversed with the key).
#[test]
fn score_descending_puts_the_unset_scores_last_in_index_order() {
    // Scores: bottom 1e6, l1 10, O'Brien 7, k1 3, Shared 2.5, Ünïcode-Ω 1,
    // Lambda -0.5, k2 -2; the 18 without one follow as listed (Index order).
    let expected = strs(&[
        "bottom",
        "l1",
        "O'Brien",
        "k1",
        "Shared",
        UNICODE,
        "Lambda",
        "k2",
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
    assert_eq!(ordered(ITEMS, "$orderby=Attributes/Score desc"), expected);
    // A page across the edge of the nulls: places 7 to 10.
    assert_eq!(ordered(ITEMS, "$orderby=Attributes/Score desc&$skip=6&$top=4"), expected[6..10].to_vec());
    // A negated score, descending, is the score ascending. (`0 sub` null is
    // invalid, so the nulls are filtered out first: keys are read only for
    // matches.) k2, Lambda, Ünïcode-Ω, Shared, k1, O'Brien, l1, bottom.
    assert_eq!(
        ordered(ITEMS, "$filter=Attributes/Score ne null&$orderby=0 sub Attributes/Score desc"),
        strs(&["k2", "Lambda", UNICODE, "Shared", "k1", "O'Brien", "l1", "bottom"])
    );
}

/// A sort is stable: equal keys keep the natural (Index) order, ascending
/// and descending alike. (The reference server leaves ties in no fixed
/// order; OData does not fix one either.)
#[test]
fn equal_levels_keep_index_order_in_both_directions() {
    let leaves = [
        "k1", "k2", "Shared", "l1", "bottom", "loose", "O'Brien", PADDED, UNICODE, STRASSE, "kI", "k_1", "100", "null",
        "x or y", "R&D", "a+b", "note", "memo A",
    ];
    // Ascending: the 19 leaves in Index order, then Level 1 (Kappa, Deeper,
    // Offset Pair, Orphan Total), Deep, Lambda, Root Sum.
    let mut up = strs(&leaves);
    up.extend(strs(&["Kappa", "Deeper", "Offset Pair", "Orphan Total", "Deep", "Lambda", "Root Sum"]));
    assert_eq!(ordered(ITEMS, "$orderby=Level"), up);
    // Descending: the levels reversed but each tie still in Index order.
    let mut down = strs(&["Root Sum", "Lambda", "Deep", "Kappa", "Deeper", "Offset Pair", "Orphan Total"]);
    down.extend(strs(&leaves));
    assert_eq!(ordered(ITEMS, "$orderby=Level desc"), down);
}

/// An expression as the first key (the length of the name, in characters),
/// the name as the second.
#[test]
fn name_length_descending_then_name_counts_characters_not_bytes() {
    // Lengths: Orphan Total 12, Offset Pair 11, '  padded  ' 10, Ünïcode-Ω 9
    // (characters; more bytes), Root Sum 8, O'Brien 7; six: Deeper, Lambda,
    // Shared, Straße (ß one character), bottom, memo A, x or y; five: Kappa,
    // loose; four: Deep, note, null; three: 100, R&D, a+b, k_1; two: k1, k2,
    // kI, l1.
    assert_eq!(
        ordered(ITEMS, "$orderby=length(Name) desc,Name"),
        strs(&[
            "Orphan Total",
            "Offset Pair",
            PADDED,
            UNICODE,
            "Root Sum",
            "O'Brien",
            "Deeper",
            "Lambda",
            "Shared",
            STRASSE,
            "bottom",
            "memo A",
            "x or y",
            "Kappa",
            "loose",
            "Deep",
            "note",
            "null",
            "100",
            "R&D",
            "a+b",
            "k_1",
            "k1",
            "k2",
            "kI",
            "l1",
        ])
    );
    // Trimmed lengths with a filter: those whose trimmed name is shorter than
    // the name (only '  padded  ') or longer than 10 characters.
    assert_eq!(
        ordered(
            ITEMS,
            "$filter=length(trim(Name)) lt length(Name) or length(Name) gt 10&$orderby=length(trim(Name)),Name desc"
        ),
        strs(&[PADDED, "Offset Pair", "Orphan Total"])
    );
}

/// `tolower` as a key: case no longer splits the names, the order is still
/// ordinal (digits and `_` before letters, `'` before letters).
#[test]
fn lower_cased_names_order_case_blind_but_ordinally() {
    // Lowered: '  padded  ', 100, a+b, bottom, deep, deeper, k1, k2, k_1,
    // kappa, ki, l1, lambda, loose, memo a, note, null, o'brien, offset pair,
    // orphan total, r&d, root sum, shared, straße, x or y, ünïcode-ω.
    assert_eq!(
        ordered(ITEMS, "$orderby=tolower(Name)"),
        strs(&[
            PADDED,
            "100",
            "a+b",
            "bottom",
            "Deep",
            "Deeper",
            "k1",
            "k2",
            "k_1",
            "Kappa",
            "kI",
            "l1",
            "Lambda",
            "loose",
            "memo A",
            "note",
            "null",
            "O'Brien",
            "Offset Pair",
            "Orphan Total",
            "R&D",
            "Root Sum",
            "Shared",
            STRASSE,
            "x or y",
            UNICODE,
        ])
    );
    // Those starting with 'k' in any case, descending on the lowered name:
    // ki > kappa ('i' > 'a') > k_1 ('_') > k2 > k1.
    assert_eq!(
        ordered(ITEMS, "$filter=startswith(tolower(Name),'k')&$orderby=tolower(Name) desc"),
        strs(&["kI", "Kappa", "k_1", "k2", "k1"])
    );
}

/// Arithmetic as a key: `Index mod 3` descending, ties in Index order.
#[test]
fn index_mod_three_descending_groups_by_remainder() {
    let v = ok(&format!("{ITEMS}?$select=Name,Index&$orderby=Index mod 3 desc"));
    let index: Vec<u64> = field(&v, "Index").iter().map(|x| x.as_u64().unwrap()).collect();
    // Remainder 2: 2, 5, ..., 26; 1: 1, 4, ..., 25; 0: 3, 6, ..., 24.
    let mut expected: Vec<u64> = (2..=26).step_by(3).collect();
    expected.extend((1..=25).step_by(3));
    expected.extend((3..=24).step_by(3));
    assert_eq!(index, expected);
    // Two arithmetic keys with a filter: Level 0 elements of an odd Index,
    // by (Index mod 4) ascending then Index descending. Odd leaves: 3 k1,
    // 5 Shared, 7 l1, 11 loose, 15 padded, 17 Straße, 19 k_1, 21 null,
    // 23 R&D, 25 note. mod 4 = 1: 25, 21, 17, 5; mod 4 = 3: 23, 19, 15, 11,
    // 7, 3.
    assert_eq!(
        ordered(ITEMS, "$filter=Level eq 0 and Index mod 2 eq 1&$orderby=Index mod 4,Index desc"),
        strs(&["note", "null", STRASSE, "Shared", "R&D", "k_1", PADDED, "loose", "l1", "k1"])
    );
}

/// A boolean key (a lambda) sorts false before true.
#[test]
fn a_lambda_as_a_key_orders_false_before_true() {
    // Without parents (false) first, in Index order: the 16 roots; then the
    // 10 with a parent: Kappa, k1, k2, Shared, Lambda, l1, Deep, Deeper,
    // bottom, loose.
    assert_eq!(
        ordered(ITEMS, "$orderby=Parents/any()"),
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
            "Kappa",
            "k1",
            "k2",
            "Shared",
            "Lambda",
            "l1",
            "Deep",
            "Deeper",
            "bottom",
            "loose",
        ])
    );
    // Leaves only, true first, then two lambdas with a nested one as the
    // second key: under Offset Pair, or under a child of it (none), first:
    // k1, l1; then the rest with a parent: Shared, bottom, k2, loose; then
    // the leaf roots; each group by name.
    assert_eq!(
        ordered(
            ITEMS,
            "$filter=Level eq 0&$orderby=Parents/any(p: p/Name eq 'Offset Pair' or p/Parents/any(g: g/Name eq 'Offset Pair')) desc,Parents/any() desc,Name"
        ),
        strs(&[
            "k1",
            "l1",
            "Shared",
            "bottom",
            "k2",
            "loose",
            PADDED,
            "100",
            "O'Brien",
            "R&D",
            STRASSE,
            "a+b",
            "kI",
            "k_1",
            "memo A",
            "note",
            "null",
            "x or y",
            UNICODE,
        ])
    );
}

/// Ordinal (case-sensitive) ordering of names: spaces, digits, upper case,
/// lower case, then letters beyond ASCII.
#[test]
fn names_sort_ordinally_with_spaces_and_digits_first() {
    let all = strs(&[
        PADDED,
        "100",
        "Deep",
        "Deeper",
        "Kappa",
        "Lambda",
        "O'Brien",
        "Offset Pair",
        "Orphan Total",
        "R&D",
        "Root Sum",
        "Shared",
        STRASSE,
        "a+b",
        "bottom",
        "k1",
        "k2",
        "kI",
        "k_1",
        "l1",
        "loose",
        "memo A",
        "note",
        "null",
        "x or y",
        UNICODE,
    ]);
    assert_eq!(ordered(ITEMS, "$orderby=Name"), all);
    assert_eq!(ordered(ITEMS, "$orderby=Name asc"), all);
    let mut reversed = all.clone();
    reversed.reverse();
    assert_eq!(ordered(ITEMS, "$orderby=Name desc"), reversed);
    // The first four descending: Ünïcode-Ω, x or y, null, note. The
    // direction in upper case is taken (OData 4.01 keywords ignore case; the
    // reference server refuses `DESC` as an invalid order operator).
    assert_eq!(ordered(ITEMS, "$orderby=Name DESC&$top=4"), reversed[..4].to_vec());
    assert_eq!(ordered(ITEMS, "$orderby=Name Asc&$top=3"), all[..3].to_vec());
}

/// Pages of five, one after the other, add up to the unpaged result: with
/// no order, with an order, and with a filter and an order.
#[test]
fn pages_of_five_add_up_to_the_unpaged_result() {
    let pages = |options: &str| -> Vec<String> {
        let mut all = Vec::new();
        for skip in (0..30).step_by(5) {
            all.extend(ordered(ITEMS, &format!("{options}&$top=5&$skip={skip}")));
        }
        all
    };
    // No order: Index order.
    assert_eq!(pages("$count=false"), item_names());
    // By name descending: the reverse of the ordinal list.
    let by_name = ordered(ITEMS, "$orderby=Name desc");
    assert_eq!(by_name.len(), 26);
    assert_eq!(pages("$orderby=Name desc"), by_name);
    // Filter: a consolidation or a score set (7 + 8, Lambda in both: 14);
    // without an order they come in Index order.
    let filter = "Level gt 0 or Attributes/Score ne null";
    assert_eq!(
        pages(&format!("$filter={filter}")),
        strs(&[
            "Root Sum",
            "Kappa",
            "k1",
            "k2",
            "Shared",
            "Lambda",
            "l1",
            "Deep",
            "Deeper",
            "bottom",
            "Offset Pair",
            "Orphan Total",
            "O'Brien",
            UNICODE,
        ])
    );
    // Ordered by score descending, then name: the 8 scores, then the 6
    // consolidations without one by name.
    let expected = strs(&[
        "bottom",
        "l1",
        "O'Brien",
        "k1",
        "Shared",
        UNICODE,
        "Lambda",
        "k2",
        "Deep",
        "Deeper",
        "Kappa",
        "Offset Pair",
        "Orphan Total",
        "Root Sum",
    ]);
    let options = format!("$filter={filter}&$orderby=Attributes/Score desc,Name");
    assert_eq!(ordered(ITEMS, &options), expected);
    assert_eq!(pages(&options), expected);
}

/// `$count=true` counts every match, however few `$top` and `$skip` show.
#[test]
fn the_count_is_of_every_match_not_of_the_page() {
    // Unfiltered, the last page past the end: note and memo A of 26.
    let v = ok(&format!("{ITEMS}?$select=Name&$count=true&$top=3&$skip=24"));
    assert_eq!((names(&v), count(&v)), (strs(&["note", "memo A"]), Some(26)));
    // Level gt 0 (7: Root Sum, Kappa, Lambda, Deep, Deeper, Offset Pair,
    // Orphan Total), skip 3, take 2: Deep, Deeper.
    let v = ok(&format!("{ITEMS}?$select=Name&$count=true&$filter=Level gt 0&$top=2&$skip=3"));
    assert_eq!((names(&v), count(&v)), (strs(&["Deep", "Deeper"]), Some(7)));
    // Same with an order (Name desc: Root Sum, Orphan Total, Offset Pair,
    // Lambda, Kappa, Deeper, Deep): places 4 and 5.
    let v = ok(&format!("{ITEMS}?$select=Name&$count=true&$filter=Level gt 0&$orderby=Name desc&$top=2&$skip=3"));
    assert_eq!((names(&v), count(&v)), (strs(&["Lambda", "Kappa"]), Some(7)));
    // A filter with a nested lambda and a negation: leaves whose every parent
    // has a parent of its own (k1, l1 under Offset Pair fail; k2: Kappa >
    // Root Sum; Shared: Kappa, Lambda; bottom: Deeper > Deep; loose: Root
    // Sum has none, fails), not counting the roots (all() of nothing holds).
    let v = ok(&format!(
        "{ITEMS}?$select=Name&$count=true&$top=1&$filter={}",
        q("Level eq 0 and Parents/any() and Parents/all(p: p/Parents/any()) and not (Name eq 'zz')")
    ));
    assert_eq!((names(&v), count(&v)), (strs(&["k2"]), Some(3)));
}

/// `/$count` answers the number of matches as plain text, with a filter and
/// with a lambda filter.
#[test]
fn the_count_path_counts_the_filtered_matches_as_text() {
    let r = get_reply(&format!("{ITEMS}/$count?$filter=Level gt 0"));
    assert_eq!((r.status, r.text.trim()), (200, "7"));
    // Children of Kappa (k1, k2, Shared) or of Lambda (l1, Shared, Deep)
    // that have no components themselves: Deep is out; k1, k2, Shared, l1.
    let r = get_reply(&format!(
        "{ITEMS}/$count?$filter={}",
        q("Parents/any(p: p/Name eq 'Kappa' or p/Name eq 'Lambda') and not Components/any()")
    ));
    assert_eq!((r.status, r.text.trim()), (200, "4"));
    // $top and $orderby do not cut a count: all 26.
    let r = get_reply(&format!("{ITEMS}/$count?$top=2&$orderby=Name"));
    assert_eq!((r.status, r.text.trim()), (200, "26"));
    // A filter that keeps nothing: 0.
    let r = get_reply(&format!("{ITEMS}/$count?$filter=Level gt 4"));
    assert_eq!((r.status, r.text.trim()), (200, "0"));
}

/// `$top=0` with a count, `$skip` at and past the end, and a negative
/// `$top` (passed over, as on the reference server).
#[test]
fn empty_pages_and_negative_paging() {
    // The 7 consolidations (Type eq 3), none shown, all counted.
    let v = ok(&format!("{ITEMS}?$select=Name&$filter=Type eq 3&$orderby=Name&$top=0&$count=true"));
    assert_eq!((names(&v), count(&v)), (Vec::<String>::new(), Some(7)));
    for skip in [26, 27, 1000] {
        let v = ok(&format!("{ITEMS}?$select=Name&$skip={skip}&$count=true"));
        assert_eq!((names(&v), count(&v)), (Vec::<String>::new(), Some(26)), "skip {skip}");
    }
    // Skip 6 of the 7 consolidations, ordered by Level: Root Sum is last.
    assert_eq!(ordered(ITEMS, "$filter=Type eq 3&$orderby=Level&$skip=6&$top=5"), strs(&["Root Sum"]));
    // A negative $top is ignored: every consolidation, Index order.
    assert_eq!(
        ordered(ITEMS, "$filter=Type eq 3&$top=-1"),
        strs(&["Root Sum", "Kappa", "Lambda", "Deep", "Deeper", "Offset Pair", "Orphan Total"])
    );
    // With a count: all 26 shown and counted.
    let v = ok(&format!("{ITEMS}?$select=Name&$top=-3&$count=true"));
    assert_eq!((names(&v), count(&v)), (item_names(), Some(26)));
}

/// A negative `$skip` is not passed over on the reference server: it skips
/// everything (an empty page; the count still counts every match), alone, with
/// `$top` and with a negative `$top`. The docs and the source say negative
/// paging is ignored "as on the reference server", which holds for `$top`
/// only.
#[test]
fn a_negative_skip_gives_an_empty_page_as_on_the_reference() {
    assert_eq!(ordered(ITEMS, "$skip=-5"), Vec::<String>::new());
    assert_eq!(ordered(ITEMS, "$skip=-5&$top=3"), Vec::<String>::new());
    assert_eq!(ordered(ITEMS, "$filter=Type eq 3&$top=-1&$skip=-5"), Vec::<String>::new());
    let v = ok(&format!("{ITEMS}?$select=Name&$skip=-1&$count=true"));
    assert_eq!((names(&v), count(&v)), (Vec::<String>::new(), Some(26)));
}

/// `$filter`, `$orderby`, `$skip`, `$top` and `$count` inside `$expand`
/// give what the same options give at the top level.
#[test]
fn paging_inside_an_expansion_matches_the_top_level() {
    let options = "$filter=Level eq 0;$orderby=length(Name) desc,Name;$skip=2;$top=4;$count=true";
    let nested = ok(&format!("{ITEM_HIERARCHY}?$select=Name&$expand=Elements($select=Name;{})", q(options)));
    let top = ok(&format!("{ITEMS}?$select=Name&{}", options.replace(';', "&")));
    // Leaves by length descending: padded (10), Ünïcode-Ω (9), O'Brien (7),
    // then the sixes Shared, Straße, bottom, memo A, x or y: skip 2, take 4.
    let expected = strs(&["O'Brien", "Shared", STRASSE, "bottom"]);
    assert_eq!(names(&top), expected);
    assert_eq!(count(&top), Some(19));
    assert_eq!(names_of(&nested["Elements"]), expected);
    assert_eq!(nested["Elements@odata.count"].as_u64(), Some(19));
    // Two levels: the Qx dimensions by name descending, each with only the
    // hierarchies that are Void, start with Qx or hold a space, by name.
    let v = ok(&format!(
        "Dimensions?$select=Name&$filter=startswith(Name,'Qx')&$orderby=Name desc&$expand=Hierarchies({})",
        q("$select=Name;$filter=Name eq 'Void' or startswith(Name,'Qx') or contains(Name,' ');$orderby=Name")
    ));
    assert_eq!(names(&v), strs(&["QxWhen", "QxMeasure", "QxItem", "QxEmpty"]));
    let dims = v["value"].as_array().unwrap();
    assert_eq!(names_of(&dims[2]["Hierarchies"]), strs(&["Alt Path", "QxItem", "Void"]));
    assert_eq!(names_of(&dims[0]["Hierarchies"]), strs(&["QxWhen"]));
    assert_eq!(names_of(&dims[1]["Hierarchies"]), strs(&["QxMeasure"]));
    assert_eq!(names_of(&dims[3]["Hierarchies"]), strs(&["QxEmpty"]));
}

/// Edges by weight, then by component (and parent for the one tie).
#[test]
fn edges_order_by_weight_then_component_name() {
    let v = ok(&format!("{ITEM_EDGES}?$select=ParentName,ComponentName&$orderby=Weight,ComponentName,ParentName"));
    let pairs: Vec<(String, String)> = v["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["ParentName"].as_str().unwrap().into(), e["ComponentName"].as_str().unwrap().into()))
        .collect();
    let p = |a: &str, b: &str| (a.to_string(), b.to_string());
    // -1: l1 under Lambda and under Offset Pair; 0: bottom; 0.5: Shared under
    // Kappa; 1: by component Deep, Deeper, Kappa, Lambda, Shared (Lambda),
    // k1 (Kappa, Offset Pair), loose; 2: k2.
    assert_eq!(
        pairs,
        vec![
            p("Lambda", "l1"),
            p("Offset Pair", "l1"),
            p("Deeper", "bottom"),
            p("Kappa", "Shared"),
            p("Lambda", "Deep"),
            p("Deep", "Deeper"),
            p("Root Sum", "Kappa"),
            p("Root Sum", "Lambda"),
            p("Lambda", "Shared"),
            p("Kappa", "k1"),
            p("Offset Pair", "k1"),
            p("Root Sum", "loose"),
            p("Kappa", "k2"),
        ]
    );
    // Weights other than 1, heaviest first, with a count: k2 (2), Shared
    // (0.5), bottom (0), then the two -1 edges; skip one, take three.
    let v = ok(&format!(
        "{ITEM_EDGES}?$select=ParentName,ComponentName&$filter=Weight ne 1&$orderby=Weight desc,ParentName&$skip=1&$top=3&$count=true"
    ));
    let components: Vec<String> = field(&v, "ComponentName").iter().map(|x| x.as_str().unwrap().to_string()).collect();
    assert_eq!(components, strs(&["Shared", "bottom", "l1"]));
    // The l1 edge shown is the one under Lambda (before Offset Pair).
    let parents: Vec<String> = field(&v, "ParentName").iter().map(|x| x.as_str().unwrap().to_string()).collect();
    assert_eq!(parents, strs(&["Kappa", "Deeper", "Lambda"]));
    assert_eq!(count(&v), Some(5));
}

/// Inside `ExecuteMDX`: the members of each tuple ordered by name, and the
/// cells ordered by value, paged.
#[test]
fn cellset_members_and_cells_follow_their_orderby() {
    // Rows: (k2, M01) and (Shared, M01); by Name 'M01' comes before both
    // (upper 'M' < lower 'k', 'M' < 'S').
    let v = mdx(
        "SELECT {[QxMeasure].[QxMeasure].[Units]} ON 0, \
         {CrossJoin({[QxItem].[QxItem].[k2], [QxItem].[QxItem].[Shared]}, {[QxWhen].[QxWhen].[M01]})} ON 1 FROM [QxSales]",
        "Axes($expand=Tuples($expand=Members($select=Name;$orderby=Name)))",
    );
    let tuples = v["Axes"][1]["Tuples"].as_array().unwrap();
    assert_eq!(tuples.len(), 2);
    assert_eq!(names_of(&tuples[0]["Members"]), strs(&["M01", "k2"]));
    assert_eq!(names_of(&tuples[1]["Members"]), strs(&["M01", "Shared"]));
    // Cells: k1 Units 10 (0), Price 2 (1), Revenue 20 (2); k2 Units 5 (3),
    // Price 3 (4), Revenue 15 (5). By value descending: 2, 5, 0, 3, 4, 1.
    let query = "SELECT {[QxMeasure].[QxMeasure].[Units], [QxMeasure].[QxMeasure].[Price], \
                 [QxMeasure].[QxMeasure].[Revenue]} ON 0, {[QxItem].[QxItem].[k1], [QxItem].[QxItem].[k2]} ON 1 \
                 FROM [QxSales] WHERE ([QxWhen].[QxWhen].[M01])";
    let ordinals = |v: &Value| -> Vec<u64> {
        v["Cells"].as_array().unwrap().iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect()
    };
    let v = mdx(query, "Cells($select=Ordinal,Value;$orderby=Value desc)");
    assert_eq!(ordinals(&v), [2, 5, 0, 3, 4, 1]);
    // Over 2, ascending: 3 (4), 5 (3), 10 (0), 15 (5), 20 (2); skip one,
    // take three: 3, 0, 5.
    let v = mdx(query, "Cells($select=Ordinal,Value;$filter=Value gt 2;$orderby=Value;$skip=1;$top=3)");
    assert_eq!(ordinals(&v), [3, 0, 5]);
}

/// A restricted user counts and pages only what they may read.
#[test]
fn a_restricted_user_pages_and_counts_only_their_elements() {
    // qx_ann reads Root Sum, Kappa, k1, k2, Shared, loose, O'Brien.
    let page = |options: &str| -> (Vec<String>, Option<u64>) {
        let (status, v) = get_as("qx_ann", &format!("{ITEMS}?$select=Name&$count=true&{options}"));
        assert_eq!(status, 200, "{options}: {v}");
        (names(&v), count(&v))
    };
    assert_eq!(page("$top=3&$skip=3"), (strs(&["k2", "Shared", "loose"]), Some(7)));
    // By name descending (lower case first): loose, k2, k1, Shared, Root Sum,
    // O'Brien, Kappa; in pages of three.
    let mut all = Vec::new();
    for skip in [0, 3, 6, 9] {
        let (names, count) = page(&format!("$orderby=Name desc&$top=3&$skip={skip}"));
        assert_eq!(count, Some(7));
        all.extend(names);
    }
    assert_eq!(all, strs(&["loose", "k2", "k1", "Shared", "Root Sum", "O'Brien", "Kappa"]));
    // With a filter: those of hers with a color (k1, k2, Shared, O'Brien,
    // Kappa), by color: Red (k2), blue, green, mixed, red (k1).
    assert_eq!(
        page("$filter=Attributes/Color ne null&$orderby=Attributes/Color"),
        (strs(&["k2", "Shared", "O'Brien", "Kappa", "k1"]), Some(5))
    );
    let r = send_as("qx_ann", "GET", &format!("{ITEMS}/$count"), None);
    assert_eq!((r.status, r.text.trim()), (200, "7"));
}

/// An unknown property as an order key is a 400 (one match or several); a
/// direction that is not asc or desc is a syntax error; arithmetic on an
/// unset attribute is invalid where evaluated; an order over a filter that
/// keeps nothing is an empty, counted page.
#[test]
fn order_key_errors_and_an_ordered_page_of_nothing() {
    let r = get_reply(&format!("{ITEMS}?$select=Name&$filter=Level gt 0&$orderby=Name,NoSuchThing desc"));
    assert_eq!((r.status, r.code(), r.message()), (400, "278", "The request is not valid."));
    // One match (nothing to compare it with): still refused.
    let r = get_reply(&format!("{ITEMS}?$select=Name&$filter=Name eq 'k1'&$orderby=NoSuchThing"));
    assert_eq!((r.status, r.code()), (400, "278"));
    // An order over a filter that keeps nothing, with paging: empty, count 0.
    let v = ok(&format!(
        "{ITEMS}?$select=Name&$filter=Level gt 0 and Parents/any() and not Components/any()&$orderby=Name desc&$top=3&$skip=1&$count=true"
    ));
    assert_eq!((names(&v), count(&v)), (Vec::<String>::new(), Some(0)));
    // 'sideways' is no direction.
    let r = get_reply(&format!("{ITEMS}?$select=Name&$orderby=Name sideways"));
    assert_eq!((r.status, r.code()), (400, "278"));
    // Arithmetic on an unset score as a key: invalid where evaluated.
    let r = get_reply(&format!("{ITEMS}?$select=Name&$orderby=Attributes/Score add 1"));
    assert_eq!((r.status, r.code(), r.message()), (400, "278", "The request is not valid."));
    // Only the scored elements: every key evaluates, Score + 1 ascending.
    assert_eq!(
        ordered(ITEMS, "$filter=Attributes/Score ne null&$orderby=Attributes/Score add 1&$top=3"),
        strs(&["k2", "Lambda", UNICODE])
    );
}

/// An unknown property in `$orderby` is refused even when the filter keeps
/// nothing (no key is ever evaluated): the reference server checks the
/// property when it reads the option and answers 400 code 278.
#[test]
fn an_unknown_order_key_is_refused_even_when_nothing_matches() {
    let r = get_reply(&format!("{ITEMS}?$select=Name&$filter=Name eq 'nope'&$orderby=NoSuchThing&$count=true"));
    assert_eq!((r.status, r.code()), (400, "278"));
    let r = get_reply(&format!("{ITEMS}?$select=Name&$filter=Level gt 4&$orderby=Name,NoSuchThing desc&$top=1"));
    assert_eq!((r.status, r.code()), (400, "278"));
}

/// Under a lambda filter, a lambda key descending then the name, paged:
/// the pages join up to the whole order and each carries the full count.
#[test]
fn pages_ordered_by_a_lambda_key_under_a_lambda_filter() {
    // The ten with a consolidated parent (every parent is one): Kappa, k1,
    // k2, Shared, Lambda, l1, Deep, Deeper, bottom, loose. Under Offset Pair
    // (true, first descending): k1, l1; then the rest by code point, upper
    // case first and `Deep` before `Deeper`.
    let options = "$filter=Parents/any(p: p/Type eq 3)&$orderby=Parents/any(p: p/Name eq 'Offset Pair') desc,Name";
    let whole = strs(&["k1", "l1", "Deep", "Deeper", "Kappa", "Lambda", "Shared", "bottom", "k2", "loose"]);
    assert_eq!(ordered(ITEMS, options), whole);
    let mut joined = Vec::new();
    for skip in [0, 4, 8] {
        let body = ok(&format!("{ITEMS}?$select=Name&{options}&$skip={skip}&$top=4&$count=true"));
        assert_eq!(count(&body), Some(10), "skip {skip}");
        joined.extend(names(&body));
    }
    assert_eq!(joined, whole);
    // Ascending: false first, so k1 and l1 come last.
    let ascending = "$filter=Parents/any(p: p/Type eq 3)&$orderby=Parents/any(p: p/Name eq 'Offset Pair'),Name&$top=3";
    assert_eq!(ordered(ITEMS, &format!("{ascending}&$skip=7")), ["loose", "k1", "l1"]);
}
