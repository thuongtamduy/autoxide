//! Tìm tài khoản và dấu xoá ở mọi khách (`Found`), và dấu đọc ở khách nhà.

use autoxide_kernel::unstable::tenancy::TenantHomes;

use super::*;
use crate::deleted_accounts::Found;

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
        let refused = Found::among(asking, vec![Uuid::now_v7()]).await.unwrap_err();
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
        deleted(&chain.parent, copied).await;
        assert!(presence.gone(&chain.parent, &[copied]).await.unwrap().is_empty());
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

/// Khách trên cùng bị xoá hẳn: không biết ai từng vào đây từ nó tới lúc nào, nên dấu ở khách cha chỉ tính khi chính nó đã xác nhận là bỏ tài khoản cuối cùng.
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
        assert_eq!(presence.gone(&shop, &[sure, unsure]).await.unwrap(), [sure, unsure]);
        erase(app, &chain.parent).await;
        assert_eq!(presence.gone(&shop, &[sure, unsure]).await.unwrap(), [sure]);
    })
    .await
    .unwrap();
}
