//! Tách / gộp trên chương trình có mọi module (tiếp): mẫu thông báo và nhận diện thương hiệu quyết nội dung thư gửi MỌI
//! người của khách. Tách thì khách mới có bản sao; gộp thì của khách bị gộp không sang, kế hoạch nêu tên chúng.

use super::access::{account, message, pair_in};
use super::one_row::{insert, values};
use super::*;
use autoxide_notifications::api::{
    Category, Channel, Notification, NotificationKind, NotificationTemplate, Notifier, Recipient,
};

const SHIPPED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Email],
    NotificationTemplate::new("shop.shipped", "Shipped", "Your order was shipped.", "Shipped"),
);

/// Mẫu email tiếng Anh của `SHIPPED` đã xuất bản (và bản nháp) ở khách `tenant`, chủ đề `subject`.
async fn publish(database: &Database, tenant: Uuid, subject: &str) {
    let now = Timestamp::now();
    let key = || -> Vec<(&str, sea_orm::Value)> {
        vec![
            ("tenant_id", tenant.into()),
            ("kind", SHIPPED.key().into()),
            ("channel", "email".into()),
            ("locale", "en".into()),
        ]
    };
    let content = || -> Vec<(&str, sea_orm::Value)> {
        vec![
            ("subject", subject.into()),
            ("body_text", "Custom text.".into()),
            ("short", "Shipped".into()),
        ]
    };
    let draft = [key(), content(), vec![("updated_at", now.into())]].concat();
    insert(database, "notifications_template_drafts", draft).await;
    let version =
        vec![("id", Uuid::now_v7().into()), ("version", 1.into()), ("published_at", now.into())];
    insert(database, "notifications_template_versions", [key(), content(), version].concat()).await;
    let live = [key(), vec![("version", 1.into()), ("updated_at", now.into())]].concat();
    insert(database, "notifications_template_live", live).await;
}

async fn brand(database: &Database, tenant: Uuid, name: &str) {
    let row = vec![
        ("tenant_id", tenant.into()),
        ("brand_name", name.into()),
        ("primary_color", "#111111".into()),
        ("background_color", "#ffffff".into()),
        ("updated_at", Timestamp::now().into()),
    ];
    insert(database, "notifications_branding", row).await;
}

const TEMPLATES: [&str; 3] = [
    "notifications_template_drafts",
    "notifications_template_versions",
    "notifications_template_live",
];

/// Khách nhận chưa có mẫu và thương hiệu nào: sau gộp thư của người khách nhận vẫn theo mặc định, không theo mẫu của
/// khách bị gộp.
#[tokio::test]
async fn merge_brings_no_notification_template_or_branding() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let app = app_at(test, &dir).await;
        app.api::<dyn Notifier>().unwrap().declare(SHIPPED).unwrap();
        let (pair, people, _) = pair_in(app, &["lan"]).await;
        let head = account(&pair.app, "a", "head").await;
        // Thư thông báo chỉ tới hộp thư đã xác minh.
        let verify = Query::update()
            .table(Alias::new("auth_user"))
            .value(Alias::new("email_verified_at"), Timestamp::now())
            .and_where(Expr::col(Alias::new("id")).eq(head))
            .to_owned();
        pair.main.write().execute(&verify).await.unwrap();
        publish(&pair.spare, pair.n, "North template").await;
        brand(&pair.spare, pair.n, "North brand").await;
        // Tin của khách bị gộp còn chờ gom: không vào thư tổng hợp của khách nhận. Tin đã gửi là lịch sử, vẫn sang.
        for status in ["batched", "sent"] {
            let row = vec![
                ("id", Uuid::now_v7().into()),
                ("tenant_id", pair.n.into()),
                ("kind", SHIPPED.key().into()),
                ("category", "transactional".into()),
                ("channel", "email".into()),
                ("user_id", people[0].into()),
                ("locale", "en".into()),
                ("params", "{}".into()),
                ("status", status.into()),
                ("skip_reason", "".into()),
                ("attempts", 0.into()),
                ("dedupe_key", status.into()),
                ("created_at", Timestamp::now().into()),
            ];
            insert(&pair.spare, "notifications_messages", row).await;
        }
        let warnings = pair.warnings().await;
        pair.merge().await;
        let brought = values::<String>(&pair.main, "notifications_messages", "status", pair.root);
        assert_eq!(brought.await, ["sent"]);
        assert!(message(&warnings, "notifications.merge_unsent_left_out").starts_with("1 "));

        let notice = Notification::new(SHIPPED.key(), Recipient::User(head), json!({}), "one");
        let a = tenant(&pair.app, "a").await;
        pair.app.api::<dyn Notifier>().unwrap().notify(a.id(), notice).await.unwrap();
        settle(&pair.app).await;
        let mails = crate::e2e::usable::kit::mails_to(&dir.join("mail"), "head@example.com");
        assert_eq!(mails.len(), 1, "{mails:?}");
        assert!(!mails[0].contains("North"), "{}", mails[0]);
        assert!(mails[0].contains("Subject: Shipped"), "{}", mails[0]);
        for table in TEMPLATES.into_iter().chain(["notifications_branding"]) {
            assert_eq!(count(&pair.main, table, ("tenant_id", pair.root)).await, 0, "{table}");
            assert_eq!(count(&pair.spare, table, ("tenant_id", pair.n)).await, 0, "{table}");
        }
        let said = message(&warnings, "notifications.merge_templates_left_out");
        assert!(said.contains("`shop.shipped` (email, en)"), "{said}");
        message(&warnings, "notifications.merge_branding_left_out");
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

/// Tách: khách mới bắt đầu bằng bản sao mẫu của khách nguồn, khách nguồn giữ nguyên; gộp lại không đụng mẫu của khách
/// nhận.
#[tokio::test]
async fn split_copies_templates_and_a_merge_keeps_those_of_the_receiving_tenant() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = tenant(&app, "a").await;
        let (main, root) = (a.database().clone(), a.id().as_uuid());
        publish(&main, root, "Head template").await;
        let (pair, _, _) = pair_in(app, &["lan"]).await;
        for table in TEMPLATES {
            assert_eq!(count(&pair.spare, table, ("tenant_id", pair.n)).await, 1, "{table}");
            assert_eq!(count(&main, table, ("tenant_id", root)).await, 1, "{table}");
        }
        let rename = Query::update()
            .table(Alias::new("notifications_template_versions"))
            .value(Alias::new("subject"), "North template")
            .to_owned();
        pair.spare.write().execute(&rename).await.unwrap();
        pair.merge().await;
        let kept = values::<String>(&main, "notifications_template_versions", "subject", root);
        assert_eq!(kept.await, ["Head template"]);
    })
    .await
    .unwrap();
}
