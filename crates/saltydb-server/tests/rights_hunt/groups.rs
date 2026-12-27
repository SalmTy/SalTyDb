//! How a user's right is put together: from their groups, from the cube,
//! the elements and the cell, from what is stored and what rules give, for
//! one cell and for thousands, under any spelling of a name.

use super::kit::*;
use serde_json::{json, Value};

/// The level's rank as `docs/security.md` orders them, blank and unknown
/// words no right.
fn rank(level: &str) -> i32 {
    ["READ", "WRITE", "RESERVE", "LOCK", "ADMIN"].iter().position(|l| *l == level).map_or(0, |i| i as i32 + 1)
}

const READ: i32 = 1;
const WRITE: i32 = 2;

/// Writes many cells at once, as an administrator.
#[track_caller]
fn fill(s: &Server, cube: &str, cells: Vec<(Vec<String>, Value)>) {
    let updates: Vec<Value> = cells.into_iter().map(|(t, v)| json!({ "Tuple": t, "Value": v })).collect();
    s.admin("POST", &act(&at_cube(cube), "UpdateCells"), json!({ "Updates": updates }));
}

fn at(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

/// The names on an axis, and each cell's value and `Updateable`.
#[track_caller]
fn grid_of(r: &Answer) -> (Vec<String>, Vec<(Value, u64)>) {
    assert_eq!(r.status, 201, "{}", r.text);
    let rows = r.body["Axes"][0]["Tuples"].as_array().unwrap().iter().map(|t| names(&t["Members"]).join("|")).collect();
    let cells = r.body["Cells"].as_array().unwrap();
    (rows, cells.iter().map(|c| (c["Value"].clone(), c["Updateable"].as_u64().unwrap())).collect())
}

const SHOWN: &str = "$expand=Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Value,Updateable)";

/// Whether the caller may not write the cell (`docs/rest-api.md`).
fn read_only(updateable: u64) -> bool {
    updateable & 1 == 1
}

// ----- the whole table -----

const LEVELS: [&str; 8] = ["", "NONE", "READ", "WRITE", "RESERVE", "LOCK", "ADMIN", "-"];

#[test]
fn a_cell_is_read_and_written_as_the_cube_the_element_and_the_cell_allow() {
    // Eight cubes of the same dimensions. The right of G1 on cube, element
    // and cell n is LEVELS[n], that of G2 LEVELS[(3n + 1) % 8]; `-` is not
    // written at all.
    let s = Server::start(&["db"], |_| {});
    let elements: Vec<String> = (0..8).map(|i| format!("e{i}")).collect();
    let measures: Vec<String> = (0..8).map(|i| format!("m{i}")).collect();
    s.dim("E", &elements.join(" "), "");
    s.dim("N", &measures.join(" "), "");
    s.group("G1");
    s.group("G2");
    let users: [(&str, &[usize]); 4] = [("none", &[]), ("one", &[0]), ("two", &[1]), ("both", &[0, 1])];
    for (user, groups) in users {
        s.user(user, &groups.iter().map(|g| ["G1", "G2"][*g]).collect::<Vec<_>>());
    }
    let level = |group: usize, n: usize| LEVELS[if group == 0 { n } else { (3 * n + 1) % 8 }];
    let written = |of: &dyn Fn(usize) -> Vec<String>| -> Vec<(Vec<String>, Value)> {
        (0..16)
            .filter(|i| level(i % 2, i / 2) != "-")
            .map(|i| ([of(i / 2), at(&[["G1", "G2"][i % 2]])].concat(), json!(level(i % 2, i / 2))))
            .collect()
    };
    s.cube("}CubeSecurity", &["}Cubes", "}Groups"]);
    s.cube("}ElementSecurity_E", &["E", "}Groups"]);
    for c in 0..8 {
        s.cube(&format!("K{c}"), &["E", "N"]);
        s.cube(&format!("}}CellSecurity_K{c}"), &["E", "N", "}Groups"]);
        let values = (0..64).map(|i| (at(&[&elements[i / 8], &measures[i % 8]]), json!(100 + i)));
        fill(&s, &format!("K{c}"), values.collect());
        // (Cell (e, m) has the right of number e + m.)
        let rights = (0..8).flat_map(|e| written(&|n| at(&[&elements[e], &measures[(n + 8 - e) % 8]])));
        fill(&s, &format!("}}CellSecurity_K{c}"), rights.collect());
    }
    fill(&s, "}CubeSecurity", written(&|n| vec![format!("K{n}")]));
    fill(&s, "}ElementSecurity_E", written(&|n| at(&[&elements[n]])));

    let best = |groups: &[usize], n: usize| groups.iter().map(|g| rank(level(*g, n))).max().unwrap_or(0);
    let cell = |groups: &[usize], n: usize| {
        let entries = groups.iter().map(|g| level(*g, n)).filter(|l| !["", "-"].contains(l));
        entries.map(rank).max().unwrap_or(i32::MAX)
    };
    let mut let_through = 0;
    for (user, groups) in users {
        for c in 0..8 {
            let cube = best(groups, c);
            let q = format!("SELECT {{[E].[E].Members}} * {{[N].[N].Members}} ON 0 FROM [K{c}]");
            let r = s.mdx(user, SHOWN, &q);
            if cube < READ {
                r.refused(400, "65");
                s.write(user, &format!("K{c}"), &["e0", "m0"], 1).refused(404, "278");
                continue;
            }
            let (rows, cells) = grid_of(&r);
            let seen: Vec<usize> = (0..8).filter(|e| best(groups, *e) >= READ).collect();
            let wanted: Vec<String> =
                seen.iter().flat_map(|e| measures.iter().map(move |m| format!("e{e}|{m}"))).collect();
            assert_eq!(rows, wanted, "{user}, K{c}");
            for (i, (value, updateable)) in cells.iter().enumerate() {
                let (e, m) = (seen[i / 8], i % 8);
                let right = cell(groups, (e + m) % 8);
                let what = format!("{user}, K{c}, e{e}, m{m}");
                let shown = if right >= READ { json!(100 + e * 8 + m) } else { Value::Null };
                assert_eq!(*value, shown, "{what}");
                let may_write = cube.min(best(groups, e)).min(right) >= WRITE;
                assert_eq!(!read_only(*updateable), may_write, "{what}");
                if (e + m + c).is_multiple_of(4) {
                    let w =
                        s.write(user, &format!("K{c}"), &[&elements[e], &measures[m]], 100 + e as i32 * 8 + m as i32);
                    assert_eq!(w.status, if may_write { 204 } else { 400 }, "{what}: {}", w.text);
                    let_through += usize::from(may_write);
                }
            }
            for hidden in (0..8).filter(|e| !seen.contains(e)) {
                let w = s.write(user, &format!("K{c}"), &[&elements[hidden], "m0"], 1);
                assert!(w.status >= 400, "{user}, K{c}, e{hidden}: {}", w.text);
            }
        }
    }
    assert!(let_through > 20, "{let_through} writes were let through");
}

// ----- groups -----

#[test]
fn a_user_in_no_group_has_what_is_open_and_nothing_once_it_is_closed() {
    let s = started();
    s.attribute("A", "Note", "String");
    s.user("loner", &[]);
    // No security cube: every cube is open, a control cube to read.
    assert_eq!(s.cell_of("loner", "C", &[("A", "a"), ("M", "v")]), 10);
    s.write("loner", "C", &["a", "v"], 11).ok();
    s.write("loner", "}ElementAttributes_A", &["a", "Note"], "x").refused(400, "285");
    s.rights("}CubeSecurity", "G1", "C:READ");
    assert_eq!(s.names("loner", "Cubes"), Vec::<String>::new());
    s.get("loner", "Cubes('C')").refused(404, "278");
    s.mdx("loner", "", "SELECT {[M].[M].[v]} ON 0 FROM [C]").refused(400, "65");
    s.write("loner", "C", &["a", "v"], 12).refused(404, "278");
    assert_eq!(s.cell_of("u1", "C", &[("A", "a"), ("M", "v")]), 11);
}

#[test]
fn users_with_an_element_each_see_their_own_in_turns() {
    let s = Server::start(&["db"], |_| {});
    let n = 10;
    let names: Vec<String> = (0..n * 4).map(|i| format!("e{i}")).collect();
    s.dim("E", &format!("All:C {}", names.join(" ")), &names.iter().map(|e| format!("All>{e} ")).collect::<String>());
    s.dim("M", "v", "");
    s.cube("K", &["E", "M"]);
    fill(&s, "K", names.iter().enumerate().map(|(i, e)| (at(&[e, "v"]), json!(i + 1))).collect());
    s.cube("}ElementSecurity_E", &["E", "}Groups"]);
    for i in 0..n {
        s.group(&format!("g{i}"));
        s.user(&format!("w{i}"), &[&format!("g{i}")]);
    }
    fill(&s, "}ElementSecurity_E", (0..n).map(|i| (at(&[&names[i * 3], &format!("g{i}")]), json!("WRITE"))).collect());
    for round in 0..2 {
        for i in (0..n).rev() {
            let (user, own) = (format!("w{i}"), &names[i * 3]);
            assert_eq!(s.names(&user, &format!("{}/Elements", hier("E"))), [own.as_str()], "{user}, round {round}");
            let r = s.mdx(&user, SHOWN, "SELECT {[E].[E].Members} ON 0 FROM [K]");
            assert_eq!(grid_of(&r), (vec![own.clone()], vec![(json!(i * 3 + 1), 258)]), "{user}, round {round}");
            let next = &names[(i + 1) % n * 3];
            s.write(&user, "K", &[next, "v"], 1).refused(404, "278");
        }
    }
}

#[test]
fn the_last_of_many_groups_gives_as_much_as_the_first() {
    let s = started();
    // Three hundred groups that read a; the last of them writes it, by
    // element and by cell security.
    s.elements("A", "G1", "b:WRITE");
    s.cells("G1", &[("b", "v", "WRITE")]);
    s.run("i = 1; WHILE(i <= 300); AddGroup('g' | NumberToString(i)); i = i + 1; END;");
    let groups: Vec<String> = (1..=300).map(|i| format!("g{i}")).collect();
    fill(&s, "}ClientGroups", groups.iter().map(|g| (at(&["u1", g]), json!(g))).collect());
    fill(&s, "}ElementSecurity_A", groups.iter().map(|g| (at(&["a", g]), json!("READ"))).collect());
    fill(&s, "}CellSecurity_C", groups.iter().map(|g| (at(&["a", "v", g]), json!("READ"))).collect());
    let shown = |s: &Server| grid_of(&s.mdx("u1", SHOWN, "SELECT {[A].[A].Members} ON 0 FROM [C]"));
    let (rows, cells) = shown(&s);
    assert_eq!(rows, ["a", "b"]);
    assert_eq!(cells[0].0, 10);
    assert!(read_only(cells[0].1) && !read_only(cells[1].1), "{cells:?}");
    s.write("u1", "C", &["a", "v"], 1).refused(400, "149");
    s.put("}ElementSecurity_A", &["a", "g300"], "WRITE");
    assert!(read_only(shown(&s).1[0].1), "the cell is still to read");
    s.put("}CellSecurity_C", &["a", "v", "g300"], "WRITE");
    assert_eq!(shown(&s).1[0], (json!(10), 258));
    s.write("u1", "C", &["a", "v"], 11).ok();
}

#[test]
fn a_membership_is_one_thing_wherever_it_is_asked() {
    // (The cell of a member holds the group's name; any text a writer puts
    // there is one, a blank is none.)
    let s = started();
    s.group("G2");
    s.user("u2", &[]);
    s.rights("}CubeSecurity", "G2", "C:READ");
    let member = |text: &str| {
        s.put("}ClientGroups", &["u2", "G2"], text);
        let groups = s.names(ADMIN, "Users('u2')/Groups").contains(&"G2".to_string());
        let own = s.names("u2", "ActiveUser/Groups").contains(&"G2".to_string());
        let reads = s.get("u2", "Cubes('C')").status == 200;
        let review = s.admin("POST", "saltydb.AccessReview", json!({}));
        let users = review.body["Users"].as_array().unwrap();
        let reviewed = users.iter().find(|u| u["Name"] == "u2").unwrap();
        let listed = reviewed["Groups"].as_array().unwrap().contains(&json!("G2"));
        assert_eq!([groups, own, reads, listed, reviewed["Cubes"]["C"] == "READ"], [reads; 5], "{text:?}");
        reads
    };
    assert!(member("G2"));
    assert!(!member(""));
    assert!(member("g 2"));
    assert!(!member("  "));
}

// ----- the words of a right -----

#[test]
fn a_right_is_read_in_any_case_and_an_unknown_word_is_none() {
    let s = started();
    s.rights("}CubeSecurity", "G1", "C:ADMIN");
    let open = |level: &str| {
        s.put("}CubeSecurity", &["C", "G1"], level);
        match (s.get("u1", "Cubes('C')").status, s.write("u1", "C", &["a", "v"], 10).status) {
            (404, 404) => 0,
            (200, 400) => READ,
            (200, 204) => WRITE,
            other => panic!("{level:?}: {other:?}"),
        }
    };
    for (level, right) in [("Read", READ), ("  read ", READ), ("wRiTe", WRITE), ("Reserve", WRITE), ("lock", WRITE)] {
        assert_eq!(open(level), right, "{level:?}");
    }
    for unknown in ["none", "YES", "1", "READWRITE", "READ,WRITE", "RE AD", "W", "*"] {
        assert_eq!(open(unknown), 0, "{unknown:?}");
    }
}

#[test]
fn an_unknown_word_in_cell_security_closes_the_cell_and_a_blank_leaves_it_open() {
    let s = started();
    s.cells("G1", &[("a", "v", "YES"), ("b", "v", "   "), ("c", "v", "READ")]);
    let (_, cells) = grid_of(&s.mdx("u1", SHOWN, "SELECT {[A].[A].[a], [A].[A].[b], [A].[A].[c]} ON 0 FROM [C]"));
    assert_eq!(cells.iter().map(|c| c.0.clone()).collect::<Vec<_>>(), [Value::Null, json!(20), json!(40)]);
    assert_eq!(cells.iter().map(|c| read_only(c.1)).collect::<Vec<_>>(), [true, false, true]);
    s.write("u1", "C", &["a", "v"], 1).refused(400, "149");
    s.write("u1", "C", &["b", "v"], 21).ok();
}

// ----- rules -----

#[test]
fn rights_given_by_rules_are_the_same_one_by_one_and_all_at_once() {
    // G1's rights are a rule's, by an attribute; G2's are stored.
    let s = Server::start(&["db"], |_| {});
    let names: Vec<String> = (0..400).map(|i| format!("e{i}")).collect();
    s.dim("E", &names.join(" "), "");
    for g in ["G1", "G2"] {
        s.group(g);
    }
    s.user("ruled", &["G1"]);
    s.user("both", &["G1", "G2"]);
    s.attribute("E", "Open", "String");
    s.cube("}ElementSecurity_E", &["E", "}Groups"]);
    s.rules("}ElementSecurity_E", "['G1'] = S: IF(ATTRS('E', !E, 'Open') @= 'Y', 'READ', 'NONE');");
    let by_rule = |i: usize| i.is_multiple_of(7);
    let stored = |i: usize| i.is_multiple_of(5);
    let marked = |of: &dyn Fn(usize) -> bool, column: &str, text: &str| -> Vec<(Vec<String>, Value)> {
        (0..400).filter(|i| of(*i)).map(|i| (at(&[&names[i], column]), json!(text))).collect()
    };
    fill(&s, "}ElementAttributes_E", marked(&by_rule, "Open", "Y"));
    fill(&s, "}ElementSecurity_E", marked(&stored, "G2", "WRITE"));
    let wanted = |user: &str, i: usize| by_rule(i) || (user == "both" && stored(i));
    for user in ["ruled", "both"] {
        let all: Vec<String> = (0..400).filter(|i| wanted(user, *i)).map(|i| names[i].clone()).collect();
        assert_eq!(s.names(user, &format!("{}/Elements", hier("E"))), all, "{user}");
        assert_eq!(s.set(user, "{[E].[E].Members}"), all, "{user}");
        for i in (0..36).chain([343, 395, 399]) {
            let one = s.get(user, &format!("{}/Elements('{}')", hier("E"), names[i])).status;
            assert_eq!(one, if wanted(user, i) { 200 } else { 404 }, "{user}, {}", names[i]);
        }
    }
}

#[test]
fn a_rule_on_cell_security_joins_what_is_stored_for_another_group() {
    let s = started();
    s.group("G2");
    s.user("both", &["G1", "G2"]);
    s.cells("G2", &[("a", "v", "READ")]);
    s.rules("}CellSecurity_C", "['G1', 'v'] = S: IF(!A @= 'c', '', 'NONE');");
    let shown = |who: &str| {
        let q = "SELECT {[A].[A].[a], [A].[A].[b], [A].[A].[c]} ON 0 FROM [C] WHERE ([M].[M].[v])";
        grid_of(&s.mdx(who, SHOWN, q)).1.into_iter().map(|(v, u)| (v, read_only(u))).collect::<Vec<_>>()
    };
    // (Blank: no entry, so no restriction.)
    assert_eq!(shown("u1"), [(Value::Null, true), (Value::Null, true), (json!(40), false)]);
    assert_eq!(shown("both"), [(json!(10), true), (Value::Null, true), (json!(40), false)]);
    s.write("both", "C", &["a", "v"], 1).refused(400, "149");
    s.write("both", "C", &["a", "w"], 1).ok();
}

// ----- many cells, many entries -----

/// Cube `K` of 60 x 50, 1 + 50e + m at (e, m); the groups G1 and G2 have
/// NONE at every third and every fourth cell of the diagonals, READ at
/// others.
fn large() -> Server {
    let s = Server::start(&["db"], |_| {});
    let list = |c: char, n: usize| (0..n).map(|i| format!("{c}{i}")).collect::<Vec<_>>().join(" ");
    s.dim("E", &list('e', 60), "");
    s.dim("N", &list('n', 50), "");
    s.cube("K", &["E", "N"]);
    s.cube("}CellSecurity_K", &["E", "N", "}Groups"]);
    for (user, group) in [("one", "G1"), ("two", "G2")] {
        s.group(group);
        s.user(user, &[group]);
    }
    let cells = || (0..60).flat_map(|e| (0..50).map(move |n| (e, n)));
    fill(&s, "K", cells().map(|(e, n)| (cell_at(e, n), json!(1 + 50 * e + n))).collect());
    let mut rights = Vec::new();
    for (g, group) in ["G1", "G2"].iter().enumerate() {
        for (e, n) in cells() {
            if let Some(level) = right_there(g, e, n) {
                rights.push(([cell_at(e, n), at(&[group])].concat(), json!(level)));
            }
        }
    }
    fill(&s, "}CellSecurity_K", rights);
    s
}

fn cell_at(e: usize, n: usize) -> Vec<String> {
    vec![format!("e{e}"), format!("n{n}")]
}

fn right_there(group: usize, e: usize, n: usize) -> Option<&'static str> {
    match (e + n) % (3 + group) {
        0 => Some("NONE"),
        1 => Some("READ"),
        _ => None,
    }
}

#[test]
fn a_grid_large_or_small_shows_each_group_its_own_cells() {
    let s = large();
    let check = |g: usize, e: std::ops::Range<usize>, n: std::ops::Range<usize>| {
        let set = |c: char, r: &std::ops::Range<usize>| {
            r.clone().map(|i| format!("[{0}].[{0}].[{1}{i}]", c.to_uppercase(), c)).collect::<Vec<_>>().join(",")
        };
        let q = format!("SELECT {{{}}} * {{{}}} ON 0 FROM [K]", set('e', &e), set('n', &n));
        let (_, cells) = grid_of(&s.mdx(["one", "two"][g], SHOWN, &q));
        for (i, (value, updateable)) in cells.iter().enumerate() {
            let (e, n) = (e.start + i / n.len(), n.start + i % n.len());
            let right = right_there(g, e, n);
            let shown = if right == Some("NONE") { Value::Null } else { json!(1 + 50 * e + n) };
            assert_eq!((value, read_only(*updateable)), (&shown, right.is_some()), "group {g}, e{e}, n{n}");
        }
    };
    for round in 0..2 {
        for g in [0, 1] {
            check(g, 17..19, 30..33);
            check(g, 0..60, 0..50);
            check(1 - g, 40..49, round..20);
        }
    }
}

#[test]
fn a_right_written_between_two_large_queries_is_seen_by_the_second() {
    let s = large();
    let all = "SELECT {[E].[E].Members} * {[N].[N].Members} ON 0 FROM [K]";
    let first = |who: &str| s.grid(who, all)[0].clone();
    assert_eq!([first("one"), first("two")], [Value::Null, Value::Null]);
    s.put("}CellSecurity_K", &["e0", "n0", "G1"], "READ");
    assert_eq!([first("one"), first("two")], [json!(1), Value::Null]);
    s.put("}CellSecurity_K", &["e0", "n0", "G2"], "");
    assert_eq!([first("one"), first("two")], [json!(1), json!(1)]);
    s.put("}CellSecurity_K", &["e0", "n0", "G1"], "NONE");
    assert_eq!([first("one"), first("two")], [Value::Null, json!(1)]);
}

#[test]
fn a_large_grid_without_its_empty_rows_shows_hidden_cells_empty_and_no_hidden_row() {
    // Of 3,000 rows every hundredth holds a value; of those, some are
    // hidden as elements and some as cells.
    let s = Server::start(&["db"], |_| {});
    let names: Vec<String> = (0..3000).map(|i| format!("r{i}")).collect();
    s.dim("R", &names.join(" "), "");
    s.dim("M", "v w", "");
    s.cube("K", &["R", "M"]);
    s.group("G1");
    s.user("u1", &["G1"]);
    let full: Vec<usize> = (0..3000).step_by(100).collect();
    fill(&s, "K", full.iter().map(|i| (at(&[&names[*i], "v"]), json!(i + 1))).collect());
    let no_row = |i: usize| i.is_multiple_of(300);
    let no_value = |i: usize| i.is_multiple_of(400);
    s.cube("}ElementSecurity_R", &["R", "}Groups"]);
    let rights = (0..3000).filter(|i| !no_row(*i)).map(|i| (at(&[&names[i], "G1"]), json!("READ")));
    fill(&s, "}ElementSecurity_R", rights.collect());
    s.cube("}CellSecurity_K", &["R", "M", "}Groups"]);
    let hidden = full.iter().filter(|i| no_value(**i)).map(|i| (at(&[&names[*i], "v", "G1"]), json!("NONE")));
    fill(&s, "}CellSecurity_K", hidden.collect());
    let shown = |who: &str, set: String| {
        let q = format!("SELECT NON EMPTY {{{set}}} ON 0 FROM [K] WHERE ([M].[M].[v])");
        let (rows, cells) = grid_of(&s.mdx(who, SHOWN, &q));
        rows.into_iter().zip(cells.into_iter().map(|c| c.0)).collect::<Vec<_>>()
    };
    let wanted: Vec<(String, Value)> = full
        .iter()
        .filter(|i| !no_row(**i))
        .map(|i| (names[*i].clone(), if no_value(*i) { Value::Null } else { json!(i + 1) }))
        .collect();
    let few = full.iter().map(|i| format!("[R].[R].[r{i}]")).collect::<Vec<_>>().join(",");
    assert_eq!(shown("u1", "[R].[R].Members".into()), wanted);
    assert_eq!(shown("u1", few), wanted);
    assert_eq!(shown(ADMIN, "[R].[R].Members".into()).len(), 30);
}

// ----- one answer by every road -----

#[test]
fn a_cell_to_read_is_written_by_no_road() {
    let s = started();
    s.cells("G1", &[("a", "v", "READ")]);
    s.by("u1", "POST", "Sandboxes", json!({ "Name": "mine" })).ok();
    let row = "SELECT {[A].[A].[a], [A].[A].[b]} ON 0 FROM [C]";
    let id = s.cellset("u1", row);
    let one = |e: &str| json!({ "Cells": [{ "Tuple": [e, "v"] }], "Value": 7 });
    let list = |e: &str| json!({ "Updates": [{ "Tuple": [e, "v"], "Value": 7 }] });
    let ordinal = |e: &str| json!([{ "Ordinal": usize::from(e == "b"), "Value": 7 }]);
    let update = act("Cubes('C')", "Update");
    let mut let_through = 0;
    for e in ["a", "b"] {
        let answers = [
            s.by("u1", "POST", &update, one(e)),
            s.by("u1", "POST", &act("Cubes('C')", "UpdateCells"), list(e)),
            s.by("u1", "POST", &format!("{update}?!sandbox=mine"), one(e)),
            s.by("u1", "PATCH", &format!("Cellsets('{id}')/Cells"), ordinal(e)),
            s.in_change_set("u1", "POST", &update, one(e)),
        ];
        for (i, r) in answers.iter().enumerate() {
            match e {
                "a" => assert_eq!((r.status, r.code()), (400, "149"), "road {i}: {}", r.text),
                _ => assert!(r.status < 300, "road {i}: {} {}", r.status, r.text),
            }
            let_through += usize::from(r.status < 300);
        }
    }
    assert_eq!((s.cell("a", "v"), s.cell("b", "v"), let_through), (json!(10), json!(7), 5));
}

#[test]
fn a_grid_is_the_same_in_a_sandbox_and_by_a_view() {
    let s = started();
    s.elements("A", "G1", "Tot:READ a:WRITE b:WRITE");
    s.cells("G1", &[("a", "v", "NONE"), ("b", "w", "READ")]);
    let q = "SELECT {[A].[A].Members} * {[M].[M].[v], [M].[M].[w]} ON 0 FROM [C]";
    s.by("u1", "POST", "Sandboxes", json!({ "Name": "mine" })).ok();
    s.admin("POST", "Cubes('C')/Views", {
        let kind = format!("#{}.MDXView", saltydb_server::compat::TYPE_NAMESPACE);
        json!({ "@odata.type": kind, "Name": "V", "MDX": q })
    });
    let plain = grid_of(&s.mdx("u1", SHOWN, q));
    assert_eq!(plain.0, ["Tot|v", "Tot|w", "a|v", "a|w", "b|v", "b|w"]);
    assert_eq!(
        plain.1.iter().map(|c| c.0.clone()).collect::<Vec<_>>()[..5],
        [json!(70), Value::Null, Value::Null, Value::Null, json!(20)]
    );
    let sandboxed = s.by("u1", "POST", &format!("ExecuteMDX?!sandbox=mine&{SHOWN}"), json!({ "MDX": q }));
    assert_eq!(grid_of(&sandboxed), plain);
    let view = format!("{}?{SHOWN}", act("Cubes('C')/Views('V')", "Execute"));
    assert_eq!(grid_of(&s.by("u1", "POST", &view, Value::Null)), plain);
    assert_eq!(grid_of(&s.by(ADMIN, "POST", &view, Value::Null)).0.len(), 8);
}

#[test]
fn a_view_run_by_two_users_in_turns_shows_each_their_own() {
    // The view's formula reads a cell of another cube, hidden from u1.
    let s = started();
    s.cube("D", &["A", "M"]);
    s.put("D", &["a", "v"], 777);
    s.cube("}CellSecurity_D", &["A", "M", "}Groups"]);
    s.put("}CellSecurity_D", &["a", "v", "G1"], "NONE");
    let q = "WITH MEMBER [M].[M].[f] AS [D].([A].[A].[a], [M].[M].[v]) SELECT {[M].[M].[f], [M].[M].[v]} ON 0 FROM [C] WHERE ([A].[A].[b])";
    let kind = format!("#{}.MDXView", saltydb_server::compat::TYPE_NAMESPACE);
    s.admin("POST", "Cubes('C')/Views", json!({ "@odata.type": kind, "Name": "V", "MDX": q }));
    let run = |who: &str| {
        let path = format!("{}?$expand=Cells($select=Value)", act("Cubes('C')/Views('V')", "Execute"));
        let r = s.by(who, "POST", &path, Value::Null);
        r.ok();
        [r.body["Cells"][0]["Value"].clone(), r.body["Cells"][1]["Value"].clone()]
    };
    for _ in 0..3 {
        assert_eq!(run(ADMIN), [json!(777), json!(20)]);
        assert_eq!(run("u1"), [Value::Null, json!(20)]);
    }
}

// ----- administrators of parts -----

#[test]
fn an_overlay_holds_a_data_administrator_and_no_administrator() {
    // (Whom element and cell security do not reach an overlay does.)
    let s = started();
    s.user("da", &["DataAdmin"]);
    s.cells("G1", &[("b", "v", "NONE")]);
    s.run("SecurityOverlayCreateGlobalDefault('C','1:1'); SecurityOverlayGlobalLockCell(1,'C','a','v');");
    for who in ["u1", "da"] {
        s.write(who, "C", &["a", "v"], 1).refused(400, "149");
        let (_, cells) = grid_of(&s.mdx(who, SHOWN, "SELECT {[A].[A].[a]} ON 0 FROM [C]"));
        assert_eq!((cells[0].0.clone(), read_only(cells[0].1)), (json!(10), true), "{who}");
    }
    s.write("da", "C", &["b", "v"], 21).ok();
    s.write(ADMIN, "C", &["a", "v"], 11).ok();
}

#[test]
fn an_administrator_of_data_and_of_security_does_both_and_writes_no_data() {
    let s = started();
    s.user("two", &["DataAdmin", "SecurityAdmin"]);
    s.rights("}CubeSecurity", "G1", "C:READ");
    s.by("two", "PATCH", "Cubes('C')", json!({ "Rules": "['w'] = N: 1;" })).ok();
    s.write("two", "}CubeSecurity", &["C", "G1"], "WRITE").ok();
    s.write("u1", "C", &["a", "v"], 11).ok();
    s.write("two", "C", &["a", "v"], 12).refused(400, "67");
    assert_eq!(s.cell("a", "v"), 11);
    s.by("two", "PATCH", "Users('Admin')", json!({ "FriendlyName": "x" })).refused(400, "63");
}

#[test]
fn an_operations_administrator_reads_no_cube_by_it() {
    let s = started();
    s.user("ops", &["OperationsAdmin"]);
    s.user("opsg", &["OperationsAdmin", "G1"]);
    s.rights("}CubeSecurity", "G1", "C:READ");
    s.elements("A", "G1", "a:READ");
    assert_eq!(s.names("ops", "Cubes"), Vec::<String>::new());
    s.mdx("ops", "", "SELECT {[M].[M].[v]} ON 0 FROM [C]").refused(400, "65");
    s.get("ops", "MessageLogEntries?$top=1").ok();
    assert_eq!(s.names("opsg", "Cubes"), ["C"]);
    assert_eq!(s.names("opsg", &format!("{}/Elements", hier("A"))), ["a"]);
    s.write("opsg", "C", &["a", "v"], 1).refused(400, "144");
}

// ----- a security cube made -----

#[test]
fn cube_security_closes_the_open_sessions_too_as_it_is_made() {
    let s = started();
    let id = s.cellset("u1", "SELECT {[A].[A].[a]} ON 0 FROM [C]");
    assert_eq!(s.names("u1", "Cubes('C')/Dimensions"), ["A", "M"]);
    s.cube("}CubeSecurity", &["}Cubes", "}Groups"]);
    s.get("u1", "Cubes('C')").refused(404, "278");
    let kept = s.by("u1", "PATCH", &format!("Cellsets('{id}')/Cells"), json!([{ "Ordinal": 0, "Value": 1 }]));
    assert!(kept.status >= 400, "{}", kept.text);
    assert_eq!(s.cell("a", "v"), 10);
    s.put("}CubeSecurity", &["C", "G1"], "WRITE");
    s.write("u1", "C", &["a", "v"], 11).ok();
}

#[test]
fn a_database_with_users_and_nothing_else_answers_all_the_same() {
    let s = Server::start(&["db"], |_| {});
    s.group("G1");
    s.user("u1", &["G1"]);
    for security in ["}CubeSecurity", "}DimensionSecurity", "}ProcessSecurity"] {
        let list = format!("{}s", security.trim_end_matches("Security")).replace("Processs", "Processes");
        s.cube(security, &[&list, "}Groups"]);
        for path in ["Cubes", "Dimensions", "Processes", "Chores", "ModelCubes()"] {
            let r = s.get("u1", path);
            assert_eq!(r.status, 200, "{path}: {}", r.text);
            let own: Vec<String> = names(&r.body["value"]).into_iter().filter(|n| !n.starts_with('}')).collect();
            assert_eq!(own, Vec::<String>::new(), "{path}");
        }
        s.mdx("u1", "", "SELECT {[A].[A].[a]} ON 0 FROM [C]").refused(400, "501");
        let review = s.admin("POST", "saltydb.AccessReview", json!({}));
        assert_eq!(review.body["Users"].as_array().unwrap().len(), 2, "{}", review.text);
        s.by("u1", "POST", "saltydb.AccessReview", json!({})).refused(400, "63");
    }
    assert_eq!(s.names("u1", "ActiveUser/Groups"), ["G1"]);
}
