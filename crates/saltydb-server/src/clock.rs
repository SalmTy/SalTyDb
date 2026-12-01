//! The system's clock, watched: the times in the audit log, the event log
//! and the write-ahead log are the system's, so a clock that is set while
//! the server runs puts those records out of order. Nothing here corrects
//! it (that is the time service's work); a step is logged, so that
//! whoever reads the logs knows where their times are not to be trusted.

use std::time::{Duration, Instant, SystemTime};

/// A step smaller than this is the time service keeping the clock right.
const STEP: Duration = Duration::from_secs(5);
const EVERY: Duration = Duration::from_secs(30);

/// How far the system's clock moved beyond the time that passed, in
/// seconds (forward: positive), when that is a step and not drift.
/// `passed`: by a clock that is never set; `before`, `after`: the
/// system's time at its ends.
pub fn step(before: SystemTime, after: SystemTime, passed: Duration) -> Option<f64> {
    let moved = match after.duration_since(before) {
        Ok(forward) => forward.as_secs_f64(),
        Err(back) => -back.duration().as_secs_f64(),
    };
    let off = moved - passed.as_secs_f64();
    (off.abs() >= STEP.as_secs_f64()).then_some(off)
}

/// Starts the watch: a thread that looks every half minute and logs a
/// warning when the clock was set. (A machine that slept shows as a step
/// forward too: its records have a gap of that length.)
pub fn watch() {
    let started = std::thread::Builder::new().name("saltydb-clock".into()).spawn(|| loop {
        let (before, since) = (SystemTime::now(), Instant::now());
        std::thread::sleep(EVERY);
        if let Some(off) = step(before, SystemTime::now(), since.elapsed()) {
            tracing::warn!(
                seconds = format!("{off:+.1}"),
                "the system clock was set while the server ran: times in the logs around now are out of step"
            );
        }
    });
    if let Err(e) = started {
        tracing::warn!(error = %e, "the clock is not watched: its thread could not be started");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_told_from_time_passing() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let half = Duration::from_secs(30);
        // Time passed, and the clock went with it (give or take).
        assert_eq!(step(t, t + half, half), None);
        assert_eq!(step(t, t + half + Duration::from_millis(900), half), None);
        assert_eq!(step(t, t + half - Duration::from_secs(4), half), None);
        // Set forward by an hour; set back by a minute.
        let ahead = step(t, t + half + Duration::from_secs(3600), half).unwrap();
        assert!((ahead - 3600.0).abs() < 0.001, "{ahead}");
        let back = step(t, t - Duration::from_secs(30), half).unwrap();
        assert!((back + 60.0).abs() < 0.001, "{back}");
    }
}
