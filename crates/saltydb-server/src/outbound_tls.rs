//! TLS for the connections the server makes: identity providers' keys,
//! webhooks, mail. rustls, as the server's own HTTPS, trusting the
//! certificates of the operating system's store (a corporate authority
//! installed there is trusted too), so no second TLS library (OpenSSL on
//! Linux) is needed.

use std::sync::{Arc, OnceLock};

/// The client configuration, made once: the system's certificates as roots.
pub fn client_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            match rustls_native_certs::load_native_certs() {
                Ok(certs) => {
                    let (added, ignored) = roots.add_parsable_certificates(certs);
                    if ignored > 0 {
                        tracing::debug!(added, ignored, "system certificates that could not be read were left out");
                    }
                }
                Err(e) => tracing::warn!(error = %e, "the system's certificates could not be read"),
            }
            if roots.is_empty() {
                tracing::warn!("no trusted certificates: connections the server makes over TLS will fail");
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

/// An HTTP agent for calls out of the server, with `timeout`.
pub fn agent(timeout: std::time::Duration) -> ureq::Agent {
    ureq::AgentBuilder::new().tls_config(client_config()).timeout(timeout).build()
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
        assert!(matches!(wrong, Err(ureq::Error::Transport(_))), "{wrong:?}");
    }
}
