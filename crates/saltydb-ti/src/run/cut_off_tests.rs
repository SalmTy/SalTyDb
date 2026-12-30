//! What a run asks after each of its statements (see `Run::cut_off`).

use super::*;
use saltydb_core::config::{DatabaseConfig, SyncMode};

thread_local! {
    /// Times it was put together on this thread why a run cannot go on.
    pub(super) static TOLD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A run that goes on puts nothing together of why it would not, however many
/// statements and conditions it has. (It was put together, and found to be
/// nothing, after each: a tenth of the time of a loop of arithmetic.)
#[test]
fn a_run_that_goes_on_is_told_nothing_after_its_statements() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DatabaseConfig::in_dir("Goes", dir.path());
    config.storage.sync_mode = SyncMode::Never;
    let db = Database::open(config).unwrap();
    let env = Env::new(dir.path().to_path_buf(), "ann");
    let run = |code: &str| {
        let p = Process { prolog: code.into(), ..Process::new("Loop") };
        execute_definition(&db, &p, &[], &env).unwrap()
    };
    TOLD.set(0);
    let out = run("i = 1; x = 0; WHILE(i <= 500); IF(i > 250); x = x + i; ENDIF; i = i + 1; END;");
    assert_eq!((out.status, TOLD.get()), (Status::CompletedSuccessfully, 0));
}
