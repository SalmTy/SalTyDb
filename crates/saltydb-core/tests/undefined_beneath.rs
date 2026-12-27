//! Rights whose rules read totals: none where a cell beneath the total has
//! no value (a circular one, an error cell), though the total shows a
//! number; as the total's number says where every cell beneath has one.
//! The same whoever asks, and whatever was read and kept before.

use saltydb_core::config::SyncMode;
use saltydb_core::rules::stats;
use saltydb_core::security::{Level, Principal};
use saltydb_core::{CellValue, CellWrite, Database, DatabaseConfig, ElementType, Op};

type Db = std::sync::Arc<Database>;

fn element(d: &str, name: &str, element_type: ElementType) -> Op {
    Op::AddElement { dimension: d.into(), hierarchy: String::new(), name: name.into(), element_type }
}

fn under(d: &str, parent: &str, child: &str, weight: f64) -> Op {
    Op::AddEdge { dimension: d.into(), hierarchy: String::new(), parent: parent.into(), child: child.into(), weight }
}

/// Berth: North (b1, b2), South (b3, b4), All (North, South), Spare (b1 at
/// weight 0, b3), Net (North, and b1 at -1). Month m1..m12 under Year.
/// Cubes Log, Mid and Top of Berth x Item, Stock of Berth x Month x Item.
/// Deck (Slot s1..s3 x Part) is what is secured, for the groups Crew and
/// Guests.
fn wharf(dir: &std::path::Path) -> Db {
    let mut c = DatabaseConfig::in_dir("W", dir);
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops: Vec<Op> =
        ["Berth", "Month", "Item", "Slot", "Part"].map(|d| Op::CreateDimension { name: d.into() }).into();
    for t in ["All", "North", "South", "Spare", "Net"] {
        ops.push(element("Berth", t, ElementType::Consolidated));
    }
    ops.extend(["b1", "b2", "b3", "b4"].map(|b| element("Berth", b, ElementType::Numeric)));
    for (parent, child, w) in [
        ("North", "b1", 1.0),
        ("North", "b2", 1.0),
        ("South", "b3", 1.0),
        ("South", "b4", 1.0),
        ("Spare", "b1", 0.0),
        ("Spare", "b3", 1.0),
    ] {
        ops.push(under("Berth", parent, child, w));
    }
    for (parent, child, w) in [("All", "North", 1.0), ("All", "South", 1.0), ("Net", "North", 1.0), ("Net", "b1", -1.0)]
    {
        ops.push(under("Berth", parent, child, w));
    }
    ops.push(element("Month", "Year", ElementType::Consolidated));
    for i in 1..=12 {
        ops.push(element("Month", &format!("m{i}"), ElementType::Numeric));
        ops.push(under("Month", "Year", &format!("m{i}"), 1.0));
    }
    for m in ["loop", "hide", "ring", "prod", "qty", "none", "ratio", "over", "on", "sum", "open", "in", "close"] {
        ops.push(element("Item", m, ElementType::Numeric));
    }
    ops.push(element("Item", "note", ElementType::String));
    ops.extend(["s1", "s2", "s3"].map(|s| element("Slot", s, ElementType::Numeric)));
    ops.push(element("Part", "load", ElementType::Numeric));
    let cube = |name: &str, dims: &[&str]| Op::CreateCube {
        name: name.into(),
        dimensions: dims.iter().map(|d| d.to_string()).collect(),
    };
    for c in ["Log", "Mid", "Top"] {
        ops.push(cube(c, &["Berth", "Item"]));
    }
    ops.push(cube("Stock", &["Berth", "Month", "Item"]));
    ops.push(cube("Deck", &["Slot", "Part"]));
    ops.extend(["Crew", "Guests"].map(|g| Op::CreateGroup { name: g.into() }));
    ops.push(cube("}CellSecurity_Deck", &["Slot", "}Groups"]));
    db.execute(ops).unwrap();
    db
}

fn write(db: &Db, cube: &str, at: &[&str], v: f64) {
    let model = db.model();
    let specs: Vec<_> = at.iter().map(|e| (*e).into()).collect();
    let coords = model.resolve(model.cube(cube).unwrap(), &specs).unwrap();
    db.execute(vec![Op::WriteCells { cube: cube.into(), cells: vec![CellWrite { coords, value: v.into() }] }]).unwrap();
}

#[track_caller]
fn rules(db: &Db, cube: &str, text: &str) {
    db.execute(vec![Op::SetRules { cube: cube.into(), rules: Some(text.into()) }]).unwrap();
    let model = db.model();
    assert!(!model.rules_broken(model.cube(cube).unwrap()), "{text}");
}

fn number(db: &Db, cube: &str, at: &[&str]) -> f64 {
    let model = db.model();
    let cube = model.cube(cube).unwrap();
    let specs: Vec<_> = at.iter().map(|e| (*e).into()).collect();
    match model.read_cell(cube, &model.resolve(cube, &specs).unwrap()).unwrap() {
        CellValue::Number(n) => n,
        other => panic!("{other:?}"),
    }
}

/// The levels Crew has at Deck's three slots.
fn levels(db: &Db) -> [Option<Level>; 3] {
    let model = db.model();
    let deck = model.cube("Deck").unwrap();
    let user = Principal::new("u".into(), vec!["Crew".into()], false);
    let rights = user.cell_security(&model, deck).unwrap();
    ["s1", "s2", "s3"].map(|s| rights.level(&model.resolve(deck, &[s.into(), "load".into()]).unwrap()))
}

const NONE: Option<Level> = Some(Level::None);
const READ: Option<Level> = Some(Level::Read);

/// Rights that are READ whatever number they rest on, s1 and s2 on `closed`
/// and s3 on `open`.
fn secure(db: &Db, closed: &str, open: &str) {
    let right = |figure: &str| format!("S: IF({figure} > -1000000000, 'READ', 'READ');");
    let text = format!("['s1'] = {0} ['s2'] = {0} ['s3'] = {1}", right(closed), right(open));
    rules(db, "}CellSecurity_Deck", &text);
}

/// The first two are none and the third is not: asked again, in a query
/// that read the figures before, at a snapshot, and after others read them.
#[track_caller]
fn told_apart(db: &Db, closed: &str, open: &str) {
    secure(db, closed, open);
    let want = [NONE, NONE, READ];
    assert_eq!(levels(db), want, "{closed} / {open}: first");
    assert_eq!(levels(db), want, "{closed} / {open}: again");
    // (With every total beneath it read, and kept, for no right.)
    let read_all = || {
        let model = db.model();
        for c in ["Log", "Mid", "Top", "Stock"] {
            let cube = model.cube(c).unwrap();
            let dims = model.cube_dimensions(cube).unwrap();
            let mut cells: Vec<Vec<u32>> = vec![Vec::new()];
            for d in &dims {
                let ids: Vec<u32> = d.default_hierarchy().unwrap().members().collect();
                cells = cells.iter().flat_map(|c| ids.iter().map(move |i| [c.as_slice(), &[*i]].concat())).collect();
            }
            let cells: Vec<&[u32]> = cells.iter().map(Vec::as_slice).collect();
            model.read_many(cube, &cells).unwrap();
            for c in &cells {
                model.read_cell(cube, c).unwrap();
            }
        }
    };
    {
        let _query = saltydb_core::rules::evaluation();
        read_all();
        assert_eq!(levels(db), want, "{closed} / {open}: read by the query before");
    }
    secure(db, &format!("{closed} + 0"), &format!("{open} + 0"));
    read_all();
    let model = db.model();
    let cubes: Vec<_> = model.cubes().cloned().collect();
    let _snapshot = saltydb_core::cube::Snapshot::take(&cubes);
    read_all();
    assert_eq!(levels(db), want, "{closed} / {open}: read at the snapshot before");
    assert_eq!(levels(db), want, "{closed} / {open}: at the snapshot again");
}

const LOG: &str = "['b1', 'loop'] = N: ['loop'] + 1;
    ['hide'] = N: IF(['loop'] > 0, 9, 5);
    ['b1', 'ring'] = N: ['b2', 'ring']; ['b2', 'ring'] = N: ['b1', 'ring'];
    ['prod'] = N: ['loop'] * ['qty'];
    ['ratio'] = N: ['qty'] / ['none'];
    ['over'] = N: IF(['ratio'] > 1, 1, 2);
    ['sum'] = N: ['ratio'] * ['on'];
    ['note'] = S: IF(['loop'] > 0, 'up', 'down');";

/// Beneath a total: a condition over a circular cell, a circle of cells
/// that hold nothing, a factor of 0 and an error cell passed over.
#[test]
fn a_right_that_reads_a_total_over_a_cell_without_a_value_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    write(&db, "Log", &["b2", "qty"], 3.0);
    write(&db, "Log", &["b4", "qty"], 3.0);
    write(&db, "Log", &["b4", "none"], 2.0);
    rules(&db, "Log", LOG);
    // (The numbers shown: 5 a berth, no value counting as not above 0.)
    assert_eq!(number(&db, "Log", &["All", "hide"]), 20.0);
    assert_eq!(number(&db, "Log", &["South", "hide"]), 10.0);
    assert_eq!(number(&db, "Log", &["North", "prod"]), 0.0);
    assert_eq!(number(&db, "Log", &["North", "over"]), 3.0);
    assert_eq!(number(&db, "Log", &["South", "ratio"]), 1.5);
    assert_eq!(number(&db, "Log", &["North", "sum"]), 0.0);
    for item in ["hide", "ring", "prod", "over", "loop", "ratio", "sum"] {
        told_apart(&db, &format!("DB('Log', 'North', '{item}')"), &format!("DB('Log', 'South', '{item}')"));
        told_apart(&db, &format!("DB('Log', 'All', '{item}')"), &format!("DB('Log', 'b3', '{item}')"));
    }
}

/// A child of weight 0 is no part of its parent, so what has no value
/// there does not count; a leaf whose weights cancel is.
#[test]
fn weights_of_zero_beneath_a_total() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    rules(&db, "Log", LOG);
    assert_eq!(number(&db, "Log", &["Spare", "hide"]), 5.0);
    assert_eq!(number(&db, "Log", &["Net", "hide"]), 5.0);
    told_apart(&db, "DB('Log', 'Net', 'hide')", "DB('Log', 'Spare', 'hide')");
}

/// The figures of functions over many cells.
#[test]
fn a_right_that_reads_a_figure_over_a_cell_without_a_value_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    rules(&db, "Log", LOG);
    for f in ["ConsolidatedMax", "ConsolidatedMin", "ConsolidatedAvg", "ConsolidatedCount"] {
        for item in ["hide", "loop"] {
            let figure = |under: &str| format!("{f}(0, 'Log', '{under}', '{item}')");
            told_apart(&db, &figure("All"), &figure("South"));
        }
    }
    // (Elements counted, whatever their cells hold: no cell is read.)
    // An error cell, which the smallest and the count pass over, read by the
    // right itself and by a cell beneath a total it reads.
    write(&db, "Log", &["b2", "qty"], 3.0);
    for f in ["ConsolidatedMin", "ConsolidatedCount"] {
        let figure = |under: &str| format!("{f}(0, 'Log', '{under}', 'ratio')");
        told_apart(&db, &figure("All"), &figure("South"));
        rules(&db, "Mid", &format!("['sum'] = N: {}; ['on'] = N: {};", figure("North"), figure("South")));
        assert!(number(&db, "Mid", &["All", "sum"]).is_finite());
        told_apart(&db, "DB('Mid', 'All', 'sum')", "DB('Mid', 'All', 'on')");
    }
    let count = |flag: u8| format!("ConsolidatedCountUnique({flag}, 'Berth', 'Log', 'All', 'hide')");
    told_apart(&db, &count(2), &count(0));
}

/// Totals read by the rules of cells beneath other totals, through several
/// cubes, by statements for totals, and by a total's own children.
#[test]
fn totals_of_totals_through_several_cubes() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    rules(&db, "Log", LOG);
    rules(&db, "Mid", "['sum'] = N: DB('Log', 'North', 'hide'); ['on'] = N: DB('Log', 'South', 'hide');");
    rules(&db, "Top", "['sum'] = N: DB('Mid', 'All', 'sum') * 2; ['on'] = N: DB('Mid', 'All', 'on') * 2;");
    // 4 berths of 10 are 40, 4 of twice that 320.
    assert_eq!(number(&db, "Top", &["All", "sum"]), 320.0);
    assert_eq!(number(&db, "Top", &["All", "on"]), 320.0);
    told_apart(&db, "DB('Mid', 'All', 'sum')", "DB('Mid', 'All', 'on')");
    told_apart(&db, "DB('Top', 'South', 'sum')", "DB('Top', 'All', 'on')");
    // A statement for totals over them, and one that sums the children.
    rules(
        &db,
        "Mid",
        "['sum'] = N: DB('Log', !Berth, 'hide'); \
         ['All', 'sum'] = C: IF(DB('Log', 'North', 'hide') > 0, 1, 2); \
         ['South', 'sum'] = C: DB('Log', !Berth, 'hide'); \
         ['All', 'on'] = C: ConsolidateChildren('Berth'); ['on'] = N: DB('Log', !Berth, 'hide');",
    );
    assert_eq!(number(&db, "Mid", &["All", "sum"]), 1.0);
    assert_eq!(number(&db, "Mid", &["All", "on"]), 20.0);
    told_apart(&db, "DB('Mid', 'All', 'sum')", "DB('Mid', 'South', 'sum')");
    told_apart(&db, "DB('Mid', 'All', 'on')", "DB('Mid', 'South', 'on')");
    // (A leaf's rule that reads a total a statement gives.)
    rules(
        &db,
        "Top",
        "['sum'] = N: IF(DB('Mid', 'All', 'sum') > 0, 1, 1); ['on'] = N: IF(DB('Mid', 'South', 'sum') > 0, 1, 1);",
    );
    told_apart(&db, "DB('Top', 'All', 'sum')", "DB('Top', 'All', 'on')");
    // (And one that reads text a circular cell gives.)
    rules(&db, "Top", "['sum'] = N: IF(DB('Log', !Berth, 'note') @= 'up', 1, 2);");
    told_apart(&db, "DB('Top', 'North', 'sum')", "DB('Top', 'South', 'sum')");
}

/// A balance carried forward reads its own cube and is no circle: nothing
/// is gone through for it, by one month or by a year and a month. One that
/// comes round from the last month to the first is.
#[test]
fn a_chain_is_told_from_a_circle() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    for i in 1..=12 {
        write(&db, "Stock", &["b1", &format!("m{i}"), "in"], 1.0);
        write(&db, "Stock", &["b3", &format!("m{i}"), "in"], 1.0);
    }
    let chain = |first: &str| {
        format!(
            "['open'] = N: DB('Stock', !Berth, DIMNM('Month', {first}), 'close'); \
             ['close'] = N: ['open'] + ['in']; ['over'] = N: IF(['close'] > 6, 1, 0);"
        )
    };
    // (Year is the first of Month's elements: m1 comes second.)
    rules(&db, "Stock", &chain("IF(DIMIX('Month', !Month) < 3, 0, DIMIX('Month', !Month) - 1)"));
    assert_eq!(number(&db, "Stock", &["All", "Year", "close"]), 156.0);
    assert_eq!(number(&db, "Stock", &["All", "Year", "over"]), 12.0);
    let figure = |berth: &str, item: &str| format!("DB('Stock', '{berth}', 'Year', '{item}')");
    for item in ["close", "over"] {
        secure(&db, &figure("All", item), &figure("South", item));
        stats::take();
        assert_eq!(levels(&db), [READ, READ, READ], "{item}");
        let done = stats::take();
        assert_eq!((done.undefined_asked, done.undefined_leaves), (0, 0), "{item}");
    }
    rules(&db, "Stock", &chain("IF(DIMIX('Month', !Month) = 2, 13, DIMIX('Month', !Month) - 1)"));
    let circle = [NONE, NONE, NONE];
    secure(&db, &figure("All", "over"), &figure("South", "over"));
    assert_eq!(levels(&db), circle);
    assert_eq!(levels(&db), circle);
    // (A circle in one berth alone.)
    rules(
        &db,
        "Stock",
        &format!(
            "['b1', 'm1', 'open'] = N: ['m12', 'close']; {}",
            chain("IF(DIMIX('Month', !Month) < 3, 0, DIMIX('Month', !Month) - 1)")
        ),
    );
    told_apart(&db, &figure("All", "over"), &figure("South", "over"));
}

/// What is known of a total follows the cells written and the rules
/// changed, both ways, and only what was written is gone through again.
#[test]
fn a_right_follows_what_is_written_beneath_its_total() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    let text = "['loop'] = N: IF(['on'] = 1, ['loop'], ['qty']); ['hide'] = N: IF(['loop'] > 0, 9, 5);";
    rules(&db, "Log", text);
    rules(&db, "Mid", "['sum'] = N: DB('Log', !Berth, 'hide');");
    secure(&db, "DB('Mid', 'North', 'sum')", "DB('Mid', 'South', 'sum')");
    let all = [READ, READ, READ];
    assert_eq!(levels(&db), all);
    for n in 0..3 {
        write(&db, "Log", &["b1", "on"], 1.0);
        assert_eq!(levels(&db), [NONE, NONE, READ], "{n}");
        // (5 a berth, 9 where b2 holds something.)
        assert_eq!(number(&db, "Mid", &["North", "sum"]), if n < 2 { 10.0 } else { 14.0 });
        // (Written beside it: still.)
        write(&db, "Log", &["b2", "qty"], f64::from(n));
        assert_eq!(levels(&db), [NONE, NONE, READ], "{n}");
        write(&db, "Log", &["b1", "on"], 0.0);
        assert_eq!(levels(&db), all, "{n}");
    }
    write(&db, "Log", &["b1", "on"], 1.0);
    assert_eq!(levels(&db), [NONE, NONE, READ]);
    rules(&db, "Log", "['loop'] = N: ['qty']; ['hide'] = N: IF(['loop'] > 0, 9, 5);");
    assert_eq!(levels(&db), all);
    rules(&db, "Log", text);
    assert_eq!(levels(&db), [NONE, NONE, READ]);
}

/// Another group's right counts, a stored right is what is stored, and an
/// overlay's cell that rests on such a total locks.
#[test]
fn other_groups_stored_rights_and_administrators() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    rules(&db, "Log", LOG);
    let closed = "S: IF(DB('Log', 'All', 'hide') > 0, 'READ', 'READ')";
    rules(&db, "}CellSecurity_Deck", &format!("['s1'] = {closed}; ['s2', 'Crew'] = {closed};"));
    let model = db.model();
    let sec = model.cube("}CellSecurity_Deck").unwrap();
    for (slot, group, right) in [("s2", "Guests", "WRITE"), ("s3", "Crew", "READ")] {
        let coords = model.resolve(sec, &[slot.into(), group.into()]).unwrap();
        let cells = vec![CellWrite { coords, value: CellValue::String(right.into()) }];
        db.execute(vec![Op::WriteCells { cube: "}CellSecurity_Deck".into(), cells }]).unwrap();
    }
    let model = db.model();
    let deck = model.cube("Deck").unwrap();
    let of = |groups: &[&str]| {
        let user = Principal::new("u".into(), groups.iter().map(|g| g.to_string()).collect(), false);
        let rights = user.cell_security(&model, deck).unwrap();
        ["s1", "s2", "s3"].map(|s| rights.level(&model.resolve(deck, &[s.into(), "load".into()]).unwrap()))
    };
    assert_eq!(of(&["Crew"]), [NONE, NONE, READ]);
    assert_eq!(of(&["Crew", "Guests"]), [NONE, Some(Level::Write), READ]);
    let admin = Principal::new("a".into(), vec!["Crew".into()], true);
    assert!(admin.cell_security(&model, deck).is_none());
}

/// Two dimensions stepped along together, a year and a month in one
/// element list each: no circle.
#[test]
fn a_chain_over_two_dimensions_is_no_circle() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    write(&db, "Stock", &["b1", "m1", "in"], 2.0);
    // (The month before, and in the first month the last of the berth
    // before: a chain of 48.)
    let text = "['open'] = N: DB('Stock', IF(DIMIX('Month', !Month) = 2, \
                IF(DIMIX('Berth', !Berth) < 7, '', DIMNM('Berth', DIMIX('Berth', !Berth) - 1)), !Berth), \
                IF(DIMIX('Month', !Month) = 2, 'm12', DIMNM('Month', DIMIX('Month', !Month) - 1)), 'close'); \
                ['close'] = N: ['open'] + ['in']; ['over'] = N: IF(['close'] > 1, 1, 0);";
    rules(&db, "Stock", text);
    assert_eq!(number(&db, "Stock", &["b1", "Year", "close"]), 24.0);
    secure(&db, "DB('Stock', 'North', 'Year', 'over')", "DB('Stock', 'South', 'Year', 'over')");
    stats::take();
    assert_eq!(levels(&db), [READ, READ, READ]);
    assert_eq!(stats::take().undefined_leaves, 0);
}

/// Rules made at random (conditions, products, quotients, references to
/// leaves and to totals, of the cube itself, of another and of one whose
/// totals have the names of its leaves, circles as they come): a total rests
/// on a cell without a value where a leaf beneath it does, asked of the total
/// first or last, before and after writes, and is the sum of its leaves
/// where none does.
#[test]
fn a_total_rests_on_what_its_leaves_rest_on() {
    use std::fmt::Write;
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    zones(&db);
    write(&db, "Zones", &["North", "qty"], 2.0);
    const ITEMS: [&str; 8] = ["loop", "hide", "ring", "prod", "over", "sum", "open", "close"];
    const PLACES: [&str; 5] = ["b1", "b2", "b3", "North", "South"];
    let mut seed = 0x51DE_CA5E_u64;
    let next = &mut |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    type Next<'a> = &'a mut dyn FnMut(usize) -> usize;
    fn expression(next: Next<'_>, cube: &str, depth: usize) -> String {
        let part = |next: Next<'_>| if depth == 0 { cell(next, cube) } else { expression(next, cube, depth - 1) };
        match next(10) {
            0 => format!("IF({} > 0, {}, {})", part(next), part(next), part(next)),
            1 => format!("IF({} = 0 & {} < 5, {}, 0)", part(next), part(next), part(next)),
            2 | 3 => format!("({}) * ({})", part(next), part(next)),
            4 => format!("({}) / ({})", part(next), part(next)),
            5 => format!("({}) \\ ({})", part(next), part(next)),
            6 => format!("MAX({}, {})", part(next), part(next)),
            7 | 8 => format!("({}) + ({})", part(next), part(next)),
            _ => cell(next, cube),
        }
    }
    // (Mid reads totals of Log, and Log none: a circle through totals takes
    // the general evaluation down as far as it goes at every leaf.)
    fn cell(next: Next<'_>, cube: &str) -> String {
        let place = |n: usize, places: usize| match PLACES[..places].get(n) {
            Some(p) => format!("'{p}'"),
            None if cube == "Zones" => "!Zone".into(),
            None => "!Berth".into(),
        };
        match next(6) {
            0 => format!("{}", next(3)),
            1 | 2 => "['qty']".into(),
            3 => format!("['{}']", ITEMS[next(ITEMS.len())]),
            4 if cube == "Mid" => format!("DB('Log', {}, '{}')", place(next(9), 5), ITEMS[next(ITEMS.len())]),
            4 if cube == "Zones" => {
                format!("DB('{}', {}, '{}')", ["Log", "Mid"][next(2)], place(next(9), 5), ITEMS[next(ITEMS.len())])
            }
            _ if cube == "Zones" => format!("DB('Log', !Zone, '{}')", ITEMS[next(ITEMS.len())]),
            _ => format!("DB('{cube}', {}, '{}')", place(next(6), 3), ITEMS[next(ITEMS.len())]),
        }
    }
    let texts = |model: &saltydb_core::Model| {
        let text = |c: &str| format!("{c}:\n{}\n", model.cube_rules(model.cube(c).unwrap()).unwrap().text);
        ["Log", "Mid", "Zones"].map(text).concat()
    };
    let (mut resting, mut passed_over, mut clean, mut listed) = (0, 0, 0, 0);
    for round in 0..15 {
        for cube in ["Log", "Mid", "Zones"] {
            let mut text = String::new();
            for item in ITEMS {
                // (Some items are left to what is stored.)
                if next(3) > 0 {
                    writeln!(text, "['{item}'] = N: {};", expression(next, cube, 1)).unwrap();
                }
            }
            rules(&db, cube, if text.is_empty() { "['none'] = N: 0;" } else { &text });
        }
        for _ in 0..3 {
            let berth = ["b1", "b2", "b3", "b4"][next(4)];
            let (cube, item) = (["Log", "Mid"][next(2)], ["qty", "loop", "hide", "ring"][next(4)]);
            let model = db.model();
            let c = model.cube(cube).unwrap();
            let at = model.resolve(c, &[berth.into(), item.into()]).unwrap();
            if !model.rule_applies(c, &at).unwrap() {
                write(&db, cube, &[berth, item], [0.0, 1.0, 7.0][next(3)]);
            }
            let model = db.model();
            for name in ["Log", "Mid", "Zones"] {
                let c = model.cube(name).unwrap();
                for item in ITEMS {
                    let tell = |berth: &str| {
                        let at = model.resolve(c, &[berth.into(), item.into()]).unwrap();
                        // (A circle through more cells than an evaluation goes
                        // down is an error: no value either.)
                        saltydb_core::rules::read_telling(&model, c, &[&at])
                            .map_or((CellValue::Number(f64::NAN), true), |mut told| told.remove(0))
                    };
                    let totals: &[(&str, &[&str])] = match name {
                        "Zones" => &[("Coast", &["North", "South", "b4"]), ("Shore", &["South"])],
                        _ => &[("North", &["b1", "b2"]), ("All", &["b1", "b2", "b3", "b4"]), ("Spare", &["b3"])],
                    };
                    for (total, beneath) in totals {
                        let first = (next(2) == 0).then(|| tell(total));
                        let leaves: Vec<_> = beneath.iter().map(|b| tell(b)).collect();
                        let rests = leaves.iter().any(|l| l.1);
                        stats::take();
                        let (v, told) = tell(total);
                        listed += stats::take().undefined_leaves;
                        assert!(first.is_none_or(|f| f.1 == told), "{round}: {name} {item} {total}: told again");
                        // (A total without a value is one itself: a rule whose
                        // condition alone keeps it from a circle can have it
                        // over leaves that have theirs.)
                        let shown = matches!(v, CellValue::Number(n) if n.is_finite());
                        assert_eq!(told, rests || !shown, "{round}: {name} {item} {total} = {v:?}\n{}", texts(&model));
                        if !told {
                            let sum = leaves.iter().map(|l| l.0.as_number().unwrap()).sum::<f64>();
                            let near = v.as_number().is_some_and(|v| (v - sum).abs() <= 1e-9 * sum.abs().max(1.0));
                            assert!(near, "{round}: {name} {item} {total} = {v:?}, not {sum}\n{}", texts(&model));
                        }
                        match (told, v) {
                            (true, CellValue::Number(n)) if n.is_finite() => passed_over += 1,
                            (true, _) => resting += 1,
                            _ => clean += 1,
                        }
                    }
                }
            }
        }
    }
    // (Each kind came up, and some totals were told from their leaves.)
    println!("no value {resting}, passed over {passed_over}, none {clean}, leaves {listed}");
    assert!(resting > 100 && passed_over > 100 && clean > 100 && listed > 100);
}

/// What the question costs, over 24,000 rule leaves (2,000 sites in 20
/// zones, 12 months) read by a grid of 20 rights, one a zone: nothing where
/// no rule can pass over a cell without a value; otherwise the leaves that
/// may, once, and after a write those it leads to. A query without a right
/// asks nothing.
#[test]
fn what_a_right_over_large_totals_costs() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("L", dir.path());
    c.storage.sync_mode = SyncMode::Never;
    let db = Database::open(c).unwrap();
    let mut ops: Vec<Op> = ["Site", "Month", "Item", "Part"].map(|d| Op::CreateDimension { name: d.into() }).into();
    for z in 0..20 {
        ops.push(element("Site", &format!("z{z}"), ElementType::Consolidated));
    }
    for s in 0..2000 {
        ops.push(element("Site", &format!("s{s}"), ElementType::Numeric));
        ops.push(under("Site", &format!("z{}", s % 20), &format!("s{s}"), 1.0));
    }
    ops.push(element("Month", "Year", ElementType::Consolidated));
    for m in 0..12 {
        ops.push(element("Month", &format!("m{m}"), ElementType::Numeric));
        ops.push(under("Month", "Year", &format!("m{m}"), 1.0));
    }
    for i in ["units", "price", "cost", "revenue", "large", "margin", "flag"] {
        ops.push(element("Item", i, ElementType::Numeric));
    }
    ops.push(element("Part", "load", ElementType::Numeric));
    let cube = |name: &str, dims: &[&str]| Op::CreateCube {
        name: name.into(),
        dimensions: dims.iter().map(|d| d.to_string()).collect(),
    };
    ops.push(cube("Sales", &["Site", "Month", "Item"]));
    ops.push(cube("Deck", &["Site", "Part"]));
    ops.push(Op::CreateGroup { name: "Crew".into() });
    ops.push(cube("}CellSecurity_Deck", &["Site", "}Groups"]));
    db.execute(ops).unwrap();
    let model = db.model();
    let sales = model.cube("Sales").unwrap();
    let mut cells = Vec::new();
    for s in 0..2000 {
        for m in 0..12 {
            for (item, v) in [("units", 2.0), ("price", 3.0), ("cost", 4.0)] {
                let at = [format!("s{s}"), format!("m{m}"), item.to_string()];
                let at: Vec<_> = at.iter().map(|e| e.as_str().into()).collect();
                cells.push(CellWrite { coords: model.resolve(sales, &at).unwrap(), value: v.into() });
            }
        }
    }
    db.execute(vec![Op::WriteCells { cube: "Sales".into(), cells }]).unwrap();
    rules(
        &db,
        "Sales",
        "['revenue'] = N: ['units'] * ['price']; ['large'] = N: IF(['revenue'] > 5, 1, 2);
         ['margin'] = N: ['revenue'] / ['cost']; ['flag'] = N: IF(['margin'] > 1, 1, 2);",
    );
    // The rights of a grid of the 20 zones, as one request asks them.
    let grid = || {
        stats::take();
        let model = db.model();
        let deck = model.cube("Deck").unwrap();
        let user = Principal::new("u".into(), vec!["Crew".into()], false);
        let rights = user.cell_security(&model, deck).unwrap();
        let level =
            |z: usize| rights.level(&model.resolve(deck, &[format!("z{z}").as_str().into(), "load".into()]).unwrap());
        let got: Vec<_> = (0..20).map(level).collect();
        (got, stats::take())
    };
    let secure = |item: &str| {
        let text = format!("[] = S: IF(DB('Sales', !Site, 'Year', '{item}') > 0, 'READ', 'WRITE');");
        rules(&db, "}CellSecurity_Deck", &text);
    };
    for (item, leaves) in [("revenue", 0), ("large", 0), ("margin", 0), ("flag", 24_000)] {
        secure(item);
        for n in 0..3 {
            if n == 2 {
                write(&db, "Sales", &["s25", "m3", "units"], 5.0);
            }
            let started = std::time::Instant::now();
            let (got, done) = grid();
            assert!(got.iter().all(|l| *l == READ), "{item}, {n}");
            // (Written, one leaf is asked about again; the totals of the
            // other zones are found to be as they were.)
            let want = [leaves, 0, u64::from(leaves > 0)][n];
            assert_eq!(done.undefined_leaves, want, "{item}, {n}");
            assert_eq!(done.undefined_asked, if leaves == 0 || n == 1 { 0 } else { 20 }, "{item}, {n}");
            println!(
                "{item} {n}: {:?}, rule cells {}, leaves summed {}, by the question {}",
                started.elapsed(),
                done.reads,
                done.consolidated_cells,
                done.undefined_leaves
            );
        }
        write(&db, "Sales", &["s25", "m3", "units"], 2.0);
    }
    // One site without a cost: no margin, and its zone has no right.
    write(&db, "Sales", &["s25", "m3", "cost"], 0.0);
    for _ in 0..2 {
        assert_eq!(grid().0, (0..20).map(|z| if z == 5 { NONE } else { READ }).collect::<Vec<_>>());
    }
    // Without a right: the same totals, read by a query.
    stats::take();
    let model = db.model();
    let sales = model.cube("Sales").unwrap();
    let at = |z: usize| model.resolve(sales, &[format!("z{z}").as_str().into(), "Year".into(), "flag".into()]).unwrap();
    let all: Vec<Vec<u32>> = (0..20).map(at).collect();
    model.read_many(sales, &all.iter().map(Vec::as_slice).collect::<Vec<_>>()).unwrap();
    let done = stats::take();
    assert_eq!((done.undefined_asked, done.undefined_leaves), (0, 0));
}

/// Another node leads Log: what it tells of a cell is taken with its value,
/// for a right alone, whether it was read for a query before or not, and
/// together for the leaves of a total.
#[test]
fn a_cell_of_another_node_is_told_with_what_it_rests_on() {
    use saltydb_core::places::Places;
    use saltydb_core::rules::{read_telling, read_total, with_remote_memo, with_router, CellRouter, Totals};
    use saltydb_core::{Cube, Model, Result};
    use std::sync::atomic::{AtomicU64, Ordering};
    #[derive(Default)]
    struct Elsewhere {
        read: AtomicU64,
        told: AtomicU64,
    }
    impl CellRouter for Elsewhere {
        fn read(&self, model: &Model, cube: &Cube, coords: &[u32]) -> Result<CellValue> {
            self.read.fetch_add(u64::from(cube.name() == "Log"), Ordering::Relaxed);
            model.read_cell(cube, coords)
        }
        fn read_telling(&self, model: &Model, cube: &Cube, coords: Places) -> Result<Vec<(CellValue, bool)>> {
            self.told.fetch_add(1, Ordering::Relaxed);
            read_telling(model, cube, &coords.refs())
        }
        fn read_total(&self, model: &Model, cube: &Cube, coords: &[u32], totals: &Totals) -> Result<CellValue> {
            read_total(model, cube, coords, totals)
        }
        fn local(&self, cube: &Cube) -> bool {
            cube.name() != "Log"
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    rules(&db, "Log", LOG);
    rules(
        &db,
        "Mid",
        "['hide'] = N: DB('Log', !Berth, 'hide'); ['sum'] = N: DB('Log', 'North', 'hide'); \
         ['on'] = N: DB('Log', 'South', 'hide');",
    );
    let model = db.model();
    let mid = model.cube("Mid").unwrap();
    let node = Elsewhere::default();
    let at = |berth: &str, item: &str| model.resolve(mid, &[berth.into(), item.into()]).unwrap();
    let tell = |berth: &str, item: &str| read_telling(&model, mid, &[&at(berth, item)]).unwrap().remove(0);
    let ask = || {
        for (berth, item, v, rests) in [
            ("b1", "hide", 5.0, true),
            ("b3", "hide", 5.0, false),
            ("All", "hide", 20.0, true),
            ("South", "hide", 10.0, false),
            ("b4", "sum", 10.0, true),
            ("b1", "on", 10.0, false),
            ("South", "sum", 20.0, true),
            ("North", "on", 20.0, false),
        ] {
            assert_eq!(tell(berth, item), (CellValue::Number(v), rests), "{berth} {item}");
        }
    };
    with_router(&node, || {
        with_remote_memo(ask);
        ask();
        // (Read for a query first, and remembered without what it rests on.)
        with_remote_memo(|| {
            model.read_cell(mid, &at("b1", "hide")).unwrap();
            model.read_many(mid, &[&at("All", "hide"), &at("South", "sum")]).unwrap();
            ask();
            // (Told now: not asked for again.)
            let trips = node.told.load(Ordering::Relaxed);
            ask();
            assert_eq!(node.told.load(Ordering::Relaxed), trips);
        });
        let trips = node.told.load(Ordering::Relaxed);
        with_remote_memo(|| assert!(tell("All", "hide").1));
        assert_eq!(node.told.load(Ordering::Relaxed) - trips, 1, "the leaves of a total are asked for together");
        // A query asks for no more than values.
        let trips = node.told.load(Ordering::Relaxed);
        assert_eq!(model.read_cell(mid, &at("All", "hide")).unwrap(), CellValue::Number(20.0));
        assert_eq!(node.told.load(Ordering::Relaxed), trips);
        assert!(node.read.load(Ordering::Relaxed) > 0);
    });
}

/// A statement with a long row of operators is looked through on a stack
/// of its own.
#[test]
fn a_long_row_of_operators_beneath_a_total() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    let row = "['qty'] + ".repeat(1990);
    rules(&db, "Log", &format!("['b1', 'loop'] = N: ['loop'] + 1; ['hide'] = N: {row}IF(['loop'] > 0, 9, 5);"));
    secure(&db, "DB('Log', 'North', 'hide')", "DB('Log', 'South', 'hide')");
    // (On a thread of a small stack, as a request's may have left.)
    let asked = std::thread::Builder::new().stack_size(512 << 10).spawn(move || levels(&db)).unwrap();
    assert_eq!(asked.join().unwrap(), [NONE, NONE, READ]);
}

/// The cells of an attribute cube are text to its rules, those of a numeric
/// attribute too: what they give is followed as any other cell is.
#[test]
fn a_numeric_attribute_given_by_a_rule_is_followed() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    let (name, kind) = ("Score".to_string(), saltydb_core::dimension::AttributeKind::Numeric);
    db.execute(vec![Op::AddAttribute { dimension: "Berth".into(), name, kind }]).unwrap();
    const SCORES: &str = "}ElementAttributes_Berth";
    rules(&db, "Log", LOG);
    rules(&db, SCORES, "['Score'] = S: IF(DB('Log', !Berth, 'loop') > 0, '9', '5');");
    let by_name = "ATTRN('Berth', !Berth, 'Score')";
    let by_cell = "DB('}ElementAttributes_Berth', !Berth, 'Score')";
    for score in [by_name, by_cell] {
        rules(&db, "Mid", &format!("['sum'] = N: IF({score} > 6, 1, 2);"));
        // (5 a berth: 2 each.)
        assert_eq!(number(&db, "Mid", &["North", "sum"]), 4.0, "{score}");
        told_apart(&db, "DB('Mid', 'b1', 'sum')", "DB('Mid', 'b2', 'sum')");
        told_apart(&db, "DB('Mid', 'North', 'sum')", "DB('Mid', 'South', 'sum')");
        told_apart(&db, "DB('Mid', 'All', 'sum')", "DB('Mid', 'b3', 'sum')");
    }
    // Round in a circle through the attribute itself.
    rules(&db, "Mid", "['b1', 'ring'] = N: ATTRN('Berth', 'b1', 'Score') + 1; ['sum'] = N: IF(['ring'] > 0, 1, 2);");
    rules(&db, SCORES, "['Score'] = S: IF(DB('Mid', !Berth, 'ring') > 0, '9', '5');");
    told_apart(&db, "DB('Mid', 'b1', 'sum')", "DB('Mid', 'b2', 'sum')");
    told_apart(&db, "DB('Mid', 'North', 'sum')", "DB('Mid', 'South', 'sum')");
}

/// A numeric attribute whose own rule divides by an empty cell has no value,
/// which its element's cells rest on.
#[test]
fn a_numeric_attribute_whose_rule_gives_none_is_followed() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    let (name, kind) = ("Score".to_string(), saltydb_core::dimension::AttributeKind::Numeric);
    db.execute(vec![Op::AddAttribute { dimension: "Berth".into(), name, kind }]).unwrap();
    for b in ["b2", "b3", "b4"] {
        write(&db, "Log", &[b, "qty"], 2.0);
    }
    for area in ["['Score']", "[]"] {
        rules(&db, "}ElementAttributes_Berth", &format!("{area} = S: 10 / DB('Log', !Berth, 'qty');"));
        for score in ["ATTRN('Berth', !Berth, 'Score')", "DB('}ElementAttributes_Berth', !Berth, 'Score')"] {
            rules(&db, "Mid", &format!("['sum'] = N: IF({score} > 6, 1, 2);"));
            assert_eq!(number(&db, "Mid", &["All", "sum"]), 7.0, "{score}");
            told_apart(&db, "DB('Mid', 'b1', 'sum')", "DB('Mid', 'b2', 'sum')");
            told_apart(&db, "DB('Mid', 'North', 'sum')", "DB('Mid', 'South', 'sum')");
            told_apart(&db, "DB('Mid', 'All', 'sum')", "DB('Mid', 'b3', 'sum')");
            // (Something to divide by, and none again.)
            write(&db, "Log", &["b1", "qty"], 2.0);
            assert_eq!(levels(&db), [READ, READ, READ], "{score}");
            write(&db, "Log", &["b1", "qty"], 0.0);
            assert_eq!(levels(&db), [NONE, NONE, READ], "{score}");
        }
    }
}

/// Arithmetic without a value because of what a rule gives a total, beneath
/// which nothing is held: it was looked for where the leaves of that total
/// hold something, and nowhere else.
#[test]
fn arithmetic_that_rests_on_a_total_a_rule_gives() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    write(&db, "Log", &["b2", "qty"], -0.25);
    let given = "['sum'] = C: ['qty'] * 2;";
    for (n, ratio) in [
        "1 / (1 + {sum})",
        "{sum} / ['none']",
        "MAX(1 / (1 + {sum}), 0)",
        "(1 + {sum}) ^ -1",
        "IF({sum} = -1, 1 / (1 + {sum}), 0)",
    ]
    .into_iter()
    .enumerate()
    {
        let rule = |sum: &str| {
            let ratio = ratio.replace("{sum}", sum);
            format!(
                "['ratio'] = N: {ratio}; ['hide'] = N: IF(['ratio'] > 5, 1, 2); ['open'] = N: IF(['on'] > 5, 1, 2);"
            )
        };
        for (cube, sum) in [("Mid", "DB('Log', 'All', 'sum')"), ("Log", "['All', 'sum']")] {
            rules(&db, "Log", given);
            write(&db, "Log", &["b1", "qty"], -0.25);
            rules(&db, cube, &format!("{} {}", if cube == "Log" { given } else { "" }, rule(sum)));
            assert_eq!(number(&db, "Log", &["All", "sum"]), -1.0);
            let figure = |at: &str, item: &str| format!("DB('{cube}', '{at}', '{item}')");
            told_apart(&db, &figure("b1", "hide"), &figure("b1", "open"));
            told_apart(&db, &figure("All", "hide"), &figure("All", "open"));
            // (The second is without a value whatever the total.)
            write(&db, "Log", &["b1", "qty"], if n == 1 { 0.25 } else { 1.0 });
            assert_eq!(levels(&db), [READ, READ, READ], "{cube} {ratio}");
            write(&db, "Log", &["b1", "qty"], -0.25);
            assert_eq!(levels(&db), [NONE, NONE, READ], "{cube} {ratio}");
        }
    }
    // What the total is divided by changes it too.
    rules(&db, "Log", "['sum'] = C: ['on'] / ['qty'];");
    rules(&db, "Mid", "['ratio'] = N: 1 / (1 + DB('Log', 'All', 'sum')); ['hide'] = N: IF(['ratio'] > 5, 1, 2);");
    write(&db, "Log", &["b3", "on"], 0.5);
    secure(&db, "DB('Mid', 'All', 'hide')", "DB('Mid', 'All', 'open')");
    for (qty, level) in [(1.0, READ), (-0.25, NONE), (1.0, READ)] {
        write(&db, "Log", &["b1", "qty"], qty);
        assert_eq!(levels(&db), [level, level, READ], "{qty}");
    }
}

/// Cube Zones of Zone x Item: North, South and b4 (a leaf of Berth) are
/// leaves under Coast, South under Shore too.
fn zones(db: &Db) {
    let mut ops = vec![Op::CreateDimension { name: "Zone".into() }];
    ops.extend(["Coast", "Shore"].map(|z| element("Zone", z, ElementType::Consolidated)));
    for z in ["North", "South", "b4"] {
        ops.push(element("Zone", z, ElementType::Numeric));
        ops.push(under("Zone", "Coast", z, 1.0));
    }
    ops.push(under("Zone", "Shore", "South", 1.0));
    ops.push(Op::CreateCube { name: "Zones".into(), dimensions: vec!["Zone".into(), "Item".into()] });
    db.execute(ops).unwrap();
}

/// A cube of zones over a cube of berths: a leaf here has the name of a
/// consolidation there, whose leaves are what it reads and what a right
/// rests on.
#[test]
fn a_leaf_named_as_a_consolidation_of_the_cube_it_reads() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    zones(&db);
    for (berth, v) in [("b1", 3.0), ("b2", 4.0), ("b4", 5.0)] {
        write(&db, "Log", &[berth, "qty"], v);
    }
    // An error cell and a circular one of a berth, passed over by a zone.
    for text in [
        "['ratio'] = N: ['qty'] / ['none'];",
        "['b1', 'loop'] = N: ['loop'] + 1; ['ratio'] = N: IF(['loop'] > 0, 9, 5);",
    ] {
        for b in ["b2", "b4"] {
            write(&db, "Log", &[b, "none"], 1.0);
        }
        rules(&db, "Log", text);
        rules(&db, "Zones", "['over'] = N: IF(DB('Log', !Zone, 'ratio') > 1, 1, 2);");
        assert_eq!(number(&db, "Zones", &["Coast", "over"]), 3.0);
        told_apart(&db, "DB('Zones', 'North', 'over')", "DB('Zones', 'South', 'over')");
        told_apart(&db, "DB('Zones', 'Coast', 'over')", "DB('Zones', 'Shore', 'over')");
    }
    // Followed from what is written, both ways.
    rules(&db, "Log", "['loop'] = N: IF(['on'] = 1, ['loop'], ['qty']); ['ratio'] = N: IF(['loop'] > 0, 9, 5);");
    for _ in 0..2 {
        assert_eq!(levels(&db), [READ, READ, READ]);
        write(&db, "Log", &["b1", "on"], 1.0);
        assert_eq!(levels(&db), [NONE, NONE, READ]);
        write(&db, "Log", &["b1", "on"], 0.0);
    }
}

/// A cube a rule reads, deleted, made again and written as often, has the
/// versions of the first and other cells: a right is of those.
#[test]
fn a_cube_made_again_beneath_a_total() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    let make = |on: f64| {
        let dimensions = vec!["Berth".into(), "Item".into()];
        db.execute(vec![Op::CreateCube { name: "Switch".into(), dimensions }]).unwrap();
        write(&db, "Switch", &["b1", "on"], on);
    };
    make(0.0);
    rules(
        &db,
        "Mid",
        "['loop'] = N: IF(DB('Switch', !Berth, 'on') = 1, ['loop'], 1); ['hide'] = N: IF(['loop'] > 0, 9, 5);",
    );
    secure(&db, "DB('Mid', 'All', 'hide')", "DB('Mid', 'South', 'hide')");
    for on in [1.0, 0.0, 1.0] {
        let before = 1.0 - on;
        let closed = if before == 1.0 { NONE } else { READ };
        assert_eq!(levels(&db), [closed, closed, READ], "before {on}");
        db.execute(vec![Op::DeleteCube { name: "Switch".into() }]).unwrap();
        make(on);
        let closed = if on == 1.0 { NONE } else { READ };
        assert_eq!(levels(&db), [closed, closed, READ], "{on}");
        assert_eq!(number(&db, "Mid", &["All", "hide"]), if on == 1.0 { 32.0 } else { 36.0 });
    }
}

/// The cells arithmetic can leave without a value are those with a number
/// to divide: a margin over 30 million cells, 600 of them filled, is told
/// from those 600.
#[test]
fn a_margin_is_followed_from_what_it_divides() {
    let dir = tempfile::tempdir().unwrap();
    let db = wharf(dir.path());
    let mut ops: Vec<Op> = ["Make", "Buyer"].map(|d| Op::CreateDimension { name: d.into() }).into();
    for (d, n) in [("Make", 6000), ("Buyer", 5000)] {
        ops.push(element(d, "Any", ElementType::Consolidated));
        ops.push(element(d, "Some", ElementType::Consolidated));
        for i in 0..n {
            ops.push(element(d, &format!("e{i}"), ElementType::Numeric));
            ops.push(under(d, "Any", &format!("e{i}"), 1.0));
            if i >= 600 {
                ops.push(under(d, "Some", &format!("e{i}"), 1.0));
            }
        }
    }
    for i in ["cost", "revenue", "margin", "good"] {
        ops.push(element("Item", i, ElementType::Numeric));
    }
    ops.push(Op::CreateCube { name: "Sales".into(), dimensions: ["Make", "Buyer", "Item"].map(String::from).into() });
    db.execute(ops).unwrap();
    let model = db.model();
    let sales = model.cube("Sales").unwrap();
    let mut cells = Vec::new();
    for i in 0..600 {
        let e = format!("e{i}");
        for (item, v) in [("cost", 2.0), ("revenue", 4.0)] {
            let coords = model.resolve(sales, &[e.as_str().into(), e.as_str().into(), item.into()]).unwrap();
            cells.push(CellWrite { coords, value: v.into() });
        }
    }
    db.execute(vec![Op::WriteCells { cube: "Sales".into(), cells }]).unwrap();
    for margin in [
        "1 - ['cost'] / ['revenue']",
        "100 * (1 - ['cost'] / ['revenue']) + 5",
        "IF(['cost'] = 0, 1, 1 - ['cost'] / ['revenue'])",
        "MIN(1, 1 - (['cost'] * 1) / ['revenue'])",
    ] {
        rules(&db, "Sales", &format!("['margin'] = N: {margin}; ['good'] = N: IF(['margin'] > 0.3, ['revenue'], 0);"));
        write(&db, "Sales", &["e7", "e7", "revenue"], 4.0);
        assert_eq!(number(&db, "Sales", &["Any", "Any", "good"]), 2400.0, "{margin}");
        secure(&db, "DB('Sales', 'Any', 'Any', 'good')", "DB('Sales', 'Some', 'Any', 'good')");
        stats::take();
        assert_eq!(levels(&db), [READ, READ, READ], "{margin}");
        let gone_through = stats::take().undefined_leaves;
        assert!((600..=1200).contains(&gone_through), "{margin}: {gone_through}");
        // A cost without a revenue.
        write(&db, "Sales", &["e7", "e7", "revenue"], 0.0);
        assert_eq!(levels(&db), [NONE, NONE, READ], "{margin}");
        rules(
            &db,
            "Sales",
            &format!("['margin'] = N: 0 + {margin}; ['good'] = N: IF(['margin'] > 0.3, ['cost'], ['cost'] * 2);"),
        );
        secure(&db, "DB('Sales', 'Any', 'Any', 'good')", "DB('Sales', 'Some', 'Any', 'good')");
        assert_eq!(levels(&db), [NONE, NONE, READ], "{margin}: asked first");
    }
    // A quotient that has a value where all it reads is empty: as many
    // cells can have none as hold something it reads.
    for margin in ["1 / (3 - ['cost'])", "ABS(-1 / (3 - ['cost']))", "LN(3 - ['cost']) + 1"] {
        write(&db, "Sales", &["e7", "e7", "cost"], 2.0);
        rules(&db, "Sales", &format!("['margin'] = N: {margin}; ['good'] = N: IF(['margin'] > 0.3, ['revenue'], 0);"));
        secure(&db, "DB('Sales', 'Any', 'Any', 'good')", "DB('Sales', 'Some', 'Any', 'good')");
        stats::take();
        assert_eq!(levels(&db), [READ, READ, READ], "{margin}");
        let gone_through = stats::take().undefined_leaves;
        assert!((600..=1200).contains(&gone_through), "{margin}: {gone_through}");
        write(&db, "Sales", &["e7", "e7", "cost"], 3.0);
        assert_eq!(levels(&db), [NONE, NONE, READ], "{margin}");
    }
}
