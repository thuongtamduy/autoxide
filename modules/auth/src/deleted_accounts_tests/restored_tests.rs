//! Một database được khôi phục từ bản sao lưu cũ hơn các database còn lại.

use super::*;
use crate::user::entity::UserRow;

/// Dữ liệu của một khách bị gộp vừa sang `tenant`, ghi như lượt gộp thật: phần của module này, và sổ của kernel.
async fn merged_into(app: &TestApp, from: &TenantContext, tenant: &TenantContext) {
    let write = tenant.db().begin_write().await.unwrap();
    after_merge(&write, tenant.id()).await.unwrap();
    write.commit().await.unwrap();
    moved(app, "merge", uuid(from), uuid(tenant)).await;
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
            merged_into(app, &stranger, if into_parent { parent } else { child }).await;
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
            let read = parent.db().read_latest();
            let row = read.find::<UserRow>().filter(UserRow::ID.eq(back)).one().await;
            let row = row.unwrap().unwrap();
            for id in [back, other] {
                services.users.delete(parent, Actor::system(), id).await.unwrap();
                assert!(presence.forget_on_request(child, Actor::system(), id).await.unwrap());
            }
            test.clock().advance(Duration::from_hours(48));
            // Dấu ở khách cha còn lại: bản cũ chỉ đưa dòng tài khoản về.
            let write = parent.db().begin_write().await.unwrap();
            write.insert(row).exec().await.unwrap();
            write.commit().await.unwrap();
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
