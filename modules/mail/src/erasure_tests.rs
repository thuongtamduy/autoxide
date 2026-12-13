//! Xoá dữ liệu mail khi tài khoản bị xoá (`auth.user_deleted`): thư và dòng sổ dội gắn tài khoản (`Mail::to_user`) bị
//! xoá, lời từ chối nhận thư (khiếu nại) giữ lại nhưng bỏ liên kết, dữ liệu người khác và thư không gắn tài khoản giữ
//! nguyên; nhận lại event không đổi gì; module tắt vẫn nghe event. Cả SQLite và Postgres.

use std::path::PathBuf;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Feedback, FeedbackKind, MailFeedback};
use crate::bounces::entity::MailBounce;
use crate::messages::entity::MailMessage;

const ADA: Uuid = Uuid::from_u128(0xada);
const BOB: Uuid = Uuid::from_u128(0xb0b);

/// Thư mục `.eml` riêng của một test, tự xoá khi xong.
struct Outbox(PathBuf);

impl Drop for Outbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn drain(app: &TestApp) {
    for _ in 0..100 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep coming back");
}

#[tokio::test]
async fn xoa_tai_khoan_xoa_thu_va_so_doi_gan_tai_khoan() {
    TestDatabase::run(async |test| {
        let outbox =
            Outbox(std::env::temp_dir().join(format!("autoxide-mail-erase-{}", Uuid::now_v7())));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let mailer = app.api::<dyn Mailer>().unwrap();
        // Thư không gắn tài khoản tới địa chỉ của Ada (gửi trước), rồi các thư bên gửi nêu tài khoản.
        mailer.send(&tenant, Mail::new("ada@example.com", "Hi", "Hello")).await.unwrap();
        mailer
            .send(&tenant, Mail::new("ada-old@example.com", "Hi", "Old").to_user(ADA))
            .await
            .unwrap();
        mailer
            .send(
                &tenant,
                Mail::new("ada@example.com", "Hi", "New").cc("carol@example.com").to_user(ADA),
            )
            .await
            .unwrap();
        mailer.send(&tenant, Mail::new("bob@example.com", "Hi", "Bob").to_user(BOB)).await.unwrap();
        drain(&app).await;
        // Bản cc tới người khác không gắn tài khoản của `to`.
        let carol = tenant
            .db()
            .read()
            .find::<MailMessage>()
            .filter(MailMessage::RECIPIENT.eq(crate::messages::mask("carol@example.com")))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(carol.user_id, None);

        // Nhà cung cấp báo dội / khiếu nại: dòng sổ dội gắn tài khoản của thư gần nhất tới địa chỉ đó.
        let feedback = app.api::<dyn MailFeedback>().unwrap();
        for (email, kind) in [
            ("ada-old@example.com", FeedbackKind::HardBounce),
            ("ada@example.com", FeedbackKind::Complaint),
            ("bob@example.com", FeedbackKind::HardBounce),
        ] {
            feedback.record(&tenant, Feedback::new(email, kind)).await.unwrap();
        }
        let linked = |user: Uuid| {
            let tenant = tenant.clone();
            async move {
                let read = tenant.db().read();
                let messages = read
                    .find::<MailMessage>()
                    .filter(MailMessage::USER_ID.eq(Some(user)))
                    .count()
                    .await
                    .unwrap();
                let bounces = read
                    .find::<MailBounce>()
                    .filter(MailBounce::USER_ID.eq(Some(user)))
                    .count()
                    .await
                    .unwrap();
                (messages, bounces)
            }
        };
        assert_eq!(linked(ADA).await, (2, 2));
        assert_eq!(linked(BOB).await, (1, 1));

        // Bản xuất (chương trình không có module tài khoản): thư và sổ dội gắn tài khoản, kể cả địa chỉ cũ.
        let data = app.modules().personal_data().export(&tenant, ADA).await.unwrap();
        assert_eq!(data["mail"]["messages"].as_array().unwrap().len(), 2, "{data:?}");
        let mut addresses: Vec<&str> = data["mail"]["bounces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["address"].as_str().unwrap())
            .collect();
        addresses.sort_unstable();
        assert_eq!(addresses, ["ada-old@example.com", "ada@example.com"]);

        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": ADA}}),
        );
        crate::erasure::ForgetUser.handle(&deleted).await.unwrap();
        crate::erasure::ForgetUser.handle(&deleted).await.unwrap();

        assert_eq!(linked(ADA).await, (0, 0));
        assert_eq!(linked(BOB).await, (1, 1));
        let read = tenant.db().read();
        let bounces = read.find::<MailBounce>().order_asc(MailBounce::ADDRESS).all().await.unwrap();
        let left: Vec<(&str, Option<&str>)> = bounces
            .iter()
            .map(|row| (row.address.as_str(), row.suppressed_reason.as_deref()))
            .collect();
        // Dội cứng của địa chỉ cũ: xoá. Khiếu nại (lời từ chối nhận thư): giữ, không còn gắn tài khoản.
        assert_eq!(left, [("ada@example.com", Some("complaint")), ("bob@example.com", None)]);
        // Còn: thư không gắn tài khoản tới ada@, bản cc tới Carol, thư của Bob.
        assert_eq!(read.find::<MailMessage>().count().await.unwrap(), 3);
        let after = app.modules().personal_data().export(&tenant, ADA).await.unwrap();
        assert_eq!(after["mail"], Value::Null);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn module_tat_van_nghe_xoa_tai_khoan() {
    TestDatabase::run(async |test| {
        let off = TestApp::builder(test).module_turned_off(crate::module()).build().await.unwrap();
        assert!(off.modules().user_deleted_receivers().contains(&"mail"));
        let on = TestApp::builder(test).module(crate::module()).build().await.unwrap();
        assert!(on.modules().user_deleted_receivers().contains(&"mail"));
    })
    .await
    .unwrap();
}
