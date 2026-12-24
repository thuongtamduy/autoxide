//! Tìm kiếm chung (`GET /api/v1/kernel/find`) với `files.file`: cùng tập file với danh sách. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::Principal;
use autoxide_kernel::find::{FinderSource as _, SearchQuery};
use autoxide_kernel::tenancy::{CallerScope, UnitScope};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::access::StepUp;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::permissions::FILES_UPLOAD;
use crate::testing::upload_http;

async fn uploaded(app: &TestApp, who: &str, name: &str) -> String {
    let (status, body) = upload_http(app, who, name, "text/plain", b"x").await;
    assert_eq!(status.as_u16(), 200, "{body}");
    body["data"]["file"]["id"].as_str().unwrap().to_owned()
}

async fn found(app: &TestApp, who: &str, q: &str) -> Vec<String> {
    let uri = format!("/api/v1/kernel/find?q={q}");
    let body = app.get(&uri).token(who).send().await.unwrap().json();
    assert_eq!(body["data"]["incomplete"], serde_json::json!([]), "{body}");
    let groups = body["data"]["groups"].as_array().unwrap();
    let files = groups.iter().filter(|group| group["kind"] == "files.file");
    let mut names: Vec<String> = files
        .flat_map(|group| group["items"].as_array().unwrap())
        .map(|item| item["title"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn file_cua_minh_nguoi_quan_ly_thay_cua_moi_nguoi() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let both = ["files.upload", "files.manage"];
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .tenant("a")
            .tenant("c")
            .user_in("a", "ada", 1, &["files.upload"])
            .user_in("a", "eve", 2, &["files.upload"])
            .user_in("a", "boss", 3, &both)
            .user_in("a", "nobody", 4, &[])
            .user_in("c", "cat", 5, &both)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        uploaded(&app, "ada", "Báo cáo tháng.pdf").await;
        uploaded(&app, "eve", "Báo cáo riêng.pdf").await;
        uploaded(&app, "cat", "Báo cáo khách khác.pdf").await;
        let gone = uploaded(&app, "ada", "Báo cáo bỏ.pdf").await;
        app.delete(&format!("/api/v1/files/{gone}")).token("ada").send().await.unwrap();

        assert_eq!(found(&app, "ada", "bao+cao").await, ["Báo cáo tháng.pdf"]);
        assert_eq!(found(&app, "eve", "BAO+rieng").await, ["Báo cáo riêng.pdf"]);
        assert_eq!(
            found(&app, "boss", "bao+cao").await,
            ["Báo cáo riêng.pdf", "Báo cáo tháng.pdf"]
        );
        assert_eq!(found(&app, "cat", "bao+cao").await, ["Báo cáo khách khác.pdf"]);
        assert!(found(&app, "nobody", "bao+cao").await.is_empty());
        // Không có từ nào: không khớp mọi file.
        assert!(found(&app, "boss", "%2E%2E%2E").await.is_empty());
    })
    .await
    .unwrap();
}

/// Quyền quản lý đang đòi xác nhận lại phiên: chỉ tìm file của mình, không lộ tên file của người khác.
#[tokio::test]
async fn phien_chua_xac_nhan_chi_tim_file_cua_minh() {
    TestDatabase::run(async |test| {
        let (files, database) = crate::testing::service(test, crate::testing::no_limits()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database);
        let eve = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let ada =
            Principal::new(Uuid::now_v7(), ["files.upload".to_owned(), "files.manage".to_owned()]);
        for (who, name) in [(&eve, "plan eve.txt"), (&ada, "plan ada.txt")] {
            crate::testing::upload(&files, &tenant, who, name, "text/plain", b"x").await;
        }
        let step_up =
            StepUp::new(None, Duration::from_mins(15)).with_marked(["files.manage".to_owned()]);
        let query = SearchQuery::parse("plan");
        for (who, expected) in [
            (ada.clone().with_step_up(step_up), vec!["plan ada.txt"]),
            (ada, vec!["plan ada.txt", "plan eve.txt"]),
        ] {
            let scope = CallerScope::new(&tenant, &who, FILES_UPLOAD, UnitScope::Accessible);
            let found = super::Files.find(&scope, &query).await.unwrap();
            let mut names: Vec<&str> = found.iter().map(|found| found.title.as_str()).collect();
            names.sort_unstable();
            assert_eq!(names, expected);
        }
    })
    .await
    .unwrap();
}
