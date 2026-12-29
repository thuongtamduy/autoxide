//! Một database được khôi phục từ bản sao lưu cũ hơn các database còn lại.

use super::*;
use crate::deleted_accounts::{ReceivedRow, disprove, is_only_account, record};
use crate::user::entity::UserRow;

/// Dữ liệu của khách `from` vừa sang `tenant`, ghi như lượt gộp thật: phần của module này, và sổ của kernel.
async fn merged_into(app: &TestApp, from: Uuid, tenant: &TenantContext) {
    let write = tenant.db().begin_write().await.unwrap();
    after_merge(&write, tenant.id(), TenantId::from_uuid(from)).await.unwrap();
    write.commit().await.unwrap();
    moved(app, "merge", from, uuid(tenant)).await;
}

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

/// Database chính trở về trước lượt gộp: sổ không còn lượt đó, dữ liệu ở khách nhận thì còn.
async fn forget_merges(app: &TestApp) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let sql = "DELETE FROM kernel_relocations WHERE kind = 'merge'";
    assert!(write.sql(sql).execute().await.unwrap() > 0);
    write.commit().await.unwrap();
}

/// Nhân sự khách cha nghỉ khi `stranger` còn giữ phần dữ liệu riêng về họ; `stranger` gộp vào khách con, hay vào khách cha. Sổ mất lượt gộp thì lần nghỉ
/// đó vẫn không nói gì về thứ vừa sang. Nghỉ sau lượt gộp thì tính như thường.
#[tokio::test]
async fn so_mat_luot_gop_thi_khach_nhan_van_nho() {
    for into_parent in [false, true] {
        TestDatabase::run(async |test| {
            let (chain, _) = chain(test).await;
            let app = &chain.app;
            let presence = app.api::<dyn AccountPresence>().unwrap();
            let (parent, child) = (&chain.parent, &chain.child);
            let stranger = app.tenant("stranger").await.unwrap();
            let (before, after) = (account_made_now(), account_made_now());
            deleted(parent, before).await;
            assert_eq!(presence.gone(child, &[before]).await.unwrap(), [before]);
            test.clock().advance(Duration::from_hours(48));
            merged_into(app, uuid(&stranger), if into_parent { parent } else { child }).await;
            for lost in [false, true] {
                if lost {
                    forget_merges(app).await;
                }
                assert!(presence.gone(child, &[before]).await.unwrap().is_empty(), "{lost}");
            }
            test.clock().advance(Duration::from_hours(48));
            // Sổ thiếu thì không biết dữ liệu hai bên từng ở đâu: chỉ tài khoản tạo sau lượt gộp mới chắc chắn là vào làm.
            let new = account_made_now();
            for id in [after, new] {
                deleted(parent, id).await;
            }
            assert_eq!(presence.gone(child, &[after, new]).await.unwrap(), [new]);
            assert_eq!(presence.gone(parent, &[after, new]).await.unwrap(), [after, new]);
        })
        .await
        .unwrap();
    }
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

/// Khách con nhận `stranger` (tách từ khách cha), và sổ mất lượt gộp đó. Lượt gộp sau không che mất điều này, và khách tách ra từ khách con cũng biết: cả hai có thể
/// giữ dữ liệu về nhân sự khách cha mà không phải do họ vào làm.
#[tokio::test]
async fn luot_sau_khong_che_luot_gop_ma_so_thieu() {
    for (earlier, later) in [(false, false), (false, true), (true, false), (true, true)] {
        TestDatabase::run(async |test| {
            let (chain, _) = chain(test).await;
            let app = &chain.app;
            let presence = app.api::<dyn AccountPresence>().unwrap();
            let (parent, child) = (&chain.parent, &chain.child);
            let stranger = app.tenant("stranger").await.unwrap();
            let old = account_made_now();
            let days = || test.clock().advance(Duration::from_hours(48));
            days();
            moved(app, "split", uuid(parent), uuid(&stranger)).await;
            days();
            merged_into(app, uuid(&stranger), child).await;
            forget_merges(app).await;
            // Sổ có lượt gộp khác, trước hay sau lượt nó thiếu.
            if earlier {
                moved(app, "merge", Uuid::now_v7(), uuid(child)).await;
            }
            days();
            if later {
                merged_into(app, Uuid::now_v7(), child).await;
                days();
            }
            let shop = NewTenant::new("shop", "Shop").parent_id(Some(uuid(child)));
            app.api::<TenantAdmin>().unwrap().create(Actor::system(), shop).await.unwrap();
            let shop = app.tenant("shop").await.unwrap();
            // Lượt tách chép bảng này (`copy_on_split`).
            let received = child.db().read_latest().find::<ReceivedRow>().all().await.unwrap();
            assert_eq!(received.len(), 1 + usize::from(later));
            let write = shop.db().begin_write().await.unwrap();
            for row in received {
                let tenant_id = autoxide_kernel::db::TenantKey::new(shop.id());
                write.insert(ReceivedRow { tenant_id, ..row }).exec().await.unwrap();
            }
            write.commit().await.unwrap();
            moved(app, "split", uuid(child), uuid(&shop)).await;
            days();
            let new = account_made_now();
            for id in [old, new] {
                deleted(parent, id).await;
            }
            for tenant in [child, &shop] {
                assert_eq!(presence.gone(tenant, &[old, new]).await.unwrap(), [new]);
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

/// Khách con nhận `stranger`, khách từng tách từ khách cha: một người có thể có tài khoản ở cả hai, dù sổ còn nói về lượt gộp đó hay không.
#[tokio::test]
async fn tai_khoan_o_khach_nhan_co_the_khong_phai_duy_nhat() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let app = &chain.app;
        let tenants = app.tenant_directory(&crate::testing::manifest());
        let (parent, child) = (&chain.parent, &chain.child);
        let stranger = app.tenant("stranger").await.unwrap();
        let id = account_made_now();
        assert!(is_only_account(&tenants, child, id).await.unwrap());
        test.clock().advance(Duration::from_hours(48));
        moved(app, "split", uuid(parent), uuid(&stranger)).await;
        merged_into(app, uuid(&stranger), child).await;
        assert!(!is_only_account(&tenants, child, id).await.unwrap());
        forget_merges(app).await;
        assert!(!is_only_account(&tenants, child, id).await.unwrap());
    })
    .await
    .unwrap();
}

/// Sổ đủ thì khách đã nhận một khách khác vẫn dọn nhân sự cũ của khách cha.
#[tokio::test]
async fn so_du_thi_khach_nhan_van_don() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let staff = account_made_now();
        test.clock().advance(Duration::from_hours(48));
        merged_into(&chain.app, Uuid::now_v7(), &chain.child).await;
        test.clock().advance(Duration::from_hours(48));
        deleted(&chain.parent, staff).await;
        assert_eq!(presence.gone(&chain.child, &[staff]).await.unwrap(), [staff]);
    })
    .await
    .unwrap();
}

/// Sổ mất hai lượt gộp: lần nghỉ ở giữa hai lượt không nói gì về thứ lượt sau đưa tới.
#[tokio::test]
async fn so_mat_hai_luot_thi_luot_muon_nhat_quyet() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let days = || test.clock().advance(Duration::from_hours(48));
        merged_into(&chain.app, Uuid::now_v7(), child).await;
        days();
        let between = account_made_now();
        days();
        deleted(parent, between).await;
        days();
        merged_into(&chain.app, Uuid::now_v7(), child).await;
        days();
        let after = account_made_now();
        days();
        deleted(parent, after).await;
        forget_merges(&chain.app).await;
        assert_eq!(presence.gone(child, &[between, after]).await.unwrap(), [after]);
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
