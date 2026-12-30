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

    // The default member of the dimension too.
    let rows = "{([P].[P].[T],[P].[Alt].[a])}";
    same(&format!("Filter({rows}, [P].[Num] = 5)"), "Ta");
    same(&format!("Filter({rows}, [P].[Alt].[Num] = 10)"), "Ta");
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
    ops.extend(["U", "V", "I", "e", "f"].map(|n| element("G", "B", n, n == "e" || n == "f")));
    ops.extend([edge("", "Z", "e", 1.0), edge("", "Z", "f", 1.0)]);
    ops.extend([edge("B", "U", "e", 1.0), edge("B", "U", "f", 1.0), edge("B", "I", "e", 1.0)]);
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

    // A total includes the leaves under it the user may not read, as every
    // total does; the cell of one such leaf is not read.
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
        (x_o, amount, 3),
        ("[P].[P].[X],[P].[Alt].[S]", amount, 0),
        (&format!("{x_o},[G].[G].[Z],[G].[B].[U]"), "[W].([M].[M].[v])", 15),
        ("[P].[P].[X],[P].[Alt].[S],[G].[G].[Z],[G].[B].[U]", "[W].([M].[M].[v])", 0),
        ("[P].[P].[X],[P].[Alt].[R],[G].[G].[Z],[G].[B].[U]", "[W].([M].[M].[v])", 12),
    ] {
        let set = format!("Filter({{({row})}}, {cell} = {want})");
        assert_ne!(db.alone_as(&set, false, &Masks(a)), "", "{set}");
    }
    // Of two dimensions, one with several leaves (a and b), the other with
    // one (e: 1 + 4), an element hidden from the user.
    let of = |m: &str| {
        format!(
            "WITH MEMBER [M].[M].[x] AS Aggregate({{[M].[M].[v]}}) SELECT {{[M].[M].[{m}]}} ON 0, \
                 {{({x_o},[G].[G].[Z],[G].[B].[I])}} ON 1 FROM [W]"
        )
    };
    for q in [of("v"), of("x")] {
        assert_eq!(cells(&db, &q, &AllowAll), "5", "{q}");
        assert_eq!(cells(&db, &q, &Rights(&db, &[], &["e"])), "-", "{q}");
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
        acting: None,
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

/// Cells hidden by cell security (a cube and its elements' names), and
/// elements hidden from the user.
struct Rights<'a>(&'a Db, &'a [(&'a str, [&'a str; 2])], &'a [&'a str]);

impl Rights<'_> {
    fn name(&self, dimension: &str, e: u32) -> String {
        self.0.db.model().dimension(dimension).unwrap().element_name(e).to_string()
    }
}

impl MemberFilter for Rights<'_> {
    fn visible(&self, dimension: &str, _: &str, e: u32) -> bool {
        !self.2.contains(&&*self.name(dimension, e))
    }
    fn restricts_elements(&self) -> bool {
        !self.2.is_empty()
    }
    fn hides_cells(&self, cube: &saltydb_core::Cube) -> bool {
        self.1.iter().any(|(c, _)| *c == cube.name())
    }
    fn cell_hidden(&self, cube: &saltydb_core::Cube, at: &[u32]) -> bool {
        let names: Vec<String> = cube.dimensions().iter().zip(at).map(|(d, e)| self.name(d, *e)).collect();
        self.1.iter().any(|(c, k)| *c == cube.name() && k[..] == names[..])
    }
}

/// The cells of a query, by both paths: a value, `-` for an empty cell,
/// `#` for one hidden from the user (which must hold nothing).
fn cells(db: &Db, q: &str, filter: &dyn MemberFilter) -> String {
    let shown = |cell_by_cell| {
        let r = db.query(q, cell_by_cell, filter);
        let one = |i: usize| {
            let c = r.cells.get(i).unwrap();
            assert!(!c.hidden || c.is_null && c.formatted().is_empty() && c.value == CellValue::Number(0.0), "{q}");
            match c.value {
                _ if c.hidden => "#".to_string(),
                _ if c.is_null => "-".to_string(),
                CellValue::Number(n) => n.to_string(),
                CellValue::String(s) => s,
            }
        };
        (0..r.cells.len()).map(one).collect::<Vec<_>>().join(" ")
    };
    let got = shown(false);
    assert_eq!(got, shown(true), "one by one: {q}");
    got
}

/// A cell at which members of two hierarchies meet: at one leaf it is that
/// leaf's, hidden where it is; at several it is a total, which includes a
/// hidden leaf, and is hidden where a cell of the members that meet is.
#[test]
fn a_cell_where_members_meet_is_read_by_the_rights_of_what_it_stands_at() {
    let db = build();
    // Y and S meet at c (3), X and R at b (2), X and S at a (1); X and O at
    // a and b (3), Y and O at c and d (7), S and O at a and c (4).
    let rows = "([P].[P].[Y],[P].[Alt].[S]), ([P].[P].[X],[P].[Alt].[R]), ([P].[P].[X],[P].[Alt].[S])";
    let totals = "([P].[P].[X],[P].[Oth].[O]), ([P].[P].[Y],[P].[Oth].[O])";
    let grid = |set: &str| format!("SELECT {{[M].[M].[v]}} ON 0, {{{set}}} ON 1 FROM [C]");
    // Y in the slicer, and c alone.
    let sliced = "SELECT {[P].[Alt].[S],[P].[Alt].[R]} ON 0, {[M].[M].[v]} ON 1 FROM [C] WHERE ([P].[P].[Y])";
    let everyone = &AllowAll as &dyn MemberFilter;
    let c = Rights(&db, &[("C", ["c", "v"])], &[]);
    let c_y = Rights(&db, &[("C", ["c", "v"]), ("C", ["Y", "v"])], &[]);
    let o = Rights(&db, &[("C", ["O", "v"])], &[]);
    let unseen = Rights(&db, &[], &["c"]);
    for (filter, alone, total, slicer) in [
        (everyone, "3 2 1", "3 7", "3 4"),
        // (d, which is readable, does not hide the total.)
        (&c, "# 2 1", "3 7", "# 4"),
        (&c_y, "# 2 1", "3 #", "# 4"),
        // (A right on a total does not reach the one leaf.)
        (&o, "3 2 1", "# #", "3 4"),
        // (An element that is hidden: as if there were no leaf.)
        (&unseen, "- 2 1", "3 7", "- 4"),
    ] {
        assert_eq!(cells(&db, &grid(rows), filter), alone);
        assert_eq!(cells(&db, &grid(totals), filter), total);
        assert_eq!(cells(&db, sliced, filter), slicer);
        // What an expression of the query reads is empty where it is hidden.
        let read = |shown: &str| shown.replace('#', "-");
        for (set, want) in [(rows, alone), (totals, total)] {
            let x = format!(
                "WITH MEMBER [M].[M].[x] AS [C].([M].[M].[v]) SELECT {{[M].[M].[x]}} ON 0, {{{set}}} ON 1 FROM [C]"
            );
            assert_eq!(cells(&db, &x, filter), read(want), "{x}");
            let x = x.replace("AS [C].([M].[M].[v])", "AS [M].[M].[v] + 0");
            assert_eq!(cells(&db, &x, filter), read(want), "{x}");
        }
        let hidden = !std::ptr::addr_eq(filter, everyone) && !std::ptr::addr_eq(filter, &o);
        let v = "[M].[M].[v]";
        for (set, want) in [
            (format!("Filter({{{rows}}}, {v} = 3)"), if hidden { "" } else { "YS" }),
            (format!("Filter({{{rows}}}, {v} > 0)"), if hidden { "XR XS" } else { "YS XR XS" }),
            (format!("TopCount({{{rows}}}, 1, {v})"), if hidden { "XR" } else { "YS" }),
            (format!("Order({{{rows}}}, {v}, BDESC)"), if hidden { "XR XS YS" } else { "YS XR XS" }),
            (
                format!("Filter({{([P].[P].[X],[P].[Alt].[R])}}, Sum({{{rows}}}, {v}) = 3)"),
                if hidden { "XR" } else { "" },
            ),
            (
                format!("Filter({{([P].[P].[X],[P].[Alt].[R])}}, Max({{{rows}}}, {v}) = 2)"),
                if hidden { "XR" } else { "" },
            ),
        ] {
            for cell_by_cell in [false, true] {
                let q = format!("SELECT {{{set}}} ON 0 FROM [C]");
                assert_eq!(names(&db.query(&q, cell_by_cell, filter).axes[0]), want, "{q}");
                let alone = set.replace(v, "[C].([M].[M].[v])");
                assert_eq!(db.alone_as(&alone, cell_by_cell, filter), want, "{alone}");
            }
        }
        // The row of a hidden cell that holds a value stays; that of an
        // element which is hidden is none.
        let kept = grid(rows).replace("ON 0, ", "ON 0, NON EMPTY ");
        let want = if std::ptr::addr_eq(filter, &unseen) { "XR XS" } else { "YS XR XS" };
        assert_eq!(names(&db.query(&kept, false, filter).axes[1]), want);
    }
}

/// A cell of a cube with rules where members meet at several leaves is
/// worked out as a total, in a query of that cube, of another, and by
/// itself, whoever reads it.
#[test]
fn a_cubes_rules_apply_where_members_meet_whichever_cube_the_query_is_of() {
    let db = build();
    let cube = |name: &str| Op::CreateCube { name: name.into(), dimensions: vec!["P".into(), "K".into()] };
    let mut ops = vec![Op::CreateDimension { name: "K".into() }];
    ops.extend(["p", "q", "r"].map(|n| Op::AddElement {
        dimension: "K".into(),
        hierarchy: String::new(),
        name: n.into(),
        element_type: ElementType::Numeric,
    }));
    ops.extend([cube("R"), cube("E")]);
    ops.push(Op::SetRules { cube: "R".into(), rules: Some("['r'] = ['p'] \\ ['q'];".into()) });
    db.db.execute(ops).unwrap();
    for (e, p, q) in [("a", 1.0, 1.0), ("b", 5.0, 2.0), ("c", 9.0, 3.0), ("d", 6.0, 1.0)] {
        write(&db.db, "R", [e, "p"], p);
        write(&db.db, "R", [e, "q"], q);
    }
    // X and N: 6 to 3 (the leaves' ratios add up to 3.5). Y and N: 15 to 4
    // (to 9). T and S: 10 to 4 (to 4). X and S: a alone. a and R: nothing.
    let rows = "([P].[P].[X],[P].[Alt].[N]), ([P].[P].[Y],[P].[Alt].[N]), ([P].[P].[T],[P].[Alt].[S]), \
                ([P].[P].[X],[P].[Alt].[S]), ([P].[P].[a],[P].[Alt].[R])";
    // (Cells hidden elsewhere in the cube change no total.)
    let some = Rights(&db, &[("R", ["d", "p"]), ("C", ["a", "v"]), ("E", ["a", "r"])], &[]);
    for filter in [&AllowAll as &dyn MemberFilter, &some] {
        let ratio = "2 3.75 2.5 1 -";
        let own = format!("SELECT {{[K].[K].[r]}} ON 0, {{{rows}}} ON 1 FROM [R]");
        assert_eq!(cells(&db, &own, filter), ratio);
        for (from, at) in [("R", "[K].[K].[x]"), ("E", "[K].[K].[x]"), ("C", "[M].[M].[x]")] {
            let q =
                format!("WITH MEMBER {at} AS [R].([K].[K].[r]) SELECT {{{at}}} ON 0, {{{rows}}} ON 1 FROM [{from}]");
            assert_eq!(cells(&db, &q, filter), ratio, "{q}");
        }
        // At a calculated member of the query's, worked out in the cube read.
        let twice = "WITH MEMBER [K].[K].[x] AS [K].[K].[r] * 2 MEMBER [K].[K].[y] AS [R].([K].[K].[x])";
        let q = format!("{twice} SELECT {{[K].[K].[y]}} ON 0, {{{rows}}} ON 1 FROM [E]");
        assert_eq!(cells(&db, &q, filter), "4 7.5 5 2 -", "{q}");
        for (row, n) in [("([P].[P].[X],[P].[Oth].[O])", 2.0), ("([P].[Alt].[S],[P].[P].[T])", 2.5)] {
            for cell_by_cell in [false, true] {
                let set = format!("Filter({{{row}}}, [R].([K].[K].[r]) = {n})");
                assert_ne!(db.alone_as(&set, cell_by_cell, filter), "", "{set}");
            }
        }
    }
    // Hidden there: the leaf's cell, and the total of a member's.
    let hides = Rights(&db, &[("R", ["a", "r"]), ("R", ["Y", "r"])], &[]);
    let q = |x: &str| {
        format!("WITH MEMBER [K].[K].[x] AS [K].[K].[r] MEMBER [K].[K].[y] AS [R].([K].[K].[{x}]) SELECT {{[K].[K].[y]}} ON 0, {{{rows}}} ON 1 FROM [E]")
    };
    for x in ["r", "x"] {
        assert_eq!(cells(&db, &q(x), &hides), "2 - 2.5 - -", "{x}");
    }
}

/// A tuple that names its cube and a member of another hierarchy than the
/// row's reads where the two meet, whatever cube the query is of; one of
/// the same hierarchy takes the row's place.
#[test]
fn a_member_named_with_its_cube_meets_the_rows() {
    let db = build();
    db.db
        .execute(vec![
            Op::CreateDimension { name: "L".into() },
            Op::AddElement {
                dimension: "L".into(),
                hierarchy: String::new(),
                name: "l".into(),
                element_type: ElementType::Numeric,
            },
            Op::CreateCube { name: "Q".into(), dimensions: vec!["M".into(), "L".into()] },
            Op::CreateCube { name: "D".into(), dimensions: vec!["P".into(), "M".into()] },
        ])
        .unwrap();
    for (e, n) in [("a", 1.0), ("b", 2.0), ("c", 3.0), ("d", 4.0)] {
        write(&db.db, "D", [e, "v"], n * 10.0);
    }
    for (row, named, want) in [
        ("[P].[P].[X]", "[P].[Alt].[S]", 1.0),
        ("[P].[Alt].[S]", "[P].[P].[X]", 1.0),
        ("[P].[P].[X]", "[P].[Alt].[N]", 3.0),
        ("[P].[P].[b]", "[P].[Alt].[S]", 0.0),
        ("[P].[P].[X]", "[P].[P].[Y]", 7.0),
        ("[P].[P].[T]", "[P].[Alt].[S]", 4.0),
        ("[P].[Alt].[S]", "[P].[P].[T]", 4.0),
        ("[P].[P].[X],[P].[Alt].[S]", "[P].[Alt].[R]", 2.0),
        ("[P].[P].[X],[P].[Alt].[S]", "[P].[P].[Y]", 3.0),
        ("[P].[P].[X],[P].[Alt].[S]", "[P].[Oth].[O]", 1.0),
        // Two named, of which one meets the other.
        ("[P].[P].[Y]", "[P].[P].[X],[P].[Alt].[R]", 2.0),
        ("[P].[Alt].[S]", "[P].[P].[X],[P].[Oth].[O]", 1.0),
    ] {
        for (cube, want) in [("C", want), ("D", want * 10.0)] {
            let set = format!("Filter({{({row})}}, [{cube}].({named},[M].[M].[v]) = {want})");
            assert_ne!(db.alone(&set), "", "alone: {set}");
            for from in ["C", "D", "Q"] {
                for cell_by_cell in [false, true] {
                    let q = format!("SELECT {{{set}}} ON 0 FROM [{from}]");
                    assert_ne!(names(&db.query(&q, cell_by_cell, &AllowAll).axes[0]), "", "{q}");
                }
            }
        }
    }
    // Two named where the row has no member of the dimension.
    let q = "WITH MEMBER [M].[M].[x] AS [C].([P].[P].[X],[P].[Alt].[S],[M].[M].[v])
             MEMBER [M].[M].[y] AS [D].([P].[Alt].[R],[P].[P].[X],[M].[M].[v])
             SELECT {[M].[M].[x],[M].[M].[y]} ON 0 FROM ";
    for from in ["[C]", "[D]", "[Q]"] {
        assert_eq!(cells(&db, &format!("{q}{from}"), &AllowAll), "1 20", "{from}");
    }
    // An attribute is the named element's own, beside any row.
    let number = "[}ElementAttributes_P].([P].[Alt].[S],[}ElementAttributes_P].[}ElementAttributes_P].[Num]) = 3";
    for row in ["[P].[P].[X]", "[P].[P].[b]", "[P].[Alt].[R]", "[P].[P].[X],[P].[Alt].[R]"] {
        let set = format!("Filter({{({row})}}, {number})");
        assert_ne!(db.alone(&set), "", "{set}");
        for from in ["C", "Q", "}ElementAttributes_P"] {
            for cell_by_cell in [false, true] {
                let q = format!("SELECT {{{set}}} ON 0 FROM [{from}]");
                assert_ne!(names(&db.query(&q, cell_by_cell, &AllowAll).axes[0]), "", "{q}");
            }
        }
    }
    // (Of the attribute cube too: X and S meet at a, whose own is 10. The
    // default member named is read as itself, and of two named the last.)
    let at = "[}ElementAttributes_P].[}ElementAttributes_P]";
    for (named, want) in [
        ("[P].[Alt].[S]", "3 3 3"),
        ("[P].[P].[T]", "5 5 5"),
        ("[P].[P].[X],[P].[Alt].[S]", "3 3 3"),
        ("[P].[Alt].[S],[P].[P].[X]", "30 30 30"),
    ] {
        let q = format!(
            "WITH MEMBER {at}.[x] AS [}}ElementAttributes_P].({named},{at}.[Num]) \
             SELECT {{{at}.[x]}} ON 0, {{[P].[P].[X],[P].[P].[b],[P].[P].[T]}} ON 1 FROM [}}ElementAttributes_P]"
        );
        assert_eq!(cells(&db, &q, &AllowAll), want, "{q}");
    }
}

/// The default member a row names is the row's member of its hierarchy, in
/// queries as in sets by themselves, though a member of another hierarchy
/// beside it is all the cell is of.
#[test]
fn a_default_member_beside_another_is_read_where_its_hierarchy_is_named() {
    let db = build();
    let hier = |of: &str| format!("[P].[{of}].[Num]");
    for (row, p, alt, oth) in [
        ("[P].[P].[T],[P].[Alt].[a]", 5.0, 10.0, 10.0),
        ("[P].[Alt].[a],[P].[P].[T]", 5.0, 10.0, 5.0),
        ("[P].[P].[T],[P].[Alt].[S]", 5.0, 3.0, 3.0),
        ("[P].[P].[T],[P].[Alt].[S],[P].[Oth].[O]", 5.0, 3.0, 60.0),
        // Named or not, it is not what another row reads.
        ("[P].[Alt].[a]", 10.0, 10.0, 10.0),
        ("[P].[P].[X],[P].[Alt].[a]", 30.0, 10.0, 10.0),
        ("[P].[P].[T]", 5.0, 5.0, 5.0),
    ] {
        for (h, want) in [("P", p), ("Alt", alt), ("Oth", oth)] {
            let typed = format!("[P].[{h}].CurrentMember.Properties(\"Num\", TYPED)");
            for num in [hier(h), typed] {
                let set = format!("Filter({{({row})}}, {num} = {want})");
                assert_ne!(db.alone(&set), "", "alone: {set}");
                for cell_by_cell in [false, true] {
                    let q = format!("SELECT {{{set}}} ON 0 FROM [C]");
                    assert_ne!(names(&db.query(&q, cell_by_cell, &AllowAll).axes[0]), "", "{q}");
                }
                // A calculated member's formula, of the row and of the slicer.
                let q = format!("WITH MEMBER [M].[M].[x] AS {num} SELECT {{[M].[M].[x]}} ON 0");
                assert_eq!(
                    cells(&db, &format!("{q}, {{({row})}} ON 1 FROM [C]"), &AllowAll),
                    want.to_string(),
                    "{q} {row}"
                );
                assert_eq!(
                    cells(&db, &format!("{q} FROM [C] WHERE ({row})"), &AllowAll),
                    want.to_string(),
                    "{q} {row}"
                );
            }
        }
    }
    // Rows within rows: the inner row's X takes the place of T, T that of X.
    for (outer, inner, want) in [
        ("[P].[P].[T],[P].[Alt].[a]", "[P].[P].[X]", 30.0),
        ("[P].[P].[X],[P].[Alt].[a]", "[P].[P].[T]", 5.0),
        ("[P].[P].[T]", "[P].[Alt].[a]", 5.0),
    ] {
        let set = format!("Filter({{({outer})}}, Count(Filter({{{inner}}}, [P].[P].[Num] = {want})) = 1)");
        assert_ne!(db.alone(&set), "", "{set}");
        for cell_by_cell in [false, true] {
            let q = format!("SELECT {{{set}}} ON 0 FROM [C]");
            assert_ne!(names(&db.query(&q, cell_by_cell, &AllowAll).axes[0]), "", "{q}");
        }
    }
    // The cell is that of the other member, its own to write: its elements
    // are known.
    let r = db.query("SELECT {[P].[Alt].[a]} ON 0, {[M].[M].[v]} ON 1 FROM [C] WHERE ([P].[P].[T])", true, &AllowAll);
    let c = r.cells.get(0).unwrap();
    assert!(!c.calculated && c.coords.is_some() && c.value == CellValue::Number(1.0), "{c:?}");
}

/// A numeric attribute read through its cube where members meet at several
/// leaves is their sum, the same for everyone who is shown it: a user from
/// whom one of the leaves is hidden is shown none, and not the sum of the
/// others. (No total of the engine sums attributes, so that nothing else
/// shows a hidden element's in one, and no right on cells reaches the
/// attribute cube.)
#[test]
fn an_attribute_summed_where_members_meet_is_everybodys_sum_or_none() {
    let db = build();
    db.db
        .execute(vec![
            Op::CreateDimension { name: "L".into() },
            Op::AddElement {
                dimension: "L".into(),
                hierarchy: String::new(),
                name: "l".into(),
                element_type: ElementType::Numeric,
            },
            Op::CreateCube { name: "Q".into(), dimensions: vec!["M".into(), "L".into()] },
        ])
        .unwrap();
    // X and N meet at a (10) and b (9), Y and N at c (2.5) and d (none), X
    // and S at a alone.
    let rows = "([P].[P].[X],[P].[Alt].[N]), ([P].[P].[Y],[P].[Alt].[N]), ([P].[P].[X],[P].[Alt].[S])";
    let num = "[}ElementAttributes_P].[}ElementAttributes_P].[Num]";
    let no_a = Rights(&db, &[], &["a"]);
    let no_c = Rights(&db, &[], &["c"]);
    let no_ac = Rights(&db, &[], &["a", "c"]);
    // (As a public subset asks: every element is one, and the cells at a
    // hidden one are not to be read.)
    let cell_a = Rights(&db, &[("}ElementAttributes_P", ["a", "Num"])], &[]);
    for (filter, want) in [
        (&AllowAll as &dyn MemberFilter, "19 2.5 10"),
        (&no_a, "- 2.5 -"),
        (&no_c, "19 - 10"),
        (&no_ac, "- - -"),
        (&cell_a, "- 2.5 -"),
    ] {
        let q = format!(
            "WITH MEMBER [M].[M].[x] AS [}}ElementAttributes_P].({num}) \
             SELECT {{[M].[M].[x]}} ON 0, {{{rows}}} ON 1 FROM [C]"
        );
        assert_eq!(cells(&db, &q, filter), want, "{q}");
        // The attribute cube itself, and an aggregate and a sum there.
        let q = |x: &str| {
            format!(
                "WITH MEMBER [}}ElementAttributes_P].[}}ElementAttributes_P].[x] AS {x} \
                 SELECT {{[}}ElementAttributes_P].[}}ElementAttributes_P].[x]}} ON 0, {{{rows}}} ON 1 \
                 FROM [}}ElementAttributes_P]"
            )
        };
        for x in [format!("{num} + 0"), format!("Aggregate({{{num}}})"), format!("[}}ElementAttributes_P].({num})")] {
            let want = if x.ends_with("+ 0") { want.replace('-', "0") } else { want.to_string() };
            let got = cells(&db, &q(&x), filter);
            assert_eq!(got.replace('-', "0"), want.replace('-', "0"), "{x}");
        }
        let grid = format!("SELECT {{{num}}} ON 0, {{{rows}}} ON 1 FROM [}}ElementAttributes_P]");
        assert_eq!(cells(&db, &grid, filter).replace('#', "-"), want, "{grid}");
        // By itself, and in a dynamic subset's condition. (19 of a and b,
        // 9 of b alone.)
        let first = want.split(' ').next().unwrap().parse().unwrap_or(f64::NAN);
        for n in [19.0, 9.0, 10.0] {
            let set = format!("Filter({{([P].[P].[X],[P].[Oth].[O])}}, [}}ElementAttributes_P].({num}) = {n})");
            assert_eq!(!db.alone_as(&set, false, filter).is_empty(), n == first, "{set}");
            let q = format!("SELECT {{{set}}} ON 0 FROM [Q]");
            assert_eq!(!names(&db.query(&q, false, filter).axes[0]).is_empty(), n == first, "{q}");
        }
    }
}

/// A dimension neither the tuple nor the query has stands at its default
/// member, everybody's: where that is hidden from the user the cell is
/// empty, and not that of the first member the user may see, which a query
/// of the cube shows (and names).
#[test]
fn a_dimension_left_out_everywhere_stands_at_everybodys_default_member() {
    let db = build();
    db.db
        .execute(vec![
            Op::CreateDimension { name: "L".into() },
            Op::AddElement {
                dimension: "L".into(),
                hierarchy: String::new(),
                name: "l".into(),
                element_type: ElementType::Numeric,
            },
            Op::CreateCube { name: "Q".into(), dimensions: vec!["M".into(), "L".into()] },
        ])
        .unwrap();
    let (no_t, no_y) = (Rights(&db, &[], &["T"]), Rights(&db, &[], &["Y"]));
    let num = "[}ElementAttributes_P].([}ElementAttributes_P].[}ElementAttributes_P].[Num])";
    let everyone = &AllowAll as &dyn MemberFilter;
    for (default, filter, shown, amount, attribute) in [
        ("", everyone, "10", "10", "5"),
        ("", &no_t, "3", "-", "-"),
        ("", &no_y, "10", "10", "5"),
        // (The one the hierarchy's properties name.)
        ("Y", everyone, "7", "7", "1"),
        ("Y", &no_t, "7", "7", "1"),
        ("Y", &no_y, "10", "-", "-"),
    ] {
        db.db
            .execute(vec![Op::SetHierarchyProperties {
                dimension: "P".into(),
                hierarchy: "P".into(),
                level_names: Vec::new(),
                default_member: default.into(),
            }])
            .unwrap();
        assert_eq!(cells(&db, "SELECT {[M].[M].[v]} ON 0 FROM [C]", filter), shown);
        let q = format!(
            "WITH MEMBER [M].[M].[x] AS [C].([M].[M].[v]) MEMBER [M].[M].[y] AS {num} \
             SELECT {{[M].[M].[x],[M].[M].[y]}} ON 0 FROM [Q]"
        );
        assert_eq!(cells(&db, &q, filter), format!("{amount} {attribute}"));
        for cell_by_cell in [false, true] {
            for (n, x) in [(10, 5), (3, 30), (7, 1)] {
                for read in ["[C].([M].[M].[v])", "[C].([P].[P].DefaultMember,[M].[M].[v])"] {
                    let set = format!("Filter({{[L].[L].[l]}}, {read} = {n} OR {num} = {x})");
                    let kept = !db.alone_as(&set, cell_by_cell, filter).is_empty();
                    assert_eq!(kept, amount == n.to_string(), "{set} {default}");
                }
            }
            // Asked for by its name, in a value: the same. As an axis of a
            // query, the first the user may see, as the query itself has.
            let q = "WITH MEMBER [M].[M].[x] AS [M].[M].[v] / ([P].[P].DefaultMember, [M].[M].[v]) \
                     SELECT {[M].[M].[x]} ON 0, {[P].[P].[a]} ON 1 FROM [C]";
            let share = amount.parse::<f64>().map_or("-".into(), |n| (1.0 / n).to_string());
            assert_eq!(cells(&db, q, filter), share);
            let q = "SELECT {[P].[P].DefaultMember} ON 0, {[M].[M].[v]} ON 1 FROM [C]";
            assert_eq!(cells(&db, q, filter), shown);
        }
    }
}
