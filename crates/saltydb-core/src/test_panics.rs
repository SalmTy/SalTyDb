//! Panics a test provokes, kept off its output.

use std::cell::Cell;
use std::sync::Once;

thread_local! {
    static QUIET: Cell<u32> = const { Cell::new(0) };
}

/// While this lives, this thread's panics are not told.
///
/// The hook that tells them is the whole program's: tests that put another
/// in its place for as long as they ran silenced every test beside them, and
/// one that failed then gave no reason.
pub(crate) struct Quiet(());

impl Quiet {
    pub(crate) fn begin() -> Quiet {
        static HOOK: Once = Once::new();
        HOOK.call_once(|| {
            let told = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                if QUIET.try_with(Cell::get).unwrap_or(0) == 0 {
                    told(info);
                }
            }));
        });
        QUIET.with(|q| q.set(q.get() + 1));
        Quiet(())
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        QUIET.with(|q| q.set(q.get() - 1));
    }
}

/// A panic beside a test that keeps its own quiet is told: seen from a
/// program of its own, as the output is.
#[test]
fn a_panic_beside_a_quiet_test_is_told() {
    const CHILD: &str = "SALTYDB_TEST_QUIET_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let quiet = Quiet::begin();
        let _ = std::panic::catch_unwind(|| panic!("kept quiet"));
        let _ = std::thread::spawn(|| panic!("told beside it")).join();
        drop(quiet);
        let _ = std::panic::catch_unwind(|| panic!("told after it"));
        return;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "test_panics::a_panic_beside_a_quiet_test_is_told", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{said}");
    assert!(
        said.contains("told beside it") && said.contains("told after it") && !said.contains("kept quiet"),
        "{said}"
    );
}
