//! Nhật ký request (kernel) truy được từng thao tác của một phiên "xem như" và của một lần cấp hỗ trợ, qua REST với
//! module `auth` thật, cả SQLite và Postgres: phiên xem trả header `Autoxide-View-As`, lọc được theo `view_session_id`,
//! và các lần đọc trong phiên không ghi gì vào dữ liệu `auth`; request của nhân sự vào bằng lần cấp `support` có
//! `access = support`, `access_id` = lần cấp.

use std::time::Duration;

use autoxide_testkit::TestApp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};

use crate::http::test_support::{app, call};

/// Dòng nhật ký khớp `query` (`GET /api/v1/kernel/devtools/requests`, ghi bất đồng bộ): hỏi lại tới khi có ít nhất
/// `count` dòng.
async fn logged(
    app: &TestApp,
    token: &str,
    tenant: Option<&str>,
    query: &str,
    count: usize,
) -> Vec<Value> {
    for _ in 0..100 {
        let mut request =
            app.get(&format!("/api/v1/kernel/devtools/requests?{query}")).token(token);
        if let Some(tenant) = tenant {
            request = request.header("autoxide-tenant", tenant);
        }
        let page = request.send().await.unwrap();
        assert_eq!(page.status_code(), StatusCode::OK, "{}", page.json());
        let rows = page.json()["data"].as_array().unwrap().clone();
        if rows.len() >= count {
            return rows;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    panic!("the request log never got {count} rows for `{query}`");
}

#[tokio::test]
async fn phien_xem_nhu_co_header_va_loc_nhat_ky_theo_phien() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (admin, ada) = crate::view_as_tests::setup(&app, &services).await;
        let (status, opened) =
            crate::view_as_tests::open(&app, &admin, json!({"target_user_id": ada})).await;
        assert_eq!(status, StatusCode::CREATED, "{opened}");
        let session = opened["data"]["session_id"].as_str().unwrap().to_owned();
        let view = format!("Bearer {}", opened["data"]["token"].as_str().unwrap());
        // Ghi phụ: các lần đọc dưới phiên xem không để lại dấu vết nào trong dữ liệu `auth` (không event mới).
        let before = crate::view_as_tests::events(&services).await;

        let (status, headers, _) = call(&app, "GET", "/me", Some(&view), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(&headers["autoxide-view-as"], session.as_str());
        let (status, headers, _) = call(&app, "GET", "/users", Some(&view), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(&headers["autoxide-view-as"], session.as_str());
        // Lệnh ghi bị từ chối vẫn mang header và vào nhật ký của phiên.
        let body = json!({"name": "x", "permissions": []});
        let (status, headers, _) = call(&app, "POST", "/roles", Some(&view), Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(&headers["autoxide-view-as"], session.as_str());
        assert_eq!(
            crate::view_as_tests::events(&services).await,
            before,
            "reads while viewing wrote events"
        );
        // Người xem dùng token của chính mình: không header, không thuộc phiên.
        let (_, headers, _) = call(&app, "GET", "/me", Some(&admin), None).await;
        assert_eq!(&headers["autoxide-view-as"], "");

        let admin_token = admin.trim_start_matches("Bearer ");
        let rows = logged(&app, admin_token, None, &format!("view_session_id={session}"), 3).await;
        let mut paths: Vec<&str> = rows.iter().map(|row| row["path"].as_str().unwrap()).collect();
        paths.sort_unstable();
        assert_eq!(
            paths,
            ["/api/v1/auth/me", "/api/v1/auth/roles", "/api/v1/auth/users"],
            "{rows:?}"
        );
        assert!(rows.iter().all(|row| row["view_session_id"] == session.as_str()), "{rows:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lan_cap_ho_tro_ghi_access_id_trong_nhat_ky() {
    TestDatabase::run(async |test| {
        let (setup, _) = crate::support_tests::setup(test).await;
        let (status, granted) = crate::support_tests::call(
            &setup,
            "POST",
            "/support-grants",
            &setup.platform_admin,
            None,
            Some(crate::support_tests::grant_body(&setup, "support", 2)),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let grant = granted["data"]["id"].as_str().unwrap().to_owned();
        let (status, _) = crate::support_tests::call(
            &setup,
            "GET",
            "/end-users",
            &setup.agent,
            Some("shop"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let rows =
            logged(&setup.app, &setup.shop_admin, Some("shop"), &format!("access_id={grant}"), 1)
                .await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["access"], "support");
        assert_eq!(rows[0]["access_id"], grant.as_str());
        assert_eq!(rows[0]["path"], "/api/v1/auth/end-users");
        assert!(rows[0]["view_session_id"].is_null());
    })
    .await
    .unwrap();
}
