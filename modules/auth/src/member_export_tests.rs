//! Exporter `auth.members` qua khung xuất của kernel: một dòng mỗi role đang giữ, kèm email đầy đủ; đòi cả
//! `auth.read_personal` lẫn `auth.users.read`; không lẫn khách khác. Cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::event::Actor;
use autoxide_kernel::unstable::storage::Storage;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::http::test_support::{PASSWORD, app_built, bearer_home, call_with};
use crate::testing::Services;
use crate::user::NewUser;

/// Người có đúng các permission `permissions`; trả header `Authorization`.
async fn staff(app: &TestApp, services: &Services, name: &str, permissions: &[&str]) -> String {
    let tenant = &services.tenant;
    let input = crate::role::RoleInput {
        denies: Vec::new(),
        requires_mfa: false,
        name: format!("{name}-role"),
        description: String::new(),
        permissions: permissions.iter().map(|name| (*name).to_owned()).collect(),
        grants: Vec::new(),
    };
    let role = services.roles.create(tenant, Actor::system(), input).await.unwrap().id;
    let email = format!("{name}@example.com");
    let input = NewUser {
        email: email.clone(),
        name: format!("={name}"),
        password: Some(PASSWORD.to_owned()),
    };
    let user = services.users.create(tenant, Actor::system(), input).await.unwrap().id;
    services.roles.set_user_roles(tenant, Actor::system(), user, vec![role]).await.unwrap();
    bearer_home(app, &email, PASSWORD).await
}

/// Xuất bằng phiên `session`: trạng thái của lệnh, hay của lượt xuất và nội dung file.
async fn export(app: &TestApp, session: &str) -> Result<(Value, String), StatusCode> {
    export_with(app, session, json!({})).await
}

async fn export_with(
    app: &TestApp,
    session: &str,
    filters: Value,
) -> Result<(Value, String), StatusCode> {
    const BASE: &str = "/api/v1/kernel/exports";
    let body = json!({"exporter": "auth.members", "filters": filters});
    let created = app.post(BASE).header("authorization", session).json(body).send().await.unwrap();
    if created.status_code() != StatusCode::CREATED {
        return Err(created.status_code());
    }
    while app.run_jobs().await.unwrap() > 0 {}
    let path = format!("{BASE}/{}", created.json()["data"]["id"].as_str().unwrap());
    let run = app.get(&path).header("authorization", session).send().await.unwrap().json();
    let file = app.get(&format!("{path}/download")).header("authorization", session);
    Ok((run["data"].clone(), file.send().await.unwrap().text()))
}

#[tokio::test]
async fn xuat_thanh_vien_role_va_don_vi() {
    TestDatabase::run(async |test| {
        let (app, services) = app_built(test, false, |builder| {
            builder
                .provide::<dyn Storage>(Arc::new(MemoryStorage::new()))
                .tenant("beta")
        })
        .await;
        let other = app.tenant("beta").await.unwrap();
        let input = NewUser { email: "eve@example.com".into(), name: "Eve".into(), password: None };
        services.users.create_with_roles(&other, Actor::system(), input, true).await.unwrap();

        let both = staff(&app, &services, "hr", &["auth.users.read", "auth.read_personal"]).await;
        let list_only = staff(&app, &services, "list", &["auth.users.read"]).await;
        let personal_only = staff(&app, &services, "email", &["auth.read_personal"]).await;

        let (run, file) = export(&app, &both).await.unwrap();
        assert_eq!(run["status"], "succeeded", "{run}");
        let lines: Vec<&str> = file.trim_start_matches('\u{feff}').lines().collect();
        assert_eq!(
            lines[0],
            "user_id,email,name,kind,disabled_at,org_id,unit,role_id,role,eligible,conditional,since"
        );
        assert_eq!(lines.len(), 4, "một dòng mỗi role đang giữ: {file}");
        let hr = lines.iter().find(|line| line.contains("hr@example.com")).unwrap();
        let root = services.tenant.id().as_uuid().to_string();
        assert!(hr.contains(",'=hr,person,,") && hr.contains(&root), "{hr}");
        assert!(hr.contains(",hr-role,false,false,"), "{hr}");
        // Ada không giữ role nào; Eve ở khách khác.
        assert!(!file.contains("ada@example.com") && !file.contains("eve@example.com"), "{file}");

        // Theo đơn vị và role: chỉ hẹp đi. Đơn vị lạ hay của khách khác: không dòng nào.
        let role = hr.split(',').nth(7).unwrap();
        for (filters, rows) in [
            (json!({"org_id": root}), 3),
            (json!({"org_id": root, "role_id": role}), 1),
            (json!({"org_id": other.id().as_uuid()}), 0),
        ] {
            let (run, file) = export_with(&app, &both, filters.clone()).await.unwrap();
            assert_eq!(run["rows_written"], rows, "{filters}: {file}");
        }

        // Màn hình cho xem danh sách với email che; file thì không có bản che.
        let headers = [("authorization", list_only.as_str())];
        let (status, _, _) = call_with(&app, "GET", "/memberships", &headers, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(export(&app, &list_only).await.unwrap_err(), StatusCode::FORBIDDEN);
        let (run, file) = export(&app, &personal_only).await.unwrap();
        assert_eq!(run["status"], "failed", "{run}");
        assert!(!file.contains("@example.com"), "{file}");
    })
    .await
    .unwrap();
}

/// Key gắn đơn vị xuất đúng những người danh sách membership cho nó thấy.
#[tokio::test]
async fn key_gan_don_vi_chi_xuat_nguoi_trong_nhanh() {
    use autoxide_kernel::tenancy::{OrgId, OrgTree};
    TestDatabase::run(async |test| {
        let (app, services) = app_built(test, false, |builder| {
            builder.provide::<dyn Storage>(Arc::new(MemoryStorage::new()))
        })
        .await;
        let tenant = &services.tenant;
        let input = NewUser {
            email: "boss@example.com".into(),
            name: "Boss".into(),
            password: Some(PASSWORD.into()),
        };
        services.users.create_with_roles(tenant, Actor::system(), input, true).await.unwrap();
        let boss = bearer_home(&app, "boss@example.com", PASSWORD).await;
        let [a, b] = std::array::from_fn(|_| OrgId::from_uuid(uuid::Uuid::now_v7()));
        let write = tenant.db().begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        for unit in [a, b] {
            OrgTree::insert(&write, tenant.id(), unit, root, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        let body = json!({"name": "label", "permissions": []});
        let headers = [("authorization", boss.as_str())];
        let (_, _, role) = call_with(&app, "POST", "/roles", &headers, Some(body)).await;
        let role = role["data"]["id"].clone();
        for (name, units) in [("inside", vec![a]), ("both", vec![a, b]), ("outside", vec![b])] {
            let input = NewUser {
                email: format!("{name}@example.com"),
                name: name.to_owned(),
                password: None,
            };
            let id = services.users.create(tenant, Actor::system(), input).await.unwrap().id;
            let units: Vec<Value> = units
                .iter()
                .map(|unit| json!({"org_id": unit.as_uuid(), "role_ids": [role]}))
                .collect();
            let path = format!("/users/{id}/memberships");
            let body = Some(json!({"memberships": units}));
            let (status, _, set) = call_with(&app, "PUT", &path, &headers, body).await;
            assert_eq!(status, StatusCode::OK, "{set}");
        }
        let body = json!({
            "name": "export", "current_password": PASSWORD, "org_id": a.as_uuid(),
            "permissions": ["auth.users.read", "auth.read_personal"],
        });
        let (status, _, key) = call_with(&app, "POST", "/api-keys", &headers, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{key}");
        let key = format!("Bearer {}", key["data"]["key"].as_str().unwrap());
        let (run, file) = export(&app, &key).await.unwrap();
        assert_eq!(run["status"], "succeeded", "{run}");
        assert!(file.contains("inside@example.com"), "{file}");
        for name in ["both@", "outside@", "boss@"] {
            assert!(!file.contains(name), "{name}: {file}");
        }
        let (_, file) = export(&app, &boss).await.unwrap();
        assert!(
            file.contains("both@example.com") && file.contains("outside@example.com"),
            "{file}"
        );
    })
    .await
    .unwrap();
}
