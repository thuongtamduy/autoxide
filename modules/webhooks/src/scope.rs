//! Phạm vi của endpoint (mô hình mối đe doạ 04/12, cách ly nhánh).
//!
//! Endpoint thuộc một nút của cây tổ chức:
//!
//! - **nút gốc** (`org_id` NULL): endpoint của cả khách. Tạo / sửa cần `webhooks.manage` và `stream_permission` của
//!   từng event ở độ sâu cả khách; endpoint là cấu hình của khách, không có chủ, nhận event của mọi nhánh như trước.
//! - **nút nhánh**: người quản lý một nhánh tạo được, với quyền ở chính nút đó. Endpoint có chủ (người tạo, hay người
//!   sửa / bật lại sau cùng) cùng bản chụp quyền của họ. Mỗi event, [`Owners::verdict`] kiểm: event nêu nút nằm
//!   trong nhánh, chủ còn tài khoản, credential họ dùng còn hiệu lực, còn `webhooks.manage` ở nút của endpoint và
//!   còn thấy event ở nút của nó (`webhooks.manage` và `stream_permission` ở đó). Mất tài khoản / credential / quyền thì endpoint tạm dừng
//!   (event `webhooks.endpoint_paused`); event ngoài nhánh hay không nêu nút thì chỉ bỏ qua.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::Decision;
use autoxide_kernel::access::{
    AccessPath, OrgTarget, Permission, Principal, PrincipalSnapshot, Scope,
};
use autoxide_kernel::db::Executor;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Delivered;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::unstable::access::{Authenticator, PermissionCatalog};
use autoxide_kernel::unstable::event::EventCatalog;
use uuid::Uuid;

use crate::permissions::WEBHOOKS_MANAGE;
use crate::service::{ALL_EVENTS, Endpoint};

/// Lý do máy chủ tự tắt endpoint nhánh (cột `paused_reason`, trường cùng tên của API và event).
pub(crate) const OWNER_UNAVAILABLE: &str = "owner_unavailable";
pub(crate) const PERMISSION_LOST: &str = "permission_lost";
pub(crate) const CREDENTIAL_REVOKED: &str = "credential_revoked";
/// Endpoint có từ trước khi endpoint có phạm vi (migration `m0009`): chờ người quản lý cả khách rà rồi bật lại.
pub(crate) const REVIEW_AFTER_UPGRADE: &str = "review_after_upgrade";

/// Nút của endpoint (`None`: gốc của khách).
pub(crate) fn node(tenant: &TenantContext, org: Option<Uuid>) -> OrgId {
    org.map_or_else(|| root_of(tenant.id()), OrgId::from_uuid)
}

/// Đích kiểm quyền cho endpoint ở nút `org`.
pub(crate) fn target(tenant: &TenantContext, org: Option<Uuid>) -> OrgTarget {
    OrgTarget::new(node(tenant, org), None)
}

/// Endpoint ở nút `org` có phải endpoint của một nhánh (không phải của cả khách) không.
pub(crate) fn is_branch(tenant: &TenantContext, org: Option<Uuid>) -> bool {
    node(tenant, org) != root_of(tenant.id())
}

/// Nút cho endpoint mới khi người tạo không nêu: gốc khi họ quản lý webhook cho cả khách, nút duy nhất của họ khi
/// chỉ quản lý một nút; quản lý ở nhiều nút thì phải nêu (`webhooks.org_required`).
pub(crate) fn default_org(tenant: &TenantContext, principal: &Principal) -> Result<OrgId, Error> {
    let grants = principal.grants(&WEBHOOKS_MANAGE);
    let tenant_wide = grants.iter().any(|grant| grant.scope == Scope::Tenant);
    if grants.is_empty() || (tenant_wide && principal.fence().is_none()) {
        return Ok(root_of(tenant.id()));
    }
    principal.home_org(tenant.id(), &WEBHOOKS_MANAGE).ok_or_else(|| {
        Error::validation(vec![FieldError::new(
            "org_id",
            "webhooks.org_required",
            "is required: you manage webhooks in several units, so name one",
        )])
    })
}

/// Cột chủ của endpoint ở nút `org`: nhánh thì người gọi, credential của họ và bản chụp quyền; cả khách thì không ai.
pub(crate) struct Owner {
    pub id: Option<Uuid>,
    pub credential: Option<Uuid>,
    pub limit: Option<String>,
}

impl Owner {
    pub(crate) fn of(
        tenant: &TenantContext,
        org: Option<Uuid>,
        principal: &Principal,
    ) -> Result<Self, Error> {
        if !is_branch(tenant, org) {
            // Endpoint cả khách không dừng khi người tạo nghỉ (cấu hình của khách), nhưng giữ API key / grant OAuth
            // đã tạo / trỏ nó: key lộ bị thu hồi thì endpoint nó dựng cũng dừng. Người tạo được ghi làm người nhận
            // trách nhiệm cho event mang dữ liệu cá nhân (`Owners::tenant_verdict`): họ mất quyền đọc không che thì
            // riêng các event đó ngừng. Người / credential của khách khác (uỷ quyền, hỗ trợ, nhân sự nền tảng vào khách
            // này) không tra được ở đây: không giữ — event mang dữ liệu cá nhân không giao.
            let outside = principal.operator_from().is_some()
                || matches!(principal.access(), AccessPath::Delegation(_) | AccessPath::Support(_));
            let credential =
                principal.credential_id().filter(|_| principal.operator_from().is_none());
            if outside {
                return Ok(Owner { id: None, credential, limit: None });
            }
            let limit = serde_json::to_string(&principal.snapshot()).map_err(Error::internal)?;
            return Ok(Owner { id: Some(principal.user_id()), credential, limit: Some(limit) });
        }
        // Chủ endpoint nhánh được kiểm lại mỗi event bằng `principal_of` ở khách này: người vào từ khách khác (uỷ quyền,
        // quyền hỗ trợ, nhân sự nền tảng) không có tài khoản ở đây, endpoint sẽ tự tạm dừng ngay ở event đầu. Từ chối
        // rõ ràng từ lúc tạo / nhận endpoint thay vì để nó chết lặng.
        if principal.operator_from().is_some()
            || matches!(principal.access(), AccessPath::Delegation(_) | AccessPath::Support(_))
        {
            return Err(Error::forbidden(
                "webhooks.owner_outside_tenant",
                "A unit's webhook answers to one person of this tenant, and you entered from another tenant. Ask a \
                 person of this tenant who manages webhooks in that unit to create or change it, or use a \
                 tenant-wide webhook.",
            ));
        }
        let limit = serde_json::to_string(&principal.snapshot()).map_err(Error::internal)?;
        Ok(Owner {
            id: Some(principal.user_id()),
            credential: principal.credential_id().filter(|_| principal.operator_from().is_none()),
            limit: Some(limit),
        })
    }
}

/// Người gọi được quản lý endpoint ở nút `org` (`webhooks.manage` ở đó, nút còn mở) và được tự xem từng event trong
/// `events` qua luồng event ở chính nút đó (`stream_permission`; `*`: mọi event có permission như vậy) — không thì
/// webhook thành đường vòng đọc event mà luồng event chặn. Gọi TRONG transaction ghi. Lỗi: 403 `permission_denied`
/// nêu permission thiếu, hay `org_out_of_scope` khi chỉ có ở nút khác.
pub(crate) async fn authorize<D: Executor>(
    transaction: &D,
    tenant: &TenantContext,
    principal: &Principal,
    org: Option<Uuid>,
    events: &[String],
    catalog: &EventCatalog,
) -> Result<(), Error> {
    let target = target(tenant, org);
    principal.require_write_at(transaction, &WEBHOOKS_MANAGE, target).await?;
    let all = events.iter().any(|event| event.trim() == ALL_EVENTS);
    for info in catalog.iter() {
        if !all && !events.iter().any(|event| event.trim() == info.name()) {
            continue;
        }
        // `stream_permission` của event, cộng quyền dữ liệu cá nhân khi payload mang email, số điện thoại…
        // (`EventInfo::reader_permissions`): endpoint chuyển payload ra ngoài, nên người tạo phải tự đọc được nó.
        for permission in info.reader_permissions() {
            principal.require_at(transaction, &permission, target).await?;
        }
    }
    Ok(())
}

/// Endpoint nhánh làm gì với một event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Deliver,
    /// Event ngoài nhánh, không nêu nút, hay chủ không được thấy ở nút của event: không gửi.
    Skip,
    /// Chủ không còn đứng sau endpoint được: tắt endpoint với lý do này.
    Pause(&'static str),
}

/// Kiểm lại chủ của endpoint nhánh lúc giao.
pub(crate) struct Owners {
    /// Bộ xác thực module `auth` công bố (`None`: không có — chủ không tra được, endpoint nhánh tạm dừng).
    pub authenticator: Option<Arc<dyn Authenticator>>,
    pub permissions: PermissionCatalog,
    /// Tên event → `stream_permission`.
    pub stream: HashMap<&'static str, Permission>,
    /// Tên event → quyền dữ liệu cá nhân của payload (`EventInfo::personal`).
    pub personal: HashMap<&'static str, Permission>,
}

impl Owners {
    pub(crate) fn new(
        authenticator: Option<Arc<dyn Authenticator>>,
        permissions: PermissionCatalog,
        catalog: &EventCatalog,
    ) -> Self {
        let stream = catalog
            .iter()
            .filter_map(|info| info.stream_permission().map(|permission| (info.name(), permission)))
            .collect();
        let personal = catalog
            .iter()
            .filter_map(|info| {
                info.personal_permission().map(|permission| (info.name(), permission))
            })
            .collect();
        Owners { authenticator, permissions, stream, personal }
    }

    /// Endpoint nhánh `endpoint` có được nhận `event` không. Chỉ gọi cho endpoint nhánh ([`is_branch`]).
    pub(crate) async fn verdict(
        &self,
        tenant: &TenantContext,
        endpoint: &Endpoint,
        event: &Delivered,
    ) -> Result<Verdict, Error> {
        let org = node(tenant, endpoint.org_id);
        // Cây tổ chức và chia sẻ đọc qua handle đọc (quyền của chủ thì bộ xác thực tự đọc bản mới nhất).
        let read = tenant.db().read();
        let Some(event_org) = event.org_id() else { return Ok(Verdict::Skip) };
        if event_org != org && !OrgTree::is_within(&read, tenant.id(), event_org, &[org]).await? {
            return Ok(Verdict::Skip);
        }
        let owner = match self.owner(tenant, endpoint).await? {
            Ok(owner) => owner,
            Err(reason) => return Ok(Verdict::Pause(reason)),
        };
        // Chủ vẫn quản lý được chính endpoint (ở nút của nó).
        if owner.check(&read, &WEBHOOKS_MANAGE, OrgTarget::new(org, None)).await? != Decision::Allow
        {
            return Ok(Verdict::Pause(PERMISSION_LOST));
        }
        // Và được thấy event ở nút nơi nó xảy ra: `webhooks.manage` ở đó (nút con có thể ngoài độ sâu của họ), cộng
        // `stream_permission` của event nếu có. Thiếu hẳn permission (mọi nút): tạm dừng; chỉ ngoài phạm vi: bỏ qua.
        let mut needed = vec![WEBHOOKS_MANAGE];
        needed.extend(self.stream.get(event.name.as_str()).copied());
        for permission in &needed {
            match owner.check(&read, permission, OrgTarget::new(event_org, None)).await? {
                Decision::Allow => {}
                Decision::Missing => return Ok(Verdict::Pause(PERMISSION_LOST)),
                _ => return Ok(Verdict::Skip),
            }
        }
        // Payload mang dữ liệu cá nhân: chủ thiếu quyền đọc không che (ở nút của event) thì chỉ bỏ qua event đó — mọi
        // event khác vẫn giao, endpoint không dừng.
        if let Some(personal) = self.personal.get(event.name.as_str())
            && owner.check(&read, personal, OrgTarget::new(event_org, None)).await?
                != Decision::Allow
        {
            return Ok(Verdict::Skip);
        }
        Ok(Verdict::Deliver)
    }

    /// Endpoint cả khách: tạm dừng khi API key / grant OAuth đã tạo hay trỏ nó (`owner_credential`) bị thu hồi;
    /// không thì giao như trước. Event mang dữ liệu cá nhân chỉ giao khi người nhận trách nhiệm endpoint (`owner_id`)
    /// HIỆN còn quyền đọc không che cho cả khách; không có ai (endpoint cũ, người vào từ khách khác) hay họ mất quyền:
    /// bỏ qua riêng event đó.
    pub(crate) async fn tenant_verdict(
        &self,
        tenant: &TenantContext,
        endpoint: &Endpoint,
        event: &Delivered,
    ) -> Result<Verdict, Error> {
        if let (Some(authenticator), Some(credential)) =
            (&self.authenticator, endpoint.owner_credential)
            && !authenticator.credential_active(tenant, credential).await?
        {
            return Ok(Verdict::Pause(CREDENTIAL_REVOKED));
        }
        if let Some(personal) = self.personal.get(event.name.as_str()) {
            let Ok(owner) = self.owner(tenant, endpoint).await? else {
                return Ok(Verdict::Skip);
            };
            let root = OrgTarget::new(root_of(tenant.id()), None);
            if owner.check(&tenant.db().read(), personal, root).await? != Decision::Allow {
                return Ok(Verdict::Skip);
            }
        }
        Ok(Verdict::Deliver)
    }

    /// Quyền HIỆN TẠI của chủ, giới hạn bởi bản chụp lúc họ nhận endpoint (quyền được nới sau đó không tới endpoint);
    /// `Err(lý do)` khi không còn ai đứng sau endpoint.
    async fn owner(
        &self,
        tenant: &TenantContext,
        endpoint: &Endpoint,
    ) -> Result<Result<Principal, &'static str>, Error> {
        let (Some(authenticator), Some(user)) = (&self.authenticator, endpoint.owner_id) else {
            return Ok(Err(OWNER_UNAVAILABLE));
        };
        if let Some(credential) = endpoint.owner_credential
            && !authenticator.credential_active(tenant, credential).await?
        {
            return Ok(Err(CREDENTIAL_REVOKED));
        }
        let Some(current) = authenticator.principal_of(tenant, user).await? else {
            return Ok(Err(OWNER_UNAVAILABLE));
        };
        let Some(raw) = &endpoint.owner_limit else { return Ok(Ok(current)) };
        let limit: PrincipalSnapshot = serde_json::from_str(raw).map_err(Error::internal)?;
        let limit = limit.restore();
        let mut bounded = current.bounded_by(tenant, &limit, &self.permissions).await?;
        if let Some(fence) = limit.fence() {
            bounded = bounded.with_fence(fence);
        }
        Ok(Ok(bounded))
    }
}
