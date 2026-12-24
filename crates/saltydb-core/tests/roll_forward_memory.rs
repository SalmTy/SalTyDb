//! What a total over a balance carried forward takes for a moment when its
//! leaves are split between threads (a test of its own process: it counts
//! what is allocated).

#[path = "roll_forward/model.rs"]
mod model;

use model::{Model, Rules, Shape, D, L};
use saltydb_core::rules::tuning;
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

#[global_allocator]
static COUNTING: Counting = Counting;

/// One series of 120,000 periods, which stored balances cut every year, the
/// period and the measure its only dimensions: read on twelve threads it
/// takes no more than on one. (The leaves were listed by series in sixteen
/// bytes each, twice, and their values given in sixteen more: a fifth more
/// than on one thread.)
#[test]
fn a_total_split_between_threads_takes_no_more_than_on_one() {
    let shape = Shape { density: 100, ..Shape::new(&[D::Measure, D::Period], 1, 120_000) };
    let mut m = Model::build(&shape, Rules::Classic);
    for p in (0..120_000).step_by(365) {
        m.write_stored(L { p, ..L::default() }, "Flag", 1.0);
    }
    let text = m.rule_text().replacen("IF(DIMIX('Period', !Period) = 1, 0,", "IF(['Flag'] > 0, 5,", 1);
    assert_ne!(text, m.rule_text());
    let read = |threads: usize| {
        let _threads = tuning::hold(&tuning::KERNEL_THREADS, threads);
        m.drop_rules();
        m.set_rules(&text);
        let before = NOW.load(Relaxed);
        PEAK.store(before, Relaxed);
        let total = m.read(&[m.cell("Closing", &[])])[0];
        (total, PEAK.load(Relaxed) - before)
    };
    read(1); // (What the first read of all leaves for good.)
    let (total, alone) = read(1);
    assert!(alone > 5_000_000, "counted: {alone} bytes");
    // (The least of five: the threads' peaks meet or do not.)
    let reads: Vec<(f64, usize)> = (0..5).map(|_| read(12)).collect();
    assert!(reads.iter().all(|(split, _)| *split == total), "{reads:?}, {total} on one thread");
    let peak = reads.iter().map(|(_, peak)| *peak).min().unwrap();
    assert!(peak <= alone, "{peak} bytes, {alone} on one thread: {reads:?}");
}
