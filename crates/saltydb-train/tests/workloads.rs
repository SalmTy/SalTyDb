//! The workloads profile-guided builds are trained on still run.
//!
//! A release is built with a profile recorded from `saltydb-train` just
//! before (tools/release.ps1, the Dockerfile), so the profile is always of
//! the code being built. What can go stale is the program: an engine change
//! that breaks a workload (a function renamed in a process, a query that no
//! longer parses) would stop the next release build at its training run.
//! This runs every workload at a small size with the tests instead.

#[test]
fn every_workload_runs() {
    let out =
        std::process::Command::new(env!("CARGO_BIN_EXE_saltydb-train")).arg("--quick").output().expect("saltydb-train");
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "saltydb-train --quick failed ({}):\n{stdout}\n{stderr}", out.status);
    for workload in ["grids", "processes", "sets", "rest"] {
        assert!(stdout.lines().any(|l| l == workload), "the workload '{workload}' did not run:\n{stdout}");
    }
    // Each workload reports what it measured: none is skipped in silence.
    let measured = stdout.lines().filter(|l| l.contains(" ms  ")).count();
    assert!(measured >= 24, "{measured} measurements:\n{stdout}");
    assert!(stdout.contains("all of it"), "{stdout}");
}
