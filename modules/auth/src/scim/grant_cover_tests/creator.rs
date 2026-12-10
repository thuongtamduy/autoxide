//! Token SCIM khi người tạo bị khoá, bị xoá hay mất `auth.scim.manage`: token không làm được gì, kể cả đọc. Qua REST
//! thật, cả SQLite và Postgres.

use super::*;

#[tokio::test]
async fn token_cua_nguoi_tao_bi_khoa_hay_bi_xoa() {
    TestDatabase::run(async |test| {
        let (app, services, admin, admin_token) = setup(test).await;
        let tenant = &services.tenant;
        let (group_id, _) = admin_group(&app, &services, &admin, &admin_token).await;
        let path = format!("/Groups/{group_id}");
        // Người có permission (để thử khoá) và người không có gì (để thử tạo).
        let (_, _) = sync_operator(&app, &services, "it@example.com").await;
        let it = services.users.find_by_email(tenant, "it@example.com").await.unwrap().unwrap();
        let admin_id =
            services.users.find_by_email(tenant, "boss@example.com").await.unwrap().unwrap().id;
        assert_eq!(creator_status(&app, &admin, admin_id).await, "active");

        let mut tokens = Vec::new();
        for email in ["gone@example.com", "locked@example.com"] {
            let input = NewUser {
                email: email.to_owned(),
                name: "Admin".to_owned(),
                password: Some(PASSWORD.to_owned()),
            };
            let user = services
                .users
                .create_with_roles(tenant, Actor::system(), input, true)
                .await
                .unwrap();
            let access = bearer(&app, email, PASSWORD).await;
            tokens.push((user.id, scim_token(&app, &access, None).await));
        }
        let (gone, gone_token) = tokens.remove(0);
        let (locked, locked_token) = tokens.remove(0);
        services.users.delete(tenant, Actor::system(), gone).await.unwrap();
        {
            use crate::user::entity::UserRow;
            let transaction = tenant.db().begin_write().await.unwrap();
            transaction
                .update::<UserRow>()
                .set(UserRow::DISABLED_AT, Some(autoxide_kernel::time::Timestamp::now()))
                .filter(UserRow::ID.eq(locked))
                .exec()
                .await
                .unwrap();
            transaction.commit().await.unwrap();
        }
        // Xoá tài khoản thu hồi luôn token SCIM nó tạo; khoá thẳng trong
        // database (không qua service) thì token còn, nhưng người tạo bị khoá nên token không làm được gì.
        let (status, _) = scim(&app, "GET", "/Users", &gone_token, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(creator_status(&app, &admin, locked).await, "disabled");

        // Liên kết tài khoản `it` (có permission) với SCIM bằng token của admin, để thử khoá.
        let (status, linked) =
            scim(&app, "POST", "/Users", &admin_token, Some(user_body("it@example.com", "it")))
                .await;
        assert_eq!(status, StatusCode::CREATED, "{linked}");
        {
            let (label, token) = ("disabled", &locked_token);
            let body = user_body("late@example.com", "late@example.com");
            let (status, refused) = scim(&app, "POST", "/Users", token, Some(body)).await;
            assert_forbidden(status, &refused);
            let stranger = scim_user(&app, &admin_token, &format!("{label}@example.com")).await;
            let add =
                patch(json!([{"op": "add", "path": "members", "value": [{"value": stranger}]}]));
            let (status, body) = scim(&app, "PATCH", &path, token, Some(add)).await;
            assert_forbidden(status, &body);
            assert!(!is_admin(&services, &stranger).await, "{label}");
            let deactivate = patch(json!([{"op": "replace", "value": {"active": false}}]));
            let (status, body) =
                scim(&app, "PATCH", &format!("/Users/{}", it.id), token, Some(deactivate)).await;
            assert_forbidden(status, &body);
        }
        assert!(services.users.get(tenant, it.id).await.unwrap().unwrap().disabled_at.is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_tao_mat_quyen_scim_thi_token_bi_tu_choi_moi_thao_tac() {
    TestDatabase::run(async |test| {
        let (app, services, admin, admin_token) = setup(test).await;
        let (group_id, _) = admin_group(&app, &services, &admin, &admin_token).await;
        // Admin thứ hai tạo token, rồi bị hạ quyền (mất cả `auth.scim.manage`).
        let input = NewUser {
            email: "second@example.com".to_owned(),
            name: "Second".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let second = services
            .users
            .create_with_roles(&services.tenant, Actor::system(), input, true)
            .await
            .unwrap();
        let second_access = bearer(&app, "second@example.com", PASSWORD).await;
        let second_token = scim_token(&app, &second_access, None).await;
        let (status, _) = scim(&app, "GET", "/Users", &second_token, None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, body) = call(
            &app,
            "PUT",
            &format!("/users/{}/roles", second.id),
            Some(&admin),
            Some(json!({"role_ids": []})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(creator_status(&app, &admin, second.id).await, "missing_permission");
        // Đọc danh bạ, đọc nhóm, tạo tài khoản, sửa nhóm: đều 403.
        let (status, body) = scim(&app, "GET", "/Users", &second_token, None).await;
        assert_forbidden(status, &body);
        let path = format!("/Groups/{group_id}");
        let (status, body) = scim(&app, "GET", &path, &second_token, None).await;
        assert_forbidden(status, &body);
        let new_user = user_body("late@example.com", "late@example.com");
        let (status, body) = scim(&app, "POST", "/Users", &second_token, Some(new_user)).await;
        assert_forbidden(status, &body);
        let stranger = scim_user(&app, &admin_token, "stranger@example.com").await;
        let add = patch(json!([{"op": "add", "path": "members", "value": [{"value": stranger}]}]));
        let (status, body) = scim(&app, "PATCH", &path, &second_token, Some(add)).await;
        assert_forbidden(status, &body);
        assert!(!is_admin(&services, &stranger).await);
        let found = services.users.find_by_email(&services.tenant, "late@example.com").await;
        assert!(found.unwrap().is_none());
        // Token của người còn quyền vẫn dùng được.
        let (status, _) = scim(&app, "GET", "/Users", &admin_token, None).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_tao_mat_quyen_quan_ly_scim_thi_token_khong_cap_duoc_gi() {
    // Người tạo còn role `editor` nhưng mất `auth.scim.manage`: token không cấp được cả `editor`.
    TestDatabase::run(async |test| {
        let (app, services, admin, admin_token) = setup(test).await;
        let tenant = &services.tenant;
        let editor = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "editor".to_owned(),
            description: String::new(),
            permissions: vec!["notes.write".to_owned()],
            grants: Vec::new(),
        };
        let editor = services.roles.create(tenant, Actor::system(), editor).await.unwrap();
        let (_, low_token) = sync_operator(&app, &services, "it@example.com").await;
        let it = services.users.find_by_email(tenant, "it@example.com").await.unwrap().unwrap();
        let mut roles: Vec<uuid::Uuid> = services
            .roles
            .user_roles(tenant, it.id)
            .await
            .unwrap()
            .into_iter()
            .map(|role| role.id)
            .collect();
        roles.push(editor.id);
        services.roles.set_user_roles(tenant, Actor::system(), it.id, roles).await.unwrap();
        let group = json!({"schemas": [GROUP_SCHEMA], "displayName": "Editors"});
        let (_, group) = scim(&app, "POST", "/Groups", &admin_token, Some(group)).await;
        let group_id = group["id"].as_str().unwrap().to_owned();
        let body =
            json!({"group_id": group_id, "org_id": tenant.id().as_uuid(), "role_id": editor.id});
        let (status, _, mapped) =
            call(&app, "POST", "/scim/group-mappings", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{mapped}");
        let path = format!("/Groups/{group_id}");
        let first = scim_user(&app, &low_token, "first@example.com").await;
        let add = patch(json!([{"op": "add", "path": "members", "value": [{"value": first}]}]));
        let (status, body) = scim(&app, "PATCH", &path, &low_token, Some(add)).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        // Mất `auth.scim.manage`, còn `editor`.
        services
            .roles
            .set_user_roles(tenant, Actor::system(), it.id, vec![editor.id])
            .await
            .unwrap();
        let body = user_body("late@example.com", "late@example.com");
        let (status, refused) = scim(&app, "POST", "/Users", &low_token, Some(body)).await;
        assert_forbidden(status, &refused);
        let second = scim_user(&app, &admin_token, "second@example.com").await;
        let add = patch(json!([{"op": "add", "path": "members", "value": [{"value": second}]}]));
        let (status, body) = scim(&app, "PATCH", &path, &low_token, Some(add)).await;
        assert_forbidden(status, &body);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn token_con_ma_nguoi_tao_da_mat_thi_creator_status_deleted() {
    // Dữ liệu cũ (trước khi xoá tài khoản thu hồi token): token còn mà người tạo không còn — danh
    // sách báo `deleted` và token không làm được gì cần permission.
    TestDatabase::run(async |test| {
        let (app, services, admin, admin_token) = setup(test).await;
        let tenant = &services.tenant;
        let (group_id, _) = admin_group(&app, &services, &admin, &admin_token).await;
        let input = NewUser {
            email: "gone@example.com".to_owned(),
            name: "Gone".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let gone =
            services.users.create_with_roles(tenant, Actor::system(), input, true).await.unwrap();
        let gone_token =
            scim_token(&app, &bearer(&app, "gone@example.com", PASSWORD).await, None).await;
        {
            use crate::role::entity::UserRoleRow;
            use crate::user::entity::UserRow;
            let transaction = tenant.db().begin_write().await.unwrap();
            transaction
                .delete::<UserRoleRow>()
                .filter(UserRoleRow::USER_ID.eq(gone.id))
                .exec()
                .await
                .unwrap();
            transaction.delete::<UserRow>().filter(UserRow::ID.eq(gone.id)).exec().await.unwrap();
            transaction.commit().await.unwrap();
        }
        assert_eq!(creator_status(&app, &admin, gone.id).await, "deleted");
        let (status, refused) = scim(&app, "GET", "/Users", &gone_token, None).await;
        assert_forbidden(status, &refused);
        let stranger = scim_user(&app, &admin_token, "stranger@example.com").await;
        let add = patch(json!([{"op": "add", "path": "members", "value": [{"value": stranger}]}]));
        let (status, body) =
            scim(&app, "PATCH", &format!("/Groups/{group_id}"), &gone_token, Some(add)).await;
        assert_forbidden(status, &body);
        assert!(!is_admin(&services, &stranger).await);
    })
    .await
    .unwrap();
}
