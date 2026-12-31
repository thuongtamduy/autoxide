//! Nhận lời mời trong MỘT transaction ghi: kiểm lại quyền người mời, tiêu token, tạo tài khoản, gán role.

use super::*;

impl Invitations {
    /// Người mời VẪN được cấp các role của lời mời ở nút của nó (kiểm lại lúc chấp nhận, như lúc
    /// mời): từ lúc mời tới lúc nhận, người mời có thể đã mất quyền, bị khoá, hay role đã được sửa
    /// rộng hơn. Lời mời do lệnh CLI của người vận hành tạo (`invited_by` rỗng) không kiểm. `accepter`: tài khoản
    /// đang nhận (đã có). Đọc trong `read` — transaction ghi của lần nhận, sau khi đã khoá role toàn quyền: lần sửa role
    /// hay gỡ quyền người mời chạy song song nối đuôi, không đổi giữa lúc kiểm và lúc ghi.
    async fn inviter_still_covers(
        &self,
        read: &TenantTx,
        tenant: &TenantContext,
        invitation: &Invitation,
        accepter: Option<Uuid>,
    ) -> Result<(), Error> {
        let Some(inviter) = invitation.invited_by else { return Ok(()) };
        let refused = || invalid().with_reason("inviter_not_allowed");
        // Tự mời mình mà đang có membership có điều kiện: như tự cấp role — đường vòng qua điều kiện.
        if accepter == Some(inviter)
            && crate::role::conditions::holds_conditions(read, inviter).await?
        {
            return Err(refused());
        }
        let Some((user, actor)) =
            self.roles.user_principal_on_handle(read, tenant, inviter).await?
        else {
            return Err(refused());
        };
        if user.disabled_at.is_some() || user.realm != Realm::Staff {
            return Err(refused());
        }
        let target = OrgTarget::unowned(OrgId::from_uuid(invitation.org_id));
        if actor.check(read, &INVITATIONS_MANAGE, target).await? != Decision::Allow {
            return Err(refused());
        }
        let roles: BTreeSet<Uuid> = invitation.roles().into_iter().collect();
        let problems =
            crate::role::grant_problems(read, tenant, &actor, "", invitation.org_id, &roles)
                .await?;
        if !problems.is_empty() {
            tracing::info!(invitation_id = %invitation.id, "invitation refused: inviter lost rights");
            return Err(refused());
        }
        Ok(())
    }

    /// Tiêu token, tạo tài khoản mới (nếu có) và gán role của lời mời `invitation` — tất cả trong MỘT transaction.
    pub(super) async fn accept_roles(
        &self,
        tenant: TenantContext,
        account: Accepting<'_>,
        invitation: &Invitation,
        roles: &BTreeSet<Uuid>,
        principal: Option<&Principal>,
        user_agent: Option<&str>,
    ) -> Result<Accepted, Error> {
        let Accepting { raw, new_account, user_id, pass } = account;
        let id = invitation.id;
        let all_staff = self.roles.mfa_policy().all_staff(&tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        // Token form chống spam dùng một lần, giữ trong CÙNG transaction: lệnh hỏng thì token còn dùng lại được.
        if !pass.claim_in(&transaction).await? {
            transaction.rollback().await?;
            return Err(crate::antispam::token_used(Form::Invitation));
        }
        // Thứ tự khoá chung của module: dòng người dùng (tài khoản đã có), role toàn quyền, rồi mới tới lời mời, token và
        // membership. Lần sửa / xoá role hay đổi membership của người này chạy song song nối đuôi lần nhận: luật role,
        // quyền lâu dài và điều kiện theo nút đọc bên dưới không đổi giữa lúc kiểm và lúc ghi.
        if new_account.is_none() {
            crate::user::lock_row_in(&transaction, user_id).await?;
        }
        if !roles.is_empty() {
            crate::role::lock_admin_roles(&transaction).await?;
        }
        let accepter = new_account.is_none().then_some(user_id);
        if let Err(error) =
            self.inviter_still_covers(&transaction, &tenant, invitation, accepter).await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        // Nút có thể đã ngừng hoạt động (lưu trữ, tạm dừng) sau lúc mời: không tạo membership ở đó (`org_frozen`).
        let org = OrgId::from_uuid(invitation.org_id);
        if let Err(error) =
            autoxide_kernel::tenancy::OrgTree::ensure_writable(&transaction, tenant.id(), org).await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        // Chốt lời mời TRƯỚC, chỉ khi nó còn `pending`: quản trị vừa thu hồi (`revoke` đổi có điều kiện cùng dòng)
        // trong lúc người được mời đang nhận thì bên nhận thấy lời mời đã đóng và không nhận role — không ghi đè
        // `revoked` thành `accepted`. Dòng lời mời rồi mới tới token: cùng thứ tự khoá với `revoke` / `resend`, không
        // deadlock trên Postgres. Request cùng lời mời chạy đồng thời chờ ở đây; chỉ một thắng.
        let accepted = transaction
            .update::<InvitationRow>()
            .set(InvitationRow::STATUS, "accepted".to_owned())
            .set(InvitationRow::ACCEPTED_USER_ID, Some(user_id))
            .set(InvitationRow::UPDATED_AT, Timestamp::now())
            .filter(InvitationRow::ID.eq(id))
            .filter(InvitationRow::STATUS.eq("pending".to_owned()))
            .exec()
            .await?;
        if accepted == 0 {
            transaction.rollback().await?;
            return Err(invalid().with_reason("closed"));
        }
        // Token tiêu trong CÙNG transaction với tài khoản mới và role — hỏng bước nào thì không bước nào được ghi.
        if tokens().consume(&transaction, &tenant, PURPOSE, raw).await?.is_none() {
            transaction.rollback().await?;
            let why = tokens().rejection(&tenant.db().read_latest(), &tenant, PURPOSE, raw).await?;
            return Err(invalid().with_reason(why.as_str()));
        }
        if let Some(prepared) = new_account {
            self.users
                .insert_new_in(&transaction, &tenant, Actor::system(), prepared, false)
                .await?;
            tracing::info!(%user_id, "user created from an invitation");
        }
        if principal.is_none() {
            // Tài khoản mới: email nhận được mail mời là của người này.
            self.users
                .apply_verified_email(&transaction, user_id, &invitation.email, Timestamp::now())
                .await?;
        }
        // Tự nhận lời mời chính mình gửi: như tự gán role — role phải nằm trong quyền LÂU DÀI của người đó, đọc lại
        // trong transaction sau khi khoá dòng người dùng (quyền tạm của role đủ điều kiện đang kích hoạt lúc mời không
        // được biến thành role thường trực).
        if let Some(caller) = principal
            && invitation.invited_by == Some(user_id)
        {
            let give: Vec<(Uuid, Uuid)> =
                roles.iter().map(|role| (invitation.org_id, *role)).collect();
            if let Err(error) = self
                .roles
                .require_own_lasting(&transaction, &tenant, caller, user_id, &give, &[])
                .await
            {
                transaction.rollback().await?;
                return Err(error);
            }
        }
        // Role của lời mời có thể mang permission cấm: người nhận là quản trị viên thì thôi có mọi permission.
        let admins = if accepter.is_none() || roles.is_empty() {
            None
        } else {
            Some(crate::role::AdminsBefore::before(&transaction, all_staff).await?)
        };
        crate::role::add_roles(&transaction, &tenant, user_id, invitation.org_id, roles).await?;
        if let Some(admins) = admins
            && let Err(error) = admins.ensure_kept(&transaction).await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        let event = events::InvitationAccepted {
            after: events::AcceptedInvitation {
                invitation_id: id,
                user_id,
                org_id: invitation.org_id,
                role_ids: roles.iter().copied().collect(),
            },
        };
        self.outbox
            .record(&transaction, &tenant, Actor::user(user_id), subject(id), &event)
            .await?;
        transaction.commit().await?;
        // Khách chỉ cho đăng nhập qua SSO: lời mời không mở phiên (lời mời chứng minh hộp thư như link đăng nhập, mà
        // link đăng nhập bị chặn).
        let tokens =
            if existing_account(principal) || self.users.tenant_policy().sso_only(&tenant).await? {
                None
            } else {
                Some(self.sessions.open_session(&tenant, user_id, "invitation", user_agent).await?)
            };
        Ok(Accepted { tenant, user_id, tokens })
    }
}
