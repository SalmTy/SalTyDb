//! Figures of the image's frames, printed (release build; `FIG` lines:
//! what, bytes, ms to write, ms to read, the most bytes held at once
//! writing and reading): the numbers frames of values of several forms,
//! the text cells of a cube, a cube's sorted run in an image that names
//! no file (a catalog's), the checkpoint of many cubes with run files,
//! and a prepared transaction's writes as an image and a log hold them.
//! Run before and after a change of the format, turn about, to compare.

use super::golden_model::as_run;
use super::image_tests::{bare_header, load};
use super::*;
use crate::store::CellStore;
use crate::test_alloc::peak_of;

fn best(times: usize, mut f: impl FnMut()) -> f64 {
    let mut b = f64::MAX;
    for _ in 0..times {
        let t = std::time::Instant::now();
        f();
        b = b.min(t.elapsed().as_secs_f64() * 1e3);
    }
    b
}

fn fig(what: &str, bytes: usize, write: f64, read: f64, held: (usize, usize)) {
    println!("FIG\t{what}\t{bytes}\t{write:.2}\t{read:.2}\t{}\t{}", held.0, held.1);
}

/// A million cells of a cube of three positions in key order, their
/// values from `value`.
fn million(value: impl Fn(u64) -> f64) -> Vec<(Vec<ElementId>, f64)> {
    let mut s = 0x2545_f491_4f6c_dd1du64;
    let mut cells = Vec::with_capacity(1_000_000);
    for c in 0..10u32 {
        for b in 0..1000u32 {
            for a in 0..100u32 {
                s = crate::xorshift(s);
                cells.push((vec![a, b, c], value(s)));
            }
        }
    }
    cells
}

/// The values a figure is taken of, by name.
fn forms() -> Vec<(&'static str, fn(u64) -> f64)> {
    vec![
        ("whole numbers", |s| (s % 100_000) as f64),
        ("cents", |s| (s % 10_000_000) as f64 / 100.0),
        ("four places", |s| (s % 10_000_000) as f64 / 10_000.0),
        ("six places (rates)", |s| (s % 10_000_000) as f64 / 1_000_000.0),
        ("nine places", |s| (s % 1_000_000_000) as f64 / 1_000_000_000.0),
        ("thirds (no scale holds them)", |s| (s % 100_000) as f64 / 3.0),
        ("cents, one in 200 a third", |s| {
            if s % 200 == 0 {
                (s % 1000) as f64 / 3.0
            } else {
                (s % 10_000_000) as f64 / 100.0
            }
        }),
    ]
}

#[test]
#[ignore = "prints figures; for a release build"]
fn figures_of_the_image_s_frames() {
    // Numbers frames: a million cells as the frames of 65,536 an image
    // cuts them into.
    for (what, value) in forms() {
        let cells = million(value);
        let coords: Vec<ElementId> = cells.iter().flat_map(|(k, _)| k.iter().copied()).collect();
        let values: Vec<f64> = cells.iter().map(|(_, v)| *v).collect();
        let write = || -> Vec<Vec<u8>> {
            coords.chunks(CHUNK * 3).zip(values.chunks(CHUNK)).map(|(k, v)| encode_numbers(0, 3, k, v)).collect()
        };
        let frames = write();
        let read = || {
            for f in &frames {
                std::hint::black_box(decode_numbers(f).unwrap());
            }
        };
        let (mut w, mut r) = (f64::MAX, f64::MAX);
        for _ in 0..3 {
            w = w.min(best(5, || {
                std::hint::black_box(write());
            }));
            r = r.min(best(5, read));
        }
        let held = (peak_of(|| std::hint::black_box(write()).len()).1, peak_of(read).1);
        fig(&format!("numbers frames, {what}"), frames.iter().map(Vec::len).sum(), w, r, held);
    }

    // Text cells: 200,000 of a cube, as an image holds them.
    let mut texts = CellStore::new(3, &[100, 1000, 10]);
    for i in 0..200_000u32 {
        texts.set_text(&[i % 100, i / 100 % 1000, i / 100_000], &format!("a note of cell {i}"));
    }
    image_fig("text cells, 200,000", &[3], &[&texts], &[vec![100, 1000, 10]]);

    // A sorted run of a million cells in an image that names no file (a
    // catalog's image of a control cube).
    for (what, value) in [forms()[1], forms()[3], forms()[5]] {
        let mut s = CellStore::new(3, &[100, 1000, 10]);
        as_run(&mut s, &million(value));
        image_fig(&format!("a run without files, {what}"), &[3], &[&s], &[vec![100, 1000, 10]]);
    }

    // The recent cells of a cube (no run holds them; 65,536 are sorted into
    // one), as a checkpoint has
    // them: written to a file and forced to the disk, read from it and
    // loaded. Thirds and rates of six places go as plain numbers (frames
    // are packed to four places).
    for (what, value) in [forms()[1], forms()[3], forms()[5]] {
        let mut s = CellStore::new(3, &[100, 1000, 10]);
        for (k, v) in million(value).into_iter().take(60_000) {
            s.set_number(&k, v);
        }
        assert_eq!(s.image_runs(), 0, "no run");
        let header = bare_header(&[3]);
        let caps = [vec![100usize, 1000, 10]];
        let dir = tempfile::tempdir().unwrap();
        let next = std::sync::atomic::AtomicU64::new(1);
        let files = RunFiles::new(dir.path(), &next);
        let path = write(dir.path(), &header, &[&s], &files).unwrap();
        let w = best(60, || {
            write(dir.path(), &header, &[&s], &files).unwrap();
        });
        let read = || load(&fs::read(&path).unwrap(), None, &caps).unwrap().1.len();
        let r = best(60, || {
            std::hint::black_box(read());
        });
        let bytes = fs::metadata(&path).unwrap().len() as usize;
        let held = (peak_of(|| write(dir.path(), &header, &[&s], &files).unwrap()).1, peak_of(read).1);
        fig(&format!("a checkpoint of 60,000 recent cells, {what}"), bytes, w, r, held);
    }

    // The checkpoint of 400 cubes, each a run of 2,000 cells in a run
    // file and a few cells after it: the image beside the files.
    let stores: Vec<CellStore> = (0..400u64)
        .map(|c| {
            let mut s = CellStore::new(2, &[100, 20]);
            let cells: Vec<(Vec<ElementId>, f64)> =
                (0..2000u32).map(|i| (vec![i % 100, i / 100], (u64::from(i) * 7 + c) as f64 / 100.0)).collect();
            as_run(&mut s, &cells);
            s.set_number(&[1, 1], 0.5);
            s.set_text(&[2, 2], "note");
            s
        })
        .collect();
    let refs: Vec<&CellStore> = stores.iter().collect();
    let header = bare_header(&vec![2; 400]);
    let caps = vec![vec![100usize, 20]; 400];
    let dir = tempfile::tempdir().unwrap();
    let next = std::sync::atomic::AtomicU64::new(1);
    let files = RunFiles::new(dir.path(), &next);
    let path = write(dir.path(), &header, &refs, &files).unwrap();
    let image = fs::read(&path).unwrap();
    let runs = runs_dir(dir.path());
    let w = best(9, || {
        std::hint::black_box(write_image(Vec::new(), &header, &refs, Some(&files)).unwrap());
    });
    let r = best(9, || {
        std::hint::black_box(load(&image, Some(&runs), &caps).unwrap());
    });
    let held = (
        peak_of(|| write_image(Vec::new(), &header, &refs, Some(&files)).unwrap().len()).1,
        peak_of(|| load(&image, Some(&runs), &caps).unwrap().1.len()).1,
    );
    fig("checkpoint image of 400 cubes with run files", image.len(), w, r, held);

    // A prepared transaction of 65,536 cells of four positions, as an
    // image's frame and a log's record hold its writes.
    let prepared = prepared_fig();
    let mut h = bare_header(&[]);
    h.prepared.push(("T-1".into(), prepared.clone()));
    let image = write_image(Vec::new(), &h, &[], None).unwrap();
    let w = best(9, || {
        std::hint::black_box(write_image(Vec::new(), &h, &[], None).unwrap());
    });
    let r = best(9, || {
        std::hint::black_box(load(&image, None, &[]).unwrap());
    });
    let held = (
        peak_of(|| write_image(Vec::new(), &h, &[], None).unwrap().len()).1,
        peak_of(|| load(&image, None, &[]).unwrap().1.len()).1,
    );
    fig("image of a prepared transaction of 65,536 cells", image.len(), w, r, held);
    let op = crate::ops::Op::PrepareTx { txid: "T-1".into(), shard: 1, writes: prepared.writes };
    let cbor = |op: &crate::ops::Op| {
        let mut b = Vec::new();
        ciborium::into_writer(op, &mut b).unwrap();
        b
    };
    let bytes = cbor(&op);
    let w = best(9, || {
        std::hint::black_box(cbor(&op));
    });
    let read = || ciborium::from_reader::<crate::ops::Op, _>(&bytes[..]).unwrap();
    let r = best(9, || {
        std::hint::black_box(read());
    });
    let held = (peak_of(|| cbor(&op).len()).1, peak_of(|| std::hint::black_box(read()).adds()).1);
    fig("log record's operation of that prepare", bytes.len(), w, r, held);
}

/// The figures of an image of `stores` that names no file: written and
/// loaded as a checkpoint's stores are.
fn image_fig(what: &str, arities: &[usize], stores: &[&CellStore], caps: &[Vec<usize>]) {
    let header = bare_header(arities);
    let image = write_image(Vec::new(), &header, stores, None).unwrap();
    let (mut w, mut r) = (f64::MAX, f64::MAX);
    for _ in 0..3 {
        w = w.min(best(5, || {
            std::hint::black_box(write_image(Vec::new(), &header, stores, None).unwrap());
        }));
        r = r.min(best(5, || {
            std::hint::black_box(load(&image, None, caps).unwrap());
        }));
    }
    // (Writing: over the image itself, which a writer hands on.)
    let wrote = peak_of(|| write_image(Vec::new(), &header, stores, None).unwrap().len());
    let held = (wrote.1.saturating_sub(image.len()), peak_of(|| load(&image, None, caps).unwrap().1.len()).1);
    fig(what, image.len(), w, r, held);
    let mut kinds = std::collections::BTreeMap::<u8, (usize, usize)>::new();
    for (k, b) in super::image_tests::frames_of(&image) {
        let e = kinds.entry(k).or_default();
        *e = (e.0 + 1, e.1 + b.len());
    }
    println!("FIG\t  frames by kind (count, bytes): {kinds:?}");
}

/// A prepared transaction's writes: 65,536 cells of a cube of four
/// positions, 2,000 elements named at the widest.
fn prepared_fig() -> PreparedTx {
    use crate::ops::AddressedElement;
    use crate::value::CellValue;
    let sizes = [12u32, 2000, 30, 5];
    let name = |p: usize, id: u32| format!("Element {p} {id:05}");
    let mut s = 99u64;
    let coords: Vec<Vec<ElementId>> = (0..65_536u32)
        .map(|i| {
            s = crate::xorshift(s);
            vec![i % 12, (s % 2000) as u32, i % 30, i % 5]
        })
        .collect();
    let meant: Vec<Vec<AddressedElement>> = sizes
        .iter()
        .enumerate()
        .map(|(p, &n)| {
            (0..n)
                .map(|id| AddressedElement {
                    id,
                    name: name(p, id),
                    element_type: crate::dimension::ElementType::Numeric,
                    hierarchy: None,
                })
                .collect()
        })
        .collect();
    let value = |i: usize| CellValue::Number((i * 7 % 100_000) as f64 / 100.0);
    PreparedTx { shard: 1, writes: vec![named_fig(coords, meant, &name, &value)], since_ms: 7 }
}

/// The writes of `prepared_fig` in the form this format holds them.
fn named_fig(
    coords: Vec<Vec<ElementId>>,
    meant: Vec<Vec<crate::ops::AddressedElement>>,
    _name: &dyn Fn(usize, u32) -> String,
    value: &dyn Fn(usize) -> crate::value::CellValue,
) -> crate::ops::NamedCells {
    let cells =
        coords.into_iter().enumerate().map(|(i, coords)| crate::ops::CellWrite { coords, value: value(i) }).collect();
    crate::ops::NamedCells {
        cube: "Sales plan".into(),
        cells,
        add: false,
        meant,
        clear: false,
        closes: false,
        held: false,
        made_ms: None,
    }
}
