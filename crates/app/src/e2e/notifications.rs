//! Thông báo trên chương trình thật: thông báo của nền tảng tới quản trị viên
//! mọi khách (quản trị viên thật của `auth`), module khác báo quản trị viên của một khách nêu bằng ID qua
//! `Notifier`, xoá tài khoản thì xoá hộp thư, hộp thư realtime qua luồng SSE (chỉ người nhận, đúng khách, nối lại bù
//! tin lỡ, không vào audit), việc chờ người xử lý tới đúng người giữ quyền thật của `auth`. Chạy trên cả SQLite và Postgres.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_notifications::api::{
    Category, Channel, Notification, NotificationKind, NotificationTemplate, Notifier, Recipient,
};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait;
use serde_json::{Value, json};
use uuid::Uuid;

const OPS: [&str; 2] = ["notifications.platform_notices.send", "kernel.tenants.read"];

/// Tạo được đơn vị (phải chờ duyệt: không có `organizations.units.manage`), ghi sự cố, nhận và giao yêu cầu dữ liệu.
const CLERK: [&str; 5] = [
    "organizations.types.manage",
    "organizations.units.read",
    "organizations.units.write",
    "privacy.breaches.manage",
    "privacy.requests.manage",
];

/// Dựng cây đơn vị và gán role.
const CHIEF: [&str; 7] = [
    "organizations.types.manage",
    "organizations.units.read",
    "organizations.units.write",
    "organizations.units.manage",
    "auth.roles.manage",
    "auth.users.read",
    "auth.users.manage",
];

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-notifications-{}", Uuid::now_v7()));
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .tenant("acme")
        .tenant("beta")
        .user("ops", 1, &OPS)
        .user_in("acme", "owner", 2, &["notifications.platform_notices.send"])
        .user_in("acme", "clerk", 3, &CLERK)
        .user_in("acme", "chief", 4, &CHIEF);
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.build().await.unwrap()
}

pub(super) async fn call(
    app: &TestApp,
    method: Method,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app.request(method, &format!("/api/v1{uri}")).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

/// Tài khoản thật trong khách `tenant`.
pub(super) async fn account(
    app: &TestApp,
    tenant: &TenantContext,
    email: &str,
    admin: bool,
) -> Uuid {
    let account = NewAccount::new(email.to_owned(), email.to_owned()).admin(admin);
    app.api::<dyn Accounts>().unwrap().create(tenant, account).await.unwrap().id
}

/// Chạy job và phát event tới khi hết việc.
pub(super) async fn settle(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..8 {
        let jobs = worker.run_once().await.unwrap();
        let mut events = 0;
        loop {
            let sent = dispatcher.run_once().await.unwrap();
            if sent == 0 {
                break;
            }
            events += sent;
        }
        if jobs == 0 && events == 0 {
            break;
        }
    }
}

/// (người nhận, loại) của hộp thư khách `tenant`.
pub(super) async fn inbox(tenant: &TenantContext) -> Vec<(Uuid, String)> {
    let connection = tenant.database().read();
    let rows = connection
        .query_all_raw(autoxide_kernel::database::statement(
            connection.get_database_backend(),
            if connection.get_database_backend() == sea_orm::DbBackend::Postgres {
                "SELECT user_id, kind FROM notifications_inbox WHERE tenant_id = $1 ORDER BY id"
            } else {
                "SELECT user_id, kind FROM notifications_inbox WHERE tenant_id = ? ORDER BY id"
            },
            [tenant.id().as_uuid().into()],
        ))
        .await
        .unwrap();
    rows.iter()
        .map(|row| {
            (
                row.try_get::<Uuid>("", "user_id").unwrap(),
                row.try_get::<String>("", "kind").unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn thong_bao_nen_tang_toi_quan_tri_vien_moi_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let beta = app.tenant("beta").await.unwrap();
        let acme_admin = account(&app, &acme, "admin@acme.example", true).await;
        let acme_staff = account(&app, &acme, "staff@acme.example", false).await;
        let beta_admin = account(&app, &beta, "admin@beta.example", true).await;
        let notice = json!({"category": "transactional", "title": "Maintenance", "body": "Sunday 02:00 to 03:00."});

        // Có permission nhưng không phải nhân sự nền tảng: bị chặn.
        let (status, problem) =
            call(&app, Method::POST, "/notifications/platform-notices", "owner", Some(notice.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        assert_eq!(problem["code"], "tenant_platform_only");
        let (status, queued) = call(&app, Method::POST, "/notifications/platform-notices", "ops", Some(notice)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
        settle(&app).await;
        settle(&app).await;

        assert_eq!(inbox(&acme).await, [(acme_admin, "notifications.platform_notice".to_owned())]);
        assert!(!inbox(&acme).await.iter().any(|(user, _)| *user == acme_staff));
        assert_eq!(inbox(&beta).await, [(beta_admin, "notifications.platform_notice".to_owned())]);
    })
    .await
    .unwrap();
}

/// Loại tin của module "khác" trong test: bọc `NotificationTemplate::new` để `cargo xtask check` không đòi bản dịch.
const fn template(
    key: &'static str,
    title: &'static str,
    body: &'static str,
    short: &'static str,
) -> NotificationTemplate {
    NotificationTemplate::new(key, title, body, short)
}

const LIMIT_REACHED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    template("e2e.limit_reached", "Limit reached", "Your tenant reached a limit.", "Limit reached"),
);

/// Module khác báo quản trị viên của một khách nêu bằng ID (như việc của nền tảng báo khách): tin ghi ở đúng khách
/// đó, chỉ tới quản trị viên, gọi lại cùng khoá không gửi trùng.
#[tokio::test]
async fn module_khac_bao_quan_tri_vien_cua_mot_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let beta = app.tenant("beta").await.unwrap();
        let admin = account(&app, &acme, "admin@acme.example", true).await;
        account(&app, &acme, "staff@acme.example", false).await;
        account(&app, &beta, "admin@beta.example", true).await;
        let notifier = app.api::<dyn Notifier>().unwrap();
        notifier.declare(LIMIT_REACHED).unwrap();
        let notice = || {
            Notification::new(LIMIT_REACHED.key(), Recipient::TenantAdmins, json!({}), "limit-1")
        };
        let outcome = notifier.notify(acme.id(), notice()).await.unwrap();
        assert_eq!(outcome.message_ids.len(), 1, "{outcome:?}");
        settle(&app).await;
        assert_eq!(inbox(&acme).await, [(admin, "e2e.limit_reached".to_owned())]);
        assert!(inbox(&beta).await.is_empty());
        // Gọi lại cùng khoá chống trùng: không gửi thêm.
        notifier.notify(acme.id(), notice()).await.unwrap();
        settle(&app).await;
        assert_eq!(inbox(&acme).await.len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xoa_tai_khoan_thi_xoa_hop_thu_va_tuy_chon() {
    TestDatabase::run(async |test| {
        let mut builder = TestApp::builder(test)
            .setting(
                "AUTOXIDE_MAIL_FILE_DIR",
                &std::env::temp_dir()
                    .join(format!("autoxide-mail-{}", Uuid::now_v7()))
                    .display()
                    .to_string(),
            )
            .user("manager", 1, &["auth.users.manage"]);
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let platform = app.default_tenant();
        let user = account(&app, &platform, "leaving@example.com", false).await;
        let notifier = app.api::<dyn Notifier>().unwrap();
        let notice = Notification::new(
            "notifications.platform_notice",
            Recipient::User(user),
            json!({"title": "Hello", "body": "Welcome."}),
            "welcome-1",
        );
        notifier.notify(DEFAULT_TENANT, notice).await.unwrap();
        settle(&app).await;
        assert_eq!(inbox(&platform).await.len(), 1);

        let (status, body) =
            call(&app, Method::DELETE, &format!("/auth/users/{user}"), "manager", None).await;
        assert!(status.is_success(), "{status} {body}");
        settle(&app).await;
        assert!(inbox(&platform).await.is_empty());
    })
    .await
    .unwrap();
}

/// Luồng SSE `GET /api/v1/kernel/events/stream` đang mở, đọc dần từng khung.
struct Stream {
    body: axum::body::BodyDataStream,
    buffer: String,
}

impl Stream {
    async fn open(app: &TestApp, token: &str, last: Option<&str>) -> Stream {
        use tower::ServiceExt as _;
        let mut request =
            axum::http::Request::get("/api/v1/kernel/events/stream?names=notifications.*")
                .header("authorization", format!("Bearer {token}"));
        if let Some(last) = last {
            request = request.header("last-event-id", last);
        }
        let request = request.body(axum::body::Body::empty()).unwrap();
        let response = app.router().into_axum().oneshot(request).await.unwrap();
        assert_eq!(response.status().as_u16(), 200, "stream of {token}");
        autoxide_testkit::record_response(
            app.openapi(),
            "GET",
            "/api/v1/kernel/events/stream",
            200,
        );
        Stream { body: response.into_body().into_data_stream(), buffer: String::new() }
    }

    /// (id, tên event, payload) của khung event kế tiếp; `None` khi quá `wait`.
    async fn next(&mut self, wait: std::time::Duration) -> Option<(String, String, Value)> {
        use futures_util::StreamExt as _;
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            if let Some(end) = self.buffer.find("\n\n") {
                let block: String = self.buffer.drain(..end + 2).collect();
                let field = |name: &str| {
                    block.lines().find_map(|line| line.strip_prefix(name)).map(str::to_owned)
                };
                if let (Some(id), Some(event), Some(data)) =
                    (field("id: "), field("event: "), field("data: "))
                {
                    let data: Value = serde_json::from_str(&data).unwrap();
                    return Some((id, event, data["payload"].clone()));
                }
                continue;
            }
            let chunk = tokio::time::timeout_at(deadline, self.body.next()).await.ok()??.ok()?;
            self.buffer.push_str(&String::from_utf8_lossy(&chunk));
        }
    }
}

const WAIT: std::time::Duration = std::time::Duration::from_millis(1500);

/// Hộp thư realtime: tin vào hộp thư và đổi trạng thái đọc tới ngay luồng SSE của chính người nhận — không tới người
/// khác cùng khách (kể cả người có mọi quyền), không tới khách khác; payload chỉ ID và trạng thái; gọi lại không đổi gì
/// thì không phát; nối lại bằng `Last-Event-ID` bù đúng tin của mình; event hộp thư không vào audit.
#[tokio::test]
async fn hop_thu_realtime_chi_toi_nguoi_nhan() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-realtime-{}", Uuid::now_v7()));
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.display().to_string())
            .setting("AUTOXIDE_EVENTS_STREAM", "true")
            .setting("AUTOXIDE_EVENTS_STREAM_POLL_MS", "100")
            .tenant("acme")
            .user("boss", 0xb055, &["audit.read", "notifications.messages.read"]);
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let platform = app.default_tenant();
        let acme = app.tenant("acme").await.unwrap();
        let alice = account(&app, &platform, "alice@example.com", false).await;
        let carol = account(&app, &acme, "carol@acme.example", false).await;
        app.users().set("alice", autoxide_kernel::access::Principal::new(alice, Vec::<String>::new()));
        app.users().set(
            "carol",
            autoxide_kernel::access::Principal::new(carol, Vec::<String>::new()).in_tenant(acme.id()),
        );
        let notifier = app.api::<dyn Notifier>().unwrap();
        notifier.declare(LIMIT_REACHED).unwrap();
        let notice = |user: Uuid, key: &str| {
            Notification::new(LIMIT_REACHED.key(), Recipient::User(user), json!({}), key)
        };

        let mut alice_stream = Stream::open(&app, "alice", None).await;
        let mut boss_stream = Stream::open(&app, "boss", None).await;
        let mut carol_stream = Stream::open(&app, "carol", None).await;
        notifier.notify(DEFAULT_TENANT, notice(alice, "a-1")).await.unwrap();
        notifier.notify(acme.id(), notice(carol, "c-1")).await.unwrap();
        settle(&app).await;

        let (first_id, name, payload) = alice_stream.next(WAIT * 2).await.expect("alice's notification");
        assert_eq!(name, "notifications.inbox_received");
        let (_, inbox) = call(&app, Method::GET, "/notifications/me/inbox", "alice", None).await;
        let item = inbox["data"][0]["id"].as_str().unwrap().to_owned();
        assert_eq!(
            payload,
            json!({"id": item, "kind": "e2e.limit_reached", "category": "transactional", "reason": "activity"}),
            "only ids and states: no recipient, title or text"
        );
        assert!(alice_stream.next(WAIT).await.is_none());
        let (_, name, _) = carol_stream.next(WAIT).await.expect("carol's notification");
        assert_eq!(name, "notifications.inbox_received");
        assert!(carol_stream.next(WAIT).await.is_none());
        assert!(boss_stream.next(WAIT).await.is_none(), "someone else's notification");

        // Đánh dấu đã đọc: tới ngay; gọi lại không đổi gì thì không phát.
        let uri = format!("/notifications/me/inbox/{item}");
        let (status, _) = call(&app, Method::PATCH, &uri, "alice", Some(json!({"read": true}))).await;
        assert_eq!(status, StatusCode::OK);
        let (_, name, payload) = alice_stream.next(WAIT * 2).await.expect("the read state");
        assert_eq!(name, "notifications.inbox_updated");
        assert_eq!(payload, json!({"id": item, "read": true, "done": false, "saved": false}));
        call(&app, Method::PATCH, &uri, "alice", Some(json!({"read": true}))).await;
        call(&app, Method::POST, "/notifications/me/inbox/read-all", "alice", None).await;
        assert!(alice_stream.next(WAIT).await.is_none());
        // Người khác đổi tin của alice: 404, không event.
        let (status, _) = call(&app, Method::PATCH, &uri, "boss", Some(json!({"read": false}))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(alice_stream.next(WAIT).await.is_none());

        // Mất kết nối: tin tới trong lúc vắng được bù khi nối lại từ event cuối đã nhận.
        drop(alice_stream);
        notifier.notify(DEFAULT_TENANT, notice(alice, "a-2")).await.unwrap();
        settle(&app).await;
        let mut again = Stream::open(&app, "alice", Some(&first_id)).await;
        let names: Vec<String> = {
            let mut names = Vec::new();
            while let Some((_, name, _)) = again.next(WAIT * 2).await {
                names.push(name);
            }
            names
        };
        assert_eq!(names, ["notifications.inbox_updated", "notifications.inbox_received"]);

        // Không vào audit: việc thường xuyên, không phải sự kiện kiểm toán.
        let connection = platform.database().read();
        let rows = connection
            .query_all_raw(autoxide_kernel::database::statement(
                connection.get_database_backend(),
                "SELECT module, action FROM audit_entry",
                [],
            ))
            .await
            .unwrap();
        let actions: Vec<String> = rows
            .iter()
            .map(|row| {
                let module: String = row.try_get("", "module").unwrap();
                let action: String = row.try_get("", "action").unwrap();
                format!("{module} {action}")
            })
            .collect();
        // Audit có ghi (tạo tài khoản…), nhưng không có dòng nào của hộp thư.
        assert!(!actions.is_empty());
        assert!(!actions.iter().any(|action| action.contains("inbox")), "{actions:?}");
    })
    .await
    .unwrap();
}

/// Việc chờ người xử lý, phát bởi module thật, tới đúng người giữ quyền (người tra là `auth` thật): đơn vị chờ duyệt, sự cố
/// dữ liệu vừa ghi, yêu cầu dữ liệu cá nhân vừa giao. Nhân viên không giữ quyền không nhận gì.
#[tokio::test]
async fn viec_cho_xu_ly_toi_dung_nguoi_giu_quyen() {
    TestDatabase::run(async |test| {
        super::usable::kit::on_a_friday(test);
        let app = app(test).await;
        let tenant = app.tenant("acme").await.unwrap();
        let admin = account(&app, &tenant, "admin@acme.example", true).await;
        let staff = account(&app, &tenant, "staff@acme.example", false).await;
        let send = async |method: Method, uri: &str, body: Value| {
            let (status, answer) = call(&app, method, uri, "clerk", Some(body)).await;
            assert!(status.is_success(), "{uri}: {status} {answer}");
            answer["data"]["id"].as_str().unwrap_or_default().to_owned()
        };
        send(Method::POST, "/organizations/unit-types", json!({"code": "store", "name": "Store"}))
            .await;
        let unit =
            json!({"parent_id": tenant.id().as_uuid(), "unit_type": "store", "name": "North"});
        send(Method::POST, "/organizations/units", unit).await;
        let breach = json!({"title": "Lost laptop", "description": "A laptop was lost.",
                            "severity": "medium", "contact": "dpo@example.com"});
        send(Method::POST, "/privacy/breaches", breach).await;
        let request = json!({"user_id": staff, "kind": "access", "channel": "call"});
        let request = send(Method::POST, "/privacy/requests", request).await;
        let assign = json!({"assignee_id": admin});
        send(Method::PATCH, &format!("/privacy/requests/{request}"), assign).await;
        settle(&app).await;

        let mut told = inbox(&tenant).await;
        told.sort();
        let mut expected = ["privacy_breach_recorded", "privacy_request_assigned", "unit_pending"]
            .map(|kind| (admin, format!("notifications.{kind}")));
        expected.sort();
        assert_eq!(told, expected);
    })
    .await
    .unwrap();
}

/// Event `auth.role_activation_requested` dựng tay: xin role thật cần cả phiên đăng nhập, MFA, lý do.
#[derive(serde::Serialize)]
#[serde(transparent)]
struct RoleRequested(Value);

impl autoxide_kernel::event::Event for RoleRequested {
    const NAME: &'static str = "auth.role_activation_requested";
}

/// `auth.roles.manage` không theo nút, nhưng `auth` coi người nhánh khác duyệt là từ chối: chỉ người giữ quyền ở đơn vị của
/// yêu cầu hay trên nó nhận tin. Người giữ quyền tra từ `auth` thật.
#[tokio::test]
async fn role_cho_duyet_khong_bao_nguoi_quan_ly_nhanh_khac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.tenant("acme").await.unwrap();
        let north_boss = account(&app, &tenant, "north@acme.example", false).await;
        let south_boss = account(&app, &tenant, "south@acme.example", false).await;
        let send = async |method: Method, uri: &str, body: Value| {
            let (status, answer) = call(&app, method, uri, "chief", Some(body)).await;
            assert!(status.is_success(), "{uri}: {status} {answer}");
            answer["data"]["id"].as_str().unwrap_or_default().to_owned()
        };
        let root = tenant.id().as_uuid();
        send(Method::POST, "/organizations/unit-types", json!({"code": "store", "name": "Store"}))
            .await;
        let mut units = Vec::new();
        for name in ["North", "South"] {
            let unit = json!({"parent_id": root, "unit_type": "store", "name": name});
            units.push(send(Method::POST, "/organizations/units", unit).await);
        }
        let role = json!({"name": "role_keeper", "permissions": ["auth.roles.manage"]});
        let role = send(Method::POST, "/auth/roles", role).await;
        for (boss, unit) in [(north_boss, &units[0]), (south_boss, &units[1])] {
            let body = json!({"memberships": [{"org_id": unit, "role_ids": [role]}]});
            send(Method::PUT, &format!("/auth/users/{boss}/memberships"), body).await;
        }
        settle(&app).await;
        let before = inbox(&tenant).await.len();

        let request = json!({"after": {
            "approval_id": Uuid::now_v7(), "user_id": Uuid::now_v7(), "role_id": Uuid::now_v7(),
            "role": "Night shift", "org_id": units[0], "minutes": 45, "status": "pending",
        }});
        let outbox = autoxide_kernel::event::Outbox::standalone("auth", []);
        let transaction = tenant.db().begin_write().await.unwrap();
        let actor = autoxide_kernel::event::Actor::system();
        outbox.record(&transaction, &tenant, actor, None, &RoleRequested(request)).await.unwrap();
        transaction.commit().await.unwrap();
        settle(&app).await;
        let told = inbox(&tenant).await.split_off(before);
        assert_eq!(told, [(north_boss, "notifications.role_activation_requested".to_owned())]);
    })
    .await
    .unwrap();
}
