//! Kiểm "chỉ cấp được quyền mình có" khi gán role (membership, lời mời, SCIM, OIDC): so cả tên
//! permission LẪN phạm vi mà role sẽ phủ ở nút được gán.

use autoxide_kernel::access::Grant;

use super::*;

/// Những người đứng sau một việc của `actor`: chính họ, và người đã duyệt khi việc đó là lệnh của agent. Luật "không tự
/// làm cho chính mình" (tự cấp quyền, giữ lại quyền tạm, tự cho mình vào khách) xét cả hai: việc người ta không tự làm
/// cho mình được thì cũng không duyệt cho agent làm.
pub(crate) fn behind(actor: &Principal) -> BTreeSet<Uuid> {
    std::iter::once(actor.user_id())
        .chain(actor.approval().map(|approval| approval.approved_by))
        .collect()
}

/// Người chịu trách nhiệm cho thứ `actor` để lại và xét tiếp về sau (lời mời): người đã duyệt khi là lệnh của agent.
pub(crate) fn answerable(actor: &Principal) -> Uuid {
    actor.approval().map_or_else(|| actor.user_id(), |approval| approval.approved_by)
}

/// `user_id` đứng sau việc của `actor` ([`behind`]).
pub(crate) fn acts_for(actor: &Principal, user_id: Uuid) -> bool {
    behind(actor).contains(&user_id)
}

/// Vì sao `actor` không gán được các role `roles` ở nút `org_id` (rỗng: gán được): nút phải có
/// trong khách và trong phạm vi của người gán, role phải có, `admin` chỉ ở gốc, và người gán phải
/// có mọi permission của role với phạm vi bao được phạm vi role sẽ phủ khi gán ở `org_id` (không
/// tự nâng quyền — cả về tên lẫn về độ rộng). `field`: tiền tố tên ô (`memberships[0].`).
/// Dùng cho membership, lời mời, luật nhóm SCIM và role mặc định của nhà cung cấp OIDC.
pub(crate) async fn grant_problems<H: Handle<Access = InTenant> + autoxide_kernel::db::Executor>(
    connection: &H,
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    actor: &Principal,
    field: &str,
    org_id: Uuid,
    roles: &BTreeSet<Uuid>,
) -> Result<Vec<FieldError>, Error> {
    let unrailed = unrailed_of(connection, tenant, catalog, actor).await?;
    let covering = Covering { actor, unrailed: unrailed.as_ref() };
    grant_problems_in(connection, tenant, catalog, covering, field, org_id, roles).await
}

/// Thân của [`grant_problems`] với người làm đã nạp (`covering`).
async fn grant_problems_in<H: Handle<Access = InTenant> + autoxide_kernel::db::Executor>(
    connection: &H,
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    covering: Covering<'_>,
    field: &str,
    org_id: Uuid,
    roles: &BTreeSet<Uuid>,
) -> Result<Vec<FieldError>, Error> {
    let actor = covering.actor;
    let mut problems = Vec::new();
    let root = root_of(tenant.id());
    let org = OrgId::from_uuid(org_id);
    let ancestors = OrgTree::ancestors(connection, tenant.id(), org).await?;
    if org != root && ancestors.is_empty() {
        problems.push(FieldError::new(
            format!("{field}org_id"),
            "unknown",
            "is not an organization unit of this tenant",
        ));
        return Ok(problems);
    }
    if !actor.reaches(connection, org).await? {
        problems.push(FieldError::new(
            format!("{field}org_id"),
            "out_of_scope",
            "must be a unit you work in (one of your roles covers it)",
        ));
    }
    // Chuỗi tổ tiên của nút (kể cả chính nó và gốc — gốc có thể chưa có dòng trong cây).
    let mut chain = ancestors;
    chain.extend([org, root]);
    let found =
        connection.find::<RoleRow>().filter(RoleRow::ID.is_in(roles.iter().copied())).all().await?;
    let mut grants = permissions_of(connection, found.iter().map(|row| row.id)).await?;
    for role_id in roles {
        let Some(row) = found.iter().find(|row| row.id == *role_id) else {
            problems.push(FieldError::new(
                format!("{field}role_ids"),
                "unknown",
                "every entry must be the id of an existing role",
            ));
            continue;
        };
        if row.all_permissions && org != root {
            problems.push(FieldError::new(
                format!("{field}role_ids"),
                "root_only",
                "the `admin` role can only be given at the root unit",
            ));
        }
        let covers =
            if row.all_permissions {
                // Role `admin` phủ mọi thứ cho cả khách: chỉ người toàn quyền, không bị rào nút, cấp được.
                covers_everything(catalog, covering)
            } else {
                grants.remove(&row.id).unwrap_or_default().grants.iter().all(
                    |(permission, scope)| actor_covers(covering, org, &chain, permission, *scope),
                )
            };
        if !covers {
            problems.push(
                FieldError::new(
                    format!("{field}role_ids"),
                    MORE_THAN_YOU_HAVE,
                    "role `{role}` has permissions you do not have, or has them more widely \
                     than you do; you cannot give it",
                )
                .with_param("role", &row.name)
                // Cho [`refuse_grants`] dựng lỗi 403, và cho máy biết đúng role nào ở nút nào.
                .with_param("role_id", row.id)
                .with_param("org_id", org_id),
            );
        }
    }
    Ok(problems)
}

/// Tên việc trong lỗi xác nhận lại (step-up) khi trao role rủi ro cao.
pub(crate) const GRANT_ACTION: &str = "auth.roles.grant";

impl RoleService {
    /// Chỗ kiểm chung "trao quyền rủi ro cao đòi người trao vừa xác nhận lại danh tính" cho các đường
    /// một NGƯỜI trao role dưới permission không rủi ro cao (`auth.roles.manage`, `auth.invitations.manage`):
    /// `PUT /users/{id}/roles`, membership (kể cả role đủ điều kiện, đổi điều kiện), lời mời, luật kích hoạt, sửa / xoá
    /// role. Đường dưới permission `destructive` (luật nhóm SCIM, duyệt thành viên SCIM, role mặc định OIDC, uỷ quyền
    /// xuống khách con — `auth.scim.manage`, `auth.oidc.manage`, `auth.delegations.manage`) đã bị đòi step-up ngay ở
    /// `require` của handler / tool, không kiểm lại ở đây.
    ///
    /// `give`: role được trao (hay nới: bỏ điều kiện, bỏ "đủ điều kiện", bỏ đòi MFA); rủi ro cao khi là `admin`
    /// (`all_permissions`) hay có permission nhạy cảm ([`sensitive`]: `destructive` / `money` / `sensitive_data` /
    /// khách đánh dấu / duyệt lệnh hai người). `lift`: role bị gỡ (khỏi người, hay xoá hẳn) — gỡ là bỏ permission CẤM của nó, nên rủi ro cao khi nó
    /// cấm một permission nhạy cảm.
    ///
    /// Vì sao cần: phiên cũ (bị lấy cắp) của quản trị viên không được tạo tài khoản đồng phạm có quyền cao rồi dùng
    /// phiên MỚI của tài khoản đó. Người gọi không gắn `StepUp` (API key, job, token SCIM, đăng nhập OIDC chạy theo luật
    /// đã lưu) không bị hỏi — luật đó đã được một người vừa xác nhận lại lưu; luật tự động thì bị chặn
    /// (`step_up_not_automatable`) khi role rủi ro cao. Kiểm `require_fresh_named` TRƯỚC: phiên mới đi tiếp không tốn
    /// câu truy vấn nào.
    pub(crate) async fn require_fresh_grant<H>(
        &self,
        connection: &H,
        actor: &Principal,
        give: impl IntoIterator<Item = Uuid>,
        lift: impl IntoIterator<Item = Uuid>,
    ) -> Result<(), Error>
    where
        H: Handle<Access = InTenant> + autoxide_kernel::db::Executor,
    {
        require_fresh_grant_in(&self.catalog, connection, actor, give, lift).await
    }

    /// Như [`require_fresh_grant`](Self::require_fresh_grant) cho việc SỬA luật một role (`replace_role`): sửa có hiệu
    /// lực ngay với mọi người đang giữ role và mọi luật nhóm SCIM / role mặc định OIDC trỏ tới nó, nên THÊM hay NỚI
    /// rộng một permission nhạy cảm, hay BỎ CẤM nó, là trao nó — dù role đang chưa ai giữ.
    pub(crate) fn require_fresh_rules(
        &self,
        actor: &Principal,
        before: &RoleRules,
        after: &RoleRules,
    ) -> Result<(), Error> {
        let Err(refused) = actor.require_fresh_named(GRANT_ACTION) else { return Ok(()) };
        let widened = after.grants.iter().any(|(name, scope)| {
            let had = before.grants.iter().find(|(old, _)| old == name).map(|(_, old)| *old);
            had.is_none_or(|old| scope_rank(*scope) > scope_rank(old))
                && self.sensitive(actor, name)
        });
        let lifted = before
            .denies
            .iter()
            .any(|name| !after.denies.contains(name) && self.sensitive(actor, name));
        if widened || lifted { Err(refused) } else { Ok(()) }
    }

    fn sensitive(&self, actor: &Principal, name: &str) -> bool {
        sensitive(&self.catalog, actor, name)
    }

    /// Khi `authority` đổi role của CHÍNH mình (`user_id` là họ, hay là người duyệt lệnh này, [`acts_for`]): ngoài quyền nạp lúc xác thực, việc này còn phải nằm
    /// trong quyền LÂU DÀI của họ đọc lại trên `connection` (transaction ghi đã khoá dòng người dùng) — quyền tạm (role
    /// đủ điều kiện đang kích hoạt) hay quyền vừa bị gỡ (lần đổi khác commit giữa lúc xác thực và lúc ghi) không dùng
    /// để tự cấp mình thứ thường trực. `give`: cặp (nút, role) thêm hay đổi — phải cấp được; `take`: cặp gỡ — tự gỡ
    /// role là bớt quyền, chỉ lệnh cấm của role bị bỏ là mở thêm: phải bỏ được. Người khác: không kiểm thêm.
    pub(crate) async fn require_own_lasting<H>(
        &self,
        connection: &H,
        tenant: &TenantContext,
        authority: &Principal,
        user_id: Uuid,
        give: &[(Uuid, Uuid)],
        take: &[(Uuid, Uuid)],
    ) -> Result<(), Error>
    where
        H: Handle<Access = InTenant> + autoxide_kernel::db::Executor,
    {
        if !acts_for(authority, user_id) || (give.is_empty() && take.is_empty()) {
            return Ok(());
        }
        let lasting = self.lasting_principal_on(connection, tenant, user_id).await?;
        require_grantable(connection, tenant, &self.catalog, &lasting, give, &[])
            .await
            .map_err(|error| authority.refusal_about(user_id, error))?;
        let root = root_of(tenant.id());
        let mut rules = permissions_of(connection, take.iter().map(|(_, role)| *role)).await?;
        for (org_id, role_id) in take {
            let held = rules.remove(role_id).unwrap_or_default();
            if opens_beyond(Covering::of(&lasting), root, &held, &RoleRules::default()).is_some() {
                return Err(authority.refusal_about(user_id, role_beyond_you(*org_id, *role_id)));
            }
        }
        Ok(())
    }

    /// Như [`Self::require_own_lasting`] cho việc sửa (`before` → `after`, `loosens_mfa`: bỏ đòi MFA) hay xoá
    /// (`after` `None`) role `role_id` mà CHÍNH `authority` đang giữ (ở bất kỳ nút nào): sửa có hiệu lực ngay với họ,
    /// nên phần mở thêm quyền (thêm, nới, bỏ cấm, bỏ đòi MFA; xoá: bỏ mọi lệnh cấm của role) phải nằm trong quyền lâu
    /// dài của họ đọc lại trên `connection`. Không giữ role đó: không kiểm thêm.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn require_own_role_lasting<H>(
        &self,
        connection: &H,
        tenant: &TenantContext,
        authority: &Principal,
        role_id: Uuid,
        before: &RoleRules,
        after: Option<&RoleRules>,
        loosens_mfa: bool,
    ) -> Result<(), Error>
    where
        H: Handle<Access = InTenant> + autoxide_kernel::db::Executor,
    {
        let holders = connection
            .find::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.is_in(behind(authority)))
            .filter(UserRoleRow::ROLE_ID.eq(role_id))
            .all()
            .await?;
        let holders: BTreeSet<Uuid> = holders.into_iter().map(|row| row.user_id).collect();
        for holder in holders {
            let lasting = self.lasting_principal_on(connection, tenant, holder).await?;
            self.lasting_opens(connection, tenant, &lasting, role_id, before, after, loosens_mfa)
                .await
                .map_err(|error| authority.refusal_about(holder, error))?;
        }
        Ok(())
    }

    /// Phần của [`Self::require_own_role_lasting`] cho một người giữ role, với quyền lâu dài `lasting` của họ.
    #[allow(clippy::too_many_arguments)]
    async fn lasting_opens<H>(
        &self,
        connection: &H,
        tenant: &TenantContext,
        lasting: &Principal,
        role_id: Uuid,
        before: &RoleRules,
        after: Option<&RoleRules>,
        loosens_mfa: bool,
    ) -> Result<(), Error>
    where
        H: Handle<Access = InTenant> + autoxide_kernel::db::Executor,
    {
        let root = root_of(tenant.id());
        let empty = RoleRules::default();
        if let Some(permission) =
            opens_beyond(Covering::of(lasting), root, before, after.unwrap_or(&empty))
        {
            return Err(match after {
                Some(_) => permission_beyond_you(&permission),
                None => role_beyond_you(root.as_uuid(), role_id),
            });
        }
        if loosens_mfa
            && !grantable(
                connection,
                tenant,
                &self.catalog,
                lasting,
                (root.as_uuid(), role_id),
                true,
            )
            .await?
        {
            return Err(role_beyond_you(root.as_uuid(), role_id));
        }
        Ok(())
    }
}

/// Thân của [`RoleService::require_fresh_grant`].
async fn require_fresh_grant_in<H>(
    catalog: &PermissionCatalog,
    connection: &H,
    actor: &Principal,
    give: impl IntoIterator<Item = Uuid>,
    lift: impl IntoIterator<Item = Uuid>,
) -> Result<(), Error>
where
    H: Handle<Access = InTenant> + autoxide_kernel::db::Executor,
{
    let Err(refused) = actor.require_fresh_named(GRANT_ACTION) else { return Ok(()) };
    let give: BTreeSet<Uuid> = give.into_iter().collect();
    let lift: BTreeSet<Uuid> = lift.into_iter().collect();
    let ids: BTreeSet<Uuid> = give.union(&lift).copied().collect();
    if ids.is_empty() {
        return Ok(());
    }
    let rows =
        connection.find::<RoleRow>().filter(RoleRow::ID.is_in(ids.iter().copied())).all().await?;
    let mut rules = permissions_of(connection, ids.iter().copied()).await?;
    for row in rows {
        let rule = rules.remove(&row.id).unwrap_or_default();
        let gives = give.contains(&row.id)
            && (row.all_permissions
                || rule.grants.iter().any(|(name, _)| sensitive(catalog, actor, name)));
        let lifts = lift.contains(&row.id)
            && rule.denies.iter().any(|name| sensitive(catalog, actor, name));
        if gives || lifts {
            tracing::info!(role_id = %row.id, "high-risk role change needs a recent sign-in");
            return Err(refused);
        }
    }
    Ok(())
}

/// Trao permission `name` là trao quyền rủi ro cao: nó nhạy cảm với `actor` (`destructive` / `money` / khách đánh dấu),
/// hay là `sensitive_data` (xem dữ liệu cá nhân, và các việc "trao quyền vào" nằm dưới loại này: đổi cấu hình khách,
/// duyệt API key, vào hỗ trợ, xem như người dùng). Vì sao rộng hơn `is_sensitive`: tài khoản đồng phạm luôn qua được step-up
/// bằng phiên mới của nó, nên việc phải chặn là lúc trao. Tên không có trong danh mục (module đã gỡ) không mở được gì.
fn sensitive(catalog: &PermissionCatalog, actor: &Principal, name: &str) -> bool {
    catalog
        .iter()
        .any(|permission| permission.name() == name && actor.is_sensitive_to_give(permission))
}

/// Thứ tự rộng dần của độ sâu grant: `own < unit < subtree < tenant`.
fn scope_rank(scope: Scope) -> u8 {
    match scope {
        Scope::Own => 0,
        Scope::Unit => 1,
        Scope::Subtree => 2,
        Scope::Tenant => 3,
    }
}

/// Cặp (nút, role) của lần gán membership `wanted` (kèm điều kiện `conditions_of`, role đủ điều kiện `eligible_of` theo
/// cùng thứ tự) không có y hệt trong `held` (cùng nút, role, "đủ điều kiện", điều kiện): thêm mới hay đổi. `root`: nút
/// gốc (dòng cũ có `org_id` NULL).
pub(crate) fn changed_pairs(
    held: &[UserRoleRow],
    wanted: &[(Uuid, BTreeSet<Uuid>)],
    conditions_of: &[Option<String>],
    eligible_of: &[BTreeSet<Uuid>],
    root: Uuid,
) -> Vec<(Uuid, Uuid)> {
    let mut changed = Vec::new();
    for (((org_id, roles), conditions), eligible) in
        wanted.iter().zip(conditions_of).zip(eligible_of)
    {
        for role_id in roles {
            let same = held.iter().any(|row| {
                row.org_id.unwrap_or(root) == *org_id
                    && row.role_id == *role_id
                    && row.eligible == eligible.contains(role_id)
                    && row.conditions == *conditions
            });
            if !same {
                changed.push((*org_id, *role_id));
            }
        }
    }
    changed
}

/// Mã của ô lỗi "role vượt quyền người gán" trong [`grant_problems`].
pub(crate) const MORE_THAN_YOU_HAVE: &str = "more_than_you_have";

/// Kết quả của [`grant_problems`] cho đường tạo (membership, lời mời, luật nhóm SCIM, role mặc định OIDC): còn lỗi
/// đầu vào (nút / role không có, ngoài phạm vi…) thì 422 với các lỗi đó; chỉ còn role vượt quyền người gán thì 403
/// `auth.role_beyond_you` — cùng mã với gỡ vượt quyền và `PUT /users/{id}/roles`, ô lỗi giữ trong `errors`
/// (P16 (iii)). Không vượt quyền khi đầu vào sai: lỗi đầu vào báo trước.
pub(crate) fn refuse_grants(problems: Vec<FieldError>) -> Result<(), Error> {
    let (beyond, input): (Vec<_>, Vec<_>) =
        problems.into_iter().partition(|problem| problem.code == MORE_THAN_YOU_HAVE);
    if !input.is_empty() {
        return Err(Error::validation(input));
    }
    let Some(first) = beyond.first() else { return Ok(()) };
    let param = |name: &str| {
        first.params().find(|(key, _)| *key == name).map(|(_, value)| value.to_owned())
    };
    let mut error =
        role_beyond_you(param("org_id").unwrap_or_default(), param("role_id").unwrap_or_default());
    for field in beyond {
        error = error.with_field(field);
    }
    Err(error)
}

/// Chỗ kiểm chung cho mọi đường đổi membership mà người làm không trực tiếp chọn từng role (nhóm
/// SCIM, luật ánh xạ, đồng bộ SCIM): `authority` phải cấp được từng
/// cặp (nút, role) trong `give` và trong `take` ("chỉ cấp, giữ hay gỡ cái mình có"); không thì 403
/// `auth.role_beyond_you`. Token SCIM: `authority` là người tạo token, tính lúc dùng token.
pub(crate) async fn require_grantable<
    H: Handle<Access = InTenant> + autoxide_kernel::db::Executor,
>(
    connection: &H,
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    authority: &Principal,
    give: &[(Uuid, Uuid)],
    take: &[(Uuid, Uuid)],
) -> Result<(), Error> {
    if give.is_empty() && take.is_empty() {
        return Ok(());
    }
    let unrailed = unrailed_of(connection, tenant, catalog, authority).await?;
    let covering = Covering { actor: authority, unrailed: unrailed.as_ref() };
    for (pairs, giving) in [(give, true), (take, false)] {
        for (org_id, role_id) in pairs {
            if !grantable_in(connection, tenant, catalog, covering, (*org_id, *role_id), giving)
                .await?
            {
                tracing::warn!(%role_id, %org_id, giving, "role change beyond the authority refused");
                return Err(role_beyond_you(*org_id, *role_id));
            }
        }
    }
    Ok(())
}

/// `authority` cấp (`giving`) hay gỡ được role `role_id` ở nút `org_id` không. Gỡ thì nút / role
/// không còn trong khách được coi là gỡ được (không còn quyền gì để gỡ).
///
/// Gỡ một role (khỏi một người, hay xoá hẳn role) còn bỏ các permission CẤM của nó — cấm thắng mọi role khác, nên
/// bỏ cấm là mở thêm quyền: người gỡ phải có mọi permission role cấm (cùng luật với [`rules_beyond`] khi sửa role). Một luật dùng chung cho `PUT /users/{id}/roles`, membership, xoá role và SCIM.
pub(crate) async fn grantable<H: Handle<Access = InTenant> + autoxide_kernel::db::Executor>(
    connection: &H,
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    authority: &Principal,
    (org_id, role_id): (Uuid, Uuid),
    giving: bool,
) -> Result<bool, Error> {
    let unrailed = unrailed_of(connection, tenant, catalog, authority).await?;
    let covering = Covering { actor: authority, unrailed: unrailed.as_ref() };
    grantable_in(connection, tenant, catalog, covering, (org_id, role_id), giving).await
}

/// Thân của [`grantable`] với người làm đã nạp (`covering`): vòng lặp nạp quyền lâu dài một lần.
async fn grantable_in<H: Handle<Access = InTenant> + autoxide_kernel::db::Executor>(
    connection: &H,
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    covering: Covering<'_>,
    (org_id, role_id): (Uuid, Uuid),
    giving: bool,
) -> Result<bool, Error> {
    let roles = BTreeSet::from([role_id]);
    let problems =
        grant_problems_in(connection, tenant, catalog, covering, "", org_id, &roles).await?;
    if problems.iter().any(|problem| giving || problem.code != "unknown") {
        return Ok(false);
    }
    if giving {
        return Ok(true);
    }
    let mut rules = permissions_of(connection, [role_id]).await?;
    let denies = rules.remove(&role_id).unwrap_or_default().denies;
    let root = root_of(tenant.id());
    Ok(denies.iter().all(|permission| lifts_ban(covering, root, permission)))
}

/// `actor` bao được mọi quyền của `target` không — tên permission LẪN phạm vi (nút, độ sâu) của từng grant,
/// cùng luật với khi gán role ([`grant_problems`]); dùng cho việc tác động lên tài khoản người khác (xoá, khoá,
/// đổi email, nhận về tài khoản, thu hồi API key — `require_covers`). Trước đây chỉ so tên (P16 (i)).
pub(crate) async fn covers_all<H: Handle<Access = InTenant> + autoxide_kernel::db::Executor>(
    connection: &H,
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    actor: &Principal,
    target: &Principal,
) -> Result<bool, Error> {
    let unrailed = unrailed_of(connection, tenant, catalog, actor).await?;
    let covering = Covering { actor, unrailed: unrailed.as_ref() };
    if target.has_all_permissions() {
        // Như gán role `admin`: chỉ người toàn quyền, không bị rào nút.
        return Ok(covers_everything(catalog, covering));
    }
    let Some(map) = target.grant_map() else { return Ok(true) };
    let root = root_of(tenant.id());
    let mut chains: HashMap<OrgId, Vec<OrgId>> = HashMap::new();
    for (permission, grants) in map {
        for grant in grants {
            let chain = match chains.get(&grant.org) {
                Some(chain) => chain,
                None => {
                    let mut chain = OrgTree::ancestors(connection, tenant.id(), grant.org).await?;
                    chain.extend([grant.org, root]);
                    chains.entry(grant.org).or_insert(chain)
                }
            };
            if !actor_covers(covering, grant.org, chain, permission, grant.scope) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// `actor` giữ `permission` ở nút gốc `root` của khách của họ, ít nhất rộng bằng độ sâu `needed` — dùng khi trao quyền
/// sang khách KHÁC (cấp hỗ trợ, xin vào khách): phạm vi ở khách khác không tương ứng nút nào của khách mình, nên quyền
/// chỉ ở một nhánh của khách mình không đủ để trao quyền đó ở gốc khách khác. So cả độ sâu, không chỉ tên.
pub(crate) fn covers_at_root(
    actor: &Principal,
    root: OrgId,
    permission: &str,
    needed: Scope,
) -> bool {
    plain_covers(actor, root, &[root], permission, needed)
}

/// Người làm bỏ được lệnh cấm `permission` không. Cấm có hiệu lực ở cả khách (thắng mọi role, mọi nút), nên bỏ cấm mở
/// lại `permission` ở mọi nút người giữ có grant: người bỏ phải có nó ở độ sâu `tenant`, không bị rào nút — không chỉ
/// có TÊN permission ở một nhánh. Permission nằm ngoài rào của khách: xét theo quyền lâu dài của họ ([`Covering`]).
fn lifts_ban(covering: Covering<'_>, root: OrgId, permission: &str) -> bool {
    actor_covers(covering, root, &[root], permission, Scope::Tenant)
}

pub(crate) fn role_beyond_you(org_id: impl ToString, role_id: impl ToString) -> Error {
    Error::forbidden(
        "auth.role_beyond_you",
        "Role `{role_id}` at unit `{org_id}` has permissions that you do not have (for a SCIM \
         token: that the person who created the token does not have now), or has them more \
         widely; you cannot give it or take it away this way. Ask someone who holds every \
         permission of that role at that unit.",
    )
    .with_reason(autoxide_kernel::unstable::access::BEYOND_CALLER)
    .with_param("role_id", role_id)
    .with_param("org_id", org_id)
}

/// PT-9: sửa luật của role có hiệu lực ngay với mọi người đang giữ role — kể cả người
/// sửa. Permission được THÊM hay NỚI rộng (`before` → `after`) phải là thứ `actor` đang có, đủ rộng, ở nút gốc
/// (role có thể được giữ ở bất kỳ nút nào); bỏ một permission cấm cũng là mở thêm quyền, cần `actor` có
/// permission đó. Ngược lại cũng vậy (P16 (iv)): BỎ hay THU HẸP một permission là gỡ
/// nó khỏi mọi người giữ role, như gỡ role — người sửa phải bao được grant cũ ở gốc; THÊM cấm là gỡ permission đó ở
/// cả khách — người sửa phải có nó ở độ sâu `tenant`, không rào. Trả permission đầu tiên vượt quyền (`None`: được).
pub(crate) fn rules_beyond(
    covering: Covering<'_>,
    root: OrgId,
    before: &RoleRules,
    after: &RoleRules,
) -> Option<String> {
    let rank = scope_rank;
    if let Some(opened) = opens_beyond(covering, root, before, after) {
        return Some(opened);
    }
    for (permission, scope) in &before.grants {
        let now = after.grants.iter().find(|(new, _)| new == permission).map(|(_, new)| *new);
        let narrowed = now.is_none_or(|new| rank(new) < rank(*scope));
        if narrowed && !actor_covers(covering, root, &[root], permission, *scope) {
            return Some(permission.clone());
        }
    }
    after
        .denies
        .iter()
        .find(|permission| {
            !before.denies.contains(permission) && !lifts_ban(covering, root, permission)
        })
        .cloned()
}

/// Phần "mở thêm quyền" của [`rules_beyond`]: permission được THÊM hay NỚI rộng (`before` → `after`) mà `actor` không
/// có đủ rộng ở gốc, hay lệnh cấm bị BỎ mà `actor` không bỏ được. Trả permission đầu tiên như vậy (`None`: không có).
fn opens_beyond(
    covering: Covering<'_>,
    root: OrgId,
    before: &RoleRules,
    after: &RoleRules,
) -> Option<String> {
    for (permission, scope) in &after.grants {
        let had = before.grants.iter().find(|(old, _)| old == permission).map(|(_, old)| *old);
        let widened = had.is_none_or(|old| scope_rank(*scope) > scope_rank(old));
        if widened && !actor_covers(covering, root, &[root], permission, *scope) {
            return Some(permission.clone());
        }
    }
    before
        .denies
        .iter()
        .find(|permission| {
            !after.denies.contains(permission) && !lifts_ban(covering, root, permission)
        })
        .cloned()
}

pub(crate) fn permission_beyond_you(permission: &str) -> Error {
    Error::forbidden(
        "auth.permission_beyond_you",
        "You cannot give a role permission `{permission}` (or give it more widely, lift a ban on \
         it, take it away, narrow it or ban it): you do not have it that widely yourself. Ask \
         someone who has it.",
    )
    .with_param("permission", permission)
}

/// Người làm khi so "bao được": quyền đang dùng được (`actor`, đã qua rào của khách) và, khi rào cắt bớt quyền của họ,
/// quyền LÂU DÀI chưa qua rào (`unrailed`). Permission nằm ngoài rào thì không ai trong khách dùng được, nhưng vẫn
/// "giữ" (có hiệu lực lại khi rào nới): người làm chỉ bao được nó khi chính họ thật giữ nó lâu dài, đủ rộng. Nhờ vậy
/// quản trị viên của khách bị rào vẫn quản được quản trị viên khác, còn role cấp thấp thì không thành "ngang admin" chỉ
/// vì rào hẹp, và không ai cấp được thứ mình không giữ để nó nằm chờ rào nới.
#[derive(Clone, Copy)]
pub(crate) struct Covering<'a> {
    actor: &'a Principal,
    unrailed: Option<&'a Principal>,
}

impl<'a> Covering<'a> {
    /// Người làm không bị rào cắt gì (vd quyền lâu dài đọc thẳng từ database).
    pub(crate) fn of(actor: &'a Principal) -> Self {
        Covering { actor, unrailed: None }
    }

    /// `actor` cùng quyền lâu dài chưa qua rào của họ ([`unrailed_of`]).
    pub(crate) fn new(actor: &'a Principal, unrailed: Option<&'a Principal>) -> Self {
        Covering { actor, unrailed }
    }
}

/// Quyền lâu dài chưa qua rào của `actor` (bỏ role đủ điều kiện) khi rào của khách đã cắt bớt quyền của họ; `None`
/// khi không bị cắt gì, khi họ không làm bằng chính phiên của tài khoản ở khách này, hay khi tài khoản có membership
/// có điều kiện.
pub(crate) async fn unrailed_of<H: Handle<Access = InTenant>>(
    connection: &H,
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    actor: &Principal,
) -> Result<Option<Principal>, Error> {
    let railed = catalog.iter().any(|permission| actor.outside_guardrail(permission.name()));
    // Không áp cho thứ bị giới hạn hơn tài khoản: API key, rào nút, client OAuth (scope), phiên "xem như", người vào
    // bằng uỷ quyền / hỗ trợ — quyền lâu dài của tài khoản rộng hơn thứ họ được dùng.
    if !railed
        || actor.api_key_id().is_some()
        || actor.fence().is_some()
        || actor.oauth().is_some()
        || actor.viewer().is_some()
        || actor.access() != autoxide_kernel::access::AccessPath::Direct
        || actor.operator_from().is_some()
    {
        return Ok(None);
    }
    // Người làm không dùng được permission nào (vd khách bật `auth.require_mfa` mà họ chưa bật MFA: mọi role bị giữ):
    // không mở rộng gì. Quyền lâu dài dựng ở đây không xét cài đặt đó, nên không được thay cho quyền đang bị giữ — và
    // người không có permission nào thì cũng không có gì cần "ngoài rào" để bao.
    if !actor.has_all_permissions() && actor.permissions().is_empty() {
        return Ok(None);
    }
    // Quyền lâu dài coi điều kiện membership (IP, giờ) như thoả: người có membership có điều kiện không được dùng nó
    // để bao thứ có hiệu lực mọi nơi, mọi lúc khi rào nới.
    // (Role đủ điều kiện không cần lọc ở đây: quyền lâu dài vốn đã bỏ chúng.)
    let conditioned = connection
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.eq(actor.user_id()))
        .filter(UserRoleRow::CONDITIONS.is_not_null())
        .exists()
        .await?;
    if conditioned {
        return Ok(None);
    }
    // `all_staff` tắt: người còn dùng được permission (chặn ở trên) thì `auth.require_mfa` không giữ role của họ.
    Ok(Some(lasting_principal_on(connection, tenant, catalog, actor.user_id(), false).await?))
}

/// Người làm có `permission` với phạm vi bao được grant độ sâu `needed` khi gán ở nút `target` (`chain`: các nút tổ
/// tiên của `target`, gồm chính nó và gốc). Permission ngoài rào: xét theo quyền lâu dài ([`Covering`]).
fn actor_covers(
    covering: Covering<'_>,
    target: OrgId,
    chain: &[OrgId],
    permission: &str,
    needed: Scope,
) -> bool {
    if covering.actor.outside_guardrail(permission) {
        return covering
            .unrailed
            .is_some_and(|lasting| plain_covers(lasting, target, chain, permission, needed));
    }
    plain_covers(covering.actor, target, chain, permission, needed)
}

/// Như [`actor_covers`] trên đúng một principal, không xét rào của khách.
fn plain_covers(
    actor: &Principal,
    target: OrgId,
    chain: &[OrgId],
    permission: &str,
    needed: Scope,
) -> bool {
    if !actor.allows(permission) {
        return false;
    }
    // API key gắn nút: mọi quyền chỉ có hiệu lực trong nhánh rào — không cấp được thứ phủ cả khách
    // hay nút ngoài rào.
    if let Some(fence) = actor.fence()
        && (needed == Scope::Tenant || !chain.contains(&fence))
    {
        return false;
    }
    let Some(map) = actor.grant_map() else {
        // Toàn quyền: mọi permission ở độ sâu `tenant`.
        return true;
    };
    let Some(held) = map.get(permission) else { return false };
    held.iter().any(|grant| grant_covers(*grant, target, chain, needed))
}

/// Người làm bao được role `admin` / người toàn quyền: toàn quyền (kể cả permission thêm sau), không bị rào nút. Bị rào
/// của khách cắt bớt: quyền lâu dài phải toàn quyền và mọi permission trong rào vẫn dùng được ở độ sâu `tenant`.
fn covers_everything(catalog: &PermissionCatalog, covering: Covering<'_>) -> bool {
    let actor = covering.actor;
    if actor.fence().is_some() {
        return false;
    }
    if actor.has_all_permissions() {
        return true;
    }
    let Some(lasting) = covering.unrailed else { return false };
    let root = root_of(actor.tenant_id());
    lasting.has_all_permissions()
        && catalog.iter().all(|permission| {
            actor.outside_guardrail(permission.name())
                || plain_covers(actor, root, &[root], permission.name(), Scope::Tenant)
        })
}

/// Một grant của người gán (`held`) có bao được grant độ sâu `needed` ở nút `target` không.
/// Thứ tự rộng dần `own < unit < subtree < tenant`:
/// - `tenant` của người gán bao mọi thứ; cần `tenant` thì chỉ `tenant` bao được.
/// - `subtree` ở một tổ tiên (hay chính nút) bao `subtree` / `unit` / `own` ở nút đó.
/// - `unit` ở đúng nút bao `unit` / `own`; `own` ở đúng nút chỉ bao `own`.
fn grant_covers(held: Grant, target: OrgId, chain: &[OrgId], needed: Scope) -> bool {
    match (held.scope, needed) {
        (Scope::Tenant, _) => true,
        (_, Scope::Tenant) => false,
        (Scope::Subtree, _) => chain.contains(&held.org),
        (Scope::Unit, Scope::Unit | Scope::Own) | (Scope::Own, Scope::Own) => target == held.org,
        (Scope::Unit | Scope::Own, _) => false,
    }
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::access::{Grant, Scope};
    use autoxide_kernel::tenancy::OrgId;
    use uuid::Uuid;

    use super::grant_covers;

    #[test]
    fn grant_hep_khong_bao_duoc_grant_rong() {
        let (root, a, a1, b) = (org(), org(), org(), org());
        // Gán ở A1: chuỗi tổ tiên A1 → A → gốc.
        let chain = [a1, a, root];
        let at = a1;
        let subtree_a = Grant::new(a, Scope::Subtree);
        assert!(grant_covers(subtree_a, at, &chain, Scope::Subtree));
        assert!(grant_covers(subtree_a, at, &chain, Scope::Unit));
        assert!(!grant_covers(subtree_a, at, &chain, Scope::Tenant), "nhánh không cấp cả khách");
        let subtree_b = Grant::new(b, Scope::Subtree);
        assert!(!grant_covers(subtree_b, at, &chain, Scope::Unit), "nhánh khác");
        let unit_a1 = Grant::new(a1, Scope::Unit);
        assert!(grant_covers(unit_a1, at, &chain, Scope::Unit));
        assert!(grant_covers(unit_a1, at, &chain, Scope::Own));
        assert!(!grant_covers(unit_a1, at, &chain, Scope::Subtree));
        let unit_a = Grant::new(a, Scope::Unit);
        assert!(!grant_covers(unit_a, at, &chain, Scope::Unit), "unit chỉ ở đúng nút");
        let own_a1 = Grant::new(a1, Scope::Own);
        assert!(grant_covers(own_a1, at, &chain, Scope::Own));
        assert!(!grant_covers(own_a1, at, &chain, Scope::Unit));
        let tenant = Grant::new(b, Scope::Tenant);
        assert!(grant_covers(tenant, at, &chain, Scope::Tenant));
    }

    fn org() -> OrgId {
        OrgId::from_uuid(Uuid::now_v7())
    }
}
