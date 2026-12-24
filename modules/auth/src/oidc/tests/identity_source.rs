//! Liên kết đăng nhập gắn với nơi phát danh tính (`issuer`, `client_id`) đã tạo ra nó: nhà cung cấp đổi nơi phát thì
//! liên kết cũ hết hiệu lực, lượt đăng nhập đang dở cũng vậy; sửa trường khác thì giữ nguyên. Cả SQLite và Postgres.

use super::*;

pub(super) async fn patch(
    app: &TestApp,
    admin: &str,
    id: &str,
    body: Value,
) -> (StatusCode, Value) {
    let path = format!("/api/v1/auth/oidc-providers/{id}");
    let response = app.request(Method::PATCH, &path).token(admin).json(body).send().await.unwrap();
    (response.status_code(), response.json())
}

/// Email của `email` đã xác minh trong Autoxide; trả ID tài khoản.
pub(super) async fn verified(services: &Services, email: &str) -> uuid::Uuid {
    let tenant = &services.tenant;
    let user = services.users.find_by_email(tenant, email).await.unwrap().unwrap();
    let transaction = tenant.db().begin_write().await.unwrap();
    let now = Timestamp::now();
    services.users.apply_verified_email(&transaction, user.id, email, now).await.unwrap();
    transaction.commit().await.unwrap();
    user.id
}

/// Người chỉ có `auth.oidc.manage`; trả access token.
pub(super) async fn manager(app: &TestApp, services: &Services) -> String {
    let tenant = &services.tenant;
    let input = crate::role::RoleInput {
        denies: Vec::new(),
        requires_mfa: false,
        name: "sso".to_owned(),
        description: String::new(),
        permissions: vec!["auth.oidc.manage".to_owned()],
        grants: Vec::new(),
    };
    let role = services.roles.create(tenant, Actor::system(), input).await.unwrap();
    let input = NewUser {
        email: "sso@example.com".to_owned(),
        name: "SSO".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    let user = services.users.create(tenant, Actor::system(), input).await.unwrap();
    services.roles.set_user_roles(tenant, Actor::system(), user.id, vec![role.id]).await.unwrap();
    token(app, "sso@example.com").await
}

async fn links(services: &Services, user: uuid::Uuid) -> usize {
    crate::oidc::identity::for_user(&services.tenant, user).await.unwrap().len()
}

/// `after` của các event `auth.oidc_provider_updated`, cũ trước.
async fn changes(services: &Services) -> Vec<Value> {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let sql = "SELECT payload FROM auth_events WHERE tenant_id = :tenant \
               AND name = 'auth.oidc_provider_updated' ORDER BY id";
    let rows: Vec<(String,)> = services.tenant.db().read_latest().sql(sql).all().await.unwrap();
    rows.iter().map(|row| serde_json::from_str::<Value>(&row.0).unwrap()["after"].clone()).collect()
}

/// Đổi `issuer` hay `client_id`: liên kết cũ không đăng nhập được nữa, response và event nói bao nhiêu liên kết đã gỡ.
#[tokio::test]
async fn doi_noi_phat_thi_lien_ket_cu_het_hieu_luc() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let root = verified(&services, "root@example.com").await;
        let manager = manager(&app, &services).await;
        let moves = [
            (json!({"issuer": format!("{}/other", fake.base())}), "other", CLIENT_ID),
            (json!({"client_id": "another-client"}), "idp-1", "another-client"),
        ];
        for (index, (mut change, issuer, audience)) in moves.into_iter().enumerate() {
            let slug = format!("idp-{index}");
            let made = provider(&app, &admin, oidc_body(&fake, &slug, false)).await;
            let id = made["id"].as_str().unwrap();
            let subject = format!("s-{index}");
            let known = claims(&fake, &slug, &subject, "root@example.com", true);
            let (status, body) = sign_in(&app, &fake, &slug, known).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(links(&services, root).await, 1);

            change["client_secret"] = json!("n3w");
            // Người khác đặt nhà cung cấp này: tự nêu đủ cả hai thì mới thành người bảo lãnh nơi mới.
            for field in ["issuer", "client_id"] {
                if change[field].is_null() {
                    change[field] = made[field].clone();
                }
            }
            let (status, body) = patch(&app, &manager, id, change).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["data"]["removed_links"], 1, "{body}");
            assert_eq!(changes(&services).await.last().unwrap()["removed_links"], 1);
            assert_eq!(links(&services, root).await, 0);

            let mut same = claims(&fake, issuer, &subject, "root@example.com", true);
            same["aud"] = json!(audience);
            let (status, body) = sign_in(&app, &fake, &slug, same).await;
            assert_eq!(
                (status, body["code"].as_str()),
                (StatusCode::CONFLICT, Some("auth.oidc_link_required")),
                "{body}"
            );
        }
    })
    .await
    .unwrap();
}

/// GitHub Enterprise Server: `issuer` là địa chỉ máy chủ, đổi nó cũng là đổi nơi phát.
#[tokio::test]
async fn doi_may_chu_github_thi_lien_ket_cu_het_hieu_luc() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let root = verified(&services, "root@example.com").await;
        let body = json!({
            "slug": "github", "kind": "github", "name": "GitHub", "issuer": fake.base(),
            "client_id": CLIENT_ID, "client_secret": "s3cret", "redirect_uris": [REDIRECT],
        });
        let made = provider(&app, &admin, body).await;
        *fake.github.lock().unwrap() = json!({
            "user": {"id": 4242, "login": "root", "name": null},
            "emails": [{"email": "root@example.com", "primary": true, "verified": true}],
        });
        let (status, body) = sign_in(&app, &fake, "github", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let manager = manager(&app, &services).await;
        let change = json!({
            "issuer": format!("{}/ghe", fake.base()), "client_id": CLIENT_ID, "client_secret": "n3w",
        });
        let (status, body) = patch(&app, &manager, made["id"].as_str().unwrap(), change).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = sign_in(&app, &fake, "github", json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(links(&services, root).await, 0);
    })
    .await
    .unwrap();
}

/// Sửa trường khác, hay gửi lại đúng nơi phát đang có, thì liên kết còn nguyên.
#[tokio::test]
async fn sua_truong_khac_thi_giu_lien_ket() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let root = verified(&services, "root@example.com").await;
        let made = provider(&app, &admin, oidc_body(&fake, "idp", false)).await;
        let id = made["id"].as_str().unwrap();
        let known = || claims(&fake, "idp", "s-1", "root@example.com", true);
        assert_eq!(sign_in(&app, &fake, "idp", known()).await.0, StatusCode::OK);
        for change in [
            json!({"name": "Renamed", "client_secret": "n3w", "scopes": "openid email"}),
            json!({"issuer": format!("{}/idp/", fake.base()), "client_id": CLIENT_ID}),
            json!({"enabled": false}),
            json!({"enabled": true}),
        ] {
            let (status, body) = patch(&app, &admin, id, change).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(body["data"].get("removed_links").is_none(), "{body}");
        }
        assert_eq!(links(&services, root).await, 1);
        assert_eq!(sign_in(&app, &fake, "idp", known()).await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Lượt đăng nhập hay liên kết mở trước khi đổi nơi phát không kết thúc được ở nơi phát mới.
#[tokio::test]
async fn luot_dang_do_khong_ket_thuc_o_noi_phat_moi() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let ada = verified(&services, "ada@example.com").await;
        let made = provider(&app, &admin, oidc_body(&fake, "idp", false)).await;
        let query = start(&app, "idp", None).await;
        let access = token(&app, "ada@example.com").await;
        let body = json!({"redirect_uri": REDIRECT, "current_password": PASSWORD});
        let request = app.post("/api/v1/auth/me/identities/idp/start").token(&access);
        let linking = started(&request.json(body).send().await.unwrap().json());
        let change = json!({"issuer": format!("{}/other", fake.base()), "client_secret": "n3w"});
        let (status, body) = patch(&app, &admin, made["id"].as_str().unwrap(), change).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let new =
            |query| approve(&fake, query, claims(&fake, "other", "s-1", "ada@example.com", true));
        let (status, body) = callback(&app, "idp", &new(&query), &query).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("auth.oidc_state_invalid")),
            "{body}"
        );
        let request = app.post("/api/v1/auth/me/identities/idp/callback").token(&access);
        let response = request.json(finish_body(&new(&linking), &linking)).send().await.unwrap();
        assert_eq!(response.json()["code"], "auth.oidc_state_invalid", "{}", response.json());
        assert_eq!(links(&services, ada).await, 0);
    })
    .await
    .unwrap();
}

/// Secret đang lưu thuộc về issuer cũ: đổi issuer thì phải gửi secret mới, không gửi secret cũ sang nơi khác.
#[tokio::test]
async fn doi_issuer_phai_gui_secret_moi() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, _, admin) = app(test, true).await;
        let made = provider(&app, &admin, oidc_body(&fake, "idp", false)).await;
        let id = made["id"].as_str().unwrap();
        let other = format!("{}/other", fake.base());
        let (status, body) = patch(&app, &admin, id, json!({"issuer": other.clone()})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["errors"][0]["field"], "client_secret", "{body}");
        // Client công khai ở nơi mới: chuỗi rỗng bỏ secret cũ.
        let change = json!({"issuer": other, "client_secret": ""});
        let (status, body) = patch(&app, &admin, id, change).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["has_secret"], false);
    })
    .await
    .unwrap();
}

/// Đổi tên dựa trên bản mới nhất: không bật lại nhà cung cấp vừa tắt, không trả lại secret vừa thay.
#[tokio::test]
async fn doi_ten_khong_ghi_de_thay_doi_vua_commit() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let made = provider(&app, &admin, oidc_body(&fake, "idp", false)).await;
        let id = made["id"].as_str().unwrap();
        test.freeze_reads(app.database()).await.unwrap();
        let change = json!({"enabled": false, "client_secret": ""});
        assert_eq!(patch(&app, &admin, id, change).await.0, StatusCode::OK);
        let (status, body) = patch(&app, &admin, id, json!({"name": "Renamed"})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let data = &body["data"];
        assert_eq!((&data["enabled"], &data["has_secret"]), (&json!(false), &json!(false)));
        let told = changes(&services).await;
        assert_eq!(told.last().unwrap()["enabled"], json!(false));
    })
    .await
    .unwrap();
}

/// Tắt và đổi tên cùng lúc: cả hai có hiệu lực, thứ tự nào cũng vậy.
#[tokio::test]
async fn tat_va_doi_ten_cung_luc_deu_co_hieu_luc() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, _, admin) = app(test, true).await;
        for round in 0..5 {
            let made =
                provider(&app, &admin, oidc_body(&fake, &format!("idp-{round}"), false)).await;
            let id = made["id"].as_str().unwrap();
            let (off, renamed) = tokio::join!(
                patch(&app, &admin, id, json!({"enabled": false})),
                patch(&app, &admin, id, json!({"name": "Renamed"})),
            );
            assert_eq!((off.0, renamed.0), (StatusCode::OK, StatusCode::OK));
            let path = format!("/api/v1/auth/oidc-providers/{id}");
            let now = app.get(&path).token(&admin).send().await.unwrap().json()["data"].clone();
            assert_eq!(
                (&now["enabled"], &now["name"]),
                (&json!(false), &json!("Renamed")),
                "{now}"
            );
        }
    })
    .await
    .unwrap();
}
