//! What a total over balances carried forward costs when its leaves are
//! split between threads, held by the work counted and not by the clock: the
//! rule cells worked out in all (against an opening and a closing a leaf,
//! which is what one thread works out), those of the fullest thread (what
//! the split comes to on idle processors: a twelfth of the cells at best on
//! twelve), the way the leaves went (the first slots of the chunks tried,
//! the passes of even chunks, a split by series) and what a read takes for
//! a moment. Each shape on each number of threads has its own row in
//! `BOUNDS` at the end: what it costs today and a little over (a fiftieth
//! of the cells in all, a thirtieth of the fullest thread's), so that a
//! change which gives a gain back fails here whatever the machine and its
//! load. The totals are the leaves' sums every time, worked out in a plain
//! loop.
//!
//! A kernel follows a chain 16,384 cells down. Most shapes here are a tenth
//! of the size they stand for and the kernels' depth is held to a tenth
//! (`tuning::KERNEL_DEPTH_CELLS`): every limit of the split is a share of
//! the leaves or of that depth, so 2 series of 2,000 periods go the way 2 of
//! 20,000 do (the full sizes are in `the_full_sizes_cost_what_their_tenths_do`,
//! which takes three minutes without optimisation and is not run by default).
//!
//! With `WORK_SHOW` set, each row is printed as it is counted.

#[path = "roll_forward/model.rs"]
mod model;

use model::*;
use saltydb_core::rules::{stats, tuning};
use saltydb_core::{CellWrite, ElementSpec, Op};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Counting;
static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let now = NOW.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(now, Relaxed);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        NOW.fetch_sub(layout.size(), Relaxed);
        System.dealloc(ptr, layout)
    }
}

/// (Counted for the tests of what a read takes: the tests run one at a
/// time, so what is allocated meanwhile is the read's.)
#[global_allocator]
static COUNTING: Counting = Counting;

fn show() -> bool {
    std::env::var_os("WORK_SHOW").is_some()
}

/// A test's run: one at a time, small blocks on threads, and every row over
/// its bound told together when it ends.
struct Work {
    over: Vec<String>,
    started: std::time::Instant,
    _held: Vec<tuning::Held>,
    _one: std::sync::MutexGuard<'static, ()>,
}

impl Work {
    fn start() -> Work {
        let _one = serial();
        Work { over: Vec::new(), started: std::time::Instant::now(), _held: small_blocks_on_threads(), _one }
    }

    /// Holds what was counted for a read against its row: the way the
    /// leaves went, and the cells worked out in all and by the fullest
    /// thread, in thousandths of `cells`.
    fn row(&mut self, name: &str, threads: usize, s: &stats::Stats, cells: u64) {
        let reads = (s.kernel_series_reads * 1000).div_ceil(cells);
        let busiest = (s.kernel_series_busiest * 1000).div_ceil(cells);
        self.bound(name, threads, way(s), reads, busiest);
    }

    /// A row of any two figures: neither over its bound, the way as told.
    fn bound(&mut self, name: &str, threads: usize, way: (u64, u64, u64), a: u64, b: u64) {
        if show() {
            println!("W|{name}|{threads}|{},{},{}|{a}|{b}", way.0, way.1, way.2);
        }
        match BOUNDS.iter().find(|row| row.0 == name && row.1 == threads) {
            None => self.over.push(format!("{name}, {threads} threads: no row ({way:?}, {a}, {b})")),
            Some(&(_, _, w, most_a, most_b)) => {
                if way != w || a > most_a || b > most_b {
                    self.over
                        .push(format!("{name}, {threads} threads: {way:?} {a} {b}, held to {w:?} {most_a} {most_b}"));
                }
            }
        }
    }

    /// A cube read anew on each number of threads: its total the leaves'
    /// sum, its work within its row.
    fn rows(&mut self, name: &str, c: &Cut, threads: &[usize]) -> Vec<stats::Stats> {
        let want = c.want(None);
        threads
            .iter()
            .map(|&t| {
                let (total, s) = c.read(t);
                assert_eq!(total, want, "{name}, {t} threads");
                self.row(name, t, &s, c.cells());
                s
            })
            .collect()
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        if show() {
            println!("T|{:?}|{:.1} s", std::thread::current().name(), self.started.elapsed().as_secs_f64());
        }
        if !self.over.is_empty() && !std::thread::panicking() {
            panic!("over their bounds:\n{}", self.over.join("\n"));
        }
    }
}

/// A tenth of what a kernel follows a chain down.
fn a_tenth_as_deep() -> tuning::Held {
    tuning::hold(&tuning::KERNEL_DEPTH_CELLS, 1_638)
}

/// Series of items not listed, their chains cut every `every` periods (0:
/// not at all).
fn series(items: usize, periods: usize, every: usize) -> Cut {
    Cut::new(&RIPM, Rules::Classic, items, periods, move |_| every)
}

/// The same with the items listed in the statements.
fn listed(items: usize, periods: usize, every: usize) -> Cut {
    Cut { listed: true, ..series(items, periods, every) }
}

fn coords(m: &Model, names: &[String]) -> Vec<u32> {
    let specs: Vec<ElementSpec> = names.iter().map(ElementSpec::new).collect();
    let model = m.db.model();
    model.resolve(model.cube("Bal").unwrap(), &specs).unwrap()
}

/// What `f` counts.
fn counted<R>(threads: usize, f: impl FnOnce() -> R) -> (R, stats::Stats) {
    let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
    stats::take();
    let out = f();
    (out, stats::take())
}

/// What `f` takes for a moment over what is held before it, in bytes.
fn peak<R>(f: impl FnOnce() -> R) -> (R, usize) {
    let before = NOW.load(Relaxed);
    PEAK.store(before, Relaxed);
    let out = f();
    (out, PEAK.load(Relaxed).saturating_sub(before))
}

// Few long series, at the kernels' full depth.

/// One series of 1,500 periods. On two threads the first slots are tried a
/// sixteenth of a chunk down and the series is one thread's (a fiftieth
/// over its cells); on three and more it is too few: the chunks go as far
/// down as they are long, the first is done and the others' work is handed
/// on, no more than twice the cells in all and the fullest thread never
/// over the whole series. (Even chunks with no limit: 6.5 times the cells
/// on twelve threads.)
#[test]
fn one_series_of_1500_periods_costs_no_more_than_twice_one_threads_work() {
    let mut w = Work::start();
    w.rows("1 series of 1,500", &series(1, 1_500, 0), &[2, 3, 4, 8, 12]);
}

/// Two series of 1,500 periods: a thread each up to four threads, at a
/// fiftieth over; chunks first on eight and twelve.
#[test]
fn two_series_of_1500_periods_are_a_threads_work_each() {
    let mut w = Work::start();
    w.rows("2 series of 1,500", &series(2, 1_500, 0), &[2, 3, 4, 8, 12]);
}

/// Three series of 1,500 periods.
#[test]
fn three_series_of_1500_periods_are_a_threads_work_each() {
    let mut w = Work::start();
    w.rows("3 series of 1,500", &series(3, 1_500, 0), &[2, 3, 4, 8, 12]);
}

/// Five series of 1,500 periods: the chunks go no further down than a
/// fifth of the longest series (down five as far as a chunk is long cost
/// more than the series).
#[test]
fn five_series_of_1500_periods_are_a_threads_work_each() {
    let mut w = Work::start();
    w.rows("5 series of 1,500", &series(5, 1_500, 0), &[2, 3, 4, 8, 12]);
}

// Few long series, a tenth of 20,000 and of 40,000 periods.

/// One, two, three and five series of 2,000 periods at a tenth of the
/// depth (20,000 at the full one), on two, four and twelve threads.
#[test]
fn one_series_of_a_tenth_of_20000_periods() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    w.rows("1 series of 2,000, a tenth", &series(1, 2_000, 0), &[2, 4, 12]);
}

#[test]
fn two_series_of_a_tenth_of_20000_periods() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    w.rows("2 series of 2,000, a tenth", &series(2, 2_000, 0), &[2, 4, 12]);
}

#[test]
fn three_series_of_a_tenth_of_20000_periods() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    w.rows("3 series of 2,000, a tenth", &series(3, 2_000, 0), &[2, 4, 12]);
}

#[test]
fn five_series_of_a_tenth_of_20000_periods() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    w.rows("5 series of 2,000, a tenth", &series(5, 2_000, 0), &[2, 4, 12]);
}

/// One, two, three and five series of 4,000 periods at a tenth of the
/// depth (40,000 at the full one), on three, eight and twelve threads: a
/// thread's even share of one series is further down than a kernel goes,
/// and the total is read all the same from what the chunks hand on (it was
/// "recursive" on three and four threads).
#[test]
fn one_series_of_a_tenth_of_40000_periods() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    w.rows("1 series of 4,000, a tenth", &series(1, 4_000, 0), &[3, 4, 8, 12]);
}

#[test]
fn two_series_of_a_tenth_of_40000_periods() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    w.rows("2 series of 4,000, a tenth", &series(2, 4_000, 0), &[3, 8, 12]);
}

#[test]
fn three_series_of_a_tenth_of_40000_periods() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    w.rows("3 series of 4,000, a tenth", &series(3, 4_000, 0), &[3, 8, 12]);
}

#[test]
fn five_series_of_a_tenth_of_40000_periods() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    w.rows("5 series of 4,000, a tenth", &series(5, 4_000, 0), &[3, 12]);
}

// Many series.

/// Thirteen series of 3,000 periods on twelve threads: one more than the
/// threads. The first slots are tried and out of reach, and the series go
/// a bucket at a time: no cell twice but those tried (a thirtieth over),
/// the fullest thread at two series of the thirteen. A fifth of the
/// periods on two, four and eight threads.
#[test]
fn thirteen_series_are_split_by_series_with_no_cell_twice() {
    let mut w = Work::start();
    let mut seen = w.rows("13 series of 3,000", &listed(13, 3_000, 0), &[12]);
    seen.extend(w.rows("13 series of 600", &listed(13, 600, 0), &[2, 4, 8]));
    for s in seen {
        assert_eq!(way(&s), (1, 0, 1), "{s:?}");
        assert_eq!(s.kernel_series_handed, 2, "nothing but the first cell tried is handed on: {s:?}");
    }
}

/// Two hundred series of 300 periods on twelve threads: split by series
/// at once, every cell once, no thread much over its share. A fifth of the
/// periods on two, four and eight threads.
#[test]
fn two_hundred_series_are_split_by_series_with_no_cell_twice() {
    let mut w = Work::start();
    for (name, c, threads) in [
        ("200 series of 300", series(200, 300, 0), &[12][..]),
        ("200 series of 60", series(200, 60, 0), &[2, 4, 8][..]),
    ] {
        for s in w.rows(name, &c, threads) {
            assert!(s.kernel_series_reads <= c.cells(), "{name}: {s:?}");
            assert_eq!((way(&s), s.kernel_series_handed), ((0, 0, 1), 0), "{name}: {s:?}");
        }
    }
}

/// Three thousand series of a year on twelve threads, the items listed:
/// the same. A thousand on two, four and eight threads.
#[test]
fn three_thousand_series_of_a_year_are_split_by_series_with_no_cell_twice() {
    let mut w = Work::start();
    for (name, c, threads) in [
        ("3,000 series of 12", listed(3_000, 12, 0), &[12][..]),
        ("1,000 series of 12", listed(1_000, 12, 0), &[2, 4, 8][..]),
    ] {
        for s in w.rows(name, &c, threads) {
            assert!(s.kernel_series_reads <= c.cells(), "{name}: {s:?}");
            assert_eq!((way(&s), s.kernel_series_handed), ((0, 0, 1), 0), "{name}: {s:?}");
        }
    }
}

// Items listed in the statements, fewer than the threads, as many and more.

/// Eight listed items of 600 periods cut every 12, on twelve threads and
/// eight: one pass of even chunks, a tenth over the cells at most, and the
/// fullest thread at its even share (by series it had a whole series, or
/// two).
#[test]
fn listed_items_fewer_than_the_threads_cut_short_go_in_even_chunks() {
    let mut w = Work::start();
    w.rows("8 listed of 600 cut 12", &listed(8, 600, 12), &[8, 12]);
}

/// Twelve listed items of 400 periods cut every 12: the shape that took
/// twice as long by series (689 ms against 333 at ten times the periods).
#[test]
fn listed_items_as_many_as_the_threads_cut_short_go_in_even_chunks() {
    let mut w = Work::start();
    w.rows("12 listed of 400 cut 12", &listed(12, 400, 12), &[4, 8, 12]);
}

/// The same at its full size, 4,000 periods, on twelve threads (eleven
/// take leaves: 4,096 a thread at least as the server splits them, which
/// the small blocks here do not ask for).
#[test]
fn twelve_listed_items_of_4000_periods_cut_short_go_in_even_chunks() {
    let mut w = Work::start();
    let s = w.rows("12 listed of 4,000 cut 12", &listed(12, 4_000, 12), &[12]).remove(0);
    assert_eq!(way(&s), (1, 1, 0), "{s:?}");
}

/// Thirteen: one more than the threads.
#[test]
fn listed_items_one_more_than_the_threads_cut_short_go_in_even_chunks() {
    let mut w = Work::start();
    w.rows("13 listed of 400 cut 12", &listed(13, 400, 12), &[8, 12]);
}

/// Twenty-four: twice the threads.
#[test]
fn listed_items_twice_the_threads_cut_short_go_in_even_chunks() {
    let mut w = Work::start();
    w.rows("24 listed of 600 cut 12", &listed(24, 600, 12), &[8, 12]);
}

/// The same twelve items not listed go the same way (they went by series
/// before and after items listed were told apart: 641 ms against 326).
#[test]
fn items_not_listed_cut_short_go_in_even_chunks_as_listed_ones() {
    let mut w = Work::start();
    w.rows("12 not listed of 400 cut 12", &series(12, 400, 12), &[8, 12]);
}

/// Listed items whose chains are not cut stay a thread's work a series:
/// eight, twelve and thirteen. A twentieth over the cells at most; the
/// fullest thread has two series where two meet in a bucket (what it costs
/// today).
#[test]
fn listed_items_fewer_than_the_threads_not_cut_are_a_threads_work_each() {
    let mut w = Work::start();
    w.rows("8 listed of 600", &listed(8, 600, 0), &[4, 12]);
}

#[test]
fn listed_items_as_many_as_the_threads_not_cut_are_a_threads_work_each() {
    let mut w = Work::start();
    w.rows("12 listed of 400", &listed(12, 400, 0), &[4, 12]);
}

#[test]
fn listed_items_one_more_than_the_threads_not_cut_are_a_threads_work_each() {
    let mut w = Work::start();
    w.rows("13 listed of 400", &listed(13, 400, 0), &[4, 12]);
}

/// Not levelled with the even chunks of before: many listed items whose
/// chains are longer than the first slots are tried for so many series (40
/// of 4,000 periods cut every 100 took 1,014 ms against 727; here 26 of 650
/// cut every 50, tried 25 cells down). By series, at what that costs today:
/// no more may be worked out, and no thread may hold more.
#[test]
fn many_listed_items_cut_beyond_the_depth_tried_cost_no_more_than_today() {
    let mut w = Work::start();
    w.rows("26 listed of 650 cut 50", &listed(26, 650, 50), &[12]);
}

// Chains cut by stored balances.

/// Two series of 2,000 periods at a tenth of the depth, a stored balance
/// every period, every 12, 50, 200 and 800 (at the full depth: 20,000
/// periods cut every 1, 12, 500, 2,000 and 8,000), on four and twelve
/// threads. Cut every period and every 12, each chunk goes back to the cut
/// before it and no further.
#[test]
fn chains_cut_every_period_are_every_threads_work() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    w.rows("2 of 2,000 cut 1, a tenth", &series(2, 2_000, 1), &[4, 12]);
}

#[test]
fn chains_cut_every_year_are_every_threads_work() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    w.rows("2 of 2,000 cut 12, a tenth", &series(2, 2_000, 12), &[4, 12]);
}

/// Cut every 50 (500): further than a quarter of a chunk, which the chunks
/// once stopped at (three times slower by series).
#[test]
fn chains_cut_every_500_periods_are_every_threads_work() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    w.rows("2 of 2,000 cut 50, a tenth", &series(2, 2_000, 50), &[4, 12]);
}

/// Cut every 200 (2,000): longer than a chunk on twelve threads.
#[test]
fn chains_cut_every_2000_periods_cost_no_more_than_today() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    w.rows("2 of 2,000 cut 200, a tenth", &series(2, 2_000, 200), &[4, 12]);
}

/// Cut every 800 (8,000): as deep as a kernel goes.
#[test]
fn chains_cut_every_8000_periods_cost_no_more_than_today() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    w.rows("2 of 2,000 cut 800, a tenth", &series(2, 2_000, 800), &[4, 12]);
}

/// One series cut every 12 periods beside one cut every 230 (2,300).
#[test]
fn a_series_cut_often_beside_one_cut_rarely_costs_no_more_than_today() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    let c = Cut::new(&RIPM, Rules::Classic, 2, 2_000, |i| if i == 0 { 12 } else { 230 });
    w.rows("2 of 2,000 cut 12 and 230, a tenth", &c, &[4, 12]);
}

// Other shapes of cube.

/// Three listed items of 400 periods among thirty whose balances are
/// stored and passed on by a statement over every item: ten times the
/// leaves no chain holds. Only the listed items' leaves are gathered by
/// series, and their cells alone are worked out by those threads.
#[test]
fn chained_leaves_among_ten_times_as_many_no_chain_holds() {
    let mut w = Work::start();
    let (chained, items, periods) = (3, 33, 400);
    let m = Model::build(&Shape { density: 100, regions: 1, ..Shape::new(&RIPM, items, periods) }, Rules::Classic);
    m.drop_rules();
    let (mut want, mut cells) = (0.0, Vec::new());
    for i in 0..items {
        let mut balance = 0.0;
        for p in 0..periods {
            let l = L { i, p, ..L::default() };
            if i < chained {
                balance += m.expected(l, "Flow");
            } else {
                balance = (i + p % 7) as f64;
                cells.push(m.stored(l, "Closing", balance));
            }
            want += balance;
        }
    }
    m.db.execute(vec![Op::WriteCells { cube: "Bal".into(), cells }]).unwrap();
    let names = (0..chained).map(|i| format!("'i{i}'")).collect::<Vec<_>>().join(", ");
    let text = m.rule_text().replace("['Opening'] = N", &format!("[{{{names}}}, 'Opening'] = N"));
    let text = text.replace("['Closing'] = N", &format!("[{{{names}}}, 'Closing'] = N"));
    let text = format!("['Closing'] = N: IF(DIMIX('Period', !Period) < 0, 1, CONTINUE);\n{text}");
    for threads in [4, 12] {
        m.drop_rules();
        m.set_rules(&text);
        let (total, s) = counted(threads, || m.read(&[m.cell("Closing", &[])])[0]);
        assert_eq!(total, want, "{threads} threads");
        let leaves = (chained * periods) as u64;
        assert!(s.kernel_series_cells <= leaves, "{threads} threads: {s:?}");
        assert!(s.kernel_series_cells >= leaves - 2 * chained as u64, "{threads} threads: {s:?}");
        w.row("3 listed of 400 among 30 stored", threads, &s, 2 * leaves);
    }
}

/// The period first among the dimensions: a series is a run of leaves, and
/// the threads take runs of whole series. Every cell once.
#[test]
fn the_period_first_gives_each_thread_runs_of_whole_series() {
    let mut w = Work::start();
    let c = Cut::new(&[D::Period, D::Item, D::Measure], Rules::Classic, 24, 300, |_| 0);
    for s in w.rows("period first, 24 of 300", &c, &[2, 4, 8, 12]) {
        assert!(s.kernel_series_reads <= c.cells() + 12, "{s:?}");
        assert_eq!(s.kernel_series_cells, 0, "not gathered by hash: {s:?}");
    }
}

/// A cube of the measure and the period alone: every cell of one series.
/// Not cut, at a tenth of the depth (30,000 periods at the full one).
#[test]
fn a_cube_of_one_series_in_all_costs_no_more_than_twice_one_threads_work() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    let c = Cut::new(&[D::Measure, D::Period], Rules::Classic, 1, 3_000, |_| 0);
    w.rows("measure and period, 3,000, a tenth", &c, &[2, 4, 12]);
}

/// The same with the period first, its chain cut every 30 periods (a
/// month of days): every thread's work, in one pass.
#[test]
fn a_cube_of_one_series_in_all_cut_short_is_every_threads_work() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    let c = Cut::new(&[D::Period, D::Measure], Rules::Classic, 1, 3_000, |_| 30);
    w.rows("period and measure, 3,000 cut 30, a tenth", &c, &[2, 4, 12]);
}

/// Twelve listed items whose openings also take half of the first item's
/// last closing: an item named in a read makes them one series together.
/// Cut every 12 they are every thread's work; with the named item alone
/// cut, what that costs today.
#[test]
fn one_named_item_among_listed_ones_costs_no_more_than_today() {
    let mut w = Work::start();
    let (items, periods) = (12, 400);
    for (name, others) in [("12 listed of 400 cut 12, one named", 12), ("12 listed of 400, one named and cut", 0)] {
        let every = move |i: usize| if i == 0 { 12 } else { others };
        let c = Cut { listed: true, ..Cut::new(&RIPM, Rules::LiteralItem, items, periods, every) };
        let (mut want, mut last) = (0.0, vec![0.0; items]);
        for p in 0..periods {
            let named = last[0];
            for (i, last) in last.iter_mut().enumerate() {
                let l = L { i, p, ..L::default() };
                let opening = match every(i) {
                    n if n > 0 && p % n == 0 => Cut::balance(l),
                    _ if p == 0 => 0.0,
                    _ => *last + named * 0.5,
                };
                *last = opening + c.m.expected(l, "Flow");
                want += *last;
            }
        }
        for threads in [4, 12] {
            let (total, s) = c.read(threads);
            assert_eq!(total, want, "{name}, {threads} threads");
            w.row(name, threads, &s, c.cells());
        }
    }
}

// What earlier reads left, and other views of the cells.

/// Half of the periods, every other item and one item read after the grand
/// total: their leaves are found kept, and no rule cell is worked out.
#[test]
fn totals_read_after_the_grand_total_work_no_leaf_out_again() {
    let mut w = Work::start();
    let c = listed(12, 400, 12);
    w.rows("12 listed of 400 cut 12, first read", &c, &[12]);
    let cells = [
        c.m.cell("Closing", &[(D::Period, "H1")]),
        c.m.cell("Closing", &[(D::Item, "Some Item")]),
        c.m.cell("Closing", &[(D::Item, "i7")]),
    ];
    let want = [c.want_of(None, |l| l.p < 200), c.want_of(None, |l| l.i % 2 == 0), c.want_of(None, |l| l.i == 7)];
    let (got, s) = counted(12, || c.m.read(&cells));
    assert_eq!(got, want);
    assert_eq!(s.rule_leaves_computed, 0, "{s:?}");
    assert!(s.rule_leaves_reused >= 4_800 / 2, "{s:?}");
    w.row("12 listed of 400 cut 12, other totals after", 12, &s, c.cells());
}

/// The grand total read again after a flow was written under it costs no
/// more than the first read, and goes the same way.
#[test]
fn a_total_read_after_a_write_costs_no_more_than_the_first_read() {
    let mut w = Work::start();
    let mut c = listed(12, 400, 12);
    w.rows("12 listed of 400 cut 12, before a write", &c, &[12]);
    c.m.write_flow(L { i: 3, p: 200, ..L::default() }, 7.5);
    let (total, s) = counted(12, || c.total(12));
    assert_eq!(total, c.want(None));
    w.row("12 listed of 400 cut 12, after a write", 12, &s, c.cells());
}

/// In a transaction that wrote a flow: read anew it goes in even chunks as
/// outside one, and after a read outside it costs no more than that.
#[test]
fn a_total_in_a_transaction_costs_what_it_does_outside_one() {
    let mut w = Work::start();
    let c = listed(12, 400, 12);
    let at = L { i: 5, p: 17, ..L::default() };
    c.m.drop_rules();
    c.m.set_rules(&c.text());
    let (total, s) = counted(12, || c.total_within(12, at, 3.25));
    assert_eq!(total, c.want(Some((at, 3.25))));
    w.row("12 listed of 400 cut 12, anew in a transaction", 12, &s, c.cells());
    let (total, s) = counted(12, || c.total(12));
    assert_eq!(total, c.want(None));
    w.row("12 listed of 400 cut 12, outside after it", 12, &s, c.cells());
    let (total, s) = counted(12, || c.total_within(12, at, -2.5));
    assert_eq!(total, c.want(Some((at, -2.5))));
    w.row("12 listed of 400 cut 12, in a transaction after a read", 12, &s, c.cells());
}

/// Through a sandbox that holds a flow of its own: the same, read anew and
/// after a read of the cube itself.
#[test]
fn a_total_through_a_sandbox_costs_what_it_does_outside_one() {
    let mut w = Work::start();
    let c = listed(12, 400, 12);
    let at = L { i: 2, p: 301, ..L::default() };
    let cells = vec![CellWrite { coords: coords(&c.m, &c.m.names_of(at, "Flow")), value: 4.5.into() }];
    c.m.db.execute(vec![Op::CreateSandbox { owner: "ann".into(), name: "Sketch".into() }]).unwrap();
    c.m.db
        .execute(vec![Op::SandboxWrite { owner: "ann".into(), name: "Sketch".into(), cube: "Bal".into(), cells }])
        .unwrap();
    let total = coords(&c.m, &c.m.cell("Closing", &[]));
    let through = || {
        let model = c.m.db.model();
        let view = model.sandbox("ann", "Sketch").unwrap().view(&model);
        let cube = view.cube("Bal").unwrap();
        number(view.read_many(cube, &[&total[..]]).unwrap().remove(0))
    };
    c.m.drop_rules();
    c.m.set_rules(&c.text());
    let (got, s) = counted(12, through);
    assert_eq!(got, c.want(Some((at, 4.5))));
    w.row("12 listed of 400 cut 12, anew through a sandbox", 12, &s, c.cells());
    let (got, s) = counted(12, || c.total(12));
    assert_eq!(got, c.want(None));
    w.row("12 listed of 400 cut 12, outside after the sandbox", 12, &s, c.cells());
    let (got, s) = counted(12, through);
    assert_eq!(got, c.want(Some((at, 4.5))));
    w.row("12 listed of 400 cut 12, through a sandbox after a read", 12, &s, c.cells());
}

/// With a snapshot installed that a flow was written after: the total of
/// the cells as they were, in even chunks at about what a first read costs
/// (its cells differ by a few hundredths from run to run: the row allows a
/// first read's and a thirtieth), and the total of the cells as they are
/// afterwards.
#[test]
fn a_total_at_a_snapshot_costs_no_more_than_the_first_read() {
    let mut w = Work::start();
    let mut c = listed(12, 400, 12);
    c.m.drop_rules();
    c.m.set_rules(&c.text());
    let before = c.want(None);
    let total = coords(&c.m, &c.m.cell("Closing", &[]));
    let model = c.m.db.model();
    let cube = model.cube("Bal").unwrap();
    let taken = saltydb_core::cube::Snapshot::capture(std::slice::from_ref(cube));
    c.m.write_flow(L { i: 9, p: 100, ..L::default() }, -3.5);
    {
        let _at = taken.install();
        let (got, s) = counted(12, || number(model.read_many(cube, &[&total[..]]).unwrap().remove(0)));
        assert_eq!(got, before);
        w.row("12 listed of 400 cut 12, at a snapshot", 12, &s, c.cells());
    }
    let (got, s) = counted(12, || c.total(12));
    assert_eq!(got, c.want(None));
    assert_ne!(got, before);
    w.row("12 listed of 400 cut 12, after the snapshot", 12, &s, c.cells());
}

// The passes of even chunks.

/// A chain cut every 188 periods of 1,500 on twelve threads: some chunks
/// start further from the cut than they go, the chunk before them does
/// not, and more than half is done: the chunks take what is left once
/// more, and nothing is left for a split by series.
#[test]
fn the_chunks_take_what_is_left_again_while_they_get_half_done() {
    let mut w = Work::start();
    let s = w.rows("1 of 1,500 cut 188", &series(1, 1_500, 188), &[12]).remove(0);
    assert_eq!((s.kernel_series_uneven, s.kernel_series_splits), (2, 0), "{s:?}");
}

/// A chain not cut: the first chunk alone gets done, less than half, and
/// the chunks are not tried again (each time one chunk more would be done:
/// twelve passes for one series).
#[test]
fn the_chunks_are_not_tried_again_once_they_get_less_than_half_done() {
    let mut w = Work::start();
    for s in w.rows("1 of 1,200, passes", &series(1, 1_200, 0), &[4, 8, 12]) {
        assert_eq!((s.kernel_series_uneven, s.kernel_series_splits), (1, 1), "{s:?}");
    }
}

/// What the chunks worked out before they stopped is handed on: the
/// threads that take the rest find it (two series of 4,000 periods at a
/// tenth of the depth, where a thread's share is deeper than a kernel
/// goes) and work no cell of a finished chunk out again.
#[test]
fn the_chunks_hand_on_what_they_worked_out() {
    let mut w = Work::start();
    let _depth = a_tenth_as_deep();
    for s in w.rows("2 of 4,000, handed on, a tenth", &series(2, 4_000, 0), &[8, 12]) {
        assert!(s.kernel_series_handed >= 1_000, "{s:?}");
    }
}

/// The chunks of five series go a fifth as far down as those of one: five
/// series of 1,600 periods on twelve threads cost no more than today.
#[test]
fn the_chunks_of_several_series_go_less_far_down() {
    let mut w = Work::start();
    w.rows("5 of 1,600, depth by series", &series(5, 1_600, 0), &[12]);
}

/// The first slots are tried a sixteenth of a chunk down: one series of
/// 3,000 periods on two threads at a fiftieth over its cells (a quarter of
/// the series down, half as much again).
#[test]
fn a_first_slot_out_of_reach_costs_a_sixteenth_of_a_chunk() {
    let mut w = Work::start();
    let s = w.rows("1 of 3,000, first slots", &series(1, 3_000, 0), &[2]).remove(0);
    assert_eq!(way(&s), (1, 0, 1), "{s:?}");
}

/// No first slot is tried where the series are too few (the chunks go at
/// once) or many and short.
#[test]
fn no_first_slot_is_tried_for_too_few_series_or_many_short_ones() {
    let mut w = Work::start();
    for (name, c, threads) in [
        ("1 of 800, no first slot", series(1, 800, 12), 12),
        ("2 of 800, no first slot", series(2, 800, 12), 12),
        ("100 of 24, no first slot", series(100, 24, 12), 12),
        ("40 of 100, no first slot", listed(40, 100, 12), 8),
    ] {
        let s = w.rows(name, &c, &[threads]).remove(0);
        assert_eq!(s.kernel_series_firsts, 0, "{name}: {s:?}");
    }
}

// What a read takes for a moment.

/// The least of three reads on twelve threads against one thread's (the
/// same bytes from run to run within a thousandth).
fn peaks(w: &mut Work, name: &str, c: &Cut) {
    c.read(1);
    let ((want, _), alone) = peak(|| c.read(1));
    let split: Vec<((f64, stats::Stats), usize)> = (0..3).map(|_| peak(|| c.read(12))).collect();
    assert!(split.iter().all(|((total, _), _)| *total == want), "{name}");
    let ((_, s), least) = split.into_iter().min_by_key(|(_, peak)| *peak).unwrap();
    assert!(alone > 100_000, "{name}: counted {alone} bytes");
    if show() {
        println!("P|{name}|{alone}|{least}");
    }
    w.bound(name, 12, way(&s), (least as u64 * 1000).div_ceil(alone as u64), 0);
}

/// Listed items cut short, in even chunks on twelve threads: what the read
/// takes for a moment against one thread's, in thousandths.
#[test]
fn even_chunks_take_little_more_than_one_thread_for_a_moment() {
    let mut w = Work::start();
    peaks(&mut w, "memory: 12 listed of 1,000 cut 12", &listed(12, 1_000, 12));
}

/// The same by series (chains not cut). (The whole read's peak: what the
/// split by series holds is under what the read takes afterwards, by more
/// than 32 bytes a leaf, and a rise within that is not seen here.)
#[test]
fn a_split_by_series_takes_little_more_than_one_thread_for_a_moment() {
    let mut w = Work::start();
    peaks(&mut w, "memory: 12 listed of 1,000", &listed(12, 1_000, 0));
}

/// One series, in chunks whose work is handed on and then by series.
#[test]
fn chunks_that_hand_on_take_little_more_than_one_thread_for_a_moment() {
    let mut w = Work::start();
    peaks(&mut w, "memory: 1 series of 12,000", &Cut::new(&[D::Measure, D::Period], Rules::Classic, 1, 12_000, |_| 0));
}

/// Twelve listed items of 1,000 periods with one named in a read, its
/// chain alone cut: one series all together, whose chunks work out most of
/// each other's cells (see `one_named_item_among_listed_ones_costs_no_more_than_today`)
/// and remember them. More than on one thread, and no more than today.
#[test]
fn one_named_item_among_listed_ones_takes_no_more_than_today_for_a_moment() {
    let mut w = Work::start();
    let c = Cut::new(&RIPM, Rules::LiteralItem, 12, 1_000, |i| if i == 0 { 12 } else { 0 });
    let c = Cut { listed: true, ..c };
    c.read(1);
    let ((want, _), alone) = peak(|| c.read(1));
    let split: Vec<((f64, stats::Stats), usize)> = (0..3).map(|_| peak(|| c.read(12))).collect();
    assert!(split.iter().all(|((total, _), _)| *total == want));
    let ((_, s), least) = split.into_iter().min_by_key(|(_, peak)| *peak).unwrap();
    if show() {
        println!("P|named|{alone}|{least}");
    }
    w.bound(
        "memory: 12 listed of 1,000, one named and cut",
        12,
        way(&s),
        (least as u64 * 1000).div_ceil(alone as u64),
        0,
    );
}

// The full sizes.

/// The shapes above at the sizes they stand for, at the kernels' full
/// depth: within a hundredth of their tenths' thousandths, row for row.
/// (Three minutes without optimisation: run with `--ignored`.)
#[test]
#[ignore = "three minutes without optimisation"]
fn the_full_sizes_cost_what_their_tenths_do() {
    let mut w = Work::start();
    for periods in [20_000, 40_000] {
        for items in [1, 2, 3, 5] {
            let threads: &[usize] = if periods == 20_000 { &[2, 4, 12] } else { &[3, 12] };
            w.rows(&format!("{items} series of {periods}"), &series(items, periods, 0), threads);
        }
    }
    w.rows("13 series of 3000", &listed(13, 3_000, 0), &[12]);
    w.rows("200 series of 300", &series(200, 300, 0), &[12]);
    w.rows("3000 series of 12", &listed(3_000, 12, 0), &[12]);
    w.rows("12 listed of 4000 cut 12", &listed(12, 4_000, 12), &[12]);
    w.rows("40 listed of 4000 cut 100", &listed(40, 4_000, 100), &[12]);
    for every in [1, 12, 500, 2_000, 8_000] {
        w.rows(&format!("2 of 20000 cut {every}"), &series(2, 20_000, every), &[12]);
    }
}

/// What each shape may cost on each number of threads: the first slots
/// tried, the passes of even chunks and the splits by series; then the rule
/// cells worked out in all and by the fullest thread, in thousandths of an
/// opening and a closing a leaf. What they cost when the row was written,
/// a fiftieth more in all and a thirtieth more for the fullest thread. The
/// rows of memory: the least of three reads' peaks in thousandths of one
/// thread's, and a hundredth more.
const BOUNDS: &[(&str, usize, (u64, u64, u64), u64, u64)] = &[
    // BOUNDS-BEGIN
    ("measure and period, 3,000, a tenth", 2, (1, 0, 1), 1037, 1046),
    ("measure and period, 3,000, a tenth", 4, (0, 1, 1), 1787, 1030),
    ("measure and period, 3,000, a tenth", 12, (0, 1, 1), 1958, 1030),
    ("1 of 3,000, first slots", 2, (1, 0, 1), 1037, 1046),
    ("2 of 2,000 cut 12 and 230, a tenth", 4, (1, 1, 1), 1050, 647),
    ("2 of 2,000 cut 12 and 230, a tenth", 12, (0, 1, 0), 1383, 144),
    ("period and measure, 3,000 cut 30, a tenth", 2, (1, 1, 0), 1022, 517),
    ("period and measure, 3,000 cut 30, a tenth", 4, (0, 1, 0), 1020, 258),
    ("period and measure, 3,000 cut 30, a tenth", 12, (0, 1, 0), 1060, 93),
    ("memory: 12 listed of 1,000", 12, (1, 0, 1), 1012, 0),
    ("12 listed of 400 cut 12, at a snapshot", 12, (1, 1, 0), 1200, 125),
    ("12 listed of 400 cut 12, after the snapshot", 12, (0, 1, 0), 97, 11),
    ("12 listed of 400 cut 12, anew in a transaction", 12, (1, 1, 0), 1185, 115),
    ("12 listed of 400 cut 12, outside after it", 12, (1, 1, 0), 1185, 115),
    ("12 listed of 400 cut 12, in a transaction after a read", 12, (1, 1, 0), 1185, 115),
    ("12 listed of 400 cut 12, anew through a sandbox", 12, (1, 1, 0), 1185, 115),
    ("12 listed of 400 cut 12, outside after the sandbox", 12, (1, 1, 0), 1185, 115),
    ("12 listed of 400 cut 12, through a sandbox after a read", 12, (0, 0, 0), 0, 0),
    ("12 listed of 400 cut 12, before a write", 12, (1, 1, 0), 1185, 115),
    ("12 listed of 400 cut 12, after a write", 12, (0, 1, 0), 97, 11),
    ("2 of 2,000 cut 50, a tenth", 4, (1, 1, 0), 1022, 259),
    ("2 of 2,000 cut 50, a tenth", 12, (0, 1, 0), 1131, 106),
    ("2 of 2,000 cut 200, a tenth", 4, (1, 0, 1), 1037, 524),
    ("2 of 2,000 cut 200, a tenth", 12, (0, 1, 0), 1540, 174),
    ("3 listed of 400 among 30 stored", 4, (0, 0, 1), 1020, 345),
    ("3 listed of 400 among 30 stored", 12, (0, 1, 1), 1789, 488),
    ("2 of 2,000 cut 800, a tenth", 4, (1, 0, 1), 1045, 524),
    ("2 of 2,000 cut 800, a tenth", 12, (0, 2, 1), 2258, 452),
    ("2 of 2,000 cut 1, a tenth", 4, (1, 1, 0), 512, 130),
    ("2 of 2,000 cut 1, a tenth", 12, (0, 1, 0), 510, 44),
    ("2 of 2,000 cut 12, a tenth", 4, (1, 1, 0), 1030, 264),
    ("2 of 2,000 cut 12, a tenth", 12, (0, 1, 0), 1051, 92),
    ("memory: 1 series of 12,000", 12, (0, 1, 1), 1028, 0),
    ("memory: 12 listed of 1,000 cut 12", 12, (1, 1, 0), 1010, 0),
    ("5 series of 1,500", 2, (1, 0, 1), 1037, 635),
    ("5 series of 1,500", 3, (1, 0, 1), 1042, 424),
    ("5 series of 1,500", 4, (1, 0, 1), 1045, 421),
    ("5 series of 1,500", 8, (1, 0, 1), 1049, 211),
    ("5 series of 1,500", 12, (0, 1, 1), 1310, 345),
    ("5 series of 2,000, a tenth", 2, (1, 0, 1), 1037, 635),
    ("5 series of 2,000, a tenth", 4, (1, 0, 1), 1045, 421),
    ("5 series of 2,000, a tenth", 12, (0, 1, 1), 1310, 345),
    ("5 series of 4,000, a tenth", 3, (1, 0, 1), 1042, 424),
    ("5 series of 4,000, a tenth", 12, (0, 1, 1), 1310, 345),
    ("12 not listed of 400 cut 12", 8, (1, 1, 0), 1102, 156),
    ("12 not listed of 400 cut 12", 12, (1, 1, 0), 1185, 115),
    ("12 listed of 400 cut 12", 4, (1, 1, 0), 1052, 280),
    ("12 listed of 400 cut 12", 8, (1, 1, 0), 1102, 156),
    ("12 listed of 400 cut 12", 12, (1, 1, 0), 1185, 115),
    ("12 listed of 400", 4, (1, 0, 1), 1031, 262),
    ("12 listed of 400", 12, (1, 0, 1), 1049, 89),
    ("8 listed of 600 cut 12", 8, (1, 1, 0), 1086, 147),
    ("8 listed of 600 cut 12", 12, (1, 1, 0), 1129, 106),
    ("8 listed of 600", 4, (1, 0, 1), 1044, 266),
    ("8 listed of 600", 12, (1, 0, 1), 1050, 132),
    ("13 listed of 400 cut 12", 8, (1, 1, 0), 1102, 156),
    ("13 listed of 400 cut 12", 12, (1, 1, 0), 1192, 116),
    ("13 listed of 400", 4, (1, 0, 1), 1029, 320),
    ("13 listed of 400", 12, (1, 0, 1), 1050, 162),
    ("24 listed of 600 cut 12", 8, (1, 1, 0), 1080, 145),
    ("24 listed of 600 cut 12", 12, (1, 1, 0), 1119, 103),
    ("26 listed of 650 cut 50", 12, (1, 0, 1), 1028, 120),
    ("1 of 800, no first slot", 12, (0, 1, 0), 1097, 100),
    ("2 of 800, no first slot", 12, (0, 1, 0), 1097, 100),
    ("100 of 24, no first slot", 12, (0, 0, 1), 1020, 93),
    ("40 of 100, no first slot", 8, (0, 0, 1), 1020, 129),
    ("12 listed of 400 cut 12, one named", 4, (0, 1, 0), 1469, 385),
    ("12 listed of 400 cut 12, one named", 12, (0, 1, 0), 1576, 147),
    ("12 listed of 400, one named and cut", 4, (0, 1, 0), 3008, 1145),
    ("12 listed of 400, one named and cut", 12, (0, 1, 0), 7084, 1066),
    ("1 series of 1,500", 2, (1, 0, 1), 1037, 1046),
    ("1 series of 1,500", 3, (0, 1, 1), 1701, 1030),
    ("1 series of 1,500", 4, (0, 1, 1), 1787, 1030),
    ("1 series of 1,500", 8, (0, 1, 1), 1918, 1030),
    ("1 series of 1,500", 12, (0, 1, 1), 1959, 1030),
    ("1 series of 2,000, a tenth", 2, (1, 0, 1), 1037, 1046),
    ("1 series of 2,000, a tenth", 4, (0, 1, 1), 1787, 1030),
    ("1 series of 2,000, a tenth", 12, (0, 1, 1), 1960, 1030),
    ("1 series of 4,000, a tenth", 3, (0, 1, 1), 1439, 1030),
    ("1 series of 4,000, a tenth", 4, (0, 1, 1), 1648, 1030),
    ("1 series of 4,000, a tenth", 8, (0, 1, 1), 1914, 1030),
    ("1 series of 4,000, a tenth", 12, (0, 1, 1), 1959, 1030),
    ("1 of 1,200, passes", 4, (0, 1, 1), 1787, 1030),
    ("1 of 1,200, passes", 8, (0, 1, 1), 1916, 1030),
    ("1 of 1,200, passes", 12, (0, 1, 1), 1960, 1030),
    ("2 of 4,000, handed on, a tenth", 8, (0, 1, 1), 1775, 644),
    ("2 of 4,000, handed on, a tenth", 12, (0, 1, 1), 1957, 602),
    ("5 of 1,600, depth by series", 12, (0, 1, 1), 1310, 345),
    ("1 of 1,500 cut 188", 12, (0, 2, 0), 1528, 175),
    ("period first, 24 of 300", 2, (0, 0, 1), 1019, 515),
    ("period first, 24 of 300", 4, (0, 0, 1), 1019, 258),
    ("period first, 24 of 300", 8, (0, 0, 1), 1019, 129),
    ("period first, 24 of 300", 12, (0, 0, 1), 1019, 87),
    ("13 series of 3,000", 12, (1, 0, 1), 1050, 162),
    ("13 series of 600", 2, (1, 0, 1), 1024, 558),
    ("13 series of 600", 4, (1, 0, 1), 1030, 321),
    ("13 series of 600", 8, (1, 0, 1), 1042, 162),
    ("3 series of 1,500", 2, (1, 0, 1), 1037, 703),
    ("3 series of 1,500", 3, (1, 0, 1), 1042, 355),
    ("3 series of 1,500", 4, (1, 0, 1), 1045, 353),
    ("3 series of 1,500", 8, (0, 1, 1), 1489, 517),
    ("3 series of 1,500", 12, (0, 1, 1), 1672, 459),
    ("3 series of 2,000, a tenth", 2, (1, 0, 1), 1037, 703),
    ("3 series of 2,000, a tenth", 4, (1, 0, 1), 1045, 353),
    ("3 series of 2,000, a tenth", 12, (0, 1, 1), 1673, 459),
    ("3 series of 4,000, a tenth", 3, (1, 0, 1), 1042, 355),
    ("3 series of 4,000, a tenth", 8, (0, 1, 1), 1489, 517),
    ("3 series of 4,000, a tenth", 12, (0, 1, 1), 1673, 459),
    ("3,000 series of 12", 12, (0, 0, 1), 979, 84),
    ("1,000 series of 12", 2, (0, 0, 1), 979, 495),
    ("1,000 series of 12", 4, (0, 0, 1), 979, 248),
    ("1,000 series of 12", 8, (0, 0, 1), 979, 125),
    ("12 listed of 400 cut 12, first read", 12, (1, 1, 0), 1185, 115),
    ("12 listed of 400 cut 12, other totals after", 12, (0, 0, 0), 0, 0),
    ("12 listed of 4,000 cut 12", 12, (1, 1, 0), 1038, 90),
    ("200 series of 300", 12, (0, 0, 1), 1019, 88),
    ("200 series of 60", 2, (0, 0, 1), 1012, 511),
    ("200 series of 60", 4, (0, 0, 1), 1012, 256),
    ("200 series of 60", 8, (0, 0, 1), 1012, 128),
    ("2 series of 1,500", 2, (1, 0, 1), 1037, 532),
    ("2 series of 1,500", 3, (1, 0, 1), 1042, 527),
    ("2 series of 1,500", 4, (1, 0, 1), 1045, 524),
    ("2 series of 1,500", 8, (0, 1, 1), 1913, 644),
    ("2 series of 1,500", 12, (0, 1, 1), 1958, 602),
    ("2 series of 2,000, a tenth", 2, (1, 0, 1), 1037, 532),
    ("2 series of 2,000, a tenth", 4, (1, 0, 1), 1045, 524),
    ("2 series of 2,000, a tenth", 12, (0, 1, 1), 1959, 602),
    ("2 series of 4,000, a tenth", 3, (1, 0, 1), 1042, 527),
    ("2 series of 4,000, a tenth", 8, (0, 1, 1), 1775, 644),
    ("2 series of 4,000, a tenth", 12, (0, 1, 1), 1957, 602),
    ("memory: 12 listed of 1,000, one named and cut", 12, (0, 1, 0), 2729, 0),
    ("1 series of 20000", 2, (1, 0, 1), 1037, 1047),
    ("1 series of 20000", 4, (0, 1, 1), 1787, 1030),
    ("1 series of 20000", 12, (0, 1, 1), 1957, 1030),
    ("2 series of 20000", 2, (1, 0, 1), 1037, 532),
    ("2 series of 20000", 4, (1, 0, 1), 1045, 524),
    ("2 series of 20000", 12, (0, 1, 1), 1956, 602),
    ("3 series of 20000", 2, (1, 0, 1), 1037, 704),
    ("3 series of 20000", 4, (1, 0, 1), 1045, 353),
    ("3 series of 20000", 12, (0, 1, 1), 1672, 459),
    ("5 series of 20000", 2, (1, 0, 1), 1037, 635),
    ("5 series of 20000", 4, (1, 0, 1), 1045, 421),
    ("5 series of 20000", 12, (0, 1, 1), 1310, 345),
    ("1 series of 40000", 3, (0, 1, 1), 1439, 1030),
    ("1 series of 40000", 12, (0, 1, 1), 1956, 1030),
    ("2 series of 40000", 3, (1, 0, 1), 1042, 527),
    ("2 series of 40000", 12, (0, 1, 1), 1956, 602),
    ("3 series of 40000", 3, (1, 0, 1), 1042, 355),
    ("3 series of 40000", 12, (0, 1, 1), 1672, 459),
    ("5 series of 40000", 3, (1, 0, 1), 1042, 424),
    ("5 series of 40000", 12, (0, 1, 1), 1310, 345),
    ("13 series of 3000", 12, (1, 0, 1), 1050, 162),
    ("3000 series of 12", 12, (0, 0, 1), 979, 84),
    ("12 listed of 4000 cut 12", 12, (1, 1, 0), 1038, 90),
    ("40 listed of 4000 cut 100", 12, (1, 0, 1), 1023, 105),
    ("2 of 20000 cut 1", 12, (0, 1, 0), 510, 44),
    ("2 of 20000 cut 12", 12, (0, 1, 0), 1024, 87),
    ("2 of 20000 cut 500", 12, (0, 1, 0), 1124, 105),
    ("2 of 20000 cut 2000", 12, (0, 1, 0), 1532, 173),
    ("2 of 20000 cut 8000", 12, (0, 2, 1), 2284, 451),
    // BOUNDS-END
];
