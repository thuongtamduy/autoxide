//! Ghi chú theo nút của cây tổ chức — ví dụ mẫu của "dữ liệu theo nút": độ sâu
//! `own` / `unit` / `subtree` / `tenant` quyết ai thấy gì, nhánh anh em không thấy nhau, nút đang
//! khoá không ghi được, người làm ở nhiều nút phải chọn nút. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, branch_leak_check};
use serde_json::{Value, json};
use uuid::Uuid;

const MARKER: &str = "marker-branch-a";

/// Cây gốc → A, B; A → A1. ID biết trước để khai người dùng giả, dựng cây sau khi có app.
struct Tree {
    a: OrgId,
    b: OrgId,
    a1: OrgId,
}

const READ: &str = "notes.read";
const WRITE: &str = "notes.write";
const PERSONAL: &str = "notes.read_personal";

async fn app(test: &TestDatabase) -> (TestApp, Tree) {
    let org = || OrgId::from_uuid(Uuid::now_v7());
    let tree = Tree { a: org(), b: org(), a1: org() };
    let app = TestApp::builder(test)
        .member(
            "north",
            1,
            tree.a,
            &[(READ, Scope::Subtree), (WRITE, Scope::Subtree), (PERSONAL, Scope::Subtree)],
        )
        .member(
            "south",
            2,
            tree.b,
            &[(READ, Scope::Subtree), (WRITE, Scope::Subtree), (PERSONAL, Scope::Subtree)],
        )
        .member("unit", 3, tree.a, &[(READ, Scope::Unit), (PERSONAL, Scope::Unit)])
        .member("own", 4, tree.a, &[(READ, Scope::Own), (WRITE, Scope::Own)])
        .member(
            "boss",
            5,
            root_of(DEFAULT_TENANT),
            &[(READ, Scope::Tenant), (WRITE, Scope::Tenant), (PERSONAL, Scope::Tenant)],
        )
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

async fn call(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1/notes{uri}")).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

async fn create(app: &TestApp, who: &str, title: &str, org: Option<OrgId>) -> String {
    let mut body = json!({"title": title, "body": MARKER});
    if let Some(org) = org {
        body["org_id"] = json!(org.as_uuid());
    }
    let (status, created) = call(app, "POST", "", who, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

async fn titles(app: &TestApp, who: &str) -> Vec<String> {
    let (status, listed) = call(app, "GET", "?order=asc", who, None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| note["title"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn do_sau_quyet_dinh_ai_thay_ghi_chu() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let in_a = create(&app, "north", "in A", Some(tree.a)).await;
        let in_a1 = create(&app, "north", "in A1", Some(tree.a1)).await;
        create(&app, "own", "own in A", None).await;

        assert_eq!(titles(&app, "north").await, ["in A", "in A1", "own in A"], "subtree ở A");
        assert_eq!(titles(&app, "unit").await, ["in A", "own in A"], "unit ở A: không thấy A1");
        assert_eq!(titles(&app, "own").await, ["own in A"], "own: chỉ của mình");
        assert_eq!(titles(&app, "boss").await.len(), 3, "toàn khách");
        assert!(titles(&app, "south").await.is_empty(), "nhánh anh em");

        // Một ghi chú ngoài phạm vi: 404 khi đọc, sửa, xoá — không lộ là có.
        for (method, body) in
            [("GET", None), ("PATCH", Some(json!({"body": "x"}))), ("DELETE", None)]
        {
            let (status, problem) =
                call(&app, method, &format!("/{in_a1}"), "south", body.clone()).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method}: {problem}");
            assert_eq!(problem["code"], "notes.note_not_found");
        }
        // Đọc được nhưng không ghi được: 403.
        let (status, problem) =
            call(&app, "PATCH", &format!("/{in_a}"), "unit", Some(json!({"body": "x"}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        // Tạo ở nút ngoài phạm vi: 403 `org_out_of_scope` (người gọi tự nêu nút).
        let body = json!({"title": "elsewhere", "org_id": tree.a.as_uuid()});
        let (status, problem) = call(&app, "POST", "", "south", Some(body)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("org_out_of_scope")),
            "{problem}"
        );

        // Bài rò rỉ giữa hai nhánh: người của B không thấy gì của A, qua mọi GET và tool chỉ đọc.
        let seeded = [("id", in_a), ("id", in_a1)];
        let leaks = branch_leak_check(&app, "south", MARKER, &seeded).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Độ sâu `own` khi ghi: người giữ `notes.write` ở A với độ sâu `own` tạo ghi chú trong nhánh A (A, A1) được, ở nhánh
/// anh em B thì 403 `org_out_of_scope`. Ghi chú của chính họ nằm ở B (vd người khác dời tới) vẫn đọc được (danh sách và
/// theo ID) nhưng sửa, xoá thì 403 — đọc theo chủ bản ghi ở mọi nơi, ghi chỉ trong nhánh của grant.
#[tokio::test]
async fn own_tao_va_sua_chi_trong_nhanh_cua_grant() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        create(&app, "own", "own in A1", Some(tree.a1)).await;
        let body = json!({"title": "own in B", "org_id": tree.b.as_uuid()});
        let (status, problem) = call(&app, "POST", "", "own", Some(body)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("org_out_of_scope")),
            "{problem}"
        );

        let moved = create(&app, "own", "moved to B", Some(tree.a)).await;
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        write
            .sql("UPDATE notes_note SET org_id = :org WHERE title = 'moved to B'")
            .bind("org", tree.b.as_uuid())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        assert_eq!(titles(&app, "own").await, ["own in A1", "moved to B"]);
        let (status, _) = call(&app, "GET", &format!("/{moved}"), "own", None).await;
        assert_eq!(status, StatusCode::OK, "đọc bản ghi của mình ở B");
        for (method, body) in [("PATCH", Some(json!({"body": "x"}))), ("DELETE", None)] {
            let (status, problem) = call(&app, method, &format!("/{moved}"), "own", body).await;
            assert_eq!(
                (status, problem["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("org_out_of_scope")),
                "{method}: {problem}"
            );
        }
        // Tự chia `editor` cho mình (hay cho người khác) để mở lại quyền ghi: quản lý chia sẻ cũng là ghi lên ghi chú
        // nên theo cùng luật ghi — ghi chú ngoài nhánh coi như không có (404), không tạo chia sẻ nào.
        for subject in [4, 1] {
            let body = json!({
                "object_kind": "notes.note", "object_id": moved, "subject_kind": "user",
                "subject_id": Uuid::from_u128(subject), "relation": "editor",
            });
            let answer = app
                .request(Method::POST, "/api/v1/kernel/shares")
                .token("own")
                .json(body)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{}", answer.json());
        }
        let (status, _) =
            call(&app, "PATCH", &format!("/{moved}"), "own", Some(json!({"body": "x"}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // Ghi chú của mình trong nhánh: vẫn chia được.
        let inside = create(&app, "own", "own in A", Some(tree.a)).await;
        let body = json!({
            "object_kind": "notes.note", "object_id": inside, "subject_kind": "user",
            "subject_id": Uuid::from_u128(1), "relation": "editor",
        });
        let answer =
            app.request(Method::POST, "/api/v1/kernel/shares").token("own").json(body).send().await;
        assert_eq!(answer.unwrap().status_code(), StatusCode::CREATED);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nut_khoa_khong_ghi_duoc_va_nut_mac_dinh() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "in A1", Some(tree.a1)).await;
        // Mặc định khi không nêu nút: nút duy nhất của người tạo (A cho `north`), gốc cho `boss`.
        let (_, made) = call(&app, "POST", "", "north", Some(json!({"title": "default"}))).await;
        assert_eq!(made["data"]["org_id"], tree.a.as_uuid().to_string());
        let (_, made) = call(&app, "POST", "", "boss", Some(json!({"title": "boss"}))).await;
        assert_eq!(made["data"]["org_id"], DEFAULT_TENANT.as_uuid().to_string());

        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, DEFAULT_TENANT, tree.a, false).await.unwrap();
        write.commit().await.unwrap();
        let (status, problem) =
            call(&app, "PATCH", &format!("/{note}"), "north", Some(json!({"body": "x"}))).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("org_frozen")),
            "{problem}"
        );
        let (status, _) = call(&app, "GET", &format!("/{note}"), "north", None).await;
        assert_eq!(status, StatusCode::OK, "đọc vẫn được");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lam_o_nhieu_nut_thi_phai_chon_nut() {
    TestDatabase::run(async |test| {
        let org = || OrgId::from_uuid(Uuid::now_v7());
        let (a, b) = (org(), org());
        let app = TestApp::builder(test)
            .principal(
                "both",
                autoxide_kernel::access::Principal::with_grants(
                    Uuid::from_u128(9),
                    [a, b].map(|unit| {
                        (WRITE.to_owned(), autoxide_kernel::access::Grant::new(unit, Scope::Unit))
                    }),
                ),
            )
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (status, problem) =
            call(&app, "POST", "", "both", Some(json!({"title": "where?"}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["code"], "org_required");
        assert_eq!(problem["errors"][0]["field"], "org_id");
        let body = json!({"title": "here", "org_id": b.as_uuid()});
        let (status, created) = call(&app, "POST", "", "both", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
    })
    .await
    .unwrap();
}

/// ghi chú gắn đơn vị không có trong cây (ghi trước khi quyết định quyền đòi đơn vị có thật) vẫn hiện trong danh
/// sách của người có quyền toàn khách nhưng mở theo ID bị 404. `TenantRelocations::stray_units` liệt kê nó (đúng bảng,
/// đúng đơn vị, không đụng ghi chú trong cây); `attach_stray_units` gắn nó về gốc thì mở được, lần liệt kê sau rỗng;
/// đích không có trong cây bị 404 `org_not_found` và không đổi gì.
#[tokio::test]
async fn ghi_chu_gan_don_vi_ngoai_cay_bao_cao_va_gan_lai() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        create(&app, "north", "in A", Some(tree.a)).await;
        let stray = create(&app, "boss", "stray", None).await;
        let made_up = Uuid::now_v7();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        write
            .sql("UPDATE notes_note SET org_id = :org WHERE title = 'stray'")
            .bind("org", made_up)
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();

        assert!(titles(&app, "boss").await.contains(&"stray".to_owned()), "toàn khách vẫn thấy");
        let (status, _) = call(&app, "GET", &format!("/{stray}"), "boss", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "nhưng không mở được");

        let relocations =
            app.modules().api::<autoxide_kernel::unstable::tenancy::TenantRelocations>().unwrap();
        let found = relocations.stray_units(DEFAULT_TENANT).await.unwrap();
        let found: Vec<_> =
            found.iter().map(|unit| (unit.table.as_str(), unit.org_id, unit.rows)).collect();
        assert_eq!(found, [("notes_note", made_up, 1)]);

        // Bảng phải được nêu rõ: không nêu, hay nêu bảng không có dòng ngoài cây, thì 422 và không đổi gì.
        let root = root_of(DEFAULT_TENANT);
        let error = relocations.attach_stray_units(DEFAULT_TENANT, root, &[]).await.unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        let other = ["notes_other".to_owned()];
        let error = relocations.attach_stray_units(DEFAULT_TENANT, root, &other).await.unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        let tables = ["notes_note".to_owned()];
        let unknown = OrgId::from_uuid(Uuid::now_v7());
        let error =
            relocations.attach_stray_units(DEFAULT_TENANT, unknown, &tables).await.unwrap_err();
        assert_eq!(error.code(), "org_not_found");
        assert_eq!(relocations.stray_units(DEFAULT_TENANT).await.unwrap().len(), 1);

        let attached = relocations
            .attach_stray_units(DEFAULT_TENANT, root_of(DEFAULT_TENANT), &tables)
            .await
            .unwrap();
        assert_eq!(attached.len(), 1);
        let (status, note) = call(&app, "GET", &format!("/{stray}"), "boss", None).await;
        assert_eq!(status, StatusCode::OK, "{note}");
        assert_eq!(note["data"]["org_id"], json!(root_of(DEFAULT_TENANT).as_uuid()));
        assert!(relocations.stray_units(DEFAULT_TENANT).await.unwrap().is_empty());
        assert!(
            !titles(&app, "north").await.contains(&"stray".to_owned()),
            "gốc: nhánh A không thấy"
        );
    })
    .await
    .unwrap();
}

/// API key rào ở nút A, chủ key có `notes.write` toàn khách: không nêu `org_id` thì ghi chú vào A (gốc khách nằm ngoài
/// rào); nêu gốc thì ngoài phạm vi; A bị khoá thì `org_frozen` — bước ghi vẫn kiểm rào và khoá.
#[tokio::test]
async fn key_rao_mot_nhanh_ghi_vao_nut_rao() {
    TestDatabase::run(async |test| {
        let org = || OrgId::from_uuid(Uuid::now_v7());
        let (a, b) = (org(), org());
        let root = root_of(DEFAULT_TENANT);
        let everywhere = |name: &str| {
            (name.to_owned(), autoxide_kernel::access::Grant::new(root, Scope::Tenant))
        };
        let key = autoxide_kernel::access::Principal::with_grants(
            Uuid::from_u128(11),
            [everywhere(READ), everywhere(WRITE)],
        )
        .via_api_key(Uuid::from_u128(12))
        .with_fence(a);
        let app = TestApp::builder(test)
            .principal("key", key)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, b, root, 8).await.unwrap();
        write.commit().await.unwrap();

        let (status, made) = call(&app, "POST", "", "key", Some(json!({"title": "fenced"}))).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        assert_eq!(made["data"]["org_id"], json!(a.as_uuid()));
        for outside in [root, b] {
            let body = json!({"title": "outside", "org_id": outside.as_uuid()});
            let (status, problem) = call(&app, "POST", "", "key", Some(body)).await;
            assert_eq!(
                (status, problem["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("org_out_of_scope")),
                "{problem}"
            );
        }
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, DEFAULT_TENANT, a, false).await.unwrap();
        write.commit().await.unwrap();
        let (status, problem) =
            call(&app, "POST", "", "key", Some(json!({"title": "frozen"}))).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("org_frozen")),
            "{problem}"
        );
    })
    .await
    .unwrap();
}
