//! A cell has one value, whoever asks: a user from whom elements or cells
//! are hidden is shown the value everybody else is, or none, never one
//! worked out for that user alone. Asked of every form a cell is read in,
//! over every element and every cell of a small model hidden in turn.

use saltydb_core::config::SyncMode;
use saltydb_core::dimension::AttributeKind;
use saltydb_core::mdx::{AllowAll, MdxOptions, MemberFilter};
use saltydb_core::{AttrValue, CellValue, CellWrite, Cube, Database, DatabaseConfig, ElementType, Op};
use std::collections::HashMap;
use std::sync::Arc;

struct Db {
    db: Arc<Database>,
    _dir: tempfile::TempDir,
}

/// The hierarchies of P, as every parent and its children, each once:
///   P:   T (X (a b) Y (c d))      Alt: N (S (a c) R (b d))
/// Num: T 5, X 30, Y 1, N 40, S 3, R 20, a 10, b 9, c 2.5, d 7
/// C of P and M: v of a to d 1, 2, 4, 8; w one more; t a text; ratio, num,
/// calc and far by rules (far of D, of P and M too, v there 10 times that of C).
/// Q of M and L has no P.
fn build() -> Db {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("One", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops: Vec<Op> = ["P", "M", "L"].map(|name| Op::CreateDimension { name: name.into() }).into();
    ops.push(Op::CreateHierarchy { dimension: "P".into(), name: "Alt".into() });
    let all = [
        ("P", "", "T X Y a b c d"),
        ("P", "Alt", "N S R a c b d"),
        ("M", "", "v w ratio num calc far t"),
        ("L", "", "l"),
    ];
    for (d, h, names) in all {
        for n in names.split(' ') {
            let element_type = match n {
                "t" => ElementType::String,
                n if n.chars().all(char::is_uppercase) => ElementType::Consolidated,
                _ => ElementType::Numeric,
            };
            ops.push(Op::AddElement { dimension: d.into(), hierarchy: h.into(), name: n.into(), element_type });
        }
    }
    for (h, edges) in [("", "TX TY Xa Xb Yc Yd"), ("Alt", "NS NR Sa Sc Rb Rd")] {
        for e in edges.split(' ') {
            let (parent, child) = (e[..1].into(), e[1..].into());
            ops.push(Op::AddEdge { dimension: "P".into(), hierarchy: h.into(), parent, child, weight: 1.0 });
        }
    }
    for (name, dimensions) in [("C", ["P", "M"]), ("D", ["P", "M"]), ("Q", ["M", "L"])] {
        ops.push(Op::CreateCube { name: name.into(), dimensions: dimensions.map(Into::into).into() });
    }
    ops.push(Op::AddAttribute { dimension: "P".into(), name: "Num".into(), kind: AttributeKind::Numeric });
    let rules = "['ratio'] = ['v'] \\ ['w']; ['num'] = N: ['v'] * 2 + ATTRN('P', !P, 'Num');
        ['calc'] = C: ['v'] + ELCOMPN('P', !P) + DIMSIZ('P'); ['calc'] = N: DB('C', ELPAR('P', !P, 1), 'v');
        ['far'] = DB('D', !P, 'v');";
    ops.push(Op::SetRules { cube: "C".into(), rules: Some(rules.into()) });
    db.execute(ops).unwrap();
    assert!(saltydb_core::rules::check(rules, &db.model(), db.model().cube("C").unwrap()).is_empty());
    for (h, e, n) in [
        ("P", "T", 5.0),
        ("P", "X", 30.0),
        ("P", "Y", 1.0),
        ("Alt", "N", 40.0),
        ("Alt", "S", 3.0),
        ("Alt", "R", 20.0),
        ("P", "a", 10.0),
        ("P", "b", 9.0),
        ("P", "c", 2.5),
        ("P", "d", 7.0),
    ] {
        db.execute(vec![Op::SetAttribute {
            dimension: "P".into(),
            hierarchy: h.into(),
            element: e.into(),
            attribute: "Num".into(),
            value: Some(AttrValue::Number(n)),
        }])
        .unwrap();
    }
    for (e, n) in [("a", 1.0), ("b", 2.0), ("c", 4.0), ("d", 8.0)] {
        write(&db, "C", [e, "v"], n);
        write(&db, "C", [e, "w"], n + 1.0);
        write(&db, "C", [e, "t"], format!("t{e}"));
        write(&db, "D", [e, "v"], n * 10.0);
    }
    write(&db, "Q", ["v", "l"], 1.0);
    Db { db, _dir: dir }
}

fn write(db: &Database, cube: &str, at: [&str; 2], v: impl Into<CellValue>) {
    let model = db.model();
    let coords = model.resolve(model.cube(cube).unwrap(), &at.map(Into::into)).unwrap();
    db.execute(vec![Op::WriteCells { cube: cube.into(), cells: vec![CellWrite { coords, value: v.into() }] }]).unwrap();
}

/// A user from whom elements of P and cells are hidden, by their names.
struct User<'a> {
    db: &'a Db,
    elements: Vec<&'a str>,
    cells: Vec<(&'a str, [&'a str; 2])>,
}

impl User<'_> {
    fn name(&self, dimension: &str, e: u32) -> String {
        self.db.db.model().dimension(dimension).unwrap().element_name(e).to_string()
    }
}

impl MemberFilter for User<'_> {
    fn visible(&self, dimension: &str, _: &str, e: u32) -> bool {
        dimension != "P" || !self.elements.contains(&&*self.name(dimension, e))
    }
    fn restricts_elements(&self) -> bool {
        !self.elements.is_empty()
    }
    fn hides_cells(&self, cube: &Cube) -> bool {
        self.cells.iter().any(|(c, _)| *c == cube.name())
    }
    fn cell_hidden(&self, cube: &Cube, at: &[u32]) -> bool {
        let names: Vec<String> = cube.dimensions().iter().zip(at).map(|(d, e)| self.name(d, *e)).collect();
        self.cells.iter().any(|(c, k)| *c == cube.name() && k[..] == names[..])
    }
}

/// A query's cells by the names of their row and column: `None` for one
/// that is empty or hidden.
type Shown = HashMap<(String, String), Option<String>>;

fn shown(db: &Db, q: &str, cell_by_cell: bool, filter: &dyn MemberFilter) -> Shown {
    let opts = MdxOptions { cell_by_cell, ..Default::default() };
    let r = saltydb_core::mdx::parse_query(q)
        .and_then(|q| saltydb_core::mdx::execute(&db.db.model(), &q, opts, filter))
        .unwrap_or_else(|e| panic!("{q}: {e}"));
    let names = |axis: usize| -> Vec<String> {
        let of = |t: Vec<String>| t.join("&");
        r.axes[axis].tuples.iter().map(|t| of(t.iter().map(|m| m.name.to_string()).collect())).collect()
    };
    let (columns, rows) = (names(0), names(1));
    let mut out = Shown::new();
    for (i, row) in rows.iter().enumerate() {
        for (j, column) in columns.iter().enumerate() {
            let c = r.cells.get(i * columns.len() + j).unwrap();
            let value = match c.value {
                _ if c.hidden || c.is_null => None,
                CellValue::Number(n) => Some(n.to_string()),
                CellValue::String(s) => Some(s).filter(|s| !s.is_empty()),
            };
            out.insert((row.clone(), column.clone()), value);
        }
    }
    out
}

const LEAVES: [&str; 4] = ["a", "b", "c", "d"];
const HIDDEN: [&str; 10] = ["T", "X", "Y", "a", "b", "c", "d", "N", "S", "R"];

/// The users asked as: each element hidden, two leaves, a whole side, and
/// each cell of v and of w of C and D and of Num, alone and with an element.
fn users(db: &Db) -> Vec<User<'_>> {
    let user = |elements: Vec<_>, cells: Vec<_>| User { db, elements, cells };
    let mut out: Vec<User<'_>> = HIDDEN.map(|e| user(vec![e], vec![])).into();
    out.push(user(vec!["b", "c"], vec![]));
    out.push(user(vec!["T", "N"], vec![]));
    out.push(user(vec!["X", "a", "b"], vec![]));
    for e in ["T", "X", "a", "b", "S"] {
        for (cube, m) in [("C", "v"), ("C", "w"), ("D", "v"), ("}ElementAttributes_P", "Num")] {
            out.push(user(vec![], vec![(cube, [e, m])]));
        }
        out.push(user(vec!["d"], vec![("C", [e, "v"])]));
    }
    out
}

fn own(e: &str) -> String {
    format!("[P].[{}].[{e}]", if ["N", "S", "R"].contains(&e) { "Alt" } else { "P" })
}

/// Rows of P alone, and of both its hierarchies.
fn rows() -> [String; 3] {
    let list = |all: &[&str]| all.iter().map(|e| own(e)).collect::<Vec<_>>().join(",");
    [
        format!("{{{}}}", list(&["T", "X", "Y", "a", "b", "c", "d"])),
        "{[P].[Alt].[N],[P].[Alt].[S],[P].[Alt].[R],[P].[Alt].[a],[P].[Alt].[b]}".into(),
        "{[P].[P].[T],[P].[P].[X],[P].[P].[Y],[P].[P].[a],[P].[P].[c]} * {[P].[Alt].[N],[P].[Alt].[S],[P].[Alt].[R]}"
            .into(),
    ]
}

/// What a calculated member reads as one cell: of the row, of a member
/// named, of one reached from it, of the dimension's default member, of
/// another cube and of attributes, by a rule and at a total.
fn reads() -> Vec<String> {
    let num = "[}ElementAttributes_P].[}ElementAttributes_P].[Num]";
    let mut out: Vec<String> = Vec::new();
    for m in ["v", "ratio", "num", "calc", "far", "t"].map(|m| format!("[M].[M].[{m}]")) {
        out.push(m.clone());
        out.push(format!("[C].({m})"));
    }
    let v = "[M].[M].[v]";
    out.push(format!("[D].({v})"));
    out.push(format!("[}}ElementAttributes_P].({num})"));
    for e in HIDDEN {
        let e = own(e);
        out.push(e.clone());
        out.push(format!("({e},{v})"));
        out.push(format!("({e},[M].[M].[ratio])"));
        out.push(format!("[C].({e},{v})"));
        out.push(format!("[D].({e},{v})"));
        out.push(format!("[}}ElementAttributes_P].({e},{num})"));
        out.push(format!("{e}.Properties(\"Num\")"));
    }
    out.push(format!("[C].([P].[P].[X],[P].[Alt].[S],{v})"));
    out.push(format!("[C].([P].[P].[T],[P].[Alt].[S],{v})"));
    out.push(format!("([P].[P].[Y],[P].[Alt].[N],{v})"));
    // Reached: the member there may be hidden, or none for anybody.
    let current = "[P].[P].CurrentMember";
    for at in [
        ".Parent",
        ".PrevMember",
        ".NextMember",
        ".Lag(2)",
        ".Lead(1)",
        ".FirstChild",
        ".LastChild",
        ".FirstSibling",
        ".LastSibling",
        ".Parent.Parent",
        ".Parent.PrevMember",
        ".Children.Item(5).Item(0)",
    ] {
        out.push(format!("({current}{at},{v})"));
        for e in ["a", "b", "X", "T"] {
            out.push(format!("([P].[P].[{e}]{at},{v})"));
        }
    }
    for at in [
        "Ancestor([P].[P].[a], 1)",
        "Ancestor([P].[P].[c], 2)",
        "OpeningPeriod([P].[P].Levels(2), [P].[P].[X])",
        "ClosingPeriod([P].[P].Levels(2), [P].[P].[X])",
        "ParallelPeriod([P].[P].Levels(1), 1, [P].[P].[d])",
        "StrToMember(\"[P].[P].[b]\")",
        "[P].[P].DefaultMember",
        "[P].[Alt].DefaultMember",
        "IIF(1 = 1, [P].[P].[b], [P].[P].[c])",
        "{[P].[P].[b]}.Item(0).Item(0)",
        "Filter({[P].[P].[b]}, 1 = 1).Item(0).Item(0)",
        "[Kept].Item(0).Item(0)",
    ] {
        out.push(format!("({at},{v})"));
        out.push(format!("[C].({at},{v})"));
    }
    out.push("[P].[P].DefaultMember.Properties(\"Num\", TYPED)".into());
    out.push("[P].[Num]".into());
    out
}

/// What a formula makes of cells of which any may be hidden from the user:
/// what it makes of them for everybody, or nothing.
fn formulas() -> Vec<String> {
    let v = "[M].[M].[v]";
    let b = format!("([P].[P].[b],{v})");
    let mut out: Vec<String> = [
        "{v} + 100",
        "{v} - ([P].[P].CurrentMember.PrevMember,{v})",
        "{v} / ([P].[P].[T],{v})",
        "{v} / ([P].[P].DefaultMember,{v})",
        "{b} + ([P].[P].[a],{v})",
        "{b} * 0 + 1",
        "-{b} + 5",
        "[P].[P].[b] + 1",
        "[C].([P].[P].[b],{v}) + 1",
        "[D].({v}) + {v}",
        "[}ElementAttributes_P].([P].[P].[b],[}ElementAttributes_P].[}ElementAttributes_P].[Num]) + 1",
        "[P].[P].[b].Properties(\"Num\", TYPED) + 1",
        "[P].[Num] + 1",
        "IIF({b} > 0, 1, 2)",
        "IIF({v} > 1, [P].[P].[c], [P].[P].[d])",
        "IIF([P].[P].[b].Name = \"b\", 1, 2)",
        "IIF(IsEmpty({v}), 1, 2)",
        "CoalesceEmpty({b}, 7)",
        "Abs({b}) + 1",
        "IIF([P].[P].[b] IS NULL, 1, 2)",
        "IIF({b} IS EMPTY, 1, 2)",
        "Round({v} / {b}, 1) + 1",
        "CASE WHEN {v} > 1 THEN 3 ELSE 4 END",
        "CASE {b} WHEN 2 THEN 3 ELSE 4 END",
        "{v} > 1 AND 1 = 1",
        "[M].[M].[inner] * 2 + 1",
        "([P].[P].[b],[M].[M].[inner]) + 1",
        "[C].([P].[P].[b],[M].[M].[inner]) + 1",
        "[C].([P].[P].[X],[P].[Alt].[S],{v}) + 1",
        "{v} + Count({[P].[P].[Y],[P].[P].[X].Parent.Children.Item(0)}) * 0",
    ]
    .iter()
    .map(|x| x.replace("{v}", v).replace("{b}", &b))
    .collect();
    // (Asked again once it is known: a hidden cell is not kept as an empty
    // one.)
    out.push("[M].[M].[inner]".into());
    out.push("[M].[M].[inner] + 3".into());
    out
}

/// Asks everything of a query of `from` as every user, by both paths, and
/// holds it against what everybody else is shown.
#[track_caller]
fn hold(db: &Db, from: &str, measure: &str, reads: &[String], rows: &str, more: &str) {
    for some in reads.chunks(12) {
        let members: Vec<String> =
            some.iter().enumerate().map(|(i, x)| format!("MEMBER {measure}.[x{i}] AS {x}")).collect();
        let columns: Vec<String> = (0..some.len()).map(|i| format!("{measure}.[x{i}]")).collect();
        let inner =
            if measure == "[M].[M]" { "MEMBER [M].[M].[inner] AS [M].[M].[v] + ([P].[P].[b],[M].[M].[v])" } else { "" };
        let q = format!(
            "WITH SET [Kept] AS {{[P].[P].[b]}} {inner} {} SELECT {{{}{more}}} ON 0, {rows} ON 1 FROM [{from}]",
            members.join(" "),
            columns.join(",")
        );
        let everybody = shown(db, &q, false, &AllowAll);
        assert_eq!(everybody, shown(db, &q, true, &AllowAll), "{q}");
        for user in users(db) {
            for cell_by_cell in [false, true] {
                for ((row, column), value) in shown(db, &q, cell_by_cell, &user) {
                    let all = &everybody[&(row.clone(), column.clone())];
                    let read = column.strip_prefix('x').and_then(|i| some.get(i.parse::<usize>().ok()?));
                    assert!(
                        value.is_none() || value == *all,
                        "{} at {row} (cell by cell: {cell_by_cell}) is {value:?} to one from whom {:?} {:?} are \
                         hidden and {all:?} to others",
                        read.unwrap_or(&column),
                        user.elements,
                        user.cells,
                    );
                }
            }
        }
    }
}

#[test]
fn a_cell_read_in_any_form_has_one_value() {
    let db = build();
    let measures = ",[M].[M].[v],[M].[M].[ratio],[M].[M].[num],[M].[M].[calc],[M].[M].[far],[M].[M].[t]";
    for rows in rows() {
        hold(&db, "C", "[M].[M]", &reads(), &rows, measures);
    }
}

#[test]
fn a_formula_over_hidden_cells_has_one_value() {
    let db = build();
    for rows in rows() {
        hold(&db, "C", "[M].[M]", &formulas(), &rows, ",[M].[M].[v]");
    }
    // Over enough cells, and of formulas alone that name their members, a
    // grid reads its cells together.
    let (b, v) = ("([P].[P].[b],[M].[M].[v])", "[M].[M].[v]");
    let named = [format!("{b} + ([P].[P].[a],{v})"), format!("IIF({b} > 1, {v}, 5)"), format!("{v} * 2")];
    let names = "[P].[P].[T],[P].[P].[X],[P].[P].[Y],[P].[P].[a],[P].[P].[c],[P].[P].[d]";
    let rows = format!("{{{}}}", [names; 20].join(","));
    hold(&db, "C", "[M].[M]", &named, &rows, "");
}

/// A condition of an axis goes on where a cell is hidden, as empty: the
/// rows are the user's, their cells everybody's. And what works over a set
/// goes on without what is hidden in it.
#[test]
fn a_condition_and_a_set_go_on_without_hidden_cells() {
    let db = build();
    let user = User { db: &db, elements: vec![], cells: vec![("C", ["b", "v"])] };
    let q =
        "WITH MEMBER [M].[M].[x] AS [M].[M].[v] + 10 MEMBER [M].[M].[y] AS Sum({[P].[P].[X].Children}, [M].[M].[x]) \
             MEMBER [M].[M].[z] AS Count(Filter({[P].[P].[X].Children}, [M].[M].[x] > 10)) \
             SELECT {[M].[M].[x],[M].[M].[y],[M].[M].[z]} ON 0, \
             {Filter({[P].[P].[a],[P].[P].[b],[P].[P].[c]}, [M].[M].[x] > 10), [P].[P].[b]} ON 1 FROM [C]";
    for cell_by_cell in [false, true] {
        let got = shown(&db, q, cell_by_cell, &user);
        let at = |row: &str, column: &str| got[&(row.to_string(), column.to_string())].clone();
        assert_eq!(got.len(), 9);
        assert_eq!([at("a", "x"), at("b", "x"), at("c", "x")], [Some("11".into()), None, Some("14".into())]);
        assert_eq!([at("a", "y"), at("a", "z")], [Some("11".into()), Some("1".into())]);
    }
}

/// From a cube without the dimension, where what the tuple leaves out has
/// no member in the row at all.
#[test]
fn a_cell_read_from_a_cube_without_the_dimension_has_one_value() {
    let db = build();
    let of_a_cube = |x: &&String| x.contains("].(") || x.contains("Properties") || x.contains("[Num]");
    let reads: Vec<String> = reads().iter().filter(of_a_cube).filter(|x| !x.contains("Filter")).cloned().collect();
    hold(&db, "Q", "[M].[M]", &reads, "{[L].[L].[l]}", ",[M].[M].[v]");
}

/// An attribute cube's own cells, where members meet at several leaves:
/// everybody's sum, or none.
#[test]
fn a_sum_of_attributes_has_one_value() {
    let db = build();
    let num = "[}ElementAttributes_P].[}ElementAttributes_P].[Num]";
    let reads = [num.to_string(), format!("[}}ElementAttributes_P].({num})"), format!("([P].[P].[X],{num})")];
    for rows in rows() {
        hold(
            &db,
            "}ElementAttributes_P",
            "[}ElementAttributes_P].[}ElementAttributes_P]",
            &reads,
            &rows,
            &format!(",{num}"),
        );
    }
}

/// What a formula makes of cells the user may read each is what it makes
/// of them for everybody, an aggregate of them too: other cells of the
/// cube being hidden changes nothing.
#[test]
fn a_formula_over_cells_the_user_reads_has_one_value() {
    let db = build();
    let agg = |set: &str| format!("Aggregate({{{set}}})");
    // b hidden is none of the cells read; nor are X's own, of which a and
    // b are the children.
    let cases = [
        (vec![], vec![("C", ["b", "v"])], agg("[P].[P].[a],[P].[P].[c]")),
        (vec![], vec![("C", ["X", "v"]), ("C", ["X", "ratio"])], agg("[P].[P].[X].Children")),
        (vec![], vec![("C", ["b", "w"])], agg("[P].[P].[X],[P].[P].[Y]")),
        (vec!["b"], vec![("C", ["b", "v"])], agg("[P].[P].[X],[P].[P].[Y]")),
        (vec!["b"], vec![], "[P].[P].[X] - [P].[P].[Y] * 2".into()),
        (vec!["T"], vec![], "[P].[P].[X] / [P].[P].[Y]".into()),
    ];
    for (elements, cells, x) in cases {
        let q = format!(
            "WITH MEMBER [P].[P].[z] AS {x} SELECT {{[M].[M].[v],[M].[M].[w],[M].[M].[ratio],[M].[M].[far]}} ON 0, \
             {{[P].[P].[z]}} ON 1 FROM [C]"
        );
        let user = User { db: &db, elements, cells };
        let everybody = shown(&db, &q, false, &AllowAll);
        assert!(everybody.values().all(Option::is_some), "{q} {everybody:?}");
        for cell_by_cell in [false, true] {
            assert_eq!(shown(&db, &q, cell_by_cell, &user), everybody, "{x} to one without {:?}", user.elements);
        }
    }
    // Two aggregates that cross: v and w (5 + 7) of a and c.
    let q = "WITH MEMBER [P].[P].[z] AS Aggregate({[P].[P].[a],[P].[P].[c]}) \
             MEMBER [M].[M].[y] AS Aggregate({[M].[M].[v],[M].[M].[w]}) SELECT {[M].[M].[y]} ON 0, {[P].[P].[z]} ON 1 FROM [C]";
    for hidden in [["b", "v"], ["a", "ratio"]] {
        let user = User { db: &db, elements: vec![], cells: vec![("C", hidden)] };
        assert_eq!(shown(&db, q, false, &user).into_values().collect::<Vec<_>>(), [Some("12".to_string())]);
    }
}

/// Everybody's default member decides whether the row that names it is the
/// other member's cell or one where the two meet: `S` alone has a rule of
/// its own, the total of the leaves under T and S has none.
#[test]
fn rows_with_the_default_member_are_the_same_cell_to_everybody() {
    let db = build();
    db.db.execute(vec![Op::SetRules { cube: "D".into(), rules: Some("['P':'Alt':'S', 'w'] = C: 5;".into()) }]).unwrap();
    // T and S are S; Y the default member of the hierarchy, T and S meet.
    for (default, want) in [("", Some("5")), ("Y", None)] {
        db.db
            .execute(vec![Op::SetHierarchyProperties {
                dimension: "P".into(),
                hierarchy: "P".into(),
                level_names: Vec::new(),
                default_member: default.into(),
            }])
            .unwrap();
        let q = "SELECT {[M].[M].[w]} ON 0, {([P].[P].[T],[P].[Alt].[S])} ON 1 FROM [D]";
        let cell = |user: &dyn MemberFilter| shown(&db, q, false, user).into_values().next().unwrap();
        assert_eq!(cell(&AllowAll).as_deref(), want, "{default}");
        for hidden in ["Y", "X", "a"] {
            assert_eq!(cell(&User { db: &db, elements: vec![hidden], cells: vec![] }).as_deref(), want, "{hidden}");
        }
        // The same named with its cube, from one without the dimension.
        let q = "WITH MEMBER [M].[M].[x] AS [D].([P].[P].[T],[P].[Alt].[S],[M].[M].[w]) SELECT {[M].[M].[x]} ON 0, {[L].[L].[l]} ON 1 FROM [Q]";
        let cell = |user: &dyn MemberFilter| shown(&db, q, false, user).into_values().next().unwrap();
        for hidden in ["Y", "X", "a"] {
            assert_eq!(cell(&User { db: &db, elements: vec![hidden], cells: vec![] }), cell(&AllowAll), "{hidden}");
        }
    }
}

/// The leaves' own names say nothing of the model's size here: a guard that
/// the test hides what it means to.
#[test]
fn hidden_cells_and_elements_are_shown_empty() {
    let db = build();
    let q = "SELECT {[M].[M].[v]} ON 0, {[P].[P].[a],[P].[P].[b],[P].[P].[X]} ON 1 FROM [C]";
    for e in LEAVES {
        let user = User { db: &db, elements: vec![e], cells: vec![] };
        assert!(!shown(&db, q, false, &user).contains_key(&(e.to_string(), "v".to_string())));
    }
    // (The engine leaves the values of the cube's own cells to the server,
    // which blanks them; what a formula reads is empty.)
    let q = "WITH MEMBER [M].[M].[x] AS [M].[M].[v] SELECT {[M].[M].[x]} ON 0, {[P].[P].[a],[P].[P].[b]} ON 1 FROM [C]";
    let user = User { db: &db, elements: vec![], cells: vec![("C", ["b", "v"])] };
    let got = shown(&db, q, false, &user);
    assert_eq!(got[&("b".to_string(), "x".to_string())], None);
    assert_eq!(got[&("a".to_string(), "x".to_string())].as_deref(), Some("1"));
}

/// A count, a place or a distance read from a cell is each row's own, in a
/// set written out too. (Such a set was kept from the second row on: every
/// later row had the head of the second.)
#[test]
fn a_count_read_from_a_cell_is_each_rows_own() {
    let db = build();
    for (e, n) in [("a", 1.0), ("b", 2.0), ("c", 0.0), ("d", 3.0)] {
        write(&db.db, "C", [e, "v"], n);
    }
    let four = "{[P].[P].[a],[P].[P].[b],[P].[P].[c],[P].[P].[d]}";
    // Rows a, b, c, d: v is 1, 2, 0, 3. (c's rests on no value at all.)
    for (x, want) in [
        ("Count(Head({4}, [M].[M].[v])) + 10", ["11", "12", "10", "13"]),
        ("Count(Tail({4}, ([M].[M].[v]))) + 10", ["11", "12", "10", "13"]),
        ("Count(Subset({4}, [M].[M].[v])) + 10", ["13", "12", "14", "11"]),
        ("Sum({{4}.Item([M].[M].[v]).Item(0)}, ([M].[M].[w]))", ["3", "5", "2", "9"]),
        ("Sum({[P].[P].[a].Lead([M].[M].[v])}, ([M].[M].[w]))", ["3", "5", "2", "9"]),
    ] {
        let x = x.replace("{4}", four);
        let q = format!("WITH MEMBER [M].[M].[x] AS {x} SELECT {{[M].[M].[x]}} ON 0, {four} ON 1 FROM [C]");
        for cell_by_cell in [false, true] {
            let got = shown(&db, &q, cell_by_cell, &AllowAll);
            let row = |e: &str| got[&(e.to_string(), "x".to_string())].clone().unwrap_or_default();
            assert_eq!(LEAVES.map(row), want, "{x} (cell by cell: {cell_by_cell})");
        }
    }
}
