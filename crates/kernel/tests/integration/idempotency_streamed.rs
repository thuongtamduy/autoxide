//! Route nhận thân lớn hơn giới hạn mặc định: lớp idempotency không đọc trước thân đó, dấu của request chỉ có độ dài.
//! Gửi lại cùng `Idempotency-Key` sau khi lần đầu xong thì KHÔNG phát lại câu trả lời đã lưu (có thể là của nội dung
//! khác cùng cỡ) mà trả 409 `idempotency_key_used_streamed`; handler không chạy lần hai. Thân nhỏ vẫn phát lại như cũ.
//! Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Body;
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::response::Data;
use autoxide_kernel::unstable::http::BodyLimit;
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};

const UPLOAD: Permission = Permission::new("bulk.upload", "Upload.");

/// Số lần handler chạy.
static RUNS: AtomicUsize = AtomicUsize::new(0);

/// Upload a body; returns its first byte.
#[autoxide_kernel::http::endpoint(post, path = "/", permission = "bulk.upload", responses(
    (status = 200, description = "Stored.", body = Data<String>),
))]
async fn upload(principal: Principal, body: Body) -> Result<Data<String>, Error> {
    principal.require(&UPLOAD)?;
    RUNS.fetch_add(1, Ordering::SeqCst);
    let first = body.0.first().map(|byte| char::from(*byte).to_string()).unwrap_or_default();
    Ok(Data { data: first })
}

struct Bulk;

impl Module for Bulk {
    fn manifest(&self) -> Manifest {
        Manifest::new("bulk", "")
            .permissions([UPLOAD])
            .body_limits([BodyLimit::post("/", 64 * 1024)])
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), Error> {
        context.routes(autoxide_kernel::routes![upload])?;
        Ok(())
    }
}

#[tokio::test]
async fn than_streamed_cung_key_khong_phat_lai_cau_tra_loi_cu() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_BODY_LIMIT_BYTES", "1024")
            .user("uploader", 1, &["bulk.upload"])
            .provide::<dyn IdempotencyStore>(Arc::new(
                autoxide_testkit::MemoryIdempotencyStore::default(),
            ))
            .module(Bulk)
            .build()
            .await
            .unwrap();
        let send = async |key: &str, body: Vec<u8>| {
            app.post("/api/v1/bulk")
                .token("uploader")
                .header("Idempotency-Key", key)
                .header("content-type", "application/octet-stream")
                // Như client HTTP thật: nêu độ dài (không nêu thì mọi thân của route này coi là chảy thẳng).
                .header("content-length", &body.len().to_string())
                .bytes(body)
                .send()
                .await
                .unwrap()
        };
        let before = RUNS.load(Ordering::SeqCst);
        // Thân lớn (4 KB > 1 KB mặc định): cùng key, cùng cỡ, khác nội dung.
        let key = uuid::Uuid::now_v7().to_string();
        let first = send(&key, vec![b'a'; 4096]).await;
        assert_eq!(first.status_code(), StatusCode::OK, "{}", first.text());
        assert_eq!(first.json()["data"], "a");
        let second = send(&key, vec![b'b'; 4096]).await;
        assert_eq!(second.status_code(), StatusCode::CONFLICT, "{}", second.text());
        assert_eq!(second.json()["code"], "idempotency_key_used_streamed");
        assert_eq!(RUNS.load(Ordering::SeqCst), before + 1);

        // Thân nhỏ: phát lại như cũ.
        let key = uuid::Uuid::now_v7().to_string();
        let first = send(&key, vec![b'c'; 100]).await;
        assert_eq!(first.status_code(), StatusCode::OK, "{}", first.text());
        let again = send(&key, vec![b'c'; 100]).await;
        assert_eq!(again.status_code(), StatusCode::OK, "{}", again.text());
        assert_eq!(again.json()["data"], "c");
        assert_eq!(RUNS.load(Ordering::SeqCst), before + 2);
    })
    .await
    .unwrap();
}
