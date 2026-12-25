//! Test của ảnh thu nhỏ (cả hai database): job dựng các cỡ nhỏ hơn ảnh, tải bằng `?variant=` và link ký sẵn, liệt kê;
//! ảnh hỏng / không phải ảnh / quá nhỏ thì không có; tính vào hạn mức; xoá vĩnh viễn file thì xoá cả ảnh thu nhỏ; tắt
//! bằng cấu hình.

use autoxide_kernel::db::Queries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use super::render::tests::png;
use crate::entity::VariantRow;
use crate::testing::upload_http;

async fn app(test: &TestDatabase, sizes: &str) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .setting("AUTOXIDE_FILES_THUMBNAIL_SIZES", sizes)
        .user("ada", 0xada, &["files.upload"])
        .user("eve", 0xe7e, &["files.upload"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn drain(app: &TestApp) {
    for _ in 0..20 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("the job queue did not empty");
}

async fn uploaded(app: &TestApp, name: &str, content_type: &str, content: &[u8]) -> String {
    let (status, body) = upload_http(app, "ada", name, content_type, content).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    drain(app).await;
    body["data"]["file"]["id"].as_str().unwrap().to_owned()
}

async fn sizes(app: &TestApp, id: &str) -> Vec<u64> {
    let answer =
        app.get(&format!("/api/v1/files/{id}/variants")).token("ada").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["size"].as_u64().unwrap())
        .collect()
}

#[tokio::test]
async fn dung_tai_va_xoa_anh_thu_nho() {
    TestDatabase::run(async |test| {
        let app = app(test, "64,256,2048").await;
        let id = uploaded(&app, "ảnh.png", "image/png", &png(600, 300, false)).await;
        // 2048 lớn hơn ảnh: không phóng to.
        assert_eq!(sizes(&app, &id).await, [64, 256]);
        let listed = app
            .get(&format!("/api/v1/files/{id}/variants?order=desc"))
            .token("ada")
            .send()
            .await
            .unwrap();
        let first = listed.json()["data"][0].clone();
        assert_eq!(
            (
                first["size"].as_u64(),
                first["width"].as_u64(),
                first["height"].as_u64(),
                first["content_type"].as_str()
            ),
            (Some(256), Some(256), Some(128), Some("image/jpeg"))
        );
        // Người khác không thấy.
        let other =
            app.get(&format!("/api/v1/files/{id}/variants")).token("eve").send().await.unwrap();
        assert_eq!(other.status_code(), StatusCode::NOT_FOUND);

        let path = format!("/api/v1/files/{id}/content?variant=256");
        let thumbnail = app.get(&path).token("ada").send().await.unwrap();
        assert_eq!(thumbnail.status_code(), StatusCode::OK);
        assert_eq!(thumbnail.header("content-type"), "image/jpeg");
        assert!(thumbnail.header("content-disposition").ends_with("UTF-8''%E1%BA%A3nh-256.jpg"));
        let image = image::load_from_memory(thumbnail.body()).unwrap();
        assert_eq!((image.width(), image.height()), (256, 128));
        // Cùng đường Range, ETag riêng của ảnh thu nhỏ.
        let part = app.get(&path).token("ada").header("range", "bytes=0-1").send().await.unwrap();
        assert_eq!(
            (part.status_code(), part.body()),
            (StatusCode::PARTIAL_CONTENT, &[0xFF, 0xD8][..])
        );
        let original =
            app.get(&format!("/api/v1/files/{id}/content")).token("ada").send().await.unwrap();
        assert_ne!(original.header("etag"), thumbnail.header("etag"));
        let missing = app
            .get(&format!("/api/v1/files/{id}/content?variant=100"))
            .token("ada")
            .send()
            .await
            .unwrap();
        assert_eq!(
            (missing.status_code(), missing.json()["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("files.variant_not_found"))
        );
        // Link ký sẵn của ảnh thu nhỏ.
        let link = app
            .get(&format!("/api/v1/files/{id}/download-url?variant=64"))
            .token("ada")
            .send()
            .await
            .unwrap();
        let url = link.json()["data"]["url"].as_str().unwrap().to_owned();
        assert!(url.contains("variant=64&"), "{url}");
        let small = app.get(&url).send().await.unwrap();
        assert_eq!(image::load_from_memory(small.body()).unwrap().width(), 64);

        // Tool MCP gọi cùng service.
        let mcp = app.mcp("ada").await.unwrap();
        let listed = mcp
            .call_tool(autoxide_testkit::tool(
                "files.list_file_variants",
                serde_json::json!({"id": id}),
            ))
            .await
            .unwrap();
        assert_ne!(listed.is_error, Some(true));
        assert_eq!(listed.structured_content.unwrap()["data"][1]["size"], 256);
        // `read_file` trả nội dung ảnh thu nhỏ đúng như REST, cùng lỗi khi không có cỡ đó.
        let read = async |input| {
            let answer = mcp.call_tool(autoxide_testkit::tool("files.read_file", input)).await;
            answer.unwrap().structured_content.unwrap()
        };
        let small = read(serde_json::json!({"id": id, "variant": 256})).await;
        use base64::Engine as _;
        let content = small["data"]["content_base64"].as_str().unwrap();
        let content = base64::engine::general_purpose::STANDARD.decode(content).unwrap();
        assert_eq!(content, thumbnail.body());
        assert_eq!(
            small["data"]["variant"],
            serde_json::json!({"size": 256, "content_type": "image/jpeg", "bytes": content.len()})
        );
        assert_eq!(small["data"]["content_type"], "image/png");
        let whole = read(serde_json::json!({"id": id})).await;
        assert!(whole["data"]["variant"].is_null(), "{whole}");
        let missing = read(serde_json::json!({"id": id, "variant": 100})).await;
        assert_eq!(missing["code"], "files.variant_not_found");

        // Tính vào hạn mức: bộ đếm đối soát cộng ảnh thu nhỏ.
        let tenant = app.default_tenant();
        let rows = tenant.db().read().find::<VariantRow>().all().await.unwrap();
        let variant_bytes: i64 = rows.iter().map(|row| row.bytes).sum();
        let file_bytes = i64::try_from(png(600, 300, false).len()).unwrap();
        use autoxide_kernel::unstable::entitlement::UsageCounter as _;
        let used = crate::service::StorageCounter.count(&tenant).await.unwrap();
        assert_eq!(used, file_bytes + variant_bytes);
        // Xoá vĩnh viễn: dòng và nội dung ảnh thu nhỏ đi theo.
        app.delete(&format!("/api/v1/files/{id}")).token("ada").send().await.unwrap();
        // Trong thùng rác: không tải được ảnh thu nhỏ.
        assert_eq!(
            app.get(&path).token("ada").send().await.unwrap().status_code(),
            StatusCode::NOT_FOUND
        );
        let purged =
            app.delete(&format!("/api/v1/files/trash/{id}")).token("ada").send().await.unwrap();
        assert_eq!(purged.status_code(), StatusCode::NO_CONTENT);
        assert!(tenant.db().read_latest().find::<VariantRow>().all().await.unwrap().is_empty());
        let storage = app.api::<dyn autoxide_kernel::unstable::storage::Storage>().unwrap();
        for row in rows {
            assert!(storage.get(&row.storage_key()).await.unwrap().is_none());
        }
    })
    .await
    .unwrap();
}

/// Ảnh trong suốt ra WebP; ảnh nhỏ hơn mọi cỡ, ảnh hỏng, file không phải ảnh: không có ảnh thu nhỏ, file vẫn dùng được.
#[tokio::test]
async fn anh_trong_suot_nho_hong_va_khong_phai_anh() {
    TestDatabase::run(async |test| {
        let app = app(test, "64").await;
        let clear = uploaded(&app, "logo.png", "image/png", &png(200, 100, true)).await;
        let listed =
            app.get(&format!("/api/v1/files/{clear}/variants")).token("ada").send().await.unwrap();
        assert_eq!(listed.json()["data"][0]["content_type"], "image/webp");

        let tiny = uploaded(&app, "tiny.png", "image/png", &png(32, 32, false)).await;
        assert!(sizes(&app, &tiny).await.is_empty());

        let mut broken = png(300, 300, false);
        broken.truncate(broken.len() / 2);
        let broken = uploaded(&app, "broken.png", "image/png", &broken).await;
        assert!(sizes(&app, &broken).await.is_empty());
        let content =
            app.get(&format!("/api/v1/files/{broken}/content")).token("ada").send().await.unwrap();
        assert_eq!(content.status_code(), StatusCode::OK);

        let text = uploaded(&app, "a.txt", "text/plain", b"not an image").await;
        assert!(sizes(&app, &text).await.is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tat_anh_thu_nho_bang_cau_hinh() {
    TestDatabase::run(async |test| {
        let app = app(test, "off").await;
        let id = uploaded(&app, "a.png", "image/png", &png(600, 300, false)).await;
        assert!(sizes(&app, &id).await.is_empty());
    })
    .await
    .unwrap();
}
