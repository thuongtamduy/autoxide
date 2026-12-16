//! Số câu SQL của `GET /auth/me` gọi bằng API key: key cùng permission của nó đọc trong một câu (LEFT JOIN), nên chỉ
//! hơn access token đúng một câu (đọc key); quyền của key vẫn đủ mọi permission của nó. Chạy trên SQLite và Postgres.

use autoxide_kernel::event::Actor;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::mfa::service::tests::code_at;
use crate::user::NewUser;

#[tokio::test]
async fn me_bang_api_key_bon_cau_sql() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let boss = NewUser {
            email: "boss@example.com".to_owned(),
            name: "Boss".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create_with_roles(&tenant, Actor::system(), boss, true).await.unwrap();
        let session = bearer(&app, "boss@example.com", PASSWORD).await;
        let body = json!({
            "name": "agent", "current_password": PASSWORD,
            "permissions": ["auth.users.read", "auth.roles.read", "notes.read"],
        });
        let (status, _, created) =
            call(&app, "POST", "/api-keys", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let key = format!("Bearer {}", created["data"]["key"].as_str().unwrap());
        // Lần đầu ghi `last_used_at` (tối đa một lần mỗi phút): đo lần sau.
        let (status, _, me) = call(&app, "GET", "/me", Some(&key), None).await;
        assert_eq!(status, StatusCode::OK, "{me}");

        let ((status, _, me), statements) =
            app.statements(call(&app, "GET", "/me", Some(&key), None)).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        let mut permissions: Vec<&str> = me["data"]["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap())
            .collect();
        permissions.sort_unstable();
        assert_eq!(permissions, ["auth.roles.read", "auth.users.read", "notes.read"], "{me}");
        assert_eq!(me["data"]["all_permissions"], false, "{me}");
        // Đọc key + permission của key, quyền của chủ key, tài khoản, email đang chờ đổi. Trước: 5 câu.
        assert_eq!(statements.len(), 4, "{statements:#?}");
        assert!(
            !statements
                .iter()
                .any(|sql| sql.starts_with("SELECT")
                    && sql.contains("FROM \"auth_api_key_permission\"")),
            "the key's permissions are read in the key's query: {statements:#?}"
        );

        // Access token: một câu ít hơn (không có câu đọc key).
        let (_, token_statements) =
            app.statements(call(&app, "GET", "/me", Some(&session), None)).await;
        assert_eq!(token_statements.len(), 3, "{token_statements:#?}");
    })
    .await
    .unwrap();
}

/// Cờ `mfa_required` của `GET /me` (và `passkey_required` khi đăng nhập) chỉ xét membership và yếu tố thứ hai của
/// CHÍNH người gọi — câu con lọc theo người gọi để SQLite không dựng danh sách membership của cả khách. Người giữ role
/// đòi MFA mà chưa bật MFA vẫn bị đòi dù người khác trong khách đã bật; người không giữ role đó thì không bị đòi dù
/// người khác giữ. Chạy trên SQLite và Postgres.
#[tokio::test]
async fn mfa_required_chi_theo_membership_cua_nguoi_goi() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let create = async |email: &str| {
            let input = NewUser {
                email: email.to_owned(),
                name: email.to_owned(),
                password: Some(PASSWORD.to_owned()),
            };
            services.users.create(&tenant, Actor::system(), input).await.unwrap()
        };
        // `holder`: role đòi MFA, chưa bật MFA. `plain`: không role đòi MFA. `armed`: role đòi MFA, đã bật TOTP.
        // `keyed`: role đòi MFA, chỉ có passkey. `loose`: không role đòi MFA, có passkey.
        let holder = create("holder@example.com").await;
        let plain = create("plain@example.com").await;
        let armed = create("armed@example.com").await;
        let keyed = create("keyed@example.com").await;
        let loose = create("loose@example.com").await;
        let strict = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: true,
            name: "treasurer".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let strict = services.roles.create(&tenant, Actor::system(), strict).await.unwrap();
        let relaxed = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "reader".to_owned(),
            description: String::new(),
            permissions: vec!["notes.read".to_owned()],
            grants: Vec::new(),
        };
        let relaxed = services.roles.create(&tenant, Actor::system(), relaxed).await.unwrap();
        for (user, roles) in [
            (holder.id, vec![strict.id, relaxed.id]),
            (plain.id, vec![relaxed.id]),
            (armed.id, vec![strict.id]),
            (keyed.id, vec![strict.id]),
            (loose.id, vec![relaxed.id]),
        ] {
            services.roles.set_user_roles(&tenant, Actor::system(), user, roles).await.unwrap();
        }
        let setup = services.mfa.start_totp(&tenant, armed.id, &armed.email).await.unwrap();
        let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
        services
            .mfa
            .confirm_totp(&tenant, armed.id, &code_at(&setup.secret, now), None)
            .await
            .unwrap();
        for (seed, user) in [(11, keyed.id), (12, loose.id)] {
            let mut device = crate::passkey::testing::SoftAuthenticator::new(seed);
            let ceremony =
                services.passkeys.start_registration(&tenant, user, PASSWORD).await.unwrap();
            let credential = device.register(&ceremony.options);
            services
                .passkeys
                .finish_registration(&tenant, user, ceremony.id, "Laptop", &credential)
                .await
                .unwrap();
        }

        // `holder` mới bắt đầu bật TOTP, chưa xác nhận: chưa tính là đã bật MFA.
        services.mfa.start_totp(&tenant, holder.id, &holder.email).await.unwrap();
        let pending =
            async |id| services.users.own_account(&tenant, id).await.unwrap().unwrap().mfa_pending;
        assert!(pending(holder.id).await, "giữ role đòi MFA, chưa bật MFA");
        assert!(!pending(plain.id).await, "không giữ role đòi MFA");
        assert!(!pending(armed.id).await, "đã bật TOTP");
        assert!(!pending(keyed.id).await, "đã có passkey");
        assert!(!pending(loose.id).await, "không giữ role đòi MFA");

        let passkey_only =
            async |id| crate::role::passkey_required(&tenant, id, false).await.unwrap();
        assert!(passkey_only(keyed.id).await, "role đòi MFA, yếu tố duy nhất là passkey");
        assert!(!passkey_only(loose.id).await, "có passkey nhưng không giữ role đòi MFA");
        assert!(!passkey_only(holder.id).await, "giữ role đòi MFA nhưng không có passkey");
        assert!(!passkey_only(armed.id).await, "đã bật TOTP");

        // Qua REST: người giữ role đòi MFA thấy `mfa_required`, quyền của role bị giữ.
        let session = bearer(&app, "holder@example.com", PASSWORD).await;
        let (status, _, me) = call(&app, "GET", "/me", Some(&session), None).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        assert_eq!(me["data"]["mfa_required"], true, "{me}");
        assert_eq!(me["data"]["permissions"], json!(["notes.read"]), "{me}");
        // Người không giữ role đòi MFA: cờ tắt, số câu như access token thường (ba câu, không tăng).
        let session = bearer(&app, "plain@example.com", PASSWORD).await;
        let (_, _, me) = call(&app, "GET", "/me", Some(&session), None).await;
        assert_eq!(me["data"]["mfa_required"], false, "{me}");
        let ((status, _, me), statements) =
            app.statements(call(&app, "GET", "/me", Some(&session), None)).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        assert_eq!(statements.len(), 3, "{statements:#?}");
        // Câu con chỉ chạm membership / yếu tố thứ hai của người gọi (lọc `user_id`), không dựng danh sách cả khách.
        let account = statements
            .iter()
            .find(|sql| sql.contains("FROM \"auth_user_role\"") && sql.contains("CASE WHEN"))
            .unwrap_or_else(|| panic!("no account query: {statements:#?}"));
        for table in ["auth_user_role", "auth_totp", "auth_passkey"] {
            assert!(
                account.contains(&format!("\"{table}\".\"user_id\" = ")),
                "{table} subquery is not narrowed to the caller: {account}"
            );
        }
    })
    .await
    .unwrap();
}
