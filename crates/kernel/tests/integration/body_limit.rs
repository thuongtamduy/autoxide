//! `Routes::body_limit`: trần thân request riêng của route, nhỏ hay lớn hơn mức chung; vượt thì 413 `Problem` mang con
//! số của route, dù có `Content-Length` hay không, có `Idempotency-Key` hay không, và cùng `no_store`. Route khác giữ mức
//! chung. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::access::Permission;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Body, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_kernel::unstable::sync::SyncResource;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase, TestResponse};
use serde::Deserialize;
use serde_json::json;

const LIMITED_WRITE: Permission = Permission::new("limited.write", "Write texts.");

const SHARED: usize = 2048;
const SMALL: usize = 512;
const LARGE: usize = 8192;

/// Số lần một handler chạy: thân bị từ chối thì không handler nào được chạy.
type Runs = Arc<AtomicUsize>;

/// A text.
#[derive(Debug, Deserialize, Validate, Schema)]
struct Text {
    /// The text.
    text: String,
}

fn length(runs: &Runs, input: &Text) -> Data<usize> {
    runs.fetch_add(1, Ordering::SeqCst);
    Data { data: input.text.len() }
}

/// A public form with a small limit.
#[endpoint(post, path = "/small", public, request_body = Text, responses(
    (status = 200, description = "Length.", body = Data<usize>),
    (status = 413, description = "Too long.", body = Problem),
))]
async fn small(State(runs): State<Runs>, ValidJson(input): ValidJson<Text>) -> Data<usize> {
    length(&runs, &input)
}

/// The same path with another method: the limit is of the endpoint.
#[endpoint(put, path = "/small", signed_in, request_body = Text, responses(
    (status = 200, description = "Length.", body = Data<usize>),
    (status = 413, description = "Too long.", body = Problem),
))]
async fn shared(State(runs): State<Runs>, ValidJson(input): ValidJson<Text>) -> Data<usize> {
    length(&runs, &input)
}

/// Takes more than the shared limit, inside nested routes.
#[endpoint(post, path = "/{id}/large", signed_in, params(("id" = String, Path)),
    request_body(content = Vec<u8>, content_type = "application/octet-stream"), responses(
    (status = 200, description = "Length.", body = Data<usize>),
    (status = 413, description = "Too long.", body = Problem),
))]
async fn large(State(runs): State<Runs>, body: Body) -> Data<usize> {
    runs.fetch_add(1, Ordering::SeqCst);
    Data { data: body.0.len() }
}

struct Limited(Runs);

impl Module for Limited {
    fn manifest(&self) -> Manifest {
        Manifest::new("limited", "").permissions([LIMITED_WRITE]).unstable(|unstable| {
            unstable.sync_resources([SyncResource::new("small", "/small", LIMITED_WRITE, "Texts.")])
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let form: Routes<Runs> = routes![small];
        let other: Routes<Runs> = routes![shared];
        let upload: Routes<Runs> = routes![large];
        // Gọi lại thì con số sau thay con số trước; `no_store` gọi sau không xoá trần đã đặt.
        let form = form.body_limit(1).body_limit(SMALL).no_store();
        let routes = form.merge(other).nest("/in", upload.body_limit(LARGE));
        context.routes(routes.with_state(self.0.clone()))
    }
}

async fn app(test: &TestDatabase, runs: &Runs) -> TestApp {
    TestApp::builder(test)
        .module(Limited(runs.clone()))
        .setting("AUTOXIDE_HTTP_BODY_LIMIT_BYTES", &SHARED.to_string())
        .user("ada", 1, &["limited.write"])
        .provide::<dyn IdempotencyStore>(Arc::new(MemoryIdempotencyStore::default()))
        .build()
        .await
        .unwrap()
}

/// Thân JSON dài đúng `bytes` byte.
fn text(bytes: usize) -> Vec<u8> {
    let frame = br#"{"text":""}"#.len();
    format!(r#"{{"text":"{}"}}"#, "x".repeat(bytes - frame)).into_bytes()
}

fn assert_too_large(answer: &TestResponse, limit: usize, case: &str) {
    assert_eq!(answer.status_code(), StatusCode::PAYLOAD_TOO_LARGE, "{case}: {}", answer.text());
    assert!(answer.header("content-type").starts_with("application/problem+json"), "{case}");
    let problem = answer.json();
    assert_eq!(problem["code"], "payload_too_large", "{case}");
    assert_eq!(problem["status"], 413, "{case}");
    let detail = problem["detail"].as_str().unwrap();
    assert!(detail.contains(&format!("{limit} bytes")), "{case}: {detail}");
}

#[tokio::test]
async fn tran_rieng_tung_route_tra_413_dung_problem() {
    TestDatabase::run(async |test| {
        let runs = Runs::default();
        let app = app(test, &runs).await;
        const SMALL_PATH: &str = "/api/v1/limited/small";
        const JSON: &str = "application/json";

        // Đúng trần thì qua; hơn một byte thì 413 — nêu độ dài, không nêu độ dài (đếm dần), có hay không có người gọi
        // cùng `Idempotency-Key` (lớp idempotency đọc thân trước).
        let exact = app
            .post(SMALL_PATH)
            .header("content-type", JSON)
            .bytes(text(SMALL))
            .send()
            .await
            .unwrap();
        assert_eq!(exact.status_code(), StatusCode::OK, "{}", exact.text());
        assert_eq!(runs.swap(0, Ordering::SeqCst), 1);
        for signed_in in [false, true] {
            for announced in [false, true] {
                let case = format!("signed_in={signed_in} announced={announced}");
                let mut request = app.post(SMALL_PATH).header("content-type", JSON);
                if signed_in {
                    request = request.token("ada");
                }
                let body = text(SMALL + 1);
                request = if announced {
                    request.header("content-length", &body.len().to_string()).bytes(body)
                } else {
                    request.chunks(body.chunks(100).map(<[u8]>::to_vec))
                };
                let answer = request.send().await.unwrap();
                assert_too_large(&answer, SMALL, &case);
                assert_eq!(answer.header("cache-control"), "no-store", "{case}");
            }
        }
        assert_eq!(runs.load(Ordering::SeqCst), 0, "không handler nào chạy");

        // Method khác trên cùng path: mức chung, không `no-store`.
        let put = async |bytes: usize| {
            let request = app.put(SMALL_PATH).token("ada").header("content-type", JSON);
            request.bytes(text(bytes)).send().await.unwrap()
        };
        let answer = put(SMALL + 1).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let answer = put(SHARED + 1).await;
        assert_too_large(&answer, SHARED, "mức chung");
        assert_ne!(answer.header("cache-control"), "no-store");

        // Trần lớn hơn mức chung, ở route lồng có tham số.
        let upload = async |bytes: usize| {
            app.post("/api/v1/limited/in/7/large")
                .token("ada")
                .header("content-type", "application/octet-stream")
                .header("content-length", &bytes.to_string())
                .bytes(vec![b'x'; bytes])
                .send()
                .await
                .unwrap()
        };
        let answer = upload(LARGE).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(answer.json()["data"], LARGE);
        assert_too_large(&upload(LARGE + 1).await, LARGE, "trần lớn");
    })
    .await
    .unwrap();
}

/// Field GraphQL chạy chính handler REST: cùng trần, dù thân của cả request GraphQL có trần riêng lớn hơn.
#[tokio::test]
async fn field_graphql_cung_tran() {
    TestDatabase::run(async |test| {
        let runs = Runs::default();
        let app = app(test, &runs).await;
        let call = async |length: usize| {
            let query = "mutation($text: String!) { limited_small(input: {text: $text}) }";
            let body = json!({"query": query, "variables": {"text": "x".repeat(length)}});
            let answer =
                app.post("/api/v1/graphql").token("ada").json(body).unchecked().send().await;
            answer.unwrap().json()
        };
        let accepted = call(10).await;
        assert_eq!(accepted["data"]["limited_small"], 10, "{accepted}");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        let refused = call(SMALL).await;
        assert_eq!(refused["errors"][0]["extensions"]["code"], "payload_too_large", "{refused}");
        assert_eq!(runs.load(Ordering::SeqCst), 1, "handler không chạy");
    })
    .await
    .unwrap();
}

/// Lệnh trong lô ghi đồng bộ cũng vậy.
#[tokio::test]
async fn lenh_trong_lo_dong_bo_cung_tran() {
    TestDatabase::run(async |test| {
        let runs = Runs::default();
        let app = app(test, &runs).await;
        let write = |id: &str, length: usize| {
            json!({"id": id, "method": "POST", "path": "/api/v1/limited/small",
                   "idempotency_key": uuid::Uuid::now_v7().to_string(),
                   "body": {"text": "x".repeat(length)}})
        };
        let batch = json!({"operations": [write("ok", 10), write("long", SMALL)]});
        let answer =
            app.post("/api/v1/kernel/sync/batch").token("ada").json(batch).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let results = answer.json()["data"].clone();
        assert_eq!(results[0]["status"], 200, "{results}");
        assert_eq!(results[1]["status"], 413, "{results}");
        assert_eq!(results[1]["body"]["code"], "payload_too_large", "{results}");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    })
    .await
    .unwrap();
}
