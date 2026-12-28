//! Tách khách: lệnh cấm đang áp cho một người còn áp ở cả hai khách, và người vận hành biết những nhà cung cấp đăng nhập
//! nào sang cùng.
//!
//! - Lệnh cấm áp cho cả khách dù gán ở nút nào (`role::service::principal`), nhưng membership chỉ đi theo nút của nó: lệnh
//!   cấm giữ ngoài nhánh ở lại khách nguồn, lệnh cấm giữ trong nhánh rời đi. Người có membership ở cả hai bên thì bên thiếu
//!   nhận thêm lệnh cấm đó, ở một nút người đó đã có membership (không ai thêm nút nào). Role vừa cho vừa cấm thì chỉ phần
//!   cấm, trong một role riêng: phần cho của nó chưa chắc có hiệu lực ở bên kia.
//! - ID của người không sang thì cũng không sang ([`forget_strangers`]): ở khách mới đó là ID của một người lạ.
//! - Nhà cung cấp đăng nhập sang ở trạng thái như ở khách nguồn, để người của nhánh không mất đường vào; bên quản nó vẫn
//!   đưa được người vào khách mới, nên kế hoạch nêu tên từng cái.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use autoxide_kernel::access::Scope;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantLatest, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::{RelocationContext, RelocationWarning};
use uuid::Uuid;

use crate::api_key::entity::KeyRow;
use crate::identity_verification::IdentityVerificationRow;
use crate::invitation::InvitationRow;
use crate::oidc::provider::ProviderRow;
use crate::role::entity::{RolePermissionRow, RoleRow, UserRoleRow};
use crate::role::service::{DENY, NAME_MAX_LENGTH};

/// Khách của lượt tách mà một lệnh cấm còn phải áp dù membership giữ nó không ở đó.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    /// Khách mới: membership giữ lệnh cấm ở ngoài nhánh.
    New,
    /// Khách nguồn: membership giữ lệnh cấm đi theo nhánh.
    Source,
}

struct Ban {
    membership: UserRoleRow,
    role: RoleRow,
    permissions: BTreeSet<String>,
    /// Role không cho gì: dùng chính nó.
    only_bans: bool,
    /// Nút người đó đã có membership ở bên nhận lệnh cấm.
    unit: Uuid,
}

/// Permission mà từng role của khách cấm; role không cấm gì thì vắng.
async fn denied_by_role(
    tenant: &TenantLatest<'_>,
) -> Result<BTreeMap<Uuid, BTreeSet<String>>, Error> {
    let rows = tenant
        .find::<RolePermissionRow>()
        .filter(RolePermissionRow::EFFECT.eq(DENY.to_owned()))
        .all()
        .await?;
    let mut denied: BTreeMap<Uuid, BTreeSet<String>> = BTreeMap::new();
    for row in rows {
        denied.entry(row.role_id).or_default().insert(row.permission);
    }
    Ok(denied)
}

/// Permission mà khách `tenant` đang cấm từng người trong `people`.
pub(crate) async fn denied_to(
    tenant: &TenantLatest<'_>,
    people: &[Uuid],
) -> Result<HashMap<Uuid, BTreeSet<String>>, Error> {
    let by_role = denied_by_role(tenant).await?;
    let held = tenant
        .find::<UserRoleRow>()
        .filter(UserRoleRow::ROLE_ID.is_in(by_role.keys().copied()))
        .filter(UserRoleRow::USER_ID.is_in(people.iter().copied()))
        .select((UserRoleRow::USER_ID, UserRoleRow::ROLE_ID))
        .all()
        .await?;
    let mut denied: HashMap<Uuid, BTreeSet<String>> = HashMap::new();
    for (user, role) in held {
        denied.entry(user).or_default().extend(by_role.get(&role).into_iter().flatten().cloned());
    }
    Ok(denied)
}

/// Lệnh cấm mà khách `side` sẽ thiếu với người có membership ở đó; mỗi (người, role) một lần.
async fn missing_bans(context: &RelocationContext, side: Side) -> Result<Vec<Ban>, Error> {
    let source = context.source_latest();
    let denied = denied_by_role(&source).await?;
    if denied.is_empty() {
        return Ok(Vec::new());
    }
    // Membership không ghi nút: ở gốc của khách nguồn, ngoài nhánh.
    let root = root_of(context.source_tenant()).as_uuid();
    let there = |unit: Uuid| context.moved(unit) == (side == Side::New);
    let (present, elsewhere): (Vec<UserRoleRow>, Vec<UserRoleRow>) = source
        .find::<UserRoleRow>()
        .filter(UserRoleRow::ROLE_ID.is_in(denied.keys().copied()))
        .order_asc(UserRoleRow::ID)
        .all()
        .await?
        .into_iter()
        .partition(|row| there(row.org_id.unwrap_or(root)));
    let memberships = source
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.is_in(elsewhere.iter().map(|row| row.user_id)))
        .order_asc(UserRoleRow::ID)
        .select((UserRoleRow::USER_ID, UserRoleRow::ORG_ID))
        .all()
        .await?;
    let mut units: HashMap<Uuid, Uuid> = HashMap::new();
    for (user, unit) in memberships {
        let unit = unit.unwrap_or(root);
        if there(unit) {
            units.entry(user).or_insert(unit);
        }
    }
    let mut bound: HashSet<(Uuid, Uuid)> =
        present.iter().map(|row| (row.user_id, row.role_id)).collect();
    let left: Vec<UserRoleRow> = elsewhere
        .into_iter()
        .filter(|row| units.contains_key(&row.user_id) && bound.insert((row.user_id, row.role_id)))
        .collect();
    let roles: BTreeSet<Uuid> = left.iter().map(|row| row.role_id).collect();
    let giving: HashSet<Uuid> = source
        .find::<RolePermissionRow>()
        .filter(RolePermissionRow::ROLE_ID.is_in(roles.iter().copied()))
        .filter(RolePermissionRow::EFFECT.ne(DENY.to_owned()))
        .select((RolePermissionRow::ROLE_ID,))
        .all()
        .await?
        .into_iter()
        .map(|(role,)| role)
        .collect();
    let roles: HashMap<Uuid, RoleRow> = source
        .find::<RoleRow>()
        .filter(RoleRow::ID.is_in(roles))
        .all()
        .await?
        .into_iter()
        .map(|role| (role.id, role))
        .collect();
    Ok(left
        .into_iter()
        .filter_map(|membership| {
            let role = roles.get(&membership.role_id)?.clone();
            let permissions = denied.get(&role.id)?.clone();
            let unit = *units.get(&membership.user_id)?;
            let only_bans = !role.all_permissions && !giving.contains(&role.id);
            Some(Ban { membership, role, permissions, only_bans, unit })
        })
        .collect())
}

/// Cảnh báo của kế hoạch tách.
pub(crate) async fn warnings(context: &RelocationContext) -> Result<Vec<RelocationWarning>, Error> {
    let mut warnings = Vec::new();
    let carried = missing_bans(context, Side::New).await?;
    if !carried.is_empty() {
        warnings.push(RelocationWarning::new(
            "auth_user_role",
            "auth.split_bans_carried",
            format!(
                "{} ban(s) held outside the branch by people who go keep binding them at the new tenant: what these roles \
                 forbid comes, not what they allow: {}.",
                carried.len(),
                role_names(&carried)
            ),
        ));
    }
    let kept = missing_bans(context, Side::Source).await?;
    if !kept.is_empty() {
        warnings.push(RelocationWarning::new(
            "auth_user_role",
            "auth.split_bans_kept",
            format!(
                "{} ban(s) held in the branch by people who also have a role outside it keep binding them at this tenant: \
                 what these roles forbid stays, not what they allow: {}.",
                kept.len(),
                role_names(&kept)
            ),
        ));
    }
    let providers = context
        .source_latest()
        .find::<ProviderRow>()
        .filter(ProviderRow::ENABLED.eq(true))
        .order_asc(ProviderRow::SLUG)
        .all()
        .await?;
    if !providers.is_empty() {
        // Đủ tên, không rút gọn: mỗi cái là một bên ngoài còn đưa được người vào khách mới.
        let names: Vec<String> = providers
            .iter()
            .map(|row| {
                let creates = if row.allow_signup { ", may create accounts" } else { "" };
                format!("`{}` ({}{creates})", row.slug, row.name)
            })
            .collect();
        warnings.push(RelocationWarning::new(
            "auth_oidc_provider",
            "auth.split_providers_on",
            format!(
                "The new tenant gets a copy of these sign-in providers, turned on so that the people of the branch keep \
                 their way in: {}. Whoever runs one of them can still sign people in to the new tenant. After the split \
                 an administrator of the new tenant reviews each one, turns off what it does not trust and confirms the others \
                 (`confirm_source`): until then people who hold permissions and did not link the provider themselves may \
                 have to sign in another way.",
                names.join(", ")
            ),
        ));
    }
    Ok(warnings)
}

fn role_names(bans: &[Ban]) -> String {
    let names: BTreeSet<String> = bans.iter().map(|ban| format!("`{}`", ban.role.name)).collect();
    names.into_iter().collect::<Vec<_>>().join(", ")
}

/// Bỏ ở khách mới `created` ID của những người đã làm gì đó cho dòng vừa sang mà tài khoản của họ ở lại, như khi tài khoản họ bị xoá: nhân
/// viên ghi xác thực danh tính (`document` ở lại nên vẫn biết là đã đối chiếu giấy tờ), người duyệt API key, người mời. Lời mời còn chờ giữ
/// ID người mời: rỗng nghĩa là người vận hành mời, và lúc chấp nhận sẽ không ai kiểm người mời còn quyền không.
pub(crate) async fn forget_strangers(
    context: &RelocationContext,
    created: &TenantTx,
) -> Result<(), Error> {
    let recorders = created
        .find::<IdentityVerificationRow>()
        .filter(IdentityVerificationRow::RECORDED_BY.is_not_null())
        .select((IdentityVerificationRow::RECORDED_BY,))
        .group_by(IdentityVerificationRow::RECORDED_BY);
    for strangers in strangers(context, recorders.all().await?).chunks(PEOPLE) {
        created
            .update::<IdentityVerificationRow>()
            .set(IdentityVerificationRow::RECORDED_BY, None)
            .filter(IdentityVerificationRow::RECORDED_BY.is_in(strangers.to_vec()))
            .exec()
            .await?;
    }
    let approvers = created
        .find::<KeyRow>()
        .filter(KeyRow::APPROVED_BY.is_not_null())
        .select((KeyRow::APPROVED_BY,))
        .group_by(KeyRow::APPROVED_BY);
    for strangers in strangers(context, approvers.all().await?).chunks(PEOPLE) {
        created
            .update::<KeyRow>()
            .set(KeyRow::APPROVED_BY, None)
            .filter(KeyRow::APPROVED_BY.is_in(strangers.to_vec()))
            .exec()
            .await?;
    }
    let ended = || InvitationRow::STATUS.ne(PENDING.to_owned());
    let inviters = created
        .find::<InvitationRow>()
        .filter(InvitationRow::INVITED_BY.is_not_null())
        .filter(ended())
        .select((InvitationRow::INVITED_BY,))
        .group_by(InvitationRow::INVITED_BY);
    for strangers in strangers(context, inviters.all().await?).chunks(PEOPLE) {
        created
            .update::<InvitationRow>()
            .set(InvitationRow::INVITED_BY, None)
            .filter(InvitationRow::INVITED_BY.is_in(strangers.to_vec()))
            .filter(ended())
            .exec()
            .await?;
    }
    Ok(())
}

/// Số ID mỗi câu cập nhật.
const PEOPLE: usize = 500;
/// `status` của lời mời còn chờ.
const PENDING: &str = "pending";

/// Những ai trong `people` không có tài khoản nào sang khách mới.
fn strangers(context: &RelocationContext, people: Vec<(Option<Uuid>,)>) -> Vec<Option<Uuid>> {
    let people = people.into_iter().map(|(id,)| id);
    people.filter(|id| id.is_some_and(|id| !context.moved(id))).collect()
}

/// Ghi cho khách mới `created` các lệnh cấm giữ ngoài nhánh, trong transaction chép.
pub(crate) async fn carry_bans(
    context: &RelocationContext,
    created: &TenantTx,
) -> Result<(), Error> {
    let tenant_id = TenantKey::new(context.target_tenant());
    let mut bare = HashMap::new();
    for ban in missing_bans(context, Side::New).await? {
        let role_id = bans_role(created, tenant_id, &ban, &mut bare).await?;
        // Giữ ID của membership ở khách nguồn: gộp lại thì nó là cùng một dòng, không thêm lệnh cấm thứ hai.
        let id = ban.membership.id;
        created.insert(ban.placed(id, tenant_id, role_id)).exec().await?;
    }
    Ok(())
}

/// Giữ ở khách nguồn `source` các lệnh cấm mà membership của chúng đi theo nhánh, trong transaction dọn, trước khi dòng
/// của nhánh bị xoá.
pub(crate) async fn keep_bans(context: &RelocationContext, source: &TenantTx) -> Result<(), Error> {
    let tenant_id = TenantKey::new(context.source_tenant());
    let mut bare = HashMap::new();
    for ban in missing_bans(context, Side::Source).await? {
        if ban.only_bans {
            // Chính dòng đó ở lại, ở nút khác: gộp lại thì dòng của khách mới (cùng ID) là nó.
            source
                .update::<UserRoleRow>()
                .set(UserRoleRow::ORG_ID, Some(ban.unit))
                .filter(UserRoleRow::ID.eq(ban.membership.id))
                .exec()
                .await?;
            continue;
        }
        // Dòng cũ còn mang phần cho, trở về cùng nhánh khi gộp lại: phần cấm giữ bằng dòng riêng.
        let role_id = bans_role(source, tenant_id, &ban, &mut bare).await?;
        source.insert(ban.placed(Uuid::now_v7(), tenant_id, role_id)).exec().await?;
    }
    Ok(())
}

impl Ban {
    fn placed(self, id: Uuid, tenant_id: TenantKey, role_id: Uuid) -> UserRoleRow {
        UserRoleRow {
            id,
            tenant_id,
            role_id,
            org_id: Some(self.unit),
            conditions: self.membership.conditions.filter(|_| self.only_bans),
            eligible: self.membership.eligible && self.only_bans,
            ..self.membership
        }
    }
}

/// Role mang lệnh cấm của `ban` ở khách `tenant_id`: chính nó khi nó không cho gì, không thì role chỉ gồm phần cấm. ID của
/// role đó suy từ role gốc và phần cấm, nên hai khách tách ra từ cùng một khách có cùng một role và gộp lại không trùng tên.
/// `bare`: role chỉ gồm phần cấm đã chọn trong lần này, theo role gốc.
async fn bans_role(
    tx: &TenantTx,
    tenant_id: TenantKey,
    ban: &Ban,
    bare: &mut HashMap<Uuid, Uuid>,
) -> Result<Uuid, Error> {
    if ban.only_bans {
        return Ok(ban.role.id);
    }
    if let Some(known) = bare.get(&ban.role.id) {
        return Ok(*known);
    }
    let derived = derived_id(ban.role.id, &ban.permissions);
    let mut id = derived;
    if let Some(found) = tx.find::<RoleRow>().filter(RoleRow::ID.eq(derived)).one().await? {
        let rules = tx
            .find::<RolePermissionRow>()
            .filter(RolePermissionRow::ROLE_ID.eq(derived))
            .all()
            .await?;
        let bans_only = !found.all_permissions && rules.iter().all(|rule| rule.effect == DENY);
        let same: BTreeSet<String> = rules.into_iter().map(|rule| rule.permission).collect();
        if bans_only && same == ban.permissions {
            bare.insert(ban.role.id, derived);
            return Ok(derived);
        }
        // Đã bị sửa từ lần tách trước: không đổi luật của người đang giữ nó.
        id = Uuid::now_v7();
    }
    bare.insert(ban.role.id, id);
    let names: HashSet<String> = tx
        .find::<RoleRow>()
        .select((RoleRow::NAME,))
        .all()
        .await?
        .into_iter()
        .map(|(name,)| name)
        .collect();
    let now = Timestamp::now();
    let role = RoleRow {
        id,
        tenant_id,
        name: free_name(&ban.role.name, &names),
        description: format!(
            "What the role `{}` forbids, for people who held it on the other side of a tenant split.",
            ban.role.name
        ),
        all_permissions: false,
        requires_mfa: false,
        created_at: now,
        updated_at: now,
    };
    tx.insert(role).exec().await?;
    for permission in &ban.permissions {
        let row = RolePermissionRow {
            id: Uuid::now_v7(),
            tenant_id,
            role_id: id,
            permission: permission.clone(),
            scope: Scope::Tenant.as_str().to_owned(),
            effect: DENY.to_owned(),
        };
        tx.insert(row).exec().await?;
    }
    Ok(id)
}

/// ID suy từ `role` và `permissions`: giữ phần thời gian và phiên bản của UUIDv7, đổi phần ngẫu nhiên.
fn derived_id(role: Uuid, permissions: &BTreeSet<String>) -> Uuid {
    const RANDOM: u64 = u64::MAX >> 2;
    let names: Vec<&str> = permissions.iter().map(String::as_str).collect();
    let mixed = autoxide_kernel::secret::sha256(&names.join("\n"))
        .bytes()
        .fold(0_u64, |mixed, byte| mixed.rotate_left(7) ^ u64::from(byte));
    Uuid::from_u128(role.as_u128() ^ u128::from((mixed & RANDOM) | 1))
}

/// `<role>-bans`, cắt cho vừa trần độ dài, thêm số khi tên đã có trong `taken`.
fn free_name(role: &str, taken: &HashSet<String>) -> String {
    let mut attempt = 1;
    loop {
        let suffix = if attempt == 1 { "-bans".to_owned() } else { format!("-bans-{attempt}") };
        let kept = role.chars().take(NAME_MAX_LENGTH - suffix.chars().count());
        let name: String = kept.chain(suffix.chars()).collect();
        if !taken.contains(&name) {
            return name;
        }
        attempt += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_role_cam_vua_tran_va_khong_trung() {
        let long = "x".repeat(NAME_MAX_LENGTH);
        let first = free_name(&long, &HashSet::new());
        assert_eq!(first.chars().count(), NAME_MAX_LENGTH);
        let second = free_name(&long, &HashSet::from([first.clone()]));
        assert!(second.ends_with("-bans-2") && second.chars().count() == NAME_MAX_LENGTH);
        assert_eq!(free_name("desk", &HashSet::new()), "desk-bans");
    }
    #[test]
    fn id_suy_tu_role_va_phan_cam() {
        let role = Uuid::now_v7();
        let one = BTreeSet::from(["notes.write".to_owned()]);
        let two = BTreeSet::from(["notes.write".to_owned(), "notes.read".to_owned()]);
        let id = derived_id(role, &one);
        assert_eq!(id, derived_id(role, &one));
        assert!(
            id != role && id != derived_id(role, &two) && id != derived_id(Uuid::now_v7(), &one)
        );
        assert_eq!((id.get_version_num(), id.get_variant()), (7, role.get_variant()));
    }
}
