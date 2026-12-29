//! Lệnh cần người duyệt khi agent gọi. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::Value;
use uuid::Uuid;

use crate::entity::{FileRow, SCAN_INFECTED};

/// File nhiễm chỉ người có `files.manage` xoá được. Agent chưa có quyền đó lúc xin mà có lúc chạy thì được bảo xin lại; chưa có
/// cả hai lúc thì là câu từ chối của chính nó.
#[tokio::test]
async fn file_nhiem_noi_dung_ai_thieu_quyen() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let robot = |names: &[&str]| {
            Principal::new(Uuid::from_u128(9), names.iter().map(|name| (*name).to_owned()))
                .via_api_key(Uuid::from_u128(10))
                .with_actor_kind(ActorKind::Agent)
        };
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .user("boss", 1, &["files.upload", "files.manage"])
            .principal("robot", robot(&["files.upload"]))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let send = async |who: &str, method: Method, path: &str, approval: Option<&str>| {
            let mut request = app.request(method, path).token(who);
            if let Some(approval) = approval {
                request = request.header("autoxide-approval", approval);
            }
            let answer = request.send().await.unwrap();
            let body = serde_json::from_str::<Value>(&answer.text()).unwrap_or_default();
            (answer.status_code(), body)
        };
        let (_, made) =
            crate::testing::upload_http(&app, "robot", "a.txt", "text/plain", b"x").await;
        let id = made["data"]["id"].as_str().unwrap().to_owned();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let marked = write
            .update::<FileRow>()
            .set(FileRow::SCAN_STATUS, SCAN_INFECTED.to_owned())
            .filter(FileRow::ID.eq(id.parse::<Uuid>().unwrap()))
            .exec()
            .await
            .unwrap();
        assert_eq!(marked, 1);
        write.commit().await.unwrap();
        let live = format!("/api/v1/files/{id}");
        let (status, body) = send("boss", Method::DELETE, &live, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let path = format!("/api/v1/files/trash/{id}");
        let both = ["files.upload", "files.manage"];
        for (after, code) in [
            (robot(&["files.upload"]), "files.quarantined"),
            (robot(&both), "kernel.approval_too_narrow"),
            // Lần này agent đã có quyền từ lúc xin.
            (robot(&both), ""),
        ] {
            let (status, asked) = send("robot", Method::DELETE, &path, None).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{asked}");
            let approval = asked["data"]["id"].as_str().unwrap();
            let approve = format!("/api/v1/kernel/approvals/{approval}/approve");
            let (status, decided) = send("boss", Method::POST, &approve, None).await;
            assert_eq!(status, StatusCode::OK, "{decided}");
            app.users().set("robot", after);
            let (_, ran) = send("robot", Method::DELETE, &path, Some(approval)).await;
            assert_eq!(ran["code"].as_str().unwrap_or_default(), code, "{ran}");
        }
    })
    .await
    .unwrap();
}
