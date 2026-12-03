//! The accept loop: each connection served by HTTP/1.1 with a timer, so a
//! client that opens a connection and sends its request's head slowly, or
//! not at all, is let go after `Server.RequestHeaderSeconds` (security L8).
//! (`axum::serve` gives its connections no timer, and without one the HTTP
//! library applies no header timeout.)
//!
//! Every connection carries its peer's address (`ConnectInfo<Peer>`), as
//! `into_make_service_with_connect_info` gave it. On shutdown the loop stops
//! accepting, every connection finishes the request it is serving and
//! closes, and `serve` returns once all of them have.

use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;

use axum::extract::connect_info::ConnectInfo;
use axum::serve::Listener;
use axum::Router;
use hyper_util::rt::{TokioIo, TokioTimer};
use tower::ServiceExt;

use crate::tls::Peer;

/// How a stopping server lets go of the requests under way: it waits
/// `wait` for them (zero: for as long as they take), then calls `cancel`
/// and gives them a moment to end.
pub struct Grace {
    pub wait: Duration,
    pub cancel: Box<dyn Fn() + Send>,
}

impl Grace {
    /// Waits for as long as the requests take.
    pub fn unbounded() -> Grace {
        Grace { wait: Duration::ZERO, cancel: Box::new(|| {}) }
    }
}

/// What cancelled requests are given to end in.
const AFTER_CANCEL: Duration = Duration::from_secs(5);

/// Serves `router` on `listener` until `shutdown` completes. `header` 0:
/// no time limit for a request's head.
pub async fn serve<L>(
    mut listener: L,
    router: Router,
    header: Duration,
    shutdown: impl Future<Output = ()>,
    grace: Grace,
) where
    L: Listener<Addr = SocketAddr>,
{
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    // (Every connection holds a sender; all dropped: all closed.)
    let (open_tx, mut open_rx) = tokio::sync::mpsc::channel::<()>(1);
    let mut shutdown = std::pin::pin!(shutdown);
    loop {
        let (io, addr) = tokio::select! {
            accepted = listener.accept() => accepted,
            () = &mut shutdown => break,
        };
        let router = router.clone();
        let mut stop = stop_rx.clone();
        let open = open_tx.clone();
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
                req.extensions_mut().insert(ConnectInfo(Peer(addr)));
                router.clone().oneshot(req.map(axum::body::Body::new))
            });
            let mut builder = hyper::server::conn::http1::Builder::new();
            builder.timer(TokioTimer::new());
            builder.header_read_timeout((!header.is_zero()).then_some(header));
            let conn = builder.serve_connection(TokioIo::new(io), service).with_upgrades();
            let mut conn = std::pin::pin!(conn);
            tokio::select! {
                _ = conn.as_mut() => {}
                () = async { let _ = stop.wait_for(|s| *s).await; } => {
                    conn.as_mut().graceful_shutdown();
                    let _ = conn.as_mut().await;
                }
            }
            drop(open);
        });
    }
    drop(listener);
    let _ = stop_tx.send(true);
    drop(open_tx);
    if grace.wait.is_zero() {
        let _ = open_rx.recv().await;
        return;
    }
    // A long process run, a response to a client that stopped reading, a
    // debug session: the server did not stop until the service manager
    // ended it (robustness D2).
    if tokio::time::timeout(grace.wait, open_rx.recv()).await.is_err() {
        tracing::warn!(
            seconds = grace.wait.as_secs(),
            "requests are still under way after the time a stopping server waits: they are cancelled"
        );
        (grace.cancel)();
        if tokio::time::timeout(AFTER_CANCEL, open_rx.recv()).await.is_err() {
            tracing::warn!("requests did not end when cancelled: the server stops without them");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tokio::io::AsyncWriteExt;

    /// A client that sends its request's head slowly, or stops midway, is
    /// let go once the time for a head has passed (security L8); one that
    /// sends it whole is answered.
    #[test]
    fn a_head_that_does_not_arrive_is_let_go() {
        use tokio::io::AsyncReadExt;
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        runtime.block_on(async {
            let router = Router::new().route("/", axum::routing::get(|| async { "here" }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let stop = Arc::new(tokio::sync::Notify::new());
            let served = {
                let stop = stop.clone();
                tokio::spawn(async move {
                    let header = Duration::from_millis(300);
                    serve(listener, router, header, async move { stop.notified().await }, Grace::unbounded()).await
                })
            };
            // Half a head, then nothing: the connection is closed (or told
            // so) well before the client would give up.
            let mut slow = tokio::net::TcpStream::connect(addr).await.unwrap();
            slow.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nX-Slow: ").await.unwrap();
            let began = std::time::Instant::now();
            let mut answer = Vec::new();
            let read = tokio::time::timeout(Duration::from_secs(5), slow.read_to_end(&mut answer)).await;
            assert!(read.is_ok(), "the connection stayed open: {:?}", began.elapsed());
            assert!(began.elapsed() >= Duration::from_millis(250), "{:?}", began.elapsed());
            assert!(!String::from_utf8_lossy(&answer).contains("here"));
            // A whole head: answered.
            let mut whole = tokio::net::TcpStream::connect(addr).await.unwrap();
            whole.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
            let mut answer = Vec::new();
            tokio::time::timeout(Duration::from_secs(5), whole.read_to_end(&mut answer)).await.unwrap().unwrap();
            let answer = String::from_utf8_lossy(&answer);
            assert!(answer.starts_with("HTTP/1.1 200") && answer.ends_with("here"), "{answer}");
            stop.notify_one();
            tokio::time::timeout(Duration::from_secs(5), served).await.expect("the server stops").unwrap();
        });
    }

    /// A stopping server waits for a request under way, then cancels it
    /// and stops: it does not wait for as long as the request would take.
    #[test]
    fn a_stopping_server_cancels_what_does_not_end() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        runtime.block_on(async {
            let (cancelled, begun) = (Arc::new(AtomicBool::new(false)), Arc::new(tokio::sync::Notify::new()));
            let router = {
                let (cancelled, begun) = (cancelled.clone(), begun.clone());
                Router::new().route(
                    "/long",
                    axum::routing::get(move || {
                        let (cancelled, begun) = (cancelled.clone(), begun.clone());
                        async move {
                            begun.notify_one();
                            // (A request that ends only when it is cancelled.)
                            while !cancelled.load(Ordering::Relaxed) {
                                tokio::time::sleep(Duration::from_millis(10)).await;
                            }
                            "cancelled"
                        }
                    }),
                )
            };
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let stop = Arc::new(tokio::sync::Notify::new());
            let grace = {
                let cancelled = cancelled.clone();
                Grace {
                    wait: Duration::from_millis(200),
                    cancel: Box::new(move || cancelled.store(true, Ordering::Relaxed)),
                }
            };
            let served = {
                let stop = stop.clone();
                tokio::spawn(async move {
                    serve(listener, router, Duration::from_secs(30), async move { stop.notified().await }, grace).await
                })
            };
            let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
            client.write_all(b"GET /long HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
            begun.notified().await;
            let started = std::time::Instant::now();
            stop.notify_one();
            tokio::time::timeout(Duration::from_secs(4), served).await.expect("the server stops").unwrap();
            assert!(cancelled.load(Ordering::Relaxed));
            assert!(started.elapsed() >= Duration::from_millis(200), "{:?}", started.elapsed());
        });
    }
}
