//! The client IP address of a request (ADR-0023, section Audit log).
//!
//! The control plane uses the address of the socket by default. It uses the `X-Forwarded-For`
//! header only when the socket peer is a trusted proxy. It then takes the right-most address that
//! is not a trusted proxy.

use std::net::{IpAddr, SocketAddr};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;

use crate::error::ApiError;
use crate::state::AppState;
use crate::trusted_proxies::resolve_client_ip;

/// A request marker that the client address comes from the socket only (ADR-0026).
///
/// The agent listener has no proxy in front, so its routes insert the marker and the extractor
/// ignores the `X-Forwarded-For` header.
#[derive(Debug, Clone, Copy)]
pub struct IgnoreForwarded;

/// The extractor reads the socket peer. If the peer is a trusted proxy, it reads the
/// `X-Forwarded-For` header and takes the right-most address that is not a trusted proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIp(pub IpAddr);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(address)| address.ip())
            .ok_or_else(|| ApiError::internal("the request holds no socket peer address"))?;
        // The agent listener has no proxy, so it marks the request and the header is ignored.
        let forwarded = if parts.extensions.get::<IgnoreForwarded>().is_some() {
            None
        } else {
            forwarded_for(parts)
        };
        Ok(Self(resolve_client_ip(
            peer,
            forwarded.as_deref(),
            state.trusted_proxies(),
        )))
    }
}

/// Returns the joined `X-Forwarded-For` header lines in order.
///
/// The function joins the header lines with a comma. A client cannot reorder the lines. If any
/// line is not readable text, the function returns `None`. The caller then uses the socket peer.
fn forwarded_for(parts: &Parts) -> Option<String> {
    let mut lines = Vec::new();
    for value in parts.headers.get_all("x-forwarded-for") {
        match value.to_str() {
            Ok(line) => lines.push(line.to_owned()),
            Err(_) => return None,
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join(","))
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use axum::http::{HeaderMap, HeaderValue, Request};

    use super::forwarded_for;
    use crate::trusted_proxies::{TrustedProxies, resolve_client_ip};

    #[test]
    fn two_header_lines_are_read_in_order() {
        let mut headers = HeaderMap::new();
        headers.append("x-forwarded-for", HeaderValue::from_static("6.6.6.6"));
        headers.append("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
        let mut request = Request::new(());
        *request.headers_mut() = headers;
        let (parts, ()) = request.into_parts();
        assert_eq!(
            forwarded_for(&parts).as_deref(),
            Some("6.6.6.6,203.0.113.7")
        );
    }

    #[test]
    fn an_unreadable_header_line_is_ignored() {
        let mut headers = HeaderMap::new();
        headers.append("x-forwarded-for", HeaderValue::from_static("6.6.6.6"));
        // The value `0x80` is a valid header value, but it is not readable text.
        let bad = match HeaderValue::from_bytes(b"\x80") {
            Ok(value) => value,
            Err(error) => panic!("cannot build the header value: {error}"),
        };
        headers.append("x-forwarded-for", bad);
        let mut request = Request::new(());
        *request.headers_mut() = headers;
        let (parts, ()) = request.into_parts();
        // The header is ignored, so the resolver uses the peer.
        assert!(forwarded_for(&parts).is_none());
        let list = TrustedProxies::parse(["10.0.0.0/8"]).expect("the network parses");
        let peer = IpAddr::from([10, 0, 0, 1]);
        assert_eq!(
            resolve_client_ip(peer, forwarded_for(&parts).as_deref(), &list),
            peer
        );
    }
}
