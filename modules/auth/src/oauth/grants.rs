//! Grant OAuth: liệt kê, thu hồi (người dùng thu hồi của mình, quản trị thu hồi của khách), và thu hồi theo vòng đời
//! tài khoản (khoá, xoá, lấy lại tài khoản, đổi mật khẩu kèm đăng xuất khắp nơi).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use super::clients::host_of;
use super::entity::{GrantRow, TokenRow};
use super::{OAuthService, require_person};
use crate::events;

/// Chủ đề event của một grant.
pub(crate) fn subject(id: Uuid) -> Option<String> {
    Some(format!("auth.oauth_grant:{id}"))
}

/// A person's approval of an MCP client.
#[derive(Debug, Clone, Serialize, Schema)]
#[schema(as = OAuthGrant)]
pub(crate) struct GrantView {
    pub id: Uuid,
    /// The person who approved.
    pub user_id: Uuid,
    /// The client: for a metadata-document client, the URL of the document.
    pub client_id: String,
    /// Host of `client_id`.
    pub client_host: String,
    /// Name the client gave itself when approved (unverified).
    pub client_name: String,
    /// `cimd` or `dynamic`.
    pub registration: String,
    /// The resource the client uses the access for.
    pub resource: String,
    /// The permissions granted; the client never has more than the person currently has.
    pub permissions: Vec<String>,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    /// Last time the client used it (to the minute); `null`: never.
    pub last_used_at: Option<Timestamp>,
    /// When it was revoked; `null`: still active (until `expires_at`).
    pub revoked_at: Option<Timestamp>,
    /// The approval this one was exchanged from (RFC 8693 token exchange): an agent handed a narrower, short-lived
    /// token to another agent. `null`: a person approved this one. Revoking the parent revokes it too.
    pub parent_grant_id: Option<Uuid>,
    /// Name the client gave the agent receiving an exchanged token (unverified); `null` for a person's approval.
    pub actor_name: Option<String>,
}

impl From<GrantRow> for GrantView {
    fn from(row: GrantRow) -> Self {
        GrantView {
            id: row.id,
            user_id: row.user_id,
            client_host: host_of(&row.client_id),
            permissions: row.permissions(),
            client_id: row.client_id,
            client_name: row.client_name,
            registration: row.registration,
            resource: row.resource,
            created_at: row.created_at,
            expires_at: row.expires_at,
            last_used_at: row.last_used_at,
            revoked_at: row.revoked_at,
            parent_grant_id: row.parent_grant_id,
            actor_name: row.actor_name,
        }
    }
}

fn grant_not_found(id: Uuid) -> Error {
    Error::not_found("auth.oauth_grant_not_found", "There is no client approval with id `{id}`.")
        .with_param("id", id)
}

impl OAuthService {
    /// Grant của khách, mới nhất trước; `user`: chỉ của một người.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        user: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<GrantView>, Error> {
        let read = tenant.db().read();
        let mut find = read.find::<GrantRow>();
        if let Some(user) = user {
            find = find.filter(GrantRow::USER_ID.eq(user));
        }
        let page = find.page(GrantRow::ID, page).await?;
        Ok(page.map(GrantView::from))
    }

    /// Thu hồi grant `id`; `own`: chỉ grant của chính người gọi (không thì cần quyền quản trị, kiểm ở handler).
    /// Đã thu hồi: giữ nguyên (gọi lại an toàn).
    pub(crate) async fn revoke(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        own: bool,
    ) -> Result<GrantView, Error> {
        require_person(principal)?;
        // Đọc dẫn tới một lần ghi (và trả trạng thái sau khi ghi): bản vừa commit, không phải bản sao có thể trễ.
        let row = tenant
            .db()
            .read_latest()
            .find::<GrantRow>()
            .filter(GrantRow::ID.eq(id))
            .one()
            .await?
            .filter(|row| !own || row.user_id == principal.user_id())
            .ok_or_else(|| grant_not_found(id))?;
        // Grant của người khác: người thu hồi phải có mọi permission chủ grant có (như thu hồi API key, khoá tài khoản),
        // không thì người chỉ có `auth.oauth_grants.manage` cắt được client của người quyền cao hơn. Chủ grant không
        // phải nhân sự (người dùng cuối): permission là đủ.
        if !own && row.user_id != principal.user_id() {
            self.require_covers_owner(tenant, principal, row.user_id).await?;
        }
        if row.revoked_at.is_some() {
            return Ok(row.into());
        }
        let transaction = tenant.db().begin_write().await?;
        revoke_in(&transaction, tenant, &self.outbox, Actor::from(principal), id, "revoked")
            .await?;
        transaction.commit().await?;
        let row = tenant
            .db()
            .read_latest()
            .find::<GrantRow>()
            .filter(GrantRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| grant_not_found(id))?;
        Ok(row.into())
    }
}

impl OAuthService {
    /// `require_covers` với chủ grant `owner` khi là nhân sự.
    async fn require_covers_owner(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        owner: Uuid,
    ) -> Result<(), Error> {
        use crate::user::entity::UserRow;
        let staff = tenant
            .db()
            .read()
            .find::<UserRow>()
            .filter(UserRow::ID.eq(owner))
            .filter(UserRow::REALM.eq("staff".to_owned()))
            .exists()
            .await?;
        if staff {
            self.roles.require_covers(tenant, caller, owner).await?;
        }
        Ok(())
    }
}

/// Thu hồi grant `id` do hệ thống (mã hay refresh token bị dùng lại, client tự thu hồi).
pub(crate) async fn revoke_grant(
    service: &OAuthService,
    tenant: &TenantContext,
    id: Uuid,
    reason: &'static str,
) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    revoke_in(&transaction, tenant, &service.outbox, Actor::system(), id, reason).await?;
    transaction.commit().await?;
    tracing::info!(grant_id = %id, reason, "OAuth grant revoked");
    Ok(())
}

/// Thu hồi một grant trong transaction của bên gọi: đánh dấu, xoá mọi token của nó, ghi event (một lần); grant con
/// của nó cũng vậy. `true` khi chính câu này thu hồi grant `id` (chưa bị thu hồi trước đó): bên gọi dựa vào đó để chỉ
/// một trong nhiều lượt đồng thời ghi event đi kèm (cảnh báo dùng lại).
pub(crate) async fn revoke_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    id: Uuid,
    reason: &'static str,
) -> Result<bool, Error> {
    let revoked = revoke_one(transaction, tenant, outbox, actor, id, reason).await?;
    // Grant con (đổi token, RFC 8693) chết theo cha. Chỉ một tầng: grant con không đổi tiếp được.
    // Đọc trên kết nối của transaction: thấy cả grant con vừa commit bởi một lần
    // đổi token đồng thời (lần đổi giữ dòng cha bằng câu `UPDATE` trước khi ghi con).
    let children: Vec<Uuid> = transaction
        .find::<GrantRow>()
        .filter(GrantRow::PARENT_GRANT_ID.eq(Some(id)))
        .filter(GrantRow::REVOKED_AT.is_null())
        .all()
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect();
    for child in children {
        revoke_one(transaction, tenant, outbox, actor, child, "parent_revoked").await?;
    }
    Ok(revoked)
}

/// Thu hồi mọi grant còn hiệu lực của người dùng `user_id` trong transaction của bên gọi (khoá, xoá, lấy lại tài
/// khoản, đăng xuất khắp nơi), mỗi grant như [`revoke_in`] (kèm grant con).
pub(crate) async fn revoke_user_grants_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
) -> Result<(), Error> {
    let ids: Vec<Uuid> = transaction
        .find::<GrantRow>()
        .filter(GrantRow::USER_ID.eq(user_id))
        .filter(GrantRow::REVOKED_AT.is_null())
        .all()
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect();
    for id in ids {
        revoke_in(transaction, tenant, outbox, actor, id, "account").await?;
    }
    Ok(())
}

/// Thu hồi đúng một grant (không xét con): đánh dấu, xoá token, ghi event (một lần). `true` khi câu này thu hồi.
async fn revoke_one(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    id: Uuid,
    reason: &'static str,
) -> Result<bool, Error> {
    let updated = transaction
        .update::<GrantRow>()
        .set(GrantRow::REVOKED_AT, Some(Timestamp::now()))
        .filter(GrantRow::ID.eq(id))
        .filter(GrantRow::REVOKED_AT.is_null())
        .exec()
        .await?;
    transaction.delete::<TokenRow>().filter(TokenRow::GRANT_ID.eq(id)).exec().await?;
    if updated == 1 {
        outbox.record(transaction, tenant, actor, subject(id), &revoked_event(id, reason)).await?;
    }
    Ok(updated == 1)
}

/// Event `auth.oauth_revoked` của grant `id`.
pub(super) fn revoked_event(id: Uuid, reason: &'static str) -> events::OauthRevoked {
    events::OauthRevoked {
        after: events::RevokedOauthGrant { grant_id: id, reason: reason.to_owned() },
    }
}

/// Grant `id` chưa bị thu hồi (hết hạn không tính); `None`: không có grant này. Đọc bản commit mới nhất.
pub(crate) async fn grant_active(tenant: &TenantContext, id: Uuid) -> Result<Option<bool>, Error> {
    let row =
        tenant.db().read_latest().find::<GrantRow>().filter(GrantRow::ID.eq(id)).one().await?;
    Ok(row.map(|row| row.revoked_at.is_none()))
}
