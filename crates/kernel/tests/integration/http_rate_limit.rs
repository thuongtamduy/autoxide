//! Rate limiting của lớp HTTP: quá giới hạn thì 429 kèm `Retry-After`, địa chỉ client sau proxy tin cậy, tắt thì
//! không giới hạn. Tách khỏi `http.rs` theo trách nhiệm.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;

use super::http::*;

/// Request GET `path` đến từ địa chỉ `client` (như khi đi qua socket thật).
fn from_client(path: &str, client: [u8; 4]) -> Request<Body> {
    let mut request = Request::builder().uri(path).body(Body::empty()).unwrap();
    let address = std::net::SocketAddr::from((client, 40000));
    request.extensions_mut().insert(axum::extract::ConnectInfo(address));
    request
}

#[tokio::test]
async fn qua_gioi_han_thi_429_kem_retry_after() {
    let mut config = default_config();
    config.rate_limit.per_minute = 60;
    config.rate_limit.burst = 2;
    let app = api_with(&config).router;

    // Header RateLimit (bản nháp IETF -12): chính sách `address` 2 request / 2 giây, còn lại giảm dần.
    for available in [1, 0] {
        let response = app
            .clone()
            .into_axum()
            .oneshot(from_client("/api/v1/notes", [192, 0, 2, 1]))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["ratelimit-policy"], "\"address\";q=2;w=2");
        let left = response.headers()["ratelimit"].to_str().unwrap().to_owned();
        assert!(left.starts_with(&format!("\"address\";a={available};w=")), "{left}");
    }
    let limited = app
        .clone()
        .into_axum()
        .oneshot(from_client("/api/v1/notes", [192, 0, 2, 1]))
        .await
        .unwrap();

    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited.headers()[header::RETRY_AFTER], "1");
    assert_eq!(limited.headers()["ratelimit"], "\"address\";a=0;w=1");
    assert_eq!(limited.headers()["ratelimit-policy"], "\"address\";q=2;w=2");
    assert!(limited.headers().contains_key("x-request-id"));
    // Header bảo mật có cả trên 429 (lớp đặt ngoài rate limiting).
    assert_eq!(limited.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        limited.headers()[header::CONTENT_SECURITY_POLICY],
        autoxide_kernel::unstable::http::API_CSP
    );
    problem(limited, 429, "rate_limited").await;
    // Client khác vẫn được phục vụ; health check không bị đếm.
    let other = app.clone().into_axum().oneshot(from_client("/api/v1/notes", [192, 0, 2, 2])).await;
    assert_eq!(other.unwrap().status(), StatusCode::OK);
    let health = app.clone().into_axum().oneshot(from_client("/health/live", [192, 0, 2, 1])).await;
    assert_ne!(health.unwrap().status(), StatusCode::TOO_MANY_REQUESTS);
}

/// Sau hai proxy (CDN → website → API): handler và rate limiter cùng thấy địa chỉ thật của
/// trình duyệt (thứ hai từ cuối `X-Forwarded-For`), không phải của website.
#[tokio::test]
async fn sau_hai_proxy_dung_dia_chi_thu_hai_tu_cuoi() {
    let mut config = default_config();
    config.client_ip_header = Some("x-forwarded-for".to_owned());
    config.trusted_proxy_count = 2;
    config.rate_limit.per_minute = 60;
    config.rate_limit.burst = 1;
    let app = api_with(&config).router;
    let visitor = |browser: &str| {
        let mut request = from_client("/api/v1/notes/whoami", [10, 0, 0, 5]);
        let list = format!("6.6.6.6, {browser}, 192.0.2.200");
        request.headers_mut().insert("x-forwarded-for", list.parse().unwrap());
        request.headers_mut().insert(header::USER_AGENT, "test-agent".parse().unwrap());
        request
    };

    let response = app.clone().into_axum().oneshot(visitor("203.0.113.9")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(body, "Some(203.0.113.9) Some(\"test-agent\")");
    // Cùng máy website, khách khác: không bị đếm chung.
    let other = app.clone().into_axum().oneshot(visitor("203.0.113.10")).await.unwrap();
    assert_eq!(other.status(), StatusCode::OK);
    let again = app.clone().into_axum().oneshot(visitor("203.0.113.9")).await.unwrap();
    assert_eq!(again.status(), StatusCode::TOO_MANY_REQUESTS);
}

/// Dải proxy tin cậy: header chỉ được đọc khi kết nối đến từ proxy; khách gọi thẳng
/// từ ngoài dải thì header giả bị bỏ qua.
#[tokio::test]
async fn dai_proxy_tin_cay_chi_doc_header_tu_proxy() {
    let mut config = default_config();
    config.client_ip_header = Some("x-forwarded-for".to_owned());
    let source = autoxide_kernel::unstable::config::ConfigSource::from_pairs([
        ("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For"),
        ("AUTOXIDE_HTTP_TRUSTED_PROXIES", "10.0.0.0/24, 192.0.2.200"),
    ]);
    let mut reader = autoxide_kernel::config::ConfigReader::new(&source);
    let read = autoxide_kernel::unstable::config::HttpConfig::read(&mut reader);
    config.trusted_proxies = reader.finish(read).unwrap().0.trusted_proxies;
    let app = api_with(&config).router;
    let call = |connection: [u8; 4], list: &str| {
        let mut request = from_client("/api/v1/notes/whoami", connection);
        request.headers_mut().insert("x-forwarded-for", list.parse().unwrap());
        request.headers_mut().insert(header::USER_AGENT, "test-agent".parse().unwrap());
        request
    };
    let seen = |response: axum::response::Response| async move {
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(body.to_vec()).unwrap()
    };

    // Qua CDN rồi website: địa chỉ trình duyệt.
    let via_cdn =
        app.clone().into_axum().oneshot(call([10, 0, 0, 5], "6.6.6.6, 203.0.113.9, 192.0.2.200"));
    assert_eq!(seen(via_cdn.await.unwrap()).await, "Some(203.0.113.9) Some(\"test-agent\")");
    // Gọi thẳng website, bỏ qua CDN: vẫn địa chỉ trình duyệt.
    let direct = app.clone().into_axum().oneshot(call([10, 0, 0, 5], "6.6.6.6, 203.0.113.9"));
    assert_eq!(seen(direct.await.unwrap()).await, "Some(203.0.113.9) Some(\"test-agent\")");
    // Gọi thẳng API từ ngoài dải: header giả bị bỏ qua.
    let forged = app.clone().into_axum().oneshot(call([198, 51, 100, 7], "203.0.113.9"));
    assert_eq!(seen(forged.await.unwrap()).await, "Some(198.51.100.7) Some(\"test-agent\")");
}

/// Client gửi `X-Forwarded-For` có byte ngoài ASCII, proxy nối địa chỉ thật vào cùng dòng: địa chỉ proxy nối vẫn được
/// đọc (cả khi đếm proxy lẫn khi khai dải), nên giới hạn theo địa chỉ tính cho client, không dồn vào proxy.
#[tokio::test]
async fn byte_la_trong_x_forwarded_for_khong_lam_mat_dia_chi_client() {
    let source = autoxide_kernel::unstable::config::ConfigSource::from_pairs([
        ("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For"),
        ("AUTOXIDE_HTTP_TRUSTED_PROXIES", "10.0.0.0/24"),
    ]);
    let mut reader = autoxide_kernel::config::ConfigReader::new(&source);
    let read = autoxide_kernel::unstable::config::HttpConfig::read(&mut reader);
    let ranges = reader.finish(read).unwrap().0.trusted_proxies;
    for ranges in [Vec::new(), ranges] {
        let mut config = default_config();
        config.client_ip_header = Some("x-forwarded-for".to_owned());
        config.trusted_proxies = ranges;
        config.rate_limit.per_minute = 1;
        config.rate_limit.burst = 1;
        let app = api_with(&config).router;
        let call = async |list: &[u8]| {
            let mut request = from_client("/api/v1/notes/whoami", [10, 0, 0, 5]);
            let list = axum::http::HeaderValue::from_bytes(list).unwrap();
            request.headers_mut().insert("x-forwarded-for", list);
            request.headers_mut().insert(header::USER_AGENT, "test-agent".parse().unwrap());
            let response = app.clone().into_axum().oneshot(request).await.unwrap();
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            (status, String::from_utf8(body.to_vec()).unwrap())
        };
        let (status, seen) = call(b"\xff, 203.0.113.9").await;
        assert_eq!(
            (status, seen.as_str()),
            (StatusCode::OK, "Some(203.0.113.9) Some(\"test-agent\")")
        );
        // Cùng client: hết lượt. Client khác sau cùng proxy: còn lượt của mình.
        assert_eq!(call(b"\xff\xfe, 203.0.113.9").await.0, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(call(b"\xff, 203.0.113.10").await.0, StatusCode::OK);
    }
}

#[tokio::test]
async fn tat_rate_limiting_thi_khong_gioi_han() {
    let mut config = default_config();
    config.rate_limit.per_minute = 0;
    config.rate_limit.burst = 1;
    let app = api_with(&config).router;

    for _ in 0..5 {
        let response = app
            .clone()
            .into_axum()
            .oneshot(from_client("/api/v1/notes", [192, 0, 2, 1]))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!response.headers().contains_key("ratelimit"));
    }
}
