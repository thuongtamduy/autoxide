//! API key gắn đơn vị (`Principal::fence`) trên tài khoản: key chỉ thấy, chỉ quản tài khoản mà MỌI membership nằm trong
//! nhánh của key — một luật cho lệnh ghi (`require_covers`, gán role), đọc một tài khoản và danh sách. Thứ của cả khách,
//! không thuộc đơn vị nào (người dùng cuối, tài khoản mới tạo, định nghĩa role), thì key đó không đụng tới
//! ([`require_whole_tenant`]). Người trong phiên và key không gắn đơn vị (hay gắn nút gốc) không bị các chốt này xét.

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::{Col, Record};

use super::*;
use crate::permissions::USERS_READ;

/// `permission`, cho việc trên thứ của cả khách: key gắn đơn vị thì `org_out_of_scope`. Người khác như
/// [`Principal::require`] — KHÔNG đòi giữ ở nút gốc như [`Principal::require_at_root`].
pub(crate) fn require_whole_tenant(
    principal: &Principal,
    permission: &Permission,
) -> Result<(), Error> {
    match principal.fence() {
        Some(_) => principal.require_at_root(permission),
        None => principal.require(permission),
    }
}

/// Điều kiện của danh sách: tài khoản ở cột `user` thấy được với `caller`. Không rào: mọi dòng. Cùng luật với
/// [`belongs_to_branch`], thành câu con để trang và tổng tính ngay trong database.
pub(crate) fn visible_accounts<R: Record, H: Handle<Access = InTenant>>(
    handle: &H,
    tenant: &TenantContext,
    caller: &Principal,
    user: Col<R, Uuid>,
) -> Cond<R> {
    let Some(branch) = caller.fence() else { return Cond::all() };
    let within = || OrgTree::subtree(tenant, &[branch], UserRoleRow::ORG_ID);
    // `NOT (org_id IN …)` bỏ cả dòng `org_id` NULL, mà dòng đó là membership ở gốc: phải tính là ngoài nhánh.
    let beyond = Cond::any().with(UserRoleRow::ORG_ID.is_null()).with(!within());
    let working = handle.sub(UserRoleRow::USER_ID).filter(within());
    let elsewhere = handle.sub(UserRoleRow::USER_ID).filter(beyond);
    Cond::all().with(user.in_sub(working)).with(!user.in_sub(elsewhere))
}

impl RoleService {
    /// `Ok` khi `caller` được ĐỌC tài khoản `target` (của khách này): luôn được, trừ key gắn đơn vị khi tài khoản không
    /// chỉ thuộc nhánh của key (`org_out_of_scope`, như mọi dữ liệu ngoài phạm vi). Đọc bản vừa commit: người vừa rời nhánh
    /// không còn thấy được.
    pub(crate) async fn require_visible(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        target: Uuid,
    ) -> Result<(), Error> {
        let Some(branch) = caller.fence() else { return Ok(()) };
        if belongs_to_branch(&tenant.db().read_latest(), tenant, target, branch).await? {
            return Ok(());
        }
        // Có rào thì luôn là lỗi, nêu permission đọc tài khoản: `require_at_root` dựng đúng lời từ chối (kể cả khi là lệnh đã duyệt của agent).
        caller.require_at_root(&USERS_READ)
    }

    /// [`require_own_branch`] trên bản vừa commit, cho bước kiểm trước transaction ghi.
    pub(crate) async fn require_own_branch(
        &self,
        tenant: &TenantContext,
        actor: &Principal,
        target: Uuid,
    ) -> Result<(), Error> {
        require_own_branch(&tenant.db().read_latest(), tenant, actor, target).await
    }
}

/// Chốt của mọi lệnh ghi lên tài khoản `target`: key gắn đơn vị chỉ đụng tài khoản thuộc nhánh của nó; gán role cũng vậy, không
/// thì key tự kéo người chưa ở đơn vị nào vào nhánh mình rồi quản họ. Đứng TRƯỚC mọi câu trả lời khác về tài khoản đó
/// (không có, là tài khoản dịch vụ, là người dùng cuối, sai phiên bản): ID không có thật cũng nhận đúng lời từ chối này.
pub(super) async fn require_own_branch<
    H: Handle<Access = InTenant> + autoxide_kernel::db::Executor,
>(
    connection: &H,
    tenant: &TenantContext,
    actor: &Principal,
    target: Uuid,
) -> Result<(), Error> {
    let Some(branch) = actor.fence() else { return Ok(()) };
    if belongs_to_branch(connection, tenant, target, branch).await? {
        return Ok(());
    }
    let refused = target_has_more_permissions();
    // Lệnh agent đã được duyệt: rào là của key agent, người duyệt không có rào đó.
    let Some(alone) = actor.alone() else { return Err(refused) };
    let own = if alone.fence().is_none() { Ok(()) } else { Err(target_has_more_permissions()) };
    Err(who_lacks(refused, own))
}

/// Tài khoản `user` chỉ thuộc nhánh `branch`: có membership, và MỌI membership (kể cả role không có permission, chỉ cấm, đủ
/// điều kiện hay có điều kiện) ở đơn vị trong nhánh. Xét riêng với quyền: role không có permission nào thì không có gì để
/// so. Người chưa ở đơn vị nào là của cả khách, như membership ở gốc.
pub(super) async fn belongs_to_branch<
    H: Handle<Access = InTenant> + autoxide_kernel::db::Executor,
>(
    connection: &H,
    tenant: &TenantContext,
    user: Uuid,
    branch: OrgId,
) -> Result<bool, Error> {
    let rows = connection.find::<UserRoleRow>().filter(UserRoleRow::USER_ID.eq(user)).all().await?;
    let root = root_of(tenant.id());
    let units: std::collections::HashSet<OrgId> =
        rows.iter().map(|row| row.org_id.map_or(root, OrgId::from_uuid)).collect();
    if units.is_empty() {
        return Ok(false);
    }
    let units: Vec<OrgId> = units.into_iter().collect();
    let inside: std::collections::HashSet<OrgId> =
        OrgTree::ancestors_of(connection, tenant.id(), &units)
            .await?
            .into_iter()
            .filter_map(|(unit, above)| (above == branch).then_some(unit))
            .collect();
    Ok(units.iter().all(|unit| inside.contains(unit)))
}
