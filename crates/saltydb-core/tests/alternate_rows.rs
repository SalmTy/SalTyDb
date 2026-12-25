//! Queries over rows of an alternate hierarchy.

use saltydb_core::config::SyncMode;
use saltydb_core::dimension::AttributeKind;
use saltydb_core::mdx::{AllowAll, MdxOptions};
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

fn write(db: &Database, cube: &str, at: [&str; 2], v: impl Into<CellValue>) {
    let model = db.model();
    let coords = model.resolve(model.cube(cube).unwrap(), &[at[0].into(), at[1].into()]).unwrap();
    db.execute(vec![Op::WriteCells { cube: cube.into(), cells: vec![CellWrite { coords, value: v.into() }] }]).unwrap();
}

const ALT: &str = "{[P].[Alt].[N],[P].[Alt].[S],[P].[Alt].[a],[P].[Alt].[c],[P].[Alt].[R],[P].[Alt].[b],[P].[Alt].[d]}";
/// Every way to name a hierarchy of P (the last is of no row).
const NAMED: [&str; 4] = ["[P]", "[P].[P]", "[P].[Alt]", "[P].[Oth]"];
/// The names of an axis's members, a tuple's in a row.
fn names(a: &saltydb_core::mdx::AxisResult) -> String {
    let of = |t: Vec<String>| t.concat();
    a.tuples.iter().map(|t| of(t.iter().map(|m| m.name.to_string()).collect())).collect::<Vec<_>>().join(" ")
}

impl Db {
    fn query(&self, q: &str, cell_by_cell: bool, filter: &AllowAll) -> saltydb_core::mdx::CellsetResult {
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
