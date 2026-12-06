//! Lỗi tìm thấy ở lượt rà logic và thuật toán (06/12/2026). Mỗi test giữ một lỗi không quay lại.

use super::*;
use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

/// Khách mặc định có hai cửa hàng A, B dưới gốc.
async fn two_shops(database: &Database) -> (OrgId, OrgId) {
    let org = || OrgId::from_uuid(Uuid::now_v7());
    let (shop_a, shop_b) = (org(), org());
    let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, shop_a, root, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, shop_b, root, 8).await.unwrap();
    write.commit().await.unwrap();
    (shop_a, shop_b)
}

fn granted(names: &[(&str, OrgId)]) -> Principal {
    Principal::with_grants(
        Uuid::now_v7(),
        names.iter().map(|(name, org)| ((*name).to_owned(), Grant::new(*org, Scope::Subtree))),
    )
}

/// Lưu trữ bài cần quyền đăng ở nút của bài, như gỡ và bỏ lưu trữ.
#[tokio::test]
async fn luu_tru_bai_can_quyen_dang_o_nut_cua_bai() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let (shop_a, shop_b) = two_shops(&database).await;
        let ada = editor();
        let mut new = post("Shop A news");
        new.org_id = Some(shop_a.as_uuid());
        let of_a = content.create(&tenant, &ada, new).await.unwrap();
        content.publish(&tenant, &ada, of_a.id, None, None, false).await.unwrap();
        // Đọc được cả khách, chỉ đăng được ở B.
        let root = autoxide_kernel::tenancy::root_of(tenant.id());
        let publisher_b = granted(&[
            ("content.read", root),
            ("content.write", shop_b),
            ("content.publish", shop_b),
        ]);
        let archived = content.archive(&tenant, &publisher_b, of_a.id, None).await;
        assert_eq!(archived.unwrap_err().code(), "org_out_of_scope");
        let entry = content.get(&tenant, &ada, of_a.id).await.unwrap();
        assert_eq!(entry.status, "published");
    })
    .await
    .unwrap();
}

/// Trang cha phải thuộc website của trang con (cùng nút hay nút cấp trên): người của cửa hàng B
/// không gắn được trang của mình dưới trang của cửa hàng A (A sẽ không xoá, gỡ được trang của mình).
#[tokio::test]
async fn trang_cha_phai_cung_website() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let (shop_a, shop_b) = two_shops(&database).await;
        let ada = editor();
        let mut parent_a = page("A parent", None);
        parent_a.org_id = Some(shop_a.as_uuid());
        let parent_a = content.create(&tenant, &ada, parent_a).await.unwrap();
        let root = autoxide_kernel::tenancy::root_of(tenant.id());
        // Đọc được cả khách (thấy trang của A), chỉ viết được ở B.
        let writer_b = granted(&[("content.read", root), ("content.write", shop_b)]);
        let child = content.create(&tenant, &writer_b, page("B child", Some(parent_a.id))).await;
        let error = child.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Validation, "{error:?}");
        // Chuyển trang của B vào dưới trang của A: cũng bị chặn.
        let own = content.create(&tenant, &writer_b, page("B page", None)).await.unwrap();
        let moved = content.move_page(&tenant, &writer_b, own.id, Some(parent_a.id), None).await;
        assert_eq!(moved.unwrap_err().kind(), ErrorKind::Validation);
        // Người chỉ thấy B: trang của A như không có.
        let only_b = granted(&[("content.read", shop_b), ("content.write", shop_b)]);
        let child = content.create(&tenant, &only_b, page("B child", Some(parent_a.id))).await;
        let error = child.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Validation, "{error:?}");
        // Trang cha của cả khách (nút gốc), người gọi đọc được: được.
        let whole = content.create(&tenant, &ada, page("Whole", None)).await.unwrap();
        content.create(&tenant, &writer_b, page("Under whole", Some(whole.id))).await.unwrap();
        // Người chỉ đọc được B: trang nháp của cả khách như không có, trang đã đăng (hiện trên website của B)
        // thì được.
        let hidden = content.create(&tenant, &only_b, page("Under draft", Some(whole.id))).await;
        assert_eq!(hidden.unwrap_err().kind(), ErrorKind::Validation);
        content.publish(&tenant, &ada, whole.id, None, None, false).await.unwrap();
        content.create(&tenant, &only_b, page("Under public", Some(whole.id))).await.unwrap();
    })
    .await
    .unwrap();
}

/// Chuyển trang đang công khai cần quyền đăng ở nút của trang.
#[tokio::test]
async fn chuyen_trang_cong_khai_can_quyen_dang_o_nut_cua_trang() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let (shop_a, shop_b) = two_shops(&database).await;
        let ada = editor();
        let mut new = page("A page", None);
        new.org_id = Some(shop_a.as_uuid());
        let of_a = content.create(&tenant, &ada, new).await.unwrap();
        content.publish(&tenant, &ada, of_a.id, None, None, false).await.unwrap();
        let mut new = page("A parent", None);
        new.org_id = Some(shop_a.as_uuid());
        let parent = content.create(&tenant, &ada, new).await.unwrap();
        content.publish(&tenant, &ada, parent.id, None, None, false).await.unwrap();
        let mixed = granted(&[
            ("content.read", shop_a),
            ("content.write", shop_a),
            ("content.publish", shop_b),
        ]);
        let moved = content.move_page(&tenant, &mixed, of_a.id, Some(parent.id), None).await;
        assert_eq!(moved.unwrap_err().code(), "org_out_of_scope");
    })
    .await
    .unwrap();
}
