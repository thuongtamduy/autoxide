//! Token SCIM có hạn và dải IP được gọi (như API key): quá hạn hay gọi từ ngoài dải → 401 SCIM; đầu vào sai báo một
//! lần; danh sách cho thấy hạn và dải; migration `m0013` cho token cũ hạn tính từ lúc tạo. SQLite và Postgres.

use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::{Method, StatusCode};
use serde_json::json;

use super::tests::BASE;
use crate::http::test_support::{PASSWORD, app_built, bearer};
use crate::user::NewUser;

#[tokio::test]
async fn token_scim_het_han_va_ngoai_dai_ip_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, services) = app_built(test, false, |builder| {
            builder
                .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")
                .setting("AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT", "1")
        })
        .await;
        let input = NewUser {
            email: "boss@example.com".to_owned(),
            name: "Boss".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let tenant = &services.tenant;
        services
            .users
            .create_with_roles(tenant, autoxide_kernel::event::Actor::system(), input, true)
            .await
            .unwrap();
        crate::testing::admin_without_mfa(tenant).await;
        let admin = bearer(&app, "boss@example.com", PASSWORD).await;
        let create = async |body: serde_json::Value| {
            let response = app
                .post("/api/v1/auth/scim/tokens")
                .header("authorization", &admin)
                .json(body)
                .send()
                .await
                .unwrap();
            (response.status_code(), response.json())
        };

        // Đầu vào sai: mọi lỗi một lần.
        let (status, refused) =
            create(json!({"name": "Okta", "expires_in_days": 0, "allowed_ips": ["not an ip"]}))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        let fields: Vec<&str> = refused["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["field"].as_str().unwrap())
            .collect();
        assert_eq!(fields, ["expires_in_days", "allowed_ips[0]"], "{refused}");

        let (status, made) = create(
            json!({"name": "Okta", "expires_in_days": 1, "allowed_ips": ["203.0.113.0/24"]}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        assert_eq!(made["data"]["allowed_ips"], json!(["203.0.113.0/24"]), "{made}");
        assert!(made["data"]["expires_at"].is_string(), "{made}");
        let secret = made["data"]["token_secret"].as_str().unwrap().to_owned();
        let users = async |ip: &str| {
            app.request(Method::GET, &format!("{BASE}/Users"))
                .header("authorization", &format!("Bearer {secret}"))
                .header("x-forwarded-for", ip)
                .send()
                .await
                .unwrap()
                .status_code()
        };
        assert_eq!(users("203.0.113.9").await, StatusCode::OK);
        assert_eq!(users("198.51.100.1").await, StatusCode::UNAUTHORIZED);

        // Quá hạn: 401 cả từ dải cho phép.
        crate::testing::write_sql(
            &services.database,
            "UPDATE auth_scim_tokens SET expires_at = created_at",
        )
        .await;
        assert_eq!(users("203.0.113.9").await, StatusCode::UNAUTHORIZED);
    })
    .await
    .unwrap();
}

/// Token có từ trước `m0013_scim_token_limits` (chưa có hạn): bước dữ liệu cho hạn 365 ngày tính từ lúc tạo.
#[tokio::test]
async fn migration_cho_token_cu_han_tu_luc_tao() {
    TestDatabase::run(async |test| {
        let (app, services, _admin, _token) = super::tests::setup(test).await;
        drop(app);
        crate::testing::write_sql(
            &services.database,
            "UPDATE auth_scim_tokens SET expires_at = NULL",
        )
        .await;
        let migrator = autoxide_kernel::unstable::migration::Migrator::new(vec![
            autoxide_kernel::migration::ModuleMigrations::new("auth", crate::migration::all()),
        ])
        .unwrap();
        let all = crate::migration::all();
        let at = all.iter().position(|step| step.name() == "m0013_scim_token_limits").unwrap();
        migrator
            .down(&services.database, "auth", u32::try_from(all.len() - at).unwrap())
            .await
            .unwrap();
        migrator.up(&services.database).await.unwrap();
        let rows: Vec<(
            autoxide_kernel::time::Timestamp,
            Option<autoxide_kernel::time::Timestamp>,
        )> = autoxide_testkit::all_tenants(&services.database)
            .read()
            .sql("SELECT created_at, expires_at FROM auth_scim_tokens")
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        let (created, expires) = rows[0];
        assert_eq!(expires, Some(created + autoxide_kernel::time::Duration::from_days(365)));
        // Token tạo hơn 365 ngày trước: ân hạn 30 ngày tính từ lúc nâng cấp, không chết ngay.
        crate::testing::write_sql(
            &services.database,
            "UPDATE auth_scim_tokens SET expires_at = NULL",
        )
        .await;
        let old = autoxide_kernel::time::Timestamp::now()
            - autoxide_kernel::time::Duration::from_days(400);
        let write = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
        write
            .sql("UPDATE auth_scim_tokens SET created_at = :old")
            .bind("old", old)
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        migrator
            .down(&services.database, "auth", u32::try_from(all.len() - at).unwrap())
            .await
            .unwrap();
        migrator.up(&services.database).await.unwrap();
        let rows: Vec<(Option<autoxide_kernel::time::Timestamp>,)> =
            autoxide_testkit::all_tenants(&services.database)
                .read()
                .sql("SELECT expires_at FROM auth_scim_tokens")
                .all()
                .await
                .unwrap();
        let expires = rows[0].0.unwrap();
        let now = autoxide_kernel::time::Timestamp::now();
        assert!(expires > now + autoxide_kernel::time::Duration::from_days(29), "{expires:?}");
    })
    .await
    .unwrap();
}
