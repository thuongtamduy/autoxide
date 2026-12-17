//! Metrics của lớp HTTP. Bộ thu số đo là toàn tiến trình và chỉ bật được một lần,
//! nên file này chỉ có MỘT bài test bật bộ thu.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
// Clippy chỉ tự miễn cho hàm `#[test]`, không miễn cho hàm phụ, nên khai ở đây.
// Trong `src/` thì KHÔNG được khai dòng này (`cargo xtask check` chặn).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_host::metrics::{self as host_metrics, Metrics};
use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, endpoint};
use autoxide_kernel::unstable::config::{ConfigSource, HttpConfig};
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;

/// Get one note.
#[endpoint(get, path = "/{id}", public, responses((status = 200, description = "The note.")))]
async fn get_note(Path(id): Path<u32>) -> Result<String, Error> {
    if id == 404 {
        return Err(Error::not_found("notes.note_not_found", "No such note."));
    }
    Ok(format!("note {id}"))
}

#[tokio::test]
async fn so_do_cua_request_duoc_thu_va_phuc_vu_o_metrics() {
    // Trước khi bật: ghi số đo không làm gì và không lỗi.
    metrics::counter!("ignored_total").increment(1);

    let metrics = Metrics::install(None).unwrap();
    metrics.spawn_upkeep();
    // Bật lần hai là lỗi, không phải lặng lẽ thay bộ thu cũ.
    assert!(Metrics::install(None).is_err());

    let source = ConfigSource::default();
    let mut reader = ConfigReader::new(&source);
    let config = HttpConfig::read(&mut reader);
    let config = reader.finish(config).unwrap().0;
    let notes = autoxide_kernel::routes![get_note];
    let api = autoxide_kernel::unstable::http::build(
        &config,
        autoxide_kernel::http::Routes::new(),
        vec![("notes", notes)],
        autoxide_kernel::unstable::http::Extras::default(),
    );
    let send = async |path: &str| {
        let request = Request::builder().uri(path).body(Body::empty()).unwrap();
        api.router.clone().into_axum().oneshot(request).await.unwrap()
    };

    // Ba request tới CÙNG một mẫu route với ba ID khác nhau, một request lỗi, một
    // request không khớp route nào.
    for path in ["/api/v1/notes/1", "/api/v1/notes/2", "/api/v1/notes/3"] {
        assert_eq!(send(path).await.status(), StatusCode::OK);
    }
    assert_eq!(send("/api/v1/notes/404").await.status(), StatusCode::NOT_FOUND);
    assert_eq!(send("/some/random/path").await.status(), StatusCode::NOT_FOUND);

    // `/metrics` vẫn không có trên router của API (không tài liệu, không lẫn vào port công khai): nó chỉ ở router riêng.
    assert_eq!(send("/metrics").await.status(), StatusCode::NOT_FOUND);
    let own_port = host_metrics::router(metrics);
    let response = own_port
        .oneshot(Request::builder().uri("/metrics").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/plain; version=0.0.4; charset=utf-8"
    );
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();

    // Nhãn `route` là mẫu route: ba ID khác nhau gộp vào một chuỗi số đo.
    let line = |needle: &str| {
        text.lines()
            .find(|line| line.starts_with(needle))
            .unwrap_or_else(|| panic!("{needle}\n{text}"))
    };
    // Bản đang chạy và số đo tiến trình (đọc `/proc`, chỉ Linux).
    assert!(
        line(&format!(r#"autoxide_build_info{{version="{}"}}"#, env!("CARGO_PKG_VERSION")))
            .ends_with(" 1")
    );
    assert!(text.contains("process_start_time_seconds "), "{text}");
    #[cfg(target_os = "linux")]
    for name in [
        "process_resident_memory_bytes",
        "process_virtual_memory_bytes",
        "process_cpu_seconds_total",
        "process_open_fds",
    ] {
        assert!(text.lines().any(|line| line.starts_with(&format!("{name} "))), "{name}\n{text}");
    }

    assert!(
        line(r#"http_requests_total{method="GET",route="/api/v1/notes/{id}",status="200"}"#)
            .ends_with(" 3")
    );
    assert!(
        line(r#"http_requests_total{method="GET",route="/api/v1/notes/{id}",status="404"}"#)
            .ends_with(" 1")
    );
    // Đường dẫn không khớp route nào (kể cả `/metrics` trên router API) dùng chung nhãn `unmatched`, không lộ đường dẫn thô.
    assert!(
        line(r#"http_requests_total{method="GET",route="unmatched",status="404"}"#).ends_with(" 2")
    );
    assert!(!text.contains("/some/random/path"), "{text}");
    assert!(!text.contains("ignored_total"), "{text}");

    // Thời gian xử lý là histogram có các xô đã định.
    assert!(
        line(r#"http_request_duration_seconds_count{method="GET",route="/api/v1/notes/{id}"}"#)
            .ends_with(" 4")
    );
    assert!(text.contains(r#"http_request_duration_seconds_bucket{method="GET",route="/api/v1/notes/{id}",le="0.005"}"#));

    // `/metrics` không nằm trong tài liệu OpenAPI của API.
    assert!(!api.openapi.has_path("/metrics"));
    assert_eq!(autoxide_kernel::unstable::http::lint(&api.openapi), Vec::<String>::new());
}
