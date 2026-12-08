//! Job gộp quét mọi khách (`analytics.rollup`): mở đúng khách của từng sự kiện thô, đọc bản vừa commit.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_testkit::TestDatabase;

use super::{CHROME, at, browser, harness, harness_with_other, page};
use crate::entity::{DailyRow, EventRow};

/// Sự kiện thô của khách `other`: lượt gộp ghi số gộp ở khách `other`, không ở khách nền tảng.
#[tokio::test]
async fn luot_gop_mo_dung_khach_cua_su_kien() {
    TestDatabase::run(async |test| {
        let h = harness_with_other(test).await;
        let other = h.app.tenant("other").await.unwrap();
        h.send(None, &browser("192.0.2.1", CHROME), None, vec![page("/")], at(10, 9)).await;
        // Chuyển sự kiện sang khách `other`: khách nền tảng không còn gì để gộp.
        let write = autoxide_testkit::all_tenants(h.app.database()).begin_write().await.unwrap();
        let rows = write.find::<EventRow>().all().await.unwrap();
        assert!(!rows.is_empty());
        write.delete::<EventRow>().exec().await.unwrap();
        for mut row in rows {
            row.tenant_id = TenantKey::new(other.id());
            write.insert(row).exec().await.unwrap();
        }
        write.commit().await.unwrap();
        let all = autoxide_testkit::all_tenants(h.app.database());
        assert!(h.service.rollup_database(all, at(10, 12)).await.unwrap() >= 1);
        let theirs = other.db().read_latest().find::<DailyRow>().count().await.unwrap();
        assert!(theirs > 0, "the figures are written in tenant `other`");
        assert!(h.daily(None).await.is_empty(), "nothing in the platform tenant");
    })
    .await
    .unwrap();
}

/// Lượt gộp đọc bản vừa commit: sự kiện ghi sau khi bản sao đọc đứng yên vẫn được gộp.
#[tokio::test]
async fn luot_gop_thay_su_kien_moi_khi_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let h = harness(test).await;
        test.freeze_reads(h.app.database()).await.unwrap();
        h.send(None, &browser("192.0.2.1", CHROME), None, vec![page("/")], at(10, 9)).await;
        let all = autoxide_testkit::all_tenants(h.app.database());
        assert!(h.service.rollup_database(all, at(10, 12)).await.unwrap() >= 1);
        let rows = h.tenant.db().read_latest().find::<DailyRow>().count().await.unwrap();
        assert!(rows > 0, "the events written after the replica froze are rolled up");
    })
    .await
    .unwrap();
}
