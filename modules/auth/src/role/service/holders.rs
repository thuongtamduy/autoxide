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
//! - role toàn quyền (`all_permissions`): mọi permission của danh mục, ở nút gốc, độ sâu `tenant` — chỉ khi role có
//!   một dòng không phải `deny` hay không có dòng nào (role toàn quyền chỉ có dòng cấm không cho gì);
//! - người có role toàn quyền có hiệu lực chỉ có grant ở gốc: membership khác của họ không góp grant ở nút riêng;
//! - dòng permission của role không còn (`auth_role` không có) không tính, như phép nối trong câu dựng quyền;
//! - role đòi MFA chỉ có hiệu lực khi tài khoản đã có TOTP đã xác nhận hay passkey;
//! - membership đủ điều kiện chỉ có hiệu lực khi có lần kích hoạt `active` đang trong hạn cho đúng (người, role, nút);
//! - điều kiện IP / khung giờ của membership coi như thoả (như quyền của việc chạy ngoài request, `facts = None`);
//! - `org_id` NULL là nút gốc.
//!
//! Số câu: chuỗi nút cha của Y (một câu theo index closure), các lần kích hoạt đang chạy của role cấp X (thường rỗng;
//! có thì thêm một câu đọc membership đủ điều kiện của những người đó), rồi MỘT câu cho trang (các điều kiện là câu con,
//! không đọc theo từng người; thêm câu đếm khi bên gọi xin `total`). Rào quyền của khách đọc qua cache của
//! `GuardrailService`. Không phụ thuộc số người trong khách; danh sách id membership đang kích hoạt đưa vào câu trang
//! là tham số (`IN`), không làm biểu thức sâu thêm.

use super::activation::{ACTIVE, ActivationRow};
use super::*;
use autoxide_kernel::unstable::access::{Holder, HolderKind, HolderQuery};
use autoxide_kernel::unstable::tenancy::ensure_serving;

use crate::mfa::entity::TotpRow;
use crate::passkey::entity::PasskeyRow;
use crate::user::entity::SERVICE;

/// Một trang người của khách `tenant` giữ `query.permission` ở `query.unit` (hợp đồng ở `PermissionHolders` của
/// kernel). `allowed`: rào quyền của khách (`None`: không rào). `all_staff`: khách bắt mọi nhân sự bật MFA
/// (`auth.require_mfa`) — nhân sự chưa bật MFA không giữ gì, như lúc dựng quyền của họ.
pub(crate) async fn holders(
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    allowed: Option<&BTreeSet<String>>,
    query: &HolderQuery,
    page: &PageRequest,
    all_staff: bool,
) -> Result<Page<Holder>, Error> {
    // Khách tạm khoá / bảo trì: lỗi như một request tới khách đó (bên gọi thử lại sau), không phải "không ai".
    ensure_serving(tenant)?;
    // Bản vừa commit: người vừa bị khoá, gỡ role, hết kích hoạt không được liệt kê (như quyền của việc chạy nền).
    let read = tenant.db().read_latest();
    let root = root_of(tenant.id());
    let unit = query.unit;
    // Chuỗi nút cha (kể cả chính nó) đọc từ bảng closure, như `Reach::covers` tra `subtree`; rỗng: nút không có trong
    // cây. Nút gốc vẫn là một nút của khách kể cả trước khi dựng cây, và là chuỗi cha của chính nó — kernel cho grant
    // `subtree` ở gốc phủ gốc dù closure chưa có dòng nào.
    let mut ancestors = OrgTree::ancestors(&read, tenant.id(), unit).await?;
    if ancestors.is_empty() {
        if unit == root {
            ancestors.push(root);
        } else {
            OrgTree::ensure_exists(&read, tenant.id(), unit).await?;
        }
    }
    let name = query.permission.name();
    // Permission ngoài danh mục (module khai nó không bật) hay ngoài rào của khách: không ai dùng được. Có theo nút hay
    // không lấy từ khai báo trong danh mục, không từ giá trị bên gọi đưa (bên gọi tự dựng `Permission::new` cho một
    // permission theo nút thì grant `unit` ở mọi nút sẽ bị tính là cả khách).
    let declared = catalog.iter().find(|permission| permission.name() == name);
    let Some(declared) = declared.filter(|_| allowed.is_none_or(|allowed| allowed.contains(name)))
    else {
        let total = page.wants_total().then_some(0);
        return Ok(Page {
            data: Vec::new(),
            pagination: Pagination::new(page.limit(), None).with_total(total),
        });
    };
    let scoped = declared.is_scoped();
    let activated = activated_memberships(&read, name, root).await?;
    let in_force = || {
        Cond::all().with(mfa_ready(&read, all_staff)).with(
            Cond::any()
                .with(UserRoleRow::ELIGIBLE.eq(false))
                .with(UserRoleRow::ID.is_in(activated.iter().copied())),
        )
    };
    // Người đang có role toàn quyền có hiệu lực: `principal_from_rows` thay MỌI grant của họ bằng "mọi permission ở
    // gốc", nên membership khác của họ không góp grant ở nút của membership đó.
    let full = || {
        read.sub(UserRoleRow::USER_ID)
            .filter(UserRoleRow::ROLE_ID.in_sub(full_access(&read)))
            .filter(in_force())
    };
    let memberships = read
        .sub(UserRoleRow::USER_ID)
        .filter(reaches(&read, tenant, query, scoped, &ancestors, &full))
        .filter(in_force());
    let banned = read.sub(UserRoleRow::USER_ID).filter(
        UserRoleRow::ROLE_ID.in_sub(
            read.sub(RolePermissionRow::ROLE_ID)
                .filter(RolePermissionRow::PERMISSION.eq(name.to_owned()))
                .filter(RolePermissionRow::EFFECT.eq(DENY.to_owned()))
                .filter(RolePermissionRow::ROLE_ID.in_sub(read.sub(RoleRow::ID))),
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

/// Id các membership "đủ điều kiện" đang có hiệu lực nhờ một lần kích hoạt đang chạy lúc này (như
/// `activation::active_pairs`): lần kích hoạt `active` trong hạn của đúng (người, role, nút), với role cấp `permission`
/// hay role toàn quyền. Thường rỗng: nâng quyền đúng lúc chỉ kéo dài vài giờ.
///
/// Hai câu (lần kích hoạt, rồi membership đủ điều kiện của những người đó) rồi khớp từng bộ trong bộ nhớ, thay vì một
/// chuỗi `OR` theo từng bộ trong câu trang: SQLite từ chối biểu thức sâu quá 1000 tầng (vài trăm lần kích hoạt).
/// Danh sách id trả về chỉ gồm membership còn tồn tại — lần kích hoạt mồ côi không góp gì.
async fn activated_memberships<H: Handle<Access = InTenant>>(
    read: &H,
    permission: &str,
    root: OrgId,
) -> Result<Vec<Uuid>, Error> {
    let now = Timestamp::now();
    let live = || {
        Cond::all()
            .with(ActivationRow::STATUS.eq(ACTIVE.to_owned()))
            .with(ActivationRow::STARTS_AT.lte(Some(now)))
            .with(ActivationRow::EXPIRES_AT.gt(Some(now)))
            .with(
                Cond::any()
                    .with(ActivationRow::ROLE_ID.in_sub(allowing(read, permission)))
                    .with(ActivationRow::ROLE_ID.in_sub(full_access(read))),
            )
    };
    let pairs: BTreeSet<(Uuid, Uuid, Uuid)> = read
        .find::<ActivationRow>()
        .filter(live())
        .all()
        .await?
        .into_iter()
        .map(|row| (row.user_id, row.role_id, row.org_id))
        .collect();
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let users = read.sub(ActivationRow::USER_ID).filter(live());
    Ok(read
        .find::<UserRoleRow>()
        .filter(UserRoleRow::ELIGIBLE.eq(true))
        .filter(UserRoleRow::USER_ID.in_sub(users))
        .all()
        .await?
        .into_iter()
        .filter(|row| {
            let unit = row.org_id.unwrap_or_else(|| root.as_uuid());
            pairs.contains(&(row.user_id, row.role_id, unit))
        })
        .map(|row| row.id)
        .collect())
}

/// Role cấp `permission` (dòng `effect` khác `deny`, như `principal_from_rows`), kể cả role toàn quyền có dòng đó.
fn allowing<H: Handle<Access = InTenant>>(read: &H, permission: &str) -> Sub<RolePermissionRow> {
    read.sub(RolePermissionRow::ROLE_ID)
        .filter(RolePermissionRow::PERMISSION.eq(permission.to_owned()))
        .filter(RolePermissionRow::EFFECT.ne(DENY.to_owned()))
        // Như phép nối với `auth_role` trong câu dựng quyền: dòng permission của role không còn không tính.
        .filter(RolePermissionRow::ROLE_ID.in_sub(read.sub(RoleRow::ID)))
}

/// Như [`allowing`], trừ role toàn quyền: dòng cấp của role toàn quyền không có nghĩa (nó có mọi permission ở gốc,
/// `principal_from_rows` bỏ qua các dòng đó), nên vị trí của nó xét riêng.
fn granting<H: Handle<Access = InTenant>>(read: &H, permission: &str) -> Sub<RolePermissionRow> {
    allowing(read, permission).filter(!RolePermissionRow::ROLE_ID.in_sub(full_access(read)))
}

/// Role toàn quyền (`admin`) mà `principal_from_rows` thật sự cho mọi permission: nó đặt "toàn quyền" ở một dòng
/// (role, permission) không phải `deny` — dòng NULL khi role không có permission nào (LEFT JOIN), hay một dòng cấp.
/// Role toàn quyền chỉ có dòng cấm thì không cho gì.
fn full_access<H: Handle<Access = InTenant>>(read: &H) -> Sub<RoleRow> {
    let with_rows = read.sub(RolePermissionRow::ROLE_ID);
    let with_allow =
        read.sub(RolePermissionRow::ROLE_ID).filter(RolePermissionRow::EFFECT.ne(DENY.to_owned()));
    read.sub(RoleRow::ID).filter(RoleRow::ALL_PERMISSIONS.eq(true)).filter(
        Cond::any().with(!RoleRow::ID.in_sub(with_rows)).with(RoleRow::ID.in_sub(with_allow)),
    )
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
    scoped: bool,
    ancestors: &[OrgId],
    full: &dyn Fn() -> Sub<UserRoleRow>,
) -> Cond<UserRoleRow> {
    let name = query.permission.name();
    let root = root_of(tenant.id());
    let role_in = |sub: Sub<RolePermissionRow>| UserRoleRow::ROLE_ID.in_sub(sub);
    let admin = || UserRoleRow::ROLE_ID.in_sub(full_access(read));
    // Ở chính nút: mọi độ sâu tới được nút của membership (`own` trên đích không có chủ như `unit`).
    // Grant theo nút của membership (không kế thừa / cả nhánh dưới) chỉ của người KHÔNG có role toàn quyền có hiệu lực:
    // người đó chỉ có grant ở gốc. Ở gốc thì họ đã được tính qua `admin()`.
    let not_full = || !UserRoleRow::USER_ID.in_sub(full());
    let mut reach = Cond::any().with(
        Cond::all()
            .with(role_in(granting(read, name)))
            .with(at(&[query.unit], root))
            .with(not_full()),
    );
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
        // Độ sâu `subtree` ở một nút cha (kể cả chính nút) theo bảng closure (gốc khi chưa dựng cây: chính nó).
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
                .with(OrgTree::subtree(tenant, &[query.unit], UserRoleRow::ORG_ID))
                .with(not_full()),
        );
    }
    reach
}

/// Membership không bị giữ vì MFA: role không đòi MFA, hay người đó đã có TOTP đã xác nhận / passkey (như
/// `has_second_factor`). `all_staff` (`auth.require_mfa`): mọi role của nhân sự đòi MFA — chỉ tài khoản dịch vụ và
/// người dùng cuối thoát (như `principal_on`; người dùng cuối vốn bị bỏ ở câu ngoài).
fn mfa_ready<H: Handle<Access = InTenant>>(read: &H, all_staff: bool) -> Cond<UserRoleRow> {
    let exempt = if all_staff {
        let not_staff_person = read.sub(UserRow::ID).filter(
            Cond::any()
                .with(UserRow::REALM.eq("end_user".to_owned()))
                .with(UserRow::KIND.eq(SERVICE.to_owned())),
        );
        UserRoleRow::USER_ID.in_sub(not_staff_person)
    } else {
        UserRoleRow::ROLE_ID.in_sub(read.sub(RoleRow::ID).filter(RoleRow::REQUIRES_MFA.eq(false)))
    };
    Cond::any()
        .with(exempt)
        .with(
            UserRoleRow::USER_ID
                .in_sub(read.sub(TotpRow::USER_ID).filter(TotpRow::CONFIRMED_AT.is_not_null())),
        )
        .with(UserRoleRow::USER_ID.in_sub(read.sub(PasskeyRow::USER_ID)))
}
