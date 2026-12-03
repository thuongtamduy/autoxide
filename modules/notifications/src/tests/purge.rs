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
        purpose: String::new(),
        locale: "en".to_owned(),
        params: r#"{"code":"DH001"}"#.to_owned(),
        link: Some("https://shop.example/orders/1".to_owned()),
        status: "sent".to_owned(),
        skip_reason: String::new(),
        not_before: None,
        attempts: 1,
        provider_reference: None,
        error_code: None,
        unsubscribe_token_hash: None,
        dedupe_key: key.to_owned(),
        created_at,
        sent_at: Some(created_at),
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
            assert_eq!(rows.len(), 2, "the log rows stay");
            for row in rows {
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
