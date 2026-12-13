//! Header bảo mật cho mọi response: có trên 200, 404 của router, preflight
//! CORS, `/health/live`, `/mcp`; handler đặt CSP riêng thì giữ; trang tài liệu có CSP riêng; HSTS
//! khi cấu hình, và tự bật khi URL công khai là `https` (production) trừ khi
//! đặt `0`; tắt được bằng cấu hình; `Referrer-Policy` sai bị từ chối lúc đọc cấu hình.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
// Clippy chỉ tự miễn cho hàm `#[test]`, không miễn cho hàm phụ, nên khai ở đây.
// Trong `src/` thì KHÔNG được khai dòng này (`cargo xtask check` chặn).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::Module;
use autoxide_kernel::unstable::config::{ConfigSource, HttpConfig};
use autoxide_kernel::unstable::http::API_CSP;
use autoxide_kernel::unstable::http::DOCS_CSP;
use autoxide_testkit::http::Method;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse};
use axum::http::header;
use axum::response::IntoResponse;

/// Return a file with its own, stricter policy.
#[autoxide_kernel::http::endpoint(get, path = "/own", public, responses((status = 200, description = "A page with its own policy.", body = String, content_type = "text/plain")))]
async fn own_policy() -> axum::response::Response {
    ([(header::CONTENT_SECURITY_POLICY, "default-src 'none'")], "own").into_response()
}

/// Download a file sent as a stream.
#[autoxide_kernel::http::endpoint(get, path = "/stream", public, responses((status = 200, description = "A file.", body = String, content_type = "text/html")))]
async fn streamed() -> autoxide_kernel::unstable::http::StreamedDownload {
    use futures_util::StreamExt as _;
    let content =
        futures_util::stream::iter([Ok(bytes::Bytes::from("<script>1</script>"))]).boxed();
    autoxide_kernel::unstable::http::StreamedDownload::new(content, "text/html", "a.html").inline()
}

/// Module thử: một route tự đặt CSP, một route tải file dạng stream.
struct Pages;

impl Module for Pages {
    fn manifest(&self) -> Manifest {
        Manifest::new("pages", "")
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.routes(autoxide_kernel::routes![own_policy, streamed])
    }
}

async fn app(test: &TestDatabase, settings: &[(&str, &str)]) -> TestApp {
    let mut builder = TestApp::builder(test).module(Pages).user("ada", 1, &[]);
    for (name, value) in settings {
        builder = builder.setting(name, value);
    }
    builder.build().await.unwrap()
}

fn assert_secured(response: &TestResponse, what: &str) {
    assert_eq!(response.header(header::X_CONTENT_TYPE_OPTIONS), "nosniff", "{what}");
    assert_eq!(response.header(header::REFERRER_POLICY), "no-referrer", "{what}");
    assert_eq!(response.header(header::X_FRAME_OPTIONS), "DENY", "{what}");
    assert_eq!(response.header(header::CONTENT_SECURITY_POLICY), API_CSP, "{what}");
    assert!(!response.has_header(header::STRICT_TRANSPORT_SECURITY), "{what}");
}

#[tokio::test]
async fn moi_response_co_header_bao_mat() {
    TestDatabase::run(async |test| {
        let app = app(test, &[("AUTOXIDE_HTTP_CORS_ORIGINS", "https://app.example.com")]).await;

        let ok = app.get("/api/v1/kernel/client-config").send().await.unwrap();
        assert_eq!(ok.status_code().as_u16(), 200);
        assert_secured(&ok, "200 JSON");
        let missing = app.get("/api/v1/nothing-here").send().await.unwrap();
        assert_eq!(missing.status_code().as_u16(), 404);
        assert_secured(&missing, "404 của router");
        let preflight = app
            .request(Method::OPTIONS, "/api/v1/kernel/client-config")
            .header("origin", "https://app.example.com")
            .header("access-control-request-method", "GET")
            .send()
            .await
            .unwrap();
        assert!(preflight.status_code().is_success(), "{}", preflight.status_code());
        assert_secured(&preflight, "preflight CORS");
        let live = app.get("/health/live").send().await.unwrap();
        assert_eq!(live.status_code().as_u16(), 200);
        assert_secured(&live, "/health/live");
        let mcp = app.post("/mcp").send().await.unwrap();
        assert_eq!(mcp.status_code().as_u16(), 401);
        assert_secured(&mcp, "/mcp không đăng nhập");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn handler_dat_csp_rieng_thi_giu() {
    TestDatabase::run(async |test| {
        let app = app(test, &[]).await;
        let own = app.get("/api/v1/pages/own").send().await.unwrap();
        assert_eq!(own.header(header::CONTENT_SECURITY_POLICY), "default-src 'none'");
        // Header khác vẫn được thêm.
        assert_eq!(own.header(header::X_CONTENT_TYPE_OPTIONS), "nosniff");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trang_tai_lieu_co_csp_rieng() {
    TestDatabase::run(async |test| {
        let app = app(test, &[("AUTOXIDE_HTTP_API_DOCS", "true")]).await;
        let docs = app.get("/api/docs").send().await.unwrap();
        assert_eq!(docs.status_code().as_u16(), 200);
        assert_eq!(docs.header(header::CONTENT_SECURITY_POLICY), DOCS_CSP);
        // `script-src` chỉ cho đúng file Scalar mà trang nạp (URL đủ đường dẫn), không cho cả CDN.
        let page = String::from_utf8(docs.body().to_vec()).unwrap();
        let script_src: Vec<&str> = DOCS_CSP
            .split(';')
            .map(str::trim)
            .find_map(|directive| directive.strip_prefix("script-src "))
            .unwrap()
            .split_whitespace()
            .collect();
        assert_eq!(script_src.len(), 1, "{DOCS_CSP}");
        let script = script_src[0];
        assert!(script.ends_with(".js"), "script-src phải là một file: {script}");
        assert!(page.contains(&format!("src=\"{script}\"")), "{page}");
        // Tài liệu JSON vẫn theo CSP của API.
        let document = app.get("/api/v1/openapi.json").send().await.unwrap();
        assert_eq!(document.header(header::CONTENT_SECURITY_POLICY), API_CSP);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hsts_chi_khi_cau_hinh() {
    TestDatabase::run(async |test| {
        let settings = [
            ("AUTOXIDE_HTTP_HSTS_SECONDS", "31536000"),
            ("AUTOXIDE_HTTP_HSTS_INCLUDE_SUBDOMAINS", "true"),
            ("AUTOXIDE_HTTP_REFERRER_POLICY", "strict-origin-when-cross-origin"),
        ];
        let app = app(test, &settings).await;
        let live = app.get("/health/live").send().await.unwrap();
        assert_eq!(
            live.header(header::STRICT_TRANSPORT_SECURITY),
            "max-age=31536000; includeSubDomains"
        );
        assert_eq!(live.header(header::REFERRER_POLICY), "strict-origin-when-cross-origin");
    })
    .await
    .unwrap();
}

/// production (URL công khai `https`) có HSTS một năm mà không cần đặt gì; máy phát triển
/// (`http://localhost`) không có; đặt `0` thì tắt cả ở production.
#[tokio::test]
async fn hsts_bat_mac_dinh_o_production() {
    TestDatabase::run(async |test| {
        let https = ("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.example.com");
        // Production: khoá gốc bắt buộc.
        let key = ("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123");
        let production = app(test, &[https, key]).await;
        let live = production.get("/health/live").send().await.unwrap();
        assert_eq!(live.header(header::STRICT_TRANSPORT_SECURITY), "max-age=31536000");
        let missing = production.get("/api/v1/nothing-here").send().await.unwrap();
        assert_eq!(missing.header(header::STRICT_TRANSPORT_SECURITY), "max-age=31536000");

        let off = app(test, &[https, key, ("AUTOXIDE_HTTP_HSTS_SECONDS", "0")]).await;
        let live = off.get("/health/live").send().await.unwrap();
        assert!(!live.has_header(header::STRICT_TRANSPORT_SECURITY));

        let development = app(test, &[("AUTOXIDE_HTTP_PUBLIC_URL", "http://localhost:8080")]).await;
        let live = development.get("/health/live").send().await.unwrap();
        assert!(!live.has_header(header::STRICT_TRANSPORT_SECURITY));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tat_header_bang_cau_hinh() {
    TestDatabase::run(async |test| {
        let app = app(test, &[("AUTOXIDE_HTTP_SECURITY_HEADERS", "false")]).await;
        let live = app.get("/health/live").send().await.unwrap();
        for name in [
            header::X_CONTENT_TYPE_OPTIONS,
            header::REFERRER_POLICY,
            header::X_FRAME_OPTIONS,
            header::CONTENT_SECURITY_POLICY,
        ] {
            assert!(!live.has_header(&name), "{name}");
        }
        // Tải file dạng stream tự gắn `nosniff` và CSP `sandbox`, không dựa vào lớp header chung vừa tắt.
        let file = app.get("/api/v1/pages/stream").send().await.unwrap();
        assert_eq!(file.header(header::X_CONTENT_TYPE_OPTIONS), "nosniff");
        assert_eq!(file.header(header::CONTENT_SECURITY_POLICY), API_CSP);
        assert!(!file.has_header(header::X_FRAME_OPTIONS));
    })
    .await
    .unwrap();
}

#[test]
fn cau_hinh_referrer_policy_sai_bi_tu_choi() {
    let read = |pairs: &[(&str, &str)]| {
        let source = ConfigSource::from_pairs(pairs.iter().copied());
        let mut reader = ConfigReader::new(&source);
        let config = HttpConfig::read(&mut reader);
        reader.finish(config).map(|(config, _)| config).map_err(|error| error.to_string())
    };
    let error = read(&[("AUTOXIDE_HTTP_REFERRER_POLICY", "always")]).unwrap_err();
    assert!(error.contains("AUTOXIDE_HTTP_REFERRER_POLICY"), "{error}");
    let error = read(&[("AUTOXIDE_HTTP_HSTS_SECONDS", "99999999999")]).unwrap_err();
    assert!(error.contains("AUTOXIDE_HTTP_HSTS_SECONDS"), "{error}");
    let config = read(&[]).unwrap();
    assert!(config.security_headers.enabled);
    assert_eq!(config.security_headers.referrer_policy, "no-referrer");
    assert_eq!(config.security_headers.hsts_seconds, 0);

    let https = ("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.example.com");
    assert_eq!(read(&[https]).unwrap().security_headers.hsts_seconds, 31_536_000);
    let shorter = read(&[https, ("AUTOXIDE_HTTP_HSTS_SECONDS", "600")]).unwrap();
    assert_eq!(shorter.security_headers.hsts_seconds, 600);
    let off = read(&[https, ("AUTOXIDE_HTTP_HSTS_SECONDS", "0")]).unwrap();
    assert_eq!(off.security_headers.hsts_seconds, 0);
    let local = read(&[("AUTOXIDE_HTTP_PUBLIC_URL", "http://localhost:8080")]).unwrap();
    assert_eq!(local.security_headers.hsts_seconds, 0);
}
