//! Thư cảnh báo cho: duyệt client OAuth / MCP, khoá mã MFA, khoá đăng nhập vì sai mật khẩu, tạo token SCIM (tới người
//! tạo), đăng nhập từ quốc gia mới. Mỗi việc một thư có khoá chống trùng; việc kẻ gian kích hoạt lặp lại được thì tối đa
//! một thư mỗi giờ. SQLite và Postgres.

use super::*;

#[tokio::test]
async fn duyet_client_oauth_khoa_mfa_khoa_dang_nhap_moi_viec_mot_thu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        settle(&app).await;
        services.mails.clear();
        let user = ada(&services).await;

        let granted = crate::events::OauthGranted {
            after: crate::events::OauthGrant {
                grant_id: Uuid::now_v7(),
                user_id: user,
                client_id: "https://claude.example/client.json".to_owned(),
                client_name: "Claude\nvisit evil.example".to_owned(),
                resource: "https://api.example.test/mcp".to_owned(),
                permissions: vec!["notes.read".to_owned()],
                days: 90,
            },
        };
        record(&app, &services, &granted).await;
        let mail = one(&take(&services), "An app can now act for your account");
        assert!(mail.text.contains("\"Claude visit evil[.]example\""), "{}", mail.text);
        assert!(mail.text.contains("90 days"), "{}", mail.text);

        let locked = || crate::events::MfaLocked {
            after: crate::events::MfaLock {
                failed_attempts: 5,
                locked_until: Timestamp::now() + autoxide_kernel::time::Duration::from_mins(5),
            },
        };
        record(&app, &services, &locked()).await;
        one(&take(&services), "Too many wrong two-step sign-in codes");
        // Kẻ gõ sai kích hoạt lại: tối đa một thư mỗi giờ.
        record(&app, &services, &locked()).await;
        assert!(take(&services).is_empty());

        let throttled = || crate::events::LoginThrottled {
            after: crate::events::LoginLock {
                scope: "network".to_owned(),
                retry_after_seconds: 900,
            },
        };
        record(&app, &services, &throttled()).await;
        let mail =
            one(&take(&services), "Sign-in to your account was paused after wrong passwords");
        assert!(mail.text.contains("15 minutes"), "{}", mail.text);
        record(&app, &services, &throttled()).await;
        assert!(take(&services).is_empty());
    })
    .await
    .unwrap();
}

/// Năm lần sai mật khẩu qua REST: khoá bật, chủ tài khoản nhận một thư (event thật, không dựng tay).
#[tokio::test]
async fn sai_mat_khau_den_khoa_thi_chu_nhan_thu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        settle(&app).await;
        services.mails.clear();
        for _ in 0..5 {
            let body = json!({"email": "ada@example.com", "password": "not the password at all"});
            let (status, _, _) = call(&app, "POST", "/login", None, Some(body)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        // Event ghi trên task riêng sau khi trả lời: giao tới khi có thư (tối đa vài giây).
        let mut mails = Vec::new();
        for _ in 0..200 {
            settle(&app).await;
            mails = take(&services);
            if !mails.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        one(&mails, "Sign-in to your account was paused after wrong passwords");
    })
    .await
    .unwrap();
}

/// Token SCIM làm việc bằng quyền của người tạo: thư tới người tạo.
#[tokio::test]
async fn tao_token_scim_bao_nguoi_tao() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        settle(&app).await;
        services.mails.clear();
        let created = crate::events::ScimTokenCreated(autoxide_kernel::event::Change::created(
            crate::events::ScimTokenSnapshot {
                id: Uuid::now_v7(),
                name: "Okta".to_owned(),
                prefix: "axscim1_abcd".to_owned(),
            },
        ));
        record(&app, &services, &created).await;
        let mail = one(&take(&services), "You created a SCIM token");
        assert!(mail.text.contains("\"Okta\""), "{}", mail.text);
        assert!(!mail.text.contains("axscim1_abcd"), "thư không mang phần đầu token");
    })
    .await
    .unwrap();
}

/// Phiên đầu có quốc gia: không thư (không có gì để so). Phiên sau cùng quốc gia: không thư. Quốc gia mới: một thư.
#[tokio::test]
async fn dang_nhap_tu_quoc_gia_moi_mot_thu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        settle(&app).await;
        services.mails.clear();
        let user = ada(&services).await;
        let tenant = &services.tenant;
        let open = async |country: &str| {
            let tokens =
                services.sessions.open_session(tenant, user, "password", None).await.unwrap();
            services.sessions.note_country(tenant, tokens.session_id, country).await.unwrap();
            settle(&app).await;
        };
        open("VN").await;
        assert!(take(&services).is_empty(), "lần đầu: không có gì để so");
        open("VN").await;
        assert!(take(&services).is_empty(), "cùng quốc gia");
        open("FR").await;
        let mail = one(&take(&services), "New sign-in to your account from FR");
        assert!(mail.text.contains("FR"), "{}", mail.text);
    })
    .await
    .unwrap();
}

/// Người chưa chọn ngôn ngữ nhận thư theo ngôn ngữ của khách (`organizations.language` ở nút gốc); người đã chọn thì
/// theo lựa chọn của mình; khách chưa đặt thì tiếng Anh.
#[tokio::test]
async fn chua_chon_ngon_ngu_thi_theo_ngon_ngu_cua_khach() {
    TestDatabase::run(async |test| {
        let (_app, services) = app(test).await;
        let user = ada(&services).await;
        let orgs = Arc::new(crate::registration_tests::OrgValues::default());
        let handler = |orgs: Option<Arc<dyn autoxide_organizations::api::OrgDirectory>>| {
            crate::security_mail::SecurityMail {
                users: services.users.clone(),
                mailer: services.mails.clone(),
                translations: services.verifications.translations.clone(),
                orgs,
            }
        };
        let event = |_: u32| {
            Delivered::new(
                services.tenant.clone(),
                "auth",
                "auth.recovery_codes_replaced",
                json!({}),
            )
            .actor(Actor::user(user))
            .subject(crate::events::user_subject(user))
        };
        services.mails.clear();
        // Khách chưa đặt: tiếng Anh.
        handler(Some(orgs.clone())).handle(&event(1)).await.unwrap();
        assert_eq!(take(&services)[0].subject, "New recovery codes were made");
        // Khách đặt `vi`: tiếng Việt.
        orgs.set(services.tenant.id(), "organizations.language", json!("vi"));
        handler(Some(orgs.clone())).handle(&event(2)).await.unwrap();
        assert_eq!(take(&services)[0].subject, "Mã dự phòng mới đã được tạo");
        // Người đã chọn `en`: theo lựa chọn của mình.
        let write = services.tenant.db().begin_write().await.unwrap();
        write
            .update::<crate::user::entity::UserRow>()
            .set(crate::user::entity::UserRow::LOCALE, Some("en".to_owned()))
            .filter(crate::user::entity::UserRow::ID.eq(user))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        handler(Some(orgs)).handle(&event(3)).await.unwrap();
        assert_eq!(take(&services)[0].subject, "New recovery codes were made");
    })
    .await
    .unwrap();
}
