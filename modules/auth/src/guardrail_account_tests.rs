//! Rào quyền của khách cha với những thứ làm việc bằng quyền LÚC NÀY của một người (token SCIM, lời mời) và với việc
//! quản trị viên của khách bị rào tác động lên người khác, qua REST với module `auth` thật (cả SQLite và Postgres).

use autoxide_kernel::unstable::db::SqlQueries as _;
use std::sync::Arc;

use autoxide_kernel::event::Actor;
use autoxide_kernel::unstable::mail::Mailer;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

use crate::guardrail_tests::{PASSWORD, admin_of, call};
use crate::user::NewUser;

/// Token SCIM của khách con làm việc bằng quyền LÚC NÀY của người tạo, trong rào của khách cha: rào đặt sau khi tạo
/// token chặn ngay mọi lần dùng (tạo, sửa, xoá tài khoản), danh sách token báo `missing_permission`; gỡ rào thì token
/// dùng lại được.
#[tokio::test]
async fn rao_khach_cha_ap_ca_token_scim_cua_khach_con() {
    use crate::scim::tests::{scim, scim_token, user_body};
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .tenant("parent")
            .tenant("child")
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let parent = app.tenant("parent").await.unwrap();
        let child = app.tenant("child").await.unwrap();
        let control = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        control
            .sql("UPDATE kernel_tenants SET parent_id = :up, path = (SELECT above.path FROM kernel_tenants above WHERE above.id = :up_path) || :own WHERE id = :down")
            .bind("up", parent.id().as_uuid())
            .bind("up_path", parent.id().as_uuid())
            .bind("own", child.id().as_uuid().simple().to_string())
            .bind("down", child.id().as_uuid())
            .execute()
            .await
            .unwrap();
        control.commit().await.unwrap();
        let mid = admin_of(&services, &app, &parent, "parent").await;
        let young = admin_of(&services, &app, &child, "child").await;
        let token = scim_token(&app, &format!("Bearer {young}"), Some("child")).await;
        let (status, ada) =
            scim(&app, "POST", "/Users", &token, Some(user_body("ada@child.example", "ada"))).await;
        assert_eq!(status, StatusCode::CREATED, "{ada}");
        let ada = ada["id"].as_str().unwrap().to_owned();

        // Cha rào con chỉ còn quyền đọc: phiên của admin con và token SCIM của họ cùng bị chặn.
        let rail = format!("/guardrails/{}", child.id().as_uuid());
        let body = json!({"max_permissions": ["auth.users.read", "auth.scim.read"]});
        let (status, set) = call(&app, "PUT", &rail, &mid, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        let (status, refused) = call(&app, "POST", "/roles", &young, Some(json!({"name": "x", "permissions": []}))).await;
        assert_eq!((status, refused["reason"].as_str()), (StatusCode::FORBIDDEN, Some("outside_guardrail")));
        let email = json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "path": "emails[type eq \"work\"].value", "value": "evil@child.example"}],
        });
        let attempts = [
            ("POST", "/Users".to_owned(), Some(user_body("bob@child.example", "bob"))),
            ("PATCH", format!("/Users/{ada}"), Some(email)),
            ("DELETE", format!("/Users/{ada}"), None),
            ("GET", "/Users".to_owned(), None),
        ];
        for (method, path, body) in attempts {
            let (status, answer) = scim(&app, method, &path, &token, body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {answer}");
        }
        let (status, tokens) = call(&app, "GET", "/scim/tokens", &young, None).await;
        assert_eq!(status, StatusCode::OK, "{tokens}");
        assert_eq!(tokens["data"][0]["creator_status"], "missing_permission", "{tokens}");
        let (_, user) = scim(&app, "GET", &format!("/Users/{ada}"), &token, None).await;
        assert_ne!(user["userName"], "evil@child.example");

        // Gỡ rào: token dùng lại được ngay, không cần tạo lại.
        let (status, _) = call(&app, "DELETE", &rail, &mid, None).await;
        assert!(status.is_success(), "{status}");
        let (status, user) = scim(&app, "GET", &format!("/Users/{ada}"), &token, None).await;
        assert_eq!(status, StatusCode::OK, "{user}");
        assert_eq!(user["userName"], "ada@child.example");
    })
    .await
    .unwrap();
}

/// Khách con bị rào: permission ngoài rào chỉ tính là "có" khi quyền lâu dài của chính người làm giữ nó. Quản trị viên
/// thật vẫn quản được quản trị viên khác (mật khẩu đầu, email qua SCIM, khoá, đăng xuất) và cấp được permission ngoài
/// rào họ giữ; người hỗ trợ có mọi permission trong rào thì không xoá được quản trị viên, không cấp được permission
/// ngoài rào hay `admin`. Lời mời gửi trước khi rào bỏ `auth.invitations.manage` thì không nhận được nữa.
#[tokio::test]
async fn rao_khong_chan_quan_tri_tac_dong_len_quan_tri_khac() {
    use crate::scim::tests::{scim, scim_token, user_body};
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .tenant("parent")
            .tenant("child")
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let parent = app.tenant("parent").await.unwrap();
        let child = app.tenant("child").await.unwrap();
        let control = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        control
            .sql("UPDATE kernel_tenants SET parent_id = :up, path = (SELECT above.path FROM kernel_tenants above WHERE above.id = :up_path) || :own WHERE id = :down")
            .bind("up", parent.id().as_uuid())
            .bind("up_path", parent.id().as_uuid())
            .bind("own", child.id().as_uuid().simple().to_string())
            .bind("down", child.id().as_uuid())
            .execute()
            .await
            .unwrap();
        control.commit().await.unwrap();
        let mid = admin_of(&services, &app, &parent, "parent").await;
        let young = admin_of(&services, &app, &child, "child").await;
        let token = scim_token(&app, &format!("Bearer {young}"), Some("child")).await;
        // Hai tài khoản do SCIM tạo: một thành quản trị viên, một giữ role có `auth.delegations.manage` (rào sẽ bỏ nó).
        let (_, boss2) =
            scim(&app, "POST", "/Users", &token, Some(user_body("boss2@child.example", "b2")))
                .await;
        let (_, lead) =
            scim(&app, "POST", "/Users", &token, Some(user_body("lead@child.example", "l"))).await;
        let boss2 = boss2["id"].as_str().unwrap().to_owned();
        let lead = lead["id"].as_str().unwrap().to_owned();
        let write = child.db().begin_write().await.unwrap();
        crate::role::grant_admin(&write, &child, boss2.parse().unwrap()).await.unwrap();
        write.commit().await.unwrap();
        crate::testing::admin_without_mfa(&child).await;
        let role =
            json!({"name": "role-admin", "permissions": ["auth.delegations.manage", "auth.roles.read"]});
        let (status, role) = call(&app, "POST", "/roles", &young, Some(role)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        let body = json!({"role_ids": [role["data"]["id"]]});
        let (status, set) =
            call(&app, "PUT", &format!("/users/{lead}/roles"), &young, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        // Một lời mời gửi trước khi có rào.
        let ada = NewUser {
            email: "ada@child.example".to_owned(),
            name: "Ada".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create(&child, Actor::system(), ada).await.unwrap();
        let reader = json!({"name": "reader", "permissions": ["auth.users.read"]});
        let (_, reader) = call(&app, "POST", "/roles", &young, Some(reader)).await;
        let body = json!({"email": "ada@child.example", "role_ids": [reader["data"]["id"]]});
        let (status, invited) = call(&app, "POST", "/invitations", &young, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{invited}");
        let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
        while worker.run_once().await.unwrap() > 0 {}
        let invitation = crate::read_only_tests::link_token(&services);

        // Rào bỏ `auth.delegations.manage` và `auth.invitations.manage`, giữ việc quản trị tài khoản và role.
        let kept = [
            "auth.scim.manage",
            "auth.scim.read",
            "auth.users.read",
            "auth.users.manage",
            "auth.read_personal",
            "auth.roles.read",
            "auth.roles.manage",
        ];
        // Người hỗ trợ: role có đúng mọi permission trong rào — không phải quản trị viên.
        let helper = NewUser {
            email: "help@child.example".to_owned(),
            name: "Help".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let helper = services.users.create(&child, Actor::system(), helper).await.unwrap().id;
        let helper_role = json!({"name": "helper", "permissions": kept});
        let (_, helper_role) = call(&app, "POST", "/roles", &young, Some(helper_role)).await;
        let body = json!({"role_ids": [helper_role["data"]["id"]]});
        let (status, set) =
            call(&app, "PUT", &format!("/users/{helper}/roles"), &young, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        let help = sign_in(&app, "help@child.example").await;
        let rail = format!("/guardrails/{}", child.id().as_uuid());
        let (status, set) =
            call(&app, "PUT", &rail, &mid, Some(json!({"max_permissions": kept}))).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        let outside = json!({"name": "outside", "permissions": ["auth.delegations.manage"]});
        let (status, outside) = call(&app, "POST", "/roles", &young, Some(outside)).await;
        assert_eq!(status, StatusCode::CREATED, "{outside}");
        let outside = outside["data"]["id"].clone();
        let (_, roles) = call(&app, "GET", "/roles?limit=100", &young, None).await;
        let admin_role = roles["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|role| role["all_permissions"] == true)
            .map(|role| role["id"].clone())
            .unwrap();

        // Người hỗ trợ: rào hẹp không làm họ "ngang admin" — không xoá được quản trị viên, không cấp được permission ngoài
        // rào hay role `admin` (chúng sẽ có hiệu lực khi rào nới, mà chính họ không giữ).
        let (status, refused) = call(&app, "DELETE", &format!("/users/{boss2}"), &help, None).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.target_has_more_permissions")),
            "{refused}"
        );
        for role in [outside.clone(), admin_role] {
            let body = json!({"role_ids": [role]});
            let (status, refused) =
                call(&app, "PUT", &format!("/users/{lead}/roles"), &help, Some(body)).await;
            assert_eq!(
                (status, refused["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("auth.role_beyond_you")),
                "{refused}"
            );
        }

        // Quản trị viên thật (quyền lâu dài toàn quyền) vẫn quản được quản trị viên khác, bằng phiên và bằng token SCIM.
        let body = json!({"password": "a long and unusual passphrase"});
        let (status, answer) =
            call(&app, "PUT", &format!("/users/{boss2}/password"), &young, Some(body)).await;
        assert!(status.is_success(), "{status} {answer}");
        let email = json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "path": "emails[type eq \"work\"].value", "value": "boss2-new@child.example"}],
        });
        let (status, answer) =
            scim(&app, "PATCH", &format!("/Users/{boss2}"), &token, Some(email)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let body = json!({"role_ids": [outside]});
        let (status, answer) =
            call(&app, "PUT", &format!("/users/{lead}/roles"), &young, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "chính họ giữ lâu dài permission ngoài rào: {answer}");
        let off = json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "path": "active", "value": false}],
        });
        for user in [&boss2, &lead] {
            let (status, answer) =
                scim(&app, "PATCH", &format!("/Users/{user}"), &token, Some(off.clone())).await;
            assert_eq!(status, StatusCode::OK, "SCIM khoá {user}: {answer}");
        }
        let (status, ended) =
            call(&app, "DELETE", &format!("/users/{boss2}/sessions"), &young, None).await;
        assert_eq!(status, StatusCode::OK, "phiên của quản trị viên con: {ended}");

        let session = sign_in(&app, "ada@child.example").await;
        let (status, refused) =
            call(&app, "POST", "/invitations/accept", &session, Some(json!({"token": invitation})))
                .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(refused["code"], "auth.invitation_invalid", "{refused}");
    })
    .await
    .unwrap();
}

async fn sign_in(app: &TestApp, email: &str) -> String {
    let response = app
        .post("/api/v1/auth/login")
        .header("autoxide-tenant", "child")
        .json(json!({"email": email, "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
    response.json()["data"]["access_token"].as_str().unwrap().to_owned()
}
