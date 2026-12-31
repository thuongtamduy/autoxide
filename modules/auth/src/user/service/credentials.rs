//! Mật khẩu: kiểm khi đăng nhập (hash lại hash cũ), đặt, khôi phục, mật khẩu đầu tiên.

use super::*;

impl UserService {
    /// Kiểm email và mật khẩu; đúng thì trả người dùng.
    ///
    /// Email không tồn tại và mật khẩu sai trả CÙNG một lỗi, sau CÙNG một khoảng
    /// thời gian: không ai dò được email nào đã đăng ký. Hash lưu theo tham số cũ
    /// được hash lại theo tham số hiện hành.
    #[cfg(test)]
    pub(crate) async fn check_credentials(
        &self,
        tenant: &TenantContext,
        email: &str,
        password: &str,
    ) -> Result<User, Error> {
        self.verify_credentials(tenant, email, password).await.map(|(user, _)| user)
    }

    /// Như [`check_credentials`](Self::check_credentials), kèm hash mật khẩu đang lưu lúc
    /// kiểm (hash mới nếu vừa hash lại). Bên cấp phiên / API key đưa hash này vào
    /// [`SessionService::lock_grant`]: mật khẩu đổi giữa lúc kiểm và lúc cấp thì không cấp.
    #[cfg(test)]
    pub(crate) async fn verify_credentials(
        &self,
        tenant: &TenantContext,
        email: &str,
        password: &str,
    ) -> Result<(User, String), Error> {
        self.verify_credentials_in(tenant, Realm::Staff, email, password).await
    }

    /// Như [`verify_credentials`](Self::verify_credentials), cho tài khoản `realm`.
    pub(crate) async fn verify_credentials_in(
        &self,
        tenant: &TenantContext,
        realm: Realm,
        email: &str,
        password: &str,
    ) -> Result<(User, String), Error> {
        if password.chars().count() > password::MAX_LENGTH {
            return Err(invalid_credentials());
        }
        let email = autoxide_kernel::unstable::email::normalize(email);
        // Email rỗng không phải khoá của tài khoản nào: mọi tài khoản dịch vụ mang email rỗng (index unique bỏ qua
        // nó), nên tra theo nó ra một tài khoản bất kỳ. Vẫn kiểm với hash giả bên dưới, cùng thời gian.
        let row = if email.is_empty() {
            None
        } else {
            tenant
                .db()
                .read()
                .find::<UserRow>()
                .filter(UserRow::REALM.eq(entity::realm_str(realm).to_owned()))
                .filter(UserRow::EMAIL.eq(email))
                .one()
                .await?
        };
        self.verify_row(tenant, row, password).await
    }

    /// Kiểm mật khẩu `password` của chính tài khoản `id` (mật khẩu hiện tại trước thao tác nhạy cảm): tra theo ID của
    /// người đang đăng nhập, không theo email.
    pub(crate) async fn verify_password_of(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        password: &str,
    ) -> Result<(User, String), Error> {
        if password.chars().count() > password::MAX_LENGTH {
            return Err(invalid_credentials());
        }
        // Bản mới nhất, không bản sao có thể trễ: mật khẩu cũ vừa bị đổi không được nhận lại (xác nhận lại, tạo API key…).
        let read = tenant.db().read_latest();
        let row = read.find::<UserRow>().filter(UserRow::ID.eq(id)).one().await?;
        self.verify_row(tenant, row, password).await
    }

    /// Kiểm `password` với hash của `row` (không có dòng: hash giả, cùng thời gian, cùng lỗi).
    async fn verify_row(
        &self,
        tenant: &TenantContext,
        row: Option<UserRow>,
        password: &str,
    ) -> Result<(User, String), Error> {
        let stored = row.as_ref().and_then(|row| row.password_hash.clone());
        let verification = self.passwords.verify(password.to_owned(), stored.clone()).await?;

        let (row, rehash) = match (row, verification) {
            (Some(row), Verification::Valid { rehash }) => (row, rehash),
            _ => return Err(invalid_credentials()),
        };
        // Tài khoản bị khoá: CÙNG lỗi với mật khẩu sai (mật khẩu vẫn đã kiểm ở trên, cùng thời gian) — lỗi riêng cho
        // mật khẩu đúng thì người đoán biết lần nào đoán trúng dù tài khoản đang khoá.
        if row.disabled_at.is_some() {
            return Err(invalid_credentials());
        }
        let Some(mut current) = stored else { return Err(invalid_credentials()) };
        if rehash
            && let Some(upgraded) = self.upgrade_hash(tenant, row.id, &current, password).await
        {
            current = upgraded;
        }
        Ok((row.into(), current))
    }

    /// Hash lại mật khẩu theo tham số hiện hành. Hỏng thì chỉ ghi log: người dùng
    /// đã đăng nhập đúng, lần sau thử lại.
    /// Trả hash mới khi đã thay; `None` khi giữ hash cũ.
    pub(super) async fn upgrade_hash(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        stored: &str,
        password: &str,
    ) -> Option<String> {
        let result = async {
            let hash = self.passwords.hash(password.to_owned()).await?;
            // Chỉ thay nếu hash vẫn là hash vừa kiểm: không đè mật khẩu vừa được
            // đổi bởi một request khác.
            let transaction = tenant.db().begin_write().await?;
            let updated = transaction
                .update::<UserRow>()
                .set(UserRow::PASSWORD_HASH, Some(hash.clone()))
                .filter(UserRow::ID.eq(id))
                .filter(UserRow::PASSWORD_HASH.eq(Some(stored.to_owned())))
                .exec()
                .await?;
            transaction.commit().await?;
            Ok::<_, Error>((updated == 1).then_some(hash))
        }
        .await;
        match result {
            Ok(upgraded) => upgraded,
            Err(error) => {
                tracing::warn!(user_id = %id, error = %error, "cannot upgrade the password hash");
                None
            }
        }
    }

    /// Đặt mật khẩu mới cho người dùng `id`.
    #[cfg(test)]
    pub(crate) async fn set_password(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
        password: String,
    ) -> Result<(), Error> {
        self.write_password(tenant, actor, id, "password", password, PasswordWrite::Change).await
    }

    /// Như khi chủ tài khoản lấy lại tài khoản bằng mail đặt lại mật khẩu (`reset::PasswordResets::confirm` ghi
    /// cùng transaction với việc dùng token): đặt mật khẩu mới, xoá mọi passkey, API key, token đang chờ.
    #[cfg(test)]
    pub(crate) async fn recover_password(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
        password: String,
    ) -> Result<(), Error> {
        self.write_password(tenant, actor, id, "password", password, PasswordWrite::Recovery).await
    }

    /// Quản trị viên đặt mật khẩu cho tài khoản tạo không kèm mật khẩu. Tài khoản đã
    /// có mật khẩu thì từ chối (`auth.password_already_set`): người giữ quyền quản lý
    /// người dùng không được chiếm tài khoản của người khác bằng cách đổi mật khẩu của họ.
    pub(crate) async fn set_initial_password<'a>(
        &self,
        tenant: &TenantContext,
        by: impl Into<By<'a>>,
        id: Uuid,
        password: String,
    ) -> Result<(), Error> {
        self.write_password(tenant, by, id, "password", password, PasswordWrite::Initial).await
    }

    /// Lỗi của trường `field` nếu `password` không đạt luật của khách `tenant` (độ dài tối thiểu theo
    /// `auth.password_min_length`, danh sách phổ biến, chữ theo ngữ cảnh của `owner`).
    pub(crate) async fn password_problem(
        &self,
        tenant: &TenantContext,
        field: &str,
        password: &str,
        owner: PasswordOwner<'_>,
    ) -> Result<Option<autoxide_kernel::error::FieldError>, Error> {
        let account;
        let context: Vec<&str> = match owner {
            PasswordOwner::New { email, name } => vec![email, name],
            PasswordOwner::Account(id) => {
                // Bản mới nhất: email vừa đổi cũng tính.
                account = self.get_latest(tenant, id).await?;
                account
                    .as_ref()
                    .map_or_else(Vec::new, |user| vec![user.email.as_str(), user.name.as_str()])
            }
        };
        self.passwords.problem(tenant, field, password, &context).await
    }

    /// Hash và lưu mật khẩu. `field`: tên trường báo trong lỗi luật mật khẩu.
    /// [`PasswordWrite::Initial`]: chỉ ghi khi tài khoản chưa có mật khẩu — kiểm ngay trong câu
    /// `UPDATE` nên hai request đồng thời không cùng ghi được.
    ///
    /// Cùng transaction với việc đổi mật khẩu, mọi thứ đã mở bằng mật khẩu cũ hết dùng được:
    /// phiên đăng nhập, quyền đã cấp cho client OAuth / MCP, mọi token đang chờ ([`super::revoke_pending_in`]).
    pub(crate) async fn write_password<'a>(
        &self,
        tenant: &TenantContext,
        by: impl Into<By<'a>>,
        id: Uuid,
        field: &str,
        password: String,
        mode: PasswordWrite,
    ) -> Result<(), Error> {
        self.write_password_if(tenant, by, id, field, password, mode, None).await
    }

    /// Như [`write_password`](Self::write_password); `current`: hash mật khẩu bên gọi vừa kiểm — chỉ ghi khi mật khẩu
    /// đang lưu VẪN là nó (so ngay trong câu `UPDATE`), không thì `auth.wrong_password`. Lần đổi / đặt lại mật khẩu
    /// khác commit giữa lúc kiểm và lúc ghi thì lần này không đè lên được bằng mật khẩu cũ đã kiểm.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn write_password_if<'a>(
        &self,
        tenant: &TenantContext,
        by: impl Into<By<'a>>,
        id: Uuid,
        field: &str,
        password: String,
        mode: PasswordWrite,
        current: Option<&str>,
    ) -> Result<(), Error> {
        let by = by.into();
        let actor = by.actor();
        let hash = self.new_password_hash(tenant, id, field, password).await?;
        let transaction = tenant.db().begin_write().await?;
        by.recheck(&transaction, tenant, id).await?;
        if !self.apply_password_in(&transaction, tenant, actor, id, hash, mode, current).await? {
            transaction.rollback().await?;
            if current.is_some() {
                // Khoá giữa lúc kiểm và lúc ghi: báo đúng lý do; không thì mật khẩu vừa bị đổi.
                let latest = tenant.db().read_latest();
                let row = latest.find::<UserRow>().filter(UserRow::ID.eq(id)).one().await?;
                if row.is_some_and(|row| row.disabled_at.is_some()) {
                    return Err(user_disabled());
                }
                return Err(wrong_password());
            }
            let found = self.get(tenant, id).await?;
            if found.as_ref().is_some_and(|user| user.service_account) {
                return Err(super::not_a_person(id));
            }
            if mode == PasswordWrite::Initial && found.is_some() {
                return Err(password_already_set());
            }
            return Err(user_not_found(id));
        }
        transaction.commit().await?;
        tracing::info!(user_id = %id, "password changed");
        Ok(())
    }

    /// Kiểm luật mật khẩu của khách (lỗi ở trường `field`) rồi hash `password` — làm NGOÀI transaction ghi.
    pub(crate) async fn new_password_hash(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        field: &str,
        password: String,
    ) -> Result<String, Error> {
        let owner = PasswordOwner::Account(id);
        if let Some(problem) = self.password_problem(tenant, field, &password, owner).await? {
            return Err(Error::validation(vec![problem]));
        }
        self.passwords.hash(password).await
    }

    /// Lưu `hash` làm mật khẩu của `id` trong `transaction` của bên gọi, cùng mọi việc thu hồi đi kèm. `false` (không
    /// đổi gì) khi không có tài khoản, khi `Initial` mà đã có mật khẩu, hay khi `current` không còn là mật khẩu đang
    /// lưu — bên gọi rollback.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn apply_password_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
        hash: String,
        mode: PasswordWrite,
        current: Option<&str>,
    ) -> Result<bool, Error> {
        // Đổi mật khẩu và thu hồi mọi phiên đăng nhập trong CÙNG một transaction: kẻ
        // giữ mật khẩu cũ (hay refresh token cũ) mất quyền ngay khi mật khẩu đổi.
        let mut update = transaction
            .update::<UserRow>()
            .set(UserRow::PASSWORD_HASH, Some(hash))
            .set(UserRow::UPDATED_AT, Timestamp::now())
            .filter(UserRow::ID.eq(id))
            // Tài khoản dịch vụ không bao giờ có mật khẩu, theo mọi đường (đặt lần đầu, đặt lại, tự đổi).
            .filter(UserRow::KIND.eq(super::entity::PERSON.to_owned()));
        if mode == PasswordWrite::Initial {
            update = update.filter(UserRow::PASSWORD_HASH.is_null());
        }
        if let Some(current) = current {
            // Tự đổi: tài khoản bị khoá sau lúc kiểm mật khẩu thì không đổi (mở khoá lại không mang mật khẩu mới đó).
            update = update
                .filter(UserRow::PASSWORD_HASH.eq(Some(current.to_owned())))
                .filter(UserRow::DISABLED_AT.is_null());
        }
        if update.exec().await? == 0 {
            return Ok(false);
        }
        // Lần ghi gỡ passkey (bên dưới): dòng người dùng đã khoá ở câu trên, và xét `passkey_required_on` sau khi khoá role
        // toàn quyền, như `lock_out_in`.
        let revokes_factor =
            matches!(mode, PasswordWrite::Recovery | PasswordWrite::ChangeRevokingAll);
        let all_staff = revokes_factor && self.mfa_policy().all_staff(tenant).await?;
        let admins = if revokes_factor {
            Some(AdminsBefore::before_losing_factor(transaction, id).await?)
        } else {
            None
        };
        SessionService::revoke_user(transaction, id).await?;
        // Mọi token đang chờ (đặt lại mật khẩu, link đăng nhập, xác nhận lại, lượt chờ mã MFA…): phát trước lần đổi
        // này, không còn hiệu lực sau nó — ở MỌI chế độ, kể cả tự đổi mật khẩu.
        super::revoke_pending_in(transaction, tenant, id).await?;
        // Client OAuth / MCP người dùng đã duyệt làm thay họ như một phiên: đổi mật khẩu (mọi chế độ) kết thúc chúng
        // cùng các phiên — access token và refresh token đã cấp hết dùng được ngay.
        crate::oauth::revoke_user_grants_in(transaction, tenant, &self.outbox, actor, id).await?;
        if let Some(admins) = admins {
            // Đặt lại qua mail mà passkey là yếu tố thứ hai duy nhất của role đòi MFA: giữ passkey. Gỡ thì người
            // giữ hộp thư đăng nhập bằng mật khẩu vừa đặt (hết `auth.passkey_required`), tự bật TOTP rồi có lại
            // role đó — đặt lại mật khẩu thành đường vượt MFA (TOTP cũng được giữ vì cùng lý do).
            let keep = mode == PasswordWrite::Recovery
                && crate::role::passkey_required_on(transaction, id, all_staff).await?;
            let removed = if keep {
                0
            } else {
                crate::passkey::remove_all_in(transaction, tenant, &self.outbox, actor, id, false)
                    .await?
            };
            // Tự đổi mật khẩu kèm gỡ mọi cách vào khác mà passkey là yếu tố giữ quyền quản trị của cả khách: từ chối cả lần
            // đổi (đổi không kèm gỡ thì được).
            admins.ensure_kept(transaction, tenant, self.mfa_policy()).await?;
            if removed > 0 {
                // Passkey là yếu tố thứ hai cuối cùng: quyền tạm kết thúc, chia sẻ làm bằng nó bị rút (dòng người dùng đã
                // khoá ở câu cập nhật trên, và chưa câu nào đụng dòng chia sẻ: thứ tự khoá như mọi đường).
                self.end_temporary_access_if_no_second_factor(transaction, tenant, actor, id)
                    .await?;
            }
            crate::api_key::revoke_all_in(transaction, tenant, &self.outbox, actor, id).await?;
            // Uỷ quyền bền tài khoản tạo (vai người cấu hình nhà cung cấp đăng nhập): kẻ
            // đã chiếm tài khoản có thể tạo chúng; chủ lấy lại tài khoản thì chúng mất theo.
            let reason = match mode {
                PasswordWrite::Recovery => "recovered",
                _ => "sessions_revoked",
            };
            super::revoke_durable_grants_in(transaction, tenant, &self.outbox, actor, id, reason)
                .await?;
            // Liên kết đăng nhập bằng nhà cung cấp ngoài cũng là một cửa: gỡ hết, chủ tài khoản
            // liên kết lại sau khi đã lấy lại tài khoản.
            self.forget_identities(transaction, tenant, actor, id).await?;
        }
        let event = events::PasswordChanged::default();
        self.outbox.record(transaction, tenant, actor, events::user_subject(id), &event).await?;
        Ok(true)
    }
}

impl UserService {
    /// Gỡ mọi liên kết OIDC của tài khoản `id` trong `transaction`, mỗi liên kết một event
    /// `auth.identity_unlinked`. Gọi SAU `revoke_durable_grants_in`: dòng nhà cung cấp khoá trước dòng liên kết, như lệnh
    /// sửa / xoá nhà cung cấp.
    pub(super) async fn forget_identities(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
    ) -> Result<(), Error> {
        let linked = crate::oidc::identity::for_user_in(transaction, id).await?;
        if linked.is_empty() {
            return Ok(());
        }
        crate::oidc::identity::delete_for_user(transaction, id).await?;
        for identity in linked {
            let event = events::IdentityUnlinked {
                before: events::IdentityLink {
                    identity_id: identity.id,
                    provider_id: identity.provider_id,
                },
            };
            let subject = events::user_subject(id);
            self.outbox.record(transaction, tenant, actor, subject, &event).await?;
        }
        Ok(())
    }
}

/// Mật khẩu hiện tại bên gọi đưa không đúng (hay vừa bị đổi bởi request khác).
pub(crate) fn wrong_password() -> Error {
    Error::bad_request(
        "auth.wrong_password",
        "The current password is incorrect. If you forgot it, you can reset it by email.",
    )
}

pub(super) fn password_already_set() -> Error {
    Error::conflict(
        "auth.password_already_set",
        "This account already has a password. Only its owner can change it, or reset it by email.",
    )
}
