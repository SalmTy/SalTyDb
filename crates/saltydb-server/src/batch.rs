//! OData JSON batch (`POST $batch`, OData 4.01 JSON format).
//!
//! Matches the reference server where the reference server has an opinion: JSON only (multipart is rejected
//! exactly like the reference server does), `id`/`method`/`url` are required, requests run in
//! order and processing continues after a failed request. As a documented
//! superset of the reference server (which rejects them), SalTyDB also supports the OData 4.01
//! features `dependsOn` (a request whose dependency failed gets `424`),
//! `$<id>` references to the `Location` of an earlier request, and
//! `atomicityGroup`: adjacent requests of a group run in one transaction and
//! either all succeed or none is applied.
//!
//! Requests that only read run in parallel: a stretch of consecutive reads
//! (`GET`s, MDX and view executions) with no dependencies between them is
//! spread over worker threads, and their responses keep the order of the
//! requests. A request that writes waits for the reads before it and runs
//! alone, so every request still sees the writes of those before it.
//!
//! How many threads the reads run on is the server's setting
//! (`Server.BatchParallelReads`, changed while running through
//! `ActiveConfiguration`); 1 runs every request after the one before it.
//! `Prefer: saltydb.batch=serial` or `=parallel` decides for one batch.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use saltydb_core::Database;
use serde_json::{Map, Value};

use crate::odata::percent_decode;
use crate::rest::{dispatch, Body, Reply, Request};

const METHODS: [&str; 5] = ["DELETE", "GET", "PATCH", "POST", "PUT"];

struct Sub<'a> {
    id: String,
    method: String,
    url: String,
    /// What the request reads: the bytes it has in what was received.
    body: Cow<'a, [u8]>,
    depends_on: Vec<String>,
    group: Option<String>,
    conditions: crate::rest::Conditions,
}

/// What a request of a batch says beside its method, address and body: the
/// requests it depends on, its atomicity group and its conditions. `None`
/// where what it depends on is no list.
fn written_beside(
    depends_on: Option<&Value>,
    group: Option<&Value>,
    headers: Option<&Value>,
) -> Option<(Vec<String>, Option<String>, crate::rest::Conditions)> {
    let depends_on = match depends_on {
        None => Vec::new(),
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        Some(_) => return None,
    };
    let header = |name: &str| {
        let headers = headers?.as_object()?;
        headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).and_then(|(_, v)| v.as_str()).map(String::from)
    };
    let conditions = crate::rest::Conditions {
        if_match: header("If-Match"),
        if_none_match: header("If-None-Match"),
        plain: false,
        compact: false,
        unacceptable: false,
        no_json: false,
    };
    Some((depends_on, group.and_then(Value::as_str).map(String::from), conditions))
}

/// A request of a batch as it is written, its body the bytes it stands in.
#[derive(serde::Deserialize)]
struct Written<'a> {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    method: Option<Value>,
    #[serde(default)]
    url: Option<Value>,
    #[serde(borrow, default)]
    body: Option<&'a serde_json::value::RawValue>,
    #[serde(default, rename = "dependsOn", deserialize_with = "present")]
    depends_on: Option<Value>,
    #[serde(default, rename = "atomicityGroup")]
    group: Option<Value>,
    #[serde(default)]
    headers: Option<Value>,
}

#[derive(serde::Deserialize)]
struct WrittenBatch<'a> {
    #[serde(borrow, default)]
    requests: Option<&'a serde_json::value::RawValue>,
}

/// A request of a well-formed batch: [`Written`] with its id, method and
/// address the text they are (borrowed where they need no unescaping).
#[derive(serde::Deserialize)]
struct Plain<'a> {
    #[serde(borrow)]
    id: Cow<'a, str>,
    #[serde(borrow)]
    method: Cow<'a, str>,
    #[serde(borrow)]
    url: Cow<'a, str>,
    #[serde(borrow, default)]
    body: Option<&'a serde_json::value::RawValue>,
    #[serde(default, rename = "dependsOn", deserialize_with = "present")]
    depends_on: Option<Value>,
    #[serde(default, rename = "atomicityGroup")]
    group: Option<Value>,
    #[serde(default)]
    headers: Option<Value>,
}

#[derive(serde::Deserialize)]
struct PlainBatch<'a> {
    #[serde(borrow)]
    requests: Vec<Object<Plain<'a>>>,
}

/// What is read only from a JSON object (serde reads a struct from a list
/// too, which a batch is not written as).
struct Object<T>(T);

impl<'de, T: serde::Deserialize<'de>> serde::Deserialize<'de> for Object<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Of<T>(std::marker::PhantomData<T>);
        impl<'de, T: serde::Deserialize<'de>> serde::de::Visitor<'de> for Of<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Object<T>, A::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }
        d.deserialize_map(Of(std::marker::PhantomData))
    }
}

/// (A `null` is something written: told apart from nothing.)
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    <Value as serde::Deserialize>::deserialize(d).map(Some)
}

/// The requests of a batch, each body the bytes it has in what was
/// received (a tree of the whole payload, held until the batch ended, held
/// a batch of cell updates at fifteen to twenty times its bytes), or what
/// refuses the batch before any request is run. A refused batch that is no
/// JSON is answered with where it goes wrong.
fn requests(body: &[u8], max_requests: usize) -> Result<Vec<Sub<'_>>, Reply> {
    // A well-formed batch is read in one pass; anything else (or a request
    // refused) is read again the way that says what is wrong with it.
    if let Ok(Object(batch)) = serde_json::from_slice::<Object<PlainBatch<'_>>>(body) {
        if batch.requests.len() <= max_requests {
            let subs: Result<Vec<Sub<'_>>, Reply> = batch
                .requests
                .into_iter()
                .map(|Object(r)| {
                    sub(r.id.into_owned(), &r.method, r.url.into_owned(), r.body, [r.depends_on, r.group, r.headers])
                })
                .collect();
            if let Ok(subs) = subs {
                return Ok(subs);
            }
        }
    }
    read_requests(body, max_requests).map_err(|refused| match serde_json::from_slice::<Value>(body) {
        Err(e) => crate::rest::invalid_json(e),
        Ok(_) => refused,
    })
}

/// [`requests`], refusing JSON that is not with any words. Every body is
/// read once here and let go of, so that one its request could not read (a
/// number past what one holds, a nesting too deep) refuses the batch; and
/// a part a request or the batch writes twice refuses it (strict JSON).
fn read_requests(body: &[u8], max_requests: usize) -> Result<Vec<Sub<'_>>, Reply> {
    #[cfg(test)]
    SLOW_READS.with(|n| n.set(n.get() + 1));
    let no_list = || bad("A $batch request needs a 'requests' list.");
    let twice = || bad("A part of a $batch request is written twice.");
    let needs = || bad("Each request of a $batch needs an id, a method and a url.");
    let object = |raw: &[u8]| raw.trim_ascii_start().starts_with(b"{");
    // (Of an object, what is no shape a part of it can have is a part
    // written twice; anything else is no JSON, refused by `requests`.)
    let batch: WrittenBatch<'_> = match serde_json::from_slice(body) {
        Ok(b) if object(body) => b,
        Err(e) if e.is_data() && object(body) => return Err(twice()),
        _ => return Err(no_list()),
    };
    let listed: Vec<&serde_json::value::RawValue> = match batch.requests {
        Some(r) if r.get().starts_with('[') => serde_json::from_str(r.get()).map_err(|_| no_list())?,
        _ => return Err(no_list()),
    };
    if listed.len() > max_requests {
        return Err(bad(format!("$batch request contains more than {max_requests} requests")));
    }
    listed
        .into_iter()
        .map(|raw| {
            let written: Written<'_> = match serde_json::from_str(raw.get()) {
                Ok(w) if object(raw.get().as_bytes()) => w,
                Err(e) if e.is_data() && object(raw.get().as_bytes()) => return Err(twice()),
                _ => return Err(needs()),
            };
            let (Some(Value::String(id)), Some(Value::String(method)), Some(Value::String(url))) =
                (written.id, written.method, written.url)
            else {
                return Err(needs());
            };
            sub(id, &method, url, written.body, [written.depends_on, written.group, written.headers])
        })
        .collect()
}

/// A request of a batch from what it has written: its method checked, its
/// body read once (and let go of: a body its request could not read
/// refuses the batch before anything is run), and what it says beside
/// (`dependsOn`, `atomicityGroup`, `headers`).
fn sub<'a>(
    id: String,
    method: &str,
    url: String,
    body: Option<&'a serde_json::value::RawValue>,
    [depends_on, group, headers]: [Option<Value>; 3],
) -> Result<Sub<'a>, Reply> {
    let method = method.to_ascii_uppercase();
    if !METHODS.contains(&method.as_str()) {
        return Err(bad("The method of a request in a $batch is DELETE, GET, PATCH, POST or PUT."));
    }
    let body: Cow<'_, [u8]> = match body {
        None => Cow::Borrowed(&[][..]),
        Some(raw) if raw.get() == "null" => Cow::Borrowed(&[][..]),
        Some(raw) if raw.get().starts_with('"') => {
            Cow::Owned(serde_json::from_str::<String>(raw.get()).map_err(crate::rest::invalid_json)?.into_bytes())
        }
        Some(raw) => {
            serde_json::from_str::<Value>(raw.get()).map_err(crate::rest::invalid_json)?;
            Cow::Borrowed(raw.get().as_bytes())
        }
    };
    let Some((depends_on, group, conditions)) = written_beside(depends_on.as_ref(), group.as_ref(), headers.as_ref())
    else {
        return Err(bad("'dependsOn' is a list of request ids."));
    };
    Ok(Sub { id, method, url, body, depends_on, group, conditions })
}

#[cfg(test)]
thread_local! {
    /// How many batches were read the way that says what is wrong.
    static SLOW_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn bad(msg: impl Into<String>) -> Reply {
    Reply::error(400, "278", msg)
}

/// What the streamed parts of one `$batch` may still hold, in bytes
/// (security M7: each part is held whole until the batch is answered).
pub(crate) struct Budget(std::sync::atomic::AtomicUsize);

/// Bytes written against a batch's budget.
struct Budgeted<'a> {
    bytes: Vec<u8>,
    budget: &'a Budget,
}

impl std::io::Write for Budgeted<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        use std::sync::atomic::Ordering;
        let mut left = self.budget.0.load(Ordering::Relaxed);
        loop {
            let Some(rest) = left.checked_sub(buf.len()) else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::OutOfMemory,
                    "the batch's responses are too large",
                ));
            };
            match self.budget.0.compare_exchange_weak(left, rest, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(now) => left = now,
            }
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Executes a `$batch` request. `service_roots` are the absolute path
/// prefixes (e.g. `/api/v1/`, `/Plan/api/v1/`) that address this database.
pub fn execute(
    db: &Arc<Database>,
    svc: &crate::rest::Services,
    content_type: Option<&str>,
    body: &[u8],
    service_roots: &[String],
    max_requests: usize,
) -> Reply {
    let is_json = content_type.is_some_and(|c| c.trim_start().to_ascii_lowercase().starts_with("application/json"));
    if !is_json {
        return bad("A $batch request is sent as JSON (application/json).");
    }
    // The requests with their bodies as they stand in what was received;
    // whatever is not plainly well formed is read the way that says what is
    // wrong with it.
    let subs: Vec<Sub<'_>> = match requests(body, max_requests) {
        Ok(subs) => subs,
        Err(refused) => return refused,
    };
    // Requests of one atomicity group must be adjacent (OData 4.01).
    let mut closed = std::collections::HashSet::new();
    for w in subs.windows(2) {
        if let Some(g) = &w[0].group {
            if w[1].group.as_ref() != Some(g) {
                closed.insert(g.clone());
            }
        }
        if let Some(g) = &w[1].group {
            if closed.contains(g) {
                return bad(format!("requests of atomicity group '{g}' must be adjacent"));
            }
        }
    }
    // Dependencies must point backwards.
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for s in &subs {
        for d in &s.depends_on {
            if !seen.contains(d.as_str()) && s.group.as_deref() != Some(d) {
                return bad(format!(
                    "request '{}' depends on '{d}', which is not an earlier request or atomicity group",
                    s.id
                ));
            }
        }
        seen.insert(&s.id);
        if let Some(g) = &s.group {
            seen.insert(g);
        }
    }

    // (Between 1 and MAX_READERS: as read at start, and as set since.)
    let setting = svc.batch_readers.load(std::sync::atomic::Ordering::Relaxed);
    let readers = match svc.batch_parallel {
        Some(false) => 1,
        // Asked for on a server set to serial: the default number.
        Some(true) if setting == 1 => DEFAULT_READERS,
        _ => setting,
    };
    let mut outcomes: HashMap<String, (u16, Option<String>)> = HashMap::new();
    let mut responses: Vec<(Value, Option<Streamed>)> = Vec::with_capacity(subs.len());
    let mut i = 0;
    let budget = Budget(std::sync::atomic::AtomicUsize::new(match svc.config.server.max_batch_response_mb {
        0 => usize::MAX,
        mb => mb << 20,
    }));
    while i < subs.len() {
        match subs[i].group.clone() {
            None => {
                // A stretch of independent reads runs in parallel.
                let end = i + subs[i..].iter().take_while(|s| s.group.is_none() && independent_read(s)).count();
                if end > i + 1 && readers > 1 {
                    let replies = run_reads(db, svc, &subs[i..end], service_roots, &outcomes, readers, &budget);
                    for (sub, reply) in subs[i..end].iter().zip(replies) {
                        record(&mut outcomes, &sub.id, &reply);
                        responses.push(response_json(sub, reply));
                    }
                    i = end;
                    continue;
                }
                let sub = &subs[i];
                let reply = match failed_dependency(sub, &outcomes) {
                    Some(r) => r,
                    None => run(&mut db.clone(), svc, sub, service_roots, &outcomes, &budget),
                };
                record(&mut outcomes, &sub.id, &reply);
                responses.push(response_json(sub, reply));
                i += 1;
            }
            Some(g) => {
                let end = subs[i..].iter().position(|s| s.group.as_ref() != Some(&g)).map_or(subs.len(), |p| i + p);
                let group = &subs[i..end];
                let replies = run_group(db, svc, group, service_roots, &outcomes, &budget);
                let group_status = replies.iter().map(|r| r.status).max().unwrap_or(200);
                for (sub, reply) in group.iter().zip(replies) {
                    record(&mut outcomes, &sub.id, &reply);
                    responses.push(response_json(sub, reply));
                }
                outcomes.insert(g, (if group_status >= 400 { group_status } else { 200 }, None));
                i = end;
            }
        }
    }
    // Written out as the answer is sent, a response at a time (not put into
    // one tree and written out as text beside it); large (streamed) bodies
    // were produced as bytes by the requests that read them and are written
    // into the answer as they are, not parsed into values and written out
    // again.
    Reply::new(
        200,
        Body::Stream(Arc::new(move |w| {
            w.write_all(b"{\"responses\":[")?;
            for (i, (head, streamed)) in responses.iter().enumerate() {
                if i > 0 {
                    w.write_all(b",")?;
                }
                match streamed {
                    None => serde_json::to_writer(&mut *w, head).map_err(std::io::Error::other)?,
                    Some(body) => {
                        // `{...}` becomes `{...,"body":<bytes>}`.
                        let mut head = serde_json::to_vec(head).map_err(std::io::Error::other)?;
                        head.pop();
                        w.write_all(&head)?;
                        w.write_all(b",\"body\":")?;
                        body(w)?;
                        w.write_all(b"}")?;
                    }
                }
            }
            w.write_all(b"]}")
        })),
    )
}

/// A body kept as the bytes it was produced as.
type Streamed = Arc<dyn Fn(&mut dyn std::io::Write) -> std::io::Result<()> + Send + Sync>;

/// Whether a request only reads and stands on its own: no dependencies, no
/// reference to an earlier request, and a `GET` or the execution of a
/// query (which stores a cellset but changes no data).
fn independent_read(sub: &Sub) -> bool {
    if !sub.depends_on.is_empty() {
        return false;
    }
    let path = sub.url.split('?').next().unwrap_or_default();
    if path.starts_with('$') && !path.to_ascii_lowercase().starts_with("$metadata") {
        return false;
    }
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_ascii_lowercase();
    match sub.method.as_str() {
        "GET" => !last.starts_with("_async"),
        "POST" => {
            matches!(last.as_str(), "executemdx" | "executemdxsetexpression")
                || crate::compat::unqualify(&last).is_some_and(|f| matches!(f.as_str(), "execute" | "sublist()"))
        }
        _ => false,
    }
}

/// Worker threads one batch reads with unless set otherwise, and the most
/// that can be set.
pub const DEFAULT_READERS: usize = 8;
pub const MAX_READERS: usize = 64;

/// What a `BatchParallelReads` out of 1..=MAX_READERS is refused with.
pub(crate) fn readers_refused() -> String {
    format!("Server.BatchParallelReads is a number from 1 (one request after another) to {MAX_READERS}")
}

/// Runs independent reads, several at once: on this thread and on others that
/// are kept for them (see `par::requests_together`, which carries the batch's
/// cancellation token and the rest). The replies are in the order of the
/// requests.
fn run_reads(
    db: &Arc<Database>,
    svc: &crate::rest::Services,
    reads: &[Sub],
    roots: &[String],
    outcomes: &HashMap<String, (u16, Option<String>)>,
    readers: usize,
    budget: &Budget,
) -> Vec<Reply> {
    let workers = saltydb_core::numa::cores().min(readers).min(reads.len());
    let read = |sub| run(&mut db.clone(), svc, sub, roots, outcomes, budget);
    let replies = saltydb_core::par::requests_together(workers, reads.iter().collect(), read);
    // (One that panicked ends the batch, as it would alone.)
    replies.into_iter().map(|r| r.unwrap_or_else(|why| std::panic::resume_unwind(why))).collect()
}

fn record(outcomes: &mut HashMap<String, (u16, Option<String>)>, id: &str, reply: &Reply) {
    let location = reply.headers.iter().find(|(k, _)| *k == "Location").map(|(_, v)| v.clone());
    outcomes.insert(id.to_string(), (reply.status, location));
}

fn failed_dependency(sub: &Sub, outcomes: &HashMap<String, (u16, Option<String>)>) -> Option<Reply> {
    sub.depends_on
        .iter()
        .find(|d| outcomes.get(*d).is_some_and(|(s, _)| *s >= 400))
        .map(|d| Reply::error(424, "424", format!("Not run: request '{d}', which this one depends on, failed.")))
}

thread_local! {
    /// The cellsets made by the requests of the change set running on this
    /// thread (`None`: none is running): see `run_group`.
    pub(crate) static MADE: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
    /// Whether this thread runs a batch in a batch (see `one_level_down`).
    /// (The threads that read for a batch are not told: a batch is none of
    /// the reads they are given.)
    pub(crate) static NESTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Notes a cellset made by a request of the change set running here.
pub(crate) fn made_in_change_set(id: &str) {
    MADE.with(|m| {
        if let Some(made) = m.borrow_mut().as_mut() {
            made.push(id.to_string());
        }
    });
}

/// Runs a change set's requests, noting the cellsets they make: those are
/// let go when the change set is undone (its queries answered "not run",
/// `424`; a cellset of a cube the change set made, and then took back,
/// was kept and listed among the user's).
pub(crate) fn noting_cellsets<T>(run: impl FnOnce() -> T) -> (T, Vec<String>) {
    struct Reset(Option<Vec<String>>);
    impl Drop for Reset {
        fn drop(&mut self) {
            let outer = self.0.take();
            MADE.with(|m| *m.borrow_mut() = outer);
        }
    }
    let outer = MADE.with(|m| m.borrow_mut().replace(Vec::new()));
    let reset = Reset(outer);
    let out = run();
    let made = MADE.with(|m| m.borrow_mut().take()).unwrap_or_default();
    drop(reset);
    (out, made)
}

/// Runs an atomicity group in one transaction: all or nothing.
fn run_group(
    db: &Arc<Database>,
    svc: &crate::rest::Services,
    group: &[Sub],
    roots: &[String],
    outcomes: &HashMap<String, (u16, Option<String>)>,
    budget: &Budget,
) -> Vec<Reply> {
    if let Some(dep) = group.iter().find_map(|s| failed_dependency(s, outcomes)) {
        let msg = match &dep.body {
            Body::Json(v) => {
                v["error"]["message"].as_str().unwrap_or("A request this one depends on failed.").to_string()
            }
            _ => "A request this one depends on failed.".into(),
        };
        return group.iter().map(|_| Reply::error(424, "424", msg.clone())).collect();
    }
    let mut txn = db.begin();
    let mut replies: Vec<Reply> = Vec::with_capacity(group.len());
    let mut local = outcomes.clone();
    // (The cells of cubes on other nodes are read there, with what the change
    // set has changed of them: by rules, and by whatever reads cells without
    // a source of its own, as queries do. A right given by such a rule was that
    // of before the change set, and a query of such a cube found it empty.)
    let reads = txn.change_set_reads();
    let mut in_turn = || {
        for sub in group {
            // (What could not be read ends the change set, whatever the
            // request made of it: no right, no picklist, an empty subset.)
            let unreached = saltydb_core::unreached::Unreached::default();
            let installed = reads.is_some().then(|| unreached.installed());
            let mut reply = run(&mut txn, svc, sub, roots, &local, budget);
            drop(installed);
            if let Some(why) = unreached.told().filter(|_| reply.status != 503) {
                let why = why.strip_prefix("Cluster: ").unwrap_or(&why);
                reply = Reply { denied: reply.denied, ..Reply::error(503, "503", why) };
            }
            record(&mut local, &sub.id, &reply);
            let failed = reply.status >= 400;
            replies.push(reply);
            if failed {
                break;
            }
        }
    };
    let (((), made), on_sessions) = crate::rest::ended::sessions_put_off(|| {
        noting_cellsets(|| match &reads {
            Some(reads) => saltydb_core::rules::with_router(reads, in_turn),
            None => in_turn(),
        })
    });
    let undone = || {
        for id in &made {
            svc.cellsets.remove(id);
        }
    };
    let failed_at = replies.iter().position(|r| r.status >= 400);
    match failed_at {
        Some(at) => {
            drop(txn); // rollback
            undone();
            on_sessions.end(false);
            let group_name = group[0].group.clone().unwrap_or_default();
            let failed_id = group[at].id.clone();
            let error = replies.swap_remove(at);
            // (Written once the transaction is over: see `rest::dispatch`,
            // which writes the refusals of requests outside one.)
            if error.denied {
                let by = svc.means.acting();
                crate::auth::audit_refusal(db, &svc.identity.user, by, &group[at].method, &group[at].url);
            }
            group
                .iter()
                .enumerate()
                .map(|(i, _)| {
                    if i == at {
                        Reply { headers: error.headers.clone(), ..Reply::new(error.status, error.body.clone()) }
                    } else {
                        Reply::error(
                            424,
                            "424",
                            format!("Not run: request '{failed_id}' of atomicity group '{group_name}' failed."),
                        )
                    }
                })
                .collect()
        }
        // (For the request's user, as each request of it ran: the logs named
        // nobody, or `Admin`, for what a change set changed.)
        None => match saltydb_core::audit::act_for(&svc.identity.user, svc.means.acting(), || txn.commit()) {
            Ok(_) => {
                on_sessions.end(true);
                replies
            }
            Err(e) => {
                undone();
                on_sessions.end(false);
                let r = Reply::from(e);
                group.iter().map(|_| Reply::new(r.status, r.body.clone())).collect()
            }
        },
    }
}

/// Resolves a sub-request URL to (resource path, query) relative to the
/// service root.
fn resolve_url(
    url: &str,
    roots: &[String],
    outcomes: &HashMap<String, (u16, Option<String>)>,
) -> Result<(String, Option<String>), Reply> {
    let (path, query) = match url.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q.to_string())),
        None => (url.to_string(), None),
    };
    let mut path = path;
    // `$<id>` refers to the Location of an earlier request.
    if let Some(rest) = path.strip_prefix('$') {
        let (id, tail) = rest.split_once('/').map_or((rest, ""), |(a, b)| (a, b));
        if id != "metadata" && id != "batch" {
            let Some((_, Some(loc))) = outcomes.get(id) else {
                return Err(bad(format!("'${id}' does not reference an earlier request with a Location")));
            };
            let loc = loc.trim_start_matches("../");
            path = if tail.is_empty() { loc.to_string() } else { format!("{loc}/{tail}") };
        }
    }
    // Like the reference server, full URLs are not resolved.
    if let Some((scheme, _)) = path.split_once("://") {
        return Err(Reply::error(404, "278", format!("'{scheme}' is not a resource of this service.")));
    }
    if path.starts_with('/') {
        let lower = path.to_ascii_lowercase();
        match roots.iter().find(|r| lower.starts_with(&r.to_ascii_lowercase())) {
            Some(r) => path = path[r.len()..].to_string(),
            None => {
                let first = path.trim_start_matches('/').split(['/', ':']).next().unwrap_or_default().to_string();
                return Err(Reply::error(404, "278", format!("'{first}' is not a resource of this service.")));
            }
        }
    }
    let decoded = percent_decode(&path).map_err(|e| bad(e.to_string()))?;
    Ok((decoded, query))
}

/// Most requests a batch in a batch may hold.
const MAX_NESTED_REQUESTS: usize = 1000;

fn run(
    backend: &mut dyn crate::rest::Backend,
    svc: &crate::rest::Services,
    sub: &Sub,
    roots: &[String],
    outcomes: &HashMap<String, (u16, Option<String>)>,
    budget: &Budget,
) -> Reply {
    let (path, query) = match resolve_url(&sub.url, roots, outcomes) {
        Ok(v) => v,
        Err(r) => return r,
    };
    // A batch in a batch is run, as on the reference server (one level down
    // at most: deeper is refused).
    if path.trim_matches('/').eq_ignore_ascii_case("$batch") {
        // (Posted, as one of its own is. A `GET` of it was taken for a read
        // that may run on another thread, which is not told that it is in a
        // batch in a batch: whether a third level was run went by the thread
        // that came to it.)
        if sub.method != "POST" {
            return Reply::error(405, "278", format!("{} not allowed on $batch.", sub.method));
        }
        let Some(db) = backend.database().cloned() else { return bad("$batch requests cannot be nested here") };
        let Some(reply) =
            one_level_down(|| execute(&db, svc, Some("application/json"), &sub.body, roots, MAX_NESTED_REQUESTS))
        else {
            return bad("$batch requests are nested one level at most");
        };
        // (Its requests are run; its own answer is its status alone, as there.)
        let mut answer = Reply::no_content();
        answer.status = reply.status;
        return answer;
    }
    let mut reply = dispatch(
        backend,
        svc,
        &Request {
            method: &sub.method,
            path: &path,
            query: query.as_deref(),
            body: &sub.body,
            upload: None,
            conditions: sub.conditions.clone(),
        },
    );
    // A streamed body is produced here, by the thread that read it (reads
    // run in parallel), and kept as bytes.
    if let Body::Stream(produce) = &reply.body {
        let mut bytes = Budgeted { bytes: Vec::new(), budget };
        let produced = produce(&mut bytes);
        let bytes = bytes.bytes;
        if produced.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::OutOfMemory) {
            return Reply::error(
                500,
                "88",
                "the responses of this $batch would hold more than Server.MaxBatchResponseMb: ask for less in each, or send fewer at once",
            );
        }
        reply.body = match produced {
            Ok(()) => {
                let bytes = Arc::new(bytes);
                Body::Stream(Arc::new(move |w| w.write_all(&bytes)))
            }
            // A body that could not be produced (the request was
            // cancelled, a node is gone, memory ran out) is that failure,
            // not an answer of nothing with the status of a success.
            Err(e) => {
                return Reply::error(
                    500,
                    "278",
                    format!(
                        "The response could not be produced: {}",
                        saltydb_core::error::sentence_end(&e.to_string())
                    ),
                )
            }
        };
    }
    reply
}

/// Runs `f` as the batch in a batch on this thread: `None`, without running
/// it, within one already.
pub(crate) fn one_level_down<R>(f: impl FnOnce() -> R) -> Option<R> {
    let nested = saltydb_core::Scoped::set(&NESTED, true);
    (!nested.before()).then(f)
}

/// `{"id", "status", "headers"?, "body"?}` as the reference server returns it;
/// a streamed body is returned beside it, to be written as it is.
fn response_json(sub: &Sub, reply: Reply) -> (Value, Option<Streamed>) {
    let mut m = Map::new();
    m.insert("id".into(), sub.id.clone().into());
    if let Some(g) = &sub.group {
        m.insert("atomicityGroup".into(), g.clone().into());
    }
    m.insert("status".into(), reply.status.into());
    let mut headers = Map::new();
    // The reference server states the content type for errors and non-JSON results only.
    match (&reply.body, reply.content_type()) {
        // (A batch in a batch answers with its status alone.)
        (Body::Empty, _) if sub.url.trim_matches('/').eq_ignore_ascii_case("$batch") => {}
        (Body::Empty, _) => {
            headers.insert("content-type".into(), "text/plain".into());
        }
        (Body::Json(_), Some(ct)) if reply.status >= 400 => {
            headers.insert("content-type".into(), ct.into());
        }
        (Body::Text(_) | Body::Xml(_), Some(ct)) => {
            headers.insert("content-type".into(), ct.into());
        }
        _ => {}
    }
    for (k, v) in reply.headers {
        headers.insert(k.to_ascii_lowercase(), v.into());
    }
    if !headers.is_empty() {
        m.insert("headers".into(), Value::Object(headers));
    }
    // (The body is moved out of the reply, not copied.)
    let mut streamed = None;
    match reply.body {
        Body::Json(v) => {
            m.insert("body".into(), v);
        }
        Body::Text(t) | Body::Xml(t) => {
            m.insert("body".into(), t.into());
        }
        Body::Bytes(b) => {
            let text = String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
            m.insert("body".into(), text.into());
        }
        Body::Stream(produce) => streamed = Some(produce),
        Body::Empty => {}
    }
    (Value::Object(m), streamed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn the_parts_of_a_batch_share_one_budget() {
        let budget = Budget(std::sync::atomic::AtomicUsize::new(10));
        let mut a = Budgeted { bytes: Vec::new(), budget: &budget };
        let mut b = Budgeted { bytes: Vec::new(), budget: &budget };
        a.write_all(b"123456").unwrap();
        b.write_all(b"1234").unwrap();
        let e = b.write_all(b"5").unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::OutOfMemory);
        assert_eq!((a.bytes.len(), b.bytes.len()), (6, 4));
    }

    /// A batch in a batch that panics does not leave its thread taking every
    /// later batch in a batch for a third level.
    #[test]
    fn a_panicking_nested_batch_does_not_stay_nested() {
        let panicked = std::panic::catch_unwind(|| one_level_down(|| panic!("in the nested batch")));
        assert!(panicked.is_err());
        assert_eq!(one_level_down(|| one_level_down(|| 2)), Some(None));
        assert_eq!(one_level_down(|| 1), Some(1));
    }
}

#[cfg(test)]
mod intake_tests {
    use super::*;

    /// A well-formed batch is read with each body the bytes it has in what
    /// was received (a string's its text).
    #[test]
    fn bodies_of_a_batch_are_the_bytes_received() {
        let text = concat!(
            r#"{"requests": [
            {"id": "1", "method": "post", "url": "Cubes('c')/"#,
            crate::schema_alias!(),
            r#".Update", "body": { "Cells" : [ {"Tuple@odata.bind": ["a"]} ], "Value": 1.50 },
             "headers": {"if-match": "*", "IF-NONE-MATCH": "x"}, "atomicityGroup": "g", "extra": [1, 2]},
            {"id": "2", "method": "GET", "url": "Cubes", "dependsOn": ["g", 7, "1"], "atomicityGroup": 5, "headers": [1]},
            {"id": "3", "method": "Put", "url": "Contents('a')", "body": "line \"one\"\né"},
            {"id": "4", "method": "DELETE", "url": "Cubes('c')", "body": null},
            {"id": "5", "method": "PATCH", "url": "Cubes('c')", "body": [1, 2e3, "x"]}
        ], "other": true}"#
        );
        let got = requests(text.as_bytes(), 10).ok().expect("well formed");
        // (In one pass: the payload read three times over, the batch of a
        // well-formed ten thousand cell updates took half as long again.)
        assert_eq!(SLOW_READS.with(std::cell::Cell::get), 0, "a well-formed batch is read in one pass");
        let ids: Vec<_> = got.iter().map(|s| (s.id.as_str(), s.method.as_str(), s.group.as_deref())).collect();
        assert_eq!(
            ids,
            [
                ("1", "POST", Some("g")),
                ("2", "GET", None),
                ("3", "PUT", None),
                ("4", "DELETE", None),
                ("5", "PATCH", None)
            ]
        );
        assert_eq!(got[1].url, "Cubes");
        assert_eq!(got[0].conditions.if_match.as_deref(), Some("*"));
        assert_eq!(got[0].conditions.if_none_match.as_deref(), Some("x"));
        assert!(got[1].conditions.if_match.is_none());
        assert_eq!(got[1].depends_on, ["g", "1"]);
        assert_eq!(got[2].body.as_ref(), "line \"one\"\n\u{e9}".as_bytes());
        assert!(got[3].body.is_empty() && got[1].body.is_empty());
        // As written, where written: not a copy.
        assert_eq!(got[0].body.as_ref(), br#"{ "Cells" : [ {"Tuple@odata.bind": ["a"]} ], "Value": 1.50 }"#);
        assert_eq!(got[4].body.as_ref(), br#"[1, 2e3, "x"]"#);
        let within = |b: &[u8]| text.as_bytes().as_ptr_range().contains(&b.as_ptr());
        assert!(within(&got[0].body) && within(&got[4].body));
        assert!(matches!(got[0].body, Cow::Borrowed(_)));
        // The one pass a well-formed batch is read in reads it as the
        // reading that says what is wrong does.
        let slow = read_requests(text.as_bytes(), 10).ok().expect("well formed");
        let parts = |subs: &[Sub<'_>]| -> Vec<String> {
            subs.iter()
                .map(|s| format!("{} {} {} {:?} {:?} {:?}", s.id, s.method, s.url, s.body, s.depends_on, s.group))
                .collect()
        };
        assert_eq!(parts(&got), parts(&slow));
    }

    /// What is wrong with a refused batch is said before a request is run:
    /// where JSON that is not goes wrong (also in a body a request could
    /// not read), else the first part missing or wrong.
    #[test]
    fn a_refused_batch_says_what_is_wrong_with_it() {
        let deep = format!(
            r#"{{"requests": [{{"id": "1", "method": "POST", "url": "u", "body": {}1{}}}]}}"#,
            "[".repeat(200),
            "]".repeat(200)
        );
        let list = "A $batch request needs a 'requests' list.";
        let needs = "Each request of a $batch needs an id, a method and a url.";
        let depends = "'dependsOn' is a list of request ids.";
        let twice = "A part of a $batch request is written twice.";
        let refused = [
            ("not json", "Invalid JSON: expected ident at line 1 column 2"),
            (
                r#"{"requests": [{"id": "1", "method": "GET", "url": "u"}"#,
                "Invalid JSON: EOF while parsing a list at line 1 column 54",
            ),
            (r#"[1]"#, list),
            (r#"{"other": 1}"#, list),
            (r#"{"requests": {"id": "1"}}"#, list),
            (r#"{"requests": [{"method": "GET", "url": "u"}]}"#, needs),
            (r#"{"requests": [{"id": 1, "method": "GET", "url": "u"}]}"#, needs),
            (r#"{"requests": [1]}"#, needs),
            // (A request or a batch written as a list, as serde would read
            // a struct, is none.)
            (r#"{"requests": [["1", "GET", "u"]]}"#, needs),
            (r#"[[["1", "GET", "u"]]]"#, list),
            (
                r#"{"requests": [{"id": "1", "method": "TRACE", "url": "u"}]}"#,
                "The method of a request in a $batch is DELETE, GET, PATCH, POST or PUT.",
            ),
            (r#"{"requests": [{"id": "1", "method": "GET", "url": "u", "dependsOn": null}]}"#, depends),
            (r#"{"requests": [{"id": "1", "method": "GET", "url": "u", "dependsOn": "1"}]}"#, depends),
            (
                r#"{"requests": [{"id": "1", "method": "GET", "url": "u"}, {"id": "2", "method": "GET", "url": "u"}, {"id": "3", "method": "GET", "url": "u"}]}"#,
                "$batch request contains more than 2 requests",
            ),
            (
                r#"{"requests": [{"id": "1", "method": "POST", "url": "u", "body": {"Value": 1e999}}]}"#,
                "Invalid JSON: number out of range at line 1 column 79",
            ),
            (
                r#"{"requests": [{"id": "1"}, {"id": "2", "method": "GET", "url": "u", "body": 1e999}]}"#,
                "Invalid JSON: number out of range at line 1 column 81",
            ),
            (deep.as_str(), "Invalid JSON: recursion limit exceeded at line 1 column 189"),
            // Strict JSON: a part written twice, of a request or the batch.
            (r#"{"requests": [{"id": "1", "method": "GET", "url": "a", "url": "b"}]}"#, twice),
            (r#"{"requests": [], "requests": [{"id": "2", "method": "GET", "url": "c"}]}"#, twice),
        ];
        for (text, said) in refused {
            let reply = requests(text.as_bytes(), 2).err().unwrap_or_else(|| panic!("{text}"));
            let Body::Json(v) = &reply.body else { panic!("{text}") };
            assert_eq!((reply.status, v["error"]["message"].as_str()), (400, Some(said)), "{text}");
        }
    }

    /// How long ten thousand cell updates take to read as a batch, in the
    /// one pass and in the reading that says what is wrong
    /// (`--ignored --nocapture`, a release build).
    #[test]
    #[ignore]
    fn batch_intake_times() {
        let one = r#"{"id": "~", "method": "POST", "url": "Cubes('Sales')/Update", "body": {"Cells": [{"Tuple@odata.bind": ["Dimensions('Region')/Hierarchies('Region')/Elements('North')", "Dimensions('Month')/Hierarchies('Month')/Elements('Jan')"]}], "Value": 12.5}}"#;
        let text = format!(
            r#"{{"requests": [{}]}}"#,
            (0..10_000).map(|i| one.replace('~', &i.to_string())).collect::<Vec<_>>().join(",")
        );
        let best = |f: &dyn Fn() -> usize| {
            (0..9)
                .map(|_| {
                    let t = std::time::Instant::now();
                    assert_eq!(f(), 10_000);
                    t.elapsed()
                })
                .min()
                .unwrap()
        };
        for _ in 0..3 {
            let one_pass = best(&|| requests(text.as_bytes(), 100_000).ok().unwrap().len());
            let told = best(&|| read_requests(text.as_bytes(), 100_000).ok().unwrap().len());
            println!("{} MB: one pass {one_pass:?}, the reading that says what is wrong {told:?}", text.len() >> 20);
        }
    }
}
