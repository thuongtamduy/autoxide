//! Danh sách, nhập, xuất / xoá theo email, dọn dẹp, bài mới, tài khoản bị xoá.

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::privacy::{PersonalData, USER_DELETED};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::resource::{Resource, ResourceResolver};
use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use super::{
    campaign, count_events, drain, emails, events, import, list, subscribe, subscribers,
    subscriptions,
};
use crate::audience::lists::{ListInput, NewPosts};
use crate::audience::subscribers::{ImportInput, ImportPerson, SubscriberChange};
use crate::campaigns::new_posts::{ENTRY_PUBLISHED, NewPostHandler};
use crate::campaigns::{Action, CampaignFilter, CampaignStatus};
use crate::testing::{admin, config, service, user};
use crate::text::{Locale, Localized};

fn page() -> PageRequest {
    PageRequest::first(50, Order::Asc)
}

#[tokio::test]
async fn danh_sach_tao_sua_xoa() {
    TestDatabase::run(async |test| {
        let h = service(test, config()).await;
        let weekly = list(&h, "weekly", true).await;
        assert!(weekly.row.public && weekly.row.double_opt_in);
        assert_eq!(weekly.new_posts(), NewPosts::Off);
        let again = ListInput {
            key: Some("weekly".to_owned()),
            name: Some(Localized { en: Some("Again".to_owned()), vi: None }),
            ..ListInput::default()
        };
        assert_eq!(
            h.service.create_list(&h.tenant, &admin(), again).await.unwrap_err().code(),
            "newsletter.list_key_taken"
        );
        let bad = ListInput {
            key: Some("Bad Key".to_owned()),
            name: Some(Localized::default()),
            ..ListInput::default()
        };
        let error = h.service.create_list(&h.tenant, &admin(), bad).await.unwrap_err();
        assert_eq!(error.fields().len(), 2, "{error:?}");
        assert_eq!(
            h.service
                .create_list(&h.tenant, &user(&["read"]), ListInput::default())
                .await
                .unwrap_err()
                .code(),
            "permission_denied"
        );

        let change = ListInput {
            new_posts: Some(NewPosts::Draft),
            new_post_locale: Some(Some(Locale::Vi)),
            ..ListInput::default()
        };
        let changed = h
            .service
            .update_list(&h.tenant, &admin(), weekly.row.id, change, Some(weekly.row.updated_at))
            .await
            .unwrap();
        assert_eq!(
            (changed.new_posts(), changed.new_post_locale()),
            (NewPosts::Draft, Some(Locale::Vi))
        );
        assert_eq!(
            h.service
                .update_list(
                    &h.tenant,
                    &admin(),
                    weekly.row.id,
                    ListInput::default(),
                    Some(weekly.row.updated_at)
                )
                .await
                .unwrap_err()
                .code(),
            "precondition_failed"
        );
        import(&h, weekly.row.id, &emails("reader", 2)).await;
        let counts = h.service.subscription_counts(&h.tenant, &[weekly.row.id]).await.unwrap();
        assert_eq!(counts[&weekly.row.id].confirmed, 2);

        // Còn chiến dịch nháp: không xoá được; xoá nháp rồi xoá danh sách (kèm đăng ký).
        let draft = campaign(&h, weekly.row.id, false).await;
        assert_eq!(
            h.service
                .delete_list(&h.tenant, &admin(), weekly.row.id, None)
                .await
                .unwrap_err()
                .code(),
            "newsletter.list_in_use"
        );
        h.service
            .delete_campaign(&h.tenant, &admin(), draft.row.id, Some(draft.row.updated_at))
            .await
            .unwrap();
        h.service.delete_list(&h.tenant, &admin(), weekly.row.id, None).await.unwrap();
        assert!(subscriptions(&h.database).await.is_empty());
        assert_eq!(
            h.service.get_list(&h.tenant, &admin(), weekly.row.id).await.unwrap_err().code(),
            "newsletter.list_not_found"
        );
    })
    .await
    .unwrap();
}

/// Nhập: bắt buộc nguồn đồng ý, báo mọi lỗi một lần, không đăng ký lại người đã huỷ.
#[tokio::test]
async fn nhap_nguoi_dang_ky() {
    TestDatabase::run(async |test| {
        let h = service(test, config()).await;
        let weekly = list(&h, "weekly", true).await;
        let bad = ImportInput {
            people: vec![
                ImportPerson { email: "ok@example.com".to_owned(), ..ImportPerson::default() },
                ImportPerson { email: "nope".to_owned(), ..ImportPerson::default() },
            ],
            list_ids: vec![weekly.row.id, Uuid::now_v7()],
            ..ImportInput::default()
        };
        let error = h.service.import_subscribers(&h.tenant, &admin(), bad).await.unwrap_err();
        let mut fields: Vec<&str> =
            error.fields().iter().map(|field| field.field.as_str()).collect();
        fields.sort_unstable();
        assert_eq!(fields, ["consent_source", "list_ids[1]", "subscribers[1].email"]);

        import(&h, weekly.row.id, &["ada@example.com".to_owned(), "bob@example.com".to_owned()])
            .await;
        let ada = h
            .service
            .list_subscribers(
                &h.tenant,
                &admin(),
                &crate::audience::subscribers::SubscriberFilter {
                    email: Some("ADA@".to_owned()),
                    ..Default::default()
                },
                &page(),
            )
            .await
            .unwrap()
            .data
            .remove(0);
        assert_eq!(ada.subscriptions[0].consent.as_ref().unwrap()["source"], "test");
        let change = SubscriberChange {
            unsubscribe_list_ids: vec![weekly.row.id],
            ..SubscriberChange::default()
        };
        h.service
            .update_subscriber(&h.tenant, &admin(), ada.row.id, change, Some(ada.row.updated_at))
            .await
            .unwrap();
        let input = ImportInput {
            people: vec![
                ImportPerson {
                    email: "ada@example.com".to_owned(),
                    name: Some("Ada".to_owned()),
                    ..ImportPerson::default()
                },
                ImportPerson { email: "bob@example.com".to_owned(), ..ImportPerson::default() },
                ImportPerson {
                    email: "cy@example.com".to_owned(),
                    locale: Some(Locale::Vi),
                    ..ImportPerson::default()
                },
            ],
            list_ids: vec![weekly.row.id],
            consent_source: Some("event-2026".to_owned()),
            ..ImportInput::default()
        };
        let report = h.service.import_subscribers(&h.tenant, &admin(), input).await.unwrap();
        assert_eq!(
            (report.created, report.subscribed, report.unchanged, report.kept_unsubscribed),
            (1, 1, 1, 1)
        );
        let ada = h.service.get_subscriber(&h.tenant, &admin(), ada.row.id).await.unwrap();
        assert_eq!(
            (ada.row.name.as_deref(), ada.subscriptions[0].row.status.as_str()),
            (Some("Ada"), "unsubscribed")
        );
        let filter = crate::audience::subscribers::SubscriberFilter {
            list_id: Some(weekly.row.id),
            status: Some(crate::audience::subscribers::SubscriptionStatus::Confirmed),
            ..Default::default()
        };
        assert_eq!(
            h.service
                .list_subscribers(&h.tenant, &admin(), &filter, &page())
                .await
                .unwrap()
                .data
                .len(),
            2
        );
    })
    .await
    .unwrap();
}

/// Xuất / xoá theo email; dòng của danh sách chặn được giữ; event không có email.
#[tokio::test]
async fn xuat_va_xoa_theo_email() {
    TestDatabase::run(async |test| {
        let h = service(test, config()).await;
        let weekly = list(&h, "weekly", true).await;
        import(&h, weekly.row.id, &["ada@example.com".to_owned()]).await;
        let draft = campaign(&h, weekly.row.id, false).await;
        super::send(&h, draft.row.id).await;
        drain(&h).await;
        h.service.add_suppression(&h.tenant, &admin(), "ADA@example.com", None).await.unwrap();

        let data = h.service.email_data(&h.tenant, &admin(), "Ada@Example.com").await.unwrap();
        assert_eq!(data.subscriber.as_ref().unwrap().subscriptions.len(), 1);
        assert_eq!(data.deliveries.len(), 1);
        assert_eq!(data.suppression.as_ref().unwrap().reason, "manual");
        assert_eq!(
            h.service
                .email_data(&h.tenant, &user(&["read"]), "ada@example.com")
                .await
                .unwrap_err()
                .code(),
            "permission_denied"
        );
        assert_eq!(
            h.service.email_data(&h.tenant, &admin(), "nope").await.unwrap_err().code(),
            "validation_failed"
        );

        assert!(h.service.erase_email(&h.tenant, &admin(), "ada@example.com").await.unwrap());
        assert!(!h.service.erase_email(&h.tenant, &admin(), "ada@example.com").await.unwrap());
        let after = h.service.email_data(&h.tenant, &admin(), "ada@example.com").await.unwrap();
        assert!(after.subscriber.is_none() && after.deliveries.is_empty());
        assert!(after.suppression.is_some(), "the suppression is kept");
        assert_eq!(count_events(&h.database, "newsletter.subscriber_erased").await, 1);
        for (name, payload) in events(&h.database).await {
            assert!(!payload.contains("ada@"), "{name}: {payload}");
        }
    })
    .await
    .unwrap();
}

/// Dọn dẹp: đăng ký chưa xác nhận quá hạn và người chỉ có nó bị xoá; chạy lại không lỗi.
#[tokio::test]
async fn don_dang_ky_chua_xac_nhan() {
    TestDatabase::run(async |test| {
        let h = service(test, config()).await;
        let weekly = list(&h, "weekly", true).await;
        subscribe(&h, "ada@example.com", &["weekly"], "203.0.113.9").await.unwrap();
        import(&h, weekly.row.id, &["bob@example.com".to_owned()]).await;
        let all = || autoxide_testkit::all_tenants(&h.database);
        assert_eq!(h.service.cleanup(all(), Timestamp::now()).await.unwrap().subscriptions, 0);
        let later = Timestamp::now() + Duration::from_hours(24 * 31);
        let cleaned = h.service.cleanup(all(), later).await.unwrap();
        assert_eq!((cleaned.subscriptions, cleaned.subscribers), (1, 1));
        assert_eq!(subscribers(&h.database).await, 1);
        assert_eq!(
            h.service.cleanup(all(), later).await.unwrap(),
            crate::retention::Cleaned::default()
        );
    })
    .await
    .unwrap();
}

/// Người đã huỷ: người lạ gửi lại form đăng ký bằng email đó (không cần chứng minh gì) không được xoá dấu huỷ —
/// nhập danh sách sau đó vẫn giữ "đã huỷ", và hết hạn chờ xác nhận thì về lại "đã huỷ", không bị xoá mất.
#[tokio::test]
async fn dang_ky_lai_chua_xac_nhan_khong_xoa_dau_huy() {
    TestDatabase::run(async |test| {
        let h = service(test, config()).await;
        let weekly = list(&h, "weekly", false).await;
        import(&h, weekly.row.id, &["ada@example.com".to_owned()]).await;
        let ada = &subscriptions(&h.database).await[0];
        let change = SubscriberChange {
            unsubscribe_list_ids: vec![weekly.row.id],
            ..SubscriberChange::default()
        };
        h.service
            .update_subscriber(&h.tenant, &admin(), ada.subscriber_id, change, None)
            .await
            .unwrap();
        subscribe(&h, "ada@example.com", &["weekly"], "203.0.113.9").await.unwrap();
        let row = &subscriptions(&h.database).await[0];
        assert_eq!(row.status, "unconfirmed", "{row:?}");
        assert!(row.unsubscribed_at.is_some(), "{row:?}");
        let input = ImportInput {
            people: vec![ImportPerson {
                email: "ada@example.com".to_owned(),
                ..ImportPerson::default()
            }],
            list_ids: vec![weekly.row.id],
            consent_source: Some("event-2026".to_owned()),
            ..ImportInput::default()
        };
        let report = h.service.import_subscribers(&h.tenant, &admin(), input).await.unwrap();
        assert_eq!((report.subscribed, report.kept_unsubscribed), (0, 1));
        assert_eq!(subscriptions(&h.database).await[0].status, "unconfirmed");
        let later = Timestamp::now() + Duration::from_hours(24 * 31);
        h.service.cleanup(autoxide_testkit::all_tenants(&h.database), later).await.unwrap();
        let rows = subscriptions(&h.database).await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].status, "unsubscribed", "{rows:?}");
    })
    .await
    .unwrap();
}

/// Bộ tra giả cho `content.entry`.
struct Entries;

#[autoxide_kernel::async_trait]
impl ResourceResolver for Entries {
    async fn resolve(&self, _tenant: &TenantContext, id: &str) -> Result<Option<Resource>, Error> {
        Ok(Some(
            Resource::new("A new post")
                .public(!id.starts_with("00000000"))
                .summary("What it is about.")
                .url(Some("/blog/a-new-post".to_owned()))
                .locale(Some("en".to_owned())),
        ))
    }
}

fn published(database: &Database, entry: Uuid, kind: &str) -> Delivered {
    Delivered::new(
        TenantContext::default_on(database.clone()),
        "content",
        ENTRY_PUBLISHED.to_owned(),
        json!({"published": {"entry_id": entry, "kind": kind, "locale": "en"}}),
    )
    .subject(Some(format!("content.entry:{entry}")))
}

/// Bài mới: event giao hai lần (kể cả song song) chỉ sinh một chiến dịch mỗi danh sách; chế độ
/// `send` gửi luôn; trang và bài không công khai không sinh gì.
#[tokio::test]
async fn bai_moi_mot_chien_dich() {
    TestDatabase::run(async |test| {
        let h = service(test, config()).await;
        h.resources.register("content", "content.entry", Arc::new(Entries)).unwrap();
        let drafts = list(&h, "drafts", true).await;
        let change = ListInput { new_posts: Some(NewPosts::Draft), ..ListInput::default() };
        h.service.update_list(&h.tenant, &admin(), drafts.row.id, change, None).await.unwrap();
        let sends = list(&h, "sends", true).await;
        let change = ListInput { new_posts: Some(NewPosts::Send), ..ListInput::default() };
        h.service.update_list(&h.tenant, &admin(), sends.row.id, change, None).await.unwrap();
        let vietnamese = list(&h, "vietnamese", true).await;
        let change = ListInput {
            new_posts: Some(NewPosts::Draft),
            new_post_locale: Some(Some(Locale::Vi)),
            ..ListInput::default()
        };
        h.service.update_list(&h.tenant, &admin(), vietnamese.row.id, change, None).await.unwrap();
        import(&h, sends.row.id, &["ada@example.com".to_owned()]).await;

        let entry = Uuid::now_v7();
        let handler = NewPostHandler(h.service.clone());
        let event = published(&h.database, entry, "post");
        let (a, b) = tokio::join!(handler.handle(&event), handler.handle(&event));
        a.unwrap();
        b.unwrap();
        handler.handle(&published(&h.database, entry, "post")).await.unwrap();
        handler.handle(&published(&h.database, Uuid::now_v7(), "page")).await.unwrap();
        handler.handle(&published(&h.database, Uuid::nil(), "post")).await.unwrap();
        let all = h
            .service
            .list_campaigns(&h.tenant, &admin(), &CampaignFilter::default(), &page())
            .await
            .unwrap()
            .data;
        assert_eq!(all.len(), 2, "one per list (the Vietnamese-only list skips an English post)");
        let draft = all.iter().find(|c| c.row.list_id == drafts.row.id).unwrap();
        assert_eq!(draft.status(), CampaignStatus::Draft);
        assert_eq!(draft.row.subject, "A new post");
        assert!(
            draft.row.body_text.contains("https://www.example.com/blog/a-new-post"),
            "{}",
            draft.row.body_text
        );
        assert_eq!(
            draft.row.source_ref.as_deref(),
            Some(format!("{entry}:{}", drafts.row.id).as_str())
        );
        let sent = all.iter().find(|c| c.row.list_id == sends.row.id).unwrap();
        assert_eq!(sent.status(), CampaignStatus::Sending);
        drain(&h).await;
        assert_eq!(h.mailer.to("ada@example.com").len(), 1);
        assert_eq!(count_events(&h.database, "newsletter.campaign_created").await, 2);
        // Bản nháp gửi tay được.
        h.service
            .change_state(
                &h.tenant,
                &admin(),
                draft.row.id,
                Action::Send,
                Some(draft.row.updated_at),
            )
            .await
            .unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tai_khoan_bi_xoa_va_du_lieu_ca_nhan() {
    TestDatabase::run(async |test| {
        let h = service(test, config()).await;
        let owner = admin();
        let input = ListInput {
            key: Some("weekly".to_owned()),
            name: Some(Localized { en: Some("Weekly".to_owned()), vi: None }),
            ..ListInput::default()
        };
        let weekly = h.service.create_list(&h.tenant, &owner, input).await.unwrap();
        let exported = h.service.export(&h.tenant, owner.user_id()).await.unwrap();
        assert_eq!(exported["lists"][0]["key"], "weekly");
        let deleted = Delivered::new(
            h.tenant.clone(),
            "auth",
            USER_DELETED.to_owned(),
            json!({"before": {"id": owner.user_id()}}),
        );
        h.service.handle(&deleted).await.unwrap();
        h.service.handle(&deleted).await.unwrap();
        assert_eq!(
            h.service.get_list(&h.tenant, &owner, weekly.row.id).await.unwrap().row.created_by,
            None
        );
        assert_eq!(h.service.export(&h.tenant, owner.user_id()).await.unwrap()["lists"], json!([]));
    })
    .await
    .unwrap();
}

/// `new_posts = send` (bài mới tự gửi đi, không ai duyệt) cần `newsletter.send`, khi tạo và khi
/// sửa; `newsletter.manage` thôi thì chỉ đặt được `off` / `draft`.
#[tokio::test]
async fn bat_tu_gui_bai_moi_can_quyen_gui() {
    TestDatabase::run(async |test| {
        let h = service(test, config()).await;
        let manager = user(&["manage"]);
        let input = |key: &str, new_posts: NewPosts| ListInput {
            key: Some(key.to_owned()),
            name: Some(Localized { en: Some("News".to_owned()), vi: None }),
            new_posts: Some(new_posts),
            ..ListInput::default()
        };
        assert_eq!(
            h.service
                .create_list(&h.tenant, &manager, input("auto", NewPosts::Send))
                .await
                .unwrap_err()
                .code(),
            "permission_denied"
        );
        let list = h
            .service
            .create_list(&h.tenant, &manager, input("auto", NewPosts::Draft))
            .await
            .unwrap();
        let send = || ListInput { new_posts: Some(NewPosts::Send), ..ListInput::default() };
        assert_eq!(
            h.service
                .update_list(&h.tenant, &manager, list.row.id, send(), None)
                .await
                .unwrap_err()
                .code(),
            "permission_denied"
        );
        let sender = user(&["manage", "send"]);
        let changed =
            h.service.update_list(&h.tenant, &sender, list.row.id, send(), None).await.unwrap();
        assert_eq!(changed.new_posts(), NewPosts::Send);
        // Đã là `send`: người quản lý vẫn sửa được phần khác, và tắt được.
        let rename = ListInput {
            name: Some(Localized { en: Some("Auto news".to_owned()), vi: None }),
            new_posts: Some(NewPosts::Send),
            ..ListInput::default()
        };
        h.service.update_list(&h.tenant, &manager, list.row.id, rename, None).await.unwrap();
        let off = ListInput { new_posts: Some(NewPosts::Off), ..ListInput::default() };
        h.service.update_list(&h.tenant, &manager, list.row.id, off, None).await.unwrap();
        h.service.create_list(&h.tenant, &sender, input("auto-2", NewPosts::Send)).await.unwrap();
    })
    .await
    .unwrap();
}

/// Lượt xoá lần hai: việc xoá tài khoản xếp một job (một lần mỗi người, chạy sau 30 phút) bỏ trống `created_by` của
/// dòng ghi muộn — vd thư nháp mà bộ nháp chiến dịch AI của `content` tạo qua tool sau lần xoá đầu.
#[tokio::test]
async fn xoa_lan_hai_bo_trong_dong_ghi_muon() {
    use autoxide_kernel::job::{JobContext, JobHandler as _};
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let h = service(test, config()).await;
        let owner = admin();
        let deleted = Delivered::new(
            h.tenant.clone(),
            "auth",
            USER_DELETED.to_owned(),
            json!({"before": {"id": owner.user_id()}}),
        );
        h.service.handle(&deleted).await.unwrap();
        h.service.handle(&deleted).await.unwrap();
        let jobs: Vec<(String, Timestamp)> = autoxide_testkit::all_tenants(&h.database)
            .read()
            .sql("SELECT kind, run_at FROM newsletter_jobs WHERE kind = :kind")
            .bind("kind", crate::privacy::FORGET_AGAIN.to_owned())
            .all()
            .await
            .unwrap();
        assert_eq!(jobs.len(), 1, "one second pass per person: {jobs:?}");
        assert!(jobs[0].1 > Timestamp::now() + Duration::from_mins(25), "about 30 minutes later");

        // Thư nháp ghi muộn, sau lần xoá đầu (như tool `create_campaign` gọi từ bộ nháp chiến dịch AI đang chạy).
        let input = ListInput {
            key: Some("late".to_owned()),
            name: Some(Localized { en: Some("Late".to_owned()), vi: None }),
            ..ListInput::default()
        };
        let list = h.service.create_list(&h.tenant, &owner, input).await.unwrap();
        let draft = crate::campaigns::CampaignInput {
            list_id: Some(list.row.id),
            subject: Some("Sale".to_owned()),
            body_text: Some("Giảm 20%.".to_owned()),
            advertising: Some(true),
            ..crate::campaigns::CampaignInput::default()
        };
        let late = h.service.create_campaign(&h.tenant, &owner, draft).await.unwrap();
        assert_eq!(late.row.created_by, Some(owner.user_id()));
        let payload = json!({"user_id": owner.user_id()});
        let job =
            JobContext::for_tenant(h.tenant.clone(), crate::privacy::FORGET_AGAIN, payload, 1);
        crate::privacy::ForgetAgainRunner.run(&job).await.unwrap();
        let after = h.service.get_campaign(&h.tenant, &owner, late.row.id).await.unwrap();
        assert_eq!(after.row.created_by, None);
    })
    .await
    .unwrap();
}

/// Module đang bật đăng ký `newsletter.forget_again`: worker chạy job (không bỏ vào dead-letter vì không ai nhận) và bỏ
/// trống người tạo của dòng ghi muộn.
#[tokio::test]
async fn module_bat_dang_ky_luot_xoa_lan_hai() {
    use autoxide_kernel::db::{Queries as _, TenantKey};
    use autoxide_kernel::job::{EnqueueOptions, JobQueue, JobStatus};
    use autoxide_kernel::unstable::mail::Mailer;
    TestDatabase::run(async |test| {
        let mailer: Arc<dyn Mailer> = Arc::new(crate::testing::FakeMailer::default());
        let app = autoxide_testkit::TestApp::builder(test)
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let (user, id, now) = (Uuid::now_v7(), Uuid::now_v7(), Timestamp::now());
        let row = crate::entity::ListRow {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            key: "late".into(),
            name: "{}".into(),
            description: "{}".into(),
            double_opt_in: true,
            public: true,
            new_posts: "off".into(),
            new_post_locale: None,
            created_by: Some(user),
            created_at: now,
            updated_at: now,
        };
        let write = tenant.db().begin_write().await.unwrap();
        write.insert(row).exec().await.unwrap();
        let again = crate::privacy::ForgetAgain { user_id: user };
        JobQueue::new("newsletter")
            .enqueue(&write, &tenant, &again, EnqueueOptions::default())
            .await
            .unwrap();
        write.commit().await.unwrap();

        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let done = worker.list("newsletter", JobStatus::Completed, 50).await.unwrap();
        assert!(done.iter().any(|job| job.kind == crate::privacy::FORGET_AGAIN), "{done:?}");
        let db = tenant.db();
        let latest = db.read_latest();
        let found =
            latest.find::<crate::entity::ListRow>().filter(crate::entity::ListRow::ID.eq(id));
        assert_eq!(found.one().await.unwrap().unwrap().created_by, None);
    })
    .await
    .unwrap();
}
