//! Requests a page of another site has a browser send: by the `Origin` they
//! name and, where nobody signs in, by the `Host` they were sent to.

use super::*;

/// Whether a request that changes something comes from a page of another
/// site: it names an `Origin` that is neither the address it was sent to
/// (`Host`) nor one the configuration allows. Programs send no `Origin`;
/// browsers send one with every request that is not a plain read.
pub(super) fn cross_site(method: &str, headers: &HeaderMap, allowed: &[String]) -> bool {
    if matches!(method, "GET" | "HEAD" | "OPTIONS") {
        return false;
    }
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else { return false };
    let origin = origin.trim().trim_end_matches('/').to_ascii_lowercase();
    if allowed.contains(&origin) {
        return false;
    }
    // (`null`, a page without an origin of its own, is no site of ours.)
    let Some((_, authority)) = origin.split_once("://") else { return true };
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default().trim().to_ascii_lowercase();
    // (A default port is left out by one and written by the other.)
    let bare = |a: &str| a.trim_end_matches(":80").trim_end_matches(":443").to_string();
    host.is_empty() || bare(authority) != bare(&host)
}

/// The host a request was sent to by a name that is not this server's, if
/// it was: neither this machine's own (`localhost`, a loopback address), nor
/// `Server.BindAddress`, nor a host of `Server.AllowedOrigins`.
///
/// Asked where a database has no security. A page can have the name of its
/// own site lead to this machine once it is loaded: to the browser the
/// server is that site then, whose page reads every answer and changes
/// everything, as the administrator. It cannot have the browser leave out the
/// name. (A request without one is a program's.)
pub(super) fn another_name(head: &axum::http::request::Parts, server: &crate::config::ServerConfig) -> Option<String> {
    let named = head.headers.get(header::HOST).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
    let named = named.or_else(|| head.uri.authority().map(|a| a.to_string()))?;
    let host = host_of(&named);
    let ours = crate::config::loopback_host(host)
        || host.eq_ignore_ascii_case(host_of(&server.bind_address))
        || server.allowed_origins.iter().any(|o| {
            let authority = o.split_once("://").map_or(o.as_str(), |(_, a)| a);
            host.eq_ignore_ascii_case(host_of(authority))
        });
    (!ours).then_some(named)
}

/// The host of `host:port`, an IPv6 address without its brackets, a name
/// without the dot that may end it.
fn host_of(authority: &str) -> &str {
    let a = authority.trim().trim_end_matches('/');
    if let Some((address, _)) = a.strip_prefix('[').and_then(|a| a.split_once(']')) {
        return address;
    }
    let host = match a.rsplit_once(':') {
        // (An IPv6 address without brackets has colons of its own.)
        Some((host, _)) if !host.contains(':') => host,
        _ => a,
    };
    host.strip_suffix('.').unwrap_or(host)
}

/// The refusal of a request sent to [`another_name`]: what to set.
pub(super) fn not_ours(host: &str) -> Reply {
    let shown: String = host.chars().take(200).collect();
    Reply::error(
        403,
        "278",
        format!(
            "This database has no security and takes requests sent to this machine's own name alone, not to '{shown}': a page of another site could be its administrator otherwise. Add the address the server is reached by to Server.AllowedOrigins (\"https://name\"), give the database a Security.Mode, or set Server.AllowUnauthenticatedAccess."
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_a_request_names() {
        let host = |given: &[(&str, &str)], bind: &str, origins: &[&str]| {
            let mut r = Request::builder().uri("/api/v1/Cubes");
            for (k, v) in given {
                r = r.header(*k, *v);
            }
            let server = crate::config::ServerConfig {
                bind_address: bind.into(),
                allowed_origins: origins.iter().map(|o| o.to_string()).collect(),
                ..Default::default()
            };
            another_name(&r.body(()).unwrap().into_parts().0, &server)
        };
        for ours in ["localhost", "LOCALHOST:8080", "localhost.", "127.0.0.1:8080", "127.8.0.1", "[::1]:8080", "[::1]"]
        {
            assert_eq!(host(&[("host", ours)], "127.0.0.1", &[]), None, "{ours}");
        }
        for other in [
            "pages.example",
            "pages.example:8080",
            "localhost.pages.example",
            "127.0.0.1.pages.example:8080",
            "10.1.2.3",
            "",
        ] {
            assert_eq!(host(&[("host", other)], "127.0.0.1", &[]).as_deref(), Some(other));
        }
        assert_eq!(host(&[], "127.0.0.1", &[]), None, "a program that names none");
        assert_eq!(host(&[("host", "planning:8080")], "Planning", &[]), None);
        let allowed = ["https://tools.example.com", "http://box.example.com:8443/"];
        assert_eq!(host(&[("host", "tools.example.com")], "127.0.0.1", &allowed), None);
        assert_eq!(host(&[("host", "BOX.example.com:9000")], "127.0.0.1", &allowed), None);
        assert!(host(&[("host", "example.com")], "127.0.0.1", &allowed).is_some());
        // (HTTP/2 names it in the address.)
        let of = |uri: &str| {
            another_name(&Request::builder().uri(uri).body(()).unwrap().into_parts().0, &Default::default())
        };
        assert!(of("http://pages.example/api/v1/Cubes").is_some() && of("http://localhost/api/v1/Cubes").is_none());
    }
}
