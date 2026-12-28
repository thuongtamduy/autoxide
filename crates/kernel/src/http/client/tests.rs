//! Tests of [`super`].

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
    assert_eq!(direct.resolve(&headers(&["1.2.3.4"]), Some(ip("10.0.0.1"))), Some(ip("10.0.0.1")));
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
        assert_eq!(resolver.resolve(&list(&[b"6.6.6.6", "\u{e9}".as_bytes()]), website), website);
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
    let quoted =
        raw(header::FORWARDED, &[b"for=1.2.3.4;by=\"a;host=forged.example\";host=shop.example"]);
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
    assert_eq!(resolver.resolve(&via_cdn, Some(ip("::ffff:10.0.0.5"))), Some(ip("203.0.113.9")));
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
    let map = forwarded("for=\"6.6.6.6:1\", for=\"203.0.113.9:5000\";proto=https, for=10.0.0.7");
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
    request.extensions_mut().insert(ConnectInfo("203.0.113.9:4711".parse::<SocketAddr>().unwrap()));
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
