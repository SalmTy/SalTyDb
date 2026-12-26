//! Security cubes whose cells cannot be worked out: a rule that goes round
//! in a circle, that reads a cube that is gone, that no longer compiles. A
//! right that cannot be told is none: the cell is hidden and not written,
//! the feature is refused, the lock holds.

use super::*;

const SEC: &str = "%7DCellSecurity_C";

/// Sets rules that compile.
#[track_caller]
fn rules(s: &Server, cube: &str, text: &str) {
    broken_rules(s, cube, text, false);
}

/// Sets rules, and sees that they compile or do not.
#[track_caller]
fn broken_rules(s: &Server, cube: &str, text: &str, broken: bool) {
    admin(s, "PATCH", &format!("Cubes('{cube}')"), json!({ "Rules": text }));
    let errors = admin(s, "POST", &format!("Cubes('{cube}')/{SCHEMA_ALIAS}.CheckRules"), json!({})).body;
    assert_eq!(!errors["value"].as_array().unwrap().is_empty(), broken, "{cube}: {text}: {errors}");
}

fn auth(user: &str) -> String {
    basic(user, if user == "Admin" { ADMIN_PASSWORD } else { "pw" })
}

/// Cube C of A x M with a = 1, b = 2, c = 3 at v, and a cell security
/// cube of A x }Groups.
fn secured_cells() -> Server {
    let s = guarded();
    for (at, v) in [("a", 1), ("b", 2), ("c", 3)] {
        admin(&s, "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update"), update(at, "v", v));
    }
    admin(&s, "POST", "Cubes", cube("}CellSecurity_C", &["A", "}Groups"]));
    s
}

/// The values of v at a, b and c as a user reads them.
fn row(s: &Server, user: &str) -> Vec<Value> {
    values_at(
        s,
        "",
        &[("Authorization", &auth(user))],
        "SELECT {[A].[A].[a],[A].[A].[b],[A].[A].[c]} ON 0 FROM [C] WHERE ([M].[M].[v])",
    )
}

/// The status and code a write of v at `at` is answered with.
fn write(s: &Server, user: &str, at: &str) -> u16 {
    s.by(user, "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update"), update(at, "v", 9)).status
}

/// Cell security given by rules that cannot be worked out at some cells:
/// those are `NONE` for the user (no value shown, not written), those the
/// rules can tell are what they say, those they say nothing of are open;
/// another group's right still counts.
#[test]
fn a_cell_whose_right_cannot_be_worked_out_is_hidden() {
    let s = secured_cells();
    admin(&s, "POST", "Cubes", cube("Gone", &["A", "M"]));
    let null = Value::Null;
    for (what, rule) in [
        ("itself", "['a'] = S: DB('}CellSecurity_C', 'a', 'G1');"),
        (
            "round two cells",
            "['a'] = S: DB('}CellSecurity_C', 'c', 'G1'); ['c'] = S: DB('}CellSecurity_C', 'a', 'G1');",
        ),
        ("in a condition", "['a'] = S: IF(DB('}CellSecurity_C', 'a', 'G1') @= 'NONE', 'NONE', '');"),
        ("a number round itself", "['a'] = S: IF(DB('C', 'a', 'w') > 0, 'NONE', '');"),
        ("a cube that is not there", "['a'] = S: DB('Gone' | 'r', 'a', 'v');"),
    ] {
        rules(&s, "C", "['w'] = N: ['w'] + 1;");
        rules(&s, SEC, &format!("{rule} ['b'] = S: 'READ';"));
        let c = if what == "round two cells" { null.clone() } else { json!(3) };
        assert_eq!(row(&s, "u1"), [null.clone(), json!(2), c], "{what}");
        assert_eq!(write(&s, "u1", "a"), 400, "{what}: written");
        assert_eq!(write(&s, "u1", "b"), 400, "{what}: b is read only");
        // The administrator reads and writes it.
        assert_eq!(row(&s, "Admin"), [json!(1), json!(2), json!(3)], "{what}");
    }
    // Two groups: the right the other one is given counts.
    rules(&s, SEC, "['a', 'G1'] = S: DB('}CellSecurity_C', 'a', 'G1'); ['a', 'G2'] = S: 'READ';");
    add_user(&s, "u3", &["G1", "G2"]);
    assert_eq!(row(&s, "u1")[0], null);
    assert_eq!(row(&s, "u2")[0], json!(1));
    assert_eq!(row(&s, "u3")[0], json!(1));
}

/// Rules of a cell security cube that compiled when they were written and
/// do not any more (an element they name was deleted): no cell is told
/// open for it, and all are as before once they compile again.
#[test]
fn cell_security_whose_rules_do_not_compile_hides_every_cell() {
    let s = secured_cells();
    let rule = "['b'] = S: 'NONE'; ['c'] = S: 'READ';";
    rules(&s, SEC, rule);
    assert_eq!(row(&s, "u1"), [json!(1), Value::Null, json!(3)]);
    broken_rules(&s, SEC, "['b'] = S: 'NONE'; ['nowhere'] = S: 'READ';", true);
    assert_eq!(row(&s, "u1"), [Value::Null, Value::Null, Value::Null]);
    assert_eq!(write(&s, "u1", "a"), 400);
    assert_eq!(row(&s, "Admin"), [json!(1), json!(2), json!(3)]);
    rules(&s, SEC, rule);
    assert_eq!(row(&s, "u1"), [json!(1), Value::Null, json!(3)]);
    assert_eq!(write(&s, "u1", "a"), 204);
}

/// A capability whose cell cannot be worked out is refused, as one denied
/// is; another group's `GRANT` gives it.
#[test]
fn a_capability_that_cannot_be_worked_out_is_refused() {
    let s = guarded();
    let sandbox = |user: &str, name: &str| {
        let a = s.by(user, "POST", "Sandboxes", json!({ "Name": name }));
        assert!(a.status == 201 || a.text.contains("CapabilityDenied: UseSandbox"), "{} {}", a.status, a.text);
        a.status == 201
    };
    let capabilities = "%7DCapabilities";
    assert!(sandbox("u1", "S1"));
    for rule in [
        "['UseSandbox', 'EXECUTE', 'G1'] = S: DB('}Capabilities', 'UseSandbox', 'EXECUTE', 'G1');",
        "['UseSandbox', 'EXECUTE', 'G1'] = S: DB('Gone' | 'r', 'a');",
    ] {
        rules(&s, capabilities, rule);
        assert!(!sandbox("u1", "S2"), "{rule}");
        assert!(sandbox("Admin", &format!("S{}", rule.len())), "{rule}");
    }
    rules(
        &s,
        capabilities,
        "['UseSandbox', 'EXECUTE', 'G1'] = S: DB('Gone' | 'r', 'a'); ['UseSandbox', 'EXECUTE', 'G2'] = S: 'GRANT';",
    );
    assert!(!sandbox("u1", "S2"));
    add_user(&s, "u3", &["G1", "G2"]);
    assert!(sandbox("u3", "S3"), "granted to another of its groups");
    broken_rules(&s, capabilities, "['UseSandbox', 'EXECUTE', 'nowhere'] = S: 'DENY';", true);
    assert!(!sandbox("u1", "S2"), "rules that do not compile");
}

/// A security overlay whose cell cannot be worked out locks the cell.
#[test]
fn an_overlay_that_cannot_be_worked_out_locks_the_cell() {
    let s = guarded();
    admin(&s, "POST", "Dimensions", dimension("}SecurityOverlay", "OverlayData:S", ""));
    admin(&s, "POST", "Cubes", cube("}SecurityOverlayGlobal_C", &["A", "}SecurityOverlay"]));
    let overlay = "%7DSecurityOverlayGlobal_C";
    assert_eq!(write(&s, "u1", "a"), 204);
    rules(&s, overlay, "['b'] = S: '1';");
    assert_eq!((write(&s, "u1", "a"), write(&s, "u1", "b")), (204, 400));
    for rule in ["['a'] = S: DB('}SecurityOverlayGlobal_C', 'a', 'OverlayData');", "['a'] = S: DB('Gone' | 'r', 'a');"]
    {
        rules(&s, overlay, rule);
        assert_eq!((write(&s, "u1", "a"), write(&s, "u1", "b")), (400, 204), "{rule}");
        assert_eq!(write(&s, "Admin", "a"), 204);
    }
    broken_rules(&s, overlay, "['nowhere'] = S: '1';", true);
    assert_eq!((write(&s, "u1", "a"), write(&s, "u1", "b")), (400, 400), "rules that do not compile");
}

/// Element rights given by a rule that goes round in a circle are none,
/// asked element by element and of a whole listing.
#[test]
fn an_element_whose_right_cannot_be_worked_out_is_not_seen() {
    let s = guarded();
    let many: Vec<String> = (0..300).map(|i| format!("e{i}")).collect();
    admin(&s, "POST", "Dimensions", dimension("Big", &many.join(" "), ""));
    admin(&s, "POST", "Cubes", cube("}ElementSecurity_Big", &["Big", "}Groups"]));
    rules(
        &s,
        "%7DElementSecurity_Big",
        "['e207'] = S: IF(DB('}ElementSecurity_Big', 'e207', 'G1') @= 'NONE', 'NONE', 'READ'); ['G1'] = S: 'READ';",
    );
    let big = "Dimensions('Big')/Hierarchies('Big')/Elements";
    assert_eq!(s.by("u1", "GET", &format!("{big}('e6')?$select=Name"), Value::Null).status, 200);
    assert_eq!(s.by("u1", "GET", &format!("{big}('e207')?$select=Name"), Value::Null).status, 404);
    // (The listing asks of so many that they are read together, e207 by then.)
    let seen = names(&s.by("u1", "GET", &format!("{big}?$select=Name"), Value::Null).body);
    assert_eq!(seen.len(), 299);
    assert!(!seen.contains(&"e207".to_string()));
}

/// Cube Flags of A x K: `loop` goes round in a circle at a, and `hide` is
/// a number worked out from it.
fn flags(s: &Server) {
    admin(s, "POST", "Dimensions", dimension("K", "loop hide", ""));
    admin(s, "POST", "Cubes", cube("Flags", &["A", "K"]));
    rules(s, "Flags", "['a', 'loop'] = N: ['loop'] + 1; ['hide'] = N: IF(['loop'] > 0, 9, 5);");
}

/// A right that rests on a cell worked out from a circular one is none at
/// every cell that reads it and each time it is asked, not where it is
/// worked out first alone (the number in between is kept for the query, and
/// for those after it).
#[test]
fn a_right_that_rests_on_a_circular_cell_is_none_each_time() {
    let s = secured_cells();
    flags(&s);
    let hidden = "S: IF(DB('Flags', 'a', 'hide') > 5, 'NONE', '');";
    rules(&s, SEC, &format!("['a'] = {hidden} ['b'] = {hidden}"));
    let none = [Value::Null, Value::Null, json!(3)];
    for n in 0..4 {
        assert_eq!(row(&s, "u1"), none, "asked {n} times before");
        assert_eq!((write(&s, "u1", "a"), write(&s, "u1", "b")), (400, 400), "asked {n} times before");
    }
    // Read by the query itself before the right is asked for.
    rules(&s, "C", "['w'] = N: DB('Flags', !A, 'hide');");
    let q = "SELECT {[M].[M].[w],[M].[M].[v]} ON 0, {[A].[A].[a],[A].[A].[b],[A].[A].[c]} ON 1 FROM [C]";
    let got = values_at(&s, "", &[("Authorization", &auth("u1"))], q);
    assert_eq!(got, [Value::Null, Value::Null, Value::Null, Value::Null, json!(5), json!(3)]);
}

/// Cube Flags as `flags` makes it, with the total Rest of b and c beside
/// Tot: nothing beneath Rest goes round.
fn flags_and_totals(s: &Server) {
    flags(s);
    let rest = |path: &str, body: Value| admin(s, "POST", &format!("Dimensions('A')/Hierarchies('A')/{path}"), body);
    rest("Elements", json!({ "Name": "Rest", "Type": "Consolidated" }));
    for child in ["b", "c"] {
        rest("Edges", json!({ "ParentName": "Rest", "ComponentName": child, "Weight": 1 }));
    }
}

/// The figures of Flags under a total that a security rule may read.
const FIGURES: [&str; 5] = [
    "DB('Flags', '{}', 'hide')",
    "DB('Flags', '{}', 'loop')",
    "ConsolidatedMax(0, 'Flags', '{}', 'hide')",
    "ConsolidatedAvg(0, 'Flags', '{}', 'hide')",
    "ConsolidatedMax(0, 'Flags', '{}', 'loop')",
];

/// A right that reads a total with a cell without a value beneath it (a
/// circular one) is none, though the total shows a number, in a grid and
/// one by one, whoever asked for the total before; beside it one that reads
/// a total without such a cell is what its number says.
#[test]
fn a_right_that_rests_on_a_total_over_a_circular_cell_is_none_each_time() {
    let s = secured_cells();
    flags_and_totals(&s);
    let total = |of: &str| {
        let q = format!("SELECT {{[A].[A].[{of}]}} ON 0 FROM [Flags] WHERE ([K].[K].[hide])");
        values_at(&s, "", &[("Authorization", &auth("Admin"))], &q)
    };
    for (i, figure) in FIGURES.iter().enumerate() {
        // (Other rules each time: nothing is kept of the one before.)
        let low = 5 + i;
        rules(&s, "Flags", &format!("['a', 'loop'] = N: ['loop'] + 1; ['hide'] = N: IF(['loop'] > 0, 9, {low});"));
        let right = |of: &str| format!("S: IF({} > 100, 'NONE', 'WRITE');", figure.replace("{}", of));
        rules(&s, SEC, &format!("['a'] = {0} ['b'] = {0} ['c'] = {1}", right("Tot"), right("Rest")));
        if i % 2 == 0 {
            // (Read before: at a and b, less that at c; b and c under Rest.)
            assert_eq!((total("Tot"), total("Rest")), (vec![json!(low)], vec![json!(2 * low)]));
        }
        for n in 0..2 {
            let c = if n == 0 { json!(3) } else { json!(9) };
            assert_eq!(row(&s, "u1"), [Value::Null, Value::Null, c], "{figure}: asked {n} times before");
            assert_eq!([write(&s, "u1", "b"), write(&s, "u1", "c")], [400, 204], "{figure}: asked {n} times before");
        }
        assert_eq!(row(&s, "Admin"), [json!(1), json!(2), json!(9)]);
        admin(&s, "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update"), update("c", "v", 3));
    }
    // Another group's right counts.
    let closed = "S: IF(DB('Flags', 'Tot', 'hide') > 100, 'NONE', 'WRITE')";
    rules(&s, SEC, &format!("['a', 'G1'] = {closed}; ['a', 'G2'] = S: 'READ';"));
    add_user(&s, "u3", &["G1", "G2"]);
    assert_eq!(row(&s, "u1")[0], Value::Null);
    assert_eq!(row(&s, "u3")[0], json!(1));
}

/// An overlay that rests on such a total locks, and a capability is denied.
#[test]
fn an_overlay_and_a_capability_that_rest_on_a_total_over_a_circular_cell() {
    let s = guarded();
    flags_and_totals(&s);
    admin(&s, "POST", "Dimensions", dimension("}SecurityOverlay", "OverlayData:S", ""));
    admin(&s, "POST", "Cubes", cube("}SecurityOverlayGlobal_C", &["A", "}SecurityOverlay"]));
    for figure in FIGURES {
        let lock = |of: &str| format!("S: IF({} > 100, '1', '');", figure.replace("{}", of));
        rules(&s, "%7DSecurityOverlayGlobal_C", &format!("['a'] = {} ['b'] = {}", lock("Tot"), lock("Rest")));
        for _ in 0..2 {
            assert_eq!((write(&s, "u1", "a"), write(&s, "u1", "b")), (400, 204), "{figure}");
        }
        assert_eq!(write(&s, "Admin", "a"), 204);
        let grant = |of: &str| format!("S: IF({} > 100, 'DENY', 'GRANT');", figure.replace("{}", of));
        rules(
            &s,
            "%7DCapabilities",
            &format!(
                "['UseSandbox', 'EXECUTE', 'G1'] = {} ['UseSandbox', 'EXECUTE', 'G2'] = {}",
                grant("Tot"),
                grant("Rest")
            ),
        );
        for (user, made) in [("u1", 400), ("u2", 201), ("u1", 400)] {
            let a = s.by(user, "POST", "Sandboxes", json!({ "Name": "S" }));
            assert_eq!(a.status == 201, made == 201, "{figure}: {user}: {}", a.text);
            if made == 201 {
                assert!(s.by(user, "DELETE", "Sandboxes('S')", Value::Null).status < 300);
            }
        }
    }
}

/// A circle that is there in a sandbox alone, by a switch written in it:
/// the right is none in the sandbox and as the total says outside it, asked
/// in either first; and the other way round.
#[test]
fn a_right_over_a_total_is_a_sandboxs_own() {
    let s = secured_cells();
    flags_and_totals(&s);
    admin(&s, "POST", "Dimensions('K')/Hierarchies('K')/Elements", json!({ "Name": "on", "Type": "Numeric" }));
    rules(&s, "Flags", "['a', 'loop'] = N: IF(['on'] = 1, ['loop'], 1); ['hide'] = N: IF(['loop'] > 0, 9, 5);");
    rules(&s, SEC, "['a'] = S: IF(DB('Flags', 'Tot', 'hide') > 100, 'NONE', 'READ');");
    assert_eq!(s.by("u1", "POST", "Sandboxes", json!({ "Name": "S" })).status, 201);
    let shown = |inside: bool| {
        let query = if inside { "&!sandbox=S" } else { "" };
        let q = json!({ "MDX": "SELECT {[A].[A].[a]} ON 0 FROM [C] WHERE ([M].[M].[v])" });
        s.by("u1", "POST", &format!("ExecuteMDX?$expand=Cells($select=Value){query}"), q).body["Cells"][0]["Value"]
            .clone()
    };
    let switch = |inside: bool, on: u8| {
        let query = if inside { "?!sandbox=S" } else { "" };
        let a = s.by("u1", "POST", &format!("Cubes('Flags')/{SCHEMA_ALIAS}.Update{query}"), update("a", "on", on));
        assert_eq!(a.status, 204, "{}", a.text);
    };
    for first in [false, true] {
        for (base, own) in [(0, 1), (1, 0), (0, 0)] {
            switch(false, base);
            switch(true, own);
            for inside in [first, !first, first] {
                let circle = if inside { own } else { base } == 1;
                let want = if circle { Value::Null } else { json!(1) };
                assert_eq!(shown(inside), want, "inside {inside}, base {base}, own {own}");
            }
        }
    }
}

/// A rule of a cell security cube that names the group by its placeholder
/// (`!}Groups`) gives each group its own rights. (It did not compile, and
/// rules that do not compile hide every cell from everyone.)
#[test]
fn a_cell_right_by_the_groups_placeholder() {
    let s = secured_cells();
    for group in ["!}Groups", "! }groups ", "!'}Groups'"] {
        rules(
            &s,
            SEC,
            &format!(
                "['a'] = S: IF({group} @= 'G1', 'READ', 'NONE');\n['b'] = S: IF('G2' @= {group}, 'WRITE', 'NONE');"
            ),
        );
        assert_eq!(row(&s, "u1"), [json!(1), Value::Null, json!(3)], "{group}");
        assert_eq!(row(&s, "u2"), [Value::Null, json!(2), json!(3)], "{group}");
        let written = |user| ["a", "b"].map(|at| write(&s, user, at) < 300);
        assert_eq!((written("u1"), written("u2")), ([false, false], [false, true]), "{group}");
        admin(&s, "POST", &format!("Cubes('C')/{SCHEMA_ALIAS}.Update"), update("b", "v", 2));
    }
}

/// The same of an element security cube, with the element's placeholder
/// beside the group's.
#[test]
fn an_element_right_by_the_groups_placeholder() {
    let s = guarded();
    admin(&s, "POST", "Cubes", cube("}ElementSecurity_A", &["A", "}Groups"]));
    rules(
        &s,
        "%7DElementSecurity_A",
        "[] = S: IF(!A | !}Groups @= 'aG1' % !A | !}Groups @= 'bG2', 'NONE', IF(!}Groups @= 'G1', 'READ', 'WRITE'));",
    );
    let seen = |user| {
        let r = s.by(user, "GET", "Dimensions('A')/Hierarchies('A')/Elements?$select=Name", json!({}));
        assert_eq!(r.status, 200, "{}", r.text);
        r.body["value"].as_array().unwrap().iter().map(|e| e["Name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert_eq!(seen("u1"), ["Tot", "b", "c"]);
    assert_eq!(seen("u2"), ["Tot", "a", "c"]);
    assert_eq!((write(&s, "u1", "c") < 300, write(&s, "u2", "c") < 300), (false, true));
}
