//! Process debugging: a run that pauses before statements (stepping, line
//! breakpoints) or after assignments (data breakpoints), and exposes its
//! call stack and variables while paused.
//!
//! The run executes on its own thread and holds the database's write lock
//! while paused, so a session that stays idle longer than its timeout is
//! aborted (and rolled back).

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::parse::Procedure;
use super::process::{ParamValue, Process};
use super::run::{self, Env, Outcome};
use saltydb_core::database::Database;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugStatus {
    Running,
    Paused,
    Complete,
}

impl DebugStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            DebugStatus::Running => "Running",
            DebugStatus::Paused => "Paused",
            DebugStatus::Complete => "Complete",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitMode {
    BreakAlways,
    BreakEqual,
    BreakGreaterOrEqual,
}

impl HitMode {
    pub fn as_str(self) -> &'static str {
        match self {
            HitMode::BreakAlways => "BreakAlways",
            HitMode::BreakEqual => "BreakEqual",
            HitMode::BreakGreaterOrEqual => "BreakGreaterOrEqual",
        }
    }

    pub fn parse(s: &str) -> Option<HitMode> {
        match s.to_ascii_lowercase().as_str() {
            "breakalways" => Some(HitMode::BreakAlways),
            "breakequal" => Some(HitMode::BreakEqual),
            "breakgreaterorequal" => Some(HitMode::BreakGreaterOrEqual),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum BreakpointKind {
    /// Before the statement that starts on a line.
    Line { process: String, procedure: Procedure, line: u32 },
    /// After an assignment to a variable.
    Data { variable: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Breakpoint {
    pub id: i32,
    pub enabled: bool,
    pub hit_mode: HitMode,
    /// The hit count `BreakEqual` / `BreakGreaterOrEqual` compare with.
    pub hit_count: i64,
    pub expression: String,
    pub kind: BreakpointKind,
    /// Times the breakpoint was reached.
    pub hits: i64,
}

impl Breakpoint {
    /// Counts a hit; whether it pauses.
    fn hit(&mut self) -> bool {
        if !self.enabled {
            return false;
        }
        self.hits += 1;
        match self.hit_mode {
            HitMode::BreakAlways => true,
            HitMode::BreakEqual => self.hits == self.hit_count,
            HitMode::BreakGreaterOrEqual => self.hits >= self.hit_count,
        }
    }
}

/// One process on the call stack.
#[derive(Debug, Clone, PartialEq)]
pub struct StackFrame {
    pub process: String,
    pub procedure: Procedure,
    pub line: u32,
    pub record: usize,
    /// Variable names (upper case) and values.
    pub variables: Vec<(String, ParamValue)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Pause at the next statement at nesting depth <= the given one.
    Step(usize),
    /// Pause at the next statement anywhere.
    StepIn,
    /// Only breakpoints pause.
    Continue,
}

/// What a client asks a paused run to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Continue,
    StepIn,
    StepOver,
    StepOut,
}

#[derive(Debug, Clone)]
pub struct DebugState {
    pub status: DebugStatus,
    /// Innermost frame first.
    pub stack: Vec<StackFrame>,
    pub breakpoints: Vec<Breakpoint>,
    /// The breakpoint that paused the run, if one did.
    pub current: Option<i32>,
    pub outcome: Option<Outcome>,
    /// Incremented whenever the run pauses or completes.
    pub generation: u64,
    pub last_activity: Instant,
    command: Option<Command>,
    mode: Mode,
    depth: usize,
}

pub struct DebugSession {
    pub id: String,
    pub process: String,
    state: Mutex<DebugState>,
    cv: Condvar,
    timeout: Duration,
}

impl DebugSession {
    pub fn snapshot(&self) -> DebugState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DebugState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits until the run pauses or completes after `generation`.
    pub fn wait_after(&self, generation: u64) -> DebugState {
        let mut s = self.lock();
        while s.generation <= generation && s.status != DebugStatus::Complete {
            s = self.cv.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        s.clone()
    }

    /// Resumes a paused run and waits for its next pause or its end.
    /// Returns `None` when the run is not paused.
    pub fn resume(&self, command: Command) -> Option<DebugState> {
        let generation = {
            let mut s = self.lock();
            if s.status != DebugStatus::Paused {
                return None;
            }
            s.command = Some(command);
            s.status = DebugStatus::Running;
            s.last_activity = Instant::now();
            self.cv.notify_all();
            s.generation
        };
        Some(self.wait_after(generation))
    }

    pub fn add_breakpoint(&self, mut b: Breakpoint) -> Breakpoint {
        let mut s = self.lock();
        if b.id <= 0 || s.breakpoints.iter().any(|x| x.id == b.id) {
            b.id = s.breakpoints.iter().map(|x| x.id).max().unwrap_or(0) + 1;
        }
        b.hits = 0;
        s.breakpoints.push(b.clone());
        b
    }

    pub fn update_breakpoint(&self, b: Breakpoint) -> bool {
        let mut s = self.lock();
        match s.breakpoints.iter_mut().find(|x| x.id == b.id) {
            Some(x) => {
                *x = Breakpoint { hits: x.hits, ..b };
                true
            }
            None => false,
        }
    }

    pub fn remove_breakpoint(&self, id: i32) -> bool {
        let mut s = self.lock();
        let before = s.breakpoints.len();
        s.breakpoints.retain(|x| x.id != id);
        s.breakpoints.len() != before
    }

    /// Called by the run before each statement. Pauses when stepping asks
    /// for it or a line breakpoint matches; returns `false` when the session
    /// timed out (the run then aborts).
    pub(crate) fn before_statement(
        &self,
        depth: usize,
        frame: impl FnOnce() -> Vec<StackFrame>,
        at: (&str, Procedure, u32),
    ) -> bool {
        let mut s = self.lock();
        s.depth = depth;
        let stepping = match s.mode {
            Mode::StepIn => true,
            Mode::Step(d) => depth <= d,
            Mode::Continue => false,
        };
        let (process, procedure, line) = at;
        let mut hit = None;
        for b in s.breakpoints.iter_mut() {
            if let BreakpointKind::Line { process: p, procedure: pr, line: l } = &b.kind {
                if p.eq_ignore_ascii_case(process) && *pr == procedure && *l == line && b.hit() {
                    hit = Some(b.id);
                }
            }
        }
        if !stepping && hit.is_none() {
            return true;
        }
        s.current = hit;
        drop(s);
        self.pause(frame())
    }

    /// Called after an assignment: pauses on a matching data breakpoint.
    pub(crate) fn after_assignment(&self, variable: &str, frame: impl FnOnce() -> Vec<StackFrame>) -> bool {
        let mut s = self.lock();
        let mut hit = None;
        for b in s.breakpoints.iter_mut() {
            if let BreakpointKind::Data { variable: v } = &b.kind {
                if v.eq_ignore_ascii_case(variable) && b.hit() {
                    hit = Some(b.id);
                }
            }
        }
        if hit.is_none() {
            return true;
        }
        s.current = hit;
        drop(s);
        self.pause(frame())
    }

    fn pause(&self, stack: Vec<StackFrame>) -> bool {
        let mut s = self.lock();
        s.stack = stack;
        s.status = DebugStatus::Paused;
        s.generation += 1;
        s.last_activity = Instant::now();
        self.cv.notify_all();
        loop {
            if let Some(cmd) = s.command.take() {
                let depth = s.depth;
                s.mode = match cmd {
                    Command::Continue => Mode::Continue,
                    Command::StepIn => Mode::StepIn,
                    Command::StepOver => Mode::Step(depth),
                    Command::StepOut if depth == 0 => Mode::Continue,
                    Command::StepOut => Mode::Step(depth - 1),
                };
                s.current = None;
                s.stack.clear();
                return true;
            }
            let idle = s.last_activity.elapsed();
            if idle >= self.timeout {
                return false;
            }
            s = self.cv.wait_timeout(s, self.timeout - idle).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    fn complete(&self, outcome: Outcome) {
        let mut s = self.lock();
        s.status = DebugStatus::Complete;
        s.outcome = Some(outcome);
        s.stack.clear();
        s.generation += 1;
        self.cv.notify_all();
    }
}

/// Starts debugging a process on its own thread; it pauses before its
/// first statement. Returns once it has paused (or completed).
pub fn start(
    db: Arc<Database>,
    process: Process,
    args: Vec<(String, ParamValue)>,
    env: Env,
    id: String,
    timeout: Duration,
) -> Arc<DebugSession> {
    let session = Arc::new(DebugSession {
        id,
        process: process.name.clone(),
        state: Mutex::new(DebugState {
            status: DebugStatus::Running,
            stack: Vec::new(),
            breakpoints: Vec::new(),
            current: None,
            outcome: None,
            generation: 0,
            last_activity: Instant::now(),
            command: None,
            mode: Mode::StepIn,
            depth: 0,
        }),
        cv: Condvar::new(),
        timeout,
    });
    let s = session.clone();
    let token = saltydb_core::cancel::current();
    let spawned = std::thread::Builder::new().name("saltydb-debug".into()).spawn(move || {
        saltydb_core::cancel::install(token);
        let outcome = run::execute_debug(&db, &process, &args, &env, s.clone());
        let outcome = outcome.unwrap_or_else(|e| Outcome {
            status: run::Status::Aborted,
            exit_code: 11,
            log: Some(run::ErrorLog { process: process.name.clone(), lines: vec![e.to_string()], filename: None }),
            child_logs: Vec::new(),
            drill: None,
        });
        s.complete(outcome);
    });
    if spawned.is_err() {
        session.complete(Outcome {
            status: run::Status::Aborted,
            exit_code: 11,
            log: None,
            child_logs: Vec::new(),
            drill: None,
        });
    }
    session.wait_after(0);
    session
}
