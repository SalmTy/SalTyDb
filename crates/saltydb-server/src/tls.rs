//! HTTPS: the listener hands out connections whose TLS handshake is done.
//!
//! `Server.Tls` names a PEM certificate chain and its PEM private key. The
//! handshakes run on their own tasks, so a slow or silent client never
//! holds up the others.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use crate::config::TlsConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::server::TlsStream;
use tokio_rustls::TlsAcceptor;

/// The cryptography every TLS connection of the server is made with (the
/// HTTPS listener, the peers of a cluster, connections it opens itself):
/// ring, the one provider the server builds. rustls deprecated it in
/// 0.23.48 for its want of post-quantum key exchange; it stays for now, as
/// the provider of fewest dependencies, mostly Rust, where the others are a
/// C library built with CMake (aws-lc-rs) or pure Rust but unaudited,
/// experimental or bound to CPU features. To be looked at again when rustls
/// 0.24 comes, or a pure-Rust provider with ML-KEM is audited.
#[expect(deprecated, reason = "ring is kept as the provider until a pure-Rust one with ML-KEM is ready")]
pub fn crypto_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// A client gets this long to finish its handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// The acceptor for a certificate chain and key (TLS 1.2 and 1.3, or 1.3
/// alone with `MinVersion` `1.3`; HTTP/1.1).
pub fn acceptor(tls: &TlsConfig) -> Result<TlsAcceptor, String> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(&tls.certificate_file)
        .map_err(|e| format!("cannot read the certificate file '{}': {e}", tls.certificate_file))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("cannot read the certificate file '{}': {e}", tls.certificate_file))?;
    if certs.is_empty() {
        return Err(format!("the certificate file '{}' holds no certificate", tls.certificate_file));
    }
    // (Sealed as a whole or not: see `saltydb_core::secrets`.)
    let key = saltydb_core::secrets::read_file(std::path::Path::new(&tls.key_file))
        .map_err(|e| format!("cannot read the private key file '{}': {e}", tls.key_file))
        .and_then(|pem| {
            PrivateKeyDer::from_pem_slice(&pem)
                .map_err(|e| format!("cannot read the private key file '{}': {e}", tls.key_file))
        })?;
    let provider = Arc::new(crypto_provider());
    let versions: &[&'static rustls::SupportedProtocolVersion] = match tls.min_version {
        crate::config::TlsVersion::V12 => &[&rustls::version::TLS13, &rustls::version::TLS12],
        crate::config::TlsVersion::V13 => &[&rustls::version::TLS13],
    };
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("the certificate and key do not fit: {e}"))?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// A listener of TLS connections for `axum::serve`.
pub struct TlsListener {
    local: SocketAddr,
    ready: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
}

impl TlsListener {
    pub fn new(listener: TcpListener, acceptor: TlsAcceptor) -> std::io::Result<Self> {
        let local = listener.local_addr()?;
        let (tx, ready) = mpsc::channel(256);
        tokio::spawn(async move {
            loop {
                let (stream, peer) = match listener.accept().await {
                    Ok(x) => x,
                    Err(e) => {
                        // (Out of handles, say: wait and go on.)
                        tracing::warn!(error = %e, "accept failed");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let (acceptor, done) = (acceptor.clone(), tx.clone());
                tokio::spawn(async move {
                    match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                        Ok(Ok(tls)) => {
                            let _ = done.send((tls, peer)).await;
                        }
                        Ok(Err(e)) => tracing::debug!(%peer, error = %e, "TLS handshake failed"),
                        Err(_) => tracing::debug!(%peer, "TLS handshake timed out"),
                    }
                });
                if tx.is_closed() {
                    return;
                }
            }
        });
        Ok(TlsListener { local, ready })
    }
}

/// The address a request's connection comes from (see
/// `Router::into_make_service_with_connect_info`), over TLS or not.
#[derive(Debug, Clone, Copy)]
pub struct Peer(pub SocketAddr);

impl axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, TlsListener>> for Peer {
    fn connect_info(stream: axum::serve::IncomingStream<'_, TlsListener>) -> Self {
        Peer(*stream.remote_addr())
    }
}

impl axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, tokio::net::TcpListener>> for Peer {
    fn connect_info(stream: axum::serve::IncomingStream<'_, tokio::net::TcpListener>) -> Self {
        Peer(*stream.remote_addr())
    }
}

impl<L> axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, Capped<L>>> for Peer
where
    L: axum::serve::Listener<Addr = SocketAddr>,
{
    fn connect_info(stream: axum::serve::IncomingStream<'_, Capped<L>>) -> Self {
        Peer(*stream.remote_addr())
    }
}

/// A listener that keeps no more than so many connections open at once
/// (`Server.MaxConnections`): the ones beyond wait, unaccepted, until one
/// closes, instead of each taking memory and a task here.
pub struct Capped<L> {
    inner: L,
    open: Option<Arc<tokio::sync::Semaphore>>,
}

impl<L> Capped<L> {
    /// `most` 0: no limit.
    pub fn new(inner: L, most: usize) -> Capped<L> {
        Capped { inner, open: (most > 0).then(|| Arc::new(tokio::sync::Semaphore::new(most))) }
    }
}

/// A connection counted against the limit until it is dropped.
pub struct Counted<Io> {
    io: Io,
    _open: Option<tokio::sync::OwnedSemaphorePermit>,
}

impl<L: axum::serve::Listener> axum::serve::Listener for Capped<L> {
    type Io = Counted<L::Io>;
    type Addr = L::Addr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let permit = match &self.open {
            // (Never closed.)
            Some(open) => open.clone().acquire_owned().await.ok(),
            None => None,
        };
        let (io, addr) = self.inner.accept().await;
        (Counted { io, _open: permit }, addr)
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

impl<Io: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for Counted<Io> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl<Io: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for Counted<Io> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.io).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(x) => x,
            // The accepting task is gone (the runtime is shutting down).
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(self.local)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::serve::Listener;

    #[tokio::test]
    async fn connections_beyond_the_limit_wait_for_one_to_close() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut capped = Capped::new(listener, 1);
        let _a = TcpStream::connect(addr).await.unwrap();
        let _b = TcpStream::connect(addr).await.unwrap();
        let (first, _) = capped.accept().await;
        let waiting = tokio::time::timeout(Duration::from_millis(200), capped.accept()).await;
        assert!(waiting.is_err(), "the second connection is not taken while the first is open");
        drop(first);
        let second = tokio::time::timeout(Duration::from_secs(5), capped.accept()).await;
        assert!(second.is_ok());
        // Without a limit, both at once.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut open = Capped::new(listener, 0);
        let _c = TcpStream::connect(addr).await.unwrap();
        let _d = TcpStream::connect(addr).await.unwrap();
        let _one = open.accept().await;
        let _two = tokio::time::timeout(Duration::from_secs(5), open.accept()).await.unwrap();
    }
}
