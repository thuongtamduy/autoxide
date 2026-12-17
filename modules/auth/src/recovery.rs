//! Việc của người vận hành máy chủ, qua CLI (trait [`AccountRecovery`]).

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;

use autoxide_kernel::access::Realm;

use crate::api::{AccountRecovery, NewAccount, User};
use crate::mfa::MfaService;
use crate::passkey::PasskeyService;
use crate::user::UserService;

pub(crate) struct OperatorRecovery {
    pub users: Arc<UserService>,
    pub mfa: Arc<MfaService>,
    pub passkeys: Arc<PasskeyService>,
}

impl OperatorRecovery {
    async fn account(&self, tenant: &TenantContext, email: &str) -> Result<User, Error> {
        self.users.find_by_email(tenant, email).await?.ok_or_else(|| {
            Error::not_found(
                "auth.account_not_found",
                "There is no account with the email {email}.",
            )
            .with_param("email", email.trim())
        })
    }
}

#[autoxide_kernel::async_trait]
impl AccountRecovery for OperatorRecovery {
    async fn reset_mfa(&self, tenant: &TenantContext, email: &str) -> Result<User, Error> {
        let user = self.account(tenant, email).await?;
        // Người vận hành máy chủ, tức "hệ thống"; event ghi `by_administrator`.
        self.mfa.reset(tenant, Actor::system(), user.id).await?;
        tracing::info!(user_id = %user.id, "two-step sign-in turned off by the server operator");
        Ok(user)
    }

    async fn remove_passkeys(
        &self,
        tenant: &TenantContext,
        email: &str,
    ) -> Result<(User, u64), Error> {
        let user = self.account(tenant, email).await?;
        let removed = self.passkeys.remove_all_for(tenant, Actor::system(), user.id).await?;
        Ok((user, removed))
    }

    async fn create_with_totp(
        &self,
        tenant: &TenantContext,
        account: NewAccount,
        secret: &str,
    ) -> Result<User, Error> {
        // Kiểm, hash mật khẩu và mã hoá secret NGOÀI transaction ghi (chậm, có thể đọc khoá gốc); lỗi đầu vào báo
        // trước khi ghi gì.
        let input = crate::user::NewUser {
            email: account.email,
            name: account.name,
            password: account.password,
        };
        let prepared = self.users.prepare_new(tenant, input, Realm::Staff).await?;
        let sealed = self.mfa.seal_operator_secret(tenant, secret).await?;
        // MỘT transaction: tài khoản và TOTP cùng có hay cùng không — lỗi giữa chừng không để lại quản trị viên thiếu
        // TOTP (lần khởi động sau thấy "đã có quản trị viên" và không làm gì nữa).
        let actor = Actor::system();
        let transaction = tenant.db().begin_write().await?;
        let user =
            self.users.insert_new_in(&transaction, tenant, actor, prepared, account.admin).await?;
        self.mfa.turn_on_sealed_in(&transaction, tenant, actor, user.id, sealed).await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user.id, "created an account with two-step sign-in on");
        Ok(user)
    }
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::time::Timestamp;
    use autoxide_testkit::TestDatabase;

    use super::*;
    use crate::api::{Accounts, NewAccount};

    #[tokio::test]
    async fn nguoi_van_hanh_go_mfa_va_passkey_theo_email() {
        TestDatabase::run(async |test| {
            let services = crate::testing::services(test).await;
            let tenant = services.tenant.clone();
            let account = NewAccount {
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
                password: None,
                admin: true,
            };
            let ada =
                Accounts::create(services.users.as_ref(), &services.tenant, account).await.unwrap();
            let setup = services.mfa.start_totp(&tenant, ada.id, "ada@example.com").await.unwrap();
            let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
            let code = crate::mfa::service::tests::code_at(&setup.secret, now);
            services.mfa.confirm_totp(&tenant, ada.id, &code, None).await.unwrap();
            assert!(services.mfa.status(&tenant, ada.id).await.unwrap().totp_enabled);

            let recovery = OperatorRecovery {
                users: services.users.clone(),
                mfa: services.mfa.clone(),
                passkeys: services.passkeys.clone(),
            };
            assert_eq!(
                recovery.reset_mfa(&services.tenant, " ADA@example.com ").await.unwrap().id,
                ada.id
            );
            assert!(!services.mfa.status(&tenant, ada.id).await.unwrap().totp_enabled);
            let missing =
                recovery.reset_mfa(&services.tenant, "ghost@example.com").await.unwrap_err();
            assert_eq!(missing.code(), "auth.account_not_found");

            // Gỡ passkey.
            let pass = "correct horse battery staple";
            services
                .users
                .set_initial_password(&tenant, Actor::system(), ada.id, pass.to_owned())
                .await
                .unwrap();
            let mut device = crate::passkey::testing::SoftAuthenticator::new(4);
            let ceremony =
                services.passkeys.start_registration(&tenant, ada.id, pass).await.unwrap();
            let credential = device.register(&ceremony.options);
            services
                .passkeys
                .finish_registration(&tenant, ada.id, ceremony.id, "Phone", &credential)
                .await
                .unwrap();
            let (user, removed) =
                recovery.remove_passkeys(&services.tenant, "ada@example.com").await.unwrap();
            assert_eq!((user.id, removed), (ada.id, 1));
            assert_eq!(
                recovery.remove_passkeys(&services.tenant, "ada@example.com").await.unwrap().1,
                0
            );
            let missing =
                recovery.remove_passkeys(&services.tenant, "ghost@example.com").await.unwrap_err();
            assert_eq!(missing.code(), "auth.account_not_found");
        })
        .await
        .unwrap();
    }

    /// Người vận hành tạo tài khoản với TOTP bật sẵn bằng secret họ trao (vd quản trị viên của `autoxide demo`):
    /// đăng nhập bằng mật khẩu rồi hỏi mã, mã từ secret đó mở phiên. Secret hỏng / ngắn, email đã có: không tạo gì
    /// (tài khoản và TOTP trong cùng một transaction).
    #[tokio::test]
    async fn nguoi_van_hanh_tao_tai_khoan_kem_totp_nguyen_tu() {
        TestDatabase::run(async |test| {
            let services = crate::testing::services(test).await;
            let tenant = services.tenant.clone();
            let pass = "correct horse battery staple";
            let account = || {
                NewAccount::new("boss@example.com", "Boss")
                    .password(Some(pass.to_owned()))
                    .admin(true)
            };
            let recovery = OperatorRecovery {
                users: services.users.clone(),
                mfa: services.mfa.clone(),
                passkeys: services.passkeys.clone(),
            };
            for bad in ["JBSWY3DP", "not base32!!"] {
                let refused = recovery.create_with_totp(&tenant, account(), bad).await.unwrap_err();
                assert_eq!(refused.code(), "validation_failed");
                let none = services.users.find_by_email(&tenant, "boss@example.com").await.unwrap();
                assert!(none.is_none(), "a refused secret creates no account");
            }
            let secret = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
            let boss = recovery.create_with_totp(&tenant, account(), secret).await.unwrap();
            assert!(services.mfa.status(&tenant, boss.id).await.unwrap().totp_enabled);
            // Email đã có: lỗi, không tạo gì thêm.
            let taken = recovery.create_with_totp(&tenant, account(), secret).await.unwrap_err();
            assert_eq!(taken.code(), "auth.email_taken");

            let outcome = services.sessions.login(&tenant, "boss@example.com", pass, None).await;
            let crate::session::LoginOutcome::MfaRequired { mfa_token, .. } = outcome.unwrap()
            else {
                panic!("expected an MFA challenge");
            };
            let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
            let code = crate::mfa::service::tests::code_at(secret, now);
            let signed_in = services.sessions.complete_mfa(Some(&tenant), &mfa_token, &code, None);
            assert!(signed_in.await.is_ok());
        })
        .await
        .unwrap();
    }

    /// Bật TOTP bằng secret cho tài khoản có sẵn: phiên đang mở kết thúc (như `confirm_totp`); đã bật thì từ chối.
    #[tokio::test]
    async fn bat_totp_bang_secret_ket_thuc_phien_dang_mo() {
        TestDatabase::run(async |test| {
            let services = crate::testing::services(test).await;
            let tenant = services.tenant.clone();
            let account = NewAccount::new("boss@example.com", "Boss")
                .password(Some("correct horse battery staple".to_owned()))
                .admin(true);
            let boss = Accounts::create(services.users.as_ref(), &tenant, account).await.unwrap();
            let open =
                services.sessions.open_session(&tenant, boss.id, "password", None).await.unwrap();
            let secret = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
            services
                .mfa
                .turn_on_with_secret(&tenant, Actor::system(), boss.id, secret)
                .await
                .unwrap();
            let ended = services.sessions.refresh(Some(&tenant), &open.refresh_token).await;
            assert!(
                ended.unwrap_err().code().starts_with("auth."),
                "the session opened before is ended"
            );
            let again =
                services.mfa.turn_on_with_secret(&tenant, Actor::system(), boss.id, secret).await;
            assert_eq!(again.unwrap_err().code(), "auth.mfa_already_enabled");
        })
        .await
        .unwrap();
    }
}
