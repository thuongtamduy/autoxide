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
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let old = chain.app.tenant("stranger").await.unwrap();
        let copied = person(&services, &old, "copied@stranger.example").await;
        let asking = homes(&chain.app).await;
        assert!(without_account(asking, vec![copied]).await.unwrap().is_empty());
        deleted(&chain.parent, copied).await;
        let write =
            autoxide_testkit::all_tenants(chain.app.database()).begin_write().await.unwrap();
        let sql =
            "UPDATE kernel_tenants SET status = 'abandoned', placement_id = :gone WHERE id = :id";
        write.sql(sql).bind("gone", Uuid::now_v7()).bind("id", uuid(&old)).execute().await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(presence.gone(&chain.parent, &[copied]).await.unwrap(), [copied]);
    })
    .await
    .unwrap();
}

/// Dấu ở khách cha chỉ tính khi chính nó đã xác nhận là bỏ tài khoản cuối cùng, khách trên cùng còn hay đã bị xoá hẳn.
#[tokio::test]
async fn khach_tren_cung_bi_xoa_han_thi_dau_o_khach_cha_phai_chac() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let app = &chain.app;
        let presence = app.api::<dyn AccountPresence>().unwrap();
        let middle = &chain.child;
        let shop = NewTenant::new("shop", "Shop").parent_id(Some(uuid(middle)));
        app.api::<TenantAdmin>().unwrap().create(Actor::system(), shop).await.unwrap();
        let shop = app.tenant("shop").await.unwrap();
        let (sure, unsure) = (Uuid::now_v7(), Uuid::now_v7());
        deleted_one(middle, sure, true).await;
        // Cái cuối cùng của họ thì bỏ ở một khách không liên quan.
        deleted_one(middle, unsure, false).await;
        deleted_one(&app.tenant("stranger").await.unwrap(), unsure, true).await;
        assert_eq!(presence.gone(&shop, &[sure, unsure]).await.unwrap(), [sure]);
        erase(app, &chain.parent).await;
        assert_eq!(presence.gone(&shop, &[sure, unsure]).await.unwrap(), [sure]);
    })
    .await
    .unwrap();
}

/// Bản 0.9 tách khách con và một khách nữa ra từ khách cha; một người có tài khoản ở cả ba, bỏ cái ở khách con mà vẫn vào đó làm bằng cái ở khách cha. Lượt xoá hẳn
/// khách cha dừng giữa chừng (dòng đã mất, khách mở lại được) hay xong; rồi họ bỏ cái cuối cùng. Không ai xin khách con xoá thứ họ làm sau lần bỏ đầu.
#[tokio::test]
async fn khach_nha_xoa_han_do_dang() {
    for status in ["suspended", "active", "deleted"] {
        TestDatabase::run(async |test| {
            let (chain, _) = chain(test).await;
            let app = &chain.app;
            let presence = app.api::<dyn AccountPresence>().unwrap();
            let (parent, child) = (&chain.parent, &chain.child);
            let other = app.tenant("stranger").await.unwrap();
            shared(app, &[parent, child, &other]).await;
            test.clock().advance(Duration::from_hours(48));
            let who = Uuid::now_v7();
            deleted_one(child, who, false).await;
            test.clock().advance(Duration::from_hours(48));
            // Khách cha không còn dấu, không còn tài khoản nào của họ, ở mọi trạng thái.
            let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
            let sql = "UPDATE kernel_tenants SET status = :status WHERE id = :id";
            let update = write.sql(sql).bind("status", status.to_owned()).bind("id", uuid(parent));
            update.execute().await.unwrap();
            write.commit().await.unwrap();
            deleted_one(&other, who, true).await;
            test.clock().advance(Duration::from_hours(24));
            assert!(presence.gone(child, &[who]).await.unwrap().is_empty(), "{status}");
            assert_eq!(presence.gone(&other, &[who]).await.unwrap(), [who], "{status}");
        })
        .await
        .unwrap();
    }
}

/// Khách vừa đổi khách cha, bản sao sổ khách chưa theo kịp: khách cha đọc từ bản vừa commit.
#[tokio::test]
async fn cay_khach_khong_doc_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let app = &chain.app;
        let presence = app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let other = app.tenant("stranger").await.unwrap();
        test.freeze_reads(app.database()).await.unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let sql = "UPDATE kernel_tenants SET parent_id = :parent, path = :path WHERE id = :id";
        let path = format!("{}{}", uuid(&other).simple(), uuid(child).simple());
        let update = write.sql(sql).bind("parent", uuid(&other)).bind("path", path);
        update.bind("id", uuid(child)).execute().await.unwrap();
        write.commit().await.unwrap();
        let (theirs, before) = (Uuid::now_v7(), Uuid::now_v7());
        deleted(&other, theirs).await;
        deleted(parent, before).await;
        assert_eq!(presence.gone(child, &[theirs, before]).await.unwrap(), [theirs]);
    })
    .await
    .unwrap();
}

/// Khách chưa từng chia sẻ dữ liệu với khách nào: tài khoản ở đó là duy nhất, không phải hỏi database nào khác. Từng chia sẻ thì chỉ tài khoản tạo sau
/// lúc đó mới chắc.
#[tokio::test]
async fn khi_nao_chac_la_tai_khoan_duy_nhat() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let tenants = chain.app.tenant_directory(&crate::testing::manifest());
        let child = &chain.child;
        let old = account_made_now();
        assert!(is_only_account(&tenants, child, old).await.unwrap());
        shared(&chain.app, &[child]).await;
        test.clock().advance(Duration::from_hours(48));
        assert!(!is_only_account(&tenants, child, old).await.unwrap());
        assert!(is_only_account(&tenants, child, account_made_now()).await.unwrap());
        assert!(is_only_account(&tenants, &chain.parent, old).await.unwrap());
    })
    .await
    .unwrap();
}
