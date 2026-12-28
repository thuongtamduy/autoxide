//! Lỗi do các lớp NGOÀI lớp ngôn ngữ dựng (idempotency, giới hạn theo địa chỉ, lệnh của lô không chạy được) cũng dịch
//! theo `Accept-Language` và mang `Content-Language`; lời từ chối đã lưu phát lại từ `code`, theo ngôn ngữ của lần gửi
//! lại; response đã lưu của handler giữ nguyên ngôn ngữ lần đầu. Cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::access::Permission;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::routes;
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_kernel::unstable::sync::SyncResource;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase, TestResponse};
use serde_json::{Value, json};

const WRITE: Permission = Permission::new("vault.write", "Write entries.");

/// Write one entry.
#[endpoint(post, path = "/entries/{name}", permission = "vault.write",
    params(("name" = String, Path, description = "Which entry.")),
    responses((status = 200, description = "Written.", body = Data<String>)))]
async fn write(Path(name): Path<String>) -> Result<Data<String>, Error> {
    if name == "same-code" {
        return Err(Error::conflict("idempotency_result_unknown", "The handler's own words."));
    }
    Ok(Data { data: name })
}

/// Mint a secret shown once.
#[endpoint(post, path = "/secrets", permission = "vault.write",
    responses((status = 200, description = "The secret.", body = Data<String>)))]
async fn mint() -> Data<String> {
    Data { data: "shown-once".to_owned() }
}

struct Vault;

impl Module for Vault {
    fn manifest(&self) -> Manifest {
        Manifest::new("vault", "").permissions([WRITE]).unstable(|unstable| {
            unstable.sync_resources([SyncResource::new("entries", "/entries", WRITE, "Entries.")])
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![mint].no_store().merge(routes![write]))
    }
}

async fn app(test: &TestDatabase, burst: &str) -> TestApp {
    TestApp::builder(test)
        .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")
        .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "1")
        .setting("AUTOXIDE_HTTP_RATE_LIMIT_BURST", burst)
        .user("ann", 1, &["vault.write"])
        .provide::<dyn IdempotencyStore>(Arc::new(MemoryIdempotencyStore::default()))
        .module(Vault)
        .build()
        .await
        .unwrap()
}

async fn post(app: &TestApp, path: &str, language: &str, key: &str, client: &str) -> TestResponse {
    let request = app
        .post(path)
        .token("ann")
        .header("accept-language", language)
        .header("x-forwarded-for", client)
        .header("idempotency-key", key);
    request.send().await.unwrap()
}

/// Lỗi `code` bằng tiếng Việt: câu dịch, tiêu đề và `Content-Language`.
fn vietnamese(answer: &TestResponse, status: StatusCode, code: &str, says: &str) {
    let body = answer.json();
    assert_eq!((answer.status_code(), body["code"].as_str()), (status, Some(code)), "{body}");
    assert_eq!(answer.header("content-language"), "vi", "{body}");
    assert!(body["detail"].as_str().unwrap().contains(says), "{body}");
    assert_eq!(answer.header("content-type"), "application/problem+json");
    assert_eq!(answer.header_all("content-language").len(), 1);
}

#[tokio::test]
async fn loi_cua_lop_idempotency_va_gioi_han_duoc_dich() {
    TestDatabase::run(async |test| {
        let app = app(test, "3").await;
        // Mỗi client một ngân sách riêng, để giới hạn không chen vào.
        let first = post(&app, "/api/v1/vault/entries/a", "vi", "k-1", "192.0.2.1").await;
        assert_eq!(first.status_code(), StatusCode::OK, "{}", first.text());
        let reused = post(&app, "/api/v1/vault/entries/b", "vi", "k-1", "192.0.2.1").await;
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        vietnamese(&reused, status, "idempotency_key_reused", "đã được dùng cho một request khác");
        let long = "k".repeat(300);
        let invalid = post(&app, "/api/v1/vault/entries/b", "vi", &long, "192.0.2.1").await;
        let status = StatusCode::BAD_REQUEST;
        vietnamese(&invalid, status, "idempotency_key_invalid", "phải dài 1 tới 255 ký tự");

        // Hết lượt của địa chỉ đó: 429 cũng dịch, giữ `Retry-After` và header giới hạn.
        let limited = post(&app, "/api/v1/vault/entries/b", "vi", "k-2", "192.0.2.1").await;
        let status = StatusCode::TOO_MANY_REQUESTS;
        vietnamese(&limited, status, "rate_limited", "Quá nhiều request từ địa chỉ của bạn");
        assert!(limited.has_header("retry-after") && limited.has_header("ratelimit"));
        let english = post(&app, "/api/v1/vault/entries/b", "en", "k-2", "192.0.2.1").await;
        assert_eq!(english.header("content-language"), "en");
        assert!(english.text().contains("Too many requests from your address"));
    })
    .await
    .unwrap();
}

/// Response chứa secret không được giữ: lần gửi lại nhận lời giải thích theo ngôn ngữ của CHÍNH lần gửi đó. Response
/// thường phát lại y nguyên, kể cả `Content-Language` của lần đầu.
#[tokio::test]
async fn loi_tu_choi_da_luu_phat_lai_tu_code() {
    TestDatabase::run(async |test| {
        let app = app(test, "20").await;
        let client = "192.0.2.2";
        let minted = post(&app, "/api/v1/vault/secrets", "en", "s-1", client).await;
        assert_eq!(minted.status_code(), StatusCode::OK, "{}", minted.text());
        let again = post(&app, "/api/v1/vault/secrets", "vi", "s-1", client).await;
        let code = "idempotency_result_not_kept";
        vietnamese(&again, StatusCode::CONFLICT, code, "chứa secret mà máy chủ không giữ");
        assert_eq!(again.header("idempotent-replayed"), "true");
        assert!(!again.text().contains("shown-once"));
        let english = post(&app, "/api/v1/vault/secrets", "en", "s-1", client).await;
        assert_eq!(english.header("content-language"), "en");
        assert!(english.text().contains("held a secret"), "{}", english.text());
        assert_eq!(english.header("idempotent-replayed"), "true");

        let first = post(&app, "/api/v1/vault/entries/a", "vi", "e-1", client).await;
        let again = post(&app, "/api/v1/vault/entries/a", "en", "e-1", client).await;
        assert_eq!(again.header("idempotent-replayed"), "true");
        assert_eq!(again.body(), first.body());
        assert_eq!(again.header("content-language"), "vi", "as answered the first time");

        // Lỗi của handler trùng mã với lời từ chối của lớp idempotency: vẫn là câu trả lời của handler.
        let first = post(&app, "/api/v1/vault/entries/same-code", "en", "e-2", client).await;
        assert!(first.text().contains("The handler's own words."), "{}", first.text());
        let again = post(&app, "/api/v1/vault/entries/same-code", "vi", "e-2", client).await;
        assert_eq!(again.header("idempotent-replayed"), "true");
        assert_eq!(again.body(), first.body());
        assert_eq!(again.header("content-language"), "en");
    })
    .await
    .unwrap();
}

/// Trong lô: lệnh trùng key, lệnh vượt giới hạn, và lệnh hỏng trước khi tới endpoint (header không gửi được).
#[tokio::test]
async fn loi_cua_tung_lenh_trong_lo_duoc_dich() {
    TestDatabase::run(async |test| {
        let app = app(test, "4").await;
        let write = |id: &str, name: &str, key: &str, version: Value| {
            json!({"id": id, "method": "POST", "path": format!("/api/v1/vault/entries/{name}"),
                   "idempotency_key": key, "if_match": version})
        };
        let operations = json!([
            write("ok", "a", "b-1", Value::Null),
            write("reused", "b", "b-1", Value::Null),
            write("key", "c", "k\u{1}", Value::Null),
            write("version", "c", "b-2", json!("\u{1}")),
            write("last", "d", "b-3", Value::Null),
            write("limited", "e", "b-4", Value::Null),
        ]);
        let answer = app
            .post("/api/v1/kernel/sync/batch")
            .token("ann")
            .header("accept-language", "vi")
            .header("x-forwarded-for", "192.0.2.3")
            .json(json!({ "operations": operations }))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let results = answer.json()["data"].as_array().unwrap().clone();
        let of = |id: &str| {
            let result = results.iter().find(|result| result["id"] == id).unwrap();
            let detail = result["body"]["detail"].as_str().unwrap_or_default().to_owned();
            (result["body"]["code"].as_str().unwrap_or_default().to_owned(), detail)
        };
        assert_eq!(of("ok"), (String::new(), String::new()));
        for (id, code, says) in [
            ("reused", "idempotency_key_reused", "đã được dùng cho một request khác"),
            ("key", "validation_failed", "không hợp lệ"),
            ("version", "precondition_failed", "Bản ghi đã bị sửa"),
            ("limited", "rate_limited", "Quá nhiều request"),
        ] {
            let (found, detail) = of(id);
            assert_eq!(found, code, "{results:?}");
            assert!(detail.contains(says), "{id}: {detail}");
        }
    })
    .await
    .unwrap();
}
