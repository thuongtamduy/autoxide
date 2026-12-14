//! Bộ đo hiệu năng của core, qua toàn bộ đường đi của một request thật: các
//! lớp HTTP của kernel → handler → service → database, dùng module mẫu `notes`.
//!
//! ```text
//! cargo bench -p autoxide-notes                                   # SQLite
//! TEST_DATABASE_URL=postgres://… cargo bench -p autoxide-notes    # Postgres
//! BENCH_NOTES_ROWS=1000000 cargo bench -p autoxide-notes          # trên 1 000 000 ghi chú gieo sẵn
//! ```
//!
//! `BENCH_NOTES_ROWS=<n>`: trước khi đo, gieo `n` ghi chú bằng cùng hàm sinh của `notes.bench_seed` (theo lô; 2 % của
//! người dùng `bench`, còn lại của 1 000 người khác, 1 % trong thùng rác), để list / đọc / ghi đo trên bảng lớn.
//!
//! Đo bốn việc: đọc một ghi chú, list một trang 50 dòng, tạo ghi chú (kèm event trong
//! cùng transaction), và tạo ghi chú từ 16 task cùng lúc. In số việc mỗi giây và thời
//! gian p50 / p95 / p99. Số gốc để so: `docs/BENCHMARKS.md`.

// Bộ đo là code công cụ: hỏng thì dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

// Module mẫu không có trong binary nên `autoxide task notes.bench_seed` không chạy được: bộ đo nạp thẳng hàm sinh
// của task (và kiểu bản ghi nó ghi) từ mã nguồn của module, thay vì mở thêm API công khai cho crate.
#[path = "../src/bench_reason.rs"]
mod bench_reason;
#[allow(dead_code, unreachable_pub)]
#[path = "../src/bench_seed.rs"]
mod bench_seed;
use bench_reason::BENCH_SEED;
#[allow(dead_code, unreachable_pub)]
#[path = "../src/entity.rs"]
mod entity;

/// Số lần đo mỗi việc (sau khi chạy nóng).
const ITERATIONS: usize = 2000;
/// Số task ghi cùng lúc.
const CONCURRENCY: usize = 16;

/// App như binary dựng (migration → start → route → mọi lớp HTTP của kernel), qua `TestApp` của testkit; người dùng
/// `bench` đọc và ghi được ghi chú của mình. Rate limit tắt: đo database và code, không đo bộ giới hạn request.
async fn app(test: &TestDatabase) -> TestApp {
    let root = root_of(DEFAULT_TENANT);
    TestApp::builder(test)
        .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "0")
        .member("bench", 1, root, &[("notes.read", Scope::Own), ("notes.write", Scope::Own)])
        .module(autoxide_notes::module())
        .build()
        .await
        .unwrap()
}

async fn send(app: &TestApp, method: &str, uri: &str, body: Option<String>) -> serde_json::Value {
    let mut request = app.request(Method::from_name(method).unwrap(), uri).token("bench");
    if let Some(body) = body {
        request = request.json(serde_json::from_str(&body).unwrap());
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    assert!(
        status == StatusCode::OK || status == StatusCode::CREATED,
        "{status}: {:?}",
        answer.json()
    );
    answer.json()
}

fn create(index: usize) -> Option<String> {
    Some(format!(r#"{{"title": "note {index} {}", "body": "benchmark"}}"#, Uuid::now_v7()))
}

/// In một dòng kết quả từ các thời gian đo được.
fn report(name: &str, mut samples: Vec<Duration>, elapsed: Duration) {
    samples.sort();
    let at = |fraction: f64| {
        let index = ((samples.len() as f64 - 1.0) * fraction).round() as usize;
        samples[index].as_secs_f64() * 1000.0
    };
    let per_second = samples.len() as f64 / elapsed.as_secs_f64();
    println!(
        "{name:<28} {per_second:>9.0}/s   p50 {:>7.3} ms   p95 {:>7.3} ms   p99 {:>7.3} ms",
        at(0.50),
        at(0.95),
        at(0.99)
    );
}

async fn measure<F, Fut>(name: &str, mut operation: F)
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    for index in 0..ITERATIONS / 10 {
        operation(index).await;
    }
    let mut samples = Vec::with_capacity(ITERATIONS);
    let started = Instant::now();
    for index in 0..ITERATIONS {
        let start = Instant::now();
        operation(index).await;
        samples.push(start.elapsed());
    }
    report(name, samples, started.elapsed());
}

fn main() {
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        TestDatabase::run(async |test| {
            let router = std::sync::Arc::new(app(test).await);
            let backend = if test.url().starts_with("postgres") { "PostgreSQL" } else { "SQLite" };
            if let Some(rows) =
                std::env::var("BENCH_NOTES_ROWS").ok().and_then(|raw| raw.parse().ok())
            {
                let tenant = router.registry().tenant_by_slug("default").await.unwrap();
                let users: Vec<Uuid> =
                    (0..1_000).map(|n| Uuid::from_u128(0xbe00_0000 + n)).collect();
                let started = Instant::now();
                let seeded =
                    bench_seed::seed(&tenant, users, vec![Uuid::from_u128(1)], rows).await.unwrap();
                println!(
                    "seeded {rows} notes ({} of `bench`) in {:.1} s",
                    seeded.admin_rows,
                    started.elapsed().as_secs_f64()
                );
            }
            println!("Autoxide core benchmark — {backend}, {ITERATIONS} operations each");

            measure("write (create note)", |index| {
                let router = router.clone();
                async move {
                    send(&router, "POST", "/api/v1/notes", create(index)).await;
                }
            })
            .await;

            let created = send(&router, "POST", "/api/v1/notes", create(usize::MAX)).await;
            let id = created["data"]["id"].as_str().unwrap().to_owned();
            measure("read (get note by id)", |_| {
                let (router, uri) = (router.clone(), format!("/api/v1/notes/{id}"));
                async move {
                    send(&router, "GET", &uri, None).await;
                }
            })
            .await;

            measure("list (page of 50)", |_| {
                let router = router.clone();
                async move {
                    let page = send(&router, "GET", "/api/v1/notes?limit=50", None).await;
                    assert_eq!(page["data"].as_array().unwrap().len(), 50);
                }
            })
            .await;

            // Ghi đồng thời: CONCURRENCY task, mỗi task một phần việc.
            let mut samples = Vec::with_capacity(ITERATIONS);
            let started = Instant::now();
            let tasks: Vec<_> = (0..CONCURRENCY)
                .map(|worker| {
                    let router = router.clone();
                    tokio::spawn(async move {
                        let mut times = Vec::new();
                        for index in 0..ITERATIONS / CONCURRENCY {
                            let start = Instant::now();
                            send(
                                &router,
                                "POST",
                                "/api/v1/notes",
                                create(worker * 100_000 + index),
                            )
                            .await;
                            times.push(start.elapsed());
                        }
                        times
                    })
                })
                .collect();
            for task in tasks {
                samples.extend(task.await.unwrap());
            }
            report(&format!("concurrent write ({CONCURRENCY} tasks)"), samples, started.elapsed());
        })
        .await
        .unwrap();
    });
}
