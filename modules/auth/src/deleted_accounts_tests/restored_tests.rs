//! Một database được khôi phục từ bản sao lưu cũ hơn các database còn lại.

use super::*;
use crate::deleted_accounts::{disprove, record};
use crate::user::entity::UserRow;

async fn account_row(tenant: &TenantContext, id: Uuid) -> UserRow {
    let read = tenant.db().read_latest();
    read.find::<UserRow>().filter(UserRow::ID.eq(id)).one().await.unwrap().unwrap()
}

/// Database của `tenant` khôi phục từ bản cũ: dòng tài khoản trở lại.
async fn put_back(tenant: &TenantContext, row: UserRow) {
    let write = tenant.db().begin_write().await.unwrap();
    write.insert(row).exec().await.unwrap();
    write.commit().await.unwrap();
}

/// Người đã xoá tài khoản có lại nó vì database được khôi phục, và làm tiếp. Lượt quét thấy tài khoản thì dấu cũ hết giá trị: tài khoản
/// mất sau đó không phải là họ xin. Họ tự xoá lần nữa thì lại tính.
#[tokio::test]
async fn tai_khoan_tro_lai_thi_dau_cu_het_gia_tri() {
    for leaves_again in [false, true] {
        TestDatabase::run(async |test| {
            let (site, services) = installation(test).await;
            let app = &site.app;
            let presence = app.api::<dyn AccountPresence>().unwrap();
            let (platform, shop) = (&site.platform, &site.shop);
            let back = person(&services, platform, "back@platform.example").await;
            let other = person(&services, platform, "other@platform.example").await;
            let row = account_row(platform, back).await;
            for id in [back, other] {
                services.users.delete(platform, Actor::system(), id).await.unwrap();
                assert!(presence.forget_on_request(shop, Actor::system(), id).await.unwrap());
            }
            test.clock().advance(Duration::from_hours(48));
            // Dấu ở khách nền tảng còn lại: bản cũ chỉ đưa dòng tài khoản về.
            put_back(platform, row).await;
            assert_eq!(presence.gone(shop, &[back, other]).await.unwrap(), [other]);
            test.clock().advance(Duration::from_hours(48));
            if leaves_again {
                services.users.delete(platform, Actor::system(), back).await.unwrap();
                assert_eq!(presence.gone(shop, &[back, other]).await.unwrap(), [back, other]);
            } else {
                drop_account(platform, back).await;
                for tenant in [platform, shop] {
                    assert_eq!(presence.gone(tenant, &[back, other]).await.unwrap(), [other]);
                }
            }
        })
        .await
        .unwrap();
    }
}

/// Người có lại tài khoản sau một lần khôi phục xoá nó lần nữa, đúng lúc lượt quét còn thấy tài khoản: dấu cũ hết giá trị, dấu mới thì không.
#[tokio::test]
async fn xoa_lai_dung_luc_quet_thi_dau_moi_con() {
    TestDatabase::run(async |test| {
        let (site, services) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        let (platform, shop) = (&site.platform, &site.shop);
        let back = person(&services, platform, "back@platform.example").await;
        let row = account_row(platform, back).await;
        services.users.delete(platform, Actor::system(), back).await.unwrap();
        put_back(platform, row).await;
        test.clock().advance(Duration::from_hours(1));
        // Như `UserService::delete`, đứng lại trước commit: trên Postgres lượt quét đọc xong bản cũ rồi chờ khoá dòng của dấu.
        let write = platform.db().begin_write().await.unwrap();
        write.delete::<UserRow>().filter(UserRow::ID.eq(back)).exec().await.unwrap();
        record(&write, platform, back, Deletion { staff: true, last_account: true }).await.unwrap();
        let commit = async {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            write.commit().await.unwrap();
        };
        let ids = [back];
        let (swept, ()) = tokio::join!(presence.gone(shop, &ids), commit);
        swept.unwrap();
        assert!(last_confirmed(platform, back).await);
        assert_eq!(presence.gone(shop, &ids).await.unwrap(), ids);
    })
    .await
    .unwrap();
}

/// Lời xin mới tới trong lúc lượt quét đang bỏ dấu cũ cũng vậy; và chỉ dấu của người thấy còn tài khoản bị bỏ.
#[tokio::test]
async fn bo_dau_chi_dung_dau_da_doc() {
    TestDatabase::run(async |test| {
        let (site, _) = installation(test).await;
        let app = &site.app;
        let tenants = app.tenant_directory(&crate::testing::manifest());
        let shop = &site.shop;
        let presence = app.api::<dyn AccountPresence>().unwrap();
        let ids = [Uuid::now_v7(), Uuid::now_v7()];
        for id in ids {
            assert!(presence.forget_on_request(shop, Actor::system(), id).await.unwrap());
        }
        let read = shop.db().read_latest();
        let read = read.find::<DeletedAccountRow>().all().await.unwrap();
        test.clock().advance(Duration::from_mins(1));
        assert!(presence.forget_on_request(shop, Actor::system(), ids[0]).await.unwrap());
        disprove(&tenants, shop, &read).await.unwrap();
        assert_eq!(presence.gone(shop, &ids).await.unwrap(), [ids[0]]);
        let read = shop.db().read_latest().find::<DeletedAccountRow>().all().await.unwrap();
        disprove(&tenants, shop, &read).await.unwrap();
        assert!(presence.gone(shop, &ids).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// Dấu chỉ có ở khách nền tảng: khách `shop` hỏi thì chính dấu đó bị bỏ, không chỉ dấu ở khách `shop`.
#[tokio::test]
async fn dau_chi_o_khach_cha_cung_bi_bo() {
    TestDatabase::run(async |test| {
        let (site, services) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        let (platform, shop) = (&site.platform, &site.shop);
        let back = person(&services, platform, "back@platform.example").await;
        let row = account_row(platform, back).await;
        services.users.delete(platform, Actor::system(), back).await.unwrap();
        put_back(platform, row).await;
        assert!(presence.gone(shop, &[back]).await.unwrap().is_empty());
        assert!(!last_confirmed(platform, back).await);
        drop_account(platform, back).await;
        assert!(presence.gone(shop, &[back]).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}
