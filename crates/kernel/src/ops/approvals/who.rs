//! Who sees and who decides an approval request.

use super::*;

/// [`may_see`] in SQL, so the database skips what the caller may not see: the caller's own requests, and — for
/// a person — requests naming a permission the caller holds (`permissions` is a JSON array of names; a name is
/// matched with its quotes, `_` escaped). `may_see` still checks every row read.
pub(super) fn visible_to(principal: &Principal) -> sea_orm::sea_query::Condition {
    use sea_orm::sea_query::{Condition, LikeExpr};
    let mine = Expr::col(Alias::new("requested_by")).eq(principal.user_id());
    let mut visible = Condition::any().add(mine);
    // Yêu cầu của người khác chỉ hiện cho người quyết được: phiên đăng nhập.
    if principal.is_session()
        && matches!(principal.actor_kind(), ActorKind::Human | ActorKind::Support)
    {
        if principal.has_all_permissions() {
            return Condition::all();
        }
        for permission in principal.permissions() {
            let escaped = permission.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
            let pattern = LikeExpr::new(format!("%\"{escaped}\"%")).escape('\\');
            visible = visible.add(Expr::col(Alias::new("permissions")).like(pattern));
        }
    }
    visible
}

/// The caller sees the request: their own, or one they can decide with a permission (and is not an agent).
pub(super) fn may_see(principal: &Principal, approval: &ApprovalView) -> bool {
    approval.requested_by == principal.user_id() || may_decide(principal, approval)
}

/// The agent's reach for the command's permissions, kept with the request: who decides must reach at least as far
/// ([`covers_requester`]).
pub(super) fn requester_snapshot(
    principal: &Principal,
    permissions: &[String],
) -> Result<String, Error> {
    let only = principal.clone().only(permissions.iter().map(String::as_str));
    serde_json::to_string(&only.snapshot()).map_err(Error::internal)
}

/// Whether `approver` holds one of the command's permissions everywhere the agent held it when it asked: a branch
/// manager does not approve what an agent with tenant-wide reach may do across every branch. A request recorded
/// before the reach was kept (`requester` empty), or a command that needs no permission: nothing more to check.
//
// Người duyệt "có permission ở một đơn vị nào đó" là chưa đủ: lệnh của agent chạy với phạm vi của agent. Dùng lại
// `bounded_by` (phần cả hai cùng với tới): mỗi grant của agent còn nguyên sau khi cắt theo người duyệt ⇔ người duyệt
// phủ nó.
pub(super) async fn covers_requester(
    state: &ApprovalsState,
    tenant: &TenantContext,
    approver: &Principal,
    approval: &ApprovalView,
    requester: Option<&str>,
) -> Result<bool, Error> {
    let Some(requester) = requester.filter(|text| !text.is_empty()) else { return Ok(true) };
    if approval.permissions.is_empty() || approver.has_all_permissions() {
        return Ok(true);
    }
    let snapshot: crate::access::PrincipalSnapshot =
        serde_json::from_str(requester).map_err(Error::internal)?;
    let mut agent = snapshot.restore();
    let empty;
    let catalog = match &state.permissions {
        Some(catalog) => catalog,
        None => {
            empty = crate::access::PermissionCatalog::new(Vec::new()).map_err(|problems| {
                Error::internal(format!("empty permission catalog: {problems:?}"))
            })?;
            &empty
        }
    };
    // Key agent gắn một nhánh (fence) chỉ với tới trong nhánh đó: cắt grant theo nhánh trước khi so, để quản lý nhánh
    // duyệt được lệnh của agent nhánh mình.
    if let Some(fence) = agent.fence() {
        let grants = approval.permissions.iter().map(|permission| {
            (permission.clone(), crate::access::Grant::new(fence, crate::access::Scope::Subtree))
        });
        let limit = Principal::with_grants(agent.user_id(), grants).in_tenant(agent.tenant_id());
        agent = agent.bounded_by(tenant, &limit, catalog).await?;
    }
    let both = agent.clone().bounded_by(tenant, approver, catalog).await?;
    let reach = |principal: &Principal, permission: &str| {
        principal.grant_map().and_then(|map| map.get(permission).cloned()).unwrap_or_default()
    };
    // Chỉ xét permission agent thật sự giữ: người duyệt giữ một permission agent không có thì không "phủ" gì cả.
    let mut held = false;
    for permission in &approval.permissions {
        let wanted = reach(&agent, permission);
        if wanted.is_empty() {
            continue;
        }
        held = true;
        if approver.allows(permission)
            && wanted.iter().all(|grant| reach(&both, permission).contains(grant))
        {
            return Ok(true);
        }
    }
    // Agent không giữ permission nào của lệnh: handler từ chối nó, duyệt không mở thêm gì.
    Ok(!held)
}

/// Only a person signed in with a session decides approvals: never an API key, an OAuth client or an automation
/// rule (which runs with its creator's session-like principal).
pub(super) fn decides_at_all(principal: &Principal) -> bool {
    principal.is_session()
        && matches!(principal.actor_kind(), ActorKind::Human | ActorKind::Support)
        && !matches!(principal.access(), crate::access::AccessPath::Automation(_))
}

pub(super) fn may_decide(principal: &Principal, approval: &ApprovalView) -> bool {
    if !decides_at_all(principal) {
        return false;
    }
    // Lệnh không đòi permission nào (việc của chính người gọi: huỷ đơn của mình, trả tiền đơn của mình…): người
    // duyệt là chính chủ của agent, trong phiên đăng nhập của họ.
    if approval.permissions.is_empty() {
        return approval.requested_by == principal.user_id();
    }
    // Yêu cầu do module tạo (nâng quyền, hai người…): người xin không bao giờ tự duyệt.
    if approval.kind.is_some() && approval.requested_by == principal.user_id() {
        return false;
    }
    approval.permissions.iter().any(|permission| principal.allows(permission))
}

pub(super) async fn decidable(
    tenant: &TenantContext,
    principal: &Principal,
) -> Result<Vec<ApprovalView>, Error> {
    Ok(list_for(tenant, principal, Some("pending"))
        .await?
        .into_iter()
        .filter(|approval| may_decide(principal, approval))
        .collect())
}
