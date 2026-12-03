//! Process debugging: a run that pauses before statements (stepping, line
//! breakpoints) or after assignments (data breakpoints), and exposes its
//! call stack and variables while paused.
//!
//! The run executes on its own thread and holds the cubes it wrote while
//! paused, so a session that stays idle longer than its timeout is aborted
//! (and rolled back). Its token cancels it at any time, paused or running:
//! it then aborts and rolls back too.
//!
//! Clients drive a session one command at a time: commands sent together
//! are applied one after another, each to the pause the one before it ended
//! in (none is refused for arriving while another one is under way).

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::parse::Procedure;
use super::process::{ParamValue, Process};
use super::run::{self, Env, Outcome};
use saltydb_core::cancel::{self, Token};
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
    /// A condition (see [`Condition`]): the breakpoint is hit only where
    /// it holds. Empty: always.
    pub expression: String,
    pub kind: BreakpointKind,
    /// Times the breakpoint was reached (with its condition holding).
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

// ---------------------------------------------------------------------------
// Breakpoint conditions
// ---------------------------------------------------------------------------

/// The condition of a breakpoint: comparisons of variables and literals
/// (`i = 4`, `s @= 'a'`, `x >= -1.5`), joined by `&` (and) and `%` (or),
/// negated by `~` and grouped by parentheses. As on the reference server,
/// there is no arithmetic and no function call in one (nothing a condition
/// works out can change anything, nor take long).
#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    Compare(Operand, Comparison, Operand),
    And(Box<Condition>, Box<Condition>),
    Or(Box<Condition>, Box<Condition>),
    Not(Box<Condition>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Operand {
    Number(f64),
    Text(String),
    Variable(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
}

/// How deep parentheses and `~` may nest in a condition (a condition of a
/// million `(` would otherwise take the parser's stack).
const MAX_CONDITION_DEPTH: usize = 64;

impl Condition {
    /// Parses a condition; `None` for an empty one (always true). The
    /// error says where it went wrong (at which character, from 1).
    pub fn parse(text: &str) -> Result<Option<Condition>, String> {
        let chars: Vec<char> = text.chars().collect();
        let mut p = CondParser { chars: &chars, at: 0 };
        p.blanks();
        if p.at == chars.len() {
            return Ok(None);
        }
        let c = p.or(0)?;
        p.blanks();
        if p.at != chars.len() {
            return Err(p.error());
        }
        Ok(Some(c))
    }

    /// Whether the condition holds for a frame's variables; `None` when it
    /// cannot be worked out (a variable the frame does not have, a number
    /// compared with text): the breakpoint is then not hit, and the run
    /// goes on as if it had no condition to check.
    pub fn holds(&self, variables: &[(String, ParamValue)]) -> Option<bool> {
        Some(match self {
            Condition::And(a, b) => a.holds(variables)? && b.holds(variables)?,
            Condition::Or(a, b) => a.holds(variables)? || b.holds(variables)?,
            Condition::Not(a) => !a.holds(variables)?,
            Condition::Compare(a, op, b) => {
                let value = |o: &Operand| -> Option<ParamValue> {
                    match o {
                        Operand::Number(n) => Some(ParamValue::Number(*n)),
                        Operand::Text(t) => Some(ParamValue::Text(t.clone())),
                        Operand::Variable(v) => {
                            variables.iter().find(|(n, _)| n.eq_ignore_ascii_case(v)).map(|(_, x)| x.clone())
                        }
                    }
                };
                let order = match (value(a)?, value(b)?) {
                    (ParamValue::Number(a), ParamValue::Number(b)) => {
                        // (Two undefined numbers are equal, as in a process.)
                        if a.is_nan() && b.is_nan() {
                            std::cmp::Ordering::Equal
                        } else {
                            a.partial_cmp(&b)?
                        }
                    }
                    // Without regard to case or spaces, as a process compares.
                    (ParamValue::Text(a), ParamValue::Text(b)) => saltydb_core::scalar::text_order(&a, &b),
                    _ => return None,
                };
                match op {
                    Comparison::Eq => order.is_eq(),
                    Comparison::Ne => order.is_ne(),
                    Comparison::Lt => order.is_lt(),
                    Comparison::Gt => order.is_gt(),
                    Comparison::Le => order.is_le(),
                    Comparison::Ge => order.is_ge(),
                }
            }
        })
    }
}

struct CondParser<'a> {
    chars: &'a [char],
    at: usize,
}

impl CondParser<'_> {
    fn error(&self) -> String {
        format!("line 1 offset {}: syntax error", self.at + 1)
    }

    fn blanks(&mut self) {
        while self.chars.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
    }

    fn eat(&mut self, c: char) -> bool {
        self.blanks();
        if self.chars.get(self.at) == Some(&c) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn or(&mut self, depth: usize) -> Result<Condition, String> {
        let mut c = self.and(depth)?;
        while self.eat('%') {
            c = Condition::Or(Box::new(c), Box::new(self.and(depth)?));
        }
        Ok(c)
    }

    fn and(&mut self, depth: usize) -> Result<Condition, String> {
        let mut c = self.unary(depth)?;
        while self.eat('&') {
            c = Condition::And(Box::new(c), Box::new(self.unary(depth)?));
        }
        Ok(c)
    }

    fn unary(&mut self, depth: usize) -> Result<Condition, String> {
        if depth >= MAX_CONDITION_DEPTH {
            return Err(self.error());
        }
        if self.eat('~') {
            return Ok(Condition::Not(Box::new(self.unary(depth + 1)?)));
        }
        if self.eat('(') {
            let c = self.or(depth + 1)?;
            return if self.eat(')') { Ok(c) } else { Err(self.error()) };
        }
        let a = self.operand()?;
        let op = self.comparison()?;
        let b = self.operand()?;
        Ok(Condition::Compare(a, op, b))
    }

    fn comparison(&mut self) -> Result<Comparison, String> {
        self.blanks();
        // (`@` marks the text comparisons; both kinds compare what they
        // are given, numbers as numbers and text as text.)
        if self.chars.get(self.at) == Some(&'@') {
            self.at += 1;
        }
        let two: String = self.chars.iter().skip(self.at).take(2).collect();
        let (op, len) = match two.as_str() {
            "<>" => (Comparison::Ne, 2),
            "<=" => (Comparison::Le, 2),
            ">=" => (Comparison::Ge, 2),
            _ => match self.chars.get(self.at) {
                Some('=') => (Comparison::Eq, 1),
                Some('<') => (Comparison::Lt, 1),
                Some('>') => (Comparison::Gt, 1),
                _ => return Err(self.error()),
            },
        };
        self.at += len;
        Ok(op)
    }

    fn operand(&mut self) -> Result<Operand, String> {
        self.blanks();
        let start = self.at;
        match self.chars.get(self.at) {
            Some('\'') => {
                let mut text = String::new();
                self.at += 1;
                loop {
                    match self.chars.get(self.at) {
                        None => return Err(self.error()),
                        Some('\'') if self.chars.get(self.at + 1) == Some(&'\'') => {
                            text.push('\'');
                            self.at += 2;
                        }
                        Some('\'') => {
                            self.at += 1;
                            return Ok(Operand::Text(text));
                        }
                        Some(c) => {
                            text.push(*c);
                            self.at += 1;
                        }
                    }
                }
            }
            Some(c) if c.is_ascii_digit() || *c == '.' || *c == '-' => {
                if *c == '-' {
                    self.at += 1;
                }
                while self.chars.get(self.at).is_some_and(|c| c.is_ascii_digit() || *c == '.') {
                    self.at += 1;
                }
                let text: String = self.chars[start..self.at].iter().collect();
                text.parse::<f64>().map(Operand::Number).map_err(|_| {
                    self.at = start;
                    self.error()
                })
            }
            Some(c) if c.is_alphabetic() || *c == '_' || *c == '$' => {
                while self.chars.get(self.at).is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.')) {
                    self.at += 1;
                }
                // (A name followed by `(` is a function call: there are none.)
                let name: String = self.chars[start..self.at].iter().collect();
                self.blanks();
                if self.chars.get(self.at) == Some(&'(') {
                    return Err(self.error());
                }
                Ok(Operand::Variable(name))
            }
            _ => Err(self.error()),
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
    /// A client's command is under way (until the run pauses again or
    /// ends): the next command waits for it.
    driving: bool,
}

pub struct DebugSession {
    pub id: String,
    pub process: String,
    state: Mutex<DebugState>,
    cv: Condvar,
    timeout: Duration,
    /// Cancels the run (the token the run's thread works under).
    token: Token,
}

/// How often waits look for a cancellation that came without a wake-up
/// (a token cancelled from the server's list of running work).
const CANCEL_POLL: Duration = Duration::from_millis(50);

impl DebugSession {
    pub fn snapshot(&self) -> DebugState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DebugState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The token that cancels the run.
    pub fn token(&self) -> &Token {
        &self.token
    }

    /// Cancels the run, paused or running: it aborts and rolls back.
    pub fn cancel(&self) {
        let _s = self.lock();
        self.token.cancel();
        self.cv.notify_all();
    }

    /// Waits until the run pauses or completes after `generation`.
    pub fn wait_after(&self, generation: u64) -> DebugState {
        let s = self.lock();
        self.wait_in(s, generation).clone()
    }

    /// Waits, with the state locked, until the run pauses or completes
    /// after `generation`. The waiting thread's work (a client's request)
    /// gives up its place among the running writes while it waits, and is
    /// shown waiting; when that work is cancelled the run is cancelled with
    /// it (whoever cancels the request driving a run means to stop the
    /// run), and the wait goes on until the run has ended.
    fn wait_in<'a>(
        &'a self,
        mut s: std::sync::MutexGuard<'a, DebugState>,
        generation: u64,
    ) -> std::sync::MutexGuard<'a, DebugState> {
        let _waiting = cancel::waiting_for(|| format!("the debugged process '{}'", self.process));
        while s.generation <= generation && s.status != DebugStatus::Complete {
            if cancel::cancelled() && !self.token.is_cancelled() {
                self.token.cancel();
                self.cv.notify_all();
            }
            s = self.cv.wait_timeout(s, CANCEL_POLL).unwrap_or_else(|e| e.into_inner()).0;
        }
        s
    }

    /// Resumes a paused run and waits for its next pause or its end.
    /// Returns `None` when the run is not paused. A command sent while
    /// another client's command is under way waits for that one to end
    /// first, then applies to the pause it ended in.
    pub fn resume(&self, command: Command) -> Option<DebugState> {
        let mut s = self.lock();
        if s.driving {
            let _waiting =
                cancel::waiting_for(|| format!("another command to the debugged process '{}'", self.process));
            while s.driving {
                if cancel::cancelled() && !self.token.is_cancelled() {
                    self.token.cancel();
                    self.cv.notify_all();
                }
                s = self.cv.wait_timeout(s, CANCEL_POLL).unwrap_or_else(|e| e.into_inner()).0;
            }
        }
        if s.status != DebugStatus::Paused {
            return None;
        }
        s.command = Some(command);
        s.status = DebugStatus::Running;
        // (Running from here on, though the run has yet to take the command:
        // whoever reads the state meanwhile sees no frames of the pause left.)
        s.stack.clear();
        s.current = None;
        s.last_activity = Instant::now();
        s.driving = true;
        self.cv.notify_all();
        let generation = s.generation;
        let mut s = self.wait_in(s, generation);
        s.driving = false;
        // (The commands waiting for this one.)
        self.cv.notify_all();
        Some(s.clone())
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

    /// Adds a breakpoint under its own id; `None` (and nothing added) when
    /// the session has a breakpoint of that id already.
    pub fn add_breakpoint_as_given(&self, mut b: Breakpoint) -> Option<Breakpoint> {
        let mut s = self.lock();
        if s.breakpoints.iter().any(|x| x.id == b.id) {
            return None;
        }
        b.hits = 0;
        s.breakpoints.push(b.clone());
        Some(b)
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

    /// Counts the hits of the breakpoints `matches` picks; the one that
    /// pauses the run, if any. A breakpoint with a condition counts a hit
    /// only where its condition holds for the innermost frame (the frames
    /// are made at most once, and only for a condition or a pause).
    fn hits(
        s: &mut DebugState,
        frames: &mut Option<Vec<StackFrame>>,
        frame: &mut Option<impl FnOnce() -> Vec<StackFrame>>,
        matches: impl Fn(&BreakpointKind) -> bool,
    ) -> Option<i32> {
        let mut hit = None;
        for b in s.breakpoints.iter_mut() {
            if !b.enabled || !matches(&b.kind) {
                continue;
            }
            if !b.expression.trim().is_empty() {
                // (Checked when the breakpoint was set: one that does not
                // parse now is not hit.)
                let Ok(Some(condition)) = Condition::parse(&b.expression) else { continue };
                let stack = frames.get_or_insert_with(|| frame.take().map(|f| f()).unwrap_or_default());
                let holds = stack.first().and_then(|f| condition.holds(&f.variables));
                if holds != Some(true) {
                    continue;
                }
            }
            if b.hit() {
                hit = Some(b.id);
            }
        }
        hit
    }

    /// Called by the run before each statement. Pauses when stepping asks
    /// for it or a line breakpoint matches; returns `false` when the run is
    /// to abort (the session timed out or was cancelled).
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
        let (mut frames, mut frame) = (None, Some(frame));
        let hit = Self::hits(&mut s, &mut frames, &mut frame, |k| {
            matches!(k, BreakpointKind::Line { process: p, procedure: pr, line: l }
                if p.eq_ignore_ascii_case(process) && *pr == procedure && *l == line)
        });
        if !stepping && hit.is_none() {
            return true;
        }
        s.current = hit;
        drop(s);
        let stack = frames.unwrap_or_else(|| frame.map(|f| f()).unwrap_or_default());
        self.pause(stack)
    }

    /// Called after an assignment: pauses on a matching data breakpoint.
    pub(crate) fn after_assignment(&self, variable: &str, frame: impl FnOnce() -> Vec<StackFrame>) -> bool {
        let mut s = self.lock();
        let (mut frames, mut frame) = (None, Some(frame));
        let hit = Self::hits(
            &mut s,
            &mut frames,
            &mut frame,
            |k| matches!(k, BreakpointKind::Data { variable: v } if v.eq_ignore_ascii_case(variable)),
        );
        if hit.is_none() {
            return true;
        }
        s.current = hit;
        drop(s);
        let stack = frames.unwrap_or_else(|| frame.map(|f| f()).unwrap_or_default());
        self.pause(stack)
    }

    /// Whether the run is to stop at once (it was cancelled).
    pub(crate) fn cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    fn pause(&self, stack: Vec<StackFrame>) -> bool {
        let mut s = self.lock();
        if self.token.is_cancelled() {
            return false;
        }
        s.stack = stack;
        s.status = DebugStatus::Paused;
        s.generation += 1;
        s.last_activity = Instant::now();
        self.cv.notify_all();
        // (Shown among the running work as waiting while it is paused.)
        let _waiting = cancel::waiting_for(|| "a command of the debugging client".to_string());
        loop {
            // Cancelled while paused: the run aborts (and rolls back). The
            // token may be cancelled without a wake-up, from the list of
            // running work: looked at every `CANCEL_POLL`.
            let idle = s.last_activity.elapsed();
            if self.token.is_cancelled() || idle >= self.timeout {
                // (Running until the run has rolled back and completed: no
                // command is taken meanwhile.)
                s.status = DebugStatus::Running;
                s.stack.clear();
                s.current = None;
                return false;
            }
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
            let wait = (self.timeout - idle).min(CANCEL_POLL);
            s = self.cv.wait_timeout(s, wait).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    fn complete(&self, outcome: Outcome) {
        let mut s = self.lock();
        s.status = DebugStatus::Complete;
        s.outcome = Some(outcome);
        s.stack.clear();
        s.current = None;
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
    start_with(db, process, args, env, id, timeout, Token::new(), Box::new(|_: &Outcome| {}))
}

/// [`start`], the run working under `token` (which cancels it), and
/// `keep` held until the run has ended: dropped just before the session
/// says it is complete (a listing of the running work the run is in).
#[allow(clippy::too_many_arguments)]
pub fn start_with(
    db: Arc<Database>,
    process: Process,
    args: Vec<(String, ParamValue)>,
    env: Env,
    id: String,
    timeout: Duration,
    token: Token,
    on_end: Box<dyn FnOnce(&Outcome) + Send>,
) -> Arc<DebugSession> {
    // (Whose work it is carries over from the request that starts it.)
    if let Some(owner) = cancel::current().and_then(|t| t.owner()) {
        token.set_owner(&owner);
    }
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
            driving: false,
        }),
        cv: Condvar::new(),
        timeout,
        token: token.clone(),
    });
    let s = session.clone();
    let failed = |process: &str, line: String| Outcome {
        status: run::Status::Aborted,
        exit_code: 11,
        log: Some(run::ErrorLog { process: process.to_string(), lines: vec![line], filename: None }),
        child_logs: Vec::new(),
        drill: None,
    };
    // (The run's own token, not the starting request's: the run outlives
    // the request, and is cancelled by its own.)
    let spawned = std::thread::Builder::new().name("saltydb-debug".into()).spawn(move || {
        cancel::install(Some(token));
        let outcome = run::execute_debug(&db, &process, &args, &env, s.clone());
        let outcome = outcome.unwrap_or_else(|e| failed(&process.name, e.to_string()));
        // (Whatever ends the run: its last command, its timeout or a
        // cancel; before its state shows it complete.)
        on_end(&outcome);
        s.complete(outcome);
    });
    if let Err(e) = spawned {
        session.complete(failed(&session.process, format!("the debugging thread did not start: {e}")));
    }
    session.wait_after(0);
    session
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars() -> Vec<(String, ParamValue)> {
        vec![("I".into(), ParamValue::Number(4.0)), ("S".into(), ParamValue::Text("Abc".into()))]
    }

    #[test]
    fn conditions_parse_as_the_reference_server_takes_them() {
        for ok in [
            "s @= 'a'",
            "s = 'a'",
            "(i > 1)",
            "i <> 2",
            "~(i = 1)",
            "i = 1 % i = 2",
            "1 = 1",
            "i > -1",
            "i >= 1.5",
            "I = 2",
            "",
            "  ",
        ] {
            assert!(Condition::parse(ok).is_ok(), "{ok}");
        }
        for bad in [
            "i + 1 > 2",
            "DIMSIZ(1) > 0",
            "LONG(s) = 1",
            "i = 1 | i = 2",
            "i",
            "i =",
            "'a",
            "(i = 1",
            "i = 1)",
            "- = 1",
        ] {
            assert!(Condition::parse(bad).is_err(), "{bad}");
        }
        let deep = format!("{}i = 1{}", "(".repeat(10_000), ")".repeat(10_000));
        assert!(Condition::parse(&deep).is_err(), "nesting is bounded");
        assert_eq!(Condition::parse("i + 1 > 2"), Err("line 1 offset 3: syntax error".into()));
    }

    #[test]
    fn conditions_hold_or_cannot_be_worked_out() {
        let holds = |c: &str| Condition::parse(c).unwrap().unwrap().holds(&vars());
        assert_eq!(holds("i = 4"), Some(true));
        assert_eq!(holds("i > 1 & i < 3"), Some(false));
        assert_eq!(holds("i = 1 % i = 4"), Some(true));
        assert_eq!(holds("~(i = 4)"), Some(false));
        assert_eq!(holds("s @= 'ABC'"), Some(true), "text compares without regard to case");
        assert_eq!(holds("s = 'abc'"), Some(true));
        assert_eq!(holds("q = 1"), None, "a variable the frame does not have");
        assert_eq!(holds("s = 1"), None, "text against a number");
        assert_eq!(holds("'it''s' = 'it''s'"), Some(true));
    }

    /// A command given to a paused run: from then on the state says Running
    /// and holds nothing of the pause, before the run has taken the command
    /// (a client polling in between read Running with the paused frames).
    #[test]
    fn a_resumed_run_shows_nothing_of_its_pause_before_it_takes_the_command() {
        let session = Arc::new(DebugSession {
            id: "d".into(),
            process: "p".into(),
            state: Mutex::new(DebugState {
                status: DebugStatus::Paused,
                stack: vec![StackFrame {
                    process: "p".into(),
                    procedure: Procedure::Prolog,
                    line: 1,
                    record: 0,
                    variables: vars(),
                }],
                breakpoints: Vec::new(),
                current: Some(1),
                outcome: None,
                generation: 1,
                last_activity: Instant::now(),
                command: None,
                mode: Mode::StepIn,
                depth: 0,
                driving: false,
            }),
            cv: Condvar::new(),
            timeout: Duration::from_secs(60),
            token: Token::new(),
        });
        // (No run takes the command: the state stays as the command left it.)
        let resumed = {
            let s = session.clone();
            std::thread::spawn(move || s.resume(Command::Continue))
        };
        let started = Instant::now();
        let seen = loop {
            let s = session.snapshot();
            if s.status == DebugStatus::Running {
                break s;
            }
            assert!(started.elapsed() < Duration::from_secs(30), "the command was never taken up");
            std::thread::yield_now();
        };
        assert_eq!(seen.stack, Vec::new(), "a running context has no frames");
        assert_eq!(seen.current, None, "nor a breakpoint it stopped at");
        {
            let mut s = session.lock();
            s.status = DebugStatus::Complete;
            s.generation += 1;
            session.cv.notify_all();
        }
        assert_eq!(resumed.join().unwrap().map(|s| s.status), Some(DebugStatus::Complete));
    }
}
