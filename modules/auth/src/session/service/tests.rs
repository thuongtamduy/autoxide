use super::*;
use crate::user::NewUser;
use autoxide_kernel::error::ErrorKind;
use autoxide_testkit::TestDatabase;

const PASSWORD: &str = "correct horse battery staple";

/// Service đã có sẵn một người dùng `ada@example.com`.
async fn setup(
    test: &TestDatabase,
) -> (Arc<SessionService>, Arc<UserService>, User, TenantContext) {
    let (sessions, users, tenant) = crate::testing::sessions(test).await;
    let user = users
        .create(
            &tenant,
            Actor::system(),
            NewUser {
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
                password: Some(PASSWORD.to_owned()),
            },
        )
        .await
        .unwrap();
    (sessions, users, user, tenant)
}

fn bearer(tokens: &Tokens) -> String {
    format!("Bearer {}", tokens.access_token)
}

/// Đăng xuất mọi phiên chạy cùng lúc với refresh của các phiên đó: không token mới
/// nào lọt qua — trên cả hai database.
#[tokio::test]
async fn dang_xuat_moi_phien_trong_luc_refresh() {
    TestDatabase::run(async |test| {
        let (sessions, _, user, tenant) = setup(test).await;
        let mut refresh_tokens = Vec::new();
        for _ in 0..4 {
            let tokens = sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap();
            refresh_tokens.push(tokens.tokens().refresh_token);
        }
        sessions.throttle.clear(&tenant, "ada@example.com").await.unwrap();

        let mut tasks = Vec::new();
        for token in refresh_tokens {
            let sessions = sessions.clone();
            let tenant = tenant.clone();
            tasks.push(tokio::spawn(async move {
                sessions.refresh(Some(&tenant), &token).await.map(|_| ())
            }));
        }
        let (revoker, in_task) = (sessions.clone(), tenant.clone());
        let revoke = tokio::spawn(async move {
            revoker.revoke_sessions(&in_task, Actor::user(user.id), user.id, None).await.map(|_| ())
        });
        for task in tasks {
            let _ = task.await.unwrap();
        }
        revoke.await.unwrap().unwrap();

        let page = PageRequest::first(10, Default::default());
        let live = sessions.list_sessions(&tenant, user.id, &page).await.unwrap();
        assert!(live.data.is_empty(), "{} sessions survived", live.data.len());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dang_nhap_roi_dung_access_token() {
    TestDatabase::run(async |test| {
        let (sessions, _, user, tenant) = setup(test).await;

        let tokens =
            sessions.login(&tenant, "ADA@example.com", PASSWORD, None).await.unwrap().tokens();

        assert_eq!(tokens.expires_in, 900);
        assert_ne!(tokens.refresh_token, tokens.access_token);
        assert_eq!(sessions.authenticate(&tenant, Some(&bearer(&tokens))).await.unwrap(), user);
        let wrong =
            sessions.login(&tenant, "ada@example.com", "wrong password", None).await.unwrap_err();
        assert_eq!(wrong.code(), "auth.invalid_credentials");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doan_sai_nhieu_lan_thi_khoa_ca_mat_khau_dung() {
    TestDatabase::run(async |test| {
        let (sessions, _, _, tenant) = setup(test).await;
        // Một lần đúng giữa chừng xoá các lần sai trước.
        for _ in 0..4 {
            sessions.login(&tenant, "ada@example.com", "wrong password", None).await.unwrap_err();
        }
        sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap().tokens();

        for _ in 0..5 {
            let error = sessions
                .login(&tenant, "ada@example.com", "wrong password", None)
                .await
                .unwrap_err();
            assert_eq!(error.code(), "auth.invalid_credentials");
        }
        let locked = sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap_err();

        assert_eq!(locked.kind(), ErrorKind::TooManyRequests);
        assert_eq!(locked.code(), "auth.login_throttled");
        // Email không tồn tại cũng bị khoá y hệt: không lộ email nào có thật.
        for _ in 0..5 {
            sessions.login(&tenant, "ghost@example.com", "wrong password", None).await.unwrap_err();
        }
        let ghost =
            sessions.login(&tenant, "ghost@example.com", "wrong password", None).await.unwrap_err();
        assert_eq!(ghost.code(), "auth.login_throttled");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn header_authorization_sai_hoac_thieu() {
    TestDatabase::run(async |test| {
        let (sessions, _, _, tenant) = setup(test).await;
        let tokens =
            sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap().tokens();

        let lower = format!("bearer {}", tokens.access_token);
        assert!(sessions.authenticate(&tenant, Some(&lower)).await.is_ok());
        for (header, code) in [
            (None, "auth.missing_token"),
            (Some("Bearer"), "auth.missing_token"),
            (Some("Basic YWRhOnB3"), "auth.missing_token"),
            (Some("Bearer not.a.token"), "auth.invalid_token"),
        ] {
            let error = sessions.authenticate(&tenant, header).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Unauthenticated);
            assert_eq!(error.code(), code, "{header:?}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn refresh_xoay_vong_token() {
    TestDatabase::run(async |test| {
        let (sessions, _, user, tenant) = setup(test).await;
        let first =
            sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap().tokens();

        let second = sessions.refresh(Some(&tenant), &first.refresh_token).await.unwrap();
        let third = sessions.refresh(Some(&tenant), &second.refresh_token).await.unwrap();

        assert_ne!(second.refresh_token, first.refresh_token);
        assert_ne!(third.refresh_token, second.refresh_token);
        assert_eq!(sessions.authenticate(&tenant, Some(&bearer(&third))).await.unwrap(), user);
        let unknown = sessions.refresh(Some(&tenant), "no-such-token").await.unwrap_err();
        assert_eq!(unknown.code(), "auth.invalid_refresh_token");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dung_lai_refresh_token_thu_hoi_ca_phien() {
    TestDatabase::run(async |test| {
        let (sessions, _, _, tenant) = setup(test).await;
        let first =
            sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap().tokens();
        let second = sessions.refresh(Some(&tenant), &first.refresh_token).await.unwrap();
        // Một phiên khác của cùng người dùng không bị ảnh hưởng.
        let other =
            sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap().tokens();

        let reused = sessions.refresh(Some(&tenant), &first.refresh_token).await.unwrap_err();

        assert_eq!(reused.kind(), ErrorKind::Unauthenticated);
        assert_eq!(reused.code(), "auth.refresh_token_reused");
        // Token mới nhất của họ đó cũng mất hiệu lực: kẻ trộm không giữ được phiên.
        let revoked = sessions.refresh(Some(&tenant), &second.refresh_token).await.unwrap_err();
        assert_eq!(revoked.code(), "auth.invalid_refresh_token");
        assert!(sessions.refresh(Some(&tenant), &other.refresh_token).await.is_ok());
    })
    .await
    .unwrap();
}

/// Nhiều request đổi CÙNG một refresh token cùng lúc: đúng một bên thắng, mọi bên
/// khác bị coi là dùng lại, và cả họ bị thu hồi — trên cả hai database.
#[tokio::test]
async fn refresh_dong_thoi_chi_mot_ben_thang() {
    TestDatabase::run(async |test| {
        let (sessions, _, _, tenant) = setup(test).await;
        let tokens =
            sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap().tokens();

        let attempts: Vec<_> = (0..6)
            .map(|_| {
                let sessions = sessions.clone();
                let token = tokens.refresh_token.clone();
                let tenant = tenant.clone();
                tokio::spawn(async move { sessions.refresh(Some(&tenant), &token).await })
            })
            .collect();
        let mut winners = Vec::new();
        for attempt in attempts {
            match attempt.await.unwrap() {
                Ok(tokens) => winners.push(tokens),
                Err(error) => assert_eq!(error.code(), "auth.refresh_token_reused"),
            }
        }

        assert_eq!(winners.len(), 1);
        let winner = sessions.refresh(Some(&tenant), &winners[0].refresh_token).await.unwrap_err();
        assert_eq!(winner.code(), "auth.invalid_refresh_token");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dang_xuat_thu_hoi_phien_va_goi_lai_van_on() {
    TestDatabase::run(async |test| {
        let (sessions, _, _, tenant) = setup(test).await;
        let first =
            sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap().tokens();
        let second = sessions.refresh(Some(&tenant), &first.refresh_token).await.unwrap();

        sessions.logout(Some(&tenant), &first.refresh_token).await.unwrap();
        sessions.logout(Some(&tenant), &first.refresh_token).await.unwrap();
        sessions.logout(Some(&tenant), "no-such-token").await.unwrap();

        let error = sessions.refresh(Some(&tenant), &second.refresh_token).await.unwrap_err();
        assert_eq!(error.code(), "auth.invalid_refresh_token");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn refresh_token_het_han_khong_dung_duoc() {
    TestDatabase::run(async |test| {
        let (sessions, _, _, tenant) = setup(test).await;
        let tokens =
            sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap().tokens();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::EXPIRES_AT, Timestamp::now())
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let error = sessions.refresh(Some(&tenant), &tokens.refresh_token).await.unwrap_err();

        assert_eq!(error.code(), "auth.invalid_refresh_token");
    })
    .await
    .unwrap();
}

/// Kiểm mật khẩu rồi mới cấp: mật khẩu đổi xen giữa (đặt lại, khoá tài khoản) thì không cấp
/// được — `lock_grant` so hash vừa kiểm trong transaction cấp.
#[tokio::test]
async fn mat_khau_doi_giua_luc_kiem_va_luc_cap_thi_khong_cap() {
    TestDatabase::run(async |test| {
        let (sessions, users, user, tenant) = setup(test).await;
        let (_, verified) = sessions.check_password(&tenant, user.id, PASSWORD).await.unwrap();
        // Mỗi lần hỏi một transaction ngắn, như transaction cấp phiên.
        let granted = async |hash: Option<&str>| {
            let transaction = tenant.db().begin_write().await.unwrap();
            let granted = lock_grant(&transaction, user.id, hash).await.unwrap();
            transaction.commit().await.unwrap();
            granted
        };
        assert!(granted(Some(&verified)).await);

        users
            .set_password(&tenant, Actor::system(), user.id, "a brand new passphrase".to_owned())
            .await
            .unwrap();
        assert!(!granted(Some(&verified)).await);
        assert!(granted(None).await);

        let disable =
            crate::user::UserChanges { name: None, disabled: Some(true), ..Default::default() };
        users.update(&tenant, Actor::system(), user.id, disable, None).await.unwrap();
        assert!(!granted(None).await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_mat_khau_thu_hoi_moi_phien() {
    TestDatabase::run(async |test| {
        let (sessions, users, user, tenant) = setup(test).await;
        let first =
            sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap().tokens();
        let second =
            sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap().tokens();

        users
            .set_password(&tenant, Actor::system(), user.id, "a brand new passphrase".to_owned())
            .await
            .unwrap();

        for tokens in [first, second] {
            let error = sessions.refresh(Some(&tenant), &tokens.refresh_token).await.unwrap_err();
            assert_eq!(error.code(), "auth.invalid_refresh_token");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tai_khoan_bi_khoa_mat_quyen() {
    TestDatabase::run(async |test| {
        let (sessions, _, user, tenant) = setup(test).await;
        let tokens =
            sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap().tokens();
        crate::user::entity_for_tests::disable(&tenant, user.id).await;

        let me = sessions.authenticate(&tenant, Some(&bearer(&tokens))).await.unwrap_err();
        let refresh = sessions.refresh(Some(&tenant), &tokens.refresh_token).await.unwrap_err();

        assert_eq!(me.code(), "auth.user_disabled");
        assert_eq!(refresh.code(), "auth.user_disabled");
    })
    .await
    .unwrap();
}

/// Đăng xuất chạy cùng lúc với refresh của CHÍNH phiên đó: refresh thắng thì token nó vừa cấp cũng bị đăng
/// xuất thu hồi (Postgres: lệnh thu hồi phải thấy dòng refresh vừa ghi, không chỉ dòng cũ nó chờ khoá).
#[tokio::test]
async fn dang_xuat_dong_thoi_voi_refresh_cung_phien() {
    TestDatabase::run(async |test| {
        let (sessions, _, _, tenant) = setup(test).await;
        for _ in 0..40 {
            let before = alerts(&tenant).await;
            let tokens =
                sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap().tokens();
            let (refresher, in_refresh) = (sessions.clone(), tenant.clone());
            let token = tokens.refresh_token.clone();
            let refresh =
                tokio::spawn(async move { refresher.refresh(Some(&in_refresh), &token).await });
            let (leaver, in_logout) = (sessions.clone(), tenant.clone());
            let token = tokens.refresh_token.clone();
            let logout = tokio::spawn(async move { leaver.logout(Some(&in_logout), &token).await });
            logout.await.unwrap().unwrap();
            match refresh.await.unwrap() {
                Ok(renewed) => {
                    let after = sessions.refresh(Some(&tenant), &renewed.refresh_token).await;
                    assert!(after.is_err(), "token cấp trong lúc đăng xuất vẫn dùng được");
                }
                // Thua cuộc đua với đăng xuất: phiên đã kết thúc, không phải "dùng lại", không event cảnh báo.
                Err(error) => {
                    assert_eq!(error.code(), "auth.invalid_refresh_token");
                    assert_eq!(
                        alerts(&tenant).await,
                        before,
                        "đăng xuất thắng không sinh cảnh báo"
                    );
                }
            }
        }
        // Đăng xuất thắng thì token gửi tới là token sống đã đăng xuất: không bao giờ là "dùng lại".
        assert_eq!(alerts(&tenant).await.0, 0);
    })
    .await
    .unwrap();
}

/// Số event (`auth.refresh_token_reused`, `auth.revoked_refresh_token_used`) đã ghi trong khách.
async fn alerts(tenant: &TenantContext) -> (usize, usize) {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let rows: Vec<(String,)> = tenant
        .db()
        .read_latest()
        .sql(
            "SELECT name FROM auth_events WHERE tenant_id = :tenant AND name IN \
             ('auth.refresh_token_reused', 'auth.revoked_refresh_token_used')",
        )
        .all()
        .await
        .unwrap();
    let reused = rows.iter().filter(|(name,)| name == "auth.refresh_token_reused").count();
    (reused, rows.len() - reused)
}

/// Như trên với phát hiện dùng lại: token cũ bị gửi lại trong lúc token mới nhất đang được đổi — cả họ bị thu
/// hồi, kể cả token lượt đổi đó vừa cấp.
#[tokio::test]
async fn dung_lai_dong_thoi_voi_refresh_thu_hoi_ca_token_moi() {
    TestDatabase::run(async |test| {
        let (sessions, _, _, tenant) = setup(test).await;
        for _ in 0..40 {
            let first =
                sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap().tokens();
            let second = sessions.refresh(Some(&tenant), &first.refresh_token).await.unwrap();
            let (thief, in_thief) = (sessions.clone(), tenant.clone());
            let latest = second.refresh_token.clone();
            let refresh =
                tokio::spawn(async move { thief.refresh(Some(&in_thief), &latest).await });
            let (owner, in_owner) = (sessions.clone(), tenant.clone());
            let stale = first.refresh_token.clone();
            let reuse = tokio::spawn(async move { owner.refresh(Some(&in_owner), &stale).await });
            let reused = reuse.await.unwrap().unwrap_err();
            assert_eq!(reused.code(), "auth.refresh_token_reused");
            if let Ok(renewed) = refresh.await.unwrap() {
                let after = sessions.refresh(Some(&tenant), &renewed.refresh_token).await;
                assert!(after.is_err(), "token cấp trong lúc phát hiện dùng lại vẫn dùng được");
            }
        }
    })
    .await
    .unwrap();
}

/// Token của phiên bị kết thúc (không phải đăng xuất bằng chính nó) gửi lại nhiều lần: mỗi lần vẫn 401, nhưng chỉ MỘT
/// event cảnh báo mỗi giờ cho phiên đó — gửi lại liên tục không làm phình bảng event.
#[tokio::test]
async fn gui_lai_token_phien_da_ket_thuc_mot_event_moi_gio() {
    TestDatabase::run(async |test| {
        let (sessions, _, user, tenant) = setup(test).await;
        let tokens =
            sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.unwrap().tokens();
        sessions.revoke_sessions(&tenant, Actor::system(), user.id, None).await.unwrap();
        for _ in 0..5 {
            let refused = sessions.refresh(Some(&tenant), &tokens.refresh_token).await.unwrap_err();
            assert_eq!(refused.code(), "auth.invalid_refresh_token");
        }
        assert_eq!(alerts(&tenant).await, (0, 1));
    })
    .await
    .unwrap();
}
