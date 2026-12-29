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

/// Everything the agent may do as it asks, kept with the request: who decides must reach at least as far for the
/// command's permissions ([`uncovered`]), and the approved command runs with no more than this.
pub(super) fn requester_snapshot(principal: &Principal) -> Result<String, Error> {
    serde_json::to_string(&principal.snapshot()).map_err(Error::internal)
}

/// The first of the command's permissions `approver` does not hold as the agent did; `None` when they may decide. They
/// hold every one the agent held, everywhere the agent held it when it asked: a branch manager does not approve what an
/// agent with tenant-wide reach may do across every branch, and holding one of two permissions the agent runs with is not
/// enough. What the agent held at the tenant's root ([`Principal::require_at_root`]), `approver` holds at the root too. A
/// request recorded before the reach was kept (`requester` empty), or a command that needs no permission: nothing more to
/// check.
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
    // Thứ handler xét THÊM ngoài permission khai (quyền của role được trao, quyền gửi ra ngoài…) thì lúc này chưa ai biết: lần
    // chạy bị cắt theo quyền của người duyệt (`Approver`), nên handler tự từ chối thứ họ không có.
    for permission in approval.permissions.iter().map(String::as_str) {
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

/// Who approved an agent's command, with what they may do: the command runs with no more than that.
//
// Handler xét gì cũng xét trên phần chung của agent và người duyệt, nên không ai duyệt được việc chính họ bị từ chối, và module
// không phải khai hay nhớ gì. Không chọn cách khai trước "lệnh này xét thêm quyền kia": quên khai là hở.
pub(super) enum Approver {
    /// The agent's own owner, for a command that needs no permission.
    Owner,
    /// Someone else: of the tenant, with what they could do both when they decided and now; or who came in from another
    /// tenant, as they were when they decided.
    Person(Box<Principal>),
}

/// The person who approved the agent's command `approval`, when they could still approve it, asked when the agent sends the
/// command: an active account, still holding what [`may_decide`] and [`uncovered`] ask. `decider` is who they were
/// when they decided (`None`: approved before that was kept): the command gets no more than that either. Someone who came in
/// from another tenant (delegation, support, platform staff) is not asked again.
//
// Quyền THƯỜNG TRỰC (`principal_of`), không phải "lúc này": người duyệt ngoài giờ làm việc lúc agent gửi lại thì lần duyệt vẫn
// đứng. Nhưng quyền thường trực gồm cả role mà điều kiện (giờ, địa chỉ) lúc duyệt không cho họ dùng, nên cắt thêm theo bản chụp
// lúc duyệt: duyệt không cho agent thứ họ không tự làm được ngay lúc đó. Người vào từ khách khác chỉ có quyền qua lối vào của một request (`Authenticator::enter`, xét cả địa chỉ máy của họ);
// không có request của họ thì kernel không có cách hỏi, nên giữ quyết định của họ — giới hạn ghi ở DECISIONS.
pub(super) async fn approver_still_decides(
    authenticator: Option<&dyn crate::access::Authenticator>,
    catalog: Option<&crate::access::PermissionCatalog>,
    tenant: &TenantContext,
    approval: &ApprovalView,
    requester: Option<&str>,
    decider: Option<&str>,
) -> Result<Option<Approver>, Error> {
    // Lệnh không đòi permission nào: người duyệt là chính chủ của agent (`may_decide`), và credential của họ vừa xác thực
    // xong ở request này. Hỏi `principal_of` thì sai: người dùng cuối luôn là `None` ở đó.
    if approval.permissions.is_empty() {
        return Ok(Some(Approver::Owner));
    }
    let decider = decider
        .map(serde_json::from_str::<crate::access::PrincipalSnapshot>)
        .transpose()
        .map_err(Error::internal)?
        .map(|decider| decider.restore());
    if let Some(decider) = &decider
        && came_from_elsewhere(decider)
    {
        return Ok(Some(Approver::Person(Box::new(decider.clone()))));
    }
    // Không có ai để hỏi thì không coi là còn quyền (phía chặt).
    let (Some(authenticator), Some(approver)) = (authenticator, approval.decided_by) else {
        return Ok(None);
    };
    let Some(approver) = authenticator.principal_of(tenant, approver).await? else {
        return Ok(None);
    };
    // Cây tổ chức cũng đọc bản vừa commit: đơn vị vừa chuyển nhánh thì trưởng nhánh cũ không còn phủ nó.
    let latest = tenant.reading_latest();
    let still = may_decide(&approver, approval)
        && uncovered(catalog, &latest, &approver, approval, requester).await?.is_none();
    if !still {
        return Ok(None);
    }
    let approver = match decider {
        Some(decider) => common(&latest, approver, &decider, catalog).await?,
        None => approver,
    };
    Ok(Some(Approver::Person(Box::new(approver))))
}

/// What `principal` and `limit` may both do: the permissions, and the roles records are shared with.
pub(super) async fn common(
    tenant: &TenantContext,
    principal: Principal,
    limit: &Principal,
    catalog: Option<&crate::access::PermissionCatalog>,
) -> Result<Principal, Error> {
    // Chưa đặt catalog: catalog rỗng — `bounded_by` coi tên lạ là theo phạm vi, tức mọi permission đều bị cắt theo bản
    // chụp (đúng doc `Extras::permissions`).
    let empty;
    let catalog = match catalog {
        Some(catalog) => catalog,
        None => {
            empty = crate::access::PermissionCatalog::new(Vec::new()).map_err(|problems| {
                Error::internal(format!("empty permission catalog: {problems:?}"))
            })?;
            &empty
        }
    };
    let mut both = principal.bounded_by(tenant, limit, catalog).await?;
    both.narrow_sharing_to(limit);
    Ok(both)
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
