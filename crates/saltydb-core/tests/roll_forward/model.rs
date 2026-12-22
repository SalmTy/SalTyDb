//! Balances carried forward period by period, built in any order of their
//! dimensions, with what each cell must hold worked out here in plain Rust
//! (a loop over the leaves, nothing of the engine's), so that every total
//! the engine gives can be compared with the sum of its leaves exactly.
//! Every value is a multiple of a power of two small enough that sums come
//! out the same in any order: a difference in the last digit is a fault.

#![allow(dead_code)]

use saltydb_core::config::SyncMode;
use saltydb_core::rules::tuning;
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

/// The settings that split small blocks between threads, and no other.
pub fn small_blocks_on_threads() -> Vec<tuning::Held> {
    Mode { min_cells: 1, parallel: 2, thread_cells: 8, ..Mode::DEFAULT }.hold()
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
