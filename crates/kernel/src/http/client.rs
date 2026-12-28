//! Who the caller is, at the network level: the real IP address (even behind a reverse proxy), user agent,
//! `Origin`, `Referer`. A single computation, shared by rate limiting and by handlers
//! (the [`ClientInfo`] extractor).
//!
//! Behind a proxy, the address is in the header configured in `AUTOXIDE_HTTP_CLIENT_IP_HEADER` (usually
//! `X-Forwarded-For`). Each proxy APPENDS the address of whoever just connected to it to the end of the list;
//! the start of the list is sent by the client itself and can be forged. With `N` trusted proxies
//! (`AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT`), the real address is the `N`th element counted from the right:
//!
//! ```text
//! browser ─▶ CDN ─▶ Next.js ─▶ API        X-Forwarded-For: <fake>, <browser>, <CDN>
//!                                              N = 2 ──────────────────▲
//! ```
//!
//! With `AUTOXIDE_HTTP_CLIENT_IP_HEADER=Forwarded` (RFC 7239), the list is the `for=` values of the elements. The
//! client's source port (stored with events, `RequestOrigin`) comes from the same chosen element (`for="ip:port"`,
//! `ip:port`), or from the connection when the client connected directly; never from another header.
//!
//! The returned address is always in canonical form: an IPv4 address written in IPv6 form
//! (`::ffff:a.b.c.d`) becomes IPv4.
//!
//! Multiple header lines are merged into one list in order (RFC 9110). If the list is shorter than `N` (the
//! request did not pass through enough proxies), the first element is used. If the value is not an IP
//! address, the connection address is used.
//!
//! Counting proxies is only correct when every request passes through all `N` proxies: a client calling the
//! last proxy directly can choose its own address. Declaring the proxies' address ranges
//! (`AUTOXIDE_HTTP_TRUSTED_PROXIES`) replaces counting: the header is read only when the CONNECTION
//! comes from a trusted proxy, then walked from right to left, skipping trusted proxy addresses; the first
//! address outside the ranges is the client.
//!
//! ```text
//! browser ─▶ CDN ─▶ Next.js ─▶ API     X-Forwarded-For: <fake>, <browser>, <CDN>
//! ranges: CDN, Next.js                      skip <CDN> ─────────────▲  (connection: Next.js)
//! browser ─────────▶ Next.js ─▶ API     X-Forwarded-For: <fake>, <browser>
//!                                           ─────────────────────────▲
//! ```

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, header};
use axum::middleware::Next;
use axum::response::Response;

use crate::config::IpRange;

/// Maximum retained length of the user agent, `Origin`, `Referer` (longer parts are truncated).
const MAX_TEXT: usize = 1024;

/// How to find the client address, per configuration.
#[derive(Debug, Clone)]
pub(super) struct ClientAddress {
    header: Option<HeaderName>,
    trusted_proxies: usize,
    /// Address ranges of trusted proxies; when non-empty, used in place of `trusted_proxies`.
    trusted_ranges: Vec<IpRange>,
}

/// The resolved client address, attached to the request's extensions (the [`attach`] layer).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ClientIp(pub(crate) Option<IpAddr>);

/// The domain name the client typed, per the trusted proxy's `Forwarded: host=...` / `X-Forwarded-Host` (the
/// [`attach`] layer). Present only when the connection comes from an `AUTOXIDE_HTTP_TRUSTED_PROXIES` range: a
/// client calling directly writes that header itself. When absent, `Host` is used (proxies like Caddy pass
/// `Host` through unchanged).
#[derive(Debug, Clone)]
pub(crate) struct ForwardedHost(pub(crate) String);

const X_FORWARDED_HOST: HeaderName = HeaderName::from_static("x-forwarded-host");

impl ClientAddress {
    /// `header`: name already checked when the configuration was read (`HttpConfig::client_ip_header`).
    pub(super) fn new(
        header: Option<&str>,
        trusted_proxies: usize,
        trusted_ranges: Vec<IpRange>,
    ) -> Self {
        let header = header.and_then(|name| HeaderName::try_from(name).ok());
        ClientAddress { header, trusted_proxies: trusted_proxies.max(1), trusted_ranges }
    }

    fn is_trusted(&self, address: IpAddr) -> bool {
        self.trusted_ranges.iter().any(|range| range.contains(address))
    }

    /// The domain name the trusted proxy forwarded (`Forwarded: host=...`, then `X-Forwarded-Host`); `None`
    /// when the connection does not come from a trusted proxy range or there is no header. Takes the last
    /// value: written by the nearest (trusted) proxy.
    pub(super) fn forwarded_host(
        &self,
        headers: &HeaderMap,
        connection: Option<IpAddr>,
    ) -> Option<String> {
        let connection = connection.map(|ip| ip.to_canonical());
        if self.trusted_ranges.is_empty() || !connection.is_some_and(|ip| self.is_trusted(ip)) {
            return None;
        }
        let forwarded = elements(headers, &header::FORWARDED)
            .last()
            .and_then(|element| pairs(element).find(|(key, _)| key.eq_ignore_ascii_case(b"host")))
            .map(|(_, host)| host);
        // `host=` không đọc được (byte ngoài ASCII) thì hỏi `X-Forwarded-Host`, như khi không có nó: proxy chỉ ghi header kia
        // có thể đã chuyển nguyên `Forwarded` của client. Trong MỘT header thì không lùi về phần tử bên trái (client viết).
        let host = forwarded
            .and_then(ascii)
            .or_else(|| elements(headers, &X_FORWARDED_HOST).last().and_then(ascii))?;
        Some(host.trim_matches('"').to_owned()).filter(|host| !host.is_empty())
    }

    /// Which part of a request with `headers`, arriving from connection address `connection`, names the client.
    fn choose<'h>(&self, headers: &'h HeaderMap, connection: Option<IpAddr>) -> Choice<'h> {
        let Some(name) = &self.header else {
            return Choice::Direct;
        };
        // Có dải proxy: kết nối không đến từ proxy tin cậy thì header là do client tự viết.
        if !self.trusted_ranges.is_empty() && !connection.is_some_and(|ip| self.is_trusted(ip)) {
            return Choice::Direct;
        }
        // Mọi dòng của header, nối theo thứ tự thành một danh sách. `Forwarded` (RFC 7239): giá trị `for=` của mỗi
        // phần tử, như `X-Forwarded-For` mang địa chỉ.
        let forwarded = name == header::FORWARDED;
        let entries: Vec<&str> = elements(headers, name)
            .map(|element| if forwarded { forwarded_for(element) } else { readable(element) })
            .filter(|entry| !entry.is_empty())
            .collect();
        if entries.is_empty() {
            return Choice::ProxyConnection;
        }
        let chosen = if self.trusted_ranges.is_empty() {
            entries[entries.len().saturating_sub(self.trusted_proxies)]
        } else {
            // Từ phải sang: bỏ qua proxy tin cậy, dừng ở địa chỉ đầu tiên không thuộc dải (hay
            // không đọc được — phần trước nó không đáng tin). Toàn proxy tin cậy: phần tử đầu.
            entries
                .iter()
                .rev()
                .copied()
                .find(|entry| !parse_address(entry).is_some_and(|ip| self.is_trusted(ip)))
                .unwrap_or(entries[0])
        };
        Choice::Entry(chosen)
    }

    /// The client address of a request with `headers`, arriving on connection `connection`.
    pub(super) fn resolve(
        &self,
        headers: &HeaderMap,
        connection: Option<IpAddr>,
    ) -> Option<IpAddr> {
        let connection = connection.map(|ip| ip.to_canonical());
        match self.choose(headers, connection) {
            Choice::Direct | Choice::ProxyConnection => connection,
            Choice::Entry(chosen) => match parse_address(chosen) {
                Some(address) => Some(address.to_canonical()),
                // Proxy cố ý ẩn client (`unknown`, `_obfuscated` của RFC 7239): không phải lỗi cấu hình, không cảnh báo.
                None if chosen == "unknown" || chosen.starts_with('_') => connection,
                None => {
                    // Giá trị do client gửi được: chỉ ghi phần đầu, không để log phình theo header.
                    let shown: String = chosen.chars().take(64).collect();
                    tracing::warn!(
                        header = self.header.as_ref().map_or("", HeaderName::as_str),
                        value = %shown,
                        "cannot read the client address from the configured header; using the connection address"
                    );
                    connection
                }
            },
        }
    }

    /// The client's source port, for a request with `headers` arriving on connection `connection`. The connection's
    /// port when the client connected directly (no proxy header configured, or a connection from outside the trusted
    /// proxy ranges). Behind proxies, the port of the very header element that gave the address ([`resolve`](
    /// Self::resolve)), so the same trust rule picks both: `Forwarded: for="203.0.113.9:4711"` (with
    /// `AUTOXIDE_HTTP_CLIENT_IP_HEADER=Forwarded`) or an `X-Forwarded-For` element `203.0.113.9:4711`; `None` when that
    /// element has no port.
    pub(super) fn resolve_port(
        &self,
        headers: &HeaderMap,
        connection: Option<SocketAddr>,
    ) -> Option<u16> {
        let connection_ip = connection.map(|address| address.ip().to_canonical());
        match self.choose(headers, connection_ip) {
            Choice::Direct => connection.map(|address| address.port()),
            Choice::ProxyConnection => None,
            Choice::Entry(chosen) => {
                chosen.parse::<SocketAddr>().ok().map(|address| address.port())
            }
        }
    }
}

/// The part of a request that names the client ([`ClientAddress::choose`]).
enum Choice<'h> {
    /// The connection itself: no proxy header is configured, or the connection is not from a trusted proxy range.
    Direct,
    /// The connection, which is a proxy, but its header names nobody.
    ProxyConnection,
    /// The chosen element of the configured header.
    Entry(&'h str),
}

/// `text` split at `separator`, left to right; with `quotes`, one inside a quoted string does not split.
// Quét từ PHẢI sang: phần bên phải do proxy tin cậy viết nên đúng cú pháp, phần bên trái có thể do client viết. Quét từ
// trái thì một dấu ngoặc kép client không đóng nuốt luôn phần tử của proxy. Ngoặc kép có `\` đứng trước (số lẻ) là chữ
// trong chuỗi, không phải đầu chuỗi (RFC 9110, `quoted-pair`).
fn split_list(text: &[u8], separator: u8, quotes: bool) -> impl Iterator<Item = &[u8]> {
    let mut parts = Vec::new();
    let mut end = text.len();
    let mut quoted = false;
    for (at, byte) in text.iter().enumerate().rev() {
        if quotes && *byte == b'"' {
            let escapes = text[..at].iter().rev().take_while(|byte| **byte == b'\\').count();
            quoted = !quoted || escapes % 2 == 1;
        } else if *byte == separator && !quoted {
            parts.push(&text[at + 1..end]);
            end = at;
        }
    }
    parts.push(&text[..end]);
    parts.into_iter().rev()
}

/// The elements of a list header: every line, in order, split at `,`; empty ones left out. Only `Forwarded` has quoted
/// strings.
// Tách trên BYTE, không qua `to_str`: client gửi được byte ngoài ASCII, và proxy nối phần của nó vào cùng dòng. Đọc cả
// dòng thành chữ thì một byte lạ của client làm mất luôn phần tử của proxy.
fn elements<'h>(headers: &'h HeaderMap, name: &HeaderName) -> impl Iterator<Item = &'h [u8]> {
    let quotes = name == header::FORWARDED;
    headers
        .get_all(name)
        .iter()
        .flat_map(move |line| split_list(line.as_bytes(), b',', quotes))
        .map(<[u8]>::trim_ascii)
        .filter(|element| !element.is_empty())
}

/// The `key=value` pairs of one `Forwarded` element (RFC 7239), values still quoted.
fn pairs(element: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    split_list(element, b';', true).filter_map(|pair| {
        let equals = pair.iter().position(|byte| *byte == b'=')?;
        Some((pair[..equals].trim_ascii(), pair[equals + 1..].trim_ascii()))
    })
}

/// `bytes` as text when it is ASCII.
fn ascii(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes).ok().filter(|text| text.is_ascii())
}

/// What stands for an element that is not ASCII: it is no address, so it still counts, stops the walk, and choosing it
/// gives the connection address with a warning, like any other unreadable value.
const NOT_ASCII: &str = "(not ASCII)";

/// An element as text; [`NOT_ASCII`] when it is not.
fn readable(element: &[u8]) -> &str {
    ascii(element).unwrap_or(NOT_ASCII)
}

/// The `for=` value of one `Forwarded` element (RFC 7239), unquoted, `[…]` of a portless IPv6 address removed;
/// `_missing` (an unreadable entry) when the element has none or an empty one, so the element still counts and stops the walk.
fn forwarded_for(element: &[u8]) -> &str {
    // Chỉ giá trị `for=` phải đọc được: proxy chép `Host` của client vào `host=` của chính phần tử nó ghi.
    let value =
        pairs(element).find(|(key, _)| key.eq_ignore_ascii_case(b"for")).map(|(_, value)| {
            let value = readable(value).trim_matches('"');
            value.strip_prefix('[').and_then(|inner| inner.strip_suffix(']')).unwrap_or(value)
        });
    // Phần tử không có `for=` vẫn là một phần tử (đếm proxy không lệch) và không đọc được (dừng ở đó, như giá trị rác
    // của `X-Forwarded-For`): bỏ nó đi thì phần tử bên trái — có thể do client viết — thành phần tử được chọn.
    value.filter(|value| !value.is_empty()).unwrap_or("_missing")
}

/// An IP address in a proxy header: `203.0.113.9`, `203.0.113.9:4711`, `2001:db8::1`
/// or `[2001:db8::1]:4711` (some load balancers append the port).
pub(super) fn parse_address(text: &str) -> Option<IpAddr> {
    text.parse::<IpAddr>()
        .ok()
        .or_else(|| text.parse::<SocketAddr>().ok().map(|address| address.ip()))
}

/// HTTP/2 names the host in `:authority` (the request's URI) and usually sends no `Host`: writes the header from it
/// (RFC 9113 §8.3.1), so that everything choosing by `Host` — the tenant of a domain — works the same as over HTTP/1.1.
/// A `Host` the client sent is kept.
fn name_host(request: &mut Request) {
    if request.headers().contains_key(header::HOST) {
        return;
    }
    let Some(authority) = request.uri().authority() else {
        return;
    };
    // Không chép cả authority: nó có thể mang `user:password@`.
    let host = match authority.port_u16() {
        Some(port) => format!("{}:{port}", authority.host()),
        None => authority.host().to_owned(),
    };
    if let Ok(value) = HeaderValue::from_str(&host) {
        request.headers_mut().insert(header::HOST, value);
    }
}

/// HTTP layer: resolves the client address once per request and attaches it to the extensions.
pub(super) async fn attach(
    resolver: Arc<ClientAddress>,
    mut request: Request,
    next: Next,
) -> Response {
    name_host(&mut request);
    let socket = request.extensions().get::<ConnectInfo<SocketAddr>>().map(|info| info.0);
    let connection = socket.map(|socket| socket.ip());
    let address = resolver.resolve(request.headers(), connection);
    request.extensions_mut().insert(ClientIp(address));
    if let Some(host) = resolver.forwarded_host(request.headers(), connection) {
        request.extensions_mut().insert(ForwardedHost(host));
    }
    // Nguồn request cho event ghi trong lúc xử lý (`Outbox::record`): id (lớp request id ngoài lớp này đã đặt), IP vừa
    // giải, cổng nguồn. REST, GraphQL và MCP đều đi qua đây.
    let request_id = request
        .headers()
        .get(super::request_id::REQUEST_ID_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let port = resolver.resolve_port(request.headers(), socket);
    let origin = crate::event::RequestOrigin::new(request_id, address, port);
    let mut response = crate::event::origin::scope(origin, next.run(request)).await;
    if !resolver.trusted_ranges.is_empty() {
        // Có proxy tin cậy thì tên miền chuyển tiếp có thể chọn khách thay cho `Host`: một CDN phía trước lưu đọc công khai
        // theo `Host` sẽ đưa nội dung của khách này cho người hỏi khách khác nếu không biết response đổi theo các header
        // đó — kể cả response của request không mang header (cache sẽ trả nó cho request có header).
        response
            .headers_mut()
            .append(header::VARY, HeaderValue::from_static("forwarded, x-forwarded-host"));
    }
    response
}

/// Network information about the caller. A handler gets it by declaring `client: ClientInfo`; it never fails.
///
/// Do not store the raw `ip`: hash it first (see `autoxide_kernel::http::ip_hash` when available).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ClientInfo {
    /// The address resolved according to the number of trusted proxies; `None` when unknown (e.g. a request
    /// that did not come through a socket, in tests).
    pub ip: Option<IpAddr>,
    pub user_agent: Option<String>,
    /// The `Origin` header (sent by browsers when calling from another page or submitting a form).
    pub origin: Option<String>,
    pub referer: Option<String>,
}

impl ClientInfo {
    /// A caller known only by its address (no `User-Agent`, `Origin` or `Referer`).
    pub const fn from_ip(ip: IpAddr) -> Self {
        ClientInfo { ip: Some(ip), user_agent: None, origin: None, referer: None }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ClientInfo {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let text = |name: header::HeaderName| {
            parts.headers.get(name).and_then(|value| value.to_str().ok()).map(|value| {
                let value = value.trim();
                // Cắt theo ký tự (không cắt giữa một ký tự nhiều byte).
                value
                    .char_indices()
                    .nth(MAX_TEXT)
                    .map_or(value, |(end, _)| &value[..end])
                    .to_owned()
            })
        };
        let ip = match parts.extensions.get::<ClientIp>() {
            Some(resolved) => resolved.0,
            // Router không đi qua lớp `attach` (vd test dựng router riêng): địa chỉ kết nối.
            None => parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|info| info.0.ip().to_canonical()),
        };
        Ok(ClientInfo {
            ip,
            user_agent: text(header::USER_AGENT),
            origin: text(header::ORIGIN),
            referer: text(header::REFERER),
        })
    }
}

#[cfg(test)]
mod tests;
