//! A server started inside a test (the `test-support` feature: the tests
//! of this crate and of the port tool, which each wrote this out).

use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;

use crate::config::Config;
use saltydb_core::config::SyncMode;
use saltydb_core::DatabaseConfig;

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
    let registry = Arc::new(Registry::open(config).expect("the test's databases open"));
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port of this machine");
    let port = listener.local_addr().expect("the listener's address").port();
    listener.set_nonblocking(true).expect("a listener that does not block");
    let app = router(registry.clone());
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a runtime").block_on(async move {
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

/// Serves one database kept in `dir`, its log not synced (a test's data
/// need not outlive it), as `tune` changes its configuration.
pub fn serve_database(name: &str, dir: &Path, tune: impl FnOnce(&mut DatabaseConfig)) -> Served {
    let mut db = DatabaseConfig::in_dir(name, dir.to_path_buf());
    db.storage.sync_mode = SyncMode::Never;
    tune(&mut db);
    serve(&Config { databases: vec![db], ..Config::default() })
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
pub fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU32, Ordering};
    const FIRST: u32 = 10_000;
    const PORTS: u32 = 20_000;
    static NEXT: AtomicU32 = AtomicU32::new(u32::MAX);
    // (Each process starts at a place of its own: test programs run side
    // by side under some runners.)
    let start = std::process::id().wrapping_mul(2_654_435_761) % PORTS;
    let _ = NEXT.compare_exchange(u32::MAX, start, Ordering::Relaxed, Ordering::Relaxed);
    for _ in 0..PORTS {
        let port = (FIRST + NEXT.fetch_add(1, Ordering::Relaxed) % PORTS) as u16;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no port of this machine is free");
}
