//! Uỷ quyền theo cây khách hàng.
//!
//! Khách cha P cấp: "người giữ role R (ở nút gốc của P) được làm việc ở khách con C, tại nút O của
//! C, với các permission của R". Người đó gọi API như thường bằng credential của P, kèm header
//! `Autoxide-Tenant: C`; kernel hỏi [`DelegationService::enter`] mỗi request — thu hồi, hết hạn
//! có hiệu lực ngay request kế. Mọi thay đổi họ làm ở C ghi event với `Actor.access` = uỷ quyền
//! (audit của C thấy); việc cấp, thu hồi ghi ở P.

use autoxide_kernel::access::{AccessPath, Grant, Principal, Realm};
use autoxide_kernel::db::{Cond, Queries as _, Record, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::pagination::{Order, Page, PageRequest, Pagination};
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId, root_of};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::access::who_lacks;
use uuid::Uuid;

use crate::events;

/// Một uỷ quyền (`auth_delegation`). Khoá chính (`tenant_id`, `id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_delegation", scope = tenant)]
pub(crate) struct DelegationRow {
    /// Khách cha: bên cấp, giữ dòng.
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub child_tenant_id: Uuid,
    /// Role của khách cha.
    pub role_id: Uuid,
    /// Nút của khách con mà quyền gắn vào.
    pub org_id: Uuid,
    pub reason: String,
    pub granted_by: Option<Uuid>,
    pub expires_at: Option<Timestamp>,
    pub revoked_at: Option<Timestamp>,
    pub revoked_by: Option<Uuid>,
    pub created_at: Timestamp,
}

pub(crate) type Delegation = DelegationRow;

/// Uỷ quyền mới.
pub(crate) struct NewDelegation {
    pub child_tenant_id: Uuid,
    pub role_id: Uuid,
    pub org_id: Option<Uuid>,
    pub expires_at: Option<Timestamp>,
    pub reason: String,
}

const REASON_MAX: usize = 500;

pub(crate) struct DelegationService {
    pub tenants: TenantDirectory,
    pub outbox: Outbox,
    /// Mọi permission của chương trình: mở role toàn quyền khi có role cấm.
    pub catalog: autoxide_kernel::unstable::access::PermissionCatalog,
    /// `auth.require_mfa` của khách nhà: bắt mọi nhân sự bật MFA.
    pub mfa_policy: crate::mfa::MfaPolicy,
}

/// Uỷ quyền còn hiệu lực lúc `at`.
fn live(at: Timestamp) -> Cond<DelegationRow> {
    Cond::all().with(DelegationRow::REVOKED_AT.is_null()).with(
        Cond::any()
            .with(DelegationRow::EXPIRES_AT.is_null())
            .with(DelegationRow::EXPIRES_AT.gt(Some(at))),
    )
}

impl DelegationService {
    /// Các khách cha có thể đã uỷ quyền cho `tenant`. Khách đã xoá hẳn thì không: database của nó có thể không còn để mở.
    async fn givers(&self, tenant: &TenantContext) -> Result<Vec<TenantId>, Error> {
        let mut parents = self.tenants.tenant_ancestors(tenant.id()).await?;
        let erased = self.tenants.erased_tenants(&parents).await?;
        parents.retain(|parent| !erased.contains(parent));
        Ok(parents)
    }

    /// Khách cha `parent` cấp uỷ quyền (người gọi đã có `auth.delegations.manage`).
    pub(crate) async fn grant(
        &self,
        parent: &TenantContext,
        principal: &Principal,
        input: NewDelegation,
    ) -> Result<Delegation, Error> {
        let now = Timestamp::now();
        let reason = input.reason.trim().to_owned();
        let mut problems = Vec::new();
        if reason.is_empty() || reason.chars().count() > REASON_MAX {
            problems.push(
                FieldError::new("reason", "length", "must be 1 to {max} characters")
                    .with_param("max", REASON_MAX),
            );
        }
        if input.expires_at.is_some_and(|at| at <= now) {
            problems.push(FieldError::new("expires_at", "past", "must be in the future"));
        }
        // Nhân sự của khách nền tảng chỉ vào dữ liệu khách khác bằng lần cấp hỗ trợ có thời hạn, theo chính sách hỗ trợ
        // khách đó tự đặt (`support`); uỷ quyền là đường của khách cha bình thường, không mở cho nền tảng.
        if parent.is_platform() {
            problems.push(FieldError::new(
                "child_tenant_id",
                "auth.delegation_from_platform",
                "the platform tenant does not delegate; platform staff enter a tenant with support access \
                 (`POST /api/v1/auth/support-grants`), under that tenant's support policy",
            ));
        }
        let child_id = TenantId::from_uuid(input.child_tenant_id);
        let ancestors = self.tenants.tenant_ancestors(child_id).await?;
        if !ancestors.contains(&parent.id()) {
            problems.push(
                FieldError::new(
                    "child_tenant_id",
                    "auth.delegation_not_descendant",
                    "tenant `{tenant}` is not a child of this tenant",
                )
                .with_param("tenant", input.child_tenant_id),
            );
        }
        let org = input.org_id.map(OrgId::from_uuid).unwrap_or(root_of(child_id));
        match crate::role::role_grants(parent, &[input.role_id]).await?.get(&input.role_id) {
            None => problems.push(FieldError::new(
                "role_id",
                "not_found",
                "no such role in this tenant",
            )),
            // Toàn quyền ở một nút con nghĩa là cả permission cấp khách: chỉ cho ở nút gốc.
            Some((true, _)) if org != root_of(child_id) => problems.push(FieldError::new(
                "org_id",
                "invalid",
                "a role with every permission can only be delegated at the root unit",
            )),
            Some(_) => {}
        }
        if problems.is_empty() {
            let child =
                self.tenants.open_other_tenant(child_id, &crate::cross_tenant::DELEGATION).await?;
            let lineage = OrgTree::ancestors(&child.db().read_latest(), child_id, org).await?;
            if lineage.is_empty() && org != root_of(child_id) {
                problems.push(FieldError::new(
                    "org_id",
                    "auth.membership_org_invalid",
                    "no such unit in the child tenant",
                ));
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        // Uỷ quyền trao quyền của role ở khách con cho mọi người giữ role đó: người cấp phải có mọi permission của role ở
        // gốc khách mình, ít nhất rộng bằng role cho (như khi gán role), không thì 403 `auth.role_beyond_you`. Phần bị rào
        // của khách mình cắt chỉ tính khi quyền lâu dài của chính người cấp giữ nó (`covers_role`): admin thật của khách
        // có rào vẫn uỷ quyền được role `admin`.
        let parent_root = root_of(parent.id());
        let row = DelegationRow {
            tenant_id: TenantKey::new(parent.id()),
            id: Uuid::now_v7(),
            child_tenant_id: input.child_tenant_id,
            role_id: input.role_id,
            org_id: org.as_uuid(),
            reason,
            granted_by: Some(principal.user_id()),
            expires_at: input.expires_at,
            revoked_at: None,
            revoked_by: None,
            created_at: now,
        };
        let transaction = parent.db().begin_write().await?;
        // Thứ tự khoá chung của module: role toàn quyền trước dòng role.
        crate::role::lock_admin_roles(&transaction).await?;
        // Luật của role đọc lại dưới khoá dòng role (thứ tự khoá chung: role rồi membership): lần sửa role chạy song song
        // nối đuôi, nên không uỷ quyền được role vừa được nới rộng hơn người cấp ngay sau lần kiểm.
        let granted = crate::role::locked_role_grants(&transaction, input.role_id).await?;
        let Some(granted) = granted.as_ref().map(Some) else {
            // Role vừa bị xoá sau lần kiểm đầu vào.
            transaction.rollback().await?;
            return Err(Error::validation(vec![FieldError::new(
                "role_id",
                "not_found",
                "no such role in this tenant",
            )]));
        };
        // Rào của khách cha cắt bớt quyền của người cấp: phần ngoài rào xét theo quyền lâu dài của chính họ.
        let unrailed =
            crate::role::unrailed_of(&transaction, parent, &self.catalog, principal).await?;
        let may_give = |who: &Principal, unrailed: Option<&Principal>| {
            if self.covers_role(who, unrailed, parent_root, granted) {
                return Ok(());
            }
            Err(crate::role::role_beyond_you(parent_root.as_uuid(), input.role_id))
        };
        if let Err(refused) = may_give(principal, unrailed.as_ref()) {
            transaction.rollback().await?;
            // Agent chỉ có API key hay grant OAuth nên không có phần "quyền lâu dài chưa qua rào" (`unrailed_of`).
            let Some(alone) = principal.alone() else { return Err(refused) };
            return Err(who_lacks(refused, may_give(alone, None)));
        }
        // Người có membership giới hạn (điều kiện, role đủ điều kiện) không uỷ quyền role chính mình giữ:
        // uỷ quyền mở cho người giữ role đó (kể cả mình) quyền ở khách con, còn mãi sau lần kích hoạt có hạn.
        if let Some(holder) = crate::role::conditions::restricted_holder(
            &transaction,
            &crate::role::behind(principal),
            input.role_id,
        )
        .await?
        {
            transaction.rollback().await?;
            return Err(principal.refusal_about(holder, crate::role::conditions::own_conditions()));
        }
        // Uỷ quyền role chính mình giữ mở quyền đó cho cả mình ở khách con: phải nằm trong quyền LÂU DÀI của mình đọc lại
        // trong transaction — không dựa vào quyền tạm hay quyền vừa bị gỡ của bản nạp lúc xác thực.
        for person in crate::role::behind(principal) {
            let holds = transaction
                .find::<crate::role::entity::UserRoleRow>()
                .filter(crate::role::entity::UserRoleRow::USER_ID.eq(person))
                .filter(crate::role::entity::UserRoleRow::ROLE_ID.eq(input.role_id))
                .exists()
                .await?;
            if !holds {
                continue;
            }
            let all_staff = self.mfa_policy.all_staff(parent).await?;
            let lasting = crate::role::lasting_principal_on(
                &transaction,
                parent,
                &self.catalog,
                person,
                all_staff,
            )
            .await?;
            if !self.covers_role(&lasting, None, parent_root, granted) {
                transaction.rollback().await?;
                let error = crate::role::role_beyond_you(parent_root.as_uuid(), input.role_id);
                return Err(principal.refusal_about(person, error));
            }
        }
        transaction.insert(row.clone()).exec().await?;
        let event = events::DelegationGranted(Change::created(describe(&row)));
        self.outbox
            .record(&transaction, parent, Actor::from(principal), subject(row.id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(delegation_id = %row.id, child = %row.child_tenant_id, "delegation granted");
        Ok(row)
    }

    /// `principal` có mọi permission của role `granted` ở gốc `parent_root` của khách mình, ít nhất rộng bằng role cho.
    /// Permission nằm ngoài rào của khách mình (quyền của `principal` bị rào cắt): chỉ khi quyền lâu dài chưa qua rào
    /// `unrailed` của chính người cấp có nó — như khi gán role (`crate::role::Covering`).
    fn covers_role(
        &self,
        principal: &Principal,
        unrailed: Option<&Principal>,
        parent_root: OrgId,
        granted: Option<&(bool, crate::role::RoleRules)>,
    ) -> bool {
        let covers = |name: &str, scope: autoxide_kernel::access::Scope| {
            if principal.outside_guardrail(name) {
                unrailed.is_some_and(|lasting| {
                    crate::role::covers_at_root(lasting, parent_root, name, scope)
                })
            } else {
                crate::role::covers_at_root(principal, parent_root, name, scope)
            }
        };
        match granted {
            // Role `admin` phủ cả permission thêm sau: người cấp phải toàn quyền (quyền lâu dài, khi bị rào cắt), không
            // chỉ có từng permission của danh mục hiện tại.
            Some((true, _)) => {
                (principal.has_all_permissions()
                    || unrailed.is_some_and(Principal::has_all_permissions))
                    && self.catalog.iter().all(|permission| {
                        covers(permission.name(), autoxide_kernel::access::Scope::Tenant)
                    })
            }
            Some((false, rules)) => rules.grants.iter().all(|(name, scope)| covers(name, *scope)),
            None => false,
        }
    }

    /// Khách `tenant` thu hồi uỷ quyền `id`: uỷ quyền nó đã cấp cho khách con, hay uỷ quyền một khách cấp trên đã cấp
    /// cho chính nó (khách con không bị buộc giữ quyền vào do bên trên cấp). Đã thu hồi: giữ nguyên (gọi lại an toàn).
    pub(crate) async fn revoke(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Delegation, Error> {
        let own = tenant
            .db()
            .read_latest()
            .find::<DelegationRow>()
            .filter(DelegationRow::ID.eq(id))
            .exists()
            .await?;
        if own {
            return self.revoke_in(tenant, tenant, principal, id).await;
        }
        // Uỷ quyền đến: dòng nằm ở khách cha đã cấp; event ghi ở cả hai khách (audit của mỗi bên thấy).
        for parent in self.givers(tenant).await? {
            let parent =
                self.tenants.open_other_tenant(parent, &crate::cross_tenant::DELEGATION).await?;
            let incoming = parent
                .db()
                .read_latest()
                .find::<DelegationRow>()
                .filter(DelegationRow::ID.eq(id))
                .filter(DelegationRow::CHILD_TENANT_ID.eq(tenant.id().as_uuid()))
                .exists()
                .await?;
            if incoming {
                return self.revoke_in(&parent, tenant, principal, id).await;
            }
        }
        Err(not_found(id))
    }

    /// Thu hồi uỷ quyền `id` giữ ở khách `parent`; người gọi `principal` thuộc khách `caller` (chính `parent`, hay khách
    /// con nhận uỷ quyền).
    async fn revoke_in(
        &self,
        parent: &TenantContext,
        caller: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Delegation, Error> {
        let transaction = parent.db().begin_write().await?;
        let current = transaction
            .find::<DelegationRow>()
            .filter(DelegationRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        if current.revoked_at.is_some() {
            transaction.rollback().await?;
            return Ok(current);
        }
        // Điều kiện "chưa thu hồi" nằm ngay trong câu `UPDATE` (giữ khoá dòng tới hết transaction): hai lần thu hồi
        // cùng lúc, đúng một lần ghi và ghi event; lần kia thấy đã thu hồi.
        let updated = transaction
            .update::<DelegationRow>()
            .set(DelegationRow::REVOKED_AT, Some(Timestamp::now()))
            .set(DelegationRow::REVOKED_BY, Some(principal.user_id()))
            .filter(DelegationRow::ID.eq(id))
            .filter(DelegationRow::REVOKED_AT.is_null())
            .exec()
            .await?;
        if updated == 0 {
            transaction.rollback().await?;
            return parent
                .db()
                .read_latest()
                .find::<DelegationRow>()
                .filter(DelegationRow::ID.eq(id))
                .one()
                .await?
                .ok_or_else(|| not_found(id));
        }
        let after = transaction
            .find::<DelegationRow>()
            .filter(DelegationRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        let event =
            events::DelegationRevoked(Change::updated(describe(&current), describe(&after)));
        self.outbox
            .record(&transaction, parent, Actor::from(principal), subject(id), &event)
            .await?;
        transaction.commit().await?;
        if caller.id() != parent.id() {
            // Khách con thu hồi: audit của nó cũng thấy. Ghi sau commit (hai khách có thể ở hai database, không chung
            // transaction). Uỷ quyền đã thu hồi xong, nên lần ghi này hỏng thì chỉ log, không trả lỗi: trả lỗi thì client
            // tưởng chưa thu hồi, gọi lại sẽ gặp dòng đã thu hồi và không ghi event lần nữa.
            if let Err(error) = self.record_in_child(caller, principal, id, &event).await {
                tracing::warn!(
                    delegation_id = %id,
                    tenant_id = %caller.id(),
                    error = %error,
                    "delegation revoke event not recorded in the child tenant"
                );
            }
        }
        tracing::info!(delegation_id = %id, "delegation revoked");
        Ok(after)
    }

    /// Ghi event thu hồi `event` ở khách con `caller` (transaction riêng, sau khi khách cha đã commit).
    async fn record_in_child(
        &self,
        caller: &TenantContext,
        principal: &Principal,
        id: Uuid,
        event: &events::DelegationRevoked,
    ) -> Result<(), Error> {
        let write = caller.db().begin_write().await?;
        self.outbox.record(&write, caller, Actor::from(principal), subject(id), event).await?;
        write.commit().await
    }

    /// Một trang uỷ quyền khách `tenant` đã cấp cho các khách con (`outgoing`), mới nhất trước (trừ
    /// `order=asc`); keyset theo id trên khoá chính (tenant_id, id).
    pub(crate) async fn outgoing(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<Delegation>, Error> {
        tenant
            .db()
            .read()
            .find::<DelegationRow>()
            .page_keyed(DelegationRow::ID, |row| row.id, page)
            .await
    }

    /// Một trang uỷ quyền các khách cấp trên đã cấp cho khách `tenant` (`incoming`), mới nhất trước (trừ
    /// `order=asc`). Mỗi khách cấp trên (tối đa 16 tầng, có thể ở database khác) cho một trang keyset theo id
    /// với cùng con trỏ (index (tenant_id, child_tenant_id, id)); gộp lại theo id: mỗi nguồn đã cho `limit`
    /// dòng đầu sau con trỏ nên `limit` dòng đầu của bản gộp là trang đúng.
    pub(crate) async fn incoming(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<Delegation>, Error> {
        let mut found = Vec::new();
        let mut more = false;
        let mut total: Option<u64> = page.wants_total().then_some(0);
        for parent in self.givers(tenant).await? {
            let parent =
                self.tenants.open_other_tenant(parent, &crate::cross_tenant::DELEGATION).await?;
            let part = parent
                .db()
                .read()
                .find::<DelegationRow>()
                .filter(DelegationRow::CHILD_TENANT_ID.eq(tenant.id().as_uuid()))
                .page_keyed(DelegationRow::ID, |row| row.id, page)
                .await?;
            more |= part.pagination.next_cursor.is_some();
            total = total.zip(part.pagination.total).map(|(sum, part)| sum.saturating_add(part));
            found.extend(part.data);
        }
        match page.order() {
            Order::Asc => found.sort_by_key(|row| row.id),
            Order::Desc => found.sort_by_key(|row| std::cmp::Reverse(row.id)),
        }
        let limit = page.limit() as usize;
        more |= found.len() > limit;
        found.truncate(limit);
        let next_cursor = more
            .then(|| {
                found.last().map(|row| {
                    autoxide_kernel::unstable::pagination::id_cursor(row.id, page.order())
                })
            })
            .flatten();
        Ok(Page {
            data: found,
            pagination: Pagination::new(page.limit(), next_cursor).with_total(total),
        })
    }

    /// Uỷ quyền còn hiệu lực cho người dùng `user_id` của khách `home`: những uỷ quyền cho role
    /// họ giữ ở nút gốc của `home`. `child`: chỉ cho khách con đó. `facts`: địa chỉ và giờ của request đang vào —
    /// role ở nút gốc có điều kiện không thoả thì không mở uỷ quyền.
    pub(crate) async fn usable(
        &self,
        home: &TenantContext,
        user_id: Uuid,
        child: Option<TenantId>,
        facts: Option<&crate::role::conditions::RequestFacts>,
    ) -> Result<Vec<Delegation>, Error> {
        // Nhân sự nền tảng vào khách khác chỉ bằng cấp hỗ trợ (theo chính sách hỗ trợ của khách đó): uỷ quyền có cha là
        // khách nền tảng (cấp trước khi bị cấm ở `grant`) không mở gì — không vào được, không hiện ở `GET /me/tenants`.
        if home.is_platform() {
            return Ok(Vec::new());
        }
        let roles = root_roles(home, user_id, facts).await?;
        if roles.is_empty() {
            return Ok(Vec::new());
        }
        // Bản vừa commit: uỷ quyền vừa thu hồi hết hiệu lực ngay ở request kế tiếp.
        let read = home.db().read_latest();
        let mut select = read
            .find::<DelegationRow>()
            .filter(DelegationRow::ROLE_ID.is_in(roles))
            .filter(live(Timestamp::now()));
        if let Some(child) = child {
            select = select.filter(DelegationRow::CHILD_TENANT_ID.eq(child.as_uuid()));
        }
        select.order_asc(DelegationRow::ID).all().await
    }

    /// Role trong `roles` (role của khách nhà `home` mà uỷ quyền mở vào khách `child`) bị giữ vì người dùng `user_id` chưa
    /// bật MFA: role đòi MFA, hay `auth.require_mfa` của khách nhà HAY của khách con đang vào — khách con đã bắt mọi
    /// nhân sự có MFA thì người vào từ khách cha cũng không dùng quyền ở đó khi chưa có MFA (không thì cài đặt có lối
    /// vòng). Một luật cho lúc vào (`enter`), `GET /me` và `GET /me/tenants`.
    pub(crate) async fn withheld_by_mfa(
        &self,
        home: &TenantContext,
        user_id: Uuid,
        child: &TenantContext,
        roles: &[Uuid],
    ) -> Result<std::collections::HashSet<Uuid>, Error> {
        let all_staff =
            self.mfa_policy.all_staff(home).await? || self.mfa_policy.all_staff(child).await?;
        crate::role::roles_blocked_by_mfa(home, user_id, roles, all_staff).await
    }

    /// Người `principal` (đã xác thực ở khách nhà) vào khách `target` bằng uỷ quyền: quyền là
    /// permission của các role được uỷ quyền, gắn ở nút của uỷ quyền trong `target`. Không có uỷ
    /// quyền nào còn hiệu lực: `None`. API key và người dùng cuối không vào bằng uỷ quyền.
    pub(crate) async fn enter(
        &self,
        principal: &Principal,
        target: &TenantContext,
        facts: &crate::role::conditions::RequestFacts,
    ) -> Result<Option<Principal>, Error> {
        if principal.realm() == Realm::EndUser
            || !principal.is_session()
            || principal.operator_from().is_some()
        {
            return Ok(None);
        }
        let home = self
            .tenants
            .open_other_tenant(principal.tenant_id(), &crate::cross_tenant::HOME_TENANT)
            .await?;
        let delegations =
            self.usable(&home, principal.user_id(), Some(target.id()), Some(facts)).await?;
        let Some(first) = delegations.first() else { return Ok(None) };
        let access = AccessPath::Delegation(first.id);
        let roles: Vec<Uuid> = delegations.iter().map(|row| row.role_id).collect();
        let granted = crate::role::role_grants(&home, &roles).await?;
        // Role đòi MFA mà người này chưa bật MFA: không cấp ở khách con, như ở khách nhà (cấm vẫn
        // giữ).
        // `auth.require_mfa` của khách nhà HAY của khách con đang vào: khách con đã bắt mọi nhân sự có MFA thì người vào
        // từ khách cha cũng không dùng quyền ở đó khi chưa có MFA (không thì cài đặt có lối vòng).
        let blocked = self.withheld_by_mfa(&home, principal.user_id(), target, &roles).await?;
        let mut grants = Vec::new();
        // Lệnh cấm của mọi role người này giữ ở khách nhà, không chỉ của role được uỷ quyền.
        let mut denied = home_bans(principal, &self.catalog);
        let mut everything = false;
        // Permission của role bị giữ vì chưa bật MFA: thiếu thì lỗi nói rõ phải bật MFA (`mfa_enrollment_required`),
        // như ở khách nhà, thay vì `permission_denied`.
        let mut awaiting_mfa: Vec<String> = Vec::new();
        for delegation in &delegations {
            let org = OrgId::from_uuid(delegation.org_id);
            let Some((all, rules)) = granted.get(&delegation.role_id) else { continue };
            denied.extend(rules.denies.iter().cloned());
            if blocked.contains(&delegation.role_id) {
                if *all {
                    awaiting_mfa
                        .extend(self.catalog.iter().map(|permission| permission.name().to_owned()));
                } else {
                    awaiting_mfa.extend(rules.grants.iter().map(|(name, _)| name.clone()));
                }
                continue;
            }
            // Role toàn quyền của khách cha chỉ uỷ quyền được ở nút gốc của khách con (`grant`).
            everything |= *all;
            for (permission, scope) in &rules.grants {
                grants.push((permission.clone(), Grant::new(org, *scope)));
            }
        }
        let entered = if everything {
            Principal::with_all_permissions(principal.user_id())
        } else {
            Principal::with_grants(principal.user_id(), grants)
        };
        // Role cấm thắng mọi role cấp, như ở khách nhà.
        let entered = entered
            .in_tenant(home.id())
            .operating(target.id())
            .without(denied, &self.catalog)
            .awaiting_mfa(awaiting_mfa)
            .with_access(access);
        Ok(Some(entered))
    }
}

/// Permission mà một role của người `principal` CẤM ở khách nhà của họ. Cấm thắng mọi role cấp ở mọi đường vào: người vào
/// khách khác (uỷ quyền, cấp hỗ trợ) mang theo lệnh cấm đó — không thì vào khách con là đường vòng qua lệnh cấm. Phần
/// nằm ngoài rào của khách nhà không tính: rào đó là của khách nhà, khách được vào có rào riêng.
pub(crate) fn home_bans(
    principal: &Principal,
    catalog: &autoxide_kernel::unstable::access::PermissionCatalog,
) -> Vec<String> {
    catalog
        .iter()
        .map(autoxide_kernel::access::Permission::name)
        .filter(|name| principal.is_denied(name) && !principal.outside_guardrail(name))
        .map(str::to_owned)
        .collect()
}

/// Người dùng `user_id` của khách nhà `home` có uỷ quyền còn hiệu lực mà role bị giữ vì chưa bật MFA ở ít nhất một khách
/// con — cùng luật với lúc vào (role đòi MFA, `auth.require_mfa` của khách nhà HAY khách con). Dùng khi bật yếu tố thứ
/// hai đầu tiên (`reauth`): người chỉ biết mật khẩu không được tự bật MFA rồi dùng uỷ quyền. Khách con không mở được
/// (đã xoá) thì bỏ qua.
pub(crate) async fn delegated_mfa_pending(
    tenants: &TenantDirectory,
    policy: &crate::mfa::MfaPolicy,
    home: &TenantContext,
    user_id: Uuid,
) -> Result<bool, Error> {
    if home.is_platform() {
        return Ok(false);
    }
    let roles = root_roles(home, user_id, None).await?;
    if roles.is_empty() {
        return Ok(false);
    }
    let delegations = home
        .db()
        .read_latest()
        .find::<DelegationRow>()
        .filter(DelegationRow::ROLE_ID.is_in(roles))
        .filter(live(Timestamp::now()))
        .all()
        .await?;
    if delegations.is_empty() {
        return Ok(false);
    }
    let home_all = policy.all_staff(home).await?;
    let mut children: Vec<Uuid> = delegations.iter().map(|row| row.child_tenant_id).collect();
    children.sort_unstable();
    children.dedup();
    for child_id in children {
        let roles: Vec<Uuid> = delegations
            .iter()
            .filter(|row| row.child_tenant_id == child_id)
            .map(|row| row.role_id)
            .collect();
        let all_staff = home_all
            || match tenants
                .open_other_tenant(TenantId::from_uuid(child_id), &crate::cross_tenant::DELEGATION)
                .await
            {
                Ok(child) => policy.all_staff(&child).await?,
                // Khách con không còn trong sổ (dòng khách hay nơi đặt đã gỡ): uỷ quyền ở đó không dùng được nữa.
                // Lỗi khác (database tạm hỏng, database riêng của khách đã xoá không mở được) trả về — đóng chặt: coi là
                // "không cần hộp thư" thì người chỉ biết mật khẩu lọt bước chứng minh hộp thư; đổi lại người đó phải
                // chờ database lên lại hay uỷ quyền bị thu hồi.
                Err(error) if error.kind() == autoxide_kernel::error::ErrorKind::NotFound => {
                    continue;
                }
                Err(error) => return Err(error),
            };
        if !crate::role::roles_blocked_by_mfa(home, user_id, &roles, all_staff).await?.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Role người dùng `user_id` giữ ở nút gốc của khách `tenant` (uỷ quyền theo cây khách hàng). Với `facts` (request
/// đang xác thực): bỏ role mà điều kiện của membership không thoả — không thì vào khách con là đường
/// vòng qua điều kiện. `None` (liệt kê, không phải quyết định quyền): điều kiện coi như thoả.
async fn root_roles(
    tenant: &TenantContext,
    user_id: Uuid,
    facts: Option<&crate::role::conditions::RequestFacts>,
) -> Result<Vec<Uuid>, Error> {
    let root = root_of(tenant.id()).as_uuid();
    // Bản vừa commit: role vừa gỡ ở khách nhà thôi mở uỷ quyền ngay.
    Ok(tenant
        .db()
        .read_latest()
        .find::<crate::role::entity::UserRoleRow>()
        .filter(crate::role::entity::UserRoleRow::USER_ID.eq(user_id))
        .filter(crate::role::entity::UserRoleRow::ORG_ID.eq(Some(root)))
        // Role chỉ đủ điều kiện không mở uỷ quyền: kích hoạt chỉ có hiệu lực ở khách nhà.
        .filter(crate::role::entity::UserRoleRow::ELIGIBLE.eq(false))
        .all()
        .await?
        .into_iter()
        .filter(|row| {
            match (
                facts,
                crate::role::conditions::Conditions::from_stored(row.conditions.as_deref()),
            ) {
                (Some(facts), Some(conditions)) => conditions.hold(facts),
                _ => true,
            }
        })
        .map(|row| row.role_id)
        .collect())
}

/// Chủ thể của event về uỷ quyền `id`.
fn subject(id: Uuid) -> Option<String> {
    Some(format!("auth.delegation:{id}"))
}

fn describe(row: &Delegation) -> events::DelegationSnapshot {
    events::DelegationSnapshot {
        child_tenant_id: row.child_tenant_id,
        role_id: row.role_id,
        org_id: row.org_id,
        expires_at: row.expires_at,
        revoked_at: row.revoked_at,
        reason: row.reason.clone(),
    }
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("auth.delegation_not_found", "There is no delegation `{id}`.")
        .with_param("id", id)
}
