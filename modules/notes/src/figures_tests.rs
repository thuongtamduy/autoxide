//! Số liệu tổng quan `notes.notes`: đúng bằng số ghi chú người đó thấy trong danh sách, không lộ ghi chú của chi nhánh
//! hay khách khác.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const READ: &str = "notes.read";
const WRITE: &str = "notes.write";

/// Con số `notes.notes` của `who`; `None` khi nó không hiện.
async fn count(app: &TestApp, who: &str, tenant: Option<&str>, query: &str) -> Option<i64> {
    let path = format!("/api/v1/kernel/figures{query}");
    let mut request = app.get(&path).token(who);
    if let Some(tenant) = tenant {
        request = request.header("autoxide-tenant", tenant);
    }
    let body = request.send().await.unwrap().json();
    let figures = body["data"].as_array().unwrap_or_else(|| panic!("{body}"));
    let figure = figures.iter().find(|figure| figure["id"] == "notes.notes")?;
    assert_eq!(figure["available"], true, "{body}");
    Some(figure["count"].as_i64().unwrap())
}

async fn create(app: &TestApp, who: &str, tenant: Option<&str>, title: &str, org: Option<OrgId>) {
    let mut body = json!({"title": title, "body": ""});
    if let Some(org) = org {
        body["org_id"] = json!(org.as_uuid());
    }
    let mut request = app.post("/api/v1/notes").token(who).json(body);
    if let Some(tenant) = tenant {
        request = request.header("autoxide-tenant", tenant);
    }
    let answer = request.send().await.unwrap();
    assert_eq!(answer.status_code().as_u16(), 201, "{}", answer.json());
}

#[tokio::test]
async fn dung_bang_danh_sach_theo_tung_pham_vi() {
    TestDatabase::run(async |test| {
        let org = || OrgId::from_uuid(Uuid::now_v7());
        let (a, a1, b) = (org(), org(), org());
        let grants = |scope| [(READ, scope), (WRITE, scope)];
        let app = TestApp::builder(test)
            .member("north", 1, a, &grants(Scope::Subtree))
            .member("south", 2, b, &grants(Scope::Subtree))
            .member("unit", 3, a, &grants(Scope::Unit))
            .member("own", 4, a, &grants(Scope::Own))
            .member("boss", 5, root_of(DEFAULT_TENANT), &grants(Scope::Tenant))
            .user("nobody", 6, &[])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, b, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a1, a, 8).await.unwrap();
        write.commit().await.unwrap();
        create(&app, "north", None, "in A", Some(a)).await;
        create(&app, "north", None, "in A1", Some(a1)).await;
        create(&app, "own", None, "own in A", None).await;
        create(&app, "south", None, "in B", Some(b)).await;
        create(&app, "south", None, "in B too", Some(b)).await;
        create(&app, "boss", None, "at the root", None).await;

        for (who, expected) in [("north", 3), ("south", 2), ("unit", 2), ("own", 1), ("boss", 6)] {
            assert_eq!(count(&app, who, None, "").await, Some(expected), "{who}");
            let listed: Value =
                app.get("/api/v1/notes?count=true").token(who).send().await.unwrap().json();
            assert_eq!(listed["pagination"]["total"], expected, "{who}: như danh sách");
        }
        assert_eq!(count(&app, "nobody", None, "").await, None);

        let at = |org: OrgId, scope: &str| format!("?org_id={}{scope}", org.as_uuid());
        assert_eq!(count(&app, "boss", None, &at(a, "")).await, Some(3), "cả nhánh A");
        assert_eq!(count(&app, "boss", None, &at(a, "&scope=unit")).await, Some(2), "chỉ A");
        assert_eq!(count(&app, "boss", None, &at(root, "")).await, Some(6), "nhánh gốc: cả khách");
        assert_eq!(count(&app, "north", None, &at(a1, "")).await, Some(1));
        // Quyền ở đúng A mà hỏi cả nhánh A: không kèm số của A1.
        assert_eq!(count(&app, "unit", None, &at(a, "")).await, Some(2));
        // Chi nhánh anh em và nút gốc: không hiện, cả con số 0 cũng không.
        for outside in [b, root] {
            assert_eq!(count(&app, "north", None, &at(outside, "")).await, None);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_khac_khong_tinh_vao() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("acme")
            .tenant("globex")
            .user_in("acme", "ada", 1, &[READ, WRITE])
            .user_in("globex", "gus", 2, &[READ, WRITE])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        create(&app, "ada", Some("acme"), "one", None).await;
        create(&app, "ada", Some("acme"), "two", None).await;
        create(&app, "gus", Some("globex"), "three", None).await;
        assert_eq!(count(&app, "ada", Some("acme"), "").await, Some(2));
        assert_eq!(count(&app, "gus", Some("globex"), "").await, Some(1));
    })
    .await
    .unwrap();
}
