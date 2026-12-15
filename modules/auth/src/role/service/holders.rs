//! Ai giữ một permission ở một nút (`PermissionHolders` của kernel): danh sách người cho module khác gửi thông báo,
//! giao việc theo quyền mà không phụ thuộc module này.
//!
//! Luật PHẢI trùng với lúc dựng quyền của một người (`principal.rs`: `principal_on` + `principal_from_rows`) rồi kiểm
//! `require_at(X, OrgTarget::unowned(Y))` — test đối chiếu (`holders_tests.rs`) so từng người trên cây, role, membership
//! sinh ngẫu nhiên. Sửa một bên thì sửa bên kia. Những điểm phải khớp:
//!
//! - cấm (`effect = deny`) ở BẤT KỲ membership nào của người đó thắng mọi cấp, kể cả role toàn quyền, role chờ MFA, role
//!   đủ điều kiện chưa kích hoạt;
//! - `effect` khác `deny` là cấp; độ sâu lạ coi như `tenant` (như `Scope::parse(...).unwrap_or(Scope::Tenant)`);
//! - permission không theo nút: mọi grant có hiệu lực cả khách;
//! - role toàn quyền (`all_permissions`): mọi permission của danh mục, ở nút gốc, độ sâu `tenant`;
//! - role đòi MFA chỉ có hiệu lực khi tài khoản đã có TOTP đã xác nhận hay passkey;
//! - membership đủ điều kiện chỉ có hiệu lực khi có lần kích hoạt `active` đang trong hạn cho đúng (người, role, nút);
//! - điều kiện IP / khung giờ của membership coi như thoả (như quyền của việc chạy ngoài request, `facts = None`);
//! - `org_id` NULL là nút gốc.
//!
//! Số câu: chuỗi nút cha của Y (một câu theo index closure), các lần kích hoạt đang chạy của role cấp X (thường rỗng),
//! rồi MỘT câu cho trang (các điều kiện là câu con, không đọc theo từng người). Không phụ thuộc số người trong khách.

use super::activation::{ACTIVE, ActivationRow};
use super::*;
use autoxide_kernel::unstable::access::{Holder, HolderKind, HolderQuery};
use autoxide_kernel::unstable::tenancy::ensure_serving;

use crate::mfa::entity::TotpRow;
use crate::passkey::entity::PasskeyRow;
use crate::user::entity::SERVICE;

/// Một trang người của khách `tenant` giữ `query.permission` ở `query.unit` (hợp đồng ở `PermissionHolders` của
/// kernel). `allowed`: rào quyền của khách (`None`: không rào).
pub(crate) async fn holders(
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    allowed: Option<&BTreeSet<String>>,
    query: &HolderQuery,
    page: &PageRequest,
) -> Result<Page<Holder>, Error> {
    // Khách tạm khoá / bảo trì: lỗi như một request tới khách đó (bên gọi thử lại sau), không phải "không ai".
    ensure_serving(tenant)?;
    // Bản vừa commit: người vừa bị khoá, gỡ role, hết kích hoạt không được liệt kê (như quyền của việc chạy nền).
    let read = tenant.db().read_latest();
    let root = root_of(tenant.id());
    let unit = query.unit;
    // Chuỗi nút cha (kể cả chính nó) đọc từ bảng closure, như `Reach::covers` tra `subtree`; rỗng: nút không có trong
    // cây — nút gốc vẫn là một nút của khách (kernel coi gốc luôn có, kể cả trước khi dựng cây).
    let ancestors = OrgTree::ancestors(&read, tenant.id(), unit).await?;
    if ancestors.is_empty() && unit != root {
        OrgTree::ensure_exists(&read, tenant.id(), unit).await?;
    }
    let name = query.permission.name();
    // Permission ngoài danh mục (module khai nó không bật) hay ngoài rào của khách: không ai dùng được.
    if !catalog.contains(name) || allowed.is_some_and(|allowed| !allowed.contains(name)) {
        let total = page.wants_total().then_some(0);
        return Ok(Page {
            data: Vec::new(),
            pagination: Pagination::new(page.limit(), None).with_total(total),
        });
    }
    let activated = activated(&read, name).await?;
    let memberships = read
        .sub(UserRoleRow::USER_ID)
        .filter(reaches(&read, tenant, query, &ancestors))
        .filter(mfa_ready(&read))
        .filter(in_force(&activated, root));
    let banned = read.sub(UserRoleRow::USER_ID).filter(
        UserRoleRow::ROLE_ID.in_sub(
            read.sub(RolePermissionRow::ROLE_ID)
                .filter(RolePermissionRow::PERMISSION.eq(name.to_owned()))
                .filter(RolePermissionRow::EFFECT.eq(DENY.to_owned())),
        ),
    );
    let mut find = read
        .find::<UserRow>()
        .filter(UserRow::DISABLED_AT.is_null())
        // Như `realm_of`: giá trị khác `end_user` là nhân sự.
        .filter(UserRow::REALM.ne("end_user".to_owned()))
        .filter(UserRow::ID.in_sub(memberships))
        .filter(!UserRow::ID.in_sub(banned));
    if !query.service_accounts {
        find = find.filter(UserRow::KIND.ne(SERVICE.to_owned()));
    }
    let found = find.page(UserRow::ID, page).await?;
    Ok(found.map(|row| {
        let kind = if row.kind == SERVICE { HolderKind::Service } else { HolderKind::Person };
        Holder::new(row.id, kind)
    }))
}

/// Lần kích hoạt đang chạy lúc này (như `activation::active_pairs`) của role cấp `permission` (hay role toàn quyền):
/// (người, role, nút), không trùng. Thường rỗng: nâng quyền đúng lúc chỉ kéo dài vài giờ.
async fn activated<H: Handle<Access = InTenant>>(
    read: &H,
    permission: &str,
) -> Result<BTreeSet<(Uuid, Uuid, Uuid)>, Error> {
    let now = Timestamp::now();
    let granting = Cond::any()
        .with(ActivationRow::ROLE_ID.in_sub(allowing(read, permission)))
        .with(ActivationRow::ROLE_ID.in_sub(full_access(read)));
    Ok(read
        .find::<ActivationRow>()
        .filter(ActivationRow::STATUS.eq(ACTIVE.to_owned()))
        .filter(ActivationRow::STARTS_AT.lte(Some(now)))
        .filter(ActivationRow::EXPIRES_AT.gt(Some(now)))
        .filter(granting)
        .all()
        .await?
        .into_iter()
        .map(|row| (row.user_id, row.role_id, row.org_id))
        .collect())
}

/// Role cấp `permission` (dòng `effect` khác `deny`, như `principal_from_rows`), kể cả role toàn quyền có dòng đó.
fn allowing<H: Handle<Access = InTenant>>(read: &H, permission: &str) -> Sub<RolePermissionRow> {
    read.sub(RolePermissionRow::ROLE_ID)
        .filter(RolePermissionRow::PERMISSION.eq(permission.to_owned()))
        .filter(RolePermissionRow::EFFECT.ne(DENY.to_owned()))
}

/// Như [`allowing`], trừ role toàn quyền: dòng cấp của role toàn quyền không có nghĩa (nó có mọi permission ở gốc,
/// `principal_from_rows` bỏ qua các dòng đó), nên vị trí của nó xét riêng.
fn granting<H: Handle<Access = InTenant>>(read: &H, permission: &str) -> Sub<RolePermissionRow> {
    allowing(read, permission).filter(!RolePermissionRow::ROLE_ID.in_sub(full_access(read)))
}

/// Role toàn quyền (`admin`).
fn full_access<H: Handle<Access = InTenant>>(read: &H) -> Sub<RoleRow> {
    read.sub(RoleRow::ID).filter(RoleRow::ALL_PERMISSIONS.eq(true))
}

type Sub<R> = autoxide_kernel::db::Sub<R, Uuid>;

/// Membership có nút trong `units` (`org_id` NULL là nút gốc).
fn at(units: &[OrgId], root: OrgId) -> Cond<UserRoleRow> {
    let mut condition =
        Cond::any().with(UserRoleRow::ORG_ID.is_in(units.iter().map(|unit| Some(unit.as_uuid()))));
    if units.contains(&root) {
        condition = condition.with(UserRoleRow::ORG_ID.is_null());
    }
    condition
}

/// Membership có role cấp permission của `query` và vị trí làm grant đó tới được nút của `query` (theo
/// `inherited` / `below`).
///
/// Role toàn quyền: `principal_from_rows` cho mọi permission ở NÚT GỐC, độ sâu `tenant`, membership ở nút nào cũng
/// vậy — nên nó tới mọi nút khi tính kế thừa, và "ở chính nút" / "trong nhánh" chỉ khi nút hỏi là gốc (gốc chỉ nằm
/// trong nhánh của chính nó).
fn reaches<H: Handle<Access = InTenant>>(
    read: &H,
    tenant: &TenantContext,
    query: &HolderQuery,
    ancestors: &[OrgId],
) -> Cond<UserRoleRow> {
    let name = query.permission.name();
    let root = root_of(tenant.id());
    let scoped = query.permission.is_scoped();
    let role_in = |sub: Sub<RolePermissionRow>| UserRoleRow::ROLE_ID.in_sub(sub);
    let admin = || UserRoleRow::ROLE_ID.in_sub(full_access(read));
    // Ở chính nút: mọi độ sâu tới được nút của membership (`own` trên đích không có chủ như `unit`).
    let mut reach =
        Cond::any().with(Cond::all().with(role_in(granting(read, name))).with(at(&[query.unit], root)));
    if query.unit == root || query.inherited {
        reach = reach.with(admin());
    }
    if query.inherited {
        // Độ sâu `tenant` (hay độ sâu lạ — đọc như `tenant`), và mọi grant của permission không theo nút: tới mọi nút,
        // membership ở đâu cũng vậy.
        let tenant_wide = if scoped {
            granting(read, name)
                .filter(RolePermissionRow::SCOPE.ne(Scope::Own.as_str().to_owned()))
                .filter(RolePermissionRow::SCOPE.ne(Scope::Unit.as_str().to_owned()))
                .filter(RolePermissionRow::SCOPE.ne(Scope::Subtree.as_str().to_owned()))
        } else {
            granting(read, name)
        };
        reach = reach.with(role_in(tenant_wide));
        // Độ sâu `subtree` ở một nút cha (kể cả chính nút) theo bảng closure.
        if scoped && !ancestors.is_empty() {
            let subtree = granting(read, name)
                .filter(RolePermissionRow::SCOPE.eq(Scope::Subtree.as_str().to_owned()));
            reach = reach.with(Cond::all().with(role_in(subtree)).with(at(ancestors, root)));
        }
    }
    if query.below {
        reach = reach.with(
            Cond::all()
                .with(role_in(granting(read, name)))
                .with(OrgTree::subtree(tenant, &[query.unit], UserRoleRow::ORG_ID)),
        );
    }
    reach
}

/// Membership không bị giữ vì MFA: role không đòi MFA, hay người đó đã có TOTP đã xác nhận / passkey (như
/// `has_second_factor`).
fn mfa_ready<H: Handle<Access = InTenant>>(read: &H) -> Cond<UserRoleRow> {
    Cond::any()
        .with(
            UserRoleRow::ROLE_ID
                .in_sub(read.sub(RoleRow::ID).filter(RoleRow::REQUIRES_MFA.eq(false))),
        )
        .with(
            UserRoleRow::USER_ID
                .in_sub(read.sub(TotpRow::USER_ID).filter(TotpRow::CONFIRMED_AT.is_not_null())),
        )
        .with(UserRoleRow::USER_ID.in_sub(read.sub(PasskeyRow::USER_ID)))
}

/// Membership đang có hiệu lực: không phải "đủ điều kiện", hay có lần kích hoạt đang chạy cho đúng (người, role, nút).
fn in_force(activated: &BTreeSet<(Uuid, Uuid, Uuid)>, root: OrgId) -> Cond<UserRoleRow> {
    let mut condition = Cond::any().with(UserRoleRow::ELIGIBLE.eq(false));
    for (user, role, org) in activated {
        let mut place = Cond::any().with(UserRoleRow::ORG_ID.eq(Some(*org)));
        if *org == root.as_uuid() {
            place = place.with(UserRoleRow::ORG_ID.is_null());
        }
        condition = condition.with(
            Cond::all()
                .with(UserRoleRow::USER_ID.eq(*user))
                .with(UserRoleRow::ROLE_ID.eq(*role))
                .with(place),
        );
    }
    condition
}
