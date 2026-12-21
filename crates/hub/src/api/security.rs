//! Who may use the local server (tower-bridge's policy): a request with the API token, or, while
//! the server listens on loopback only, a request without one that addresses this computer by a
//! loopback name, from no web page or from one served by this computer (DNS rebinding: a page of
//! another site must not reach the server through a name that resolves to 127.0.0.1).

use axum::http::{HeaderMap, StatusCode, header};

use super::Reach;

/// Who a request was let in as.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Access {
    /// The API token.
    Token,
    /// A local request without a token (the server listens on loopback only).
    Local,
}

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
pub(crate) fn check(headers: &HeaderMap, token: &str, reach: Reach) -> Result<Access, Denial> {
    let get = |name| headers.get(name).and_then(|v| v.to_str().ok());
    if let Some(auth) = get(header::AUTHORIZATION) {
        let given = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
            .map(str::trim);
        return match given {
            Some(t) if !token.is_empty() && constant_time_eq(t.as_bytes(), token.as_bytes()) => {
                Ok(Access::Token)
            }
            _ => Err(Denial::InvalidToken),
        };
    }
    if reach == Reach::Lan {
        return Err(Denial::TokenRequired);
    }
    if !get(header::HOST).is_some_and(is_loopback_host) {
        return Err(Denial::NotLocalhost);
    }
    if get(header::ORIGIN).is_some_and(|origin| !is_loopback_origin(origin)) {
        return Err(Denial::CrossOrigin);
    }
    Ok(Access::Local)
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(k.clone(), HeaderValue::from_str(v).unwrap());
        }
        h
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
    fn local_requests_need_a_loopback_host_and_origin() {
        let local = |pairs: &[(header::HeaderName, &str)]| check(&headers(pairs), "secret", Reach::Loopback);
        assert_eq!(local(&[(header::HOST, "127.0.0.1:8181")]), Ok(Access::Local));
        assert_eq!(
            local(&[(header::HOST, "attacker.example:8181")]),
            Err(Denial::NotLocalhost)
        );
        assert_eq!(
            local(&[
                (header::HOST, "localhost:8181"),
                (header::ORIGIN, "https://evil.example")
            ]),
            Err(Denial::CrossOrigin)
        );
        assert_eq!(
            local(&[
                (header::HOST, "localhost:8181"),
                (header::ORIGIN, "http://localhost:3000")
            ]),
            Ok(Access::Local)
        );
    }

    #[test]
    fn the_token() {
        let ok = headers(&[
            (header::HOST, "10.0.0.5:8181"),
            (header::AUTHORIZATION, "Bearer secret"),
        ]);
        assert_eq!(check(&ok, "secret", Reach::Lan), Ok(Access::Token));
        let bad = headers(&[
            (header::HOST, "127.0.0.1"),
            (header::AUTHORIZATION, "Bearer nope"),
        ]);
        assert_eq!(check(&bad, "secret", Reach::Loopback), Err(Denial::InvalidToken));
        let none = headers(&[(header::HOST, "10.0.0.5:8181")]);
        assert_eq!(check(&none, "secret", Reach::Lan), Err(Denial::TokenRequired));
        let empty = headers(&[(header::AUTHORIZATION, "Bearer ")]);
        assert_eq!(check(&empty, "", Reach::Loopback), Err(Denial::InvalidToken));
    }
}
