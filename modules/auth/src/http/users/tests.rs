use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use autoxide_kernel::event::Actor;

use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app, app_with, bearer, call};

/// Đọc thì có `ETag`; sửa kèm `If-Match` cũ thì 412, không ghi đè thay đổi của người
/// khác; không gửi `If-Match` thì sửa như thường.
#[tokio::test]
async fn etag_va_if_match_chong_ghi_de() {
    use crate::http::test_support::call_with;

    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
        let admin = bearer(&app, "root@example.com", PASSWORD).await;
        let ada = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
        let path = format!("/users/{}", ada.id);

        let (status, headers, _) = call(&app, "GET", &path, Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK);
        let etag = headers["etag"].to_owned();

        let patch = |if_match: String, name: &str| {
            let (admin, path, name) = (admin.clone(), path.clone(), name.to_owned());
            let app = &app;
            async move {
                let headers = [("authorization", admin.as_str()), ("if-match", if_match.as_str())];
                call_with(app, "PATCH", &path, &headers, Some(json!({"name": name}))).await
            }
        };
        let (status, headers, body) = patch(etag.clone(), "Ada L").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let newer = headers["etag"].to_owned();
        assert_ne!(newer, etag);

        // Người thứ hai còn giữ ETag cũ: bị từ chối, tên không bị đè.
        let (status, _, problem) = patch(etag, "Stale").await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED, "{problem}");
        assert_eq!(problem["code"], "precondition_failed");
        let (status, _, _) = patch("W/\"garbage\"".to_owned(), "Stale").await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        let (_, _, current) = call(&app, "GET", &path, Some(&admin), None).await;
        assert_eq!(current["data"]["name"], "Ada L");

        // Không `If-Match`: sửa như cũ.
        let body = json!({"name": "Ada"});
        let (status, _, _) = call(&app, "PATCH", &path, Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Mọi lỗi của đầu vào báo trong MỘT lần (tài liệu API hứa vậy): email sai và tên
/// rỗng cùng có trong `errors`, không phải sửa một lỗi mới thấy lỗi kia.
#[tokio::test]
async fn bao_moi_loi_dau_vao_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
        let admin = bearer(&app, "root@example.com", PASSWORD).await;
        let fields = |problem: &serde_json::Value| {
            let mut fields: Vec<String> = problem["errors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|error| error["field"].as_str().unwrap().to_owned())
                .collect();
            fields.sort();
            fields
        };

        let body = json!({"email": "not-an-email", "name": "", "password": "short"});
        let (status, _, problem) = call(&app, "POST", "/users", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(fields(&problem), ["email", "name", "password"]);

        // Luật email chung của kernel: tên miền phải có dấu chấm, địa chỉ IP bị từ chối; tên có dấu được nhận.
        for email in ["abc@bar", "abc@[127.0.0.1]"] {
            let body = json!({"email": email, "name": "Ada", "password": PASSWORD});
            let (status, _, problem) = call(&app, "POST", "/users", Some(&admin), Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{email}: {problem}");
            assert_eq!(fields(&problem), ["email"], "{email}");
            assert_eq!(problem["errors"][0]["code"], "email", "{email}");
        }
        let body = json!({"email": "Người@Ví-Dụ.vn", "name": "Ada", "password": PASSWORD});
        let (status, _, created) = call(&app, "POST", "/users", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["email"], "người@ví-dụ.vn");

        let body = json!({"name": "", "permissions": [], "current_password": ""});
        let (status, _, problem) = call(&app, "POST", "/api-keys", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(fields(&problem), ["current_password", "name", "permissions"]);

        let body = json!({"current_password": "", "new_password": "short"});
        let (status, _, problem) =
            call(&app, "POST", "/me/password", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(fields(&problem), ["current_password", "new_password"]);

        let body = json!({"name": "Bad Name!", "description": "x".repeat(501)});
        let (status, _, problem) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(fields(&problem), ["description", "name"]);
    })
    .await
    .unwrap();
}

/// Tìm theo email hoặc tên, không phân biệt hoa thường — kể cả chữ có dấu, và cho
/// cùng kết quả trên hai database; `%` và `_` là chữ thường, không phải ký tự đại diện.
#[tokio::test]
async fn tim_nguoi_dung_theo_email_hoac_ten() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
        for (email, name) in [("dat@example.vn", "Trần Đạt"), ("x_y@example.com", "100% Bob")]
        {
            let account = NewAccount {
                email: email.to_owned(),
                name: name.to_owned(),
                password: None,
                admin: false,
            };
            Accounts::create(services.users.as_ref(), &services.tenant, account).await.unwrap();
        }
        let admin = bearer(&app, "root@example.com", PASSWORD).await;
        let emails = async |search: &str| {
            let path = format!("/users?order=asc&search={search}");
            let (status, _, page) = call(&app, "GET", &path, Some(&admin), None).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            page["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|user| user["email"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };

        assert_eq!(emails("EXAMPLE.VN").await, ["dat@example.vn"]);
        // "đạt" viết thường, tìm "ĐẠT" viết hoa (đã mã hoá cho URL).
        assert_eq!(emails("%C4%90%E1%BA%A0T").await, ["dat@example.vn"]);
        // Không dấu vẫn ra: "tran dat" tìm ra "Trần Đạt".
        assert_eq!(emails("tran%20dat").await, ["dat@example.vn"]);
        assert_eq!(emails("100%25").await, ["x_y@example.com"]);
        assert_eq!(emails("x_y").await, ["x_y@example.com"]);
        // Dấu câu (`%`, `_`, `.`, `@`) tách từ như lúc lưu, không phải ký tự đại diện: `x%y` là hai từ `x`, `y`.
        assert_eq!(emails("x%25y").await, ["x_y@example.com"]);
        assert!(emails("zz_zz").await.is_empty());
        // Theo đầu từ: giữa từ không khớp.
        assert!(emails("xample").await.is_empty());
        assert!(emails("%25%25").await.is_empty(), "không có từ nào: không khớp gì");
        assert_eq!(emails("%20").await.len(), 4);
        // Xếp theo mức khớp: "bob 100" (đủ từ, khác thứ tự) sau người có cụm "100 bob" đúng thứ tự — một người
        // ở đây, nên chỉ kiểm cả hai cách gõ cùng ra.
        assert_eq!(emails("bob%20100").await, ["x_y@example.com"]);

        // Đổi tên thì tìm theo tên mới.
        let dat = services.users.find_by_email(&tenant, "dat@example.vn").await.unwrap().unwrap();
        let body = json!({"name": "Grace"});
        let path = format!("/users/{}", dat.id);
        let (status, _, _) = call(&app, "PATCH", &path, Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(emails("grace").await, ["dat@example.vn"]);
        // Tên cũ "Trần Đạt" không còn.
        assert!(emails("tr%E1%BA%A7n").await.is_empty());

        let long = "a".repeat(201);
        let path = format!("/users?search={long}");
        let (status, _, _) = call(&app, "GET", &path, Some(&admin), None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

/// Người chỉ có `auth.users.manage` không gỡ MFA, không khoá, không đặt mật khẩu
/// cho người có quyền cao hơn mình; với người ngang hoặc thấp hơn thì được.
#[tokio::test]
async fn khong_tac_dong_len_nguoi_quyen_cao_hon() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: None,
            admin: true,
        };
        let root = Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
        let bob = NewAccount {
            email: "bob@example.com".to_owned(),
            name: "Bob".to_owned(),
            password: None,
            admin: false,
        };
        let bob = Accounts::create(services.users.as_ref(), &services.tenant, bob).await.unwrap();
        let helpdesk = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            grants: Vec::new(),
            name: "helpdesk".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.manage".to_owned()],
        };
        let helpdesk = services.roles.create(&tenant, Actor::system(), helpdesk).await.unwrap();
        let ada = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), ada.id, vec![helpdesk.id])
            .await
            .unwrap();
        let ada = bearer(&app, "ada@example.com", PASSWORD).await;

        let password = json!({"password": "a brand new password"});
        let disable = json!({"disabled": true});
        let requests = [
            ("DELETE", format!("/users/{}/mfa", root.id), None),
            ("PATCH", format!("/users/{}", root.id), Some(disable.clone())),
            ("PUT", format!("/users/{}/password", root.id), Some(password.clone())),
        ];
        for (method, path, body) in requests {
            let (status, _, problem) = call(&app, method, &path, Some(&ada), body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {problem}");
            assert_eq!(problem["code"], "auth.target_has_more_permissions");
        }

        let path = format!("/users/{}/mfa", bob.id);
        let (status, _, _) = call(&app, "DELETE", &path, Some(&ada), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let path = format!("/users/{}/password", bob.id);
        let (status, _, _) = call(&app, "PUT", &path, Some(&ada), Some(password)).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let path = format!("/users/{}", bob.id);
        let (status, _, body) = call(&app, "PATCH", &path, Some(&ada), Some(disable)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quan_tri_vien_tao_xem_va_khoa_nguoi_dung() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
        let admin = bearer(&app, "root@example.com", PASSWORD).await;
        let ada = bearer(&app, "ada@example.com", PASSWORD).await;

        // Người không có quyền không tạo được.
        let body = json!({"email": "bob@example.com", "name": "Bob", "password": PASSWORD});
        let (status, _, _) = call(&app, "POST", "/users", Some(&ada), Some(body.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, headers, created) =
            call(&app, "POST", "/users", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let location = format!("/api/v1/auth/users/{}", created["data"]["id"].as_str().unwrap());
        assert_eq!(&headers["location"], location.as_str());
        assert_eq!(created["data"]["email"], "bob@example.com");
        assert!(created["data"]["disabled_at"].is_null());
        assert!(created["data"].get("password").is_none());
        let id = created["data"]["id"].as_str().unwrap().to_owned();

        let (status, _, list) = call(&app, "GET", "/users?limit=2", Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(list["data"][0]["email"], "bob@example.com");

        let path = format!("/users/{id}");
        let (status, _, got) = call(&app, "GET", &path, Some(&admin), None).await;
        assert_eq!((status, got["data"]["name"].clone()), (StatusCode::OK, json!("Bob")));

        let bob = bearer(&app, "bob@example.com", PASSWORD).await;
        let body = json!({"disabled": true});
        let (status, _, changed) = call(&app, "PATCH", &path, Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        assert!(changed["data"]["disabled_at"].is_string());
        // Access token của người bị khoá mất hiệu lực ngay.
        let (status, _, problem) = call(&app, "GET", "/me", Some(&bob), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(problem["code"], "auth.user_disabled");

        let missing = format!("/users/{}", uuid::Uuid::now_v7());
        let (status, _, problem) = call(&app, "GET", &missing, Some(&admin), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(problem["code"], "auth.user_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tu_dang_ky_mac_dinh_tat() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let body = json!({"email": "eve@example.com", "name": "Eve", "password": PASSWORD});

        let (status, _, problem) = call(&app, "POST", "/registrations", None, Some(body)).await;

        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(problem["code"], "auth.registration_disabled");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tu_dang_ky_khi_bat_roi_dang_nhap_duoc() {
    TestDatabase::run(async |test| {
        let (app, _) = app_with(test, true).await;
        let body = json!({"email": "Eve@Example.com", "name": "Eve", "password": PASSWORD});

        let (status, _, accepted) =
            call(&app, "POST", "/registrations", None, Some(body.clone())).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{accepted}");
        assert_eq!(accepted["data"]["email"], "eve@example.com");

        let eve = bearer(&app, "eve@example.com", PASSWORD).await;
        let (_, _, me) = call(&app, "GET", "/me", Some(&eve), None).await;
        assert_eq!(me["data"]["permissions"], json!([]));
        assert_eq!(me["data"]["all_permissions"], false);

        // Đăng ký lại cùng email: trả lời y hệt lần đầu, không lộ email đã có tài khoản.
        let (status, _, again) = call(&app, "POST", "/registrations", None, Some(body)).await;
        assert_eq!((status, &again), (StatusCode::ACCEPTED, &accepted));
        let short = json!({"email": "x@example.com", "name": "X", "password": "short"});
        let (status, _, _) = call(&app, "POST", "/registrations", None, Some(short)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}
