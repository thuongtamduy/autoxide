//! Số câu SQL để xác thực access token OAuth / MCP: token, grant (và grant cha của token đổi) đọc trong MỘT câu, rồi
//! quyền của người duyệt một câu — như đường phiên đăng nhập. SQLite và Postgres.

use super::*;

/// Số câu SELECT chạm bảng token hay bảng grant của OAuth.
fn oauth_reads(statements: &[String]) -> usize {
    statements
        .iter()
        .filter(|sql| {
            sql.starts_with("SELECT")
                && (sql.contains("FROM \"auth_oauth_tokens\"")
                    || sql.contains("FROM \"auth_oauth_grants\""))
        })
        .count()
}

#[tokio::test]
async fn xac_thuc_token_oauth_mot_cau_cho_token_va_grant() {
    TestDatabase::run(async |test| {
        let (app, session) = oauth_app(test).await;
        let rest = format!("{PUBLIC}/api/v1");
        let (client_id, code) = approved_code_for(&app, &session, &["notes.write"], &rest).await;
        let (status, tokens) = exchange_for(&app, &client_id, &code, pkce_verifier(), &rest).await;
        assert_eq!(status, StatusCode::OK, "{tokens}");
        let oauth = format!("Bearer {}", tokens["access_token"].as_str().unwrap());
        // Lần đầu ghi `last_used_at`: đo lần sau.
        let (status, _, _) = call(&app, "GET", "/me", Some(&oauth), None).await;
        assert_eq!(status, StatusCode::OK);

        let ((status, _, me), statements) =
            app.statements(call(&app, "GET", "/me", Some(&oauth), None)).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        // Grant đọc qua câu con của câu token (hay ngược lại): không câu riêng cho bảng grant.
        assert_eq!(oauth_reads(&statements), 1, "{statements:#?}");
    })
    .await
    .unwrap();
}
