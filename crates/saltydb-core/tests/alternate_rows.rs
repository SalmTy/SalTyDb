//! What an attribute, a name or a member function reads at a row of an
//! alternate hierarchy: the row's member, for leaves and consolidations,
//! whichever hierarchy of the dimension the expression names, in a set
//! worked out by itself, a dynamic subset, a process and a query of a cube
//! alike. (The answers were worked out by hand from the tables below. The
//! reference server reads the default member of the hierarchy named at
//! every row of another: a difference made on purpose.)

use saltydb_core::config::SyncMode;
use saltydb_core::dimension::AttributeKind;
use saltydb_core::mdx::{AllowAll, MdxOptions, MemberFilter};
use saltydb_core::{AttrValue, CellValue, CellWrite, Database, DatabaseConfig, ElementType, Op};
use std::sync::Arc;

struct Db {
    db: Arc<Database>,
    _dir: tempfile::TempDir,
}

/// The hierarchies of P, as every parent and its children.
///   P:   T (X (a b) Y (c d))
///   Alt: N (S (a c) R (b d))
///   Oth: O (a b c d)
/// The attribute Num (d has none):
///   T 5, X 30, Y 1, N 40, S 3, R 20, O 60, a 10, b 9, c 2.5
/// The cube C, of P and M: v of a to d is 1 to 4.
fn build() -> Db {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("Alternate", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops = vec![Op::CreateDimension { name: "P".into() }, Op::CreateDimension { name: "M".into() }];
    ops.push(Op::CreateHierarchy { dimension: "P".into(), name: "Alt".into() });
    ops.push(Op::CreateHierarchy { dimension: "P".into(), name: "Oth".into() });
    for (h, names) in [("", "T X Y a b c d"), ("Alt", "N S R a c b d"), ("Oth", "O a b c d"), ("M", "v")] {
        for n in names.split(' ') {
            let leaf = n.chars().all(char::is_lowercase);
            ops.push(Op::AddElement {
                dimension: if h == "M" { "M" } else { "P" }.into(),
                hierarchy: if h == "M" { "" } else { h }.into(),
                name: n.into(),
                element_type: if leaf { ElementType::Numeric } else { ElementType::Consolidated },
            });
        }
    }
    for (h, edges) in [("", "TX TY Xa Xb Yc Yd"), ("Alt", "NS NR Sa Sc Rb Rd"), ("Oth", "Oa Ob Oc Od")] {
        for e in edges.split(' ') {
            ops.push(Op::AddEdge {
                dimension: "P".into(),
                hierarchy: h.into(),
                parent: e[..1].into(),
                child: e[1..].into(),
                weight: 1.0,
            });
        }
    }
    ops.push(Op::CreateCube { name: "C".into(), dimensions: vec!["P".into(), "M".into()] });
    ops.push(Op::AddAttribute { dimension: "P".into(), name: "Num".into(), kind: AttributeKind::Numeric });
    db.execute(ops).unwrap();
    for (e, n) in [
        ("T", 5.0),
        ("X", 30.0),
        ("Y", 1.0),
        ("N", 40.0),
        ("S", 3.0),
        ("R", 20.0),
        ("O", 60.0),
        ("a", 10.0),
        ("b", 9.0),
        ("c", 2.5),
    ] {
        let h = match e {
            "N" | "S" | "R" => "Alt",
            "O" => "Oth",
            _ => "P",
        };
        db.execute(vec![Op::SetAttribute {
            dimension: "P".into(),
            hierarchy: h.into(),
            element: e.into(),
            attribute: "Num".into(),
            value: Some(AttrValue::Number(n)),
        }])
        .unwrap();
    }
    for (e, n) in [("a", 1.0), ("b", 2.0), ("c", 3.0), ("d", 4.0)] {
        write(&db, "C", [e, "v"], n);
    }
    Db { db, _dir: dir }
}

fn write<const N: usize>(db: &Database, cube: &str, at: [&str; N], v: impl Into<CellValue>) {
    let model = db.model();
    let coords = model.resolve(model.cube(cube).unwrap(), &at.map(Into::into)).unwrap();
    db.execute(vec![Op::WriteCells { cube: cube.into(), cells: vec![CellWrite { coords, value: v.into() }] }]).unwrap();
}

const MAIN: &str = "{[P].[P].[T],[P].[P].[X],[P].[P].[a],[P].[P].[c],[P].[P].[Y],[P].[P].[b],[P].[P].[d]}";
const ALT: &str = "{[P].[Alt].[N],[P].[Alt].[S],[P].[Alt].[a],[P].[Alt].[c],[P].[Alt].[R],[P].[Alt].[b],[P].[Alt].[d]}";
/// Every way to name a hierarchy of P (the last is of no row).
const NAMED: [&str; 4] = ["[P]", "[P].[P]", "[P].[Alt]", "[P].[Oth]"];
/// Every way to read the attribute as a number.
const FORMS: [&str; 7] = [
    "[P].[Num]",
    "[P].[P].[Num]",
    "[P].[Alt].[Num]",
    "[P].[Oth].[Num]",
    "[P].CurrentMember.Properties(\"Num\", TYPED)",
    "[P].[P].CurrentMember.Properties(\"Num\", TYPED)",
    "[P].[Alt].CurrentMember.Properties(\"Num\", TYPED)",
];

/// Hides elements of one hierarchy.
struct Hides(&'static str, Vec<u32>);

impl MemberFilter for Hides {
    fn visible(&self, _: &str, hierarchy: &str, element: u32) -> bool {
        hierarchy != self.0 || !self.1.contains(&element)
    }
}

/// The names of an axis's members, a tuple's in a row.
fn names(a: &saltydb_core::mdx::AxisResult) -> String {
    let of = |t: Vec<String>| t.concat();
    a.tuples.iter().map(|t| of(t.iter().map(|m| m.name.to_string()).collect())).collect::<Vec<_>>().join(" ")
}

impl Db {
    fn alone_as(&self, set: &str, cell_by_cell: bool, filter: &dyn MemberFilter) -> String {
        let opts = MdxOptions { cell_by_cell, ..Default::default() };
        let r = saltydb_core::mdx::execute_set(&self.db.model(), set, opts, filter);
        names(&r.unwrap_or_else(|e| panic!("{set}: {e}")))
    }

    /// A set worked out by itself, by the paths that take steps together
    /// and one by one, which must agree.
    fn alone(&self, set: &str) -> String {
        let got = self.alone_as(set, false, &AllowAll);
        assert_eq!(got, self.alone_as(set, true, &AllowAll), "one by one: {set}");
        got
    }

    fn query(&self, q: &str, cell_by_cell: bool, filter: &dyn MemberFilter) -> saltydb_core::mdx::CellsetResult {
        let opts = MdxOptions { cell_by_cell, ..Default::default() };
        let r = saltydb_core::mdx::parse_query(q)
            .and_then(|q| saltydb_core::mdx::execute(&self.db.model(), &q, opts, filter));
        r.unwrap_or_else(|e| panic!("{q}: {e}"))
    }

    /// The same set as the rows of a query, both ways.
    fn in_query(&self, set: &str) -> String {
        let q = format!("SELECT {{[M].[M].[v]}} ON 0, {{{set}}} ON 1 FROM [C]");
        let got = names(&self.query(&q, false, &AllowAll).axes[1]);
        assert_eq!(got, names(&self.query(&q, true, &AllowAll).axes[1]), "one by one, in a query: {set}");
        got
    }

    /// A dynamic subset of Alt with the set as its expression.
    fn keep(&self, set: &str) {
        let (dimension, hierarchy, name) = ("P".to_string(), "Alt".to_string(), "Kept".to_string());
        if self.db.model().dimension("P").unwrap().hierarchy("Alt").unwrap().subset("Kept").is_some() {
            let (dimension, hierarchy, name) = (dimension.clone(), hierarchy.clone(), name.clone());
            self.db.execute(vec![Op::DeleteSubset { dimension, hierarchy, name }]).unwrap();
        }
        let expression = Some(set.to_string());
        self.db.execute(vec![Op::CreateSubset { dimension, hierarchy, name, expression, elements: vec![] }]).unwrap();
    }

    /// The set by itself, as a dynamic subset (by itself and in a query)
    /// and in a query: one answer.
    #[track_caller]
    fn gives(&self, set: &str, want: &str) {
        assert_eq!(self.alone(set), want, "alone: {set}");
        assert_eq!(self.in_query(set), want, "in a query: {set}");
        self.keep(set);
        assert_eq!(self.alone("{[P].[Alt].[Kept]}"), want, "a subset: {set}");
        assert_eq!(self.in_query("{[P].[Alt].[Kept]}"), want, "a subset in a query: {set}");
    }
}

/// A condition on names and texts alone is asked once per member it can be
/// about: over rows of another hierarchy than the one the cell has a member
/// of, the first row's answer was given for all of them.
#[test]
fn a_condition_on_names_is_asked_of_every_row_of_an_alternate_hierarchy() {
    let db = build();
    for h in NAMED {
        for (condition, want) in [
            (format!("{h}.CurrentMember.Name = \"a\" OR {h}.CurrentMember.Name = \"R\""), "a R"),
            (format!("{h}.CurrentMember.Name <> \"N\""), "S a c R b d"),
            (format!("{h}.CurrentMember.Properties(\"Num\") = \"10.000000\""), "a"),
            (format!("{h}.CurrentMember.Parent.Name = \"S\""), "a c"),
        ] {
            assert_eq!(db.in_query(&format!("Filter({ALT}, {condition})")), want, "{condition}");
        }
    }
    let pairs = "Filter({[M].[M].[v]} * {[P].[Alt].[N], [P].[Alt].[a]}, [P].[Alt].CurrentMember.Name = \"a\")";
    let q = format!("SELECT {{{pairs}}} ON 0 FROM [C]");
    for cell_by_cell in [false, true] {
        assert_eq!(names(&db.query(&q, cell_by_cell, &AllowAll).axes[0]), "va", "{q}");
    }
}

#[test]
fn an_attribute_is_read_of_the_rows_member_whichever_hierarchy_is_named() {
    let db = build();
    for num in FORMS {
        for (rows, more, up, down, tree, top, bottom, first, one_of, sum) in [
            (ALT, "N a R", "d c S b a R N", "N R a b S c d", "N S c a R d b", "N R a", "d c", "N", "a b", "N R"),
            (
                MAIN,
                "X a",
                "d Y c T b a X",
                "X a b T c Y d",
                "T Y d c X b a",
                "X a b",
                "d Y",
                "X",
                "a b",
                "X a b T c Y d",
            ),
        ] {
            db.gives(&format!("Filter({rows}, {num} > 9)"), more);
            db.gives(&format!("Head(Filter({rows}, {num} > 9), 1)"), first);
            db.gives(&format!("Order({rows}, {num}, BASC)"), up);
            db.gives(&format!("Order({rows}, {num}, BDESC)"), down);
            db.gives(&format!("Order({rows}, {num}, ASC)"), tree);
            db.gives(&format!("TopCount({rows}, 3, {num})"), top);
            db.gives(&format!("BottomCount({rows}, 2, {num})"), bottom);
            db.gives(&format!("TopSum({rows}, 60, {num})"), sum);
            db.gives(&format!("Filter({rows}, IIF({num} > 9, 1, 0) = 1)"), more);
            db.gives(&format!("Filter({rows}, CASE {num} WHEN 10 THEN 1 WHEN 9 THEN 1 ELSE 0 END = 1)"), one_of);
            db.gives(&format!("Filter({rows}, CASE WHEN {num} > 9 THEN 1 ELSE 0 END = 1)"), more);
            for h in NAMED {
                db.gives(&format!("Generate({rows}, {{IIF({num} > 9, {h}.CurrentMember, NULL)}})"), more);
            }
        }
        // As a calculated member's value. (A zero is an empty cell.)
        for (rows, want) in [(ALT, "40 3 10 2.5 20 9 -"), (MAIN, "5 30 10 2.5 1 9 -")] {
            let q = format!("WITH MEMBER [M].[M].[x] AS {num} SELECT {{[M].[M].[x]}} ON 0, {rows} ON 1 FROM [C]");
            for cell_by_cell in [false, true] {
                let r = db.query(&q, cell_by_cell, &AllowAll);
                let shown = r.cells.iter().map(|c| match &c.value {
                    CellValue::Number(n) if !c.is_null => n.to_string(),
                    _ => "-".into(),
                });
                assert_eq!(shown.collect::<Vec<_>>().join(" "), want, "{q}");
            }
        }
    }
}

/// (Conditions on names and texts alone are asked once per member: the
/// member that decides must be the one that is read.)
#[test]
fn names_and_built_in_properties_are_those_of_the_rows_member() {
    let db = build();
    for h in NAMED {
        let current = format!("{h}.CurrentMember");
        let typed = |p: &str| format!("{current}.Properties(\"{p}\", TYPED)");
        let text = |p: &str| format!("{current}.Properties(\"{p}\")");
        for (condition, alt, main) in [
            (format!("{current}.Name = \"a\" OR {current}.Name = \"S\" OR {current}.Name = \"X\""), "S a", "X a"),
            (format!("{current}.Caption = \"b\""), "b", "b"),
            (format!("{current}.UniqueName = \"[P].[P].[c]\""), "", "c"),
            (format!("{current}.UniqueName = \"[P].[Alt].[c]\""), "c", ""),
            (format!("{} = \"10.000000\"", text("Num")), "a", "a"),
            (format!("{} = \"R\"", text("MEMBER_NAME")), "R", ""),
            (format!("{} = \"R\"", typed("MEMBER_NAME")), "R", ""),
            (format!("{} = \"[P].[Alt].[S]\"", text("PARENT_UNIQUE_NAME")), "a c", ""),
            (format!("{} = \"[P].[X]\"", typed("PARENT_UNIQUE_NAME")), "", "a b"),
            (format!("{} = \"[P].[Alt]\"", text("HIERARCHY_UNIQUE_NAME")), "N S a c R b d", ""),
            (format!("{} = \"1\"", text("LEVEL_NUMBER")), "S R", "X Y"),
            (format!("{} = \"0\"", typed("CHILDREN_CARDINALITY")), "a c b d", "a c b d"),
            // From the row's member on, in the hierarchy it is of.
            (format!("{current}.Parent.Name = \"S\" OR {current}.Parent.Name = \"X\""), "a c", "a b"),
            (format!("{current}.Parent.Parent IS [P].[Alt].[N]"), "a c b d", ""),
            (format!("{current}.Level.Ordinal = 1"), "S R", "X Y"),
            (format!("IsLeaf({current})"), "a c b d", "a c b d"),
            (format!("{current} IS [P].[Alt].[a]"), "a", ""),
            (format!("{current} IS [P].[P].[a]"), "", "a"),
        ] {
            db.gives(&format!("Filter({ALT}, {condition})"), alt);
            db.gives(&format!("Filter({MAIN}, {condition})"), main);
        }
        db.gives(&format!("Generate({ALT}, {{{current}}})"), "N S a c R b d");
        db.gives(&format!("Generate({ALT}, {{{current}.Parent}})"), "N S R");
        db.gives(&format!("Generate({{[P].[Alt].[R], [P].[Alt].[S]}}, {{{current}.Children}})"), "b d a c");
    }
}

#[test]
fn of_a_row_of_two_hierarchies_the_one_named_decides() {
    let db = build();
    // P: 9, 1, 30, 2.5; Alt: 3, 10, 9, 40.
    let main_first = "{([P].[P].[b],[P].[Alt].[S]),([P].[P].[Y],[P].[Alt].[a]),([P].[P].[X],[P].[Alt].[b]),([P].[P].[c],[P].[Alt].[N])}";
    let alt_first = "{([P].[Alt].[S],[P].[P].[b]),([P].[Alt].[a],[P].[P].[Y]),([P].[Alt].[b],[P].[P].[X]),([P].[Alt].[N],[P].[P].[c])}";
    let same = |set: &str, want: &str| {
        assert_eq!(db.alone(set), want, "alone: {set}");
        assert_eq!(db.in_query(set), want, "in a query: {set}");
    };
    for h in ["[P]", "[P].[P]"] {
        same(&format!("Filter({main_first}, {h}.[Num] > 9)"), "Xb");
        same(&format!("Filter({alt_first}, {h}.[Num] > 9)"), "bX");
        same(&format!("Order({alt_first}, {h}.CurrentMember.Properties(\"Num\", TYPED), BASC)"), "aY Nc Sb bX");
        same(&format!("Filter({alt_first}, {h}.CurrentMember.Name = \"b\")"), "Sb");
        same(&format!("Filter({main_first}, {h}.CurrentMember.Name = \"b\")"), "bS");
        same(&format!("Generate({main_first}, {{{h}.CurrentMember.Parent}})"), "X T Y");
    }
    let h = "[P].[Alt]";
    same(&format!("Filter({main_first}, {h}.[Num] > 9)"), "Ya cN");
    same(&format!("Filter({alt_first}, {h}.[Num] > 9)"), "aY Nc");
    same(&format!("Order({alt_first}, {h}.CurrentMember.Properties(\"Num\", TYPED), BASC)"), "Sb bX aY Nc");
    same(&format!("Filter({alt_first}, {h}.CurrentMember.Name = \"b\")"), "bX");
    same(&format!("Filter({main_first}, {h}.CurrentMember.Name = \"b\")"), "Xb");
    same(&format!("Generate({main_first}, {{{h}.CurrentMember.Parent}})"), "N S R");
    // One of no member in the row: the last of the row's.
    let h = "[P].[Oth]";
    same(&format!("Filter({main_first}, {h}.[Num] > 9)"), "Ya cN");
    same(&format!("Filter({alt_first}, {h}.[Num] > 9)"), "bX");
    same(&format!("Filter({main_first}, {h}.CurrentMember.Name = \"b\")"), "Xb");
    same(&format!("Filter({alt_first}, {h}.CurrentMember.Name = \"b\")"), "Sb");
    // Rows within rows: those of Alt with one of P's of the same number.
    db.gives(&format!("Filter({ALT}, Count(Filter({MAIN}, [P].[P].[Num] = [P].[Alt].[Num])) > 0)"), "a c b d");
    db.gives(
        &format!("Filter({ALT}, Count(Filter({MAIN}, [P].[Num] = [P].[Alt].[Num] AND [P].[Oth].[Num] > 9)) > 0)"),
        "a",
    );
    // (The inner row's take the outer one's place, of the same hierarchy.)
    for h in NAMED {
        db.gives(&format!("Filter({ALT}, Count(Filter({ALT}, {h}.[Num] > 20)) = 1)"), "N S a c R b d");
    }
    // Rows that have one member alike are asked one by one.
    let alike = "{([P].[P].[b],[P].[Alt].[S]),([P].[P].[Y],[P].[Alt].[S]),([P].[P].[Y],[P].[Alt].[R])}";
    same(&format!("Filter({alike}, [P].[Alt].CurrentMember.Name = \"R\")"), "YR");
    same(&format!("Filter({alike}, [P].[P].CurrentMember.Name = \"b\")"), "bS");
    let alike = "{([P].[Alt].[S],[P].[P].[b]),([P].[Alt].[S],[P].[P].[Y]),([P].[Alt].[R],[P].[P].[Y])}";
    same(&format!("Filter({alike}, [P].[Alt].CurrentMember.Name = \"R\")"), "RY");
    same(&format!("Filter({alike}, [P].[P].CurrentMember.Name = \"b\")"), "Sb");

    // The default member of the dimension, put in a row of a query before
    // one of another hierarchy, is as if it were not there (a cell holds
    // it where there is nothing); by itself a row has it.
    let rows = "{([P].[P].[T],[P].[Alt].[a])}";
    assert_eq!(db.alone(&format!("Filter({rows}, [P].[Num] = 5)")), "Ta");
    assert_eq!(db.in_query(&format!("Filter({rows}, [P].[Num] = 10)")), "Ta");
}

#[test]
fn without_a_member_in_the_row_the_default_one_is_read_and_a_named_one_always() {
    let db = build();
    let row = "{[M].[M].[v]}";
    for (h, num, name) in [("[P]", 5, "T"), ("[P].[P]", 5, "T"), ("[P].[Alt]", 40, "N"), ("[P].[Oth]", 60, "O")] {
        assert_eq!(db.alone(&format!("Filter({row}, {h}.[Num] = {num})")), "v", "{h}");
        assert_eq!(db.alone(&format!("Filter({row}, {h}.CurrentMember.Name = \"{name}\")")), "v", "{h}");
        assert_eq!(db.alone(&format!("Generate({row}, {{{h}.CurrentMember}})")), name, "{h}");
        let default = format!("{h}.DefaultMember.Properties(\"Num\", TYPED) = {num}");
        db.gives(&format!("Filter({ALT}, {default})"), "N S a c R b d");
    }
    for named in ["[P].[P].[X]", "[P].[P].[T].FirstChild", "StrToMember(\"[P].[P].[X]\")"] {
        db.gives(&format!("Filter({ALT}, {named}.Properties(\"Num\", TYPED) = 30)"), "N S a c R b d");
        db.gives(&format!("Filter({ALT}, {named}.Name = \"X\")"), "N S a c R b d");
    }
    // In a query of a cube the dimension is not of.
    let to = |name: &str| Op::AddElement {
        dimension: "L".into(),
        hierarchy: String::new(),
        name: name.into(),
        element_type: ElementType::Numeric,
    };
    db.db
        .execute(vec![
            Op::CreateDimension { name: "L".into() },
            to("l"),
            Op::CreateCube { name: "Q".into(), dimensions: vec!["M".into(), "L".into()] },
        ])
        .unwrap();
    for num in FORMS {
        let q = format!("SELECT {{Filter({row}, Count(Filter({ALT}, {num} > 9)) = 3)}} ON 0 FROM [Q]");
        for cell_by_cell in [false, true] {
            assert_eq!(names(&db.query(&q, cell_by_cell, &AllowAll).axes[0]), "v", "{q}");
        }
    }
    // A cell of another cube by a tuple that leaves the dimension out.
    let cell = "[}ElementAttributes_P].([}ElementAttributes_P].[}ElementAttributes_P].[Num])";
    db.gives(&format!("Filter({ALT}, {cell} > 9)"), "N a R");
}

/// A tuple that names the cube and leaves the dimension out names no
/// hierarchy either: the row's members of several meet in the cell read, as
/// they do in the cells of a query of that cube.
#[test]
fn a_tuple_that_leaves_the_dimension_out_reads_where_the_rows_members_meet() {
    let db = build();
    let element = |dimension: &str, hierarchy: &str, name: &str, leaf: bool| Op::AddElement {
        dimension: dimension.into(),
        hierarchy: hierarchy.into(),
        name: name.into(),
        element_type: if leaf { ElementType::Numeric } else { ElementType::Consolidated },
    };
    let edge = |hierarchy: &str, parent: &str, child: &str, weight: f64| Op::AddEdge {
        dimension: "G".into(),
        hierarchy: hierarchy.into(),
        parent: parent.into(),
        child: child.into(),
        weight,
    };
    let cube = |name: &str, dimensions: &str| Op::CreateCube {
        name: name.into(),
        dimensions: dimensions.split(' ').map(String::from).collect(),
    };
    // Q has not the dimension; R has a ratio; G has two hierarchies too.
    let mut ops = vec![
        Op::CreateDimension { name: "L".into() },
        element("L", "", "l", true),
        Op::CreateDimension { name: "K".into() },
        element("K", "", "p", true),
        element("K", "", "q", true),
        element("K", "", "r", true),
        Op::CreateDimension { name: "G".into() },
        Op::CreateHierarchy { dimension: "G".into(), name: "B".into() },
    ];
    ops.extend(["Z", "e", "f", "g"].map(|n| element("G", "", n, n != "Z")));
    ops.extend(["U", "V", "e", "f"].map(|n| element("G", "B", n, n == "e" || n == "f")));
    ops.extend([edge("", "Z", "e", 1.0), edge("", "Z", "f", 1.0)]);
    ops.extend([edge("B", "U", "e", 1.0), edge("B", "U", "f", 1.0)]);
    ops.extend([edge("B", "V", "e", 1.0), edge("B", "V", "f", -1.0)]);
    ops.extend([cube("Q", "M L"), cube("R", "P K"), cube("W", "P G M")]);
    ops.push(Op::SetRules { cube: "R".into(), rules: Some("['r'] = ['p'] \\ ['q'];".into()) });
    db.db.execute(ops).unwrap();
    for (at, n) in [(["a", "p"], 1.0), (["b", "p"], 5.0), (["a", "q"], 1.0), (["b", "q"], 2.0)] {
        write(&db.db, "R", at, n);
    }
    for (at, n) in [(["a", "e", "v"], 1.0), (["a", "f", "v"], 2.0), (["b", "e", "v"], 4.0), (["b", "f", "v"], 8.0)] {
        write(&db.db, "W", at, n);
    }

    let amount = "[C].([M].[M].[v])";
    let number = "[}ElementAttributes_P].([}ElementAttributes_P].[}ElementAttributes_P].[Num])";
    let ratio = "[R].([K].[K].[r])";
    let x_o = "[P].[P].[X],[P].[Oth].[O]";
    for (row, cell, want, from) in [
        // One leaf under both (a, b, c), two (a and b), none.
        ("[P].[P].[X],[P].[Alt].[S]", amount, 1.0, "C"),
        ("[P].[Alt].[S],[P].[P].[X]", amount, 1.0, "C"),
        ("[P].[P].[X],[P].[Alt].[R]", amount, 2.0, "C"),
        ("[P].[P].[Y],[P].[Alt].[S]", amount, 3.0, "C"),
        (x_o, amount, 3.0, "C"),
        ("[P].[P].[a],[P].[Alt].[R]", amount, 0.0, "C"),
        ("[P].[P].[X],[P].[Alt].[S],[P].[Oth].[O]", amount, 1.0, "C"),
        ("[P].[P].[X],[P].[Alt].[b]", number, 9.0, "C"),
        ("[P].[Alt].[b],[P].[P].[X]", number, 9.0, "C"),
        ("[P].[P].[X],[P].[Alt].[S]", number, 10.0, "C"),
        (x_o, number, 19.0, "C"),
        // The default member is as if it were not there where another comes
        // after it; after another it meets it (10 of a and 2.5 of c).
        ("[P].[P].[T],[P].[Alt].[S]", number, 3.0, "C"),
        ("[P].[Alt].[S],[P].[P].[T]", number, 12.5, "C"),
        ("[P].[P].[T],[P].[Alt].[S]", amount, 4.0, "C"),
        ("[P].[Alt].[S],[P].[P].[T]", amount, 4.0, "C"),
        // The ratio of the totals, 6 to 3, not the total of the ratios.
        (x_o, ratio, 2.0, "R"),
        // Two dimensions, each with two of the row's members.
        (&format!("{x_o},[G].[G].[Z],[G].[B].[U]"), "[W].([M].[M].[v])", 15.0, "W"),
        // (Of V, f is taken away: 1 + 4 less 2 + 8.)
        (&format!("{x_o},[G].[G].[Z],[G].[B].[V]"), "[W].([M].[M].[v])", -5.0, "W"),
    ] {
        let set = format!("Filter({{({row})}}, {cell} = {want})");
        assert_ne!(db.alone(&set), "", "alone: {set}");
        let mut queries = vec![format!("SELECT {{{set}}} ON 0 FROM [{from}]")];
        // (Of a cube without the dimension, the row is as it is alone.)
        queries.push(format!("SELECT {{{set}}} ON 0 FROM [Q]"));
        for q in queries {
            for cell_by_cell in [false, true] {
                assert_ne!(names(&db.query(&q, cell_by_cell, &AllowAll).axes[0]), "", "{q}");
            }
        }
    }
    // Rows within rows, and dynamic subsets of them. (By the total alone,
    // T at the end of every inner set, all of them were kept.)
    db.gives(&format!("Filter({ALT}, Count(Filter({MAIN}, {amount} > 2)) > 0)"), "N S c R d");
    let outer = format!("Filter({MAIN}, Count(Filter({ALT}, {amount} > 2)) > 0)");
    assert_eq!((db.alone(&outer), db.in_query(&outer)), ("T X c Y d".into(), "T X c Y d".into()));
    // At a calculated member of the query's, worked out in the cube read.
    let q = format!(
        "WITH MEMBER [M].[M].[x] AS [M].[M].[v] * 2
         SELECT {{Filter({{({x_o})}}, [C].([M].[M].[x]) = 6)}} ON 0 FROM [Q]"
    );
    for cell_by_cell in [false, true] {
        assert_eq!(names(&db.query(&q, cell_by_cell, &AllowAll).axes[0]), "XO", "{q}");
    }

    // The leaves the user may not read are not in what is read.
    struct Masks(u32);
    impl MemberFilter for Masks {
        fn visible(&self, _: &str, _: &str, _: u32) -> bool {
            true
        }
        fn hides_cells(&self, _: &saltydb_core::Cube) -> bool {
            true
        }
        fn cell_hidden(&self, _: &saltydb_core::Cube, at: &[u32]) -> bool {
            at[0] == self.0
        }
    }
    let model = db.db.model();
    let a = model.resolve(model.cube("C").unwrap(), &["a".into(), "v".into()]).unwrap()[0];
    for (row, cell, want) in [
        (x_o, amount, 2),
        ("[P].[P].[X],[P].[Alt].[S]", amount, 0),
        (&format!("{x_o},[G].[G].[Z],[G].[B].[U]"), "[W].([M].[M].[v])", 12),
    ] {
        let set = format!("Filter({{({row})}}, {cell} = {want})");
        assert_ne!(db.alone_as(&set, false, &Masks(a)), "", "{set}");
    }
}

/// Of a row with no member of the hierarchy named, the last of the others,
/// in the order of that row, whatever rows were asked before it.
#[test]
fn the_last_of_a_rows_members_is_that_rows_own_whatever_came_before() {
    let db = build();
    // Oth is of neither row: S (3) is read at the first, b (9) at the other.
    let first = "Count(Filter({([P].[P].[b],[P].[Alt].[S])}, [P].[Oth].[Num] = 3))";
    let other = "Count(Filter({([P].[Alt].[S],[P].[P].[b])}, [P].[Oth].[Num] = 9))";
    for both in [format!("{first} + {other}"), format!("{other} + {first}")] {
        let set = format!("Filter({{[M].[M].[v]}}, {both} = 2)");
        assert_eq!(db.alone(&set), "v", "{set}");
        for cell_by_cell in [false, true] {
            let q = format!("SELECT {{{set}}} ON 0 FROM [C]");
            assert_eq!(names(&db.query(&q, cell_by_cell, &AllowAll).axes[0]), "v", "{q}");
        }
    }
}

#[test]
fn hidden_members_stay_hidden_at_rows_of_an_alternate_hierarchy() {
    let db = build();
    let model = db.db.model();
    let dim = model.dimension("P").unwrap();
    let ids = |names: &[&str]| -> Vec<u32> {
        (0..dim.id_capacity() as u32)
            .filter(|e| dim.element(*e).is_some() && names.contains(&dim.element_name(*e)))
            .collect()
    };
    let hides = Hides("Alt", ids(&["S", "a"]));
    assert_eq!(hides.1.len(), 2);
    let none = Hides("Alt", ids(&["S", "a", "N", "R", "b", "c", "d"]));
    let given = |set: &str, filter: &Hides| {
        let q = format!("SELECT {{[M].[M].[v]}} ON 0, {{{set}}} ON 1 FROM [C]");
        let got = db.alone_as(set, false, filter);
        for cell_by_cell in [false, true] {
            assert_eq!(db.alone_as(set, cell_by_cell, filter), got, "{set}");
            assert_eq!(names(&db.query(&q, cell_by_cell, filter).axes[1]), got, "{set}");
        }
        got
    };
    for h in NAMED {
        assert_eq!(given(&format!("Filter({ALT}, {h}.[Num] > 2)"), &hides), "N c R b", "{h}");
        assert_eq!(given(&format!("Order([P].[Alt].Members, {h}.[Num], BDESC)"), &hides), "N R b c d", "{h}");
        assert_eq!(given(&format!("Generate({ALT}, {{{h}.CurrentMember}})"), &hides), "N c R b d", "{h}");
        // The parent of c is not the user's to see, by its name or itself.
        assert_eq!(given(&format!("Filter({ALT}, {h}.CurrentMember.Parent.Name = \"S\")"), &hides), "", "{h}");
        assert_eq!(given(&format!("Filter({ALT}, {h}.CurrentMember.Parent.Name = \"R\")"), &hides), "b d", "{h}");
        assert_eq!(given(&format!("Generate({ALT}, {{{h}.CurrentMember.Parent}})"), &hides), "N R", "{h}");
        assert_eq!(given(&format!("Generate({{[P].[Alt].[N]}}, {{{h}.CurrentMember.Children}})"), &hides), "R", "{h}");
        // Rows that are all hidden are no rows.
        assert_eq!(given(&format!("Filter({{[P].[Alt].[S], [P].[Alt].[a]}}, {h}.[Num] > 0)"), &hides), "", "{h}");
        assert_eq!(given(&format!("Generate({ALT}, {{{h}.CurrentMember}})"), &none), "", "{h}");
    }
    // (The same elements may be seen in the other hierarchy.)
    assert_eq!(given(&format!("Filter({MAIN}, [P].[Alt].[Num] > 9)"), &hides), "X a");
}

/// A process reads the same of its dynamic subsets, and of the list a
/// static one is made of.
#[test]
fn a_process_reads_the_rows_member_in_its_subsets() {
    use saltydb_ti as ti;
    let db = build();
    db.db.execute(vec![Op::CreateDimension { name: "Out".into() }]).unwrap();
    db.db
        .execute(vec![
            Op::AddElement {
                dimension: "Out".into(),
                hierarchy: String::new(),
                name: "o".into(),
                element_type: ElementType::Numeric,
            },
            Op::AddAttribute { dimension: "Out".into(), name: "Said".into(), kind: AttributeKind::String },
        ])
        .unwrap();
    let env = ti::Env {
        file_root: db._dir.path().to_path_buf(),
        user: "admin".into(),
        max_depth: 16,
        security_access: true,
        hash_password: None,
        verify_password: None,
        sandbox: None,
        hooks: None,
        allow_commands: false,
        commands_inherit_environment: false,
        files_anywhere: true,
        refuse: None,
    };
    let read = |hier: &str, subset: &str| {
        let (f, d) = if hier.is_empty() { ("Subset", "'P'") } else { ("HierarchySubset", "'P', 'Alt'") };
        format!(
            "i = 1; WHILE(i <= {f}GetSize({d}, '{subset}'));
               said = said | {f}GetElementName({d}, '{subset}', i) | ' '; i = i + 1; END; said = said | '/ ';\n"
        )
    };
    for num in FORMS {
        let filter = format!("Filter({ALT}, {num} > 9)");
        let order = format!("Order({ALT}, {num}, BASC)");
        let mut p = ti::Process::new("p");
        p.prolog = format!(
            "said = '';
             SubsetCreateByMDX('made', '{filter}', 'P', 1);
             HierarchySubsetCreate('P', 'Alt', 'listed', 1);
             HierarchySubsetMDXSet('P', 'Alt', 'listed', '{order}');\n{}{}
             HierarchySubsetMDXSet('P', 'Alt', 'listed', '');\n{}
             AttrPutS(said, 'Out', 'o', 'Said');",
            read("", "made"),
            read("Alt", "listed"),
            read("Alt", "listed"),
        );
        let out = ti::execute_definition(&db.db, &p, &[], &env).unwrap();
        assert_eq!(out.status, ti::Status::CompletedSuccessfully, "{:?}", out.log);
        let model = db.db.model();
        let dim = model.dimension("Out").unwrap();
        let o = dim.default_hierarchy().unwrap().roots().next().unwrap();
        let said = match model.attribute(dim, "Said", o).unwrap().as_deref() {
            Some(AttrValue::Text(t)) => t.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(said.trim(), "N a R / d c S b a R N / d c S b a R N /", "{num}");
    }
}
