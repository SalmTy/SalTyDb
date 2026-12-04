//! Logs as query sources: `TransactionLogEntries` (the cell changes still
//! in the write-ahead logs), `AuditLogEntries` (model changes, when
//! `Engine.AuditLog` is on),
//! `MessageLogEntries` (the server's event log) and `Loggers` (the event
//! log's levels, changeable while the server runs).

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Map, Value};

use saltydb_core::CellValue;

use crate::odata::{QueryOptions, Segment};
use crate::rest::{bad_request, principal, Backend, Call, Reply, R};

/// Where the server writes its event log, and how its levels change: set
/// by the server binary when it starts logging.
pub struct EventLog {
    pub directory: PathBuf,
    /// Applies a filter (`info,saltydb_server::process=debug`).
    pub set_filter: Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>,
    /// The level everything logs at unless a logger says otherwise.
    pub base: String,
}

static EVENT_LOG: OnceLock<EventLog> = OnceLock::new();
static LEVELS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// Registers the event log (once).
pub fn install(log: EventLog) {
    let _ = EVENT_LOG.set(log);
}

/// The loggers that can be set, by the reference server's level names.
const LOGGERS: [&str; 8] = [
    "SalTyDB",
    "SalTyDB.Server",
    "SalTyDB.Process",
    "SalTyDB.Chore",
    "SalTyDB.Rules",
    "SalTyDB.Storage",
    "SalTyDB.Cluster",
    "SalTyDB.Security",
];

/// The engine's diagnostic switches, as loggers: `Debug` turns one on,
/// any other level off. What they tell goes to the event log under
/// `saltydb_core::diagnostics` (see `saltydb_core::diagnostics`).
const SWITCHES: [(&str, saltydb_core::diagnostics::Switch); 3] = [
    ("SalTyDB.RuleTrace", saltydb_core::diagnostics::Switch::RuleTrace),
    ("SalTyDB.RuleChain", saltydb_core::diagnostics::Switch::RuleChain),
    ("SalTyDB.CacheReport", saltydb_core::diagnostics::Switch::CacheReport),
];

fn switch_of(logger: &str) -> Option<(&'static str, saltydb_core::diagnostics::Switch)> {
    SWITCHES.iter().find(|(n, _)| n.eq_ignore_ascii_case(logger)).copied()
}

/// The event log's filter for the levels set so far (and the diagnostic
/// switches' lines, while one is on).
fn filter_of(levels: &[(String, String)], base: &str) -> String {
    let root =
        levels.iter().find(|(n, _)| n.eq_ignore_ascii_case("SalTyDB")).map_or(base.to_string(), |(_, l)| l.clone());
    let mut directives = vec![root];
    for (n, l) in levels {
        if let Some(t) = target_of(n).filter(|t| !t.is_empty()) {
            directives.push(format!("{t}={l}"));
        }
    }
    if SWITCHES.iter().any(|(_, s)| saltydb_core::diagnostics::on(*s)) {
        directives.push("saltydb_core::diagnostics=info".into());
    }
    directives.join(",")
}

fn target_of(logger: &str) -> Option<&'static str> {
    Some(match logger.to_ascii_lowercase().as_str() {
        "saltydb" => "",
        "saltydb.server" => "saltydb_server",
        "saltydb.process" => "saltydb_ti",
        "saltydb.chore" => "saltydb_server::chore",
        "saltydb.rules" => "saltydb_core::rules",
        "saltydb.storage" => "saltydb_core::wal",
        "saltydb.cluster" => "saltydb_server::cluster",
        "saltydb.security" => "saltydb_server::auth",
        _ => return None,
    })
}

fn level_name(tracing_level: &str) -> &'static str {
    match tracing_level.to_ascii_lowercase().as_str() {
        "off" => "Off",
        "error" => "Error",
        "warn" | "warning" => "Warning",
        "debug" => "Debug",
        "trace" => "Debug",
        _ => "Info",
    }
}

fn tracing_level(name: &str) -> Option<&'static str> {
    Some(match name.to_ascii_lowercase().as_str() {
        "off" => "off",
        "fatal" | "error" => "error",
        "warning" | "warn" => "warn",
        "info" => "info",
        "debug" => "debug",
        "trace" => "trace",
        _ => return None,
    })
}

/// Whether a path is a log resource (handled here).
pub fn handles(segs: &[Segment]) -> bool {
    segs.first().is_some_and(|s| {
        ["transactionlogentries", "auditlogentries", "messagelogentries", "loggers"]
            .contains(&s.name.to_ascii_lowercase().as_str())
    })
}

/// Whether the caller runs the whole server: an operator of its default
/// database, or of its only one. The event log and the loggers are the
/// server's, not a database's (security L3): an operator of another
/// database reads the log's lines about that database, and sets nothing.
fn runs_the_server(svc: &crate::rest::Services) -> bool {
    let cfg = &svc.config;
    let default = cfg.server.default_database.clone().or_else(|| cfg.databases.first().map(|d| d.name.clone()));
    cfg.databases.len() <= 1 || default.is_some_and(|d| d.eq_ignore_ascii_case(&svc.database))
}

pub fn dispatch(db: &mut dyn Backend, call: &Call<'_>) -> R<Reply> {
    let Call { svc, method, segs, opts, body, prefix, .. } = *call;
    let what = segs[0].name.to_ascii_lowercase();
    let p = principal();
    if !p.can_operate() {
        return Err(Reply::error(403, "63", "ObjectSecurityNoAdminRights"));
    }
    if what == "loggers" {
        if method != "GET" && !runs_the_server(svc) {
            return Err(Reply::error(
                403,
                "63",
                "The loggers are the server's: they are set by an operations administrator of its default database.",
            ));
        }
        return loggers(method, segs, body, prefix);
    }
    if method != "GET" || segs.len() != 1 {
        return Err(Reply::error(405, "278", format!("This resource does not take {method} requests.")));
    }
    if what == "transactionlogentries" {
        return transaction_entries(db, opts, prefix);
    }
    let items: Vec<Map<String, Value>> = match what.as_str() {
        "auditlogentries" => {
            let database = db.database().cloned().ok_or_else(|| bad_request("not available inside a change set"))?;
            database
                .audit_log(|_| true)
                .into_iter()
                .map(|e| {
                    json!({
                        "ID": e.id,
                        "TimeStamp": crate::rest::iso_seconds(e.time),
                        "UserName": e.user,
                        "Description": e.description,
                        "ObjectType": e.object_type,
                        "ObjectName": e.object_name,
                    })
                    .as_object()
                    .cloned()
                    .unwrap_or_default()
                })
                .collect()
        }
        _ if runs_the_server(svc) => message_entries(),
        // (Lines that name this database: `database=<name>` among their
        // fields.)
        _ => {
            let mine = format!(" database={}", svc.database);
            message_entries()
                .into_iter()
                .filter(|e| {
                    e.get("Message").and_then(Value::as_str).is_some_and(|m| {
                        m.to_ascii_lowercase().split(' ').any(|w| format!(" {w}") == mine.to_ascii_lowercase())
                    })
                })
                .collect()
        }
    };
    let total = items.len();
    let items = crate::process::query_json(items, opts)?;
    let mut out = Map::new();
    out.insert("@odata.context".into(), format!("{prefix}$metadata#{}", segs[0].name).into());
    if opts.count {
        out.insert("@odata.count".into(), total.into());
    }
    out.insert("value".into(), Value::Array(items.into_iter().map(Value::Object).collect()));
    Ok(Reply::json(200, Value::Object(out)))
}

/// Most entries a transaction log query gathers (narrow it with `$filter`).
const MAX_ENTRIES: usize = 1_000_000;

/// Entries an ordered page gathers beyond twice its size before the ones
/// that cannot be on it are let go.
const PRUNE_SLACK: usize = 1024;

/// The cell changes still in the write-ahead logs, with only what a log
/// record holds: `LSN` (and `Shard` for a shard's log), `TimeStamp`,
/// `Cube`, `Tuple`, `NewValue` (or `Increment` for an amount added), `User`,
/// and `OldValue` where the write logged it (`Engine.LogOldValues`).
/// No transaction log is kept beside them: what a checkpoint has covered is
/// gone. `$filter` is applied while the logs are read.
fn transaction_entries(db: &mut dyn Backend, opts: &QueryOptions, prefix: &str) -> R<Reply> {
    let database = db.database().cloned().ok_or_else(|| bad_request("not available inside a change set"))?;
    // In log order (no `$orderby`), only the page asked for is kept: the
    // entries before `$skip` and after `$top` are counted, not held (a
    // million maps were gathered for a count or a late page: memory audit
    // 17).
    let in_order = opts.orderby.is_empty();
    let (skip, top) = (opts.skip.unwrap_or(0), opts.top.unwrap_or(usize::MAX));
    let mut matched = 0usize;
    let mut items: Vec<Map<String, Value>> = Vec::new();
    // Ordered with a page asked for: only the entries that can be on the
    // page are kept. Once twice as many are held they are put in order and
    // the rest let go (the order keeps equal entries as the log has them,
    // so what is let go is what a sort of all of them would have left out).
    let keep = if in_order { None } else { opts.top.map(|top| skip.saturating_add(top)) };
    let pruned = QueryOptions { filter: None, skip: None, top: keep, select: None, ..opts.clone() };
    let mut invalid = false;
    let mut too_many = false;
    // The latest by time or by LSN, a page of them, nothing filtered or
    // counted: only the end of each log can be on the page.
    let by = match opts.orderby.as_slice() {
        [(crate::filter::Expr::Path(p), true)] => match p.as_slice() {
            [name] if name == "TimeStamp" => Some(true),
            [name] if name == "LSN" => Some(false),
            _ => None,
        },
        _ => None,
    };
    let latest = keep.zip(by).filter(|_| opts.filter.is_none() && !opts.count);
    let mut visit = |c: saltydb_core::LoggedChange| {
        let mut m = Map::new();
        m.insert("LSN".into(), c.lsn.into());
        if let Some(shard) = c.shard {
            m.insert("Shard".into(), shard.into());
        }
        m.insert("TimeStamp".into(), crate::rest::iso_us(c.time_us).into());
        m.insert("Cube".into(), c.cube.into());
        m.insert("Tuple".into(), c.tuple.into());
        let value = match c.value {
            CellValue::Number(x) => crate::rest::num(x),
            CellValue::String(s) => json!(s),
        };
        m.insert(if c.increment { "Increment" } else { "NewValue" }.into(), value);
        // (Logged with `Engine.LogOldValues` only.)
        if let Some(old) = c.old_value {
            let old = match old {
                CellValue::Number(x) => crate::rest::num(x),
                CellValue::String(s) => json!(s),
            };
            m.insert("OldValue".into(), old);
        }
        // (Only when the log knows: changes no user made have none.)
        if let Some(user) = c.user {
            m.insert("User".into(), user.into());
        }
        if let Some(f) = &opts.filter {
            match crate::filter::evaluate(f, &crate::process::JsonTarget(&m)) {
                Ok(true) => {}
                Ok(false) => return true,
                Err(_) => {
                    invalid = true;
                    return false;
                }
            }
        }
        matched += 1;
        if in_order {
            if matched > skip && items.len() < top {
                items.push(m);
            }
            // (Read on only for the rest of the page, or to count.)
            if items.len() >= top && !opts.count {
                return false;
            }
        } else {
            items.push(m);
            if keep.is_some_and(|keep| items.len() >= keep.saturating_mul(2).saturating_add(PRUNE_SLACK)) {
                match crate::process::query_json(std::mem::take(&mut items), &pruned) {
                    Ok(kept) => items = kept,
                    Err(_) => {
                        invalid = true;
                        return false;
                    }
                }
            }
        }
        if items.len() >= MAX_ENTRIES {
            too_many = true;
            return false;
        }
        true
    };
    match latest {
        Some((most, by_time)) => database.logged_changes_latest(most, by_time, &mut visit),
        None => database.logged_changes(&mut visit),
    }
    .map_err(Reply::from)?;
    if invalid {
        return Err(bad_request("The request is not valid."));
    }
    if too_many {
        return Err(bad_request(format!(
            "more than {MAX_ENTRIES} entries: narrow the query with $filter (on LSN or TimeStamp)"
        )));
    }
    let total = matched;
    let paged = if in_order {
        QueryOptions { filter: None, skip: None, top: None, ..opts.clone() }
    } else {
        QueryOptions { filter: None, ..opts.clone() }
    };
    let items = crate::process::query_json(items, &paged)?;
    let mut out = Map::new();
    out.insert("@odata.context".into(), format!("{prefix}$metadata#TransactionLogEntries").into());
    if opts.count {
        out.insert("@odata.count".into(), total.into());
    }
    out.insert("value".into(), Value::Array(items.into_iter().map(Value::Object).collect()));
    Ok(Reply::json(200, Value::Object(out)))
}

/// The most entries of the event log one request is answered from: the
/// latest. (The log's files are never pruned by the server; every line of
/// all of them was read, each file whole, and made an entry for every
/// request: the memory of a server grew with its age.)
const MESSAGE_ENTRIES: usize = 100_000;

/// The server's event log, oldest first (its latest `MESSAGE_ENTRIES`
/// entries; an entry's `ID` is its place in the whole log).
fn message_entries() -> Vec<Map<String, Value>> {
    use std::io::BufRead;
    let Some(log) = EVENT_LOG.get() else { return Vec::new() };
    let mut files: Vec<PathBuf> = std::fs::read_dir(&log.directory)
        .map(|d| {
            d.flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("saltydb-events")))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let mut out = std::collections::VecDeque::new();
    let mut id = 0usize;
    for f in files {
        let Ok(file) = std::fs::File::open(&f) else { continue };
        for line in std::io::BufReader::new(file).lines() {
            let Ok(line) = line else { break };
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            let mut message = v["fields"]["message"].as_str().unwrap_or_default().to_string();
            if let Some(fields) = v["fields"].as_object() {
                for (k, x) in fields {
                    if k != "message" {
                        message.push_str(&format!(" {k}={}", x.as_str().map_or_else(|| x.to_string(), str::to_string)));
                    }
                }
            }
            if out.len() == MESSAGE_ENTRIES {
                out.pop_front();
            }
            out.push_back(
                json!({
                    "ID": id,
                    "ThreadID": 0,
                    "SessionID": 0,
                    "Level": level_name(v["level"].as_str().unwrap_or("info")),
                    "TimeStamp": v["timestamp"].as_str().unwrap_or_default(),
                    "Logger": v["target"].as_str().unwrap_or_default(),
                    "Message": message.trim(),
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            );
            id += 1;
        }
    }
    out.into()
}

fn logger_json(name: &str) -> Value {
    if let Some((name, switch)) = switch_of(name) {
        let level = if saltydb_core::diagnostics::on(switch) { "Debug" } else { "Off" };
        return json!({ "Name": name, "Level": level });
    }
    let levels = LEVELS.lock().unwrap_or_else(|e| e.into_inner());
    let base = EVENT_LOG.get().map_or("info", |l| l.base.as_str());
    let level = levels.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map_or(base, |(_, l)| l.as_str());
    json!({ "Name": name, "Level": level_name(level) })
}

fn loggers(method: &str, segs: &[Segment], body: &[u8], prefix: &str) -> R<Reply> {
    match (method, segs) {
        ("GET", [s]) if s.key.is_none() => {
            let value: Vec<Value> =
                LOGGERS.iter().chain(SWITCHES.iter().map(|(n, _)| n)).map(|n| logger_json(n)).collect();
            Ok(Reply::json(200, json!({ "@odata.context": format!("{prefix}$metadata#Loggers"), "value": value })))
        }
        ("GET", [s]) => {
            let name = s.key_text().unwrap_or_default();
            let name = LOGGERS
                .iter()
                .chain(SWITCHES.iter().map(|(n, _)| n))
                .find(|n| n.eq_ignore_ascii_case(name))
                .ok_or_else(|| Reply::error(404, "278", format!("Logger '{name}' does not exist.")))?;
            let mut v = logger_json(name);
            crate::rest::prepend_context(&mut v, format!("{prefix}$metadata#Loggers/$entity"));
            Ok(Reply::json(200, v))
        }
        ("PATCH", [s]) if switch_of(s.key_text().unwrap_or_default()).is_some() => {
            let (_, switch) = switch_of(s.key_text().unwrap_or_default()).expect("matched above");
            let v: Value = serde_json::from_slice(body).map_err(|e| bad_request(e.to_string()))?;
            let level = v
                .get("Level")
                .and_then(Value::as_str)
                .and_then(tracing_level)
                .ok_or_else(|| bad_request("'Level' must be Off, Fatal, Error, Warning, Info or Debug"))?;
            saltydb_core::diagnostics::set(switch, level == "debug" || level == "trace");
            // (Its lines reach the event log whatever its other levels.)
            if let Some(log) = EVENT_LOG.get() {
                let levels = LEVELS.lock().unwrap_or_else(|e| e.into_inner());
                (log.set_filter)(&filter_of(&levels, &log.base)).map_err(bad_request)?;
            }
            Ok(Reply::no_content())
        }
        ("PATCH", [s]) => {
            let name = s.key_text().unwrap_or_default();
            let name = *LOGGERS
                .iter()
                .find(|n| n.eq_ignore_ascii_case(name))
                .ok_or_else(|| Reply::error(404, "278", format!("Logger '{name}' does not exist.")))?;
            let v: Value = serde_json::from_slice(body).map_err(|e| bad_request(e.to_string()))?;
            let level = v
                .get("Level")
                .and_then(Value::as_str)
                .and_then(tracing_level)
                .ok_or_else(|| bad_request("'Level' must be Off, Fatal, Error, Warning, Info or Debug"))?;
            let log = EVENT_LOG.get().ok_or_else(|| bad_request("the event log is not running"))?;
            let filter = {
                let mut levels = LEVELS.lock().unwrap_or_else(|e| e.into_inner());
                levels.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
                levels.push((name.to_string(), level.to_string()));
                filter_of(&levels, &log.base)
            };
            (log.set_filter)(&filter).map_err(bad_request)?;
            Ok(Reply::no_content())
        }
        _ => Err(Reply::error(405, "278", format!("This resource does not take {method} requests."))),
    }
}
