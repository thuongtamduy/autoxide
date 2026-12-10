//! Phạm vi của stream event thời gian thực: API key gắn một đơn vị (rào) chỉ nhận event về một nút trong nhánh của
//! nó — kể cả khi đọc bù bằng `Last-Event-ID`; `Last-Event-ID` tự chế không làm máy chủ đọc bù; hạn mức kết nối tách
//! người dùng cuối khỏi nhân sự, API key có suất riêng. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event, EventInfo, Outbox};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, TenantHint};
use autoxide_testkit::{TestApp, TestDatabase};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt as _;
use serde::Serialize;
use tower::ServiceExt as _;
use uuid::Uuid;

const NOTES_READ: Permission = Permission::new("notes.read", "Read notes.");

const OWNER: Uuid = Uuid::from_u128(0x0a);
const OTHER: Uuid = Uuid::from_u128(0x0b);
const UNIT_A: OrgId = OrgId::from_uuid(Uuid::from_u128(0xa0));
const UNIT_A_CHILD: OrgId = OrgId::from_uuid(Uuid::from_u128(0xa1));
const UNIT_B: OrgId = OrgId::from_uuid(Uuid::from_u128(0xb0));

/// Event về một đơn vị (`about_unit`), cũng tới người được nêu tên (`to_audience`).
#[derive(Serialize)]
struct NoteCreated {
    title: String,
    org_id: Option<Uuid>,
    audience: Vec<Uuid>,
}

impl Event for NoteCreated {
    const NAME: &'static str = "notes.note_created";
}

/// Event về cả khách (không khai `about_unit`): trường `org_id` trong payload không mang nghĩa "nút của event".
#[derive(Serialize)]
struct PlanChanged {
    title: String,
    org_id: Uuid,
}

impl Event for PlanChanged {
    const NAME: &'static str = "notes.plan_changed";
}

/// Tin riêng của một người (`to_recipient`).
#[derive(Serialize)]
struct NoteForYou {
    title: String,
    recipient: Uuid,
}

impl Event for NoteForYou {
    const NAME: &'static str = "notes.note_for_you";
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
            .permissions([NOTES_READ])
            .events([
                EventInfo::new("notes.note_created", "A note was created.")
                    .streamable(NOTES_READ)
                    .about_unit()
                    .to_audience(),
                EventInfo::new("notes.plan_changed", "The plan changed.").streamable(NOTES_READ),
                EventInfo::new("notes.note_for_you", "A note was handed to one person.")
                    .to_recipient(),
            ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel::<Outbox>()?);
        Ok(())
    }
}

/// Bộ xác thực cố định: token → người gọi.
#[derive(Default)]
struct Tokens(Mutex<HashMap<String, Principal>>);

impl Tokens {
    fn set(&self, token: &str, principal: Principal) {
        self.0.lock().unwrap().insert(token.to_owned(), principal.in_tenant(DEFAULT_TENANT));
    }
}

#[async_trait::async_trait]
impl Authenticator for Tokens {
    async fn authenticate(
        &self,
        authorization: Option<&str>,
        _: &TenantHint,
    ) -> Result<Principal, Error> {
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

async fn server(test: &TestDatabase, settings: &[(&str, &str)]) -> Server {
    let slot = Arc::new(Mutex::new(None));
    let tokens = Arc::new(Tokens::default());
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_EVENTS_STREAM", "true")
        .setting("AUTOXIDE_EVENTS_STREAM_POLL_MS", "100")
        .provide::<dyn Authenticator>(tokens.clone())
        .module(Notes(slot.clone()));
    for (name, value) in settings {
        builder = builder.setting(name, value);
    }
    let app = builder.build().await.unwrap();
    let outbox = slot.lock().unwrap().clone().unwrap();
    Server { app, outbox, tokens }
}

impl Server {
    async fn record<E: Event>(&self, actor: Uuid, event: &E) {
        let tenant = self.app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        self.outbox.record(&transaction, &tenant, Actor::user(actor), None, event).await.unwrap();
        transaction.commit().await.unwrap();
    }

    async fn note(&self, actor: Uuid, title: &str, org: Option<OrgId>, audience: &[Uuid]) {
        let event = NoteCreated {
            title: title.to_owned(),
            org_id: org.map(|org| org.as_uuid()),
            audience: audience.to_vec(),
        };
        self.record(actor, &event).await
    }

    /// Mở stream; trả mã trạng thái và thân.
    async fn open(&self, token: &str, last: Option<Uuid>) -> (StatusCode, Body) {
        let mut request = Request::get("/api/v1/kernel/events/stream?names=notes.*")
            .header("authorization", format!("Bearer {token}"));
        if let Some(last) = last {
            request = request.header("last-event-id", last.to_string());
        }
        let response = self.app.router().into_axum().oneshot(request.body(Body::empty()).unwrap());
        let response = response.await.unwrap();
        autoxide_testkit::record_response(
            self.app.openapi(),
            "GET",
            "/api/v1/kernel/events/stream",
            response.status().as_u16(),
        );
        (response.status(), response.into_body())
    }

    /// Cây đơn vị: gốc → A → con của A; gốc → B.
    async fn units(&self) {
        let database = self.app.database().clone();
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, UNIT_A, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, UNIT_A_CHILD, UNIT_A, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, UNIT_B, root, 8).await.unwrap();
        write.commit().await.unwrap();
    }
}

/// Tiêu đề (`payload.title`, hay `reset`) các khung đọc được trong `wait`.
async fn titles(body: &mut Body, wait: Duration) -> Vec<String> {
    frames(body, wait).await.into_iter().map(|(title, _)| title).collect()
}

/// Tiêu đề và ID các khung đọc được trong `wait`.
async fn frames(body: &mut Body, wait: Duration) -> Vec<(String, Option<Uuid>)> {
    let deadline = tokio::time::Instant::now() + wait;
    let mut text = String::new();
    while let Ok(Some(frame)) = tokio::time::timeout_at(deadline, body.frame()).await {
        if let Ok(data) = frame.unwrap().into_data() {
            text.push_str(&String::from_utf8_lossy(&data));
        }
    }
    let mut frames = Vec::new();
    for block in text.split("\n\n") {
        if block.lines().any(|line| line == "event: reset") {
            frames.push(("reset".to_owned(), None));
            continue;
        }
        if let Some(data) = block.lines().find_map(|line| line.strip_prefix("data: ")) {
            let data: serde_json::Value = serde_json::from_str(data).unwrap();
            let title = data["payload"]["title"].as_str().unwrap_or("?").to_owned();
            frames.push((title, data["id"].as_str().map(|id| id.parse().unwrap())));
        }
    }
    frames
}

const WAIT: Duration = Duration::from_millis(2500);

/// API key gắn đơn vị A, có `notes.read` cho cả khách: chỉ nhận event về một nút trong nhánh A (do bất kỳ ai gây ra);
/// event ở nhánh B — kể cả do chủ key gây ra hay nêu tên chủ key —, event không nêu nút, event về cả khách thì không;
/// tin riêng của chủ key vẫn tới. Phiên của chủ key (không rào) nhận hết. Đọc bù cũng theo đúng rào.
#[tokio::test]
async fn key_co_rao_chi_nhan_event_trong_nhanh() {
    TestDatabase::run(async |test| {
        let server = server(test, &[]).await;
        server.units().await;
        let owner = Principal::new(OWNER, ["notes.read".to_owned()]);
        server.tokens.set("owner", owner.clone());
        server.tokens.set("key", owner.via_api_key(Uuid::from_u128(0x4e7)).with_fence(UNIT_A));
        let (status, mut key) = server.open("key", None).await;
        assert_eq!(status, StatusCode::OK);
        let (_, mut session) = server.open("owner", None).await;

        server.note(OTHER, "a by other", Some(UNIT_A), &[]).await;
        server.note(OWNER, "a child", Some(UNIT_A_CHILD), &[]).await;
        server.note(OWNER, "b own", Some(UNIT_B), &[]).await;
        server.note(OTHER, "b naming owner", Some(UNIT_B), &[OWNER]).await;
        server.note(OWNER, "no unit", None, &[OWNER]).await;
        let plan = PlanChanged { title: "tenant-wide".into(), org_id: UNIT_A.as_uuid() };
        server.record(OWNER, &plan).await;
        let inbox = NoteForYou { title: "inbox".into(), recipient: OWNER };
        server.record(OTHER, &inbox).await;

        assert_eq!(titles(&mut key, WAIT).await, ["a by other", "a child", "inbox"]);
        let seen = frames(&mut session, Duration::from_millis(500)).await;
        let names: Vec<&str> = seen.iter().map(|(title, _)| title.as_str()).collect();
        assert_eq!(
            names,
            ["a by other", "a child", "b own", "b naming owner", "no unit", "tenant-wide", "inbox"]
        );
        let (first, in_b) = (seen[0].1.unwrap(), seen[2].1.unwrap());

        // Đọc bù sau event đầu: vẫn theo rào.
        drop(key);
        let (status, mut again) = server.open("key", Some(first)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(titles(&mut again, WAIT).await, ["a child", "inbox"]);

        // Nối lại sau một event key không được thấy (ở nhánh B): `reset`, không đọc bù.
        let (_, mut outside) = server.open("key", Some(in_b)).await;
        assert_eq!(titles(&mut outside, WAIT).await, ["reset"]);
    })
    .await
    .unwrap();
}

/// `Last-Event-ID` không phải một event của khách mà người gọi được thấy (ID tự chế): `reset`, không đọc bù.
#[tokio::test]
async fn last_event_id_tu_che_thi_reset() {
    TestDatabase::run(async |test| {
        let server = server(test, &[]).await;
        server.tokens.set("owner", Principal::new(OWNER, ["notes.read".to_owned()]));
        let made_up = Uuid::now_v7();
        server.note(OTHER, "after the made-up id", None, &[]).await;
        let (status, mut stream) = server.open("owner", Some(made_up)).await;
        assert_eq!(status, StatusCode::OK);
        // `reset` trước, không đọc bù (event ghi ngay trước lúc mở vẫn có thể tới sau đó qua luồng trực tiếp).
        assert_eq!(titles(&mut stream, WAIT).await.first().map(String::as_str), Some("reset"));
    })
    .await
    .unwrap();
}

/// Người dùng cuối có hạn mức riêng: dùng hết không chặn được nhân sự, ở khách lẫn cả máy chủ; các API key của một
/// người có chung một suất riêng, không ăn vào suất phiên đăng nhập.
#[tokio::test]
async fn han_muc_tach_nguoi_dung_cuoi_va_key() {
    TestDatabase::run(async |test| {
        let server = server(
            test,
            &[
                ("AUTOXIDE_EVENTS_STREAM_MAX_CONNECTIONS", "6"),
                // 6 × 50% = 3 kết nối của người dùng cuối trên máy chủ.
                ("AUTOXIDE_EVENTS_STREAM_END_USER_PERCENT", "50"),
                ("AUTOXIDE_EVENTS_STREAM_MAX_END_USERS_PER_TENANT", "2"),
                ("AUTOXIDE_EVENTS_STREAM_MAX_PER_TENANT", "3"),
                ("AUTOXIDE_EVENTS_STREAM_MAX_PER_USER", "1"),
            ],
        )
        .await;
        for end_user in 1..=3u128 {
            server
                .tokens
                .set(&format!("end{end_user}"), Principal::end_user(Uuid::from_u128(end_user)));
        }
        let staff = Principal::new(OWNER, ["notes.read".to_owned()]);
        server.tokens.set("staff", staff.clone());
        server.tokens.set("staff key", staff.clone().via_api_key(Uuid::from_u128(0x4e7)));
        server.tokens.set("staff key 2", staff.via_api_key(Uuid::from_u128(0x4e8)));
        server.tokens.set("other staff", Principal::new(OTHER, ["notes.read".to_owned()]));

        let (status, _end1) = server.open("end1", None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = server.open("end1", None).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "one stream per person");
        let (status, _end2) = server.open("end2", None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = server.open("end3", None).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "end users' share of the tenant is full");

        // Nhân sự vẫn mở được; key của một người có suất riêng ngoài phiên đăng nhập.
        let (status, _staff) = server.open("staff", None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _staff_key) = server.open("staff key", None).await;
        assert_eq!(status, StatusCode::OK);
        // Mọi key của một người chung một suất: nhiều key không nhân được suất.
        let (status, _) = server.open("staff key 2", None).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "a person's keys share one share");
        let (status, _other) = server.open("other staff", None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = server.open("staff", None).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    })
    .await
    .unwrap();
}

/// Phần của người dùng cuối trên cả máy chủ (`END_USER_PERCENT`) đầy thì người dùng cuối bị từ chối, nhân sự vẫn mở được.
#[tokio::test]
async fn nguoi_dung_cuoi_khong_chiem_het_may_chu() {
    TestDatabase::run(async |test| {
        let server = server(
            test,
            &[
                ("AUTOXIDE_EVENTS_STREAM_MAX_CONNECTIONS", "4"),
                ("AUTOXIDE_EVENTS_STREAM_END_USER_PERCENT", "50"),
            ],
        )
        .await;
        for end_user in 1..=3u128 {
            server
                .tokens
                .set(&format!("end{end_user}"), Principal::end_user(Uuid::from_u128(end_user)));
        }
        server.tokens.set("staff", Principal::new(OWNER, ["notes.read".to_owned()]));
        let (status, _end1) = server.open("end1", None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _end2) = server.open("end2", None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = server.open("end3", None).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        let (status, _staff) = server.open("staff", None).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}
