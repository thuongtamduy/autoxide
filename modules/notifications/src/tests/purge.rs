//! Job dọn theo hạn lưu (`notifications.purge`, chạy theo lịch, một job cho cả database): quét MỌI khách của
//! database — tin quá hạn lưu của khách nào cũng bị xoá địa chỉ và tham số, hộp thư quá hạn bị xoá — còn dòng
//! chưa quá hạn thì giữ nguyên. Cả SQLite và Postgres.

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
            assert_eq!(rows.len(), 7, "the log rows stay");
            for row in rows {
                if row.dedupe_key.starts_with("old-user-") {
                    assert!(row.recipient_key.starts_with("user:"), "{row:?}");
                } else if row.dedupe_key.starts_with("old-") {
                    assert_eq!(row.recipient_key, format!("purged:{}", row.id), "{row:?}");
                } else {
                    assert_eq!(row.recipient_key, "email:hash-of-someone", "{row:?}");
                }
                if row.dedupe_key.starts_with("old-skipped-") {
                    // Dòng không địa chỉ: chỉ khoá người nhận bị thay (ở trên).
                } else if row.dedupe_key.starts_with("old-") {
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

/// Tin kết quả yêu cầu tới địa chỉ thô (người không tài khoản / người giám hộ): địa chỉ và tham số bị xoá sau 2 ngày (không
/// đợi hạn 90 ngày của nhật ký), vì `privacy` chỉ giữ địa chỉ một ngày sau khi yêu cầu đóng. Tin gửi tới tài khoản, tin
/// còn chờ gửi và tin loại khác không bị đụng.
#[tokio::test]
async fn tin_ket_qua_yeu_cau_bi_xoa_dia_chi_sau_hai_ngay() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let now = Timestamp::now();
        let tenant = DEFAULT_TENANT.as_uuid();
        let outcome = |key: &str, age_days: i64| {
            let mut row = message(tenant, key, now - Span::from_days(age_days));
            row.kind = crate::registry::PRIVACY_OUTCOME_COMPLETED.key().to_owned();
            row
        };
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        transaction.insert(outcome("old", 3)).exec().await.unwrap();
        transaction.insert(outcome("recent", 1)).exec().await.unwrap();
        let mut pending = outcome("pending", 3);
        pending.status = "queued".to_owned();
        transaction.insert(pending).exec().await.unwrap();
        let mut account = outcome("account", 3);
        account.user_id = Some(Uuid::from_u128(2));
        transaction.insert(account).exec().await.unwrap();
        transaction
            .insert(message(tenant, "other-kind", now - Span::from_days(3)))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        run_jobs(&fx.app).await;

        let read = all_tenants(fx.app.database()).read();
        let rows = read.find::<Message>().all().await.unwrap();
        let address =
            |key: &str| rows.iter().find(|row| row.dedupe_key == key).unwrap().address.is_some();
        assert!(!address("old"), "address blanked after two days");
        assert!(address("recent"));
        assert!(address("pending"), "a message still to send keeps its address");
        assert!(address("account"));
        assert!(address("other-kind"), "other kinds follow the normal retention");
    })
    .await
    .unwrap();
}
