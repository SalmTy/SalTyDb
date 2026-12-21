//! Totals of rule cells whose non-zero cells are listed by mapping the
//! cells of what the rule reads onto them one to one (the listing of a
//! source through one reference): each total against a sum worked out here
//! by hand from the stored figures, and against its leaves read one by one.
//!
//! The shapes are those where a mapped listing has the most to get wrong:
//! a rule that falls through to the cell's own stored value (`STET`, or a
//! `CONTINUE` with nothing after it) over a total with one child holding
//! data; a leaf source in a region another rule overlaps; writes that
//! change a stored value to another, to zero and from zero between totals
//! worked out afresh; and the reads of a sandbox and of a transaction.
//!
//! The tests of this binary share the process's kept leaves: they run one
//! at a time.

use std::sync::{Arc, Mutex};

use saltydb_core::config::SyncMode;
use saltydb_core::rules::tuning;
use saltydb_core::{CellWrite, Database, DatabaseConfig, ElementSpec, ElementType, Model, Op};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const MONTHS: usize = 12;

fn add(d: &str, n: &str, t: ElementType) -> Op {
    Op::AddElement { dimension: d.into(), hierarchy: String::new(), name: n.into(), element_type: t }
}

fn edge(d: &str, parent: &str, child: &str) -> Op {
    Op::AddEdge {
        dimension: d.into(),
        hierarchy: String::new(),
        parent: parent.into(),
        child: child.into(),
        weight: 1.0,
    }
}

/// The units a shop sold in a month as first stored: 10 to 99.
fn sold(b: usize, m: usize) -> f64 {
    ((b * 37 + m * 11) % 90 + 10) as f64
}

/// A cube of shops (under `All`), months (under `Year`) and lines, with
/// `wide` more dimensions of one element each: the units stored for every
/// shop and month, `tot` their total with a line that holds nothing, a
/// rate of 2 everywhere (`rated`), and a few stored cells of `sales`, the
/// line the rules work out. The figures stored are kept beside it, by
/// shop and month, for the sums by hand.
struct Tills {
    db: Arc<Database>,
    _dir: tempfile::TempDir,
    shops: usize,
    shop: Vec<u32>,
    month: Vec<u32>,
    tail: Vec<u32>,
    units: Vec<f64>,
    rate: Vec<f64>,
    own: Vec<f64>,
}

impl Tills {
    fn new(shops: usize, wide: usize, rated: bool, rules: &str) -> Tills {
        Tills::with(shops, wide, rated, true, rules)
    }

    /// (`own`: with the few stored cells of `sales`.)
    fn with(shops: usize, wide: usize, rated: bool, own: bool, rules: &str) -> Tills {
        let dir = tempfile::tempdir().unwrap();
        let mut c = DatabaseConfig::in_dir("Tills", dir.path());
        c.storage.sync_mode = SyncMode::Never;
        let db = Database::open(c).unwrap();
        let extra: Vec<String> = (0..wide).map(|x| format!("Tag{x}")).collect();
        let mut ops = vec![
            Op::CreateDimension { name: "Shop".into() },
            Op::CreateDimension { name: "Month".into() },
            Op::CreateDimension { name: "Line".into() },
            add("Shop", "All", ElementType::Consolidated),
            add("Month", "Year", ElementType::Consolidated),
            Op::CreateUser { name: "ann".into(), friendly_name: None, password_hash: None, enabled: true },
        ];
        for b in 0..shops {
            ops.push(add("Shop", &format!("s{b}"), ElementType::Numeric));
            ops.push(edge("Shop", "All", &format!("s{b}")));
        }
        for m in 1..=MONTHS {
            ops.push(add("Month", &format!("m{m}"), ElementType::Numeric));
            ops.push(edge("Month", "Year", &format!("m{m}")));
        }
        for l in ["units", "spare", "base", "rate", "sales"] {
            ops.push(add("Line", l, ElementType::Numeric));
        }
        ops.push(add("Line", "tot", ElementType::Consolidated));
        ops.push(edge("Line", "tot", "units"));
        ops.push(edge("Line", "tot", "spare"));
        for x in &extra {
            ops.push(Op::CreateDimension { name: x.clone() });
            ops.push(add(x, "only", ElementType::Numeric));
        }
        let dimensions = ["Shop", "Month", "Line"].iter().map(|d| d.to_string()).chain(extra).collect();
        ops.push(Op::CreateCube { name: "Tills".into(), dimensions });
        db.execute(ops).unwrap();
        let at = |names: [&str; 3]| -> Vec<u32> {
            let model = db.model();
            let specs: Vec<ElementSpec> =
                names.iter().copied().chain((0..wide).map(|_| "only")).map(ElementSpec::new).collect();
            model.resolve(model.cube("Tills").unwrap(), &specs).unwrap()
        };
        let shop: Vec<u32> = (0..shops).map(|b| at([&format!("s{b}"), "m1", "units"])[0]).collect();
        let month: Vec<u32> = (1..=MONTHS).map(|m| at(["s0", &format!("m{m}"), "units"])[1]).collect();
        let tail = at(["s0", "m1", "units"])[3..].to_vec();
        let mut t = Tills {
            db,
            _dir: dir,
            shops,
            shop,
            month,
            tail,
            units: vec![0.0; shops * MONTHS],
            rate: vec![0.0; shops * MONTHS],
            own: vec![0.0; shops * MONTHS],
        };
        let mut cells = Vec::new();
        for b in 0..shops {
            for m in 0..MONTHS {
                t.units[b * MONTHS + m] = sold(b, m + 1);
                cells.push(t.cell(b, m, "units", sold(b, m + 1)));
                if rated {
                    t.rate[b * MONTHS + m] = 2.0;
                    cells.push(t.cell(b, m, "rate", 2.0));
                }
                // (A stored figure of the line the rules work out, at a few
                // cells on both sides of the rules' conditions.)
                if own && b % 5 == 0 && m % 4 == 2 {
                    t.own[b * MONTHS + m] = 7.0;
                    cells.push(t.cell(b, m, "sales", 7.0));
                }
            }
        }
        t.db.execute(vec![Op::WriteCells { cube: "Tills".into(), cells }]).unwrap();
        t.db.execute(vec![Op::SetRules { cube: "Tills".into(), rules: Some(rules.into()) }]).unwrap();
        t
    }

    fn line(&self, name: &str) -> u32 {
        let model = self.db.model();
        let specs: Vec<ElementSpec> =
            ["s0", "m1", name].into_iter().chain(self.tail.iter().map(|_| "only")).map(ElementSpec::new).collect();
        model.resolve(model.cube("Tills").unwrap(), &specs).unwrap()[2]
    }

    fn coords(&self, b: usize, m: usize, line: &str) -> Vec<u32> {
        [vec![self.shop[b], self.month[m], self.line(line)], self.tail.clone()].concat()
    }

    fn cell(&self, b: usize, m: usize, line: &str, value: f64) -> CellWrite {
        CellWrite { coords: self.coords(b, m, line), value: value.into() }
    }

    /// Writes a stored figure (of the units or of the rate) and notes it.
    fn write(&mut self, b: usize, m: usize, line: &str, value: f64) {
        self.db
            .execute(vec![Op::WriteCells { cube: "Tills".into(), cells: vec![self.cell(b, m, line, value)] }])
            .unwrap();
        self.note(b, m, line, value);
    }

    fn note(&mut self, b: usize, m: usize, line: &str, value: f64) {
        match line {
            "units" => self.units[b * MONTHS + m] = value,
            "rate" => self.rate[b * MONTHS + m] = value,
            other => panic!("{other} is not written here"),
        }
    }

    /// The total of the sales over every shop and month, through `model`.
    fn total(&self, model: &Model) -> f64 {
        self.total_of(model, "All", "Year", "sales")
    }

    /// The figure at a shop, a month and a line (totals too), through `model`.
    fn total_of(&self, model: &Model, shop: &str, month: &str, line: &str) -> f64 {
        let model_at = |names: [&str; 3]| -> Vec<u32> {
            let specs: Vec<ElementSpec> =
                names.into_iter().chain(self.tail.iter().map(|_| "only")).map(ElementSpec::new).collect();
            model.resolve(model.cube("Tills").unwrap(), &specs).unwrap()
        };
        let at = model_at([shop, month, line]);
        model.read_many(model.cube("Tills").unwrap(), &[at.as_slice()]).unwrap()[0].as_number().unwrap()
    }

    /// The sales of every shop and month, each read as a cell.
    fn leaves(&self, model: &Model) -> Vec<f64> {
        let sales = self.line("sales");
        let coords: Vec<Vec<u32>> = (0..self.shops)
            .flat_map(|b| (0..MONTHS).map(move |m| (b, m)))
            .map(|(b, m)| [vec![self.shop[b], self.month[m], sales], self.tail.clone()].concat())
            .collect();
        let refs: Vec<&[u32]> = coords.iter().map(Vec::as_slice).collect();
        model.read_many(model.cube("Tills").unwrap(), &refs).unwrap().iter().map(|v| v.as_number().unwrap()).collect()
    }

    /// The total read first (nothing worked out before it), the leaves one
    /// by one, and the total afresh with nothing kept, against the figures
    /// `by_hand` gives from (units, rate, the sales cell's own stored
    /// figure) at each shop and month.
    fn check(&self, model: &Model, what: &str, by_hand: fn(f64, f64, f64) -> f64) {
        let want: Vec<f64> =
            (0..self.shops * MONTHS).map(|i| by_hand(self.units[i], self.rate[i], self.own[i])).collect();
        self.check_against(model, what, &want);
    }

    /// The same against the sales given for every shop and month.
    fn check_against(&self, model: &Model, what: &str, want: &[f64]) {
        // (Whole numbers: their sum is exact in any order.)
        let sum: f64 = want.iter().sum();
        let drop = || model.cubes().for_each(|c| c.drop_kept());
        drop();
        assert_eq!(self.total(model), sum, "{what}: the total, read first");
        assert_eq!(self.leaves(model), want, "{what}: the leaves");
        assert_eq!(self.total(model), sum, "{what}: the total after its leaves");
        {
            let _none = tuning::hold(&tuning::KEPT_LEAVES_BYTES, 0);
            drop();
            assert_eq!(self.total(model), sum, "{what}: the total afresh, no leaf kept");
            drop();
        }
    }
}

type ByHand = fn(f64, f64, f64) -> f64;

/// `IF(x > 50, x * 2, STET)`: twice the units over 50, the stored figure
/// otherwise.
const DOUBLED_OVER_50: ByHand = |units, _, own| if units > 50.0 { units * 2.0 } else { own };
/// `IF(x > 50, STET, x * 2)`.
const DOUBLED_TO_50: ByHand = |units, _, own| if units > 50.0 { own } else { units * 2.0 };

/// A rule that leaves the cell as stored where its condition fails, read
/// over a total with one child holding data, over a leaf another rule
/// leaves as stored, and over a plain stored leaf: the stored figure of
/// the cell itself is what the cell gives there, never the figure of the
/// cell the rule read.
#[test]
fn a_rule_falling_through_gives_the_cells_own_stored_figure() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let shapes: [(&str, &str, ByHand); 9] = [
        ("STET over a total", "['sales'] = N: IF(['tot'] > 50, ['tot'] * 2, STET);", DOUBLED_OVER_50),
        ("CONTINUE over a total", "['sales'] = N: IF(['tot'] > 50, ['tot'] * 2, CONTINUE);", DOUBLED_OVER_50),
        ("STET first over a total", "['sales'] = N: IF(['tot'] > 50, STET, ['tot'] * 2);", DOUBLED_TO_50),
        ("CONTINUE first over a total", "['sales'] = N: IF(['tot'] > 50, CONTINUE, ['tot'] * 2);", DOUBLED_TO_50),
        (
            "a source left as stored by a rule",
            "['units'] = N: STET;\n['sales'] = N: IF(['units'] > 50, ['units'] * 2, STET);",
            DOUBLED_OVER_50,
        ),
        (
            "a source with a rule that adds nothing",
            "['units'] = N: IF(['base'] > 0, ['base'], STET);\n['sales'] = N: IF(['units'] > 50, ['units'] * 2, STET);",
            DOUBLED_OVER_50,
        ),
        ("a plain source", "['sales'] = N: IF(['units'] > 50, ['units'] * 2, STET);", DOUBLED_OVER_50),
        ("a plain source, STET first", "['sales'] = N: IF(['units'] <= 50, STET, ['units'] * 2);", DOUBLED_OVER_50),
        (
            "zero where not",
            "['sales'] = N: IF(['tot'] > 50, STET, 0);",
            |units, _, own| if units > 50.0 { own } else { 0.0 },
        ),
    ];
    for (what, rules, by_hand) in shapes {
        let t = Tills::new(40, 0, false, rules);
        t.check(&t.db.model(), what, by_hand);
    }
}

/// Stored figures written between totals: one value to another, a value to
/// zero, zero to a value, and a figure another reference reads; each total
/// after it worked out from what is stored then, with the leaves kept
/// before and with none.
#[test]
fn totals_follow_the_figures_written_between_them() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let shapes: [(&str, &str, bool, ByHand); 6] = [
        ("a line named twice", "['sales'] = N: ['base', 'units'] * 3;", false, |units, _, _| units * 3.0),
        ("a condition", "['sales'] = N: IF(['units'] > 50, ['units'] * 2, STET);", false, DOUBLED_OVER_50),
        ("a condition over a total", "['sales'] = N: IF(['tot'] > 50, ['tot'] * 2, STET);", false, DOUBLED_OVER_50),
        ("a product", "['sales'] = N: ['units'] * ['rate'];", true, |units, rate, _| units * rate),
        ("a multiple", "['sales'] = N: ['units'] * 3;", false, |units, _, _| units * 3.0),
        (
            "a source left as stored by a rule",
            "['units'] = N: STET;\n['sales'] = N: IF(['units'] > 50, ['units'] * 2, STET);",
            false,
            DOUBLED_OVER_50,
        ),
    ];
    for (what, rules, rated, by_hand) in shapes {
        let mut t = Tills::new(40, 0, rated, rules);
        let check = |t: &Tills, step: &str| t.check(&t.db.model(), &format!("{what}, {step}"), by_hand);
        check(&t, "first");
        // (Shop 3 in month 4 sold 75, shop 7 in month 9 sold 98, shop 2 in
        // month 2 sold 16: both sides of 50.)
        t.write(3, 3, "units", sold(3, 4) + 100.0);
        check(&t, "one value to another");
        t.write(3, 3, "units", 20.0);
        check(&t, "to the other side of the condition");
        t.write(3, 3, "units", 0.0);
        check(&t, "a value to zero");
        t.write(7, 8, "units", 0.0);
        t.write(2, 1, "units", 77.0);
        check(&t, "another to zero, another across the condition");
        t.write(3, 3, "units", 51.0);
        check(&t, "zero to a value");
        if rated {
            t.write(1, 0, "rate", 5.0);
            check(&t, "a rate changed");
            t.write(1, 0, "rate", 0.0);
            check(&t, "a rate to zero");
            t.write(1, 0, "rate", 3.0);
            check(&t, "a rate from zero");
        }
    }
}

/// A sandbox and a transaction read their own figures (a value changed, a
/// value set to zero, a zero given a value) and the base data its own,
/// before and after each other's reads.
#[test]
fn sandbox_and_transaction_totals_are_their_own() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for (what, rules) in [
        ("over a total", "['sales'] = N: IF(['tot'] > 50, ['tot'] * 2, STET);"),
        ("over a leaf", "['sales'] = N: IF(['units'] > 50, ['units'] * 2, STET);"),
    ] {
        let mut t = Tills::new(40, 0, false, rules);
        t.write(9, 9, "units", 0.0);
        t.check(&t.db.model(), &format!("{what}: the base data"), DOUBLED_OVER_50);
        let base = t.units.clone();
        let changes = [(3usize, 3usize, sold(3, 4) + 100.0), (7, 8, 0.0), (9, 9, 64.0), (2, 1, 12.0)];
        // The sandbox.
        let mut ops = vec![Op::CreateSandbox { owner: "ann".into(), name: "Draft".into() }];
        for (b, m, v) in changes {
            ops.push(Op::SandboxWrite {
                owner: "ann".into(),
                name: "Draft".into(),
                cube: "Tills".into(),
                cells: vec![t.cell(b, m, "units", v)],
            });
        }
        t.db.execute(ops).unwrap();
        let model = t.db.model();
        let view = model.sandbox("ann", "Draft").unwrap().view(&model);
        for (b, m, v) in changes {
            t.note(b, m, "units", v);
        }
        t.check(&view, &format!("{what}: the sandbox"), DOUBLED_OVER_50);
        let changed = std::mem::replace(&mut t.units, base.clone());
        t.check(&model, &format!("{what}: the base data after the sandbox's reads"), DOUBLED_OVER_50);
        // (Without a cache dropped between them: the base data's total,
        // then the sandbox's, then the base data's again.)
        let base_total = t.total(&model);
        let sandbox_total = t.total(&view);
        assert_ne!(base_total, sandbox_total, "{what}");
        assert_eq!(t.total(&model), base_total, "{what}");
        // The transaction: the same figures, then committed.
        let mut tx = t.db.begin();
        for (b, m, v) in changes {
            tx.write_one("Tills", t.coords(b, m, "units"), v.into(), false).unwrap();
        }
        let inside = tx.model();
        assert_eq!(t.total(&inside), sandbox_total, "{what}: inside the transaction");
        assert_eq!(t.total(&t.db.model()), base_total, "{what}: outside the transaction");
        t.units = changed.clone();
        t.check(&inside, &format!("{what}: the transaction"), DOUBLED_OVER_50);
        t.units = base;
        t.check(&t.db.model(), &format!("{what}: the base data during the transaction"), DOUBLED_OVER_50);
        tx.commit().unwrap();
        t.units = changed;
        t.check(&t.db.model(), &format!("{what}: after the commit"), DOUBLED_OVER_50);
        assert_eq!(t.total(&t.db.model()), sandbox_total, "{what}");
    }
}

/// The same over cubes of six dimensions with stored cells enough for
/// their listings to be kept packed: 48,000, listed in one pass and packed
/// in the bits of the ids listed, and 144,000, listed in parts in the bits
/// the store gives each position. Without stored cells of the line worked
/// out, its element takes more bits than the stored lines do at their
/// position: the smaller listing is mapped with its fields moved.
#[test]
fn totals_over_packed_listings_are_the_hand_sums() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for (what, rules, rated, by_hand) in [
        ("a condition over a total", "['sales'] = N: IF(['tot'] > 50, ['tot'] * 2, STET);", false, DOUBLED_OVER_50),
        ("a product", "['sales'] = N: ['units'] * ['rate'];", true, (|units, rate, _| units * rate) as ByHand),
        // (A reference that names a dimension twice reads the last named.)
        ("a line named twice", "['sales'] = N: ['base', 'units'] * 3;", false, |units, _, _| units * 3.0),
    ] {
        for (shops, own) in [(4_000, false), (4_000, true), (12_000, true)] {
            let mut t = Tills::with(shops, 3, rated, own, rules);
            t.check(&t.db.model(), what, by_hand);
            t.write(3, 3, "units", sold(3, 4) + 100.0);
            t.write(7, 8, "units", 0.0);
            t.check(&t.db.model(), &format!("{what}, after writes"), by_hand);
        }
    }
}

/// One month worked out from the year's total of another line: the units
/// of a shop's twelve months all map onto its one cell of that month, so
/// the mapped cells come twelve times each and out of order, and are
/// listed once each, in order. Over three dimensions (listed flat) and six
/// (packed, with fields moved and in the store's bits), first and after
/// writes; the other months give what is stored.
#[test]
fn a_month_read_from_the_years_total_is_worked_out_once_a_shop() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for (shops, wide, own) in [(40, 0, true), (4_000, 3, false), (4_000, 3, true), (12_000, 3, true)] {
        let mut t = Tills::with(shops, wide, false, own, "['sales', 'm1'] = N: ['units', 'Year'];");
        let check = |t: &Tills, step: &str| {
            let want: Vec<f64> = (0..shops * MONTHS)
                .map(|i| if i % MONTHS == 0 { t.units[i..i + MONTHS].iter().sum() } else { t.own[i] })
                .collect();
            t.check_against(&t.db.model(), &format!("{shops} shops, {wide} wide, {step}"), &want);
        };
        check(&t, "first");
        t.write(3, 3, "units", sold(3, 4) + 100.0);
        t.write(7, 8, "units", 0.0);
        check(&t, "after writes");
        // (A shop with nothing left in any month but one.)
        for m in 1..MONTHS {
            t.write(5, m, "units", 0.0);
        }
        check(&t, "a shop of one month");
    }
}
