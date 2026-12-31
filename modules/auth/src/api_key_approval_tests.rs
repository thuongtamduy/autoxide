//! Duyệt API key: số key chờ ở số liệu tổng quan chỉ hiện cho người duyệt được; phiên người duyệt kết thúc giữa lúc xác
//! thực và lúc ghi thì không duyệt. Cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::event::Actor;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::http::test_support::PASSWORD;
use crate::role::RoleInput;
use crate::user::NewUser;

const TENANT: &str = "alpha";

async fn send(
    app: &TestApp,
    method: Method,
    path: &str,
    bearer: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request =
        app.request(method, path).header("autoxide-tenant", TENANT).header("authorization", bearer);
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.unwrap();
    let status = response.status_code();
    let body = if response.text().is_empty() { Value::Null } else { response.json() };
    (status, body)
}

async fn login(app: &TestApp, email: &str) -> String {
    let response = app
        .post("/api/v1/auth/login")
        .header("autoxide-tenant", TENANT)
        .json(json!({"email": email, "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
    format!("Bearer {}", response.json()["data"]["access_token"].as_str().unwrap())
}

struct Setup {
    app: TestApp,
    services: crate::testing::Services,
    tenant: autoxide_kernel::tenancy::TenantContext,
    boss: uuid::Uuid,
    /// `Authorization` của quản trị viên (người duyệt).
    admin: String,
    /// Key của Eve vừa tạo, đang chờ duyệt.
    key: Value,
}

/// Khách `alpha` bật bước duyệt key; quản trị viên Boss; Eve (chỉ `auth.users.read`) vừa tạo một key đang chờ duyệt.
async fn setup(test: &TestDatabase) -> Setup {
    let services = crate::testing::services(test).await;
    let mailer: Arc<dyn autoxide_kernel::mail::Mailer> = services.mails.clone();
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_AUTH_TOKEN_SECRET", crate::testing::TOKEN_SECRET)
        .tenant(TENANT)
        .provide::<dyn autoxide_kernel::mail::Mailer>(mailer)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tenant = app.tenant(TENANT).await.unwrap();
    let boss = NewUser {
        email: "boss@alpha.example".to_owned(),
        name: "Boss".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    let boss =
        services.users.create_with_roles(&tenant, Actor::system(), boss, true).await.unwrap();
    crate::testing::admin_without_mfa(&tenant).await;
    let eve = NewUser {
        email: "eve@alpha.example".to_owned(),
        name: "Eve".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    let eve = services.users.create(&tenant, Actor::system(), eve).await.unwrap();
    let reader = RoleInput {
        denies: Vec::new(),
        requires_mfa: false,
        grants: Vec::new(),
        name: "reader".to_owned(),
        description: String::new(),
        permissions: vec!["auth.users.read".to_owned()],
    };
    let reader = services.roles.create(&tenant, Actor::system(), reader).await.unwrap();
    services.roles.set_user_roles(&tenant, Actor::system(), eve.id, vec![reader.id]).await.unwrap();

    let admin = login(&app, "boss@alpha.example").await;
    let setting = "/api/v1/kernel/settings/auth.api_keys.require_approval";
    let (status, body) =
        send(&app, Method::PUT, setting, &admin, Some(json!({"value": "true"}))).await;
    assert!(status.is_success(), "{body}");
    let staff = login(&app, "eve@alpha.example").await;
    let body =
        json!({"name": "report", "permissions": ["auth.users.read"], "current_password": PASSWORD});
    let (status, made) =
        send(&app, Method::POST, "/api/v1/auth/api-keys", &staff, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(made["data"]["status"], "pending");
    Setup { app, services, tenant, boss: boss.id, admin, key: made["data"].clone() }
}

fn approve_path(key: &Value) -> String {
    format!("/api/v1/auth/all-api-keys/{}/approve", key["id"].as_str().unwrap())
}

/// Số liệu tổng quan: người duyệt thấy đúng số key chờ; người không duyệt được thì không có con số.
#[tokio::test]
async fn so_key_cho_chi_hien_cho_nguoi_duyet() {
    TestDatabase::run(async |test| {
        let Setup { app, admin, .. } = setup(test).await;
        let figures = "/api/v1/kernel/figures";
        let waiting = |body: &Value| -> Vec<i64> {
            let all = body["data"].as_array().unwrap().iter();
            all.filter(|figure| figure["id"] == "auth.pending_api_keys")
                .map(|figure| figure["count"].as_i64().unwrap())
                .collect()
        };
        let (_, shown) = send(&app, Method::GET, figures, &admin, None).await;
        assert_eq!(waiting(&shown), [1], "{shown}");
        let staff = login(&app, "eve@alpha.example").await;
        let (_, shown) = send(&app, Method::GET, figures, &staff, None).await;
        assert!(waiting(&shown).is_empty(), "{shown}");
    })
    .await
    .unwrap();
}

/// Phiên người duyệt kết thúc (đổi mật khẩu) giữa lúc xác thực request và lúc ghi — bản đọc trễ còn thấy phiên sống:
/// không duyệt, key vẫn chờ.
#[tokio::test]
async fn phien_nguoi_duyet_vua_ket_thuc_thi_khong_duyet() {
    TestDatabase::run(async |test| {
        let Setup { app, services, tenant, boss, admin, key, .. } = setup(test).await;
        test.freeze_reads(app.database()).await.unwrap();
        services
            .users
            .write_password(
                &tenant,
                Actor::user(boss),
                boss,
                "new_password",
                "a long and unusual passphrase".to_owned(),
                crate::user::PasswordWrite::Change,
            )
            .await
            .unwrap();
        let (status, refused) = send(&app, Method::POST, &approve_path(&key), &admin, None).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_ended")),
            "{refused}"
        );
        use crate::api_key::entity::KeyRow;
        use autoxide_kernel::db::Queries as _;
        let id = uuid::Uuid::parse_str(key["id"].as_str().unwrap()).unwrap();
        let read = tenant.db().read_latest();
        let row = read.find::<KeyRow>().filter(KeyRow::ID.eq(id)).one().await.unwrap().unwrap();
        assert_eq!(row.status, "pending");
    })
    .await
    .unwrap();
}

/// Kiểm dưới khoá lúc ghi, gọi thẳng service bằng `Principal` xác thực TRƯỚC khi phiên hết hay tài khoản bị khoá (qua HTTP thì
/// bước xác thực chặn trước). Nhân sự nền tảng vào khách khác mang phiên ở khách nhà: không xét phiên ở đây, vẫn duyệt được.
#[tokio::test]
async fn duyet_xet_lai_nguoi_duyet_duoi_khoa() {
    use autoxide_kernel::access::Principal;
    use autoxide_kernel::db::Queries as _;
    use autoxide_kernel::tenancy::TenantId;

    use crate::api_key::entity::KeyRow;
    use crate::session::LoginOutcome;
    use crate::user::entity::UserRow;
    TestDatabase::run(async |test| {
        let Setup { app, services, tenant, boss, key, .. } = setup(test).await;
        let id: uuid::Uuid = key["id"].as_str().unwrap().parse().unwrap();
        let read = tenant.db().read_latest();
        let user =
            read.find::<UserRow>().filter(UserRow::ID.eq(boss)).one().await.unwrap().unwrap();
        let session = async || {
            let hash = user.password_hash.clone();
            let outcome = services.sessions.login_with_link(&tenant, boss, hash, None).await;
            let LoginOutcome::Tokens(tokens) = outcome.unwrap() else { panic!("no second factor") };
            tokens.session_id
        };
        let signed_in = |session| {
            Principal::with_all_permissions(boss).in_tenant(tenant.id()).with_session(session)
        };
        let approve = async |who: &Principal| services.api_keys.approve(&tenant, who, id).await;

        let powerless = Principal::new(boss, []).in_tenant(tenant.id());
        assert_eq!(approve(&powerless).await.unwrap_err().code(), "permission_denied");
        let ended = session().await;
        services.sessions.revoke_session(&tenant, boss, ended).await.unwrap();
        let refused = approve(&signed_in(ended)).await.unwrap_err();
        assert_eq!(refused.code(), "auth.session_ended", "phiên đã đăng xuất");
        let live = signed_in(session().await);
        crate::user::entity_for_tests::disable(&tenant, boss).await;
        let refused = approve(&live).await.unwrap_err();
        assert_eq!(refused.code(), "auth.session_ended", "tài khoản bị khoá, phiên chưa thu hồi");

        let staff = uuid::Uuid::now_v7();
        let home = TenantId::from_uuid(uuid::Uuid::now_v7());
        let operator = Principal::with_all_permissions(staff)
            .in_tenant(home)
            .with_session(uuid::Uuid::now_v7())
            .operating(tenant.id());
        // Câu trả lời đọc bản vừa commit: trên bản sao trễ key vẫn đang chờ.
        test.freeze_reads(app.database()).await.unwrap();
        assert_eq!(approve(&operator).await.unwrap().status, "active");
        let row = read.find::<KeyRow>().filter(KeyRow::ID.eq(id)).one().await.unwrap().unwrap();
        assert_eq!((row.status.as_str(), row.approved_by), ("active", Some(staff)));
        assert!(row.approved_at.is_some());
        let again = approve(&operator).await.unwrap_err();
        assert_eq!(again.code(), "auth.api_key_not_pending");
    })
    .await
    .unwrap();
}

/// Người duyệt bị gỡ role giữa lúc xác thực và lúc ghi (phiên vẫn sống): không duyệt key, không đặt dấu khẩn cấp. Gửi lại cùng
/// `Idempotency-Key` khi có lại role thì làm được: lời từ chối đó không bị giữ làm kết quả của key.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nguoi_duyet_bi_go_role_giua_chung_thi_khong_doi_gi() {
    use autoxide_kernel::db::Queries as _;

    use crate::api_key::entity::KeyRow;
    use crate::role::entity::UserRoleRow;
    TestDatabase::run(async |test| {
        let Setup { app, services: _, tenant, boss, admin, key } = setup(test).await;
        let id: uuid::Uuid = key["id"].as_str().unwrap().parse().unwrap();
        let read = tenant.db().read_latest();
        let row = read.find::<KeyRow>().filter(KeyRow::ID.eq(id)).one().await.unwrap().unwrap();
        let eve = row.user_id;
        crate::testing::grant_admin(&tenant, eve).await;
        let send = async |method: Method, path: &str| {
            let request = app.request(method, path).header("autoxide-tenant", TENANT);
            let request = request.header("authorization", &admin);
            let answer = request.header("idempotency-key", "one-key").send().await.unwrap();
            let text = answer.text();
            (answer.status_code(), serde_json::from_str(&text).unwrap_or(Value::Null))
        };
        let commands = [
            (Method::POST, approve_path(&key)),
            (Method::PUT, format!("/api/v1/auth/users/{eve}/emergency")),
        ];
        for (method, path) in commands {
            let write = tenant.db().begin_write().await.unwrap();
            crate::user::lock_row_in(&write, eve).await.unwrap();
            crate::user::lock_row_in(&write, boss).await.unwrap();
            let theirs = UserRoleRow::USER_ID.eq(boss);
            let mine = write.find::<UserRoleRow>().filter(theirs.clone()).one().await.unwrap();
            write.delete::<UserRoleRow>().filter(theirs).exec().await.unwrap();
            let commit = async { write.commit().await.unwrap() };
            let command = send(method.clone(), &path);
            let (status, refused): (StatusCode, Value) =
                test.while_held(app.database(), command, commit).await.unwrap();
            assert_eq!(
                (status, refused["code"].as_str()),
                (StatusCode::CONFLICT, Some("auth.access_changed")),
                "{path}: {refused}"
            );
            let write = tenant.db().begin_write().await.unwrap();
            write.insert(mine.unwrap()).exec().await.unwrap();
            write.commit().await.unwrap();
            let (status, done): (StatusCode, Value) = send(method, &path).await;
            assert!(status.is_success(), "{path}: {status} {done}");
        }
    })
    .await
    .unwrap();
}
