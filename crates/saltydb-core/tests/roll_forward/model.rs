//! Balances carried forward period by period, built in any order of their
//! dimensions, with what each cell must hold worked out here in plain Rust
//! (a loop over the leaves, nothing of the engine's), so that every total
//! the engine gives can be compared with the sum of its leaves exactly.
//! Every value is a multiple of a power of two small enough that sums come
//! out the same in any order: a difference in the last digit is a fault.

#![allow(dead_code)]

use saltydb_core::config::SyncMode;
use saltydb_core::rules::{stats, tuning};
use saltydb_core::{CellValue, CellWrite, Database, DatabaseConfig, ElementSpec, ElementType, Op};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

/// The tests of a file one at a time: the kernel settings they hold are
/// the process's.
pub fn serial() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum D {
    Item,
    Period,
    Version,
    Measure,
    Region,
    Channel,
}

impl D {
    pub fn name(self) -> &'static str {
        match self {
            D::Item => "Item",
            D::Period => "Period",
            D::Version => "Version",
            D::Measure => "Measure",
            D::Region => "Region",
            D::Channel => "Channel",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rules {
    /// Opening is last period's Closing; Closing is Opening plus Flow.
    Classic,
    /// Opening is last period's Alt; Alt is last period's Opening plus Flow.
    Alternating,
    /// Classic, with Flow a rule reading the total over every lane of a
    /// movements cube.
    ThroughTotal,
    /// Actual carried forward; Plan carried forward from Actual's and half
    /// its own last Closing; Closing adds last period's Side, which is last
    /// period's Closing where a stored Flag is set.
    Versions,
    /// Classic, Opening also taking half of item i0's last Closing.
    LiteralItem,
    /// Opening is last period's Closing and half of the item before's
    /// Closing this period (stepped along two dimensions).
    TwoSteps,
    /// No measure (Period and Item): each period one more than the last.
    Counter,
}

pub const MEASURES: [&str; 6] = ["Opening", "Flow", "Closing", "Alt", "Side", "Flag"];

#[derive(Clone, Debug)]
pub struct Shape {
    pub order: Vec<D>,
    pub items: usize,
    pub periods: usize,
    pub regions: usize,
    pub channels: usize,
    /// Leaves with a stored Flow, in percent.
    pub density: u64,
    pub seed: u64,
}

impl Shape {
    pub fn new(order: &[D], items: usize, periods: usize) -> Shape {
        Shape { order: order.to_vec(), items, periods, regions: 2, channels: 2, density: 60, seed: 7 }
    }

    pub fn has(&self, d: D) -> bool {
        self.order.contains(&d)
    }

    pub fn pos(&self, d: D) -> Option<usize> {
        self.order.iter().position(|x| *x == d)
    }

    fn count(&self, d: D) -> usize {
        if !self.has(d) {
            return 1;
        }
        match d {
            D::Item => self.items,
            D::Period => self.periods,
            D::Version => 2,
            D::Measure => 1,
            D::Region => self.regions,
            D::Channel => self.channels,
        }
    }
}

/// A leaf, by element index per dimension (0 where the cube has none).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
pub struct L {
    pub i: usize,
    pub p: usize,
    pub v: usize,
    pub r: usize,
    pub c: usize,
}

fn mix(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^ (x >> 33)
}

fn leaf_hash(seed: u64, l: L, salt: u64) -> u64 {
    mix(seed
        ^ mix(salt ^ mix((l.i as u64) << 40 ^ (l.p as u64) << 20 ^ (l.v as u64) << 12 ^ (l.r as u64) << 6 ^ l.c as u64)))
}

pub struct Model {
    pub db: std::sync::Arc<Database>,
    _dir: tempfile::TempDir,
    pub shape: Shape,
    pub rules: Rules,
    pub flows: HashMap<L, f64>,
    pub flags: HashMap<L, f64>,
    /// Movements by (item, period, lane).
    pub moves: HashMap<(usize, usize, usize), f64>,
    memo: std::cell::RefCell<HashMap<(L, usize), f64>>,
}

pub const LANES: usize = 3;

impl Model {
    pub fn build(shape: &Shape, rules: Rules) -> Model {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = DatabaseConfig::in_dir("Carry", dir.path());
        cfg.storage.sync_mode = SyncMode::Never;
        let db = Database::open(cfg).unwrap();
        let mut m = Model {
            db,
            _dir: dir,
            shape: shape.clone(),
            rules,
            flows: HashMap::new(),
            flags: HashMap::new(),
            moves: HashMap::new(),
            memo: Default::default(),
        };
        m.define();
        m.load();
        m
    }

    fn define(&self) {
        let s = &self.shape;
        let add = |d: &str, n: &str, t: ElementType| Op::AddElement {
            dimension: d.into(),
            hierarchy: String::new(),
            name: n.into(),
            element_type: t,
        };
        let edge = |d: &str, p: &str, c: &str| Op::AddEdge {
            dimension: d.into(),
            hierarchy: String::new(),
            parent: p.into(),
            child: c.into(),
            weight: 1.0,
        };
        let mut ops = Vec::new();
        // (The leaves first: the first period's index is 1.)
        for d in &s.order {
            ops.push(Op::CreateDimension { name: d.name().into() });
            match d {
                D::Item => {
                    for i in 0..s.items {
                        ops.push(add("Item", &format!("i{i}"), ElementType::Numeric));
                    }
                    ops.push(add("Item", "All Item", ElementType::Consolidated));
                    ops.push(add("Item", "Some Item", ElementType::Consolidated));
                    for i in 0..s.items {
                        ops.push(edge("Item", "All Item", &format!("i{i}")));
                        if i % 2 == 0 {
                            ops.push(edge("Item", "Some Item", &format!("i{i}")));
                        }
                    }
                }
                D::Period => {
                    for p in 0..s.periods {
                        ops.push(add("Period", &format!("p{p}"), ElementType::Numeric));
                    }
                    ops.push(add("Period", "All Period", ElementType::Consolidated));
                    ops.push(add("Period", "H1", ElementType::Consolidated));
                    for p in 0..s.periods {
                        ops.push(edge("Period", "All Period", &format!("p{p}")));
                        if p < self.half() {
                            ops.push(edge("Period", "H1", &format!("p{p}")));
                        }
                    }
                }
                D::Version => {
                    ops.push(add("Version", "Actual", ElementType::Numeric));
                    ops.push(add("Version", "Plan", ElementType::Numeric));
                    ops.push(add("Version", "Both", ElementType::Consolidated));
                    ops.push(edge("Version", "Both", "Actual"));
                    ops.push(edge("Version", "Both", "Plan"));
                }
                D::Measure => {
                    for m in MEASURES {
                        ops.push(add("Measure", m, ElementType::Numeric));
                    }
                }
                D::Region | D::Channel => {
                    let (name, n, tag) =
                        if *d == D::Region { ("Region", s.regions, "r") } else { ("Channel", s.channels, "c") };
                    for k in 0..n {
                        ops.push(add(name, &format!("{tag}{k}"), ElementType::Numeric));
                    }
                    ops.push(add(name, &format!("All {name}"), ElementType::Consolidated));
                    for k in 0..n {
                        ops.push(edge(name, &format!("All {name}"), &format!("{tag}{k}")));
                    }
                }
            }
        }
        ops.push(Op::CreateCube { name: "Bal".into(), dimensions: s.order.iter().map(|d| d.name().into()).collect() });
        if self.rules == Rules::ThroughTotal {
            ops.push(Op::CreateDimension { name: "Lane".into() });
            for k in 0..LANES {
                ops.push(add("Lane", &format!("l{k}"), ElementType::Numeric));
            }
            ops.push(add("Lane", "All Lane", ElementType::Consolidated));
            for k in 0..LANES {
                ops.push(edge("Lane", "All Lane", &format!("l{k}")));
            }
            let mut dims: Vec<String> = Vec::new();
            if s.has(D::Item) {
                dims.push("Item".into());
            }
            dims.push("Period".into());
            dims.push("Lane".into());
            ops.push(Op::CreateCube { name: "Mov".into(), dimensions: dims });
        }
        self.db.execute(ops).unwrap();
        self.db.execute(vec![Op::SetRules { cube: "Bal".into(), rules: Some(self.rule_text()) }]).unwrap();
    }

    pub fn half(&self) -> usize {
        (self.shape.periods / 2).max(1)
    }

    /// A `DB('Bal', ...)` reading last period's `measure`, with the given
    /// arguments in place of the cell's own.
    pub fn db(&self, measure: &str, at: &[(D, &str)]) -> String {
        let args: Vec<String> = self
            .shape
            .order
            .iter()
            .map(|d| {
                if let Some((_, a)) = at.iter().find(|(x, _)| x == d) {
                    return a.to_string();
                }
                match d {
                    D::Period => "DIMNM('Period', DIMIX('Period', !Period) - 1)".into(),
                    D::Measure => format!("'{measure}'"),
                    d => format!("!{}", d.name()),
                }
            })
            .collect();
        format!("DB('Bal', {})", args.join(", "))
    }

    pub fn rule_text(&self) -> String {
        let first = "DIMIX('Period', !Period) = 1";
        let prev = |m: &str| self.db(m, &[]);
        match self.rules {
            Rules::Counter => format!("[] = N: IF({first}, 1, {} + 1);", self.db("", &[])),
            Rules::Classic | Rules::ThroughTotal => {
                let mut t = format!(
                    "['Opening'] = N: IF({first}, 0, {});\n['Closing'] = N: ['Opening'] + ['Flow'];\n",
                    prev("Closing")
                );
                if self.rules == Rules::ThroughTotal {
                    let item = if self.shape.has(D::Item) { "!Item, " } else { "" };
                    t.push_str(&format!("['Flow'] = N: DB('Mov', {item}!Period, 'All Lane');\n"));
                }
                t
            }
            Rules::Alternating => format!(
                "['Opening'] = N: IF({first}, 0, {});\n['Alt'] = N: IF({first}, 0, {}) + ['Flow'];\n",
                prev("Alt"),
                prev("Opening")
            ),
            Rules::Versions => format!(
                "['Actual', 'Opening'] = N: IF({first}, 0, {});\n\
                 ['Plan', 'Opening'] = N: IF({first}, 0, {} + {} * 0.5);\n\
                 ['Closing'] = N: ['Opening'] + ['Flow'] + IF({first}, 0, {});\n\
                 ['Side'] = N: IF(['Flag'] > 0, IF({first}, 0, {}), 0);\n",
                self.db("Closing", &[(D::Version, "'Actual'")]),
                self.db("Closing", &[(D::Version, "'Actual'")]),
                self.db("Closing", &[(D::Version, "'Plan'")]),
                prev("Side"),
                prev("Closing"),
            ),
            Rules::LiteralItem => format!(
                "['Opening'] = N: IF({first}, 0, {} + {} * 0.5);\n['Closing'] = N: ['Opening'] + ['Flow'];\n",
                prev("Closing"),
                self.db("Closing", &[(D::Item, "'i0'")]),
            ),
            Rules::TwoSteps => format!(
                "['Opening'] = N: IF({first}, 0, {}) + IF(DIMIX('Item', !Item) = 1, 0, {} * 0.5);\n\
                 ['Closing'] = N: ['Opening'] + ['Flow'];\n",
                prev("Closing"),
                self.db("Closing", &[(D::Item, "DIMNM('Item', DIMIX('Item', !Item) - 1)"), (D::Period, "!Period")]),
            ),
        }
    }

    /// Every leaf of the cube, measures apart.
    pub fn leaves(&self) -> Vec<L> {
        let s = &self.shape;
        let mut out = Vec::new();
        for i in 0..s.count(D::Item) {
            for p in 0..s.count(D::Period) {
                for v in 0..s.count(D::Version) {
                    for r in 0..s.count(D::Region) {
                        for c in 0..s.count(D::Channel) {
                            out.push(L { i, p, v, r, c });
                        }
                    }
                }
            }
        }
        out
    }

    fn load(&mut self) {
        let s = self.shape.clone();
        for l in self.leaves() {
            let h = leaf_hash(s.seed, l, 1);
            if h % 100 < s.density {
                let v = ((h >> 8) % 9) as f64 * 0.5 - 2.0;
                if v != 0.0 && self.rules != Rules::ThroughTotal && self.rules != Rules::Counter {
                    self.flows.insert(l, v);
                }
            }
            if self.rules == Rules::Versions && leaf_hash(s.seed, l, 2).is_multiple_of(3) {
                self.flags.insert(l, 1.0);
            }
        }
        if self.rules == Rules::ThroughTotal {
            for i in 0..s.count(D::Item) {
                for p in 0..s.periods {
                    for k in 0..LANES {
                        let h = leaf_hash(s.seed, L { i, p, c: k, ..L::default() }, 3);
                        if h % 100 < s.density {
                            self.moves.insert((i, p, k), ((h >> 8) % 5 + 1) as f64 * 0.25);
                        }
                    }
                }
            }
        }
        let mut cells = Vec::new();
        for (l, v) in self.flows.iter() {
            cells.push(self.write_of(*l, "Flow", *v));
        }
        for (l, v) in self.flags.iter() {
            cells.push(self.write_of(*l, "Flag", *v));
        }
        if !cells.is_empty() {
            self.db.execute(vec![Op::WriteCells { cube: "Bal".into(), cells }]).unwrap();
        }
        if !self.moves.is_empty() {
            let model = self.db.model();
            let cube = model.cube("Mov").unwrap();
            let cells = self
                .moves
                .iter()
                .map(|((i, p, k), v)| {
                    let mut names = Vec::new();
                    if self.shape.has(D::Item) {
                        names.push(format!("i{i}"));
                    }
                    names.push(format!("p{p}"));
                    names.push(format!("l{k}"));
                    let specs: Vec<ElementSpec> = names.iter().map(ElementSpec::new).collect();
                    CellWrite { coords: model.resolve(cube, &specs).unwrap(), value: (*v).into() }
                })
                .collect();
            self.db.execute(vec![Op::WriteCells { cube: "Mov".into(), cells }]).unwrap();
        }
    }

    pub fn names_of(&self, l: L, measure: &str) -> Vec<String> {
        self.shape
            .order
            .iter()
            .map(|d| match d {
                D::Item => format!("i{}", l.i),
                D::Period => format!("p{}", l.p),
                D::Version => ["Actual", "Plan"][l.v].to_string(),
                D::Measure => measure.to_string(),
                D::Region => format!("r{}", l.r),
                D::Channel => format!("c{}", l.c),
            })
            .collect()
    }

    fn write_of(&self, l: L, measure: &str, v: f64) -> CellWrite {
        let model = self.db.model();
        let cube = model.cube("Bal").unwrap();
        let names = self.names_of(l, measure);
        let specs: Vec<ElementSpec> = names.iter().map(ElementSpec::new).collect();
        CellWrite { coords: model.resolve(cube, &specs).unwrap(), value: v.into() }
    }

    /// Writes a stored Flow (or a movement where Flow is a rule) and keeps
    /// the reference in step.
    pub fn write_flow(&mut self, l: L, v: f64) {
        self.memo.borrow_mut().clear();
        if self.rules == Rules::ThroughTotal {
            self.moves.insert((l.i, l.p, l.c % LANES), v);
            let model = self.db.model();
            let cube = model.cube("Mov").unwrap();
            let mut names = Vec::new();
            if self.shape.has(D::Item) {
                names.push(format!("i{}", l.i));
            }
            names.push(format!("p{}", l.p));
            names.push(format!("l{}", l.c % LANES));
            let specs: Vec<ElementSpec> = names.iter().map(ElementSpec::new).collect();
            let cell = CellWrite { coords: model.resolve(cube, &specs).unwrap(), value: v.into() };
            self.db.execute(vec![Op::WriteCells { cube: "Mov".into(), cells: vec![cell] }]).unwrap();
            return;
        }
        self.flows.insert(l, v);
        let cell = self.write_of(l, "Flow", v);
        self.db.execute(vec![Op::WriteCells { cube: "Bal".into(), cells: vec![cell] }]).unwrap();
    }

    /// Writes a stored cell of any measure (the reference does not follow).
    /// A stored cell to write (see `write_stored`; several in one go).
    pub fn stored(&self, l: L, measure: &str, v: f64) -> CellWrite {
        self.write_of(l, measure, v)
    }

    pub fn write_stored(&mut self, l: L, measure: &str, v: f64) {
        let cell = self.write_of(l, measure, v);
        self.db.execute(vec![Op::WriteCells { cube: "Bal".into(), cells: vec![cell] }]).unwrap();
    }

    fn flow(&self, l: L) -> f64 {
        match self.rules {
            Rules::ThroughTotal => (0..LANES).map(|k| self.moves.get(&(l.i, l.p, k)).copied().unwrap_or(0.0)).sum(),
            _ => self.flows.get(&l).copied().unwrap_or(0.0),
        }
    }

    /// What a leaf must hold, worked out from the stored cells alone.
    pub fn expected(&self, l: L, measure: &str) -> f64 {
        let m = MEASURES.iter().position(|x| *x == measure).unwrap_or(0);
        self.value(l, m)
    }

    fn value(&self, l: L, m: usize) -> f64 {
        if let Some(v) = self.memo.borrow().get(&(l, m)) {
            return *v;
        }
        let prev = |l: L| L { p: l.p - 1, ..l };
        let first = l.p == 0;
        let (opening, flow, closing, alt, side, flag) = (0, 1, 2, 3, 4, 5);
        let v = match self.rules {
            Rules::Counter => (l.p + 1) as f64,
            _ if m == flow => self.flow(l),
            _ if m == flag => self.flags.get(&l).copied().unwrap_or(0.0),
            Rules::Classic | Rules::ThroughTotal => match m {
                _ if m == opening => {
                    if first {
                        0.0
                    } else {
                        self.value(prev(l), closing)
                    }
                }
                _ if m == closing => self.value(l, opening) + self.value(l, flow),
                _ => 0.0,
            },
            Rules::Alternating => match m {
                _ if m == opening => {
                    if first {
                        0.0
                    } else {
                        self.value(prev(l), alt)
                    }
                }
                _ if m == alt => (if first { 0.0 } else { self.value(prev(l), opening) }) + self.value(l, flow),
                _ => 0.0,
            },
            Rules::Versions => match m {
                _ if m == opening => {
                    if first {
                        0.0
                    } else if l.v == 0 {
                        self.value(L { v: 0, ..prev(l) }, closing)
                    } else {
                        self.value(L { v: 0, ..prev(l) }, closing) + self.value(L { v: 1, ..prev(l) }, closing) * 0.5
                    }
                }
                _ if m == closing => {
                    self.value(l, opening) + self.value(l, flow) + if first { 0.0 } else { self.value(prev(l), side) }
                }
                _ if m == side && self.value(l, flag) > 0.0 && !first => self.value(prev(l), closing),
                _ => 0.0,
            },
            Rules::LiteralItem => match m {
                _ if m == opening => {
                    if first {
                        0.0
                    } else {
                        self.value(prev(l), closing) + self.value(L { i: 0, ..prev(l) }, closing) * 0.5
                    }
                }
                _ if m == closing => self.value(l, opening) + self.value(l, flow),
                _ => 0.0,
            },
            Rules::TwoSteps => match m {
                _ if m == opening => {
                    (if first { 0.0 } else { self.value(prev(l), closing) })
                        + if l.i == 0 { 0.0 } else { self.value(L { i: l.i - 1, ..l }, closing) * 0.5 }
                }
                _ if m == closing => self.value(l, opening) + self.value(l, flow),
                _ => 0.0,
            },
        };
        self.memo.borrow_mut().insert((l, m), v);
        v
    }

    /// The leaves under the elements named per dimension (missing: the
    /// dimension's total, or Actual).
    pub fn under(&self, at: &[(D, &str)]) -> Vec<L> {
        let s = &self.shape;
        let pick = |d: D| at.iter().find(|(x, _)| *x == d).map(|(_, n)| *n);
        let range = |d: D, n: usize, tag: &str| -> Vec<usize> {
            match pick(d) {
                None => (0..n).collect(),
                Some(name) if name.starts_with("All") => (0..n).collect(),
                Some("Some Item") => (0..n).filter(|i| i % 2 == 0).collect(),
                Some("H1") => (0..self.half().min(n)).collect(),
                Some(name) => vec![name.strip_prefix(tag).unwrap().parse().unwrap()],
            }
        };
        let items = if s.has(D::Item) { range(D::Item, s.items, "i") } else { vec![0] };
        let periods = if s.has(D::Period) { range(D::Period, s.periods, "p") } else { vec![0] };
        let versions: Vec<usize> = match (s.has(D::Version), pick(D::Version)) {
            (false, _) => vec![0],
            (true, Some("Both")) => vec![0, 1],
            (true, Some("Plan")) => vec![1],
            (true, _) => vec![0],
        };
        let regions = if s.has(D::Region) { range(D::Region, s.regions, "r") } else { vec![0] };
        let channels = if s.has(D::Channel) { range(D::Channel, s.channels, "c") } else { vec![0] };
        let mut out = Vec::new();
        for &i in &items {
            for &p in &periods {
                for &v in &versions {
                    for &r in &regions {
                        for &c in &channels {
                            out.push(L { i, p, v, r, c });
                        }
                    }
                }
            }
        }
        out
    }

    /// The names of a cell (missing dimensions: their total, or Actual).
    pub fn cell(&self, measure: &str, at: &[(D, &str)]) -> Vec<String> {
        self.shape
            .order
            .iter()
            .map(|d| {
                if let Some((_, n)) = at.iter().find(|(x, _)| x == d) {
                    return n.to_string();
                }
                match d {
                    D::Measure => measure.to_string(),
                    D::Version => "Actual".to_string(),
                    d => format!("All {}", d.name()),
                }
            })
            .collect()
    }

    /// What a cell must hold: the sum of the leaves under it.
    pub fn sum(&self, measure: &str, at: &[(D, &str)]) -> f64 {
        self.under(at).into_iter().map(|l| self.expected(l, measure)).sum()
    }

    /// Cells read together (as a query reads them: one slice).
    pub fn read(&self, cells: &[Vec<String>]) -> Vec<f64> {
        let model = self.db.model();
        let cube = model.cube("Bal").unwrap();
        let coords: Vec<Vec<u32>> = cells
            .iter()
            .map(|names| {
                let specs: Vec<ElementSpec> = names.iter().map(ElementSpec::new).collect();
                model.resolve(cube, &specs).unwrap()
            })
            .collect();
        let refs: Vec<&[u32]> = coords.iter().map(Vec::as_slice).collect();
        model.read_many(cube, &refs).unwrap().into_iter().map(number).collect()
    }

    /// A cell read alone.
    pub fn read_one(&self, names: &[String]) -> f64 {
        let specs: Vec<ElementSpec> = names.iter().map(ElementSpec::new).collect();
        number(self.db.read_cell("Bal", &specs).unwrap())
    }

    /// The measures the rules give.
    pub fn ruled(&self) -> Vec<&'static str> {
        match self.rules {
            Rules::Counter => vec![""],
            Rules::Classic | Rules::LiteralItem | Rules::TwoSteps => vec!["Opening", "Closing", "Flow"],
            Rules::ThroughTotal => vec!["Opening", "Closing", "Flow"],
            Rules::Alternating => vec!["Opening", "Alt"],
            Rules::Versions => vec!["Opening", "Closing", "Side"],
        }
    }

    /// Totals of every kind: the whole cube, each of three periods over
    /// every item, the even items, the first half, the first and last
    /// items over every period, both versions, Plan, one region.
    pub fn totals(&self) -> Vec<(String, Vec<(D, String)>)> {
        let s = &self.shape;
        let mut picks: Vec<Vec<(D, String)>> = vec![vec![]];
        if s.has(D::Period) {
            for p in [0, s.periods / 2, s.periods - 1] {
                picks.push(vec![(D::Period, format!("p{p}"))]);
            }
            picks.push(vec![(D::Period, "H1".into())]);
        }
        if s.has(D::Item) {
            picks.push(vec![(D::Item, "Some Item".into())]);
            picks.push(vec![(D::Item, "i0".into())]);
            picks.push(vec![(D::Item, format!("i{}", s.items - 1))]);
            picks.push(vec![(D::Item, format!("i{}", s.items - 1)), (D::Period, "H1".into())]);
        }
        if s.has(D::Version) {
            picks.push(vec![(D::Version, "Both".into())]);
            picks.push(vec![(D::Version, "Plan".into())]);
        }
        if s.has(D::Region) {
            picks.push(vec![(D::Region, "r0".into())]);
        }
        let mut out = Vec::new();
        for m in self.ruled() {
            for p in &picks {
                out.push((m.to_string(), p.clone()));
            }
        }
        out
    }

    /// Reads every total of `totals` (together, or one by one) and up to
    /// `leaves` leaves, and checks each against its sum worked out here.
    /// Returns how many cells were checked.
    pub fn check(&self, together: bool, leaves: usize, what: &str) -> usize {
        let totals = self.totals();
        let cells: Vec<Vec<String>> = totals
            .iter()
            .map(|(m, p)| {
                let at: Vec<(D, &str)> = p.iter().map(|(d, n)| (*d, n.as_str())).collect();
                self.cell(m, &at)
            })
            .collect();
        let got: Vec<f64> = if together { self.read(&cells) } else { cells.iter().map(|c| self.read_one(c)).collect() };
        for (((m, p), names), got) in totals.iter().zip(&cells).zip(&got) {
            let at: Vec<(D, &str)> = p.iter().map(|(d, n)| (*d, n.as_str())).collect();
            let want = self.sum(m, &at);
            assert_eq!(*got, want, "{what}: {names:?} of {:?} {:?}\n{}", self.shape, self.rules, self.rule_text());
        }
        let all = self.leaves();
        let step = (all.len() / leaves.max(1)).max(1);
        let sample: Vec<L> = all.into_iter().step_by(step).collect();
        let mut n = totals.len();
        for m in self.ruled() {
            let cells: Vec<Vec<String>> = sample.iter().map(|l| self.names_of(*l, m)).collect();
            let got = self.read(&cells);
            for ((l, names), got) in sample.iter().zip(&cells).zip(got) {
                assert_eq!(got, self.expected(*l, m), "{what}: leaf {names:?} of {:?} {:?}", self.shape, self.rules);
            }
            n += sample.len();
        }
        n
    }

    /// The series the cube's rules were found to fall into (see
    /// `Compiled::chain_series`).
    pub fn series(&self) -> Option<(usize, u64)> {
        let model = self.db.model();
        let cube = model.cube("Bal").unwrap();
        let compiled = model.compiled_rules(cube).expect("rules");
        compiled.as_ref().as_ref().expect("compiled").chain_series()
    }
}

pub fn number(v: CellValue) -> f64 {
    match v {
        CellValue::Number(n) => n,
        other => panic!("a number, not {other:?}"),
    }
}

/// How the kernels are set for a run.
#[derive(Clone, Copy, Debug)]
pub struct Mode {
    /// Leaves from which a consolidation takes kernels (`usize::MAX`: none).
    pub min_cells: usize,
    /// Leaves from which a block is split between threads.
    pub parallel: usize,
    /// Leaves each thread takes at least.
    pub thread_cells: usize,
    /// Leaves per block.
    pub block: usize,
    /// Leaves from which kernels keep their cells to their consolidation.
    pub give_below: usize,
}

impl Mode {
    /// As the server runs.
    pub const DEFAULT: Mode =
        Mode { min_cells: 256, parallel: 1 << 15, thread_cells: 4096, block: 1 << 18, give_below: 1 << 18 };
    /// Every leaf read one by one, without kernels.
    pub const NO_KERNELS: Mode = Mode { min_cells: usize::MAX, ..Mode::DEFAULT };

    /// Kernels on every block of `block` leaves, on one thread, their
    /// chained cells left to the later blocks.
    pub fn blocks(block: usize) -> Mode {
        Mode { min_cells: 1, parallel: usize::MAX, thread_cells: 1, block, give_below: 0 }
    }

    /// As `blocks`, each block on threads of `thread_cells` leaves.
    pub fn threads(block: usize, thread_cells: usize) -> Mode {
        Mode { parallel: 2, thread_cells, ..Mode::blocks(block) }
    }

    pub fn hold(&self) -> Vec<tuning::Held> {
        vec![
            tuning::hold(&tuning::KERNEL_MIN_CELLS, self.min_cells),
            tuning::hold(&tuning::KERNEL_PARALLEL_CELLS, self.parallel),
            tuning::hold(&tuning::KERNEL_THREAD_CELLS, self.thread_cells),
            tuning::hold(&tuning::KERNEL_BLOCK_CELLS, self.block),
            tuning::hold(&tuning::KEEP_GIVEN_CELLS, self.give_below),
        ]
    }
}

/// The settings that split small blocks between threads, and keep the
/// leaves a total worked out however quick they were (they are kept where
/// one took long enough by the clock: on a fast machine, or optimised, the
/// next total then worked them out again, and what was counted differed).
pub fn small_blocks_on_threads() -> Vec<tuning::Held> {
    let mut held = Mode { min_cells: 1, parallel: 2, thread_cells: 8, ..Mode::DEFAULT }.hold();
    held.push(tuning::hold_time(&tuning::KEPT_LEAF_NANOS, 0));
    held
}

/// The modes most checks run under: as the server runs, without kernels,
/// and small blocks on one thread and on several.
pub fn modes() -> Vec<Mode> {
    vec![
        Mode::DEFAULT,
        Mode::NO_KERNELS,
        Mode::blocks(1),
        Mode::blocks(7),
        Mode::blocks(64),
        Mode::threads(64, 8),
        Mode::threads(257, 3),
        Mode::threads(4096, 1),
    ]
}

/// Every order of the dimensions given.
pub fn orders(dims: &[D]) -> Vec<Vec<D>> {
    if dims.len() <= 1 {
        return vec![dims.to_vec()];
    }
    let mut out = Vec::new();
    for (k, d) in dims.iter().enumerate() {
        let mut rest = dims.to_vec();
        rest.remove(k);
        for mut o in orders(&rest) {
            o.insert(0, *d);
            out.push(o);
        }
    }
    out
}

impl Model {
    /// Replaces the cube's rules (the reference then no longer applies:
    /// compare with `leaf_sum`).
    pub fn set_rules(&self, text: &str) {
        self.db.execute(vec![Op::SetRules { cube: "Bal".into(), rules: Some(text.into()) }]).unwrap();
    }

    /// Takes the cube's rules away, and what was kept of them.
    pub fn drop_rules(&self) {
        self.db.execute(vec![Op::SetRules { cube: "Bal".into(), rules: None }]).unwrap();
    }

    /// The sum of the leaves under a cell, each read alone (a leaf's value
    /// is its rule's: no non-zero set is asked for).
    pub fn leaf_sum(&self, measure: &str, at: &[(D, &str)]) -> f64 {
        self.under(at).into_iter().map(|l| self.read_one(&self.names_of(l, measure))).sum()
    }

    /// Every total of `totals` for the measures given, read together and
    /// alone, against the sum of its leaves each read alone.
    pub fn check_against_leaves(&self, measures: &[&str], what: &str) {
        for m in measures {
            for (_, p) in self.totals().into_iter().filter(|(x, _)| x == self.ruled()[0]) {
                let at: Vec<(D, &str)> = p.iter().map(|(d, n)| (*d, n.as_str())).collect();
                let cell = self.cell(m, &at);
                let want = self.leaf_sum(m, &at);
                assert_eq!(self.read(std::slice::from_ref(&cell))[0], want, "{what}: {cell:?} together");
                assert_eq!(self.read_one(&cell), want, "{what}: {cell:?} alone");
            }
        }
    }
}

pub const RIPM: [D; 4] = [D::Region, D::Item, D::Period, D::Measure];

/// A cube of `items` series of `periods` periods, every leaf with a flow,
/// a stored balance every `every(item)` periods (0: none) that the chain
/// starts again from; `listed`: the statements name their items; `back`:
/// each period's opening is the next one's closing; `pool`: the flow is a
/// rule that reads another cube, and half of its total over every item
/// (a cube with rules and too many cells to walk: asked for and read
/// between rounds).
pub struct Cut {
    pub m: Model,
    pub every: Vec<usize>,
    /// No balance is stored from this period on.
    pub until: usize,
    pub listed: bool,
    pub back: bool,
    pub pool: bool,
}

impl Cut {
    pub fn new(order: &[D], rules: Rules, items: usize, periods: usize, every: impl Fn(usize) -> usize) -> Cut {
        let m = Model::build(&Shape { density: 100, regions: 1, ..Shape::new(order, items, periods) }, rules);
        m.drop_rules();
        let every: Vec<usize> = (0..items).map(every).collect();
        let mut cells = Vec::new();
        for (i, every) in every.iter().enumerate().filter(|(_, e)| **e > 0) {
            for p in (0..periods).step_by(*every) {
                let l = L { i, p, ..L::default() };
                cells.push(m.stored(l, "Flag", 1.0));
                cells.push(m.stored(l, "Alt", Self::balance(l)));
            }
        }
        if !cells.is_empty() {
            m.db.execute(vec![Op::WriteCells { cube: "Bal".into(), cells }]).unwrap();
        }
        Cut { m, every, until: usize::MAX, listed: false, back: false, pool: false }
    }

    /// The same with the balances stored from period `until` on taken away.
    pub fn until(self, until: usize) -> Cut {
        let s = &self.m.shape;
        let at = |i: usize| (0..s.periods).step_by(self.every[i].max(1)).filter(|p| *p >= until);
        let cells: Vec<CellWrite> = (0..s.items)
            .filter(|i| self.every[*i] > 0)
            .flat_map(|i| at(i).map(move |p| (i, p)))
            .map(|(i, p)| self.m.stored(L { i, p, ..L::default() }, "Flag", 0.0))
            .collect();
        self.m.db.execute(vec![Op::WriteCells { cube: "Bal".into(), cells }]).unwrap();
        Cut { until, ..self }
    }

    /// The balance stored at a cut.
    pub fn balance(l: L) -> f64 {
        (l.p % 50 + l.i) as f64
    }

    pub fn text(&self) -> String {
        let s = &self.m.shape;
        let first = "IF(DIMIX('Period', !Period) = 1, 0,";
        let mut text = self.m.rule_text();
        assert!(text.contains(first));
        if self.back {
            let own = self.m.db("Closing", &[]);
            let next = self.m.db("Closing", &[(D::Period, "DIMNM('Period', DIMIX('Period', !Period) + 1)")]);
            assert!(text.contains(&own));
            text = text.replacen(&own, &next, 1);
            text = text.replacen(first, &format!("IF(DIMIX('Period', !Period) = {}, 0,", s.periods), 1);
            text = text.replacen("['Opening'] = N: ", "['Opening'] = N: IF(['Flag'] > 0, ['Alt'], ", 1);
            text = text.replacen(");\n", "));\n", 1);
        } else {
            // (The first period's opening is 0 with or without a cut there.)
            text = text.replacen(first, &format!("IF(['Flag'] > 0, ['Alt'], {first}"), 1).replacen(");\n", "));\n", 1);
        }
        if self.pool {
            let own = "DB('Mov', !Item, !Period, 'All Lane')";
            assert!(text.contains(own));
            text = text.replacen(own, &format!("{own} + DB('Mov', 'All Item', !Period, 'All Lane') * 0.5"), 1);
        }
        if self.listed {
            let names = (0..s.items).map(|i| format!("'i{i}'")).collect::<Vec<_>>().join(", ");
            text = text.replace("['Opening'] = N", &format!("[{{{names}}}, 'Opening'] = N"));
            text = text.replace("['Closing'] = N", &format!("[{{{names}}}, 'Closing'] = N"));
        }
        text
    }

    /// The total of every closing balance, in a plain loop over the leaves,
    /// `with` a flow other than the stored one.
    pub fn want(&self, with: Option<(L, f64)>) -> f64 {
        self.want_of(with, |_| true)
    }

    /// The same of the leaves `under` a total.
    pub fn want_of(&self, with: Option<(L, f64)>, under: impl Fn(L) -> bool) -> f64 {
        let s = &self.m.shape;
        let flow = |l: L| self.m.expected(l, "Flow");
        let pool: Vec<f64> = (0..s.periods)
            .map(|p| {
                if self.pool {
                    (0..s.items).map(|i| flow(L { i, p, ..L::default() })).sum::<f64>() * 0.5
                } else {
                    0.0
                }
            })
            .collect();
        let mut want = 0.0;
        for i in 0..s.items {
            let mut balance = 0.0;
            for n in 0..s.periods {
                let l = L { i, p: if self.back { s.periods - 1 - n } else { n }, ..L::default() };
                if self.every[i] > 0 && l.p < self.until && l.p.is_multiple_of(self.every[i]) {
                    balance = Self::balance(l);
                }
                balance += match with {
                    Some((at, v)) if at == l => v,
                    _ => flow(l) + pool[l.p],
                };
                if under(l) {
                    want += balance;
                }
            }
        }
        want
    }

    /// The rules set anew (nothing kept of an earlier read), the total read
    /// and what was counted for it.
    pub fn read(&self, threads: usize) -> (f64, stats::Stats) {
        let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
        self.m.drop_rules();
        self.m.set_rules(&self.text());
        stats::take();
        let total = self.m.read(&[self.m.cell("Closing", &[])])[0];
        (total, stats::take())
    }

    /// The total as the cube is (what earlier reads left is kept).
    pub fn total(&self, threads: usize) -> f64 {
        let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
        self.m.read(&[self.m.cell("Closing", &[])])[0]
    }

    /// The total as a transaction sees it that wrote `v` to the flow at `l`
    /// and is then given up.
    pub fn total_within(&self, threads: usize, l: L, v: f64) -> f64 {
        let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
        let coords = |names: &[String]| {
            let specs: Vec<ElementSpec> = names.iter().map(ElementSpec::new).collect();
            let model = self.m.db.model();
            model.resolve(model.cube("Bal").unwrap(), &specs).unwrap()
        };
        let cells = vec![CellWrite { coords: coords(&self.m.names_of(l, "Flow")), value: v.into() }];
        let total = coords(&self.m.cell("Closing", &[]));
        let mut tx = self.m.db.begin();
        tx.execute(vec![Op::WriteCells { cube: "Bal".into(), cells }]).unwrap();
        let model = tx.model();
        let cube = model.cube("Bal").unwrap();
        number(model.read_many(cube, &[&total[..]]).unwrap().remove(0))
    }

    /// An opening and a closing a leaf.
    pub fn cells(&self) -> u64 {
        2 * (self.m.shape.items * self.m.shape.periods) as u64
    }
}

/// How the chained leaves of a block went: a leaf of each series tried
/// where the chunks start, the times in even chunks, split by series.
pub fn way(s: &stats::Stats) -> (u64, u64, u64) {
    (s.kernel_series_tried, s.kernel_series_uneven, s.kernel_series_splits)
}

/// The thread counts every shape is read on.
pub const THREADS: [usize; 8] = [1, 2, 3, 4, 5, 6, 8, 12];

/// Names as owned strings.
pub fn names(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

/// A database a test builds freely: dimensions, roll-ups with weights,
/// cubes, rules and stored cells, read together or one cell at a time.
/// What its cells must hold is worked out by the test, in a plain loop
/// over what it stored.
pub struct Lab {
    pub db: std::sync::Arc<Database>,
    _dir: tempfile::TempDir,
    /// Other cubes and their rules, set anew whenever `every_way` sets
    /// those of the cube it reads.
    pub also: Mutex<Vec<(String, String)>>,
}

impl Default for Lab {
    fn default() -> Lab {
        Lab::new()
    }
}

impl Lab {
    pub fn new() -> Lab {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = DatabaseConfig::in_dir("Shapes", dir.path());
        cfg.storage.sync_mode = SyncMode::Never;
        Lab { db: Database::open(cfg).unwrap(), _dir: dir, also: Default::default() }
    }

    pub fn run(&self, ops: Vec<Op>) {
        self.db.execute(ops).unwrap();
    }

    /// A dimension of numeric leaves `tag0..`, in that order.
    pub fn dim(&self, name: &str, tag: &str, n: usize) {
        let mut ops = vec![Op::CreateDimension { name: name.into() }];
        ops.extend((0..n).map(|k| Self::add(name, &format!("{tag}{k}"), ElementType::Numeric)));
        self.run(ops);
    }

    /// A dimension of the leaves named, of one type.
    pub fn dim_of(&self, name: &str, leaves: &[&str], etype: ElementType) {
        let mut ops = vec![Op::CreateDimension { name: name.into() }];
        ops.extend(leaves.iter().map(|l| Self::add(name, l, etype)));
        self.run(ops);
    }

    fn add(dim: &str, name: &str, etype: ElementType) -> Op {
        Op::AddElement { dimension: dim.into(), hierarchy: String::new(), name: name.into(), element_type: etype }
    }

    pub fn element(&self, dim: &str, name: &str, etype: ElementType) {
        self.run(vec![Self::add(dim, name, etype)]);
    }

    /// A consolidation (made here) over children with their weights.
    pub fn rollup(&self, dim: &str, parent: &str, children: &[(String, f64)]) {
        let mut ops = vec![Self::add(dim, parent, ElementType::Consolidated)];
        ops.extend(children.iter().map(|(c, w)| Op::AddEdge {
            dimension: dim.into(),
            hierarchy: String::new(),
            parent: parent.into(),
            child: c.clone(),
            weight: *w,
        }));
        self.run(ops);
    }

    /// The consolidation `All <dim>` over the leaves `tag0..` at weight 1.
    pub fn all(&self, dim: &str, tag: &str, n: usize) {
        let children: Vec<(String, f64)> = (0..n).map(|k| (format!("{tag}{k}"), 1.0)).collect();
        self.rollup(dim, &format!("All {dim}"), &children);
    }

    pub fn cube(&self, name: &str, dims: &[&str]) {
        self.run(vec![Op::CreateCube { name: name.into(), dimensions: names(dims) }]);
    }

    /// The cube's rules set anew: nothing an earlier read worked out is kept.
    pub fn rules(&self, cube: &str, text: &str) {
        for (other, rules) in self.also.lock().unwrap().iter() {
            self.run(vec![Op::SetRules { cube: other.clone(), rules: None }]);
            self.run(vec![Op::SetRules { cube: other.clone(), rules: Some(rules.clone()) }]);
        }
        self.run(vec![Op::SetRules { cube: cube.into(), rules: None }]);
        self.run(vec![Op::SetRules { cube: cube.into(), rules: Some(text.into()) }]);
    }

    pub fn coords(&self, cube: &str, cell: &[String]) -> Vec<u32> {
        let model = self.db.model();
        let specs: Vec<ElementSpec> = cell.iter().map(ElementSpec::new).collect();
        model.resolve(model.cube(cube).unwrap(), &specs).unwrap()
    }

    pub fn cell_write(&self, cube: &str, cell: &[String], value: impl Into<CellValue>) -> CellWrite {
        CellWrite { coords: self.coords(cube, cell), value: value.into() }
    }

    /// Stores numbers, in the order given.
    pub fn write(&self, cube: &str, cells: &[(Vec<String>, f64)]) {
        let cells = cells.iter().map(|(c, v)| self.cell_write(cube, c, *v)).collect();
        self.run(vec![Op::WriteCells { cube: cube.into(), cells }]);
    }

    /// Cells read together, as a query reads them; the error's text if the
    /// read is refused.
    pub fn try_read(&self, cube: &str, cells: &[Vec<String>]) -> Result<Vec<f64>, String> {
        let coords: Vec<Vec<u32>> = cells.iter().map(|c| self.coords(cube, c)).collect();
        let refs: Vec<&[u32]> = coords.iter().map(Vec::as_slice).collect();
        let model = self.db.model();
        let values = model.read_many(model.cube(cube).unwrap(), &refs).map_err(|e| e.to_string())?;
        Ok(values.into_iter().map(number).collect())
    }

    pub fn read(&self, cube: &str, cells: &[Vec<String>]) -> Vec<f64> {
        self.try_read(cube, cells).unwrap_or_else(|e| panic!("{cells:?}: {e}"))
    }

    /// A cell read alone.
    pub fn try_one(&self, cube: &str, cell: &[String]) -> Result<f64, String> {
        let specs: Vec<ElementSpec> = cell.iter().map(ElementSpec::new).collect();
        self.db.read_cell(cube, &specs).map(number).map_err(|e| e.to_string())
    }

    pub fn one(&self, cube: &str, cell: &[String]) -> f64 {
        self.try_one(cube, cell).unwrap_or_else(|e| panic!("{cell:?}: {e}"))
    }

    /// `cells` read together on each of `THREADS`, the rules set anew before
    /// each read, and once more each cell alone: every one must be what
    /// `want` says, bit for bit (a NaN where it says one: an error cell).
    /// Gives what each read together counted.
    pub fn every_way(
        &self,
        cube: &str,
        rules: &str,
        cells: &[Vec<String>],
        want: &[f64],
        what: &str,
    ) -> Vec<(usize, stats::Stats)> {
        self.every_way_on(&THREADS, cube, rules, cells, want, what)
    }

    /// `every_way` on the thread counts given.
    pub fn every_way_on(
        &self,
        on: &[usize],
        cube: &str,
        rules: &str,
        cells: &[Vec<String>],
        want: &[f64],
        what: &str,
    ) -> Vec<(usize, stats::Stats)> {
        let counted = self.together_on(on, cube, rules, cells, want, what);
        let _threads = tuning::hold(&tuning::KERNEL_THREADS, *on.last().expect("a thread count"));
        self.rules(cube, rules);
        for (cell, want) in cells.iter().zip(want) {
            let got = self.try_one(cube, cell).unwrap_or_else(|e| panic!("{what}, alone {cell:?}: {e}"));
            assert!(same(got, *want), "{what}, alone: {cell:?} is {got}, not {want}");
        }
        counted
    }

    /// `cells` read together on each of the thread counts given, the rules
    /// set anew before each read. What each read counted (shown with
    /// `SHAPES_SHOW` set: how the leaves went).
    pub fn together_on(
        &self,
        on: &[usize],
        cube: &str,
        rules: &str,
        cells: &[Vec<String>],
        want: &[f64],
        what: &str,
    ) -> Vec<(usize, stats::Stats)> {
        assert_eq!(cells.len(), want.len(), "{what}");
        let mut counted = Vec::new();
        for &threads in on {
            let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
            self.rules(cube, rules);
            stats::take();
            let got = self.try_read(cube, cells).unwrap_or_else(|e| panic!("{what}, {threads} threads: {e}"));
            counted.push((threads, stats::take()));
            if std::env::var_os("SHAPES_SHOW").is_some() {
                let s = &counted[counted.len() - 1].1;
                println!("{what}, {threads} threads: {:?}, {} handed on", way(s), s.kernel_series_handed);
            }
            for ((cell, got), want) in cells.iter().zip(&got).zip(want) {
                assert!(same(*got, *want), "{what}, {threads} threads together: {cell:?} is {got}, not {want}");
            }
        }
        counted
    }

    /// Leaves read one at a time, each from rules set anew (nothing an
    /// earlier read worked out helps the next), against `want`.
    pub fn alone(&self, cube: &str, rules: &str, cells: &[Vec<String>], want: &[f64], what: &str) {
        for (cell, want) in cells.iter().zip(want) {
            self.rules(cube, rules);
            let got = self.try_one(cube, cell).unwrap_or_else(|e| panic!("{what}, alone {cell:?}: {e}"));
            assert!(same(got, *want), "{what}, alone from nothing: {cell:?} is {got}, not {want}");
        }
    }
}

/// The same number, or both an error cell (NaN).
pub fn same(a: f64, b: f64) -> bool {
    a == b || a.is_nan() && b.is_nan()
}

/// How often the leaves went each way over the reads `every_way` counted:
/// a slot of each series tried, passes of even chunks, splits by series, and the
/// chained cells the chunks handed on.
pub fn ways(counted: &[(usize, stats::Stats)]) -> (u64, u64, u64, u64) {
    counted.iter().fold((0, 0, 0, 0), |a, (_, s)| {
        (
            a.0 + s.kernel_series_tried,
            a.1 + s.kernel_series_uneven,
            a.2 + s.kernel_series_splits,
            a.3 + s.kernel_series_handed,
        )
    })
}

/// The measures of `Bal`: the first six of `MEASURES`, and three more for
/// the tests that chain more than one balance.
pub const BAL_MEASURES: [&str; 9] = ["Opening", "Flow", "Closing", "Alt", "Side", "Flag", "Second", "Third", "Rate"];

/// A cube `Bal` of items `i0..`, periods `p0..` and `BAL_MEASURES`, in any
/// order, with `All Item` and `All Period`, the flows and the balances it
/// stores kept here as plain numbers for the tests' own sums. A balance
/// stored at an item's period (`Flag` 1 there and the balance in `Alt`) is
/// where `classic` starts the chain again.
pub struct Bal {
    pub lab: Lab,
    pub order: Vec<&'static str>,
    pub items: usize,
    pub periods: usize,
    /// By item, then period; 0 where none is stored.
    pub flows: Vec<Vec<f64>>,
    pub cuts: Vec<Vec<Option<f64>>>,
}

impl Bal {
    pub fn new(order: &[&'static str], items: usize, periods: usize) -> Bal {
        let lab = Lab::new();
        for d in order {
            match *d {
                "Item" => {
                    lab.dim("Item", "i", items);
                    lab.all("Item", "i", items);
                }
                "Period" => {
                    lab.dim("Period", "p", periods);
                    lab.all("Period", "p", periods);
                }
                "Measure" => lab.dim_of("Measure", &BAL_MEASURES, ElementType::Numeric),
                other => panic!("no dimension {other}"),
            }
        }
        lab.cube("Bal", order);
        Bal {
            lab,
            order: order.to_vec(),
            items,
            periods,
            flows: vec![vec![0.0; periods]; items],
            cuts: vec![vec![None; periods]; items],
        }
    }

    /// The names of a cell, in the cube's order (a cube without items takes
    /// none).
    pub fn cell(&self, item: &str, period: &str, measure: &str) -> Vec<String> {
        self.order
            .iter()
            .map(|d| match *d {
                "Item" => item.to_string(),
                "Period" => period.to_string(),
                _ => measure.to_string(),
            })
            .collect()
    }

    pub fn leaf(&self, i: usize, p: usize, measure: &str) -> Vec<String> {
        self.cell(&format!("i{i}"), &format!("p{p}"), measure)
    }

    /// The grand total of a measure.
    pub fn total(&self, measure: &str) -> Vec<String> {
        self.cell("All Item", "All Period", measure)
    }

    /// A `DB('Bal', ...)` with the arguments given, in the cube's order.
    pub fn db(&self, item: &str, period: &str, measure: &str) -> String {
        format!("DB('Bal', {})", self.cell(item, period, measure).join(", "))
    }

    /// The period `back` before the cell's, as the rules write it.
    pub fn before(back: usize) -> String {
        format!("DIMNM('Period', DIMIX('Period', !Period) - {back})")
    }

    /// The same cell's measure `back` periods before.
    pub fn prev(&self, measure: &str, back: usize) -> String {
        self.db("!Item", &Self::before(back), &format!("'{measure}'"))
    }

    /// Stores a flow at every leaf where `f` gives one other than 0.
    pub fn flow(&mut self, f: impl Fn(usize, usize) -> f64) {
        let mut cells = Vec::new();
        for i in 0..self.items {
            for p in 0..self.periods {
                let v = f(i, p);
                self.flows[i][p] = v;
                if v != 0.0 {
                    cells.push((self.leaf(i, p, "Flow"), v));
                }
            }
        }
        self.lab.write("Bal", &cells);
    }

    /// Stores a balance wherever `f` gives one.
    pub fn cut(&mut self, f: impl Fn(usize, usize) -> Option<f64>) {
        let mut cells = Vec::new();
        for i in 0..self.items {
            for p in 0..self.periods {
                if let Some(b) = f(i, p) {
                    self.cuts[i][p] = Some(b);
                    cells.push((self.leaf(i, p, "Flag"), 1.0));
                    cells.push((self.leaf(i, p, "Alt"), b));
                }
            }
        }
        self.lab.write("Bal", &cells);
    }

    /// Opening is the stored balance where there is one, else the closing
    /// `step` periods before (0 in the first `step`); closing adds the flow.
    /// `area`: what the two statements name besides their measure (`"{'i0',
    /// 'i1'}, "`, or nothing).
    pub fn classic(&self, step: usize, area: &str) -> String {
        format!(
            "[{area}'Opening'] = N: IF(['Flag'] > 0, ['Alt'], IF(DIMIX('Period', !Period) <= {step}, 0, {}));\n\
             [{area}'Closing'] = N: ['Opening'] + ['Flow'];\n",
            self.prev("Closing", step)
        )
    }

    /// What `classic` must give for every opening and every closing, in a
    /// plain loop: by item, then period.
    pub fn balances(&self, step: usize) -> (Vec<Vec<f64>>, Vec<Vec<f64>>) {
        let mut opening = vec![vec![0.0; self.periods]; self.items];
        let mut closing = opening.clone();
        for i in 0..self.items {
            for p in 0..self.periods {
                opening[i][p] = match self.cuts[i][p] {
                    Some(b) => b,
                    None if p < step => 0.0,
                    None => closing[i][p - step],
                };
                closing[i][p] = opening[i][p] + self.flows[i][p];
            }
        }
        (opening, closing)
    }

    pub fn closings(&self, step: usize) -> Vec<Vec<f64>> {
        self.balances(step).1
    }
}

/// A flow for item `i` at period `p`: a small multiple of a quarter, some
/// of them negative, the same every run.
pub fn quarter(i: usize, p: usize) -> f64 {
    (mix((i as u64) << 32 | p as u64) % 17) as f64 * 0.25 - 1.5
}

/// The sum of every number of a table.
pub fn sum_all(table: &[Vec<f64>]) -> f64 {
    table.iter().flatten().sum()
}
