//! Quyền của việc chạy thay người dùng ngoài request (`Authenticator::principal_of` / `acting_principal_of`: job nền,
//! luật tự động) đọc bản vừa commit, không đọc bản sao có thể trễ: khoá tài khoản hay gỡ role ngay trước lần chạy có
//! hiệu lực ở chính lần chạy đó, cả gỡ MFA khi role đòi MFA. Bản đọc của app bị đóng băng (`freeze_reads`) như bản sao
//! ngừng sao chép; chạy trên cả SQLite và Postgres.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_testkit::TestDatabase;

use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app};
use crate::mfa::entity::TotpRow;
use crate::role::entity::UserRoleRow;
use crate::user::entity::UserRow;

#[tokio::test]
async fn viec_chay_nen_thay_khoa_va_go_role_ngay_ca_khi_ban_doc_tre() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let account = |email: &str| NewAccount {
            email: email.to_owned(),
            name: email.to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        let users = services.users.as_ref();
        let ada =
            Accounts::create(users, &services.tenant, account("root@example.com")).await.unwrap();
        let bob =
            Accounts::create(users, &services.tenant, account("bob@example.com")).await.unwrap();
        // Cara: chỉ có role đòi MFA, đã bật TOTP — có permission của role tới khi gỡ MFA.
        let cara = Accounts::create(
            users,
            &services.tenant,
            NewAccount { admin: false, ..account("cara@example.com") },
        )
        .await
        .unwrap();
        let role = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: true,
            name: "treasurer".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let system = autoxide_kernel::event::Actor::system();
        let role = services.roles.create(&services.tenant, system, role).await.unwrap();
        services
            .roles
            .set_user_roles(&services.tenant, system, cara.id, vec![role.id])
            .await
            .unwrap();
        let setup = services.mfa.start_totp(&services.tenant, cara.id, &cara.email).await.unwrap();
        let now = u64::try_from(autoxide_kernel::time::Timestamp::now().as_unix_seconds()).unwrap();
        let code = crate::mfa::service::tests::code_at(&setup.secret, now);
        services.mfa.confirm_totp(&services.tenant, cara.id, &code, None).await.unwrap();
        // Khách của app: đọc qua database của app, cái bị đóng băng bên dưới.
        let tenant = app.default_tenant();
        let authenticator = app.modules().api::<dyn Authenticator>().unwrap();
        assert!(authenticator.principal_of(&tenant, ada.id).await.unwrap().is_some());
        assert!(
            authenticator
                .principal_of(&tenant, bob.id)
                .await
                .unwrap()
                .unwrap()
                .allows("auth.users.read")
        );

        let cara_before = authenticator.principal_of(&tenant, cara.id).await.unwrap().unwrap();
        assert!(
            cara_before.allows("auth.users.read"),
            "đã bật MFA: có permission của role đòi MFA"
        );

        test.freeze_reads(app.database()).await.unwrap();
        // Ghi sau khi đóng băng: bản đọc (`read()`) không thấy, bản vừa commit thấy.
        crate::user::entity_for_tests::disable(&services.tenant, ada.id).await;
        let write = services.tenant.db().begin_write().await.unwrap();
        write.delete::<UserRoleRow>().filter(UserRoleRow::USER_ID.eq(bob.id)).exec().await.unwrap();
        write.delete::<TotpRow>().filter(TotpRow::USER_ID.eq(cara.id)).exec().await.unwrap();
        write.commit().await.unwrap();
        // Bản đọc đúng là trễ: `read()` còn thấy Ada đang hoạt động.
        let read = tenant.db().read();
        let stale = read.find::<UserRow>().filter(UserRow::ID.eq(ada.id)).one().await.unwrap();
        assert!(stale.unwrap().disabled_at.is_none(), "bản đọc phải còn là bản trước khi khoá");

        assert!(
            authenticator.principal_of(&tenant, ada.id).await.unwrap().is_none(),
            "tài khoản vừa khoá: job không được chạy bằng quyền của nó"
        );
        assert!(authenticator.acting_principal_of(&tenant, ada.id).await.unwrap().is_none());
        let bob_now = authenticator.principal_of(&tenant, bob.id).await.unwrap().unwrap();
        assert!(!bob_now.allows("auth.users.read"), "role vừa gỡ: hết quyền ngay");
        let bob_acting = authenticator.acting_principal_of(&tenant, bob.id).await.unwrap().unwrap();
        assert!(!bob_acting.allows("auth.users.read"));
        let cara_now = authenticator.principal_of(&tenant, cara.id).await.unwrap().unwrap();
        assert!(!cara_now.allows("auth.users.read"), "MFA vừa gỡ: role đòi MFA hết hiệu lực ngay");
    })
    .await
    .unwrap();
}

/// `Authenticator::session_active`: việc nền bắt đầu từ một phiên (nhập hàng loạt, thư gửi thay) dừng khi phiên đó bị
/// kết thúc — đăng xuất, "đăng xuất mọi nơi" (kể cả qua đổi mật khẩu); phiên chỉ HẾT HẠN vẫn tính là còn (việc chạy tiếp
/// khi người đó không làm gì). Đọc bản vừa commit (bản đọc của app bị đóng băng).
#[tokio::test]
async fn viec_nen_dung_khi_phien_bi_dang_xuat_khong_dung_khi_het_han() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = app.default_tenant();
        let account = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        let ada =
            Accounts::create(services.users.as_ref(), &services.tenant, account).await.unwrap();
        let sessions = &services.sessions;
        let signed_out = sessions.open_session(&tenant, ada.id, "password", None).await.unwrap();
        let expiring = sessions.open_session(&tenant, ada.id, "password", None).await.unwrap();
        let revoked = sessions.open_session(&tenant, ada.id, "password", None).await.unwrap();
        let authenticator = app.modules().api::<dyn Authenticator>().unwrap();
        for open in [&signed_out, &expiring, &revoked] {
            assert!(authenticator.session_active(&tenant, ada.id, open.session_id).await.unwrap());
        }
        // Phiên của người khác (hay ID bịa): không còn.
        let stranger = uuid::Uuid::now_v7();
        assert!(
            !authenticator.session_active(&tenant, stranger, signed_out.session_id).await.unwrap()
        );

        test.freeze_reads(app.database()).await.unwrap();
        sessions.logout(Some(&tenant), &signed_out.refresh_token).await.unwrap();
        crate::testing::write_sql(
            &services.database,
            &format!(
                "UPDATE auth_refresh_token SET expires_at = created_at WHERE family_id = '{}'",
                expiring.session_id
            ),
        )
        .await;
        sessions.revoke_session(&tenant, ada.id, revoked.session_id).await.unwrap();

        assert!(
            !authenticator.session_active(&tenant, ada.id, signed_out.session_id).await.unwrap()
        );
        assert!(!authenticator.session_active(&tenant, ada.id, revoked.session_id).await.unwrap());
        assert!(
            authenticator.session_active(&tenant, ada.id, expiring.session_id).await.unwrap(),
            "hết hạn không phải bị kết thúc"
        );
    })
    .await
    .unwrap();
}

/// Job dọn không làm phiên chỉ hết hạn "biến mất" ngay: token hết hạn giữ thêm vài ngày, việc nền vẫn chạy; hết hạn quá
/// `KEEP_EXPIRED_SESSION_DAYS` thì dọn và việc dừng; phiên đã thu hồi vẫn là kết thúc.
#[tokio::test]
async fn job_don_khong_xoa_ngay_phien_chi_het_han() {
    use autoxide_kernel::job::{JobContext, JobHandler as _};
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = app.default_tenant();
        let account = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        let ada =
            Accounts::create(services.users.as_ref(), &services.tenant, account).await.unwrap();
        let recent =
            services.sessions.open_session(&tenant, ada.id, "password", None).await.unwrap();
        let old = services.sessions.open_session(&tenant, ada.id, "password", None).await.unwrap();
        let now = autoxide_kernel::time::Timestamp::now();
        let write = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
        for (family, at) in [
            (recent.session_id, now - autoxide_kernel::time::Duration::from_hours(2)),
            (old.session_id, now - autoxide_kernel::time::Duration::from_days(8)),
        ] {
            write
                .update::<crate::session::entity::RefreshTokenRow>()
                .set(crate::session::entity::RefreshTokenRow::EXPIRES_AT, at)
                .filter(crate::session::entity::RefreshTokenRow::FAMILY_ID.eq(family))
                .exec()
                .await
                .unwrap();
        }
        write.commit().await.unwrap();
        let context = JobContext::for_database(
            services.database.clone(),
            crate::cleanup::KIND,
            serde_json::Value::Null,
            1,
        )
        .declared_by(&crate::testing::manifest());
        crate::cleanup::Cleanup { spam: None, signups: None }.run(&context).await.unwrap();

        let authenticator = app.modules().api::<dyn Authenticator>().unwrap();
        assert!(authenticator.session_active(&tenant, ada.id, recent.session_id).await.unwrap());
        assert!(!authenticator.session_active(&tenant, ada.id, old.session_id).await.unwrap());
    })
    .await
    .unwrap();
}
