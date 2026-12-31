//! What is kept from before a write is brought up to date where that pays,
//! and what is remembered of it.

use super::sparsity::*;
use super::*;
use crate::{CellWrite, Database, DatabaseConfig, ElementType, Op};

struct Made {
    db: Arc<Database>,
    _dir: tempfile::TempDir,
}

/// Dimensions of numbered leaves under a total ("Every ..."), and cubes over
/// them with their rules.
fn made(dims: &[(&str, usize)], cubes: &[(&str, &[&str], String)]) -> Made {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("Upkeep", dir.path());
    c.storage.sync_mode = crate::config::SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops = Vec::new();
    for (d, n) in dims {
        ops.push(Op::CreateDimension { name: d.to_string() });
        let add = |name: String, element_type| Op::AddElement {
            dimension: d.to_string(),
            hierarchy: String::new(),
            name,
            element_type,
        };
        ops.push(add(format!("Every {d}"), ElementType::Consolidated));
        for i in 0..*n {
            ops.push(add(format!("{d}{i}"), ElementType::Numeric));
            ops.push(Op::AddEdge {
                dimension: d.to_string(),
                hierarchy: String::new(),
                parent: format!("Every {d}"),
                child: format!("{d}{i}"),
                weight: 1.0,
            });
        }
    }
    for (cube, over, _) in cubes {
        ops.push(Op::CreateCube { name: cube.to_string(), dimensions: over.iter().map(|d| d.to_string()).collect() });
    }
    db.execute(ops).unwrap();
    for (cube, _, rules) in cubes.iter().filter(|c| !c.2.is_empty()) {
        db.execute(vec![Op::SetRules { cube: cube.to_string(), rules: Some(rules.clone()) }]).unwrap();
    }
    Made { db, _dir: dir }
}

impl Made {
    fn at(&self, cube: &str, names: &[&str]) -> Vec<ElementId> {
        let model = self.db.model();
        let dims = model.cube_dimensions(model.cube(cube).unwrap()).unwrap();
        dims.iter().zip(names).map(|(d, e)| d.lookup_default(e).unwrap()).collect()
    }

    fn write(&self, cube: &str, cells: &[([&str; 2], f64)]) {
        let cells =
            cells.iter().map(|(at, v)| CellWrite { coords: self.at(cube, at), value: CellValue::Number(*v) }).collect();
        self.db.execute(vec![Op::WriteCells { cube: cube.into(), cells }]).unwrap();
    }

    /// The cells of a cube that can hold something, the whole of it asked for.
    fn listed(&self, cube: &str) -> Arc<KeySet> {
        with_cube(&self.db.model(), cube, |model, cube, compiled, dims, region| {
            nonzero_keys(model, cube, Some(compiled), dims, region, 0, true).unwrap().unwrap()
        })
    }
}

fn with_cube<R>(
    model: &Model,
    cube: &str,
    f: impl FnOnce(&Model, &Cube, &Compiled, &[Arc<Dimension>], &Region) -> R,
) -> R {
    let cube = model.cube(cube).unwrap();
    let dims = model.cube_dimensions(cube).unwrap();
    let compiled = model.compiled_rules(cube).unwrap();
    let region: Region = dims
        .iter()
        .map(|d| Some(Arc::new(leaves_of(d, d.lookup_default(&format!("Every {}", d.name())).unwrap()))))
        .collect();
    f(model, cube, compiled.as_ref().as_ref().unwrap(), &dims, &region)
}

/// An update that ends as its query is cancelled, wherever that is, is not
/// one that did not pay: the next query tries it. (A total a kernel could
/// not read for that was taken for one it cannot work out.)
#[test]
fn an_update_cancelled_is_not_one_in_vain() {
    // (More places than a kernel walks for a total.)
    let m = made(
        &[("Lot", 1200), ("Bay", 60), ("Way", 2), ("Entry", 2)],
        &[
            ("Stock", &["Lot", "Bay"], "['Bay0'] = N: MAX(['Bay1'], 2);".into()),
            (
                "Share",
                &["Bay", "Way", "Entry"],
                "['Entry1'] = N: MAX(DB('Stock', 'Lot1', !Bay), \
                 DB('Stock', 'Every Lot', 'Every Bay') / 100 + DB('Share', 'Bay0', !Way, 'Entry0'));"
                    .into(),
            ),
        ],
    );
    let stock = m.at("Stock", &["Every Lot", "Every Bay"]);
    // (The rules name their own cube: the slice keeps no leaves of its own.
    // Several totals: what became of their update is noted with the slice.)
    let share = ["Way0", "Way1"].map(|w| m.at("Share", &["Every Bay", w, "Entry1"]));
    let share = share.each_ref().map(|c| &c[..]);
    let read = |cube: &str, at: &[&[ElementId]]| {
        let model = m.db.model();
        let cubes: Vec<_> = model.cubes().cloned().collect();
        let _at = crate::cube::Snapshot::capture_consistent(&cubes).install();
        model.read_many(model.cube(cube).unwrap(), at)
    };
    let all: Vec<[String; 2]> =
        (0..80).flat_map(|l| (1..60).map(move |b| [format!("Lot{l}"), format!("Bay{b}")])).collect();
    m.write("Stock", &all.iter().map(|[l, b]| ([l.as_str(), b.as_str()], 2.0)).collect::<Vec<_>>());
    read("Share", &share).unwrap();
    let (mut cancelled, mut updated) = (0, 0);
    for checks in 0..400 {
        m.write("Stock", &[(["Lot3", "Bay4"], f64::from(checks) + 3.0)]);
        // (The total the leaves rest on is kept as it is now, and the leaves
        // are not: as they were they are worked out, and that total from what
        // it is now, within a kernel.)
        read("Stock", &[&stock]).unwrap();
        leaves::drop_kept_leaves(m.db.model().cube("Share").unwrap().instance());
        let token = crate::cancel::Token::new();
        token.cancel_after(checks);
        stats::take();
        let got = {
            let _token = crate::cancel::installed(Some(token.clone()));
            read("Share", &share)
        };
        updated += stats::take().slices_updated;
        match got {
            Err(Error::Cancelled) => cancelled += 1,
            other => drop(other.unwrap()),
        }
        let model = m.db.model();
        let structure =
            with_cube(&model, "Share", |model, cube, compiled, _, _| rules_structure(model, cube, compiled));
        let slot = model.cube("Share").unwrap().slice_cache().lock().exact(&share, structure).expect("a slice kept");
        let upkeep = slot.lock().entry.as_ref().expect("a slice kept").upkeep;
        assert!(upkeep.tries().is_ok(), "cancelled at check {checks}: {upkeep:?}");
        if !token.is_cancelled() {
            break;
        }
    }
    println!("{cancelled} cancelled, {updated} updated");
    assert!(cancelled > 3 && updated > 0, "{cancelled} cancelled, {updated} updated");
}

const ROWS: usize = 150;

/// A report whose every row reads a row of its own of `of`, times one of
/// `rates`.
fn report(facts: &str, beside: &str) -> Made {
    let row = |r: usize| format!("['Row{r}'] = N: DB('Facts', 'Row{r}', !Month) + DB('Beside', 'Row{r}', !Month);");
    let rules: Vec<String> = (0..ROWS).map(row).collect();
    let over: &[&str] = &["Row", "Month"];
    let m = made(
        &[("Row", ROWS), ("Month", 12)],
        &[
            ("Facts", over, facts.into()),
            ("Beside", over, beside.into()),
            ("Report", over, rules.join("\n")),
            ("Again", over, rules.join("\n")),
        ],
    );
    m.write("Facts", &[(["Row1", "Month1"], 5.0)]);
    m.write("Beside", &[(["Row2", "Month2"], 5.0)]);
    m
}

/// A set that rests on many sources is brought up to date from a cell
/// written, not listed again: the sources no written cell reaches cost
/// nothing, those of stored cells little. (Each counted as a set gone through,
/// and past the sixty-fourth the set was listed again after every write, on
/// top of what had been followed in vain.)
#[test]
fn a_set_of_many_sources_is_brought_up_to_date() {
    let ruled = "['Month0'] = N: MAX(['Month1'], 0);";
    for beside in ["", ruled] {
        let m = report("", beside);
        // (The sources' sets are kept when the second one is listed: that
        // takes little, which says nothing of what following takes.)
        m.listed("Report");
        let mut cells = m.listed("Again").len();
        for n in 3..8 {
            m.write("Facts", &[([&format!("Row{n}"), "Month3"], 5.0)]);
            stats::take();
            let now = m.listed("Again").len();
            let did = stats::take();
            assert_eq!(now, cells + 1, "the cell written");
            assert_eq!((did.nonzero_updates, did.nonzero_in_vain), (1, 0), "write {n}, beside {beside:?}");
            cells = now;
        }
    }
}

/// Where following the changes does take more than was allowed, what listing
/// the set took is remembered, and from then on is what following may take:
/// one listing in vain, not one after every write.
#[test]
fn what_listing_a_set_takes_is_remembered() {
    let m = report("['Month0'] = N: MAX(['Month1'], 0);", "");
    m.listed("Report");
    let (mut in_vain, mut updated) = (0, Vec::new());
    for n in 3..12 {
        m.write("Facts", &[([&format!("Row{n}"), "Month3"], 5.0)]);
        stats::take();
        let now = m.listed("Report");
        let did = stats::take();
        assert!(now.iter().any(|k| *k == m.at("Report", &[&format!("Row{n}"), "Month3"])[..]), "write {n}");
        in_vain += did.nonzero_in_vain;
        updated.push(did.nonzero_updates);
    }
    assert!(in_vain <= 1, "{in_vain} in vain");
    assert!(updated[3..].iter().all(|n| *n == 1), "{updated:?}");
}

/// A set listed in full on a thread while the changes to the same one are
/// followed there, for a total it needs, is not what those add: it was
/// answered with what was known of the outer one so far.
#[test]
fn changes_are_followed_apart_from_a_set_being_listed() {
    let m = report("", "");
    let written = m.at("Facts", &["Row9", "Month9"]);
    let model = m.db.model();
    with_cube(&model, "Report", |model, cube, compiled, dims, region| {
        let outer = Frame {
            key: (cube.instance() as usize, region_fingerprint(&region_parts(region)), true),
            parts: region_parts(region),
            single: vec![false; 2],
            approx: Some(Arc::new(KeySet::empty(2))),
            reentered: false,
            round: next_round(),
        };
        let round = Round::begin(outer);
        let facts = model.cube("Facts").unwrap().instance() as usize;
        let added = FxHashMap::from_iter([(facts, Arc::new(KeySet::from_flat(2, written.clone())))]);
        let (found, failed) = in_delta(added, true, &Budget::for_cells(0), || {
            nonzero_keys(model, cube, Some(compiled), dims, region, 0, true)
        });
        let outer = round.end();
        assert!(!failed && !outer.reentered);
        let found = found.unwrap().unwrap();
        assert!(found.iter().any(|k| *k == written[..]), "the cell written is not among them");
    });
}
