//! `autoxide backup` / `restore` với file người dùng tải lên qua REST (module `files`), trên cả SQLite và Postgres.
use super::*;
use crate::e2e::serve::{admin_token, call, png, raw, start};
use axum::http::StatusCode;

/// Bản backup mang theo cả dòng `files_file` lẫn nội dung trong kho; sau restore, chương trình trên bản mới trả đúng
/// thông tin và đúng từng byte.
#[tokio::test]
async fn backup_mang_theo_file_da_tai_len() {
    TestDatabase::run(async |test| {
        let scratch = Scratch::new();
        let files_a = scratch.0.join("files-a");
        let storage = [("AUTOXIDE_FILES_DIR", files_a.display().to_string())];
        let runtime = start(test.url(), &storage).await;
        let token = admin_token(&runtime, "root@example.com").await;
        let auth = format!("Bearer {token}");
        let image = png(7, 5);
        let headers = [("authorization", auth.as_str()), ("content-type", "image/png")];
        let (status, _, uploaded) =
            call(&runtime, "POST", "/api/v1/files?name=a.png", &headers, image.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{uploaded}");
        let id = uploaded["data"]["id"].as_str().unwrap().to_owned();
        runtime.database.close().await.unwrap();

        let backup = scratch.0.join("backup");
        let report =
            run_backup(settings(test.url(), &files_a), backup.clone(), false).await.unwrap();
        assert!(report.contains(" and 1 files"), "{report}");
        let restored = format!("sqlite://{}?mode=rwc", scratch.0.join("restored.sqlite").display());
        let files_b = scratch.0.join("files-b");
        run_restore(settings(&restored, &files_b), backup).await.unwrap();

        let runtime = runtime::start(settings(&restored, &files_b), Migrations::RequireApplied)
            .await
            .unwrap();
        let password = "correct horse battery staple";
        let login = serde_json::json!({"email": "root@example.com", "password": password});
        let (status, _, signed_in) = call(
            &runtime,
            "POST",
            "/api/v1/auth/login",
            &[("content-type", "application/json")],
            login.to_string().into_bytes(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{signed_in}");
        let auth = format!("Bearer {}", signed_in["data"]["access_token"].as_str().unwrap());
        let headers = [("authorization", auth.as_str())];
        let (status, _, file) =
            call(&runtime, "GET", &format!("/api/v1/files/{id}"), &headers, Vec::new()).await;
        assert_eq!(status, StatusCode::OK, "{file}");
        assert_eq!(file["data"]["name"], "a.png");
        assert_eq!(file["data"]["size"].as_u64(), Some(image.len() as u64));
        // Nội dung nằm ở kho của bản mới (`files-b`), đúng khoá `files/<id>`.
        let storage = runtime.modules.api::<dyn Storage>().unwrap();
        assert_eq!(storage.keys().await.unwrap(), [format!("files/{id}")]);
        let uri = format!("/api/v1/files/{id}/content");
        let (status, _, bytes) = raw(&runtime, "GET", &uri, &headers, Vec::new()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bytes, image, "the file comes back byte for byte");
        runtime.database.close().await.unwrap();
    })
    .await
    .unwrap();
}
