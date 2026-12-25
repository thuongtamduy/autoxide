//! Test của module `webhooks` trên database gate đang chọn (gate chạy cả SQLite và
//! Postgres), với một máy nhận HTTP thật chạy trong test.

use autoxide_kernel::module::Manifest;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::{Actor, Delivered, EventHandler, EventInfo, Outbox};
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::module::Module;
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::event::EventCatalog;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::delivery::{Fanout, Sender};
use crate::entity::{DeliveryRow, EndpointRow};

/// Header của một request máy nhận nhận được, tên viết thường.
type Headers = HashMap<String, String>;
use crate::service::{EndpointChanges, NewEndpoint, WebhookService};

mod advanced;
mod answers;
mod api;
mod contract;
mod extras;
mod insecure_url;
mod latest_plan;
mod load;
mod mcp_tools;
mod personal;
mod private_dns;
mod scope;
mod skipped;
mod versions;

const DEMO_EVENT: &str = "demo.thing_happened";
/// Event có `stream_permission`: chỉ người có `demo.read` được xem qua luồng event.
const PRIVATE_EVENT: &str = "demo.secret_noted";
const DEMO_READ: autoxide_kernel::access::Permission =
    autoxide_kernel::access::Permission::new("demo.read", "Read demo things.");
/// Event mang dữ liệu cá nhân (`EventInfo::personal`): đăng ký webhook cần thêm `demo.read_personal`.
pub(crate) const PERSONAL_EVENT: &str = "demo.person_added";
pub(crate) const DEMO_PERSONAL: autoxide_kernel::access::Permission =
    autoxide_kernel::access::ScopedPermission::new(
        "demo.read_personal",
        "See emails of demo people.",
    )
    .permission();

/// Máy nhận: ghi lại mọi request, trả lần lượt các mã trong `answers` (hết thì 200).
#[derive(Clone, Default)]
struct Receiver {
    requests: Arc<Mutex<Vec<(Headers, String)>>>,
    answers: Arc<Mutex<Vec<u16>>>,
    /// Thân của mọi câu trả lời (mặc định rỗng).
    reply: Arc<Mutex<String>>,
    /// Header thêm vào mọi câu trả lời, mỗi dòng kết thúc bằng `\r\n` (mặc định không có).
    head: Arc<Mutex<String>>,
}

impl Receiver {
    /// Máy nhận HTTP tối giản trên TCP (mỗi kết nối một request, rồi đóng): không dùng
    /// router của axum vì nó không thuộc API của Autoxide.
    async fn start(&self) -> String {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        let receiver = self.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut raw = Vec::new();
                let mut buffer = [0u8; 4096];
                // Đọc tới hết header rồi đủ `content-length` byte thân.
                let (headers, body) = loop {
                    let read = socket.read(&mut buffer).await.unwrap();
                    raw.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&raw).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let mut headers = Headers::new();
                    for line in head.lines().skip(1) {
                        let (name, value) = line.split_once(':').unwrap();
                        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
                    }
                    let length: usize = headers["content-length"].parse().unwrap();
                    if body.len() >= length || read == 0 {
                        break (headers, body.to_owned());
                    }
                };
                receiver.requests.lock().unwrap().push((headers, body));
                let status = {
                    let mut answers = receiver.answers.lock().unwrap();
                    if answers.is_empty() { 200 } else { answers.remove(0) }
                };
                let reply = receiver.reply.lock().unwrap().clone();
                let head = receiver.head.lock().unwrap().clone();
                let answer = format!(
                    "HTTP/1.1 {} X\r\ncontent-length: {}\r\nconnection: close\r\n{head}\r\n{reply}",
                    status,
                    reply.len()
                );
                socket.write_all(answer.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        url
    }
}

struct Setup {
    database: Database,
    /// Khách mặc định trên database của test.
    tenant: autoxide_kernel::tenancy::TenantContext,
    service: Arc<WebhookService>,
    fanout: Fanout,
    sender: Sender,
    /// Cài đặt theo khách mà bộ gửi đọc (`kernel.sandbox.webhook_urls`).
    settings: Arc<autoxide_testkit::FakeTenantSettings>,
}

async fn setup(test: &TestDatabase, allow_http: bool) -> Setup {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let (config, _) = reader.finish(config).unwrap();
    let database = Database::connect(&config.database).await.unwrap();
    // Bảng của kernel (`kernel_secrets`: khoá gốc mã hoá secret ký).
    autoxide_kernel::unstable::module::Modules::new(Vec::new())
        .unwrap()
        .migrator()
        .unwrap()
        .up(&database)
        .await
        .unwrap();
    Migrator::new(vec![ModuleMigrations::new("webhooks", crate::migration::all())])
        .unwrap()
        .up(&database)
        .await
        .unwrap();
    let catalog = EventCatalog::new(vec![
        (
            "demo",
            vec![
                EventInfo::new(DEMO_EVENT, "Something happened."),
                EventInfo::new(PRIVATE_EVENT, "Something only readers see.").streamable(DEMO_READ),
            ],
        ),
        ("webhooks", crate::events::all()),
    ])
    .unwrap();
    let secrets = autoxide_kernel::secret::SecretKey::new(database.clone(), None);
    let service = Arc::new(WebhookService::new(
        secrets.clone(),
        Outbox::standalone("webhooks", crate::events::all()),
        catalog.clone(),
        allow_http,
        // Máy nhận trong test chạy trên 127.0.0.1.
        allow_http,
    ));
    let owners = crate::scope::Owners::new(
        no_account_module(
            autoxide_kernel::unstable::access::PermissionCatalog::new(vec![
                ("demo", vec![DEMO_READ]),
                ("webhooks", crate::permissions::all()),
            ])
            .unwrap(),
        ),
        &catalog,
    );
    let owners = Arc::new(owners);
    let fanout = Fanout {
        owners: owners.clone(),
        outbox: Outbox::standalone("webhooks", crate::events::all()),
        keep_bodies_days: crate::config::DEFAULT_KEEP_BODIES_DAYS,
    };
    let client = Sender::client(std::time::Duration::from_secs(5), allow_http).unwrap();
    let settings = Arc::new(autoxide_testkit::FakeTenantSettings::default());
    let sender = Sender {
        secrets,
        client,
        allow_private_networks: allow_http,
        allow_http,
        settings: settings.clone(),
        outbox: Outbox::standalone("webhooks", crate::events::all()),
        keep_answers: true,
        limits: crate::load::Limits::new(2, std::time::Duration::from_secs(5)),
        owners,
    };
    let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
    Setup { database, tenant, service, fanout, sender, settings }
}

fn event(database: &Database, name: &str) -> Delivered {
    Delivered::new(
        autoxide_kernel::tenancy::TenantContext::default_on(database.clone()),
        "demo",
        name.to_owned(),
        json!({"after": {"size": 3}}),
    )
    .actor(Actor::user(Uuid::from_u128(0xada)))
    .subject(Some("demo.thing:1".to_owned()))
}

/// Một UUIDv7 mang mốc `at` (như id máy chủ sinh lúc tạo dòng ở thời điểm đó).
fn id_at(at: Timestamp) -> Uuid {
    let millis = u64::try_from(at.as_unix_millis()).unwrap();
    let nanos = u32::try_from(millis % 1000).unwrap() * 1_000_000;
    Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, millis / 1000, nanos))
}

async fn deliveries(database: &Database) -> Vec<DeliveryRow> {
    all_tenants(database).read().find::<DeliveryRow>().all().await.unwrap()
}

/// Lần gửi `id`, đọc thẳng bảng (mọi khách của database).
async fn find_delivery(
    database: &Database,
    id: Uuid,
) -> Result<Option<DeliveryRow>, autoxide_kernel::error::Error> {
    all_tenants(database).read().find::<DeliveryRow>().filter(DeliveryRow::ID.eq(id)).one().await
}

/// Số dòng của một câu `SELECT COUNT(*) …` viết tay.
async fn count_rows(database: &Database, sql: &str) -> i64 {
    let rows: Vec<(i64,)> = all_tenants(database).read().sql(sql).all().await.unwrap();
    rows[0].0
}

/// Quản trị viên của cả khách (mọi permission): endpoint của cả khách như trước khi có endpoint theo nhánh.
fn admin() -> autoxide_kernel::access::Principal {
    autoxide_kernel::access::Principal::with_all_permissions(Uuid::from_u128(1))
}

fn job(database: &Database, delivery_id: Uuid, attempt: i32) -> JobContext {
    JobContext::for_tenant(
        autoxide_kernel::tenancy::TenantContext::default_on(database.clone()),
        crate::delivery::SEND_KIND,
        json!({"delivery_id": delivery_id}),
        attempt,
    )
}

/// Module `demo` giả: chỉ khai event `demo.thing_happened`, để endpoint đăng ký nhận được nó.
struct Demo;

impl Module for Demo {
    fn manifest(&self) -> Manifest {
        Manifest::new("demo", "").events([EventInfo::new(DEMO_EVENT, "Something happened.")])
    }
}

#[tokio::test]
async fn gui_co_chu_ky_thu_lai_khi_loi_va_khong_gui_trung() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        receiver.answers.lock().unwrap().push(500);
        let url = receiver.start().await;
        let input = NewEndpoint {
            org_id: None,
            headers: Default::default(),
            url,
            description: "test".to_owned(),
            events: vec![DEMO_EVENT.to_owned()],
        };
        let created = setup.service.create(&setup.tenant, &admin(), input).await.unwrap();

        // Event không ai đăng ký: không gửi. Event được giao hai lần: chỉ một lần gửi.
        setup.fanout.handle(&event(&setup.database, "webhooks.endpoint_created")).await.unwrap();
        let happened = event(&setup.database, DEMO_EVENT);
        setup.fanout.handle(&happened).await.unwrap();
        setup.fanout.handle(&happened).await.unwrap();
        let rows = deliveries(&setup.database).await;
        assert_eq!(rows.len(), 1);
        let jobs = count_rows(&setup.database, "SELECT COUNT(*) AS n FROM webhooks_jobs").await;
        assert_eq!(jobs, 1);

        // Lần một: bên nhận trả 500 → job lỗi (để thử lại), lần gửi còn chờ.
        let first = setup.sender.run(&job(&setup.database, rows[0].id, 1)).await;
        assert!(first.is_err());
        let row = &deliveries(&setup.database).await[0];
        assert_eq!(
            (row.status.as_str(), row.attempts, row.response_status),
            ("pending", 1, Some(500))
        );
        // Lần hai: 200 → xong.
        setup.sender.run(&job(&setup.database, rows[0].id, 2)).await.unwrap();
        let row = &deliveries(&setup.database).await[0];
        assert_eq!(
            (row.status.as_str(), row.attempts, row.response_status),
            ("succeeded", 2, Some(200))
        );
        assert!(row.delivered_at.is_some());
        // Chạy lại job đã xong: không gửi thêm.
        setup.sender.run(&job(&setup.database, rows[0].id, 3)).await.unwrap();

        let requests = receiver.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        let (headers, body) = &requests[1];
        let id = headers["webhook-id"].as_str();
        assert_eq!(id, rows[0].id.to_string());
        assert_eq!(id, requests[0].0["webhook-id"]);
        let timestamp: i64 = headers["webhook-timestamp"].parse().unwrap();
        let expected = crate::signature::sign(&created.secret, id, timestamp, body).unwrap();
        assert_eq!(headers["webhook-signature"], expected);
        assert_eq!(headers["content-type"], "application/json");
        // Khách thật: không có header sandbox.
        assert!(!headers.contains_key("autoxide-sandbox"), "{headers:?}");
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["type"], DEMO_EVENT);
        assert_eq!(body["sandbox"], false, "khách thật: {body}");
        assert_eq!(body["data"]["id"], happened.id.to_string());
        assert_eq!(body["data"]["payload"]["after"]["size"], 3);
    })
    .await
    .unwrap();
}

/// Cùng một event được giao song song nhiều lần (nhiều bộ phát): chỉ một lần gửi và
/// một job — trên cả hai database.
#[tokio::test]
async fn giao_dong_thoi_khong_gui_trung() {
    TestDatabase::run(async |test| {
        let setup = setup(test, false).await;
        let input = NewEndpoint {
            org_id: None,
            headers: Default::default(),
            url: "https://example.com/hook".to_owned(),
            description: String::new(),
            events: vec![DEMO_EVENT.to_owned()],
        };
        setup.service.create(&setup.tenant, &admin(), input).await.unwrap();
        let fanout = Arc::new(setup.fanout);
        let happened = event(&setup.database, DEMO_EVENT);
        let handles: Vec<_> = (0..6)
            .map(|_| {
                let (fanout, happened) = (fanout.clone(), happened.clone());
                tokio::spawn(async move { fanout.handle(&happened).await })
            })
            .collect();
        for handle in handles {
            handle.await.unwrap().unwrap();
        }
        assert_eq!(deliveries(&setup.database).await.len(), 1);
        let jobs = count_rows(&setup.database, "SELECT COUNT(*) AS n FROM webhooks_jobs").await;
        assert_eq!(jobs, 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn het_lan_thu_hoac_endpoint_tat_thi_that_bai() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        receiver.answers.lock().unwrap().push(502);
        let url = receiver.start().await;
        let input = NewEndpoint {
            org_id: None,
            headers: Default::default(),
            url,
            description: String::new(),
            events: vec!["*".to_owned()],
        };
        let endpoint = setup.service.create(&setup.tenant, &admin(), input).await.unwrap().endpoint;

        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let rows = deliveries(&setup.database).await;
        assert_eq!(rows.len(), 2);

        // Lần thử cuối cùng mà vẫn lỗi: thất bại hẳn.
        let last = crate::delivery::MAX_ATTEMPTS;
        assert!(setup.sender.run(&job(&setup.database, rows[0].id, last)).await.is_err());
        let failed = find_delivery(&setup.database, rows[0].id).await;
        let failed = failed.unwrap().unwrap();
        assert_eq!(failed.status, "failed");
        assert!(failed.last_error.unwrap().contains("502"));
        // Job chạy lại sau khi hỏng (`autoxide jobs retry` đặt lại số lần thử): lần gửi được mở
        // lại và gửi thật. Bên nhận giờ trả 2xx.
        setup.sender.run(&job(&setup.database, rows[0].id, 1)).await.unwrap();
        let resent = find_delivery(&setup.database, rows[0].id).await;
        assert_eq!(resent.unwrap().unwrap().status, "succeeded");
        assert_eq!(receiver.requests.lock().unwrap().len(), 2);

        // Endpoint bị tắt: lần gửi còn chờ thất bại, không gửi đi.
        let off = EndpointChanges { disabled: Some(true), ..Default::default() };
        setup.service.update(&setup.tenant, &admin(), endpoint.id, off, None).await.unwrap();
        setup.sender.run(&job(&setup.database, rows[1].id, 1)).await.unwrap();
        let skipped = find_delivery(&setup.database, rows[1].id).await;
        assert_eq!(skipped.unwrap().unwrap().status, "failed");
        assert_eq!(receiver.requests.lock().unwrap().len(), 2);
        // Endpoint tắt không gửi event mới: chỉ ghi lần gửi `skipped`, không gửi đi.
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let rows = deliveries(&setup.database).await;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.iter().filter(|row| row.status == "skipped").count(), 1);
        assert_eq!(receiver.requests.lock().unwrap().len(), 2);
    })
    .await
    .unwrap();
}

/// Job gửi lỗi trước khi kịp ghi kết quả (secret không mở được, database lỗi, worker chết) rồi bị bỏ vào
/// dead-letter queue: lần gửi thành `failed` — gửi lại được, được lịch dọn xoá theo hạn — không kẹt `pending` mãi.
#[tokio::test]
async fn job_bo_cuoc_thi_lan_gui_that_bai() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        let url = receiver.start().await;
        let input = NewEndpoint {
            org_id: None,
            headers: Default::default(),
            url,
            description: String::new(),
            events: vec!["*".to_owned()],
        };
        let endpoint = setup.service.create(&setup.tenant, &admin(), input).await.unwrap().endpoint;
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let rows = deliveries(&setup.database).await;
        let transaction = all_tenants(&setup.database).begin_write().await.unwrap();
        transaction
            .update::<EndpointRow>()
            .set(EndpointRow::SECRET, "not-a-sealed-secret".to_owned())
            .filter(EndpointRow::ID.eq(endpoint.id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let last = job(&setup.database, rows[0].id, crate::delivery::MAX_ATTEMPTS);
        assert!(setup.sender.run(&last).await.is_err());
        setup.sender.gave_up(&last, "cannot open the secret").await;
        let row = find_delivery(&setup.database, rows[0].id).await.unwrap().unwrap();
        assert_eq!(row.status, "failed");
        assert_eq!(receiver.requests.lock().unwrap().len(), 0);
    })
    .await
    .unwrap();
}

/// Địa chỉ trong mạng riêng (vd đã lưu trước khi tắt `ALLOW_PRIVATE_NETWORKS`): không gửi,
/// thất bại hẳn, lịch sử chỉ ghi lý do cố định.
#[tokio::test]
async fn khong_gui_vao_mang_rieng() {
    TestDatabase::run(async |test| {
        let setup = setup(test, false).await;
        let input = NewEndpoint {
            org_id: None,
            headers: Default::default(),
            url: "https://example.com/hook".to_owned(),
            description: String::new(),
            events: vec!["*".to_owned()],
        };
        let endpoint = setup.service.create(&setup.tenant, &admin(), input).await.unwrap().endpoint;
        // Ghi thẳng bảng (như dữ liệu lưu từ trước), bỏ qua kiểm địa chỉ của service.
        let transaction = all_tenants(&setup.database).begin_write().await.unwrap();
        transaction
            .update::<EndpointRow>()
            .set(EndpointRow::URL, "https://127.0.0.1:9/hook".to_owned())
            .filter(EndpointRow::ID.eq(endpoint.id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let rows = deliveries(&setup.database).await;
        setup.sender.run(&job(&setup.database, rows[0].id, 1)).await.unwrap();
        let row = find_delivery(&setup.database, rows[0].id).await;
        let row = row.unwrap().unwrap();
        assert_eq!(row.status, "failed");
        assert!(row.last_error.unwrap().contains("private"));
        // Hỏng hẳn được báo `health` (đếm cho luật tạm dừng endpoint).
        let stored = all_tenants(&setup.database)
            .read()
            .find::<EndpointRow>()
            .filter(EndpointRow::ID.eq(endpoint.id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert!(stored.failing_since.is_some());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn kiem_dia_chi_va_ten_event() {
    TestDatabase::run(async |test| {
        let setup = setup(test, false).await;
        let new = |url: &str, event: &str| NewEndpoint {
            org_id: None,
            headers: Default::default(),
            url: url.to_owned(),
            description: String::new(),
            events: vec![event.to_owned()],
        };
        let boss = admin();
        let insecure =
            setup.service.create(&setup.tenant, &boss, new("http://example.com/h", DEMO_EVENT));
        assert_eq!(insecure.await.unwrap_err().fields()[0].field, "url");
        let unknown =
            setup.service.create(&setup.tenant, &boss, new("https://example.com/h", "x.y"));
        assert_eq!(unknown.await.unwrap_err().fields()[0].field, "events[0]");
        // Mọi lỗi cùng một lần.
        let all_wrong = NewEndpoint {
            org_id: None,
            headers: Default::default(),
            url: "http://example.com/h".to_owned(),
            description: "x".repeat(201),
            events: vec!["x.y".to_owned()],
        };
        let error = setup.service.create(&setup.tenant, &admin(), all_wrong).await.unwrap_err();
        let fields: Vec<&str> = error.fields().iter().map(|field| field.field.as_str()).collect();
        assert_eq!(fields, ["url", "description", "events[0]"]);
        // Độ dài tính trên địa chỉ đã chuẩn hoá (ký tự ngoài ASCII thành `%XX`): 2 020 ký tự gõ vào thành hơn
        // 6 000 ký tự lưu — Postgres từng báo lỗi 500 (cột 2 048), SQLite thì lưu.
        let long = format!("https://example.com/{}", "é".repeat(2000));
        let error =
            setup.service.create(&setup.tenant, &boss, new(&long, DEMO_EVENT)).await.unwrap_err();
        assert_eq!(error.code(), "validation_failed", "{error:?}");
        assert_eq!(error.fields()[0].field, "url");
        // Mạng riêng hay máy này: từ chối ngay (SSRF) — kể cả IP viết kiểu khác.
        for private in [
            "https://127.0.0.1/h",
            "https://localhost:8443/h",
            "https://[::1]/h",
            "https://169.254.169.254/latest/meta-data",
            "https://10.0.0.5/h",
            "https://2130706433/h",
            "https://[::ffff:192.168.1.1]/h",
        ] {
            let refused =
                setup.service.create(&setup.tenant, &admin(), new(private, DEMO_EVENT)).await;
            let error = refused.unwrap_err();
            assert_eq!(error.fields()[0].field, "url", "{private}");
            assert!(error.fields()[0].message.contains("private"), "{private}");
        }
        for bad in ["not a url", "https://user:pass@example.com/h", "ftp://example.com"] {
            assert!(
                setup.service.create(&setup.tenant, &admin(), new(bad, DEMO_EVENT)).await.is_err(),
                "{bad}"
            );
        }
        let none = NewEndpoint {
            org_id: None,
            headers: Default::default(),
            url: "https://example.com/h".to_owned(),
            description: String::new(),
            events: vec![],
        };
        assert_eq!(
            setup.service.create(&setup.tenant, &admin(), none).await.unwrap_err().code(),
            "validation_failed"
        );
        let ok = setup
            .service
            .create(&setup.tenant, &admin(), new("https://example.com/h", DEMO_EVENT))
            .await;
        let created = ok.unwrap();
        assert!(created.secret.starts_with("whsec_"));
        let rotated = setup
            .service
            .rotate_secret(&setup.tenant, &admin(), created.endpoint.id, 0)
            .await
            .unwrap();
        assert_ne!(rotated, created.secret);
    })
    .await
    .unwrap();
}

/// Kiểm lại chủ endpoint khi không có module tài khoản nào (chủ không tra được).
pub(crate) fn no_account_module(
    catalog: autoxide_kernel::unstable::access::PermissionCatalog,
) -> autoxide_kernel::access::Recheck {
    autoxide_kernel::access::Recheck::new(autoxide_kernel::module::Later::ready(None), catalog)
}
