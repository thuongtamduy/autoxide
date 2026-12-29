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

/// The agent's reach for the command's permissions (for all it holds when the command weighs its caller), kept with the
/// request: who decides must reach at least as far ([`uncovered`]).
pub(super) fn requester_snapshot(
    principal: &Principal,
    permissions: &[String],
    catalog: Option<&crate::access::PermissionCatalog>,
) -> Result<String, Error> {
    let snapshot = if weighs_caller(catalog, permissions) {
        principal.snapshot()
    } else {
        principal.clone().only(permissions.iter().map(String::as_str)).snapshot()
    };
    serde_json::to_string(&snapshot).map_err(Error::internal)
}

/// Whether a command declaring `permissions` weighs everything its caller holds
/// ([`Permission::weighing_caller`](crate::access::Permission::weighing_caller)).
//
// Chưa đặt catalog hay tên catalog không biết: coi là có (phía chặt).
pub(super) fn weighs_caller(
    catalog: Option<&crate::access::PermissionCatalog>,
    permissions: &[String],
) -> bool {
    if permissions.is_empty() {
        return false;
    }
    let Some(catalog) = catalog else { return true };
    permissions.iter().any(|name| {
        catalog
            .iter()
            .find(|known| known.name() == name.as_str())
            .is_none_or(|known| known.weighs_caller())
    })
}

/// The first permission `approver` does not hold as the agent did; `None` when they may decide. They hold every one of
/// the command's permissions the agent held (every permission it held, for a command that weighs its caller,
/// [`weighs_caller`]), everywhere the agent held it when it asked: a branch manager does not approve what an agent with
/// tenant-wide reach may do across every branch, and holding one of two permissions the agent runs with is not enough.
/// What the agent held at the tenant's root ([`Principal::require_at_root`]), `approver` holds at the root too. A request
/// recorded before the reach was kept (`requester` empty), or a command that needs no permission: nothing more to check.
//
// Người duyệt "có permission ở một đơn vị nào đó" là chưa đủ: lệnh của agent chạy với phạm vi của agent. Mỗi grant của
// agent phải được grant của người duyệt phủ — một grant phủ, hay nhiều grant hẹp cùng phủ cả nhánh (`covered`); `own`
// là bản ghi của chính agent (chủ key), chỉ grant toàn khách / phủ cả cây phủ được nó khi người duyệt là người khác.
// Cây tổ chức đọc qua `tenant`: câu trả lời dẫn tới một lần ghi (quyết, dùng lượt duyệt) thì đưa `tenant.reading_latest()`.
pub(super) async fn uncovered(
    catalog: Option<&crate::access::PermissionCatalog>,
    tenant: &TenantContext,
    approver: &Principal,
    approval: &ApprovalView,
    requester: Option<&str>,
) -> Result<Option<String>, Error> {
    let Some(requester) = requester.filter(|text| !text.is_empty()) else { return Ok(None) };
    if approval.permissions.is_empty() || approver.has_all_permissions() {
        return Ok(None);
    }
    let first = || approval.permissions.first().cloned();
    // Rào nút chỉ có ở API key, mà API key không bao giờ quyết duyệt (`decides_at_all`): gặp thì không coi là phủ.
    if approver.fence().is_some() {
        return Ok(first());
    }
    let snapshot: crate::access::PrincipalSnapshot =
        serde_json::from_str(requester).map_err(Error::internal)?;
    let agent = snapshot.restore();
    let root = crate::tenancy::root_of(tenant.id());
    let grants_of = |principal: &Principal, permission: &str| -> Vec<crate::access::Grant> {
        match principal.grant_map() {
            Some(map) => map.get(permission).cloned().unwrap_or_default(),
            None if principal.allows(permission) => {
                vec![crate::access::Grant::new(root, crate::access::Scope::Tenant)]
            }
            None => Vec::new(),
        }
    };
    // Permission không theo nút (`scoped = false`) có hiệu lực cả khách dù grant ở đâu: ngoài việc đòi gốc (xét riêng
    // dưới đây) thì có nó là đủ. Tên catalog không biết coi là theo nút (phía chặt).
    let scoped = |permission: &str| {
        catalog.is_none_or(|catalog| {
            catalog
                .iter()
                .find(|known| known.name() == permission)
                .is_none_or(|known| known.is_scoped())
        })
    };
    let same_user = agent.user_id() == approver.user_id();
    // Lệnh khai nhiều permission: agent chạy với MỌI permission nó giữ trong số đó, nên người duyệt phải phủ từng cái
    // (phủ một cái là chưa đủ — vd agent giữ `a` cả khách, `b` một nhánh; quản lý nhánh có `b` không được duyệt).
    // Permission agent không giữ thì bỏ qua: nó không mở thêm gì cho lệnh.
    //
    // Lệnh xét cả người gọi (trao quyền, đụng tài khoản người khác) giữ bản chụp ĐỦ quyền của agent: người duyệt phủ hết, vì
    // handler so mọi quyền đó chứ không riêng permission khai. Yêu cầu do module tạo thì `reach` chỉ tính các permission
    // của yêu cầu (`NewApproval::reach`).
    let mut names: std::collections::BTreeSet<&str> =
        approval.permissions.iter().map(String::as_str).collect();
    if approval.kind.is_none() {
        match agent.grant_map() {
            Some(held) => names.extend(held.keys().map(String::as_str)),
            // Agent có mọi quyền, người duyệt thì không (đã xét ở trên).
            None => return Ok(first()),
        }
    }
    for permission in names {
        let mut wanted = grants_of(&agent, permission);
        // Key agent gắn một nhánh (fence) chỉ với tới trong nhánh đó: cắt grant theo nhánh trước khi so, để quản lý
        // nhánh duyệt được lệnh của agent nhánh mình.
        if let Some(fence) = agent.fence() {
            wanted = crate::access::within_fence(tenant, wanted, fence).await?;
        }
        if wanted.is_empty() {
            continue;
        }
        if !approver.allows(permission) {
            return Ok(Some(permission.to_owned()));
        }
        // Lệnh có đòi permission ở nút gốc không thì chỉ code của handler biết (`require_at_root`), lúc duyệt chưa chạy nó.
        // Agent giữ ở gốc thì lệnh có thể là việc đó, nên người duyệt cũng phải giữ ở gốc — cả với permission không
        // theo nút: grant ở nhánh có hiệu lực cả khách, trừ đúng những việc đòi gốc.
        if agent.holds_at_root(permission) && !approver.holds_at_root(permission) {
            return Ok(Some(permission.to_owned()));
        }
        if !scoped(permission) {
            continue;
        }
        let mine = grants_of(approver, permission);
        for grant in wanted {
            if !crate::access::covered(tenant, &mine, grant, same_user).await? {
                return Ok(Some(permission.to_owned()));
            }
        }
    }
    // Phủ hết mọi permission agent giữ (hay agent không giữ cái nào: handler từ chối nó, duyệt không mở thêm gì).
    Ok(None)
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

/// Whether the person who approved the agent's command `approval` could still approve it, asked when the agent sends the
/// command: an active account, still holding what [`may_decide`] and [`uncovered`] ask. `decider` is who they were
/// when they decided (`None`: approved before that was kept). Someone who came in from another tenant (delegation, support,
/// platform staff) is not asked again.
//
// Quyền THƯỜNG TRỰC (`principal_of`), không phải "lúc này": người duyệt ngoài giờ làm việc lúc agent gửi lại thì lần duyệt vẫn
// đứng. Người vào từ khách khác chỉ có quyền qua lối vào của một request (`Authenticator::enter`, xét cả địa chỉ máy của họ);
// không có request của họ thì kernel không có cách hỏi, nên giữ quyết định của họ — giới hạn ghi ở DECISIONS.
pub(super) async fn approver_still_decides(
    authenticator: Option<&dyn crate::access::Authenticator>,
    catalog: Option<&crate::access::PermissionCatalog>,
    tenant: &TenantContext,
    approval: &ApprovalView,
    requester: Option<&str>,
    decider: Option<&str>,
) -> Result<bool, Error> {
    // Lệnh không đòi permission nào: người duyệt là chính chủ của agent (`may_decide`), và credential của họ vừa xác thực
    // xong ở request này. Hỏi `principal_of` thì sai: người dùng cuối luôn là `None` ở đó.
    if approval.permissions.is_empty() {
        return Ok(true);
    }
    if let Some(decider) = decider {
        let decider: crate::access::PrincipalSnapshot =
            serde_json::from_str(decider).map_err(Error::internal)?;
        if came_from_elsewhere(&decider.restore()) {
            return Ok(true);
        }
    }
    // Không có ai để hỏi thì không coi là còn quyền (phía chặt).
    let (Some(authenticator), Some(approver)) = (authenticator, approval.decided_by) else {
        return Ok(false);
    };
    let Some(approver) = authenticator.principal_of(tenant, approver).await? else {
        return Ok(false);
    };
    // Cây tổ chức cũng đọc bản vừa commit: đơn vị vừa chuyển nhánh thì trưởng nhánh cũ không còn phủ nó.
    let latest = tenant.reading_latest();
    Ok(may_decide(&approver, approval)
        && uncovered(catalog, &latest, &approver, approval, requester).await?.is_none())
}

/// Whether `principal` came into this tenant from another one: platform staff, delegation or support.
fn came_from_elsewhere(principal: &Principal) -> bool {
    use crate::access::AccessPath;
    principal.operator_from().is_some()
        || matches!(principal.access(), AccessPath::Delegation(_) | AccessPath::Support(_))
}

/// Whether the way `principal` came into this tenant lets them decide `approval`: a request a module raised is decided
/// by the tenant's own people, signed in to it directly (403 `kernel.approval_members_only` otherwise). Shared by
/// `decide` and the inbox ([`decidable`]).
//
// Yêu cầu do module tạo (lệnh hai người, kích hoạt role, nhân sự nền tảng xin vào) do người của chính khách quyết: nhân
// sự nền tảng vào bằng lần cấp hỗ trợ hay người khách cha vào bằng uỷ quyền không làm "người thứ hai" cho nhân viên của
// khách. Không nằm trong `may_decide`: `may_see` dùng hàm đó, người ấy vẫn được thấy yêu cầu và nhận 403 nói rõ lý do,
// không phải 404.
pub(super) fn decides_from_here(principal: &Principal, approval: &ApprovalView) -> bool {
    approval.kind.is_none()
        || (principal.access() == crate::access::AccessPath::Direct
            && principal.operator_from().is_none())
}

/// Clears `approval.details` unless the caller may read them: the agent's owner through the very credential that asked
/// (or in their own session), or a person who may decide it AND reaches as far as the agent (`requester`, see
/// [`uncovered`]). The rest of the request stays visible as before ([`may_see`]).
//
// `details` mang dữ liệu cá nhân (người nhận, bcc…): "thấy yêu cầu" (có một permission của lệnh ở đâu đó) chưa đủ —
// quản lý một nhánh không quyết được lệnh của agent phạm vi cả khách thì cũng không đọc nội dung lệnh. Key agent khác
// của cùng người không đọc được nội dung lệnh của key này.
pub(super) async fn show_details(
    state: &ApprovalsState,
    tenant: &TenantContext,
    principal: &Principal,
    approval: &mut ApprovalView,
    requester: Option<&str>,
) -> Result<(), Error> {
    if approval.details.is_none() {
        return Ok(());
    }
    let own = approval.requested_by == principal.user_id()
        && principal
            .credential_id()
            .is_none_or(|credential| approval.api_key_id == Some(credential));
    if own {
        return Ok(());
    }
    if !(may_decide(principal, approval)
        && uncovered(state.permissions.as_ref(), tenant, principal, approval, requester)
            .await?
            .is_none())
    {
        approval.details = None;
    }
    Ok(())
}

/// Requests the inbox shows and counts at most, and pages read to find them.
const INBOX: usize = 200;
const PAGES: usize = 20;

/// The pending requests the caller can decide right now, newest first: [`may_decide`], from where they came in
/// ([`decides_from_here`]), and reaching as far as who asked ([`uncovered`]) — a branch manager's inbox does not show (or count) what another branch asks.
//
// Lọc phạm vi TRONG vòng đọc: lấy một trang rồi mới lọc thì vài trăm lệnh mới hơn của agent nhánh khác che hết việc của
// nhánh mình.
pub(super) async fn decidable(
    state: &ApprovalsState,
    tenant: &TenantContext,
    principal: &Principal,
) -> Result<Vec<ApprovalView>, Error> {
    // Một agent lặp nhiều lệnh thì cùng phạm vi, cùng permission: mỗi cặp chỉ xét một lần.
    let mut judged: std::collections::HashMap<(Option<String>, Vec<String>), bool> =
        std::collections::HashMap::new();
    let mut mine = Vec::new();
    let mut before = None;
    for _ in 0..PAGES {
        let page = pending_page(tenant, principal, before).await?;
        let last = page.len() < usize::try_from(PENDING_PAGE).unwrap_or(usize::MAX);
        before = page.last().map(|(approval, _)| approval.id);
        for (approval, requester) in page {
            if !may_decide(principal, &approval) || !decides_from_here(principal, &approval) {
                continue;
            }
            let key = (requester, approval.permissions.clone());
            let covers = match judged.get(&key) {
                Some(covers) => *covers,
                None => {
                    let requester = key.0.as_deref();
                    let catalog = state.permissions.as_ref();
                    let covers = uncovered(catalog, tenant, principal, &approval, requester)
                        .await?
                        .is_none();
                    judged.insert(key, covers);
                    covers
                }
            };
            if covers {
                mine.push(approval);
            }
            if mine.len() == INBOX {
                return Ok(mine);
            }
        }
        if last {
            return Ok(mine);
        }
    }
    tracing::warn!(tenant_id = %tenant.id(), "too many pending approval requests: the inbox may miss older ones");
    Ok(mine)
}
