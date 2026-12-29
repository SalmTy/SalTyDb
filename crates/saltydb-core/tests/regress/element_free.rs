//! Whether elements are hidden from a user is a question of the model the
//! query runs on: with no element security cube nobody is kept from any
//! element, and an ordinary user's query stops as early as an
//! administrator's; with one, whatever dimension it is of, the user sees
//! what the cube says and no more.

use std::sync::atomic::{AtomicUsize, Ordering};

use saltydb_core::dimension::Subset;
use saltydb_core::mdx::MemberFilter;
use saltydb_core::security::{ElementFilter, Principal};
use saltydb_core::{Cube, Model};

use crate::*;

/// A user's own filter, counting the members it is asked about.
struct Counted<'a> {
    own: ElementFilter<'a>,
    asked: AtomicUsize,
}

impl MemberFilter for Counted<'_> {
    fn visible(&self, dimension: &str, hierarchy: &str, element: ElementId) -> bool {
        self.asked.fetch_add(1, Ordering::Relaxed);
        self.own.visible(dimension, hierarchy, element)
    }
    fn restricts_elements(&self) -> bool {
        self.own.restricts_elements()
    }
    fn restricts_dimension(&self, dimension: &str) -> bool {
        self.own.restricts_dimension(dimension)
    }
    fn private_subset(&self, dimension: &str, hierarchy: &str, name: &str) -> Option<Arc<Subset>> {
        self.own.private_subset(dimension, hierarchy, name)
    }
    fn cube_readable(&self, cube: &Cube) -> bool {
        self.own.cube_readable(cube)
    }
    fn hides_cells(&self, cube: &Cube) -> bool {
        self.own.hides_cells(cube)
    }
    fn cell_hidden(&self, cube: &Cube, coords: &[ElementId]) -> bool {
        self.own.cell_hidden(cube, coords)
    }
}

/// What a query shows: every tuple of every axis, and every cell.
fn shown(r: &mdx::CellsetResult) -> (Vec<Vec<String>>, Vec<String>) {
    let axes = r
        .axes
        .iter()
        .map(|a| a.tuples.iter().map(|t| t.iter().map(|m| m.name.to_string()).collect::<Vec<_>>().join("/")).collect())
        .collect();
    let cells = r.cells.iter().map(|c| if c.is_null { "-".to_string() } else { format!("{:?}", c.value) }).collect();
    (axes, cells)
}

type Shown = Result<(Vec<Vec<String>>, Vec<String>), String>;

/// A query as a user reads it, and the members it asked the filter about.
fn read(model: &Model, user: &str, q: &str, opts: MdxOptions) -> (Shown, usize) {
    let p = Principal::for_user(model, user).unwrap();
    let filter = Counted { own: ElementFilter::new(model, &p), asked: AtomicUsize::new(0) };
    let r = mdx::execute(model, &mdx::parse_query(q).unwrap(), opts, &filter);
    (r.as_ref().map(shown).map_err(ToString::to_string), filter.asked.load(Ordering::Relaxed))
}

/// `C` (`A` of 300 leaves under `Tot`, `M`, `Z`), every cell of `v`
/// written; users `u1` (G1) and `none` (no group).
fn sample() -> Db {
    let db = open();
    let names: String = (0..300).map(|i| format!(" a{i}")).collect();
    let edges: String = (0..300).map(|i| format!(" Tot>a{i}")).collect();
    dim(&db, "A", &format!("Tot:C{names}"), &edges);
    dim(&db, "M", "v w x:S", "");
    dim(&db, "Z", "z1 z2", "");
    cube(&db, "C", &["A", "M", "Z"]);
    for i in 0..300 {
        put(&db, "C", &[&format!("a{i}"), "v", "z1"], f64::from((i * 37) % 100) - 20.0);
        put(&db, "C", &[&format!("a{i}"), "w", "z1"], f64::from((i * 11) % 50));
    }
    let user = |n: &str| Op::CreateUser { name: n.into(), friendly_name: None, password_hash: None, enabled: true };
    db.execute(vec![
        Op::CreateGroup { name: "G1".into() },
        user("u1"),
        user("none"),
        Op::SetUserGroups { user: "u1".into(), groups: vec!["G1".into()] },
    ])
    .unwrap();
    db
}

/// Queries of which the first tuples are enough, or that hold what they
/// found from one cell to the next.
const QUERIES: &[&str] = &[
    "SELECT {HEAD(FILTER([A].[A].Members, [C].([M].[M].[v]) > 30), 5)} ON 0 FROM [C]",
    "SELECT {SUBSET(FILTER([A].[A].Members, [C].([M].[M].[v]) > 30), 4, 6)} ON 0 FROM [C]",
    "SELECT {HEAD(EXCEPT([A].[A].Members, {[A].[A].[a1], [A].[A].[a2]}), 4)} ON 0 FROM [C]",
    "SELECT {HEAD(INTERSECT([A].[A].Members, {[A].[A].[a7], [A].[A].[a8]}), 2)} ON 0 FROM [C]",
    "SELECT {HEAD({[A].[A].Members} - {[A].[A].[a0]}, 4)} ON 0 FROM [C]",
    "SELECT {HEAD({[A].[A].[a9]} + {[A].[A].Members}, 4)} ON 0 FROM [C]",
    "SELECT {HEAD(UNION({[A].[A].[a9]}, [A].[A].Members), 4)} ON 0 FROM [C]",
    "SELECT {HEAD(DISTINCT({[A].[A].[a9], [A].[A].[a9], [A].[A].[a10]}), 2)} ON 0 FROM [C]",
    "SELECT {HEAD(DESCENDANTS([A].[A].[Tot]), 4)} ON 0 FROM [C]",
    "SELECT {HEAD([A].[A].[Tot].Children, 4)} ON 0 FROM [C]",
    "SELECT {HEAD(GENERATE([A].[A].Members, {[A].[A].CurrentMember}), 4)} ON 0 FROM [C]",
    "SELECT {HEAD(ORDER([A].[A].Members, [C].([M].[M].[v]), BDESC), 6)} ON 0 FROM [C]",
    "SELECT {TOPCOUNT([A].[A].Members, 6, [C].([M].[M].[v]))} ON 0 FROM [C]",
    "SELECT {BOTTOMCOUNT([A].[A].Members, 6, [C].([M].[M].[v]))} ON 0 FROM [C]",
    "SELECT {HEAD(CROSSJOIN([A].[A].Members, [M].[M].Members), 7)} ON 0 FROM [C]",
    "SELECT [M].[M].Members ON 0, {HEAD([A].[A].Members, 8)} ON 1 FROM [C]",
    "SELECT [M].[M].Members ON 0, NON EMPTY {HEAD([A].[A].Members, 30)} ON 1 FROM [C]",
    "WITH MEMBER [Z].[Z].[n] AS IIF(COUNT(FILTER([A].[A].Members, [C].([Z].[Z].[z1]) > 40)) > 0, 1, 0) \
     SELECT [M].[M].Members ON 0, {[Z].[Z].[n]} ON 1 FROM [C]",
    "WITH MEMBER [Z].[Z].[n] AS FILTER([A].[A].Members, [C].([Z].[Z].[z1]) > 40).Item(0).Item(0).Name \
     SELECT [M].[M].Members ON 0, {[Z].[Z].[n]} ON 1 FROM [C]",
    "WITH SET [S] AS FILTER([A].[A].Members, [C].([M].[M].[w]) > 40) \
     SELECT {HEAD([S], 3), TAIL([S], 3)} ON 0 FROM [C]",
    "SELECT {[A].[A].DefaultMember, [A].[A].[a3], [A].[A].[a3].NextMember} ON 0 FROM [C]",
];

/// The same queries with no element security cube, with one of a dimension
/// the queries do not restrict, and with one that hides a third of `A`:
/// each as the cell by cell evaluation has it, and nothing asked about any
/// member where nothing can be hidden.
#[test]
fn queries_agree_with_and_without_element_security() {
    let db = sample();
    let plain = MdxOptions::default();
    let whole = MdxOptions { cell_by_cell: true, ..MdxOptions::default() };
    let everything = |q: &str| Ok(shown(&query(&db, q)));
    let model = db.model();
    for q in QUERIES {
        for user in ["u1", "none"] {
            let (got, asked) = read(&model, user, q, plain);
            assert_eq!(got, everything(q), "{user}: {q}");
            assert_eq!(got, read(&model, user, q, whole).0, "{user}, cell by cell: {q}");
            assert_eq!(asked, 0, "{user} asked about members: {q}");
        }
    }
    // A cube of a dimension no query names, which hides one element of it.
    cube(&db, "}ElementSecurity_Z", &["Z", "}Groups"]);
    put_s(&db, "}ElementSecurity_Z", &["z1", "G1"], "READ");
    let model = db.model();
    for q in QUERIES {
        let got = read(&model, "u1", q, plain).0;
        assert_eq!(got, everything(q), "secured elsewhere: {q}");
        assert_eq!(got, read(&model, "u1", q, whole).0, "secured elsewhere, cell by cell: {q}");
    }
    // A cube of `A`: every third leaf is not the user's.
    cube(&db, "}ElementSecurity_A", &["A", "}Groups"]);
    put_s(&db, "}ElementSecurity_A", &["Tot", "G1"], "READ");
    for i in (0..300).filter(|i| i % 3 != 0) {
        put_s(&db, "}ElementSecurity_A", &[&format!("a{i}"), "G1"], "READ");
    }
    let model = db.model();
    let hidden = |name: &str| name.strip_prefix('a').and_then(|n| n.parse::<u32>().ok()).is_some_and(|n| n % 3 == 0);
    for q in QUERIES {
        let got = read(&model, "u1", q, plain).0;
        assert_eq!(got, read(&model, "u1", q, whole).0, "secured, cell by cell: {q}");
        let (axes, cells) = got.unwrap_or_else(|e| panic!("{e}: {q}"));
        for name in axes.iter().flatten().flat_map(|t| t.split('/')) {
            assert!(!hidden(name), "{name} shown: {q}");
        }
        for text in &cells {
            assert!(
                !text.strip_prefix("String(\"").and_then(|t| t.strip_suffix("\")")).is_some_and(hidden),
                "{text}: {q}"
            );
        }
    }
}

/// The question is asked of the model the query runs on: a cube made
/// between two queries counts from the next on, one made in a transaction
/// for the transaction's own queries at once and for nobody else's until
/// it is committed, and a cube deleted counts no longer.
#[test]
fn an_element_security_cube_counts_where_it_is() {
    let db = sample();
    let q = "SELECT {HEAD(FILTER([A].[A].Members, [C].([M].[M].[v]) > 30), 2)} ON 0 FROM [C]";
    let names = |model: &Model| match read(model, "u1", q, MdxOptions::default()).0 {
        Ok((axes, _)) => axes[0].join(" "),
        Err(e) => format!("error: {e}"),
    };
    // (Tot: 300 leaves, 29.5 less 20 each on average; a2 is 54, a5 is 65.)
    assert_eq!(names(&db.model()), "Tot a2");
    let mut tx = db.begin();
    assert_eq!(names(&tx.model()), "Tot a2");
    tx.execute(vec![Op::CreateCube {
        name: "}ElementSecurity_A".into(),
        dimensions: vec!["A".into(), "}Groups".into()],
    }])
    .unwrap();
    let cells = ["a5", "a7", "a8"]
        .map(|e| {
            let model = tx.model();
            let c = model.cube("}ElementSecurity_A").unwrap();
            saltydb_core::CellWrite {
                coords: model.resolve(c, &specs(&[e, "G1"])).unwrap(),
                value: CellValue::String("READ".into()),
            }
        })
        .to_vec();
    tx.execute(vec![Op::WriteCells { cube: "}ElementSecurity_A".into(), cells }]).unwrap();
    // (a7 is 39, a8 is 76.)
    assert_eq!(names(&tx.model()), "a5 a7");
    assert_eq!(names(&db.model()), "Tot a2", "before the transaction is committed");
    tx.commit().unwrap();
    assert_eq!(names(&db.model()), "a5 a7");
    // Kept over a restart.
    let db = db.reopen();
    assert_eq!(names(&db.model()), "a5 a7");
    db.execute(vec![Op::DeleteCube { name: "}elementsecurity_a".into() }]).unwrap();
    assert_eq!(names(&db.model()), "Tot a2");
}

/// Where unknown names are answered as hidden ones, they are so in a
/// dimension whose elements are secured, and an error in one that is not.
#[test]
fn unknown_members_are_concealed_only_where_some_are_hidden() {
    let db = sample();
    let conceal = MdxOptions { conceal_unknown_members: true, ..MdxOptions::default() };
    let q = "SELECT {[A].[A].[a1], [A].[A].[nobody]} ON 0 FROM [C]";
    let ask = || read(&db.model(), "u1", q, conceal).0.map(|(axes, _)| axes[0].join(" "));
    assert!(ask().unwrap_err().contains("nobody"));
    cube(&db, "}ElementSecurity_Z", &["Z", "}Groups"]);
    put_s(&db, "}ElementSecurity_Z", &["z1", "G1"], "READ");
    assert!(ask().unwrap_err().contains("nobody"));
    cube(&db, "}ElementSecurity_A", &["A", "}Groups"]);
    put_s(&db, "}ElementSecurity_A", &["a1", "G1"], "READ");
    assert_eq!(ask(), Ok("a1".to_string()));
}

/// A static subset keeps the name of an element deleted since: a picklist
/// of it neither offers nor takes that name, whoever asks and whether or
/// not there is any element security.
#[test]
fn a_picklist_of_a_subset_offers_no_element_that_is_gone() {
    let db = sample();
    db.execute(vec![
        Op::AddElement {
            dimension: "Z".into(),
            hierarchy: String::new(),
            name: "z3".into(),
            element_type: saltydb_core::ElementType::Numeric,
        },
        Op::CreateSubset {
            dimension: "Z".into(),
            hierarchy: String::new(),
            name: "S".into(),
            expression: None,
            elements: vec!["z1".into(), "z2".into(), "z3".into()],
        },
        Op::AddAttribute { dimension: "M".into(), name: "Picklist".into(), kind: saltydb_core::AttributeKind::String },
        Op::SetAttribute {
            dimension: "M".into(),
            hierarchy: String::new(),
            element: "x".into(),
            attribute: "Picklist".into(),
            value: Some(saltydb_core::AttrValue::Text("subset:Z:S".into())),
        },
    ])
    .unwrap();
    // What each is offered, and which of the three names a write is refused.
    let answers = |filter: &dyn MemberFilter, model: &Model| {
        let q = mdx::parse_query("SELECT {[M].[M].[x]} ON 0, {[A].[A].[a1]} ON 1 FROM [C]").unwrap();
        let r = mdx::execute(model, &q, MdxOptions::default(), filter).unwrap();
        let list = r.cells.into_iter().next().unwrap().picklist.map(|p| p.join(",")).unwrap_or_default();
        let c = model.cube("C").unwrap();
        let coords = model.resolve(c, &specs(&["a1", "x", "z1"])).unwrap();
        let lists = saltydb_core::picklist::Sources::held_to(model, c, filter).unwrap();
        let refused = ["z1", "z2", "z3"].map(|name| lists.refuses(&coords, &CellValue::String(name.into())).unwrap());
        (list, refused)
    };
    let both = || {
        let model = db.model();
        let p = Principal::for_user(&model, "u1").unwrap();
        let user = ElementFilter::new(&model, &p);
        [answers(&user, &model), answers(&mdx::AllowAll, &model)]
    };
    let whole = ("z1,z2,z3".to_string(), [false, false, false]);
    assert_eq!(both(), [whole.clone(), whole.clone()]);
    db.execute(vec![Op::DeleteElement { dimension: "Z".into(), hierarchy: String::new(), name: "z2".into() }]).unwrap();
    let left = ("z1,z3".to_string(), [false, true, false]);
    assert_eq!(both(), [left.clone(), left.clone()], "with no element security");
    cube(&db, "}ElementSecurity_A", &["A", "}Groups"]);
    put_s(&db, "}ElementSecurity_A", &["a1", "G1"], "READ");
    assert_eq!(both(), [left.clone(), left.clone()], "with some, of another dimension");
    cube(&db, "}ElementSecurity_Z", &["Z", "}Groups"]);
    put_s(&db, "}ElementSecurity_Z", &["z1", "G1"], "READ");
    assert_eq!(both(), [("z1".to_string(), [false, true, true]), left], "with a right on one of those left");
}

/// The elements a picklist of a dimension offers: all of them, asked about
/// nobody, where none can be hidden; the user's where some are.
#[test]
fn a_picklist_of_a_dimension_offers_the_users_elements() {
    let db = sample();
    db.execute(vec![
        Op::AddAttribute { dimension: "M".into(), name: "Picklist".into(), kind: saltydb_core::AttributeKind::String },
        Op::SetAttribute {
            dimension: "M".into(),
            hierarchy: String::new(),
            element: "x".into(),
            attribute: "Picklist".into(),
            value: Some(saltydb_core::AttrValue::Text("dimension:Z".into())),
        },
    ])
    .unwrap();
    let offered = || {
        let model = db.model();
        let p = Principal::for_user(&model, "u1").unwrap();
        let filter = Counted { own: ElementFilter::new(&model, &p), asked: AtomicUsize::new(0) };
        let q = mdx::parse_query("SELECT {[M].[M].[x]} ON 0, {[A].[A].[a1]} ON 1 FROM [C]").unwrap();
        let r = mdx::execute(&model, &q, MdxOptions::default(), &filter).unwrap();
        let list = r.cells.into_iter().next().unwrap().picklist.map(|p| p.join(","));
        (list.unwrap_or_default(), filter.asked.load(Ordering::Relaxed))
    };
    assert_eq!(offered(), ("z1,z2".to_string(), 0));
    cube(&db, "}ElementSecurity_Z", &["Z", "}Groups"]);
    put_s(&db, "}ElementSecurity_Z", &["z2", "G1"], "READ");
    assert_eq!(offered().0, "z2");
}

/// The users are hidden from an ordinary one in a model without element
/// security too, which a query knows of once it comes to them: the first
/// of a set over them are the first the user sees, by whichever function,
/// as the cell by cell evaluation has them and as in a model where some
/// elements are hidden from the start.
#[test]
fn the_first_of_a_set_of_users_are_those_the_user_sees() {
    let db = sample();
    let user =
        |n: usize| Op::CreateUser { name: format!("w{n:02}"), friendly_name: None, password_hash: None, enabled: true };
    db.execute((0..30).map(user).collect()).unwrap();
    db.execute(vec![
        Op::AddElement {
            dimension: "}Clients".into(),
            hierarchy: String::new(),
            name: "All".into(),
            element_type: ElementType::Consolidated,
        },
        Op::AddEdge {
            dimension: "}Clients".into(),
            hierarchy: String::new(),
            parent: "All".into(),
            child: "w07".into(),
            weight: 1.0,
        },
        Op::AddEdge {
            dimension: "}Clients".into(),
            hierarchy: String::new(),
            parent: "All".into(),
            child: "w20".into(),
            weight: 1.0,
        },
        Op::CreateSubset {
            dimension: "}Clients".into(),
            hierarchy: String::new(),
            name: "Some".into(),
            expression: None,
            elements: (0..30).map(|n| format!("w{n:02}")).collect(),
        },
    ])
    .unwrap();
    let named = "{[}Clients].[}Clients].[w03], [}Clients].[}Clients].[w07], [}Clients].[}Clients].[w20], [}Clients].[}Clients].[w20]}";
    let all = "[}Clients].[}Clients].Members";
    let by = "[C].([A].[A].[a3], [M].[M].[v])";
    let sets = [
        all.to_string(),
        named.to_string(),
        format!("{named} + {named}"),
        format!("{named} - {{[}}Clients].[}}Clients].[w03]}}"),
        format!("{all} - {{[}}Clients].[}}Clients].[w03]}}"),
        format!("UNION({named}, {all})"),
        format!("UNION({named}, {named}, ALL)"),
        format!("DISTINCT({named})"),
        format!("EXCEPT({all}, {{[}}Clients].[}}Clients].[w03]}})"),
        format!("INTERSECT({named}, {all})"),
        format!("FILTER({all}, {by} > 0)"),
        format!("FILTER({named}, [}}Clients].[}}Clients].CurrentMember.Name <> \"w03\")"),
        format!("ORDER({all}, {by}, BDESC)"),
        format!("ORDER({named}, [}}Clients].[}}Clients].CurrentMember.Name, DESC)"),
        format!("TOPCOUNT({all}, 5)"),
        format!("TOPCOUNT({all}, 5, {by})"),
        format!("BOTTOMCOUNT({named}, 3)"),
        format!("HEAD({all}, 25)"),
        format!("TAIL({all}, 25)"),
        format!("SUBSET({all}, 3, 25)"),
        format!("GENERATE({{[A].[A].[a1], [A].[A].[a2]}}, {all}, ALL)"),
        format!("GENERATE({all}, {{[}}Clients].[}}Clients].CurrentMember}})"),
        "DESCENDANTS([}Clients].[}Clients].[All])".to_string(),
        format!("DESCENDANTS({all})"),
        "[}Clients].[}Clients].[All].Children".to_string(),
        "[}Clients].[}Clients].[w03].Siblings".to_string(),
        "{[}Clients].[}Clients].[w00] : [}Clients].[}Clients].[w29]}".to_string(),
        "DRILLDOWNMEMBER({[}Clients].[}Clients].[All]}, {[}Clients].[}Clients].[All]})".to_string(),
        "DRILLDOWNLEVEL({[}Clients].[}Clients].[All]})".to_string(),
        format!("HIERARCHIZE({named})"),
        format!("NONEMPTY({all}, {{[M].[M].[v]}})"),
        "[}Clients].[}Clients].[Some]".to_string(),
        "STRTOSET(\"{[}Clients].[}Clients].Members}\")".to_string(),
    ];
    let plain = MdxOptions::default();
    let whole = MdxOptions { cell_by_cell: true, ..MdxOptions::default() };
    // (Of the axis, of a formula that counts and one that names the first.)
    let queries: Vec<String> = sets
        .iter()
        .flat_map(|set| {
            [
                format!("SELECT {{HEAD({set}, 1)}} ON 0 FROM [C]"),
                format!("SELECT {{HEAD({set}, 2)}} ON 0 FROM [C]"),
                format!("SELECT {{SUBSET({set}, 1, 2)}} ON 0 FROM [C]"),
                format!("SELECT {{HEAD(CROSSJOIN([Z].[Z].Members, {{{set}}}), 2)}} ON 0 FROM [C]"),
                format!("SELECT {{HEAD(CROSSJOIN({{{set}}}, [Z].[Z].Members), 2)}} ON 0 FROM [C]"),
                format!("WITH MEMBER [M].[M].[n] AS IIF(COUNT({set}) > 0, 1, 2) SELECT {{[M].[M].[n]}} ON 0 FROM [C]"),
                format!("WITH MEMBER [M].[M].[n] AS {{{set}}}.Item(0).Item(0).Name SELECT {{[M].[M].[n]}} ON 0 FROM [C]"),
                format!("WITH SET [S] AS {set} MEMBER [M].[M].[n] AS COUNT(HEAD([S], 2)) SELECT {{[M].[M].[n]}} ON 0 FROM [C]"),
            ]
        })
        .collect();
    let ask = |opts: MdxOptions| -> Vec<Shown> {
        let model = db.model();
        queries.iter().map(|q| read(&model, "w20", q, opts).0).collect()
    };
    let (got, cells) = (ask(plain), ask(whole));
    // (Element security of a dimension none of them hides anything in.)
    cube(&db, "}ElementSecurity_Z", &["Z", "}Groups"]);
    db.execute(vec![
        Op::CreateGroup { name: "GZ".into() },
        Op::SetUserGroups { user: "w20".into(), groups: vec!["GZ".into()] },
    ])
    .unwrap();
    for z in ["z1", "z2"] {
        put_s(&db, "}ElementSecurity_Z", &[z, "GZ"], "READ");
    }
    let known = ask(plain);
    let mut seen = 0;
    for (((q, got), cells), known) in queries.iter().zip(&got).zip(&cells).zip(&known) {
        assert_eq!(got, cells, "cell by cell: {q}");
        assert_eq!(got, known, "secured from the start: {q}");
        let text = format!("{got:?}");
        let another = (0..30).filter(|n| *n != 20).any(|n| text.contains(&format!("w{n:02}")));
        assert!(!another && !text.contains("All"), "{text}: {q}");
        seen += usize::from(text.contains("w20"));
    }
    assert!(seen > queries.len() / 2, "w20 is shown by {seen} of {}", queries.len());
}
