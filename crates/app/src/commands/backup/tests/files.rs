//! `autoxide backup` / `restore` với file người dùng tải lên qua REST (module `files`), trên cả SQLite và Postgres.
use super::*;
use crate::e2e::serve::{ADMIN_PASSWORD, admin_session, call, png, raw, runtime_post, start};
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
        let (token, secret) = admin_session(&runtime, "root@example.com").await;
        let auth = format!("Bearer {token}");
        let image = png(7, 5);
        let (status, uploaded) =
            crate::e2e::file_upload::upload_runtime(&runtime, &auth, "a.png", "image/png", &image)
                .await;
        assert_eq!(status, 200, "{uploaded}");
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
        // Bản khôi phục giữ TOTP của quản trị viên; mã lần đăng nhập trước đã dùng nên lấy bước kế tiếp.
        let later = crate::e2e::usable::kit::unix_now() + 30;
        let post = runtime_post(&runtime);
        let token = crate::e2e::usable::kit::totp_sign_in(
            post,
            "root@example.com",
            ADMIN_PASSWORD,
            &secret,
            later,
        )
        .await;
        let auth = format!("Bearer {token}");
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
