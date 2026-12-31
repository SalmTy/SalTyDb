//! A cell has one value, whoever asks: a user from whom elements or cells
//! are hidden is shown the value everybody else is, or none, never one
//! worked out for that user alone. Asked of every form a cell is read in,
//! over every element and every cell of a small model hidden in turn.

use saltydb_core::compat::NAME_PREFIX;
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
    /// (Everybody has a private subset `Mine`, of what is in `Kids`.)
    fn private_subset(&self, d: &str, h: &str, name: &str) -> Option<Arc<saltydb_core::dimension::Subset>> {
        let model = self.db.db.model();
        let kids = model.dimension(d).ok()?.hierarchy(h)?.subset("Kids").filter(|_| name == "Mine");
        kids.map(|s| Arc::new(saltydb_core::dimension::Subset { name: "Mine".into(), ..s.clone() }))
    }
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

/// What a formula asks about members, any of which may be hidden from the
/// user: told of everybody, or nothing, never no for that user alone.
fn questions() -> Vec<String> {
    let current = "[P].[P].CurrentMember";
    let mut out = Vec::new();
    for e in ["T", "X", "Y", "a", "b"] {
        let e = format!("[P].[P].[{e}]");
        for asked in [
            format!("IsAncestor({e}, {current})"),
            format!("IsAncestor({current}, {e})"),
            format!("IsSibling({e}, {current})"),
            format!("IsSibling({current}, {e})"),
            format!("IsLeaf({e})"),
            format!("IsLeaf({{{e}}})"),
            format!("IsLeaf({current}.Parent)"),
            format!("IsLeaf({current}.FirstChild)"),
            format!("IsGeneration({e}, 1)"),
            format!("{current} IS {e}"),
            format!("NOT ({current} IS {e})"),
            format!("{current}.Parent IS {e}"),
            format!("{current}.Parent IS {e}.Parent"),
            format!("{current}.Level IS {e}.Level"),
            format!("{e}.Hierarchy IS [P].[P]"),
            format!("{{{e}}} IS NULL"),
        ] {
            out.push(format!("IIF({asked}, 1, 2)"));
        }
        out.push(format!("{e}.Value + 1"));
        out.push(format!("({e},[M].[M].[v]).Value + 1"));
        out.push(format!("CoalesceEmpty({{{e}}}, 7)"));
        out.push(format!("Len(MemberToStr({e}))"));
        out.push(format!("Len(TupleToStr(({e},[M].[M].[v])))"));
        out.push(format!("{e}.Level.Ordinal + 5"));
        out.push(format!("Len({e}.Level.Name)"));
        out.push(format!("Rank({e}, {{{e}}}) + 1"));
        out.push(format!("({{{e}}},[M].[M].[v])"));
        out.push(format!("[C].({{{e}}},[M].[M].[v])"));
        out.push(format!("[C].({{{e}}},[M].[M].[v]) + 1"));
    }
    out
}

/// Asks everything of a query of `from` as every user, by both paths, and
/// holds it against what everybody else is shown.
#[track_caller]
fn hold(db: &Db, from: &str, measure: &str, reads: &[String], rows: &str, more: &str) {
    hold_for(db, users(db), from, measure, reads, rows, more);
}

/// How many cells it held that the users were shown, and how many not.
#[track_caller]
fn hold_for(
    db: &Db,
    users: Vec<User<'_>>,
    from: &str,
    measure: &str,
    reads: &[String],
    rows: &str,
    more: &str,
) -> [usize; 2] {
    let mut held = [0; 2];
    for some in reads.chunks(12) {
        let members: Vec<String> =
            some.iter().enumerate().map(|(i, x)| format!("MEMBER {measure}.[x{i}] AS {x}")).collect();
        let columns: Vec<String> = (0..some.len()).map(|i| format!("{measure}.[x{i}]")).collect();
        let inner = if measure == "[M].[M]" {
            "MEMBER [M].[M].[inner] AS [M].[M].[v] + ([P].[P].[b],[M].[M].[v]) MEMBER [M].[M].[less] AS [M].[M].[v] - ([P].[P].[b],[M].[M].[v])"
        } else {
            ""
        };
        let q = format!(
            "WITH {SETS} {inner} {} SELECT {{{}{more}}} ON 0, {rows} ON 1 FROM [{from}]",
            members.join(" "),
            columns.join(",")
        );
        let everybody = shown(db, &q, false, &AllowAll);
        assert_eq!(everybody, shown(db, &q, true, &AllowAll), "{q}");
        for user in &users {
            for cell_by_cell in [false, true] {
                for ((row, column), value) in shown(db, &q, cell_by_cell, user) {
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
                    if all.is_some() {
                        held[usize::from(value.is_none())] += 1;
                    }
                }
            }
        }
    }
    held
}

/// The sets of the queries `hold` asks: one of a member named, and some
/// that are made by the values of cells, outside every formula.
const SETS: &str = "SET [Kept] AS {[P].[P].[b]} \
    SET [Big] AS Filter({[P].[P].[X],[P].[P].[a],[P].[P].[b],[P].[P].[d]}, [C].([M].[M].[v]) > 1) \
    SET [First] AS TopCount({[P].[P].[a],[P].[P].[b],[P].[P].[d]}, 2, [C].([M].[M].[v])) \
    SET [Of] AS Tail([Big], 2)";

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

#[test]
fn a_question_about_a_hidden_member_has_one_answer() {
    let db = build();
    // (T and U are roots, with no parent for anybody.)
    db.db
        .execute(vec![Op::AddElement {
            dimension: "P".into(),
            hierarchy: "P".into(),
            name: "U".into(),
            element_type: ElementType::Consolidated,
        }])
        .unwrap();
    let rows = "{[P].[P].[T],[P].[P].[X],[P].[P].[a],[P].[P].[b],[P].[P].[c],[P].[P].[U]}";
    hold(&db, "C", "[M].[M]", &questions(), rows, ",[M].[M].[v]");
    // By hand: what a user without X, or T, is shown of the row of a.
    let shown_to = |hidden: &str, x: &str| {
        let q = format!(
            "WITH MEMBER [M].[M].[x] AS {x} SELECT {{[M].[M].[x]}} ON 0, {{[P].[P].[a],[P].[P].[U]}} ON 1 FROM [C]"
        );
        let user = User { db: &db, elements: vec![hidden], cells: vec![] };
        let got = shown(&db, &q, false, &user);
        ["a", "U"].map(|row| got[&(row.to_string(), "x".to_string())].clone())
    };
    let one = |n: &str| Some(n.to_string());
    let above = "IIF(IsAncestor([P].[P].[X], [P].[P].CurrentMember), 1, 2)";
    assert_eq!(shown_to("X", above), [None, None]);
    assert_eq!(shown_to("T", above), [one("1"), one("2")]);
    // (U has no parent, which is not the hidden X.)
    let parent = "IIF([P].[P].CurrentMember.Parent IS [P].[P].[X], 1, 2)";
    assert_eq!(shown_to("X", parent), [None, None]);
    assert_eq!(shown_to("T", parent), [one("1"), one("2")]);
    // So it is where a formula makes a set by the question, which an axis
    // is told no of (below).
    let set = "Count(Filter({[P].[P].[Y],[P].[P].[d]}, [P].[P].CurrentMember.Parent IS [P].[P].[X])) + 1";
    assert_eq!(shown_to("X", set), [None, None]);
    assert_eq!(shown_to("b", set), [one("1"), one("1")]);
    // A hidden parent blanks its own row alone, and the query is answered.
    let level = "[P].[P].CurrentMember.Parent.Level.Ordinal + 1";
    let q = format!(
        "WITH MEMBER [M].[M].[x] AS {level} SELECT {{[M].[M].[x]}} ON 0, {{[P].[P].[a],[P].[P].[c]}} ON 1 FROM [C]"
    );
    let user = User { db: &db, elements: vec!["X"], cells: vec![] };
    let got = shown(&db, &q, false, &user);
    assert_eq!(["a", "c"].map(|e| got[&(e.to_string(), "x".to_string())].clone()), [None, one("2")]);
    // A condition of an axis is told no of a hidden member, and goes on.
    for (condition, rows) in [
        ("[P].[P].CurrentMember.Parent IS [P].[P].[X]", vec![]),
        ("[P].[P].CurrentMember.Parent.Level IS [P].[P].[Y].Level", vec!["c", "d"]),
        ("[P].[P].CurrentMember.Parent.Level.Ordinal = 1", vec!["c", "d"]),
        ("IsAncestor([P].[P].[X], [P].[P].CurrentMember)", vec![]),
    ] {
        let q = format!(
            "SELECT {{[M].[M].[v]}} ON 0, {{Filter({{[P].[P].[Y],[P].[P].[a],[P].[P].[b],[P].[P].[c],[P].[P].[d]}}, \
             {condition})}} ON 1 FROM [C]"
        );
        let mut found: Vec<String> = shown(&db, &q, false, &user).into_keys().map(|(row, _)| row).collect();
        found.sort();
        assert_eq!(found, rows, "{condition}");
    }
}

/// The functions over a set, of the values of `x`, by themselves.
fn over(set: &str, x: &str) -> Vec<String> {
    let mut out: Vec<String> = ["Sum", "Aggregate", "Avg", "Min", "Max", "Median", "Stdev", "Stdevp", "Var", "Varp"]
        .map(|f| format!("{f}({set}, {x})"))
        .into();
    out.push(format!("Covariance({set}, {x}, [M].[M].[w])"));
    out.push(format!("Correlation({set}, [M].[M].[w], {x})"));
    out.push(format!("Rank([P].[P].[d], {set}, {x})"));
    out.push(format!("Len(Generate({set}, CStr({x}), \",\"))"));
    out
}

/// Every function over a set, in each way its members' cells are read, gives
/// a user from whom cells are hidden what it gives everybody, or nothing:
/// never what the other members' cells make.
#[test]
fn every_function_over_a_set_has_one_value() {
    let db = build();
    let (v, sales) = ("[M].[M].[v]", "[P].[P].[X],[P].[P].[a],[P].[P].[b],[P].[P].[d]");
    let mut asked = Vec::new();
    for set in ["{X}".replace('X', sales).as_str(), "[Big]", "[First]", "[Of]"] {
        for x in [v, "[M].[M].[ratio]", "[D].([M].[M].[v])", "[P].[P].[Num]", "[M].[M].[inner]"] {
            asked.extend(over(set, x));
            for made in [
                "Filter({set}, {x} > 1)",
                "Order({set}, {x}, BDESC)",
                "Order({set}, {x}, DESC)",
                "TopCount({set}, 1, {x})",
                "TopSum({set}, 9, {x})",
                "BottomPercent({set}, 50, {x})",
                "NonEmpty({set}, {{x}})",
            ] {
                if made.starts_with("NonEmpty") && !x.starts_with("[M].[M]") {
                    continue;
                }
                let made = made.replace("{set}", set).replace("{x}", x);
                asked.push(format!("Count({made}) + 1"));
                asked.push(format!("Len(Generate({made}, [P].[P].CurrentMember.Name, \",\"))"));
                asked.push(format!("Sum({made}, [M].[M].[w])"));
                asked.push(format!("Rank([P].[P].[d], {made}) + 1"));
                asked.push(format!("([M].[M].[w], {made}.Item(0).Item(0))"));
            }
        }
        asked.push(format!("Count({set}) + 1"));
        asked.push(format!("{set}.Count + 1"));
        asked.push(format!("Len(SetToStr({set}))"));
        asked.push(format!("Aggregate(CrossJoin({set}, {{{v}}}))"));
        asked.push(format!("Count(CrossJoin({set}, {{{v},[M].[M].[ratio]}}), EXCLUDEEMPTY)"));
        // (A set of another dimension than the hidden cell's member.)
        asked.push(format!("Sum({set}, Sum({{{v},[M].[M].[w]}}, ([P].[P].CurrentMember)))"));
    }
    asked.push("Sum({[M].[M].[v],[M].[M].[w]}, ([P].[P].[b]))".into());
    asked.push("([P].[P].[T],[M].[M].[v]) - Sum({[M].[M].[v],[M].[M].[w]}, ([P].[P].[b]))".into());
    asked.push("Sum({[P].[Alt].[S],[P].[Alt].[R]}, [M].[M].[v])".into());
    asked.push("Sum({[P].[Alt].[S],[P].[Alt].[R]}, [D].([M].[M].[v]))".into());
    asked.push(format!("Count(DrilldownMemberTop({{[P].[P].[X]}}, {{[P].[P].[X]}}, 1, {v})) + 1"));
    asked.push(format!("Generate(TopCount([P].[P].[X].Children, 1, {v}), [P].[P].CurrentMember.Name)"));
    let of = || users(&db).into_iter().filter(|u| u.elements.is_empty()).collect::<Vec<_>>();
    assert_eq!(of().len(), 20);
    let [shown, hidden] = hold_for(&db, of(), "C", "[M].[M]", &asked, "{[P].[P].[X],[P].[P].[c]}", "");
    assert!(shown > 10_000 && hidden > 10_000, "{shown} {hidden}");
    // From a cube without the dimension, whose own cells nobody hides.
    let there: Vec<String> = ["[C].([M].[M].[v])", "[D].([M].[M].[v])", "[C].([M].[M].[ratio])"]
        .iter()
        .flat_map(|x| over(&format!("{{{sales}}}"), x).into_iter().chain(over("[Big]", x)))
        .filter(|x| !x.contains("[M].[M].[w]"))
        .collect();
    let [shown, hidden] = hold_for(&db, of(), "Q", "[M].[M]", &there, "{[L].[L].[l]}", "");
    assert!(shown > 1_000 && hidden > 200, "{shown} {hidden}");
}

/// A cell hidden from the user that is named beside a set's members, and is
/// none of theirs, is read as in any formula: the function over the set
/// gives nothing. (It was read as empty, and nothing taken off.)
#[test]
fn a_function_over_a_set_reads_no_hidden_cell_as_empty() {
    let db = build();
    let (b, v) = ("([P].[P].[b],[M].[M].[v])", "[M].[M].[v]");
    let set = "{[P].[P].[Y],[P].[P].[d]}";
    let mut asked = Vec::new();
    for x in [v.to_string(), format!("{v} - {b}"), format!("IIF({b} > 0, 1, 2)"), "[M].[M].[less]".into()] {
        asked.extend(over(set, &x));
        for f in
            ["Filter({set}, {x} > 1)", "Order({set}, {x}, BDESC)", "TopCount({set}, 1, {x})", "TopSum({set}, 9, {x})"]
        {
            let made = f.replace("{set}", set).replace("{x}", &x);
            asked.push(format!("Count({made}) + 1"));
            asked.push(format!("Sum({made}, {v})"));
        }
    }
    let cells = format!("CrossJoin({set}, {{{v}}})");
    asked.push(format!("Aggregate({cells})"));
    asked.push(format!("Sum({cells})"));
    asked.push(format!("Count({cells}, EXCLUDEEMPTY)"));
    asked.push(format!("Count(CrossJoin({set}, {{[M].[M].[less]}}), EXCLUDEEMPTY)"));
    asked.push(format!("Sum({set}, Sum({{[M].[M].[v],[M].[M].[w]}}, ([P].[P].[b])))"));
    asked.push(format!("Count(NonEmpty({set}, {{[M].[M].[less]}})) + 1"));
    asked.push(format!("Count(TopCount({set}, {b}, {v})) + 1"));
    asked.push(format!("Sum({{[P].[P].[Y]}}, {v} - {b}.Value)"));
    asked.push(format!("Count(Head({{[P].[P].[Y],[P].[P].[d]}}, {b})) + 1"));
    asked.push(format!("Sum({{IIF({b} > 0, [P].[P].[Y], [P].[P].[d])}}, {v})"));
    // (None from whom an element of the set is hidden. Where T or X is a
    // user's hidden element, the row is not there.)
    let of: Vec<_> = users(&db).into_iter().filter(|u| !u.elements.iter().any(|e| ["Y", "d"].contains(e))).collect();
    assert!(of.iter().any(|u| u.elements == ["b"]) && of.iter().any(|u| u.cells == [("C", ["b", "v"])]));
    hold_for(&db, of, "C", "[M].[M]", &asked, "{[P].[P].[T],[P].[P].[X]}", "");
    // By hand: 12 - 2, and nothing to who may not read b, element or cell.
    let q = format!(
        "WITH MEMBER [M].[M].[x] AS Sum({{[P].[P].[Y]}}, {v} - {b}) MEMBER [M].[M].[y] AS Sum({{[P].[P].[Y]}}, {v}) \
         SELECT {{[M].[M].[x],[M].[M].[y]}} ON 0, {{[P].[P].[T]}} ON 1 FROM [C]"
    );
    let cells = |user: &dyn MemberFilter| {
        let got = shown(&db, &q, false, user);
        ["x", "y"].map(|c| got[&("T".to_string(), c.to_string())].clone())
    };
    let (ten, twelve) = (Some("10".to_string()), Some("12".to_string()));
    assert_eq!(cells(&AllowAll), [ten, twelve.clone()]);
    assert_eq!(cells(&User { db: &db, elements: vec!["b"], cells: vec![] }), [None, twelve.clone()]);
    assert_eq!(cells(&User { db: &db, elements: vec![], cells: vec![("C", ["b", "v"])] }), [None, twelve]);
}

/// A function over a set that reads a cell hidden from the user, a member's
/// own or another, gives nothing, in every way the cell is read; so does one
/// over a set of the query that was made by such a cell. (The member was
/// left out: 9, a figure of that user alone.) One that reads none goes on.
#[test]
fn a_function_over_a_hidden_cell_of_a_set_gives_nothing() {
    let db = build();
    let user = User { db: &db, elements: vec![], cells: vec![("C", ["b", "v"])] };
    // By hand, of a 1, b 2 (hidden), d 8, where w is one more: what
    // everybody is shown.
    let nothing = [
        ("Sum({s}, {v})", "11"),
        ("Aggregate({s}, {v})", "11"),
        ("Avg({s}, {v}) * 3", "11"),
        ("Min({[P].[P].[b],[P].[P].[d]}, {v})", "2"),
        ("Max({[P].[P].[a],[P].[P].[b]}, {v})", "2"),
        ("Median({s}, {v})", "2"),
        ("Varp({s}, {v}) * 9", "86"),
        ("Covariance({s}, {v}, [M].[M].[w]) * 9", "86"),
        ("Count(CrossJoin({s}, {{v}}), EXCLUDEEMPTY)", "3"),
        ("Rank([P].[P].[a], {s}, {v})", "3"),
        ("Rank([P].[P].[b], {s}, {v})", "2"),
        ("Rank([P].[P].[a], {s}, 0 - {v})", "1"),
        ("Generate({s}, CStr({v}), \",\")", "1,2,8"),
        ("Sum({s}, {v} * 2 - [M].[M].[w])", "8"),
        ("Sum({s}, IIF({v} > 0, 1, 2))", "3"),
        ("Sum({s}, [C].({v}))", "11"),
        ("Sum({s}, ([P].[P].CurrentMember, {v}))", "11"),
        ("Sum({s}, [M].[M].[twice])", "22"),
        ("Sum({s}, [C].([M].[M].[twice]))", "22"),
        ("Sum(CrossJoin({s}, {[M].[M].[twice]}))", "22"),
        ("Sum(CrossJoin({s}, {{v},[M].[M].[w]}))", "25"),
        ("Sum({[P].[P].[X],[P].[P].[Y]}, Sum([P].[P].CurrentMember.Children, {v}))", "15"),
        ("Sum({[P].[P].[b],[P].[P].[d]}, Sum({{v},[M].[M].[w]}))", "22"),
        ("Sum({s}, Sum({{v},[M].[M].[w]}, ([P].[P].[b])))", "15"),
        ("([P].[P].[X], [M].[M].[halves])", "3"),
        // A set of another dimension than the hidden cell's member.
        ("Sum({{v},[M].[M].[w]}, ([P].[P].[b]))", "5"),
        ("([P].[P].[T], {v}) - Sum({{v},[M].[M].[w]}, ([P].[P].[b]))", "10"),
        // A set made in the formula by the value.
        ("Count(Filter({s}, {v} < 100))", "3"),
        ("Count(Filter({s}, {v} > 1))", "2"),
        ("Count(Filter({s}, [M].[M].[twice] > 2))", "2"),
        ("Count(Filter({s}, [C].([M].[M].[twice]) < 3))", "1"),
        ("Sum(TopCount({s}, 2, {v}), {v})", "10"),
        ("Sum(TopSum({s}, 8, {v}), [M].[M].[w])", "9"),
        ("Len(Generate(Order({s}, {v}, BASC), [P].[P].CurrentMember.Name))", "3"),
        ("Rank([P].[P].[b], Order({s}, {v}, BASC))", "2"),
        ("Rank([P].[P].[b], Order({s}, [C].({v}), BASC))", "2"),
        ("Count(NonEmpty({s}, {[M].[M].[twice]}))", "3"),
        ("Count(DrilldownMemberTop({[P].[P].[X]}, {[P].[P].[X]}, 1, {v}))", "2"),
        ("Count(Filter({s}, ([P].[P].[b], {v}) > 5)) + 1", "1"),
        ("Count(Filter({s}, [M].[M].[less] > 5)) + 1", "2"),
        ("Sum({s}, [M].[M].[less])", "5"),
        ("Sum({s}, Rank([P].[P].[b], {s}, {v}))", "6"),
        ("[C].(TopCount({s}, 1, {v}).Item(0).Item(0), [M].[M].[w])", "9"),
        // A set of the query, made by the value outside every formula.
        ("Count([Big])", "2"),
        ("Sum([Big], [M].[M].[w])", "12"),
        ("[Big].Item(0).Item(0).Name", "b"),
        ("Count(Head([Last], 1)) + Count([Last])", "2"),
        ("Rank([P].[P].[d], [Doubled])", "2"),
        ("Count({[Big],[P].[P].[T]})", "3"),
        ("Count([Asked])", "3"),
        // A subset of the model that is: one worked out, and by whom.
        ("Count([P].[P].[Over])", "2"),
    ];
    let known = [
        ("Count({s})", "3"),
        ("Rank([P].[P].[b], {s})", "2"),
        ("Sum({s}, [M].[M].[w])", "14"),
        ("Count(Filter({s}, [M].[M].[w] > 2))", "2"),
        ("Rank([P].[P].[c], {s}, {v}) + 1", "1"),
        ("Sum({[P].[P].[X],[P].[P].[Y]}, {v})", "15"),
        ("Sum({s}, ([P].[P].[X], {v}))", "9"),
        ("Sum({[P].[P].[a],[P].[P].[d]}, IIF([P].[P].CurrentMember.Name = \"b\", ([P].[P].[b],{v}), {v}))", "9"),
        // (Kept by the value the cell holds, as under NON EMPTY.)
        ("Count(NonEmpty({s}, {{v}}))", "3"),
        ("Count(NonEmpty(CrossJoin({s}, {{v}})))", "3"),
        ("Count([Wide])", "2"),
        ("Sum([Wide], [M].[M].[w])", "12"),
    ];
    db.db
        .execute(vec![Op::CreateSubset {
            dimension: "P".into(),
            hierarchy: "P".into(),
            name: "Over".into(),
            expression: Some("{Filter({[P].[P].[a],[P].[P].[b],[P].[P].[d]}, [C].([M].[M].[v]) > 1)}".into()),
            elements: vec![],
        }])
        .unwrap();
    let of = nothing.iter().map(|x| (x, false)).chain(known.iter().map(|x| (x, true)));
    for ((x, all), goes_on) in of {
        for set in ["{[P].[P].[a],[P].[P].[b],[P].[P].[d]}", "[Few]"] {
            let x = x.replace("{s}", set).replace("{v}", "[M].[M].[v]");
            let q = format!(
                "WITH SET [Few] AS {{[P].[P].[a],[P].[P].[b],[P].[P].[d]}} \
                 SET [Big] AS Filter([Few], [M].[M].[v] > 1) SET [Last] AS Tail([Big], 1) \
                 SET [Doubled] AS Filter([Few], [M].[M].[twice] > 2) SET [Wide] AS Filter([Few], [M].[M].[w] > 2) \
                 SET [Asked] AS Filter([Few], [D].([M].[M].[v]) > 0 AND [C].([M].[M].[v]) > 0) \
                 MEMBER [M].[M].[twice] AS [M].[M].[v] * 2 \
                 MEMBER [M].[M].[less] AS [M].[M].[v] - ([P].[P].[b],[M].[M].[v]) \
                 MEMBER [M].[M].[halves] AS Sum({{[P].[Alt].[S],[P].[Alt].[R]}}, [M].[M].[v]) \
                 MEMBER [M].[M].[x] AS {x} SELECT {{[M].[M].[x]}} ON 0, {{[P].[P].[T],[P].[P].[Y]}} ON 1 FROM [C]"
            );
            for cell_by_cell in [false, true] {
                let cell = |user: &dyn MemberFilter| {
                    shown(&db, &q, cell_by_cell, user)[&("T".to_string(), "x".to_string())].clone()
                };
                let number = |v: Option<String>| {
                    v.map(|v| v.parse::<f64>().map_or(v, |n| ((n * 1e6).round() / 1e6).to_string()))
                };
                assert_eq!(number(cell(&AllowAll)).as_deref(), Some(*all), "{x}");
                let own = goes_on.then_some(*all);
                assert_eq!(number(cell(&user)).as_deref(), own, "{x} (cell by cell: {cell_by_cell})");
            }
        }
    }
}

/// A set of the query made by a condition is the user's own on an axis,
/// where a hidden cell is an empty one, and nothing to a formula, whatever
/// the cell holds: which rows have an empty one is not told. Whether the
/// axis or the formula reads it first is the same.
#[test]
fn a_set_made_by_a_hidden_cell_is_an_axiss_and_no_formulas() {
    let db = build();
    let user = User { db: &db, elements: vec![], cells: vec![("C", ["b", "v"])] };
    for held in [2.0, 0.0] {
        write(&db.db, "C", ["b", "v"], held);
        for (on, rows) in [("[Big]", 1), ("{[Big],[P].[P].[T]}", 2), ("{[P].[P].[T],[Big]}", 2)] {
            let q = format!(
                "WITH SET [Big] AS Filter({{[P].[P].[a],[P].[P].[b],[P].[P].[d]}}, [M].[M].[v] > 1) \
                 MEMBER [M].[M].[x] AS Count([Big]) + 10 SELECT {{[M].[M].[x],[M].[M].[w]}} ON 0, {on} ON 1 FROM [C]"
            );
            for cell_by_cell in [false, true] {
                let got = shown(&db, &q, cell_by_cell, &user);
                assert_eq!(got.len(), rows * 2, "{on}");
                let at = |c: &str| got[&("d".to_string(), c.to_string())].clone();
                assert_eq!([at("x"), at("w")], [None, Some("9".into())], "{on} over {held}");
                let count = if held > 1.0 { "12" } else { "11" };
                let all = shown(&db, &q, cell_by_cell, &AllowAll);
                assert_eq!(all[&("d".to_string(), "x".to_string())].as_deref(), Some(count));
            }
        }
    }
    // Nor is one that a question about a hidden member made, though each
    // query's set has the same literal in it: kept from the second on.
    let q = "WITH SET [A] AS {[P].[P].[b].Level.Members} SET [B] AS {[P].[P].[b].Level.Members} \
             SET [C] AS {[P].[P].[b].Level.Members} SET [N] AS Filter({[P].[P].[a],[P].[P].[c]}, [P].[P].[b].Name = \"b\") \
             MEMBER [M].[M].[1] AS Count([A]) + 1 MEMBER [M].[M].[2] AS Count([B]) + 1 MEMBER [M].[M].[3] AS Count([C]) + 1 \
             MEMBER [M].[M].[4] AS Count([N]) + 1 \
             SELECT {[M].[M].[1],[M].[M].[2],[M].[M].[3],[M].[M].[4]} ON 0, {[P].[P].[T]} ON 1 FROM [C]";
    let cells = |user: &dyn MemberFilter| {
        let got = shown(&db, q, false, user);
        ["1", "2", "3", "4"].map(|c| got[&("T".to_string(), c.to_string())].clone())
    };
    assert_eq!(cells(&AllowAll), ["5", "5", "5", "3"].map(|n| Some(n.to_string())));
    assert_eq!(cells(&User { db: &db, elements: vec!["b"], cells: vec![] }), [None, None, None, None]);
    // A cell only looked ahead for, of the branch that is not taken, is not
    // one the set was made by. (Of enough tuples to be read ahead: T's
    // sales are not known then.)
    let q = "WITH SET [Many] AS Filter(CrossJoin([P].[P].Members, {[M].[M].[v],[M].[M].[w],[M].[M].[num]}), \
             IIF(([P].[P].[T],[M].[M].[w]) > 0, 1, ([P].[P].[b],[M].[M].[v])) > 0) \
             MEMBER [M].[M].[x] AS Count([Many]) SELECT {[M].[M].[x]} ON 0, {[P].[P].[T]} ON 1 FROM [C]";
    for cell_by_cell in [false, true] {
        let cell = |user: &dyn MemberFilter| shown(&db, q, cell_by_cell, user).into_values().next().unwrap();
        assert_eq!(cell(&AllowAll).as_deref(), Some("21"));
        assert_eq!(cell(&user).as_deref(), Some("21"));
    }
}

/// That a function over a set reads a hidden cell is found once for the
/// query's cells that ask it, not at each of them again.
#[test]
fn a_hidden_cell_of_a_set_is_come_to_once() {
    struct Counted<'a>(User<'a>, std::sync::atomic::AtomicUsize);
    impl MemberFilter for Counted<'_> {
        fn visible(&self, d: &str, h: &str, e: u32) -> bool {
            self.0.visible(d, h, e)
        }
        fn hides_cells(&self, cube: &Cube) -> bool {
            self.0.hides_cells(cube)
        }
        fn cell_hidden(&self, cube: &Cube, at: &[u32]) -> bool {
            self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.0.cell_hidden(cube, at)
        }
    }
    let db = build();
    let few = "{[P].[P].[a],[P].[P].[c],[P].[P].[d],[P].[P].[b]}";
    db.db
        .execute(vec![Op::CreateSubset {
            dimension: "P".into(),
            hierarchy: "P".into(),
            name: "Over".into(),
            expression: Some(format!("Filter({few}, [M].[M].[v] > 1)")),
            elements: vec![],
        }])
        .unwrap();
    for x in [
        "Count([P].[P].[Over])",
        "Sum([Few], [M].[M].[v])",
        "Median([Few], [M].[M].[v])",
        "Rank([P].[P].[a], [Few], [M].[M].[v])",
        "Count(Filter([Few], [M].[M].[v] > 0))",
        "Count(TopCount([Few], 2, [M].[M].[v]))",
        "Count(Order([Few], [M].[M].[v], BASC))",
    ] {
        let asked = |rows: &str| {
            let user = User { db: &db, elements: vec![], cells: vec![("C", ["b", "v"])] };
            let user = Counted(user, Default::default());
            let q = format!(
                "WITH SET [Few] AS {few} MEMBER [M].[M].[x] AS {x} \
                 SELECT {{[M].[M].[x]}} ON 0, {rows} ON 1 FROM [C]"
            );
            assert!(shown(&db, &q, false, &user).values().all(Option::is_none), "{x}");
            user.1.into_inner()
        };
        let one = asked("{[P].[P].[T]}");
        assert!(one >= 4, "{x} {one}");
        assert_eq!(asked("{[P].[P].[T],[P].[P].[X],[P].[P].[Y],[P].[P].[a],[P].[P].[c],[P].[P].[d]}"), one, "{x}");
    }
}

/// A total less a sum over a set of another dimension than the hidden cells'
/// member gives nothing, be one of its cells hidden or every one.
#[test]
fn a_total_less_a_sum_of_hidden_cells_gives_nothing() {
    let db = build();
    let q = "WITH MEMBER [M].[M].[x] AS ([P].[P].[T],[M].[M].[v]) - Sum({[M].[M].[v],[M].[M].[w]},([P].[P].[b])) \
             SELECT {[M].[M].[x]} ON 0, {[P].[P].[T]} ON 1 FROM [C]";
    for cell_by_cell in [false, true] {
        let cell = |user: &dyn MemberFilter| shown(&db, q, cell_by_cell, user).into_values().next().unwrap();
        assert_eq!(cell(&AllowAll).as_deref(), Some("10"));
        for (elements, cells) in [
            (vec![], vec![("C", ["b", "v"])]),
            (vec![], vec![("C", ["b", "w"])]),
            (vec![], vec![("C", ["b", "v"]), ("C", ["b", "w"])]),
            (vec!["b"], vec![]),
        ] {
            assert_eq!(cell(&User { db: &db, elements, cells }), None);
        }
    }
}

/// What is wrong with a formula is said in its cell, also where a hidden
/// cell was met while cells were read ahead for it that it does not read.
/// (T's sales are not known then, and the other branch is taken.)
#[test]
fn a_hidden_cell_read_ahead_hides_no_error() {
    let db = build();
    let q =
        "WITH MEMBER [M].[M].[x] AS Count(Filter(CrossJoin([P].[P].Members, {[M].[M].[v],[M].[M].[w],[M].[M].[num]}), \
             IIF(([P].[P].[T],[M].[M].[v]) > 0, 1, ([P].[P].[b],[M].[M].[v])) > 0)) + InStr(0, \"ab\", \"b\") \
             SELECT {[M].[M].[x]} ON 0, {[P].[P].[T]} ON 1 FROM [C]";
    let user = User { db: &db, elements: vec![], cells: vec![("C", ["b", "v"])] };
    for cell_by_cell in [false, true] {
        let got = shown(&db, q, cell_by_cell, &user).into_values().next().unwrap();
        assert!(got.as_ref().is_some_and(|v| v.contains("(rte 144)")), "{got:?}");
    }
}

/// The same where the set's members meet the row's: of the leaf there, also
/// in another cube, by its name.
#[test]
fn a_function_over_a_set_that_meets_a_hidden_leaf_gives_nothing() {
    let db = build();
    let q = "WITH MEMBER [M].[M].[x] AS Sum({[P].[Alt].[S],[P].[Alt].[R]}, [D].([M].[M].[v])) \
             SELECT {[M].[M].[x]} ON 0, {[P].[P].[X]} ON 1 FROM [C]";
    let cell = |user: &dyn MemberFilter| shown(&db, q, false, user).into_values().next().unwrap();
    // (a and b there: 10 and 20.)
    assert_eq!(cell(&AllowAll).as_deref(), Some("30"));
    assert_eq!(cell(&User { db: &db, elements: vec![], cells: vec![("D", ["b", "v"])] }), None);
    // And of a set of the query made by such a sum.
    let q = "WITH MEMBER [M].[M].[y] AS Sum({[P].[P].[a],[P].[P].[b]}, [D].([M].[M].[v])) \
             SET [Kept] AS Filter({[P].[P].[X],[P].[P].[Y]}, [M].[M].[y] = 30) \
             MEMBER [M].[M].[x] AS Sum({[P].[P].[X],[P].[P].[Y]}, Count([Kept])) \
             SELECT {[M].[M].[x]} ON 0, {[P].[P].[X]} ON 1 FROM [C]";
    let cell = |user: &dyn MemberFilter| shown(&db, q, false, user).into_values().next().unwrap();
    assert_eq!(cell(&AllowAll).as_deref(), Some("4"));
    assert_eq!(cell(&User { db: &db, elements: vec![], cells: vec![("D", ["b", "v"])] }), None);
}

/// A member hidden from the user empties cells, or is not in a set: it
/// never fails a query that is answered for everybody else.
#[test]
fn no_hidden_member_fails_a_query() {
    let db = build();
    let v = "[M].[M].[v]";
    let current = "[P].[P].CurrentMember";
    let mut values = Vec::new();
    let mut sets = Vec::new();
    for e in
        ["T", "X", "a", "b"].map(own).into_iter().chain([format!("{current}.Parent"), format!("{current}.FirstChild")])
    {
        for x in [
            "{e}.Level.Ordinal",
            "{e}.Level.Name",
            "{e}.Level.UniqueName",
            "{e}.Name",
            "{e}.UniqueName",
            "{e}.Caption",
            "{e}.MemberValue",
            "{e}.Value",
            "{e}.Hierarchy.Name",
            "{e}.Dimension.Name",
            "{e}.Properties(\"MEMBER_NAME\")",
            "{e}.Properties(\"Num\", TYPED)",
            "{e}.Children.Count",
            "{e}.Siblings.Count",
            "Ancestors({e}).Count",
            "Ancestors({e}, [P].[P].Levels(0)).Count",
            "MemberToStr({e})",
            "TupleToStr(({e},{v}))",
            "SetToStr({{e}})",
            "IsLeaf({e})",
            "IsGeneration({e}, 0)",
            "IsAncestor({e}, {e})",
            "IsSibling({e}, {e})",
            "{e} IS {e}",
            "{e}.Level IS {e}.Level",
            "{e}.Hierarchy IS {e}.Hierarchy",
            "Rank({e}, {[P].[P].[a],[P].[P].[b]})",
            "Rank({e}, {[P].[P].[a],[P].[P].[b]}, {v})",
            "({{e}},{v})",
            "[C].({{e}},{v})",
            "[D].({e},{v})",
            "CoalesceEmpty({e}, 1)",
            "IIF({e} IS NULL, 1, 2)",
            "StrToMember(\"{e}\").Name",
            "StrToValue(\"({e},{v})\")",
            "LookupCube(\"C\", \"({e},{v})\")",
            "Aggregate({{e}}, {v})",
            "Median({{e}}, {v})",
            "Generate({{e}}, {e}.Name, \",\")",
            "Format({e}, \"0\")",
            "CStr({e})",
            "CASE {e} WHEN 1 THEN 2 ELSE 3 END",
            "NOT {e}",
            "-{e}",
            "Len({e}.Name)",
            "Left({e}.Name, 1)",
            "Abs({e})",
        ] {
            values.push(x.replace("{v}", v).replace("{e}", &e));
        }
        for x in [
            "{{e}}",
            "{e}.Children",
            "{e}.Siblings",
            "Descendants({e})",
            "Descendants({e}, 1, LEAVES)",
            "Descendants({e}, {e}.Level)",
            "Descendants({e}, {e}.Level, SELF_AND_AFTER)",
            "{e}.Level.Members",
            "Ascendants({e})",
            "Ancestors({e}, 1)",
            "{Ancestor({e}, 1)}",
            "{Ancestor({e}, {e}.Level)}",
            "{Cousin({e}, [P].[P].[Y])}",
            "{Cousin([P].[P].[a], {e})}",
            "LastPeriods(2, {e})",
            "{ParallelPeriod({e}.Level, 1, {e})}",
            "PeriodsToDate({e}.Level, {e})",
            "{OpeningPeriod({e}.Level, {e})}",
            "{ClosingPeriod([P].[P].Levels(2), {e})}",
            "{e}:[P].[P].[b]",
            "[P].[P].[a]:{e}",
            "{{e}.NextMember}",
            "{{e}.Lag(1)}",
            "{{e}.Lead(1)}",
            "{{e}.Parent.Parent}",
            "{{e}.LastChild}",
            "{{e}.FirstSibling}",
            "DrilldownMember({{e}}, {{e}})",
            "DrilldownLevel({{e}}, {e}.Level)",
            "DrillupMember({{e},[P].[P].[c]}, {{e}})",
            "DrilldownMemberTop({{e}}, {{e}}, 1, {v})",
            "ToggleDrillState({{e}}, {{e}})",
            "Hierarchize({{e},[P].[P].[a]})",
            "Order({{e}}, {e}.Name)",
            "Filter([P].[P].Members, {e}.Name = \"a\")",
            "Filter([P].[P].Members, {e}.Level.Ordinal = 1)",
            "Filter([P].[P].Members, {e} IS [P].[P].[a])",
            "TopCount([P].[P].Members, 2, ({e},{v}))",
            "Except({{e}}, {[P].[P].[a]})",
            "Union({{e}}, {[P].[P].[a]})",
            "Exists({{e}}, {[P].[P].[a]})",
            "Extract({({e},{v})}, [P].[P])",
            "Generate({{e}}, {{e}.Children})",
            "{LinkMember({e}, [P].[Alt])}",
            "NonEmpty({{e}}, {{v}})",
            "StrToSet(\"{{e}}\")",
            "NameToSet(\"{e}\")",
            "AddCalculatedMembers({{e}})",
            "Head({{e}}, {e})",
            "{{{e}}.Item(0).Item(0)}",
            "CrossJoin({{e}}, {{v}})",
        ] {
            sets.push(x.replace("{v}", v).replace("{e}", &e));
        }
    }
    values.extend(sets.iter().map(|s| format!("Count({s})")));
    values.extend(sets.iter().map(|s| format!("Sum({s}, {v}) + 1")));
    let ask = |q: &str, user: &dyn MemberFilter| {
        saltydb_core::mdx::parse_query(q)
            .and_then(|q| saltydb_core::mdx::execute(&db.db.model(), &q, MdxOptions::default(), user))
            .err()
            .map(|e| e.to_string())
    };
    let mut asked = 0;
    let rows = "{[P].[P].[T],[P].[P].[X],[P].[P].[a],[P].[P].[c]}";
    let queries = values
        .iter()
        .map(|x| format!("WITH MEMBER [M].[M].[x] AS {x} SELECT {{[M].[M].[x]}} ON 0, {rows} ON 1 FROM [C]"))
        .chain(sets.iter().map(|s| format!("SELECT {{[M].[M].[v]}} ON 1, {s} ON 0 FROM [C]")));
    let mut wrong = Vec::new();
    for q in queries {
        if ask(&q, &AllowAll).is_some() {
            continue;
        }
        asked += 1;
        for hidden in [vec!["T"], vec!["X"], vec!["a"], vec!["b"], vec!["X", "a", "b"], vec!["Y", "N"]] {
            if let Some(e) = ask(&q, &User { db: &db, elements: hidden.clone(), cells: vec![] }) {
                wrong.push(format!("{hidden:?} {q}: {e}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} of {asked}:\n{}", wrong.len(), wrong.join("\n"));
    assert!(asked > 700, "{asked}");
}

/// The best children of a member are the best of those the user may see.
#[test]
fn a_hidden_child_takes_no_place_among_the_first() {
    let db = build();
    let q = "WITH MEMBER [M].[M].[x] AS Count(DrilldownMemberTop({[P].[P].[Y]},{[P].[P].[Y]},1,[M].[M].[v])) \
             SELECT {[M].[M].[x]} ON 0, DrilldownMemberTop({[P].[P].[Y]},{[P].[P].[Y]},1,[M].[M].[v]) ON 1 FROM [C]";
    let rows = |user: &dyn MemberFilter| {
        let mut rows: Vec<_> = shown(&db, q, false, user).into_iter().map(|((row, _), n)| (row, n.unwrap())).collect();
        rows.sort();
        rows
    };
    let two = |e: &str| [("Y".to_string(), "2".to_string()), (e.to_string(), "2".to_string())];
    assert_eq!(rows(&AllowAll), two("d"));
    assert_eq!(rows(&User { db: &db, elements: vec!["d"], cells: vec![] }), two("c"));
}

/// `Order` within the hierarchy asks for the values of the ancestors of
/// what it orders: of one hidden from the user it asks for none, neither a
/// cell nor an attribute. (Against a number of the user's own, the place of
/// the rows under it told its value.)
#[test]
fn an_order_tells_nothing_of_a_hidden_ancestor() {
    let db = build();
    let names = |x: &str, key: &str, flag: &str, from: u32, user: &dyn MemberFilter| {
        let set = format!(
            "Order({{[P].[P].[a],[P].[P].[c]}}, IIF([P].[P].CurrentMember IS [P].[P].[Y], {from}, {key}), {flag})"
        );
        let q = format!(
            "WITH MEMBER [M].[M].[x] AS Generate({set}, [P].[P].CurrentMember.Name, \",\") \
             SELECT {{[M].[M].[x]}} ON 0, {set} ON 1 FROM [C]"
        );
        let q = saltydb_core::mdx::parse_query(&q).unwrap();
        let r = saltydb_core::mdx::execute(&db.db.model(), &q, MdxOptions::default(), user).unwrap();
        if x == "axis" {
            r.axes[1].tuples.iter().map(|t| t[0].name.to_string()).collect::<Vec<_>>().join(",")
        } else {
            r.cells.get(0).unwrap().value.as_str().unwrap().to_string()
        }
    };
    // X holds 3, and 30 as its attribute.
    for (key, below, above) in [("[M].[M].[v]", 2, 4), ("[P].[P].[Num]", 29, 31)] {
        for flag in ["ASC", "DESC"] {
            for x in ["axis", "formula"] {
                let both = |user: &dyn MemberFilter| [below, above].map(|n| names(x, key, flag, n, user));
                let [b, a] = both(&AllowAll);
                assert_ne!(b, a, "{key} {flag} {x}");
                let [b, a] = both(&User { db: &db, elements: vec!["X"], cells: vec![] });
                assert_eq!(b, a, "{key} {flag} {x}");
                assert_eq!(b.len(), 3, "{b}");
            }
        }
    }
}

/// A set is the user's: the elements hidden from them are in none, by
/// whatever road it is made, and a sum over it is of the others. A total in
/// it that they may see has everybody's value.
#[test]
fn a_function_over_a_set_goes_without_hidden_elements() {
    let db = build();
    let subset = |name: &str, expression: Option<&str>, elements: &[&str]| Op::CreateSubset {
        dimension: "P".into(),
        hierarchy: "P".into(),
        name: name.into(),
        expression: expression.map(Into::into),
        elements: elements.iter().map(|e| (*e).into()).collect(),
    };
    db.db
        .execute(vec![
            subset("Kids", None, &["a", "b", "d"]),
            subset("Found", Some("{[P].[P].[X].Children,[P].[P].[d]}"), &[]),
        ])
        .unwrap();
    let user = User { db: &db, elements: vec!["b"], cells: vec![] };
    // a 1, b 2, d 8; v of X 3, b in it.
    let of = |all: [&str; 7]| all.map(|n| Some(n.to_string()));
    for set in [
        "{[P].[P].[a],[P].[P].[b],[P].[P].[d]}",
        "{[P].[P].[X].Children,[P].[P].[d]}",
        "Except(Descendants([P].[P].[T],2),{[P].[P].[c]})",
        "[Few]",
        "[P].[P].[Kids]",
        "[P].[P].[Found]",
        "Except([P].[P].[a]:[P].[P].[d],{[P].[P].[c]})",
        "Union({[P].[P].[a]},{[P].[P].[b],[P].[P].[d]})",
        "Intersect([P].[P].Members,{[P].[P].[a],[P].[P].[b],[P].[P].[d]})",
        "{Generate({[P].[P].[X]},[P].[P].CurrentMember.Children),[P].[P].[d]}",
        "{Head([P].[P].[X].Children,9),[P].[P].[d]}",
        "Filter({[P].[P].[a],[P].[P].[b],[P].[P].[d]}, 1 = 1)",
    ] {
        let q = format!(
            "WITH SET [Few] AS {{[P].[P].[a],[P].[P].[b],[P].[P].[d]}} \
             MEMBER [M].[M].[sum] AS Sum({set},[M].[M].[v]) MEMBER [M].[M].[all] AS Aggregate({set},[M].[M].[v]) \
             MEMBER [M].[M].[count] AS Count({set}) MEMBER [M].[M].[avg] AS Avg({set},[M].[M].[v]) \
             MEMBER [M].[M].[min] AS Min(Tail({set},2),[M].[M].[v]) \
             MEMBER [M].[M].[top] AS Sum(TopSum({set},9,[M].[M].[v]),[M].[M].[v]) \
             MEMBER [M].[M].[with] AS Sum({{{set},[P].[P].[X]}},[M].[M].[v]) \
             SELECT {{[M].[M].[sum],[M].[M].[all],[M].[M].[count],[M].[M].[avg],[M].[M].[min],[M].[M].[top],[M].[M].[with]}} \
             ON 0, {{[P].[P].[T]}} ON 1 FROM [C]"
        );
        for cell_by_cell in [false, true] {
            let cells = |user: &dyn MemberFilter| {
                let got = shown(&db, &q, cell_by_cell, user);
                ["sum", "all", "count", "avg", "min", "top", "with"]
                    .map(|c| got[&("T".to_string(), c.to_string())].clone())
            };
            let mut all = cells(&AllowAll);
            assert_eq!(all[3].take().unwrap()[..6], *"3.6666", "{set}");
            all[3] = Some("avg".into());
            assert_eq!(all, of(["11", "11", "3", "avg", "2", "10", "14"]), "{set}");
            assert_eq!(cells(&user), of(["9", "9", "2", "4.5", "1", "9", "12"]), "{set}");
        }
    }
    // The user's own subset.
    let q =
        "WITH MEMBER [M].[M].[sum] AS Sum([P].[P].[Mine],[M].[M].[v]) MEMBER [M].[M].[count] AS Count([P].[P].[Mine]) \
             SELECT {[M].[M].[sum],[M].[M].[count]} ON 0, {[P].[P].[T]} ON 1 FROM [C]";
    for (hidden, sum, count) in [(vec![], "11", "3"), (vec!["b"], "9", "2")] {
        let got = shown(&db, q, false, &User { db: &db, elements: hidden, cells: vec![] });
        let of = |c: &str| got[&("T".to_string(), c.to_string())].as_deref();
        assert_eq!((of("sum"), of("count")), (Some(sum), Some(count)));
    }
}

/// Whether a formula shows its value says nothing of what a hidden cell
/// holds: it shows none over an empty one too.
#[test]
fn a_formula_over_a_hidden_empty_cell_gives_nothing() {
    let db = build();
    write(&db.db, "C", ["b", "v"], 0.0);
    for x in ["([P].[P].[b],[M].[M].[v]) + 100", "[C].([P].[P].[b],[M].[M].[v]) + 100"] {
        let q = format!("WITH MEMBER [M].[M].[x] AS {x} SELECT {{[M].[M].[x]}} ON 0, {{[P].[P].[a]}} ON 1 FROM [C]");
        let cell = |user: &dyn MemberFilter| shown(&db, &q, false, user).into_values().next().unwrap();
        assert_eq!(cell(&AllowAll).as_deref(), Some("100"), "{x}");
        assert_eq!(cell(&User { db: &db, elements: vec![], cells: vec![("C", ["b", "v"])] }), None, "{x}");
        assert_eq!(cell(&User { db: &db, elements: vec![], cells: vec![("C", ["a", "v"])] }).as_deref(), Some("100"));
    }
    // (Nor in a function over a set.)
    let q = "WITH MEMBER [M].[M].[x] AS Sum({[P].[P].[b]},[M].[M].[v]) + 100 SELECT {[M].[M].[x]} ON 0, {[P].[P].[a]} ON 1 FROM [C]";
    let user = User { db: &db, elements: vec![], cells: vec![("C", ["b", "v"])] };
    let held = || shown(&db, q, false, &user).into_values().next().unwrap();
    assert_eq!(held(), None);
    write(&db.db, "C", ["b", "v"], 2.0);
    assert_eq!(held(), None);
}

/// A condition of an axis goes on where a cell is hidden, as empty: the
/// rows are the user's, their cells everybody's. A formula with the same
/// condition gives nothing.
#[test]
fn a_condition_of_an_axis_goes_on_over_hidden_cells() {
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
        assert_eq!([at("a", "y"), at("a", "z")], [None, None]);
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

/// An aggregate of a set of which the user may not read every cell gives
/// nothing, also where two aggregates cross; of one that hides nothing of
/// the set it is everybody's. (It was the sum of the others, for a ratio the
/// sum of their ratios.)
#[test]
fn an_aggregate_with_a_hidden_cell_gives_nothing() {
    let db = build();
    let q = "WITH MEMBER [P].[P].[z] AS Aggregate({[P].[P].[a],[P].[P].[b],[P].[P].[d]}) \
             MEMBER [P].[P].[one] AS Aggregate({[P].[P].[b]}) \
             MEMBER [M].[M].[y] AS Aggregate({[M].[M].[v],[M].[M].[w]}) \
             SELECT {[M].[M].[v],[M].[M].[ratio],[M].[M].[y]} ON 0, {[P].[P].[z],[P].[P].[one]} ON 1 FROM [C]";
    // v 1, 2, 8 and w 2, 3, 9 of a, b, d; one's are those of b.
    let (total, of_b) = (11.0 / 14.0, 2.0 / 3.0);
    let cases: [(&[&str], [Option<f64>; 6]); 4] = [
        (&[], [Some(11.0), Some(total), Some(25.0), Some(2.0), Some(of_b), Some(5.0)]),
        (&["v"], [None, Some(total), None, None, Some(of_b), None]),
        (&["ratio"], [Some(11.0), None, Some(25.0), Some(2.0), None, Some(5.0)]),
        (&["v", "ratio", "w"], [None; 6]),
    ];
    for (hidden, want) in cases {
        let user = User { db: &db, elements: vec![], cells: hidden.iter().map(|m| ("C", ["b", *m])).collect() };
        for cell_by_cell in [false, true] {
            let got = shown(&db, q, cell_by_cell, &user);
            let at = |row: &str, column: &str| got[&(row.to_string(), column.to_string())].clone();
            let got =
                ["z", "one"].map(|row| ["v", "ratio", "y"].map(|c| at(row, c).map(|v| v.parse::<f64>().unwrap())));
            for (i, (got, want)) in got.as_flattened().iter().zip(want).enumerate() {
                let same = match (got, want) {
                    (Some(a), Some(b)) => (a - b).abs() < 1e-9,
                    (a, b) => a.is_none() && b.is_none(),
                };
                assert!(same, "{i} without {hidden:?} of b: {got:?} for {want:?} (cell by cell: {cell_by_cell})");
            }
        }
    }
    // (b itself hidden is in no set: the cell at the total of a and d.)
    let got = shown(&db, q, false, &User { db: &db, elements: vec!["b"], cells: vec![] });
    let ratio: f64 = got[&("z".to_string(), "ratio".to_string())].as_ref().unwrap().parse().unwrap();
    assert!((ratio - 9.0 / 11.0).abs() < 1e-9, "{ratio}");
    // Beside members that meet, at c and d (12 and 14): asked about are
    // these, not the leaves under them, which every total includes. And
    // so is a total in the set.
    let q = "WITH MEMBER [M].[M].[y] AS Aggregate({[M].[M].[v],[M].[M].[w]}) \
             SELECT {[M].[M].[y]} ON 0, {([P].[P].[Y],[P].[Alt].[N])} ON 1 FROM [C]";
    let of_total = "WITH MEMBER [P].[P].[z] AS Aggregate({[P].[P].[X],[P].[P].[Y]}) \
             SELECT {[M].[M].[v]} ON 0, {[P].[P].[z]} ON 1 FROM [C]";
    for (hidden, met, total) in
        [("c", Some("26"), Some("15")), ("Y", None, None), ("N", None, Some("15")), ("T", Some("26"), Some("15"))]
    {
        let user = User { db: &db, elements: vec![], cells: vec![("C", [hidden, "v"])] };
        for cell_by_cell in [false, true] {
            let cell = |q: &str| shown(&db, q, cell_by_cell, &user).into_values().next().unwrap();
            assert_eq!((cell(q).as_deref(), cell(of_total).as_deref()), (met, total), "{hidden}");
        }
    }
    // The cell itself where they meet, a ratio, is the total's too.
    let q = "WITH MEMBER [M].[M].[x] AS [M].[M].[ratio] * 14 \
             SELECT {[M].[M].[x]} ON 0, {([P].[P].[Y],[P].[Alt].[N])} ON 1 FROM [C]";
    let user = User { db: &db, elements: vec![], cells: vec![("C", ["c", "ratio"])] };
    for user in [&AllowAll as &dyn MemberFilter, &user] {
        assert_eq!(shown(&db, q, false, user).into_values().next().unwrap().as_deref(), Some("12"));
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

/// The cell of a query at `row` and each of `columns`, by both paths.
fn at(db: &Db, q: &str, row: &str, columns: &[&str], filter: &dyn MemberFilter) -> Vec<Option<String>> {
    let of = |cell_by_cell| {
        let got = shown(db, q, cell_by_cell, filter);
        columns.iter().map(|c| got[&(row.to_string(), c.to_string())].clone()).collect::<Vec<_>>()
    };
    let (kept, anew) = (of(false), of(true));
    assert_eq!(kept, anew, "{q}: kept, and cell by cell");
    kept
}

fn texts(of: &[&str]) -> Vec<Option<String>> {
    of.iter().map(|v| Some(v.to_string()).filter(|v| !v.is_empty())).collect()
}

/// What a function over a set came to on an axis, a hidden cell taken as
/// empty, is kept for the axis and no formula's to show, nor is a set made
/// by it, whichever of the query's sets came to it first.
#[test]
fn a_figure_kept_for_an_axis_is_no_formulas() {
    let db = build();
    let user = User { db: &db, elements: vec![], cells: vec![("C", ["b", "v"])] };
    for held in [2.0, 0.0] {
        write(&db.db, "C", ["b", "v"], held);
        for x in [
            "Sum([S])",
            "Avg([S])",
            "Min([S])",
            "Max([S])",
            "Median([S])",
            "Stdev([S])",
            "Var([S])",
            "Count([S], EXCLUDEEMPTY)",
            "Rank(([P].[P].[d],[M].[M].[v]), StrToSet(\"[S]\"), 0 + StrToValue(\"[M].[M].[v]\"))",
            "StrToValue(\"Sum([Few], [M].[M].[v])\")",
            "StrToValue(\"Rank([P].[P].[d], [Few], [M].[M].[v])\")",
            "StrToValue(\"Count(Filter([Few], [M].[M].[v] > 1))\")",
            "StrToValue(\"Len(Filter([Few], [M].[M].[v] > 1).Item(0).Item(0).Name)\")",
            "StrToValue(\"Len(TopCount([Few], 2, [M].[M].[v]).Item(1).Item(0).Name)\")",
            "StrToValue(\"Len(Order([Few], [M].[M].[v], BDESC).Item(1).Item(0).Name)\")",
        ] {
            let q = format!(
                "WITH SET [S] AS {{([P].[P].[a],[M].[M].[v]),([P].[P].[b],[M].[M].[v]),([P].[P].[d],[M].[M].[v])}} \
                 SET [Few] AS {{[P].[P].[a],[P].[P].[b],[P].[P].[d]}} \
                 SET [A] AS Filter({{[P].[P].[T],[P].[P].[X]}}, {x} > 0) SET [B] AS Filter({{[P].[P].[T],[P].[P].[X]}}, {x} > 0) \
                 MEMBER [M].[M].[x] AS {x} MEMBER [M].[M].[1] AS Count([A]) MEMBER [M].[M].[2] AS Count([B]) \
                 SELECT {{[M].[M].[x],[M].[M].[1],[M].[M].[2]}} ON 0, \
                 Filter({{[P].[P].[T]}}, {x} > 0 OR 1 = 1) ON 1 FROM [C]"
            );
            let columns = ["x", "1", "2"];
            let all = at(&db, &q, "T", &columns, &AllowAll);
            assert!(all.iter().all(Option::is_some), "{x}: {all:?}");
            assert_eq!(at(&db, &q, "T", &columns, &user), [None, None, None], "{x} over {held}");
        }
    }
    // (A place by value of what is not in the set is 0, whatever is hidden.)
    let q = "WITH SET [Few] AS {[P].[P].[a],[P].[P].[b],[P].[P].[d]} \
             SET [A] AS Filter({[P].[P].[T]}, Rank([P].[P].[c], [Few], [M].[M].[v]) = 0) \
             MEMBER [M].[M].[x] AS Count([A]) SELECT {[M].[M].[x]} ON 0, {[P].[P].[T]} ON 1 FROM [C]";
    assert_eq!(at(&db, q, "T", &["x"], &user), texts(&["1"]));
    // (Nor is the first that passes of a set which has the hidden one after it.)
    let first = "StrToSet(\"Filter([Few], [M].[M].[v] > 1)\")";
    let q = format!(
        "WITH SET [Few] AS {{([P].[P].[d],[M].[M].[v]),([P].[P].[b],[M].[M].[v])}} SET [A] AS Filter({{[P].[P].[T]}}, Count({first}) + 0 > 0) \
         MEMBER [M].[M].[x] AS {first}.Item(0).Item(0).Name MEMBER [M].[M].[y] AS Count({first}) \
         SELECT {{[M].[M].[x],[M].[M].[y]}} ON 0, [A] ON 1 FROM [C]"
    );
    assert_eq!(at(&db, &q, "T", &["x", "y"], &user), texts(&["d", ""]));
}

/// A calculated member worked out in two cubes, or in two places of one,
/// has a figure in each: what is kept for one is not taken for the other,
/// nor that a hidden cell was read there.
#[test]
fn a_figure_kept_for_a_cube_is_that_cubes() {
    let db = build();
    db.db
        .execute(vec![
            Op::AddElement {
                dimension: "L".into(),
                hierarchy: "".into(),
                name: "k".into(),
                element_type: ElementType::Numeric,
            },
            Op::CreateCube { name: "E".into(), dimensions: ["P", "M", "L"].map(Into::into).into() },
        ])
        .unwrap();
    for (l, by) in [("l", 100.0), ("k", 1000.0)] {
        for (e, n) in [("a", 1.0), ("b", 2.0), ("d", 8.0)] {
            let model = db.db.model();
            let coords = model.resolve(model.cube("E").unwrap(), &[e, "v", l].map(Into::into)).unwrap();
            let cells = vec![CellWrite { coords, value: (n * by).into() }];
            db.db.execute(vec![Op::WriteCells { cube: "E".into(), cells }]).unwrap();
        }
    }
    for (x, here, there, l, k) in [
        ("Sum([Few], [M].[M].[v])", "11", "110", "1100", "11000"),
        ("Max([Few], [M].[M].[v])", "8", "80", "800", "8000"),
        ("Median([Few], [M].[M].[v])", "2", "20", "200", "2000"),
        ("Rank([P].[P].[b], [Few], IIF([M].[M].[v] = 20, 100, [M].[M].[v]))", "2", "1", "2", "2"),
        ("Count(Filter([Few], [M].[M].[v] > 10))", "", "2", "3", "3"),
        ("Order([Few], IIF([M].[M].[v] = 20, 100, [M].[M].[v]), BDESC).Item(0).Item(0).Name", "d", "b", "d", "d"),
        ("TopCount([Few], 1, IIF([M].[M].[v] = 20, 100, [M].[M].[v])).Item(0).Item(0).Name", "d", "b", "d", "d"),
    ] {
        let q = |columns: &[&str]| {
            let columns: Vec<String> = columns.iter().map(|c| format!("[M].[M].[{c}]")).collect();
            format!(
                "WITH SET [Few] AS {{[P].[P].[a],[P].[P].[b],[P].[P].[d]}} MEMBER [M].[M].[x] AS {x} \
                 MEMBER [M].[M].[D] AS [D].([M].[M].[x]) MEMBER [M].[M].[El] AS [E].([M].[M].[x],[L].[L].[l]) \
                 MEMBER [M].[M].[Ek] AS [E].([M].[M].[x],[L].[L].[k]) \
                 SELECT {{{}}} ON 0, {{[P].[P].[T]}} ON 1 FROM [C]",
                columns.join(",")
            )
        };
        let user = |cube| User { db: &db, elements: vec![], cells: vec![(cube, ["b", "v"])] };
        for columns in [["x", "D", "El", "Ek"], ["Ek", "El", "D", "x"]] {
            let of = |hidden: &str| {
                let value = |c: &&str| match *c {
                    c if c == hidden => "",
                    "x" => here,
                    "D" => there,
                    "El" => l,
                    _ => k,
                };
                texts(&columns.iter().map(value).collect::<Vec<_>>())
            };
            assert_eq!(at(&db, &q(&columns), "T", &columns, &AllowAll), of(""), "{x}");
            assert_eq!(at(&db, &q(&columns), "T", &columns, &user("C")), of("x"), "{x}");
            assert_eq!(at(&db, &q(&columns), "T", &columns, &user("D")), of("D"), "{x}");
        }
    }
    // Nor is a member that asks for itself at the other place led back to its own cell.
    let q = "WITH MEMBER [M].[M].[x] AS IIF([M].[M].[v] > 5000, [M].[M].[v], [E].([M].[M].[x],[L].[L].[k])) \
             MEMBER [M].[M].[El] AS [E].([M].[M].[x],[L].[L].[l]) \
             SELECT {[M].[M].[El],[M].[M].[x]} ON 0, {[P].[P].[d]} ON 1 FROM [C]";
    assert_eq!(at(&db, q, "d", &["El", "x"], &AllowAll), texts(&["8000"; 2]));
}

/// A dynamic subset is as a set of the query is: made once, of the cells of
/// the query's cube; to a formula it is nothing where a hidden cell was met
/// in making it, whatever that cell holds and wherever it was read first.
#[test]
fn a_dynamic_subset_made_by_a_hidden_cell_is_nothing_to_a_formula() {
    let db = build();
    let subset = |name: &str, expression: &str| Op::CreateSubset {
        dimension: "P".into(),
        hierarchy: "P".into(),
        name: name.into(),
        expression: Some(expression.into()),
        elements: vec![],
    };
    let few = "{[P].[P].[a],[P].[P].[b],[P].[P].[d]}";
    db.db
        .execute(vec![
            subset("Over", &format!("Filter({few}, [M].[M].[v] > 1)")),
            subset("Named", &format!("Filter({few}, [C].([M].[M].[v]) > 1)")),
            subset("Top", &format!("TopCount({few}, 2, [M].[M].[v])")),
        ])
        .unwrap();
    let user = User { db: &db, elements: vec![], cells: vec![("C", ["b", "v"])] };
    for held in [2.0, 0.0] {
        write(&db.db, "C", ["b", "v"], held);
        for name in ["Over", "Named", "Top"] {
            for set in [format!("[P].[P].[{name}]"), format!("{NAME_PREFIX}SubsetToSet([P].[P],\"{name}\")")] {
                let over = if name != "Top" && held == 0.0 { "1" } else { "2" };
                for on in [
                    "{[P].[P].[T]}".to_string(),
                    format!("{{[P].[P].[T],{set},{set}}}"),
                    format!("Filter({{[P].[P].[T],[P].[P].[X],[P].[P].[Y]}}, Count({set}) > 0)"),
                    // (Enough of them to be read ahead.)
                    format!("{{{}}}", ["[P].[P].[T]"; 40].join(",")),
                ] {
                    let q = format!(
                        "WITH MEMBER [M].[M].[x] AS Count({set}) MEMBER [M].[M].[y] AS Count({set}) + 0 \
                         MEMBER [M].[M].[D] AS [D].([M].[M].[x]) \
                         SELECT {{[M].[M].[D],[M].[M].[x],[M].[M].[y]}} ON 0, {on} ON 1 FROM [C]"
                    );
                    let columns = ["D", "x", "y"];
                    assert_eq!(at(&db, &q, "T", &columns, &AllowAll), texts(&[over; 3]), "{set} {on} {held}");
                    assert_eq!(at(&db, &q, "T", &columns, &user), [None, None, None], "{set} {on} {held}");
                }
            }
        }
    }
}

/// An expression a text gives is worked out as that text says at every row:
/// what is kept for one text is not taken for another.
#[test]
fn a_figure_kept_for_a_text_is_that_texts() {
    let db = build();
    // (In columns enough for the places of texts gone to be used again.)
    let measure =
        |first: &str, second: &str| format!("IIF([P].[P].CurrentMember.Name < \"c\", \"{first}\", \"{second}\")");
    let (vw, vt) = (measure("v", "w"), measure("v", "t"));
    for x in [
        format!("StrToValue(\"Sum([Few], [M].[M].[\" + {vw} + \"])\")"),
        format!("Sum(StrToSet(\"Filter([Few], [M].[M].[\" + {vw} + \"] > 2)\"), 1)"),
        format!("Len(LookupCube(\"C\", \"[P].[P].[a],[M].[M].[\" + {vt} + \"]\"))"),
    ] {
        let members: Vec<String> = (0..40).map(|n| format!("MEMBER [M].[M].[x{n}] AS {x} + 0")).collect();
        let columns: Vec<String> = (0..40).map(|n| format!("[M].[M].[x{n}]")).collect();
        let q = format!(
            "WITH SET [Few] AS {{[P].[P].[a],[P].[P].[b],[P].[P].[d]}} {} \
             SELECT {{{}}} ON 0, [P].[P].Members ON 1 FROM [C]",
            members.join(" "),
            columns.join(",")
        );
        assert_eq!(shown(&db, &q, false, &AllowAll), shown(&db, &q, true, &AllowAll), "{x}");
    }
}

/// Members that meet at a hidden leaf are met at every reading: a set made
/// by such a cell is nothing to a formula, whichever set was made first.
#[test]
fn every_set_made_by_members_that_meet_at_a_hidden_leaf_is_no_formulas() {
    let db = build();
    // (X and R meet at b.)
    let set = "NonEmpty({([P].[P].[X],[P].[Alt].[R])}, {[M].[M].[v]})";
    let q = format!(
        "WITH SET [A] AS {set} SET [B] AS {set} MEMBER [M].[M].[1] AS Count([A]) + 1 MEMBER [M].[M].[2] AS Count([B]) + 1 \
         MEMBER [M].[M].[3] AS Count({set}) + 1 MEMBER [M].[M].[4] AS Count(Filter([A], [M].[M].[v] > 0)) + 1 \
         SELECT {{[M].[M].[1],[M].[M].[2],[M].[M].[3],[M].[M].[4]}} ON 0, {{[P].[P].[T]}} ON 1 FROM [C]"
    );
    let columns = ["1", "2", "3", "4"];
    assert_eq!(at(&db, &q, "T", &columns, &AllowAll), texts(&["2"; 4]));
    let user = User { db: &db, elements: vec!["b"], cells: vec![] };
    assert_eq!(at(&db, &q, "T", &columns, &user), [None, None, None, None]);
}

/// That a hidden member was met is still known once a number worked out after
/// it is read: `ITEM(1 - 1)` of a set is `ITEM(0)` to every user, a hidden
/// cell where the member is hidden, and the formula gives nothing.
#[test]
fn a_hidden_member_is_known_past_a_number_worked_out_after_it() {
    let db = build();
    for e in ["a", "d", "X"] {
        let at = |place: &str| format!("COALESCEEMPTY(({{{}}}.ITEM({place}), [M].[M].[v]), 77)", own(e));
        let q = |x: &str| {
            format!("WITH MEMBER [M].[M].[x] AS {x} SELECT {{[M].[M].[x]}} ON 0, {{[P].[P].[Y]}} ON 1 FROM [C]")
        };
        let all = shown(&db, &q(&at("0")), false, &AllowAll);
        assert!(all.values().all(|v| v.as_deref().is_some_and(|v| v != "77")), "{e}: {all:?}");
        for cell_by_cell in [false, true] {
            assert_eq!(shown(&db, &q(&at("1 - 1")), cell_by_cell, &AllowAll), all);
            for user in users(&db) {
                let (plain, worked_out) = (at("0"), at("1 - 1"));
                let want = shown(&db, &q(&plain), cell_by_cell, &user);
                let what = format!("{e}: {:?} {:?}", user.elements, user.cells);
                assert_eq!(shown(&db, &q(&worked_out), cell_by_cell, &user), want, "{what}");
                let hidden = user.elements.contains(&e) || user.cells.contains(&("C", [e, "v"]));
                assert!(!hidden || want.values().all(Option::is_none), "{what}: {want:?}");
            }
        }
    }
}
