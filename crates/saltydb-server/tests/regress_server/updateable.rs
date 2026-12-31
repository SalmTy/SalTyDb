//! `Updateable`, the bits that say what the reading user may do with a
//! cell (see `cellset::updateable`): every case as the reference server
//! gave it (probed), through a listing, the streamed writer
//! (`GetPartition`) and `$filter`, for an administrator and for a user with
//! read-only and hidden cells, with holds, a lock and data reservations.

use crate::*;

/// A writable leaf; with a picklist; a held leaf; a held consolidation.
const PLAIN: u64 = 0x102;
const LIST: u64 = 0x10A;
const HELD: u64 = 0x202;
const HELD_LIST: u64 = 0x20A;
const HELD_TOTAL: u64 = 0x802;
/// A rule's cell; a cell the user may not write; both; a calculated
/// member's cell.
const RULE: u64 = 0x1000_0104;
const READ: u64 = 0x1000_0101;
const READ_RULE: u64 = 0x1000_0105;
const CALC: u64 = 0x1000_0004;

/// Cube Q of R (r1..r4, rT = r1 + r2) and M: m1 plain, m2 a static
/// picklist of the attribute, m3 a rule, m4 a rule with a picklist, m5 a
/// picklist of the control cube at r1, m6 a dimension's, m7 a subset's,
/// mS text, mS2 text with a picklist, mS3 text of a rule, mT = m1 + m2,
/// mT2 = m1 with a picklist, mT3 = m1 + m5 of a consolidation rule. User
/// `u` (group G) may write the cube; of R it may read r2 only, not see r3;
/// cell security makes r1 m1, r1 m2 and r4 m3 read-only and hides r4 m1
/// and r4 m2. (As on the reference server when the probe ran.)
fn model() -> Server {
    let s = serve_secured();
    let ok = |method: &str, path: &str, body: Value| admin(&s, method, path, body);
    ok("POST", "Dimensions", dimension("R", "r1 r2 r3 r4 rT:C", "rT>r1 rT>r2"));
    ok(
        "POST",
        "Dimensions",
        dimension("M", "m1 m2 m3 m4 m5 m6 m7 mS:S mS2:S mS3:S mT:C mT2:C mT3:C", "mT>m1 mT>m2 mT2>m1 mT3>m1 mT3>m5"),
    );
    ok("POST", "Dimensions", dimension("}PickList", "Value:S", ""));
    ok("POST", "Cubes", cube("Q", &["R", "M"]));
    ok("POST", "Cubes", cube("}PickList_Q", &["R", "M", "}PickList"]));
    let put = |cube: &str, tuple: &[&str], value: Value| {
        ok(
            "POST",
            &format!("Cubes('{cube}')/{SCHEMA_ALIAS}.Update"),
            json!({ "Cells": [{ "Tuple": tuple }], "Value": value }),
        );
    };
    put("Q", &["r1", "m1"], json!(5));
    put("}PickList_Q", &["r1", "m5", "Value"], json!("static:k:l"));
    ok(
        "PATCH",
        "Cubes('Q')",
        json!({ "Rules": "SKIPCHECK;\n['m3'] = N: 1;\n['m4'] = N: 2;\n['mT3'] = C: 7;\n['mS3'] = S: 'calc';\n" }),
    );
    ok("POST", "Groups", json!({ "Name": "G" }));
    add_user(&s, "u", &["G"]);
    ok("POST", "Cubes", cube("}CubeSecurity", &["}Cubes", "}Groups"]));
    right(&s, "}CubeSecurity", "Q", "G", "WRITE");
    // (As in the probe, G reads the control cube of picklists: without
    // READ on it a user is shown no picklist. Made before }CubeSecurity,
    // the cube got no right when it was made.)
    right(&s, "}CubeSecurity", "}PickList_Q", "G", "READ");
    ok("POST", "Cubes", cube("}ElementSecurity_R", &["R", "}Groups"]));
    for (e, level) in [("r1", "WRITE"), ("r2", "READ"), ("r3", "NONE"), ("r4", "WRITE"), ("rT", "WRITE")] {
        right(&s, "}ElementSecurity_R", e, "G", level);
    }
    ok("POST", "Cubes", cube("}CellSecurity_Q", &["R", "M", "}Groups"]));
    for (r, m, level) in
        [("r1", "m1", "READ"), ("r1", "m2", "READ"), ("r4", "m1", "NONE"), ("r4", "m2", "NONE"), ("r4", "m3", "READ")]
    {
        put("}CellSecurity_Q", &[r, m, "G"], json!(level));
    }
    // (Last: the security cube shares M, whose picklists its values would
    // have to be in.)
    let element = |e: &str| format!("Dimensions('R')/Hierarchies('R')/Elements('{e}')");
    ok(
        "POST",
        "Dimensions('R')/Hierarchies('R')/Subsets",
        json!({ "Name": "zs", "Elements@odata.bind": [element("r1"), element("r2")] }),
    );
    ok("POST", "Dimensions('M')/Hierarchies('M')/ElementAttributes", json!({ "Name": "Picklist", "Type": "String" }));
    for (m, def) in [
        ("m2", "static:a:b"),
        ("m4", "static:x:y"),
        ("m6", "dimension:R"),
        ("m7", "subset:R:zs"),
        ("mS2", "static:p:q"),
        ("mT2", "static:c:d"),
    ] {
        put("}ElementAttributes_M", &[m, "Picklist"], json!(def));
    }
    s
}

const COLUMNS: [&str; 14] = ["m1", "m2", "m3", "m4", "m5", "m6", "m7", "mS", "mS2", "mS3", "mT", "mT2", "mT3", "cm"];

/// Rows r1, r2, r4, rT by the columns, and a calculated member.
fn mdx() -> String {
    let cols: Vec<String> =
        COLUMNS.iter().map(|m| if *m == "cm" { "[M].[M].[cm]".into() } else { format!("[M].[M].[{m}]") }).collect();
    format!(
        "WITH MEMBER [M].[M].[cm] AS [M].[M].[m1] * 2 SELECT {{{}}} ON 0, \
         {{[R].[R].[r1], [R].[R].[r2], [R].[R].[r4], [R].[R].[rT]}} ON 1 FROM [Q]",
        cols.join(", ")
    )
}

/// What the administrator sees (no hold, no lock), row by row.
fn admin_expected() -> Vec<u64> {
    let r1 = [PLAIN, LIST, RULE, RULE, LIST, LIST, LIST, PLAIN, LIST, RULE, PLAIN, PLAIN, RULE, CALC];
    let r2 = [PLAIN, LIST, RULE, RULE, PLAIN, LIST, LIST, PLAIN, LIST, RULE, PLAIN, PLAIN, RULE, CALC];
    // (Consolidations: no picklist; the rule of m3 and m4 is of leaves.)
    let rt = [PLAIN, PLAIN, PLAIN, PLAIN, PLAIN, PLAIN, PLAIN, PLAIN, LIST, RULE, PLAIN, PLAIN, RULE, CALC];
    [r1, r2, r2, rt].concat()
}

/// What `u` sees.
fn user_expected() -> Vec<u64> {
    let r1 = [READ, READ, RULE, RULE, LIST, LIST, LIST, PLAIN, LIST, RULE, PLAIN, PLAIN, RULE, CALC];
    let r2 = [READ, READ, READ_RULE, READ_RULE, READ, READ, READ, READ, READ, READ_RULE, READ, READ, READ_RULE, CALC];
    let r4 = [READ, READ, READ_RULE, RULE, PLAIN, LIST, LIST, PLAIN, LIST, RULE, PLAIN, PLAIN, RULE, CALC];
    let rt = [PLAIN, PLAIN, PLAIN, PLAIN, PLAIN, PLAIN, PLAIN, PLAIN, LIST, RULE, PLAIN, PLAIN, RULE, CALC];
    [r1, r2, r4, rt].concat()
}

/// Ordinal of row `r` (0..4), column `m`.
fn at(r: usize, m: &str) -> usize {
    r * COLUMNS.len() + COLUMNS.iter().position(|c| *c == m).unwrap()
}

fn auth(who: &str) -> String {
    basic(who, if who == "Admin" { ADMIN_PASSWORD } else { "pw" })
}

/// A new cellset of the query as `who` (nothing but its id asked: what
/// the query leaves out is worked out by the first reader).
#[track_caller]
fn cellset(s: &Server, who: &str) -> String {
    let r = s.send("POST", "ExecuteMDX?$select=ID", &[("Authorization", &auth(who))], &json!({ "MDX": mdx() }));
    assert_eq!(r.status, 201, "{}", r.text);
    r.body["ID"].as_str().unwrap().to_string()
}

#[track_caller]
fn get(s: &Server, who: &str, path: &str) -> Value {
    let r = s.send("GET", path, &[("Authorization", &auth(who))], &Value::Null);
    assert_eq!(r.status, 200, "{path}: {}", r.text);
    r.body
}

fn updateables(v: &Value) -> Vec<u64> {
    v["value"].as_array().unwrap().iter().map(|c| c["Updateable"].as_u64().unwrap()).collect()
}

/// `Updateable` of every cell as `who` reads it on fresh cellsets: in a
/// listing, from the streamed writer, and by `$filter` (each value finds
/// exactly its cells, and a bit read by `div` and `mod` too).
#[track_caller]
fn check(s: &Server, who: &str, want: &[u64]) {
    let id = cellset(s, who);
    let listed = updateables(&get(s, who, &format!("Cellsets('{id}')/Cells?$select=Ordinal,Updateable")));
    assert_eq!(listed, want, "{who}: listing");
    let id = cellset(s, who);
    let last = want.len() - 1;
    let path = format!("Cellsets('{id}')/{SCHEMA_ALIAS}.GetPartition(Begin=0,End={last})?$select=Ordinal,Updateable");
    assert_eq!(updateables(&get(s, who, &path)), want, "{who}: streamed");
    let mut values: Vec<u64> = want.to_vec();
    values.sort_unstable();
    values.dedup();
    for v in values {
        let id = cellset(s, who);
        let got = get(s, who, &format!("Cellsets('{id}')/Cells?$filter=Updateable eq {v}&$select=Ordinal"));
        let got: Vec<u64> = got["value"].as_array().unwrap().iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect();
        let expected: Vec<u64> = (0..want.len() as u64).filter(|&i| want[i as usize] == v).collect();
        assert_eq!(got, expected, "{who}: Updateable eq {v:#x}");
    }
    // The picklist bit, as a client reads it.
    let id = cellset(s, who);
    let got = get(s, who, &format!("Cellsets('{id}')/Cells?$filter=(Updateable div 8) mod 2 eq 1&$select=Ordinal"));
    let got: Vec<u64> = got["value"].as_array().unwrap().iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect();
    let expected: Vec<u64> = (0..want.len() as u64).filter(|&i| want[i as usize] & 0x08 != 0).collect();
    assert_eq!(got, expected, "{who}: the picklist bit");
}

/// Every probed case, for the administrator and for the user.
#[test]
fn updateable_is_the_reference_servers_bits_in_every_case() {
    let s = model();
    check(&s, "Admin", &admin_expected());
    check(&s, "u", &user_expected());
}

/// Selecting `Updateable` alone on a fresh cellset works out the
/// picklists: the bit of a cell whose list comes from an attribute and of
/// one whose list comes from the control cube (`HasPicklist` was never
/// read).
#[test]
fn updateable_alone_gives_the_picklist_bit_of_a_fresh_cellset() {
    let s = model();
    for who in ["Admin", "u"] {
        let id = cellset(&s, who);
        let got = updateables(&get(&s, who, &format!("Cellsets('{id}')/Cells?$select=Updateable")));
        for (m, source) in
            [("m2", "an attribute"), ("m5", "the control cube"), ("m6", "a dimension"), ("m7", "a subset")]
        {
            let want = if who == "u" && m == "m2" { READ } else { LIST };
            assert_eq!(got[at(0, m)], want, "{who}: r1 {m}, a list of {source}");
        }
    }
}

/// Holds are the reading user's: a held leaf is 0x200 where 0x100 was, a
/// held consolidation 0x800, a held leaf with a picklist keeps its bit;
/// another user sees none of them. Under a lock of the cube every cell is
/// read-only, holds kept and picklists gone.
#[test]
fn holds_and_a_lock_show_in_updateable() {
    let s = model();
    let id = cellset(&s, "Admin");
    let held = json!([
        { "Ordinal": at(0, "m1"), "Value": "H" },
        { "Ordinal": at(0, "m2"), "Value": "H" },
        { "Ordinal": at(3, "mT"), "Value": "HC" },
    ]);
    let r = s.send("PATCH", &format!("Cellsets('{id}')/Cells"), &[("Authorization", &auth("Admin"))], &held);
    assert!(r.status < 300, "{}", r.text);
    let mut want = admin_expected();
    want[at(0, "m1")] = HELD;
    want[at(0, "m2")] = HELD_LIST;
    want[at(3, "mT")] = HELD_TOTAL;
    check(&s, "Admin", &want);
    check(&s, "u", &user_expected());
    admin(&s, "POST", &format!("Cubes('Q')/{SCHEMA_ALIAS}.Lock"), json!({}));
    let locked: Vec<u64> = want
        .iter()
        .map(|&u| match u {
            CALC => CALC,
            u if u & 0x1000_0000 != 0 => u | 0x01,
            u => 0x1000_0001 | (u & 0xF00),
        })
        .collect();
    assert_eq!(locked[at(0, "m1")], 0x1000_0201);
    assert_eq!(locked[at(3, "mT")], 0x1000_0801);
    check(&s, "Admin", &locked);
}

/// Data reservations: under `ALLOWED` a cell another user reserved is
/// read-only; under `REQUIRED` every cell the user has not reserved is
/// (administrators write anyway: theirs are as without reservations).
#[test]
fn data_reservations_show_in_updateable() {
    let s = model();
    let ti = |prolog: &str| {
        let r = admin(&s, "POST", "ExecuteProcessWithReturn", json!({ "Process": { "PrologProcedure": prolog } }));
        assert_eq!(r.body["ProcessExecuteStatusCode"], "CompletedSuccessfully", "{prolog}: {}", r.text);
    };
    ti("CellPutS('ALLOWED', '}CubeProperties', 'Q', 'DATARESERVATIONMODE');\nCubeDataReservationAcquire('Q', 'Admin', 0, 'r1|m6');");
    let mut want = user_expected();
    want[at(0, "m6")] = READ;
    check(&s, "u", &want);
    check(&s, "Admin", &admin_expected());
    ti("CubeDataReservationRelease('Q', 'Admin', 'r1|m6');\nCellPutS('REQUIRED', '}CubeProperties', 'Q', 'DATARESERVATIONMODE');\nCubeDataReservationAcquire('Q', 'u', 0, 'r1|m6');");
    let want: Vec<u64> = user_expected()
        .iter()
        .enumerate()
        .map(|(i, &u)| match u {
            _ if i == at(0, "m6") => LIST,
            CALC => CALC,
            u if u & 0x1000_0000 != 0 => u | 0x01,
            _ => READ,
        })
        .collect();
    check(&s, "u", &want);
    check(&s, "Admin", &admin_expected());
}

/// A page of a large cellset (its cells written as they are sent) works
/// out the picklists of its own cells for `Updateable`, and a listing of
/// every cell after it gives every cell's (the rows repeated 20 times:
/// 1,120 cells).
#[test]
fn a_page_of_a_large_cellset_gives_its_cells_picklist_bits() {
    let s = model();
    let rows = ["[R].[R].[r1]", "[R].[R].[r2]", "[R].[R].[r4]", "[R].[R].[rT]"].join(", ");
    let rows = vec![rows; 20].join(", ");
    let query = mdx().replace("{[R].[R].[r1], [R].[R].[r2], [R].[R].[r4], [R].[R].[rT]}", &format!("{{{rows}}}"));
    let want: Vec<u64> = admin_expected().repeat(20);
    let r = s.send("POST", "ExecuteMDX?$select=ID", &[("Authorization", &auth("Admin"))], &json!({ "MDX": query }));
    assert_eq!(r.status, 201, "{}", r.text);
    let id = r.body["ID"].as_str().unwrap().to_string();
    let page = get(&s, "Admin", &format!("Cellsets('{id}')/Cells?$select=Ordinal,Updateable&$skip=500&$top=60"));
    assert_eq!(updateables(&page), want[500..560], "the page");
    assert!(want[500..560].contains(&LIST));
    let all = get(&s, "Admin", &format!("Cellsets('{id}')/Cells?$select=Ordinal,Updateable"));
    assert_eq!(updateables(&all), want, "every cell");
}

/// The other routes give the same bits as a listing: the cells of the
/// query's answer (worked out with the cells), an order by `Updateable`, a
/// cell read alone, the cells expanded under the cellset, and the cells
/// read in a sandbox (a cell not changed there is as in the cube).
#[test]
fn every_route_gives_the_same_updateable() {
    let s = model();
    let id = cellset(&s, "Admin");
    let held = json!([{ "Ordinal": at(0, "m1"), "Value": "H" }, { "Ordinal": at(3, "mT"), "Value": "HC" }]);
    let r = s.send("PATCH", &format!("Cellsets('{id}')/Cells"), &[("Authorization", &auth("Admin"))], &held);
    assert!(r.status < 300, "{}", r.text);
    let mut admin_want = admin_expected();
    admin_want[at(0, "m1")] = HELD;
    admin_want[at(3, "mT")] = HELD_TOTAL;
    let made = s.send(
        "POST",
        "Sandboxes",
        &[("Authorization", &auth("Admin"))],
        &json!({ "Name": "sb", "IncludeInSandboxDimension": false }),
    );
    assert!(made.status < 300, "{}", made.text);
    for (who, want) in [("Admin", admin_want), ("u", user_expected())] {
        for query in ["", "&!sandbox=sb"] {
            if who == "u" && !query.is_empty() {
                continue;
            }
            let path = format!("ExecuteMDX?$expand=Cells($select=Ordinal,Updateable){query}");
            let r = s.send("POST", &path, &[("Authorization", &auth(who))], &json!({ "MDX": mdx() }));
            assert_eq!(r.status, 201, "{}", r.text);
            let got: Vec<u64> =
                r.body["Cells"].as_array().unwrap().iter().map(|c| c["Updateable"].as_u64().unwrap()).collect();
            assert_eq!(got, want, "{who}: the answer's cells{query}");
        }
        let id = cellset(&s, who);
        let got = get(&s, who, &format!("Cellsets('{id}')?$expand=Cells($select=Ordinal,Updateable)"));
        let got: Vec<u64> =
            got["Cells"].as_array().unwrap().iter().map(|c| c["Updateable"].as_u64().unwrap()).collect();
        assert_eq!(got, want, "{who}: the cells expanded");
        let id = cellset(&s, who);
        let got = get(&s, who, &format!("Cellsets('{id}')/Cells?$orderby=Updateable desc&$select=Ordinal,Updateable"));
        let got: Vec<(u64, u64)> = got["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| (c["Ordinal"].as_u64().unwrap(), c["Updateable"].as_u64().unwrap()))
            .collect();
        assert_eq!(got.len(), want.len());
        assert!(got.windows(2).all(|w| w[0].1 >= w[1].1), "{who}: ordered {got:?}");
        assert!(got.iter().all(|&(o, u)| want[o as usize] == u), "{who}: ordered {got:?}");
        for m in ["m1", "m2", "m5", "m6", "m7", "mS2", "mT"] {
            let id = cellset(&s, who);
            let k = at(0, m);
            let got = get(&s, who, &format!("Cellsets('{id}')/Cells({k})?$select=Updateable"));
            assert_eq!(got["Updateable"].as_u64(), Some(want[k]), "{who}: r1 {m} alone");
        }
    }
}

/// Readers of a page, of every cell and of a filter at once on one fresh
/// cellset: each sees every cell's bits (the picklists worked out once for
/// the cellset, a page's for its own cells alone, and no reader waits on
/// another for good).
#[test]
fn readers_at_once_see_the_same_updateable() {
    let s = model();
    let rows = ["[R].[R].[r1]", "[R].[R].[r2]", "[R].[R].[r4]", "[R].[R].[rT]"].join(", ");
    let rows = vec![rows; 20].join(", ");
    let query = mdx().replace("{[R].[R].[r1], [R].[R].[r2], [R].[R].[r4], [R].[R].[rT]}", &format!("{{{rows}}}"));
    for who in ["Admin", "u"] {
        let want: Vec<u64> = if who == "Admin" { admin_expected() } else { user_expected() }.repeat(20);
        for _ in 0..3 {
            let r = s.send("POST", "ExecuteMDX?$select=ID", &[("Authorization", &auth(who))], &json!({ "MDX": query }));
            assert_eq!(r.status, 201, "{}", r.text);
            let id = r.body["ID"].as_str().unwrap().to_string();
            std::thread::scope(|scope| {
                for t in 0..8usize {
                    let (s, id, want) = (&s, &id, &want);
                    scope.spawn(move || match t % 4 {
                        0 | 1 => {
                            let skip = t * 61;
                            let page =
                                get(s, who, &format!("Cellsets('{id}')/Cells?$select=Updateable&$skip={skip}&$top=40"));
                            assert_eq!(updateables(&page), want[skip..skip + 40], "{who}: page at {skip}");
                        }
                        2 => {
                            let all = get(s, who, &format!("Cellsets('{id}')/Cells?$select=Updateable"));
                            assert_eq!(updateables(&all), *want, "{who}: every cell");
                        }
                        _ => {
                            let got = get(
                                s,
                                who,
                                &format!("Cellsets('{id}')/Cells?$filter=Updateable eq {LIST}&$select=Ordinal"),
                            );
                            let got: Vec<u64> = got["value"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|c| c["Ordinal"].as_u64().unwrap())
                                .collect();
                            let expected: Vec<u64> =
                                (0..want.len() as u64).filter(|&i| want[i as usize] == LIST).collect();
                            assert_eq!(got, expected, "{who}: filter");
                        }
                    });
                }
            });
            let all = get(&s, who, &format!("Cellsets('{id}')/Cells?$select=Updateable"));
            assert_eq!(updateables(&all), want, "{who}: every cell after");
        }
    }
}

/// A cell keeps the picklist its first reader worked out, a page's reader
/// too: with m2's list taken away after a page was read, the page read
/// again and a listing of every cell show the page's m2 cells with their
/// list, the others without.
#[test]
fn a_page_keeps_the_picklists_it_worked_out() {
    let s = model();
    let rows = ["[R].[R].[r1]", "[R].[R].[r2]", "[R].[R].[r4]", "[R].[R].[rT]"].join(", ");
    let rows = vec![rows; 20].join(", ");
    let query = mdx().replace("{[R].[R].[r1], [R].[R].[r2], [R].[R].[r4], [R].[R].[rT]}", &format!("{{{rows}}}"));
    let r = s.send("POST", "ExecuteMDX?$select=ID", &[("Authorization", &auth("Admin"))], &json!({ "MDX": query }));
    assert_eq!(r.status, 201, "{}", r.text);
    let id = r.body["ID"].as_str().unwrap().to_string();
    let mut want: Vec<u64> = admin_expected().repeat(20);
    let page = format!("Cellsets('{id}')/Cells?$select=Ordinal,Updateable&$skip=0&$top=56");
    assert_eq!(updateables(&get(&s, "Admin", &page)), want[..56], "the page");
    admin(
        &s,
        "POST",
        &format!("Cubes('}}ElementAttributes_M')/{SCHEMA_ALIAS}.Update"),
        json!({ "Cells": [{ "Tuple": ["m2", "Picklist"] }], "Value": "" }),
    );
    assert_eq!(updateables(&get(&s, "Admin", &page)), want[..56], "the page again");
    let m2 = COLUMNS.iter().position(|c| *c == "m2").unwrap();
    for (i, u) in want.iter_mut().enumerate().skip(56) {
        if i % COLUMNS.len() == m2 && *u == LIST {
            *u = PLAIN;
        }
    }
    let all = get(&s, "Admin", &format!("Cellsets('{id}')/Cells?$select=Ordinal,Updateable"));
    assert_eq!(updateables(&all), want, "every cell");
}

/// `(Updateable, HasPicklist, PicklistValues)` of each cell listed.
fn picklist_parts(cells: &[Value]) -> Vec<(u64, bool, Vec<String>)> {
    cells
        .iter()
        .map(|c| {
            let values = c["PicklistValues"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().into()).collect();
            (c["Updateable"].as_u64().unwrap(), c["HasPicklist"].as_bool().unwrap(), values)
        })
        .collect()
}

/// `HasPicklist` and `PicklistValues` show a list exactly where
/// `Updateable` has bit 0x08, as on the reference server: a leaf no rule
/// gives that the reader may write (a cell a rule leaves to its value,
/// `STET`, included); none on a consolidation (one with a list of its
/// own too), a rule's cell (one with a list too), a cell the reader may
/// not write or a calculated member's. Through a listing, the streamed
/// writer, the query's answer, a cell alone and `$filter=HasPicklist`, on
/// fresh cellsets (the picklists worked out without the rules first),
/// for the administrator and the user.
#[test]
fn a_picklist_shows_only_where_updateable_has_its_bit() {
    let s = model();
    // m5: a rule's but at r1, where its value stands (and the control
    // cube gives a list).
    admin(
        &s,
        "PATCH",
        "Cubes('Q')",
        json!({ "Rules": "SKIPCHECK;\n['m3'] = N: 1;\n['m4'] = N: 2;\n['mT3'] = C: 7;\n['mS3'] = S: 'calc';\n\
                         ['r1','m5'] = N: STET;\n['m5'] = N: 3;\n" }),
    );
    let m5 = COLUMNS.iter().position(|c| *c == "m5").unwrap();
    for who in ["Admin", "u"] {
        let mut want = if who == "Admin" { admin_expected() } else { user_expected() };
        for r in 1..3 {
            let u = &mut want[r * COLUMNS.len() + m5];
            *u = if *u == READ { READ_RULE } else { RULE };
        }
        assert_eq!(want[at(0, "m5")], LIST, "{who}: STET leaves r1 m5 its list");
        let check = |route: &str, got: Vec<(u64, bool, Vec<String>)>| {
            assert_eq!(got.iter().map(|g| g.0).collect::<Vec<_>>(), want, "{who}: {route}");
            for (i, (u, has, values)) in got.iter().enumerate() {
                assert_eq!(*has, u & 0x08 != 0, "{who}: {route}: cell {i} ({u:#x})");
                assert_eq!(values.is_empty(), !has, "{who}: {route}: cell {i} {values:?}");
            }
            let values = |r: usize, m: &str| got[at(r, m)].2.join(" ");
            assert_eq!(values(0, "m5"), "k l", "{who}: {route}");
            assert_eq!(values(3, "mS2"), "p q", "{who}: {route}");
            if who == "u" {
                // (A list of a dimension is of the elements the user may
                // read: not r3.)
                assert_eq!(values(0, "m6"), "r1 r2 r4 rT", "{who}: {route}");
            } else {
                assert_eq!(values(0, "m2"), "a b", "{who}: {route}");
                assert_eq!(values(0, "m6"), "r1 r2 r3 r4 rT", "{who}: {route}");
            }
        };
        let select = "$select=Ordinal,Updateable,HasPicklist,PicklistValues";
        let id = cellset(&s, who);
        let got = get(&s, who, &format!("Cellsets('{id}')/Cells?{select}"));
        check("listing", picklist_parts(got["value"].as_array().unwrap()));
        let id = cellset(&s, who);
        let last = want.len() - 1;
        let got = get(&s, who, &format!("Cellsets('{id}')/{SCHEMA_ALIAS}.GetPartition(Begin=0,End={last})?{select}"));
        check("streamed", picklist_parts(got["value"].as_array().unwrap()));
        // (The lists first, then the rest: the lists worked out with the
        // rules still to do.)
        let id = cellset(&s, who);
        let lists = get(&s, who, &format!("Cellsets('{id}')/Cells?$select=HasPicklist,PicklistValues"));
        let rest = get(&s, who, &format!("Cellsets('{id}')/Cells?$select=Updateable"));
        let got: Vec<Value> = lists["value"]
            .as_array()
            .unwrap()
            .iter()
            .zip(rest["value"].as_array().unwrap())
            .map(|(l, r)| {
                json!({ "Updateable": r["Updateable"], "HasPicklist": l["HasPicklist"], "PicklistValues": l["PicklistValues"] })
            })
            .collect();
        check("the lists before the rules", picklist_parts(&got));
        let r = s.send(
            "POST",
            &format!("ExecuteMDX?$expand=Cells({})", select.replace('&', ";")),
            &[("Authorization", &auth(who))],
            &json!({ "MDX": mdx() }),
        );
        assert_eq!(r.status, 201, "{}", r.text);
        check("the answer's cells", picklist_parts(r.body["Cells"].as_array().unwrap()));
        let id = cellset(&s, who);
        let alone: Vec<Value> =
            (0..want.len()).map(|k| get(&s, who, &format!("Cellsets('{id}')/Cells({k})?{select}"))).collect();
        check("each cell alone", picklist_parts(&alone));
        let id = cellset(&s, who);
        let got = get(&s, who, &format!("Cellsets('{id}')/Cells?$filter=HasPicklist&$select=Ordinal"));
        let got: Vec<u64> = got["value"].as_array().unwrap().iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect();
        let expected: Vec<u64> = (0..want.len() as u64).filter(|&i| want[i as usize] & 0x08 != 0).collect();
        assert_eq!(got, expected, "{who}: $filter=HasPicklist");
    }
}

/// A user who may not read the cube's control cube of picklists (no right
/// for their group, the cell blank, or `NONE`) is shown no picklist of
/// the cube's cells, those of the attribute, a dimension and a subset
/// neither, as on the reference server: no bit 0x08, `HasPicklist` false,
/// `PicklistValues` empty. A value they write is held to the cell's list
/// all the same (refused: 243 through a cellset's `PATCH`, 285 through an
/// update). `READ` shows the lists again; the administrator sees them
/// throughout.
#[test]
fn picklists_are_hidden_from_a_user_who_may_not_read_the_control_cube() {
    let s = model();
    let hidden: Vec<u64> = user_expected().iter().map(|&u| if u == LIST { PLAIN } else { u }).collect();
    right(&s, "}CubeSecurity", "}PickList_Q", "G", "NONE");
    check(&s, "u", &hidden);
    right(&s, "}CubeSecurity", "}PickList_Q", "G", "");
    check(&s, "u", &hidden);
    check(&s, "Admin", &admin_expected());
    let id = cellset(&s, "u");
    let got = get(&s, "u", &format!("Cellsets('{id}')/Cells?$select=HasPicklist,PicklistValues"));
    for (i, c) in got["value"].as_array().unwrap().iter().enumerate() {
        assert_eq!((&c["HasPicklist"], &c["PicklistValues"]), (&json!(false), &json!([])), "cell {i}");
    }
    let id = cellset(&s, "u");
    let patch = |value: &str| {
        s.send(
            "PATCH",
            &format!("Cellsets('{id}')/Cells"),
            &[("Authorization", &auth("u"))],
            &json!([{ "Ordinal": at(0, "mS2"), "Value": value }]),
        )
    };
    let refused = patch("zz");
    assert_eq!(refused.status, 400, "{}", refused.text);
    assert_eq!(refused.body["error"]["code"], "243", "{}", refused.text);
    assert_eq!(refused.body["error"]["message"], "ValueNotInPickList");
    let update = |value: &str| {
        s.send(
            "POST",
            &format!("Cubes('Q')/{SCHEMA_ALIAS}.Update"),
            &[("Authorization", &auth("u"))],
            &json!({ "Cells": [{ "Tuple": ["r1", "mS2"] }], "Value": value }),
        )
    };
    let refused = update("zz");
    assert_eq!((refused.status, &refused.body["error"]["code"]), (400, &json!("285")), "{}", refused.text);
    assert_eq!(patch("p").status, 204);
    assert_eq!(update("q").status, 204);
    right(&s, "}CubeSecurity", "}PickList_Q", "G", "READ");
    check(&s, "u", &user_expected());
}

/// Holds show as they are when a cell is read, as on the reference
/// server: a cellset made before a hold was set shows it when read again,
/// and not once the hold is released, through every reader (a listing,
/// the streamed writer, `$filter`, `$orderby`, a cell alone, the cells
/// expanded). The holds are set and released through another cellset.
#[test]
fn holds_show_as_they_are_when_the_cells_are_read() {
    let s = model();
    let first = cellset(&s, "Admin");
    let listed = |id: &str| updateables(&get(&s, "Admin", &format!("Cellsets('{id}')/Cells?$select=Updateable")));
    assert_eq!(listed(&first), admin_expected());
    let routes = |id: &str, want: &[u64]| {
        assert_eq!(listed(id), want, "listing");
        let last = want.len() - 1;
        let path = format!("Cellsets('{id}')/{SCHEMA_ALIAS}.GetPartition(Begin=0,End={last})?$select=Updateable");
        assert_eq!(updateables(&get(&s, "Admin", &path)), want, "streamed");
        for v in [HELD, HELD_TOTAL, PLAIN] {
            let got = get(&s, "Admin", &format!("Cellsets('{id}')/Cells?$filter=Updateable eq {v}&$select=Ordinal"));
            let got: Vec<u64> =
                got["value"].as_array().unwrap().iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect();
            let expected: Vec<u64> = (0..want.len() as u64).filter(|&i| want[i as usize] == v).collect();
            assert_eq!(got, expected, "Updateable eq {v:#x}");
        }
        let got =
            get(&s, "Admin", &format!("Cellsets('{id}')/Cells?$orderby=Updateable desc&$select=Ordinal,Updateable"));
        let got: Vec<(u64, u64)> = got["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| (c["Ordinal"].as_u64().unwrap(), c["Updateable"].as_u64().unwrap()))
            .collect();
        assert!(got.windows(2).all(|w| w[0].1 >= w[1].1), "ordered {got:?}");
        assert!(got.iter().all(|&(o, u)| want[o as usize] == u), "ordered {got:?}");
        for k in [at(0, "m1"), at(3, "mT"), at(1, "m1")] {
            let got = get(&s, "Admin", &format!("Cellsets('{id}')/Cells({k})?$select=Updateable"));
            assert_eq!(got["Updateable"].as_u64(), Some(want[k]), "cell {k} alone");
        }
        let got = get(&s, "Admin", &format!("Cellsets('{id}')?$expand=Cells($select=Updateable)"));
        let got: Vec<u64> =
            got["Cells"].as_array().unwrap().iter().map(|c| c["Updateable"].as_u64().unwrap()).collect();
        assert_eq!(got, want, "expanded");
    };
    let through = |values: &[(usize, &str)]| {
        let other = cellset(&s, "Admin");
        let body: Vec<Value> = values.iter().map(|(k, v)| json!({ "Ordinal": k, "Value": v })).collect();
        let r =
            s.send("PATCH", &format!("Cellsets('{other}')/Cells"), &[("Authorization", &auth("Admin"))], &json!(body));
        assert!(r.status < 300, "{}", r.text);
    };
    through(&[(at(0, "m1"), "H"), (at(3, "mT"), "HC")]);
    let mut held = admin_expected();
    held[at(0, "m1")] = HELD;
    held[at(3, "mT")] = HELD_TOTAL;
    routes(&first, &held);
    through(&[(at(0, "m1"), "RH"), (at(3, "mT"), "RC")]);
    routes(&first, &admin_expected());
}

/// 0x10: a cell changed in the sandbox the query read.
const CHANGED: u64 = 0x10;

/// A new cellset of the query as `who` read through sandbox `sandbox`.
#[track_caller]
fn cellset_in(s: &Server, who: &str, sandbox: &str) -> String {
    let path = format!("ExecuteMDX?$select=ID&!sandbox={sandbox}");
    let r = s.send("POST", &path, &[("Authorization", &auth(who))], &json!({ "MDX": mdx() }));
    assert_eq!(r.status, 201, "{}", r.text);
    r.body["ID"].as_str().unwrap().to_string()
}

/// Writes cells (row, column, value) of Q into `who`'s sandbox through a
/// cellset read there.
#[track_caller]
fn write_in(s: &Server, who: &str, sandbox: &str, cells: &[(usize, &str, Value)]) {
    let id = cellset_in(s, who, sandbox);
    let body: Vec<Value> = cells.iter().map(|(r, m, v)| json!({ "Ordinal": at(*r, m), "Value": v })).collect();
    let path = format!("Cellsets('{id}')/Cells?!sandbox={sandbox}");
    let r = s.send("PATCH", &path, &[("Authorization", &auth(who))], &json!(body));
    assert!(r.status < 300, "{}", r.text);
}

/// `Updateable` of every cell of a cellset read through a sandbox, by
/// every reader: a listing, the streamed writer, `$filter` on the bit,
/// `$orderby`, a cell alone, the cells expanded and the query's answer.
#[track_caller]
fn check_in(s: &Server, who: &str, sandbox: &str, want: &[u64]) {
    let id = cellset_in(s, who, sandbox);
    assert_eq!(
        updateables(&get(s, who, &format!("Cellsets('{id}')/Cells?$select=Updateable"))),
        want,
        "{who}: listing"
    );
    let last = want.len() - 1;
    let path = format!("Cellsets('{id}')/{SCHEMA_ALIAS}.GetPartition(Begin=0,End={last})?$select=Updateable");
    assert_eq!(updateables(&get(s, who, &path)), want, "{who}: streamed");
    let got = get(s, who, &format!("Cellsets('{id}')/Cells?$filter=(Updateable div 16) mod 2 eq 1&$select=Ordinal"));
    let got: Vec<u64> = got["value"].as_array().unwrap().iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect();
    let expected: Vec<u64> = (0..want.len() as u64).filter(|&i| want[i as usize] & CHANGED != 0).collect();
    assert_eq!(got, expected, "{who}: $filter on the bit");
    let got = get(s, who, &format!("Cellsets('{id}')/Cells?$orderby=Updateable desc&$select=Ordinal,Updateable"));
    let got: Vec<(u64, u64)> = got["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["Ordinal"].as_u64().unwrap(), c["Updateable"].as_u64().unwrap()))
        .collect();
    assert!(got.windows(2).all(|w| w[0].1 >= w[1].1), "{who}: ordered {got:?}");
    assert!(got.iter().all(|&(o, u)| want[o as usize] == u), "{who}: ordered {got:?}");
    for k in (0..want.len()).filter(|&k| want[k] & CHANGED != 0).take(4) {
        let got = get(s, who, &format!("Cellsets('{id}')/Cells({k})?$select=Updateable"));
        assert_eq!(got["Updateable"].as_u64(), Some(want[k]), "{who}: cell {k} alone");
    }
    let got = get(s, who, &format!("Cellsets('{id}')?$expand=Cells($select=Updateable)"));
    let got: Vec<u64> = got["Cells"].as_array().unwrap().iter().map(|c| c["Updateable"].as_u64().unwrap()).collect();
    assert_eq!(got, want, "{who}: expanded");
    let path = format!("ExecuteMDX?$expand=Cells($select=Updateable)&!sandbox={sandbox}");
    let r = s.send("POST", &path, &[("Authorization", &auth(who))], &json!({ "MDX": mdx() }));
    assert_eq!(r.status, 201, "{}", r.text);
    let got: Vec<u64> = r.body["Cells"].as_array().unwrap().iter().map(|c| c["Updateable"].as_u64().unwrap()).collect();
    assert_eq!(got, want, "{who}: the answer's cells");
}

/// A cell changed in the sandbox a query reads is 0x10 more, and so is
/// every consolidation with a changed leaf beneath it in every dimension,
/// as on the reference server (274 a changed leaf): a number written, one
/// cleared (the base's 5 to nothing), a string; not a cell written back to
/// nothing, nor one whose base came to hold the sandbox's value; not a
/// rule's cell nor a calculated member's. A consolidation with changed
/// leaves beneath it in each dimension apart but none in all at once is
/// not marked. A changed cell the user may not write keeps the bit
/// (268435729). Outside the sandbox nothing is marked.
#[test]
fn cells_changed_in_the_sandbox_read_are_marked() {
    let s = model();
    let sandbox = |who: &str, name: &str| {
        let r = s.send(
            "POST",
            "Sandboxes",
            &[("Authorization", &auth(who))],
            &json!({ "Name": name, "IncludeInSandboxDimension": false }),
        );
        assert!(r.status < 300, "{}", r.text);
    };
    sandbox("Admin", "sb");
    write_in(
        &s,
        "Admin",
        "sb",
        &[
            (0, "m1", json!(0)),
            (1, "m1", json!(9)),
            (1, "mS", json!("hello")),
            (2, "m5", json!(7)),
            (2, "m1", json!(3)),
        ],
    );
    write_in(&s, "Admin", "sb", &[(2, "m5", json!(0))]);
    admin(
        &s,
        "POST",
        &format!("Cubes('Q')/{SCHEMA_ALIAS}.Update"),
        json!({ "Cells": [{ "Tuple": ["r4", "m1"] }], "Value": 3 }),
    );
    let mut want = admin_expected();
    // (r1 m1 cleared and r2 m1 written: the totals of m1 over them; r4 m1
    // holds the base's value, r4 m5 nothing again.)
    for (r, m) in [
        (0, "m1"),
        (0, "mT"),
        (0, "mT2"),
        (1, "m1"),
        (1, "mS"),
        (1, "mT"),
        (1, "mT2"),
        (3, "m1"),
        (3, "mT"),
        (3, "mT2"),
    ] {
        assert_eq!(want[at(r, m)], PLAIN, "{r} {m}");
        want[at(r, m)] |= CHANGED;
    }
    check_in(&s, "Admin", "sb", &want);
    check(&s, "Admin", &admin_expected());
    // Changed leaves beneath rT (r2 m5) and beneath mT (r4 m1), none
    // beneath both: rT mT is not marked (rT m5 is; mT3 is a rule's). A
    // string (r1 mS) is marked alone.
    sandbox("Admin", "apart");
    write_in(&s, "Admin", "apart", &[(0, "mS", json!("x")), (1, "m5", json!(8)), (2, "m1", json!(8))]);
    let mut want = admin_expected();
    for (r, m) in [(0, "mS"), (1, "m5"), (3, "m5"), (2, "m1"), (2, "mT"), (2, "mT2")] {
        assert_eq!(want[at(r, m)], PLAIN, "{r} {m}");
        want[at(r, m)] |= CHANGED;
    }
    assert_eq!((want[at(3, "mT")], want[at(3, "m1")], want[at(3, "mT3")]), (PLAIN, PLAIN, RULE));
    check_in(&s, "Admin", "apart", &want);
    // The user's own sandbox: r4 m5 written, then made read-only for them.
    sandbox("u", "usb");
    write_in(&s, "u", "usb", &[(2, "m5", json!(7))]);
    let mut want = user_expected();
    want[at(2, "m5")] |= CHANGED;
    check_in(&s, "u", "usb", &want);
    admin(
        &s,
        "POST",
        &format!("Cubes('%7DCellSecurity_Q')/{SCHEMA_ALIAS}.Update"),
        json!({ "Cells": [{ "Tuple": ["r4", "m5", "G"] }], "Value": "READ" }),
    );
    want[at(2, "m5")] = READ | CHANGED;
    assert_eq!(want[at(2, "m5")], 268_435_729);
    check_in(&s, "u", "usb", &want);
}

/// A cell a rule leaves its value (`STET`) is an input to a reader who may
/// not write it too: `RuleDerived` false and 268435713 (read-only), where a
/// reader who may write it sees a plain cell (its list too). Through a
/// listing (the rule flags worked out after the query), the query's answer
/// (with it) and `$filter`, for the user (a row of `READ` elements) and the
/// administrator under a lock of the cube.
#[test]
fn a_read_only_cell_a_rule_leaves_its_value_shows_as_an_input() {
    let s = model();
    admin(
        &s,
        "PATCH",
        "Cubes('Q')",
        json!({ "Rules": "SKIPCHECK;\n['m3'] = N: 1;\n['m4'] = N: 2;\n['mT3'] = C: 7;\n['mS3'] = S: 'calc';\n\
                         ['r2','m7'] = N: STET;\n['m7'] = N: 4;\n" }),
    );
    let m7 = |want: &mut Vec<u64>, r2: u64| {
        for r in 0..3 {
            want[at(r, "m7")] = if r == 1 { r2 } else { RULE };
        }
    };
    let read = |who: &str, want: &[u64]| {
        let select = "$select=Ordinal,Updateable,RuleDerived";
        let id = cellset(&s, who);
        let got = get(&s, who, &format!("Cellsets('{id}')/Cells?{select}"));
        let r = s.send(
            "POST",
            &format!("ExecuteMDX?$expand=Cells({select})"),
            &[("Authorization", &auth(who))],
            &json!({ "MDX": mdx() }),
        );
        assert_eq!(r.status, 201, "{}", r.text);
        for (route, cells) in [("listing", &got["value"]), ("answer", &r.body["Cells"])] {
            let cells = cells.as_array().unwrap();
            let u: Vec<u64> = cells.iter().map(|c| c["Updateable"].as_u64().unwrap()).collect();
            assert_eq!(u, want, "{who}: {route}");
            let k = at(1, "m7");
            assert_eq!(cells[k]["RuleDerived"], json!(want[k] & 0x04 != 0), "{who}: {route}");
        }
        let id = cellset(&s, who);
        let got = get(&s, who, &format!("Cellsets('{id}')/Cells?$filter=RuleDerived&$select=Ordinal"));
        let got: Vec<u64> = got["value"].as_array().unwrap().iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect();
        let expected: Vec<u64> = (0..want.len() as u64).filter(|&i| want[i as usize] & 0x04 != 0).collect();
        assert_eq!(got, expected, "{who}: $filter=RuleDerived");
    };
    let mut admin_want = admin_expected();
    m7(&mut admin_want, LIST);
    read("Admin", &admin_want);
    let mut user_want = user_expected();
    m7(&mut user_want, READ);
    read("u", &user_want);
    admin(&s, "POST", &format!("Cubes('Q')/{SCHEMA_ALIAS}.Lock"), json!({}));
    let locked: Vec<u64> = admin_want
        .iter()
        .map(|&u| match u {
            CALC => CALC,
            u if u & 0x1000_0000 != 0 => u | 0x01,
            u => 0x1000_0001 | (u & 0xF00),
        })
        .collect();
    assert_eq!(locked[at(1, "m7")], READ);
    read("Admin", &locked);
}

/// A query that shows values alone does not work out which cells its user
/// may not write (element security asked the rights of every element of
/// every cell: a tenth of every such request over HTTP): the first reader
/// of `Updateable`, `RuleDerived` or a picklist does, and reads every bit
/// as a query that showed them; a query that shows `Updateable` works
/// them out with its cells. For the user and the administrator, through
/// a listing and the streamed writer, and by a page of the cells.
#[test]
fn a_query_that_shows_values_alone_leaves_the_write_checks_to_a_reader_of_them() {
    let s = model();
    let registry = s.registry.clone();
    let pending = |id: &str| saltydb_server::testkit::cellset_writes_pending(&registry, "db", id).expect("the cellset");
    let query = |who: &str, select: &str| -> (String, Value) {
        let path = format!("ExecuteMDX?$expand=Cells($select={select})");
        let r = s.send("POST", &path, &[("Authorization", &auth(who))], &json!({ "MDX": mdx() }));
        assert_eq!(r.status, 201, "{}", r.text);
        (r.body["ID"].as_str().unwrap().to_string(), r.body)
    };
    for (who, want) in [("u", user_expected()), ("Admin", admin_expected())] {
        // Values alone: left to a reader of what says it.
        let (id, body) = query(who, "Value");
        assert!(pending(&id), "{who}: worked out for values alone");
        assert_eq!(body["Cells"].as_array().unwrap().len(), want.len());
        let listed = updateables(&get(&s, who, &format!("Cellsets('{id}')/Cells?$select=Ordinal,Updateable")));
        assert_eq!(listed, want, "{who}: Updateable after values alone");
        assert!(!pending(&id), "{who}: still to do after Updateable was read");
        // RuleDerived, and the streamed writer.
        let (id, _) = query(who, "Value");
        let rules = get(&s, who, &format!("Cellsets('{id}')/Cells?$select=RuleDerived"));
        let derived: Vec<bool> =
            rules["value"].as_array().unwrap().iter().map(|c| c["RuleDerived"].as_bool().unwrap()).collect();
        let expected: Vec<bool> = want.iter().map(|u| u & 0x04 != 0).collect();
        assert_eq!(derived, expected, "{who}: RuleDerived after values alone");
        assert!(!pending(&id), "{who}: RuleDerived read");
        let (id, _) = query(who, "Value");
        let last = want.len() - 1;
        let path =
            format!("Cellsets('{id}')/{SCHEMA_ALIAS}.GetPartition(Begin=0,End={last})?$select=Ordinal,Updateable");
        assert_eq!(updateables(&get(&s, who, &path)), want, "{who}: streamed after values alone");
        // A page of the cells: those of the page read as the cellset's.
        let (id, _) = query(who, "Value");
        let page = updateables(&get(&s, who, &format!("Cellsets('{id}')/Cells?$select=Updateable&$top=3&$skip=14")));
        assert_eq!(page, want[14..17], "{who}: a page after values alone");
        // Updateable shown by the query itself: worked out with the cells.
        let (id, body) = query(who, "Ordinal,Value,Updateable");
        assert!(!pending(&id), "{who}: Updateable shown by the query");
        assert_eq!(updateables(&json!({ "value": body["Cells"] })), want, "{who}: shown by the query");
    }
}

/// A query through a sandbox that shows values alone does not look for the
/// cells changed there (each went through every changed cell of the cube):
/// the first reader of `Updateable` marks them, after other properties were
/// read or not, by a listing, a page, a cell alone or `$filter`, and gives
/// what the sandbox had changed when the query ran, whatever has been
/// written into it or into the cube since, published, taken away with the
/// sandbox, or deleted with the cube.
#[test]
fn the_cells_changed_in_a_sandbox_are_marked_by_the_first_reader_as_of_the_query() {
    let s = model();
    let registry = s.registry.clone();
    let pending =
        |id: &str| saltydb_server::testkit::cellset_sandbox_pending(&registry, "db", id).expect("the cellset");
    admin(&s, "POST", "Sandboxes", json!({ "Name": "sb", "IncludeInSandboxDimension": false }));
    write_in(&s, "Admin", "sb", &[(0, "m1", json!(7)), (1, "mS", json!("hello")), (2, "m5", json!(7))]);
    // As of the query: r1 m1 and the totals over it, a text, r4 m5.
    let mut want = admin_expected();
    for (r, m) in [(0, "m1"), (0, "mT"), (0, "mT2"), (1, "mS"), (2, "m5"), (3, "m1"), (3, "mT"), (3, "mT2")] {
        want[at(r, m)] |= CHANGED;
    }
    let shown = |select: &str| -> (String, Value) {
        let path = format!("ExecuteMDX?$expand=Cells($select={select})&!sandbox=sb");
        let r = admin(&s, "POST", &path, json!({ "MDX": mdx() }));
        (r.body["ID"].as_str().unwrap().to_string(), r.body)
    };
    let cells = |id: &str, query: &str| get(&s, "Admin", &format!("Cellsets('{id}')/Cells?{query}"));
    let all = |id: &str| updateables(&cells(id, "$select=Updateable"));
    let values = || (0..9).map(|_| shown("Value").0).collect::<Vec<String>>();
    let kept = values();
    for id in &kept {
        assert!(pending(id), "marked for values alone");
    }
    // Other properties leave them; the first `Updateable` marks them.
    let (id, _) = shown("Ordinal,Value,FormattedValue,RuleDerived,HasPicklist");
    cells(&id, "$select=RuleDerived,HasPicklist,Consolidated&$filter=RuleDerived");
    assert!(pending(&id), "marked for other properties");
    assert_eq!(all(&id), want, "after other properties");
    assert!(!pending(&id));
    let (id, body) = shown("Value,Updateable");
    assert_eq!(updateables(&json!({ "value": body["Cells"] })), want, "shown by the query");
    assert!(!pending(&id));
    // First readers at once.
    let (id, _) = shown("Value");
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| assert_eq!(all(&id), want, "readers at once"));
        }
    });
    // Later writes of the sandbox (one back to the base's value) and of the
    // cube (one the sandbox's value).
    write_in(&s, "Admin", "sb", &[(1, "m1", json!(3)), (2, "m5", json!(0)), (0, "mS", json!("later"))]);
    let base = |r: &str, m: &str, v: Value| {
        let path = format!("Cubes('Q')/{SCHEMA_ALIAS}.Update");
        admin(&s, "POST", &path, json!({ "Cells": [{ "Tuple": [r, m] }], "Value": v }));
    };
    base("r1", "m1", json!(7));
    base("r2", "mS", json!("hello"));
    assert_eq!(all(&kept[0]), want, "after later writes");
    let page = updateables(&cells(&kept[1], "$select=Updateable&$skip=14&$top=20"));
    assert_eq!(page, want[14..34], "a page after later writes");
    assert_eq!(all(&kept[1]), want, "every cell after a page");
    let now = all(&shown("Value").0);
    assert_ne!(now, want, "a query made since");
    assert_eq!((now[at(0, "m1")], now[at(1, "m1")]), (PLAIN, PLAIN | CHANGED));
    // Published, written again and taken away.
    admin(&s, "POST", &format!("Sandboxes('sb')/{SCHEMA_ALIAS}.Publish"), json!({}));
    assert_eq!(all(&kept[2]), want, "after a publish");
    write_in(&s, "Admin", "sb", &[(2, "mS", json!("later"))]);
    let changed = cells(&kept[3], "$filter=(Updateable div 16) mod 2 eq 1&$select=Ordinal");
    let changed: Vec<u64> =
        changed["value"].as_array().unwrap().iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect();
    let expected: Vec<u64> = (0..want.len() as u64).filter(|&i| want[i as usize] & CHANGED != 0).collect();
    assert_eq!(changed, expected, "$filter after a publish");
    let k = at(3, "mT");
    let one = get(&s, "Admin", &format!("Cellsets('{}')/Cells({k})?$select=Updateable", kept[4]));
    assert_eq!(one["Updateable"].as_u64(), Some(want[k]), "a cell alone");
    admin(&s, "DELETE", "Sandboxes('sb')", Value::Null);
    assert_eq!(all(&kept[5]), want, "after the sandbox was deleted");
    assert!(pending(&kept[6]));
    admin(&s, "DELETE", "Cubes('Q')", Value::Null);
    let marked: Vec<bool> = all(&kept[6]).iter().map(|u| u & CHANGED != 0).collect();
    // (No cube any more says which cells are a rule's.)
    for (k, w) in want.iter().enumerate().filter(|(_, w)| **w & 0x1000_0000 == 0) {
        assert_eq!(marked[k], w & CHANGED != 0, "cell {k} after the cube was deleted");
    }
}

/// What gives a cell its value is the same to everybody who sees it: the
/// administrator's `RuleDerived` and rule's bit of `Updateable` are those of
/// every other reader, whatever they may write. Rules that leave cells to
/// what is stored by their area (`STET`), by a condition over a cell, or that
/// pass every one on (`CONTINUE`), of leaves, consolidations and text; readers
/// with `READ` of the cube, an element or a cell, all rights, and nobody's
/// under a lock and a reservation; through a listing, the streamed writer,
/// the query's answer, `$filter` and a sandbox. Of a hidden cell it is told
/// whether a statement is for it, not what that comes to: a condition over
/// cells the reader may not see would show by it.
#[test]
fn what_gives_a_cell_its_value_is_the_same_to_every_reader() {
    let s = serve_secured();
    let ok = |method: &str, path: &str, body: Value| admin(&s, method, path, body);
    let figures = ["plain", "area", "cond", "pass", "leaf", "any", "above", "twice", "note", "said", "kept"];
    ok("POST", "Dimensions", dimension("Quay", "q1 q2 q3 qT:C", "qT>q1 qT>q2 qT>q3"));
    let kinds: Vec<String> = figures
        .iter()
        .map(|f| if ["note", "said", "kept"].contains(f) { format!("{f}:S") } else { f.to_string() })
        .collect();
    ok("POST", "Dimensions", dimension("Load", &kinds.join(" "), ""));
    ok("POST", "Cubes", cube("Berths", &["Quay", "Load"]));
    let ti = |prolog: &str| {
        let r = ok("POST", "ExecuteProcessWithReturn", json!({ "Process": { "PrologProcedure": prolog } }));
        assert_eq!(r.body["ProcessExecuteStatusCode"], "CompletedSuccessfully", "{prolog}: {}", r.text);
    };
    let mut cells = String::new();
    for (q, v) in [("q1", 5), ("q2", 0), ("q3", 7)] {
        for f in ["plain", "area", "cond", "pass", "leaf", "above", "twice"] {
            let v = if f == "plain" { v } else { v + 1 };
            cells.push_str(&format!("CellPutN({v}, 'Berths', '{q}', '{f}');\n"));
        }
        cells.push_str(&format!("CellPutS('n', 'Berths', '{q}', 'note');\nCellPutS('k', 'Berths', '{q}', 'kept');\n"));
    }
    ti(&cells);
    let rules = "['q1','area'] = N: STET;\n['area'] = N: 3;\n['cond'] = N: IF(['plain'] > 0, STET, 4);\n\
                 ['pass'] = N: CONTINUE;\n['leaf'] = N: 1;\n['any'] = 2;\n['above'] = C: 9;\n\
                 ['twice'] = N: IF(['plain'] > 6, CONTINUE, STET);\n['twice'] = N: 8;\n\
                 ['note'] = S: STET;\n['said'] = S: 'ruled';\n['kept'] = S: IF(['plain'] > 0, STET, 'ruled');";
    ok("PATCH", "Cubes('Berths')", json!({ "Rules": rules }));
    for g in ["Writers", "Lookers", "Gated", "Spotted", "Blind"] {
        ok("POST", "Groups", json!({ "Name": g }));
    }
    for (u, g) in [("wr", "Writers"), ("lk", "Lookers"), ("gt", "Gated"), ("sp", "Spotted"), ("bl", "Blind")] {
        add_user(&s, u, &[g]);
    }
    ok("POST", "Cubes", cube("}CubeSecurity", &["}Cubes", "}Groups"]));
    ok("POST", "Cubes", cube("}ElementSecurity_Quay", &["Quay", "}Groups"]));
    ok("POST", "Cubes", cube("}CellSecurity_Berths", &["Quay", "Load", "}Groups"]));
    let mut rights = String::new();
    for g in ["Writers", "Lookers", "Gated", "Spotted", "Blind"] {
        let level = |only: &str| if g == only { "READ" } else { "WRITE" };
        rights.push_str(&format!("CellPutS('{}', '}}CubeSecurity', 'Berths', '{g}');\n", level("Lookers")));
        for q in ["q1", "q2", "q3", "qT"] {
            rights.push_str(&format!("CellPutS('{}', '}}ElementSecurity_Quay', '{q}', '{g}');\n", level("Gated")));
            for f in figures {
                let level = if g == "Blind" && (q == "q1" || q == "q2") { "NONE" } else { level("Spotted") };
                rights.push_str(&format!("CellPutS('{level}', '}}CellSecurity_Berths', '{q}', '{f}', '{g}');\n"));
            }
        }
    }
    ti(&rights);
    let columns: Vec<String> = figures.iter().map(|f| format!("[Load].[Load].[{f}]")).collect();
    let mdx = format!(
        "SELECT {{{}}} ON 0, {{[Quay].[Quay].[q1], [Quay].[Quay].[q2], [Quay].[Quay].[q3], [Quay].[Quay].[qT]}} ON 1 \
         FROM [Berths]",
        columns.join(", ")
    );
    // Per road: whether a rule gives each cell, by `RuleDerived` and by
    // `Updateable`, which agree; and `Updateable` as it is.
    let seen = |who: &str, sandbox: &str| -> Vec<(&'static str, Vec<bool>, Vec<u64>)> {
        let select = "$select=Ordinal,Updateable,RuleDerived";
        let q = if sandbox.is_empty() { String::new() } else { format!("&!sandbox={sandbox}") };
        // (Signed in once: a password takes its time.)
        let cookie = tags::session(&s, who);
        let read = |path: &str| {
            let r = s.send("GET", path, &[("Cookie", &cookie)], &Value::Null);
            assert_eq!(r.status, 200, "{path}: {}", r.text);
            r.body
        };
        let made = |expand: &str| {
            let r = s.send("POST", expand, &[("Cookie", &cookie)], &json!({ "MDX": mdx }));
            assert_eq!(r.status, 201, "{who}: {}", r.text);
            r.body
        };
        let id = || made(&format!("ExecuteMDX?$select=ID{q}"))["ID"].as_str().unwrap().to_string();
        let last = figures.len() * 4 - 1;
        let listing = read(&format!("Cellsets('{}')/Cells?{select}{q}", id()))["value"].clone();
        let part = format!("{SCHEMA_ALIAS}.GetPartition(Begin=0,End={last})");
        let streamed = read(&format!("Cellsets('{}')/{part}?{select}{q}", id()))["value"].clone();
        let answer = made(&format!("ExecuteMDX?$expand=Cells({select}){q}"))["Cells"].clone();
        let roads = [("listing", listing), ("streamed", streamed), ("answer", answer)].map(|(road, cells)| {
            let cells = cells.as_array().unwrap();
            assert_eq!(cells.len(), last + 1, "{who}: {road}");
            let bits: Vec<u64> = cells.iter().map(|c| c["Updateable"].as_u64().unwrap()).collect();
            let ruled: Vec<bool> = cells.iter().map(|c| c["RuleDerived"].as_bool().unwrap()).collect();
            assert_eq!(
                ruled,
                bits.iter().map(|b| b & 0x04 != 0).collect::<Vec<_>>(),
                "{who}: {road}: the two disagree"
            );
            (road, ruled, bits)
        });
        let found = read(&format!("Cellsets('{}')/Cells?$filter=RuleDerived&$select=Ordinal{q}", id()));
        let found: Vec<u64> =
            found["value"].as_array().unwrap().iter().map(|c| c["Ordinal"].as_u64().unwrap()).collect();
        let ruled = (0..=last as u64).map(|i| found.contains(&i)).collect();
        roads.into_iter().chain([("filter", ruled, Vec::new())]).collect()
    };
    let (yes, no) = (true, false);
    //          plain area cond pass leaf any above twice note said kept
    let want = [
        [no, no, no, no, yes, yes, no, no, no, yes, no],
        [no, yes, yes, no, yes, yes, no, no, no, yes, yes],
        [no, yes, no, no, yes, yes, no, yes, no, yes, no],
        [no, no, no, no, no, yes, yes, no, no, yes, no],
    ]
    .concat();
    // Of the two rows hidden from one reader (`cond`, `kept` and `area` are a
    // rule's in one of them alone):
    let hidden = [no, yes, yes, yes, yes, yes, no, yes, yes, yes, yes];
    let readers = ["Admin", "wr", "lk", "gt", "sp", "bl"];
    let all = |state: &str, sandbox: &str| {
        for who in readers.into_iter().filter(|w| sandbox.is_empty() || *w == "Admin" || *w == "wr") {
            for (road, ruled, bits) in seen(who, sandbox) {
                for i in 0..want.len() {
                    let cell =
                        format!("{who}, {road}, {state}: q{} {}", i / figures.len() + 1, figures[i % figures.len()]);
                    let unseen = who == "bl" && i < 2 * figures.len();
                    let want = if unseen { hidden[i % figures.len()] } else { want[i] };
                    assert_eq!(ruled[i], want, "{cell}");
                    // (Who may not write reads the write bits alone otherwise.)
                    let read_only = unseen || matches!(who, "lk" | "gt" | "sp") || state == "locked";
                    if !bits.is_empty() && read_only {
                        assert_eq!(bits[i], if want { READ_RULE } else { READ }, "{cell}");
                    }
                }
            }
        }
    };
    all("as it is", "");
    for who in ["Admin", "wr"] {
        let body = json!({ "Name": "sb", "IncludeInSandboxDimension": false });
        let made = s.send("POST", "Sandboxes", &[("Authorization", &auth(who))], &body);
        assert!(made.status < 300, "{}", made.text);
    }
    all("through a sandbox", "sb");
    ti("SecurityOverlayCreateGlobalDefault('Berths', '1:0');\nSecurityOverlayGlobalLockCell(1, 'Berths', 'q2');");
    all("under an overlay", "");
    ti("CellPutS('ALLOWED', '}CubeProperties', 'Berths', 'DATARESERVATIONMODE');\n\
        CubeDataReservationAcquire('Berths', 'Admin', 0, 'q1|area');");
    all("reserved", "");
    ok("POST", &format!("Cubes('Berths')/{SCHEMA_ALIAS}.Lock"), json!({}));
    all("locked", "");
}
