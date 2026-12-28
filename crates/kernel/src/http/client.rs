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
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn headers(lines: &[&str]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for line in lines {
            map.append("x-forwarded-for", HeaderValue::from_str(line).unwrap());
        }
        map
    }

    fn proxies(count: usize) -> ClientAddress {
        ClientAddress::new(Some("x-forwarded-for"), count, Vec::new())
    }

    #[test]
    fn khong_cau_hinh_header_thi_dung_dia_chi_ket_noi() {
        let direct = ClientAddress::new(None, 1, Vec::new());
        assert_eq!(
            direct.resolve(&headers(&["1.2.3.4"]), Some(ip("10.0.0.1"))),
            Some(ip("10.0.0.1"))
        );
    }

    #[test]
    fn mot_proxy_lay_phan_tu_cuoi_hai_proxy_lay_ke_cuoi() {
        let connection = Some(ip("10.0.0.1"));
        let list = headers(&["198.51.100.66, 203.0.113.9, 192.0.2.50"]);
        assert_eq!(proxies(1).resolve(&list, connection), Some(ip("192.0.2.50")));
        assert_eq!(proxies(2).resolve(&list, connection), Some(ip("203.0.113.9")));
        // Danh sách ngắn hơn số proxy: phần tử đầu.
        assert_eq!(proxies(5).resolve(&list, connection), Some(ip("198.51.100.66")));
        // Không có header: địa chỉ kết nối.
        assert_eq!(proxies(2).resolve(&HeaderMap::new(), connection), connection);
    }

    #[test]
    fn nhieu_dong_header_gop_thanh_mot_danh_sach() {
        // Client tự gửi một dòng giả, proxy thêm dòng mới: dòng của proxy ở cuối.
        let forged = headers(&["1.2.3.4", "203.0.113.10"]);
        assert_eq!(proxies(1).resolve(&forged, None), Some(ip("203.0.113.10")));
        let split = headers(&["1.2.3.4, 198.51.100.7", "203.0.113.10"]);
        assert_eq!(proxies(2).resolve(&split, None), Some(ip("198.51.100.7")));
    }

    #[test]
    fn gia_tri_khong_phai_ip_thi_dung_dia_chi_ket_noi() {
        let connection = Some(ip("10.0.0.1"));
        assert_eq!(proxies(1).resolve(&headers(&["unknown"]), connection), connection);
        assert_eq!(
            proxies(1).resolve(&headers(&["203.0.113.9:4711"]), connection),
            Some(ip("203.0.113.9"))
        );
        assert_eq!(
            proxies(1).resolve(&headers(&["[2001:db8::1]:4711"]), connection),
            Some(ip("2001:db8::1"))
        );
    }

    fn raw(name: HeaderName, lines: &[&[u8]]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for line in lines {
            map.append(name.clone(), HeaderValue::from_bytes(line).unwrap());
        }
        map
    }

    // Phần tử client gửi mang byte ngoài ASCII không kéo theo phần tử proxy nối vào cùng dòng.
    #[test]
    fn byte_ngoai_ascii_chi_hong_dung_phan_tu_do() {
        let website = Some(ip("10.0.0.5"));
        let client = Some(ip("203.0.113.9"));
        let list = |lines: &[&[u8]]| raw(HeaderName::from_static("x-forwarded-for"), lines);
        for resolver in [proxies(1), ranges("10.0.0.0/8")] {
            let forged = list(&[b"\xff, 203.0.113.9:4711"]);
            assert_eq!(resolver.resolve(&forged, website), client);
            let port = resolver.resolve_port(&forged, Some("10.0.0.5:80".parse().unwrap()));
            assert_eq!(port, Some(4711));
            assert_eq!(resolver.resolve(&list(&[b"\xff", b"203.0.113.9"]), website), client);
            // Chính phần tử được chọn không đọc được: địa chỉ kết nối (có cảnh báo), không lùi về phần tử bên trái —
            // client viết được nó.
            assert_eq!(resolver.resolve(&list(&[b"6.6.6.6, \xff"]), website), website);
            assert_eq!(
                resolver.resolve(&list(&[b"6.6.6.6", "\u{e9}".as_bytes()]), website),
                website
            );
        }
        // Phần tử hỏng vẫn là một phần tử: đếm hai proxy không lệch.
        assert_eq!(proxies(2).resolve(&list(&[b"6.6.6.6, \xff, 10.0.0.7"]), website), website);
        assert_eq!(proxies(2).resolve(&list(&[b"\xff, 203.0.113.9, 10.0.0.7"]), website), client);

        // `Forwarded`: proxy chép `Host` của client vào chính phần tử của nó; `for=` bên cạnh vẫn đọc được.
        let mut forwarded = ranges("10.0.0.0/8");
        forwarded.header = Some(header::FORWARDED);
        for line in [
            b"for=\xff, for=203.0.113.9;proto=https".as_slice(),
            b"for=6.6.6.6, for=203.0.113.9;host=\"\xff\"",
        ] {
            assert_eq!(forwarded.resolve(&raw(header::FORWARDED, &[line]), website), client);
        }
        let unreadable = raw(header::FORWARDED, &[b"for=6.6.6.6, for=\"\xff\""]);
        assert_eq!(forwarded.resolve(&unreadable, website), website);
    }

    #[test]
    fn ten_mien_chuyen_tiep_bo_qua_byte_la_cua_client() {
        let resolver = ranges("10.0.0.0/8");
        let proxy = Some(ip("10.0.0.5"));
        let host = HeaderName::from_static("x-forwarded-host");
        let found = |map: &HeaderMap| resolver.forwarded_host(map, proxy);
        let forged = raw(host.clone(), &[b"\xff, shop.example"]);
        assert_eq!(found(&forged).as_deref(), Some("shop.example"));
        let forged = raw(header::FORWARDED, &[b"host=\xff, for=\xff;host=shop.example"]);
        assert_eq!(found(&forged).as_deref(), Some("shop.example"));
        // Tên miền proxy gần nhất ghi không đọc được: không có tên miền nào, không lùi về giá trị client viết.
        assert_eq!(found(&raw(host.clone(), &[b"forged.example, \xff"])), None);
        // Proxy chỉ ghi `X-Forwarded-Host`, `Forwarded` là của client: `host=` không đọc được không che header kia.
        let mut both = raw(host, &[b"shop.example"]);
        both.append(header::FORWARDED, HeaderValue::from_bytes(b"for=1.2.3.4;host=\xff").unwrap());
        assert_eq!(found(&both).as_deref(), Some("shop.example"));
        // Dấu ngăn trong ngoặc kép là chữ của giá trị.
        let quoted = raw(
            header::FORWARDED,
            &[b"for=1.2.3.4;by=\"a;host=forged.example\";host=shop.example"],
        );
        assert_eq!(found(&quoted).as_deref(), Some("shop.example"));
    }

    // Proxy chép `Host` của client vào ngoặc kép của phần tử nó ghi: `,` và `;` trong đó không mở phần tử hay cặp mới. Dấu
    // ngoặc kép client không đóng, ở bên trái, không nuốt phần tử của proxy.
    #[test]
    fn ngoac_kep_trong_forwarded_khong_chon_duoc_dia_chi() {
        let website = Some(ip("10.0.0.5"));
        let client = Some(ip("203.0.113.9"));
        let mut by_range = ranges("10.0.0.0/8");
        by_range.header = Some(header::FORWARDED);
        let mut by_count = proxies(1);
        by_count.header = Some(header::FORWARDED);
        for resolver in [&by_range, &by_count] {
            for line in [
                b"for=203.0.113.9;host=\"x,for=6.6.6.6\"".as_slice(),
                b"host=\"x;for=6.6.6.6;y=\";for=203.0.113.9",
                b"for=203.0.113.9;host=\"x\\\",for=6.6.6.6;y=\\\"\"",
                b"for=\"6.6.6.6, for=203.0.113.9",
                b"for=6.6.6.6;x=\", for=203.0.113.9;host=\"a\"",
                b"for=6.6.6.6;x=\"\\, for=\"203.0.113.9\"",
            ] {
                let found = resolver.resolve(&raw(header::FORWARDED, &[line]), website);
                assert_eq!(found, client, "{}", String::from_utf8_lossy(line));
            }
            // `for=` rỗng của proxy: vẫn là phần tử được chọn, không lùi về phần tử bên trái.
            for line in [b"for=6.6.6.6, for=\"\"".as_slice(), b"for=6.6.6.6, for="] {
                let found = resolver.resolve(&raw(header::FORWARDED, &[line]), website);
                assert_eq!(found, website, "{}", String::from_utf8_lossy(line));
            }
        }
    }

    #[tokio::test]
    async fn client_info_doc_header_va_cat_bot() {
        let long = "a".repeat(5000);
        let request = axum::http::Request::builder()
            .header(header::USER_AGENT, long.as_str())
            .header(header::ORIGIN, "https://example.com")
            .body(())
            .unwrap();
        let (mut parts, ()) = request.into_parts();
        parts.extensions.insert(ClientIp(Some(ip("203.0.113.9"))));
        let info = ClientInfo::from_request_parts(&mut parts, &()).await.unwrap();
        assert_eq!(info.ip, Some(ip("203.0.113.9")));
        assert_eq!(info.user_agent.unwrap().len(), MAX_TEXT);
        assert_eq!(info.origin.as_deref(), Some("https://example.com"));
        assert_eq!(info.referer, None);
    }

    fn ranges(list: &str) -> ClientAddress {
        let source = crate::config::ConfigSource::from_pairs([
            ("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For"),
            ("AUTOXIDE_HTTP_TRUSTED_PROXIES", list),
        ]);
        let mut reader = crate::config::ConfigReader::new(&source);
        let config = crate::config::HttpConfig::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        ClientAddress::new(
            config.client_ip_header.as_deref(),
            config.trusted_proxy_count,
            config.trusted_proxies,
        )
    }

    #[test]
    fn dai_proxy_bo_qua_proxy_tin_cay_tu_phai_sang() {
        // CDN (198.51.100.0/24) → website (10.0.0.5) → API.
        let resolver = ranges("198.51.100.0/24, 10.0.0.5");
        let website = Some(ip("10.0.0.5"));
        let via_cdn = headers(&["6.6.6.6, 203.0.113.9, 198.51.100.20"]);
        assert_eq!(resolver.resolve(&via_cdn, website), Some(ip("203.0.113.9")));
        // Trình duyệt gọi thẳng website, bỏ qua CDN: vẫn là địa chỉ trình duyệt — đếm proxy
        // (N = 2) sẽ lấy địa chỉ giả `6.6.6.6`.
        let direct = headers(&["6.6.6.6, 203.0.113.9"]);
        assert_eq!(resolver.resolve(&direct, website), Some(ip("203.0.113.9")));
        assert_eq!(proxies(2).resolve(&direct, website), Some(ip("6.6.6.6")));
        // Kết nối không đến từ proxy tin cậy: header bị bỏ qua.
        let stranger = Some(ip("203.0.113.50"));
        assert_eq!(resolver.resolve(&via_cdn, stranger), stranger);
        assert_eq!(resolver.resolve(&via_cdn, None), None);
        // Toàn proxy tin cậy: phần tử đầu. Không có header: địa chỉ kết nối.
        assert_eq!(
            resolver.resolve(&headers(&["198.51.100.1, 10.0.0.5"]), website),
            Some(ip("198.51.100.1"))
        );
        assert_eq!(resolver.resolve(&HeaderMap::new(), website), website);
        // Giá trị không đọc được ngay sau proxy tin cậy: dừng ở đó, dùng địa chỉ kết nối.
        assert_eq!(resolver.resolve(&headers(&["203.0.113.9, unknown"]), website), website);
        // Kết nối IPv4 viết dạng IPv6 (socket hai giao thức) vẫn được nhận ra.
        assert_eq!(
            resolver.resolve(&via_cdn, Some(ip("::ffff:10.0.0.5"))),
            Some(ip("203.0.113.9"))
        );
    }

    #[test]
    fn ten_mien_chuyen_tiep_chi_tin_proxy_trong_dai() {
        let resolver = ranges("10.0.0.0/8");
        let proxy = Some(ip("10.0.0.5"));
        let mut map = HeaderMap::new();
        map.append("x-forwarded-host", HeaderValue::from_static("forged.example, shop.example"));
        assert_eq!(resolver.forwarded_host(&map, proxy).as_deref(), Some("shop.example"));
        // `Forwarded` (RFC 7239) đứng trước `X-Forwarded-Host`.
        map.append(
            header::FORWARDED,
            HeaderValue::from_static("for=203.0.113.9;host=\"Shop.Test\";proto=https"),
        );
        assert_eq!(resolver.forwarded_host(&map, proxy).as_deref(), Some("Shop.Test"));
        // Kết nối không từ proxy tin cậy, hay chỉ cấu hình đếm proxy: bỏ qua header.
        assert_eq!(resolver.forwarded_host(&map, Some(ip("203.0.113.50"))), None);
        assert_eq!(resolver.forwarded_host(&map, None), None);
        assert_eq!(proxies(1).forwarded_host(&map, proxy), None);
        assert_eq!(resolver.forwarded_host(&HeaderMap::new(), proxy), None);
    }

    // Có proxy tin cậy (tên miền chuyển tiếp chọn được khách): mọi response nói rõ nó đổi theo các header đó (`Vary`),
    // để cache phía trước không lưu nội dung của khách này dưới tên miền của khách khác; không cấu hình proxy tin cậy
    // thì không thêm.
    #[tokio::test]
    async fn ten_mien_chuyen_tiep_them_vary() {
        use tower::ServiceExt as _;
        let router = |resolver: ClientAddress| {
            let resolver = Arc::new(resolver);
            axum::Router::new().route("/", axum::routing::get(|| async { "ok" })).layer(
                axum::middleware::from_fn(move |request: Request, next: Next| {
                    attach(resolver.clone(), request, next)
                }),
            )
        };
        let vary = Some("forwarded, x-forwarded-host");
        for (app, peer, vary) in [
            (router(ranges("10.0.0.0/8")), "10.0.0.5", vary),
            (router(ranges("10.0.0.0/8")), "203.0.113.50", vary),
            (router(proxies(1)), "10.0.0.5", None),
        ] {
            let mut request = Request::builder()
                .uri("/")
                .header("x-forwarded-host", "shop-b.example")
                .body(axum::body::Body::empty())
                .unwrap();
            let address: SocketAddr = format!("{peer}:4711").parse().unwrap();
            request.extensions_mut().insert(ConnectInfo(address));
            let response = app.oneshot(request).await.unwrap();
            let got = response.headers().get(header::VARY).map(|value| value.to_str().unwrap());
            assert_eq!(got, vary, "{peer}");
        }
    }

    #[test]
    fn http2_lay_host_tu_authority() {
        let host = |uri: &str, sent: Option<&str>| {
            let mut builder = Request::builder().uri(uri);
            if let Some(sent) = sent {
                builder = builder.header(header::HOST, sent);
            }
            let mut request = builder.body(axum::body::Body::empty()).unwrap();
            name_host(&mut request);
            request.headers().get(header::HOST).map(|value| value.to_str().unwrap().to_owned())
        };
        assert_eq!(host("https://shop.test/x", None).as_deref(), Some("shop.test"));
        assert_eq!(host("https://shop.test:8443/x", None).as_deref(), Some("shop.test:8443"));
        assert_eq!(host("https://a:b@shop.test/x", None).as_deref(), Some("shop.test"));
        assert_eq!(host("https://shop.test/x", Some("other.test")).as_deref(), Some("other.test"));
        assert_eq!(host("/x", None), None);
    }

    #[test]
    fn cong_nguon_cung_phan_tu_voi_dia_chi() {
        let socket = |text: &str| Some(text.parse::<SocketAddr>().unwrap());
        let proxy = socket("10.0.0.5:80");
        // Nối thẳng (không cấu hình header): cổng của kết nối.
        let direct = ClientAddress::new(None, 1, Vec::new());
        assert_eq!(direct.resolve_port(&HeaderMap::new(), socket("203.0.113.9:4711")), Some(4711));
        assert_eq!(direct.resolve_port(&HeaderMap::new(), None), None);

        // `X-Forwarded-For` sau dải proxy: cổng của đúng phần tử cho ra địa chỉ; phần tử đó không có cổng thì không có.
        let resolver = ranges("10.0.0.0/8");
        let with_port = headers(&["6.6.6.6:1, 203.0.113.9:5000"]);
        assert_eq!(resolver.resolve(&with_port, Some(ip("10.0.0.5"))), Some(ip("203.0.113.9")));
        assert_eq!(resolver.resolve_port(&with_port, proxy), Some(5000));
        // Client tự viết `ip:port` bên trái, proxy chỉ thêm địa chỉ: không lấy cổng của phần tử client viết.
        let forged = headers(&["203.0.113.9:1, 203.0.113.9"]);
        assert_eq!(resolver.resolve_port(&forged, proxy), None);
        // `Forwarded` không phải header đã cấu hình: bị bỏ qua dù nêu đúng client (proxy có thể chuyển nguyên nó).
        let mut ignored = headers(&["203.0.113.9"]);
        ignored.append(header::FORWARDED, HeaderValue::from_static("for=\"203.0.113.9:1\""));
        assert_eq!(resolver.resolve_port(&ignored, proxy), None);
        // Không có header: kết nối là proxy, không có cổng client.
        assert_eq!(resolver.resolve_port(&HeaderMap::new(), proxy), None);
        // Kết nối ngoài dải proxy: client nối thẳng, cổng của kết nối (header do client tự viết bị bỏ qua).
        assert_eq!(resolver.resolve_port(&with_port, socket("203.0.113.50:6000")), Some(6000));
        // Đếm proxy: cùng phần tử đã chọn địa chỉ.
        assert_eq!(proxies(1).resolve_port(&with_port, proxy), Some(5000));
    }

    #[test]
    fn header_forwarded_cho_dia_chi_va_cong() {
        let source = crate::config::ConfigSource::from_pairs([
            ("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "Forwarded"),
            ("AUTOXIDE_HTTP_TRUSTED_PROXIES", "10.0.0.0/8"),
        ]);
        let mut reader = crate::config::ConfigReader::new(&source);
        let config = crate::config::HttpConfig::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let resolver = ClientAddress::new(
            config.client_ip_header.as_deref(),
            config.trusted_proxy_count,
            config.trusted_proxies,
        );
        let proxy = Some("10.0.0.5:80".parse::<SocketAddr>().unwrap());
        let forwarded = |value: &'static str| {
            let mut map = HeaderMap::new();
            map.append(header::FORWARDED, HeaderValue::from_static(value));
            map
        };
        // Phần tử giả của client bên trái bị bỏ: proxy tin cậy (10.0.0.7) thêm phần tử thật bên phải.
        let map =
            forwarded("for=\"6.6.6.6:1\", for=\"203.0.113.9:5000\";proto=https, for=10.0.0.7");
        assert_eq!(resolver.resolve(&map, Some(ip("10.0.0.5"))), Some(ip("203.0.113.9")));
        assert_eq!(resolver.resolve_port(&map, proxy), Some(5000));
        // Proxy ghi địa chỉ không kèm cổng: không đi tiếp sang trái tìm cổng client tự viết.
        let map = forwarded("for=\"203.0.113.9:1\", for=203.0.113.9");
        assert_eq!(resolver.resolve_port(&map, proxy), None);
        // IPv6 trong ngoặc vuông, có và không có cổng.
        let map = forwarded("for=\"[2001:db8::1]:4711\"");
        assert_eq!(resolver.resolve(&map, Some(ip("10.0.0.5"))), Some(ip("2001:db8::1")));
        assert_eq!(resolver.resolve_port(&map, proxy), Some(4711));
        let map = forwarded("for=\"[2001:db8::1]\"");
        assert_eq!(resolver.resolve(&map, Some(ip("10.0.0.5"))), Some(ip("2001:db8::1")));
        assert_eq!(resolver.resolve_port(&map, proxy), None);
        // Proxy gần nhất thêm phần tử không có `for=`: dừng ở đó (địa chỉ kết nối), không lấy phần tử client viết.
        let map = forwarded("for=\"198.51.100.1:7\", proto=https");
        assert_eq!(resolver.resolve(&map, Some(ip("10.0.0.5"))), Some(ip("10.0.0.5")));
        assert_eq!(resolver.resolve_port(&map, proxy), None);
        // Giá trị ẩn danh (`unknown`): dùng địa chỉ kết nối, không có cổng.
        let map = forwarded("for=unknown");
        assert_eq!(resolver.resolve(&map, Some(ip("10.0.0.5"))), Some(ip("10.0.0.5")));
        assert_eq!(resolver.resolve_port(&map, proxy), None);
    }

    // Lớp `attach` đặt nguồn request cho cả lượt xử lý: handler (và `Outbox::record` trong đó) thấy id, IP, cổng.
    #[tokio::test]
    async fn lop_client_dat_nguon_request() {
        use tower::ServiceExt as _;
        let resolver = Arc::new(ClientAddress::new(None, 1, Vec::new()));
        let app = axum::Router::new()
            .route(
                "/",
                axum::routing::get(|| async {
                    let origin = crate::event::origin::current().unwrap();
                    format!("{} {:?} {:?}", origin.request_id, origin.client_ip, origin.client_port)
                }),
            )
            .layer(axum::middleware::from_fn(move |request: Request, next: Next| {
                attach(resolver.clone(), request, next)
            }));
        let mut request = Request::builder()
            .uri("/")
            .header(super::super::request_id::REQUEST_ID_HEADER, "req-1")
            .body(axum::body::Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo("203.0.113.9:4711".parse::<SocketAddr>().unwrap()));
        let response = app.oneshot(request).await.unwrap();
        let body = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(&body[..], b"req-1 Some(203.0.113.9) Some(4711)");
    }

    #[test]
    fn ipv4_viet_dang_ipv6_thanh_ipv4() {
        let direct = ClientAddress::new(None, 1, Vec::new());
        assert_eq!(
            direct.resolve(&HeaderMap::new(), Some(ip("::ffff:203.0.113.9"))),
            Some(ip("203.0.113.9"))
        );
        let list = headers(&["::ffff:198.51.100.7"]);
        assert_eq!(proxies(1).resolve(&list, None), Some(ip("198.51.100.7")));
    }
}
