//! Rào quyền vừa đổi có hiệu lực ngay ở tiến trình vừa đổi nó, kể cả khi bản sao đọc còn trễ hay một lần đọc đang chạy dở;
//! đặt và gỡ rào theo điều đã thấy (`If-Match`, `If-None-Match`). Cả SQLite và Postgres.

use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::guardrail_tests::admin_of;
use crate::http::test_support::call_with;

/// App có khách `parent` trên khách `child`; kèm phiên quản trị viên của hai khách và ID khách con.
async fn family(test: &TestDatabase) -> (TestApp, String, String, uuid::Uuid) {
    let services = crate::testing::services(test).await;
    let app = TestApp::builder(test)
        .tenant("parent")
        .tenant("child")
        .provide::<dyn autoxide_kernel::mail::Mailer>(services.mails.clone())
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let (parent, child) = (app.tenant("parent").await.unwrap(), app.tenant("child").await.unwrap());
    let control = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let id = |tenant: &TenantContext| tenant.id().as_uuid();
    control
        .sql("UPDATE kernel_tenants SET parent_id = :up, path = (SELECT above.path FROM kernel_tenants above WHERE above.id = :up_path) || :own WHERE id = :down")
        .bind("up", id(&parent))
        .bind("up_path", id(&parent))
        .bind("own", id(&child).simple().to_string())
        .bind("down", id(&child))
        .execute()
        .await
        .unwrap();
    control.commit().await.unwrap();
    let boss = admin_of(&services, &app, &parent, "parent").await;
    let young = admin_of(&services, &app, &child, "child").await;
    (app, format!("Bearer {boss}"), format!("Bearer {young}"), id(&child))
}

async fn call(
    app: &TestApp,
    (method, path): (&str, &str),
    session: &str,
    condition: Option<(&str, &str)>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut headers = vec![("authorization", session)];
    headers.extend(condition);
    let (status, _, body) = call_with(app, method, path, &headers, body).await;
    (status, body)
}

#[tokio::test]
async fn rao_vua_doi_co_hieu_luc_ngay() {
    TestDatabase::run(async |test| {
        let (app, boss, young, child) = family(test).await;
        let path = format!("/guardrails/{child}");
        let list = async || call(&app, ("GET", "/users"), &young, None, None).await.0;
        let set = async |names: Value| {
            let body = json!({"max_permissions": names});
            let (status, body) = call(&app, ("PUT", &path), &boss, None, Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        };
        // Bản sao đọc dừng ở lúc chưa có rào nào.
        test.freeze_reads(app.database()).await.unwrap();
        assert_eq!(list().await, StatusCode::OK);
        set(json!(["auth.roles.read"])).await;
        assert_eq!(list().await, StatusCode::FORBIDDEN);
        assert_eq!(list().await, StatusCode::FORBIDDEN);
        // Request của khách con chạy cùng lúc với lần đổi không để lại rào cũ trong cache.
        for round in 0..6 {
            let open = round % 2 == 0;
            let names = if open { json!(["auth.users.read"]) } else { json!([]) };
            tokio::join!(set(names), list(), list(), list());
            let expected = if open { StatusCode::OK } else { StatusCode::FORBIDDEN };
            assert_eq!(list().await, expected, "round {round}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dat_va_go_rao_theo_dieu_da_thay() {
    TestDatabase::run(async |test| {
        let (app, boss, _, child) = family(test).await;
        let path = format!("/guardrails/{child}");
        let put = async |seen: Option<(&str, &str)>, names: Value| {
            let body = json!({"max_permissions": names});
            call(&app, ("PUT", &path), &boss, seen, Some(body)).await
        };
        let absent = Some(("if-none-match", "*"));
        let changed = StatusCode::PRECONDITION_FAILED;
        assert_eq!(put(Some(("if-match", "\"1\"")), json!([])).await.0, changed);
        let (a, b) = tokio::join!(put(absent, json!([])), put(absent, json!([])));
        let mut statuses = [a.0.as_u16(), b.0.as_u16()];
        statuses.sort_unstable();
        assert_eq!(statuses, [200, 412], "{} {}", a.1, b.1);

        let (_, listed) = call(&app, ("GET", "/guardrails"), &boss, None, None).await;
        let old = listed["data"][0]["version"].as_str().unwrap().to_owned();
        let seen = Some(("if-match", old.as_str()));
        let (status, body) = put(seen, json!(["auth.users.read"])).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(put(seen, json!([])).await.0, changed);
        let gone = async |seen| call(&app, ("DELETE", &path), &boss, seen, None).await.0;
        assert_eq!(gone(seen).await, changed);
        let now = body["data"]["version"].as_str().unwrap();
        assert_eq!(gone(Some(("if-match", now))).await, StatusCode::NO_CONTENT);
    })
    .await
    .unwrap();
}
