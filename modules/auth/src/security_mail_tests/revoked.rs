//! Thư khi token của phiên đã kết thúc bị gửi lại, và khi dùng một mã dự phòng — SQLite và Postgres.

use autoxide_kernel::unstable::db::SqlQueries as _;

use super::*;
use crate::session::entity::RefreshTokenRow;

const ENDED: &str = "An ended session of your account tried to continue";

/// Đăng nhập ada (quốc gia `VN`); trả refresh token.
async fn login(app: &TestApp) -> String {
    let headers = [("user-agent", "Firefox on Linux"), ("cf-ipcountry", "VN")];
    let body = json!({"email": "ada@example.com", "password": PASSWORD});
    let (status, _, login) = call_with(app, "POST", "/login", &headers, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{login}");
    login["data"]["refresh_token"].as_str().unwrap().to_owned()
}

/// Gửi `token` tới `/refresh`; trả mã lỗi (luôn bị từ chối ở đây).
async fn refused(app: &TestApp, token: &str) -> String {
    let body = json!({"refresh_token": token});
    let (status, _, refused) = call(app, "POST", "/refresh", None, Some(body)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused}");
    refused["code"].as_str().unwrap_or_default().to_owned()
}

/// Số event `auth.revoked_refresh_token_used` đã ghi trong khách mặc định.
async fn revoked_events(services: &Services) -> usize {
    let rows: Vec<(String,)> = services
        .tenant
        .db()
        .read_latest()
        .sql(
            "SELECT name FROM auth_events WHERE tenant_id = :tenant \
             AND name = 'auth.revoked_refresh_token_used'",
        )
        .all()
        .await
        .unwrap();
    rows.len()
}

/// Kết thúc mọi phiên của ada như quản trị viên (không phải đăng xuất bằng chính token).
async fn end_sessions(services: &Services) {
    let user = ada(services).await;
    services.sessions.revoke_sessions(&services.tenant, Actor::system(), user, None).await.unwrap();
}

#[tokio::test]
async fn token_cua_phien_da_ket_thuc_mot_thu_du_gui_lai_nhieu_lan() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let token = login(&app).await;
        end_sessions(&services).await;
        settle(&app).await;
        services.mails.clear();

        // Kẻ cầm token gửi lại ba lần: client nhận cùng mã như trước, mỗi lần một event, chỉ một thư.
        for _ in 0..3 {
            assert_eq!(refused(&app, &token).await, "auth.invalid_refresh_token");
            settle(&app).await;
        }
        assert_eq!(revoked_events(&services).await, 3);
        let mail = one(&take(&services), ENDED);
        assert!(mail.text.contains("Country where the session was opened: VN."), "{}", mail.text);
        assert!(!mail.text.contains("Firefox"), "không đưa User-Agent vào thư");
        assert!(!mail.text.contains(&token), "không lộ refresh token");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dang_xuat_bang_chinh_token_roi_gui_lai_khong_canh_bao() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let token = login(&app).await;
        let body = json!({"refresh_token": token});
        let (status, _, _) = call(&app, "POST", "/logout", None, Some(body)).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        settle(&app).await;
        services.mails.clear();
        // Tab cũ làm mới sau khi đăng xuất: vô hại.
        assert_eq!(refused(&app, &token).await, "auth.invalid_refresh_token");
        settle(&app).await;
        assert_eq!(revoked_events(&services).await, 0);
        assert!(take(&services).is_empty());

        // Phiên đã bị quản trị viên kết thúc: kẻ cầm token "đăng xuất" sau đó không xoá được dấu.
        let stolen = login(&app).await;
        end_sessions(&services).await;
        let body = json!({"refresh_token": stolen});
        let (status, _, _) = call(&app, "POST", "/logout", None, Some(body)).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        settle(&app).await;
        services.mails.clear();
        refused(&app, &stolen).await;
        settle(&app).await;
        assert_eq!(revoked_events(&services).await, 1);
        one(&take(&services), ENDED);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn token_da_het_han_khong_canh_bao() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let token = login(&app).await;
        end_sessions(&services).await;
        // Thiết bị để lâu: token đã hết hạn thì có thu hồi hay không cũng không dùng được — không báo.
        let user = ada(&services).await;
        let past = Timestamp::now() - autoxide_kernel::time::Duration::from_hours(1);
        let write = services.tenant.db().begin_write().await.unwrap();
        write
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::EXPIRES_AT, past)
            .filter(RefreshTokenRow::USER_ID.eq(user))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        settle(&app).await;
        services.mails.clear();
        refused(&app, &token).await;
        settle(&app).await;
        assert_eq!(revoked_events(&services).await, 0);
        assert!(take(&services).is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dung_lai_roi_gui_token_moi_nhat_moi_loai_mot_thu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let first = login(&app).await;
        let body = json!({"refresh_token": first});
        let (status, _, rotated) = call(&app, "POST", "/refresh", None, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{rotated}");
        let newest = rotated["data"]["refresh_token"].as_str().unwrap().to_owned();
        settle(&app).await;
        services.mails.clear();
        // Token cũ bị dùng lại → cả phiên bị thu hồi; rồi token mới nhất (đã thu hồi) bị gửi tới.
        assert_eq!(refused(&app, &first).await, "auth.refresh_token_reused");
        assert_eq!(refused(&app, &newest).await, "auth.invalid_refresh_token");
        settle(&app).await;
        assert_eq!(revoked_events(&services).await, 1);
        // Mỗi loại một khoá chống trùng: thư "phiên đã kết thúc" không chặn thư "dùng lại token" nặng hơn.
        let mut subjects: Vec<String> = take(&services).into_iter().map(|m| m.subject).collect();
        subjects.sort();
        assert_eq!(subjects, ["A session of your account was ended for safety", ENDED]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dung_ma_du_phong_mot_thu_khong_lo_ma() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let user = ada(&services).await;
        let secret = enable_totp(&services, user).await;
        let next = code_at(&secret, unix_now() + STEP);
        let codes =
            services.mfa.regenerate_recovery_codes(&services.tenant, user, &next).await.unwrap();
        settle(&app).await;
        services.mails.clear();

        let credentials = json!({"email": "ada@example.com", "password": PASSWORD});
        let (status, _, login) = call(&app, "POST", "/login", None, Some(credentials)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{login}");
        let second = json!({"mfa_token": login["data"]["mfa_token"], "code": codes[0]});
        let (status, _, tokens) = call(&app, "POST", "/login/mfa", None, Some(second)).await;
        assert_eq!(status, StatusCode::OK, "{tokens}");
        settle(&app).await;
        let mail = one(&take(&services), "A recovery code was used");
        assert!(mail.text.contains("Unused recovery codes left: 9."), "{}", mail.text);
        for code in &codes {
            assert!(!mail.text.contains(code.as_str()), "không lộ mã dự phòng");
        }

        // Mã dự phòng sai hay đã dùng: không thư.
        let credentials = json!({"email": "ada@example.com", "password": PASSWORD});
        let (_, _, login) = call(&app, "POST", "/login", None, Some(credentials)).await;
        let again = json!({"mfa_token": login["data"]["mfa_token"], "code": codes[0]});
        let (status, _, _) = call(&app, "POST", "/login/mfa", None, Some(again)).await;
        assert_ne!(status, StatusCode::OK);
        settle(&app).await;
        assert!(take(&services).is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tai_khoan_bi_khoa_khong_nhan_thu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let token = login(&app).await;
        end_sessions(&services).await;
        crate::user::entity_for_tests::disable(&services.tenant, ada(&services).await).await;
        settle(&app).await;
        services.mails.clear();
        refused(&app, &token).await;
        settle(&app).await;
        // Event vẫn ghi cho audit; tài khoản bị khoá không có gì để làm nên không thư.
        assert_eq!(revoked_events(&services).await, 1);
        assert!(take(&services).is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dang_xuat_bang_token_cu_khong_tat_canh_bao() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let old = login(&app).await;
        let body = json!({"refresh_token": old});
        let (status, _, rotated) = call(&app, "POST", "/refresh", None, Some(body.clone())).await;
        assert_eq!(status, StatusCode::OK, "{rotated}");
        let live = rotated["data"]["refresh_token"].as_str().unwrap().to_owned();
        // Kẻ cầm token cũ (đã đổi) đăng xuất phiên: chủ vẫn được báo khi token sống của họ bị từ chối.
        let (status, _, _) = call(&app, "POST", "/logout", None, Some(body)).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        settle(&app).await;
        services.mails.clear();
        refused(&app, &live).await;
        settle(&app).await;
        assert_eq!(revoked_events(&services).await, 1);
        one(&take(&services), ENDED);
    })
    .await
    .unwrap();
}
