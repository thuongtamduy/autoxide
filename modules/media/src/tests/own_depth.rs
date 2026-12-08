//! Độ sâu `own` chỉ tới item có người tải lên là chính người gọi (G20 B4a): item mất người tải lên (tài khoản bị xoá)
//! không còn là "của" ai — trước đây `require_at` coi item đó như loại không có chủ nên người độ sâu `own` mở / sửa
//! được qua ID, dù danh sách (`scope` theo cột người tải lên) đã không hiện nó.

use super::*;
use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::tenancy::{OrgTree, TenantContext};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

#[tokio::test]
async fn do_sau_own_khong_toi_item_mat_nguoi_tai_len() {
    TestDatabase::run(async |test| {
        let (media, _, database) = service(test, limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        write.commit().await.unwrap();
        let own = Principal::with_grants(
            Uuid::now_v7(),
            ["media.read", "media.write"]
                .map(|name| (name.to_owned(), Grant::new(root, Scope::Own))),
        );
        let item = media
            .upload(&tenant, &own, upload("a.png", "image/png"), body(&samples::png(4, 4)))
            .await
            .unwrap()
            .item;
        // Của mình: mở và sửa được.
        media.get(&tenant, &own, item.id).await.unwrap();
        media.trash(&tenant, &own, item.id).await.unwrap();
        media.restore(&tenant, &own, item.id).await.unwrap();

        // Người tải lên bị xoá (sự kiện xoá tài khoản bỏ liên kết item tới người đó).
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        write
            .update::<Item>()
            .set(Item::UPLOADED_BY, None)
            .filter(Item::ID.eq(item.id))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();

        let hidden = media.get(&tenant, &own, item.id).await.unwrap_err();
        assert_eq!(hidden.code(), "media.item_not_found");
        assert!(media.trash(&tenant, &own, item.id).await.is_err());
        let listed = media.list(&tenant, &own, &ItemFilter::default(), &page(10)).await.unwrap();
        assert!(listed.data.is_empty());
        // Người có quyền cả khách vẫn thấy.
        media.get(&tenant, &editor(), item.id).await.unwrap();
    })
    .await
    .unwrap();
}

/// Item vừa mất người tải lên mà bản sao đọc còn ghi người đó: người độ sâu `own` không xoá hẳn được — quyền xét trên
/// bản vừa commit.
#[tokio::test]
async fn ban_sao_tre_khong_giu_quyen_xoa_han() {
    TestDatabase::run(async |test| {
        let (media, _, database) = service(test, limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        write.commit().await.unwrap();
        let own = Principal::with_grants(
            Uuid::now_v7(),
            ["media.read", "media.write", "media.purge"]
                .map(|name| (name.to_owned(), Grant::new(root, Scope::Own))),
        );
        let item = media
            .upload(&tenant, &own, upload("a.png", "image/png"), body(&samples::png(4, 4)))
            .await
            .unwrap()
            .item;
        media.trash(&tenant, &own, item.id).await.unwrap();
        test.freeze_reads(&database).await.unwrap();
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        write
            .update::<Item>()
            .set(Item::UPLOADED_BY, None)
            .filter(Item::ID.eq(item.id))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();

        assert!(media.purge(&tenant, &own, item.id).await.is_err());
        // Item còn trong thùng rác: người có quyền cả khách vẫn xoá hẳn được.
        media.purge(&tenant, &editor(), item.id).await.unwrap();
    })
    .await
    .unwrap();
}
