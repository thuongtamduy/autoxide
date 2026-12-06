//! Header chung của lớp HTTP: lỗi dịch theo `Accept-Language`, endpoint deprecated có header và đánh dấu trong tài
//! liệu, header chung khai trên từng endpoint, `If-None-Match` trả 304. Tách khỏi `http.rs` theo trách nhiệm.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};

use autoxide_kernel::http;

use super::http::*;

fn localized_app() -> Router {
    let extras = autoxide_kernel::unstable::http::Extras::default().translations(
        autoxide_kernel::i18n::Translations::new(vec![(
            "notes",
            vec![("vi", r#"{"notes.note_not_found": "Không có ghi chú {id}."}"#)],
        )])
        .unwrap(),
    );
    autoxide_kernel::unstable::http::build(
        &default_config(),
        autoxide_kernel::http::Routes::new(),
        vec![("notes", notes_routes().into())],
        extras,
    )
    .router
    .into_axum()
}

fn with_language(path: &str, language: Option<&str>) -> Request<Body> {
    let mut request = Request::builder().uri(path);
    if let Some(language) = language {
        request = request.header(header::ACCEPT_LANGUAGE, language);
    }
    request.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn loi_duoc_dich_theo_accept_language() {
    let app = localized_app();

    let english = send(app.clone(), with_language("/api/v1/notes/7", None)).await;
    assert_eq!(english.headers()[header::CONTENT_LANGUAGE], "en");
    let problem_en = problem(english, 404, "notes.note_not_found").await;
    assert_eq!(problem_en.detail, "Note 7 does not exist.");

    let vietnamese =
        send(app.clone(), with_language("/api/v1/notes/7", Some("vi-VN,vi;q=0.9,en;q=0.5"))).await;
    assert_eq!(vietnamese.headers()[header::CONTENT_LANGUAGE], "vi");
    let problem_vi = problem(vietnamese, 404, "notes.note_not_found").await;
    assert_eq!(problem_vi.detail, "Không có ghi chú 7.");
    // `code` không đổi theo ngôn ngữ: máy vẫn rẽ nhánh như cũ.
    assert_eq!(problem_vi.code, problem_en.code);

    // Lỗi do thư viện sinh ra (không có route) cũng được dịch, bằng bản dịch của kernel.
    let missing = send(app.clone(), with_language("/api/v1/nope", Some("vi"))).await;
    let problem_missing = problem(missing, 404, "not_found").await;
    assert!(problem_missing.detail.starts_with("Không có endpoint này"), "{problem_missing:?}");

    // Ngôn ngữ chưa hỗ trợ: tiếng Anh.
    let french = send(app, with_language("/api/v1/notes/7", Some("fr"))).await;
    assert_eq!(french.headers()[header::CONTENT_LANGUAGE], "en");
}

#[tokio::test]
async fn endpoint_deprecated_co_header_va_danh_dau_trong_tai_lieu() {
    let deprecation = http::Deprecation::get("/{id}", "2026-11-01")
        .sunset("2027-05-01")
        .successor("/api/v2/notes/{id}");
    let extras = autoxide_kernel::unstable::http::Extras::default()
        .deprecations(vec![("notes", deprecation)]);
    let api = autoxide_kernel::unstable::http::build(
        &default_config(),
        autoxide_kernel::http::Routes::new(),
        vec![("notes", notes_routes().into())],
        extras,
    );

    let old = send(api.router.clone().into_axum(), get("/api/v1/notes/7")).await;
    assert_eq!(old.headers()["deprecation"], "@1793491200");
    assert_eq!(old.headers()["sunset"], "Sat, 01 May 2027 00:00:00 GMT");
    assert_eq!(old.headers()[header::LINK], "</api/v2/notes/{id}>; rel=\"successor-version\"");
    let current = send(api.router.clone().into_axum(), get("/api/v1/notes")).await;
    assert!(!current.headers().contains_key("deprecation"));

    let document = serde_json::to_value(&api.openapi).unwrap();
    let operation = &document["paths"]["/api/v1/notes/{id}"]["get"];
    assert_eq!(operation["deprecated"], true);
    let description = operation["description"].as_str().unwrap();
    assert!(description.contains("Deprecated** since 2026-11-01"), "{description}");
    assert!(description.contains("removed on 2027-05-01"), "{description}");
    assert_eq!(operation["x-sunset"], "2027-05-01", "read by `cargo xtask api-diff`");
    assert!(document["paths"]["/api/v1/notes"]["get"].get("deprecated").is_none());
}

/// Header chung được khai trên từng operation để SDK sinh tự động có sẵn tham số:
/// `Accept-Language` ở mọi nơi; `Idempotency-Key` chỉ khi có nơi lưu key (và chỉ ở lệnh
/// ghi cần đăng nhập — route mẫu ở đây không cần đăng nhập).
#[tokio::test]
async fn tai_lieu_khai_header_chung_tren_tung_endpoint() {
    let document = serde_json::to_value(api_with(&default_config()).openapi).unwrap();
    let operation = &document["paths"]["/api/v1/notes"]["post"];
    let headers: Vec<&str> = operation["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|parameter| parameter["in"] == "header")
        .map(|parameter| parameter["name"].as_str().unwrap())
        .collect();
    assert_eq!(headers, ["Accept-Language"]);
}

/// `GET` có `ETag`: client gửi lại đúng `ETag` trong `If-None-Match` thì nhận 304 không thân;
/// `ETag` khác thì nhận đủ.
#[tokio::test]
async fn if_none_match_khop_thi_304() {
    let request = |etag: &str| {
        Request::builder()
            .uri("/api/v1/notes/tagged")
            .header(header::IF_NONE_MATCH, etag)
            .body(Body::empty())
            .unwrap()
    };
    let response = send(app(), request("\"1700000000000001\"")).await;
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(response.headers()[header::ETAG], "\"1700000000000001\"");
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert!(body.is_empty());

    let response = send(app(), request("\"1\"")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["data"], 7);
}
