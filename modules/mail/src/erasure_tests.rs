//! Xoá dữ liệu mail khi tài khoản bị xoá (`auth.user_deleted`): thư và dòng sổ dội gắn tài khoản (`Mail::to_user`) bị
//! xoá, lời từ chối nhận thư (khiếu nại) giữ lại nhưng bỏ liên kết, dữ liệu người khác và thư không gắn tài khoản giữ
//! nguyên; khách khác cùng mã tài khoản không bị đụng; nhận lại event không đổi gì; module tắt (chế độ nghỉ) vẫn xoá
//! qua dispatcher thật. Cả SQLite và Postgres.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _, EventInfo};
use autoxide_kernel::mail::{Mail, Mailer};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::module::Modules;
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
            .tenant("two")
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
        // Khách khác, cùng mã tài khoản (mã người dùng chỉ duy nhất trong một khách).
        let two = app.tenant("two").await.unwrap();
        mailer.send(&two, Mail::new("ada@example.com", "Hi", "Two").to_user(ADA)).await.unwrap();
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
        feedback
            .record(&two, Feedback::new("ada@example.com", FeedbackKind::HardBounce))
            .await
            .unwrap();
        let linked = |tenant: &autoxide_kernel::tenancy::TenantContext, user: Uuid| {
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
        assert_eq!(linked(&tenant, ADA).await, (2, 2));
        assert_eq!(linked(&tenant, BOB).await, (1, 1));
        assert_eq!(linked(&two, ADA).await, (1, 1));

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
        assert_eq!(app.people_with_data(&tenant).await.unwrap(), [ADA, BOB]);
        crate::erasure::ForgetUser.handle(&deleted).await.unwrap();
        crate::erasure::ForgetUser.handle(&deleted).await.unwrap();

        // Khiếu nại của Ada còn đó nhưng không còn gắn với Ada: lượt quét không tìm ra Ada nữa.
        assert_eq!(app.people_with_data(&tenant).await.unwrap(), [BOB]);
        assert_eq!(app.people_with_data(&two).await.unwrap(), [ADA]);
        assert_eq!(linked(&tenant, ADA).await, (0, 0));
        assert_eq!(linked(&tenant, BOB).await, (1, 1));
        // Khách khác giữ nguyên dữ liệu của tài khoản trùng mã.
        assert_eq!(linked(&two, ADA).await, (1, 1));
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

/// Module quản lý tài khoản giả: phát `auth.user_deleted` qua outbox thật để dispatcher giao.
struct Accounts(Arc<Mutex<Option<autoxide_kernel::event::Outbox>>>);

#[derive(serde::Serialize)]
struct UserDeleted {
    before: Value,
}

impl autoxide_kernel::event::Event for UserDeleted {
    const NAME: &'static str = autoxide_kernel::privacy::USER_DELETED;
}

impl Module for Accounts {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
        Manifest::new("auth", "")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_events",
                    |plan| helper_tables(plan, "auth", &[HelperTable::Events]),
                    |plan| drop_helper_tables(plan, "auth", &[HelperTable::Events]),
                )]
            })
            .events([EventInfo::new(
                autoxide_kernel::privacy::USER_DELETED,
                "An account was deleted.",
            )])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel::<autoxide_kernel::event::Outbox>()?);
        Ok(())
    }
}

/// Module tắt (không cấu hình gì của mail) vẫn xoá dữ liệu khi tài khoản bị xoá: event đi qua dispatcher thật, dòng
/// của người đó bị xoá, của người khác giữ nguyên.
#[tokio::test]
async fn module_tat_van_xoa_du_lieu_khi_xoa_tai_khoan() {
    TestDatabase::run(async |test| {
        let accounts = Arc::new(Mutex::new(None));
        let app = TestApp::builder(test)
            .module(Accounts(accounts.clone()))
            .module_turned_off(crate::module())
            .build()
            .await
            .unwrap();
        assert!(app.modules().user_deleted_receivers().contains(&"mail"));
        // Bảng của mail còn từ hồi module chạy.
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let at = Timestamp::now();
        let transaction = tenant.db().begin_write().await.unwrap();
        for (user, address) in [(ADA, "ada@example.com"), (BOB, "bob@example.com")] {
            let message = MailMessage {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                recipient: crate::messages::mask(address),
                recipient_hash: address.to_owned(),
                template: None,
                status: "sent".to_owned(),
                provider_code: None,
                copy: "to".to_owned(),
                failure: None,
                created_at: at,
                updated_at: at,
                sent_at: Some(at),
                user_id: Some(user),
                message_id: None,
            };
            transaction.insert(message).exec().await.unwrap();
            let bounce = MailBounce {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                address: address.to_owned(),
                hard_count: 1,
                strikes: 1,
                last_strike_at: Some(at),
                last_code: "550 5.1.1".to_owned(),
                first_at: at,
                last_at: at,
                suppressed_at: None,
                suppressed_reason: None,
                complaint_count: 0,
                last_complaint_at: None,
                skipped_count: 0,
                last_skipped_at: None,
                last_skipped_source: None,
                released_at: None,
                released_by: None,
                updated_at: at,
                user_id: Some(user),
            };
            transaction.insert(bounce).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();

        let outbox = accounts.lock().unwrap().clone().unwrap();
        let event = UserDeleted { before: json!({"id": ADA}) };
        let transaction = tenant.db().begin_write().await.unwrap();
        outbox.record(&transaction, &tenant, Actor::system(), None, &event).await.unwrap();
        transaction.commit().await.unwrap();
        app.modules().dispatcher().unwrap().run_once().await.unwrap();

        let read = tenant.db().read();
        let messages = read.find::<MailMessage>().all().await.unwrap();
        assert_eq!(messages.iter().map(|row| row.user_id).collect::<Vec<_>>(), [Some(BOB)]);
        let bounces = read.find::<MailBounce>().all().await.unwrap();
        assert_eq!(bounces.iter().map(|row| row.user_id).collect::<Vec<_>>(), [Some(BOB)]);
    })
    .await
    .unwrap();
}
