//! Độ sâu `own` khi ghi mục nội dung: ĐỌC mục của mình được ở mọi nút; GHI (tạo, sửa, đăng, gỡ, dời, xoá, gắn thẻ…)
//! mục của mình chỉ khi nút của mục nằm trong nhánh của nút được cấp `own`; nút đang khoá thì `org_frozen`. Chạy trên
//! SQLite và Postgres.

use super::*;
use autoxide_kernel::access::{Grant, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

/// Cây gốc → A, B; A → A1. `own` giữ mọi quyền viết của content ở A với độ sâu `own`.
struct Tree {
    a: OrgId,
    b: OrgId,
    a1: OrgId,
}

async fn own_app(test: &TestDatabase) -> (TestApp, Tree) {
    let org = || OrgId::from_uuid(Uuid::now_v7());
    let tree = Tree { a: org(), b: org(), a1: org() };
    let grants = [
        ("content.read", Scope::Own),
        ("content.write", Scope::Own),
        ("content.publish", Scope::Own),
        ("content.delete", Scope::Own),
    ];
    let media: Arc<dyn Media> = Arc::new(FakeMedia::new().tagging_locale());
    let text: Arc<dyn TextModel> = Arc::new(FakeTextModel::disabled());
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::disabled());
    // `mixed`: đọc cả khách (subtree ở gốc) nhưng chỉ viết `own` ở A.
    let root = autoxide_kernel::tenancy::root_of(DEFAULT_TENANT);
    let mixed = Principal::with_grants(
        Uuid::from_u128(5),
        [
            ("content.read".to_owned(), Grant::new(root, Scope::Subtree)),
            ("content.write".to_owned(), Grant::new(tree.a, Scope::Own)),
        ],
    );
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_CONTENT_PREVIEW_SECRET", SECRET)
        .member("own", 4, tree.a, &grants)
        .principal("mixed", mixed)
        .provide::<dyn Media>(media)
        .provide::<dyn TextModel>(text)
        .provide::<dyn Embedder>(embedder)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, tree.a, root, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, tree.b, root, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, tree.a1, tree.a, 8).await.unwrap();
    write.commit().await.unwrap();
    (app, tree)
}

/// Tạo mục `kind` tên `title` ở nút `org`; trả ID.
async fn create(app: &TestApp, kind: &str, title: &str, org: OrgId) -> String {
    create_as(app, "own", kind, title, org).await
}

async fn create_as(app: &TestApp, who: &str, kind: &str, title: &str, org: OrgId) -> String {
    let body = json!({"kind": kind, "title": title, "org_id": org.as_uuid()});
    let created = send(app, "POST", "/entries", Some(who), &[], Some(body)).await;
    assert_eq!(created.status_code(), StatusCode::CREATED, "{}", created.json());
    created.json()["data"]["id"].as_str().unwrap().to_owned()
}

/// `ETag` hiện tại của mục `id` (đọc được thì 200).
async fn etag(app: &TestApp, id: &str) -> String {
    etag_as(app, "own", id).await
}

async fn etag_as(app: &TestApp, who: &str, id: &str) -> String {
    let read = send(app, "GET", &format!("/entries/{id}"), Some(who), &[], None).await;
    assert_eq!(read.status_code(), StatusCode::OK, "{}", read.json());
    read.header("etag").to_owned()
}

/// Gọi lệnh ghi `method uri` trên mục `id` với `If-Match` hiện tại; trả (status, code lỗi).
async fn write_call(
    app: &TestApp,
    method: &str,
    uri: &str,
    id: &str,
    body: Option<Value>,
) -> (StatusCode, Option<String>) {
    write_as(app, "own", method, uri, id, body).await
}

async fn write_as(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    id: &str,
    body: Option<Value>,
) -> (StatusCode, Option<String>) {
    let tag = etag_as(app, who, id).await;
    let answer = send(app, method, uri, Some(who), &[("if-match", &tag)], body).await;
    let status = answer.status_code();
    let code = if answer.body().is_empty() {
        None
    } else {
        answer.json()["code"].as_str().map(str::to_owned)
    };
    (status, code)
}

/// Dời mục `id` sang nút `org` bằng SQL (vd người khác đã dời nó tới đó).
async fn move_to(app: &TestApp, id: &str, org: OrgId) {
    set_column(app, id, "org_id", Some(org.as_uuid())).await;
}

/// Đặt cột uuid `column` của mục `id` bằng SQL.
async fn set_column(app: &TestApp, id: &str, column: &str, value: Option<Uuid>) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    write
        .sql(&format!("UPDATE content_entries SET {column} = :value WHERE id = :id"))
        .bind("value", value)
        .bind("id", Uuid::parse_str(id).unwrap())
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Trong nhánh của grant (A, A1): tạo, sửa, đăng, gỡ, xoá mục của mình được. Ở nhánh anh em B: tạo bị 403
/// `org_out_of_scope`; mục của mình bị dời sang B vẫn đọc được (theo ID, danh sách, link xem trước) nhưng mọi lệnh ghi
/// đều 403 `org_out_of_scope`.
#[tokio::test]
async fn own_ghi_chi_trong_nhanh_cua_grant() {
    TestDatabase::run(async |test| {
        let (app, tree) = own_app(test).await;
        let inside = create(&app, "post", "Trong A1", tree.a1).await;
        let body = json!({"kind": "post", "title": "Ở B", "org_id": tree.b.as_uuid()});
        let refused = send(&app, "POST", "/entries", Some("own"), &[], Some(body)).await;
        assert_eq!(
            (refused.status_code(), refused.json()["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("org_out_of_scope")),
            "{}",
            refused.json()
        );

        // Trong nhánh: đủ vòng sửa → đăng → gỡ → xoá.
        let path = format!("/entries/{inside}");
        let patch = Some(json!({"excerpt": "sửa"}));
        assert_eq!(write_call(&app, "PATCH", &path, &inside, patch).await.0, StatusCode::OK);
        for action in ["publish", "unpublish"] {
            let uri = format!("{path}/{action}");
            let (status, code) = write_call(&app, "POST", &uri, &inside, None).await;
            assert_eq!(status, StatusCode::OK, "{action}: {code:?}");
        }
        let terms = Some(json!({"term_ids": []}));
        let (status, code) =
            write_call(&app, "PUT", &format!("{path}/terms"), &inside, terms).await;
        assert_eq!(status, StatusCode::OK, "terms: {code:?}");

        // Mục của mình nằm ở B: đọc được, ghi thì không.
        let post = create(&app, "post", "Bị dời sang B", tree.a).await;
        let page = create(&app, "page", "Trang bị dời sang B", tree.a).await;
        let published = create(&app, "post", "Đã đăng rồi dời", tree.a).await;
        let uri = format!("/entries/{published}/publish");
        assert_eq!(write_call(&app, "POST", &uri, &published, None).await.0, StatusCode::OK);
        for id in [&post, &page, &published] {
            move_to(&app, id, tree.b).await;
        }
        let listed = send(&app, "GET", "/entries?limit=50", Some("own"), &[], None).await;
        assert_eq!(listed.status_code(), StatusCode::OK, "{}", listed.json());
        let listed = listed.json();
        let seen = listed["data"].as_array().unwrap().iter().any(|entry| entry["id"] == post);
        assert!(seen, "danh sách vẫn có mục của mình ở B: {listed}");
        let preview =
            send(&app, "POST", &format!("/entries/{post}/preview-token"), Some("own"), &[], None)
                .await;
        assert_eq!(preview.status_code(), StatusCode::OK, "xem trước chỉ đọc: {}", preview.json());

        let cases: Vec<(&str, String, &String, Option<Value>)> = vec![
            ("PATCH", format!("/entries/{post}"), &post, Some(json!({"excerpt": "x"}))),
            ("POST", format!("/entries/{post}/publish"), &post, None),
            ("POST", format!("/entries/{published}/unpublish"), &published, None),
            ("POST", format!("/entries/{published}/archive"), &published, None),
            ("POST", format!("/entries/{post}/request-review"), &post, None),
            ("PUT", format!("/entries/{post}/terms"), &post, Some(json!({"term_ids": []}))),
            ("PUT", format!("/entries/{post}/authors"), &post, Some(json!({"author_ids": []}))),
            ("POST", format!("/entries/{page}/move"), &page, Some(json!({"parent_id": null}))),
            ("POST", format!("/entries/{post}/edit-lock"), &post, None),
            ("DELETE", format!("/entries/{post}"), &post, None),
        ];
        for (method, uri, id, body) in cases {
            let (status, code) = write_call(&app, method, &uri, id, body).await;
            assert_eq!(
                (status, code.as_deref()),
                (StatusCode::FORBIDDEN, Some("org_out_of_scope")),
                "{method} {uri}"
            );
        }
        // Không lệnh nào đổi được mục: vẫn đọc được, nội dung và trạng thái như cũ.
        let read = send(&app, "GET", &format!("/entries/{post}"), Some("own"), &[], None).await;
        assert_eq!(read.status_code(), StatusCode::OK);
        assert_ne!(read.json()["data"]["excerpt"], json!("x"));
        assert_eq!(read.json()["data"]["status"], json!("draft"));
        let read =
            send(&app, "GET", &format!("/entries/{published}"), Some("own"), &[], None).await;
        assert_eq!(read.json()["data"]["status"], json!("published"));
    })
    .await
    .unwrap();
}

/// Nút của mục đang khoá: ghi bị 403 `org_frozen` (cả khi nút nằm trong nhánh của grant), đọc vẫn được.
#[tokio::test]
async fn own_nut_khoa_thi_org_frozen() {
    TestDatabase::run(async |test| {
        let (app, tree) = own_app(test).await;
        let id = create(&app, "post", "Trong A1", tree.a1).await;
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, DEFAULT_TENANT, tree.a, false).await.unwrap();
        write.commit().await.unwrap();
        let path = format!("/entries/{id}");
        let cases: Vec<(&str, String, Option<Value>)> = vec![
            ("PATCH", path.clone(), Some(json!({"excerpt": "x"}))),
            ("POST", format!("{path}/publish"), None),
            ("DELETE", path.clone(), None),
        ];
        for (method, uri, body) in cases {
            let (status, code) = write_call(&app, method, &uri, &id, body).await;
            assert_eq!(
                (status, code.as_deref()),
                (StatusCode::FORBIDDEN, Some("org_frozen")),
                "{method} {uri}"
            );
        }
        let read = send(&app, "GET", &path, Some("own"), &[], None).await;
        assert_eq!(read.status_code(), StatusCode::OK, "đọc vẫn được");
    })
    .await
    .unwrap();
}

/// Kiểm lại TRONG transaction: bản sao đọc đứng yên (chưa thấy nút A vừa bị khoá) thì kiểm sớm trên kết nối đọc
/// cho qua, nhưng lần kiểm trong transaction ghi thấy cây mới nhất và trả 403 `org_frozen` — không lệnh nào ghi được.
#[tokio::test]
async fn kiem_lai_trong_transaction_khi_ban_sao_doc_tre() {
    TestDatabase::run(async |test| {
        let (app, tree) = own_app(test).await;
        let id = create(&app, "post", "Trong A1", tree.a1).await;
        let tag = etag(&app, &id).await;
        test.freeze_reads(app.database()).await.unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, DEFAULT_TENANT, tree.a, false).await.unwrap();
        write.commit().await.unwrap();
        let path = format!("/entries/{id}");
        let cases: Vec<(&str, String, Option<Value>)> = vec![
            ("PATCH", path.clone(), Some(json!({"excerpt": "x"}))),
            ("POST", format!("{path}/publish"), None),
            ("POST", format!("{path}/request-review"), None),
            ("PUT", format!("{path}/terms"), Some(json!({"term_ids": []}))),
            ("DELETE", path.clone(), None),
        ];
        for (method, uri, body) in cases {
            let answer = send(&app, method, &uri, Some("own"), &[("if-match", &tag)], body).await;
            assert_eq!(
                (answer.status_code(), answer.json()["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("org_frozen")),
                "{method} {uri}"
            );
        }
    })
    .await
    .unwrap();
}

/// Mục mất người tạo (tài khoản bị xoá: `created_by` NULL) là của không ai: độ sâu `own` không đọc, không ghi được nó
/// — kể cả ở đúng nút của grant — như danh sách không hiện nó.
#[tokio::test]
async fn muc_khong_con_nguoi_tao_ngoai_tam_own() {
    TestDatabase::run(async |test| {
        let (app, tree) = own_app(test).await;
        let id = create(&app, "post", "Mồ côi ở A", tree.a).await;
        let tag = etag(&app, &id).await;
        set_column(&app, &id, "created_by", None).await;
        let path = format!("/entries/{id}");
        let read = send(&app, "GET", &path, Some("own"), &[], None).await;
        assert_eq!(read.status_code(), StatusCode::NOT_FOUND, "{}", read.json());
        let listed = send(&app, "GET", "/entries?limit=50", Some("own"), &[], None).await.json();
        assert!(listed["data"].as_array().unwrap().iter().all(|entry| entry["id"] != id.as_str()));
        let patch = Some(json!({"excerpt": "x"}));
        let answer = send(&app, "PATCH", &path, Some("own"), &[("if-match", &tag)], patch).await;
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{}", answer.json());
        let answer = send(&app, "DELETE", &path, Some("own"), &[("if-match", &tag)], None).await;
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{}", answer.json());
    })
    .await
    .unwrap();
}

/// Đọc rộng (`content.read` cả khách) nhưng viết `own` ở A: mục của mình ở B thấy được nên lệnh ghi trả 403
/// `org_out_of_scope` (không phải 404); trong nhánh A thì sửa được.
#[tokio::test]
async fn doc_rong_viet_own_thi_403_ngoai_nhanh() {
    TestDatabase::run(async |test| {
        let (app, tree) = own_app(test).await;
        let inside = create_as(&app, "mixed", "post", "Trong A", tree.a).await;
        let outside = create_as(&app, "mixed", "post", "Bị dời sang B", tree.a).await;
        move_to(&app, &outside, tree.b).await;
        let patch = || Some(json!({"excerpt": "x"}));
        let uri = format!("/entries/{inside}");
        let (status, code) = write_as(&app, "mixed", "PATCH", &uri, &inside, patch()).await;
        assert_eq!(status, StatusCode::OK, "{code:?}");
        let uri = format!("/entries/{outside}");
        let (status, code) = write_as(&app, "mixed", "PATCH", &uri, &outside, patch()).await;
        assert_eq!((status, code.as_deref()), (StatusCode::FORBIDDEN, Some("org_out_of_scope")));
    })
    .await
    .unwrap();
}

/// Sửa bố cục bằng JSON Patch trên mục người gọi không thấy: 404 ngay, op `test` không dò được nội dung (sai hay đúng
/// giá trị đều cùng một câu trả lời).
#[tokio::test]
async fn patch_bo_cuc_muc_khong_thay_khong_do_duoc_noi_dung() {
    TestDatabase::run(async |test| {
        let (app, tree) = own_app(test).await;
        let id = create_as(&app, "mixed", "page", "Của người khác", tree.a).await;
        for value in ["page", "doc", "layout"] {
            let operations = json!([{"op": "test", "path": "/type", "value": value}]);
            let answer = send(
                &app,
                "PATCH",
                &format!("/entries/{id}/layout"),
                Some("own"),
                &[("if-match", "*")],
                Some(operations),
            )
            .await;
            assert_eq!(
                (answer.status_code(), answer.json()["code"].as_str()),
                (StatusCode::NOT_FOUND, Some("content.not_found")),
                "{value}"
            );
        }
    })
    .await
    .unwrap();
}
