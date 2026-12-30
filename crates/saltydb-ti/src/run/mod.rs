//! Process interpreter.
//!
//! A top-level execution is one transaction: it commits when the process
//! ends normally, with minor errors, with messages or by `ProcessQuit`, and
//! rolls back when it aborts (`ProcessError`, a serious error) or calls
//! `ProcessRollback`. Processes called with `ExecuteProcess` run inside the
//! caller's transaction: their outcome is returned to the caller and never
//! rolls anything back by itself.
//!
//! On a cluster, an error of the cluster (a node that is not reached, a shard
//! without a leader) is not one of the process: the run ends there, whatever
//! function met it and however deep, and all of it is rolled back (see
//! [`Run::cut_off`]).
//!
//! Dimension changes made with the non-direct functions
//! (`DimensionElementInsert`, ...) are applied when the procedure ends; until
//! then element functions see them but cell functions do not.

use saltydb_core::name::names_equal;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::dates::DateFormatter;
use super::functions::{self, Builtin, Func};
use super::parse::{self, BinOp, Binding, CmpOp, CompileError, Cond, Expr, Procedure, Program, Stmt, Ty};
use super::process::{ParamValue, Process, VarKind};
use super::source::{self, Record};
use saltydb_core::cube::{CellKind, Cube};
use saltydb_core::database::{Database, Transaction};
use saltydb_core::dimension::{AttrValue, AttributeKind, Dimension, ElementId, ElementType};
use saltydb_core::error::{Error, Result};
use saltydb_core::model::Model;
use saltydb_core::name::NameKey;
use saltydb_core::ops::{CellWrite, Op};
use saltydb_core::unreached::{self, Unreached};
use saltydb_core::value::CellValue;

/// How a process run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    CompletedSuccessfully,
    Aborted,
    HasMinorErrors,
    QuitCalled,
    CompletedWithMessages,
    RollbackCalled,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::CompletedSuccessfully => "CompletedSuccessfully",
            Status::Aborted => "Aborted",
            Status::HasMinorErrors => "HasMinorErrors",
            Status::QuitCalled => "QuitCalled",
            Status::CompletedWithMessages => "CompletedWithMessages",
            Status::RollbackCalled => "RollbackCalled",
        }
    }
}

/// The error log of one process run (a run with errors or messages).
#[derive(Debug, Clone)]
pub struct ErrorLog {
    pub process: String,
    pub lines: Vec<String>,
    /// The file name `GetProcessErrorFilename` gave the run, if it asked.
    pub filename: Option<String>,
}

/// What a run asks of the server it runs in.
pub trait Hooks: Send + Sync + std::fmt::Debug {
    /// The file name a run's error log will get (`GetProcessErrorFilename`).
    fn error_log_name(&self, process: &str) -> Option<String>;
    /// Where error logs go (`GetProcessErrorFileDirectory`).
    fn error_log_directory(&self) -> String;
    /// `ServerShutDown`: stops the server once the run has ended.
    fn shutdown(&self);
    /// A run started on a thread of its own (`RunProcess`) begins: the
    /// token it is cancelled by, and what is kept until it ends (its entry
    /// among the server's running work).
    fn background(
        &self,
        process: &str,
        user: &str,
    ) -> Option<(saltydb_core::cancel::Token, Box<dyn std::any::Any + Send>)>;
    /// Whether the run may not set its own user's password: it is for a
    /// session an application token opened, and has no current password to
    /// show for it.
    fn keeps_own_password(&self) -> bool {
        false
    }
}

/// The result of an execution.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub status: Status,
    /// The value `ExecuteProcess` would return.
    pub exit_code: i32,
    /// This run's error log, when it has one.
    pub log: Option<ErrorLog>,
    /// Error logs of the processes it called, in completion order.
    pub child_logs: Vec<ErrorLog>,
    /// What a drill process returned (`ReturnViewHandle`,
    /// `ReturnSQLTableHandle`).
    pub drill: Option<DrillReturn>,
}

/// The result of a drill process.
#[derive(Debug, Clone, PartialEq)]
pub enum DrillReturn {
    /// A view of a cube, to run as a cellset.
    View { cube: String, view: String },
    /// Rows of the data source: the variables' names and values.
    Rows { columns: Vec<String>, rows: Vec<Vec<CellValue>> },
}

/// The variables a program `ExecuteCommand` starts keeps of the server's
/// environment where it does not inherit the rest
/// (`Processes.ExecuteCommandInheritsEnvironment` off): what the shell
/// needs to find and run programs.
#[cfg(windows)]
pub const COMMAND_ENVIRONMENT: &[&str] =
    &["PATH", "PATHEXT", "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "COMSPEC", "TEMP", "TMP"];
#[cfg(not(windows))]
pub const COMMAND_ENVIRONMENT: &[&str] = &["PATH", "LANG", "TMPDIR"];

/// Who acts as the user a process runs for.
#[derive(Debug, Clone)]
pub struct Acting {
    pub by: String,
    /// Whether they manage security themselves: otherwise the run changes
    /// none, whatever `HasSecurityAccess` its processes have (a data
    /// administrator gave itself any right by a process the user may run).
    pub manages_security: bool,
}

/// Execution settings.
#[derive(Debug, Clone)]
pub struct Env {
    /// Relative file names (data sources, `ASCIIOutput`) resolve here.
    pub file_root: PathBuf,
    /// The user the process runs for (`compat::CLIENT_USER`).
    pub user: String,
    /// Deepest `ExecuteProcess` nesting.
    pub max_depth: usize,
    /// Whether every process of the run may change security (clients,
    /// groups, the security cubes): the caller is an administrator. Else a
    /// process may when it has `HasSecurityAccess` itself, whatever the
    /// process that called it has, as on the reference server.
    pub security_access: bool,
    /// The administrator who acts as `user`, where somebody does: the audit
    /// log names them with what the run changes.
    pub acting: Option<Acting>,
    /// Hashes passwords for `AssignClientPassword` (the server's scheme).
    pub hash_password: Option<fn(&str) -> String>,
    /// Checks a password against a hash (`Security.PasswordHistory`).
    pub verify_password: Option<fn(&str, &str) -> bool>,
    /// The sandbox (owner, name) the run's cell functions work in: they
    /// read the data as the sandbox shows it, and their writes stay in it
    /// (`ServerActiveSandboxSet` changes it during the run).
    pub sandbox: Option<(String, String)>,
    /// The server's services, when the run has one.
    pub hooks: Option<Arc<dyn Hooks>>,
    /// Whether `ExecuteCommand` may start programs.
    pub allow_commands: bool,
    /// Whether the programs it starts have the server's environment (else
    /// only [`COMMAND_ENVIRONMENT`]).
    pub commands_inherit_environment: bool,
    /// Whether the file functions and file data sources may name files
    /// outside `file_root` (see [`Env::resolve`]).
    pub files_anywhere: bool,
    /// The changes the run may not make (`Security.ReauthMinutes`: run for
    /// a session whose user gave their credentials longer ago, the run
    /// changes no user, group or right). One asked for fails the run,
    /// rolled back.
    pub refuse: Option<fn(&Op) -> bool>,
}

impl Env {
    /// Settings for a run in `file_root` for `user`, with the defaults.
    pub fn new(file_root: PathBuf, user: impl Into<String>) -> Env {
        Env {
            file_root,
            user: user.into(),
            max_depth: 64,
            security_access: true,
            acting: None,
            hash_password: None,
            verify_password: None,
            sandbox: None,
            hooks: None,
            allow_commands: true,
            commands_inherit_environment: true,
            files_anywhere: true,
            refuse: None,
        }
    }

    /// The file a process names: relative names are in `file_root`. Where
    /// processes are kept to that directory (`files_anywhere` off), a name
    /// that leads out of it is refused: an absolute path elsewhere, `..`
    /// past the directory, or a link in it that points outside. (Without
    /// this a process author writes, reads and deletes any file the
    /// server's account may: its configuration and programs among them.)
    pub fn resolve(&self, file: &str) -> std::result::Result<PathBuf, String> {
        use std::path::Component;
        let named = Path::new(file);
        let joined = if named.is_absolute() { named.to_path_buf() } else { self.file_root.join(named) };
        if self.files_anywhere {
            return Ok(joined);
        }
        let refused = || format!("\"{file}\" is outside the directory processes may use");
        // Without its `.` and `..`, as the system would follow them.
        let absolute = std::path::absolute(&joined).map_err(|_| refused())?;
        let mut plain = PathBuf::new();
        for c in absolute.components() {
            match c {
                Component::CurDir => {}
                Component::ParentDir => {
                    if !matches!(plain.components().next_back(), Some(Component::Normal(_))) {
                        return Err(refused());
                    }
                    plain.pop();
                }
                other => plain.push(other.as_os_str()),
            }
        }
        // Where it really is: the part of it that exists, links followed,
        // and the rest below that.
        let root = std::fs::canonicalize(&self.file_root).map_err(|_| refused())?;
        let mut existing = plain.as_path();
        let real = loop {
            match std::fs::canonicalize(existing) {
                Ok(real) => break real,
                Err(_) => existing = existing.parent().ok_or_else(refused)?,
            }
        };
        let rest = plain.strip_prefix(existing).map_err(|_| refused())?;
        if !real.join(rest).starts_with(&root) {
            return Err(refused());
        }
        Ok(plain)
    }

    /// [`Env::resolve`], for a file to be read, written or deleted: none of
    /// those a database keeps in its data folder (see
    /// `saltydb_core::own_files`), wherever processes may go otherwise.
    pub fn resolve_file(&self, file: &str) -> std::result::Result<PathBuf, String> {
        let path = self.resolve(file)?;
        match saltydb_core::own_files::is_own(&path) {
            true => Err(format!("\"{file}\" is one of the database's own files, which processes do not reach")),
            false => Ok(path),
        }
    }

    /// Opens a file `resolve_file` gave, to read.
    pub fn open_read(&self, path: &Path) -> std::io::Result<File> {
        let file = File::open(path)?;
        self.opened_inside(&file, path)?;
        Ok(file)
    }

    /// Opens a file `resolve_file` gave, to write it afresh. (Emptied once it is
    /// known where it is, not as it is opened.)
    pub fn open_write(&self, path: &Path) -> std::io::Result<File> {
        let file = OpenOptions::new().create(true).truncate(false).write(true).open(path)?;
        self.opened_inside(&file, path)?;
        file.set_len(0)?;
        Ok(file)
    }

    /// Whether the file that was opened is in the directory processes are
    /// kept to, and none of a database's own, by where the open file is, not
    /// by its name: `resolve`
    /// looks at the name before the file is opened, and a link put in the
    /// name's place between the two led out of the directory (by anything
    /// that can make links there). An open file is where it is whatever
    /// its name becomes.
    pub fn opened_inside(&self, file: &File, named: &Path) -> std::io::Result<()> {
        let refusal = |why: &str| {
            let why = format!("\"{}\" is {why}", named.display());
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, why)
        };
        if saltydb_core::own_files::is_own(opened_path(file).as_deref().unwrap_or(named)) {
            return Err(refusal("one of the database's own files, which processes do not reach"));
        }
        if self.files_anywhere {
            return Ok(());
        }
        let refused = || refusal("outside the directory processes may use");
        let root = std::fs::canonicalize(&self.file_root).map_err(|_| refused())?;
        let real = match opened_path(file) {
            Some(real) => real,
            // (A system that does not say where an open file is: the name
            // again, as it leads now.)
            None => std::fs::canonicalize(named).map_err(|_| refused())?,
        };
        match real.starts_with(&root) {
            true => Ok(()),
            false => Err(refused()),
        }
    }
}

/// The program a command line starts, as the audit log names it: its first
/// word, but for what a shell takes before it as settings of the program's
/// environment (`NAME=value`, the value a password as likely as not).
pub(crate) fn program_of(command: &str) -> String {
    let mut rest = command.trim_start();
    loop {
        let word = first_word(rest);
        let name = word.split('=').next().unwrap_or_default();
        let name = name.strip_suffix('+').unwrap_or(name);
        let named = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !(named && word.contains('=')) {
            return word.chars().take(120).collect();
        }
        rest = rest[word.len()..].trim_start();
        if rest.is_empty() {
            return "(settings of the environment alone)".into();
        }
    }
}

/// The first word of a command line as a shell parts it: a space in quotes,
/// after a backslash or inside `$(...)` parts nothing.
fn first_word(line: &str) -> &str {
    let (mut quote, mut escaped, mut depth) = (None, false, 0usize);
    let mut before = ' ';
    for (at, c) in line.char_indices() {
        match (quote, c) {
            _ if escaped => escaped = false,
            (Some('\''), '\'') => quote = None,
            (Some('\''), _) => {}
            (_, '\\') if !cfg!(windows) => escaped = true,
            (Some(q), c) if q == c => quote = None,
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '(') if depth > 0 || before == '$' => depth += 1,
            (None, ')') => depth = depth.saturating_sub(1),
            (None, c) if depth == 0 && (c.is_whitespace() || matches!(c, ';' | '&' | '|')) => return &line[..at],
            _ => {}
        }
        before = c;
    }
    line
}

#[cfg(test)]
mod program_tests {
    use super::program_of;

    #[test]
    fn the_program_of_a_command_line_is_named_without_what_is_set_for_it() {
        for (line, program) in [
            ("psql -h db", "psql"),
            ("  /usr/bin/curl -u me:pw x", "/usr/bin/curl"),
            ("PGPASSWORD=s3cret psql -h db", "psql"),
            ("PGPASSWORD='s3 cret' LANG=C psql", "psql"),
            ("PGPASSWORD=\"s3 'cret\"x psql", "psql"),
            ("A+=s3cret psql", "psql"),
            ("PGPASSWORD=$(cat 's3 cret' | tr a b) psql", "psql"),
            ("PGPASSWORD=`cat s3cret` psql", "psql"),
            ("PGPASSWORD=s3cret", "(settings of the environment alone)"),
            ("load.exe x=s3cret", "load.exe"),
            ("./a=b/run", "./a=b/run"),
            ("", ""),
        ] {
            assert_eq!(program_of(line), program, "{line}");
        }
        // (What follows a setting that ends its command is no program's name.)
        assert!(!program_of("PGPASSWORD=s3cret; psql").contains("s3cret"));
        #[cfg(not(windows))]
        assert_eq!(program_of(r"PGPASSWORD=s3\ cret psql"), "psql");
    }
}

/// Where an open file is, links followed (`None` where the system does not
/// say).
#[cfg(target_os = "linux")]
fn opened_path(file: &File) -> Option<PathBuf> {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()
}

#[cfg(windows)]
fn opened_path(file: &File) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    let handle = file.as_raw_handle();
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: the handle is the open file's for the length of the call,
        // and the buffer is as long as the length passed with it.
        // (0: the path with its drive letter, as `canonicalize` gives it.)
        let n = unsafe { GetFinalPathNameByHandleW(handle as _, buf.as_mut_ptr(), buf.len() as u32, 0) } as usize;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            return Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])));
        }
        // (Too short: the length needed, with its end.)
        buf.resize(n + 1, 0);
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn opened_path(_file: &File) -> Option<PathBuf> {
    None
}

/// The first compile error of a process, if any.
pub fn check(p: &Process) -> Option<CompileError> {
    parse::compile(p).err()
}

/// Runs a stored process.
pub fn execute(db: &Database, name: &str, args: &[(String, ParamValue)], env: &Env) -> Result<Outcome> {
    let process = db.model().process(name)?.clone();
    execute_definition(db, &process, args, env)
}

/// Runs a process definition (stored or not) as a top-level execution.
pub fn execute_definition(
    db: &Database,
    process: &Process,
    args: &[(String, ParamValue)],
    env: &Env,
) -> Result<Outcome> {
    execute_top(db, process, args, env, false, None)
}

/// Runs `f` with the changes it commits logged for the run's user.
fn as_user<T>(env: &Env, f: impl FnOnce() -> T) -> T {
    saltydb_core::audit::act_for(&env.user, env.acting.as_ref().map(|a| a.by.as_str()), f)
}

/// Runs a chore task: like a top-level run, except that an abort keeps the
/// task's changes (only `ProcessRollback` undoes them).
pub(crate) fn execute_in_chore(
    db: &Database,
    process: &Process,
    args: &[(String, ParamValue)],
    env: &Env,
) -> Result<Outcome> {
    execute_top(db, process, args, env, true, None)
}

/// Runs a process under a debugging session.
pub(crate) fn execute_debug(
    db: &Database,
    process: &Process,
    args: &[(String, ParamValue)],
    env: &Env,
    session: Arc<super::debug::DebugSession>,
) -> Result<Outcome> {
    execute_top(db, process, args, env, false, Some(session))
}

/// The outcome of a chore's task whose commit failed for a reason of the
/// cluster: aborted, with what the error says became of it.
pub(crate) fn not_committed(process: &str, e: &Error) -> Outcome {
    let lines = vec![format!("Error: Epilog procedure line (0): {e}")];
    Outcome {
        status: Status::Aborted,
        exit_code: 11,
        log: Some(ErrorLog { process: process.to_string(), lines, filename: None }),
        child_logs: Vec::new(),
        drill: None,
    }
}

fn execute_top(
    db: &Database,
    process: &Process,
    args: &[(String, ParamValue)],
    env: &Env,
    chore: bool,
    debug: Option<Arc<super::debug::DebugSession>>,
) -> Result<Outcome> {
    for (name, _) in args {
        if !process.parameters.iter().any(|p| p.name.eq_ignore_ascii_case(name)) {
            return Err(Error::invalid(format!("'{name}' is not a parameter of process '{}'", process.name)));
        }
    }
    let mut run = Run {
        tx: db.begin(),
        env,
        sandbox: env.sandbox.clone(),
        use_active: env.sandbox.is_some(),
        formatters: Vec::new(),
        drill: None,
        cell_cube: std::cell::RefCell::new(None),
        compiled: HashMap::new(),
        globals: HashMap::new(),
        child_logs: Vec::new(),
        depth: 0,
        temporaries: Vec::new(),
        odbc: HashMap::new(),
        debug,
        debug_stack: Vec::new(),
        arrays: Vec::new(),
        tasks: Vec::new(),
        commits: 0,
        security: env.security_access,
        unreached: Unreached::default(),
        lost: None,
    };
    if let Some(which) = env.refuse {
        run.tx.refuse(which);
    }
    run.tx.close_security(!run.security);
    extensions::in_transaction(run.tx.id());
    let outcome = {
        let _written_down = run.unreached.installed();
        let reads = run.tx.run_reads();
        let mut go = || as_user(env, || run.process_compiled(process, None, args));
        match &reads {
            // (What rules read of cubes on other nodes is read there.)
            Some(reads) => saltydb_core::rules::with_router(reads, go),
            None => go(),
        }
    };
    let Run { mut tx, child_logs, temporaries, drill, commits, unreached, lost, .. } = run;
    // (However the run took the refusal: a minor error, or none at all for
    // the clients and groups added at a procedure's end.)
    let outcome =
        if tx.refused() { Err(Error::sign_in_again("A change to users, groups, security or tokens")) } else { outcome };
    // The temporary objects of a run that committed before its end are
    // in the database: they go even when what came after is rolled back.
    let let_go = |tx: Transaction<'_>, temporaries: Vec<Temporary>| {
        drop(tx);
        if (commits > 0 || lost.as_ref().is_some_and(|l| l.made != Made::No)) && !temporaries.is_empty() {
            let mut tx = db.begin();
            end_temporaries(&mut tx, temporaries);
            if let Err(e) = as_user(env, || tx.commit()) {
                tracing::warn!(process = %process.name, error = %e, "temporary objects of a run rolled back were not removed");
            }
        }
    };
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(e) => {
            let_go(tx, temporaries);
            return Err(e);
        }
    };
    // A cancelled run is rolled back and fails.
    if saltydb_core::cancel::cancelled() {
        let_go(tx, temporaries);
        return Err(Error::Cancelled);
    }
    let rolls_back = match outcome.status {
        Status::RollbackCalled => true,
        // (Also a chore's task, whose abort keeps what it did: this one is
        // not the process's, and a part of what it did is missing already.)
        Status::Aborted => !chore || lost.is_some() || unreached.told().is_some(),
        _ => false,
    };
    match rolls_back {
        true => let_go(tx, temporaries),
        false => {
            // Temporary objects exist for the run only.
            end_temporaries(&mut tx, temporaries);
            as_user(env, || tx.commit()).map_err(|e| last_commit_failed(e, commits))?;
        }
    }
    Ok(Outcome { child_logs, drill, ..outcome })
}

/// The error of a run's last commit, where it had committed `commits` times
/// before: those stay, whatever became of this one. (Told as it was, "not
/// sent, nothing is committed", the run was one to do again, and what it had
/// added to cells before was added twice.)
fn last_commit_failed(e: Error, commits: usize) -> Error {
    match e {
        Error::Cluster { sent, message } if commits > 0 => {
            let what = if sent { "is not known to be made" } else { "was not made" };
            let message = message.trim_end_matches('.');
            Error::Cluster {
                sent: true,
                message: format!(
                    "The last commit of the run {what}: {message}. What the run had committed before it \
                     (ProcessCommit, CubeSliceCopy) stays: run again, it does that part twice"
                ),
            }
        }
        // (Refused for who asks, not for what: asked again so, it starts over.)
        e @ (Error::Cancelled | Error::SignInAgain(_)) => e,
        e if commits > 0 => {
            let what = match Made::by(&e) {
                Made::No => "was not made",
                Made::Partly => "was made in part",
                Made::Perhaps => "is not known to be made",
            };
            let text = |why: &str| {
                format!(
                    "The last commit of the run {what}: {} What the run had committed before it (ProcessCommit, \
                     CubeSliceCopy) stays: run again, it does that part twice",
                    sentence(why)
                )
            };
            // (Of the kind it was where the kind says whose doing it is.)
            match e {
                Error::AccessDenied { denial, message } => Error::denied_as(denial, text(&message)),
                Error::Log(why) => Error::Log(text(&why)),
                Error::Stored(why) => Error::Stored(text(&why)),
                Error::Remote(why) => Error::Remote(text(&why)),
                Error::Io(why) => Error::Log(text(&why.to_string())),
                e => Error::invalid(text(&e.to_string())),
            }
        }
        e => e,
    }
}

/// Ends a run's temporary objects, the last made first (each change by
/// itself: one that fails leaves the others to go).
fn end_temporaries(tx: &mut Transaction<'_>, temporaries: Vec<Temporary>) {
    for t in temporaries.into_iter().rev() {
        for op in t.end() {
            let _ = tx.execute(vec![op]);
        }
    }
}

// ---------------------------------------------------------------------------
// Values and signals
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Val {
    Num(f64),
    Str(String),
}

impl Val {
    pub(crate) fn num(&self) -> f64 {
        match self {
            Val::Num(n) => *n,
            Val::Str(s) => s.trim().parse().unwrap_or(0.0),
        }
    }

    pub(crate) fn text(&self) -> String {
        match self {
            Val::Num(n) => format_number(*n),
            Val::Str(s) => s.clone(),
        }
    }

    /// The value as text, without a copy when it is text already.
    fn into_text(self) -> String {
        match self {
            Val::Num(n) => format_number(n),
            Val::Str(s) => s,
        }
    }
}

impl From<Val> for ParamValue {
    fn from(v: Val) -> ParamValue {
        match v {
            Val::Num(n) => ParamValue::Number(n),
            Val::Str(s) => ParamValue::Text(s),
        }
    }
}

/// The parameters passed to a called process: (name, value) pairs of its
/// own, a value left out its parameter's default. A name that is none of
/// its parameters is `missing`'s error; with `typed`, a value of the other
/// type aborts.
fn passed_args(
    child: &Process,
    pairs: &[Val],
    missing: impl Fn(&str) -> Signal,
    typed: bool,
) -> Flow<Vec<(String, ParamValue)>> {
    let mut passed = Vec::new();
    for pair in pairs.chunks(2) {
        let pname = pair[0].text();
        let Some(prm) = child.parameters.iter().find(|p| p.name.eq_ignore_ascii_case(&pname)) else {
            return Err(missing(&pname));
        };
        let value = pair.get(1).cloned().map_or_else(|| prm.value.clone(), ParamValue::from);
        if typed && matches!(value, ParamValue::Number(_)) != matches!(prm.value, ParamValue::Number(_)) {
            return Err(Signal::Abort);
        }
        passed.push((prm.name.clone(), value));
    }
    Ok(passed)
}

/// What interrupts a statement.
#[derive(Debug)]
enum Signal {
    /// Logged; the statement is skipped and the procedure continues.
    Minor(String),
    /// Logged; the process aborts.
    Fatal(String),
    /// The process aborts without a log line.
    Abort,
    Quit,
    Break,
    Error,
    Rollback,
    Reject(String),
    Skip,
    /// `BREAK`: out of the innermost `WHILE`.
    Leave,
}

type Flow<T> = std::result::Result<T, Signal>;

/// The evaluated arguments of a call.
type Args = smallvec::SmallVec<[Val; 6]>;

/// Why a process without security access (`HasSecurityAccess`) is aborted.
const NO_SECURITY_ACCESS: &str = "the process has no security access (HasSecurityAccess)";

/// The longest string a process builds by concatenation (64 MiB): far
/// beyond any cell, name or file line, short of what takes a server down.
const MAX_TEXT_BYTES: usize = 64 << 20;

/// A string a process built, or the error that aborts the run when it is
/// longer than [`MAX_TEXT_BYTES`]: a string doubled in a loop (`t = t | t`,
/// `t = INSRT(t, t, 1)`) asked for 2^64 bytes, and the server held what it
/// could get until the machine ran out of memory.
fn text_within_limit(s: String) -> Flow<Val> {
    if s.len() > MAX_TEXT_BYTES {
        return Err(Signal::Fatal(format!(
            "a string of {} bytes: a process's strings hold at most {MAX_TEXT_BYTES}",
            s.len()
        )));
    }
    Ok(Val::Str(s))
}

fn minor<T>(msg: impl Into<String>) -> Flow<T> {
    Err(Signal::Minor(msg.into()))
}

/// A function's abort for a process without security access.
fn no_security_access(spec: &functions::Spec) -> Signal {
    Signal::Fatal(format!("{}: {NO_SECURITY_ACCESS}", spec.name))
}

/// A truth as a process number: 1 or 0.
fn flag(b: bool) -> Val {
    Val::Num(f64::from(u8::from(b)))
}

/// A number a function writes or formats: not NaN or infinite.
fn finite(x: f64) -> Flow<f64> {
    match x.is_finite() {
        true => Ok(x),
        false => minor("Invalid real number \"nullptr\" "),
    }
}

/// A cube a function names, or the minor error of one not there.
fn cube_or_minor<'m>(model: &'m Model, name: &str) -> Flow<&'m Arc<Cube>> {
    model.cube(name).map_err(|_| Signal::Minor(format!("Cube \"{name}\" Not Found")))
}

pub use saltydb_core::scalar::number_text as format_number;

// ---------------------------------------------------------------------------
// Execution state
// ---------------------------------------------------------------------------

/// A cube as a model named it, with its dimensions: a process addressing
/// cell after cell of one cube looks them up by name once per model, not
/// once per cell.
struct CellCube {
    name: String,
    /// The model it was found in (its address and generation).
    model: (usize, u64),
    cube: Arc<Cube>,
    dims: std::rc::Rc<[Arc<Dimension>]>,
}

struct Run<'db, 'e> {
    tx: Transaction<'db>,
    env: &'e Env,
    /// The sandbox (owner, name) cell functions work in, if any.
    sandbox: Option<(String, String)>,
    /// Whether cell functions work in `sandbox` (`SetUseActiveSandboxProperty`;
    /// on when the run starts in one).
    use_active: bool,
    /// The date formatters `NewDateFormatter` made, by index.
    formatters: Vec<DateFormatter>,
    /// What the run returned as a drill process.
    drill: Option<DrillReturn>,
    /// The cube the last cell was addressed in, with its dimensions (see `cell`).
    cell_cube: std::cell::RefCell<Option<CellCube>>,
    /// The processes called so far, compiled: a process called once per
    /// record is compiled once per run. By the stored process's address
    /// (kept alive here, so the address stays its own).
    compiled: HashMap<usize, (Arc<Process>, Arc<Program>)>,
    globals: HashMap<String, Val>,
    child_logs: Vec<ErrorLog>,
    depth: usize,
    /// The temporary views and subsets created by the run.
    temporaries: Vec<Temporary>,
    /// ODBC connections opened by `ODBCOpen` (by data source name), shared by
    /// the run's processes and closed when it ends.
    odbc: HashMap<NameKey, super::odbc::Connection>,
    /// The debugging session, when the run is debugged.
    debug: Option<Arc<super::debug::DebugSession>>,
    /// The callers' frames while a called process runs (innermost last).
    debug_stack: Vec<super::debug::StackFrame>,
    /// The run's arrays, by handle less one (`None`: destroyed).
    arrays: Vec<Option<extensions::Array>>,
    /// The processes started beside the run, by token less one.
    tasks: Vec<Arc<extensions::Task>>,
    /// How often the run has committed before its end (`ProcessCommit`).
    commits: usize,
    /// Whether the process running now may change security: the caller is
    /// an administrator, or the process has `HasSecurityAccess` (its own,
    /// not its caller's: set for each process called).
    security: bool,
    /// What the run asked of other nodes and did not get.
    unreached: Unreached,
    /// The commit in the run's middle that failed, if one did (see
    /// [`Run::cut_off`]).
    lost: Option<Lost>,
}

/// What a run had changed went with a commit in its middle that failed.
struct Lost {
    why: String,
    made: Made,
}

/// How much of a commit that failed was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Made {
    No,
    /// The cells of some of its cubes.
    Partly,
    /// Of the cluster's doing, or of the disk's: whether it was made may not be
    /// known.
    Perhaps,
}

impl Made {
    fn by(e: &Error) -> Made {
        match e {
            e if e.made_in_part() => Made::Partly,
            e if e.of_the_cluster() => Made::Perhaps,
            Error::Log(_) | Error::Io(_) => Made::Perhaps,
            _ => Made::No,
        }
    }
}

impl Lost {
    fn of(e: &Error) -> Lost {
        Lost { why: e.to_string(), made: Made::by(e) }
    }

    /// What became of the run whose commit this was, and which had made
    /// `commits` before.
    fn told(&self, commits: usize) -> String {
        let before = match (self.made, commits) {
            (Made::No, 0) => "; nothing of the run is committed",
            (Made::Perhaps, 0) => "",
            (Made::Partly, 0) => "; what was written of it stays",
            (Made::Partly, _) => "; what was written of it stays, and what the run had committed before stays",
            _ => "; what it had committed before stays",
        };
        format!("The run ends here, as this was a commit in its middle{before}")
    }
}

/// `text` as a sentence that another can follow.
fn sentence(text: &str) -> String {
    let ends = text.trim_end().ends_with(['.', '!', '?']);
    format!("{}{}", text.trim_end(), if ends { "" } else { "." })
}

/// A temporary view or subset: gone when the run ends. One of a name that
/// was taken hides what had it, which is back then.
struct Temporary {
    object: TemporaryObject,
    hidden: Option<Op>,
}

enum TemporaryObject {
    Subset { dimension: String, hierarchy: String, name: String },
    View { cube: String, name: String },
}

impl Temporary {
    /// What ends it: its deletion, and the object it hid put back.
    fn end(self) -> Vec<Op> {
        let delete = match self.object {
            TemporaryObject::Subset { dimension, hierarchy, name } => Op::DeleteSubset { dimension, hierarchy, name },
            TemporaryObject::View { cube, name } => Op::DeleteView { cube, name },
        };
        std::iter::once(delete).chain(self.hidden).collect()
    }

    fn is_subset(&self, dim: &str, hier: &str, subset: &str) -> bool {
        matches!(&self.object, TemporaryObject::Subset { dimension, hierarchy, name }
            if names_equal(dimension, dim) && names_equal(hierarchy, hier) && names_equal(name, subset))
    }

    fn is_view(&self, of: &str, view: &str) -> bool {
        matches!(&self.object, TemporaryObject::View { cube, name } if names_equal(cube, of) && names_equal(name, view))
    }
}

/// One running process.
struct Frame<'p> {
    process: &'p Process,
    program: Arc<Program>,
    vars: Vec<Val>,
    procedure: Procedure,
    /// Dimension changes waiting for the end of the procedure.
    pending: Vec<Op>,
    /// Elements inserted before others in the procedure: dimension,
    /// hierarchy, element, the one it goes before.
    placed: Vec<(String, String, String, String)>,
    /// Why the run is aborted at the end of the procedure.
    refused: Option<String>,
    /// The model element functions see: the transaction's model plus the
    /// pending changes.
    meta: Option<Arc<Model>>,
    files: HashMap<PathBuf, BufWriter<File>>,
    /// Open output writers keyed by their raw file argument name in the
    /// current procedure, avoiding `Env::resolve` filesystem `canonicalize`
    /// syscalls on every `AsciiOutput` row.
    file_paths: HashMap<String, PathBuf>,
    /// The files whose quote characters inside a field are written twice
    /// (`SetOutputEscapeDoubleQuote`).
    quotes_doubled: std::collections::HashSet<PathBuf>,
    minor: usize,
    messages: usize,
    broke: bool,
    lines: Vec<String>,
    /// The current data record: (fields, source line).
    record: Option<(source::RecordData, usize)>,
    /// Line of the statement being executed.
    line: u32,
    /// An error a function reported without failing the statement (only
    /// the last one of a statement is logged).
    soft: Option<String>,
    /// The soft error aborts the process once its statement is done.
    soft_aborts: bool,
    /// The error log's file name, once `GetProcessErrorFilename` named it.
    log_name: Option<String>,
}

impl Frame<'_> {
    fn log(&mut self, line: u32, msg: &str) {
        let at = format!("Error: {} procedure line ({line}): {msg}", log_label(self.procedure));
        self.lines.push(match &self.record {
            Some((data, n)) => {
                let fields = data.format_log_fields();
                format!("{fields},Data Source line ({n}) {at}")
            }
            None => at,
        });
    }

    /// Counts a minor error and logs it, up to `MinorErrorLogMax` of them
    /// (past that, a record procedure says once that the limit is reached).
    fn minor_error(&mut self, line: u32, msg: &str) {
        self.minor += 1;
        let counter = match self.procedure {
            Procedure::Prolog => "PrologMinorErrorCount",
            Procedure::Metadata => "MetadataMinorErrorCount",
            Procedure::Data => "DataMinorErrorCount",
            Procedure::Epilog => "EpilogMinorErrorCount",
        };
        if let Some(i) = self.program.slot(counter) {
            self.vars[i] = Val::Num(self.vars[i].num() + 1.0);
        }
        let max = self.var("MinorErrorLogMax").map_or(1000.0, |v| v.num()).max(0.0) as usize;
        if self.minor <= max {
            self.log(line, msg);
        } else if self.minor == max + 1 && matches!(self.procedure, Procedure::Metadata | Procedure::Data) {
            // As the reference server words it: without the record, and at
            // line 1 whichever statement failed.
            let record = self.record.take();
            self.log(1, "............. Log file error limit has been reached.");
            self.record = record;
        }
    }

    fn close_files(&mut self) {
        self.file_paths.clear();
        for (_, mut f) in self.files.drain() {
            let _ = f.flush();
        }
    }

    fn get(&self, slot: usize, globals: &HashMap<String, Val>) -> Val {
        let sym = &self.program.symbols[slot];
        match &sym.binding {
            Binding::Const(n) => Val::Num(*n),
            // (A global of the other kind under the name is not this one:
            // a text declared where a number is kept reads as no text.)
            Binding::Global => match (globals.get(sym.lower.as_str()), sym.ty) {
                (Some(Val::Num(n)), Ty::Num) => Val::Num(*n),
                (Some(Val::Str(s)), Ty::Str) => Val::Str(s.clone()),
                (_, Ty::Num) => Val::Num(0.0),
                (_, Ty::Str) => Val::Str(String::new()),
            },
            _ => self.vars[slot].clone(),
        }
    }

    fn var(&self, name: &str) -> Option<Val> {
        self.program.slot(name).map(|i| self.vars[i].clone())
    }

    fn var_text(&self, name: &str) -> String {
        self.var(name).map(|v| v.text()).unwrap_or_default()
    }
}

impl<'db> Run<'db, '_> {
    fn model(&self) -> Arc<Model> {
        self.tx.model()
    }

    /// Why the run cannot go on, once a function of it met an error of the
    /// cluster: it lacks a cell it was to read or to write, whatever the
    /// function made of that. (Taken as errors of the process, they were
    /// logged and passed over as an element that is not there is: a run
    /// whose cells' leader was not reached left the cells out, or went on
    /// with 0 for those it read, and committed the rest.)
    ///
    /// So it is after a commit in the run's middle that failed, for whatever
    /// reason, also on one node: what the run had changed since the commit
    /// before is gone (or, of the cluster's doing, may have been made). (In a
    /// process it called, that was an error of the called one: the caller went
    /// on, and committed what came after without what had come before.)
    fn cut_off(&self) -> Option<String> {
        self.ended().map(|(why, what)| format!("{why} {what}"))
    }

    /// See [`Run::cut_off`]: the reason, and what became of the run.
    fn ended(&self) -> Option<(String, String)> {
        if let Some(lost) = &self.lost {
            return Some((sentence(&lost.why), lost.told(self.commits)));
        }
        self.unreached.told().map(|why| {
            let before = match self.commits {
                0 => "nothing of the run is committed",
                _ => "nothing of the run after its last commit (ProcessCommit, CubeSliceCopy) is committed",
            };
            (why, format!("The run ends here, as the cluster could not serve it; {before}"))
        })
    }

    /// Runs `f` with how this run works sets out.
    fn sets<R>(&self, f: impl FnOnce(Sets<'_>) -> R) -> R {
        let reads = self.tx.run_reads();
        f(Sets { strict: self.strict_names(), reads: reads.as_ref().map(|r| r as &dyn saltydb_core::mdx::CellSource) })
    }

    /// Whether the database takes members by their full names only (see
    /// [`set_options`]).
    fn strict_names(&self) -> bool {
        self.tx.database().config().engine.mdx_strict_names
    }

    /// The sandbox cell functions work in: the active one, while
    /// `UseActiveSandboxProperty` is on.
    fn working(&self) -> Option<&(String, String)> {
        self.sandbox.as_ref().filter(|_| self.use_active)
    }

    /// Whether the run's user has a capability (`}Capabilities`); a run
    /// for no known user (the server's own) has them all. (A rule that gives
    /// it reads what the run reads: its own changes, and the cubes of other
    /// nodes there. See `run`.)
    fn capability(&self, feature: &str) -> bool {
        let model = self.model();
        saltydb_core::security::Principal::for_user(&model, &self.env.user)
            .is_none_or(|p| p.capability(&model, feature))
    }

    /// The names of the run's user's own sandboxes, in creation order.
    fn user_sandboxes(&self) -> Vec<String> {
        let model = self.model();
        model.sandboxes().filter(|s| s.owner.eq_ignore_ascii_case(&self.env.user)).map(|s| s.name.clone()).collect()
    }

    /// The model the run's cells are read from: through its sandbox, if
    /// it works in one.
    fn data_model(&self) -> Arc<Model> {
        let model = self.tx.model();
        match self.working() {
            Some((owner, name)) => match model.sandbox(owner, name) {
                // (On a cluster this node's copies of the cubes the sandbox
                // lies over come up first, also those that only rules read: a
                // write acknowledged a moment before was not there.)
                Some(s) => self.tx.run_reads().map_or_else(|| s.view(&model), |reads| reads.through(&model, s)),
                None => model,
            },
            None => model,
        }
    }

    /// Reads a cell: as the run's sandbox shows it, if it works in one.
    fn read_value(&self, cube: &Cube, coords: &[ElementId]) -> Result<CellValue> {
        if self.working().is_none() {
            return self.tx.read_cell(cube, coords);
        }
        // The sandbox lies over the cube's cells: they have to be here.
        self.tx.cells_here(cube)?;
        let model = self.data_model();
        model.read_cell(model.cube(cube.name())?, coords)
    }

    /// Writes one cell: as [`Self::write_cells`] does, without the batch
    /// outside a sandbox.
    fn write_cell(&mut self, cube: &str, coords: Vec<ElementId>, value: CellValue, increment: bool) -> Flow<()> {
        match self.working() {
            None => self.tx.write_one(cube, coords, value, increment),
            Some(_) => self.write_cells(cube.to_string(), vec![CellWrite { coords, value }], increment),
        }
        .map_err(|e| Signal::Minor(e.to_string()))
    }

    /// Writes cells: into the run's sandbox, if it works in one (an
    /// increment is then added to what the sandbox shows).
    fn write_cells(&mut self, cube: String, mut cells: Vec<CellWrite>, increment: bool) -> Result<()> {
        let Some((owner, name)) = self.working().cloned() else {
            // An increment is added where the write lands, so it is never
            // lost to a concurrent one (even from another node).
            let op = if increment { Op::IncrementCells { cube, cells } } else { Op::WriteCells { cube, cells } };
            return self.tx.execute(vec![op]);
        };
        if cube.starts_with('}') {
            return self.tx.execute(vec![Op::WriteCells { cube, cells }]);
        }
        if increment {
            let c = self.tx.model().cube(&cube)?.clone();
            for w in &mut cells {
                if let (CellValue::Number(add), CellValue::Number(now)) = (&w.value, self.read_value(&c, &w.coords)?) {
                    w.value = CellValue::Number(now + add);
                }
            }
        }
        self.tx.execute(vec![Op::SandboxWrite { owner, name, cube, cells }])
    }

    /// Runs a process (top-level or called) to completion; `compiled` is its
    /// program when it is known already.
    /// It changes security by its own `HasSecurityAccess` (or the caller's
    /// being an administrator), whatever the process that called it had.
    fn process_compiled(
        &mut self,
        process: &Process,
        compiled: Option<Arc<Program>>,
        args: &[(String, ParamValue)],
    ) -> Result<Outcome> {
        let may = self.env.acting.as_ref().is_none_or(|a| a.manages_security);
        let caller = self.set_security(self.env.security_access || may && process.has_security_access);
        let outcome = self.process_program(process, compiled, args);
        self.set_security(caller);
        outcome
    }

    /// Whether the process running has security access (the operations
    /// that change security refused without it); the one before.
    fn set_security(&mut self, on: bool) -> bool {
        self.tx.close_security(!on);
        std::mem::replace(&mut self.security, on)
    }

    fn process_program(
        &mut self,
        process: &Process,
        compiled: Option<Arc<Program>>,
        args: &[(String, ParamValue)],
    ) -> Result<Outcome> {
        let program = match compiled.map(Ok).unwrap_or_else(|| parse::compile(process).map(Arc::new)) {
            Ok(p) => p,
            Err(e) => {
                let lines = vec![format!("Error: {} procedure line ({}): {}", e.procedure.as_str(), e.line, e.message)];
                return Ok(Outcome {
                    status: Status::Aborted,
                    exit_code: 11,
                    log: Some(ErrorLog { process: process.name.clone(), lines, filename: None }),
                    child_logs: Vec::new(),
                    drill: None,
                });
            }
        };
        let mut vars: Vec<Val> = program
            .symbols
            .iter()
            .map(|s| match s.ty {
                Ty::Num => Val::Num(0.0),
                Ty::Str => Val::Str(String::new()),
            })
            .collect();
        for prm in &process.parameters {
            let Some(slot) = program.slot(&prm.name) else { continue };
            let given = args.iter().find(|(n, _)| n.eq_ignore_ascii_case(&prm.name)).map(|(_, v)| v);
            let value = given.unwrap_or(&prm.value);
            vars[slot] = match (prm.kind, value) {
                (VarKind::Numeric, ParamValue::Number(n)) => Val::Num(*n),
                (VarKind::Numeric, ParamValue::Text(t)) => Val::Num(t.trim().parse().unwrap_or(0.0)),
                (VarKind::String, ParamValue::Text(t)) => Val::Str(t.clone()),
                (VarKind::String, ParamValue::Number(n)) => Val::Str(format_number(*n)),
            };
        }
        let mut frame = Frame {
            process,
            program,
            vars,
            procedure: Procedure::Prolog,
            pending: Vec::new(),
            placed: Vec::new(),
            refused: None,
            meta: None,
            files: HashMap::new(),
            file_paths: HashMap::new(),
            quotes_doubled: Default::default(),
            minor: 0,
            messages: 0,
            broke: false,
            lines: Vec::new(),
            record: None,
            line: 0,
            soft: None,
            soft_aborts: false,
            log_name: None,
        };
        source::init_variables(&mut frame.vars, &frame.program, &process.data_source);
        let end = self.run_frame(&mut frame);
        frame.close_files();
        let status = match end {
            End::Aborted => Status::Aborted,
            End::Rollback => Status::RollbackCalled,
            End::Quit => Status::QuitCalled,
            End::Normal if frame.minor > 0 => Status::HasMinorErrors,
            End::Normal if frame.messages > 0 => Status::CompletedWithMessages,
            End::Normal => Status::CompletedSuccessfully,
        };
        let exit_code = match status {
            Status::CompletedSuccessfully if frame.broke => 8,
            Status::CompletedSuccessfully => 0,
            Status::CompletedWithMessages => 5,
            Status::HasMinorErrors => 7,
            Status::QuitCalled => 9,
            Status::Aborted => 11,
            Status::RollbackCalled => 20,
        };
        let log = (!frame.lines.is_empty()).then(|| ErrorLog {
            process: process.name.clone(),
            lines: frame.lines,
            filename: frame.log_name,
        });
        Ok(Outcome { status, exit_code, log, child_logs: Vec::new(), drill: None })
    }

    fn run_frame(&mut self, f: &mut Frame<'_>) -> End {
        // Prolog.
        match self.procedure(f, Procedure::Prolog) {
            Step::Continue => {}
            Step::Break => return self.epilog(f),
            Step::End(e) => return e,
        }
        // Data source: read once for Metadata, once for Data.
        let kind = source::kind(f.process, &f.vars, &f.program);
        if !(kind.is_empty() || kind.eq_ignore_ascii_case("none") || kind.eq_ignore_ascii_case("null")) {
            let has_meta = !f.program.procedure(Procedure::Metadata).is_empty();
            let has_data = !f.program.procedure(Procedure::Data).is_empty();
            for (proc, wanted) in [(Procedure::Metadata, has_meta), (Procedure::Data, has_data)] {
                if !wanted {
                    continue;
                }
                match self.records(f, proc) {
                    Step::Continue => {}
                    Step::Break => return self.epilog(f),
                    Step::End(e) => return e,
                }
            }
        }
        self.epilog(f)
    }

    fn epilog(&mut self, f: &mut Frame<'_>) -> End {
        match self.procedure(f, Procedure::Epilog) {
            Step::Continue | Step::Break => End::Normal,
            Step::End(e) => e,
        }
    }

    /// Runs a procedure without a data record.
    fn procedure(&mut self, f: &mut Frame<'_>, proc: Procedure) -> Step {
        self.begin_procedure(f, proc);
        let stmts = f.program.procedure(proc).to_vec();
        let step = match self.block(f, &stmts) {
            Ok(()) => Step::Continue,
            Err(s) => self.settle(f, s),
        };
        self.end_procedure(f);
        self.refused(f, step)
    }

    /// The step after a procedure, one of whose dimension changes was not
    /// made (see `Frame::refused`).
    fn refused(&mut self, f: &mut Frame<'_>, step: Step) -> Step {
        if let (Some(why), false) = (self.cut_off(), matches!(step, Step::End(End::Aborted | End::Rollback))) {
            f.log(0, &why);
            return Step::End(End::Aborted);
        }
        match (f.refused.take(), step) {
            (None, step) | (_, step @ Step::End(_)) => step,
            (Some(message), _) => {
                f.log(0, &message);
                Step::End(End::Aborted)
            }
        }
    }

    fn begin_procedure(&mut self, f: &mut Frame<'_>, proc: Procedure) {
        f.close_files();
        f.procedure = proc;
        f.record = None;
    }

    /// Applies the procedure's pending dimension changes.
    fn end_procedure(&mut self, f: &mut Frame<'_>) {
        f.close_files();
        f.record = None;
        let mut pending = std::mem::take(&mut f.pending);
        f.meta = None;
        if pending.is_empty() {
            f.placed.clear();
            return;
        }
        // The elements taken out and not put back are deleted with them.
        let mut released: Vec<Op> = Vec::new();
        for op in &pending {
            let Op::DetachElement { dimension, .. } = op else { continue };
            let release = Op::ReleaseElements { dimension: dimension.clone() };
            if !released.contains(&release) {
                released.push(release);
            }
        }
        pending.append(&mut released);
        // And the elements inserted before others put there.
        for (dimension, hierarchy, name, before) in std::mem::take(&mut f.placed) {
            let same = pending.iter_mut().find_map(|op| match op {
                Op::PlaceElements { dimension: d, hierarchy: h, places } if *d == dimension && *h == hierarchy => {
                    Some(places)
                }
                _ => None,
            });
            match same {
                Some(places) => places.push((name, before)),
                None => pending.push(Op::PlaceElements { dimension, hierarchy, places: vec![(name, before)] }),
            }
        }
        // Each change was validated when it was queued. All of them in one
        // step: the dimension is copied once, not once per change. (Should
        // one be refused after all, the others still apply, one by one.)
        if self.tx.execute(pending.clone()).is_err() {
            for op in pending {
                let _ = self.tx.execute(vec![op]);
            }
        }
        if self.tx.take_security_refused() {
            f.refused.get_or_insert_with(|| NO_SECURITY_ACCESS.to_string());
        }
    }

    /// Runs Metadata or Data once per record of the data source.
    fn records(&mut self, f: &mut Frame<'_>, proc: Procedure) -> Step {
        self.begin_procedure(f, proc);
        let records = match self.open_source(f) {
            Ok(r) => r,
            Err(e) => {
                let e = self.cut_off().unwrap_or(e);
                f.lines.push(format!("Error: Prolog procedure line (0): {e}"));
                self.end_procedure(f);
                return Step::End(End::Aborted);
            }
        };
        let stmts = f.program.procedure(proc).to_vec();
        let slots = source::slots(&f.program, f.process);
        let mut step = Step::Continue;
        for rec in records {
            let rec = match rec {
                Ok(r) => r,
                Err(e) => {
                    f.lines.push(format!("Error: {} procedure line (0): {e}", proc.as_str()));
                    f.minor += 1;
                    continue;
                }
            };
            let Record { line, data } = rec;
            let bound = source::bind(&mut f.vars, &slots, f.process, &data);
            // (The fields are put into words when a line is logged.)
            f.record = Some((data, line));
            if let Err(msg) = bound {
                f.log(0, &msg);
                f.minor += 1;
                continue;
            }
            match self.block(f, &stmts) {
                Ok(()) => {}
                Err(s) => match self.settle(f, s) {
                    Step::Continue => {}
                    other => {
                        step = other;
                        break;
                    }
                },
            }
        }
        self.end_procedure(f);
        self.refused(f, step)
    }

    /// The records of the frame's data source. (Those of a cube's view are
    /// worked out from the cube's cells, which have to be here.)
    fn open_source(&self, f: &Frame<'_>) -> std::result::Result<source::Records, String> {
        if let Some(cube) = source::view_cube(&self.model(), f.process, &f.vars, &f.program) {
            self.tx.cells_here(cube).map_err(|e| e.to_string())?;
        }
        let model = self.data_model();
        let database = self.tx.database().name();
        self.sets(|sets| source::open(&model, f.process, &f.vars, &f.program, self.env, database, sets))
    }

    /// Turns a signal that ended a statement list into the next step.
    fn settle(&mut self, f: &mut Frame<'_>, s: Signal) -> Step {
        match s {
            Signal::Minor(_) => Step::Continue,
            Signal::Skip | Signal::Leave => Step::Continue,
            Signal::Reject(_) => Step::Continue,
            Signal::Break => {
                f.broke = true;
                Step::Break
            }
            Signal::Quit => Step::End(End::Quit),
            Signal::Error => Step::End(End::Aborted),
            Signal::Rollback => Step::End(End::Rollback),
            Signal::Fatal(_) | Signal::Abort => Step::End(End::Aborted),
        }
    }

    fn block(&mut self, f: &mut Frame<'_>, stmts: &[Stmt]) -> Flow<()> {
        for s in stmts {
            let line = stmt_line(s);
            f.line = line;
            // A block's statements log their own signals; a compound
            // statement passes them on without logging them again.
            let compound = matches!(s, Stmt::If { .. } | Stmt::While { .. });
            if saltydb_core::cancel::cancelled() {
                return Err(Signal::Abort);
            }
            if let Some(session) = self.debug.clone() {
                let at = (f.process.name.as_str(), f.procedure, line);
                if !session.before_statement(self.depth, || self.debug_frames(f), at) {
                    // (A cancelled run says so where it ends.)
                    if !session.cancelled() {
                        f.log(line, "The debugging session timed out");
                    }
                    return Err(Signal::Abort);
                }
            }
            let mut result = self.stmt(f, s);
            if !compound {
                if let Some(msg) = f.soft.take() {
                    // (An error of the statement itself is logged instead.)
                    let aborts = std::mem::take(&mut f.soft_aborts);
                    match &result {
                        _ if aborts => result = Err(Signal::Fatal(msg)),
                        Err(Signal::Minor(_)) => {}
                        _ => f.minor_error(line, &msg),
                    }
                }
                // (Whatever the statement made of it: also where it is to
                // end the run in another way, or none.)
                if !matches!(result, Err(Signal::Fatal(_) | Signal::Abort)) {
                    if let Some(why) = self.cut_off() {
                        result = Err(Signal::Fatal(why));
                    }
                }
            }
            match result {
                Ok(()) => {}
                Err(Signal::Minor(msg)) => self.failed(f, line, &msg)?,
                Err(signal) if compound => return Err(signal),
                Err(Signal::Reject(msg)) => {
                    f.log(line, &msg);
                    f.messages += 1;
                    return Err(Signal::Reject(msg));
                }
                Err(Signal::Fatal(msg)) => {
                    f.log(line, &msg);
                    return Err(Signal::Fatal(msg));
                }
                Err(Signal::Error) => {
                    f.log(line, "ProcessError()");
                    return Err(Signal::Error);
                }
                Err(Signal::Rollback) => {
                    f.log(line, "ProcessRollback()");
                    return Err(Signal::Rollback);
                }
                Err(other) => return Err(other),
            }
        }
        Ok(())
    }

    /// Logs a minor error. (`OnMinorErrorDoItemSkip`: the rest of the
    /// record is skipped.)
    fn failed(&mut self, f: &mut Frame<'_>, line: u32, msg: &str) -> Flow<()> {
        f.minor_error(line, msg);
        if matches!(f.procedure, Procedure::Metadata | Procedure::Data)
            && f.var("OnMinorErrorDoItemSkip").is_some_and(|v| v.num() != 0.0)
        {
            return Err(Signal::Skip);
        }
        Ok(())
    }

    /// The condition of an `IF` or a `WHILE`. One that fails is logged and
    /// the branch is taken, as on the reference server (the statement that
    /// failed is the jump over it); a `WHILE` ends instead, where the
    /// reference server goes round for ever. What a called process or an
    /// attribute's text leaves to be logged is logged with the first
    /// statement of the branch, and not at all where none is taken.
    fn test(&mut self, f: &mut Frame<'_>, c: &Cond, line: u32, fails_to: bool) -> Flow<bool> {
        let tested = self.cond(f, c);
        if let (Some(why), false) = (self.cut_off(), matches!(tested, Err(Signal::Fatal(_) | Signal::Abort))) {
            f.log(line, &why);
            return Err(Signal::Abort);
        }
        match tested {
            Ok(_) if f.soft_aborts => {
                f.soft_aborts = false;
                let msg = f.soft.take().unwrap_or_default();
                f.log(line, &msg);
                Err(Signal::Abort)
            }
            Ok(taken) => {
                if !taken {
                    f.soft = None;
                }
                Ok(taken)
            }
            Err(Signal::Minor(msg)) => {
                (f.soft, f.soft_aborts) = (None, false);
                self.failed(f, line, &msg)?;
                Ok(fails_to)
            }
            Err(Signal::Fatal(msg)) => {
                f.log(line, &msg);
                Err(Signal::Abort)
            }
            Err(other) => Err(other),
        }
    }

    fn stmt(&mut self, f: &mut Frame<'_>, s: &Stmt) -> Flow<()> {
        match s {
            Stmt::Assign { var, expr, .. } => {
                let v = self.eval(f, expr)?;
                let sym = &f.program.symbols[*var];
                if sym.binding == Binding::Global {
                    match self.globals.get_mut(sym.lower.as_str()) {
                        Some(slot) => *slot = v,
                        None => {
                            self.globals.insert(sym.lower.clone(), v);
                        }
                    }
                } else {
                    f.vars[*var] = v;
                }
                if let Some(session) = self.debug.clone() {
                    let name = f.program.symbols[*var].name.clone();
                    if !session.after_assignment(&name, || self.debug_frames(f)) {
                        return Err(Signal::Abort);
                    }
                }
                Ok(())
            }
            Stmt::Call { func, args, .. } => self.call(f, *func, args).map(|_| ()),
            Stmt::If { arms, otherwise, line } => {
                for (cond, body) in arms {
                    if self.test(f, cond, *line, true)? {
                        return self.block(f, body);
                    }
                }
                self.block(f, otherwise)
            }
            Stmt::While { cond, body, line } => {
                loop {
                    if saltydb_core::cancel::cancelled() {
                        return Err(Signal::Abort);
                    }
                    f.line = *line;
                    if !self.test(f, cond, *line, false)? {
                        break;
                    }
                    match self.block(f, body) {
                        Err(Signal::Leave) => break,
                        done => done?,
                    }
                }
                Ok(())
            }
            Stmt::Break { .. } => Err(Signal::Leave),
        }
    }

    /// A condition under an operator. Operators in a row are as deep as
    /// the row is long, so what is under one is evaluated with the stack
    /// looked at first (one comparison). Only there: a guard around every
    /// condition and expression was a call more for each, and a process's
    /// function calls took a sixth longer for it.
    #[inline(always)]
    fn cond_under(&mut self, f: &mut Frame<'_>, c: &Cond) -> Flow<bool> {
        saltydb_core::with_stack(|| self.cond(f, c))
    }

    /// An expression under an operator (see `cond_under`).
    #[inline(always)]
    fn eval_under(&mut self, f: &mut Frame<'_>, e: &Expr) -> Flow<Val> {
        saltydb_core::with_stack(|| self.eval(f, e))
    }

    fn cond(&mut self, f: &mut Frame<'_>, c: &Cond) -> Flow<bool> {
        Ok(match c {
            Cond::Num(op, a, b) => {
                let (a, b) = (self.eval(f, a)?.num(), self.eval(f, b)?.num());
                match op {
                    // (Two undefined numbers are equal.)
                    CmpOp::Eq => a == b || (a.is_nan() && b.is_nan()),
                    CmpOp::Ne => a != b && !(a.is_nan() && b.is_nan()),
                    CmpOp::Lt => a < b,
                    CmpOp::Gt => a > b,
                    CmpOp::Le => a <= b,
                    CmpOp::Ge => a >= b,
                }
            }
            Cond::Str(op, a, b) => {
                // Without regard to case or spaces, as the reference server compares.
                let (a, b) = (self.eval(f, a)?.into_text(), self.eval(f, b)?.into_text());
                op.holds(saltydb_core::scalar::text_order(&a, &b))
            }
            // (Both sides are worked out, whatever the first one is, as on
            // the reference server: what they call is called.)
            Cond::And(a, b) => self.cond_under(f, a)? & self.cond_under(f, b)?,
            Cond::Or(a, b) => self.cond_under(f, a)? | self.cond_under(f, b)?,
            Cond::Not(a) => !self.cond_under(f, a)?,
            Cond::Value(e) => self.eval(f, e)?.num() != 0.0,
        })
    }

    fn eval(&mut self, f: &mut Frame<'_>, e: &Expr) -> Flow<Val> {
        Ok(match e {
            Expr::Num(n) => Val::Num(*n),
            Expr::Str(s) => Val::Str(s.clone()),
            Expr::Var(i) => f.get(*i, &self.globals),
            Expr::Neg(a) => Val::Num(-self.eval_under(f, a)?.num()),
            Expr::Bin(op, a, b) => {
                let (a, b) = (self.eval_under(f, a)?.num(), self.eval_under(f, b)?.num());
                Val::Num(match op {
                    BinOp::Add => a + b,
                    BinOp::Sub => a - b,
                    BinOp::Mul => a * b,
                    // Division by zero is undefined.
                    BinOp::Div => {
                        if b == 0.0 {
                            f64::NAN
                        } else {
                            a / b
                        }
                    }
                    BinOp::SafeDiv => {
                        if b == 0.0 {
                            0.0
                        } else {
                            a / b
                        }
                    }
                    BinOp::Pow => a.powf(b),
                })
            }
            Expr::Concat(a, b) => {
                // (A literal on either side is appended from where it is: a
                // key built as 'r' | x copied the literal into a string of
                // its own length first, which the next piece outgrew.)
                let mut s = match &**a {
                    Expr::Str(literal) => {
                        let mut s = String::with_capacity(literal.len() + 24);
                        s.push_str(literal);
                        s
                    }
                    _ => self.eval_under(f, a)?.into_text(),
                };
                match &**b {
                    Expr::Str(literal) => s.push_str(literal),
                    _ => match self.eval_under(f, b)? {
                        Val::Str(b) => s.push_str(&b),
                        Val::Num(b) => s.push_str(&format_number(b)),
                    },
                }
                text_within_limit(s)?
            }
            Expr::Call(func, args) => self.call(f, *func, args)?,
            Expr::If(c, a, b) => {
                if self.cond(f, c)? {
                    self.eval(f, a)?
                } else {
                    self.eval(f, b)?
                }
            }
        })
    }

    /// The arguments of a call, evaluated (on the stack for up to six).
    fn args(&mut self, f: &mut Frame<'_>, args: &[Expr]) -> Flow<Args> {
        args.iter().map(|a| self.eval(f, a)).collect()
    }

    // -----------------------------------------------------------------------
    // Functions
    // -----------------------------------------------------------------------
}

mod builtins;
mod effects;
mod extensions;
pub use extensions::LOCALS;

/// How a frame ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Normal,
    Aborted,
    Rollback,
    Quit,
}

/// What comes after a procedure.
enum Step {
    Continue,
    /// `ProcessBreak`: on to the Epilog.
    Break,
    End(End),
}

fn stmt_line(s: &Stmt) -> u32 {
    match s {
        Stmt::Assign { line, .. }
        | Stmt::Call { line, .. }
        | Stmt::If { line, .. }
        | Stmt::While { line, .. }
        | Stmt::Break { line } => *line,
    }
}

/// A cube's cell in }CubeProperties, when the cube and the property are there.
fn cube_property_cell(model: &Model, cube: &str, prop: &str) -> Option<Vec<ElementId>> {
    use saltydb_core::security::{CUBES, CUBE_PROPERTIES};
    model.cube(CUBE_PROPERTIES).ok()?;
    Some(vec![model.control_id(CUBES, cube)?, model.control_id(CUBE_PROPERTIES, prop)?])
}

/// The cell of a dimension's property in the control cube of dimensions'
/// properties (none in a database that has no such cube, or for a property
/// or a dimension it does not list).
fn dimension_property_cell(model: &Model, dimension: &str, prop: &str) -> Option<Vec<ElementId>> {
    use saltydb_core::security::{DIMENSIONS, DIMENSION_PROPERTIES};
    model.cube(DIMENSION_PROPERTIES).ok()?;
    Some(vec![model.control_id(DIMENSIONS, dimension)?, model.control_id(DIMENSION_PROPERTIES, prop)?])
}

/// Most rows a relational drill returns.
const DRILL_ROWS: usize = 100_000;

/// The control cube of cube attributes or of dimension attributes.
fn object_attribute_cube(cubes: bool) -> &'static str {
    if cubes {
        saltydb_core::security::CUBE_ATTRIBUTES
    } else {
        saltydb_core::security::DIMENSION_ATTRIBUTES
    }
}

/// The cell of an object's attribute in its control cube.
fn object_attribute_cell(model: &Model, cubes: bool, object: &str, attr: &str) -> Flow<Vec<ElementId>> {
    let (objects, attrs) = if cubes {
        (saltydb_core::security::CUBES, saltydb_core::security::CUBE_ATTRIBUTES)
    } else {
        (saltydb_core::security::DIMENSIONS, saltydb_core::security::DIMENSION_ATTRIBUTES)
    };
    // (An object that is not there aborts the process.)
    match cubes {
        true if model.cube(object).is_err() => return Err(Signal::Fatal(format!("Cube \"{object}\" Not Found"))),
        false if model.dimension(object).is_err() => {
            return Err(Signal::Fatal(format!("Dimension \"{object}\" not found")))
        }
        _ => {}
    }
    let Ok(d) = model.dimension(attrs) else {
        return minor(format!("Attribute dimension \"{attrs}\" not found"));
    };
    let attribute = d.lookup(attrs, attr).map_err(|_| Signal::Minor(format!("Attribute \"{attr}\" not found")))?;
    let objects = model.dimension(objects).map_err(|e| Signal::Minor(e.to_string()))?;
    let name = objects.name().to_string();
    let object = objects.lookup(&name, object).map_err(|e| Signal::Minor(e.to_string()))?;
    Ok(vec![object, attribute])
}

/// The kind of attribute a process names: `N`, `S` or `A`.
fn attribute_kind(name: &str) -> Flow<AttributeKind> {
    match name {
        "N" | "n" => Ok(AttributeKind::Numeric),
        "S" | "s" => Ok(AttributeKind::String),
        "A" | "a" => Ok(AttributeKind::Alias),
        other => Err(Signal::Fatal(format!("Undefined attribute type \"{other}\""))),
    }
}

/// A number in a text: commas between its digits and spaces are passed over,
/// `0x` begins a hexadecimal one.
fn number_in(text: &str) -> Option<f64> {
    let t: String = text.trim().chars().filter(|c| *c != ',').collect();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok().map(|n| n as f64);
    }
    t.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// The element at a place (from 1) of a subset.
fn subset_place(elements: &[String], place: f64, subset: &str) -> Flow<String> {
    let at = (place >= 1.0).then(|| place as usize - 1);
    let outside =
        || Signal::Minor(format!("Numeric index \"{place}\" out of range for dimension:subset \"{subset}\" "));
    at.and_then(|i| elements.get(i).cloned()).ok_or_else(outside)
}

/// Whether a hierarchy holds every leaf of its dimension (in any of its
/// hierarchies).
fn hierarchy_has_all_leaves(d: &Dimension, hier: &str) -> bool {
    let Some(h) = d.hierarchy(hier) else { return false };
    d.hierarchies().all(|other| {
        (0..other.len())
            .filter_map(|i| other.member_at(i))
            .filter(|id| d.element_type(*id) != ElementType::Consolidated)
            .all(|id| d.try_lookup_in(h, d.element_name(id)).is_some())
    })
}

/// Whether a sandbox matches `ServerSandboxesDelete` conditions:
/// `property:operator:value` (`client`, `sandbox`; `=`, `<>`; `*` and
/// `?` in the value), all of which must hold.
fn sandbox_matches(conditions: &[String], owner: &str, name: &str) -> Option<bool> {
    let mut all = true;
    for c in conditions {
        let parts: Vec<&str> = c.splitn(3, ':').map(str::trim).collect();
        let [prop, op, value] = parts.as_slice() else { return None };
        let subject = match prop.to_ascii_lowercase().as_str() {
            "client" | "user" => owner,
            "sandbox" | "name" => name,
            _ => return None,
        };
        let hit = saltydb_core::name::Wildcard::new(value).matches(subject);
        all &= match *op {
            "=" => hit,
            "<>" | "!=" => !hit,
            _ => return None,
        };
    }
    Some(all)
}

/// A dimension named as the element functions take it: `Dim` or
/// `Dim:Hierarchy` (with the hierarchy's name). `Dim:` and an unknown
/// hierarchy name no dimension, as on the reference server.
fn dimension_named(model: &Model, name: &str) -> Option<(Arc<Dimension>, Option<String>)> {
    let (d, hn) = model.dimension_and_hierarchy(name)?;
    hn.is_none_or(|h| d.hierarchy(h).is_some()).then(|| (d.clone(), hn.map(str::to_string)))
}

/// An element of a hierarchy by name, or by `Hierarchy:Element`
/// (`:Element` is the default hierarchy's).
fn element_named(d: &Dimension, h: &saltydb_core::dimension::Hierarchy, name: &str) -> Option<ElementId> {
    if let Some(id) = d.try_lookup_in(h, name) {
        return Some(id);
    }
    let (hn, en) = name.split_once(':')?;
    let in_h = if hn.trim().is_empty() { d.default_hierarchy()? } else { d.hierarchy(hn.trim())? };
    d.try_lookup_in(in_h, en.trim())
}

/// The element of a cell's address: as [`element_named`], and in a
/// dimension with no hierarchy of its own name by `Hierarchy:Element`
/// alone. (Such a dimension took no address at all: every write of a
/// process to its cubes, its attributes among them, was an invalid key.)
fn element_of(d: &Dimension, name: &str) -> Option<ElementId> {
    if let Some(h) = d.default_hierarchy() {
        return element_named(d, h, name);
    }
    let (hn, en) = name.split_once(':')?;
    d.try_lookup_in(d.hierarchy(hn.trim())?, en.trim())
}

fn element_function(model: &Model, op: Builtin, a: &[Val], hier: Option<&str>) -> Val {
    let s = |i: usize| a.get(i).map(Val::text).unwrap_or_default();
    let n = |i: usize| a.get(i).map_or(0.0, Val::num);
    let num = |x: f64| Val::Num(x);
    let text = |x: String| Val::Str(x);
    if op == Builtin::Tabdim {
        let Ok(c) = model.cube(&s(0)) else { return text(String::new()) };
        let at = (n(1) as usize).checked_sub(1);
        return text(at.and_then(|i| c.dimensions().get(i).cloned()).unwrap_or_default());
    }
    let Some((d, named)) = dimension_named(model, &s(0)) else {
        return match op {
            Builtin::Dimnm | Builtin::Dtype | Builtin::Elpar | Builtin::Elcomp | Builtin::Attrs => text(String::new()),
            _ => num(0.0),
        };
    };
    let h = match hier.filter(|h| !h.is_empty()).or(named.as_deref()) {
        Some(name) => d.hierarchy(name),
        None => d.default_hierarchy(),
    };
    let Some(h) = h else {
        return match op {
            Builtin::Dimnm | Builtin::Dtype | Builtin::Elpar | Builtin::Elcomp | Builtin::Attrs => text(String::new()),
            _ => num(0.0),
        };
    };
    let id = |name: &str| element_named(&d, h, name);
    if op == Builtin::Dtype {
        if let Some(t) = id(&s(1)).and_then(|e| model.attribute_type(&d, e)) {
            return text(t.into());
        }
    }
    // The element functions: the answers are `ElementFn`'s, as for rules.
    use saltydb_core::dimension::{ElementAnswer, ElementFn};
    let asked = match op {
        Builtin::Dimix => Some(ElementFn::Index),
        Builtin::Dimnm => Some(ElementFn::Name),
        Builtin::Dimsiz => Some(ElementFn::Size),
        Builtin::Dtype => Some(ElementFn::Type),
        Builtin::Ellev => Some(ElementFn::Level),
        Builtin::Elparn => Some(ElementFn::ParentCount),
        Builtin::Elcompn => Some(ElementFn::ChildCount),
        Builtin::Elpar => Some(ElementFn::Parent),
        Builtin::Elcomp => Some(ElementFn::Child),
        Builtin::Elisanc => Some(ElementFn::IsAncestor),
        Builtin::Elispar => Some(ElementFn::IsParent),
        Builtin::Eliscomp => Some(ElementFn::IsComponent),
        Builtin::Elweight => Some(ElementFn::Weight),
        _ => None,
    };
    if let Some(asked) = asked {
        let (a, b, place) = match asked {
            ElementFn::Size => (None, None, 0),
            ElementFn::Name => (None, None, n(1) as usize),
            ElementFn::Parent | ElementFn::Child => (id(&s(1)), None, n(2) as usize),
            ElementFn::IsAncestor | ElementFn::IsParent | ElementFn::IsComponent | ElementFn::Weight => {
                (id(&s(1)), id(&s(2)), 0)
            }
            _ => (id(&s(1)), None, 0),
        };
        return match asked.answer(&d, h, a, b, place) {
            ElementAnswer::Num(x) => num(x),
            ElementAnswer::Text(t) => text(t),
        };
    }
    match op {
        Builtin::Attrs | Builtin::Attrn => {
            let attr = s(2);
            let Some(e) = id(&s(1)) else {
                return if op == Builtin::Attrn { num(0.0) } else { text(String::new()) };
            };
            // (A rule that cannot be worked out gives none.)
            match (model.attribute(&d, &attr, e).ok().flatten().as_deref(), op) {
                (Some(AttrValue::Number(x)), Builtin::Attrn) => num(*x),
                (Some(AttrValue::Text(t)), Builtin::Attrn) => num(t.trim().parse().unwrap_or(0.0)),
                (Some(AttrValue::Number(x)), _) => text(format_number(*x)),
                (Some(AttrValue::Text(t)), _) => text(t.clone()),
                (None, Builtin::Attrn) => num(0.0),
                (None, _) => text(String::new()),
            }
        }
        _ => num(0.0),
    }
}

/// An attribute that cannot be read: text reads empty and the error is
/// logged after the statement (aborting the process if the dimension is
/// missing); a number fails the statement (or the process).
fn attribute_failed(f: &mut Frame<'_>, text: bool, (msg, aborts): (String, bool)) -> Flow<Val> {
    if text {
        f.soft = Some(msg);
        f.soft_aborts = aborts;
        Ok(Val::Str(String::new()))
    } else if aborts {
        Err(Signal::Fatal(msg))
    } else {
        Err(Signal::Minor(msg))
    }
}

/// Why an attribute cannot be read, if it cannot, and whether that aborts
/// the process (a dimension that does not exist does, as on the reference
/// server). `hier` is the hierarchy an `ElementAttr` function names.
fn attribute_check(
    model: &Model,
    dim: &str,
    hier: Option<&str>,
    elem: &str,
    attr: &str,
    number: bool,
) -> Option<(String, bool)> {
    let Some((d, named)) = dimension_named(model, dim) else {
        return Some((format!("Dimension \"{dim}\" not found"), true));
    };
    let ctrl = format!("}}ElementAttributes_{}", d.name());
    if d.attributes().len() == 0 {
        return Some((format!("Attribute dimension \"{ctrl}\" not found"), false));
    }
    let Some(def) = d.attribute(attr) else {
        return Some((format!("Attribute \"{attr}\" not found"), false));
    };
    let mismatch = number != (def.kind == AttributeKind::Numeric);
    let hn = hier.map(str::trim).filter(|h| !h.is_empty()).or(named.as_deref());
    let h = match hn {
        Some(name) => d.hierarchy(name),
        None => d.default_hierarchy(),
    };
    if h.is_some_and(|h| element_named(&d, h, elem).is_some()) {
        return mismatch.then(|| ("Attribute type mismatch".to_string(), false));
    }
    let place = match hn.filter(|h| !names_equal(h, d.name())) {
        Some(h) => format!("{}:{h}", d.name()),
        None => d.name().to_string(),
    };
    if h.is_none() {
        return Some((format!("Dimension \"{place}\" not found"), true));
    }
    Some((format!("Element \"{elem}\" not found in dimension \"{place}\""), false))
}

/// The next file matching a wildcard pattern after `previous` (by name).
fn wildcard_file_search(pattern: &Path, previous: &str) -> String {
    let dir = pattern.parent().map(Path::to_path_buf).unwrap_or_default();
    let pat = saltydb_core::name::Wildcard::new(
        &pattern.file_name().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
    );
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| pat.matches(n))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    let prev = previous.to_lowercase();
    names.into_iter().find(|n| prev.is_empty() || n.to_lowercase() > prev).unwrap_or_default()
}

/// Element names of a public subset (dynamic subsets evaluated).
fn subset_members_in(
    model: &Model,
    dim: &str,
    hier: &str,
    subset: &str,
    sets: Sets<'_>,
) -> std::result::Result<Vec<String>, String> {
    let (d, h) = hierarchy_of(model, dim, hier)?;
    let sub = h.subset(subset).ok_or_else(|| no_subset(subset, d, h))?;
    Ok(subset_elements(model, d, sub, sets))
}

/// How a process works a set out: by the database's rule for the names
/// of members (`Engine.MdxStrictNames`), as a request does. (By the strict
/// rule whatever the database's: in a database that takes a member named
/// without its hierarchy, a view made with such names gave a query its
/// cells and a process no record at all, and no error.)
fn set_options(strict: bool) -> saltydb_core::mdx::MdxOptions {
    saltydb_core::mdx::MdxOptions { strict_names: strict, ..Default::default() }
}

/// How a process works sets out: by which rule for names (see
/// [`set_options`]), and where the cells a set asks for are read.
#[derive(Clone, Copy)]
pub(crate) struct Sets<'a> {
    pub(crate) strict: bool,
    /// The run's reads on a cluster (`None`: every cell is here). (A set over
    /// the cells of a cube this node has no copy of, a filter of customers by
    /// their sales, read each of them as 0: the data source had no record, or
    /// every one.)
    pub(crate) reads: Option<&'a dyn saltydb_core::mdx::CellSource>,
}

impl Sets<'_> {
    fn execute(self, model: &Model, expr: &str) -> Result<saltydb_core::mdx::AxisResult> {
        let every = saltydb_core::mdx::AllowAll;
        saltydb_core::mdx::execute_set_with(model, expr, set_options(self.strict), &every, self.reads)
    }
}

/// The elements of a subset. (One whose set cannot be worked out has none,
/// nor has one whose set is of another dimension, as on the reference
/// server.)
pub(crate) fn subset_elements(
    model: &Model,
    d: &Dimension,
    sub: &saltydb_core::dimension::Subset,
    sets: Sets<'_>,
) -> Vec<String> {
    let Some(expr) = &sub.expression else { return sub.elements.clone() };
    set_member_names(model, expr, sets, |dim| names_equal(dim, d.name()))
}

/// The names of the first members of a set's tuples, of the dimensions
/// `keep` keeps (a set that cannot be worked out has none).
fn set_member_names(model: &Model, expr: &str, sets: Sets<'_>, keep: impl Fn(&str) -> bool) -> Vec<String> {
    match sets.execute(model, expr) {
        Ok(r) => r
            .tuples
            .iter()
            .filter_map(|t| t.first())
            .filter(|m| keep(m.dimension.name()))
            .map(|m| m.name.to_string())
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// The hierarchy an object function names: by its dimension and its own
/// name, by `Dimension:Hierarchy`, or the default one (`hier` empty).
fn hierarchy_of<'m>(
    model: &'m Model,
    dim: &str,
    hier: &str,
) -> std::result::Result<(&'m Arc<Dimension>, &'m saltydb_core::dimension::Hierarchy), String> {
    let missing = |name: String| format!("Dimension \"{name}\" not found");
    let (d, named) = match model.dimension_and_hierarchy(dim) {
        Some((d, None)) => (d, hier),
        Some((d, Some(named))) if hier.is_empty() => (d, named),
        _ if hier.is_empty() => return Err(missing(dim.to_string())),
        _ => return Err(missing(format!("{dim}:{hier}"))),
    };
    let h = match named {
        "" => d.default_hierarchy(),
        name => d.hierarchy(name),
    };
    h.map(|h| (d, h)).ok_or_else(|| missing(format!("{}:{named}", d.name())))
}

/// How messages name a hierarchy: its dimension, with its own name after a
/// colon where that is another.
fn place(d: &Dimension, h: &saltydb_core::dimension::Hierarchy) -> String {
    match names_equal(h.name(), d.name()) {
        true => d.name().to_string(),
        false => format!("{}:{}", d.name(), h.name()),
    }
}

fn no_subset(subset: &str, d: &Dimension, h: &saltydb_core::dimension::Hierarchy) -> String {
    format!("Subset \"{subset}\" not found in dimension \"{}\" ", place(d, h))
}

/// Element names of a view axis entry.
pub(crate) fn axis_members(model: &Model, axis: &saltydb_core::view::ViewAxis, sets: Sets<'_>) -> Vec<String> {
    use saltydb_core::view::SubsetRef;
    match &axis.subset {
        SubsetRef::Elements(e) => e.clone(),
        SubsetRef::Named(n) => subset_members_in(model, &axis.dimension, "", n, sets).unwrap_or_default(),
        SubsetRef::Expression(x) => set_member_names(model, x, sets, |_| true),
    }
}

/// `Expand('%var% text')`: variable references replaced by their values
/// (numbers as `%10.3f`); an unknown variable aborts the process.
fn expand(s: &str, f: &Frame<'_>) -> Flow<String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) => {
                let name = &after[..j];
                // (A name is found as it is written, and else without its
                // spaces: `%nPlace 1%` is the variable `nPlace1`.)
                let found = f.var(name).or_else(|| {
                    let close: String = name.chars().filter(|c| !c.is_whitespace()).collect();
                    (close.len() != name.len()).then(|| f.var(&close)).flatten()
                });
                match found {
                    Some(Val::Num(n)) => out.push_str(&format!("{n:10.3}")),
                    Some(Val::Str(t)) => out.push_str(&t),
                    None => return Err(Signal::Fatal(format!("Variable \"{name}\" not found"))),
                }
                rest = &after[j + 1..];
            }
            // A lone percent sign is dropped.
            None => rest = after,
        }
    }
    out.push_str(rest);
    Ok(out)
}

/// `NumberToString`: at most nine decimals (rounded to ten first, as on the
/// reference server: 0.00000000049 is 0.000000001), and of a number past 15
/// digits the first 15.
fn number_to_string(n: f64) -> String {
    if n.abs() >= 1e15 {
        let digits = format!("{n:.0}");
        let sign = usize::from(digits.starts_with('-'));
        let kept = (sign + 15).min(digits.len());
        return format!("{}{}", &digits[..kept], "0".repeat(digits.len() - kept));
    }
    let text = format_number(n);
    if text.split_once('.').is_none_or(|(_, d)| d.len() <= 9) {
        return text;
    }
    let ten = format!("{:.10}", n.abs()).replace('.', "");
    let nine = (ten.parse::<u128>().unwrap_or(0) + 5) / 10;
    if nine == 0 {
        return "0".into();
    }
    let digits = format!("{nine:010}");
    let (whole, fraction) = digits.split_at(digits.len() - 9);
    let fraction = fraction.trim_end_matches('0');
    format!("{}{whole}{}{fraction}", if n < 0.0 { "-" } else { "" }, if fraction.is_empty() { "" } else { "." })
}

/// Procedure names in error logs.
fn log_label(p: Procedure) -> &'static str {
    match p {
        Procedure::Metadata => "MetaData",
        other => other.as_str(),
    }
}

fn rand_unit() -> f64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STATE: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    let mut x = STATE.load(Ordering::Relaxed) ^ saltydb_core::time::now_ms();
    x = saltydb_core::xorshift(x);
    STATE.store(x, Ordering::Relaxed);
    (x >> 11) as f64 / (1u64 << 53) as f64
}

/// `ParseDate`: a date (and time) in a Java-style pattern (`yyyy-MM-dd`,
/// `dd/MM/yy HH:mm:ss`, ...) as a serial date.
fn parse_date(text: &str, pattern: &str) -> Option<f64> {
    parse_date_in(text, pattern, &saltydb_core::time::MONTH_NAMES, &saltydb_core::time::MONTHS)
}

/// `ParseDate` with a locale's month names (`MMM`, `MMMM`); week day
/// names (`E`) are skipped, `'text'` must match.
pub(crate) fn parse_date_in(text: &str, pattern: &str, long: &[&str; 12], short: &[&str; 12]) -> Option<f64> {
    let (mut y, mut mo, mut d, mut hh, mut mi, mut ss) = (1960i64, 1i64, 1i64, 0i64, 0i64, 0i64);
    let mut pm: Option<bool> = None;
    let t: Vec<char> = text.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    let (mut ti, mut pi) = (0, 0);
    let rest = |ti: usize| t[ti.min(t.len())..].iter().collect::<String>().to_lowercase();
    while pi < p.len() {
        let c = p[pi];
        if c == '\'' {
            pi += 1;
            while pi < p.len() && p[pi] != '\'' {
                if t.get(ti) != Some(&p[pi]) {
                    return None;
                }
                ti += 1;
                pi += 1;
            }
            pi += 1;
            continue;
        }
        let mut run = 1;
        while pi + run < p.len() && p[pi + run] == c {
            run += 1;
        }
        if (c == 'M' && run >= 3) || c == 'E' || c == 'a' || c == 'z' {
            let r = rest(ti);
            let take = match c {
                'M' => {
                    let names = if run >= 4 { long } else { short };
                    // The longest name that matches (`Juni` before `Jun`).
                    let (i, n) = names
                        .iter()
                        .chain(if run >= 4 { short.iter() } else { long.iter() })
                        .enumerate()
                        .filter(|(_, n)| r.starts_with(&n.to_lowercase()))
                        .max_by_key(|(_, n)| n.chars().count())?;
                    mo = (i % 12) as i64 + 1;
                    n.chars().count()
                }
                'a' => {
                    pm = Some(r.starts_with("pm"));
                    if r.starts_with("am") || r.starts_with("pm") {
                        2
                    } else {
                        return None;
                    }
                }
                _ => t[ti..].iter().take_while(|ch| ch.is_alphabetic() || **ch == '.').count(),
            };
            ti += take;
        } else if c.is_ascii_alphabetic() {
            let start = ti;
            let max = if run > 1 { run.max(2) } else { 4 };
            while ti < t.len() && t[ti].is_ascii_digit() && ti - start < if c == 'y' && run >= 4 { 4 } else { max } {
                ti += 1;
            }
            let v: i64 = t[start..ti].iter().collect::<String>().parse().ok()?;
            match c {
                'y' => {
                    y = if run <= 2 && v < 100 {
                        if v < 60 {
                            2000 + v
                        } else {
                            1900 + v
                        }
                    } else {
                        v
                    }
                }
                'M' => mo = v,
                'd' => d = v,
                'H' | 'h' => hh = v,
                'm' => mi = v,
                's' => ss = v,
                _ => {}
            }
        } else {
            for _ in 0..run {
                if t.get(ti) != Some(&c) {
                    return None;
                }
                ti += 1;
            }
        }
        pi += run;
    }
    match pm {
        Some(true) if hh < 12 => hh += 12,
        Some(false) if hh == 12 => hh = 0,
        _ => {}
    }
    let days = saltydb_core::scalar::serial_of(y, mo, d);
    Some(days + (hh * 3600 + mi * 60 + ss) as f64 / 86_400.0)
}

/// `FormatDate`: a serial date in a pattern (`yyyy-MM-dd HH:mm`), as
/// formatters write them (one implementation: see `ti::dates`).
use super::dates::format_date;

/// A reservation address delimiter argument ('|' when omitted).
fn delimiter(v: Option<&Val>) -> String {
    v.map_or_else(|| "|".to_string(), Val::text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use saltydb_core::scalar::{date_string, dayno, timst};

    #[test]
    fn number_formatting() {
        for (n, s) in [
            (1.0, "1"),
            (1.5, "1.5"),
            (0.1 + 0.2, "0.3"),
            (1234567.891, "1234567.891"),
            (1e20, "100000000000000000000"),
            (-0.000001, "-0.000001"),
            (123456789012.0, "123456789012"),
            (-42.0, "-42"),
            (2000.0, "2000"),
            (999999999999999.0, "999999999999999"),
            // Sixteen digits: fifteen are kept.
            (1234567890123456.0, "1234567890123460"),
            (-1234567890123456.0, "-1234567890123460"),
            (0.0, "0"),
        ] {
            assert_eq!(format_number(n), s, "{n}");
        }
    }

    #[test]
    fn dates() {
        assert_eq!(date_string(0.0, true), "1960-01-01");
        assert_eq!(dayno("1960-01-01"), 0.0);
        assert_eq!(dayno("2026-11-08"), dayno("26-11-08"));
        assert_eq!(date_string(dayno("2024-02-29"), true), "2024-02-29");
        assert_eq!(timst(dayno("2024-02-29") + 0.5, "\\Y-\\m-\\d \\h:\\i"), "2024-02-29 12:00");
        assert_eq!(parse_date("2024-02-29", "yyyy-MM-dd"), Some(dayno("2024-02-29")));
        assert_eq!(parse_date("29/02/24 12:00:00", "dd/MM/yy HH:mm:ss"), Some(dayno("2024-02-29") + 0.5));
        assert_eq!(parse_date("x", "yyyy"), None);
        assert_eq!(format_date(dayno("2024-02-29") + 0.5, "yyyy-MM-dd HH:mm, d MMM yy"), "2024-02-29 12:00, 29 Feb 24");
    }
}
