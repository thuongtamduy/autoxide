//! Thư đã gửi trước khi tách / gộp: link huỷ nhận (`List-Unsubscribe`) vẫn tắt được thư, ở mọi khách còn giữ tài khoản đó;
//! thứ một người đã tắt đi cùng tài khoản; thư gửi sau lúc tách chỉ tắt ở khách gửi.

use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::OrgId;
use autoxide_notifications::api::{
    Category, Channel, Notification, NotificationKind, NotificationTemplate, Notifier, Recipient,
};

use super::*;
use crate::e2e::usable::kit::mails_to;

const fn text(key: &'static str) -> NotificationTemplate {
    NotificationTemplate::new(key, "News", "News for you.", "News")
}

const NEWS: NotificationKind =
    NotificationKind::new(Category::Transactional, &[Channel::Email], text("bulletin.news"));
const OFFERS: NotificationKind =
    NotificationKind::new(Category::Transactional, &[Channel::Email], text("bulletin.offers"));

#[derive(Clone, Default)]
struct Bulletin(Arc<Mutex<Option<Arc<dyn Notifier>>>>);

impl Module for Bulletin {
    fn manifest(&self) -> Manifest {
        Manifest::new("bulletin", "Test module: news by email.")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let notifier = context.require::<dyn Notifier>()?;
        notifier.declare(NEWS)?;
        notifier.declare(OFFERS)?;
        *self.0.lock().unwrap() = Some(notifier);
        Ok(())
    }
}

struct Mails {
    app: TestApp,
    dir: std::path::PathBuf,
    bulletin: Bulletin,
    lan: Uuid,
}

impl Mails {
    /// Gửi tin `kind` tới `lan` từ khách `slug`; trả đường dẫn huỷ nhận trong thư, `None` khi không có thư nào tới.
    async fn send(&self, slug: &str, kind: &NotificationKind, key: &str) -> Option<String> {
        let before = mails_to(&self.dir.join("mail"), "lan@example.com").len();
        let tenant = tenant(&self.app, slug).await.id();
        let notifier = self.bulletin.0.lock().unwrap().clone().unwrap();
        let recipient = Recipient::User(self.lan);
        let news = Notification::new(kind.key(), recipient, json!({}), key);
        notifier.notify(tenant, news).await.unwrap();
        settle(&self.app).await;
        let mails = mails_to(&self.dir.join("mail"), "lan@example.com");
        let mail = mails.get(before)?.replace("\r\n ", "").replace("\r\n\t", "");
        let start = mail.find("/api/v1/notifications/public/unsubscribe/").unwrap();
        let path = mail[start..].split('>').next().unwrap();
        Some(path.chars().filter(|c| !c.is_whitespace()).collect())
    }

    async fn refuse(&self, path: &str) -> u16 {
        let answer = self
            .app
            .post(path)
            .header("content-type", "application/x-www-form-urlencoded")
            .bytes("List-Unsubscribe=One-Click")
            .unchecked()
            .send()
            .await
            .unwrap();
        settle(&self.app).await;
        answer.status_code().as_u16()
    }
}

#[tokio::test]
async fn an_unsubscribe_link_outlives_a_split_and_a_merge() {
    TestDatabase::run(async |test| {
        test.clock().set(Timestamp::from_utc(2030, 1, 1, 8, 0, 0).unwrap());
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let bulletin = Bulletin::default();
        let builder = builder_at(test, &dir, &["spare"])
            .setting("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.example.com")
            .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123");
        let builder = with_modules(builder).boxed_module(Box::new(bulletin.clone()));
        let app = builder.build().await.unwrap();
        app.skip_relocation_wait().unwrap();
        // `lan` có vai trò ở nhánh nên có tài khoản ở cả hai khách sau khi tách.
        let north = super::settings::branch(&app).await;
        let lan = super::access::account(&app, "a", "lan").await;
        let a = tenant(&app, "a").await;
        let verified = Query::update()
            .table(Alias::new("auth_user"))
            .value(Alias::new("email_verified_at"), Timestamp::now())
            .and_where(Expr::col(Alias::new("id")).eq(lan))
            .to_owned();
        a.database().write().execute(&verified).await.unwrap();
        let root = a.id().as_uuid();
        let clerk = super::access::role(a.database(), root, "Clerk", &[("notes.read", "subtree")]);
        super::access::member(a.database(), root, lan, clerk.await, north.as_uuid()).await;
        let mails = Mails { app, dir, bulletin, lan };

        let old_news = mails.send("a", &NEWS, "n1").await.unwrap();
        let old_offers = mails.send("a", &OFFERS, "o1").await.unwrap();
        // Từ chối trước lúc tách: đi cùng tài khoản.
        assert_eq!(mails.refuse(&old_offers).await, 204);
        test.clock().advance(autoxide_kernel::time::Duration::from_hours(1));
        mails.app.split_tenant("a", north, "a-north", "spare").await.unwrap();
        test.clock().advance(autoxide_kernel::time::Duration::from_hours(1));
        assert_eq!(mails.send("a-north", &OFFERS, "o2").await, None);
        assert!(mails.send("a-north", &NEWS, "n2").await.is_some());

        // Thư gửi SAU lúc tách: chỉ tắt ở khách gửi.
        let new_news = mails.send("a", &NEWS, "n3").await.unwrap();
        assert_eq!(mails.refuse(&new_news).await, 204);
        assert_eq!(mails.send("a", &NEWS, "n4").await, None);
        let north_news = mails.send("a-north", &NEWS, "n4-north").await.unwrap();
        // Thư gửi trước lúc tách, khi một trong hai khách tạm không phục vụ: không nói "xong", hộp thư gửi lại sau.
        let status = async |status: &str| {
            let update = Query::update()
                .table(Alias::new("kernel_tenants"))
                .value(Alias::new("status"), status)
                .and_where(Expr::col(Alias::new("id")).eq(north.as_uuid()))
                .to_owned();
            mails.app.database().write().execute(&update).await.unwrap();
            mails.app.registry().invalidate(TenantId::from_uuid(north.as_uuid()));
        };
        status("maintenance").await;
        assert_eq!(mails.refuse(&old_news).await, 503);
        status("active").await;
        // Khách phục vụ lại: tắt ở cả hai.
        assert_eq!(mails.refuse(&old_news).await, 204);
        assert_eq!(mails.send("a-north", &NEWS, "n5").await, None);
        // Sửa phần thô thì hỏng.
        let (kept, last) = old_news.split_at(old_news.len() - 1);
        let other = if last == "0" { "1" } else { "0" };
        assert_eq!(mails.refuse(&format!("{kept}{other}")).await, 400);

        // Gộp ngược: thư của khách đã gộp vẫn huỷ được, ở khách nhận.
        let clear = Query::delete().from_table(Alias::new("notifications_preferences")).to_owned();
        a.database().write().execute(&clear).await.unwrap();
        let spare = tenant(&mails.app, "a-north").await.database().clone();
        spare.write().execute(&clear).await.unwrap();
        // Hai khách cùng có một lựa chọn: tắt sau ở khách bị gộp thì còn hiệu lực, bật lại sau ở khách nhận cũng vậy.
        let now = Timestamp::now();
        let earlier = now - autoxide_kernel::time::Duration::from_hours(1);
        for (database, tenant, enabled, target, at) in [
            (a.database(), root, true, "kind:later", earlier),
            (&spare, north.as_uuid(), false, "kind:later", now),
            (a.database(), root, true, "kind:again", now),
            (&spare, north.as_uuid(), false, "kind:again", earlier),
        ] {
            let row = vec![
                ("tenant_id", tenant.into()),
                ("user_id", lan.into()),
                ("target", target.into()),
                ("channel", "email".into()),
                ("enabled", enabled.into()),
                ("updated_at", at.into()),
            ];
            super::one_row::insert(database, "notifications_preferences", row).await;
        }
        mails.app.merge_tenant("a-north", "a", OrgId::from_uuid(root)).await.unwrap();
        mails.app.registry().invalidate(TenantId::from_uuid(north.as_uuid()));
        let on = Query::select()
            .column(Alias::new("target"))
            .from(Alias::new("notifications_preferences"))
            .and_where(Expr::col(Alias::new("enabled")).eq(true))
            .to_owned();
        let on = a.database().write().query_all(&on).await.unwrap();
        let on: Vec<String> = on.iter().map(|row| row.try_get("", "target").unwrap()).collect();
        assert_eq!(on, ["kind:again"]);
        assert!(mails.send("a", &NEWS, "n6").await.is_some());
        assert_eq!(mails.refuse(&north_news).await, 204);
        assert_eq!(mails.send("a", &NEWS, "n7").await, None);
    })
    .await
    .unwrap();
}
