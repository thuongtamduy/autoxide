//! `Cache-Control`, `ETag`, `Vary` cho CDN: đọc công khai
//! được CDN giữ `s-maxage` giây, có ETag và `304`; request đăng nhập không bao giờ nhận `public`;
//! file có phiên bản giữ `immutable`; bản xem trước giữ `no-store`. Không chạm database.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::http::{NoStore, PublicCache};
use autoxide_kernel::response::Data;
use autoxide_kernel::unstable::config::{ConfigSource, HttpConfig};
use autoxide_kernel::unstable::http::Api;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, Request, StatusCode, header};
use axum::response::Response;
use tower::ServiceExt;
use utoipa_axum::router::OpenApiRouter;

fn with_cache(value: &'static str, body: &'static str) -> Response {
    let mut response = Response::new(Body::from(body));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(value));
    response
}

async fn public() -> Response {
    with_cache("public, no-cache", "{\"data\":[1,2,3]}")
}

async fn media() -> Response {
    with_cache("public, max-age=31536000, immutable", "{\"data\":1}")
}

async fn preview() -> Response {
    with_cache("no-store", "{\"data\":\"draft\"}")
}

async fn plain() -> &'static str {
    "ok"
}

// Ba kiểu bọc ở đường ổn định `autoxide_kernel::http`: module không cần feature `unstable`.
async fn revalidate() -> PublicCache<Data<u32>> {
    PublicCache::revalidate(Data { data: 7 }).with_etag(Some("\"v1\"".to_owned()))
}

async fn fixed_age() -> PublicCache<Data<u32>> {
    PublicCache::new(Data { data: 7 }, 120)
}

async fn expiring() -> PublicCache<Data<u32>> {
    PublicCache::revalidate_for(Data { data: 7 }, 20).with_etag(Some("\"v1\"".to_owned()))
}

async fn expiring_later() -> PublicCache<Data<u32>> {
    PublicCache::revalidate_for(Data { data: 7 }, 3600)
}

async fn secret() -> NoStore<Data<u32>> {
    NoStore(Data { data: 7 })
}

fn app(seconds: &str) -> Router {
    let source = ConfigSource::from_pairs([("AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS", seconds)]);
    let mut reader = ConfigReader::new(&source);
    let config = HttpConfig::read(&mut reader);
    let config: HttpConfig = reader.finish(config).unwrap().0;
    let routes = OpenApiRouter::new()
        .route("/public", axum::routing::get(public))
        .route("/media", axum::routing::get(media))
        .route("/preview", axum::routing::get(preview))
        .route("/plain", axum::routing::get(plain).post(plain))
        .route("/revalidate", axum::routing::get(revalidate))
        .route("/fixed-age", axum::routing::get(fixed_age))
        .route("/expiring", axum::routing::get(expiring))
        .route("/expiring-later", axum::routing::get(expiring_later))
        .route("/secret", axum::routing::get(secret));
    let Api { router, .. } = autoxide_kernel::unstable::http::build(
        &config,
        autoxide_kernel::http::Routes::new(),
        vec![("x", routes.into())],
        autoxide_kernel::unstable::http::Extras::default(),
    );
    router.into_axum()
}

async fn call(app: &Router, method: &str, path: &str, headers: &[(&str, &str)]) -> Response {
    let mut request = Request::builder().method(method).uri(format!("/api/v1/x{path}"));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap()
}

fn cache_control(response: &Response) -> &str {
    response.headers()[header::CACHE_CONTROL].to_str().unwrap()
}

fn vary(response: &Response) -> String {
    let values: Vec<_> =
        response.headers().get_all(header::VARY).iter().map(|v| v.to_str().unwrap()).collect();
    values.join(", ").to_ascii_lowercase()
}

#[tokio::test]
async fn endpoint_cong_khai_co_s_maxage_etag_vary() {
    let app = app("60");
    let response = call(&app, "GET", "/public", &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        cache_control(&response),
        "public, max-age=0, s-maxage=60, stale-while-revalidate=300"
    );
    let vary = vary(&response);
    for name in ["accept-language", "accept-encoding", "origin", "autoxide-tenant"] {
        assert!(vary.contains(name), "{name} in {vary}");
    }
    let etag = response.headers()[header::ETAG].to_str().unwrap().to_owned();
    assert!(etag.starts_with("W/\""), "{etag}");
    // Cùng nội dung → cùng ETag; hỏi lại bằng ETag → 304.
    let again = call(&app, "GET", "/public", &[]).await;
    assert_eq!(again.headers()[header::ETAG], etag.as_str());
    let not_modified = call(&app, "GET", "/public", &[("if-none-match", &etag)]).await;
    assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);
    // `0`: CDN cũng phải hỏi lại.
    let response = call(&self::app("0"), "GET", "/public", &[]).await;
    assert_eq!(cache_control(&response), "public, no-cache");
}

#[tokio::test]
async fn response_co_authorization_khong_bao_gio_public() {
    let app = app("60");
    for header in [("authorization", "Bearer abc"), ("cookie", "session=1")] {
        let response = call(&app, "GET", "/public", &[header]).await;
        assert_eq!(cache_control(&response), "private, no-cache", "{header:?}");
        let response = call(&app, "GET", "/media", &[header]).await;
        assert_eq!(cache_control(&response), "private, max-age=31536000, immutable");
        let response = call(&app, "GET", "/plain", &[header]).await;
        assert_eq!(cache_control(&response), "private, no-store");
    }
    // Ghi: không đổi gì — `no-store` trên lệnh ghi là tín hiệu "có secret" của lớp idempotency.
    let response = call(&app, "POST", "/plain", &[("authorization", "Bearer abc")]).await;
    assert!(!response.headers().contains_key(header::CACHE_CONTROL));
}

#[tokio::test]
async fn media_co_phien_ban_immutable() {
    let response = call(&app("60"), "GET", "/media", &[]).await;
    assert_eq!(cache_control(&response), "public, max-age=31536000, immutable");
    assert!(!response.headers().contains_key(header::ETAG));
}

#[tokio::test]
async fn preview_no_store() {
    let app = app("60");
    let response = call(&app, "GET", "/preview", &[]).await;
    assert_eq!(cache_control(&response), "no-store");
    let response = call(&app, "GET", "/preview", &[("authorization", "Bearer abc")]).await;
    assert_eq!(cache_control(&response), "no-store");
}

#[tokio::test]
async fn public_cache_va_no_store_tu_duong_on_dinh() {
    let app = app("60");
    // `revalidate`: lớp cache của kernel đổi `public, no-cache` thành chính sách CDN đã cấu hình, thêm `Vary`;
    // ETag do handler đặt được giữ nguyên và khớp `If-None-Match` thì trả 304.
    let response = call(&app, "GET", "/revalidate", &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        cache_control(&response),
        "public, max-age=0, s-maxage=60, stale-while-revalidate=300"
    );
    assert_eq!(response.headers()[header::ETAG], "\"v1\"");
    let vary = vary(&response);
    assert!(vary.contains("accept-language") && vary.contains("accept-encoding"), "{vary}");
    let response = call(&app, "GET", "/revalidate", &[("if-none-match", "\"v1\"")]).await;
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    let response = call(&app, "GET", "/revalidate", &[("if-none-match", "\"other\"")]).await;
    assert_eq!(response.status(), StatusCode::OK);
    // Request đăng nhập không bao giờ nhận `public`: cache công khai không chứa dữ liệu riêng.
    let response = call(&app, "GET", "/revalidate", &[("authorization", "Bearer abc")]).await;
    assert_eq!(cache_control(&response), "private, no-cache");
    // `new`: thời hạn do handler chọn.
    let response = call(&app, "GET", "/fixed-age", &[]).await;
    assert_eq!(cache_control(&response), "public, max-age=120");
    // `NoStore`: không proxy hay trình duyệt nào giữ bản trả lời.
    let response = call(&app, "GET", "/secret", &[]).await;
    assert_eq!(cache_control(&response), "no-store");
}

#[tokio::test]
async fn revalidate_for_khong_vuot_thoi_diem_doi_noi_dung() {
    // N (20 giây) nhỏ hơn cấu hình (60): s-maxage = N, không còn chỗ cho stale-while-revalidate.
    let app60 = app("60");
    let response = call(&app60, "GET", "/expiring", &[]).await;
    assert_eq!(cache_control(&response), "public, max-age=0, s-maxage=20");
    assert_eq!(response.headers()[header::ETAG], "\"v1\"");
    let vary = vary(&response);
    assert!(vary.contains("accept-language") && vary.contains("accept-encoding"), "{vary}");
    // 304 vẫn hoạt động.
    let response = call(&app60, "GET", "/expiring", &[("if-none-match", "\"v1\"")]).await;
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    // N lớn hơn cấu hình: theo cấu hình, stale-while-revalidate tối đa 300.
    let response = call(&app60, "GET", "/expiring-later", &[]).await;
    assert_eq!(
        cache_control(&response),
        "public, max-age=0, s-maxage=60, stale-while-revalidate=300"
    );
    // N vừa quá cấu hình một chút: stale-while-revalidate chỉ còn phần dư.
    let app10 = app("10");
    let response = call(&app10, "GET", "/expiring", &[]).await;
    assert_eq!(
        cache_control(&response),
        "public, max-age=0, s-maxage=10, stale-while-revalidate=10"
    );
    // Cấu hình 0: người vận hành tắt cache thì vẫn tắt.
    let response = call(&app("0"), "GET", "/expiring", &[]).await;
    assert_eq!(cache_control(&response), "public, no-cache");
    // Đăng nhập: không bao giờ public.
    let response = call(&app60, "GET", "/expiring", &[("authorization", "Bearer abc")]).await;
    assert_eq!(cache_control(&response), "private, no-cache");
}
