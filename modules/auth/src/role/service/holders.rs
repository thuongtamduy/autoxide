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
//! Hỏi nhiều nút một lần (`PermissionHolders::reach`): cùng câu trang với danh sách nút, rồi `super::reach` tính từng người
//! với tới nút nào.
//!
//! Số câu: chuỗi nút cha của Y (một câu theo index closure), các lần kích hoạt đang chạy của role cấp X (thường rỗng;
//! có thì thêm một câu đọc membership đủ điều kiện của những người đó), rồi MỘT câu cho trang (các điều kiện là câu con,
//! không đọc theo từng người; thêm câu đếm khi bên gọi xin `total`). Rào quyền của khách đọc qua cache của
//! `GuardrailService`. Không phụ thuộc số người trong khách; danh sách id membership đang kích hoạt đưa vào câu trang
//! là tham số (`IN`), không làm biểu thức sâu thêm.

use std::collections::{HashMap, HashSet};

use super::activation::{ACTIVE, ActivationRow};
use super::*;
use autoxide_kernel::access::Permission;
use autoxide_kernel::tenancy::TenantId;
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
    let asked = Asked {
        permission: query.permission,
        units: &[query.unit],
        inherited: query.inherited,
        below: query.below,
        service_accounts: query.service_accounts,
    };
    Ok(listed(tenant, catalog, allowed, &asked, page, all_staff).await?.0)
}

/// Một câu hỏi "ai giữ `permission` ở ít nhất một trong `units`".
pub(super) struct Asked<'a> {
    pub permission: Permission,
    pub units: &'a [OrgId],
    pub inherited: bool,
    pub below: bool,
    pub service_accounts: bool,
}

/// Thứ đã đọc để trả lời một [`Asked`], cho bước tính từng người với tới nút nào (`super::reach`).
pub(super) struct Facts {
    pub scoped: bool,
    /// Membership "đủ điều kiện" đang kích hoạt ([`activated_memberships`]).
    pub activated: Vec<Uuid>,
    pub chains: Chains,
}

/// Một trang người giữ quyền ở ít nhất một nút của `asked`, và thứ đã đọc (`None`: permission không ai giữ được).
///
/// "Ở ít nhất một nút" là hợp của điều kiện từng nút: mọi điều kiện ở `reaches` là "có một membership thoả…", nên gộp
/// danh sách nút vào từng nhánh cho đúng hợp đó; phần còn lại (cấm, MFA, kích hoạt) không phụ thuộc nút.
pub(super) async fn listed(
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    allowed: Option<&BTreeSet<String>>,
    asked: &Asked<'_>,
    page: &PageRequest,
    all_staff: bool,
) -> Result<(Page<Holder>, Option<Facts>), Error> {
    // Khách tạm khoá / bảo trì: lỗi như một request tới khách đó (bên gọi thử lại sau), không phải "không ai".
    ensure_serving(tenant)?;
    // Bản vừa commit: người vừa bị khoá, gỡ role, hết kích hoạt không được liệt kê (như quyền của việc chạy nền).
    let read = tenant.db().read_latest();
    let root = root_of(tenant.id());
    let chains = Chains::of_asked(&read, tenant.id(), asked.units).await?;
    let name = asked.permission.name();
    // Permission ngoài danh mục (module khai nó không bật) hay ngoài rào của khách: không ai dùng được. Có theo nút hay
    // không lấy từ khai báo trong danh mục, không từ giá trị bên gọi đưa (bên gọi tự dựng `Permission::new` cho một
    // permission theo nút thì grant `unit` ở mọi nút sẽ bị tính là cả khách).
    let declared = catalog.iter().find(|permission| permission.name() == name);
    // Không hỏi nút nào: không ai (role toàn quyền và grant cả khách không được lọt vào dù chúng không xét nút).
    let Some(declared) = declared.filter(|_| {
        !asked.units.is_empty() && allowed.is_none_or(|allowed| allowed.contains(name))
    }) else {
        let total = page.wants_total().then_some(0);
        let nobody = Page {
            data: Vec::new(),
            pagination: Pagination::new(page.limit(), None).with_total(total),
        };
        return Ok((nobody, None));
    };
    let scoped = declared.is_scoped();
    let activated = activated_memberships(&read, name, root).await?;
    // Người đang có role toàn quyền có hiệu lực: `principal_from_rows` thay MỌI grant của họ bằng "mọi permission ở
    // gốc", nên membership khác của họ không góp grant ở nút của membership đó.
    let full = || {
        read.sub(UserRoleRow::USER_ID)
            .filter(UserRoleRow::ROLE_ID.in_sub(full_access(&read)))
            .filter(in_force(&read, all_staff, &activated))
    };
    let memberships = read
        .sub(UserRoleRow::USER_ID)
        .filter(reaches(&read, tenant, asked, scoped, &chains.ancestors(), &full))
        .filter(in_force(&read, all_staff, &activated));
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
    if !asked.service_accounts {
        find = find.filter(UserRow::KIND.ne(SERVICE.to_owned()));
    }
    let found = find.page(UserRow::ID, page).await?.map(|row| {
        let kind = if row.kind == SERVICE { HolderKind::Service } else { HolderKind::Person };
        Holder::new(row.id, kind)
    });
    Ok((found, Some(Facts { scoped, activated, chains })))
}

/// Membership có hiệu lực lúc này: không bị giữ vì MFA, và không phải loại "đủ điều kiện" chưa kích hoạt.
pub(super) fn in_force<H: Handle<Access = InTenant>>(
    read: &H,
    all_staff: bool,
    activated: &[Uuid],
) -> Cond<UserRoleRow> {
    Cond::all().with(mfa_ready(read, all_staff)).with(
        Cond::any()
            .with(UserRoleRow::ELIGIBLE.eq(false))
            .with(UserRoleRow::ID.is_in(activated.iter().copied())),
    )
}

/// Chuỗi nút cha (kể cả chính nó) của từng nút được hỏi, đọc từ bảng closure như `Reach::covers` tra `subtree`.
pub(crate) struct Chains(HashMap<OrgId, HashSet<OrgId>>);

impl Chains {
    /// Chuỗi của `units`, một câu cho mọi nút; nút không có trong cây thì không có chuỗi. Nút gốc là một nút của khách
    /// kể cả trước khi dựng cây, và là chuỗi cha của chính nó — kernel cho grant `subtree` ở gốc phủ gốc dù closure chưa
    /// có dòng nào.
    pub(crate) async fn read<H: autoxide_kernel::db::Executor>(
        read: &H,
        tenant: TenantId,
        units: &[OrgId],
    ) -> Result<Self, Error> {
        let mut chains: HashMap<OrgId, HashSet<OrgId>> = HashMap::new();
        for (unit, ancestor) in OrgTree::ancestors_of(read, tenant, units).await? {
            chains.entry(unit).or_default().insert(ancestor);
        }
        let root = root_of(tenant);
        if units.contains(&root) {
            chains.entry(root).or_default().insert(root);
        }
        Ok(Chains(chains))
    }

    /// Như [`Chains::read`] cho các nút bên gọi hỏi: có nút không thuộc khách → 404 `org_not_found`.
    pub(crate) async fn of_asked<H: autoxide_kernel::db::Executor>(
        read: &H,
        tenant: TenantId,
        units: &[OrgId],
    ) -> Result<Self, Error> {
        let chains = Self::read(read, tenant, units).await?;
        for unit in units.iter().filter(|unit| !chains.0.contains_key(unit)) {
            OrgTree::ensure_exists(read, tenant, *unit).await?;
        }
        Ok(chains)
    }

    /// `ancestor` là `unit` hay một nút trên nó.
    pub(crate) fn covers(&self, ancestor: OrgId, unit: OrgId) -> bool {
        self.0.get(&unit).is_some_and(|chain| chain.contains(&ancestor))
    }

    /// Mọi nút cha của các nút đã đọc, mỗi nút một lần.
    fn ancestors(&self) -> Vec<OrgId> {
        self.0.values().flatten().copied().collect::<HashSet<_>>().into_iter().collect()
    }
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
pub(super) fn granting<H: Handle<Access = InTenant>>(
    read: &H,
    permission: &str,
) -> Sub<RolePermissionRow> {
    allowing(read, permission).filter(!RolePermissionRow::ROLE_ID.in_sub(full_access(read)))
}

/// Role toàn quyền (`admin`) mà `principal_from_rows` thật sự cho mọi permission: nó đặt "toàn quyền" ở một dòng
/// (role, permission) không phải `deny` — dòng NULL khi role không có permission nào (LEFT JOIN), hay một dòng cấp.
/// Role toàn quyền chỉ có dòng cấm thì không cho gì.
pub(super) fn full_access<H: Handle<Access = InTenant>>(read: &H) -> Sub<RoleRow> {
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

/// Membership có role cấp permission của `asked` và vị trí làm grant đó tới được ít nhất một nút của `asked` (theo
/// `inherited` / `below`). Sửa ở đây thì sửa cả `super::reach::units_of` (cùng luật, tính từng nút cho từng người).
///
/// Role toàn quyền: `principal_from_rows` cho mọi permission ở NÚT GỐC, độ sâu `tenant`, membership ở nút nào cũng
/// vậy — nên nó tới mọi nút khi tính kế thừa, và "ở chính nút" / "trong nhánh" chỉ khi nút hỏi là gốc (gốc chỉ nằm
/// trong nhánh của chính nó).
fn reaches<H: Handle<Access = InTenant>>(
    read: &H,
    tenant: &TenantContext,
    asked: &Asked<'_>,
    scoped: bool,
    ancestors: &[OrgId],
    full: &dyn Fn() -> Sub<UserRoleRow>,
) -> Cond<UserRoleRow> {
    let name = asked.permission.name();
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
            .with(at(asked.units, root))
            .with(not_full()),
    );
    if asked.units.contains(&root) || asked.inherited {
        reach = reach.with(admin());
    }
    if asked.inherited {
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
    if asked.below {
        reach = reach.with(
            Cond::all()
                .with(role_in(granting(read, name)))
                .with(OrgTree::subtree(tenant, asked.units, UserRoleRow::ORG_ID))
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
