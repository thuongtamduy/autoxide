//! Xem như người dùng, chỉ đọc, qua REST với module `auth` thật, trên cả SQLite và Postgres: thấy
//! đúng quyền của người bị xem, mọi lệnh ghi bị chặn; không xem chính mình, chủ khách hay người quyền cao hơn mình;
//! người mua phải cấp mã; kết thúc và mất quyền có hiệu lực ở request kế.

use autoxide_kernel::event::Actor;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestApp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};

use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::user::NewUser;

/// Quản trị viên `root@example.com`; `ada` giữ role `reader` (`auth.users.read`). Trả (bearer root, id ada).
pub(crate) async fn setup(app: &TestApp, services: &crate::testing::Services) -> (String, String) {
    let tenant = &services.tenant;
    let root = NewAccount {
        email: "root@example.com".to_owned(),
        name: "Root".to_owned(),
        password: Some(PASSWORD.to_owned()),
        admin: true,
    };
    Accounts::create(services.users.as_ref(), tenant, root).await.unwrap();
    let admin = bearer(app, "root@example.com", PASSWORD).await;
    let ada = services.users.find_by_email(tenant, "ada@example.com").await.unwrap().unwrap();
    let role = role(app, &admin, "reader", &["auth.users.read"]).await;
    assign(app, services, &admin, &ada.id.to_string(), &role).await;
    (admin, ada.id.to_string())
}

async fn role(app: &TestApp, admin: &str, name: &str, permissions: &[&str]) -> String {
    let body = json!({"name": name, "permissions": permissions});
    let (status, _, role) = call(app, "POST", "/roles", Some(admin), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{role}");
    role["data"]["id"].as_str().unwrap().to_owned()
}

async fn assign(
    app: &TestApp,
    services: &crate::testing::Services,
    admin: &str,
    user: &str,
    role: &str,
) {
    let body =
        json!({"memberships": [{"org_id": services.tenant.id().as_uuid(), "role_ids": [role]}]});
    let path = format!("/users/{user}/memberships");
    let (status, _, saved) = call(app, "PUT", &path, Some(admin), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
}

async fn person(services: &crate::testing::Services, email: &str) -> String {
    let input = NewUser {
        email: email.to_owned(),
        name: email.to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create(&services.tenant, Actor::system(), input).await.unwrap().id.to_string()
}

pub(crate) async fn open(app: &TestApp, who: &str, body: Value) -> (StatusCode, Value) {
    let (status, _, answer) = call(app, "POST", "/view-as", Some(who), Some(body)).await;
    (status, answer)
}

pub(crate) async fn events(services: &crate::testing::Services) -> Vec<String> {
    services
        .tenant
        .db()
        .read()
        .sql("SELECT name FROM auth_events WHERE tenant_id = :tenant ORDER BY id")
        .all::<(String,)>()
        .await
        .unwrap()
        .into_iter()
        .map(|(name,)| name)
        .collect()
}

#[tokio::test]
async fn xem_nhu_nhan_vien_chi_doc_roi_ket_thuc() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (admin, ada) = setup(&app, &services).await;
        let (status, opened) = open(&app, &admin, json!({"target_user_id": ada})).await;
        assert_eq!(status, StatusCode::CREATED, "{opened}");
        assert_eq!(opened["data"]["target"]["realm"], "staff");
        let view = format!("Bearer {}", opened["data"]["token"].as_str().unwrap());

        // Thấy đúng như ada thấy.
        let (status, _, me) = call(&app, "GET", "/me", Some(&view), None).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        assert_eq!(me["data"]["id"], ada.as_str());
        assert_eq!(me["data"]["permissions"], json!(["auth.users.read"]));
        let (status, _, _) = call(&app, "GET", "/users", Some(&view), None).await;
        assert_eq!(status, StatusCode::OK);
        // Mọi lệnh ghi bị chặn trước handler, kể cả mở phiên mới.
        let body = json!({"name": "x", "permissions": []});
        let (status, _, refused) = call(&app, "POST", "/roles", Some(&view), Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "read_only_access");
        // Route chạy được khi khách chỉ đọc (`allowed_while_read_only`) vẫn chặn người đang xem.
        let body = json!({"current_password": PASSWORD});
        let (_, _, refused) = call(&app, "DELETE", "/me", Some(&view), Some(body)).await;
        assert_eq!(refused["code"], "read_only_access", "{refused}");
        let (status, refused) = open(&app, &view, json!({"target_user_id": ada})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");

        // Không xem chính mình.
        let (_, _, own) = call(&app, "GET", "/me", Some(&admin), None).await;
        let root_id = own["data"]["id"].clone();
        let (status, refused) = open(&app, &admin, json!({"target_user_id": root_id})).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.view_as_self"))
        );

        // Kết thúc: request kế bị từ chối.
        let (status, _, _) = call(&app, "DELETE", "/view-as/current", Some(&view), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _, ended) = call(&app, "GET", "/me", Some(&view), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{ended}");
        assert_eq!(ended["code"], "auth.view_as_session_ended");
        let names = events(&services).await;
        assert!(names.contains(&"auth.view_as_started".to_owned()), "{names:?}");
        assert!(names.contains(&"auth.view_as_ended".to_owned()), "{names:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_xem_chu_khach_hay_nguoi_quyen_cao_hon_va_mat_quyen_thi_dung() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (admin, ada) = setup(&app, &services).await;
        // Chủ khách (admin ở nút gốc): không ai xem như.
        let owner = NewAccount {
            email: "owner@example.com".to_owned(),
            name: "Owner".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        let owner =
            Accounts::create(services.users.as_ref(), &services.tenant, owner).await.unwrap();
        let (status, refused) = open(&app, &admin, json!({"target_user_id": owner.id})).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.view_as_owner"))
        );

        // Bob có `auth.view_as` + `auth.users.read`: xem được ada (reader), không xem được carl (có thêm quyền).
        let viewer = role(&app, &admin, "viewer", &["auth.view_as", "auth.users.read"]).await;
        let bob = person(&services, "bob@example.com").await;
        assign(&app, &services, &admin, &bob, &viewer).await;
        let carl = person(&services, "carl@example.com").await;
        let more = role(&app, &admin, "more", &["auth.users.read", "auth.roles.read"]).await;
        assign(&app, &services, &admin, &carl, &more).await;
        let bob_token = bearer(&app, "bob@example.com", PASSWORD).await;
        let (status, refused) = open(&app, &bob_token, json!({"target_user_id": carl})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "auth.target_has_more_permissions");
        let (status, opened) = open(&app, &bob_token, json!({"target_user_id": ada})).await;
        assert_eq!(status, StatusCode::CREATED, "{opened}");
        let view = format!("Bearer {}", opened["data"]["token"].as_str().unwrap());
        let (status, _, _) = call(&app, "GET", "/me", Some(&view), None).await;
        assert_eq!(status, StatusCode::OK);

        // Bob mất `auth.view_as`: phiên thôi dùng được ngay ở request kế.
        let body = json!({"name": "viewer", "permissions": ["auth.users.read"]});
        let (status, _, edited) =
            call(&app, "PUT", &format!("/roles/{viewer}"), Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        let (status, _, ended) = call(&app, "GET", "/me", Some(&view), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{ended}");
        assert_eq!(ended["code"], "auth.view_as_session_ended");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_mua_phai_cap_ma_dung_mot_lan_va_rut_phep() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (admin, _) = setup(&app, &services).await;
        let input = NewUser {
            email: "buyer@example.com".to_owned(),
            name: "Buyer".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let buyer =
            services.users.create_end_user(&services.tenant, Actor::system(), input).await.unwrap();
        let (status, refused) = open(&app, &admin, json!({"target_user_id": buyer.id})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "auth.view_as_consent_required");

        // Nhân viên không cấp mã; người mua cấp.
        let (status, _, staff) =
            call(&app, "POST", "/me/view-as-consent", Some(&admin), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{staff}");
        assert_eq!(staff["code"], "auth.view_as_consent_end_user_only");
        let login =
            json!({"email": "buyer@example.com", "password": PASSWORD, "realm": "end_user"});
        let (status, _, signed) = call(&app, "POST", "/login", None, Some(login)).await;
        assert_eq!(status, StatusCode::OK, "{signed}");
        let buyer_token = format!("Bearer {}", signed["data"]["access_token"].as_str().unwrap());
        let (status, _, consent) =
            call(&app, "POST", "/me/view-as-consent", Some(&buyer_token), None).await;
        assert_eq!(status, StatusCode::CREATED, "{consent}");
        let code = consent["data"]["code"].as_str().unwrap().to_owned();
        assert_eq!(code.len(), 6);

        let wrong = if code == "000000" { "111111" } else { "000000" };
        let body = json!({"target_user_id": buyer.id, "consent_code": wrong});
        let (status, refused) = open(&app, &admin, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "auth.view_as_consent_invalid");
        let body = json!({"target_user_id": buyer.id, "consent_code": code});
        let (status, opened) = open(&app, &admin, body.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{opened}");
        // Dùng một lần.
        let (status, _) = open(&app, &admin, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let view = format!("Bearer {}", opened["data"]["token"].as_str().unwrap());
        let (status, _, me) = call(&app, "GET", "/me", Some(&view), None).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        assert_eq!(me["data"]["id"], json!(buyer.id));
        // Người mua rút phép: phiên đang mở kết thúc ngay.
        let (status, _, _) =
            call(&app, "DELETE", "/me/view-as-consent", Some(&buyer_token), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _, ended) = call(&app, "GET", "/me", Some(&view), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{ended}");

        // Sai 5 lần thì mã bị thu hồi.
        let (_, _, consent) =
            call(&app, "POST", "/me/view-as-consent", Some(&buyer_token), None).await;
        let code = consent["data"]["code"].as_str().unwrap().to_owned();
        let wrong = if code == "000000" { "111111" } else { "000000" };
        for _ in 0..5 {
            let body = json!({"target_user_id": buyer.id, "consent_code": wrong});
            let (status, _) = open(&app, &admin, body).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
        let body = json!({"target_user_id": buyer.id, "consent_code": code});
        let (status, refused) = open(&app, &admin, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "auth.view_as_consent_invalid");
    })
    .await
    .unwrap();
}

/// Người xem đăng xuất mọi phiên: phiên xem gắn với phiên đăng nhập đó dừng ngay.
#[tokio::test]
async fn nguoi_xem_dang_xuat_thi_phien_xem_dung() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (admin, ada) = setup(&app, &services).await;
        let (status, opened) = open(&app, &admin, json!({"target_user_id": ada})).await;
        assert_eq!(status, StatusCode::CREATED, "{opened}");
        let view = format!("Bearer {}", opened["data"]["token"].as_str().unwrap());
        let (status, _, _) = call(&app, "GET", "/me", Some(&view), None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, ended) = call(&app, "DELETE", "/me/sessions", Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{ended}");
        let (status, _, refused) = call(&app, "GET", "/me", Some(&view), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused}");
        assert_eq!(refused["code"], "auth.view_as_session_ended");
    })
    .await
    .unwrap();
}

/// Đoán mã đồng ý song song: mọi lần sai đều được đếm (khoá dòng), quá 5 lần thì mã đúng cũng không dùng được nữa.
#[tokio::test]
async fn doan_ma_song_song_deu_bi_dem() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (admin, _) = setup(&app, &services).await;
        let input = NewUser {
            email: "buyer@example.com".to_owned(),
            name: "Buyer".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let buyer =
            services.users.create_end_user(&services.tenant, Actor::system(), input).await.unwrap();
        let login =
            json!({"email": "buyer@example.com", "password": PASSWORD, "realm": "end_user"});
        let (_, _, signed) = call(&app, "POST", "/login", None, Some(login)).await;
        let buyer_token = format!("Bearer {}", signed["data"]["access_token"].as_str().unwrap());
        let (_, _, consent) =
            call(&app, "POST", "/me/view-as-consent", Some(&buyer_token), None).await;
        let code = consent["data"]["code"].as_str().unwrap().to_owned();
        let wrong = if code == "000000" { "111111" } else { "000000" };
        let body = json!({"target_user_id": buyer.id, "consent_code": wrong});
        let guess = || open(&app, &admin, body.clone());
        let (a, b, c, d, e, f) = tokio::join!(guess(), guess(), guess(), guess(), guess(), guess());
        for (status, _) in [a, b, c, d, e, f] {
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
        let body = json!({"target_user_id": buyer.id, "consent_code": code});
        let (status, refused) = open(&app, &admin, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        let failures = services
            .tenant
            .db()
            .read()
            .sql("SELECT failures FROM auth_view_as_consents WHERE tenant_id = :tenant")
            .all::<(i32,)>()
            .await
            .unwrap();
        // 6 lần đoán song song + lần mã đúng sau khi đã khoá (cũng tính là sai).
        assert_eq!(failures, vec![(7,)]);
    })
    .await
    .unwrap();
}

/// Người bị xem được báo: mở phiên "xem như" → một thư tới chính người đó, nêu người xem và hạn của phiên; không thư
/// tới người xem.
#[tokio::test]
async fn nguoi_bi_xem_nhan_thu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (admin, ada) = setup(&app, &services).await;
        let worker = app.modules().worker(2).unwrap().blocked_delay(std::time::Duration::ZERO);
        let dispatcher = app.modules().dispatcher().unwrap();
        let settle = async || {
            for _ in 0..10 {
                let events = dispatcher.run_once().await.unwrap();
                if worker.run_once().await.unwrap() + events == 0 {
                    break;
                }
            }
        };
        settle().await;
        services.mails.clear();
        let (status, opened) = open(&app, &admin, json!({"target_user_id": ada})).await;
        assert_eq!(status, StatusCode::CREATED, "{opened}");
        settle().await;
        let mails = services.mails.to("ada@example.com");
        assert_eq!(mails.len(), 1, "{:?}", mails.iter().map(|m| &m.subject).collect::<Vec<_>>());
        assert_eq!(mails[0].subject, "Someone is viewing your account");
        assert!(mails[0].text.contains("read-only"), "{}", mails[0].text);
        // Thư nêu mã phiên để quản trị viên tra nhật ký request của phiên.
        let session = opened["data"]["session_id"].as_str().unwrap();
        assert!(mails[0].text.contains(session), "{}", mails[0].text);
        assert!(mails[0].dedupe_key.is_some());
        assert!(services.mails.to("root@example.com").is_empty());
    })
    .await
    .unwrap();
}
