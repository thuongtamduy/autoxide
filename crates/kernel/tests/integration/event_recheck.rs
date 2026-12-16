//! Stream event đang mở xét lại người gọi mỗi `AUTOXIDE_EVENTS_RECHECK_SECONDS` (mô hình mối đe doạ 04/12): gỡ quyền
//! thì SSE thôi gửi event không còn được xem trong vài giây, thu hồi token thì SSE đóng — không đợi hết 30 phút đời
//! kết nối. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event, EventInfo, Outbox};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, TenantHint};
use autoxide_testkit::{TestApp, TestDatabase};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt as _;
use serde::Serialize;
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::stream_probe::{Probe, recorder};

/// Số đo khung đã xếp vào bộ đệm của kết nối stream.
const QUEUED: &str = "kernel_event_stream_frames_queued_total";

const NOTES_READ: Permission = Permission::new("notes.read", "Read notes.");
const SECRETS_READ: Permission = Permission::new("notes.secrets_read", "Read secret notes.");

#[derive(Serialize)]
struct NoteCreated {
    title: String,
}

impl Event for NoteCreated {
    const NAME: &'static str = "notes.note_created";
}

#[derive(Serialize)]
struct SecretCreated {
    title: String,
}

impl Event for SecretCreated {
    const NAME: &'static str = "notes.secret_created";
}

struct Notes(Arc<Mutex<Option<Outbox>>>);

impl Module for Notes {
    fn manifest(&self) -> Manifest {
        Manifest::new("notes", "")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_events",
                    |plan| {
                        autoxide_kernel::migration::helper_tables(
                            plan,
                            "notes",
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                    |plan| {
                        autoxide_kernel::migration::drop_helper_tables(
                            plan,
                            "notes",
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                )]
            })
            .permissions([NOTES_READ, SECRETS_READ])
            .events([
                EventInfo::new("notes.note_created", "A note was created.").streamable(NOTES_READ),
                EventInfo::new("notes.secret_created", "A secret note was created.")
                    .streamable(SECRETS_READ),
            ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel::<Outbox>()?);
        Ok(())
    }
}

/// Bộ xác thực đổi được giữa chừng: token → người gọi (gỡ token = thu hồi, thay người gọi = đổi quyền).
#[derive(Default)]
struct Tokens(Mutex<HashMap<String, Principal>>, Mutex<Option<u16>>, AtomicUsize, AtomicUsize);

impl Tokens {
    fn set(&self, token: &str, permissions: &[&str]) {
        let principal = Principal::new(
            Uuid::from_u128(0xada),
            permissions.iter().map(|permission| (*permission).to_owned()),
        )
        .in_tenant(DEFAULT_TENANT);
        self.0.lock().unwrap().insert(token.to_owned(), principal);
    }
}

#[async_trait::async_trait]
impl Authenticator for Tokens {
    async fn authenticate(
        &self,
        authorization: Option<&str>,
        _: &TenantHint,
    ) -> Result<Principal, Error> {
        self.3.fetch_add(1, Ordering::SeqCst);
        // Lỗi đặt sẵn (giả bộ đếm theo key cạn hay database trục trặc).
        match *self.1.lock().unwrap() {
            Some(429) => {
                return Err(Error::too_many_requests("rate_limited", "Too many requests."));
            }
            Some(_) => {
                self.2.fetch_add(1, Ordering::SeqCst);
                return Err(Error::internal("the database is down"));
            }
            None => {}
        }
        let token = authorization.and_then(|value| value.strip_prefix("Bearer ")).unwrap_or("");
        self.0.lock().unwrap().get(token).cloned().ok_or_else(|| {
            Error::unauthenticated("token_revoked", "The access token was revoked. Sign in again.")
        })
    }
}

struct Server {
    app: TestApp,
    outbox: Outbox,
    tokens: Arc<Tokens>,
}

async fn server(test: &TestDatabase) -> Server {
    let slot = Arc::new(Mutex::new(None));
    let tokens = Arc::new(Tokens::default());
    tokens.set("ada", &["notes.read", "notes.secrets_read"]);
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_EVENTS_STREAM", "true")
        .setting("AUTOXIDE_EVENTS_STREAM_POLL_MS", "100")
        .setting("AUTOXIDE_EVENTS_RECHECK_SECONDS", "1")
        .provide::<dyn Authenticator>(tokens.clone())
        .module(Notes(slot.clone()))
        .build()
        .await
        .unwrap();
    let outbox = slot.lock().unwrap().clone().unwrap();
    Server { app, outbox, tokens }
}

impl Server {
    async fn record<E: Event>(&self, event: &E) {
        let tenant = self.app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        let actor = Actor::user(Uuid::from_u128(0xb0b));
        self.outbox.record(&transaction, &tenant, actor, None, event).await.unwrap();
        transaction.commit().await.unwrap();
    }

    async fn open(&self, token: &str) -> Body {
        let request = Request::get("/api/v1/kernel/events/stream?names=notes.*")
            .header("authorization", format!("Bearer {token}"));
        let response = self.app.router().into_axum().oneshot(request.body(Body::empty()).unwrap());
        let response = response.await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        response.into_body()
    }
}

/// Tên các event (theo `event:`) đọc được trong `wait`, và stream đã đóng chưa.
async fn read(body: &mut Body, wait: Duration) -> (Vec<String>, bool) {
    let deadline = tokio::time::Instant::now() + wait;
    let mut text = String::new();
    let closed = loop {
        match tokio::time::timeout_at(deadline, body.frame()).await {
            Err(_) => break false,
            Ok(None) => break true,
            Ok(Some(frame)) => {
                if let Ok(data) = frame.unwrap().into_data() {
                    text.push_str(&String::from_utf8_lossy(&data));
                }
            }
        }
    };
    let names =
        text.lines().filter_map(|line| line.strip_prefix("event: ")).map(str::to_owned).collect();
    (names, closed)
}

/// Số lần bộ xác thực đã được gọi (lần mở stream + mỗi lần xét lại), đếm ngay đầu `authenticate`.
fn calls(server: &Server) -> usize {
    server.tokens.3.load(Ordering::SeqCst)
}

/// Chờ tới khi stream gọi bộ xác thực thêm một lần sau thời điểm gọi hàm này (nên thấy mọi thay đổi quyền đã đặt
/// trước đó). Test chạy trên runtime một luồng và `authenticate` không `await` bên trong: lúc test thấy bộ đếm tăng
/// thì kết nối đã xử lý xong kết quả lần xét lại đó (task kia chỉ nhả quyền ở chỗ `await` kế tiếp).
async fn wait_recheck(server: &Server) {
    let base = calls(server);
    wait_until(|| calls(server) > base).await;
}

/// Đọc cho tới khi đủ `count` event (hay stream đóng); trần 30 giây chỉ để test không treo.
async fn read_events(body: &mut Body, count: usize) -> (Vec<String>, bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let mut names = Vec::new();
    loop {
        let (more, closed) = read(body, Duration::from_millis(100)).await;
        names.extend(more);
        if names.len() >= count || closed {
            return (names, closed);
        }
        assert!(tokio::time::Instant::now() < deadline, "the events never arrived");
    }
}

/// Chờ `condition` đúng, tối đa 30 giây (trần chỉ để test không treo; không phải mốc cần đạt).
async fn wait_until(condition: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !condition() {
        assert!(tokio::time::Instant::now() < deadline, "the condition was never met");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn sse_go_quyen_thi_thoi_gui_thu_hoi_token_thi_dong() {
    TestDatabase::run(async |test| {
        let server = server(test).await;
        let mut stream = server.open("ada").await;
        server.record(&SecretCreated { title: "before".into() }).await;
        let (names, closed) = read_events(&mut stream, 1).await;
        assert_eq!((names, closed), (vec!["notes.secret_created".to_owned()], false));

        // Gỡ `notes.secrets_read`: sau một chu kỳ xét lại, event bí mật không tới nữa, event thường vẫn tới.
        server.tokens.set("ada", &["notes.read"]);
        wait_recheck(&server).await;
        server.record(&SecretCreated { title: "after".into() }).await;
        server.record(&NoteCreated { title: "plain".into() }).await;
        // Event tới theo thứ tự ghi: thấy `plain` mà không có `secret_created` đi trước nghĩa là bí mật đã bị lọc.
        let (names, closed) = read_events(&mut stream, 1).await;
        assert_eq!((names, closed), (vec!["notes.note_created".to_owned()], false));

        // Thu hồi token: stream đóng trong vài giây (nối lại thì 401).
        server.tokens.0.lock().unwrap().remove("ada");
        let (_, closed) = read(&mut stream, Duration::from_secs(5)).await;
        assert!(closed, "the stream closes once the token is revoked");
    })
    .await
    .unwrap();
}

/// Mất mọi permission của các event đã xin: stream đóng (mở lại thì 403).
#[tokio::test]
async fn sse_mat_het_quyen_thi_dong() {
    TestDatabase::run(async |test| {
        let server = server(test).await;
        let mut stream = server.open("ada").await;
        server.tokens.set("ada", &[]);
        let (_, closed) = read(&mut stream, Duration::from_secs(5)).await;
        assert!(closed);
    })
    .await
    .unwrap();
}

/// Người giữ key tự làm cạn hạn mức theo key (429 ở mỗi lần xét lại) để giữ quyền đã bị gỡ: 429 không phải lỗi tạm,
/// stream đóng.
#[tokio::test]
async fn sse_xet_lai_gap_429_thi_dong() {
    TestDatabase::run(async |test| {
        let server = server(test).await;
        let mut stream = server.open("ada").await;
        *server.tokens.1.lock().unwrap() = Some(429);
        // Đóng ngay ở lần xét lại đầu, không phải sau trần lỗi tạm (3 chu kỳ): kiểm bằng số lần gọi, không bằng giờ.
        let before = calls(&server);
        let (_, closed) = read(&mut stream, Duration::from_secs(30)).await;
        assert!(closed, "a rate-limited recheck closes the stream");
        assert_eq!(calls(&server) - before, 1, "the stream must close at the first failed recheck");
    })
    .await
    .unwrap();
}

/// Database trục trặc lúc xét lại: stream giữ với quyền cũ (event vẫn tới), nhưng chỉ vài lần liền rồi đóng.
#[tokio::test]
async fn sse_xet_lai_loi_may_chu_giu_stream_co_tran() {
    TestDatabase::run(async |test| {
        let server = server(test).await;
        let mut stream = server.open("ada").await;
        *server.tokens.1.lock().unwrap() = Some(500);
        // Chờ theo điều kiện (đã có một lần xét lại hỏng), không theo giờ cố định: máy chậm thì lần hỏng thứ ba
        // (lúc stream đóng) cũng lùi theo, vì mọi mốc đều tính từ lúc xét lại trước. Chỉ còn trần rộng.
        wait_until(|| server.tokens.2.load(Ordering::SeqCst) >= 1).await;
        server.record(&NoteCreated { title: "still".into() }).await;
        // Event tới trong lúc stream đã gặp lỗi xét lại nhưng chưa tới trần (lần hỏng thứ ba ≥ 2 chu kỳ nữa).
        let mut names = Vec::new();
        while names.is_empty() {
            let (more, closed) = read(&mut stream, Duration::from_millis(100)).await;
            assert!(!closed, "the stream must stay open until the failure cap");
            names = more;
        }
        assert_eq!(names, vec!["notes.note_created".to_owned()]);
        let (_, closed) = read(&mut stream, Duration::from_secs(5)).await;
        assert!(closed, "the stream closes after a few failed rechecks in a row");
    })
    .await
    .unwrap();
}

/// Client chậm (chưa đọc): khung đã nằm trong bộ đệm trước lần xét lại vẫn đi qua bộ lọc mới — gỡ quyền thì khung bí
/// mật đang chờ bị bỏ, khung còn được xem vẫn tới.
#[tokio::test]
async fn sse_khung_dang_cho_theo_bo_loc_moi() {
    TestDatabase::run(async |test| {
        let recorder = recorder();
        let probe = Probe::start(&recorder);
        let server = server(test).await;
        let mut stream = server.open("ada").await;
        // Không đọc: poller (100 ms) phát, kết nối xếp khung vào bộ đệm.
        server.record(&SecretCreated { title: "queued secret".into() }).await;
        server.record(&NoteCreated { title: "queued plain".into() }).await;
        // Chờ cả hai khung đã nằm trong bộ đệm của kết nối (số đo khung đã xếp), rồi mới đổi quyền.
        probe.wait_counter(QUEUED, 2).await;
        server.tokens.set("ada", &["notes.read"]);
        wait_recheck(&server).await;
        let (names, closed) = read_events(&mut stream, 1).await;
        assert_eq!((names, closed), (vec!["notes.note_created".to_owned()], false));
    })
    .await
    .unwrap();
}

/// Client chậm, token bị thu hồi: khung đang chờ trong bộ đệm không được gửi, stream đóng.
#[tokio::test]
async fn sse_thu_hoi_thi_khong_gui_khung_dang_cho() {
    TestDatabase::run(async |test| {
        let recorder = recorder();
        let probe = Probe::start(&recorder);
        let server = server(test).await;
        let mut stream = server.open("ada").await;
        server.record(&NoteCreated { title: "queued".into() }).await;
        server.record(&SecretCreated { title: "queued secret".into() }).await;
        // Chờ cả hai khung đã nằm trong bộ đệm của kết nối (số đo khung đã xếp), rồi mới thu hồi token.
        probe.wait_counter(QUEUED, 2).await;
        server.tokens.0.lock().unwrap().remove("ada");
        wait_recheck(&server).await;
        let (names, closed) = read(&mut stream, Duration::from_secs(30)).await;
        assert_eq!((names, closed), (Vec::<String>::new(), true));
    })
    .await
    .unwrap();
}
