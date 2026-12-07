//! Lô ghi đồng bộ (`POST /api/v1/kernel/sync/batch`) tính MỖI lệnh ghi vào cả ba giới hạn request (theo địa chỉ,
//! theo API key, theo khách), như mỗi field GraphQL: lô tới 100 lệnh không còn là một request. Lệnh vượt giới hạn
//! không chạy, trả 429 trong kết quả của nó; gửi lại cùng key sau đó thì chạy. Chạy trên cả SQLite và Postgres.

use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::unstable::sync::SyncResource;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const TALLY_WRITE: Permission = Permission::new("tally.write", "Count things.");

/// Số lần lệnh ghi chạy, theo bài test (các bài chạy song song).
static RUNS: [AtomicUsize; 4] =
    [AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0)];

/// Count one thing.
#[autoxide_kernel::http::endpoint(post, path = "/marks/{slot}", permission = "tally.write",
    params(("slot" = usize, Path, description = "Which counter.")),
    responses((status = 200, description = "Counted.", body = Data<bool>)))]
async fn mark(
    principal: Principal,
    autoxide_kernel::http::Path(slot): autoxide_kernel::http::Path<usize>,
) -> Result<Data<bool>, Error> {
    principal.require(&TALLY_WRITE)?;
    if let Some(runs) = RUNS.get(slot) {
        runs.fetch_add(1, Ordering::SeqCst);
    }
    Ok(Data { data: true })
}

struct Tally;

impl Module for Tally {
    fn manifest(&self) -> Manifest {
        Manifest::new("tally", "").permissions([TALLY_WRITE]).unstable(|unstable| {
            unstable.sync_resources([SyncResource::new("marks", "/marks", TALLY_WRITE, "Marks.")])
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(autoxide_kernel::routes![mark])?;
        Ok(())
    }
}

/// `count` lệnh ghi vào bộ đếm `slot`, mỗi lệnh một key riêng.
fn writes(slot: usize, count: usize) -> Value {
    let operations: Vec<Value> = (0..count)
        .map(|index| {
            json!({"id": format!("w{index}"), "method": "POST",
                   "path": format!("/api/v1/tally/marks/{slot}"),
                   "idempotency_key": Uuid::now_v7().to_string()})
        })
        .collect();
    Value::Array(operations)
}

/// Trạng thái HTTP và mã lỗi (nếu có) của từng lệnh trong kết quả lô.
async fn batch(app: &TestApp, token: &str, operations: &Value) -> Vec<(u64, String)> {
    let answer = app
        .post("/api/v1/kernel/sync/batch")
        .token(token)
        .header("x-forwarded-for", "203.0.113.9")
        .json(json!({ "operations": operations }))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| {
            let code = result["body"]["code"].as_str().unwrap_or_default().to_owned();
            (result["status"].as_u64().unwrap(), code)
        })
        .collect()
}

/// Ứng dụng có module `tally`, mọi giới hạn tắt trừ những gì `settings` bật; địa chỉ client đọc từ
/// `X-Forwarded-For` (request của test không qua socket).
async fn app(
    test: &TestDatabase,
    settings: &[(&str, &str)],
    people: impl FnOnce(TestAppBuilder) -> TestAppBuilder,
) -> TestApp {
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")
        .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "0")
        .setting("AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE", "0")
        .setting("AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE", "0");
    for (name, value) in settings {
        builder = builder.setting(name, value);
    }
    people(builder).module(Tally).build().await.unwrap()
}

fn statuses(results: &[(u64, String)]) -> Vec<u64> {
    results.iter().map(|(status, _)| *status).collect()
}

/// Burst 3 theo API key: request lô dùng một lượt, hai lệnh đầu dùng hai lượt còn lại, hai lệnh sau 429.
#[tokio::test]
async fn moi_lenh_ghi_tinh_vao_gioi_han_theo_api_key() {
    TestDatabase::run(async |test| {
        let robot = Principal::new(Uuid::from_u128(9), ["tally.write".to_owned()])
            .via_api_key(Uuid::from_u128(10));
        let limits = [
            ("AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE", "1"),
            ("AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_BURST", "3"),
        ];
        let app = app(test, &limits, |builder| builder.principal("robot", robot)).await;
        let before = RUNS[0].load(Ordering::SeqCst);
        let results = batch(&app, "robot", &writes(0, 4)).await;
        assert_eq!(statuses(&results), [200, 200, 429, 429], "{results:?}");
        assert_eq!(results[2].1, "rate_limited");
        assert_eq!(RUNS[0].load(Ordering::SeqCst) - before, 2);
    })
    .await
    .unwrap();
}

/// Burst 3 theo khách: như trên với `tenant_rate_limited`.
#[tokio::test]
async fn moi_lenh_ghi_tinh_vao_gioi_han_theo_khach() {
    TestDatabase::run(async |test| {
        let limits = [
            ("AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE", "1"),
            ("AUTOXIDE_HTTP_RATE_LIMIT_TENANT_BURST", "3"),
        ];
        let app = app(test, &limits, |builder| {
            builder.tenant("a").user_in("a", "ann", 1, &["tally.write"])
        })
        .await;
        let before = RUNS[1].load(Ordering::SeqCst);
        let results = batch(&app, "ann", &writes(1, 4)).await;
        assert_eq!(statuses(&results), [200, 200, 429, 429], "{results:?}");
        assert_eq!(results[3].1, "tenant_rate_limited");
        assert_eq!(RUNS[1].load(Ordering::SeqCst) - before, 2);
    })
    .await
    .unwrap();
}

/// Burst 3 theo địa chỉ client: như trên; lệnh bị chặn gửi lại sau thì chạy.
#[tokio::test]
async fn moi_lenh_ghi_tinh_vao_gioi_han_theo_dia_chi() {
    TestDatabase::run(async |test| {
        let limits = [
            ("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "60"),
            ("AUTOXIDE_HTTP_RATE_LIMIT_BURST", "3"),
        ];
        let app = app(test, &limits, |builder| builder.user("ann", 1, &["tally.write"])).await;
        let before = RUNS[2].load(Ordering::SeqCst);
        let operations = writes(2, 4);
        let results = batch(&app, "ann", &operations).await;
        assert_eq!(statuses(&results), [200, 200, 429, 429], "{results:?}");
        assert_eq!(results[2].1, "rate_limited");
        assert_eq!(RUNS[2].load(Ordering::SeqCst) - before, 2);
        // Mức 60 / phút: chờ đủ ba lượt rồi gửi lại hai lệnh bị chặn — chạy.
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        let third = batch(&app, "ann", &json!([operations[2], operations[3]])).await;
        assert_eq!(statuses(&third), [200, 200], "{third:?}");
        assert_eq!(RUNS[2].load(Ordering::SeqCst) - before, 4);
    })
    .await
    .unwrap();
}

/// Lệnh trong lô qua cùng các chốt như request REST: `%00` trong URL bị từ chối (`invalid_character`) như ở router
/// chính; đường dẫn không phải URI hợp lệ (dấu cách, chữ không ASCII) làm cả lô 422 trước khi chạy lệnh nào, không
/// phải 500 sau khi các lệnh trước đã chạy.
#[tokio::test]
async fn lenh_trong_lo_qua_cung_chot_url_nhu_rest() {
    TestDatabase::run(async |test| {
        let app = app(test, &[], |builder| builder.tenant("a").user_in("a", "ann", 1, &["tally.write"])).await;
        let key = || Uuid::now_v7().to_string();
        let operations = json!([
            {"id": "nul", "method": "POST", "path": "/api/v1/tally/marks/9?x=%00", "idempotency_key": key()},
        ]);
        let results = batch(&app, "ann", &operations).await;
        assert_eq!(results, [(400, "invalid_character".to_owned())], "{results:?}");

        for path in ["/api/v1/tally/marks/3 x", "/api/v1/tally/marks/é"] {
            let operations = json!([
                {"id": "ok", "method": "POST", "path": "/api/v1/tally/marks/3", "idempotency_key": key()},
                {"id": "bad", "method": "POST", "path": path, "idempotency_key": key()},
            ]);
            let answer = app
                .post("/api/v1/kernel/sync/batch")
                .token("ann")
                .json(json!({ "operations": operations }))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{path}: {}", answer.text());
            assert_eq!(answer.json()["errors"][0]["field"], "operations[1].path", "{}", answer.text());
            assert_eq!(RUNS[3].load(Ordering::SeqCst), 0, "{path}: no write ran");
        }
    })
    .await
    .unwrap();
}
