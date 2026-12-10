//! Trần chung cho lệnh có `Idempotency-Key` chạy tách ra (`AUTOXIDE_HTTP_MAX_CONNECTIONS`): hết chỗ thì lệnh mới trả
//! 503 `request_not_started` ngay, không giữ khoá (gửi lại cùng key là chạy); lần gửi lại của lệnh đang chạy vẫn nhận
//! 409 ngay, không tốn chỗ. Chạy trên database gate đang chọn.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase};
use tokio::sync::Notify;

static STARTED: Notify = Notify::const_new();
static RELEASE: Notify = Notify::const_new();

/// Wait until the test lets the command go on.
#[autoxide_kernel::http::endpoint(post, path = "/hold", signed_in,
    responses((status = 200, description = "Done.", body = Data<bool>)))]
async fn hold(_principal: Principal) -> Data<bool> {
    STARTED.notify_one();
    RELEASE.notified().await;
    Data { data: true }
}

/// Answer at once.
#[autoxide_kernel::http::endpoint(post, path = "/quick", signed_in,
    responses((status = 200, description = "Done.", body = Data<bool>)))]
async fn quick(_principal: Principal) -> Data<bool> {
    Data { data: true }
}

struct Slots;

impl Module for Slots {
    fn manifest(&self) -> Manifest {
        Manifest::new("slots", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(autoxide_kernel::routes![hold, quick])
    }
}

#[tokio::test]
async fn het_cho_thi_lenh_moi_chua_chay_va_gui_lai_duoc() {
    TestDatabase::run(async |test| {
        let app = Arc::new(
            TestApp::builder(test)
                .setting("AUTOXIDE_HTTP_MAX_CONNECTIONS", "1")
                .user("ann", 1, &[])
                .provide::<dyn IdempotencyStore>(Arc::new(MemoryIdempotencyStore::default()))
                .module(Slots)
                .build()
                .await
                .unwrap(),
        );
        let post = |path: &'static str, key: &'static str| {
            let app = app.clone();
            async move {
                app.post(&format!("/api/v1/slots/{path}"))
                    .token("ann")
                    .header("idempotency-key", key)
                    .unchecked()
                    .send()
                    .await
                    .unwrap()
            }
        };
        // Lệnh thứ nhất giữ chỗ duy nhất.
        let first = tokio::spawn(post("hold", "k-hold"));
        tokio::time::timeout(Duration::from_secs(10), STARTED.notified()).await.unwrap();

        // Lệnh mới: hết chỗ, trả ngay 503 chưa chạy (không chờ).
        let busy =
            tokio::time::timeout(Duration::from_secs(5), post("quick", "k-quick")).await.unwrap();
        assert_eq!(busy.status_code(), StatusCode::SERVICE_UNAVAILABLE, "{}", busy.text());
        assert_eq!(busy.json()["code"], "request_not_started", "{}", busy.text());
        assert_eq!(busy.header("retry-after"), "1");
        // Gửi lại lệnh đang chạy: 409 ngay, không tốn chỗ.
        let again =
            tokio::time::timeout(Duration::from_secs(5), post("hold", "k-hold")).await.unwrap();
        assert_eq!(again.status_code(), StatusCode::CONFLICT, "{}", again.text());

        RELEASE.notify_one();
        assert_eq!(first.await.unwrap().status_code(), StatusCode::OK);
        // Khoá của lệnh chưa chạy không bị giữ: gửi lại cùng key là chạy.
        let retried = post("quick", "k-quick").await;
        assert_eq!(retried.status_code(), StatusCode::OK, "{}", retried.text());
    })
    .await
    .unwrap();
}
