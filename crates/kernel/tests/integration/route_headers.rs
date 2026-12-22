//! `Routes::no_store` / `Routes::no_index` hứa "errors included": cả response bị từ chối TRƯỚC route (thiếu token,
//! thiếu permission, tham số query lạ, giới hạn request, thân quá lớn) và response idempotency phát lại cũng mang hai
//! header — trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::access::Permission;
use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Routes, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::unstable::config::{ConfigSource, HttpConfig};
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase, TestResponse};
use axum::body::Body;
use axum::http::Request;
use tower::ServiceExt;

const VAULT_READ: Permission = Permission::new("vault.read", "Read the vault.");

/// Any signed-in caller.
#[endpoint(get, path = "/mine", signed_in, responses((status = 200, description = "Ok.", body = String)))]
async fn mine() -> &'static str {
    "mine"
}

/// Needs `vault.read`.
#[endpoint(get, path = "/read", permission = "vault.read", responses((status = 200, description = "Ok.", body = String)))]
async fn read() -> &'static str {
    "read"
}

/// Always refuses, after signing in.
#[endpoint(post, path = "/open", signed_in, responses((status = 404, description = "Not found.", body = autoxide_kernel::response::Problem)))]
async fn open() -> Result<&'static str, Error> {
    Err(Error::not_found("vault.not_found", "No such thing."))
}

/// One record.
#[endpoint(get, path = "/{id}", signed_in, params(("id" = String, Path)), responses((status = 200, description = "Ok.", body = String)))]
async fn record() -> &'static str {
    "record"
}

/// Added after the marks, on a path the marked `/{id}` pattern also matches.
#[endpoint(get, path = "/status", public, responses((status = 200, description = "Ok.", body = String)))]
async fn status() -> &'static str {
    "status"
}

/// Marked inside a nested set of routes.
#[endpoint(get, path = "/deep", signed_in, responses((status = 200, description = "Ok.", body = String)))]
async fn deep() -> &'static str {
    "deep"
}

struct Vault;

impl Module for Vault {
    fn manifest(&self) -> Manifest {
        Manifest::new("vault", "").permissions([VAULT_READ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let marked: Routes = routes![mine, read, open, record];
        let nested: Routes = routes![deep];
        let later: Routes = routes![status];
        context.routes(
            marked.no_index().no_store().merge(later).nest("/in", nested.no_store().no_index()),
        )
    }
}

fn assert_marked(response: &TestResponse, status: StatusCode, case: &str) {
    assert_eq!(response.status_code(), status, "{case}: {}", response.text());
    assert_eq!(response.header("cache-control"), "no-store", "{case}");
    assert_eq!(response.header("x-robots-tag"), "noindex", "{case}");
}

async fn app(test: &TestDatabase, settings: &[(&str, &str)]) -> TestApp {
    let mut builder = TestApp::builder(test)
        .module(Vault)
        .user("ada", 1, &[])
        .provide::<dyn IdempotencyStore>(Arc::new(MemoryIdempotencyStore::default()));
    for (name, value) in settings {
        builder = builder.setting(name, value);
    }
    builder.build().await.unwrap()
}

#[tokio::test]
async fn tu_choi_truoc_route_va_ban_phat_lai_van_mang_header() {
    TestDatabase::run(async |test| {
        let app = app(test, &[]).await;
        let get = async |path: &str, token: Option<&str>| {
            let mut request = app.request(Method::GET, path);
            if let Some(token) = token {
                request = request.token(token);
            }
            request.unchecked().send().await.unwrap()
        };
        let answer = get("/api/v1/vault/mine", None).await;
        assert_marked(&answer, StatusCode::UNAUTHORIZED, "thiếu token");
        let answer = get("/api/v1/vault/read", Some("ada")).await;
        assert_marked(&answer, StatusCode::FORBIDDEN, "thiếu permission");
        let answer = get("/api/v1/vault/mine?colour=red", Some("ada")).await;
        assert_marked(&answer, StatusCode::BAD_REQUEST, "tham số lạ");
        let answer = get("/api/v1/vault/in/deep", None).await;
        assert_marked(&answer, StatusCode::UNAUTHORIZED, "route lồng");
        let answer = get("/api/v1/vault/7", Some("nobody")).await;
        assert_marked(&answer, StatusCode::UNAUTHORIZED, "path có tham số, token sai");

        let answer = app
            .request(Method::POST, "/api/v1/vault/open")
            .token("ada")
            .header("content-length", "99999999")
            .unchecked()
            .send()
            .await
            .unwrap();
        assert_marked(&answer, StatusCode::PAYLOAD_TOO_LARGE, "thân quá lớn");

        for replayed in [false, true] {
            let answer = app
                .request(Method::POST, "/api/v1/vault/open")
                .token("ada")
                .header("idempotency-key", "k-1")
                .unchecked()
                .send()
                .await
                .unwrap();
            assert_eq!(answer.header("idempotent-replayed") == "true", replayed);
            assert_marked(&answer, StatusCode::NOT_FOUND, "idempotency");
        }

        // Route thêm SAU khi đánh dấu không mang header, dù mẫu `/{id}` đã đánh dấu cũng khớp đường của nó.
        let other = get("/api/v1/vault/status", None).await;
        assert_eq!(other.status_code(), StatusCode::OK);
        assert_ne!(other.header("cache-control"), "no-store");
        assert_ne!(other.header("x-robots-tag"), "noindex");
    })
    .await
    .unwrap();
}

/// Giới hạn request theo khách (lớp của kernel quanh module) và theo địa chỉ (lớp ngoài cùng).
#[tokio::test]
async fn bi_gioi_han_request_van_mang_header() {
    TestDatabase::run(async |test| {
        let limits: [&[(&str, &str)]; 2] = [
            &[
                ("AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE", "1"),
                ("AUTOXIDE_HTTP_RATE_LIMIT_TENANT_BURST", "1"),
                ("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "0"),
            ],
            &[
                ("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "1"),
                ("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Client-Ip"),
            ],
        ];
        for settings in limits {
            let app = app(test, settings).await;
            let mut limited = None;
            for _ in 0..200 {
                let request = app.request(Method::GET, "/api/v1/vault/mine").token("ada");
                let request = request.header("x-client-ip", "192.0.2.7");
                let answer = request.unchecked().send().await.unwrap();
                if answer.status_code() == StatusCode::TOO_MANY_REQUESTS {
                    limited = Some(answer);
                    break;
                }
            }
            let limited = limited.expect("không request nào bị giới hạn");
            assert_marked(&limited, StatusCode::TOO_MANY_REQUESTS, settings[0].0);
        }
    })
    .await
    .unwrap();
}

/// The front page.
#[endpoint(post, path = "/", public, responses((status = 200, description = "Ok.", body = String)))]
async fn front() -> &'static str {
    "front"
}

/// Under a path of its own.
#[endpoint(get, path = "/pages/{id}", public, params(("id" = String, Path)), responses((status = 200, description = "Ok.", body = String)))]
async fn page() -> &'static str {
    "page"
}

/// Not marked.
#[endpoint(get, path = "/open-page", public, responses((status = 200, description = "Ok.", body = String)))]
async fn open_page() -> &'static str {
    "open"
}

/// Route gốc (ngoài `/api/v1`, tham số `root` của `http::build`) mang mark ở lớp ngoài cùng như route module: cả
/// response bị từ chối trước route. Không chạm database.
#[tokio::test]
async fn route_goc_bi_tu_choi_truoc_route_van_mang_header() {
    let source = ConfigSource::from_pairs([
        ("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "1"),
        ("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Client-Ip"),
    ]);
    let mut reader = ConfigReader::new(&source);
    let config = HttpConfig::read(&mut reader);
    let config: HttpConfig = reader.finish(config).unwrap().0;
    let root: Routes = routes![front, page];
    let api = autoxide_kernel::unstable::http::build(
        &config,
        root.no_store().no_index().merge(routes![open_page]),
        Vec::new(),
        autoxide_kernel::unstable::http::Extras::default(),
    );
    let router = api.router.into_axum();
    // Mỗi trường hợp một địa chỉ: không ăn vào giới hạn của nhau.
    let send = async |method: &str, path: &str, length: Option<&str>, address: &str| {
        let mut request =
            Request::builder().method(method).uri(path).header("x-client-ip", address);
        if let Some(length) = length {
            request = request.header("content-length", length);
        }
        let request = request.body(Body::empty()).unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        let header = |name: &str| {
            response.headers().get(name).map(|value| value.to_str().unwrap().to_owned())
        };
        (response.status().as_u16(), header("cache-control"), header("x-robots-tag"))
    };
    let marked = |status: u16| (status, Some("no-store".to_owned()), Some("noindex".to_owned()));

    assert_eq!(send("GET", "/pages/7", None, "192.0.2.1").await, marked(200));
    assert_eq!(send("HEAD", "/pages/7", None, "192.0.2.1").await, marked(200));
    assert_eq!(send("GET", "/pages/%00", None, "192.0.2.2").await, marked(400));
    assert_eq!(send("POST", "/", Some("99999999"), "192.0.2.3").await, marked(413));
    let mut limited = None;
    for _ in 0..200 {
        let answer = send("GET", "/pages/7", None, "192.0.2.4").await;
        if answer.0 == 429 {
            limited = Some(answer);
            break;
        }
    }
    assert_eq!(limited.expect("không request nào bị giới hạn"), marked(429));

    // Route không đánh dấu, và `GET /` của kernel (mark ở trên là của `POST /`).
    for path in ["/open-page", "/"] {
        let (status, cache, robots) = send("GET", path, None, "192.0.2.5").await;
        assert_eq!((status, robots), (200, None), "{path}");
        assert_ne!(cache.as_deref(), Some("no-store"), "{path}");
    }
}
