//! Values of a query by their type: a text is no number, whatever is
//! written in it, wherever values are added up, ranked or compared, and an
//! attribute's value has the type of its attribute in whichever form it is
//! read. (The answers were asked of the reference server with the same
//! model, or worked out by hand where a test says so.)

use saltydb_core::config::SyncMode;
use saltydb_core::dimension::AttributeKind;
use saltydb_core::mdx::{AllowAll, MdxOptions};
use saltydb_core::{CellValue, CellWrite, Database, DatabaseConfig, ElementSpec, ElementType, Op};
use std::sync::Arc;

struct Db {
    db: Arc<Database>,
    _dir: tempfile::TempDir,
}

fn add(dim: &str, name: &str, t: ElementType) -> Op {
    Op::AddElement { dimension: dim.into(), hierarchy: String::new(), name: name.into(), element_type: t }
}

fn write(db: &Database, cube: &str, at: [&str; 2], v: impl Into<CellValue>) {
    let model = db.model();
    let coords = model.resolve(model.cube(cube).unwrap(), &[at[0].into(), at[1].into()]).unwrap();
    db.execute(vec![Op::WriteCells { cube: cube.into(), cells: vec![CellWrite { coords, value: v.into() }] }]).unwrap();
}

const ATTRIBUTES: &str = "}ElementAttributes_P";
/// The members of P, depth first.
const MEMBERS: [&str; 13] = ["T", "X", "a", "b", "c", "d", "e", "Y", "f", "g", "h", "k", "l"];
/// The attribute Num (d has none).
const NUM: [(&str, f64); 12] = [
    ("T", 5.0),
    ("X", 30.0),
    ("Y", -5.0),
    ("a", 10.0),
    ("b", 9.0),
    ("c", 2.5),
    ("e", -1.0),
    ("f", 0.0),
    ("g", 100.0),
    ("h", 10.0),
    ("k", 1234567.891),
    ("l", 0.25),
];
/// The attribute Str (d has none).
const STR: [(&str, &str); 12] = [
    ("T", "5"),
    ("X", "30"),
    ("Y", "-5"),
    ("a", "10"),
    ("b", "9"),
    ("c", "2.5"),
    ("e", "-1"),
    ("f", "0"),
    ("g", "abc"),
    ("h", "10.0"),
    ("k", "1e1"),
    ("l", "010"),
];
const ALI: [(&str, &str); 5] = [("T", "All"), ("a", "Alpha"), ("b", "Beta"), ("c", "99"), ("e", "10")];

/// P (a to e under X, f to l under Y, both under T) with the attributes
/// Num, Few (Num of a, b, c, e and g alone), Str and Ali; M (v, the text
/// t); the cube C: v is 1, 2, 3 ... of the leaves, t their Str.
fn build() -> Db {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("Typed", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops = vec![Op::CreateDimension { name: "P".into() }, Op::CreateDimension { name: "M".into() }];
    for m in MEMBERS {
        let above = ["T", "X", "Y"].contains(&m);
        ops.push(add("P", m, if above { ElementType::Consolidated } else { ElementType::Numeric }));
    }
    for m in &MEMBERS[1..] {
        let parent = match *m {
            "X" | "Y" => "T",
            m if m < "f" => "X",
            _ => "Y",
        };
        ops.push(Op::AddEdge {
            dimension: "P".into(),
            hierarchy: String::new(),
            parent: parent.into(),
            child: (*m).into(),
            weight: 1.0,
        });
    }
    ops.push(add("M", "v", ElementType::Numeric));
    ops.push(add("M", "t", ElementType::String));
    ops.push(Op::CreateCube { name: "C".into(), dimensions: vec!["P".into(), "M".into()] });
    for (name, kind) in [
        ("Num", AttributeKind::Numeric),
        ("Few", AttributeKind::Numeric),
        ("Str", AttributeKind::String),
        ("Ali", AttributeKind::Alias),
    ] {
        ops.push(Op::AddAttribute { dimension: "P".into(), name: name.into(), kind });
    }
    db.execute(ops).unwrap();
    for (e, n) in NUM {
        write(&db, ATTRIBUTES, [e, "Num"], n);
        if ["a", "b", "c", "e", "g"].contains(&e) {
            write(&db, ATTRIBUTES, [e, "Few"], n);
        }
    }
    for (e, s) in STR {
        write(&db, ATTRIBUTES, [e, "Str"], s);
    }
    for (e, s) in ALI {
        write(&db, ATTRIBUTES, [e, "Ali"], s);
    }
    let leaves = MEMBERS.iter().filter(|m| !["T", "X", "Y"].contains(m));
    for (i, e) in leaves.enumerate() {
        write(&db, "C", [e, "v"], (i + 1) as f64);
        if let Some((_, s)) = STR.iter().find(|(m, _)| m == e) {
            write(&db, "C", [e, "t"], *s);
        }
    }
    Db { db, _dir: dir }
}

impl Db {
    fn run(&self, q: &str, cell_by_cell: bool) -> Result<saltydb_core::mdx::CellsetResult, saltydb_core::Error> {
        let query = saltydb_core::mdx::parse_query(q)?;
        let opts = MdxOptions { cell_by_cell, ..Default::default() };
        saltydb_core::mdx::execute(&self.db.model(), &query, opts, &AllowAll)
    }

    /// The cells of a query: by the paths that read in blocks and one by
    /// one, which must agree.
    fn cells(&self, q: &str) -> Vec<String> {
        let of = |cell_by_cell| -> Vec<String> {
            let r = self.run(q, cell_by_cell).unwrap_or_else(|e| panic!("{q}: {e}"));
            r.cells
                .iter()
                .map(|c| match &c.value {
                    _ if c.is_null => "null".to_string(),
                    CellValue::Number(n) => format!("{n}"),
                    CellValue::String(s) => format!("'{s}'"),
                })
                .collect()
        };
        let cells = of(false);
        assert_eq!(cells, of(true), "{q}");
        cells
    }

    /// The value of an expression.
    fn value(&self, e: &str) -> String {
        self.cells(&format!("WITH MEMBER [M].[M].[x] AS {e} SELECT {{[M].[M].[x]}} ON 0 FROM [C]")).concat()
    }

    /// The names of a set's members, one after another.
    fn set(&self, set: &str) -> String {
        let r = self.run(&format!("SELECT {{{set}}} ON 0 FROM [C]"), false).unwrap_or_else(|e| panic!("{set}: {e}"));
        r.axes[0].tuples.iter().map(|t| t.iter().next().unwrap().name.to_string()).collect()
    }
}

/// a to h: what the reference server was asked about.
const EIGHT: &str = "{[P].[P].[a],[P].[P].[b],[P].[P].[c],[P].[P].[d],[P].[P].[e],[P].[P].[f],[P].[P].[g],[P].[P].[h]}";
const FEW: &str = "[P].[P].[Few]";
const TEXT: &str = "[P].[P].[Str]";
/// Numbers of a (10), b (9) and g (100), text of the others.
const MIXED: &str = "IIF([P].[P].[Few] > 5, [P].[P].[Few], [P].[P].[Str])";
const UNTYPED: &str = "[P].[P].CurrentMember.Properties(\"Few\")";
const CELL: &str = "([M].[M].[t])";

#[test]
fn a_text_is_no_number_in_a_total() {
    let db = build();
    for (function, few, mixed) in [
        ("Sum", 120.5, 119.0),
        ("Aggregate", 120.5, 119.0),
        ("Avg", 15.0625, 119.0 / 3.0),
        ("Min", -1.0, 9.0),
        ("Max", 100.0, 100.0),
        // (The reference server counts a text in a median, and there alone,
        // as a 0: the median of the three numbers, worked out by hand.)
        ("Median", 1.25, 10.0),
        ("StDev", 34.58575005898899, 52.2525916422653),
        ("StdDev", 34.58575005898899, 52.2525916422653),
        ("StDevP", 32.35200679633336, 42.66406242052229),
        ("Var", 1196.174107142857, 2730.3333333333335),
        ("Variance", 1196.174107142857, 2730.3333333333335),
        ("VarP", 1046.65234375, 1820.2222222222224),
    ] {
        let close = |of: &str, want: f64| {
            let got: f64 = db.value(of).parse().unwrap_or_else(|_| panic!("{of}: {}", db.value(of)));
            assert!((got - want).abs() < 1e-9 * want.abs(), "{of}: {got}, not {want}");
        };
        close(&format!("{function}({EIGHT}, {FEW})"), few);
        close(&format!("{function}({EIGHT}, {MIXED})"), mixed);
        for text in [TEXT, UNTYPED, CELL, "\"7\""] {
            assert_eq!(db.value(&format!("{function}({EIGHT}, {text})")), "null", "{function} {text}");
            // (Nothing: 100 with 100 added.)
            assert_eq!(db.value(&format!("{function}({EIGHT}, {text}) + 100")), "100", "{function} {text}");
        }
        // (`Aggregate` of a set alone is the cell at its total: a text cell.)
        let want = if function == "Aggregate" { "''" } else { "null" };
        assert_eq!(db.value(&format!("{function}(CrossJoin({EIGHT}, {{[M].[M].[t]}}))")), want, "{function}");
    }
    // A set of the query's, its total kept from cell to cell.
    assert_eq!(
        db.cells(&format!(
            "WITH SET [S] AS {EIGHT} MEMBER [M].[M].[x] AS Sum([S], {TEXT}) MEMBER [M].[M].[y] AS Sum([S], {MIXED})
                 MEMBER [M].[M].[z] AS Median([S], {MIXED})
             SELECT {{[M].[M].[x], [M].[M].[y], [M].[M].[z]}} ON 0, {{[P].[P].[k], [P].[P].[l]}} ON 1 FROM [C]"
        )),
        ["null", "119", "10", "null", "119", "10"]
    );
    // Pairs of which one is a text are left out, as those with an empty one.
    let pairs = |x: &str, y: &str| db.value(&format!("Covariance({EIGHT}, {x}, {y})"));
    assert_eq!(pairs(TEXT, "([M].[M].[v])"), "null");
    assert_eq!(pairs("([M].[M].[v])", TEXT), "null");
    // (v is 1, 2 and 7 where the value is 10, 9 and 100.)
    let (x, y) = ([1.0, 2.0, 7.0], [10.0, 9.0, 100.0]);
    let mean = |v: [f64; 3]| v.iter().sum::<f64>() / 3.0;
    let want = (0..3).map(|i| (x[i] - mean(x)) * (y[i] - mean(y))).sum::<f64>() / 3.0;
    let got: f64 = pairs(MIXED, "([M].[M].[v])").parse().unwrap();
    assert!((got - want).abs() < 1e-9, "{got}, not {want}");
}

/// A minus sign before a text gives nothing, and the functions of one
/// number (which the reference server's queries have not) none either: in
/// a grid worked out in blocks as cell by cell.
#[test]
fn a_text_has_no_negative_and_no_absolute_value() {
    let db = build();
    for e in ["-\"10\"", "-(\"10\")", "-[P].[P].[Str]", "-([P].[P].[a], [M].[M].[t])"] {
        assert_eq!(db.value(e), "null", "{e}");
        assert_eq!(db.value(&format!("({e}) + 100")), "100", "{e}");
    }
    assert_eq!(db.value("-[P].[P].[Num]"), "-5");
    let leaves = "Descendants([P].[P].[T], 2)";
    for f in ["-([M].[M].[t])", "Abs(([M].[M].[t]))", "Int(([M].[M].[t]))", "Fix(([M].[M].[t]))", "Sgn(([M].[M].[t]))"]
        .into_iter()
        .chain(["Sqr(([M].[M].[t]))", "Round(([M].[M].[t]), 0)"])
    {
        let of = |f: &str| {
            db.cells(&format!(
                "WITH MEMBER [M].[M].[x] AS {f} SELECT {{[M].[M].[v], [M].[M].[x]}} ON 0, {leaves} ON 1 FROM [C]"
            ))
        };
        let shown: Vec<String> = of(f).into_iter().skip(1).step_by(2).collect();
        assert_eq!(shown, ["null"; 10], "{f}");
        let shown = of(&f.replace("[t]", "[v]"));
        assert!(shown.iter().all(|c| c != "null"), "{f}: {shown:?}");
    }
    // (Asked for in words, a text is read as a number.)
    assert_eq!(db.value("Val(\"10\") + CDbl(\"5\")"), "15");
}

#[test]
fn texts_are_ranked_as_texts() {
    let db = build();
    // Per value: TopCount and BottomCount of all, and what the sums and
    // percentages (0, 5, 20, 1000; 0, 50, 100) take.
    let cases = [
        (
            FEW,
            "gabcdfhe",
            "edfhcbag",
            ["", "g", "g", "gabcdfhe"],
            [None, Some("edfhcb"), Some("edfhcba"), Some("edfhcbag")],
            ["", "g", "gabc"],
            [None, Some("edfhcbag"), Some("edfhcbag")],
        ),
        (
            TEXT,
            "gbchafed",
            "defahcbg",
            ["", "gbchafed", "gbchafed", "gbchafed"],
            [Some(""), Some("defahcbg"), Some("defahcbg"), Some("defahcbg")],
            ["", "", ""],
            [Some(""), Some(""), Some("")],
        ),
        (
            CELL,
            "gbchafed",
            "defahcbg",
            ["", "gbchafed", "gbchafed", "gbchafed"],
            [Some(""), Some("defahcbg"), Some("defahcbg"), Some("defahcbg")],
            ["", "", ""],
            [Some(""), Some(""), Some("")],
        ),
        (
            UNTYPED,
            "bcgaedfh",
            "dfheagcb",
            ["", "bcgaedfh", "bcgaedfh", "bcgaedfh"],
            [Some(""), Some("dfheagcb"), Some("dfheagcb"), Some("dfheagcb")],
            ["", "", ""],
            [Some(""), Some(""), Some("")],
        ),
        // (Texts before numbers.)
        (
            MIXED,
            "gabchfed",
            "defhcbag",
            ["", "g", "g", "gabchfed"],
            [Some(""), Some("defhcb"), Some("defhcbag"), Some("defhcbag")],
            ["", "g", "gab"],
            [Some(""), Some("defhcbag"), Some("defhcbag")],
        ),
    ];
    for (e, top, bottom, top_sum, bottom_sum, top_percent, bottom_percent) in cases {
        // (Written out, and as a set of the query's, whose order is kept.)
        let ask = |f: &str| {
            let direct = db.set(&f.replace("SET", EIGHT));
            let q = format!("WITH SET [S] AS {EIGHT} SELECT {{{}}} ON 0 FROM [C]", f.replace("SET", "[S]"));
            let r = db.run(&q, false).unwrap();
            let named: String = r.axes[0].tuples.iter().map(|t| t.iter().next().unwrap().name.to_string()).collect();
            assert_eq!(direct, named, "{f}");
            direct
        };
        for n in [0, 1, 3, 8, 9] {
            assert_eq!(ask(&format!("TopCount(SET, {n}, {e})")), top[..n.min(8)], "top {n} by {e}");
            assert_eq!(ask(&format!("BottomCount(SET, {n}, {e})")), bottom[..n.min(8)], "bottom {n} by {e}");
        }
        assert_eq!(ask(&format!("Order(SET, {e}, BDESC)")), top, "by {e}");
        assert_eq!(ask(&format!("Order(SET, {e}, BASC)")), bottom, "by {e}");
        for (i, goal) in [0, 5, 20, 1000].into_iter().enumerate() {
            assert_eq!(ask(&format!("TopSum(SET, {goal}, {e})")), top_sum[i], "top sum {goal} by {e}");
            if let Some(want) = bottom_sum[i] {
                assert_eq!(ask(&format!("BottomSum(SET, {goal}, {e})")), want, "bottom sum {goal} by {e}");
            }
        }
        for (i, goal) in [0, 50, 100].into_iter().enumerate() {
            assert_eq!(ask(&format!("TopPercent(SET, {goal}, {e})")), top_percent[i], "top {goal}% by {e}");
            if let Some(want) = bottom_percent[i] {
                assert_eq!(ask(&format!("BottomPercent(SET, {goal}, {e})")), want, "bottom {goal}% by {e}");
            }
        }
        // Rank: from a table kept for a set of the query's, and without one.
        let ranks = |set: &str| -> Vec<String> {
            db.cells(&format!(
                "WITH SET [S] AS {EIGHT} MEMBER [M].[M].[x] AS Rank([P].[P].CurrentMember, {set}, {e})
                 SELECT {{[M].[M].[x]}} ON 0, [S] ON 1 FROM [C]"
            ))
        };
        let of = |ranks: Vec<String>, m: char| ranks["abcdefgh".find(m).unwrap()].clone();
        assert_eq!(ranks("[S]"), ranks("Filter([S], [P].[P].CurrentMember.Name <> \"\")"), "{e}");
        assert_eq!(ranks("[S]"), ranks(EIGHT), "{e}");
        let want = match e {
            FEW => ["2", "5", "1"],
            TEXT | CELL => ["5", "8", "1"],
            MIXED => ["2", "8", "1"],
            _ => ["4", "6", "3"],
        };
        assert_eq!(['a', 'd', 'g'].map(|m| of(ranks("[S]"), m)), want, "{e}");
    }
    // Nothing among texts is as no text, before them all, in `Order` as in
    // the others. (The reference server puts it after them.)
    let some = format!("IIF({FEW} > 5, {TEXT}, NULL)");
    assert_eq!(db.set(&format!("Order({EIGHT}, {some}, BASC)")), "cdefhabg");
    assert_eq!(db.set(&format!("BottomCount({EIGHT}, 8, {some})")), "cdefhabg");
    assert_eq!(db.set(&format!("TopCount({EIGHT}, 3, {some})")), "gba");
    // The children a member is drilled down to (by hand: "", -1, 10, 2.5
    // and 9 in the order of texts).
    let x = "{[P].[P].[X]}";
    for (e, top, bottom) in [("[P].[P].[Num]", "Xabc", "Xedc"), (TEXT, "Xbca", "Xdea"), (CELL, "Xbca", "Xdea")] {
        assert_eq!(db.set(&format!("DrilldownMemberTop({x}, {x}, 3, {e})")), top, "{e}");
        assert_eq!(db.set(&format!("DrilldownMemberBottom({x}, {x}, 3, {e})")), bottom, "{e}");
        assert_eq!(db.set(&format!("DrilldownLevelTop({x}, 3, , {e})")), top, "{e}");
        assert_eq!(db.set(&format!("DrilldownLevelBottom({x}, 3, , {e})")), bottom, "{e}");
    }
}

/// `CASE x WHEN y` takes the branch where `x = y`: a number and a text are
/// never equal, whichever comes first.
#[test]
fn a_case_compares_by_type() {
    let db = build();
    let which = |x: &str, ys: [&str; 2]| {
        db.cells(&format!(
            "WITH MEMBER [M].[M].[x] AS CASE {x} WHEN {} THEN \"first\" WHEN {} THEN \"second\" ELSE \"none\" END
             SELECT {{[M].[M].[x]}} ON 0, {EIGHT} ON 1 FROM [C]",
            ys[0], ys[1]
        ))
        .iter()
        .map(|c| c[1..2].to_string())
        .collect::<String>()
    };
    let num = "[P].[P].[Num]";
    let typed = "[P].[P].CurrentMember.Properties(\"Num\", TYPED)";
    // (a and h are 10, a's text is "10".)
    for (x, want) in [
        (num, "fnnnnnnf"),
        (typed, "fnnnnnnf"),
        (TEXT, "snnnnnnn"),
        (CELL, "snnnnnnn"),
        ("[P].[P].CurrentMember.Properties(\"Num\")", "nnnnnnnn"),
        ("10", "ffffffff"),
        ("\"10\"", "ssssssss"),
    ] {
        assert_eq!(which(x, ["10", "\"10\""]), want, "{x}");
    }
    // The other way round, the attribute after WHEN.
    assert_eq!(which("10", [TEXT, num]), "snnnnnns");
    assert_eq!(which("\"10\"", [num, TEXT]), "snnnnnnn");
    // Nothing written is 0 to a number and no text to a text, as with `=`.
    assert_eq!(which(num, ["\"\"", "0"]), "nnnsnsnn");
    assert_eq!(which(TEXT, ["0", "\"\""]), "nnnsnnnn");
    for (x, y) in [("10", "\"10\""), ("\"0\"", "0"), ("0", "\"\""), ("\"a\"", "\"a\""), ("2 + 3", "5"), ("NULL", "0")] {
        let equal = db.value(&format!("IIF({x} = {y}, \"y\", \"n\")"));
        assert_eq!(db.value(&format!("CASE {x} WHEN {y} THEN \"y\" ELSE \"n\" END")), equal, "{x}, {y}");
        assert_eq!(db.value(&format!("CASE {y} WHEN {x} THEN \"y\" ELSE \"n\" END")), equal, "{y}, {x}");
    }
}

/// A built-in property is read under its name whatever attributes the
/// dimension has; the key, the caption and the names the reference server
/// has none by are the attribute's where there is one.
#[test]
fn a_built_in_property_wins_over_an_attribute_of_its_name() {
    let db = build();
    let at = |e: &str, m: &str| -> String {
        db.cells(&format!("WITH MEMBER [M].[M].[x] AS {e} SELECT {{[M].[M].[x]}} ON 0 FROM [C] WHERE ([P].[P].[{m}])"))
            .concat()
    };
    let attribute = |name: &str, kind: AttributeKind| {
        db.db.execute(vec![Op::AddAttribute { dimension: "P".into(), name: name.into(), kind }]).unwrap();
    };
    let built_in = [
        ("MEMBER_NAME", "'a'"),
        ("MEMBER_UNIQUE_NAME", "'[P].[a]'"),
        ("LEVEL_NUMBER", "'2'"),
        ("CHILDREN_CARDINALITY", "'0'"),
        ("PARENT_UNIQUE_NAME", "'[P].[X]'"),
        ("PARENT_LEVEL", "'1'"),
        ("PARENT_COUNT", "'1'"),
        ("MEMBER_WEIGHT", "'1.000000'"),
        ("MEMBER_TYPE", "'1'"),
        ("MEMBER_ORDINAL", "'3'"),
        ("ELEMENT_INDEX", "'3'"),
        ("DIMENSION_UNIQUE_NAME", "'[P]'"),
        ("HIERARCHY_UNIQUE_NAME", "'[P]'"),
        ("LEVEL_UNIQUE_NAME", "'[P].[level002]'"),
        ("ELEMENT_TYPE", "'1'"),
        ("ELEMENT_LEVEL", "'0'"),
    ];
    for (i, (name, want)) in built_in.into_iter().enumerate() {
        // Without such an attribute the implicit form names no member.
        for e in &forms(name)[2..] {
            let q = format!("WITH MEMBER [M].[M].[x] AS {e} SELECT {{[M].[M].[x]}} ON 0 FROM [C]");
            assert!(db.run(&q, false).is_err(), "{e}");
        }
        for e in &forms(name)[..2] {
            assert_eq!(at(e, "a"), want, "{e}, no attribute");
        }
        // (A text attribute and a number: neither is read.)
        let number = i % 2 == 1;
        attribute(name, if number { AttributeKind::Numeric } else { AttributeKind::String });
        let value = if number { CellValue::from(77.0) } else { CellValue::from("own") };
        write(&db.db, ATTRIBUTES, ["a", name], value);
        for e in forms(name).into_iter().chain(forms(&name.to_lowercase())) {
            assert_eq!(at(&e, "a"), want, "{e}, beside the attribute");
        }
    }
    assert_eq!(db.set(&format!("Filter({EIGHT}, [P].[P].[MEMBER_NAME] = \"a\")")), "a");
    assert_eq!(db.set(&format!("Order({EIGHT}, [P].[P].[MEMBER_NAME], BDESC)")), "hgfedcba");
    // The attribute's: its value, and nothing where it has none.
    for (name, without) in
        [("NAME", "'a'"), ("KEY", "''"), ("UNIQUE_NAME", "'[P].[a]'"), ("MEMBER_KEY", "''"), ("MEMBER_CAPTION", "'a'")]
    {
        for e in &forms(name)[..2] {
            assert_eq!(at(e, "a"), without, "{e}, no attribute");
        }
        let written = if name == "NAME" { "Name" } else { name };
        attribute(written, AttributeKind::String);
        write(&db.db, ATTRIBUTES, ["a", written], "own");
        for e in forms(name) {
            assert_eq!((at(&e, "a"), at(&e, "b")), ("'own'".into(), "''".into()), "{e}");
        }
    }
    // (`.Name` is the member's name still.)
    assert_eq!(at("[P].[P].CurrentMember.Name", "a"), "'a'");
    // A caption attribute comes before one called MEMBER_CAPTION.
    attribute("Caption", AttributeKind::Alias);
    write(&db.db, ATTRIBUTES, ["a", "Caption"], "shown");
    for e in forms("MEMBER_CAPTION") {
        assert_eq!(at(&e, "a"), "'shown'", "{e}");
    }
}

/// The second argument of `Properties` is the word `TYPED`, in any case,
/// and nothing else: a syntax error.
#[test]
fn properties_takes_no_second_argument_but_typed() {
    let db = build();
    for word in ["TYPED", "typed", "Typed"] {
        for args in [format!("\"Few\", {word}"), format!("\"Few\",{word}"), format!("'Few' , {word} ")] {
            assert_eq!(db.value(&format!("[P].[P].[a].Properties({args}) + 1")), "11", "{args}");
        }
    }
    for args in ["\"Few\"", "\"F\" + \"ew\""] {
        assert_eq!(db.value(&format!("[P].[P].[a].PROPERTIES({args})")), "'10.000000'", "{args}");
    }
    for args in [
        "",
        "\"Few\",",
        "\"Few\", \"TYPED\"",
        "\"Few\", 'TYPED'",
        "\"Few\", [TYPED]",
        "\"Few\", (TYPED)",
        "\"Few\", TYPED.[x]",
        "\"Few\", TEXT",
        "\"Few\", 1",
        "\"Few\", NULL",
        "\"Few\", [P].[P]",
        "\"Few\", TYPED, TYPED",
    ] {
        let e = format!("[P].[P].[a].Properties({args})");
        assert!(saltydb_core::mdx::parser::parse_expression(&e).is_err(), "{e}");
        let q = format!("WITH MEMBER [M].[M].[x] AS {e} SELECT {{[M].[M].[x]}} ON 0 FROM [C]");
        assert!(saltydb_core::mdx::parse_query(&q).is_err(), "{q}");
    }
}

/// A value of an attribute, as the test works it out.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Is {
    Number(f64),
    Text(&'static str),
}

/// How two values compare: by their type, and not at all where one is a
/// number and the other a text.
fn by_type(a: Is, b: Is) -> Option<std::cmp::Ordering> {
    match (a, b) {
        (Is::Number(a), Is::Number(b)) => a.partial_cmp(&b),
        (Is::Text(a), Is::Text(b)) => Some(a.cmp(b)),
        _ => None,
    }
}

/// The forms an attribute is read in: the untyped one, and the three that
/// give its value.
fn forms(attribute: &str) -> [String; 4] {
    [
        format!("[P].[P].CurrentMember.Properties(\"{attribute}\")"),
        format!("[P].[P].CurrentMember.Properties(\"{attribute}\", TYPED)"),
        format!("[P].[P].[{attribute}]"),
        format!("[P].[{attribute}]"),
    ]
}

/// An attribute of a member in a form: a number of a numeric attribute (0
/// where it has none), a text of the others and of every one untyped.
fn value_of(attribute: &str, untyped: bool, m: &str) -> Is {
    let text = |of: &[(&str, &'static str)]| of.iter().find(|(e, _)| *e == m).map_or("", |(_, s)| *s);
    let number = NUM.iter().find(|(e, _)| *e == m).map_or(0.0, |(_, n)| *n);
    match (attribute, untyped) {
        ("Str", _) => Is::Text(text(&STR)),
        ("Ali", _) => Is::Text(text(&ALI)),
        // (Six decimals; nothing for nothing.)
        (_, true) if number == 0.0 => Is::Text(""),
        (_, true) => Is::Text(Box::leak(format!("{number:.6}").into_boxed_str())),
        _ => Is::Number(number),
    }
}

/// Every comparison of a numeric, a text and an alias attribute with
/// numbers and texts, either way round, in the four forms: what each keeps
/// is worked out here by type. (The 1,296 comparisons were asked of the
/// reference server and are these, but for 32 with a capital letter, which
/// it does not tell from a small one.)
#[test]
fn attributes_compare_by_type_in_every_form() {
    let db = build();
    use std::cmp::Ordering::*;
    type Holds = fn(std::cmp::Ordering) -> bool;
    let operators: [(&str, Holds); 6] = [
        ("=", |o| o == Equal),
        ("<>", |o| o != Equal),
        ("<", |o| o == Less),
        ("<=", |o| o != Greater),
        (">", |o| o == Greater),
        (">=", |o| o != Less),
    ];
    let with = [
        Is::Number(10.0),
        Is::Number(0.0),
        Is::Number(-1.0),
        Is::Number(2.5),
        Is::Text("10"),
        Is::Text("9"),
        Is::Text(""),
        Is::Text("abc"),
        Is::Text("10.000000"),
    ];
    let mut kept = 0;
    for attribute in ["Num", "Str", "Ali"] {
        for (i, form) in forms(attribute).iter().enumerate() {
            for (operator, holds) in operators {
                for x in with {
                    let written = match x {
                        Is::Number(n) => format!("{n}"),
                        Is::Text(s) => format!("\"{s}\""),
                    };
                    let want = |turned: bool| -> String {
                        let passes = |m: &&str| {
                            let v = value_of(attribute, i == 0, m);
                            let order = if turned { by_type(x, v) } else { by_type(v, x) };
                            order.is_some_and(holds)
                        };
                        MEMBERS.iter().copied().filter(passes).collect()
                    };
                    for (condition, want) in [
                        (format!("{form} {operator} {written}"), want(false)),
                        (format!("{written} {operator} {form}"), want(true)),
                    ] {
                        assert_eq!(db.set(&format!("Filter([P].[P].Members, {condition})")), want, "{condition}");
                        kept += want.len();
                    }
                }
            }
        }
    }
    assert!(kept > 1_000, "{kept}");
    // Some of them as the reference server gave them.
    for (condition, want) in [
        ("[P].[P].[Num] = 10", "ah"),
        ("[P].[P].[Num] = \"10\"", ""),
        ("[P].[P].[Num] <> \"10\"", ""),
        ("[P].[P].CurrentMember.Properties(\"Num\", TYPED) <= 0", "deYf"),
        ("[P].[P].CurrentMember.Properties(\"Num\") = 10", ""),
        ("[P].[P].CurrentMember.Properties(\"Num\") = \"10.000000\"", "ah"),
        ("[P].[P].[Str] = \"10\"", "a"),
        ("[P].[P].[Str] > \"5\"", "bg"),
        ("[P].[P].[Str] <> 10", ""),
        ("[P].[P].[Ali] = \"\"", "XdYfghkl"),
    ] {
        assert_eq!(db.set(&format!("Filter([P].[P].Members, {condition})")), want, "{condition}");
    }
}

/// `Order` by an attribute is one order in every form that gives its value
/// ([Dim].[Attr], [Dim].[Hier].[Attr], .Properties(name, TYPED)): numbers
/// by number, negative ones, decimals and ones never written (0) with
/// them, texts of digits as texts; with every flag and with none, over
/// consolidations and leaves together and over leaves alone. (The
/// lists are the reference server's, worked out by hand as well.)
#[test]
fn an_attribute_orders_the_same_in_every_form() {
    let db = build();
    let all = "[P].[P].Members";
    let leaves = "Descendants([P].[P].[T], 2)";
    // Per attribute and flag: over all, over the leaves; then the untyped
    // form of the numeric one, which is of texts.
    let cases: [(&str, &str, &str, &str); 15] = [
        ("Num", "", "TYflhgkXedcba", "flhgkedcba"),
        ("Num", ", ASC", "TYflhgkXedcba", "flhgkedcba"),
        ("Num", ", DESC", "TXabcdeYkghlf", "abcdekghlf"),
        ("Num", ", BASC", "YedflcTbahXgk", "edflcbahgk"),
        ("Num", ", BDESC", "kgXahbTcldfeY", "kgahbcldfe"),
        ("Str", "", "TYflhkgXdeacb", "flhkgdeacb"),
        ("Str", ", ASC", "TYflhkgXdeacb", "flhkgdeacb"),
        ("Str", ", DESC", "TXbcaedYgkhlf", "bcaedgkhlf"),
        ("Str", ", BASC", "deYflahkcXTbg", "deflahkcbg"),
        ("Str", ", BDESC", "gbTXckhalfYed", "gbckhalfed"),
        ("untyped", "", "TYflhgkXdeacb", "flhgkdeacb"),
        ("untyped", ", ASC", "TYflhgkXdeacb", "flhgkdeacb"),
        ("untyped", ", DESC", "TXbcaedYkghlf", "bcaedkghlf"),
        ("untyped", ", BASC", "dfeYlahgkcXTb", "dfelahgkcb"),
        ("untyped", ", BDESC", "bTXckgahlYedf", "bckgahledf"),
    ];
    for (attribute, flag, over_all, over_leaves) in cases {
        let keys = match attribute {
            "untyped" => forms("Num")[..1].to_vec(),
            "Str" => forms("Str").to_vec(),
            _ => forms("Num")[1..].to_vec(),
        };
        for key in keys {
            assert_eq!(db.set(&format!("Order({all}, {key}{flag})")), over_all, "{key}{flag}");
            assert_eq!(db.set(&format!("Order({leaves}, {key}{flag})")), over_leaves, "{key}{flag}, leaves");
        }
    }
    // By hand: the leaves' numbers, never one above the next.
    let number = |m: char| NUM.iter().find(|(e, _)| e.starts_with(m)).map_or(0.0, |(_, n)| *n);
    let ordered: Vec<f64> = db.set(&format!("Order({leaves}, [P].[Num], BASC)")).chars().map(number).collect();
    assert_eq!(ordered.len(), 10);
    assert!(ordered.windows(2).all(|w| w[0] <= w[1]), "{ordered:?}");
}

/// A sort of many texts and numbers together has one order: the texts, then
/// the numbers. (Each two were compared as their kinds asked for, which is
/// no order, and the sort could panic.)
#[test]
fn many_texts_and_numbers_are_ordered_together() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("Many", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    const N: usize = 600;
    let mut ops = vec![
        Op::CreateDimension { name: "P".into() },
        Op::CreateDimension { name: "M".into() },
        add("M", "v", ElementType::Numeric),
        add("P", "T", ElementType::Consolidated),
    ];
    for i in 0..N {
        ops.push(add("P", &format!("e{i}"), ElementType::Numeric));
        ops.push(Op::AddEdge {
            dimension: "P".into(),
            hierarchy: String::new(),
            parent: "T".into(),
            child: format!("e{i}"),
            weight: 1.0,
        });
    }
    ops.push(Op::CreateCube { name: "C".into(), dimensions: vec!["P".into(), "M".into()] });
    ops.push(Op::AddAttribute { dimension: "P".into(), name: "Num".into(), kind: AttributeKind::Numeric });
    db.execute(ops).unwrap();
    let model = db.model();
    let number = |i: usize| ((i * 7919) % 1009) as f64 - 300.5;
    let cells = (0..N)
        .map(|i| {
            let at = [ElementSpec::new(format!("e{i}")), ElementSpec::new("Num")];
            let coords = model.resolve(model.cube(ATTRIBUTES).unwrap(), &at).unwrap();
            CellWrite { coords, value: number(i).into() }
        })
        .collect();
    db.execute(vec![Op::WriteCells { cube: ATTRIBUTES.into(), cells }]).unwrap();
    // (Every third by its number written out.)
    let mut by: Vec<(bool, String, f64, usize)> = (0..N)
        .map(|i| {
            let n = number(i);
            let text = i % 3 == 0;
            (!text, if text { format!("{n:.6}") } else { String::new() }, if text { 0.0 } else { n }, i)
        })
        .collect();
    by.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)).then(a.2.total_cmp(&b.2)).then(a.3.cmp(&b.3)));
    let want: Vec<String> = by.iter().map(|b| format!("e{}", b.3)).collect();
    let third: Vec<String> = (0..N).step_by(3).map(|i| format!("[P].[P].[e{i}]")).collect();
    let key = "IIF(Count(Intersect({[P].[P].CurrentMember}, [Third])) > 0, [P].[P].CurrentMember.Properties(\"Num\"), [P].[P].[Num])";
    for (set, n) in [
        (format!("Order([P].[P].[T].Children, {key}, BASC)"), N),
        (format!("Order([P].[P].[T].Children, {key}, ASC)"), N),
        (format!("BottomCount([P].[P].[T].Children, {N}, {key})"), N),
        (format!("BottomCount([P].[P].[T].Children, 250, {key})"), 250),
    ] {
        let q = format!("WITH SET [Third] AS {{{}}} SELECT {{{set}}} ON 0 FROM [C]", third.join(","));
        let query = saltydb_core::mdx::parse_query(&q).unwrap();
        let r = saltydb_core::mdx::execute(&db.model(), &query, MdxOptions::default(), &AllowAll).unwrap();
        let got: Vec<String> = r.axes[0].tuples.iter().map(|t| t.iter().next().unwrap().name.to_string()).collect();
        assert!(got == want[..n], "{}: {got:?}", &set[..60]);
    }
}

/// A count, a place, a distance or a total to reach is a number: a text
/// there is refused, whatever is written in it (2 was read, and 0 of a
/// word), and the same number as a number is taken.
#[test]
fn a_text_is_no_count_and_no_place() {
    let db = build();
    // (h has the text "2" and the number 2, as attributes and as cells.)
    write(&db.db, ATTRIBUTES, ["h", "Num"], 2.0);
    write(&db.db, ATTRIBUTES, ["h", "Str"], "2");
    write(&db.db, "C", ["h", "t"], "2");
    write(&db.db, "C", ["h", "v"], 2.0);
    const S: &str = "{[P].[P].[a],[P].[P].[b],[P].[P].[c],[P].[P].[e]}";
    let by = |f: &str| format!("{f}({S}, @, [P].[P].[Num])");
    let mut sets = vec![
        // a 10, b 9, c 2.5, e -1: 20.5 in all.
        (by("TopCount"), "ab"),
        (by("BottomCount"), "ec"),
        (by("TopSum"), "a"),
        (by("TopPercent"), "a"),
        (by("BottomSum"), "ecb"),
        (by("BottomPercent"), "ec"),
    ];
    let filter = format!("{}FilterByLevel([P].[P].Members, @)", saltydb_core::compat::NAME_PREFIX);
    let member = format!("{}Member(([P].[P].[a], [M].[M].[v]), @ - 2)", saltydb_core::compat::NAME_PREFIX);
    sets.extend(
        [
            ("TopCount(#, @)", "ab"),
            ("BottomCount(#, @)", "ec"),
            ("Head(#, @)", "ab"),
            ("Tail(#, @)", "ce"),
            ("Subset(#, @)", "ce"),
            ("Subset(#, 1, @)", "bc"),
            ("#.Item(@)", "c"),
            ("Order(#, 1, BASC).Item(@)", "c"),
            ("[P].[P].[c].Lag(@)", "a"),
            ("[P].[P].[c].Lead(@)", "e"),
            ("LastPeriods(@, [P].[P].[c])", "bc"),
            ("ParallelPeriod([P].[P].[c].Level, @, [P].[P].[c])", "a"),
            ("Descendants([P].[P].[T], @)", "abcdefghkl"),
            ("Ancestor([P].[P].[a], @)", "T"),
            ("Ancestors([P].[P].[a], @)", "T"),
            (filter.as_str(), "T"),
            ("Filter([P].[P].Members, IsGeneration([P].[P].CurrentMember, @))", "T"),
            ("DrilldownMemberTop({[P].[P].[X]}, {[P].[P].[X]}, @, [P].[P].[Num])", "Xab"),
            ("DrilldownMemberBottom({[P].[P].[X]}, {[P].[P].[X]}, @, [P].[P].[Num])", "Xed"),
            ("DrilldownLevelTop({[P].[P].[X]}, @, , [P].[P].[Num])", "Xab"),
            ("DrilldownLevelBottom({[P].[P].[X]}, @, , [P].[P].[Num])", "Xed"),
        ]
        .map(|(set, want)| (set.replace('#', S), want)),
    );
    let numbers = ["2", "[P].[P].[h].Properties(\"Num\", TYPED)", "Val(\"2\")", "1 + 1"];
    let texts =
        ["\"2\"", "\"abc\"", "[P].[P].[h].Properties(\"Num\")", "[P].[P].[h].Properties(\"Str\", TYPED)", "CStr(2)"];
    let refused = |q: String| match db.run(&q, false) {
        Err(e) => assert!(e.to_string().contains("Incorrect parameter type(s)"), "{q}: {e}"),
        Ok(_) => panic!("answered: {q}"),
    };
    for (set, want) in &sets {
        for n in numbers {
            let set = set.replace('@', n);
            assert_eq!(db.set(&set), *want, "{set}");
        }
        for t in texts {
            refused(format!("SELECT {{{}}} ON 0 FROM [C]", set.replace('@', t)));
        }
    }
    // (A text cell of the cube is a text too, a number cell a number.)
    assert_eq!(db.set(&format!("Head({S}, ([P].[P].[h], [M].[M].[v]))")), "ab");
    refused(format!("SELECT {{Head({S}, ([P].[P].[h], [M].[M].[t]))}} ON 0 FROM [C]"));
    // (d has no text: an empty one, no 0.)
    refused(format!("SELECT {{Head({S}, ([P].[P].[d], [M].[M].[t]))}} ON 0 FROM [C]"));
    assert_eq!(db.set(&member.replace("@ - 2", "0")), "a");
    refused(format!("SELECT {{{}}} ON 0 FROM [C]", member.replace("@ - 2", "\"0\"")));
    // In a calculated member: the text of its cell.
    let got = db.value(&format!("Count(Head({S}, \"2\"))"));
    assert!(got.contains("HEAD: Incorrect parameter type(s)"), "{got}");
    // Nothing given is 0, as before.
    assert_eq!(db.set(&format!("Head({S}, NULL)")), "");
    assert_eq!(db.set(&format!("TopCount({S}, NULL, [P].[P].[Num])")), "");
    // A flag of Descendants in quotes is read as the word.
    assert_eq!(db.set("Descendants([P].[P].[T], 1, \"SELF\")"), "XY");
    for (f, want) in [
        ("Left(\"wxyz\", @)", "'wx'"),
        ("Right(\"wxyz\", @)", "'yz'"),
        ("Mid(\"wxyz\", @)", "'xyz'"),
        ("Mid(\"wxyz\", 1, @)", "'wx'"),
        ("InStr(@, \"wxyz\", \"y\")", "3"),
        ("Round(1.23456, @)", "1.23"),
    ] {
        for n in numbers {
            assert_eq!(db.value(&f.replace('@', n)), want, "{f} {n}");
        }
        for t in texts {
            let got = db.value(&f.replace('@', t));
            // (Arithmetic with a text has no value.)
            let right =
                if f.starts_with("Round") { got == "null" } else { got.contains("Incorrect parameter type(s)") };
            assert!(right, "{f} {t}: {got}");
        }
    }
}
