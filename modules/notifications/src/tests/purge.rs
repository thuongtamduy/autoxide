//! Job dọn theo hạn lưu (`notifications.purge`, chạy theo lịch, một job cho cả database): quét MỌI khách của
//! database — tin quá hạn lưu của khách nào cũng bị xoá địa chỉ và tham số, hộp thư quá hạn bị xoá — còn dòng
//! chưa quá hạn thì giữ nguyên; migration `m0008_rekey_plain_recipient_keys` (khoá người nhận băm trần → `purged:<id>`, như
//! job dọn làm khi quá hạn). Cả SQLite và Postgres.

use super::*;
use crate::entity::{Inbox, Message};

fn message(tenant: Uuid, key: &str, created_at: Timestamp) -> Message {
    Message {
        id: Uuid::now_v7(),
        tenant_id: autoxide_kernel::db::TenantKey::new(TenantId::from_uuid(tenant)),
        kind: SHIPPED.key().to_owned(),
        category: "transactional".to_owned(),
        reason: "activity".to_owned(),
        channel: "email".to_owned(),
        user_id: None,
        address: Some("someone@example.com".to_owned()),
        locale: "en".to_owned(),
        params: r#"{"code":"DH001"}"#.to_owned(),
        link: Some("https://shop.example/orders/1".to_owned()),
        status: "sent".to_owned(),
        skip_reason: String::new(),
        attempts: 1,
        provider_reference: None,
        error_code: None,
        dedupe_key: key.to_owned(),
        recipient_key: "email:hash-of-someone".to_owned(),
        created_at,
        sent_at: Some(created_at),
        deliver_after: None,
        mail_extras: None,
    }
}

fn inbox(tenant: Uuid, created_at: Timestamp) -> Inbox {
    Inbox {
        id: Uuid::now_v7(),
        tenant_id: autoxide_kernel::db::TenantKey::new(TenantId::from_uuid(tenant)),
        user_id: Uuid::from_u128(2),
        kind: SHIPPED.key().to_owned(),
        category: "transactional".to_owned(),
        reason: "activity".to_owned(),
        title: "Shipped".to_owned(),
        body: "Your order is on its way.".to_owned(),
        link: None,
        read_at: None,
        done: false,
        done_at: None,
        saved: false,
        created_at,
    }
}

#[tokio::test]
async fn job_don_quet_moi_khach_chi_bo_dong_qua_han() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let now = Timestamp::now();
        // Hạn mặc định: nhật ký gửi 90 ngày, hộp thư 180 ngày.
        let old = now - Span::from_days(200);
        let recent = now - Span::from_days(1);
        let other = Uuid::from_u128(0xBEEF);
        let tenants = [DEFAULT_TENANT.as_uuid(), other];
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        for tenant in tenants {
            transaction
                .insert(message(tenant, &format!("old-{tenant}"), old))
                .exec()
                .await
                .unwrap();
            transaction
                .insert(message(tenant, &format!("recent-{tenant}"), recent))
                .exec()
                .await
                .unwrap();
            // Kênh bị bỏ qua của người nhận số điện thoại: không có địa chỉ, vẫn mang khoá người nhận (băm).
            let mut skipped = message(tenant, &format!("old-skipped-{tenant}"), old);
            skipped.address = None;
            skipped.channel = "sms".to_owned();
            skipped.recipient_key = "phone:hash-of-number".to_owned();
            transaction.insert(skipped).exec().await.unwrap();
            // Tin trong ứng dụng và tin đẩy không bao giờ có địa chỉ, chỉ có tham số và link: cũng hết hạn như email.
            for channel in ["in_app", "web_push"] {
                let mut unaddressed = message(tenant, &format!("old-user-{channel}-{tenant}"), old);
                unaddressed.address = None;
                unaddressed.channel = channel.to_owned();
                unaddressed.recipient_key = "user:00000000-0000-0000-0000-000000000002".to_owned();
                transaction.insert(unaddressed).exec().await.unwrap();
            }
            // Tin tới tài khoản: `user:<id>` không phải địa chỉ, giữ nguyên (chống trùng vẫn đúng sau hạn).
            let mut user = message(tenant, &format!("old-user-{tenant}"), old);
            user.recipient_key = "user:00000000-0000-0000-0000-000000000002".to_owned();
            transaction.insert(user).exec().await.unwrap();
            // Thêm vài tin email quá hạn: lô của test là 2 dòng, nên job đi qua nhiều lô.
            for extra in 0..3 {
                let mut more = message(tenant, &format!("old-more-{extra}-{tenant}"), old);
                more.recipient_key = format!("email:hash-{extra}");
                transaction.insert(more).exec().await.unwrap();
            }
            transaction.insert(inbox(tenant, old)).exec().await.unwrap();
            transaction.insert(inbox(tenant, recent)).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();

        run_jobs(&fx.app).await;

        let read = all_tenants(fx.app.database()).read();
        for tenant in tenants {
            let key = autoxide_kernel::db::TenantKey::new(TenantId::from_uuid(tenant));
            let rows =
                read.find::<Message>().filter(Message::TENANT_ID.eq(key)).all().await.unwrap();
            assert_eq!(rows.len(), 9, "the log rows stay");
            for row in rows {
                if row.dedupe_key.starts_with("old-user-") {
                    assert!(row.recipient_key.starts_with("user:"), "{row:?}");
                } else if row.dedupe_key.starts_with("old-") {
                    assert_eq!(row.recipient_key, format!("purged:{}", row.id), "{row:?}");
                } else {
                    assert_eq!(row.recipient_key, "email:hash-of-someone", "{row:?}");
                }
                if row.dedupe_key.starts_with("old-") {
                    assert_eq!(row.address, None, "{tenant}");
                    assert_eq!(row.params, "{}");
                    assert_eq!(row.link, None);
                } else {
                    assert_eq!(row.address.as_deref(), Some("someone@example.com"), "{tenant}");
                    assert_eq!(row.params, r#"{"code":"DH001"}"#);
                }
            }
            let left = read.find::<Inbox>().filter(Inbox::TENANT_ID.eq(key)).all().await.unwrap();
            assert_eq!(left.len(), 1, "{tenant}");
            assert_eq!(left[0].created_at, recent);
        }
    })
    .await
    .unwrap();
}

/// Module tắt vẫn dọn theo hạn (`DormantContext::retention_job`): worker chạy `notifications.purge` theo lịch của
/// nó ở database có bảng của `notifications` — địa chỉ của tin quá hạn lưu bị xoá, hộp thư quá hạn bị xoá, dòng còn
/// hạn giữ nguyên — dù module không chạy.
#[tokio::test]
async fn module_tat_van_don_theo_han() {
    use autoxide_kernel::job::JobStatus;
    use autoxide_kernel::unstable::module::Modules;

    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module_turned_off(crate::module())
            // Database chưa từng có bảng của `notifications`: worker bỏ qua nó, không lỗi.
            .placement("spare")
            .build()
            .await
            .unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let (old, recent) = (now - Span::from_days(400), now - Span::from_days(1));
        let tenant_id = DEFAULT_TENANT.as_uuid();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert(message(tenant_id, "old", old)).exec().await.unwrap();
        transaction.insert(message(tenant_id, "recent", recent)).exec().await.unwrap();
        transaction.insert(inbox(tenant_id, old)).exec().await.unwrap();
        transaction.insert(inbox(tenant_id, recent)).exec().await.unwrap();
        transaction.commit().await.unwrap();

        let worker = app.modules().worker(1).unwrap();
        worker.run_once().await.unwrap();
        let done = worker.list("notifications", JobStatus::Completed, 10).await.unwrap();
        assert!(done.iter().any(|job| job.kind == "notifications.purge"), "{done:?}");
        assert!(worker.list("notifications", JobStatus::Failed, 10).await.unwrap().is_empty());

        let read = tenant.db().read();
        let messages = read.find::<Message>().all().await.unwrap();
        for row in &messages {
            let expected = row.dedupe_key == "recent";
            assert_eq!(row.address.is_some(), expected, "{}", row.dedupe_key);
        }
        assert_eq!(read.find::<Inbox>().all().await.unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// `m0008_rekey_plain_recipient_keys`: khoá người nhận dạng cũ (SHA-256 không khoá của địa chỉ thô) thành `purged:<id>`
/// lúc nâng cấp; khoá dạng mới (HMAC theo khách) và khoá tài khoản giữ nguyên.
#[tokio::test]
async fn migration_bo_khoa_nguoi_nhan_bam_tran() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let now = Timestamp::now();
        let tenant = DEFAULT_TENANT.as_uuid();
        let keyed = |key: &str, recipient_key: String| {
            let mut row = message(tenant, key, now);
            row.recipient_key = recipient_key;
            row
        };
        let plain_email = keyed(
            "plain-email",
            format!("email:{}", autoxide_kernel::secret::sha256("a@example.com")),
        );
        let plain_phone = keyed(
            "plain-phone",
            format!("phone:{}", autoxide_kernel::secret::sha256("+84912345678")),
        );
        let fresh = keyed("fresh", format!("email:{}", "a".repeat(48)));
        let account = keyed("account", format!("user:{}", Uuid::from_u128(2)));
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        for row in [&plain_email, &plain_phone, &fresh, &account] {
            transaction.insert(row.clone()).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();

        let migrator = autoxide_kernel::unstable::migration::Migrator::new(vec![
            autoxide_kernel::migration::ModuleMigrations::new(
                "notifications",
                crate::migration::all(),
            ),
        ])
        .unwrap();
        migrator.down(fx.app.database(), "notifications", 1).await.unwrap();
        migrator.up(fx.app.database()).await.unwrap();

        let rows = all_tenants(fx.app.database()).read().find::<Message>().all().await.unwrap();
        let key = |id: Uuid| rows.iter().find(|row| row.id == id).unwrap().recipient_key.clone();
        assert_eq!(key(plain_email.id), format!("purged:{}", plain_email.id));
        assert_eq!(key(plain_phone.id), format!("purged:{}", plain_phone.id));
        assert_eq!(key(fresh.id), fresh.recipient_key);
        assert_eq!(key(account.id), account.recipient_key);
    })
    .await
    .unwrap();
}
