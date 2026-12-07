//! Lỗi tìm thấy ở lượt rà logic vòng 2 (06/12/2026), qua HTTP. Mỗi test giữ một lỗi không quay lại.

use super::*;
use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

fn layout(sections: Value) -> Value {
    json!({"type": "layout", "schema": 1, "sections": sections})
}

/// Khu dùng chung của cửa hàng A không đặt được vào trang của cửa hàng B: bố cục của A không lên website
/// của B, kể cả khi người của B biết ID của khu.
#[tokio::test]
async fn khu_dung_chung_khong_dung_cheo_don_vi() {
    TestDatabase::run(async |test| {
        let (a, b) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let grants = [("content.read", Scope::Subtree), ("content.write", Scope::Subtree)];
        let media: Arc<dyn Media> = Arc::new(FakeMedia::new().tagging_locale());
        let text: Arc<dyn TextModel> = Arc::new(FakeTextModel::disabled());
        let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::disabled());
        let app = TestApp::builder(test)
            .member("north", 1, a, &grants)
            .member("south", 2, b, &grants)
            .provide::<dyn Media>(media)
            .provide::<dyn TextModel>(text)
            .provide::<dyn Embedder>(embedder)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, b, root, 8).await.unwrap();
        write.commit().await.unwrap();

        let section = json!({"name": "Sale A", "org_id": a.as_uuid(), "layout": layout(json!([
            {"id": "h", "block": "content.heading", "props": {"text": "Chỉ của A"}}
        ]))});
        let created =
            send(&app, "POST", "/shared-sections", Some("north"), &[], Some(section)).await;
        assert_eq!(created.status_code(), StatusCode::CREATED, "{}", created.json());
        let section_id = created.json()["data"]["id"].as_str().unwrap().to_owned();

        let page = send(
            &app,
            "POST",
            "/entries",
            Some("south"),
            &[],
            Some(json!({"kind": "page", "title": "Trang B"})),
        )
        .await;
        assert_eq!(page.status_code(), StatusCode::CREATED, "{}", page.json());
        let id = page.json()["data"]["id"].as_str().unwrap().to_owned();
        let etag = send(&app, "GET", &format!("/entries/{id}"), Some("south"), &[], None)
            .await
            .header("etag")
            .to_owned();
        let saved = send(
            &app,
            "PUT",
            &format!("/entries/{id}/layout"),
            Some("south"),
            &[("if-match", &etag)],
            Some(json!({"layout": layout(json!([
                {"id": "s", "block": "content.shared_section", "props": {"id": section_id}}
            ]))})),
        )
        .await;
        assert_eq!(saved.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", saved.json());
        assert_eq!(
            saved.json()["errors"][0]["code"],
            "shared_section_not_found",
            "{}",
            saved.json()
        );
    })
    .await
    .unwrap();
}
