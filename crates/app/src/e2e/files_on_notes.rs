//! File gắn vào bản ghi của một module khai loại bản ghi bằng API ổn định (module mẫu `notes`), trên REST thật, cả SQLite và
//! Postgres: `GET /files?attached_to=notes.note:<id>` và `GET /files/{id}/usages` kể ghi chú cho người xem được nó, và
//! không để lộ gì (rỗng, hay "một bản ghi bạn không xem được") cho người thiếu quyền, khách khác, đơn vị khác, API key gắn
//! đơn vị.

use autoxide_files::api::{Attachments, RecordKey};
use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::privacy::MASK;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::file_upload::upload;

const TITLE: &str = "Quarterly plan";
const ADA: u128 = 0xada;

/// Người dùng `id` ở khách a: quản lý mọi file của khách, và `notes` là quyền trên ghi chú, ở nút `org`.
fn manager(id: u128, root: OrgId, org: OrgId, notes: &[(&str, Scope)]) -> Principal {
    let files = ("files.manage".to_owned(), Grant::new(root, Scope::Tenant));
    let notes = notes.iter().map(|(name, scope)| ((*name).to_owned(), Grant::new(org, *scope)));
    Principal::with_grants(Uuid::from_u128(id), notes.chain([files]))
}

struct Setup {
    app: TestApp,
    tenant: TenantContext,
    north: OrgId,
}

async fn setup(test: &TestDatabase) -> Setup {
    let dir = std::env::temp_dir().join(format!("autoxide-files-notes-{}", Uuid::now_v7()));
    let north = OrgId::from_uuid(Uuid::now_v7());
    let south = OrgId::from_uuid(Uuid::now_v7());
    let full = ["files.manage", "files.upload", "notes.read", "notes.write", "notes.read_personal"];
    // Nút gốc của khách chỉ biết sau khi tạo khách; grant độ sâu `tenant` không phụ thuộc nút nào.
    let any = OrgId::from_uuid(Uuid::now_v7());
    let tenant_wide = [("notes.read", Scope::Tenant), ("notes.read_personal", Scope::Tenant)];
    let branch = [("notes.read", Scope::Subtree), ("notes.read_personal", Scope::Subtree)];
    let key = |fence: OrgId| {
        manager(ADA, any, any, &tenant_wide).via_api_key(Uuid::now_v7()).with_fence(fence)
    };
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .tenant("a")
        .tenant("c")
        .user_in("a", "ada", ADA, &full)
        .user_in("a", "masked", 2, &["files.manage", "notes.read"])
        .user_in("a", "clerk", 3, &["files.manage"])
        .principal_in("a", "elsewhere", manager(4, any, south, &branch))
        .principal_in("a", "key_north", key(north))
        .principal_in("a", "key_south", key(south))
        .user_in("c", "cat", 5, &full)
        .module(autoxide_files::module())
        .module(autoxide_notes::module())
        .build()
        .await
        .unwrap();
    let tenant = app.tenant("a").await.unwrap();
    let write = tenant.db().begin_write().await.unwrap();
    let _ = OrgTree::insert_root(&write, tenant.id()).await;
    for unit in [north, south] {
        OrgTree::insert(&write, tenant.id(), unit, root_of(tenant.id()), 8).await.unwrap();
    }
    write.commit().await.unwrap();
    Setup { app, tenant, north }
}

async fn get(app: &TestApp, who: &str, path: &str) -> (StatusCode, Value) {
    let answer = app.get(path).token(who).send().await.unwrap();
    (answer.status_code(), answer.json())
}

async fn file(app: &TestApp, who: &str) -> Uuid {
    let (status, body) = upload(app, who, "plan.txt", "text/plain", b"plan").await;
    assert_eq!(status, 200, "{body}");
    body["data"]["file"]["id"].as_str().unwrap().parse().unwrap()
}

/// Số file mà bộ lọc `attached_to` trả cho `who`.
async fn listed(app: &TestApp, who: &str, record: &str) -> usize {
    let (status, body) = get(app, who, &format!("/api/v1/files?attached_to={record}")).await;
    assert_eq!(status, StatusCode::OK, "{who}: {body}");
    body["data"].as_array().unwrap().len()
}

#[tokio::test]
async fn ghi_chu_giu_file_chi_ke_cho_nguoi_xem_duoc() {
    TestDatabase::run(async |test| {
        let Setup { app, tenant, north } = setup(test).await;
        let note = json!({"title": TITLE, "body": "", "org_id": north.as_uuid()});
        let created = app.post("/api/v1/notes").token("ada").json(note).send().await.unwrap();
        assert_eq!(created.status_code(), StatusCode::CREATED, "{}", created.text());
        let note = created.json()["data"]["id"].as_str().unwrap().to_owned();
        let record = format!("notes.note:{note}");
        let key = RecordKey::parse(&record).unwrap();
        let attachments = app.api::<dyn Attachments>().unwrap();
        let uploader = |id: u128| Principal::new(Uuid::from_u128(id), ["files.upload".to_owned()]);
        let plan = file(&app, "ada").await;
        attachments
            .attach(&tenant, &uploader(ADA).in_tenant(tenant.id()), &key, plan)
            .await
            .unwrap();
        let usages = format!("/api/v1/files/{plan}/usages");

        // Xem được ghi chú: cả hai route kể. Thiếu `notes.read_personal`: tên che như trong danh sách ghi chú.
        for (who, title) in [("ada", TITLE), ("masked", MASK)] {
            assert_eq!(listed(&app, who, &record).await, 1, "{who}");
            let (status, body) = get(&app, who, &usages).await;
            assert_eq!(status, StatusCode::OK, "{who}: {body}");
            let usage = &body["data"][0];
            assert_eq!(usage["record"], record.as_str(), "{who}: {body}");
            assert_eq!((&usage["kind"], &usage["title"]), (&json!("notes.note"), &json!(title)));
        }

        // Không xem được ghi chú: bộ lọc trả y như với ghi chú không có, và file chỉ còn là "một bản ghi bạn không xem được".
        // `elsewhere` đọc ghi chú ở đơn vị khác; hai key gắn đơn vị: quyền theo nhánh chưa đủ để thấy tên ở đây.
        let missing = format!("notes.note:{}", Uuid::now_v7());
        for who in ["clerk", "elsewhere", "key_north", "key_south"] {
            let path = "/api/v1/files?count=true&attached_to=";
            let (status, hidden) = get(&app, who, &format!("{path}{record}")).await;
            let (none, empty) = get(&app, who, &format!("{path}{missing}")).await;
            assert_eq!((status, &hidden), (none, &empty), "{who}");
            let (status, body) = get(&app, who, &usages).await;
            assert!(status == StatusCode::OK || status == StatusCode::NOT_FOUND, "{who}: {body}");
            let text = body.to_string();
            assert!(!text.contains(TITLE) && !text.contains(&note), "{who}: {text}");
        }
        let (status, body) = get(&app, "clerk", &usages).await;
        assert_eq!((status, body["data"].as_array().unwrap().len()), (StatusCode::OK, 1));

        // Khách khác, đủ mọi quyền ở khách mình, gắn file của mình vào đúng khoá đó: ghi chú không có ở khách đó.
        let other = app.tenant("c").await.unwrap();
        let theirs = file(&app, "cat").await;
        attachments.attach(&other, &uploader(5).in_tenant(other.id()), &key, theirs).await.unwrap();
        assert_eq!(listed(&app, "cat", &record).await, 0);
        let (_, body) = get(&app, "cat", &format!("/api/v1/files/{theirs}/usages")).await;
        assert!(body["data"][0]["record"].is_null(), "{body}");
        assert_eq!(get(&app, "cat", &usages).await.0, StatusCode::NOT_FOUND);

        // Ghi chú vào thùng rác: không còn nêu tên, kể cả với chủ.
        let gone = app.delete(&format!("/api/v1/notes/{note}")).token("ada").send().await.unwrap();
        assert_eq!(gone.status_code(), StatusCode::NO_CONTENT);
        assert_eq!(listed(&app, "ada", &record).await, 0);
        let (_, body) = get(&app, "ada", &usages).await;
        assert!(body["data"][0]["record"].is_null(), "{body}");
    })
    .await
    .unwrap();
}
