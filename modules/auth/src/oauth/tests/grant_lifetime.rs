//! Refresh token OAuth không kéo dài grant: mỗi refresh token mới hết hạn đúng lúc grant hết hạn (hạn tuyệt đối đặt lúc
//! duyệt), và grant hết hạn thì refresh bị từ chối. Cả SQLite và Postgres.

use super::*;
use autoxide_kernel::time::{Duration, Timestamp};

/// Hạn của các refresh token OAuth còn lưu của khách.
async fn refresh_expiries(tenant: &TenantContext) -> Vec<Timestamp> {
    let read = tenant.db().read_latest();
    let rows = read.find::<TokenRow>().all().await.unwrap();
    rows.into_iter().filter(|row| row.kind == "refresh").map(|row| row.expires_at).collect()
}

#[tokio::test]
async fn refresh_oauth_khong_vuot_han_grant_va_grant_het_han_thi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, session, tenant) = oauth_setup(test).await;
        let (client_id, code) = approved_code(&app, &session, &["notes.write"]).await;
        let (status, tokens) = exchange(&app, &client_id, &code, pkce_verifier()).await;
        assert_eq!(status, StatusCode::OK, "{tokens}");
        let grant = tenant.db().read_latest().find::<GrantRow>().one().await.unwrap().unwrap();

        // Đổi refresh token: token mới vẫn hết hạn đúng lúc grant hết hạn, không trượt thêm.
        let refresh = tokens["refresh_token"].as_str().unwrap().to_owned();
        let refreshing = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh.as_str()),
            ("client_id", client_id.as_str()),
        ];
        let (status, renewed) = form(&app, "/oauth/token", &refreshing).await;
        assert_eq!(status, StatusCode::OK, "{renewed}");
        let expiries = refresh_expiries(&tenant).await;
        assert!(!expiries.is_empty());
        assert!(expiries.iter().all(|at| *at == grant.expires_at), "{expiries:?}");

        // Grant hết hạn (dời mốc về quá khứ): refresh token còn lại bị từ chối.
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<GrantRow>()
            .set(GrantRow::EXPIRES_AT, Timestamp::now() - Duration::from_secs(1))
            .filter(GrantRow::ID.eq(grant.id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let next = renewed["refresh_token"].as_str().unwrap().to_owned();
        let refreshing = [
            ("grant_type", "refresh_token"),
            ("refresh_token", next.as_str()),
            ("client_id", client_id.as_str()),
        ];
        let (status, refused) = form(&app, "/oauth/token", &refreshing).await;
        assert_eq!(
            (status, refused["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_grant"))
        );
    })
    .await
    .unwrap();
}
