//! Liên kết đăng nhập của một người: danh sách và gỡ (không gỡ cách đăng nhập cuối cùng).

use super::*;

impl OidcService {
    /// Một trang liên kết của người dùng `user_id` (mới nhất trước trừ `order=asc`; keyset trên index
    /// (tenant_id, user_id, id)), kèm tên nhà cung cấp.
    pub(crate) async fn identities(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<autoxide_kernel::pagination::Page<LinkedIdentity>, Error> {
        let providers = self.providers.list(tenant).await?;
        let found = identity::page_for_user(tenant, user_id, page).await?;
        Ok(found.map(|identity| {
            let provider = providers.iter().find(|provider| provider.id == identity.provider_id);
            LinkedIdentity {
                provider_slug: provider.map(|p| p.slug.clone()).unwrap_or_default(),
                provider_name: provider.map(|p| p.name.clone()).unwrap_or_default(),
                provider_kind: provider.map(|p| p.kind.clone()).unwrap_or_default(),
                identity,
            }
        }))
    }

    /// Gỡ liên kết `id` của người dùng `user_id`. Không gỡ cách đăng nhập cuối cùng (không mật
    /// khẩu, không passkey, không liên kết nào khác): `auth.identity_last_method`.
    ///
    /// Kiểm và gỡ trong CÙNG transaction, sau khi khoá dòng người dùng (`rows::lock_one`):
    /// hai lần gỡ hai liên kết cùng lúc nối đuôi nhau, bên sau đếm lại thấy chỉ còn một cách thì
    /// từ chối. Trước đây kiểm ngoài transaction: trên Postgres cả hai cùng thấy "còn hai liên
    /// kết" và người dùng tự khoá mình ra ngoài (mục 24 của bản rà lỗi đua 11/2026).
    pub(crate) async fn unlink(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        id: Uuid,
    ) -> Result<(), Error> {
        use crate::passkey::entity::PasskeyRow;
        use crate::user::entity::UserRow;

        let closed = self.closed_links(tenant, user_id).await?;
        let only_providers = match self.users.get_latest(tenant, user_id).await? {
            Some(user) => self.users.tenant_policy().sso_only_for(tenant, &user).await?,
            None => false,
        };
        let transaction = tenant.db().begin_write().await?;
        let Some(account) = transaction
            .find::<UserRow>()
            .filter(UserRow::ID.eq(user_id))
            .for_update()
            .one()
            .await?
        else {
            transaction.rollback().await?;
            return Err(identity::not_found(id));
        };
        let linked = identity::for_user_in(&transaction, user_id).await?;
        let Some(target) = linked.iter().find(|identity| identity.id == id) else {
            transaction.rollback().await?;
            return Err(identity::not_found(id));
        };
        let has_passkey = transaction
            .find::<PasskeyRow>()
            .filter(PasskeyRow::USER_ID.eq(user_id))
            .exists()
            .await?;
        let another =
            linked.iter().any(|identity| identity.id != id && !closed.contains(&identity.id));
        // Khách chỉ cho vào bằng nhà cung cấp (`auth.sso_only`): mật khẩu, passkey không mở được phiên.
        let otherwise = !only_providers && (account.password_hash.is_some() || has_passkey);
        if !otherwise && !another {
            transaction.rollback().await?;
            return Err(Error::conflict(
                "auth.identity_last_method",
                "This is your last way to sign in, so it cannot be removed. Set a password or \
                 add a passkey first, or link another provider.",
            ));
        }
        if !identity::delete_one(&transaction, user_id, id).await? {
            transaction.rollback().await?;
            return Err(identity::not_found(id));
        }
        let event = events::IdentityUnlinked {
            before: events::IdentityLink { identity_id: id, provider_id: target.provider_id },
        };
        let subject = events::user_subject(user_id);
        self.outbox.record(&transaction, tenant, Actor::user(user_id), subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(%user_id, identity_id = %id, "sign-in link removed");
        Ok(())
    }

    /// Liên kết của `user_id` hiện không mở được tài khoản (nhà cung cấp không còn hay đang tắt, hay [`Self::require_opens`]
    /// từ chối): không tính là một cách đăng nhập.
    async fn closed_links(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Vec<Uuid>, Error> {
        let latest = tenant.db().read_latest();
        let Some(user) = self.users.get_latest(tenant, user_id).await? else {
            return Ok(Vec::new());
        };
        let mut closed = Vec::new();
        for link in identity::for_user_in(&latest, user_id).await? {
            let provider = self.providers.latest(tenant, link.provider_id).await?;
            let opens = match provider.filter(|provider| provider.enabled) {
                Some(_) if link.by_owner => true,
                Some(provider) => self.configurer_covers(tenant, &provider, &user).await?,
                None => false,
            };
            if !opens {
                closed.push(link.id);
            }
        }
        Ok(closed)
    }
}
