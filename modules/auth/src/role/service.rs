//! Service của role: tạo, sửa, xoá role; gán role cho người dùng; tính permission
//! của một người dùng.

use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::access::who_lacks;
use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::db::{
    Cond, Handle, InTenant, Queries as _, TenantKey, TenantTx, count_distinct, is_unique_violation,
};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Order, Page, PageRequest, Pagination};
use autoxide_kernel::unstable::access::PermissionCatalog;
use uuid::Uuid;

use super::entity::{RolePermissionRow, RoleRow, UserRoleRow};
use crate::api::User;
use crate::events;
use crate::user::entity::UserRow;
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};

pub(crate) mod activation;
mod admins;
mod counts;
mod errors;
use errors::*;
pub(crate) mod emergency;
mod grants;
mod holders;
pub(crate) use holders::{Chains, holders};
mod member_limit;
mod mfa_rules;
pub(crate) use mfa_rules::*;
mod members;
pub(crate) use members::MembershipWrite;
mod principal;
mod reach;
pub(crate) use reach::reach;
mod scim_grants;
mod service_accounts;
pub(crate) use admins::*;
pub(crate) use counts::*;
pub(crate) use grants::*;
pub(crate) use members::*;
pub(crate) use principal::*;
pub(crate) use scim_grants::{ScimBatch, ScimLink, ScimTarget, forget_scim_grants};

/// Role đã kiểm: tên, mô tả, permission cấp (kèm độ sâu) và permission cấm.
type CheckedRole = (String, String, RoleRules);

pub(crate) const NAME_MAX_LENGTH: usize = 64;
const DESCRIPTION_MAX_LENGTH: usize = 500;
/// Đủ cho mọi permission của một hệ thống lớn; chặn danh sách khổng lồ.
const MAX_PERMISSIONS: usize = 1000;
/// Số role tối đa gán cho một người dùng trong một lần.
const MAX_ROLES_PER_USER: usize = 100;

/// Một role kèm các permission của nó.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Role {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    /// Có mọi permission (role `admin`); khi đó `permissions` rỗng.
    pub all_permissions: bool,
    /// Quyền của role chỉ có hiệu lực khi tài khoản đã bật MFA.
    pub requires_mfa: bool,
    /// Theo thứ tự tên, mọi độ sâu.
    pub permissions: Vec<String>,
    /// Permission kèm độ sâu, theo thứ tự tên.
    pub grants: Vec<(String, Scope)>,
    /// Permission role cấm, theo thứ tự tên: thắng mọi role khác của người dùng.
    pub denies: Vec<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Dữ liệu để tạo hay thay toàn bộ một role.
#[derive(Debug, Clone)]
pub(crate) struct RoleInput {
    pub name: String,
    pub description: String,
    /// Permission ở độ sâu `tenant`.
    pub permissions: Vec<String>,
    /// Permission kèm độ sâu; một permission chỉ được nêu một lần trong cả hai danh sách.
    pub grants: Vec<(String, Scope)>,
    /// Xem [`Role::requires_mfa`].
    pub requires_mfa: bool,
    /// Permission cấm; không trùng permission cấp của chính role.
    pub denies: Vec<String>,
}

/// Bộ lọc danh sách membership.
#[derive(Debug, Clone, Default)]
pub(crate) struct MembershipFilter {
    pub org_id: Option<Uuid>,
    pub role_id: Option<Uuid>,
    pub user_id: Option<Uuid>,
    pub inherited: bool,
}

/// Số người ở một nút (xem `member_counts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MemberCount {
    pub org_id: Uuid,
    pub direct: usize,
    pub total: usize,
}

/// Một dòng membership (người, nút, role).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MembershipRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub org_id: Uuid,
    pub role_id: Uuid,
    pub role_name: String,
    /// Membership ở một nút trên nút đang hỏi.
    pub inherited: bool,
    /// Chỉ đủ điều kiện: có hiệu lực trong lần kích hoạt.
    pub eligible: bool,
    /// Có điều kiện theo ngữ cảnh (dải IP, khung giờ).
    pub conditional: bool,
    pub created_at: Timestamp,
}

/// Một membership: người làm ở nút `org_id` với các role này.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Membership {
    pub user_id: Uuid,
    pub org_id: Uuid,
    pub roles: Vec<Role>,
    /// Điều kiện theo ngữ cảnh của các role ở nút này; `None`: không điều kiện.
    pub conditions: Option<crate::role::conditions::Conditions>,
    /// Role ở nút này chỉ "đủ điều kiện": có hiệu lực khi người đó kích hoạt.
    pub eligible_role_ids: Vec<Uuid>,
}

pub(crate) struct RoleService {
    catalog: PermissionCatalog,
    outbox: Outbox,
    /// Bản dịch mô tả permission; mặc định rỗng (tiếng Anh).
    translations: autoxide_kernel::i18n::Translations,
    /// Hạn mức số nhân sự theo gói.
    entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
    /// `auth.require_mfa` của khách: bắt mọi nhân sự bật MFA.
    mfa_policy: crate::mfa::MfaPolicy,
    /// Chia sẻ bản ghi của kernel: kết thúc sớm quyền tạm thì rút chia sẻ làm lúc giữ nó.
    shares: Option<std::sync::Arc<autoxide_kernel::unstable::access::Shares>>,
    /// Hạn phiên theo khách (`auth.session_idle_minutes`, `auth.session_max_days`) và mức của máy chủ: "phiên còn sống"
    /// mỗi request xét hạn HIỆN TẠI, khách siết thì có hiệu lực ngay. `None` (test dựng tay): chỉ xét hạn đã lưu.
    session_limits: Option<SessionLimits>,
}

/// Hạn phiên: chính sách của khách và mức của máy chủ (hạn không hoạt động, hạn tuyệt đối).
#[derive(Clone, Debug)]
pub(crate) struct SessionLimits {
    pub policy: crate::policy::TenantPolicy,
    pub idle: autoxide_kernel::time::Duration,
    pub max: autoxide_kernel::time::Duration,
}

impl RoleService {
    pub(crate) fn new(catalog: PermissionCatalog, outbox: Outbox) -> Self {
        RoleService {
            catalog,
            outbox,
            translations: Default::default(),
            entitlements: Default::default(),
            mfa_policy: Default::default(),
            shares: None,
            session_limits: None,
        }
    }

    /// Chia sẻ bản ghi của kernel (`None`: chương trình không có).
    pub(crate) fn with_shares(
        mut self,
        shares: Option<std::sync::Arc<autoxide_kernel::unstable::access::Shares>>,
    ) -> Self {
        self.shares = shares;
        self
    }

    pub(crate) fn shares(&self) -> Option<&autoxide_kernel::unstable::access::Shares> {
        self.shares.as_deref()
    }

    /// Xét hạn phiên hiện tại của khách mỗi request (xem [`SessionLimits`]).
    pub(crate) fn with_session_limits(mut self, limits: SessionLimits) -> Self {
        self.session_limits = Some(limits);
        self
    }

    /// Đọc `auth.require_mfa` của khách qua `policy` (mặc định: luôn tắt).
    pub(crate) fn with_mfa_policy(mut self, policy: crate::mfa::MfaPolicy) -> Self {
        self.mfa_policy = policy;
        self
    }

    /// Chính sách MFA của khách mà service này dùng.
    pub(crate) fn mfa_policy(&self) -> &crate::mfa::MfaPolicy {
        &self.mfa_policy
    }

    /// Hạn mức số nhân sự theo gói.
    pub(crate) fn with_entitlements(
        mut self,
        entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
    ) -> Self {
        self.entitlements = entitlements;
        self
    }

    pub(crate) fn entitlements(
        &self,
    ) -> &autoxide_kernel::unstable::entitlement::EntitlementsHandle {
        &self.entitlements
    }

    /// Mọi permission của chương trình.
    pub(crate) fn catalog(&self) -> &PermissionCatalog {
        &self.catalog
    }

    /// Một trang role, mới tạo trước (mặc định).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<Role>, Error> {
        let read = tenant.db().read();
        let page = read.find::<RoleRow>().page(RoleRow::ID, page).await?;
        let mut permissions = permissions_of(&read, page.data.iter().map(|r| r.id)).await?;
        Ok(page.map(|row| {
            let granted = permissions.remove(&row.id).unwrap_or_default();
            to_role(row, granted)
        }))
    }

    pub(crate) async fn get(&self, tenant: &TenantContext, id: Uuid) -> Result<Role, Error> {
        let read = tenant.db().read();
        let row = read
            .find::<RoleRow>()
            .filter(RoleRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| role_not_found(id))?;
        let mut permissions = permissions_of(&read, [id]).await?;
        Ok(to_role(row, permissions.remove(&id).unwrap_or_default()))
    }

    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        input: RoleInput,
    ) -> Result<Role, Error> {
        let requires_mfa = input.requires_mfa;
        let (name, description, permissions) = self.check(input)?;
        let now = Timestamp::now();
        let id = Uuid::now_v7();
        let transaction = tenant.db().begin_write().await?;
        transaction
            .insert(RoleRow {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                name: name.clone(),
                description: description.clone(),
                all_permissions: false,
                requires_mfa,
                created_at: now,
                updated_at: now,
            })
            .exec()
            .await
            .map_err(|error| name_taken_or(error, &name))?;
        insert_permissions(&transaction, tenant, id, &permissions).await?;
        let after = role_json(&name, &description, &permissions, requires_mfa);
        let event = events::RoleCreated(Change::created(after));
        self.outbox.record(&transaction, tenant, actor, role_subject(id), &event).await?;
        transaction.commit().await?;
        tracing::info!(role_id = %id, "role created");
        self.get(tenant, id).await
    }

    /// Thay toàn bộ tên, mô tả và permission của role `id` (đường hệ thống, không kiểm người sửa) — chỉ để test
    /// dựng dữ liệu; code chạy thật dùng [`update_as`](Self::update_as).
    #[cfg(test)]
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
        input: RoleInput,
        expected: Option<Timestamp>,
    ) -> Result<Role, Error> {
        self.update_checked(tenant, actor, None, id, input, expected).await
    }

    /// Như `update` (đường chỉ có trong test), do `principal` làm (REST, MCP): không thêm, nới hay mở cấm permission mà
    /// chính họ không có (PT-9, [`grants::rules_within`]).
    pub(crate) async fn update_as(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: RoleInput,
        expected: Option<Timestamp>,
    ) -> Result<Role, Error> {
        self.update_checked(tenant, Actor::from(principal), Some(principal), id, input, expected)
            .await
    }

    async fn update_checked(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        authority: Option<&Principal>,
        id: Uuid,
        input: RoleInput,
        expected: Option<Timestamp>,
    ) -> Result<Role, Error> {
        let requires_mfa = input.requires_mfa;
        let (name, description, permissions) = self.check(input)?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá role toàn quyền rồi dòng role này TRƯỚC khi đọc (thứ tự khoá chung, `lock_admin_roles`): hai lần sửa
        // cùng role, hay sửa role xen với gán role / xoá role, nối đuôi nhau — lần sau kiểm theo luật lần trước đã
        // commit, không ghi đè nhau hay lọt qua kiểm "quản trị viên cuối cùng".
        lock_admin_roles(&transaction).await?;
        let current = transaction
            .find::<RoleRow>()
            .filter(RoleRow::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| role_not_found(id))?;
        // Role `admin` dựng sẵn: chỉ đổi được `requires_mfa` (tên, mô tả giữ nguyên, không
        // permission nào) — bảo vệ tài khoản quyền cao nhất là chỗ cần MFA nhất.
        let only_mfa = current.all_permissions
            && name == current.name
            && description == current.description
            && permissions.grants.is_empty()
            && permissions.denies.is_empty();
        if current.all_permissions && !only_mfa {
            return Err(builtin_role());
        }
        // Siết sang đòi MFA khi tài khoản dịch vụ đang giữ role: nó không bao giờ có MFA, nên mất quyền mà không ai biết.
        if requires_mfa && !current.requires_mfa {
            service_accounts::refuse_mfa_role_of_service_accounts(&transaction, id).await?;
        }
        // Nới yêu cầu MFA của role (kể cả role `admin`) là mở quyền cho người giữ role chưa bật MFA: người sửa phải
        // trao được role đó. Siết thì không cần.
        if let Some(authority) = authority
            && current.requires_mfa
            && !requires_mfa
        {
            let give = [(root_of(tenant.id()).as_uuid(), id)];
            if let Err(error) =
                require_grantable(&transaction, tenant, &self.catalog, authority, &give, &[]).await
            {
                transaction.rollback().await?;
                return Err(error);
            }
        }
        if let Some(authority) = authority
            && let Some(holder) =
                crate::role::conditions::restricted_holder(&transaction, &behind(authority), id)
                    .await?
        {
            transaction.rollback().await?;
            return Err(authority.refusal_about(holder, crate::role::conditions::own_conditions()));
        }
        if let Some(authority) = authority {
            let mut rules = permissions_of(&transaction, [id]).await?;
            let held = rules.remove(&id).unwrap_or_default();
            let unrailed =
                grants::unrailed_of(&transaction, tenant, &self.catalog, authority).await?;
            let within = |covering: grants::Covering<'_>| {
                grants::rules_within(covering, root_of(tenant.id()), &held, &permissions)
            };
            if let Err(refused) = within(grants::Covering::new(authority, unrailed.as_ref())) {
                transaction.rollback().await?;
                tracing::warn!(role_id = %id, "role change beyond the editor refused");
                // Agent chỉ có API key hay grant OAuth nên không có phần "quyền lâu dài chưa qua rào" (`unrailed_of`).
                let Some(alone) = authority.alone() else { return Err(refused) };
                return Err(who_lacks(refused, within(grants::Covering::of(alone))));
            }
            let loosens_mfa = current.requires_mfa && !requires_mfa;
            if let Err(error) = self
                .require_own_role_lasting(
                    &transaction,
                    tenant,
                    authority,
                    id,
                    &held,
                    Some(&permissions),
                    loosens_mfa,
                )
                .await
            {
                transaction.rollback().await?;
                return Err(error);
            }
            // Thêm / nới / bỏ cấm permission nhạy cảm, hay bỏ đòi MFA của role rủi ro cao: là trao quyền cho mọi người
            // giữ role (và mọi luật SCIM / OIDC trỏ tới nó) — người sửa vừa xác nhận lại (step-up).
            let mut fresh = self.require_fresh_rules(authority, &held, &permissions);
            if fresh.is_ok() && current.requires_mfa && !requires_mfa {
                fresh = self.require_fresh_grant(&transaction, authority, [id], []).await;
            }
            if let Err(error) = fresh {
                transaction.rollback().await?;
                return Err(error);
            }
        }
        let before = role_snapshot(&transaction, &current).await?;
        // Thêm permission cấm cho role đang được quản trị viên cuối cùng giữ thì không còn ai đủ
        // mọi permission: chặn như bỏ role `admin` của họ.
        let admins_before = if permissions.denies.is_empty() {
            0
        } else {
            count_active_admins(&transaction).await?
        };
        let mut update = transaction
            .update::<RoleRow>()
            .set(RoleRow::REQUIRES_MFA, requires_mfa)
            .set(RoleRow::NAME, name.clone())
            .set(RoleRow::DESCRIPTION, description.clone())
            .set(RoleRow::UPDATED_AT, Timestamp::now())
            .filter(RoleRow::ID.eq(id));
        if let Some(expected) = expected {
            // Kiểm phiên bản ngay trong câu `UPDATE`.
            update = update.filter(RoleRow::UPDATED_AT.eq(expected));
        }
        let updated = update.exec().await.map_err(|error| name_taken_or(error, &name))?;
        if updated == 0 {
            transaction.rollback().await?;
            return Err(autoxide_kernel::version::changed());
        }
        transaction
            .delete::<RolePermissionRow>()
            .filter(RolePermissionRow::ROLE_ID.eq(id))
            .exec()
            .await?;
        insert_permissions(&transaction, tenant, id, &permissions).await?;
        if admins_before > 0 && count_active_admins(&transaction).await? == 0 {
            transaction.rollback().await?;
            return Err(last_admin());
        }
        let after = role_json(&name, &description, &permissions, requires_mfa);
        let event = events::RoleUpdated(Change::updated(before, after));
        self.outbox.record(&transaction, tenant, actor, role_subject(id), &event).await?;
        transaction.commit().await?;
        tracing::info!(role_id = %id, "role changed");
        self.get(tenant, id).await
    }

    /// Xoá role `id`; người dùng đang có role này mất nó (đường hệ thống, không kiểm người xoá) — chỉ để test;
    /// code chạy thật dùng [`delete_as`](Self::delete_as).
    #[cfg(test)]
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
    ) -> Result<(), Error> {
        self.delete_checked(tenant, actor, None, id, None).await
    }

    /// Như `delete` (đường chỉ có trong test), do `principal` làm (REST, MCP): xoá role là gỡ nó khỏi mọi người giữ —
    /// cùng luật với gỡ role khỏi một người (`grantable`, kể cả permission cấm). `expected`: phiên bản (`updated_at`) người
    /// gọi đã đọc; khác thì 412.
    pub(crate) async fn delete_as(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        self.delete_checked(tenant, Actor::from(principal), Some(principal), id, expected).await
    }

    async fn delete_checked(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        authority: Option<&Principal>,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Cùng thứ tự khoá với `update_checked`: role toàn quyền, rồi dòng role này, rồi membership (xoá theo foreign
        // key) — gán role đang chạy song song không khoá ngược.
        lock_admin_roles(&transaction).await?;
        let current = transaction
            .find::<RoleRow>()
            .filter(RoleRow::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| role_not_found(id))?;
        if current.all_permissions {
            return Err(builtin_role());
        }
        if expected.is_some_and(|expected| expected != current.updated_at) {
            transaction.rollback().await?;
            return Err(autoxide_kernel::version::changed());
        }
        if let Some(authority) = authority {
            let take = [(root_of(tenant.id()).as_uuid(), id)];
            if let Err(error) =
                require_grantable(&transaction, tenant, &self.catalog, authority, &[], &take).await
            {
                transaction.rollback().await?;
                return Err(error);
            }
            let rules = permissions_of(&transaction, [id]).await?.remove(&id).unwrap_or_default();
            if let Err(error) = self
                .require_own_role_lasting(&transaction, tenant, authority, id, &rules, None, false)
                .await
            {
                transaction.rollback().await?;
                return Err(error);
            }
            // Xoá role cấm permission nhạy cảm là bỏ cấm cho mọi người giữ nó: người xoá vừa xác nhận lại (step-up).
            if let Err(error) = self.require_fresh_grant(&transaction, authority, [], [id]).await {
                transaction.rollback().await?;
                return Err(error);
            }
        }
        let before = role_snapshot(&transaction, &current).await?;
        transaction.delete::<RoleRow>().filter(RoleRow::ID.eq(id)).exec().await?;
        // Luật ánh xạ nhóm SCIM trỏ tới role này và dấu "do SCIM cấp" của nó: không có
        // foreign key, xoá cùng transaction (membership xoá theo foreign key của `auth_user_role`).
        scim_grants::forget_role(&transaction, tenant, id).await?;
        // Lần kích hoạt role này (đang chờ / đang chạy) kết thúc cùng role. Trước khi đụng dòng chia sẻ: như người tự kết
        // thúc kích hoạt (khoá lần kích hoạt rồi mới tới khoá ghi chia sẻ của khách), không khoá chéo trên Postgres.
        self.end_unbacked(&transaction, tenant, actor, Some(id), None, true).await?;
        // Chia sẻ bản ghi cho role này đi cùng role.
        let role = autoxide_kernel::unstable::access::ShareSubject::Role(id);
        autoxide_kernel::unstable::access::Shares::forget_subject(&transaction, tenant, role)
            .await?;
        let event = events::RoleDeleted(Change::deleted(before));
        self.outbox.record(&transaction, tenant, actor, role_subject(id), &event).await?;
        transaction.commit().await?;
        tracing::info!(role_id = %id, "role deleted");
        Ok(())
    }

    /// Role (id, tên) của từng người trong `user_ids`, theo tên — một câu truy vấn cho cả trang
    /// (`GET /auth/users?include=roles`, đề bài giao diện B1).
    pub(crate) async fn names_of_users(
        &self,
        tenant: &TenantContext,
        user_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<(Uuid, String)>>, Error> {
        let mut by_user: HashMap<Uuid, Vec<(Uuid, String)>> = HashMap::new();
        if user_ids.is_empty() {
            return Ok(by_user);
        }
        // Hai câu cho cả trang (không theo từng người): membership của những người này, rồi tên các role đó.
        let read = tenant.db().read();
        let held = read
            .find::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.is_in(user_ids.iter().copied()))
            .all()
            .await?;
        let role_ids: BTreeSet<Uuid> = held.iter().map(|row| row.role_id).collect();
        let roles = read
            .find::<RoleRow>()
            .filter(RoleRow::ID.is_in(role_ids))
            .order_asc(RoleRow::NAME)
            .all()
            .await?;
        for role in &roles {
            for row in held.iter().filter(|row| row.role_id == role.id) {
                by_user.entry(row.user_id).or_default().push((role.id, role.name.clone()));
            }
        }
        Ok(by_user)
    }

    /// Kiểm và chuẩn hoá dữ liệu vào; báo mọi trường sai cùng lúc.
    fn check(&self, input: RoleInput) -> Result<CheckedRole, Error> {
        let name = input.name.trim().to_owned();
        let description = input.description.trim().to_owned();
        let mut problems = Vec::new();
        if !is_role_name(&name) {
            problems.push(
                FieldError::new(
                    "name",
                    "pattern",
                    "must be 1 to {name_max_length} characters: lowercase letters, digits, `_` \
                     and `-`, starting with a letter",
                )
                .with_param("name_max_length", NAME_MAX_LENGTH),
            );
        }
        if description.chars().count() > DESCRIPTION_MAX_LENGTH {
            problems.push(
                FieldError::new(
                    "description",
                    "length",
                    "must be at most {description_max_length} characters long",
                )
                .with_param("description_max_length", DESCRIPTION_MAX_LENGTH),
            );
        }
        if input.permissions.len() + input.grants.len() + input.denies.len() > MAX_PERMISSIONS {
            problems.push(
                FieldError::new(
                    "permissions",
                    "length",
                    "must list at most {max_permissions} permissions",
                )
                .with_param("max_permissions", MAX_PERMISSIONS),
            );
        }
        for (index, permission) in input.permissions.iter().enumerate() {
            if !self.catalog.contains(permission) {
                problems.push(FieldError::new(
                    format!("permissions[{index}]"),
                    "unknown",
                    "is not a permission of this system (list the valid ones with GET /api/v1/auth/permissions)",
                ));
            }
        }
        let mut seen = BTreeSet::new();
        for (index, (permission, scope)) in input.grants.iter().enumerate() {
            match self.catalog.iter().find(|known| known.name() == permission) {
                None => problems.push(FieldError::new(
                    format!("grants[{index}].permission"),
                    "unknown",
                    "is not a permission of this system (list the valid ones with GET /api/v1/auth/permissions)",
                )),
                // Permission không theo nút chỉ cấp được cho cả khách.
                Some(known) if !known.is_scoped() && *scope != Scope::Tenant => {
                    problems.push(
                        FieldError::new(
                            format!("grants[{index}].scope"),
                            "scope_not_supported",
                            "`{permission}` can only be granted for the whole tenant (`tenant`)",
                        )
                        .with_param("permission", permission),
                    );
                }
                Some(_) => {}
            }
            if input.permissions.contains(permission) || !seen.insert(permission.as_str()) {
                problems.push(
                    FieldError::new(
                        format!("grants[{index}].permission"),
                        "duplicate",
                        "`{permission}` is listed more than once; give each permission one scope",
                    )
                    .with_param("permission", permission),
                );
            }
        }
        let mut denied = BTreeSet::new();
        for (index, permission) in input.denies.iter().enumerate() {
            if !self.catalog.contains(permission) {
                problems.push(FieldError::new(
                    format!("denies[{index}]"),
                    "unknown",
                    "is not a permission of this system (list the valid ones with GET /api/v1/auth/permissions)",
                ));
            } else if input.permissions.contains(permission) || seen.contains(permission.as_str()) {
                problems.push(
                    FieldError::new(
                        format!("denies[{index}]"),
                        "conflict",
                        "`{permission}` is also granted by this role; a role either grants or \
                         denies a permission",
                    )
                    .with_param("permission", permission),
                );
            }
            denied.insert(permission.clone());
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let mut granted: std::collections::BTreeMap<String, Scope> =
            input.permissions.into_iter().map(|permission| (permission, Scope::Tenant)).collect();
        granted.extend(input.grants);
        let rules = RoleRules {
            grants: granted.into_iter().collect(),
            denies: denied.into_iter().collect(),
        };
        Ok((name, description, rules))
    }
}

/// Mô tả của role `admin` dựng sẵn (như migration m0003 gieo cho khách mặc định).
const ADMIN_DESCRIPTION: &str =
    "Every permission, including permissions added later. Built in: cannot be changed or deleted.";

/// Chủ thể (subject) của event về role `id`.
fn role_subject(id: Uuid) -> Option<String> {
    Some(format!("auth.role:{id}"))
}

/// Ảnh chụp một role cho audit: tên, mô tả, permission.
async fn role_snapshot(
    transaction: &TenantTx,
    row: &RoleRow,
) -> Result<events::RoleSnapshot, Error> {
    let mut permissions = permissions_of(transaction, [row.id]).await?;
    let granted = permissions.remove(&row.id).unwrap_or_default();
    Ok(role_json(&row.name, &row.description, &granted, row.requires_mfa))
}

/// Role cho audit: tên, mô tả, permission (tên) và độ sâu của từng permission.
fn role_json(
    name: &str,
    description: &str,
    rules: &RoleRules,
    requires_mfa: bool,
) -> events::RoleSnapshot {
    let names = rules.grants.iter().map(|(permission, _)| permission.clone()).collect();
    let scopes = rules
        .grants
        .iter()
        .map(|(permission, scope)| (permission.clone(), scope.as_str().to_owned()))
        .collect();
    // `denies` rỗng thì vắng khoá (`skip_serializing_if` ở `RoleSnapshot`).
    events::RoleSnapshot {
        name: name.to_owned(),
        description: description.to_owned(),
        permissions: names,
        scopes,
        denies: rules.denies.clone(),
        requires_mfa,
    }
}

/// Tên các role, cho audit.
fn role_names(roles: &[Role]) -> events::RoleNames {
    events::RoleNames(roles.iter().map(|role| role.name.clone()).collect())
}

fn is_role_name(name: &str) -> bool {
    name.chars().count() <= NAME_MAX_LENGTH
        && name.chars().next().is_some_and(|first| first.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

async fn insert_permissions(
    transaction: &TenantTx,
    tenant: &TenantContext,
    role_id: Uuid,
    rules: &RoleRules,
) -> Result<(), Error> {
    let allows = rules.grants.iter().map(|(permission, scope)| (permission, *scope, ALLOW));
    let denies = rules.denies.iter().map(|permission| (permission, Scope::Tenant, DENY));
    for (permission, scope, effect) in allows.chain(denies) {
        transaction
            .insert(RolePermissionRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                role_id,
                permission: permission.clone(),
                scope: scope.as_str().to_owned(),
                effect: effect.to_owned(),
            })
            .exec()
            .await?;
    }
    Ok(())
}

fn to_role(row: RoleRow, rules: RoleRules) -> Role {
    let RoleRules { grants, denies } = rules;
    Role {
        id: row.id,
        name: row.name,
        description: row.description,
        all_permissions: row.all_permissions,
        requires_mfa: row.requires_mfa,
        permissions: grants.iter().map(|(permission, _)| permission.clone()).collect(),
        grants,
        denies,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

#[cfg(test)]
mod scope_rule_tests;
#[cfg(test)]
mod self_grant_tests;
#[cfg(test)]
mod tests;
