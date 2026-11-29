//! Người chịu trách nhiệm cho dữ liệu SCIM (P16, D-20261128-scim-owners): thành viên do token quyền thấp đưa vào nhóm
//! chờ duyệt khi admin đặt luật sau; đồng bộ đưa tài khoản lên cao hơn người tạo liên kết thì thu hồi mọi cách vào cũ.
//! Qua REST thật, cả SQLite và Postgres.

use autoxide_kernel::event::Actor;
use autoxide_testkit::{TestApp, TestDatabase};
use axum::http::StatusCode;
use serde_json::{Value, json};

use super::tests::{scim, scim_token, setup, user_body};
use crate::http::test_support::{PASSWORD, bearer, call};
use crate::testing::Services;
use crate::user::NewUser;

const GROUP_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";

fn add_member(user_id: &str) -> Value {
    json!({
        "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
        "Operations": [{"op": "add", "path": "members", "value": [{"value": user_id}]}],
    })
}

/// Người `email` chỉ có `auth.scim.manage` ở gốc: header `Authorization` và một token SCIM họ tạo.
async fn sync_operator(app: &TestApp, services: &Services, email: &str) -> (String, String) {
    let tenant = &services.tenant;
    let input = crate::role::RoleInput {
        denies: Vec::new(),
        requires_mfa: false,
        name: "sync".to_owned(),
        description: String::new(),
        permissions: vec!["auth.scim.manage".to_owned()],
        grants: Vec::new(),
    };
    let role = services.roles.create(tenant, Actor::system(), input).await.unwrap();
    let input = NewUser {
        email: email.to_owned(),
        name: "Sync".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    let user = services.users.create(tenant, Actor::system(), input).await.unwrap();
    services.roles.set_user_roles(tenant, Actor::system(), user.id, vec![role.id]).await.unwrap();
    let access = bearer(app, email, PASSWORD).await;
    let token = scim_token(app, &access, None).await;
    (access, token)
}

async fn admin_role(app: &TestApp, admin: &str) -> String {
    let (_, _, roles) = call(app, "GET", "/roles", Some(admin), None).await;
    roles["data"].as_array().unwrap().iter().find(|role| role["name"] == "admin").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Tạo User bằng token `token`, đặt mật khẩu cho nó: trả ID.
async fn user_with_password(
    app: &TestApp,
    services: &Services,
    token: &str,
    email: &str,
) -> String {
    let (status, user) = scim(app, "POST", "/Users", token, Some(user_body(email, email))).await;
    assert_eq!(status, StatusCode::CREATED, "{user}");
    let id = user["id"].as_str().unwrap().to_owned();
    services
        .users
        .write_password(
            &services.tenant,
            Actor::system(),
            uuid::Uuid::parse_str(&id).unwrap(),
            "password",
            PASSWORD.to_owned(),
            crate::user::PasswordWrite::Initial,
        )
        .await
        .unwrap();
    id
}

async fn is_admin(services: &Services, user_id: &str) -> bool {
    let id = uuid::Uuid::parse_str(user_id).unwrap();
    services.roles.principal(&services.tenant, id).await.unwrap().has_all_permissions()
}

async fn can_sign_in(app: &TestApp, email: &str) -> bool {
    let login = json!({"email": email, "password": PASSWORD});
    call(app, "POST", "/login", None, Some(login)).await.0 == StatusCode::OK
}

#[tokio::test]
async fn thanh_vien_do_token_quyen_thap_dua_vao_cho_duyet() {
    TestDatabase::run(async |test| {
        let (app, services, admin, admin_token) = setup(test).await;
        let (low, low_token) = sync_operator(&app, &services, "it@example.com").await;
        let root = services.tenant.id().as_uuid();
        // Token quyền thấp: tạo nhóm chưa có luật, đưa X vào (được: chưa có luật thì không cấp gì).
        let group = json!({"schemas": [GROUP_SCHEMA], "displayName": "Ops"});
        let (status, group) = scim(&app, "POST", "/Groups", &low_token, Some(group)).await;
        assert_eq!(status, StatusCode::CREATED, "{group}");
        let group_id = group["id"].as_str().unwrap().to_owned();
        let x = user_with_password(&app, &services, &low_token, "x@example.com").await;
        let path = format!("/Groups/{group_id}");
        let (status, body) = scim(&app, "PATCH", &path, &low_token, Some(add_member(&x))).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        // Admin đặt luật "Ops → admin": X không thành admin, nằm trong `waiting_user_ids`.
        let rule = json!({"group_id": group_id, "org_id": root, "role_id": admin_role(&app, &admin).await});
        let (status, _, mapped) =
            call(&app, "POST", "/scim/group-mappings", Some(&admin), Some(rule)).await;
        assert_eq!(status, StatusCode::CREATED, "{mapped}");
        assert_eq!(mapped["data"]["granted_user_ids"], json!([]), "{mapped}");
        assert_eq!(mapped["data"]["waiting_user_ids"], json!([x]), "{mapped}");
        assert!(!is_admin(&services, &x).await);
        // Token admin gửi lại thành viên nhóm, token quyền thấp gửi lại: X vẫn chờ.
        for token in [&admin_token, &low_token] {
            scim(&app, "PATCH", &path, token, Some(add_member(&x))).await;
            assert!(!is_admin(&services, &x).await);
        }

        // Người quyền thấp không duyệt được (không cấp được `admin`); người lạ / nhóm lạ: 404.
        let approve = format!("/scim/groups/{group_id}/members/{x}/approve");
        let (status, _, refused) = call(&app, "POST", &approve, Some(&low), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "auth.role_beyond_you", "{refused}");
        let stranger = uuid::Uuid::now_v7();
        let missing = format!("/scim/groups/{group_id}/members/{stranger}/approve");
        let (status, _, body) = call(&app, "POST", &missing, Some(&admin), None).await;
        assert_eq!((status, body["code"].as_str()), (StatusCode::NOT_FOUND, Some("auth.scim_member_not_found")));
        let missing = format!("/scim/groups/{stranger}/members/{x}/approve");
        let (status, _, body) = call(&app, "POST", &missing, Some(&admin), None).await;
        assert_eq!((status, body["code"].as_str()), (StatusCode::NOT_FOUND, Some("auth.scim_group_not_found")));
        assert!(can_sign_in(&app, "x@example.com").await, "chưa đổi gì");

        // Admin duyệt: X thành admin; tài khoản do token quyền thấp tạo nên mọi cách vào cũ bị thu hồi trước.
        let (status, _, approved) = call(&app, "POST", &approve, Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["data"]["synced"], true, "{approved}");
        assert!(is_admin(&services, &x).await);
        assert!(!can_sign_in(&app, "x@example.com").await, "mật khẩu đặt trước khi lên admin bị bỏ");
        // Duyệt lại: được, không đổi gì.
        let (status, _, approved) = call(&app, "POST", &approve, Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert!(is_admin(&services, &x).await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nang_tai_khoan_len_cao_hon_nguoi_tao_lien_ket_thu_hoi_cua_vao_cu() {
    // Token quyền thấp tạo trước tài khoản với email và mật khẩu của kẻ tấn công, hệ thống danh tính KHÔNG đổi email
    // (biến thể (i) của D-20261125-scim-sync-report mục 7) mà đưa thẳng vào nhóm admin bằng token admin: không cấp gì
    // (người bảo lãnh tài khoản là token thấp, D-20261129-scim-link-vouch), chờ duyệt. Duyệt thì người duyệt nhận bảo
    // lãnh và mọi cửa vào cũ chết trước khi cấp. Tài khoản do chính token admin tạo thì nhận role ngay, không thu hồi.
    TestDatabase::run(async |test| {
        let (app, services, admin, admin_token) = setup(test).await;
        let (_, low_token) = sync_operator(&app, &services, "it@example.com").await;
        let root = services.tenant.id().as_uuid();
        let group = json!({"schemas": [GROUP_SCHEMA], "displayName": "Admins"});
        let (_, group) = scim(&app, "POST", "/Groups", &admin_token, Some(group)).await;
        let group_id = group["id"].as_str().unwrap().to_owned();
        let rule = json!({"group_id": group_id, "org_id": root, "role_id": admin_role(&app, &admin).await});
        let (status, _, mapped) =
            call(&app, "POST", "/scim/group-mappings", Some(&admin), Some(rule)).await;
        assert_eq!(status, StatusCode::CREATED, "{mapped}");
        let path = format!("/Groups/{group_id}");

        let planted = user_with_password(&app, &services, &low_token, "planted@example.com").await;
        let own = user_with_password(&app, &services, &admin_token, "own@example.com").await;
        let session = bearer(&app, "planted@example.com", PASSWORD).await;
        for id in [&planted, &own] {
            let (status, body) = scim(&app, "PATCH", &path, &admin_token, Some(add_member(id))).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        assert!(is_admin(&services, &own).await);
        assert!(!is_admin(&services, &planted).await, "người bảo lãnh không cấp được admin: chờ duyệt");
        assert!(can_sign_in(&app, "planted@example.com").await, "chưa cấp gì, chưa thu hồi gì");
        let approve = format!("/scim/groups/{group_id}/members/{planted}/approve");
        let (status, _, approved) = call(&app, "POST", &approve, Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert!(is_admin(&services, &planted).await);
        assert!(!can_sign_in(&app, "planted@example.com").await);
        assert_eq!(call(&app, "GET", "/me", Some(&session), None).await.0, StatusCode::UNAUTHORIZED);
        assert!(can_sign_in(&app, "own@example.com").await, "người tạo liên kết tự cấp: không thu hồi");
    })
    .await
    .unwrap();
}

fn uuid(text: &str) -> uuid::Uuid {
    uuid::Uuid::parse_str(text).unwrap()
}

/// ID người dùng của email.
async fn id_of(services: &Services, email: &str) -> uuid::Uuid {
    services.users.find_by_email(&services.tenant, email).await.unwrap().unwrap().id
}

/// Ghi thẳng người tạo liên kết SCIM của tài khoản `user_id` (giả lập dòng cũ hay bước xét thu hồi).
async fn set_link_creator(services: &Services, user_id: uuid::Uuid, creator: Option<uuid::Uuid>) {
    use sea_orm::sea_query::Expr;
    use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
    super::entity::scim_user::Entity::update_many()
        .col_expr(super::entity::scim_user::Column::CreatedBy, Expr::value(creator))
        .filter(super::entity::scim_user::Column::Id.eq(user_id))
        .exec(services.tenant.database().write())
        .await
        .unwrap();
}

#[tokio::test]
async fn doi_email_xen_giua_luc_xet_thu_hoi_va_luc_cap_thi_khong_cap() {
    // R1 của kiểm độc lập #635, ép đúng thứ tự xen kẽ: lần đồng bộ của token admin đã xét X (thu hồi cửa vào cũ,
    // ghi admin là người tạo liên kết — chụp `ScimLink`), rồi TRƯỚC lần cấp, token quyền thấp đổi email X sang email
    // kẻ tấn công (được: X chưa là admin; người tạo liên kết quay về token thấp). Lần cấp kiểm lại dưới khoá dòng
    // người dùng: liên kết đã đổi → không cấp. Lần đồng bộ thật sau đó xét lại từ đầu và thu hồi lần nữa.
    TestDatabase::run(async |test| {
        let (app, services, admin, admin_token) = setup(test).await;
        let (_, low_token) = sync_operator(&app, &services, "it@example.com").await;
        let tenant = &services.tenant;
        let root = tenant.id().as_uuid();
        let boss = id_of(&services, "boss@example.com").await;
        let admin_role = uuid(&admin_role(&app, &admin).await);
        let x = user_with_password(&app, &services, &admin_token, "x@example.com").await;
        let x_id = uuid(&x);

        // Bước xét thu hồi xong: người tạo liên kết = admin, email còn là của X.
        set_link_creator(&services, x_id, Some(boss)).await;
        let seen = crate::role::ScimLink { created_by: Some(boss), email: "x@example.com".to_owned() };
        // Khe giữa hai bước: token quyền thấp đổi email.
        let email = json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "path": "emails[type eq \"work\"].value", "value": "attacker@evil.example"}],
        });
        let (status, body) = scim(&app, "PATCH", &format!("/Users/{x}"), &low_token, Some(email)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Bước cấp với ảnh chụp cũ: từ chối, không ghi gì.
        let authority = services.roles.principal(tenant, boss).await.unwrap();
        let waiting = std::collections::BTreeSet::new();
        let basis = std::collections::BTreeMap::new();
        let target = crate::role::ScimTarget {
            wanted: std::collections::BTreeSet::from([(root, admin_role)]),
            waiting: &waiting,
            basis: &basis,
            link: Some(&seen),
        };
        let error = services
            .roles
            .sync_scim_grants(tenant, Actor::system(), &authority, x_id, target)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "auth.scim_link_changed", "{error:?}");
        assert!(!is_admin(&services, &x).await);

        // Đồng bộ thật (token admin đưa X vào nhóm admin): xét lại — người bảo lãnh nay là token thấp (nó vừa đặt email),
        // nên không cấp, chờ duyệt; kẻ tấn công không thành admin. Duyệt thì thu hồi cửa vào cũ rồi mới cấp.
        services
            .users
            .write_password(tenant, Actor::system(), x_id, "password", PASSWORD.to_owned(), crate::user::PasswordWrite::Initial)
            .await
            .unwrap();
        assert!(can_sign_in(&app, "attacker@evil.example").await);
        let group = json!({"schemas": [GROUP_SCHEMA], "displayName": "Admins"});
        let (_, group) = scim(&app, "POST", "/Groups", &admin_token, Some(group)).await;
        let group_id = group["id"].as_str().unwrap().to_owned();
        let rule = json!({"group_id": group_id, "org_id": root, "role_id": admin_role});
        call(&app, "POST", "/scim/group-mappings", Some(&admin), Some(rule)).await;
        let path = format!("/Groups/{group_id}");
        let (status, body) = scim(&app, "PATCH", &path, &admin_token, Some(add_member(&x))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!is_admin(&services, &x).await, "email do token thấp đặt: không cấp admin");
        assert!(can_sign_in(&app, "attacker@evil.example").await);
        let approve = format!("/scim/groups/{group_id}/members/{x}/approve");
        let (status, _, approved) = call(&app, "POST", &approve, Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert!(is_admin(&services, &x).await);
        assert!(!can_sign_in(&app, "attacker@evil.example").await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn du_lieu_cu_khong_biet_ai_thi_cho_duyet_va_thu_hoi() {
    // Dòng trước m0049 (`added_by`, `created_by` NULL): thành viên chờ duyệt với luật đặt sau; tài khoản được nâng
    // qua SCIM thì thu hồi cửa vào cũ một lần.
    use sea_orm::sea_query::Expr;
    use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
    TestDatabase::run(async |test| {
        let (app, services, admin, admin_token) = setup(test).await;
        let root = services.tenant.id().as_uuid();
        let group = json!({"schemas": [GROUP_SCHEMA], "displayName": "Old"});
        let (_, group) = scim(&app, "POST", "/Groups", &admin_token, Some(group)).await;
        let group_id = group["id"].as_str().unwrap().to_owned();
        let x = user_with_password(&app, &services, &admin_token, "old@example.com").await;
        let path = format!("/Groups/{group_id}");
        scim(&app, "PATCH", &path, &admin_token, Some(add_member(&x))).await;
        super::entity::member::Entity::update_many()
            .col_expr(super::entity::member::Column::AddedBy, Expr::value(None::<uuid::Uuid>))
            .filter(super::entity::member::Column::UserId.eq(uuid(&x)))
            .exec(services.tenant.database().write())
            .await
            .unwrap();
        set_link_creator(&services, uuid(&x), None).await;

        let rule = json!({"group_id": group_id, "org_id": root, "role_id": admin_role(&app, &admin).await});
        let (status, _, mapped) = call(&app, "POST", "/scim/group-mappings", Some(&admin), Some(rule)).await;
        assert_eq!(status, StatusCode::CREATED, "{mapped}");
        assert_eq!(mapped["data"]["waiting_user_ids"], json!([x]), "{mapped}");
        assert!(!is_admin(&services, &x).await);
        assert!(can_sign_in(&app, "old@example.com").await);

        let approve = format!("/scim/groups/{group_id}/members/{x}/approve");
        let (status, _, approved) = call(&app, "POST", &approve, Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert!(is_admin(&services, &x).await);
        assert!(!can_sign_in(&app, "old@example.com").await, "người tạo liên kết không rõ: thu hồi");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn duyet_o_nhom_chua_co_luat_thi_chiu_trach_nhiem_ca_luat_dat_sau() {
    TestDatabase::run(async |test| {
        let (app, services, admin, admin_token) = setup(test).await;
        let (_, low_token) = sync_operator(&app, &services, "it@example.com").await;
        let root = services.tenant.id().as_uuid();
        let group = json!({"schemas": [GROUP_SCHEMA], "displayName": "Later"});
        let (_, group) = scim(&app, "POST", "/Groups", &low_token, Some(group)).await;
        let group_id = group["id"].as_str().unwrap().to_owned();
        let x = user_with_password(&app, &services, &admin_token, "later@example.com").await;
        let path = format!("/Groups/{group_id}");
        scim(&app, "PATCH", &path, &low_token, Some(add_member(&x))).await;

        // Nhóm chưa có luật: duyệt được, chưa cấp gì.
        let approve = format!("/scim/groups/{group_id}/members/{x}/approve");
        let (status, _, approved) = call(&app, "POST", &approve, Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["data"]["synced"], true, "{approved}");
        assert!(!is_admin(&services, &x).await);
        // Luật đặt sau: X nhận role ngay — người duyệt chịu trách nhiệm cho X.
        let rule = json!({"group_id": group_id, "org_id": root, "role_id": admin_role(&app, &admin).await});
        let (status, _, mapped) = call(&app, "POST", "/scim/group-mappings", Some(&admin), Some(rule)).await;
        assert_eq!(status, StatusCode::CREATED, "{mapped}");
        assert_eq!(mapped["data"]["granted_user_ids"], json!([x]), "{mapped}");
        assert!(is_admin(&services, &x).await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn duyet_dong_thoi_voi_go_thanh_vien_khong_de_lai_role() {
    // Duyệt và gỡ khỏi nhóm khoá cùng dòng nhóm, nối đuôi nhau: sau cả hai, X không ở trong nhóm thì không giữ role
    // của nhóm.
    TestDatabase::run(async |test| {
        let (app, services, admin, admin_token) = setup(test).await;
        let (_, low_token) = sync_operator(&app, &services, "it@example.com").await;
        let root = services.tenant.id().as_uuid();
        let admin_role = admin_role(&app, &admin).await;
        for round in 0..4 {
            let group = json!({"schemas": [GROUP_SCHEMA], "displayName": format!("R{round}")});
            let (_, group) = scim(&app, "POST", "/Groups", &admin_token, Some(group)).await;
            let group_id = group["id"].as_str().unwrap().to_owned();
            let x =
                user_with_password(&app, &services, &admin_token, &format!("r{round}@example.com"))
                    .await;
            let path = format!("/Groups/{group_id}");
            scim(&app, "PATCH", &path, &low_token, Some(add_member(&x))).await;
            let rule = json!({"group_id": group_id, "org_id": root, "role_id": admin_role});
            call(&app, "POST", "/scim/group-mappings", Some(&admin), Some(rule)).await;
            let remove = json!({
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                "Operations": [{"op": "remove", "path": format!("members[value eq \"{x}\"]")}],
            });
            let approve = format!("/scim/groups/{group_id}/members/{x}/approve");
            let (approved, removed) = tokio::join!(
                call(&app, "POST", &approve, Some(&admin), None),
                scim(&app, "PATCH", &path, &admin_token, Some(remove)),
            );
            assert_eq!(removed.0, StatusCode::OK, "{}", removed.1);
            assert!(
                approved.0 == StatusCode::OK || approved.0 == StatusCode::NOT_FOUND,
                "vòng {round}: {}",
                approved.2
            );
            assert!(!is_admin(&services, &x).await, "vòng {round}: ra khỏi nhóm mà còn role");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cap_theo_thanh_vien_da_bi_go_hay_them_lai_thi_khong_cap() {
    // Ép thứ tự: lần đồng bộ đã tính `wanted` (X ở nhóm admin, dòng thành viên D được duyệt) thì X bị gỡ khỏi nhóm
    // — hay bị gỡ rồi token quyền thấp thêm lại (dòng mới D', chưa duyệt) — TRƯỚC lần cấp. Lần cấp kiểm lại căn cứ
    // dưới khoá dòng người dùng: D không còn → không cấp.
    use sea_orm::{
        ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set,
    };
    TestDatabase::run(async |test| {
        let (app, services, admin, admin_token) = setup(test).await;
        let tenant = &services.tenant;
        let root = tenant.id().as_uuid();
        let boss = id_of(&services, "boss@example.com").await;
        let low = {
            let (_, _) = sync_operator(&app, &services, "it@example.com").await;
            id_of(&services, "it@example.com").await
        };
        let admin_role = uuid(&admin_role(&app, &admin).await);
        let group = json!({"schemas": [GROUP_SCHEMA], "displayName": "Admins"});
        let (_, group) = scim(&app, "POST", "/Groups", &admin_token, Some(group)).await;
        let group_id = uuid(group["id"].as_str().unwrap());
        let authority = services.roles.principal(tenant, boss).await.unwrap();
        for re_add in [false, true] {
            let email = format!("x{re_add}@example.com");
            let x = user_with_password(&app, &services, &admin_token, &email).await;
            let x_id = uuid(&x);
            let path = format!("/Groups/{group_id}");
            scim(&app, "PATCH", &path, &admin_token, Some(add_member(&x))).await;
            let member = super::entity::member::Entity::find()
                .filter(super::entity::member::Column::UserId.eq(x_id))
                .one(tenant.database().write())
                .await
                .unwrap()
                .unwrap();
            // `wanted` đã tính (trước khi có luật thì chưa cấp; đặt luật ở dưới cho rõ là cặp này hợp lệ).
            let pair = (root, admin_role);
            let wanted = std::collections::BTreeSet::from([pair]);
            let basis = std::collections::BTreeMap::from([(pair, vec![member.id])]);
            let seen = crate::role::ScimLink { created_by: Some(boss), email: email.clone() };
            // Khe: gỡ khỏi nhóm (xoá dòng D), có khi thêm lại bằng token thấp (dòng mới).
            super::entity::member::Entity::delete_many()
                .filter(super::entity::member::Column::Id.eq(member.id))
                .exec(tenant.database().write())
                .await
                .unwrap();
            if re_add {
                super::entity::member::ActiveModel {
                    tenant_id: Set(root),
                    id: Set(uuid::Uuid::now_v7()),
                    group_id: Set(group_id),
                    user_id: Set(x_id),
                    added_by: Set(Some(low)),
                    created_at: Set(autoxide_kernel::time::Timestamp::now()),
                }
                .insert(tenant.database().write())
                .await
                .unwrap();
            }
            let waiting = std::collections::BTreeSet::new();
            let target = crate::role::ScimTarget {
                wanted,
                waiting: &waiting,
                basis: &basis,
                link: Some(&seen),
            };
            services
                .roles
                .sync_scim_grants(tenant, Actor::system(), &authority, x_id, target)
                .await
                .unwrap();
            assert!(!is_admin(&services, &x).await, "re_add = {re_add}");
        }
    })
    .await
    .unwrap();
}
