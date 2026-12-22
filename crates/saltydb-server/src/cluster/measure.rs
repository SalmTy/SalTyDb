//! What the messages that carry cells cost (printed with
//! `SALTYDB_WIRE_SIZES` set): their bytes, and the time to write one out
//! and to read it back, for the kinds of numbers cubes hold.

use super::*;
use saltydb_core::CellWrite;

const CELLS: usize = 100_000;

/// The numbers of a mix, by name.
fn mix(name: &str, i: usize) -> f64 {
    let cents = ((i * 7919) % 10_000_000) as f64 / 100.0;
    match name {
        "cents" => cents,
        "whole" => ((i * 31) % 5000) as f64,
        "mixed" => match i % 3 {
            0 => ((i * 31) % 5000) as f64,
            1 => cents,
            _ => 1.0 / (i as f64 + 3.0),
        },
        // (A sparse read: nine cells of ten hold nothing.)
        "nulls" => {
            if i.is_multiple_of(10) {
                cents
            } else {
                0.0
            }
        }
        other => panic!("{other}"),
    }
}

/// A place in a cube of three dimensions of 50, 2,000 and 100,000 elements.
fn place(i: usize) -> Vec<ElementId> {
    vec![(i % 50) as ElementId, ((i * 7) % 2000) as ElementId, ((i * 13) % 100_000) as ElementId]
}

fn best<T>(mut f: impl FnMut() -> T) -> (Duration, T) {
    let mut out = None;
    let mut best = Duration::MAX;
    for _ in 0..7 {
        let started = Instant::now();
        let got = f();
        best = best.min(started.elapsed());
        out = Some(got);
    }
    (best, out.unwrap())
}

/// A page of a cube: with the block made where the page is read, and the
/// cells read out of it where the page is used.
fn page_cost(what: &str, cells: &[CellWrite]) {
    let (write, frame) = best(|| {
        let mut frame = Vec::new();
        write_frame(&mut frame, &Msg::CellPage(saltydb_core::CellBlock::of(cells)), WHOLE_FRAME).unwrap();
        frame
    });
    let len = frame.len() - 4;
    let (read, back) = best(|| match decode_frame::<_, Msg>(&mut &frame[4..], len, || None).unwrap() {
        Msg::CellPage(page) => page.cells().unwrap(),
        other => panic!("{}", other.kind()),
    });
    assert_eq!(back.len(), cells.len());
    println!("{what}\t{len}\t{:.3}\t{:.3}", write.as_secs_f64() * 1e3, read.as_secs_f64() * 1e3);
}

fn cost(what: &str, msg: &Msg) {
    let (write, frame) = best(|| {
        let mut frame = Vec::new();
        write_frame(&mut frame, msg, WHOLE_FRAME).unwrap();
        frame
    });
    let len = frame.len() - 4;
    let (read, _) = best(|| decode_frame::<_, Msg>(&mut &frame[4..], len, || None).unwrap());
    println!("{what}\t{len}\t{:.3}\t{:.3}", write.as_secs_f64() * 1e3, read.as_secs_f64() * 1e3);
}

#[test]
fn what_the_messages_of_cells_cost() {
    if std::env::var_os("SALTYDB_WIRE_SIZES").is_none() {
        return;
    }
    println!("message of {CELLS} cells\tbytes\twrite ms\tread ms");
    for name in ["cents", "whole", "mixed", "nulls"] {
        let cells = (0..CELLS).map(|i| CellValue::Number(mix(name, i))).collect();
        cost(&format!("CellsAt {name}"), &Msg::CellsAt { cells, positions: vec![(1, 2)] });
    }
    let cells = (0..CELLS)
        .map(|i| if i % 10 == 3 { CellValue::String(format!("note {i}")) } else { CellValue::Number(mix("cents", i)) })
        .collect();
    cost("CellsAt strings", &Msg::CellsAt { cells, positions: vec![(1, 2)] });
    for name in ["cents", "whole", "mixed"] {
        let leaves: Vec<_> = (0..CELLS).map(|i| (place(i), mix(name, i))).collect();
        cost(
            &format!("LeavesAt {name}"),
            &Msg::LeavesAt { leaves: LeafCells::of(&leaves, 3).unwrap(), positions: vec![(1, 2)] },
        );
    }
    let rows: Vec<_> = (0..CELLS).map(place).collect();
    let coords = Places::of(&rows).unwrap();
    cost("ReadCells places", &Msg::ReadCells { db: "D".into(), cube: "C".into(), coords, sandbox: None, catalog: 7 });
    for name in ["cents", "whole", "mixed"] {
        let cells: Vec<_> =
            (0..CELLS).map(|i| CellWrite { coords: place(i), value: CellValue::Number(mix(name, i)) }).collect();
        page_cost(&format!("CellPage {name}"), &cells);
    }
    let cells: Vec<_> = (0..CELLS)
        .map(|i| CellWrite {
            coords: place(i),
            value: if i % 10 == 3 {
                CellValue::String(format!("note {i}"))
            } else {
                CellValue::Number(mix("cents", i))
            },
        })
        .collect();
    page_cost("CellPage strings", &cells);
    for one in [1usize, 10] {
        let cells = (0..one).map(|i| CellValue::Number(mix("cents", i + 1))).collect();
        cost(&format!("CellsAt of {one}"), &Msg::CellsAt { cells, positions: vec![(1, 2)] });
        let leaves: Vec<_> = (0..one).map(|i| (place(i), mix("cents", i + 1))).collect();
        cost(
            &format!("LeavesAt of {one}"),
            &Msg::LeavesAt { leaves: LeafCells::of(&leaves, 3).unwrap(), positions: vec![(1, 2)] },
        );
    }
    for name in ["cents", "whole", "mixed", "nulls"] {
        cost(&format!("Cellset {name}"), &Msg::Cellset(Box::new(cellset(name))));
    }
}

/// The result of a query of 100,000 cells of a real cube, as it is sent.
fn cellset(name: &str) -> WireCellset {
    use saltydb_core::{mdx, DatabaseConfig, ElementType, Op};
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("W", dir.path());
    c.storage.sync_mode = saltydb_core::config::SyncMode::Never;
    let db = saltydb_core::Database::open(c).unwrap();
    let mut ops = Vec::new();
    for (d, n) in [("Berth", 500usize), ("Tide", 200), ("Gauge", 1)] {
        ops.push(Op::CreateDimension { name: d.into() });
        for i in 0..n {
            ops.push(Op::AddElement {
                dimension: d.into(),
                hierarchy: String::new(),
                name: format!("{d} number {i}"),
                element_type: ElementType::Numeric,
            });
        }
    }
    ops.push(Op::CreateCube {
        name: "Moorings".into(),
        dimensions: vec!["Berth".into(), "Tide".into(), "Gauge".into()],
    });
    db.execute(ops).unwrap();
    let model = db.model();
    let id = |d: &str, i: usize| model.dimension(d).unwrap().cell_element(&format!("{d} number {i}")).unwrap();
    let mut cells = Vec::new();
    for b in 0..500 {
        for t in 0..200 {
            let v = mix(name, b * 200 + t);
            if v != 0.0 {
                cells.push(CellWrite {
                    coords: vec![id("Berth", b), id("Tide", t), id("Gauge", 0)],
                    value: CellValue::Number(v),
                });
            }
        }
    }
    db.execute(vec![Op::WriteCells { cube: "Moorings".into(), cells }]).unwrap();
    let model = db.model();
    let q = mdx::parse_query(concat!(
        "SELECT {[Gauge].[Gauge].[Gauge number 0]} ON 0, {",
        saltydb_core::name_prefix!(),
        "SUBSETALL([Berth].[Berth])} * {",
        saltydb_core::name_prefix!(),
        "SUBSETALL([Tide].[Tide])} ON 1 FROM [Moorings]"
    ))
    .unwrap();
    let result = mdx::execute(&model, &q, mdx::MdxOptions::default(), &mdx::AllowAll).unwrap();
    assert_eq!(result.cells.len(), 100_000);
    WireCellset::from(result)
}
