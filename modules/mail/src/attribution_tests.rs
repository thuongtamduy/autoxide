//! Test gán thư bị trả về (dội, khiếu nại) về đúng khách và đúng thư khi nhiều khách gửi qua MÁY CHỦ SMTP CHUNG: mã thư
//! trong `Message-ID` mang khách (như token trong link), phản hồi không gán được thì không áp vào khách nào.

use std::path::{Path, PathBuf};

use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

use crate::api::{Feedback, FeedbackKind, MailFeedback};

const READ: &[&str] = &["mail.feedback.write", "mail.messages.read", "mail.bounces.read"];

/// Thư mục `.eml` riêng của một test, tự xoá khi xong.
struct Outbox(PathBuf);

impl Outbox {
    fn new() -> Self {
        Outbox(std::env::temp_dir().join(format!("autoxide-mail-attr-{}", uuid::Uuid::now_v7())))
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn app(test: &TestDatabase, outbox: &Outbox) -> TestApp {
    TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap())
        .setting("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "0")
        .setting("AUTOXIDE_MAIL_TENANT_PER_HOUR", "0")
        .tenant("a")
        .tenant("b")
        .user_in("a", "connector-a", 1, READ)
        .user_in("b", "reader-b", 2, READ)
        .module(crate::module())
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

/// `Message-ID` của các thư `.eml` trong `dir` (mỗi file một giá trị).
fn message_ids(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        let line = text
            .lines()
            .find(|line| line.to_ascii_lowercase().starts_with("message-id:"))
            .expect("a Message-ID header");
        found.push(line["message-id:".len()..].trim().to_owned());
    }
    found
}

fn hex(tenant: &TenantContext) -> String {
    tenant.id().as_uuid().simple().to_string()
}

#[tokio::test]
async fn message_id_mang_khach_gui() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let b = app.tenant("b").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&b, Mail::new("ada@example.com", "Hi", "Hello")).await.unwrap();
        drain(&app).await;
        let ids = message_ids(&outbox.0);
        assert_eq!(ids.len(), 1);
        assert!(ids[0].starts_with(&format!("<t{}.", hex(&b))), "{ids:?}");
    })
    .await
    .unwrap();
}

/// Khách `tenant` gửi một thư tới `to`; trả `Message-ID` của nó (thư mục `.eml` được dọn trước).
async fn send(app: &TestApp, outbox: &Outbox, tenant: &TenantContext, to: &str) -> String {
    let _ = std::fs::remove_dir_all(&outbox.0);
    let mailer = app.api::<dyn Mailer>().unwrap();
    mailer.send(tenant, Mail::new(to, "Hi", "Hello")).await.unwrap();
    drain(app).await;
    let mut ids = message_ids(&outbox.0);
    assert_eq!(ids.len(), 1, "{ids:?}");
    ids.remove(0)
}

/// Trạng thái thư (mới nhất trước) và địa chỉ đang chặn mà `who` thấy ở khách của mình, cho `email`.
async fn seen(app: &TestApp, who: &str, email: &str) -> (Vec<String>, bool) {
    let email = email.replace('@', "%40");
    let messages =
        app.get(&format!("/api/v1/mail/messages?email={email}")).token(who).send().await.unwrap();
    assert_eq!(messages.status_code(), StatusCode::OK, "{}", messages.text());
    let statuses = messages.json()["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["status"].as_str().unwrap().to_owned())
        .collect();
    let bounces =
        app.get(&format!("/api/v1/mail/bounces?email={email}")).token(who).send().await.unwrap();
    assert_eq!(bounces.status_code(), StatusCode::OK, "{}", bounces.text());
    let suppressed = bounces.json()["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| !row["suppressed_at"].is_null());
    (statuses, suppressed)
}

#[tokio::test]
async fn phan_hoi_qua_smtp_chung_gan_dung_khach_va_thu() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let feedback = app.api::<dyn MailFeedback>().unwrap();
        // Hai khách cùng gửi tới một địa chỉ qua máy chủ chung (ở đây: file), mỗi khách hai thư.
        let a_old = send(&app, &outbox, &a, "ada@example.com").await;
        let b_old = send(&app, &outbox, &b, "ada@example.com").await;
        let a_new = send(&app, &outbox, &a, "ada@example.com").await;
        let b_new = send(&app, &outbox, &b, "ada@example.com").await;
        assert!(a_old.starts_with(&format!("<t{}.", hex(&a))), "{a_old}");
        assert_ne!(a_old, a_new);

        // Bộ nối của SMTP chung không biết khách: khiếu nại về thư CŨ của B chỉ chạm đúng thư đó ở B.
        let complaint =
            Feedback::new("Ada@Example.com", FeedbackKind::Complaint).message_id(b_old.clone());
        let outcome = feedback.record_for_message(complaint).await.unwrap().expect("attributed");
        assert!(outcome.suppressed);
        assert_eq!(
            seen(&app, "reader-b", "ada@example.com").await,
            (vec!["sent".to_owned(), "complained".to_owned()], true)
        );
        assert_eq!(
            seen(&app, "connector-a", "ada@example.com").await,
            (vec!["sent".to_owned(), "sent".to_owned()], false)
        );

        // Không gán được → không áp vào khách nào.
        let a_hex = hex(&a);
        let b_raw = b_new.trim_matches(['<', '>']).split_once('.').unwrap().1.to_owned();
        let unknown = format!("<t{}.{}>", uuid::Uuid::now_v7().simple(), uuid::Uuid::now_v7());
        for (email, message_id) in [
            // Mã thư của B ghép với khách A (giả mạo / nhầm): A không có thư đó.
            ("ada@example.com", format!("<t{a_hex}.{b_raw}>")),
            // Thư có thật của A nhưng gửi tới địa chỉ khác.
            ("bob@example.com", a_new.clone()),
            // Khách không tồn tại; khách mặc định không có thư đó; dạng lạ.
            ("ada@example.com", unknown),
            ("ada@example.com", format!("<{}@example.com>", uuid::Uuid::now_v7())),
            ("ada@example.com", "<not-ours@provider.example>".to_owned()),
            ("ada@example.com", "garbage".to_owned()),
        ] {
            let report =
                Feedback::new(email, FeedbackKind::HardBounce).message_id(message_id.clone());
            assert_eq!(feedback.record_for_message(report).await.unwrap(), None, "{message_id}");
        }
        assert_eq!(
            seen(&app, "connector-a", "ada@example.com").await,
            (vec!["sent".to_owned(), "sent".to_owned()], false)
        );
        assert_eq!(seen(&app, "connector-a", "bob@example.com").await, (vec![], false));
        assert_eq!(
            seen(&app, "reader-b", "ada@example.com").await,
            (vec!["sent".to_owned(), "complained".to_owned()], true)
        );
        // Thiếu `Message-ID`: lỗi kiểm, không đoán khách.
        let error = feedback
            .record_for_message(Feedback::new("ada@example.com", FeedbackKind::Complaint))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "validation_failed");

        // REST của khách A: thư của B (dù nêu đúng tiền tố của B) là 404, không ghi gì; thư của A thì gán đúng thư đó.
        let post = |message_id: &str| {
            app.post("/api/v1/mail/feedback")
                .token("connector-a")
                .json(json!({
                    "email": "ada@example.com",
                    "kind": "hard_bounce",
                    "code": "550 5.1.1",
                    "message_id": message_id,
                }))
                .send()
        };
        // Thư của B (token nêu B): 404, không ghi gì ở đâu.
        let answer = post(&b_new).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{}", answer.text());
        assert_eq!(answer.json()["code"], json!("mail.message_not_found"));
        assert_eq!(
            seen(&app, "connector-a", "ada@example.com").await,
            (vec!["sent".to_owned(), "sent".to_owned()], false)
        );
        // Thư có thật của A: đúng thư đó đổi trạng thái, thư mới hơn giữ nguyên.
        let answer = post(&a_old).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(
            seen(&app, "connector-a", "ada@example.com").await.0,
            ["sent".to_owned(), "bounced".to_owned()]
        );
        // Mã thư của B ghép tiền tố của A: A không có thư đó → dội cứng bị bỏ qua (như thư đã dọn khỏi nhật ký), trả
        // 200 như lần dội đầu; A và B đều không đổi gì.
        let answer = post(&format!("<t{a_hex}.{b_raw}>")).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(
            seen(&app, "connector-a", "ada@example.com").await,
            (vec!["sent".to_owned(), "bounced".to_owned()], false)
        );
        assert_eq!(
            seen(&app, "reader-b", "ada@example.com").await,
            (vec!["sent".to_owned(), "complained".to_owned()], true)
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_mac_dinh_va_thu_da_don_khoi_nhat_ky() {
    use crate::messages::entity::MailMessage as Row;
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let feedback = app.api::<dyn MailFeedback>().unwrap();

        // Khách mặc định: token không tiền tố, vẫn gán đúng thư.
        let default = app.default_tenant();
        let plain = send(&app, &outbox, &default, "cy@example.com").await;
        assert!(!plain.starts_with("<t"), "{plain}");
        let report = Feedback::new("cy@example.com", FeedbackKind::Complaint).message_id(plain);
        assert!(feedback.record_for_message(report).await.unwrap().expect("attributed").suppressed);

        // Thư của A không còn dòng nhật ký (dọn theo hạn giữ): đường SMTP chung bỏ cả dội cứng lẫn khiếu nại (token
        // không có chữ ký: không gì chứng minh báo cáo thuộc A); REST của chính A vẫn ghi khiếu nại theo địa chỉ.
        let a = app.tenant("a").await.unwrap();
        let gone = send(&app, &outbox, &a, "dan@example.com").await;
        let transaction = a.db().begin_write().await.unwrap();
        transaction.delete::<Row>().exec().await.unwrap();
        transaction.commit().await.unwrap();
        for kind in [FeedbackKind::HardBounce, FeedbackKind::Complaint] {
            let report = Feedback::new("dan@example.com", kind).message_id(gone.clone());
            assert_eq!(feedback.record_for_message(report).await.unwrap(), None);
        }
        assert_eq!(seen(&app, "connector-a", "dan@example.com").await, (vec![], false));
        // Khiếu nại kèm `Message-ID` ghép khách A với một UUID bất kỳ, hay dạng UUID của hệ thống khác (rơi vào khách
        // mặc định): không ghi vào khách nào.
        let forged = format!("<t{}.{}>", hex(&a), uuid::Uuid::now_v7());
        let foreign = format!("<{}@other.example>", uuid::Uuid::now_v7());
        for message_id in [forged, foreign] {
            let report =
                Feedback::new("eve@example.com", FeedbackKind::Complaint).message_id(message_id);
            assert_eq!(feedback.record_for_message(report).await.unwrap(), None);
        }
        assert_eq!(seen(&app, "connector-a", "eve@example.com").await, (vec![], false));
        // Thư có thật của A, khiếu nại từ địa chỉ khác (chuyển tiếp): vào sổ dội của A theo địa chỉ, không đổi thư nào;
        // khách khác không bị chạm.
        let real = send(&app, &outbox, &a, "fay@example.com").await;
        let report =
            Feedback::new("fwd@example.com", FeedbackKind::Complaint).message_id(real.clone());
        assert!(feedback.record_for_message(report).await.unwrap().expect("attributed").suppressed);
        assert_eq!(seen(&app, "connector-a", "fwd@example.com").await, (vec![], true));
        assert_eq!(
            seen(&app, "connector-a", "fay@example.com").await,
            (vec!["sent".to_owned()], false)
        );
        assert_eq!(seen(&app, "reader-b", "fwd@example.com").await, (vec![], false));
        let post = |message_id: &str| {
            app.post("/api/v1/mail/feedback")
                .token("connector-a")
                .json(json!({ "email": "dan@example.com", "kind": "complaint", "message_id": message_id }))
                .send()
        };
        let answer = post(&gone).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(seen(&app, "connector-a", "dan@example.com").await, (vec![], true));

        // `message_id` không phải dạng `Message-ID`: lỗi đầu vào, không phải "không thấy thư".
        for bad in ["", "no-at-sign"] {
            let answer = post(bad).await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", answer.text());
        }
    })
    .await
    .unwrap();
}

/// Dội cứng nêu thư của chính khách mà không thấy bản thư tới địa chỉ được báo (thư thường gửi địa chỉ khác, hay dòng
/// đã dọn): bỏ qua, không vào sổ dội theo địa chỉ — trả như lần dội cứng đầu (hạn mặc định 3 lần: chưa chặn). Khiếu nại
/// như vậy vào sổ dội nhưng không đổi trạng thái thư nào.
#[tokio::test]
async fn doi_cung_neu_thu_khong_khop_dia_chi_thi_bo_qua() {
    use crate::messages::entity::MailMessage as Row;
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let a = app.tenant("a").await.unwrap();
        let bounce = |email: &'static str, message_id: String| {
            app.post("/api/v1/mail/feedback")
                .token("connector-a")
                .json(json!({ "email": email, "kind": "hard_bounce", "message_id": message_id }))
                .send()
        };
        let listed = async |email: &str| {
            let email = email.replace('@', "%40");
            let answer = app
                .get(&format!("/api/v1/mail/bounces?email={email}"))
                .token("connector-a")
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            answer.json()["data"].as_array().unwrap().len()
        };

        // Thư thường tới eve, dội báo về ở địa chỉ khác (chuyển tiếp): không ghi gì cho địa chỉ đó.
        let sent = send(&app, &outbox, &a, "eve@example.com").await;
        let answer = bounce("fwd@example.com", sent.clone()).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(answer.json()["data"]["suppressed"], false);
        assert_eq!(listed("fwd@example.com").await, 0);
        assert_eq!(listed("eve@example.com").await, 0);

        // Khiếu nại nêu thư không khớp địa chỉ: vào sổ dội của địa chỉ (chặn ngay) nhưng không đổi trạng thái thư nào —
        // không gắn vào "thư gần nhất tới địa chỉ".
        send(&app, &outbox, &a, "gil@example.com").await;
        let answer = app
            .post("/api/v1/mail/feedback")
            .token("connector-a")
            .json(json!({ "email": "gil@example.com", "kind": "complaint", "message_id": sent.clone() }))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(
            seen(&app, "connector-a", "gil@example.com").await,
            (vec!["sent".to_owned()], true)
        );

        // Dòng nhật ký đã dọn: dội cứng cũng bỏ qua, trả y như trên.
        let transaction = a.db().begin_write().await.unwrap();
        transaction.delete::<Row>().exec().await.unwrap();
        transaction.commit().await.unwrap();
        let answer = bounce("eve@example.com", sent).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(answer.json()["data"]["suppressed"], false);
        assert_eq!(listed("eve@example.com").await, 0);
    })
    .await
    .unwrap();
}

/// Gói giả: `locked` → khách chỉ đọc.
#[derive(Default)]
struct Plan {
    locked: std::sync::atomic::AtomicBool,
}

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::entitlement::Entitlements for Plan {
    async fn snapshot(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
    ) -> Result<
        std::sync::Arc<autoxide_kernel::unstable::entitlement::TenantEntitlements>,
        autoxide_kernel::error::Error,
    > {
        let mut plan = autoxide_kernel::unstable::entitlement::TenantEntitlements::default();
        if self.locked.load(std::sync::atomic::Ordering::SeqCst) {
            plan.access = autoxide_kernel::unstable::entitlement::TenantAccess::ReadOnly;
        }
        Ok(std::sync::Arc::new(plan))
    }

    async fn reserve(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: i64,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }

    async fn confirm(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }

    async fn release(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }

    async fn record_usage(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: i64,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }
}

#[tokio::test]
async fn khach_chi_doc_khong_nhan_phan_hoi_qua_smtp_chung() {
    use std::sync::atomic::Ordering;
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let plan = std::sync::Arc::new(Plan::default());
        let provider: std::sync::Arc<dyn autoxide_kernel::unstable::entitlement::Entitlements> =
            plan.clone();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap())
            .setting("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "0")
            .setting("AUTOXIDE_MAIL_TENANT_PER_HOUR", "0")
            .tenant("a")
            .user_in("a", "connector-a", 1, READ)
            .provide::<dyn autoxide_kernel::unstable::entitlement::Entitlements>(provider)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let a = app.tenant("a").await.unwrap();
        let feedback = app.api::<dyn MailFeedback>().unwrap();
        let sent = send(&app, &outbox, &a, "ada@example.com").await;
        let report =
            || Feedback::new("ada@example.com", FeedbackKind::Complaint).message_id(sent.clone());
        // Chỉ đọc: không ghi, như không gán được.
        plan.locked.store(true, Ordering::SeqCst);
        assert_eq!(feedback.record_for_message(report()).await.unwrap(), None);
        assert_eq!(
            seen(&app, "connector-a", "ada@example.com").await,
            (vec!["sent".to_owned()], false)
        );
        // Ghi được lại: phản hồi gán đúng thư.
        plan.locked.store(false, Ordering::SeqCst);
        assert!(
            feedback.record_for_message(report()).await.unwrap().expect("attributed").suppressed
        );
        // Hoa / thường của token không đổi kết quả.
        let upper = sent.to_ascii_uppercase();
        let report = Feedback::new("ada@example.com", FeedbackKind::Complaint).message_id(upper);
        assert!(feedback.record_for_message(report).await.unwrap().is_some());
    })
    .await
    .unwrap();
}
