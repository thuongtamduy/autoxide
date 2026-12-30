//! Email thông báo gửi tay có cc / bcc / đính kèm (`POST /api/v1/notifications/messages/email`) trên module `mail`,
//! `files`, `notifications` thật, cả SQLite và Postgres: bcc nhận thư nhưng không nằm trong thư nào; file đọc bằng quyền
//! người gọi — thu hồi quyền khi tin còn chờ thì tin `failed`, không gửi; người của khách khác không đính kèm được file
//! của khách này và không thấy nhật ký của khách này; giới hạn của module `mail` báo 422 ngay lúc nhận yêu cầu.

use std::path::PathBuf;

use autoxide_kernel::access::Principal;
use autoxide_notifications::api::{
    Category, Channel, NotificationKind, NotificationTemplate, Notifier,
};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const ADA: u128 = 0xada;
const ADA_PERMISSIONS: [&str; 4] = [
    "files.upload",
    "notifications.send",
    "notifications.send_external",
    "notifications.messages.read",
];

const INVOICE: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Email, Channel::InApp],
    NotificationTemplate::new("shop.invoice", "Invoice {code}", "Your invoice {code}.", "Invoice"),
);

/// Thư mục riêng của một test (thư `.eml`, file), tự xoá khi xong.
struct Dirs(PathBuf);

impl Dirs {
    fn new() -> Self {
        Dirs(std::env::temp_dir().join(format!("autoxide-notification-email-{}", Uuid::now_v7())))
    }

    fn mail(&self) -> PathBuf {
        self.0.join("mail")
    }

    fn written(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.mail()) else { return Vec::new() };
        entries.map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap()).collect()
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn app(test: &TestDatabase, dirs: &Dirs) -> TestApp {
    app_with(test, dirs, &[]).await
}

async fn app_with(test: &TestDatabase, dirs: &Dirs, extra: &[(&str, &str)]) -> TestApp {
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", dirs.mail().to_str().unwrap())
        .setting("AUTOXIDE_FILES_DIR", dirs.0.join("files").to_str().unwrap());
    for (name, value) in extra {
        builder = builder.setting(name, value);
    }
    let app = builder
        .tenant("other")
        .user("ada", ADA, &ADA_PERMISSIONS)
        .user_in("other", "mallory", 0xbad, &ADA_PERMISSIONS)
        // Người gửi được kiểm lại lúc gửi qua bộ xác thực: test đổi quyền giữa chừng.
        .publish_users()
        .module(autoxide_mail::module())
        .module(autoxide_files::module())
        .module(autoxide_notifications::module())
        .build()
        .await
        .unwrap();
    app.api::<dyn Notifier>().unwrap().declare(INVOICE).unwrap();
    app
}

async fn drain(app: &TestApp) {
    for _ in 0..100 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep coming back");
}

/// Tải `content` lên bằng token `token` qua REST của `files`; trả ID file.
async fn upload(app: &TestApp, token: &str, content: &[u8]) -> Uuid {
    let start = json!({"name": "hoa-don.txt", "content_type": "text/plain", "size": content.len()});
    let answer = app.post("/api/v1/files/uploads").token(token).json(start).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
    let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
    let parts = app
        .get(&format!("/api/v1/files/uploads/{id}/parts?limit=200"))
        .token(token)
        .send()
        .await
        .unwrap();
    let mut from = 0usize;
    for part in parts.json()["data"].as_array().unwrap() {
        let size = usize::try_from(part["size"].as_u64().unwrap()).unwrap();
        let url = part["target"]["url"].as_str().unwrap();
        let sent = app.put(url).bytes(content[from..from + size].to_vec()).send().await.unwrap();
        assert_eq!(sent.status_code(), StatusCode::OK, "{}", sent.text());
        from += size;
    }
    let done = app
        .post(&format!("/api/v1/files/uploads/{id}/complete"))
        .token(token)
        .send()
        .await
        .unwrap();
    assert_eq!(done.status_code(), StatusCode::OK, "{}", done.text());
    done.json()["data"]["file"]["id"].as_str().unwrap().parse().unwrap()
}

async fn send(app: &TestApp, token: &str, file: Uuid, key: &str) -> (StatusCode, Value) {
    send_with(app, token, file, key, None).await
}

async fn send_with(
    app: &TestApp,
    token: &str,
    file: Uuid,
    key: &str,
    approval: Option<&str>,
) -> (StatusCode, Value) {
    let body = json!({
        "kind": INVOICE.key(),
        "recipient": {"email": "client@example.com"},
        "cc": ["boss@example.com"],
        "bcc": ["secret@example.com"],
        "attachments": [file],
        "params": {"code": "HD-1"},
        "dedupe_key": key,
    });
    let mut request = app.post("/api/v1/notifications/messages/email").token(token).json(body);
    if let Some(id) = approval {
        request = request.header("Autoxide-Approval", id);
    }
    let answer = request.send().await.unwrap();
    (answer.status_code(), answer.json())
}

async fn messages(app: &TestApp, token: &str) -> Vec<Value> {
    let answer = app.get("/api/v1/notifications/messages").token(token).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()["data"].as_array().unwrap().clone()
}

#[tokio::test]
async fn gui_kem_file_ban_sao_bcc_khong_nam_trong_thu() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs).await;
        let file = upload(&app, "ada", b"invoice HD-1").await;
        let (status, outcome) = send(&app, "ada", file, "inv-1").await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        drain(&app).await;

        let rows = messages(&app, "ada").await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["status"], "sent", "{rows:?}");
        assert!(!serde_json::to_string(&rows).unwrap().contains("secret@"), "{rows:?}");
        // Người nhận, cc, bcc: ba thư, đều có file; không thư nào mang địa chỉ bcc.
        let written = dirs.written();
        assert_eq!(written.len(), 3);
        for text in &written {
            assert!(text.contains("hoa-don.txt"), "{text}");
            assert!(text.contains("Cc: boss@example.com"), "{text}");
            assert!(!text.contains("secret@example.com"), "bcc lộ trong thư: {text}");
            assert!(!text.to_lowercase().contains("\nbcc:"), "{text}");
        }
    })
    .await
    .unwrap();
}

/// Quyền xem file bị thu hồi sau khi yêu cầu được nhận, trước khi gửi: tin `failed`, không thư nào đi.
#[tokio::test]
async fn thu_hoi_quyen_giua_chung_thi_khong_gui() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs).await;
        let file = upload(&app, "ada", b"invoice HD-2").await;
        let (status, outcome) = send(&app, "ada", file, "inv-2").await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        app.users().set(
            "ada",
            Principal::new(
                Uuid::from_u128(ADA),
                [
                    "notifications.send",
                    "notifications.send_external",
                    "notifications.messages.read",
                ]
                .map(str::to_owned),
            ),
        );
        drain(&app).await;
        let rows = messages(&app, "ada").await;
        assert_eq!(rows[0]["status"], "failed", "{rows:?}");
        assert_eq!(rows[0]["error_code"], "mail.attachment_not_found", "{rows:?}");
        assert!(dirs.written().is_empty(), "thư không được gửi");
    })
    .await
    .unwrap();
}

/// Người của khách khác (đủ permission ở khách đó) không đính kèm được file của khách này, không thấy nhật ký của nó.
#[tokio::test]
async fn cach_ly_khach() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs).await;
        let file = upload(&app, "ada", b"invoice HD-3").await;
        let (status, _) = send(&app, "ada", file, "inv-3").await;
        assert_eq!(status, StatusCode::OK);
        let (status, problem) = send(&app, "mallory", file, "steal").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "attachments[0]", "{problem}");
        assert_eq!(problem["errors"][0]["code"], "not_found");
        assert!(messages(&app, "mallory").await.is_empty());
        drain(&app).await;
        assert_eq!(dirs.written().len(), 3, "chỉ thư của khách mặc định");
    })
    .await
    .unwrap();
}

/// Giới hạn của module `mail` (`AUTOXIDE_MAIL_MAX_*`) kiểm ngay lúc nhận yêu cầu, qua `autoxide_mail::api::MailCheck`:
/// một 422, không tin nào được ghi.
#[tokio::test]
async fn gioi_han_cua_mail_bao_ngay() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app_with(
            test,
            &dirs,
            &[("AUTOXIDE_MAIL_MAX_RECIPIENTS", "2"), ("AUTOXIDE_MAIL_MAX_ATTACHMENT_BYTES", "8")],
        )
        .await;
        let file = upload(&app, "ada", b"invoice HD-4 is long").await;
        let (status, problem) = send(&app, "ada", file, "limits").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        let codes: Vec<(&str, &str)> = problem["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| (error["field"].as_str().unwrap(), error["code"].as_str().unwrap()))
            .collect();
        assert!(codes.contains(&("bcc", "too_many")), "{problem}");
        assert!(messages(&app, "ada").await.is_empty());
        drain(&app).await;
        assert!(dirs.written().is_empty());
    })
    .await
    .unwrap();
}

/// Một JPEG nhỏ nhất đủ cấu trúc, không metadata; và chính nó mang khối EXIF có toạ độ giả.
fn photo() -> (Vec<u8>, Vec<u8>) {
    let scan = b"\xFF\xDA\0\x08\x01\x01\0\0\x3F\0\x55\x55\xFF\xD9";
    let frame = b"\xFF\xC0\0\x0B\x08\0\x01\0\x01\x01\x01\x11\0";
    let plain = [&b"\xFF\xD8"[..], frame, scan].concat();
    let exif = b"\xFF\xE1\0\x19Exif\0\0GPS 12.34N 56.78E";
    let tagged = [&b"\xFF\xD8"[..], exif, frame, scan].concat();
    (plain, tagged)
}

/// Ảnh đính kèm: REST và tool MCP cùng gửi bản không còn nơi chụp, cùng từ chối ảnh không bỏ được ở đúng ô `attachments[i]`,
/// không ghi tin nào.
#[tokio::test]
async fn anh_dinh_kem_di_ban_sach_qua_rest_va_mcp() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs).await;
        let upload = async |name: &str, kind: &str, content: &[u8]| -> Uuid {
            let (status, body) = super::file_upload::upload(&app, "ada", name, kind, content).await;
            assert_eq!(status, 200, "{body}");
            body["data"]["file"]["id"].as_str().unwrap().parse().unwrap()
        };
        let (plain, tagged) = photo();
        let picture = upload("photo.jpg", "image/jpeg", &tagged).await;
        let psd = b"8BPS\0\x01 GPS 12.34N 56.78E";
        let raw = upload("photo.psd", "image/vnd.adobe.photoshop", psd).await;
        let ada = app.mcp("ada").await.unwrap();
        let through_mcp = async |file: Uuid, key: &str| {
            let input = json!({
                "kind": INVOICE.key(), "email": "client@example.com", "attachments": [file],
                "params": {"code": "HD-1"}, "dedupe_key": key,
            });
            let tool = autoxide_testkit::tool("notifications.send_notification_email", input);
            ada.call_tool(tool).await.unwrap().structured_content.unwrap()
        };

        let (status, by_rest) = send(&app, "ada", raw, "raw-rest").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{by_rest}");
        for refused in [by_rest, through_mcp(raw, "raw-mcp").await] {
            assert_eq!(refused["code"], "validation_failed", "{refused}");
            let errors = refused["errors"].as_array().unwrap();
            assert_eq!(errors.len(), 1, "{refused}");
            assert_eq!(errors[0]["field"], "attachments[0]");
            assert_eq!(errors[0]["code"], "mail.attachment_location_not_removable");
            assert!(errors[0]["detail"].as_str().unwrap().contains(&raw.to_string()));
        }
        assert!(messages(&app, "ada").await.is_empty());

        let (status, outcome) = send(&app, "ada", picture, "photo-rest").await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        let outcome = through_mcp(picture, "photo-mcp").await;
        assert_eq!(outcome["data"]["message_ids"].as_array().unwrap().len(), 1, "{outcome}");
        ada.cancel().await.unwrap();
        drain(&app).await;
        let written = dirs.written();
        // REST: người nhận, cc, bcc; MCP: người nhận.
        assert_eq!(written.len(), 4);
        use base64::Engine as _;
        let expected = base64::engine::general_purpose::STANDARD.encode(&plain);
        for text in written {
            // Base64 trong thư bị ngắt dòng.
            let joined: String = text.lines().collect();
            assert!(text.contains("photo.jpg") && joined.contains(&expected), "{text}");
        }
    })
    .await
    .unwrap();
}

/// Agent gửi kèm file của chủ nó: người duyệt với tới file bằng `files.manage` của họ thì thư đi kèm đúng file (kể cả khi họ không
/// có `files.upload`); người không với tới file thì không, và câu trả lời nói là người duyệt thiếu.
#[tokio::test]
async fn agent_gui_kem_file_theo_quyen_cua_nguoi_duyet() {
    use autoxide_kernel::access::ActorKind;
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs).await;
        let person = |id: u128, permissions: &[&str]| {
            Principal::new(Uuid::from_u128(id), permissions.iter().map(|name| (*name).to_owned()))
        };
        const SEND: [&str; 2] = ["notifications.send", "notifications.send_external"];
        app.users().set(
            "robot",
            person(ADA, &ADA_PERMISSIONS)
                .via_api_key(Uuid::from_u128(0x70))
                .with_actor_kind(ActorKind::Agent),
        );
        app.users().set("sender", person(0x51, &SEND));
        app.users().set("keeper", person(0x52, &[&SEND[..], &["files.manage"]].concat()));
        let file = upload(&app, "ada", b"noi dung hoa don").await;
        for (approver, sent) in [("sender", 0), ("keeper", 3)] {
            // Tự gửi được hay không, duyệt cho agent gửi cũng vậy.
            let (alone, answer) = send(&app, approver, file, &format!("alone-{approver}")).await;
            assert_eq!(alone.is_success(), sent > 0, "{answer}");
            drain(&app).await;
            let before = dirs.written().len();
            let (status, asked) = send(&app, "robot", file, approver).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{asked}");
            let id = asked["data"]["id"].as_str().unwrap();
            let approve = format!("/api/v1/kernel/approvals/{id}/approve");
            let decided = app.post(&approve).token(approver).send().await.unwrap();
            assert_eq!(decided.status_code(), StatusCode::OK, "{}", decided.text());
            let (status, ran) = send_with(&app, "robot", file, approver, Some(id)).await;
            assert_eq!(status.is_success(), sent > 0, "{ran}");
            if sent == 0 {
                assert_eq!(ran["code"], "kernel.approval_too_narrow", "{ran}");
            }
            drain(&app).await;
            assert_eq!(dirs.written().len() - before, sent, "{approver}");
        }
    })
    .await
    .unwrap();
}
