//! Email gửi tay có cc / bcc / đính kèm (`POST /messages/email`, tool `send_notification_email`), cả SQLite và
//! Postgres: chỉ kênh email; bcc tới `Mail` nhưng không lộ ở response, nhật ký gửi hay bản xuất dữ liệu; file người
//! gọi không xem được báo như không tồn tại; permission kiểm trước; agent cần người duyệt; dọn theo hạn xoá cả bcc.
//! `files` là bản giả ở đây; đi qua module `files` + `mail` thật (thu hồi quyền giữa chừng, cách ly khách):
//! `crates/app/src/e2e/notification_email.rs`.

use autoxide_files::api::{FileInfo, Files, OpenedFile};
use autoxide_kernel::access::{ActorKind, Principal};

use super::*;

const MINE: Uuid = Uuid::from_u128(0xf11e);
const THEIRS: Uuid = Uuid::from_u128(0xf00d);

/// `files` giả: admin (ID 1) chỉ xem được `MINE`; file khác như không tồn tại.
struct FakeFiles;

/// Mã lỗi của module `files` (bản giả trả đúng mã đó; khai hằng để `xtask check` không coi là mã của `notifications`).
const FILES_NOT_FOUND: &str = "files.file_not_found";

fn file_not_found() -> Error {
    Error::not_found(FILES_NOT_FOUND, "There is no such file.")
}

#[autoxide_kernel::async_trait]
impl Files for FakeFiles {
    async fn find(
        &self,
        _tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<FileInfo, Error> {
        if id == MINE && principal.user_id() == Uuid::from_u128(1) {
            return Ok(FileInfo::new(
                id,
                "invoice.pdf",
                "application/pdf",
                10,
                "00",
                Timestamp::now(),
            ));
        }
        Err(file_not_found())
    }

    async fn open(
        &self,
        _tenant: &TenantContext,
        _principal: &Principal,
        _id: Uuid,
    ) -> Result<OpenedFile, Error> {
        Err(file_not_found())
    }
}

struct Email {
    app: TestApp,
    mails: Arc<FakeMailer>,
}

async fn email_fixture(test: &TestDatabase) -> Email {
    let people = Arc::new(People(HashMap::from([
        (Uuid::from_u128(1), user(1, "admin@example.com")),
        (Uuid::from_u128(2), user(2, "alice@example.com")),
    ])));
    let mails = Arc::new(FakeMailer::new());
    let users: Arc<dyn Users> = people;
    let mailer: Arc<dyn Mailer> = mails.clone();
    let files: Arc<dyn Files> = Arc::new(FakeFiles);
    let robot =
        Principal::new(Uuid::from_u128(9), ADMIN_PERMISSIONS.iter().map(|p| (*p).to_owned()))
            .via_api_key(Uuid::from_u128(0x70))
            .with_actor_kind(ActorKind::Agent);
    let app = TestApp::builder(test)
        .user("admin", 1, ADMIN_PERMISSIONS)
        .user("alice", 2, &[])
        .user("sender", 3, &["notifications.send"])
        .principal("robot", robot)
        .provide::<dyn Users>(users)
        .provide::<dyn Mailer>(mailer)
        .provide::<dyn Files>(files)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let notifier = app.api::<dyn Notifier>().unwrap();
    for kind in [SHIPPED, PUSHED] {
        notifier.declare(kind).unwrap();
    }
    Email { app, mails }
}

fn request(key: &str) -> Value {
    json!({
        "kind": SHIPPED.key(),
        "recipient": {"user_id": Uuid::from_u128(2)},
        "cc": ["Boss@Example.com"],
        "bcc": ["secret@example.com"],
        "attachments": [MINE],
        "params": {"code": "DH001"},
        "dedupe_key": key,
    })
}

#[tokio::test]
async fn email_co_ban_sao_va_dinh_kem_bcc_khong_lo() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let (status, outcome) =
            call(&fx.app, "POST", "/messages/email", "admin", Some(request("inv-1"))).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        // Chỉ kênh email (loại có cả in-app).
        assert_eq!(outcome["data"]["message_ids"].as_array().unwrap().len(), 1, "{outcome}");
        assert!(!outcome.to_string().contains("secret@"), "{outcome}");
        // Gọi lại cùng khoá: không thêm tin.
        let (_, again) =
            call(&fx.app, "POST", "/messages/email", "admin", Some(request("inv-1"))).await;
        assert_eq!(again["data"]["message_ids"], outcome["data"]["message_ids"]);
        run_jobs(&fx.app).await;

        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].to, "alice@example.com");
        assert_eq!(mails[0].cc, ["boss@example.com"]);
        assert_eq!(mails[0].bcc, ["secret@example.com"]);
        assert_eq!(mails[0].attachments, [MINE]);
        // File đọc bằng quyền của người gọi.
        assert_eq!(mails[0].on_behalf_of.as_ref().map(|s| s.user_id()), Some(Uuid::from_u128(1)));

        // Nhật ký gửi (list, một tin, MCP): có cc và ID file, không bao giờ có bcc.
        let (status, list) = call(&fx.app, "GET", "/messages", "admin", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["data"].as_array().unwrap().len(), 1, "{list}");
        let row = &list["data"][0];
        assert_eq!(row["status"], "sent");
        assert_eq!(row["channel"], "email");
        assert_eq!(row["cc"], json!(["boss@example.com"]));
        assert_eq!(row["attachments"], json!([MINE]));
        let id = row["id"].as_str().unwrap();
        let (_, one) = call(&fx.app, "GET", &format!("/messages/{id}"), "admin", None).await;
        let admin = fx.app.mcp("admin").await.unwrap();
        let listed = admin
            .call_tool(autoxide_testkit::tool("notifications.list_messages", json!({})))
            .await
            .unwrap();
        admin.cancel().await.unwrap();
        // Bản xuất dữ liệu cá nhân của người nhận.
        let export = crate::privacy::NotificationsPersonalData;
        let exported = autoxide_kernel::privacy::PersonalData::export(
            &export,
            &fx.app.default_tenant(),
            Uuid::from_u128(2),
        )
        .await
        .unwrap();
        for text in [
            list.to_string(),
            one.to_string(),
            serde_json::to_string(&listed.structured_content).unwrap(),
            exported.to_string(),
        ] {
            assert!(!text.contains("secret@example.com"), "bcc lộ: {text}");
            assert!(!text.contains("bcc"), "bcc lộ: {text}");
        }
        // Event của module (bảng event của `notifications`) không mang bcc.
        let events = fx
            .app
            .default_tenant()
            .db()
            .read()
            .find::<crate::entity::OwnEvent>()
            .all()
            .await
            .unwrap();
        assert!(events.iter().all(|event| !event.payload.contains("secret@")), "{events:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dinh_kem_khong_xem_duoc_va_loi_dau_vao_bao_mot_lan() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        // Thiếu permission: 403 trước mọi bước kiểm (kể cả file).
        let (status, problem) =
            call(&fx.app, "POST", "/messages/email", "alice", Some(request("x"))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");

        // File của người khác và file không có: cùng một lỗi, không lộ file nào tồn tại.
        let mut body = request("x");
        body["attachments"] = json!([THEIRS, Uuid::now_v7()]);
        let (status, problem) = call(&fx.app, "POST", "/messages/email", "admin", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        let errors = problem["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 2, "{problem}");
        assert_eq!(errors[0]["field"], "attachments[0]");
        assert_eq!(errors[0]["code"], errors[1]["code"]);
        assert_eq!(errors[0]["message"], errors[1]["message"]);
        // Người gửi khác (ID 3) không xem được `MINE`.
        let (status, problem) =
            call(&fx.app, "POST", "/messages/email", "sender", Some(request("y"))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "attachments[0]");

        // Mọi lỗi một lần: loại không có email, người nhận là số điện thoại, địa chỉ sai.
        let bad = json!({
            "kind": PUSHED.key(),
            "recipient": {"phone": "+84912345678"},
            "cc": ["nope"],
            "bcc": ["ok@example.com", "also bad"],
            "dedupe_key": "z",
        });
        let (status, problem) = call(&fx.app, "POST", "/messages/email", "admin", Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        let fields: Vec<&str> = problem["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["field"].as_str().unwrap())
            .collect();
        assert_eq!(fields, ["kind", "recipient", "cc[0]", "bcc[1]"], "{problem}");
        assert!(fx.mails.sent().is_empty());
        let (_, list) = call(&fx.app, "GET", "/messages", "admin", None).await;
        assert!(list["data"].as_array().unwrap().is_empty(), "{list}");
    })
    .await
    .unwrap();
}

/// Ban sao đi cùng email của người nhận: người nhận tắt email thì không ai nhận. Dọn theo hạn xoá cả cc / bcc.
#[tokio::test]
async fn tuy_chon_tat_thi_khong_ai_nhan_va_don_theo_han() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let off = json!({"items": [{"target": "category:transactional", "channel": "email", "enabled": false}]});
        let (status, _) = call(&fx.app, "PUT", "/me/preferences", "alice", Some(off)).await;
        assert_eq!(status, StatusCode::OK);
        let (_, outcome) =
            call(&fx.app, "POST", "/messages/email", "admin", Some(request("inv-2"))).await;
        assert_eq!(outcome["data"]["skipped"][0]["reason"], "preference_off", "{outcome}");
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty());
        // Tin bị bỏ qua không giữ bcc / bản chụp quyền.
        let rows = fx
            .app
            .default_tenant()
            .db()
            .read()
            .find::<crate::entity::Message>()
            .all()
            .await
            .unwrap();
        assert!(rows.iter().all(|row| row.mail_extras.is_none()), "{rows:?}");

        // Địa chỉ ngoài hệ thống: gửi được; sau hạn lưu cột phần thêm bị xoá.
        let mut body = request("inv-3");
        body["recipient"] = json!({"email": "client@example.com"});
        let (status, _) = call(&fx.app, "POST", "/messages/email", "admin", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 1);
        let service = fx.app.api::<crate::service::NotificationsService>().unwrap();
        let later = Timestamp::now() + Span::from_days(service.config.retention_days + 1);
        service.purge(all_tenants(fx.app.database()), later).await.unwrap();
        let rows = fx
            .app
            .default_tenant()
            .db()
            .read()
            .find::<crate::entity::Message>()
            .all()
            .await
            .unwrap();
        assert!(rows.iter().all(|row| row.mail_extras.is_none() && row.address.is_none()));
    })
    .await
    .unwrap();
}

/// AI agent: REST chờ người duyệt (202, không gửi); tool MCP từ chối `approval_required`.
#[tokio::test]
async fn agent_phai_cho_nguoi_duyet() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let answer = fx
            .app
            .post("/api/v1/notifications/messages/email")
            .token("robot")
            .header("Idempotency-Key", &Uuid::now_v7().to_string())
            .json(request("agent-1"))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
        let agent = fx.app.mcp("robot").await.unwrap();
        let input = json!({"kind": SHIPPED.key(), "email": "a@example.com", "bcc": ["b@example.com"], "dedupe_key": "agent-2"});
        let refused = agent
            .call_tool(autoxide_testkit::tool("notifications.send_notification_email", input))
            .await
            .unwrap();
        assert_eq!(refused.structured_content.unwrap()["code"], "approval_required");
        agent.cancel().await.unwrap();
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty());

        // Người (không phải agent) gọi tool: gửi như REST.
        let admin = fx.app.mcp("admin").await.unwrap();
        let input = json!({"kind": SHIPPED.key(), "email": "a@example.com", "bcc": ["b@example.com"], "attachments": [MINE], "dedupe_key": "mcp-1"});
        let sent = admin
            .call_tool(autoxide_testkit::tool("notifications.send_notification_email", input))
            .await
            .unwrap();
        let sent = sent.structured_content.unwrap();
        assert_eq!(sent["data"]["message_ids"].as_array().unwrap().len(), 1, "{sent}");
        admin.cancel().await.unwrap();
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].bcc, ["b@example.com"]);
        assert_eq!(mails[0].attachments, [MINE]);
    })
    .await
    .unwrap();
}
