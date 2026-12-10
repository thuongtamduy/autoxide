//! Job quét lần kích hoạt role (`auth.role_activation_sweep`, một job mỗi database) trên cả SQLite và Postgres: quét
//! MỌI khách với lý do đã khai, ghi `expired` ở đúng khách của từng dòng; dòng của khách không có trong sổ không dừng
//! lượt quét và được ghi hết hạn để không chắn hàng quét.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::role::activation::{
    ACTIVE, ActivationRow, ActivationSweep, PENDING, SWEEP, expire_orphans,
};

/// Một lần kích hoạt đã hết hạn của khách `tenant`.
fn expired_row(tenant: TenantId) -> ActivationRow {
    let now = Timestamp::now();
    ActivationRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant),
        user_id: Uuid::now_v7(),
        role_id: Uuid::now_v7(),
        org_id: tenant.as_uuid(),
        reason: "on call".to_owned(),
        minutes: 30,
        status: ACTIVE.to_owned(),
        approval_id: None,
        decided_by: None,
        starts_at: Some(now - Duration::from_mins(40)),
        expires_at: Some(now - Duration::from_mins(10)),
        ended_at: None,
        created_at: now - Duration::from_mins(40),
    }
}

async fn status_in(tenant: &TenantContext, id: Uuid) -> Option<String> {
    // Ở `tenant.db()`: dòng của khách khác không bao giờ hiện ra.
    let latest = tenant.db().read_latest();
    let found = latest.find::<ActivationRow>().filter(ActivationRow::ID.eq(id));
    found.one().await.unwrap().map(|row| row.status)
}

#[tokio::test]
async fn job_quet_moi_khach_ghi_dung_khach_va_khong_ket_vi_khach_ngoai_so() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let app = TestApp::builder(test)
            .tenant("one")
            .tenant("two")
            .provide::<dyn autoxide_kernel::unstable::mail::Mailer>(services.mails.clone())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let one = app.tenant("one").await.unwrap();
        let two = app.tenant("two").await.unwrap();
        let mut ids = Vec::new();
        for tenant in [&one, &two] {
            let row = expired_row(tenant.id());
            ids.push(row.id);
            let write = tenant.db().begin_write().await.unwrap();
            write.insert(row).exec().await.unwrap();
            write.commit().await.unwrap();
        }
        // Dòng sót của một khách không có trong sổ: chỉ ghi được qua handle mọi khách của test.
        let gone = TenantId::from_uuid(Uuid::now_v7());
        let orphan = expired_row(gone);
        let all = autoxide_testkit::all_tenants(app.database());
        let write = all.begin_write().await.unwrap();
        write.insert(orphan.clone()).exec().await.unwrap();
        write.commit().await.unwrap();

        let sweep = ActivationSweep {
            roles: services.roles.clone(),
            tenants: app.tenant_directory(&crate::testing::manifest()),
        };
        let job =
            JobContext::for_database(app.database().clone(), SWEEP, serde_json::Value::Null, 1)
                .declared_by(&crate::testing::manifest());
        sweep.run(&job).await.unwrap();

        // Mỗi khách thấy lần kích hoạt của mình hết hạn; không khách nào thấy dòng của khách kia.
        assert_eq!(status_in(&one, ids[0]).await.as_deref(), Some("expired"));
        assert_eq!(status_in(&two, ids[1]).await.as_deref(), Some("expired"));
        assert_eq!(status_in(&one, ids[1]).await, None);
        assert_eq!(status_in(&two, ids[0]).await, None);
        // Dòng của khách không có trong sổ: lượt quét vẫn xong, dòng được ghi hết hạn (lượt sau không thấy lại).
        let read = all.read();
        let left = read.find::<ActivationRow>().filter(ActivationRow::ID.eq(orphan.id));
        assert_eq!(left.one().await.unwrap().map(|row| row.status).as_deref(), Some("expired"));
    })
    .await
    .unwrap();
}

/// Lệnh ghi `expired` cho dòng của khách ngoài sổ kiểm lại điều kiện tới hạn: danh sách ID đọc từ bản có thể trễ, nên
/// dòng chưa tới hạn (đang chạy còn giờ, chờ duyệt chưa quá hạn) trong danh sách vẫn giữ nguyên.
#[tokio::test]
async fn ghi_het_han_dong_ngoai_so_chi_dong_toi_han() {
    TestDatabase::run(async |test| {
        let database = crate::testing::database(test).await;
        let gone = TenantId::from_uuid(Uuid::now_v7());
        let now = Timestamp::now();
        let due_active = expired_row(gone);
        let running =
            ActivationRow { expires_at: Some(now + Duration::from_mins(20)), ..expired_row(gone) };
        let due_pending = ActivationRow {
            status: PENDING.to_owned(),
            starts_at: None,
            expires_at: None,
            created_at: now - Duration::from_hours(25),
            ..expired_row(gone)
        };
        let waiting = ActivationRow {
            status: PENDING.to_owned(),
            starts_at: None,
            expires_at: None,
            created_at: now - Duration::from_hours(1),
            ..expired_row(gone)
        };
        let rows = [due_active, running, due_pending, waiting];
        let all = autoxide_testkit::all_tenants(&database);
        let write = all.begin_write().await.unwrap();
        for row in rows.clone() {
            write.insert(row).exec().await.unwrap();
        }
        write.commit().await.unwrap();

        let ids = rows.iter().map(|row| row.id).collect();
        assert_eq!(expire_orphans(&all, ids, now).await.unwrap(), 2);

        let read = all.read();
        let status = async |id: Uuid| {
            let found = read.find::<ActivationRow>().filter(ActivationRow::ID.eq(id));
            found.one().await.unwrap().unwrap().status
        };
        assert_eq!(status(rows[0].id).await, "expired", "đang chạy, đã hết giờ");
        assert_eq!(status(rows[1].id).await, ACTIVE, "đang chạy, còn giờ: giữ");
        assert_eq!(status(rows[2].id).await, "expired", "chờ duyệt quá hạn");
        assert_eq!(status(rows[3].id).await, PENDING, "chờ duyệt chưa quá hạn: giữ");
    })
    .await
    .unwrap();
}
