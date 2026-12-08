//! Lỗi tìm thấy ở lượt rà logic vòng 2 (06/12/2026), mức service. Mỗi test giữ một lỗi không quay lại.

use super::*;
use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, Site};

use crate::publishing::redirects::{RedirectInput, Resolved};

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

fn location(resolved: Result<Resolved, Error>) -> String {
    match resolved {
        Ok(Resolved::Redirect { location, .. }) => location,
        other => panic!("not a redirect: {other:?}"),
    }
}

/// Hai cửa hàng cùng đổi `/about`: mỗi website giữ chuyển hướng của mình; chuyển hướng làm tay của A không áp
/// cho website của B.
#[tokio::test]
async fn chuyen_huong_rieng_theo_website() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let (shop_a, shop_b) = two_shops(&database).await;
        let ada = editor();
        for (shop, new_slug) in [(shop_a, "company"), (shop_b, "team")] {
            let mut about = page("About", None);
            about.org_id = Some(shop.as_uuid());
            let about = content.create(&tenant, &ada, about).await.unwrap();
            content.publish(&tenant, &ada, about.id, None, None, false).await.unwrap();
            let rename = EntryFields { slug: Some(new_slug.into()), ..Default::default() };
            content.update(&tenant, &ada, about.id, rename, false, None).await.unwrap();
            content.publish(&tenant, &ada, about.id, None, None, false).await.unwrap();
        }
        let site_a = Site::of(&tenant, shop_a).await.unwrap();
        let site_b = Site::of(&tenant, shop_b).await.unwrap();
        assert_eq!(location(content.resolve(&tenant, &site_a, "en", "/about").await), "/company");
        assert_eq!(location(content.resolve(&tenant, &site_b, "en", "/about").await), "/team");

        let manual = RedirectInput {
            org_id: Some(shop_a.as_uuid()),
            locale: None,
            from_path: "/old".into(),
            to_entry_id: None,
            to_url: Some("https://example.com/a".into()),
            status_code: 301,
        };
        content.create_redirect(&tenant, &ada, manual.clone()).await.unwrap();
        assert_eq!(
            location(content.resolve(&tenant, &site_a, "en", "/old").await),
            "https://example.com/a"
        );
        let on_b = content.resolve(&tenant, &site_b, "en", "/old").await;
        assert_eq!(on_b.unwrap_err().code(), "content.not_found");
        // Cùng đường dẫn cho website B: được, không vấp chuyển hướng của A.
        let for_b = RedirectInput { org_id: Some(shop_b.as_uuid()), ..manual };
        content.create_redirect(&tenant, &ada, for_b).await.unwrap();
    })
    .await
    .unwrap();
}

/// Yêu cầu dịch của người khác: chỉ người đọc được bài gốc (theo nút) mới xem được.
#[tokio::test]
async fn yeu_cau_dich_cua_don_vi_khac_nhu_khong_co() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let (shop_a, shop_b) = two_shops(&database).await;
        let ada = editor();
        let mut new = post("Shop A news");
        new.org_id = Some(shop_a.as_uuid());
        let of_a = content.create(&tenant, &ada, new).await.unwrap();
        let now = autoxide_kernel::time::Timestamp::now();
        let id = Uuid::now_v7();
        let write = tenant.db().begin_write().await.unwrap();
        write
            .insert(crate::entity::translation_request::TranslationRequestRow {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                source_entry_id: of_a.id,
                source_revision_id: Uuid::now_v7(),
                target_locale: "vi".into(),
                target_entry_id: None,
                target_updated_at: None,
                status: "succeeded".into(),
                active_key: None,
                error_code: None,
                result_entry_id: None,
                created_by: Some(ada.user_id()),
                created_by_api_key_id: None,
                principal: None,
                created_at: now,
                updated_at: now,
            })
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let reader_b = granted(&[("content.read", shop_b)]);
        let seen = content.translation_request(&tenant, &reader_b, id).await;
        assert_eq!(seen.unwrap_err().code(), "content.translation_request_not_found");
        let reader_a = granted(&[("content.read", shop_a)]);
        content.translation_request(&tenant, &reader_a, id).await.unwrap();
    })
    .await
    .unwrap();
}

/// Bộ nháp chiến dịch của nút A: người viết của nút B không xem được.
#[tokio::test]
async fn bo_nhap_chien_dich_cua_don_vi_khac_nhu_khong_co() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let (shop_a, shop_b) = two_shops(&database).await;
        let id = Uuid::now_v7();
        let write = tenant.db().begin_write().await.unwrap();
        write
            .insert(crate::entity::campaign_draft::CampaignDraftRow {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                org_id: Some(shop_a.as_uuid()),
                promotion_id: Uuid::now_v7(),
                locale: "en".into(),
                channels: "[\"page\"]".into(),
                instruction: String::new(),
                banner_placement: None,
                newsletter_list_id: None,
                status: "succeeded".into(),
                tries: 1,
                error_code: None,
                results: None,
                principal: "{}".into(),
                requested_by: Uuid::now_v7(),
                created_at: autoxide_kernel::time::Timestamp::now(),
                finished_at: None,
            })
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let writer_b = granted(&[("content.read", shop_b), ("content.write", shop_b)]);
        let seen = content.campaign_drafts(&tenant, &writer_b, id).await;
        assert_eq!(seen.unwrap_err().code(), "content.campaign_draft_not_found");
        let writer_a = granted(&[("content.read", shop_a), ("content.write", shop_a)]);
        content.campaign_drafts(&tenant, &writer_a, id).await.unwrap();
    })
    .await
    .unwrap();
}

/// Người chỉ viết bài của mình (không `content.read`): trang nháp của người khác làm trang cha báo như
/// không có — như một ID bịa — không lộ nó tồn tại.
#[tokio::test]
async fn trang_cha_nhap_cua_nguoi_khac_nhu_khong_co() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let draft = content.create(&tenant, &ada, page("Draft", None)).await.unwrap();
        let root = root_of(tenant.id());
        let own_only = granted(&[("content.write_own", root)]);
        let codes = |error: Error| -> (ErrorKind, Vec<String>) {
            let kind = error.kind();
            let fields = error.fields().iter().map(|field| field.code.clone()).collect();
            (kind, fields)
        };
        let hidden = content.create(&tenant, &own_only, page("Child", Some(draft.id))).await;
        let made_up = content.create(&tenant, &own_only, page("Child", Some(Uuid::now_v7()))).await;
        assert_eq!(codes(hidden.unwrap_err()), codes(made_up.unwrap_err()));
    })
    .await
    .unwrap();
}

/// Khoá API rào theo nhánh A (có `content.manage`) chỉ quản lý chuyển hướng của website A: không tạo, xem, sửa,
/// xoá chuyển hướng của website B hay của cả khách. Chuyển hướng tới một trang của website khác bị từ chối.
#[tokio::test]
async fn chuyen_huong_theo_tam_cua_nguoi_quan_ly() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let (shop_a, shop_b) = two_shops(&database).await;
        let ada = editor();
        let input = |org: Option<OrgId>, from: &str| RedirectInput {
            org_id: org.map(|org| org.as_uuid()),
            locale: None,
            from_path: from.into(),
            to_entry_id: None,
            to_url: Some("https://example.com/".into()),
            status_code: 301,
        };
        let of_b = content.create_redirect(&tenant, &ada, input(Some(shop_b), "/b")).await.unwrap();
        let fenced = editor().with_fence(shop_a);
        for org in [Some(shop_b), None] {
            let refused = content.create_redirect(&tenant, &fenced, input(org, "/x")).await;
            assert_eq!(refused.unwrap_err().code(), "org_out_of_scope");
        }
        let own =
            content.create_redirect(&tenant, &fenced, input(Some(shop_a), "/a")).await.unwrap();
        let first = PageRequest::first(10, Order::Asc);
        let listed =
            content.list_redirects(&tenant, &fenced, None, None, None, &first).await.unwrap();
        assert_eq!(listed.data.iter().map(|row| row.id).collect::<Vec<_>>(), [own.id]);
        let missing = content.get_redirect(&tenant, &fenced, of_b.id).await.unwrap_err();
        assert_eq!(missing.code(), "content.redirect_not_found");
        let missing = content.delete_redirect(&tenant, &fenced, of_b.id).await.unwrap_err();
        assert_eq!(missing.code(), "content.redirect_not_found");

        // Chuyển hướng của website A tới trang của website B: người đọc của A sẽ tới một trang không có.
        let mut new = page("B page", None);
        new.org_id = Some(shop_b.as_uuid());
        let b_page = content.create(&tenant, &ada, new).await.unwrap();
        content.publish(&tenant, &ada, b_page.id, None, None, false).await.unwrap();
        let mut across = input(Some(shop_a), "/to-b");
        across.to_url = None;
        across.to_entry_id = Some(b_page.id);
        let refused = content.create_redirect(&tenant, &ada, across).await.unwrap_err();
        let codes: Vec<String> = refused.fields().iter().map(|field| field.code.clone()).collect();
        assert_eq!(codes, ["other_website"]);
    })
    .await
    .unwrap();
}

/// Người viết được ở nút B mà không có `content.read`: trang nháp của nút A làm trang cha báo như không có —
/// như một ID bịa — không lộ nó tồn tại.
#[tokio::test]
async fn nguoi_viet_khong_quyen_doc_khong_thay_trang_nhap_don_vi_khac() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let (shop_a, shop_b) = two_shops(&database).await;
        let ada = editor();
        let mut draft = page("A draft", None);
        draft.org_id = Some(shop_a.as_uuid());
        let draft = content.create(&tenant, &ada, draft).await.unwrap();
        let writer_b = granted(&[("content.write", shop_b)]);
        let codes = |error: Error| -> Vec<String> {
            error.fields().iter().map(|field| field.code.clone()).collect()
        };
        let hidden = content.create(&tenant, &writer_b, page("Child", Some(draft.id))).await;
        let made_up = content.create(&tenant, &writer_b, page("Child", Some(Uuid::now_v7()))).await;
        assert_eq!(codes(hidden.unwrap_err()), codes(made_up.unwrap_err()));
    })
    .await
    .unwrap();
}
