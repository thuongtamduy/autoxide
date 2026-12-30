//! `Routes::slow_body`: thân request đang chảy thì không bị cắt ở hạn chung của request; nhỏ giọt, quá trần của route, hay
//! handler chạy lâu sau khi thân đã xong thì bị cắt. Route không khai giữ nguyên hạn chung. Kèm `Idempotency-Key`: khoá của
//! key dài hơn thời gian lệnh còn có thể chạy.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Routes, State, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::http::{Extras, Upload};
use autoxide_kernel::unstable::idempotency::{Begin, IdempotencyStore, StoredResponse};
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase};
use axum::body::{Body, Bytes};
use axum::http::Request;
use futures_util::StreamExt as _;
use uuid::Uuid;

use crate::http::{default_config, problem, send};

async fn length(upload: Upload) -> Result<Data<usize>, Error> {
    let mut bytes = upload.into_stream(|_| Error::bad_request("slow.cut", "Cut."));
    let mut length = 0;
    while let Some(chunk) = bytes.next().await {
        length += chunk?.len();
    }
    Ok(Data { data: length })
}

/// Receive a large body.
#[endpoint(post, path = "/patient", public, responses((status = 200, description = "Its length.", body = Data<usize>)))]
async fn patient(upload: Upload) -> Result<Data<usize>, Error> {
    length(upload).await
}

/// Receive a body like any other route.
#[endpoint(post, path = "/plain", public, responses((status = 200, description = "Its length.", body = Data<usize>)))]
async fn plain(upload: Upload) -> Result<Data<usize>, Error> {
    length(upload).await
}

/// Receive a body on a route with a long limit.
#[endpoint(post, path = "/burst", public, responses((status = 200, description = "Its length.", body = Data<usize>)))]
async fn burst(upload: Upload) -> Result<Data<usize>, Error> {
    length(upload).await
}

/// Receive a body, then work forever.
#[endpoint(post, path = "/stuck", public, responses((status = 200, description = "Never.", body = Data<usize>)))]
async fn stuck(upload: Upload) -> Result<Data<usize>, Error> {
    length(upload).await?;
    std::future::pending().await
}

const LIMIT: Duration = Duration::from_millis(400);
const LONGEST: Duration = Duration::from_millis(2000);

fn app() -> axum::Router {
    let mut config = default_config();
    config.request_timeout = LIMIT;
    let patient: Routes = routes![patient, stuck];
    let plain: Routes = routes![plain];
    // Trần một giờ: chỉ luật im lặng cắt được trong bài này.
    let burst: Routes = routes![burst];
    let routes =
        patient.slow_body(LONGEST).merge(burst.slow_body(Duration::from_secs(3600))).merge(plain);
    let modules = vec![("slow", routes)];
    autoxide_kernel::unstable::http::build(&config, Routes::new(), modules, Extras::default())
        .router
        .into_axum()
}

/// Gửi `count` mảnh `size` byte, mỗi mảnh sau `pause`.
async fn post(path: &str, size: usize, count: usize, pause: Duration) -> axum::response::Response {
    let pieces = futures_util::stream::iter(0..count).then(move |_| async move {
        tokio::time::sleep(pause).await;
        Ok::<_, std::io::Error>(Bytes::from(vec![7; size]))
    });
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/slow/{path}"))
        .body(Body::from_stream(pieces))
        .unwrap();
    send(app(), request).await
}

#[tokio::test]
async fn than_dang_chay_khong_bi_cat_nho_giot_thi_bi_cat() {
    let pause = Duration::from_millis(50);
    // 1 KiB mỗi 50 ms trong ít nhất 800 ms: gấp đôi hạn chung, nhanh hơn mức chậm nhất.
    let flowing = async {
        let response = post("patient", 1024, 16, pause).await;
        assert_eq!(crate::http::json(response).await["data"], 16 * 1024);
    };
    // Cùng thân đó ở route không khai: hạn chung cắt.
    let undeclared =
        async { problem(post("plain", 1024, 16, pause).await, 503, "request_timeout").await };
    // Một byte mỗi 50 ms: không đủ nhanh.
    let trickle = async {
        let answer = post("patient", 1, usize::MAX, pause).await;
        problem(answer, 503, "request_body_too_slow").await
    };
    // Nhanh mà không bao giờ hết: trần của route.
    let endless = async {
        let answer = post("patient", 1024, usize::MAX, pause).await;
        problem(answer, 503, "request_body_too_slow").await
    };
    // Gửi dồn 256 KiB rồi im: phần đã gửi không mua được thời gian im lặng.
    let burst = async {
        let pieces = futures_util::stream::iter([Ok::<_, std::io::Error>(vec![7; 256 * 1024])]);
        let body = Body::from_stream(pieces.chain(futures_util::stream::pending()));
        let request = Request::builder().method("POST").uri("/api/v1/slow/burst").body(body);
        problem(send(app(), request.unwrap()).await, 503, "request_body_too_slow").await
    };
    // Không gửi byte nào.
    let silent = async {
        let answer = post("patient", 1, 1, Duration::from_secs(3600)).await;
        problem(answer, 503, "request_body_too_slow").await
    };
    // Thân tới đủ rồi handler treo: hạn chung tính từ lúc thân xong.
    let stuck =
        async { problem(post("stuck", 1024, 2, pause).await, 503, "request_timeout").await };
    tokio::join!(flowing, undeclared, trickle, endless, burst, silent, stuck);
}

/// Nơi lưu key ghi lại khoá được xin cho từng lệnh, và số lệnh được nhận chạy.
#[derive(Default)]
struct Locks {
    kept: MemoryIdempotencyStore,
    asked: Mutex<Vec<Duration>>,
}

#[async_trait::async_trait]
impl IdempotencyStore for Locks {
    async fn begin(
        &self,
        tenant: &TenantContext,
        scope: &str,
        key: &str,
        fingerprint: &str,
        locked_until: Timestamp,
    ) -> Result<Begin, Error> {
        let lock = locked_until.since(Timestamp::now());
        self.asked.lock().unwrap().push(Duration::from_secs(lock.as_secs().unsigned_abs() + 1));
        self.kept.begin(tenant, scope, key, fingerprint, locked_until).await
    }

    async fn complete(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        response: StoredResponse,
    ) -> Result<bool, Error> {
        self.kept.complete(tenant, id, response).await
    }

    async fn abandon(&self, tenant: &TenantContext, id: Uuid) -> Result<bool, Error> {
        self.kept.abandon(tenant, id).await
    }
}

/// Số lần handler của [`Slow`] chạy.
type Runs = Arc<AtomicUsize>;

/// Store a body, counting the runs.
#[endpoint(post, path = "/keyed", signed_in, responses((status = 200, description = "Its length.", body = Data<usize>)))]
async fn keyed(State(runs): State<Runs>, upload: Upload) -> Result<Data<usize>, Error> {
    runs.fetch_add(1, Ordering::SeqCst);
    length(upload).await
}

/// The same on a route with the plain timeout.
#[endpoint(post, path = "/usual", signed_in, responses((status = 200, description = "Its length.", body = Data<usize>)))]
async fn usual(State(runs): State<Runs>, upload: Upload) -> Result<Data<usize>, Error> {
    runs.fetch_add(1, Ordering::SeqCst);
    length(upload).await
}

struct Slow(Runs);

const KEYED_LONGEST: Duration = Duration::from_secs(300);

impl Module for Slow {
    fn manifest(&self) -> Manifest {
        Manifest::new("slow", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let keyed: Routes<Runs> = routes![keyed];
        let usual: Routes<Runs> = routes![usual];
        let routes = keyed.slow_body(KEYED_LONGEST).merge(usual).body_limit(1024 * 1024);
        context.routes(routes.with_state(self.0.clone()))
    }
}

/// Lệnh có `Idempotency-Key` mà thân tới lâu hơn hạn chung: khoá dài hơn trần nhận thân cộng hạn xử lý, nên lần gửi lại lúc
/// lần đầu còn chạy là 409 và lệnh chạy đúng một lần. Thân nhỏ (lớp idempotency đọc trước) cũng được chờ. Route thường giữ
/// nguyên khoá và hạn.
#[tokio::test]
async fn key_giu_khoa_suot_luc_than_toi() {
    TestDatabase::run(async |test| {
        let (runs, locks) = (Runs::default(), Arc::new(Locks::default()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS", "1")
            .setting("AUTOXIDE_HTTP_BODY_LIMIT_BYTES", "4096")
            .user("ada", 0xada, &[])
            .provide::<dyn IdempotencyStore>(locks.clone())
            .module(Slow(runs.clone()))
            .build()
            .await
            .unwrap();
        // `count` mảnh 1 KiB, mỗi mảnh sau 450 ms; `declared`: có khai độ dài.
        let post = async |path: &str, key: &str, count: usize, declared: bool| {
            let pieces = futures_util::stream::iter(0..count).then(|_| async {
                tokio::time::sleep(Duration::from_millis(450)).await;
                Ok::<_, std::io::Error>(Bytes::from(vec![7; 1024]))
            });
            let mut request = Request::builder()
                .method("POST")
                .uri(format!("/api/v1/slow/{path}"))
                .header("authorization", "Bearer ada")
                .header("idempotency-key", key);
            if declared {
                request = request.header("content-length", count * 1024);
            }
            let request = request.body(Body::from_stream(pieces)).unwrap();
            send(app.router().into_axum(), request).await
        };
        let ran = || runs.load(Ordering::SeqCst);

        // Lần đầu chạy hơn 5 giây với hạn chung 1 giây. Gửi lại khi hạn chung đã qua mà thân còn đang tới.
        let again = async {
            tokio::time::sleep(Duration::from_millis(1700)).await;
            problem(post("keyed", "a", 12, true).await, 409, "idempotency_key_in_progress").await
        };
        let (first, _) = tokio::join!(post("keyed", "a", 12, true), again);
        assert_eq!(first.status(), 200);
        assert_eq!(ran(), 1);
        // Khoá: trần nhận thân, cộng hạn xử lý, và còn dư.
        let asked = || locks.asked.lock().unwrap().clone();
        assert!(asked()[0] > KEYED_LONGEST + Duration::from_secs(1), "{:?}", asked());
        // Kết quả lần đầu đã được lưu: gửi lại sau đó không chạy lệnh nữa.
        problem(post("keyed", "a", 12, true).await, 409, "idempotency_key_used_streamed").await;
        assert_eq!(ran(), 1);

        let small = asked().len();
        // Thân nhỏ, tới trong gần 2 giây: được đọc trước mà không bị cắt, rồi phát lại được.
        for _ in 0..2 {
            assert_eq!(post("keyed", "b", 4, true).await.status(), 200);
        }
        assert_eq!(ran(), 2);

        // Route thường: cùng thân đó bị cắt ở hạn chung, khoá không dài thêm.
        problem(post("usual", "c", 6, true).await, 503, "request_timeout").await;
        let before = asked().len();
        post("usual", "d", 12, true).await;
        assert!(asked()[before] < Duration::from_secs(60), "{:?}", asked());
        // Thân đã đọc trước mà handler còn có thể có thêm một hạn nữa: khoá dài hơn của route thường.
        assert!(asked()[small] > asked()[before], "{:?}", asked());
    })
    .await
    .unwrap();
}
