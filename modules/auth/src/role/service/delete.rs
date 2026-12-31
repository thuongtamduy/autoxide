//! Xoá role: gỡ nó khỏi mọi người giữ, cùng luật với gỡ role khỏi một người.

use super::*;

impl RoleService {
    /// Xoá role `id`; người dùng đang có role này mất nó (đường hệ thống, không kiểm người xoá) — chỉ để test;
    /// code chạy thật dùng [`delete_as`](Self::delete_as).
    #[cfg(test)]
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
    ) -> Result<(), Error> {
        self.delete_checked(tenant, actor, None, id, None).await
    }

    /// Như `delete` (đường chỉ có trong test), do `principal` làm (REST, MCP): xoá role là gỡ nó khỏi mọi người giữ —
    /// cùng luật với gỡ role khỏi một người (`grantable`, kể cả permission cấm). `expected`: phiên bản (`updated_at`) người
    /// gọi đã đọc; khác thì 412.
    pub(crate) async fn delete_as(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        // Role là của cả khách: key gắn đơn vị không xoá được.
        require_whole_tenant(principal, &ROLES_MANAGE)?;
        self.delete_checked(tenant, Actor::from(principal), Some(principal), id, expected).await
    }

    async fn delete_checked(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        authority: Option<&Principal>,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Cùng thứ tự khoá với `update_checked`: role toàn quyền, rồi dòng role này, rồi membership (xoá theo foreign
        // key) — gán role đang chạy song song không khoá ngược.
        lock_admin_roles(&transaction).await?;
        if let Some(authority) = authority {
            self.require_still_held(&transaction, tenant, authority).await?;
        }
        let current = transaction
            .find::<RoleRow>()
            .filter(RoleRow::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| role_not_found(id))?;
        if current.all_permissions {
            return Err(builtin_role());
        }
        if expected.is_some_and(|expected| expected != current.updated_at) {
            transaction.rollback().await?;
            return Err(autoxide_kernel::version::changed());
        }
        if let Some(authority) = authority {
            let take = [(root_of(tenant.id()).as_uuid(), id)];
            if let Err(error) = require_grantable(&transaction, tenant, authority, &[], &take).await
            {
                transaction.rollback().await?;
                return Err(error);
            }
            let rules = permissions_of(&transaction, [id]).await?.remove(&id).unwrap_or_default();
            if let Err(error) = self
                .require_own_role_lasting(&transaction, tenant, authority, id, &rules, None, false)
                .await
            {
                transaction.rollback().await?;
                return Err(error);
            }
            // Xoá role cấm permission nhạy cảm là bỏ cấm cho mọi người giữ nó: người xoá vừa xác nhận lại (step-up).
            if let Err(error) = self.require_fresh_grant(&transaction, authority, [], [id]).await {
                transaction.rollback().await?;
                return Err(error);
            }
        }
        let before = role_snapshot(&transaction, &current).await?;
        transaction.delete::<RoleRow>().filter(RoleRow::ID.eq(id)).exec().await?;
        // Lần kích hoạt role này (đang chờ / đang chạy) kết thúc cùng role. Trước khi đụng dòng chia sẻ: như người tự kết
        // thúc kích hoạt (khoá lần kích hoạt rồi mới tới khoá ghi chia sẻ của khách), không khoá chéo trên Postgres.
        self.end_unbacked(&transaction, tenant, actor, Some(id), None, true).await?;
        // Chia sẻ bản ghi cho role này đi cùng role.
        let role = autoxide_kernel::unstable::access::ShareSubject::Role(id);
        autoxide_kernel::unstable::access::Shares::forget_subject(&transaction, tenant, role)
            .await?;
        let event = events::RoleDeleted(Change::deleted(before));
        self.outbox.record(&transaction, tenant, actor, role_subject(id), &event).await?;
        transaction.commit().await?;
        tracing::info!(role_id = %id, "role deleted");
        Ok(())
    }
}
