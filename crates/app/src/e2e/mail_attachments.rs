//! Đính kèm thư (module `mail` đọc file của module `files` qua `autoxide_files::api::Files`), cả hai database: chỉ file
//! người gửi xem được, giới hạn dung lượng, bcc không lộ; quyền và file được kiểm LẠI lúc gửi — thu hồi quyền hay xoá
//! file khi thư còn trong hàng đợi thì thư thất bại có mã, không gửi.

use std::path::PathBuf;

use autoxide_kernel::access::Principal;
use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const ADA: u128 = 0xada;

/// Thư mục riêng của một test (thư `.eml`, file), tự xoá khi xong.
struct Dirs(PathBuf);

impl Dirs {
    fn new() -> Self {
        Dirs(std::env::temp_dir().join(format!("autoxide-mail-attach-{}", Uuid::now_v7())))
    }

    fn mail(&self) -> PathBuf {
        self.0.join("mail")
    }

    /// Nội dung mọi file `.eml` đã ghi.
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

async fn app(test: &TestDatabase, dirs: &Dirs, extra: &[(&str, &str)]) -> TestApp {
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", dirs.mail().to_str().unwrap())
        .setting("AUTOXIDE_FILES_DIR", dirs.0.join("files").to_str().unwrap());
    for (name, value) in extra {
        builder = builder.setting(name, value);
    }
    builder
        .tenant("other")
        .user("ada", ADA, &["files.upload"])
        .user("eve", 0xe7e, &["files.upload"])
        .user("reader", 0x4ead, &["mail.messages.read"])
        // Người gửi được kiểm lại lúc gửi qua bộ xác thực: test đổi quyền giữa chừng.
        .publish_users()
        .module(autoxide_mail::module())
        .module(autoxide_files::module())
        .build()
        .await
        .unwrap()
}

async fn drain(app: &TestApp) {
    for _ in 0..100 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep coming back");
}

async fn log(app: &TestApp) -> Vec<Value> {
    let answer = app.get("/api/v1/mail/messages?order=asc").token("reader").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()["data"].as_array().unwrap().clone()
}

/// Tải `content` lên bằng token `token` qua REST của `files`; trả ID file.
async fn upload(app: &TestApp, token: &str, name: &str, content: &[u8]) -> Uuid {
    let start = json!({"name": name, "content_type": "text/plain", "size": content.len()});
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

fn ada() -> Principal {
    Principal::new(Uuid::from_u128(ADA), ["files.upload".to_owned()])
}

#[tokio::test]
async fn dinh_kem_chi_file_nguoi_gui_xem_duoc() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs, &[("AUTOXIDE_MAIL_MAX_ATTACHMENT_BYTES", "64")]).await;
        let tenant = app.default_tenant();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let mine = upload(&app, "ada", "hoa-don.txt", b"invoice number 1").await;
        let theirs = upload(&app, "eve", "eve.txt", b"private notes").await;

        // Thiếu người gửi.
        let error = mailer
            .send(&tenant, Mail::new("bob@example.com", "Hi", "x").attach(mine))
            .await
            .unwrap_err();
        assert_eq!(error.fields()[0].code, "caller_required");
        // File của người khác: như không tồn tại.
        let stolen = Mail::new("bob@example.com", "Hi", "x").attach(theirs).on_behalf_of(&ada());
        let error = mailer.send(&tenant, stolen).await.unwrap_err();
        assert_eq!(error.code(), "mail.attachment_not_found");
        let missing =
            Mail::new("bob@example.com", "Hi", "x").attach(Uuid::now_v7()).on_behalf_of(&ada());
        assert_eq!(
            mailer.send(&tenant, missing).await.unwrap_err().code(),
            "mail.attachment_not_found"
        );
        // Quá tổng dung lượng.
        let big = upload(&app, "ada", "big.txt", &[b'x'; 60]).await;
        let error = mailer
            .send(
                &tenant,
                Mail::new("bob@example.com", "Hi", "x")
                    .attach(mine)
                    .attach(big)
                    .on_behalf_of(&ada()),
            )
            .await
            .unwrap_err();
        assert_eq!(error.fields()[0].code, "too_large");

        let ok = Mail::new("bob@example.com", "Hóa đơn", "Xem file đính kèm.")
            .bcc("acct@example.com")
            .attach(mine)
            .on_behalf_of(&ada());
        mailer.send(&tenant, ok).await.unwrap();
        drain(&app).await;
        let written = dirs.written();
        assert_eq!(written.len(), 2);
        for text in &written {
            assert!(text.contains("hoa-don.txt"), "{text}");
            assert!(text.contains("Content-Type: text/plain"), "{text}");
        }
    })
    .await
    .unwrap();
}

/// Quyền bị thu hồi, hay file bị xoá, khi thư còn trong hàng đợi: thư thất bại có mã, không gửi.
#[tokio::test]
async fn kiem_lai_quyen_va_file_luc_gui() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs, &[]).await;
        let tenant = app.default_tenant();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let first = upload(&app, "ada", "a.txt", b"first file").await;
        let second = upload(&app, "ada", "b.txt", b"second file").await;

        // Thu hồi `files.upload` sau khi thư vào hàng: lúc gửi người gửi không còn xem được file.
        mailer
            .send(
                &tenant,
                Mail::new("bob@example.com", "A", "x").attach(first).on_behalf_of(&ada()),
            )
            .await
            .unwrap();
        app.users().set("ada", Principal::new(Uuid::from_u128(ADA), Vec::<String>::new()));
        drain(&app).await;
        let rows = log(&app).await;
        assert_eq!(rows[0]["status"], "failed", "{rows:?}");
        assert_eq!(rows[0]["failure"], "mail.attachment_unavailable");
        assert!(dirs.written().is_empty(), "thư không được gửi");

        // Trả quyền; file bị xoá khi thư còn trong hàng đợi.
        app.users().set("ada", ada());
        mailer
            .send(
                &tenant,
                Mail::new("bob@example.com", "B", "x").attach(second).on_behalf_of(&ada()),
            )
            .await
            .unwrap();
        let deleted =
            app.delete(&format!("/api/v1/files/{second}")).token("ada").send().await.unwrap();
        assert!(deleted.status_code().is_success(), "{}", deleted.text());
        drain(&app).await;
        let rows = log(&app).await;
        assert_eq!(rows[1]["status"], "failed", "{rows:?}");
        assert_eq!(rows[1]["failure"], "mail.attachment_unavailable");
        assert!(dirs.written().is_empty());
    })
    .await
    .unwrap();
}

/// Bản chụp quyền thuộc khách khác (dù cùng người, đủ quyền ở khách đó): không đọc được file của khách này.
#[tokio::test]
async fn ban_chup_cua_khach_khac_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs, &[]).await;
        let tenant = app.default_tenant();
        let other = app.tenant("other").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let file = upload(&app, "ada", "a.txt", b"first file").await;
        let foreign = Principal::with_all_permissions(Uuid::from_u128(ADA)).in_tenant(other.id());
        let error = mailer
            .send(
                &tenant,
                Mail::new("bob@example.com", "A", "x").attach(file).on_behalf_of(&foreign),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "mail.attachment_not_found");
    })
    .await
    .unwrap();
}

/// Key của người gửi bị thu hồi khi thư còn trong hàng đợi: thư thất bại, không gửi.
#[tokio::test]
async fn key_thu_hoi_giua_chung_thi_thu_that_bai() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs, &[]).await;
        let tenant = app.default_tenant();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let file = upload(&app, "ada", "a.txt", b"first file").await;
        let key = Uuid::from_u128(0x4e7);
        let via_key = ada().via_api_key(key);
        mailer
            .send(
                &tenant,
                Mail::new("bob@example.com", "A", "x").attach(file).on_behalf_of(&via_key),
            )
            .await
            .unwrap();
        app.users().revoke(key);
        drain(&app).await;
        let rows = log(&app).await;
        assert_eq!(rows[0]["status"], "failed", "{rows:?}");
        // Mã riêng của cơ chế kiểm lại chung (`PrincipalSnapshot::recheck`), không lẫn với file hỏng.
        assert_eq!(rows[0]["failure"], "credential_revoked");
        assert!(dirs.written().is_empty(), "thư không được gửi");
    })
    .await
    .unwrap();
}

/// Tài khoản người gửi bị xoá (hay khoá) khi thư còn trong hàng đợi: thư thất bại `access_revoked`, không gửi.
#[tokio::test]
async fn xoa_tai_khoan_giua_chung_thi_thu_that_bai() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs, &[]).await;
        let tenant = app.default_tenant();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let file = upload(&app, "ada", "a.txt", b"first file").await;
        mailer
            .send(&tenant, Mail::new("bob@example.com", "A", "x").attach(file).on_behalf_of(&ada()))
            .await
            .unwrap();
        app.users().remove("ada");
        drain(&app).await;
        let rows = log(&app).await;
        assert_eq!(rows[0]["status"], "failed", "{rows:?}");
        assert_eq!(rows[0]["failure"], "access_revoked");
        assert!(dirs.written().is_empty(), "thư không được gửi");
    })
    .await
    .unwrap();
}
