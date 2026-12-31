//! Từ danh tính nhà cung cấp trả về tới tài khoản: tìm liên kết sẵn có, tự gộp theo email đã xác minh, chủ tài khoản tự
//! liên kết, hay tạo tài khoản mới khi được phép.

use super::*;

impl OidcService {
    pub(super) fn check_domain(
        &self,
        provider: &Provider,
        external: &External,
    ) -> Result<(), Error> {
        let Some(allowed) = provider.allowed_email_domains() else {
            return Ok(());
        };
        let domain = external
            .email
            .as_deref()
            .filter(|_| external.email_verified)
            .and_then(|email| email.rsplit_once('@'))
            .map(|(_, domain)| domain.to_ascii_lowercase());
        let Some(domain) = domain else {
            return Err(email_unverified());
        };
        if allowed.contains(&domain) {
            Ok(())
        } else {
            Err(Error::forbidden(
                "auth.oidc_email_domain_not_allowed",
                "Email addresses at `{domain}` may not sign in with this provider.",
            )
            .with_param("domain", domain))
        }
    }

    /// Tài khoản cho danh tính `external`: liên kết sẵn có, liên kết mới theo email đã xác minh ở
    /// cả hai phía, hay tài khoản mới khi được phép.
    pub(super) async fn resolve_user(
        &self,
        tenant: &TenantContext,
        provider: &Provider,
        external: &External,
    ) -> Result<Uuid, Error> {
        // `provider` đọc trước các lượt gọi mạng tới nơi phát: người bảo lãnh, tên miền hay trạng thái bật có thể vừa đổi.
        if self.providers.latest(tenant, provider.id).await?.as_ref() != Some(provider) {
            return Err(provider_changed());
        }
        self.check_domain(provider, external)?;
        let source = Source::of(provider);
        if let Some(found) = identity::find(tenant, &source, &external.subject).await? {
            self.require_opens(tenant, provider, &found).await?;
            identity::touch(tenant, &source, found.id, external).await?;
            return Ok(found.user_id);
        }
        let realm = provider.realm();
        let existing = match external.email.as_deref() {
            Some(email) => self.users.find_by_email_in(tenant, realm, email).await?,
            None => None,
        };
        match existing {
            Some(user) => {
                // Một trong hai phía chưa xác minh: không gộp (ai đó dựng sẵn tài khoản bằng email
                // của người khác, hay nhà cung cấp cho đặt email tuỳ ý). Phía tài khoản, `email_verified_at` có nghĩa là
                // người giữ hộp thư đang giữ tài khoản: lần xác minh đầu không kèm phiên của chính tài khoản, link đăng
                // nhập, và đặt lại mật khẩu của tài khoản tự đăng ký, đều gỡ mọi cửa vào đặt trước đó
                // (`pending_registration::claim_unverified_in`); đổi email chỉ xác nhận được khi đang đăng nhập tài khoản đó.
                // Nhà cung cấp do người quyền thấp hơn chủ tài khoản cấu hình: không tự gộp
                // — chủ tài khoản đăng nhập rồi tự liên kết.
                if !external.email_verified
                    || user.email_verified_at.is_none()
                    || !self.configurer_covers(tenant, provider, &user).await?
                {
                    return Err(link_required());
                }
                // Tự liên kết là ghi dữ liệu của khách (liên kết mới): khách chỉ đọc thì không, như tạo tài khoản bên
                // dưới. Đăng nhập bằng liên kết đã có vẫn được.
                self.tenants.ensure_writable(tenant)?;
                let linked = self.link_by_email(tenant, &user, provider, external).await?;
                // Role của tài khoản hay quyền của người bảo lãnh có thể vừa đổi giữa lần xét trên và lúc ghi liên kết.
                self.require_opens(tenant, provider, &linked).await?;
                Ok(user.id)
            }
            None => {
                let email = external
                    .email
                    .clone()
                    .filter(|_| external.email_verified)
                    .ok_or_else(email_unverified)?;
                // Đăng nhập vẫn được ở khách chỉ đọc; tạo tài khoản mới thì không. Khách lấy từ `state` (request không
                // nêu khách) không qua chốt của kernel: kiểm ở đây.
                self.tenants.ensure_writable(tenant)?;
                self.signup(tenant, provider, external, realm, email).await
            }
        }
    }

    /// Liên kết `found` mở được tài khoản của nó lúc này không; không thì `auth.oidc_link_required`. Liên kết chủ tự gắn: luôn
    /// được. Liên kết tự gộp (hay tạo cùng tài khoản) chỉ dựa vào lời của nơi phát, nên người bảo lãnh nơi phát phải còn bao
    /// trùm tài khoản LÚC NÀY: tài khoản lên quyền sau khi gộp thì chủ nó đăng nhập cách khác rồi tự liên kết.
    async fn require_opens(
        &self,
        tenant: &TenantContext,
        provider: &Provider,
        found: &Identity,
    ) -> Result<(), Error> {
        if found.by_owner {
            return Ok(());
        }
        let user = self
            .users
            .get_latest(tenant, found.user_id)
            .await?
            .ok_or_else(crate::user::invalid_credentials)?;
        if self.configurer_covers(tenant, provider, &user).await? {
            return Ok(());
        }
        tracing::info!(user_id = %user.id, provider_id = %provider.id, "automatic sign-in link no longer opens the account");
        Err(link_required())
    }

    /// Tự gộp tài khoản `user` với danh tính cùng email, và ghi event. Dưới khoá dòng người dùng (trước dòng nhà cung cấp, thứ
    /// tự khoá chung) tài khoản phải còn, và còn giữ đúng email đã xác minh đó.
    pub(super) async fn link_by_email(
        &self,
        tenant: &TenantContext,
        user: &crate::api::User,
        provider: &Provider,
        external: &External,
    ) -> Result<Identity, Error> {
        use crate::user::entity::UserRow;

        let user_id = user.id;
        let transaction = tenant.db().begin_write().await?;
        let account = transaction.find::<UserRow>().filter(UserRow::ID.eq(user_id)).for_update();
        let account = account.one().await?;
        if account.is_none_or(|row| row.email != user.email || row.email_verified_at.is_none()) {
            transaction.rollback().await?;
            return Err(link_required());
        }
        if let Err(error) = source::hold_as_read(&transaction, provider).await {
            transaction.rollback().await?;
            return Err(error);
        }
        let row =
            identity::insert(&transaction, tenant, user_id, provider.id, external, false).await?;
        self.record_link(&transaction, tenant, user_id, provider, &row, "verified_email").await?;
        transaction.commit().await?;
        tracing::info!(%user_id, provider_id = %provider.id, "sign-in linked by email");
        Ok(row)
    }

    /// Người đang đăng nhập (`principal`) tự liên kết tài khoản của mình, và ghi event. Liên kết là một cửa vào bền, nên dưới
    /// khoá dòng người dùng phiên của họ phải còn sống (đặt lại mật khẩu, khoá tài khoản chen giữa lúc xác thực và lúc ghi đã
    /// kết thúc phiên và gỡ mọi liên kết: không thêm liên kết mới sau đó). `kept`: liên kết tự gộp đã có với danh tính này,
    /// thành liên kết tự gắn.
    pub(super) async fn link_as_owner(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        provider: &Provider,
        external: &External,
        kept: Option<Uuid>,
    ) -> Result<Identity, Error> {
        let user_id = principal.user_id();
        let transaction = tenant.db().begin_write().await?;
        let refused = if !crate::session::lock_grant(&transaction, user_id, None).await? {
            Some(crate::user::user_disabled())
        } else if !crate::session::session_live_in(&transaction, principal).await? {
            Some(crate::token::session_ended())
        } else if crate::pending_registration::is_pending_in(&transaction, user_id).await? {
            // Tài khoản tự đăng ký chưa xác minh email: chưa gắn cửa vào bền nào.
            Some(crate::pending_registration::verify_email_first())
        } else {
            // Chủ tài khoản tự chọn nhà cung cấp: chỉ nơi phát danh tính phải còn đúng.
            Source::of(provider).hold(&transaction).await.err()
        };
        if let Some(error) = refused {
            transaction.rollback().await?;
            return Err(error);
        }
        let claimed = match kept {
            Some(id) => identity::claim(&transaction, user_id, id, external).await?,
            None => None,
        };
        let row = match claimed {
            Some(row) => row,
            None => {
                identity::insert(&transaction, tenant, user_id, provider.id, external, true).await?
            }
        };
        self.record_link(&transaction, tenant, user_id, provider, &row, "user").await?;
        transaction.commit().await?;
        tracing::info!(%user_id, provider_id = %provider.id, "sign-in linked by the account owner");
        Ok(row)
    }

    async fn record_link(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        user_id: Uuid,
        provider: &Provider,
        row: &Identity,
        reason: &str,
    ) -> Result<(), Error> {
        let event = events::IdentityLinked {
            after: events::LinkedIdentity {
                identity_id: row.id,
                provider_id: provider.id,
                provider: provider.slug.clone(),
                reason: reason.to_owned(),
            },
        };
        let subject = events::user_subject(user_id);
        self.outbox.record(transaction, tenant, Actor::user(user_id), subject, &event).await
    }

    /// Tài khoản mới cho danh tính chưa ai có (email đã xác minh).
    async fn signup(
        &self,
        tenant: &TenantContext,
        provider: &Provider,
        external: &External,
        realm: Realm,
        email: String,
    ) -> Result<Uuid, Error> {
        let open = match realm {
            Realm::EndUser => {
                crate::settings::enabled(
                    self.orgs.as_ref(),
                    tenant,
                    &crate::settings::END_USER_REGISTRATION,
                )
                .await?
            }
            // Role mặc định nghĩa là quản trị khách chủ động mở cửa cho người của nhà cung cấp
            // này (vd nhân viên trong Entra của công ty) dù đăng ký công khai đóng.
            Realm::Staff => {
                provider.default_role_id.is_some()
                    || crate::settings::enabled_or(
                        self.orgs.as_ref(),
                        tenant,
                        &crate::settings::STAFF_REGISTRATION,
                        self.self_registration,
                    )
                    .await?
            }
        };
        if !provider.allow_signup || !open {
            return Err(Error::forbidden(
                "auth.oidc_signup_closed",
                "There is no account for this sign-in, and creating one yourself is not allowed.",
            ));
        }
        // Role mặc định: kiểm lại người cấu hình LÚC DÙNG, như người mời khi nhận lời mời — còn tồn
        // tại, còn hoạt động, còn `auth.oidc.manage` và hiện tại tự trao được role đó ở nút đó. Không
        // đạt (kể cả nhà cung cấp chưa có người cấu hình) thì không tạo tài khoản.
        if realm == Realm::Staff && provider.default_role_id.is_some() {
            self.require_configurer_grants_default(tenant, provider).await?;
        }
        // Nhà cung cấp hay để `name` = email: tên hiển thị không che, nên không bao giờ là email đầy đủ.
        let name: String =
            crate::user::display_name(external.name.as_deref(), &email).chars().take(100).collect();
        let input = NewUser { email: email.clone(), name, password: None };
        let user = match realm {
            Realm::EndUser => self.users.create_end_user(tenant, Actor::system(), input).await?,
            Realm::Staff => self.users.create(tenant, Actor::system(), input).await?,
        };
        let role = provider.default_role_id;
        let reference = crate::role::member_reference(user.id);
        let limit = &crate::role::MEMBERS_LIMIT;
        // Hạn mức số nhân sự: giữ chỗ ngoài transaction, lỗi thì trả lại.
        let reserved = match role {
            Some(_) => self.entitlements.reserve(tenant.id(), limit, 1, &reference).await,
            None => Ok(()),
        };
        let linked = match reserved {
            Ok(()) => self.finish_signup(tenant, user.id, provider, external, &email).await,
            Err(error) => Err(error),
        };
        if role.is_some() {
            match &linked {
                Ok(()) => self.entitlements.confirm(tenant.id(), limit, &reference).await?,
                Err(_) => {
                    // Trả chỗ lỗi thì chỉ ghi log: vẫn phải xoá tài khoản dở dang và trả LỖI GỐC (vd
                    // `limit_exceeded`); chỗ không ai xác nhận tự hết hạn.
                    if let Err(error) =
                        self.entitlements.release(tenant.id(), limit, &reference).await
                    {
                        tracing::warn!(user_id = %user.id, %error, "could not release a staff seat");
                    }
                }
            }
        }
        if let Err(error) = linked {
            // Tài khoản đã tạo (transaction riêng) mà chưa có liên kết hay role: xoá để không để lại
            // tài khoản mồ côi không ai đăng nhập được (lần đăng nhập sau tạo lại từ đầu).
            if let Err(cleanup) = self.users.delete(tenant, Actor::system(), user.id).await {
                tracing::warn!(user_id = %user.id, error = %cleanup, "could not remove a half-created account");
            }
            return Err(error);
        }
        tracing::info!(user_id = %user.id, provider_id = %provider.id, "account created by sign-in provider");
        Ok(user.id)
    }

    async fn finish_signup(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        provider: &Provider,
        external: &External,
        email: &str,
    ) -> Result<(), Error> {
        let now = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        // Nhà cung cấp đã xác minh email: tài khoản mới mang email đã xác minh.
        self.users.apply_verified_email(&transaction, user_id, email, now).await?;
        source::hold_as_read(&transaction, provider).await?;
        let row =
            identity::insert(&transaction, tenant, user_id, provider.id, external, false).await?;
        if let Some(role) = provider.default_role_id {
            let org = provider
                .default_org_id
                .unwrap_or_else(|| autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid());
            // Kiểm ở `signup` chạy ngoài transaction: nút có thể vừa ngừng hoạt động.
            if let Err(error) =
                self.providers.require_default_unit_active(&transaction, tenant, provider).await
            {
                transaction.rollback().await?;
                return Err(if error.code() == "org_frozen" {
                    configurer::default_role_unavailable()
                } else {
                    error
                });
            }
            let roles = std::collections::BTreeSet::from([role]);
            crate::role::add_roles(&transaction, tenant, user_id, org, &roles).await?;
        }
        self.record_link(&transaction, tenant, user_id, provider, &row, "signup").await?;
        transaction.commit().await?;
        Ok(())
    }
}

/// Tài khoản có rồi, nhưng nhà cung cấp chưa được tự mở nó.
fn link_required() -> Error {
    Error::conflict(
        "auth.oidc_link_required",
        "This sign-in cannot open the account with this email by itself. Sign in another way, then link \
         this provider from your account settings; if you have no other way, ask an administrator to confirm the provider.",
    )
}

fn email_unverified() -> Error {
    Error::forbidden(
        "auth.oidc_email_unverified",
        "The sign-in provider has not verified your email, so it cannot be used to sign in.",
    )
}
