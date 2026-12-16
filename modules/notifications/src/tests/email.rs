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

/// `files` giả: admin (ID 1) và agent (ID 9) chỉ xem được `MINE` (tới khi test xoá nó); file khác như không tồn tại.
#[derive(Default)]
struct FakeFiles {
    gone: std::sync::atomic::AtomicBool,
}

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
        let gone = self.gone.load(std::sync::atomic::Ordering::SeqCst);
        // Admin (1) và agent (9) xem được `MINE`; người khác không.
        let owner = [1, 9].map(Uuid::from_u128).contains(&principal.user_id());
        if id == MINE && !gone && owner {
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
    files: Arc<FakeFiles>,
}

async fn email_fixture(test: &TestDatabase) -> Email {
    let people = Arc::new(People(HashMap::from([
        (Uuid::from_u128(1), user(1, "admin@example.com")),
        (Uuid::from_u128(2), user(2, "alice@example.com")),
        (Uuid::from_u128(BOB), unverified(BOB, "bob@example.com")),
    ])));
    let mails = Arc::new(FakeMailer::new());
    let users: Arc<dyn Users> = people;
    let mailer: Arc<dyn Mailer> = mails.clone();
    let fake_files = Arc::new(FakeFiles::default());
    let files: Arc<dyn Files> = fake_files.clone();
    let robot =
        Principal::new(Uuid::from_u128(9), ADMIN_PERMISSIONS.iter().map(|p| (*p).to_owned()))
            .via_api_key(Uuid::from_u128(0x70))
            .with_actor_kind(ActorKind::Agent);
    let app = TestApp::builder(test)
        .user("admin", 1, ADMIN_PERMISSIONS)
        .user("alice", 2, &[])
        .user(
            "sender",
            3,
            &["notifications.send", "notifications.send_external", "notifications.messages.read"],
        )
        .user("insider", 4, &["notifications.send", "notifications.messages.read"])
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
    Email { app, mails, files: fake_files }
}

/// Email gửi tay tới tài khoản chưa xác minh email, kèm bản sao: không thư nào đi, kể cả bản sao (người gửi muốn tới
/// tài khoản, không có địa chỉ dùng được thì cả thư bỏ).
#[tokio::test]
async fn email_gui_tay_toi_tai_khoan_chua_xac_minh_khong_di_ca_ban_sao() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let mut body = request("bob-1");
        body["recipient"] = json!({"user_id": Uuid::from_u128(BOB)});
        let (status, outcome) = call(&fx.app, "POST", "/messages/email", "admin", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty(), "{:?}", fx.mails.sent());
    })
    .await
    .unwrap();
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
        assert_eq!(mails[0].to_user, Some(Uuid::from_u128(2)));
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
        let listed = serde_json::to_value(&listed.structured_content).unwrap();
        for value in [&list, &one, &listed, &exported] {
            let text = value.to_string();
            assert!(!text.contains("secret@example.com"), "bcc lộ: {text}");
            // Theo KHOÁ JSON, không theo chuỗi con: ID ngẫu nhiên (hex của UUID) có thể chứa "bcc".
            assert!(!has_key(value, "bcc"), "bcc lộ: {text}");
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

/// Gửi tay tới địa chỉ thô (email, số điện thoại người nhận, cc, bcc) cần thêm `notifications.send_external`, qua
/// REST và MCP như nhau; chỉ có `notifications.send` thì chỉ gửi được tới người dùng của khách (theo id). Bị từ chối
/// thì không ghi tin nào.
#[tokio::test]
async fn gui_toi_dia_chi_tho_can_permission_rieng() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let shipped = |recipient: Value, key: &str| {
            json!({"kind": SHIPPED.key(), "recipient": recipient, "params": {"code": "A"}, "dedupe_key": key})
        };
        for recipient in [json!({"email": "client@example.com"}), json!({"phone": "+84912345678"})] {
            let body = shipped(recipient, "raw");
            let (status, problem) = call(&fx.app, "POST", "/messages", "insider", Some(body)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
            assert_eq!(problem["code"], "permission_denied", "{problem}");
        }
        let mut copies = request("copies");
        copies["attachments"] = json!([]);
        let mut raw_to = request("raw-to");
        raw_to["recipient"] = json!({"email": "client@example.com"});
        raw_to["cc"] = json!([]);
        raw_to["bcc"] = json!([]);
        raw_to["attachments"] = json!([]);
        for body in [copies, raw_to] {
            let (status, problem) =
                call(&fx.app, "POST", "/messages/email", "insider", Some(body)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        }
        let client = fx.app.mcp("insider").await.unwrap();
        for (tool, input) in [
            ("notifications.send_notification", json!({"kind": SHIPPED.key(), "email": "client@example.com", "dedupe_key": "mcp-raw"})),
            ("notifications.send_notification_email", json!({"kind": SHIPPED.key(), "user_id": Uuid::from_u128(2), "bcc": ["x@example.com"], "dedupe_key": "mcp-bcc"})),
        ] {
            let answer = client.call_tool(autoxide_testkit::tool(tool, input)).await;
            assert!(
                answer.as_ref().is_err() || answer.as_ref().unwrap().is_error == Some(true),
                "{tool}: {answer:?}"
            );
        }
        let (_, list) = call(&fx.app, "GET", "/messages", "admin", None).await;
        assert!(list["data"].as_array().unwrap().is_empty(), "{list}");
        // Tới người dùng của khách: chỉ cần `notifications.send`, REST và MCP.
        let body = shipped(json!({"user_id": Uuid::from_u128(2)}), "user");
        let (status, outcome) = call(&fx.app, "POST", "/messages", "insider", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        let mut plain = request("plain");
        for field in ["cc", "bcc", "attachments"] {
            plain[field] = json!([]);
        }
        let (status, outcome) = call(&fx.app, "POST", "/messages/email", "insider", Some(plain)).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        let input = json!({"kind": SHIPPED.key(), "user_id": Uuid::from_u128(2), "dedupe_key": "mcp-user"});
        let answer = client
            .call_tool(autoxide_testkit::tool("notifications.send_notification_email", input))
            .await
            .unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        // Người có `notifications.send_external` gửi được tới địa chỉ thô.
        let body = shipped(json!({"email": "client@example.com"}), "raw");
        let (status, outcome) = call(&fx.app, "POST", "/messages", "sender", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
    })
    .await
    .unwrap();
}

/// Gửi lại tin gửi tay tới địa chỉ thô (người nhận thô hay cc / bcc) cần `notifications.send_external` như lúc gửi:
/// người chỉ có `notifications.send` bị từ chối qua REST và MCP, tin giữ nguyên `failed`; tin tới người dùng thì được.
#[tokio::test]
async fn gui_lai_toi_dia_chi_tho_can_permission_rieng() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let id_of = |outcome: &Value| outcome["data"]["message_ids"][0].as_str().unwrap().to_owned();
        let body = json!({"kind": SHIPPED.key(), "recipient": {"email": "client@example.com"}, "params": {"code": "A"}, "dedupe_key": "r-raw"});
        let (status, raw) = call(&fx.app, "POST", "/messages", "sender", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{raw}");
        let mut copies = request("r-copies");
        copies["attachments"] = json!([]);
        let (status, copies) = call(&fx.app, "POST", "/messages/email", "sender", Some(copies)).await;
        assert_eq!(status, StatusCode::OK, "{copies}");
        let mut plain = request("r-plain");
        for field in ["cc", "bcc", "attachments"] {
            plain[field] = json!([]);
        }
        let (status, plain) = call(&fx.app, "POST", "/messages/email", "insider", Some(plain)).await;
        assert_eq!(status, StatusCode::OK, "{plain}");
        // Lần gửi đầu chạy xong (job kết thúc) rồi mới đánh `failed`, như tin hỏng thật.
        run_jobs(&fx.app).await;
        let transaction = fx.app.default_tenant().db().begin_write().await.unwrap();
        transaction
            .update::<crate::entity::Message>()
            .set(crate::entity::Message::STATUS, "failed".to_owned())
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let client = fx.app.mcp("insider").await.unwrap();
        for id in [id_of(&raw), id_of(&copies)] {
            let (status, problem) =
                call(&fx.app, "POST", &format!("/messages/{id}/retry"), "insider", None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
            assert_eq!(problem["code"], "permission_denied", "{problem}");
            let answer = client
                .call_tool(autoxide_testkit::tool("notifications.retry_message", json!({"id": id})))
                .await;
            assert!(
                answer.as_ref().is_err() || answer.as_ref().unwrap().is_error == Some(true),
                "{answer:?}"
            );
        }
        let rows = fx
            .app
            .default_tenant()
            .db()
            .read_latest()
            .find::<crate::entity::Message>()
            .all()
            .await
            .unwrap();
        assert!(rows.iter().all(|row| row.status == "failed"), "{rows:?}");

        // Tin tới người dùng của khách: chỉ cần `notifications.send`; người có quyền riêng gửi lại được tin thô.
        let (status, retried) =
            call(&fx.app, "POST", &format!("/messages/{}/retry", id_of(&plain)), "insider", None).await;
        assert_eq!(status, StatusCode::OK, "{retried}");
        let (status, retried) =
            call(&fx.app, "POST", &format!("/messages/{}/retry", id_of(&raw)), "sender", None).await;
        assert_eq!(status, StatusCode::OK, "{retried}");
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
        let sent = fx.mails.sent();
        assert_eq!(sent.len(), 1);
        // Địa chỉ thô không gắn tài khoản nào (cc / bcc không bao giờ gắn).
        assert_eq!((sent[0].to.as_str(), sent[0].to_user), ("client@example.com", None));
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

/// Dòng nhật ký gửi của khách mặc định (đọc thẳng bảng của module).
async fn rows(app: &TestApp) -> Vec<crate::entity::Message> {
    app.default_tenant().db().read().find::<crate::entity::Message>().all().await.unwrap()
}

/// Mọi lỗi đầu vào (loại, người nhận, khoá chống trùng, link, địa chỉ) về trong MỘT 422.
#[tokio::test]
async fn moi_loi_dau_vao_bao_mot_lan() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let bad = json!({
            "kind": "shop.nope",
            "recipient": {"user_id": Uuid::from_u128(2), "email": "a@example.com"},
            "cc": ["not an address"],
            "attachments": [THEIRS],
            "link": "ftp://example.com/x",
            "dedupe_key": "",
        });
        let (status, problem) = call(&fx.app, "POST", "/messages/email", "admin", Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        let fields: Vec<&str> = problem["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["field"].as_str().unwrap())
            .collect();
        for field in ["kind", "recipient", "dedupe_key", "link", "cc[0]", "attachments[0]"] {
            assert!(fields.contains(&field), "thiếu {field}: {problem}");
        }
        // Người dùng không có trong khách và email sai dạng: cũng là lỗi trường, cùng lượt với lỗi khác.
        let mut body = request("k");
        body["recipient"] = json!({"user_id": Uuid::from_u128(77)});
        body["cc"] = json!(["bad"]);
        let (_, problem) = call(&fx.app, "POST", "/messages/email", "admin", Some(body)).await;
        let fields: Vec<&str> =
            problem["errors"].as_array().unwrap().iter().map(|e| e["field"].as_str().unwrap()).collect();
        assert_eq!(fields, ["cc[0]", "recipient.user_id"], "{problem}");
        let mut body = request("k");
        body["recipient"] = json!({"email": "nope"});
        let (_, problem) = call(&fx.app, "POST", "/messages/email", "admin", Some(body)).await;
        assert_eq!(problem["errors"][0]["field"], "recipient.email", "{problem}");
        // Tool MCP: cùng service, cùng một lần báo.
        let admin = fx.app.mcp("admin").await.unwrap();
        let input = json!({"kind": "shop.nope", "user_id": Uuid::from_u128(2), "email": "a@example.com", "cc": ["x"], "dedupe_key": ""});
        let refused = admin
            .call_tool(autoxide_testkit::tool("notifications.send_notification_email", input))
            .await
            .unwrap();
        let refused = refused.structured_content.unwrap();
        assert_eq!(refused["errors"].as_array().map(Vec::len), Some(4), "{refused}");
        admin.cancel().await.unwrap();
        assert!(rows(&fx.app).await.is_empty());
    })
    .await
    .unwrap();
}

/// Nội dung chụp lúc nhận yêu cầu: sửa và xuất bản mẫu sau đó, rồi gửi (và `retry_message` một tin `failed`), thư
/// vẫn đúng nội dung cũ. Event audit mang số người nhận, không địa chỉ.
#[tokio::test]
async fn noi_dung_chup_luc_yeu_cau_va_gui_lai_khong_doi() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let (status, outcome) =
            call(&fx.app, "POST", "/messages/email", "admin", Some(request("snap-1"))).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        let path = "/templates/shop.order_shipped/email/en";
        let changed = json!({"subject": "CHANGED {{ code }}", "body_text": "Changed text."});
        let (status, _) =
            call(&fx.app, "PUT", &format!("{path}/draft"), "admin", Some(changed)).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(&fx.app, "POST", &format!("{path}/publish"), "admin", None).await;
        assert_eq!(status, StatusCode::OK);
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].subject, "Order DH001 shipped");
        assert!(!mails[0].text.contains("Changed"));

        // Tin thành `failed` (vd nhà cung cấp lỗi), rồi gửi lại: cùng nội dung, cùng bản sao và file.
        let id = outcome["data"]["message_ids"][0].as_str().unwrap().to_owned();
        let transaction = fx.app.default_tenant().db().begin_write().await.unwrap();
        transaction
            .update::<crate::entity::Message>()
            .set(crate::entity::Message::STATUS, "failed".to_owned())
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        // Bộ gửi giả bỏ thư trùng khoá chống trùng (như module `mail`): quên thư đã nhận để thấy lần gửi lại.
        fx.mails.clear();
        let (status, retried) =
            call(&fx.app, "POST", &format!("/messages/{id}/retry"), "admin", None).await;
        assert_eq!(status, StatusCode::OK, "{retried}");
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1, "{mails:?}");
        assert_eq!(mails[0].subject, "Order DH001 shipped");
        assert_eq!(mails[0].bcc, ["secret@example.com"]);
        assert_eq!(mails[0].attachments, [MINE]);

        // Event audit: một event, đúng số người nhận, không địa chỉ nào.
        let events = fx
            .app
            .default_tenant()
            .db()
            .read()
            .find::<crate::entity::OwnEvent>()
            .filter(crate::entity::OwnEvent::NAME.eq("notifications.email_requested".to_owned()))
            .all()
            .await
            .unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        let payload: Value = serde_json::from_str(&events[0].payload).unwrap();
        assert_eq!(payload["message_id"], json!(id));
        assert_eq!(
            (payload["to"].as_u64(), payload["cc"].as_u64(), payload["bcc"].as_u64()),
            (Some(1), Some(1), Some(1))
        );
        assert_eq!(payload["attachments"], json!([MINE]));
        assert!(!events[0].payload.contains('@'), "{payload}");
    })
    .await
    .unwrap();
}

/// Khoá chống trùng: gọi lại trả kết quả cũ trước khi kiểm file (file đã xoá không làm 422); khoá dùng chung với
/// `POST /messages` (đã dùng ở đó thì không gửi gì thêm, không bản sao).
#[tokio::test]
async fn chong_trung_truoc_khi_kiem_file_va_dung_chung_khoa() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let (_, first) =
            call(&fx.app, "POST", "/messages/email", "admin", Some(request("dup-1"))).await;
        fx.files.gone.store(true, std::sync::atomic::Ordering::SeqCst);
        let (status, again) =
            call(&fx.app, "POST", "/messages/email", "admin", Some(request("dup-1"))).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["data"], first["data"]);
        // Khoá mới với file đã xoá: lỗi.
        let (status, _) =
            call(&fx.app, "POST", "/messages/email", "admin", Some(request("dup-2"))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        let plain = json!({"kind": SHIPPED.key(), "recipient": {"user_id": Uuid::from_u128(2)}, "params": {"code": "DH001"}, "dedupe_key": "shared"});
        let (status, sent) = call(&fx.app, "POST", "/messages", "admin", Some(plain)).await;
        assert_eq!(status, StatusCode::OK, "{sent}");
        let mut body = request("shared");
        body["attachments"] = json!([]);
        let (status, same) = call(&fx.app, "POST", "/messages/email", "admin", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{same}");
        assert_eq!(same["data"], sent["data"]);
        run_jobs(&fx.app).await;
        let shared: Vec<_> = fx.mails.sent().into_iter().filter(|mail| mail.cc.is_empty()).collect();
        assert_eq!(shared.len(), 1, "chỉ email của lần gửi thường, không bản sao");
        assert!(fx.mails.sent().iter().all(|mail| mail.bcc.len() <= 1));
    })
    .await
    .unwrap();
}

/// Cột `mail_extras` hỏng: tin `failed` ngay với mã riêng, không thử lại tới hết lượt.
#[tokio::test]
async fn cot_hong_thi_failed_khong_thu_lai() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let (_, outcome) =
            call(&fx.app, "POST", "/messages/email", "admin", Some(request("broken"))).await;
        let transaction = fx.app.default_tenant().db().begin_write().await.unwrap();
        transaction
            .update::<crate::entity::Message>()
            .set(crate::entity::Message::MAIL_EXTRAS, Some("{not json".to_owned()))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        run_jobs(&fx.app).await;
        let row = rows(&fx.app).await.into_iter().next().unwrap();
        assert_eq!(row.id.to_string(), outcome["data"]["message_ids"][0].as_str().unwrap());
        assert_eq!(row.status, "failed");
        assert_eq!(row.error_code.as_deref(), Some("notifications.mail_extras_unreadable"));
        assert_eq!(row.attempts, 1, "không thử lại");
        assert!(fx.mails.sent().is_empty());
    })
    .await
    .unwrap();
}

/// Agent xin duyệt, người duyệt, agent gửi lại đúng yêu cầu kèm `Autoxide-Approval`: thư đi thật.
#[tokio::test]
async fn duyet_roi_gui_lai_thi_gui_that() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let key = Uuid::now_v7().to_string();
        let send = |approval: Option<String>| {
            let mut request = fx
                .app
                .post("/api/v1/notifications/messages/email")
                .token("robot")
                .header("Idempotency-Key", &key)
                .json(request("approved-1"));
            if let Some(id) = approval {
                request = request.header("Autoxide-Approval", &id);
            }
            request.send()
        };
        let asked = send(None).await.unwrap();
        assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
        let id = asked.json()["data"]["id"].as_str().unwrap().to_owned();
        let approve = fx
            .app
            .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
            .token("admin")
            .send()
            .await
            .unwrap();
        assert_eq!(approve.status_code(), StatusCode::OK, "{}", approve.text());
        let done = send(Some(id)).await.unwrap();
        assert_eq!(done.status_code(), StatusCode::OK, "{}", done.text());
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].bcc, ["secret@example.com"]);
        // File đọc bằng quyền của agent (người gọi thật), không phải của người duyệt.
        assert_eq!(mails[0].on_behalf_of.as_ref().map(|s| s.user_id()), Some(Uuid::from_u128(9)));
    })
    .await
    .unwrap();
}

/// Xoá tài khoản người nhận xoá cả cc / bcc / bản chụp quyền của tin gửi tới họ.
#[tokio::test]
async fn xoa_tai_khoan_xoa_phan_them() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let (status, _) =
            call(&fx.app, "POST", "/messages/email", "admin", Some(request("erase-1"))).await;
        assert_eq!(status, StatusCode::OK);
        assert!(rows(&fx.app).await[0].mail_extras.is_some());
        crate::service::NotificationsService::erase_user(
            &fx.app.default_tenant(),
            Uuid::from_u128(2),
        )
        .await
        .unwrap();
        let row = rows(&fx.app).await.into_iter().next().unwrap();
        assert_eq!(row.mail_extras, None);
        assert_eq!(row.address, None);
        assert_eq!(row.status, "canceled");
    })
    .await
    .unwrap();
}

/// Bản xuất dữ liệu cá nhân đủ mọi dòng hộp thư và nhật ký gửi, kể cả khi nhiều hơn một lô (lô 3 dòng khi test):
/// không thiếu, không trùng.
#[tokio::test]
async fn ban_xuat_du_moi_dong_qua_nhieu_lo() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        for index in 0..7 {
            let notification = to_alice(&SHIPPED, &format!("order-{index}"));
            fx.notifier.notify(DEFAULT_TENANT, notification).await.unwrap();
        }
        run_jobs(&fx.app).await;
        let export = crate::privacy::NotificationsPersonalData;
        let tenant = fx.app.default_tenant();
        let exported =
            autoxide_kernel::privacy::PersonalData::export(&export, &tenant, Uuid::from_u128(2))
                .await
                .unwrap();
        let read = tenant.db().read();
        let alice = Uuid::from_u128(2);
        let inbox =
            read.find::<crate::entity::Inbox>().filter(crate::entity::Inbox::USER_ID.eq(alice));
        let messages = read
            .find::<crate::entity::Message>()
            .filter(crate::entity::Message::USER_ID.eq(Some(alice)));
        let (inbox, messages) = (inbox.all().await.unwrap(), messages.all().await.unwrap());
        // Nhiều hơn một lô (3) ở cả hai phần.
        assert!(inbox.len() > 3 && messages.len() > 3, "{} / {}", inbox.len(), messages.len());
        for (part, expected) in [("inbox", inbox.len()), ("messages", messages.len())] {
            let rows = exported[part].as_array().unwrap();
            let mut ids: Vec<&str> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(ids.len(), expected, "{part}: {exported}");
        }
    })
    .await
    .unwrap();
}

/// `value` (ở bất kỳ độ sâu nào) có khoá `key`.
fn has_key(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(fields) => {
            fields.iter().any(|(name, inner)| name == key || has_key(inner, key))
        }
        Value::Array(items) => items.iter().any(|item| has_key(item, key)),
        _ => false,
    }
}

/// Email gửi tay đã chụp nội dung từ bản cũ mang link không còn hợp lệ: không gửi, tin `failed` ngay.
#[tokio::test]
async fn email_gui_tay_mang_link_cu_khong_hop_le_khong_di() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        call(&fx.app, "POST", "/messages/email", "admin", Some(request("oldlink"))).await;
        let transaction = fx.app.default_tenant().db().begin_write().await.unwrap();
        transaction
            .update::<crate::entity::Message>()
            .set(crate::entity::Message::LINK, Some("https://evil.com/x".to_owned()))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        run_jobs(&fx.app).await;
        let row = rows(&fx.app).await.into_iter().next().unwrap();
        assert_eq!(row.status, "failed");
        assert_eq!(row.error_code.as_deref(), Some("notifications.link_invalid"));
        assert!(fx.mails.sent().is_empty());
    })
    .await
    .unwrap();
}
