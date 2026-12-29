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

/// Người đã xoá tài khoản có lại nó vì database của khách cha được khôi phục, và làm tiếp. Lượt quét thấy tài khoản thì dấu cũ hết giá trị: khách cha
/// bị xoá hẳn sau đó không phải là họ xin. Họ tự xoá lần nữa thì lại tính.
#[tokio::test]
async fn tai_khoan_tro_lai_thi_dau_cu_het_gia_tri() {
    for leaves_again in [false, true] {
        TestDatabase::run(async |test| {
            let (chain, services) = chain(test).await;
            let app = &chain.app;
            let presence = app.api::<dyn AccountPresence>().unwrap();
            let (parent, child) = (&chain.parent, &chain.child);
            let back = person(&services, parent, "back@parent.example").await;
            let other = person(&services, parent, "other@parent.example").await;
            let row = account_row(parent, back).await;
            for id in [back, other] {
                services.users.delete(parent, Actor::system(), id).await.unwrap();
                assert!(presence.forget_on_request(child, Actor::system(), id).await.unwrap());
            }
            test.clock().advance(Duration::from_hours(48));
            // Dấu ở khách cha còn lại: bản cũ chỉ đưa dòng tài khoản về.
            put_back(parent, row).await;
            assert_eq!(presence.gone(child, &[back, other]).await.unwrap(), [other]);
            test.clock().advance(Duration::from_hours(48));
            if leaves_again {
                services.users.delete(parent, Actor::system(), back).await.unwrap();
                assert_eq!(presence.gone(child, &[back, other]).await.unwrap(), [back, other]);
            } else {
                drop_account(parent, back).await;
                for tenant in [parent, child] {
                    assert_eq!(presence.gone(tenant, &[back, other]).await.unwrap(), [other]);
                }
                erase(app, parent).await;
                assert_eq!(presence.gone(child, &[back, other]).await.unwrap(), [other]);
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
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let back = person(&services, parent, "back@parent.example").await;
        let row = account_row(parent, back).await;
        services.users.delete(parent, Actor::system(), back).await.unwrap();
        put_back(parent, row).await;
        test.clock().advance(Duration::from_hours(1));
        // Như `UserService::delete`, đứng lại trước commit: trên Postgres lượt quét đọc xong bản cũ rồi chờ khoá dòng của dấu.
        let write = parent.db().begin_write().await.unwrap();
        write.delete::<UserRow>().filter(UserRow::ID.eq(back)).exec().await.unwrap();
        record(&write, parent, back, Deletion { staff: true, last_account: true }).await.unwrap();
        let commit = async {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            write.commit().await.unwrap();
        };
        let ids = [back];
        let (swept, ()) = tokio::join!(presence.gone(child, &ids), commit);
        swept.unwrap();
        assert!(last_confirmed(parent, back).await);
        assert_eq!(presence.gone(child, &ids).await.unwrap(), ids);
    })
    .await
    .unwrap();
}

/// Lời xin mới tới trong lúc lượt quét đang bỏ dấu cũ cũng vậy; và chỉ dấu của người thấy còn tài khoản bị bỏ.
#[tokio::test]
async fn bo_dau_chi_dung_dau_da_doc() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let app = &chain.app;
        let tenants = app.tenant_directory(&crate::testing::manifest());
        let child = &chain.child;
        let presence = app.api::<dyn AccountPresence>().unwrap();
        let ids = [Uuid::now_v7(), Uuid::now_v7()];
        for id in ids {
            assert!(presence.forget_on_request(child, Actor::system(), id).await.unwrap());
        }
        let read = child.db().read_latest();
        let read = read.find::<DeletedAccountRow>().all().await.unwrap();
        test.clock().advance(Duration::from_mins(1));
        assert!(presence.forget_on_request(child, Actor::system(), ids[0]).await.unwrap());
        disprove(&tenants, child, &read).await.unwrap();
        assert_eq!(presence.gone(child, &ids).await.unwrap(), [ids[0]]);
        let read = child.db().read_latest().find::<DeletedAccountRow>().all().await.unwrap();
        disprove(&tenants, child, &read).await.unwrap();
        assert!(presence.gone(child, &ids).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// Dấu chỉ có ở khách cha: khách con hỏi thì chính dấu đó bị bỏ, không chỉ dấu ở khách con.
#[tokio::test]
async fn dau_chi_o_khach_cha_cung_bi_bo() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let back = person(&services, parent, "back@parent.example").await;
        let row = account_row(parent, back).await;
        services.users.delete(parent, Actor::system(), back).await.unwrap();
        put_back(parent, row).await;
        assert!(presence.gone(child, &[back]).await.unwrap().is_empty());
        assert!(!last_confirmed(parent, back).await);
        drop_account(parent, back).await;
        assert!(presence.gone(child, &[back]).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}
