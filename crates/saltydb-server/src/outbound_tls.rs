//! TLS for the connections the server makes: identity providers' keys,
//! webhooks, mail. rustls, as the server's own HTTPS, trusting the
//! certificates of the operating system's store (a corporate authority
//! installed there is trusted too), so no second TLS library (OpenSSL on
//! Linux) and no bundled list of authorities is needed. No proxy is taken
//! from the environment (`HTTPS_PROXY` and the like are not read).

use rustls::pki_types::CertificateDer;
use std::sync::{Arc, OnceLock};
use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};

/// The certificates of the system's store, read once.
fn system_roots() -> &'static [CertificateDer<'static>] {
    static ROOTS: OnceLock<Vec<CertificateDer<'static>>> = OnceLock::new();
    ROOTS.get_or_init(|| {
        let found = rustls_native_certs::load_native_certs();
        for e in &found.errors {
            tracing::warn!(error = %e, "system certificates could not be read");
        }
        if found.certs.is_empty() {
            tracing::warn!("no trusted certificates: connections the server makes over TLS will fail");
        }
        found.certs
    })
}

/// The rustls configuration (mail), made once: the system's certificates as
/// roots, the same cryptography as the server's own HTTPS.
pub fn client_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            let (added, ignored) = roots.add_parsable_certificates(system_roots().iter().cloned());
            if ignored > 0 {
                tracing::debug!(added, ignored, "system certificates that could not be read were left out");
            }
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let config = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("the default protocol versions")
                .with_root_certificates(roots)
                .with_no_client_auth();
            Arc::new(config)
        })
        .clone()
}

/// The same for HTTP calls out (identity providers' keys, webhooks).
fn http_tls() -> TlsConfig {
    static CONFIG: OnceLock<TlsConfig> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots: Vec<Certificate<'static>> =
                system_roots().iter().map(|c| Certificate::from_der(c.as_ref()).to_owned()).collect();
            TlsConfig::builder()
                .provider(TlsProvider::Rustls)
                .root_certs(RootCerts::from(roots))
                .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .build()
        })
        .clone()
}

/// An HTTP agent for calls out of the server, with `timeout` for the whole
/// call; an answer of 400 or more is an error (`ureq::Error::StatusCode`).
pub fn agent(timeout: std::time::Duration) -> ureq::Agent {
    ureq::Agent::config_builder().tls_config(http_tls()).proxy(None).timeout_global(Some(timeout)).build().new_agent()
}

#[cfg(test)]
mod tests {
    /// A call out over TLS, checked against the system's certificates; a
    /// certificate for another name is refused.
    #[test]
    #[ignore = "needs the network"]
    fn calls_out_trust_the_system_store() {
        let agent = super::agent(std::time::Duration::from_secs(20));
        assert!(
            agent.get("https://static.rust-lang.org/").call().is_ok() || agent.get("https://crates.io/").call().is_ok()
        );
        let wrong = agent.get("https://wrong.host.badssl.com/").call();
        assert!(matches!(wrong, Err(ureq::Error::Tls(_) | ureq::Error::Rustls(_) | ureq::Error::Io(_))), "{wrong:?}");
    }
}
