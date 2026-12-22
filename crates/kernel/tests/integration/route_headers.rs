//! `Routes::no_store` / `Routes::no_index` hứa "errors included": cả response bị từ chối TRƯỚC route (thiếu token,
//! thiếu permission, tham số query lạ, giới hạn request, thân quá lớn) và response idempotency phát lại cũng mang hai
//! header — trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::access::Permission;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Routes, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase, TestResponse};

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
