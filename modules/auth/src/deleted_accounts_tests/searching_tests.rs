//! Tìm tài khoản ở mọi khách (`without_account`), và dấu đọc ở khách nhà.

use autoxide_kernel::unstable::tenancy::TenantHomes;

use super::*;
use crate::deleted_accounts::without_account;

async fn homes(app: &TestApp) -> TenantHomes {
    let tenants = app.tenant_directory(&crate::testing::manifest());
    tenants.tenant_homes(&crate::cross_tenant::HOME_TENANT).await.unwrap()
}

/// Một lượt gộp xong giữa lúc hỏi các khách: dòng có thể đã đi từ nơi chưa hỏi sang nơi đã hỏi, nên không kết luận ai không còn tài khoản.
#[tokio::test]
async fn khach_doi_cho_luc_dang_hoi_thi_khong_ket_luan() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let asking = homes(&chain.app).await;
        moved(&chain.app, "merge", Uuid::now_v7(), Uuid::now_v7()).await;
        let refused = without_account(asking, vec![Uuid::now_v7()]).await.unwrap_err();
        assert_eq!(refused.code(), "kernel.tenants_moving");
    })
    .await
    .unwrap();
}

/// Bản sao tài khoản còn nằm lại của một khách đã gộp đi không phải tài khoản còn dùng.
#[tokio::test]
async fn tai_khoan_o_khach_da_gop_di_khong_con_la_tai_khoan() {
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
        let sql = "UPDATE kernel_tenants SET status = 'merged' WHERE id = :id";
        write.sql(sql).bind("id", uuid(&old)).execute().await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(presence.gone(&chain.parent, &[copied]).await.unwrap(), [copied]);
    })
    .await
    .unwrap();
}

/// Một lượt gộp đưa dữ liệu tới khách con SAU khi nhân sự của khách cha đã xoá tài khoản: lần xoá đó không nói gì về thứ vừa sang. Lần xoá sau lượt gộp
/// thì tính.
#[tokio::test]
async fn gop_vao_khach_con_thi_lan_xoa_cu_o_khach_cha_het_tinh_o_do() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let (before, after) = (account_made_now(), account_made_now());
        deleted(parent, before).await;
        assert_eq!(presence.gone(child, &[before]).await.unwrap(), [before]);
        test.clock().advance(Duration::from_hours(1));
        moved(&chain.app, "merge", Uuid::now_v7(), uuid(child)).await;
        test.clock().advance(Duration::from_hours(1));
        deleted(parent, after).await;
        assert_eq!(presence.gone(child, &[before, after]).await.unwrap(), [after]);
        assert_eq!(presence.gone(parent, &[before, after]).await.unwrap(), [before, after]);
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

/// Khách cha tách ra khách con và một khách nữa; một người có tài khoản ở cả ba, bỏ cái ở khách con mà vẫn vào đó làm bằng cái ở khách cha. Lượt xoá hẳn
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
            moved(app, "split", uuid(parent), uuid(child)).await;
            moved(app, "split", uuid(parent), uuid(&other)).await;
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

/// Khách cha vừa gộp vào một khách khác, bản sao sổ khách chưa theo kịp: khách nhà bây giờ, và lượt gộp của nó, đọc từ bản vừa commit.
#[tokio::test]
async fn cay_khach_khong_doc_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let app = &chain.app;
        let presence = app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let other = app.tenant("stranger").await.unwrap();
        test.freeze_reads(app.database()).await.unwrap();
        moved(app, "merge", uuid(parent), uuid(&other)).await;
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let sql = "UPDATE kernel_tenants SET parent_id = :parent, path = :path WHERE id = :id";
        let path = format!("{}{}", uuid(&other).simple(), uuid(child).simple());
        let update = write.sql(sql).bind("parent", uuid(&other)).bind("path", path);
        update.bind("id", uuid(child)).execute().await.unwrap();
        write.commit().await.unwrap();
        test.clock().advance(Duration::from_hours(48));
        let who = account_made_now();
        test.clock().advance(Duration::from_hours(1));
        deleted_one(&other, who, true).await;
        assert_eq!(presence.gone(child, &[who]).await.unwrap(), [who]);
    })
    .await
    .unwrap();
}
