//! Who may use the local server: a request that carries the API token, addresses this computer
//! by a loopback name while the server listens on loopback only, and comes from no web page or
//! from one served by this computer. Every request must pass all three.
//!
//! The token is the lock. The other two stay beside it because the token is kept in plain text
//! (`settings.json`, the client's own configuration), and a leaked one must not be enough for a
//! web page: a page of another site reaches a loopback port through the user's browser, by a
//! request across origins or through a name that resolves to 127.0.0.1 (DNS rebinding). They are
//! checked first, so such a page cannot use the server to try tokens either.

use axum::http::{HeaderMap, StatusCode, header};

use super::Reach;

/// Why a request was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Denial {
    InvalidToken,
    TokenRequired,
    NotLocalhost,
    CrossOrigin,
}

impl Denial {
    pub(crate) fn status(self) -> StatusCode {
        match self {
            Self::InvalidToken | Self::TokenRequired => StatusCode::UNAUTHORIZED,
            Self::NotLocalhost | Self::CrossOrigin => StatusCode::FORBIDDEN,
        }
    }

    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::InvalidToken => "invalid access token",
            Self::TokenRequired => "access token required",
            Self::NotLocalhost => "requests must address localhost",
            Self::CrossOrigin => "cross-origin requests are not allowed",
        }
    }
}

fn strip_port(host: &str) -> &str {
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("");
    }
    match host.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') && p.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    }
}

/// A `Host` header naming this computer.
pub(crate) fn is_loopback_host(host: &str) -> bool {
    let h = strip_port(host.trim()).to_ascii_lowercase();
    h == "localhost"
        || h.ends_with(".localhost")
        || h == "::1"
        || h.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
}

/// A web page served from this computer: http or https, and the host exactly a loopback name.
/// Other schemes (`tauri://localhost` is any Tauri app's own page) and `*.localhost` names are
/// not.
fn is_loopback_origin(origin: &str) -> bool {
    let Some((scheme, rest)) = origin.split_once("://") else {
        return false;
    };
    let host = strip_port(rest.split('/').next().unwrap_or("")).to_ascii_lowercase();
    matches!(scheme, "http" | "https")
        && (host == "localhost"
            || host == "::1"
            || host
                .parse::<std::net::Ipv4Addr>()
                .is_ok_and(|ip| ip.is_loopback()))
}

/// Compares without an early exit, so the time taken says nothing about the token.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Whether a request may proceed.
pub(crate) fn check(headers: &HeaderMap, token: &str, reach: Reach) -> Result<(), Denial> {
    let get = |name| headers.get(name).and_then(|v| v.to_str().ok());
    // On the local network a client addresses the server by another name.
    if reach == Reach::Loopback && !get(header::HOST).is_some_and(is_loopback_host) {
        return Err(Denial::NotLocalhost);
    }
    if get(header::ORIGIN).is_some_and(|origin| !is_loopback_origin(origin)) {
        return Err(Denial::CrossOrigin);
    }
    let Some(auth) = get(header::AUTHORIZATION) else {
        return Err(Denial::TokenRequired);
    };
    let given = auth
        .strip_prefix("Bearer ")
        .or_else(|| auth.strip_prefix("bearer "))
        .map(str::trim);
    match given {
        Some(t) if !token.is_empty() && constant_time_eq(t.as_bytes(), token.as_bytes()) => Ok(()),
        _ => Err(Denial::InvalidToken),
    }
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    type Pair = (&'static str, &'static str);

    const HOST: &str = "host";
    const ORIGIN: &str = "origin";
    const AUTHORIZATION: &str = "authorization";
    const BEARER: Pair = (AUTHORIZATION, "Bearer secret");

    fn headers(pairs: &[Pair]) -> HeaderMap {
        pairs
            .iter()
            .map(|&(k, v)| (header::HeaderName::from_static(k), HeaderValue::from_static(v)))
            .collect()
    }

    /// The answer to a request of a server on loopback whose token is `secret`.
    fn local(pairs: &[Pair]) -> Result<(), Denial> {
        check(&headers(pairs), "secret", Reach::Loopback)
    }

    #[test]
    fn hosts_and_origins() {
        assert!(is_loopback_host("localhost:8181"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("[::1]:8181"));
        assert!(!is_loopback_host("evil.example:8181"));
        assert!(!is_loopback_host("192.168.1.10:8181"));
        assert!(is_loopback_origin("http://localhost:5173"));
        assert!(is_loopback_origin("https://127.0.0.1"));
        assert!(is_loopback_origin("http://[::1]:8080"));
        assert!(!is_loopback_origin("tauri://localhost"), "another app's page");
        assert!(!is_loopback_origin("http://evil.localhost"));
        assert!(!is_loopback_origin("null"));
    }

    #[test]
    fn a_request_needs_a_loopback_host_and_origin_beside_the_token() {
        assert_eq!(local(&[(HOST, "127.0.0.1:8181"), BEARER]), Ok(()));
        assert_eq!(
            local(&[
                (HOST, "localhost:8181"),
                (ORIGIN, "http://localhost:3000"),
                BEARER
            ]),
            Ok(())
        );
        // A leaked token is not enough for a web page: a name that only resolves here (DNS
        // rebinding), a page of another site.
        assert_eq!(
            local(&[(HOST, "attacker.example:8181"), BEARER]),
            Err(Denial::NotLocalhost)
        );
        assert_eq!(local(&[BEARER]), Err(Denial::NotLocalhost), "no Host at all");
        assert_eq!(
            local(&[(HOST, "localhost:8181"), (ORIGIN, "https://evil.example"), BEARER]),
            Err(Denial::CrossOrigin)
        );
        // Checked before the token, so such a page learns nothing about one.
        assert_eq!(
            local(&[(HOST, "attacker.example:8181"), (AUTHORIZATION, "Bearer nope")]),
            Err(Denial::NotLocalhost)
        );
    }

    #[test]
    fn the_token() {
        let host = (HOST, "127.0.0.1:8181");
        assert_eq!(
            local(&[host]),
            Err(Denial::TokenRequired),
            "even from this computer"
        );
        assert_eq!(
            local(&[host, (AUTHORIZATION, "Bearer nope")]),
            Err(Denial::InvalidToken)
        );
        assert_eq!(
            local(&[host, (AUTHORIZATION, "Basic c2VjcmV0")]),
            Err(Denial::InvalidToken),
            "another scheme"
        );
        assert_eq!(
            local(&[host, (AUTHORIZATION, "secret")]),
            Err(Denial::InvalidToken),
            "no scheme"
        );
        // No token configured opens nothing.
        let empty = headers(&[host, (AUTHORIZATION, "Bearer ")]);
        assert_eq!(check(&empty, "", Reach::Loopback), Err(Denial::InvalidToken));
    }

    #[test]
    fn the_local_network() {
        // Addressed by the computer's own name or address there; the rest is the same.
        let lan = |pairs: &[Pair]| check(&headers(pairs), "secret", Reach::Lan);
        let host = (HOST, "10.0.0.5:8181");
        assert_eq!(lan(&[host, BEARER]), Ok(()));
        assert_eq!(lan(&[host]), Err(Denial::TokenRequired));
        assert_eq!(
            lan(&[host, (ORIGIN, "https://evil.example"), BEARER]),
            Err(Denial::CrossOrigin)
        );
    }
}
