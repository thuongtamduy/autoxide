//! Blocks outbound calls into internal networks (SSRF): when a user or tenant admin chooses an address
//! the server calls (webhook, OIDC issuer), without filtering the server becomes a probing tool and calls
//! services that are only open on the private network (e.g. the cloud provider's `169.254.169.254`, the
//! database, internal admin pages). Moved from `webhooks` (step 40) so every module uses one approach.
//!
//! Filtering happens in two places:
//! - when the address is received: an IP (or `localhost`) that is not public is rejected immediately
//!   ([`is_public_host`]) — reqwest does NOT call the resolver for a URL that is an IP, so a client without
//!   [`PublicPeer`] must run this check before every call;
//! - when calling: a domain name is resolved with [`PublicOnly`], dropping every non-public IP. Filtering at
//!   connect time (not at URL check time) also blocks "DNS rebinding" — a domain that returns a public IP
//!   at check time and then an internal IP at call time.
//! - when connecting: [`PublicPeer`] (a reqwest connector layer) checks the address the connection actually
//!   reached, so an IP literal that skipped the resolver is still refused before the request is sent.
//!
//! Protocols that do not go through reqwest (a tenant's SMTP…) use the same two steps: [`check_target_url`]
//! at save time, [`resolve_target`] right before connecting, then connect to EXACTLY the IP it returns.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};

use crate::error::FieldError;

/// A validated URL (reusing reqwest's type so modules need not declare the `url` library as well).
pub use reqwest::Url;

/// Whether `ip` is a public Internet address (not loopback, private network, link-local,
/// CGNAT, multicast, documentation-reserved or reserved).
pub(crate) fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || a == 0 // "mạng này"
        || (a == 100 && (64..128).contains(&b)) // CGNAT 100.64.0.0/10
        || (a == 192 && b == 0 && c == 0) // 192.0.0.0/24, dành cho giao thức
        || (a == 192 && b == 88 && c == 99) // 6to4 relay anycast 192.88.99.0/24
        || (a == 198 && (18..20).contains(&b)) // đo hiệu năng 198.18.0.0/15
        || a >= 240) // dự trữ 240.0.0.0/4
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    // IPv4 nằm trong IPv6 (`::ffff:a.b.c.d`, NAT64 `64:ff9b::a.b.c.d`): xét phần IPv4.
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    let segments = ip.segments();
    let embedded = |high: u16, low: u16| {
        let [a, b] = high.to_be_bytes();
        let [c, d] = low.to_be_bytes();
        Ipv4Addr::new(a, b, c, d)
    };
    // NAT64 `64:ff9b::/96` và IPv4-compatible `::a.b.c.d` (`::/96`, Linux định tuyến qua đường
    // hầm `sit0`): IPv4 ở 32 bit cuối.
    // SIIT `::ffff:0:a.b.c.d` (`::ffff:0:0/96`, RFC 6052 / 7915): bộ dịch trên mạng đưa tới chính IPv4 đó.
    if segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0]
        || segments[..6] == [0, 0, 0, 0, 0, 0]
        || segments[..6] == [0, 0, 0, 0, 0xffff, 0]
    {
        return !ip.is_unspecified()
            && !ip.is_loopback()
            && is_public_v4(embedded(segments[6], segments[7]));
    }
    // 6to4 `2002::/16`: IPv4 ở bit 16–47.
    if segments[0] == 0x2002 {
        return is_public_v4(embedded(segments[1], segments[2]));
    }
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || (segments[0] & 0xfe00) == 0xfc00 // unique local fc00::/7
        || (segments[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
        || (segments[0] & 0xffc0) == 0xfec0 // site-local fec0::/10 (bỏ rồi, vẫn có nơi dùng)
        || (segments[0] == 0x2001 && segments[1] == 0x0db8) // tài liệu 2001:db8::/32
        || (segments[0] == 0x2001 && segments[1] == 0) // Teredo 2001::/32
        || (segments[0] == 0x2001 && segments[1] == 2 && segments[2] == 0) // đo hiệu năng 2001:2::/48
        || segments[..4] == [0x100, 0, 0, 0] // chỉ để bỏ 100::/64
        || (segments[0] == 0x64 && segments[1] == 0xff9b && segments[2] == 1)) // NAT64 nội bộ 64:ff9b:1::/48
}

/// Host names that mean this machine only (`localhost`, `*.localhost`), known without resolving.
pub(crate) fn is_local_name(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost" || host.ends_with(".localhost")
}

/// The host of `url` is not known in advance to be internal: an IP must be public, a name must not be
/// `localhost` (other domain names are checked at send time, with [`PublicOnly`]).
pub fn is_public_host(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(is_public_host_name)
}

/// Like [`is_public_host`], for a bare host (`smtp.example.com`, `10.0.0.1`, `[::1]`).
pub(crate) fn is_public_host_name(host: &str) -> bool {
    // IPv6 trong URL nằm trong ngoặc vuông: `https://[::1]/`.
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<IpAddr>() {
        Ok(ip) => is_public(ip),
        Err(_) => !bare.is_empty() && !is_local_name(bare),
    }
}

/// Validates an address a user chose for the server to call, when SAVING (tenant configuration): it must
/// parse as a URL, the scheme must be in `schemes`, it must have a host, and — unless `allow_private` — the
/// host must not be known in advance to be internal (non-public IP, `localhost`). Other domain names are only
/// known at connect time: [`resolve_target`]. The error is an error of the `value` field (like the tenant
/// configuration validator).
pub fn check_target_url(
    raw: &str,
    schemes: &[&str],
    allow_private: bool,
) -> Result<Url, FieldError> {
    let invalid = || {
        FieldError::new(
            "value",
            "invalid",
            "must be an address such as `{example}`, with one of the schemes {schemes}",
        )
        .with_param("example", format!("{}://host.example", schemes.first().unwrap_or(&"https")))
        .with_param(
            "schemes",
            schemes.iter().map(|s| format!("`{s}`")).collect::<Vec<_>>().join(", "),
        )
    };
    let url = Url::parse(raw.trim()).map_err(|_| invalid())?;
    if !schemes.contains(&url.scheme()) {
        return Err(invalid());
    }
    let Some(host) = url.host_str().filter(|host| !host.is_empty()) else {
        return Err(invalid());
    };
    if !allow_private && !is_public_host_name(host) {
        return Err(FieldError::new(
            "value",
            "private_address",
            "must point to a server on the public Internet, not a private or local network",
        ));
    }
    Ok(url)
}

/// Resolves `host` (name or IP) right before connecting and keeps only public IPs (unless `allow_private`);
/// if no IP remains the error is [`PrivateAddress`]. The caller connects to exactly the returned addresses —
/// without resolving again — so a domain name cannot switch to an internal IP between the check and the call
/// (DNS rebinding).
pub async fn resolve_target(
    host: &str,
    port: u16,
    allow_private: bool,
) -> Result<Vec<SocketAddr>, std::io::Error> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if !allow_private && is_local_name(bare) {
        return Err(std::io::Error::other(PrivateAddress));
    }
    let found: Vec<SocketAddr> = tokio::net::lookup_host((bare, port))
        .await?
        .filter(|address| allow_private || is_public(address.ip()))
        .collect();
    if found.is_empty() {
        return Err(std::io::Error::other(PrivateAddress));
    }
    Ok(found)
}

/// Domain name resolver that returns only public IPs; if none remain it reports an error.
pub struct PublicOnly;

/// Error when a domain name points only into the private network — recognizable in reqwest's error chain.
#[derive(Debug)]
pub struct PrivateAddress;

impl std::fmt::Display for PrivateAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the host resolves only to private or local network addresses")
    }
}

impl std::error::Error for PrivateAddress {}

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            // Cổng 0: reqwest thay bằng cổng của URL.
            let found = resolve_target(&host, 0, false).await.map_err(|error| {
                // Giữ `PrivateAddress` là lỗi gốc: bên gọi nhận ra nó trong chuỗi lỗi.
                match error.into_inner() {
                    Some(inner) if inner.is::<PrivateAddress>() => {
                        Box::new(PrivateAddress) as Box<dyn std::error::Error + Send + Sync>
                    }
                    Some(inner) => inner,
                    None => Box::new(std::io::Error::other("lookup failed")),
                }
            })?;
            let addresses: Addrs = Box::new(found.into_iter());
            Ok(addresses)
        })
    }
}

/// Connector layer for a reqwest client ([`reqwest::ClientBuilder::connector_layer`]) that checks the
/// address the connection actually reached and drops it, with [`PrivateAddress`], before any request byte is
/// written when that address is not public. reqwest does not call the resolver for a URL whose host is an IP
/// literal (`http://127.0.0.1/`, `http://[::ffff:127.0.0.1]/`, `http://2130706433/`), so [`PublicOnly`] alone
/// lets those through; this layer applies the same policy ([`is_public`]) to every connection, name or IP.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PublicPeer;

impl<S> tower::Layer<S> for PublicPeer {
    type Service = PublicPeerService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        PublicPeerService { inner }
    }
}

/// The service [`PublicPeer`] wraps around reqwest's connector.
#[derive(Debug, Clone)]
pub(crate) struct PublicPeerService<S> {
    inner: S,
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

impl<S, Request> tower::Service<Request> for PublicPeerService<S>
where
    S: tower::Service<Request, Error = BoxError>,
    S::Response: hyper_util::client::legacy::connect::Connection,
    S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = BoxError;
    type Future =
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<S::Response, BoxError>> + Send>>;

    fn poll_ready(
        &mut self,
        context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), BoxError>> {
        self.inner.poll_ready(context)
    }

    fn call(&mut self, request: Request) -> Self::Future {
        let connecting = self.inner.call(request);
        Box::pin(async move {
            let connection = connecting.await?;
            // Kết nối đã mở nhưng chưa gửi byte nào của request: đọc địa chỉ thật (reqwest ghi `HttpInfo`
            // cho mọi kết nối TCP, kể cả qua TLS). Không đọc được thì coi như không public (đóng an toàn).
            let mut extensions = hyper::http::Extensions::new();
            hyper_util::client::legacy::connect::Connection::connected(&connection)
                .get_extras(&mut extensions);
            let peer = extensions
                .get::<hyper_util::client::legacy::connect::HttpInfo>()
                .map(|info| info.remote_addr().ip());
            match peer {
                Some(ip) if is_public(ip) => Ok(connection),
                // `connection` bị drop ở đây: kết nối đóng lại.
                _ => Err(Box::new(PrivateAddress) as BoxError),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chi_dia_chi_public_moi_duoc_goi() {
        let blocked = [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "192.0.2.10",
            "198.18.0.1",
            "240.0.0.1",
            "::1",
            "::",
            "fd00::1",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::a9fe:a9fe",
            // IPv4 nằm trong IPv6 theo các cách khác, và các dải nội bộ còn lại.
            "::a9fe:a9fe",
            "::7f00:1",
            "2002:a9fe:a9fe::1",
            "2002:7f00:1::",
            "64:ff9b:1::1",
            "fec0::1",
            "2001::1",
            "192.88.99.1",
            "::ffff:0:7f00:1",
            "::ffff:0:a9fe:a9fe",
            "2001:2::1",
            "100::1",
        ];
        for ip in blocked {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "93.184.216.34",
            "1.1.1.1",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
            "::808:808",
            "2002:808:808::1",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        assert!(is_local_name("localhost"));
        assert!(is_local_name("api.LOCALHOST."));
        assert!(!is_local_name("localhost.example.com"));
    }

    #[test]
    fn dia_chi_luu_phai_dung_scheme_va_khong_noi_bo() {
        let smtp = ["smtp", "smtps"];
        assert!(check_target_url("smtps://u:p@smtp.example.com:465", &smtp, false).is_ok());
        assert!(check_target_url("smtp://smtp.example.com?tls=required", &smtp, false).is_ok());
        for raw in ["http://smtp.example.com", "not a url", "smtp://", "file:///etc/passwd"] {
            let problem = check_target_url(raw, &smtp, false).unwrap_err();
            assert_eq!(problem.code, "invalid", "{raw}");
        }
        for raw in [
            "smtp://127.0.0.1:6379",
            "smtp://localhost:25",
            "smtps://[::1]:465",
            "smtp://169.254.169.254",
            "smtp://10.0.0.5:2525",
            "smtp://db.localhost",
        ] {
            let problem = check_target_url(raw, &smtp, false).unwrap_err();
            assert_eq!(problem.code, "private_address", "{raw}");
            assert!(check_target_url(raw, &smtp, true).is_ok(), "{raw}");
        }
    }

    #[tokio::test]
    async fn phan_giai_dich_chi_tra_ip_public() {
        for host in ["localhost", "127.0.0.1", "[::1]", "10.1.2.3"] {
            let error = resolve_target(host, 25, false).await.unwrap_err();
            assert!(error.into_inner().unwrap().is::<PrivateAddress>(), "{host}");
        }
        let found = resolve_target("127.0.0.1", 2525, true).await.unwrap();
        assert_eq!(found, vec!["127.0.0.1:2525".parse().unwrap()]);
        let public = resolve_target("93.184.216.34", 25, false).await.unwrap();
        assert_eq!(public, vec!["93.184.216.34:25".parse().unwrap()]);
    }

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    // Máy nghe ở `address`; đếm số byte request nhận được (0: không request nào tới được).
    async fn listening(address: &str) -> Option<(u16, std::sync::Arc<AtomicUsize>)> {
        use tokio::io::AsyncReadExt as _;
        // Máy không có IPv6 (`::1`): bỏ phần đó.
        let listener = tokio::net::TcpListener::bind(address).await.ok()?;
        let port = listener.local_addr().ok()?.port();
        let received = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = received.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let counter = counter.clone();
                tokio::spawn(async move {
                    let mut buffer = [0u8; 4096];
                    while let Ok(read) = stream.read(&mut buffer).await {
                        if read == 0 {
                            break;
                        }
                        counter.fetch_add(read, Ordering::SeqCst);
                    }
                });
            }
        });
        Some((port, received))
    }

    // Rà soát core 2026-12: địa chỉ khách chọn viết thẳng bằng IP nội bộ (resolver không chạy cho IP) vẫn bị chặn
    // ngay trong client, trước khi gửi byte nào của request — mọi cách viết IP mà trình phân tích URL nhận.
    #[tokio::test]
    async fn dia_chi_khach_chon_la_ip_noi_bo_bi_chan_khi_gui() {
        let tenant = crate::provider::http_client(
            Duration::from_secs(2),
            crate::provider::Target::TenantChosen { allow_private: false },
        )
        .unwrap();
        let (port, received) = listening("127.0.0.1:0").await.unwrap();
        for url in [
            format!("http://127.0.0.1:{port}/hook"),
            format!("http://[::ffff:127.0.0.1]:{port}/hook"),
            format!("http://2130706433:{port}/hook"),
            format!("http://0x7f.1:{port}/hook"),
            format!("http://0177.0.0.1:{port}/hook"),
            format!("http://localhost:{port}/hook"),
        ] {
            let request = tenant.post(&url).header("authorization", "Bearer secret").body("{}");
            assert_eq!(
                crate::provider::send(request, "test", "ssrf").await.unwrap_err(),
                crate::provider::Unreachable,
                "{url}"
            );
        }
        if let Some((port6, received6)) = listening("[::1]:0").await {
            let request = tenant.get(format!("http://[::1]:{port6}/hook"));
            assert_eq!(
                crate::provider::send(request, "test", "ssrf").await.unwrap_err(),
                crate::provider::Unreachable
            );
            assert_eq!(received6.load(Ordering::SeqCst), 0, "no byte reaches ::1");
        }
        // Dịch vụ metadata của cloud: không tới được (không có máy đó, hay có mà bị chặn) — đằng nào cũng lỗi.
        let request = tenant.get("http://169.254.169.254/latest/meta-data/");
        assert_eq!(
            crate::provider::send(request, "test", "ssrf").await.unwrap_err(),
            crate::provider::Unreachable
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(received.load(Ordering::SeqCst), 0, "no request byte reaches 127.0.0.1");

        // Đối chứng: cùng máy nghe, client cho phép mạng nội bộ thì request tới được.
        for target in [
            crate::provider::Target::Fixed,
            crate::provider::Target::TenantChosen { allow_private: true },
        ] {
            let client = crate::provider::http_client(Duration::from_millis(500), target).unwrap();
            let _ = crate::provider::send(
                client.get(format!("http://127.0.0.1:{port}/hook")),
                "test",
                "ssrf",
            )
            .await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(received.load(Ordering::SeqCst) > 0, "the control requests arrive");
    }

    #[tokio::test]
    async fn ten_mien_chi_tro_vao_may_nay_bi_tu_choi() {
        for host in ["localhost", "127.0.0.1"] {
            let error = PublicOnly.resolve(host.parse().unwrap()).await.err().unwrap();
            assert!(error.is::<PrivateAddress>(), "{host}: {error}");
        }
    }
}

// Thử phá bộ lọc SSRF: mọi cách viết một IPv4 nội bộ đều bị chặn.
#[cfg(test)]
mod properties {
    use super::*;
    use proptest::prelude::*;

    // IPv4 không public: lấy ngẫu nhiên trong các dải nội bộ hay gặp nhất.
    fn internal_v4() -> impl Strategy<Value = Ipv4Addr> {
        prop_oneof![
            any::<[u8; 3]>().prop_map(|[b, c, d]| Ipv4Addr::new(127, b, c, d)),
            any::<[u8; 3]>().prop_map(|[b, c, d]| Ipv4Addr::new(10, b, c, d)),
            (16u8..32, any::<[u8; 2]>()).prop_map(|(b, [c, d])| Ipv4Addr::new(172, b, c, d)),
            any::<[u8; 2]>().prop_map(|[c, d]| Ipv4Addr::new(192, 168, c, d)),
            any::<[u8; 2]>().prop_map(|[c, d]| Ipv4Addr::new(169, 254, c, d)),
            (64u8..128, any::<[u8; 2]>()).prop_map(|(b, [c, d])| Ipv4Addr::new(100, b, c, d)),
            any::<[u8; 3]>().prop_map(|[b, c, d]| Ipv4Addr::new(0, b, c, d)),
        ]
    }

    // Mọi cách nhúng một IPv4 vào IPv6 mà máy chủ Linux định tuyến tới chính IPv4 đó.
    fn embeddings(v4: Ipv4Addr) -> Vec<Ipv6Addr> {
        let [a, b, c, d] = v4.octets();
        let high = u16::from_be_bytes([a, b]);
        let low = u16::from_be_bytes([c, d]);
        vec![
            v4.to_ipv6_mapped(),
            Ipv6Addr::new(0, 0, 0, 0, 0, 0, high, low),
            Ipv6Addr::new(0, 0, 0, 0, 0xffff, 0, high, low),
            Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, high, low),
            Ipv6Addr::new(0x2002, high, low, 0, 0, 0, 0, 1),
        ]
    }

    proptest! {
        #[test]
        fn ipv4_noi_bo_bi_chan_o_moi_cach_viet(v4 in internal_v4()) {
            prop_assert!(!is_public(IpAddr::V4(v4)));
            for v6 in embeddings(v4) {
                prop_assert!(!is_public(IpAddr::V6(v6)), "{v6}");
                let url = format!("https://[{v6}]/hook");
                prop_assert!(check_target_url(&url, &["https"], false).is_err(), "{url}");
            }
            // Dạng số thập phân, bát phân, thập lục phân mà trình phân tích URL chuẩn hoá về IPv4.
            let number = u32::from(v4);
            let [a, b, c, d] = v4.octets();
            for host in [
                v4.to_string(),
                number.to_string(),
                format!("{number:#x}"),
                format!("0{a:o}.0{b:o}.0{c:o}.0{d:o}"),
                format!("{a}.{}", u32::from_be_bytes([0, b, c, d])),
            ] {
                let url = format!("http://{host}/hook");
                prop_assert!(check_target_url(&url, &["http"], false).is_err(), "{url}");
            }
        }

        #[test]
        fn ipv4_public_giu_nguyen_khi_nhung_vao_ipv6(raw in any::<u32>()) {
            let v4 = Ipv4Addr::from(raw);
            let public = is_public(IpAddr::V4(v4));
            prop_assert_eq!(is_public(IpAddr::V6(v4.to_ipv6_mapped())), public);
            prop_assert_eq!(is_public(IpAddr::V6(embeddings(v4)[3])), public);
        }

        #[test]
        fn url_bat_ky_khong_panic(raw in "\\PC{0,120}", allow in any::<bool>()) {
            if let Ok(url) = check_target_url(&raw, &["http", "https"], allow) {
                prop_assert!(allow || is_public_host(&url));
            }
        }
    }
}
