//! Duyệt thành viên của nhóm SCIM: người duyệt thành người chịu trách nhiệm cho thành viên (`added_by`), có thể
//! thành người bảo lãnh tài khoản; rồi luật của nhóm đồng bộ role cho người đó.

use std::collections::BTreeSet;

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use super::ScimService;
use super::entity::{ScimGroupRow, ScimMappingRow, ScimMemberRow, ScimUserRow};
use super::groups::group_subject;
use crate::events;
use crate::user::entity::UserRow;

impl ScimService {
    /// Duyệt thành viên `user_id` của nhóm `group_id`: `principal` thành người chịu trách nhiệm cho thành viên đó
    /// (`added_by`), nên phải cấp được MỌI luật của nhóm (403 `auth.role_beyond_you`), rồi đồng bộ người đó. Gọi lại
    /// được (duyệt lại chỉ ghi lại người duyệt và đồng bộ lại).
    pub(crate) async fn approve_member(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        group_id: Uuid,
        user_id: Uuid,
        email: &str,
    ) -> Result<super::group_sync::SyncReport, autoxide_kernel::error::Error> {
        // Người duyệt bảo lãnh đúng email của tài khoản: phải xem được email đầy đủ, không thì 409 / 200
        // thành cách dò email.
        principal.require(&crate::permissions::READ_PERSONAL)?;
        // Người duyệt thành người bảo lãnh, tính quyền ở khách này: người vào bằng uỷ quyền / hỗ trợ không bảo lãnh được.
        crate::access::require_home_account(principal)?;
        // Duyệt để luật của nhóm cấp role qua SCIM: cần tính năng gói như token SCIM.
        self.entitlements.require_feature(tenant.id(), &super::SCIM_FEATURE).await?;
        // Rào của khách đọc TRƯỚC transaction ghi (database nền tảng): không chờ nó trong lúc giữ khoá.
        let rail = self.guardrails.allowed(tenant.id()).await?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng nhóm như khi ghi thành viên hay luật: mọi lần đổi của một nhóm nối đuôi nhau.
        let found = transaction
            .find::<ScimGroupRow>()
            .filter(ScimGroupRow::ID.eq(group_id))
            .for_update()
            .one()
            .await?;
        if found.is_none() {
            transaction.rollback().await?;
            return Err(super::mappings::group_not_found(group_id));
        }
        // Tự duyệt mình vào nhóm cấp role mà đang có membership có điều kiện: như tự cấp role.
        if crate::role::acts_for(principal, user_id)
            && crate::role::conditions::holds_conditions(&transaction, user_id).await?
        {
            transaction.rollback().await?;
            return Err(principal.refusal_about(user_id, crate::role::conditions::own_conditions()));
        }
        // Khoá dòng người dùng NGAY sau dòng nhóm, trước mọi dòng khác của người đó (thứ tự khoá cố định, tránh
        // deadlock với xoá tài khoản trên Postgres), rồi so email người duyệt đã thấy với email hiện tại: người duyệt
        // bảo lãnh đúng email đó — token khác đổi email ngay trước khi duyệt thì từ chối.
        let account = transaction
            .find::<UserRow>()
            .filter(UserRow::ID.eq(user_id))
            .for_update()
            .one()
            .await?;
        if let Some(account) = &account
            && !account.email.eq_ignore_ascii_case(email.trim())
        {
            transaction.rollback().await?;
            return Err(super::owners::member_email_changed(user_id));
        }
        let Some(row) = transaction
            .find::<ScimMemberRow>()
            .filter(ScimMemberRow::GROUP_ID.eq(group_id))
            .filter(ScimMemberRow::USER_ID.eq(user_id))
            .one()
            .await?
        else {
            transaction.rollback().await?;
            return Err(super::owners::member_not_found(group_id, user_id));
        };
        let pairs: Vec<(Uuid, Uuid)> = transaction
            .find::<ScimMappingRow>()
            .filter(ScimMappingRow::GROUP_ID.eq(group_id))
            .all()
            .await?
            .into_iter()
            .map(|rule| (rule.org_id, rule.role_id))
            .collect();
        if let Err(error) = crate::role::require_grantable(
            &transaction,
            tenant,
            self.roles.catalog(),
            principal,
            &pairs,
            &[],
        )
        .await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        transaction
            .update::<ScimMemberRow>()
            .set(ScimMemberRow::ADDED_BY, Some(principal.user_id()))
            .filter(ScimMemberRow::ID.eq(row.id))
            .exec()
            .await?;
        // Người bảo lãnh tài khoản (và email của nó) cũ không cấp được role của nhóm: người duyệt nhận bảo lãnh, và mọi
        // cửa vào cũ — kể cả do email người cũ đặt — bị thu hồi trong CÙNG transaction, dưới khoá dòng người dùng (đổi
        // email qua SCIM cũng khoá dòng này).
        let vouched =
            self.take_vouch(&transaction, tenant, &rail, principal, user_id, &pairs).await?;
        let event = events::ScimGroupUpdated::MemberApproved(events::ScimMemberApproved {
            before: events::WaitingScimMember { member: user_id, added_by: row.added_by },
            after: events::ApprovedScimMember {
                member: user_id,
                added_by: principal.user_id(),
                approved: true,
                vouched,
            },
        });
        self.outbox
            .record(
                &transaction,
                tenant,
                autoxide_kernel::event::Actor::from(principal),
                group_subject(group_id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(%group_id, %user_id, "SCIM group member approved");
        let users = BTreeSet::from([user_id]);
        Ok(self
            .sync_in(tenant, autoxide_kernel::event::Actor::from(principal), principal, &users)
            .await)
    }

    /// Khi duyệt người `user_id` cho các (nút, role) `pairs`: người bảo lãnh liên kết SCIM hiện tại không cấp được một
    /// cặp thì `principal` nhận bảo lãnh và mọi cửa vào cũ của tài khoản bị thu hồi (`lock_out_in`), trong
    /// `transaction` (bên gọi đã khoá dòng người dùng). Trả `true` khi đã chuyển bảo lãnh.
    async fn take_vouch(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        rail: &crate::guardrail::Allowed,
        principal: &autoxide_kernel::access::Principal,
        user_id: Uuid,
        pairs: &[(Uuid, Uuid)],
    ) -> Result<bool, autoxide_kernel::error::Error> {
        // Dòng người dùng đã khoá ở `approve_member`.
        let Some(link) =
            transaction.find::<ScimUserRow>().filter(ScimUserRow::ID.eq(user_id)).one().await?
        else {
            return Ok(false);
        };
        if link.created_by == Some(principal.user_id()) {
            return Ok(false);
        }
        let voucher = self.authority_at(tenant, link.created_by, None, Some(rail)).await?;
        let mut covered = true;
        for pair in pairs {
            if !crate::role::grantable(
                transaction,
                tenant,
                self.roles.catalog(),
                &voucher,
                *pair,
                true,
            )
            .await?
            {
                covered = false;
                break;
            }
        }
        if covered {
            return Ok(false);
        }
        let actor = autoxide_kernel::event::Actor::from(principal);
        self.users.lock_out_in(tenant, transaction, actor, user_id).await?;
        transaction
            .update::<ScimUserRow>()
            .set(ScimUserRow::CREATED_BY, Some(principal.user_id()))
            .filter(ScimUserRow::ID.eq(user_id))
            .exec()
            .await?;
        tracing::warn!(%user_id, "SCIM approval vouches for an account: sign-in credentials revoked");
        Ok(true)
    }
}
