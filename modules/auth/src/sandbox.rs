//! Uỷ quyền vào sandbox: nhân viên của khách gốc vào sandbox bằng đường uỷ quyền
//! (header `Autoxide-Tenant`), không có tài khoản riêng trong sandbox.
//!
//! Nghe event của kernel ghi ở khách gốc:
//! - `kernel.sandbox_created` → một dòng `auth_delegation` (khách gốc → sandbox) cho role đã chọn
//!   (mặc định role `admin` của khách gốc), ở nút gốc của sandbox, hết hạn cùng sandbox;
//! - `kernel.sandbox_extended` → dời hạn của uỷ quyền đó;
//! - `kernel.sandbox_deleted` → thu hồi.
//!
//! Công bố `SandboxRecipients` của kernel: mail của sandbox chỉ tới email đã xác minh của nhân viên
//! khách gốc đang giữ role được uỷ quyền vào sandbox (uỷ quyền còn hiệu lực); người nhận khác vào
//! hộp thư giả.
//!
//! Nhận lại event không tạo dòng thứ hai: tìm uỷ quyền còn hiệu lực cho cùng sandbox, cùng
//! role trước khi ghi. Không sửa `DelegationService::enter`: uỷ quyền vào sandbox là uỷ quyền thường.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler, Subscription};
use autoxide_kernel::pagination::PageRequest;
use autoxide_kernel::tenancy::{TenantContext, TenantId, root_of};
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_kernel::unstable::tenancy::sandbox::SandboxRecipients;
use uuid::Uuid;

use crate::delegation::DelegationRow;

pub(crate) const SANDBOX_CREATED: &str = "kernel.sandbox_created";
pub(crate) const SANDBOX_EXTENDED: &str = "kernel.sandbox_extended";
pub(crate) const SANDBOX_DELETED: &str = "kernel.sandbox_deleted";

/// Lý do ghi trên uỷ quyền (vào audit của khách gốc).
const REASON: &str = "Sandbox access for the staff of the tenant";

/// Bộ nghe ba event sandbox của kernel.
pub(crate) struct SandboxAccess;

pub(crate) fn subscriptions() -> Vec<Subscription> {
    let handler = Arc::new(SandboxAccess);
    vec![
        Subscription::new(SANDBOX_CREATED, handler.clone()),
        Subscription::new(SANDBOX_EXTENDED, handler.clone()),
        Subscription::new(SANDBOX_DELETED, handler),
    ]
}

fn now() -> Timestamp {
    Timestamp::now()
}

fn uuid(event: &Delivered, field: &str) -> Option<Uuid> {
    event.payload[field].as_str().and_then(|raw| raw.parse().ok())
}

#[autoxide_kernel::async_trait]
impl EventHandler for SandboxAccess {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        // Event ghi ở khách gốc: `event.tenant` là khách cấp uỷ quyền.
        let source = &event.tenant;
        let Some(sandbox) = uuid(event, "sandbox_id") else {
            return Err(Error::internal("a sandbox event without `sandbox_id`"));
        };
        let expires_at: Option<Timestamp> =
            serde_json::from_value(event.payload["expires_at"].clone()).unwrap_or(None);
        let transaction = source.db().begin_write().await?;
        let live = || {
            transaction
                .find::<DelegationRow>()
                .filter(DelegationRow::CHILD_TENANT_ID.eq(sandbox))
                .filter(DelegationRow::REVOKED_AT.is_null())
        };
        match event.name.as_str() {
            SANDBOX_CREATED => {
                // Vai trò được chọn mà không có ở khách (ID bịa hay của khách khác): không uỷ quyền gì,
                // không rơi về `admin` (PT-8). Không chọn vai trò thì mặc định `admin` như trước.
                let chosen = match uuid(event, "role_id") {
                    Some(role)
                        if crate::role::role_grants(source, &[role]).await?.contains_key(&role) =>
                    {
                        Some(role)
                    }
                    Some(_) => {
                        tracing::warn!(sandbox_id = %sandbox, "sandbox role not found; no delegation");
                        None
                    }
                    None => crate::role::role_by_name(source, "admin").await?,
                };
                let Some(role) = chosen else {
                    tracing::warn!(sandbox_id = %sandbox, "no role to delegate into the sandbox");
                    return Ok(());
                };
                if live().filter(DelegationRow::ROLE_ID.eq(role)).exists().await? {
                    transaction.commit().await?;
                    return Ok(());
                }
                let row = DelegationRow {
                    tenant_id: TenantKey::new(source.id()),
                    id: Uuid::now_v7(),
                    child_tenant_id: sandbox,
                    role_id: role,
                    org_id: root_of(TenantId::from_uuid(sandbox)).as_uuid(),
                    reason: REASON.to_owned(),
                    granted_by: event.actor.user_id,
                    expires_at,
                    revoked_at: None,
                    revoked_by: None,
                    created_at: now(),
                };
                transaction.insert(row).exec().await?;
                tracing::info!(sandbox_id = %sandbox, "sandbox delegation granted");
            }
            SANDBOX_EXTENDED => {
                transaction
                    .update::<DelegationRow>()
                    .set(DelegationRow::EXPIRES_AT, expires_at)
                    .filter(DelegationRow::CHILD_TENANT_ID.eq(sandbox))
                    .filter(DelegationRow::REVOKED_AT.is_null())
                    .exec()
                    .await?;
            }
            SANDBOX_DELETED => {
                transaction
                    .update::<DelegationRow>()
                    .set(DelegationRow::REVOKED_AT, Some(now()))
                    .filter(DelegationRow::CHILD_TENANT_ID.eq(sandbox))
                    .filter(DelegationRow::REVOKED_AT.is_null())
                    .exec()
                    .await?;
            }
            _ => {}
        }
        transaction.commit().await
    }
}

/// Ai trong khách gốc nhận được mail thật của sandbox.
pub(crate) struct StaffRecipients {
    pub(crate) tenants: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl SandboxRecipients for StaffRecipients {
    async fn allowed(&self, sandbox: &TenantContext, email: &str) -> Result<bool, Error> {
        let Some(source_id) = sandbox.sandbox_of() else { return Ok(false) };
        let source =
            self.tenants.open_other_tenant(source_id, &crate::cross_tenant::SANDBOX).await?;
        let at = now();
        // Bản vừa commit: quyết định thư thật có rời sandbox không (uỷ quyền vừa thu hồi, tài khoản vừa khoá thì không).
        let read = source.db().read_latest();
        let roles: Vec<Uuid> = read
            .find::<DelegationRow>()
            .filter(DelegationRow::CHILD_TENANT_ID.eq(sandbox.id().as_uuid()))
            .filter(DelegationRow::REVOKED_AT.is_null())
            .all()
            .await?
            .into_iter()
            .filter(|row| row.expires_at.is_none_or(|expires| expires > at))
            .map(|row| row.role_id)
            .collect();
        if roles.is_empty() {
            return Ok(false);
        }
        use crate::user::entity::UserRow;
        let user = read
            .find::<UserRow>()
            .filter(UserRow::REALM.eq("staff".to_owned()))
            .filter(UserRow::EMAIL.eq(autoxide_kernel::unstable::email::normalize(email)))
            .filter(UserRow::EMAIL_VERIFIED_AT.is_not_null())
            .filter(UserRow::DISABLED_AT.is_null())
            .one()
            .await?;
        let Some(user) = user else { return Ok(false) };
        crate::role::holds_any_role(&source, user.id, &roles).await
    }
}

/// Sao role của khách gốc vào sandbox: tên, mô tả, permission, độ sâu, cấm, MFA. Không sao
/// người dùng, membership hay API key. Role `admin` đã được gieo khi tạo khách nên bỏ qua; role trùng
/// tên đã có ở sandbox (chạy lại) cũng bỏ qua.
pub(crate) struct RoleCopy {
    pub(crate) roles: Arc<crate::role::RoleService>,
}

/// Loại bản ghi của bảng nối sandbox.
const ROLE_KIND: &str = "auth.role";

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::tenancy::sandbox::SandboxCopy for RoleCopy {
    async fn copy(
        &self,
        context: &autoxide_kernel::unstable::tenancy::sandbox::CopyContext<'_>,
    ) -> Result<u64, Error> {
        use autoxide_kernel::unstable::tenancy::sandbox::{copied, link_copy};

        let mut count = 0;
        let first = PageRequest::first(200, autoxide_kernel::pagination::Order::Asc);
        let mut cursor = first.clone();
        loop {
            let page = self.roles.list(context.source, &cursor).await?;
            for role in &page.data {
                if role.all_permissions
                    || copied(context.sandbox, ROLE_KIND, role.id).await?.is_some()
                {
                    continue;
                }
                if crate::role::role_by_name(context.sandbox, &role.name).await?.is_some() {
                    continue;
                }
                let input = crate::role::RoleInput {
                    name: role.name.clone(),
                    description: role.description.clone(),
                    permissions: Vec::new(),
                    grants: role.grants.clone(),
                    requires_mfa: role.requires_mfa,
                    denies: role.denies.clone(),
                };
                let made = self.roles.create(context.sandbox, Actor::system(), input).await?;
                link_copy(context.sandbox, ROLE_KIND, made.id, role.id).await?;
                count += 1;
            }
            match page.data.last() {
                Some(last) if page.data.len() == 200 => cursor = first.clone().after(last.id),
                _ => break,
            }
        }
        Ok(count)
    }
}
