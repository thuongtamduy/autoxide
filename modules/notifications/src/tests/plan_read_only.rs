//! Gói của khách chỉ đọc (thuê bao tạm ngưng): thông báo vẫn đi hết mọi đường — hộp thư, email, gửi theo nhóm, mail tổng
//! hợp, thử lại khi lỗi. `notifications` là module nền (`Manifest::always_enabled`), nên worker không giữ job của nó theo
//! gói; bỏ `always_enabled` thì các bài này đỏ. Khách tạm khoá hẳn thì không gửi được. Cả hai database.

use std::sync::atomic::Ordering;

use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::unstable::access::{HolderKind, PermissionHolders};
use autoxide_testkit::FakeHolders;

use super::schedule::make_due;
use super::unsubscribe::Plan;
use super::*;
use crate::api::HolderGroup;
use crate::entity::Message;

async fn sent(tenant: &TenantContext, kind: &str, channel: Channel) -> Vec<Message> {
    let read = tenant.db().read_latest();
    let find = read.find::<Message>().filter(Message::KIND.eq(kind.to_owned()));
    find.filter(Message::CHANNEL.eq(channel.as_str().to_owned())).all().await.unwrap()
}

#[tokio::test]
async fn goi_chi_doc_van_gui_moi_duong() {
    TestDatabase::run(async |test| {
        let plan = Arc::new(Plan::default());
        plan.locked.store(true, Ordering::SeqCst);
        let holders = Arc::new(FakeHolders::new());
        let provided: Arc<dyn PermissionHolders> = holders.clone();
        let extra =
            Extra { entitlements: Some(plan.clone()), holders: Some(provided), ..Extra::default() };
        let site = Some("http://app.example.test");
        let fx = fixture_extra(test, "20", None, true, site, extra).await;
        // Khách mặc định (nền tảng) không chịu gói: mọi thứ ở khách `other`.
        let other = fx.app.tenant("other").await.unwrap();
        let root = root_of(other.id());
        let held = crate::permissions::TEMPLATES_MANAGE;
        holders.hold(other.id(), &held, root, Uuid::from_u128(2), HolderKind::Person);

        // Gửi thẳng, và gửi theo nhóm.
        fx.notifier.notify(other.id(), to_alice(&SHIPPED, "direct")).await.unwrap();
        let group = Recipient::Holders(HolderGroup::new(held.name(), root.as_uuid()));
        let group = Notification::new(SIGN_IN.key(), group, json!({}), "group");
        fx.notifier.notify(other.id(), group).await.unwrap();
        run_jobs(&fx.app).await;
        for kind in [SHIPPED.key(), SIGN_IN.key()] {
            for channel in [Channel::Email, Channel::InApp] {
                let rows = sent(&other, kind, channel).await;
                assert_eq!(rows.len(), 1, "{kind} {channel:?}");
                assert_eq!(rows[0].status, "sent", "{kind} {channel:?}");
            }
        }
        assert_eq!(fx.mails.sent().len(), 2);

        // Lỗi tạm thời: job thử lại rồi gửi được.
        fx.flaky.fail(true);
        fx.notifier.notify(other.id(), to_alice(&SHIPPED, "retry")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 2);
        fx.flaky.fail(false);
        make_due(&fx.app, "notifications.deliver").await;
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 3);

        // Mail tổng hợp: cài đặt gom ghi thẳng (khách chỉ đọc không cho người dùng đổi cài đặt).
        let write = other.db().begin_write().await.unwrap();
        write
            .insert(crate::entity::DeliverySetting {
                tenant_id: autoxide_kernel::db::TenantKey::new(other.id()),
                user_id: Uuid::from_u128(2),
                quiet_start: None,
                quiet_end: None,
                time_zone: None,
                digest: "hourly".to_owned(),
                updated_at: Timestamp::now(),
            })
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        fx.notifier.notify(other.id(), to_alice(&SHIPPED, "digest")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 3, "đang gom");
        make_due(&fx.app, "notifications.digest").await;
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 4);
        assert_eq!(sent(&other, "notifications.digest", Channel::Email).await[0].status, "sent");
    })
    .await
    .unwrap();
}
