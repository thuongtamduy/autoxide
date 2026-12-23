//! Tạo token SCIM (`POST /scim/tokens`) là trao quyền bền làm thay người tạo, như API key: tài khoản tự đăng ký chưa
//! xác minh email không tạo được; chủ hộp thư nhận lại tài khoản đồng thời thì không còn token nào của người đăng ký;
//! phiên đăng nhập đã lâu bị đòi xác nhận lại. Cả SQLite và Postgres.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::testing::Services;

/// Quản trị viên `email` (role `admin`, có `auth.scim.manage`) đánh dấu chờ xác minh; trả id.
async fn pending_admin(services: &Services, email: &str) -> Uuid {
    let account = NewAccount {
        email: email.to_owned(),
        name: "Root".to_owned(),
        password: Some(PASSWORD.to_owned()),
        admin: true,
    };
    let id = Accounts::create(services.users.as_ref(), &services.tenant, account).await.unwrap().id;
    let transaction = services.tenant.db().begin_write().await.unwrap();
    crate::pending_registration::mark_pending_in(&transaction, &services.tenant, id).await.unwrap();
    transaction.commit().await.unwrap();
    id
}

/// Số token SCIM do `user` tạo còn lưu.
async fn tokens_of(services: &Services, user: Uuid) -> i64 {
    use crate::scim::entity::ScimTokenRow;
    use autoxide_kernel::db::Queries as _;
    services
        .tenant
        .db()
        .read_latest()
        .find::<ScimTokenRow>()
        .filter(ScimTokenRow::CREATED_BY.eq(user))
        .count()
        .await
        .unwrap()
}

#[tokio::test]
async fn chua_xac_minh_email_thi_chua_tao_duoc_token_scim() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let root = pending_admin(&services, "root@example.com").await;
        let session = bearer(&app, "root@example.com", PASSWORD).await;
        let body = json!({"name": "Entra ID"});
        let (status, _, refused) =
            call(&app, "POST", "/scim/tokens", Some(&session), Some(body.clone())).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.email_verification_required")),
            "{refused}"
        );
        assert_eq!(tokens_of(&services, root).await, 0);

        let transaction = services.tenant.db().begin_write().await.unwrap();
        crate::pending_registration::clear_pending_in(&transaction, root).await.unwrap();
        transaction.commit().await.unwrap();
        let (status, _, created) =
            call(&app, "POST", "/scim/tokens", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(tokens_of(&services, root).await, 1);
    })
    .await
    .unwrap();
}

/// Chủ hộp thư nhận lại tài khoản đồng thời với lần tạo token SCIM của người đăng ký: không bao giờ còn token nào của
/// người đăng ký — trước khi nhận thì bị chặn vì chưa xác minh, sau khi nhận thì phiên đã kết thúc.
#[tokio::test]
async fn nhan_lai_tai_khoan_dong_thoi_voi_tao_token_scim_khong_de_lai_token() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        for round in 0..4 {
            let email = format!("root{round}@example.com");
            let root = pending_admin(&services, &email).await;
            let session = bearer(&app, &email, PASSWORD).await;
            let create = call(
                &app,
                "POST",
                "/scim/tokens",
                Some(&session),
                Some(json!({"name": "Entra ID"})),
            );
            let claim = async {
                let transaction = services.tenant.db().begin_write().await.unwrap();
                crate::user::lock_row_in(&transaction, root).await.unwrap();
                let claimed = crate::pending_registration::claim_unverified_in(
                    &services.users,
                    &services.tenant,
                    &transaction,
                    root,
                    None,
                )
                .await
                .unwrap();
                transaction.commit().await.unwrap();
                claimed
            };
            let ((status, _, answer), claimed) = tokio::join!(create, claim);
            assert_eq!(
                claimed,
                crate::pending_registration::Claim::Claimed,
                "lần {round}: chủ hộp thư phải nhận được tài khoản"
            );
            assert!(
                matches!(
                    (status, answer["code"].as_str()),
                    (StatusCode::FORBIDDEN, Some("auth.email_verification_required"))
                        | (StatusCode::UNAUTHORIZED, Some("auth.session_ended"))
                ),
                "lần {round}: {status} {answer}"
            );
            assert_eq!(tokens_of(&services, root).await, 0, "lần {round}");
        }
    })
    .await
    .unwrap();
}

/// Phiên đăng nhập đã lâu (quá cửa sổ xác nhận lại): tạo token bị đòi xác nhận lại; xác nhận xong thì tạo được.
#[tokio::test]
async fn tao_token_scim_doi_xac_nhan_lai() {
    use crate::session::entity::RefreshTokenRow;
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let account = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &services.tenant, account).await.unwrap();
        let login = json!({"email": "root@example.com", "password": PASSWORD});
        let (status, _, signed) = call(&app, "POST", "/login", None, Some(login)).await;
        assert_eq!(status, StatusCode::OK, "{signed}");
        let old = Timestamp::now() - Duration::from_mins(20);
        let transaction = services.tenant.db().begin_write().await.unwrap();
        transaction
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::AUTHENTICATED_AT, Some(old))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let body = json!({"refresh_token": signed["data"]["refresh_token"]});
        let (status, _, renewed) = call(&app, "POST", "/refresh", None, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{renewed}");
        let stale = format!("Bearer {}", renewed["data"]["access_token"].as_str().unwrap());

        let body = json!({"name": "Entra ID"});
        let (status, _, refused) =
            call(&app, "POST", "/scim/tokens", Some(&stale), Some(body.clone())).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("step_up_required")),
            "{refused}"
        );

        let confirm = json!({"method": "password", "password": PASSWORD});
        let (status, _, confirmed) =
            call(&app, "POST", "/me/reauth", Some(&stale), Some(confirm)).await;
        assert_eq!(status, StatusCode::OK, "{confirmed}");
        let fresh = format!("Bearer {}", confirmed["data"]["access_token"].as_str().unwrap());
        let (status, _, created) =
            call(&app, "POST", "/scim/tokens", Some(&fresh), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
    })
    .await
    .unwrap();
}
