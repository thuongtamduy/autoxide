//! Bản xuất dữ liệu cá nhân của `auth` có MỌI phần gắn với người dùng: membership theo nút, client OAuth đã duyệt, quốc
//! gia / cách đăng nhập của phiên, lời mời đã nhận, lần kích hoạt role, mã đồng ý "xem như" (không mã), dấu tài khoản
//! khẩn cấp. Không phần nào mang secret. SQLite và Postgres.

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::event::Actor;
use autoxide_kernel::privacy::PersonalData as _;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use crate::user::NewUser;

#[tokio::test]
async fn ban_xuat_du_moi_phan() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let input = NewUser {
            email: "ada@example.com".to_owned(),
            name: "Ada".to_owned(),
            password: Some("correct horse battery staple".to_owned()),
        };
        let ada = services
            .users
            .create_with_roles(tenant, Actor::system(), input, true)
            .await
            .unwrap()
            .id;
        let session = services.sessions.open_session(tenant, ada, "password", None).await.unwrap();
        services.sessions.note_country(tenant, session.session_id, "VN").await.unwrap();
        let now = Timestamp::now();
        let key = TenantKey::new(tenant.id());
        let write = tenant.db().begin_write().await.unwrap();
        write
            .insert(crate::oauth::entity::GrantRow {
                tenant_id: key,
                id: Uuid::now_v7(),
                user_id: ada,
                client_id: "https://claude.example/client.json".to_owned(),
                client_name: "Claude".to_owned(),
                registration: "metadata".to_owned(),
                redirect_uri: "https://claude.example/cb".to_owned(),
                resource: "https://api.example.test/mcp".to_owned(),
                code_challenge: "secret-challenge".to_owned(),
                scope: "notes.read".to_owned(),
                created_at: now,
                expires_at: now + Duration::from_days(30),
                last_used_at: None,
                revoked_at: None,
                parent_grant_id: None,
                actor_name: None,
            })
            .exec()
            .await
            .unwrap();
        write
            .insert(crate::invitation::InvitationRow {
                tenant_id: key,
                id: Uuid::now_v7(),
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
                org_id: tenant.id().as_uuid(),
                role_ids: "[]".to_owned(),
                reference: None,
                invited_by: None,
                status: "accepted".to_owned(),
                expires_at: now,
                accepted_user_id: Some(ada),
                created_at: now,
                updated_at: now,
            })
            .exec()
            .await
            .unwrap();
        write
            .insert(crate::role::activation::ActivationRow {
                id: Uuid::now_v7(),
                tenant_id: key,
                user_id: ada,
                role_id: Uuid::now_v7(),
                org_id: tenant.id().as_uuid(),
                reason: "month-end close".to_owned(),
                minutes: 60,
                status: "ended".to_owned(),
                approval_id: None,
                decided_by: None,
                starts_at: Some(now),
                expires_at: Some(now),
                ended_at: Some(now),
                created_at: now,
            })
            .exec()
            .await
            .unwrap();
        write
            .insert(crate::view_as::ViewAsConsentRow {
                tenant_id: key,
                id: Uuid::now_v7(),
                user_id: ada,
                code_hash: "never-exported-hash".to_owned(),
                failures: 0,
                expires_at: now,
                used_at: None,
                created_at: now,
            })
            .exec()
            .await
            .unwrap();
        write
            .insert(crate::role::emergency::EmergencyRow {
                id: Uuid::now_v7(),
                tenant_id: key,
                user_id: ada,
                created_by: None,
                created_at: now,
            })
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();

        let data = crate::privacy::AuthPersonalData {
            users: services.users.clone(),
            roles: services.roles.clone(),
            sessions: services.sessions.clone(),
            api_keys: services.api_keys.clone(),
            passkeys: services.passkeys.clone(),
            mfa: services.mfa.clone(),
        };
        let export = data.export(tenant, ada).await.unwrap();

        assert_eq!(
            export["memberships"][0]["org_id"],
            tenant.id().as_uuid().to_string(),
            "{export}"
        );
        assert!(!export["memberships"][0]["roles"].as_array().unwrap().is_empty(), "{export}");
        assert_eq!(export["sessions"][0]["country"], "VN", "{export}");
        assert_eq!(export["sessions"][0]["sign_in_method"], "password", "{export}");
        assert_eq!(export["oauth_grants"][0]["client_name"], "Claude", "{export}");
        assert_eq!(export["oauth_grants"][0]["permissions"][0], "notes.read", "{export}");
        assert_eq!(export["invitations"][0]["status"], "accepted", "{export}");
        assert_eq!(export["role_activations"][0]["reason"], "month-end close", "{export}");
        assert!(export["view_as_consents"][0]["expires_at"].is_string(), "{export}");
        assert!(export["emergency_account"]["marked_at"].is_string(), "{export}");
        let text = export.to_string();
        for secret in ["secret-challenge", "never-exported-hash"] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
    })
    .await
    .unwrap();
}

/// Hồ sơ có cả ngôn ngữ, múi giờ người đó chọn và lần đăng nhập gần nhất.
#[tokio::test]
async fn ho_so_co_ngon_ngu_mui_gio_va_lan_dang_nhap_cuoi() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let input = NewUser { email: "ada@example.com".into(), name: "Ada".into(), password: None };
        let ada = services.users.create(tenant, Actor::system(), input).await.unwrap().id;
        let changes = crate::user::UserChanges {
            locale: Some(Some("vi".to_owned())),
            time_zone: Some(Some("Asia/Ho_Chi_Minh".to_owned())),
            ..Default::default()
        };
        services.users.update(tenant, Actor::user(ada), ada, changes, None).await.unwrap();
        services.sessions.open_session(tenant, ada, "password", None).await.unwrap();
        let export = services.personal_data.export(tenant, ada).await.unwrap();
        let profile = &serde_json::to_value(&export).unwrap()["auth"]["profile"];
        assert_eq!(profile["locale"], "vi", "{profile}");
        assert_eq!(profile["time_zone"], "Asia/Ho_Chi_Minh", "{profile}");
        assert!(profile["last_sign_in_at"].is_string(), "{profile}");
    })
    .await
    .unwrap();
}
