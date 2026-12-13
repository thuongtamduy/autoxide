//! Duyệt client OAuth / MCP là trao quyền bền: đòi lần xác thực gần đây (step-up), và phiên kết thúc giữa lúc xác thực
//! và lúc ghi (đổi mật khẩu) thì không tạo grant. Cả SQLite và Postgres.

use super::*;
use crate::session::entity::RefreshTokenRow;
use autoxide_kernel::time::{Duration, Timestamp};

/// Đăng nhập `boss@example.com`: trả header `Authorization` và refresh token.
async fn sign_in(app: &TestApp) -> (String, String) {
    let body = json!({"email": "boss@example.com", "password": PASSWORD});
    let (status, _, answer) = call(app, "POST", "/login", None, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let access = format!("Bearer {}", answer["data"]["access_token"].as_str().unwrap());
    (access, answer["data"]["refresh_token"].as_str().unwrap().to_owned())
}

async fn approve(app: &TestApp, session: &str, token: &str) -> (StatusCode, Value) {
    let decision = json!({"permissions": ["notes.write"]});
    let path = format!("/oauth/requests/{token}/approve");
    let (status, _, answer) = call(app, "POST", &path, Some(session), Some(decision)).await;
    (status, answer)
}

async fn grants(tenant: &TenantContext) -> usize {
    tenant.db().read_latest().find::<GrantRow>().all().await.unwrap().len()
}

/// Bản đọc trễ (như bản sao ngừng sao chép) còn thấy phiên sống sau khi đổi mật khẩu, nên request duyệt vẫn qua bước xác
/// thực — như khi đổi mật khẩu commit ngay sau bước đó. Transaction ghi của lần duyệt phải thấy phiên đã kết thúc.
#[tokio::test]
async fn phien_ket_thuc_giua_chung_thi_khong_tao_grant() {
    TestDatabase::run(async |test| {
        let (app, _, tenant) = oauth_setup(test).await;
        let (session, _) = sign_in(&app).await;
        let (_, token) = pending_request(&app, &format!("{PUBLIC}/mcp")).await;

        test.freeze_reads(app.database()).await.unwrap();
        let body =
            json!({"current_password": PASSWORD, "new_password": "a brand new passphrase 42"});
        let (status, _, changed) =
            call(&app, "POST", "/me/password", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{changed}");

        let (status, answer) = approve(&app, &session, &token).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_ended")),
            "{answer}"
        );
        assert_eq!(grants(&tenant).await, 0, "không grant nào được tạo");
    })
    .await
    .unwrap();
}

/// Phiên đăng nhập đã lâu (quá cửa sổ xác nhận lại): duyệt client — kể cả client tự đăng ký — bị đòi xác nhận lại;
/// xác nhận xong thì duyệt được.
#[tokio::test]
async fn duyet_client_doi_xac_nhan_lai() {
    TestDatabase::run(async |test| {
        let (app, _, tenant) = oauth_setup(test).await;
        let (_, refresh) = sign_in(&app).await;
        let (_, token) = pending_request(&app, &format!("{PUBLIC}/mcp")).await;

        // Phiên đã 20 phút: refresh cấp token mang lần xác thực cũ.
        let old = Timestamp::now() - Duration::from_mins(20);
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::AUTHENTICATED_AT, Some(old))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let body = json!({"refresh_token": refresh});
        let (status, _, renewed) = call(&app, "POST", "/refresh", None, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{renewed}");
        let stale = format!("Bearer {}", renewed["data"]["access_token"].as_str().unwrap());

        let (status, answer) = approve(&app, &stale, &token).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("step_up_required")),
            "{answer}"
        );
        assert_eq!(grants(&tenant).await, 0);

        // Xác nhận lại bằng mật khẩu: token mới mang lần xác thực vừa xong, duyệt được (yêu cầu còn nguyên).
        let body = json!({"method": "password", "password": PASSWORD});
        let (status, _, confirmed) =
            call(&app, "POST", "/me/reauth", Some(&stale), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{confirmed}");
        let fresh = format!("Bearer {}", confirmed["data"]["access_token"].as_str().unwrap());
        let (status, answer) = approve(&app, &fresh, &token).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(grants(&tenant).await, 1);
    })
    .await
    .unwrap();
}

/// Duyệt client và đổi mật khẩu cùng lúc (nhiều lượt): dù bên nào tới trước, sau cả hai không còn grant nào sống —
/// đổi mật khẩu tới trước thì lần duyệt bị từ chối, tới sau thì thu hồi cả grant vừa tạo. Cả SQLite và Postgres.
#[tokio::test]
async fn duyet_song_song_doi_mat_khau_khong_de_grant_song() {
    TestDatabase::run(async |test| {
        let (app, _, tenant) = oauth_setup(test).await;
        let passwords = ["a brand new passphrase 41", "a brand new passphrase 42"];
        let mut current = PASSWORD;
        for round in 0..4 {
            let body = json!({"email": "boss@example.com", "password": current});
            let (status, _, answer) = call(&app, "POST", "/login", None, Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            let session = format!("Bearer {}", answer["data"]["access_token"].as_str().unwrap());
            let (_, token) = pending_request(&app, &format!("{PUBLIC}/mcp")).await;
            let next = passwords[round % 2];
            let change = json!({"current_password": current, "new_password": next});
            let (approved, changed) = tokio::join!(
                approve(&app, &session, &token),
                call(&app, "POST", "/me/password", Some(&session), Some(change)),
            );
            assert_eq!(changed.0, StatusCode::OK, "{:?}", changed.2);
            assert!(
                matches!(approved.0, StatusCode::OK | StatusCode::UNAUTHORIZED),
                "{approved:?}"
            );
            current = next;
            let live = tenant
                .db()
                .read_latest()
                .find::<GrantRow>()
                .filter(GrantRow::REVOKED_AT.is_null())
                .all()
                .await
                .unwrap();
            assert!(live.is_empty(), "lượt {round}: còn grant sống");
        }
    })
    .await
    .unwrap();
}

/// Tài khoản tự đăng ký chưa xác minh email không duyệt được client (grant bền có refresh token, như API key): 403
/// `auth.email_verification_required`, không grant nào, yêu cầu duyệt còn nguyên; xác minh xong thì duyệt được.
#[tokio::test]
async fn chua_xac_minh_email_thi_chua_duyet_duoc_client() {
    TestDatabase::run(async |test| {
        let (app, _, tenant) = oauth_setup(test).await;
        let (session, _) = sign_in(&app).await;
        let (_, token) = pending_request(&app, &format!("{PUBLIC}/mcp")).await;
        let boss = tenant
            .db()
            .read_latest()
            .find::<crate::user::entity::UserRow>()
            .filter(crate::user::entity::UserRow::EMAIL.eq("boss@example.com".to_owned()))
            .one()
            .await
            .unwrap()
            .unwrap()
            .id;
        let transaction = tenant.db().begin_write().await.unwrap();
        crate::pending_registration::mark_pending_in(&transaction, &tenant, boss).await.unwrap();
        transaction.commit().await.unwrap();

        let (status, answer) = approve(&app, &session, &token).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.email_verification_required")),
            "{answer}"
        );
        assert_eq!(grants(&tenant).await, 0);

        let transaction = tenant.db().begin_write().await.unwrap();
        crate::pending_registration::clear_pending_in(&transaction, boss).await.unwrap();
        transaction.commit().await.unwrap();
        let (status, answer) = approve(&app, &session, &token).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(grants(&tenant).await, 1);
    })
    .await
    .unwrap();
}
