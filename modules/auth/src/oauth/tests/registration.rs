//! Đăng ký client: đăng ký động (DCR) mặc định tắt.

use super::*;

/// Đăng ký động (DCR, deprecated trong MCP 2026-07-28) mặc định TẮT: metadata không quảng bá
/// `registration_endpoint`, `POST /oauth/register` trả 404; tài liệu metadata của client (CIMD) vẫn là đường chính.
#[tokio::test]
async fn dang_ky_dong_mac_dinh_tat() {
    TestDatabase::run(async |test| {
        let (app, _) = app_built(test, false, |builder| {
            builder
                .setting("AUTOXIDE_HTTP_PUBLIC_URL", PUBLIC)
                .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123")
                .setting("AUTOXIDE_AUTH_OAUTH_CONSENT_URL", CONSENT)
        })
        .await;
        let metadata: Value =
            app.get("/.well-known/oauth-authorization-server").send().await.unwrap().json();
        assert_eq!(metadata["client_id_metadata_document_supported"], true, "{metadata}");
        assert!(metadata.get("registration_endpoint").is_none(), "{metadata}");
        let (status, answer) =
            register(&app, json!({"redirect_uris": ["http://127.0.0.1:9/cb"]})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    })
    .await
    .unwrap();
}
