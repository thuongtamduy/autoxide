//! Permission của một người dùng: hợp các role, theo nút; điều kiện "đã có yếu tố thứ hai".

use super::*;
use crate::role::conditions::{Conditions, RequestFacts};

impl RoleService {
    /// Quyền TIỀM NĂNG của người dùng `user_id`: hợp các permission của mọi role của họ, role chỉ đủ điều kiện
    /// tính như đang có, điều kiện membership coi như thoả. Chỉ dùng cho người BỊ tác động (so "bao
    /// trùm"); quyền của người đang gọi là `user_principal…`. Bên gọi thuộc khách `tenant`.
    ///
    /// Đọc `read_latest()`: kết quả luôn dẫn tới một lần ghi (cho phép tác động lên tài khoản, cấp quyền cho key) —
    /// bản sao trễ chưa thấy role vừa gán thì người quyền thấp hơn qua được chốt.
    pub(crate) async fn principal(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Principal, Error> {
        self.principal_on(&tenant.db().read_latest(), tenant, user_id).await
    }

    /// Như [`Self::principal`], đọc trên `handle`: `read_latest()` hay transaction ghi khi kết quả dẫn tới một lần ghi
    /// (quyết định gộp tài khoản không dựa trên bản sao chưa thấy role vừa gán).
    pub(crate) async fn principal_on<H: Handle<Access = InTenant>>(
        &self,
        handle: &H,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Principal, Error> {
        // MỘT câu cho mọi request đã đăng nhập (đường nóng): mỗi dòng là một role của
        // người dùng kèm một permission của role đó (NULL nếu role không có permission
        // nào). Trước đây là hai câu — trên Postgres mỗi câu thêm một vòng mạng.
        let rows = handle
            .find::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.eq(user_id))
            .join(UserRoleRow::ROLE_ID.eq_col(RoleRow::ID))
            .left_join(RoleRow::ID.eq_col(RolePermissionRow::ROLE_ID))
            .select((
                RoleRow::ALL_PERMISSIONS.joined(),
                RoleRow::REQUIRES_MFA.joined(),
                UserRoleRow::ORG_ID,
                RolePermissionRow::PERMISSION.left_joined(),
                RolePermissionRow::SCOPE.left_joined(),
                RolePermissionRow::EFFECT.left_joined(),
                UserRoleRow::CONDITIONS,
                UserRoleRow::ROLE_ID,
                UserRoleRow::ELIGIBLE,
            ))
            .all()
            .await?;
        let rows: Vec<GrantRow> = rows
            .into_iter()
            .map(|(all, mfa, org, permission, scope, effect, conditions, role, eligible)| {
                GrantRow {
                    all_permissions: Some(all),
                    requires_mfa: Some(mfa),
                    org,
                    permission,
                    scope,
                    effect,
                    conditions,
                    role: Some(role),
                    eligible: Some(eligible),
                }
            })
            .collect();
        principal_from_rows(handle, tenant, user_id, &rows, &self.catalog, None, Potential::Yes)
            .await
    }

    /// Người dùng `user_id` cùng quyền của họ trong MỘT câu — đường nóng của mọi request đã đăng
    /// nhập (access token, API key): trước đây là hai câu, đọc dòng người dùng rồi mới đọc role. Mọi biến thể
    /// `user_principal…` / `session_principal` đọc bản vừa commit (`read_latest`), không bản sao có thể trễ: khoá tài
    /// khoản, gỡ role, đăng xuất, đổi mật khẩu có hiệu lực ngay ở request kế tiếp (cùng số câu, chỉ khác kết nối).
    /// `None` khi không có người dùng đó ở khách `tenant`. Không kiểm tài khoản có bị
    /// khoá hay là người dùng cuối: bên gọi quyết.
    pub(crate) async fn user_principal(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<(User, Principal)>, Error> {
        let found = self.user_principal_in(tenant, user_id, None, None).await?;
        Ok(found.map(|(user, principal, _)| (user, principal)))
    }

    /// Như [`Self::user_principal`], cho request có địa chỉ và thời điểm `facts`: membership có điều kiện (dải
    /// IP, khung giờ) không thoả thì role ở đó không có hiệu lực.
    pub(crate) async fn user_principal_at(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        facts: &RequestFacts,
    ) -> Result<Option<(User, Principal)>, Error> {
        let found = self.user_principal_in(tenant, user_id, None, Some(facts)).await?;
        Ok(found.map(|(user, principal, _)| (user, principal)))
    }

    /// Như [`Self::user_principal`], kèm phiên `session` (họ refresh token cấp access token) còn
    /// sống không — vẫn MỘT câu: đăng xuất, thu hồi phiên, đổi mật khẩu có hiệu lực ngay với access
    /// token đã cấp, không chờ token hết hạn.
    pub(crate) async fn session_principal(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        session: Uuid,
        facts: &RequestFacts,
    ) -> Result<Option<(User, Principal, bool)>, Error> {
        self.user_principal_in(tenant, user_id, Some(session), Some(facts)).await
    }

    /// Quyền LÂU DÀI của người dùng `user_id`: bỏ role đủ điều kiện (kể cả đang kích hoạt — quyền tạm); permission cấm
    /// vẫn áp. Membership có điều kiện IP / giờ vẫn tính (lâu dài, chỉ giới hạn nơi / lúc dùng; ngoài request coi như
    /// thoả). Cho việc tạo ra thứ sống lâu hơn quyền tạm của người làm (luật nhóm SCIM cấp role mãi).
    pub(crate) async fn lasting_principal(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<Principal>, Error> {
        let found = self.user_principal_rows(tenant, user_id, None, None, true).await?;
        Ok(found.map(|(_, principal, _)| principal))
    }

    /// Như [`Self::user_principal`] (`facts` `None`) / [`Self::user_principal_at`]: cho quyền của việc chạy thay
    /// người dùng ngoài request (job nền, luật tự động) — khoá tài khoản, gỡ role, gỡ MFA ngay trước khi job chạy có
    /// hiệu lực ở chính lần chạy đó.
    pub(crate) async fn user_principal_for(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        facts: Option<&RequestFacts>,
    ) -> Result<Option<(User, Principal)>, Error> {
        let found = self.user_principal_in(tenant, user_id, None, facts).await?;
        Ok(found.map(|(user, principal, _)| (user, principal)))
    }

    /// Như [`Self::user_principal`], đọc trên `handle` — transaction ghi của bên gọi, để quyết định dẫn tới lần ghi
    /// dựa trên đúng trạng thái transaction đó thấy (sau các khoá nó đã lấy).
    pub(crate) async fn user_principal_on_handle<H: Handle<Access = InTenant>>(
        &self,
        handle: &H,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<(User, Principal)>, Error> {
        let found = self.user_principal_on(handle, tenant, user_id, None, None, false).await?;
        Ok(found.map(|(user, principal, _)| (user, principal)))
    }

    async fn user_principal_in(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        session: Option<Uuid>,
        facts: Option<&RequestFacts>,
    ) -> Result<Option<(User, Principal, bool)>, Error> {
        self.user_principal_rows(tenant, user_id, session, facts, false).await
    }

    async fn user_principal_rows(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        session: Option<Uuid>,
        facts: Option<&RequestFacts>,
        lasting: bool,
    ) -> Result<Option<(User, Principal, bool)>, Error> {
        let latest = tenant.db().read_latest();
        self.user_principal_on(&latest, tenant, user_id, session, facts, lasting).await
    }

    // Câu chung của mọi biến thể, trên `read`: bản vừa commit (`read_latest()`) hay transaction ghi của bên gọi.
    // Generic theo handle: hai kiểu handle khác nhau (`Read` / `Latest`), cùng trait `Handle`, nên viết một lần.
    async fn user_principal_on<H: Handle<Access = InTenant>>(
        &self,
        read: &H,
        tenant: &TenantContext,
        user_id: Uuid,
        session: Option<Uuid>,
        facts: Option<&RequestFacts>,
        lasting: bool,
    ) -> Result<Option<(User, Principal, bool)>, Error> {
        let all_staff = self.mfa_policy.all_staff(tenant).await?;
        // Hạn hiện tại của khách (qua cache cài đặt: thường không thêm câu nào), chỉ khi có phiên.
        let limits = match (&self.session_limits, session) {
            (Some(limits), Some(_)) => Some(tokio::try_join!(
                limits.policy.session_ttl(tenant, limits.idle),
                limits.policy.session_max(tenant, limits.max),
            )?),
            _ => None,
        };
        principal_on(
            read,
            tenant,
            &self.catalog,
            user_id,
            (session, limits),
            facts,
            lasting,
            all_staff,
        )
        .await
    }

    /// Quyền LÂU DÀI (như [`Self::lasting_principal`]) của người dùng `user_id`, đọc trên `connection` — transaction ghi
    /// đang khoá dòng người dùng đó. Cho việc người gọi tự đổi quyền của CHÍNH mình (tự gán role, sửa role mình giữ, uỷ
    /// quyền role mình giữ): quyền nạp lúc xác thực request có thể đã cũ (một lần gỡ role, kết thúc kích hoạt vừa commit
    /// giữa lúc xác thực và lúc ghi) và còn gồm quyền tạm; dựa vào nó là biến quyền tạm / quyền vừa bị gỡ thành thường
    /// trực. Không có người dùng: không quyền gì.
    pub(crate) async fn lasting_principal_on<H: Handle<Access = InTenant>>(
        &self,
        connection: &H,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Principal, Error> {
        let all_staff = self.mfa_policy.all_staff(tenant).await?;
        lasting_principal_on(connection, tenant, &self.catalog, user_id, all_staff).await
    }
}

/// Thân của [`RoleService::lasting_principal_on`], cho service không giữ `RoleService` (uỷ quyền). `all_staff`: khách
/// bắt mọi nhân sự bật MFA (`MfaPolicy::all_staff`).
pub(crate) async fn lasting_principal_on<H: Handle<Access = InTenant>>(
    connection: &H,
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    user_id: Uuid,
    all_staff: bool,
) -> Result<Principal, Error> {
    let found =
        principal_on(connection, tenant, catalog, user_id, (None, None), None, true, all_staff)
            .await?;
    Ok(found.map_or_else(
        || Principal::new(user_id, []).in_tenant(tenant.id()),
        |(_, principal, _)| principal,
    ))
}

// Nhiều tham số vì đây là thân chung của mọi biến thể (phiên, dữ kiện request, lâu dài, chính sách MFA của khách).
#[allow(clippy::too_many_arguments)]
async fn principal_on<H: Handle<Access = InTenant>>(
    read: &H,
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    user_id: Uuid,
    (session, limits): (
        Option<Uuid>,
        Option<(autoxide_kernel::time::Duration, autoxide_kernel::time::Duration)>,
    ),
    facts: Option<&RequestFacts>,
    lasting: bool,
    all_staff: bool,
) -> Result<Option<(User, Principal, bool)>, Error> {
    use crate::session::entity::RefreshTokenRow;
    use autoxide_kernel::db::Expr;
    // Phiên còn sống = họ còn refresh token chưa dùng, chưa thu hồi, chưa hết hạn (hạn của token cuối không quá hạn
    // tuyệt đối của phiên, nên phiên hết hạn thì mọi thứ dựa trên nó — như phiên "xem như" — dừng theo). Đăng xuất thu
    // hồi cả họ; đổi mật khẩu, khoá tài khoản thu hồi token chưa dùng của mọi họ. Index một phần `auth_refresh_token_live_idx` (tenant_id, family_id).
    // Viết thành "khách của dòng nằm trong khách của các token còn sống của họ" (cùng nghĩa với `EXISTS`): cờ
    // `'x'` khi còn, NULL khi không; không có phiên thì cờ luôn `'x'`.
    let live_flag = match session {
        Some(session) => {
            let now = autoxide_kernel::time::Timestamp::now();
            let mut live = read
                .sub(RefreshTokenRow::TENANT_ID)
                .filter(RefreshTokenRow::FAMILY_ID.eq(session))
                .filter(RefreshTokenRow::USED_AT.is_null())
                .filter(RefreshTokenRow::REVOKED_AT.is_null())
                .filter(RefreshTokenRow::EXPIRES_AT.gt(now));
            // Hạn hiện tại của khách (siết giữa chừng thì có hiệu lực ngay, không chờ token hết hạn đã lưu): token cuối
            // tạo trong hạn không hoạt động, phiên mở trong hạn tuyệt đối (dòng cũ không có mốc: tính từ chính dòng).
            if let Some((idle, max)) = limits {
                live = live.filter(RefreshTokenRow::CREATED_AT.gt(now - idle)).filter(
                    Cond::any().with(RefreshTokenRow::SESSION_STARTED_AT.gt(Some(now - max))).with(
                        Cond::all()
                            .with(RefreshTokenRow::SESSION_STARTED_AT.is_null())
                            .with(RefreshTokenRow::CREATED_AT.gt(now - max)),
                    ),
                );
            }
            Expr::case_when(
                UserRow::TENANT_ID.in_sub(live),
                Expr::value(Some(LIVE.to_owned())),
                Expr::value(None),
            )
        }
        None => Expr::value(Some(LIVE.to_owned())),
    };
    // Mỗi dòng: cả dòng người dùng, kèm một role và một permission của role đó. Người dùng không có role nào vẫn
    // ra một dòng (LEFT JOIN, bộ lọc khách nằm trong ON), cột role là NULL.
    let rows = read
        .find::<UserRow>()
        .filter(UserRow::ID.eq(user_id))
        .left_join(UserRow::ID.eq_col(UserRoleRow::USER_ID))
        .left_join(UserRoleRow::ROLE_ID.eq_col(RoleRow::ID))
        .left_join(RoleRow::ID.eq_col(RolePermissionRow::ROLE_ID))
        .with((
            RoleRow::ALL_PERMISSIONS.left_joined(),
            RoleRow::REQUIRES_MFA.left_joined(),
            UserRoleRow::ORG_ID.left_joined(),
            RolePermissionRow::PERMISSION.left_joined(),
            RolePermissionRow::SCOPE.left_joined(),
            RolePermissionRow::EFFECT.left_joined(),
            UserRoleRow::CONDITIONS.left_joined(),
            live_flag,
            UserRoleRow::ROLE_ID.left_joined(),
            UserRoleRow::ELIGIBLE.left_joined(),
        ))
        .all()
        .await?;
    let Some((first, _)) = rows.first() else {
        return Ok(None);
    };
    let user = User::from(first.clone());
    let live = rows.first().is_some_and(|(_, extra)| extra.7.is_some());
    let rows: Vec<GrantRow> = rows
        .into_iter()
        .map(|(_, (all, mfa, org, permission, scope, effect, conditions, _, role, eligible))| {
            GrantRow {
                all_permissions: all,
                requires_mfa: mfa,
                org,
                permission,
                scope,
                effect,
                conditions,
                role,
                eligible,
            }
        })
        .collect();
    let mut rows = rows;
    // Khách bắt mọi nhân sự bật MFA (`auth.require_mfa`): mọi role của một người là nhân sự đòi MFA, như role bật
    // `requires_mfa` — cùng một luật cho mọi đường dựng quyền phía sau. Người dùng cuối và tài khoản dịch vụ không bị.
    if staff_must_use_mfa(all_staff, &user) {
        for row in &mut rows {
            if row.all_permissions.is_some() {
                row.requires_mfa = Some(true);
            }
        }
    }
    if lasting {
        rows.retain(|row| row.effect.as_deref() == Some(DENY) || row.eligible != Some(true));
        // Dòng cấm của role đủ điều kiện còn lại luôn áp, kích hoạt hay không: coi như membership thường — khỏi đọc lần
        // kích hoạt (câu đọc đó chạy trên kết nối riêng, ngoài transaction của bên gọi).
        for row in &mut rows {
            row.eligible = Some(false);
        }
    }
    let principal =
        principal_from_rows(read, tenant, user_id, &rows, catalog, facts, Potential::No).await?;
    Ok(Some((user, principal, live)))
}

impl RoleService {
    /// `Ok` nếu `actor` có mọi permission người dùng `target` có, đủ rộng (nút + độ sâu). Dùng trước khi một
    /// quản trị viên tác động lên tài khoản người khác (gỡ MFA, khoá, đặt mật khẩu đầu):
    /// người chỉ có `auth.users.manage` không được làm yếu tài khoản của người quyền cao
    /// hơn mình, rồi chiếm nó.
    pub(crate) async fn require_covers(
        &self,
        tenant: &TenantContext,
        actor: &Principal,
        target: Uuid,
    ) -> Result<(), Error> {
        // Người dùng cuối không quản lý qua đây: `GET /end-users`, `PATCH /end-users/{id}`.
        // `read_latest()`: chốt này quyết một lần ghi; bản sao trễ chưa thấy role vừa gán cho `target` thì người
        // quyền thấp hơn qua được.
        let read = tenant.db().read_latest();
        let staff = read
            .find::<UserRow>()
            .filter(UserRow::ID.eq(target))
            .filter(UserRow::REALM.eq("staff".to_owned()))
            .exists()
            .await?;
        if !staff {
            return Err(crate::user::user_not_found(target));
        }
        let target = self.principal(tenant, target).await?;
        if super::grants::covers_all(&read, tenant, &self.catalog, actor, &target).await? {
            return Ok(());
        }
        Err(target_has_more_permissions())
    }
}

/// Lỗi khi người làm không bao trùm mọi quyền của người bị tác động.
pub(crate) fn target_has_more_permissions() -> Error {
    Error::forbidden(
        "auth.target_has_more_permissions",
        "This user has permissions that you do not have, so you cannot change their \
         account this way. Ask someone who has all of their permissions.",
    )
}

/// Giá trị cờ "phiên còn sống" trong câu của [`RoleService::session_principal`].
const LIVE: &str = "x";

/// Giá trị cột `effect` của `auth_role_permission`.
pub(super) const ALLOW: &str = "allow";
pub(super) const DENY: &str = "deny";

/// Luật của một role: permission cấp (kèm độ sâu) và permission cấm, theo thứ tự tên.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RoleRules {
    pub grants: Vec<(String, Scope)>,
    pub denies: Vec<String>,
}

/// Luật của từng role trong `role_ids`, một câu truy vấn cho cả danh sách.
pub(super) async fn permissions_of<H: Handle<Access = InTenant>>(
    connection: &H,
    role_ids: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, RoleRules>, Error> {
    let rows = connection
        .find::<RolePermissionRow>()
        .filter(RolePermissionRow::ROLE_ID.is_in(role_ids))
        .order_asc(RolePermissionRow::PERMISSION)
        .all()
        .await?;
    let mut by_role: HashMap<Uuid, RoleRules> = HashMap::new();
    for row in rows {
        let rules = by_role.entry(row.role_id).or_default();
        if row.effect == DENY {
            rules.denies.push(row.permission);
            continue;
        }
        let scope = Scope::parse(&row.scope).unwrap_or(Scope::Tenant);
        rules.grants.push((row.permission, scope));
    }
    Ok(by_role)
}

/// Role có `all_permissions` không và permission (kèm độ sâu) của từng role trong `ids` của khách
/// `tenant`. Role không có: vắng.
pub(crate) async fn role_grants(
    tenant: &TenantContext,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, (bool, RoleRules)>, Error> {
    if ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    // Bản vừa commit: kết quả quyết quyền (vào khách con, hỗ trợ, sandbox), bản sao trễ có thể còn luật cũ của role.
    let read = tenant.db().read_latest();
    let rows = read.find::<RoleRow>().filter(RoleRow::ID.is_in(ids.iter().copied())).all().await?;
    let mut permissions = permissions_of(&read, rows.iter().map(|row| row.id)).await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let granted = permissions.remove(&row.id).unwrap_or_default();
            (row.id, (row.all_permissions, granted))
        })
        .collect())
}

/// Như [`role_grants`] cho một role, đọc trong `transaction` sau khi khoá dòng role (`FOR UPDATE`): lần sửa role chạy
/// song song nối đuôi, nên bên gọi quyết theo đúng luật sẽ được commit. `None`: không có role này.
pub(crate) async fn locked_role_grants(
    transaction: &TenantTx,
    id: Uuid,
) -> Result<Option<(bool, RoleRules)>, Error> {
    let Some(row) =
        transaction.find::<RoleRow>().filter(RoleRow::ID.eq(id)).for_update().one().await?
    else {
        return Ok(None);
    };
    let granted = permissions_of(transaction, [id]).await?.remove(&id).unwrap_or_default();
    Ok(Some((row.all_permissions, granted)))
}

/// Một dòng (role, permission) của một người dùng, như câu đọc quyền trả: `all_permissions`, `requires_mfa` của role
/// (`None` khi người dùng không có role nào), nút giữ role, rồi permission, độ sâu và `effect` (`None` khi role
/// không có permission nào), rồi điều kiện của membership (`None`: không điều kiện).
/// Tính role chỉ đủ điều kiện thế nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Potential {
    /// Như đang có: quyền TIỀM NĂNG của người đó — khi so "người làm có bao trùm người bị tác động không" (khoá,
    /// gỡ MFA, đổi email, gộp tài khoản OIDC): người chỉ đủ điều kiện cho `admin` vẫn là admin tiềm năng, chiếm tài
    /// khoản đó rồi kích hoạt là leo thang.
    Yes,
    /// Chỉ khi đang kích hoạt: quyền dùng được lúc này.
    No,
}

pub(super) struct GrantRow {
    pub all_permissions: Option<bool>,
    pub requires_mfa: Option<bool>,
    pub org: Option<Uuid>,
    pub permission: Option<String>,
    pub scope: Option<String>,
    pub effect: Option<String>,
    pub conditions: Option<String>,
    /// Role của membership; với `eligible`: chỉ có hiệu lực trong lần kích hoạt còn hạn.
    pub role: Option<Uuid>,
    pub eligible: Option<bool>,
}

/// Quyền của người dùng `user_id` từ các dòng (role, permission) của [`RoleService::principal`]
/// hay [`RoleService::user_principal`]. Dòng không có role (`all_permissions` NULL, do LEFT JOIN)
/// được bỏ qua. Permission bị một role cấm (`effect = deny`) bị bỏ khỏi kết quả, kể cả khi role
/// khác cấp hay người dùng có role toàn quyền — kể cả role cấm đang chờ MFA: cấm luôn
/// có hiệu lực.
///
/// `facts`: địa chỉ và thời điểm của request đang xác thực — membership có điều kiện không thoả thì permission
/// CẤP của nó bị bỏ (permission cấm vẫn áp). `None` (ngoài request): điều kiện coi như thoả.
///
/// `read`: handle đọc của khách (bản sao hay bản vừa commit), cho câu đọc MFA khi có role bắt buộc MFA.
pub(super) async fn principal_from_rows<H: Handle<Access = InTenant>>(
    read: &H,
    tenant: &TenantContext,
    user_id: Uuid,
    rows: &[GrantRow],
    catalog: &PermissionCatalog,
    facts: Option<&RequestFacts>,
    potential: Potential,
) -> Result<Principal, Error> {
    // Role bắt buộc MFA: chỉ khi có role như vậy mới tra MFA của tài khoản — đường
    // nóng của mọi người khác giữ một câu.
    let mut has_mfa = None;
    if potential == Potential::No && rows.iter().any(|row| row.requires_mfa == Some(true)) {
        has_mfa = Some(has_second_factor(read, user_id).await?);
    }
    // Membership đủ điều kiện: chỉ khi có mới đọc lần kích hoạt đang có hiệu lực — đường nóng của
    // người khác giữ một câu.
    let active = if potential == Potential::No && rows.iter().any(|row| row.eligible == Some(true))
    {
        super::activation::active_pairs(tenant, user_id).await?
    } else {
        std::collections::HashMap::new()
    };
    let root = root_of(tenant.id());
    let mut grants = Vec::with_capacity(rows.len());
    let mut denied = Vec::new();
    // Permission của role đòi MFA bị giữ vì chưa bật MFA: lỗi khi thiếu nói rõ phải bật MFA (`awaiting_mfa`).
    let mut awaiting_mfa: Vec<String> = Vec::new();
    let mut everything = false;
    // Role của người dùng, cho chia sẻ bản ghi theo role: chỉ membership đang có hiệu lực — role đòi MFA mà
    // chưa bật MFA, điều kiện IP / khung giờ không thoả, role đủ điều kiện chưa kích hoạt thì không tính, như
    // permission của nó.
    let mut roles: Vec<Uuid> = Vec::new();
    // Quyền tạm: hạn sớm nhất của lần kích hoạt đang góp quyền, và có membership có điều kiện đang góp
    // quyền không — để chia sẻ bản ghi cho chính mình không kéo dài quyền tạm (`Principal::with_temporary_access`).
    let mut temporary_until: Option<autoxide_kernel::time::Timestamp> = None;
    let mut conditional = false;
    // Mọi role và nút của các membership, có hiệu lực lúc này hay không: chia sẻ cho chúng rồi cũng tới chính mình.
    let mut own_roles: Vec<Uuid> = Vec::new();
    let mut own_units: Vec<Uuid> = Vec::new();
    for row in rows {
        if let Some(role) = row.role
            && !own_roles.contains(&role)
        {
            own_roles.push(role);
        }
        let own_unit = row.org.unwrap_or_else(|| root_of(tenant.id()).as_uuid());
        if !own_units.contains(&own_unit) {
            own_units.push(own_unit);
        }
        let Some(all_permissions) = row.all_permissions else {
            continue;
        };
        let conditions_hold = match (facts, Conditions::from_stored(row.conditions.as_deref())) {
            (Some(facts), Some(conditions)) => conditions.hold(facts),
            _ => true,
        };
        let mfa_blocked =
            potential == Potential::No && row.requires_mfa == Some(true) && has_mfa == Some(false);
        let unit = row.org.unwrap_or_else(|| root.as_uuid());
        let activation_end = row.role.and_then(|role| active.get(&(role, unit)).copied());
        let dormant =
            potential == Potential::No && row.eligible == Some(true) && activation_end.is_none();
        if !mfa_blocked && conditions_hold && !dormant && row.effect.as_deref() != Some(DENY) {
            if row.eligible == Some(true)
                && let Some(end) = activation_end
            {
                temporary_until = Some(temporary_until.map_or(end, |until| Ord::min(until, end)));
            }
            if Conditions::from_stored(row.conditions.as_deref()).is_some() {
                conditional = true;
            }
        }
        if let Some(role) = row.role
            && !mfa_blocked
            && conditions_hold
            && !dormant
            && !roles.contains(&role)
        {
            roles.push(role);
        }
        let permission = row.permission.clone();
        // Cấm luôn áp, kể cả role đủ điều kiện chưa kích hoạt.
        if row.effect.as_deref() == Some(DENY) {
            denied.extend(permission);
            continue;
        }
        // Quyền tiềm năng tính cả role đang chờ MFA: chiếm tài khoản rồi bật MFA là có role đó.
        if potential == Potential::No && row.requires_mfa == Some(true) && has_mfa == Some(false) {
            // Chỉ gợi ý bật MFA khi bật xong là có quyền: điều kiện của membership thoả, role không chờ kích hoạt.
            if !conditions_hold || dormant {
                continue;
            }
            if all_permissions {
                awaiting_mfa.extend(catalog.iter().map(|permission| permission.name().to_owned()));
            } else {
                awaiting_mfa.extend(permission);
            }
            continue;
        }
        if let (Some(facts), Some(conditions)) =
            (facts, Conditions::from_stored(row.conditions.as_deref()))
            && !conditions.hold(facts)
        {
            continue;
        }
        let org_id = row.org.unwrap_or_else(|| root.as_uuid());
        if potential == Potential::No
            && row.eligible == Some(true)
            && !row.role.is_some_and(|role| active.contains_key(&(role, org_id)))
        {
            continue;
        }
        let (org_id, scope) = (Some(org_id), &row.scope);
        // Role `admin` chỉ gán được ở nút gốc (`set_memberships` chặn chỗ khác).
        if all_permissions {
            everything = true;
            continue;
        }
        let Some(permission) = permission else {
            continue;
        };
        let org = org_id.map_or(root, OrgId::from_uuid);
        let scope = scope.as_deref().and_then(Scope::parse).unwrap_or(Scope::Tenant);
        grants.push((permission, Grant::new(org, scope)));
    }
    let principal = if everything {
        Principal::with_all_permissions(user_id)
    } else {
        Principal::with_grants(user_id, grants)
    };
    // `in_tenant` trước `without`: người toàn quyền mở ra grant ở nút gốc của đúng khách.
    Ok(principal
        .in_tenant(tenant.id())
        .without(denied, catalog)
        .awaiting_mfa(awaiting_mfa)
        .with_roles(roles)
        .with_temporary_access(temporary_until, conditional, own_roles, own_units))
}

/// Người dùng `user` bị `auth.require_mfa` (khách bật: `all_staff`) bắt MFA: tài khoản người, nhân sự.
pub(crate) fn staff_must_use_mfa(all_staff: bool, user: &User) -> bool {
    all_staff && !user.service_account && user.realm == autoxide_kernel::access::Realm::Staff
}

/// Role trong `ids` (của khách `tenant`) bắt buộc MFA mà người dùng `user_id` của khách đó
/// chưa bật MFA. Quyền dựng ở khách khác (uỷ quyền xuống khách con, quyền hỗ trợ) bỏ các role này
/// như [`principal_from_rows`] bỏ ở khách nhà — trước đây đi đường vòng qua khách khác thì vẫn dùng
/// được quyền của role đòi MFA (rà soát bảo mật 2026-11).
///
/// `all_staff`: khách `tenant` bắt mọi nhân sự bật MFA (`auth.require_mfa`) — mọi role trong `ids` tính như đòi MFA
/// khi `user_id` là nhân sự (tài khoản người).
pub(crate) async fn roles_blocked_by_mfa(
    tenant: &TenantContext,
    user_id: Uuid,
    ids: &[Uuid],
    all_staff: bool,
) -> Result<std::collections::HashSet<Uuid>, Error> {
    if ids.is_empty() {
        return Ok(std::collections::HashSet::new());
    }
    // Bản vừa commit (như `role_grants`): role vừa bật `requires_mfa` có hiệu lực ngay.
    let read = tenant.db().read_latest();
    let mut strict_roles = read.find::<RoleRow>().filter(RoleRow::ID.is_in(ids.iter().copied()));
    if !(all_staff && is_staff_person(&read, user_id).await?) {
        strict_roles = strict_roles.filter(RoleRow::REQUIRES_MFA.eq(true));
    }
    let strict: std::collections::HashSet<Uuid> =
        strict_roles.all().await?.into_iter().map(|row| row.id).collect();
    if strict.is_empty() || has_second_factor(&read, user_id).await? {
        return Ok(std::collections::HashSet::new());
    }
    Ok(strict)
}

/// Người dùng `user_id` là nhân sự, tài khoản người (đối tượng của `auth.require_mfa`).
async fn is_staff_person<H: Handle<Access = InTenant>>(
    read: &H,
    user_id: Uuid,
) -> Result<bool, Error> {
    read.find::<UserRow>().filter(UserRow::ID.eq(user_id)).filter(staff_person()).exists().await
}

/// Điều kiện trên dòng `auth_user`: nhân sự (giá trị `realm` khác `end_user` là nhân sự, như `realm_of`), tài khoản
/// người — người `auth.require_mfa` bắt bật MFA.
fn staff_person() -> Cond<UserRow> {
    Cond::all()
        .with(UserRow::REALM.ne("end_user".to_owned()))
        .with(UserRow::KIND.ne(crate::user::entity::SERVICE.to_owned()))
}

/// Người dùng `user_id` giữ role đòi MFA mà yếu tố thứ hai duy nhất là passkey (chưa bật
/// TOTP). Role đòi MFA được tính theo tài khoản *đã bật* yếu tố thứ hai; đăng nhập bằng mật khẩu chỉ hỏi
/// mã TOTP, nên tài khoản như vậy mở được phiên mang quyền của role chỉ bằng mật khẩu. Các cách đăng
/// nhập không qua yếu tố thứ hai từ chối tài khoản này (`auth.passkey_required`): chỉ passkey mở phiên
/// (phát hiện của đợt rà soát bảo mật 11/2026).
///
/// `all_staff`: khách bắt mọi nhân sự bật MFA (`MfaPolicy::all_staff`) — mọi role của nhân sự tính như đòi MFA.
pub(crate) async fn passkey_required(
    tenant: &TenantContext,
    user_id: Uuid,
    all_staff: bool,
) -> Result<bool, Error> {
    passkey_required_on(&tenant.db().read_latest(), user_id, all_staff).await
}

/// Như [`passkey_required`], đọc trên `read` (vd transaction ghi của bên gọi: đặt lại mật khẩu, khoá tài khoản).
pub(crate) async fn passkey_required_on<H: Handle<Access = InTenant>>(
    read: &H,
    user_id: Uuid,
    all_staff: bool,
) -> Result<bool, Error> {
    use crate::mfa::entity::TotpRow;
    use crate::passkey::entity::PasskeyRow;
    let holder = read
        .find::<UserRow>()
        .filter(UserRow::ID.eq(user_id))
        .filter(holds_mfa_role(read, user_id, all_staff))
        .exists()
        .await?;
    if !holder {
        return Ok(false);
    }
    let totp = read
        .find::<TotpRow>()
        .filter(TotpRow::USER_ID.eq(user_id))
        .filter(TotpRow::CONFIRMED_AT.is_not_null())
        .exists()
        .await?;
    if totp {
        return Ok(false);
    }
    read.find::<PasskeyRow>().filter(PasskeyRow::USER_ID.eq(user_id)).exists().await
}

/// Lỗi khi đăng nhập không qua yếu tố thứ hai mà tài khoản phải dùng passkey ([`passkey_required`]).
pub(crate) fn passkey_required_error() -> Error {
    Error::forbidden(
        "auth.passkey_required",
        "This account must sign in with its passkey: one of its roles requires two-step sign-in, \
         and a passkey is its only second step.",
    )
}

/// Tài khoản `user_id` đã bật MFA: TOTP đã xác nhận, hay có ít nhất một passkey.
pub(crate) async fn has_second_factor<H: Handle<Access = InTenant>>(
    read: &H,
    user_id: Uuid,
) -> Result<bool, Error> {
    use crate::mfa::entity::TotpRow;
    use crate::passkey::entity::PasskeyRow;
    let totp = read
        .find::<TotpRow>()
        .filter(TotpRow::USER_ID.eq(user_id))
        .filter(TotpRow::CONFIRMED_AT.is_not_null())
        .exists()
        .await?;
    if totp {
        return Ok(true);
    }
    read.find::<PasskeyRow>().filter(PasskeyRow::USER_ID.eq(user_id)).exists().await
}

/// Điều kiện đặt trong câu đọc dòng `auth_user` của người dùng `user_id`: người đó giữ ít nhất một role bắt buộc MFA
/// ở khách của `handle` (dùng cho cờ `mfa_required` của `GET /me`, không tốn câu riêng). Subquery dựng từ `handle`:
/// chỉ dùng trong câu của chính handle đó, và câu đó phải lọc `UserRow::ID.eq(user_id)` — điều kiện chỉ đúng cho
/// dòng của `user_id`.
// Vì sao lọc `user_id` trong subquery: không lọc thì SQLite dựng danh sách MỌI membership của khách (`id IN (SELECT
// user_id FROM auth_user_role WHERE tenant_id = ? AND role_id IN (…))`) ở mỗi request — 100 000 membership tốn
// ~8 ms CPU. Lọc thêm `user_id` thì câu con chỉ đi index `(tenant_id, user_id, …)` qua vài dòng của người gọi;
// ngữ nghĩa không đổi vì dòng ngoài cũng là `user_id`.
///
/// `all_staff`: khách bắt mọi nhân sự bật MFA (`auth.require_mfa`) — nhân sự (tài khoản người) giữ role nào cũng tính.
pub(crate) fn holds_mfa_role<H: Handle<Access = InTenant>>(
    handle: &H,
    user_id: Uuid,
    all_staff: bool,
) -> Cond<UserRow> {
    let strict = handle.sub(RoleRow::ID).filter(RoleRow::REQUIRES_MFA.eq(true));
    let held = handle
        .sub(UserRoleRow::USER_ID)
        .filter(UserRoleRow::USER_ID.eq(user_id))
        .filter(UserRoleRow::ROLE_ID.in_sub(strict));
    let holds_strict = UserRow::ID.in_sub(held);
    if !all_staff {
        return holds_strict;
    }
    let any_role = handle.sub(UserRoleRow::USER_ID).filter(UserRoleRow::USER_ID.eq(user_id));
    Cond::any()
        .with(holds_strict)
        .with(Cond::all().with(UserRow::ID.in_sub(any_role)).with(staff_person()))
}

/// Điều kiện đặt trong câu đọc dòng `auth_user` của người dùng `user_id`: người đó đã bật MFA (TOTP đã xác nhận, hay
/// có passkey) — cùng nghĩa với [`has_second_factor`]. Như [`holds_mfa_role`], câu ngoài phải lọc
/// `UserRow::ID.eq(user_id)`.
pub(crate) fn has_second_factor_condition<H: Handle<Access = InTenant>>(
    handle: &H,
    user_id: Uuid,
) -> Cond<UserRow> {
    use crate::mfa::entity::TotpRow;
    use crate::passkey::entity::PasskeyRow;
    // Lọc `user_id` trong câu con vì cùng lý do với `holds_mfa_role`: không dựng danh sách của cả khách.
    let totp = handle
        .sub(TotpRow::USER_ID)
        .filter(TotpRow::USER_ID.eq(user_id))
        .filter(TotpRow::CONFIRMED_AT.is_not_null());
    let passkey = handle.sub(PasskeyRow::USER_ID).filter(PasskeyRow::USER_ID.eq(user_id));
    Cond::any().with(UserRow::ID.in_sub(totp)).with(UserRow::ID.in_sub(passkey))
}
