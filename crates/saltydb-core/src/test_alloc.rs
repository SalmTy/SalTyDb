//! The allocator of the unit tests: the system's, counting the bytes a
//! thread holds while it measures (`peak_of`), so that a test can say how
//! much room a piece of work makes at once. Nothing is counted on a
//! thread that is not measuring.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

pub(crate) struct Counting;

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static HELD: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn note(by: isize) {
    // (No thread's end is waited on: the cells have nothing to drop.)
    let _ = ON.try_with(|on| {
        if on.get() {
            let held = HELD.with(|h| {
                h.set(h.get() + by);
                h.get()
            });
            PEAK.with(|p| p.set(p.get().max(held)));
        }
    });
}

// SAFETY: every call goes to the system's allocator as it was given.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = System.alloc(layout);
        if !p.is_null() {
            note(layout.size() as isize);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = System.alloc_zeroed(layout);
        if !p.is_null() {
            note(layout.size() as isize);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
        note(-(layout.size() as isize));
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let p = System.realloc(ptr, layout, new_size);
        if !p.is_null() {
            note(new_size as isize - layout.size() as isize);
        }
        p
    }
}

/// What `f` gives, and the most bytes this thread held at once while it
/// ran, over what it held before (what `f` gives counted while it runs).
pub(crate) fn peak_of<R>(f: impl FnOnce() -> R) -> (R, usize) {
    assert!(!ON.get(), "a measurement inside another");
    HELD.set(0);
    PEAK.set(0);
    ON.set(true);
    let out = f();
    ON.set(false);
    (out, PEAK.get().max(0) as usize)
}
