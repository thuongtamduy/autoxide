//! Lỗi tìm thấy ở lượt rà logic vòng 2 (06/12/2026). Mỗi test giữ một lỗi không quay lại.

use super::*;
use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

/// Số gộp của thư viện (tóm tắt, số item của thư mục, của nhãn) chỉ đếm item người gọi được thấy: người bán
/// B không biết gian hàng A có bao nhiêu file, nặng bao nhiêu.
#[tokio::test]
async fn so_dem_chi_tinh_media_trong_pham_vi() {
    TestDatabase::run(async |test| {
        let (media, _, database) = service(test, limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let org = || OrgId::from_uuid(Uuid::now_v7());
        let (seller_a, seller_b) = (org(), org());
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, seller_a, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, seller_b, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let seller = |unit: OrgId| {
            Principal::with_grants(
                Uuid::now_v7(),
                ["media.read", "media.write"]
                    .map(|name| (name.to_owned(), Grant::new(unit, Scope::Subtree))),
            )
        };
        let (a, b) = (seller(seller_a), seller(seller_b));
        let folder = media.create_folder(&tenant, &editor(), "Chung", None).await.unwrap();
        let png = samples::png(8, 8);
        let mut new = upload("a.png", "image/png");
        new.folder_id = Some(folder.id);
        new.tags = vec!["sale".to_owned()];
        media.upload(&tenant, &a, new, body(&png)).await.unwrap();

        let summary = media.summary(&tenant, &b).await.unwrap();
        assert_eq!((summary.items, summary.bytes, summary.images_missing_alt), (0, 0, 0));
        let counts = media.folder_item_counts(&tenant, &b, &[folder.id]).await.unwrap();
        assert!(counts.is_empty(), "{counts:?}");
        let tags = media
            .list_tags(&tenant, &b, None, crate::library::tags::TagSort::Name, &page(10))
            .await
            .unwrap();
        assert!(tags.data.iter().all(|tag| tag.items == 0), "{:?}", tags.data);
        // Xoá thư mục còn item của A: từ chối, nhưng không nêu số item B không thấy.
        let busy = media.delete_folder(&tenant, &b, folder.id).await.unwrap_err();
        assert_eq!(busy.code(), "media.folder_not_empty");
        let items: Vec<(String, String)> =
            busy.params().map(|(name, value)| (name.to_owned(), value.to_owned())).collect();
        assert!(items.contains(&("items".to_owned(), "0".to_owned())), "{items:?}");
        // Người của A vẫn thấy số của mình.
        assert_eq!(media.summary(&tenant, &a).await.unwrap().items, 1);
        let counts = media.folder_item_counts(&tenant, &a, &[folder.id]).await.unwrap();
        assert_eq!(counts.get(&folder.id), Some(&1));
    })
    .await
    .unwrap();
}
