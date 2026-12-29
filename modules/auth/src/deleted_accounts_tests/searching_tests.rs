//! Tìm tài khoản ở mọi khách (`without_account`), và dấu đọc ở khách nhà.

use autoxide_kernel::unstable::tenancy::TenantHomes;

use super::*;
use crate::deleted_accounts::{is_only_account, without_account};

async fn homes(app: &TestApp) -> TenantHomes {
    let tenants = app.tenant_directory(&crate::testing::manifest());
    tenants.tenant_homes(&crate::cross_tenant::HOME_TENANT).await.unwrap()
}

/// Tài khoản ở khách chỉ còn chờ xoá hẳn (`abandoned`, không bao giờ mở lại) không phải tài khoản còn dùng, và database của khách đó có thể đã gỡ: không hỏi.
#[tokio::test]
async fn tai_khoan_o_khach_cho_xoa_han_khong_con_la_tai_khoan() {
    TestDatabase::run(async |test| {
        let (site, services) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        let old = site.app.tenant("stranger").await.unwrap();
        let copied = person(&services, &old, "copied@stranger.example").await;
        let asking = homes(&site.app).await;
        assert!(without_account(asking, vec![copied]).await.unwrap().is_empty());
        deleted(&site.platform, copied).await;
        let write =
            autoxide_testkit::all_tenants(site.app.database()).begin_write().await.unwrap();
        let sql =
            "UPDATE kernel_tenants SET status = 'abandoned', placement_id = :gone WHERE id = :id";
        write.sql(sql).bind("gone", Uuid::now_v7()).bind("id", uuid(&old)).execute().await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(presence.gone(&site.platform, &[copied]).await.unwrap(), [copied]);
    })
    .await
    .unwrap();
}

/// Dấu ở khách nền tảng chỉ tính cho khách khác khi chính nó đã xác nhận là bỏ tài khoản cuối cùng.
#[tokio::test]
async fn dau_o_khach_nen_tang_phai_chac() {
    TestDatabase::run(async |test| {
        let (site, _) = installation(test).await;
        let app = &site.app;
        let presence = app.api::<dyn AccountPresence>().unwrap();
        let (sure, unsure) = (Uuid::now_v7(), Uuid::now_v7());
        deleted_one(&site.platform, sure, true).await;
        // Cái cuối cùng của họ thì bỏ ở một khách không liên quan.
        deleted_one(&site.platform, unsure, false).await;
        deleted_one(&app.tenant("stranger").await.unwrap(), unsure, true).await;
        assert_eq!(presence.gone(&site.shop, &[sure, unsure]).await.unwrap(), [sure]);
    })
    .await
    .unwrap();
}

/// Bản 0.9 tách khách để một người có tài khoản ở hai khách; họ bỏ cái ở khách này, rồi về sau bỏ cái cuối cùng ở khách kia, dù khách kia đang ở trạng
/// thái nào (lượt xoá hẳn dừng giữa chừng thì khách mở lại được). Không ai xin khách này xoá thứ họ làm sau lần bỏ đầu.
#[tokio::test]
async fn khach_kia_xoa_han_do_dang() {
    for status in ["suspended", "active", "deleted"] {
        TestDatabase::run(async |test| {
            let (site, _) = installation(test).await;
            let app = &site.app;
            let presence = app.api::<dyn AccountPresence>().unwrap();
            let shop = &site.shop;
            let other = app.tenant("stranger").await.unwrap();
            shared(app, &[shop, &other]).await;
            test.clock().advance(Duration::from_hours(48));
            let who = Uuid::now_v7();
            deleted_one(shop, who, false).await;
            test.clock().advance(Duration::from_hours(48));
            deleted_one(&other, who, true).await;
            let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
            let sql = "UPDATE kernel_tenants SET status = :status WHERE id = :id";
            let update = write.sql(sql).bind("status", status.to_owned()).bind("id", uuid(&other));
            update.execute().await.unwrap();
            write.commit().await.unwrap();
            test.clock().advance(Duration::from_hours(24));
            assert!(presence.gone(shop, &[who]).await.unwrap().is_empty(), "{status}");
            assert_eq!(presence.gone(&other, &[who]).await.unwrap(), [who], "{status}");
        })
        .await
        .unwrap();
    }
}

/// Khách chưa từng chia sẻ dữ liệu với khách nào: tài khoản ở đó là duy nhất, không phải hỏi database nào khác. Từng chia sẻ thì chỉ tài khoản tạo sau
/// lúc đó mới chắc.
#[tokio::test]
async fn khi_nao_chac_la_tai_khoan_duy_nhat() {
    TestDatabase::run(async |test| {
        let (site, _) = installation(test).await;
        let tenants = site.app.tenant_directory(&crate::testing::manifest());
        let shop = &site.shop;
        let old = account_made_now();
        assert!(is_only_account(&tenants, shop, old).await.unwrap());
        shared(&site.app, &[shop]).await;
        test.clock().advance(Duration::from_hours(48));
        assert!(!is_only_account(&tenants, shop, old).await.unwrap());
        assert!(is_only_account(&tenants, shop, account_made_now()).await.unwrap());
        assert!(is_only_account(&tenants, &site.platform, old).await.unwrap());
    })
    .await
    .unwrap();
}
