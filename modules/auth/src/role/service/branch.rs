//! API key gắn đơn vị (`Principal::fence`) trên tài khoản: key chỉ thấy, chỉ quản tài khoản mà MỌI membership nằm trong
//! nhánh của key — một luật cho lệnh ghi (`require_covers`, gán role), đọc một tài khoản và danh sách. Thứ của cả khách,
//! không thuộc đơn vị nào (người dùng cuối, tài khoản mới tạo, định nghĩa role), thì key đó không đụng tới
//! ([`require_whole_tenant`]). Người trong phiên và key không gắn đơn vị (hay gắn nút gốc) không bị các chốt này xét.

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::{Col, Record};

use super::*;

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
    /// không còn thấy được. `permission`: permission của lần đọc, `caller` đã có; lời từ chối nêu đúng nó.
    pub(crate) async fn require_visible(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        permission: &Permission,
        target: Uuid,
    ) -> Result<(), Error> {
        let Some(branch) = caller.fence() else { return Ok(()) };
        if belongs_to_branch(&tenant.db().read_latest(), tenant, target, branch).await? {
            return Ok(());
        }
        // Có rào thì luôn là lỗi: `require_at_root` dựng đúng lời từ chối.
        caller.require_at_root(permission)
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

impl RoleService {
    /// `caller` làm một lệnh ghi trên tài khoản người khác: service ghi xét lại quyền của họ trong transaction ([`By::recheck`]).
    pub(crate) fn by<'a>(&'a self, caller: &'a Principal) -> By<'a> {
        By::Caller(caller, self)
    }
}

/// Bên ra một lệnh ghi lên MỘT tài khoản. Service ghi nhận nó thay cho [`Actor`] trần để tự xét lại phạm vi của key dưới
/// khoá ([`recheck`](Self::recheck)): bước kiểm ở tầng trên chạy trước transaction; giữa hai lúc tài khoản có thể rời nhánh, được
/// thêm quyền, và người gọi có thể bị rút quyền.
// Chỉ `Actor` có `From`: bên gọi viết thẳng `Actor::user(id)`; người gọi thật phải qua `RoleService::by`, không quên được phần
// xét quyền.
#[derive(Clone, Copy)]
pub(crate) enum By<'a> {
    /// Người gọi làm trên tài khoản người khác (REST, MCP), dựng bằng [`RoleService::by`].
    Caller(&'a Principal, &'a RoleService),
    /// Chủ tài khoản hay hệ thống (job, lệnh CLI): không có key nào để xét.
    Actor(Actor),
}

impl From<Actor> for By<'_> {
    fn from(actor: Actor) -> Self {
        By::Actor(actor)
    }
}

impl By<'_> {
    /// Người làm ghi vào event.
    pub(crate) fn actor(&self) -> Actor {
        match self {
            By::Caller(caller, _) => Actor::from(*caller),
            By::Actor(actor) => *actor,
        }
    }

    /// Gọi ĐẦU transaction ghi, trước mọi khoá khác: xem [`RoleService::recheck_covers`].
    pub(crate) async fn recheck(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        target: Uuid,
    ) -> Result<(), Error> {
        match self {
            By::Caller(caller, roles) => {
                roles.recheck_covers(transaction, tenant, caller, target).await
            }
            By::Actor(_) => Ok(()),
        }
    }
}

/// [`require_own_branch`] dưới khoá: với key gắn đơn vị, khoá dòng người dùng `target` rồi role toàn quyền (thứ tự khoá
/// chung, `lock_admin_roles`) — mọi lần đổi membership và lần xoá role (gỡ membership theo) lấy một trong hai — rồi giữ cây đơn vị
/// đứng yên (`FOR SHARE` ở nút gốc; lệnh dời đơn vị khoá chính dòng đó trước tiên), rồi mới xét nhánh. Nhờ vậy cả membership của tài
/// khoản lẫn chỗ của đơn vị nó làm không đổi cho tới khi lệnh ghi commit: lần dời đang chạy thì chờ nó xong rồi xét trên cây mới,
/// lần dời tới sau thì chờ lệnh này. Không có rào thì không khoá, không đọc gì.
pub(super) async fn recheck_own_branch(
    transaction: &TenantTx,
    tenant: &TenantContext,
    caller: &Principal,
    target: Uuid,
) -> Result<(), Error> {
    if caller.fence().is_none() {
        return Ok(());
    }
    crate::user::lock_row_in(transaction, target).await?;
    lock_admin_roles(transaction).await?;
    // Nút gốc không đóng băng được, nên câu này chỉ khoá; khách chưa có cây thì không khoá gì.
    OrgTree::ensure_writable(transaction, tenant.id(), root_of(tenant.id())).await?;
    require_own_branch(transaction, tenant, caller, target).await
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
    // Lệnh agent đã được duyệt cũng vậy: rào là của key agent (người duyệt ở trong phiên, không có rào), nên không nói là vì
    // người duyệt.
    Err(target_has_more_permissions())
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
