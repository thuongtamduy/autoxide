//! Gộp khách không mở rộng quyền hay cách đăng nhập của khách nhận.
//!
//! Role, membership, nhà cung cấp đăng nhập của khách bị gộp được đặt ra cho khách đó; sang khách nhận thì chúng chỉ
//! còn hiệu lực trong nhánh mới (nút gốc cũ của khách bị gộp):
//!
//! - Role chỉ khách bị gộp có: sang, permission theo nút ở độ sâu `tenant` thu về `subtree`; permission không theo nút
//!   (luôn có hiệu lực cả khách) hay nằm ngoài rào quyền của khách bị gộp bị bỏ khỏi role.
//! - Role hai khách cùng có (cùng ID, từ lần tách trước): giữ đúng định nghĩa của khách nhận. Định nghĩa đó với tới cả
//!   khách (`admin`, độ sâu `tenant`, permission không theo nút), hay khách nhận đang chia sẻ bản ghi cho role đó (chia
//!   sẻ tới mọi người giữ role, ở nút nào cũng vậy), thì membership không sang: không sửa được role của khách nhận, và
//!   người của nhánh không được thành người của cả khách.
//! - Lệnh cấm không được mất theo thứ bị bỏ lại: từ chối cả lượt (`refusals`), người vận hành gỡ trước.
//! - Tài khoản hai khách cùng có: giữ cách đăng nhập của khách nhận, không nhận thêm gì. Khách bị gộp đã khoá nó thì
//!   membership của nó không sang: nhánh đã khoá người đó.
//! - Tài khoản chỉ khách bị gộp có: email thành chưa xác minh. "Đã xác minh" là lời của khách bị gộp; tin nó thì nhà cung
//!   cấp đăng nhập của khách nhận tự liên kết người thật vào một tài khoản người khác dựng sẵn bằng email của họ.
//! - Nhà cung cấp đăng nhập chỉ khách bị gộp có: sang ở trạng thái tắt, trao role mặc định trong nhánh. Hai khách cùng
//!   có: danh tính liên kết ở khách bị gộp không sang, vì khách đó đổi được nơi xác nhận chúng.
//! - Lời mời đang chờ không sang: link của nó đã hết dùng được, và người mời được xét lại theo quyền ở khách nhận.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use autoxide_kernel::access::Scope;
use autoxide_kernel::db::{Queries as _, TenantLatest, count};
use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::access::PermissionCatalog;
use autoxide_kernel::unstable::tenancy::{
    Narrowed, NarrowedValue, RelocationCheck, RelocationContext, RelocationKind,
};
use uuid::Uuid;

use crate::delegation::DelegationRow;
use crate::guardrail::GuardrailService;
use crate::invitation::InvitationRow;
use crate::oidc::identity::IdentityRow;
use crate::oidc::provider::ProviderRow;
use crate::passkey::entity::PasskeyRow;
use crate::role::activation::ActivationRuleRow;
use crate::role::entity::{RolePermissionRow, RoleRow, UserRoleRow};
use crate::role::service::DENY;
use crate::scim::entity::{ScimMappingRow, ScimTokenRow};
use crate::service_account::merge_cap::MergeCap;
use crate::user::entity::UserRow;

/// Tối đa từng này tên trong một câu của kế hoạch.
const NAMED: usize = 20;

/// Bảng của các cách đăng nhập và nơi nhận mã của một tài khoản.
const SIGN_IN: [&str; 6] = [
    "auth_totp",
    "auth_recovery_code",
    "auth_passkey",
    "auth_identity",
    "auth_user_phone",
    "auth_pending_registration",
];

pub(crate) struct MergeAccess {
    pub(crate) catalog: PermissionCatalog,
    pub(crate) guardrails: Arc<GuardrailService>,
}

/// Role của khách bị gộp sang khách nhận thế nào.
#[derive(Default)]
struct Roles {
    /// Role hai khách cùng có.
    shared: Vec<Uuid>,
    /// Tên các role đó mà khách bị gộp đã đổi permission hay luật kích hoạt.
    changed: Vec<String>,
    /// Role mà membership không sang.
    wide: Vec<Uuid>,
    /// Dòng permission thu về `subtree`, và tên role của chúng.
    narrowed: Vec<Uuid>,
    narrowed_roles: BTreeSet<String>,
    /// Dòng permission bị bỏ, và tên permission theo role.
    dropped: Vec<Uuid>,
    dropped_names: BTreeMap<String, Vec<String>>,
    /// Role mà lệnh cấm của khách bị gộp không còn áp sau khi gộp.
    unbanned: Vec<Uuid>,
    /// Role có lệnh cấm mà membership sang.
    banning: Vec<Uuid>,
    names: HashMap<Uuid, String>,
}

impl Roles {
    fn named(&self, ids: impl IntoIterator<Item = Uuid>) -> String {
        let names: BTreeSet<&str> =
            ids.into_iter().filter_map(|id| self.names.get(&id).map(String::as_str)).collect();
        list(names.into_iter().map(|name| format!("`{name}`")))
    }
}

/// Câu chỉ chọn một cột trả các bộ một phần tử.
fn ids(rows: Vec<(Uuid,)>) -> impl ExactSizeIterator<Item = Uuid> {
    rows.into_iter().map(|(id,)| id)
}

/// `a, b, c and 4 more`.
fn list(items: impl IntoIterator<Item = String>) -> String {
    let mut items: Vec<String> = items.into_iter().collect();
    let more = items.len().saturating_sub(NAMED);
    items.truncate(NAMED);
    let shown = items.join(", ");
    if more == 0 { shown } else { format!("{shown} and {more} more") }
}

impl MergeAccess {
    async fn roles(&self, context: &RelocationContext) -> Result<Roles, Error> {
        let (merged, receiving) = (context.source_latest(), context.target_latest());
        let theirs = merged.find::<RoleRow>().all().await?;
        let ids: Vec<Uuid> = theirs.iter().map(|role| role.id).collect();
        let ours: HashMap<Uuid, RoleRow> = receiving
            .find::<RoleRow>()
            .filter(RoleRow::ID.is_in(ids.iter().copied()))
            .all()
            .await?
            .into_iter()
            .map(|role| (role.id, role))
            .collect();
        let their_rules = rules(&merged, &ids).await?;
        let our_rules = rules(&receiving, &ids).await?;
        let their_activation = activation(&merged).await?;
        let our_activation = activation(&receiving).await?;
        let unit_scoped: HashSet<&str> = self
            .catalog
            .iter()
            .filter(|permission| permission.is_scoped())
            .map(|permission| permission.name())
            .collect();
        // Rào của khách cấp trên: permission role có mà rào của khách bị gộp cắt thì chưa từng có hiệu lực.
        let their_rail = self.guardrails.latest(context.source_tenant()).await?;
        let our_rail = self.guardrails.latest(context.target_tenant()).await?;
        let fenced = |permission: &str| {
            their_rail.as_ref().is_some_and(|rail| !rail.contains(permission))
                && our_rail.as_ref().is_none_or(|rail| rail.contains(permission))
        };
        // Permission lạ (module đang tắt hay đã gỡ): không biết có theo nút không, coi như cả khách.
        let everywhere = |permission: &str| !unit_scoped.contains(permission) || fenced(permission);
        let shared_with: HashSet<Uuid> =
            context.target_shares_with_roles().await?.into_iter().collect();
        let none = Vec::new();
        let mut roles = Roles::default();
        for role in theirs {
            let their_rows = their_rules.get(&role.id).unwrap_or(&none);
            // Định nghĩa của role ở khách nhận sau khi gộp.
            let (after, wide) = if let Some(our_role) = ours.get(&role.id) {
                let our_rows = our_rules.get(&role.id).unwrap_or(&none);
                if granted(their_rows) != granted(our_rows)
                    || their_activation.get(&role.id) != our_activation.get(&role.id)
                    || role.requires_mfa != our_role.requires_mfa
                {
                    roles.changed.push(role.name.clone());
                }
                roles.shared.push(role.id);
                let mut allows = our_rows.iter().filter(|row| row.effect != DENY);
                let reaches_all = allows.any(|row| everywhere(&row.permission) || is_wide(row));
                let seen_by_role = shared_with.contains(&role.id);
                (our_rows, our_role.all_permissions || reaches_all || seen_by_role)
            } else {
                for row in their_rows.iter().filter(|row| row.effect != DENY) {
                    if everywhere(&row.permission) {
                        roles.dropped.push(row.id);
                        let names = roles.dropped_names.entry(role.name.clone()).or_default();
                        names.push(row.permission.clone());
                    } else if is_wide(row) {
                        roles.narrowed.push(row.id);
                        roles.narrowed_roles.insert(role.name.clone());
                    }
                }
                (their_rows, role.all_permissions)
            };
            if wide {
                roles.wide.push(role.id);
            } else if bans(after).next().is_some() {
                roles.banning.push(role.id);
            }
            // Lệnh cấm còn áp cho người giữ role: định nghĩa ở khách nhận có nó, và membership sang.
            let banned: HashSet<&str> = bans(after).filter(|_| !wide).collect();
            if bans(their_rows).any(|permission| !banned.contains(permission)) {
                roles.unbanned.push(role.id);
            }
            roles.names.insert(role.id, role.name);
        }
        Ok(roles)
    }
}

/// `row` có hiệu lực ở cả khách dù gán ở nút nào không (độ sâu `tenant`, hay chữ lạ: đọc quyền coi là `tenant`).
fn is_wide(row: &RolePermissionRow) -> bool {
    matches!(Scope::parse(&row.scope), None | Some(Scope::Tenant))
}

/// Permission mà các dòng `rows` cấm.
fn bans(rows: &[RolePermissionRow]) -> impl Iterator<Item = &str> {
    rows.iter().filter(|row| row.effect == DENY).map(|row| row.permission.as_str())
}

/// Các dòng permission của những role `ids` ở một khách, theo role.
async fn rules(
    tenant: &TenantLatest<'_>,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<RolePermissionRow>>, Error> {
    let mut by_role: HashMap<Uuid, Vec<RolePermissionRow>> = HashMap::new();
    let rows = tenant
        .find::<RolePermissionRow>()
        .filter(RolePermissionRow::ROLE_ID.is_in(ids.iter().copied()))
        .order_asc(RolePermissionRow::PERMISSION)
        .all()
        .await?;
    for row in rows {
        by_role.entry(row.role_id).or_default().push(row);
    }
    Ok(by_role)
}

/// Luật kích hoạt theo role: số phút tối đa, có cần duyệt không.
async fn activation(tenant: &TenantLatest<'_>) -> Result<HashMap<Uuid, (i32, bool)>, Error> {
    let rows = tenant.find::<ActivationRuleRow>().all().await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.role_id, (row.max_minutes, row.requires_approval)))
        .collect())
}

fn granted(rows: &[RolePermissionRow]) -> BTreeSet<(&str, &str, &str)> {
    rows.iter()
        .map(|row| (row.permission.as_str(), row.scope.as_str(), row.effect.as_str()))
        .collect()
}

/// Tài khoản của khách bị gộp mà khách nhận cũng có (cùng ID).
#[derive(Default)]
struct SharedAccounts {
    all: Vec<Uuid>,
    /// Đang khoá ở khách bị gộp.
    locked_there: Vec<Uuid>,
    /// Đang khoá ở khách nhận mà khách bị gộp thì không.
    locked_here: usize,
}

async fn shared_accounts(context: &RelocationContext) -> Result<SharedAccounts, Error> {
    let columns = (UserRow::ID, UserRow::DISABLED_AT);
    let theirs = context.source_latest().find::<UserRow>().select(columns).all().await?;
    let theirs: HashMap<Uuid, bool> =
        theirs.into_iter().map(|(id, disabled)| (id, disabled.is_some())).collect();
    let ours = context
        .target_latest()
        .find::<UserRow>()
        .filter(UserRow::ID.is_in(theirs.keys().copied()))
        .select(columns)
        .all()
        .await?;
    let mut shared = SharedAccounts::default();
    for (id, disabled) in ours {
        shared.all.push(id);
        match theirs.get(&id) {
            Some(true) => shared.locked_there.push(id),
            _ if disabled.is_some() => shared.locked_here += 1,
            _ => {}
        }
    }
    Ok(shared)
}

/// Nhà cung cấp đăng nhập của khách bị gộp: những cái chỉ khách đó có, rồi những cái khách nhận cũng có.
async fn providers(
    context: &RelocationContext,
) -> Result<(Vec<ProviderRow>, Vec<ProviderRow>), Error> {
    let theirs = context.source_latest().find::<ProviderRow>().all().await?;
    let ours =
        context.target_latest().find::<ProviderRow>().select((ProviderRow::ID,)).all().await?;
    let ours: HashSet<Uuid> = ids(ours).collect();
    Ok(theirs.into_iter().partition(|row| !ours.contains(&row.id)))
}

/// Từng nhà cung cấp trong `rows` kèm số người (không kể tài khoản `shared`, đang mở) mất đường đăng nhập khi nó không
/// dùng được: không mật khẩu, không passkey. Bỏ nhà cung cấp không ai dựa vào khi `unused` là `false`.
async fn relying(
    context: &RelocationContext,
    rows: &[ProviderRow],
    shared: &[Uuid],
    unused: bool,
) -> Result<Vec<String>, Error> {
    let merged = context.source_latest();
    let mut named = Vec::new();
    for row in rows {
        let through = merged.sub(IdentityRow::USER_ID).filter(IdentityRow::PROVIDER_ID.eq(row.id));
        let people = merged
            .find::<UserRow>()
            .filter(UserRow::PASSWORD_HASH.is_null())
            .filter(UserRow::DISABLED_AT.is_null())
            .filter(UserRow::ID.in_sub(through))
            .filter(!UserRow::ID.in_sub(merged.sub(PasskeyRow::USER_ID)))
            .filter(!UserRow::ID.is_in(shared.iter().copied()))
            .count()
            .await?;
        if people > 0 || unused {
            named.push(format!("`{}` ({people})", row.slug));
        }
    }
    Ok(named)
}

#[autoxide_kernel::async_trait]
impl RelocationCheck for MergeAccess {
    fn applies(&self, kind: RelocationKind) -> bool {
        kind == RelocationKind::Merge
    }

    async fn refusals(&self, context: &RelocationContext) -> Result<Vec<Error>, Error> {
        if !self.applies(context.kind()) {
            return Ok(Vec::new());
        }
        // Mỗi module đóng góp một check: trần tài khoản dịch vụ kiểm ở đây.
        let mut refusals = MergeCap.refusals(context).await?;
        let roles = self.roles(context).await?;
        let merged = context.source_latest();
        // Lệnh cấm mất hiệu lực chỉ có hại khi người giữ nó còn membership nào đó sang khách nhận.
        let still_members = merged
            .sub(UserRoleRow::USER_ID)
            .filter(!UserRoleRow::ROLE_ID.is_in(roles.wide.iter().copied()));
        let unbanned = merged
            .find::<UserRoleRow>()
            .filter(UserRoleRow::ROLE_ID.is_in(roles.unbanned.iter().copied()))
            .filter(UserRoleRow::USER_ID.in_sub(still_members))
            .select((UserRoleRow::ROLE_ID,))
            .group_by(UserRoleRow::ROLE_ID)
            .all()
            .await?;
        if !unbanned.is_empty() {
            refusals.push(
                Error::conflict(
                    "auth.merge_ban_lost",
                    "The roles {roles} of the merged tenant forbid permissions, and the receiving tenant would no \
                     longer apply that: their members would gain what is forbidden to them now. At the merged \
                     tenant, put what these roles forbid into a new role without any permission and give it to the \
                     same people, remove it from these roles, then plan the merge again.",
                )
                .with_param("roles", roles.named(ids(unbanned))),
            );
        }
        let shared = shared_accounts(context).await?;
        let banned = merged
            .find::<UserRoleRow>()
            .filter(UserRoleRow::ROLE_ID.is_in(roles.banning.iter().copied()))
            .filter(UserRoleRow::USER_ID.is_in(shared.all))
            .select((UserRoleRow::ROLE_ID,))
            .group_by(UserRoleRow::ROLE_ID)
            .all()
            .await?;
        if !banned.is_empty() {
            refusals.push(
                Error::conflict(
                    "auth.merge_ban_spreads",
                    "The roles {roles} forbid permissions and are held at the merged tenant by accounts the \
                     receiving tenant also has: a ban applies across the whole tenant, so it would lock those \
                     people out there too. Take these roles from them at the merged tenant, then plan the merge \
                     again.",
                )
                .with_param("roles", roles.named(ids(banned))),
            );
        }
        Ok(refusals)
    }

    async fn narrow(&self, context: &RelocationContext) -> Result<Narrowed, Error> {
        if !self.applies(context.kind()) {
            return Ok(Narrowed::new());
        }
        let merged = context.source_latest();
        let narrowed = self.narrow_roles(context, Narrowed::new()).await?;
        let shared = shared_accounts(context).await?;
        let narrowed = narrow_providers(context, &shared.all, narrowed).await?;
        let narrowed = narrow_accounts(context, &shared, narrowed).await?;
        let mut narrowed = place_memberships(context, narrowed).await?;

        let pending = merged
            .find::<InvitationRow>()
            .filter(InvitationRow::STATUS.eq("pending".to_owned()))
            .select((InvitationRow::ID,))
            .all()
            .await?;
        if !pending.is_empty() {
            narrowed = narrowed
                .warn(
                    "auth_invitation",
                    "auth.merge_invitations_left_out",
                    format!(
                        "{} pending invitation(s) do not come and their links stop working: invite these people \
                         again after the merge.",
                        pending.len()
                    ),
                )
                .leave_out("auth_invitation", "id", ids(pending));
        }

        // Ba bảng này khai `ephemeral`: không dòng nào sang; ở đây chỉ báo người vận hành.
        let delegations = merged
            .find::<DelegationRow>()
            .filter(DelegationRow::REVOKED_AT.is_null())
            .count()
            .await?;
        let tokens = merged.find::<ScimTokenRow>().count().await?;
        let mappings = merged.find::<ScimMappingRow>().count().await?;
        if delegations + tokens + mappings > 0 {
            narrowed = narrowed.warn(
                "auth_delegation",
                "auth.merge_connections_left_out",
                format!(
                    "Access the merged tenant gave from outside does not come: {delegations} delegation(s) to child \
                     tenants, {tokens} SCIM token(s), {mappings} SCIM group rule(s). Set up again at the receiving \
                     tenant what is still needed."
                ),
            );
        }
        Ok(narrowed)
    }
}

impl MergeAccess {
    async fn narrow_roles(
        &self,
        context: &RelocationContext,
        narrowed: Narrowed,
    ) -> Result<Narrowed, Error> {
        let roles = self.roles(context).await?;
        let mut narrowed = narrowed
            .leave_out("auth_role_permission", "role_id", roles.shared.iter().copied())
            .leave_out("auth_role_activation_rules", "role_id", roles.shared.iter().copied())
            .leave_out("auth_role_permission", "id", roles.dropped.iter().copied())
            .leave_out("auth_user_role", "role_id", roles.wide.iter().copied())
            .write(
                "auth_role_permission",
                "scope",
                NarrowedValue::Text(Scope::Subtree.as_str()),
                roles.narrowed.iter().copied(),
            );
        let staying = context
            .source_latest()
            .find::<UserRoleRow>()
            .filter(UserRoleRow::ROLE_ID.is_in(roles.wide.iter().copied()))
            .select((UserRoleRow::ROLE_ID, count()))
            .group_by(UserRoleRow::ROLE_ID)
            .all()
            .await?;
        if !staying.is_empty() {
            let counts: BTreeMap<&str, i64> = staying
                .iter()
                .filter_map(|(role, members)| Some((roles.names.get(role)?.as_str(), *members)))
                .collect();
            narrowed = narrowed.warn(
                "auth_user_role",
                "auth.merge_memberships_left_out",
                format!(
                    "Memberships of these roles do not come, because the role reaches across the whole receiving \
                     tenant, or that tenant shares records with it: {} (memberships in brackets). The accounts come without them; after the merge an \
                     administrator of the receiving tenant gives these people a role limited to the unit.",
                    list(counts.iter().map(|(name, members)| format!("`{name}` ({members})")))
                ),
            );
        }
        if !roles.narrowed_roles.is_empty() {
            narrowed = narrowed.warn(
                "auth_role_permission",
                "auth.merge_permissions_narrowed",
                format!(
                    "Permissions these roles had across the merged tenant reach only its branch after the merge: {}.",
                    list(roles.narrowed_roles.iter().map(|name| format!("`{name}`")))
                ),
            );
        }
        if !roles.dropped_names.is_empty() {
            narrowed = narrowed.warn(
                "auth_role_permission",
                "auth.merge_permissions_left_out",
                format!(
                    "These permissions cannot be limited to a branch, so they are removed from the roles that come: \
                     {}.",
                    list(roles.dropped_names.iter().map(|(name, permissions)| {
                        format!("`{name}` ({})", list(permissions.iter().cloned()))
                    }))
                ),
            );
        }
        if !roles.changed.is_empty() {
            narrowed = narrowed.warn(
                "auth_role",
                "auth.merge_role_changes_left_out",
                format!(
                    "Both tenants have these roles, with different permissions, activation rules or two-step \
                     sign-in; those of the receiving tenant stay: {}.",
                    list(roles.changed.iter().map(|name| format!("`{name}`")))
                ),
            );
        }
        Ok(narrowed)
    }
}

async fn narrow_accounts(
    context: &RelocationContext,
    shared: &SharedAccounts,
    mut narrowed: Narrowed,
) -> Result<Narrowed, Error> {
    for table in SIGN_IN {
        narrowed = narrowed.leave_out(table, "user_id", shared.all.iter().copied());
    }
    if !shared.all.is_empty() {
        narrowed = narrowed.warn(
            "auth_user",
            "auth.merge_sign_in_kept",
            format!(
                "{} account(s) exist at both tenants: they keep the password, passkeys, authenticator app, linked \
                 sign-ins and phone number of the receiving tenant; those of the merged tenant are dropped.",
                shared.all.len()
            ),
        );
    }
    if !shared.locked_there.is_empty() || shared.locked_here > 0 {
        narrowed = narrowed
            .leave_out("auth_user_role", "user_id", shared.locked_there.iter().copied())
            .warn(
                "auth_user",
                "auth.merge_accounts_locked",
                format!(
                    "Of these accounts, {} are turned off at the merged tenant only or at both: their roles in the \
                     branch do not come. {} are turned off at the receiving tenant only: they stay off, so these \
                     people cannot sign in until an administrator there turns them on.",
                    shared.locked_there.len(),
                    shared.locked_here
                ),
            );
    }
    let verified = context
        .source_latest()
        .find::<UserRow>()
        .filter(UserRow::EMAIL_VERIFIED_AT.is_not_null())
        .filter(!UserRow::ID.is_in(shared.all.iter().copied()))
        .select((UserRow::ID,))
        .all()
        .await?;
    if !verified.is_empty() {
        narrowed = narrowed
            .warn(
                "auth_user",
                "auth.merge_emails_unverified",
                format!(
                    "{} account(s) only the merged tenant has come with their email unverified: a sign-in provider \
                     of the receiving tenant links to them only after the person confirms the address again (a \
                     verification email or a password reset).",
                    verified.len()
                ),
            )
            .write("auth_user", "email_verified_at", NarrowedValue::Null, ids(verified));
    }
    Ok(narrowed)
}

/// Membership không ghi nút (`org_id` NULL: dòng cũ, nghĩa là gốc của khách) sang ở nút gốc cũ; đã có dòng ghi rõ nút đó
/// cho cùng người, cùng role thì dòng NULL là bản thừa.
async fn place_memberships(
    context: &RelocationContext,
    narrowed: Narrowed,
) -> Result<Narrowed, Error> {
    let branch = context.merged_root().as_uuid();
    let merged = context.source_latest();
    let unplaced = merged.find::<UserRoleRow>().filter(UserRoleRow::ORG_ID.is_null()).all().await?;
    if unplaced.is_empty() {
        return Ok(narrowed);
    }
    let held: HashSet<(Uuid, Uuid)> = merged
        .find::<UserRoleRow>()
        .filter(UserRoleRow::ORG_ID.eq(Some(branch)))
        .select((UserRoleRow::USER_ID, UserRoleRow::ROLE_ID))
        .all()
        .await?
        .into_iter()
        .collect();
    let mut seen = held;
    let (placed, twice): (Vec<_>, Vec<_>) =
        unplaced.into_iter().partition(|row| seen.insert((row.user_id, row.role_id)));
    Ok(narrowed
        .write(
            "auth_user_role",
            "org_id",
            NarrowedValue::Uuid(branch),
            placed.into_iter().map(|row| row.id),
        )
        .leave_out("auth_user_role", "id", twice.into_iter().map(|row| row.id)))
}

async fn narrow_providers(
    context: &RelocationContext,
    shared: &[Uuid],
    narrowed: Narrowed,
) -> Result<Narrowed, Error> {
    let (new, known) = providers(context).await?;
    let keys = |rows: &[ProviderRow]| rows.iter().map(|row| row.id).collect::<Vec<Uuid>>();
    // Chỉ nhà cung cấp trao role mặc định mới có nút mặc định (hai trường đi cùng nhau).
    let unplaced: Vec<Uuid> = new
        .iter()
        .filter(|row| row.default_role_id.is_some() && row.default_org_id.is_none())
        .map(|row| row.id)
        .collect();
    let branch = NarrowedValue::Uuid(context.merged_root().as_uuid());
    let mut narrowed = narrowed
        .write("auth_oidc_provider", "enabled", NarrowedValue::Bool(false), keys(&new))
        .write("auth_oidc_provider", "default_org_id", branch, unplaced)
        .leave_out("auth_identity", "provider_id", keys(&known));
    let on: Vec<ProviderRow> = new.into_iter().filter(|row| row.enabled).collect();
    let closed = relying(context, &on, shared, true).await?;
    if !closed.is_empty() {
        narrowed = narrowed.warn(
            "auth_oidc_provider",
            "auth.merge_providers_off",
            format!(
                "Sign-in providers of the merged tenant come turned off: {}. In brackets: people without a password \
                 or a passkey, who cannot sign in until an administrator of the receiving tenant reviews the \
                 provider and turns it on, or they set a password from a reset email.",
                list(closed)
            ),
        );
    }
    let unlinked = relying(context, &known, shared, false).await?;
    if !unlinked.is_empty() {
        narrowed = narrowed.warn(
            "auth_identity",
            "auth.merge_identities_left_out",
            format!(
                "Accounts only the merged tenant has are no longer linked to the sign-in providers both tenants \
                 have: {}. In brackets: people without a password or a passkey, who set one from a reset email and \
                 can then link the provider again.",
                list(unlinked)
            ),
        );
    }
    Ok(narrowed)
}
