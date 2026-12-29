//! A server started inside a test (the `test-support` feature: the tests
//! of this crate and of the port tool, which each wrote this out).

use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;

use crate::config::Config;
use crate::config::DatabaseConfig;
use saltydb_core::config::SyncMode;

use crate::{router, Registry};

/// A server answering on a port of this machine, for as long as the test
/// process lives.
pub struct Served {
    pub port: u16,
    pub registry: Arc<Registry>,
}

impl Served {
    /// `http://127.0.0.1:<port>`.
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The service root of a server of one database:
    /// `http://127.0.0.1:<port>/api/v1`.
    pub fn api(&self) -> String {
        format!("{}/api/v1", self.origin())
    }
}

/// Opens the databases of a configuration and serves them on a port the
/// system picks (bound here and handed to the server: no other program can
/// take it in between).
pub fn serve(config: &Config) -> Served {
    serve_on(config, RequestThreads::Any)
}

/// The threads a test's server runs its requests on.
#[derive(Clone, Copy, Debug)]
pub enum RequestThreads {
    /// As many as it takes.
    Any,
    /// So many, kept for as long as the test may last: requests share them.
    Kept(usize),
    /// Each request on a new one.
    New,
}

/// `serve`, its requests on these threads.
pub fn serve_on(config: &Config, threads: RequestThreads) -> Served {
    let registry = Arc::new(Registry::open(config).expect("the test's databases open"));
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port of this machine");
    let port = listener.local_addr().expect("the listener's address").port();
    listener.set_nonblocking(true).expect("a listener that does not block");
    let app = router(registry.clone());
    let mut runtime = tokio::runtime::Builder::new_multi_thread();
    match threads {
        RequestThreads::Any => {}
        RequestThreads::Kept(n) => {
            runtime.max_blocking_threads(n).thread_keep_alive(std::time::Duration::from_secs(600));
        }
        RequestThreads::New => {
            runtime.thread_keep_alive(std::time::Duration::ZERO);
        }
    }
    std::thread::spawn(move || {
        runtime.enable_all().build().expect("a runtime").block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).expect("the listener, for the runtime");
            // (The server's own accept loop, as the program serves.)
            crate::serve::serve(
                listener,
                app,
                std::time::Duration::from_secs(30),
                std::future::pending(),
                crate::serve::Grace::unbounded(),
            )
            .await;
        });
    });
    Served { port, registry }
}

/// Requests whose path holds this end in a panic, amid their work.
static PANIC_AT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Has every request whose path holds `text` end in a panic from here on.
pub fn panic_at(text: &str) {
    *PANIC_AT.lock().unwrap_or_else(|e| e.into_inner()) = Some(text.to_string());
}

/// The threads requests ran on whose path holds the text, once noted.
static RAN_ON: std::sync::Mutex<Option<(String, Vec<std::thread::ThreadId>)>> = std::sync::Mutex::new(None);

/// Notes the threads of the requests whose path holds `text` from here on.
pub fn note_threads(text: &str) {
    *RAN_ON.lock().unwrap_or_else(|e| e.into_inner()) = Some((text.to_string(), Vec::new()));
}

/// The thread of each request noted, in the order they began.
pub fn threads_noted() -> Vec<std::thread::ThreadId> {
    RAN_ON.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|r| r.1.clone()).unwrap_or_default()
}

/// Told by each request once all it has on its thread is there.
pub(crate) fn on_request(path: &str) {
    if let Some((text, ran_on)) = RAN_ON.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        if path.contains(text.as_str()) {
            ran_on.push(std::thread::current().id());
        }
    }
    let asked = PANIC_AT.lock().unwrap_or_else(|e| e.into_inner()).as_deref().is_some_and(|text| path.contains(text));
    if asked {
        panic!("a test asks for a panic at {path}");
    }
}

/// What the bodies of every user's requests hold of their shares together
/// (`Server.UserRequestBodiesMemoryMb`), in bytes: 0 once no request with
/// a counted body is left (a share not given back would keep its user
/// from sending a large body for good).
pub fn request_bodies_held(registry: &Registry) -> usize {
    registry.request_bodies_held()
}

/// Whether cellset `id` of database `db` has the cells its owner may not
/// write still to work out (`None`: no such cellset): a request that
/// showed values alone leaves them to a reader of what says it.
pub fn cellset_writes_pending(registry: &Registry, db: &str, id: &str) -> Option<bool> {
    registry.cellset_writes_pending(db, id)
}

/// Whether cellset `id` of database `db` has the cells changed in the
/// sandbox it was read through still to mark (`None`: no such cellset):
/// a request that showed values alone leaves them to a reader of
/// `Updateable`.
pub fn cellset_sandbox_pending(registry: &Registry, db: &str, id: &str) -> Option<bool> {
    registry.cellset_sandbox_pending(db, id)
}

/// Per axis of cellset `id` of database `db`, whether its `DisplayInfo`
/// and `DisplayInfoAbove` were worked out (`None`: no such cellset): each
/// is left to a request that shows it.
pub fn cellset_display_flags(registry: &Registry, db: &str, id: &str) -> Option<Vec<(bool, bool)>> {
    registry.cellset_display_flags(db, id)
}

/// Serves one database kept in `dir`, its log not synced (a test's data
/// need not outlive it), as `tune` changes its configuration.
pub fn serve_database(name: &str, dir: &Path, tune: impl FnOnce(&mut DatabaseConfig)) -> Served {
    let mut db = DatabaseConfig::in_dir(name, dir.to_path_buf());
    db.storage.sync_mode = SyncMode::Never;
    tune(&mut db);
    serve(&Config { databases: vec![db], ..Config::default() })
}

/// What `bind` gives, asked again for up to half a minute while somebody has
/// the port: the node that was stopped just before, whose sockets go a moment
/// after it on a busy machine, or another program, a connection of which was
/// given a port that a test's node is to come back to.
pub fn once_free<T, E: std::fmt::Display>(mut bind: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    // (On Windows, elsewhere, and as a node's start says it.)
    let taken = |e: &str| ["os error 10048", "os error 98", "cannot bind"].iter().any(|t| e.contains(t));
    loop {
        match bind() {
            Err(e) if taken(&e.to_string()) && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            done => return done,
        }
    }
}

/// Listens on a port of this machine, once nobody else does (see
/// [`once_free`]).
pub fn listen(port: u16) -> TcpListener {
    once_free(|| TcpListener::bind(("127.0.0.1", port))).unwrap_or_else(|e| panic!("cannot bind port {port}: {e}"))
}

/// A port nothing listens on at the moment, for what must be told a port
/// before it binds one (the nodes of a cluster name each other's). Another
/// program can take it before the test does: bind a listener and pass it
/// on (see [`serve`]) wherever that is possible.
///
/// No port is given twice in a process, and none from the range the system
/// gives to outgoing connections and to listeners that ask for any port.
/// (It was a port the system chose, let go of at once: two tests running
/// side by side were given the same one, or a connection of another test
/// took it as its own end, and the nodes of two test clusters, named alike,
/// then spoke to each other.)
///
/// Nor is a port given to two test processes alive at once: the ports come
/// in blocks, and a process takes a block by locking a file of the system's
/// temporary folder that stays locked until it exits (two copies of one
/// test program, run side by side from two working copies, were each given
/// a port the other's node had been told and had not yet bound, and their
/// clusters joined).
pub fn free_port() -> u16 {
    use std::sync::Mutex;
    const FIRST: u32 = 10_000;
    const BLOCK: u32 = 100;
    const BLOCKS: u32 = 200;
    struct Ports {
        /// The lock files of the blocks taken, held for the process's life.
        held: Vec<std::fs::File>,
        /// The next port of the block taken last, and the end of it.
        next: u32,
        end: u32,
        /// The next block to try, and how many were tried.
        block: u32,
        tried: u32,
    }
    static PORTS: Mutex<Option<Ports>> = Mutex::new(None);
    let mut guard = PORTS.lock().unwrap_or_else(|e| e.into_inner());
    // (Each process starts at a place of its own: fewer blocks are found
    // taken on the way. `SALTYDB_TEST_PORT_BLOCK` names the place, for the
    // test of this.)
    let ports = guard.get_or_insert_with(|| Ports {
        held: Vec::new(),
        next: 0,
        end: 0,
        block: std::env::var("SALTYDB_TEST_PORT_BLOCK")
            .ok()
            .and_then(|b| b.parse().ok())
            .unwrap_or_else(|| std::process::id().wrapping_mul(2_654_435_761) % BLOCKS),
        tried: 0,
    });
    let dir = std::env::temp_dir().join("saltydb-test-ports");
    loop {
        while ports.next < ports.end {
            let port = ports.next as u16;
            ports.next += 1;
            if TcpListener::bind(("127.0.0.1", port)).is_ok() {
                return port;
            }
        }
        assert!(ports.tried < BLOCKS, "no block of ports is free of other test processes");
        let block = ports.block % BLOCKS;
        ports.block += 1;
        ports.tried += 1;
        let _ = std::fs::create_dir_all(&dir);
        let Ok(file) = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(format!("{block}.lock")))
        else {
            continue;
        };
        if file.try_lock().is_ok() {
            ports.held.push(file);
            ports.next = FIRST + block * BLOCK;
            ports.end = ports.next + BLOCK;
        }
    }
}

/// Told of each node of a test's cluster once it was started: returns, with
/// the last of the nodes a new cluster's list names, once the cluster is
/// founded, each of its nodes knows who leads the catalog, and each shard is
/// led by the first of its nodes. (Every node
/// must run for that, so no start before the last one waits.) Nothing is
/// waited for where a node of the list does not run, where the one that
/// founds the cluster lost its data folder, or where the cluster was
/// written to before.
pub fn node_started(registry: &Arc<Registry>) {
    use std::sync::{Mutex, Weak};
    static NODES: Mutex<Vec<Weak<Registry>>> = Mutex::new(Vec::new());
    let Some(cluster) = registry.cluster() else { return };
    let founder = |r: &Registry| r.cluster().and_then(|c| c.config().node(&c.config().catalog_node).cloned());
    let started: Vec<Arc<Registry>> = {
        let mut nodes = NODES.lock().unwrap_or_else(|e| e.into_inner());
        nodes.retain(|n| n.strong_count() > 0);
        nodes.push(Arc::downgrade(registry));
        nodes.iter().filter_map(Weak::upgrade).collect()
    };
    // (Told apart by the address of the node that founds it: the clusters of
    // one test program share their names and their secret.)
    let address = founder(registry).map(|n| n.address);
    let of_this =
        |r: &Arc<Registry>| founder(r).map(|n| n.address) == address && r.cluster().is_some_and(|c| !c.stopped());
    let nodes: Vec<Arc<Registry>> = started.into_iter().filter(of_this).collect();
    let running = |id: &str| nodes.iter().filter_map(|r| r.cluster()).find(|c| c.config().node_id == id);
    if cluster.config().nodes.iter().any(|n| running(&n.id).is_none()) {
        return;
    }
    let Some(founder) = running(&cluster.config().catalog_node) else { return };
    let others_have = nodes.iter().any(|r| r.cluster().is_some_and(|c| c.has_places()));
    if others_have && !founder.has_places() {
        return;
    }
    // (Nor for one that ran before: its links may be cut by now.)
    if founder.has_places() && !nodes.iter().all(|r| r.cluster().is_some_and(|c| c.is_new(r))) {
        return;
    }
    // (Not for long: one that was never written to and is started again has
    // whichever leaders it elects.)
    let first = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let ready = || {
        let numbered = nodes.iter().filter(|r| r.cluster().is_some_and(|c| c.held().number != 0));
        founder.has_places()
            && numbered
                .into_iter()
                .all(|r| r.cluster().is_some_and(|c| c.is_ready(r, std::time::Instant::now() < first)))
    };
    while !ready() {
        let of = |r: &Arc<Registry>| {
            let c = r.cluster()?;
            let groups: String = r.databases().map(|db| c.consensus_report(db.name())).collect();
            let why = r.databases().find_map(|db| c.closed(db)).unwrap_or_else(|| "it serves its databases".into());
            Some(format!("node {} is {:?}: {why}\n{groups}", c.config().node_id, c.held()))
        };
        let said = || nodes.iter().filter_map(of).collect::<Vec<_>>().join("\n");
        assert!(std::time::Instant::now() < deadline, "the test's cluster is not founded: {}", said());
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Takes a node that was started again on an emptied folder out of the
/// cluster and adds it again, through a node that runs.
pub fn add_again(through: &Registry, node: &str) {
    let cluster = through.cluster().expect("a cluster's node");
    let m = cluster.membership();
    let was = m.id_of(node).and_then(|id| m.node(id)).unwrap_or_else(|| panic!("no node {node} in {m:?}"));
    cluster.remove_node(node).unwrap_or_else(|e| panic!("node {node} is not removed: {e}"));
    cluster.add_node(node, &was.address).unwrap_or_else(|e| panic!("node {node} is not added again: {e}"));
}

/// The secret of the test clusters of this process: its own, so that the
/// nodes of two test processes never admit each other, whatever ports they
/// were told.
pub fn cluster_secret() -> &'static str {
    use std::sync::OnceLock;
    static SECRET: OnceLock<String> = OnceLock::new();
    SECRET.get_or_init(|| {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        // (A stack address differs from run to run too.)
        let here = &nanos as *const u128 as usize;
        format!("test-cluster-{:x}-{nanos:x}-{here:x}", std::process::id())
    })
}

/// HTTP for the tests: no proxy is taken from the environment; any method
/// name is sent; an answer of 400 or more is an error
/// (`ureq::Error::StatusCode`) except through `send` and `request`, where
/// every status is an answer; a body is read whole however large; what a
/// URI may not hold is percent-encoded (`encoded`).
pub mod http {
    use std::borrow::Cow;
    use std::sync::OnceLock;

    use ureq::typestate::{WithBody, WithoutBody};
    use ureq::RequestBuilder;

    pub type Response = ureq::http::Response<ureq::Body>;

    /// The settings of the tests' agents, to add to.
    pub fn config() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
        ureq::Agent::config_builder().proxy(None).allow_non_standard_methods(true)
    }

    /// `url` with what a URI may not hold percent-encoded (spaces, quotes,
    /// braces, bytes past ASCII), as a browser sends it; what is encoded
    /// already is left as it is.
    pub fn encoded(url: &str) -> Cow<'_, str> {
        let keep = |b: u8| b.is_ascii_alphanumeric() || b"-._~:/?#[]@!$&'()*+,;=%".contains(&b);
        if url.bytes().all(keep) {
            return Cow::Borrowed(url);
        }
        let mut out = String::with_capacity(url.len() + 16);
        for b in url.bytes() {
            if keep(b) {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        Cow::Owned(out)
    }

    /// The longest URI the HTTP client takes (the `http` crate's bound).
    pub const LONGEST_URI: usize = u16::MAX as usize - 1;

    /// A request written straight to the socket (plain HTTP only), for what
    /// the HTTP client cannot send, such as a URI past `LONGEST_URI`: the
    /// status and the body (`Connection: close`, so read to the end).
    pub fn raw(
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> std::io::Result<(u16, String)> {
        use std::io::{Read, Write};
        let bad = || std::io::Error::other(format!("not a plain HTTP address: {}", &url[..url.len().min(80)]));
        let rest = url.strip_prefix("http://").ok_or_else(bad)?;
        let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let mut sock = std::net::TcpStream::connect(host)?;
        sock.set_read_timeout(Some(std::time::Duration::from_secs(60)))?;
        let mut head = format!("{method} {} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n", encoded(path));
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        let body = body.unwrap_or_default();
        head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
        sock.write_all(head.as_bytes())?;
        sock.write_all(body)?;
        let mut answer = Vec::new();
        // (A server that closes the connection on a request it refuses may
        // reset it: what was read is the answer.)
        if let Err(e) = sock.read_to_end(&mut answer) {
            if answer.is_empty() {
                return Err(e);
            }
        }
        let text = String::from_utf8_lossy(&answer);
        let (head, body) = text.split_once("\r\n\r\n").ok_or_else(|| std::io::Error::other("no answer"))?;
        let status =
            head.split(' ').nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| std::io::Error::other("no status"))?;
        let chunked = head.lines().any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding: chunked"));
        Ok((status, if chunked { unchunked(body) } else { body.to_string() }))
    }

    /// A chunked body put back together.
    fn unchunked(mut body: &str) -> String {
        let mut out = String::new();
        while let Some((size, rest)) = body.split_once("\r\n") {
            let n = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
            if n == 0 || rest.len() < n {
                break;
            }
            out.push_str(&rest[..n]);
            body = rest[n..].trim_start_matches("\r\n");
        }
        out
    }

    /// A new agent with the tests' settings.
    pub fn agent() -> ureq::Agent {
        config().build().new_agent()
    }

    /// An agent that trusts `cert` alone (the tests' HTTPS servers).
    pub fn trusting(cert: &[u8]) -> ureq::Agent {
        config().tls_config(tls_trusting(cert)).build().new_agent()
    }

    /// The TLS settings that trust `cert` alone.
    pub fn tls_trusting(cert: &[u8]) -> ureq::tls::TlsConfig {
        let root = ureq::tls::Certificate::from_der(cert).to_owned();
        ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::Rustls)
            .root_certs(ureq::tls::RootCerts::from([root]))
            .unversioned_rustls_crypto_provider(std::sync::Arc::new(crate::tls::crypto_provider()))
            .build()
    }

    fn shared() -> &'static ureq::Agent {
        static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
        AGENT.get_or_init(agent)
    }

    pub fn get(url: &str) -> RequestBuilder<WithoutBody> {
        shared().get(encoded(url).as_ref())
    }
    pub fn delete(url: &str) -> RequestBuilder<WithoutBody> {
        shared().delete(encoded(url).as_ref())
    }
    pub fn post(url: &str) -> RequestBuilder<WithBody> {
        shared().post(encoded(url).as_ref())
    }
    pub fn put(url: &str) -> RequestBuilder<WithBody> {
        shared().put(encoded(url).as_ref())
    }
    pub fn patch(url: &str) -> RequestBuilder<WithBody> {
        shared().patch(encoded(url).as_ref())
    }

    /// A request by the name of its method on the shared agent.
    pub fn send(
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<Response, ureq::Error> {
        request(shared(), method, url, headers, body)
    }

    /// A request by the name of its method, with `headers` and `body`;
    /// every status is an answer.
    pub fn request(
        agent: &ureq::Agent,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<Response, ureq::Error> {
        let url = encoded(url);
        let url = url.as_ref();
        let mut req = ureq::http::Request::builder().method(method).uri(url);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        match (method, body) {
            // (A body on these is sent only when asked for by name.)
            ("GET" | "DELETE" | "HEAD" | "OPTIONS", Some(b)) => {
                let mut with = match method {
                    "GET" => agent.get(url),
                    "DELETE" => agent.delete(url),
                    "HEAD" => agent.head(url),
                    _ => agent.options(url),
                }
                .force_send_body();
                for (k, v) in headers {
                    with = with.header(*k, *v);
                }
                with.config().http_status_as_error(false).build().send(b)
            }
            (_, Some(b)) => {
                let req = req.body(b).map_err(ureq::Error::Http)?;
                agent.run(agent.configure_request(req).http_status_as_error(false).build())
            }
            (_, None) => {
                let req = req.body(()).map_err(ureq::Error::Http)?;
                agent.run(agent.configure_request(req).http_status_as_error(false).build())
            }
        }
    }

    /// What the tests read of an answer.
    pub trait Answered {
        /// The body as text, whole.
        fn into_string(self) -> std::io::Result<String>;
        /// The body, whole.
        fn into_bytes(self) -> std::io::Result<Vec<u8>>;
        /// The body as it comes.
        fn into_reader(self) -> ureq::BodyReader<'static>;
        /// A header's value, when it is text.
        fn header(&self, name: &str) -> Option<&str>;
        /// The content type without its parameters.
        fn content_type(&self) -> &str;
        /// The names of the headers.
        fn headers_names(&self) -> Vec<String>;
        /// The status as a number.
        fn code(&self) -> u16;
    }

    impl Answered for Response {
        fn into_string(self) -> std::io::Result<String> {
            self.into_body().with_config().limit(u64::MAX).read_to_string().map_err(std::io::Error::other)
        }
        fn into_bytes(self) -> std::io::Result<Vec<u8>> {
            self.into_body().with_config().limit(u64::MAX).read_to_vec().map_err(std::io::Error::other)
        }
        fn into_reader(self) -> ureq::BodyReader<'static> {
            self.into_body().into_reader()
        }
        fn header(&self, name: &str) -> Option<&str> {
            self.headers().get(name).and_then(|v| v.to_str().ok())
        }
        fn content_type(&self) -> &str {
            self.header("content-type").map_or("", |t| t.split(';').next().unwrap_or_default().trim())
        }
        fn headers_names(&self) -> Vec<String> {
            self.headers().keys().map(|k| k.as_str().to_string()).collect()
        }
        fn code(&self) -> u16 {
            self.status().as_u16()
        }
    }
}

/// Runs `job` on a thread of this process that is used again (the relays
/// between a test's nodes: see `crate::thread_pool`).
pub fn on_a_thread(job: impl FnOnce() + Send + 'static) {
    static THREADS: std::sync::OnceLock<Arc<crate::thread_pool::Threads>> = std::sync::OnceLock::new();
    let threads =
        THREADS.get_or_init(|| crate::thread_pool::Threads::new("test-relay", std::time::Duration::from_secs(30)));
    threads.run(job).expect("a thread of a relay");
}

/// Tells the threads of a scope to stop as it ends, by a panic too. (A wait
/// that ran out beside writers that go on until told left them running, for
/// minutes, and with them the test: its message was never seen.)
pub struct Stops<'a>(pub &'a std::sync::atomic::AtomicBool);

impl Drop for Stops<'_> {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The longest a cluster that has a majority may stand still: no change of
/// any writer made, whatever leader stopped or was cut off. An election is
/// called 0.75 to 1 s after the last word of a leader, up to 4 s later where
/// elections failed before, and the first change through a new leader waits
/// for a node that is gone (1 s) or silent (3 s): 8 s (see
/// `docs/design/sharding.md`, "Consensus and failover"); the rest is room for
/// a machine with too much to do.
pub const STANDS_STILL: std::time::Duration = std::time::Duration::from_secs(20);

/// The changes a test's writers have made so far, and when: whether there
/// were enough of them for the test to be about anything, and whether they
/// stood still for longer than a change of leaders takes.
pub struct Pace {
    began: std::time::Instant,
    made: std::sync::Mutex<Vec<std::time::Instant>>,
}

impl Default for Pace {
    fn default() -> Pace {
        Pace::new()
    }
}

impl Pace {
    pub fn new() -> Pace {
        Pace { began: std::time::Instant::now(), made: Default::default() }
    }

    /// So many more were made just now.
    pub fn add(&self, count: usize) {
        let now = std::time::Instant::now();
        let mut made = self.made.lock().unwrap_or_else(|e| e.into_inner());
        made.extend(std::iter::repeat_n(now, count));
    }

    fn count(&self) -> usize {
        self.made.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// The longest time without a change made, up to now.
    pub fn stood_still(&self) -> std::time::Duration {
        let mut made = self.made.lock().unwrap_or_else(|e| e.into_inner()).clone();
        made.push(std::time::Instant::now());
        made.sort();
        let before = std::iter::once(self.began).chain(made.iter().copied());
        made.iter().zip(before).map(|(at, before)| at.saturating_duration_since(before)).max().unwrap_or_default()
    }

    /// Waits until the writers have made more than `count` changes, for 40 s
    /// at most or until they are `done`: how many are made in a fixed time
    /// goes by what else the machine does, and a test that needs some of them
    /// to be about anything had too few on a busy one. And until one was made
    /// after this was asked: what went on before is over by then, and enough
    /// may have been made before it. Fails where nothing was made for longer
    /// than `STANDS_STILL` meanwhile, or since the writers began. (Waited for
    /// alone, writes that stood still for 30 s after a leader change were
    /// enough in the end.)
    #[track_caller]
    pub fn more_than(&self, count: usize, done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(40);
        let before = self.count();
        while (self.count() <= count || self.count() == before) && !done() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let still = self.stood_still();
        eprintln!("{} made in {:?}, the longest time without one {still:?}", self.count(), self.began.elapsed());
        assert!(still < STANDS_STILL, "nothing was made for {still:?} (of {} in all)", self.count());
    }
}

/// What every node of a cluster is at, for the message of a test that
/// failed: each group's state, leader, term and positions, what the node
/// went through lately (terms, votes and connections, each with the time it
/// took), and how late this process's own threads and timers are now (an
/// election has 250 to 500 ms: later than that, no leader is elected).
pub fn cluster_report<'a>(nodes: impl IntoIterator<Item = (&'a str, &'a Registry)>) -> String {
    use std::fmt::Write as _;
    use std::time::{Duration, Instant};
    let asked = Instant::now();
    let thread = std::thread::spawn(move || asked.elapsed()).join().unwrap_or_default();
    let slept = Instant::now();
    std::thread::sleep(Duration::from_millis(10));
    let late = slept.elapsed().saturating_sub(Duration::from_millis(10));
    let mut out = format!("a thread begins {thread:?} late in this process, a sleep of 10 ms ends {late:?} late\n");
    for (name, r) in nodes {
        let Some(c) = r.cluster() else { continue };
        let waits = if c.held().number == 0 { c.waiting() } else { String::new() };
        let _ = writeln!(out, "node {name} is {:?} {waits}", c.held());
        for db in r.databases() {
            let applied: Vec<u64> = (0..c.membership().shards.len() as u32).map(|s| db.applied_lsn(Some(s))).collect();
            let at = (db.visible_catalog(), applied, db.prepared_transactions());
            let _ = writeln!(out, "its catalog, shards and prepared transactions are at {at:?}");
            out += &c.consensus_report(db.name());
        }
    }
    out
}

/// A wait that fails beside threads that go on until told ends them.
#[test]
fn a_wait_that_fails_stops_the_threads_beside_it() {
    let stop = std::sync::atomic::AtomicBool::new(false);
    let began = std::time::Instant::now();
    let failed = std::panic::catch_unwind(|| {
        std::thread::scope(|s| {
            let _ends = Stops(&stop);
            s.spawn(|| {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) && began.elapsed().as_secs() < 30 {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            });
            // (Not told to the hook, by which another test counts the panics.)
            std::panic::resume_unwind(Box::new("the wait ran out"));
        })
    });
    assert!(failed.is_err() && began.elapsed().as_secs() < 20, "{:?}", began.elapsed());
}

/// The longest time without a change made counts from the start, between two,
/// and since the last.
#[test]
fn writers_that_stand_still_are_seen() {
    use std::time::{Duration, Instant};
    let now = Instant::now();
    let ago = |seconds: u64| now - Duration::from_secs(seconds);
    let still = |began: u64, made: &[u64]| {
        let made = std::sync::Mutex::new(made.iter().map(|s| ago(*s)).collect());
        Pace { began: ago(began), made }.stood_still().as_secs()
    };
    assert_eq!([still(9, &[2, 1]), still(9, &[1, 8]), still(9, &[8, 6]), still(9, &[])], [7, 7, 6, 9]);
    let pace = Pace { began: ago(30), made: std::sync::Mutex::new(vec![ago(30), now]) };
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pace.more_than(1, || true))).is_err());
    let pace = Pace { began: ago(30), made: std::sync::Mutex::new(vec![ago(15), now]) };
    pace.more_than(1, || true);
}
