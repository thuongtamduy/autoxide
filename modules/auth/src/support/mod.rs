//! Nhân sự nền tảng vào dữ liệu của khách để hỗ trợ.
//!
//! Chỉ khi có **lần cấp có thời hạn** (`auth_support_grant`): người có `auth.support.grant` ở khách
//! nền tảng cấp cho một nhân sự nền tảng, một role của khách nền tảng, ở một khách, trong tối đa
//! `AUTOXIDE_AUTH_SUPPORT_ACCESS_MAX_HOURS` giờ, kèm lý do (và số văn bản khi là yêu cầu của cơ quan
//! có thẩm quyền). Nhân sự đó gọi API bằng credential của mình kèm `Autoxide-Tenant`; kernel hỏi
//! [`SupportService::enter`] mỗi request. Khách chọn chế độ ([`policy`]): `per_request`
//! (mặc định) — lần cấp `support` chỉ sinh ra khi khách duyệt yêu cầu vào ([`requests`]); `standing` — cấp
//! thẳng được; `disabled` — chỉ lần cấp `legal_request` còn hiệu lực. Lần cấp `read` chỉ giữ permission
//! `risk = read`. Khách tự thu hồi lần cấp `support` còn hạn. Mọi việc (cấp, lần vào đầu, thu hồi, hết hạn, gỡ cờ
//! giữ kín) ghi event vào outbox khách nền tảng cùng transaction với việc đó; [`relay`] chuyển sang outbox CỦA KHÁCH
//! để audit của khách thấy — trừ lần cấp `legal_request` giữ kín (`withhold_notice`) tới khi nền tảng gỡ cờ.
//!
//! Dòng nằm ở database của khách nền tảng (`tenant_id` = khách nền tảng, `target_tenant_id` = khách
//! được vào): một chỗ tra cho mọi request vào, mọi danh sách.

use autoxide_kernel::time::Timestamp;

use autoxide_kernel::access::{AccessPath, Grant, Principal, Realm};
use autoxide_kernel::db::{Cond, Handle, InTenant, Queries as _, Record, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::tenancy::{TenantContext, TenantId, root_of};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::access::PermissionCatalog;
use uuid::Uuid;

use crate::events;

/// Một lần cấp (`auth_support_grant`). Khoá chính (`tenant_id`, `id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_support_grant", scope = tenant)]
pub(crate) struct SupportGrantRow {
    /// Khách nền tảng (bên cấp, giữ dòng).
    pub tenant_id: TenantKey,
    pub id: Uuid,
    /// Khách được vào.
    pub target_tenant_id: Uuid,
    /// Nhân sự nền tảng được vào.
    pub staff_user_id: Uuid,
    /// Role của khách nền tảng: quyền khi vào.
    pub role_id: Uuid,
    /// `support` hay `legal_request`.
    pub basis: String,
    pub reason: String,
    pub legal_reference: Option<String>,
    pub granted_by: Option<Uuid>,
    pub starts_at: Timestamp,
    pub expires_at: Timestamp,
    pub first_used_at: Option<Timestamp>,
    pub revoked_at: Option<Timestamp>,
    pub revoked_by: Option<Uuid>,
    /// Khách tự thu hồi.
    pub revoked_by_tenant: bool,
    pub created_at: Timestamp,
    /// `read` (chỉ permission `risk = read`) hay `write` (đủ quyền của role).
    pub scope: String,
    /// Yêu cầu vào đã được khách duyệt sinh ra lần cấp này; `None`: cấp thẳng.
    pub request_id: Option<Uuid>,
    /// Lần cấp `legal_request` giữ kín với khách (văn bản cấm thông báo).
    pub withhold_notice: bool,
    /// Lượt quét đã ghi event hết hạn cho lần cấp này.
    pub expiry_recorded: bool,
    /// Bộ permission của role lúc cấp / duyệt (JSON, `["*"]`: mọi permission): sửa role sau đó không mở rộng lần cấp.
    /// `None`: lần cấp trước khi có cột — theo role hiện tại.
    pub permissions: Option<String>,
}

pub(crate) type SupportGrant = SupportGrantRow;

/// Role của các lần cấp hỗ trợ còn hiệu lực cho nhân sự `user_id`, đọc trên `platform` (khách nền tảng, nơi giữ dòng).
pub(crate) async fn live_roles<H: Handle<Access = InTenant>>(
    platform: &H,
    user_id: Uuid,
) -> Result<Vec<Uuid>, Error> {
    let live = platform.find::<SupportGrantRow>().filter(live_of(user_id, Timestamp::now()));
    Ok(live.all().await?.into_iter().map(|grant| grant.role_id).collect())
}

/// Lần cấp còn hiệu lực lúc `at` cho nhân sự `user_id`.
fn live_of(user_id: Uuid, at: Timestamp) -> Cond<SupportGrantRow> {
    Cond::all()
        .with(SupportGrantRow::STAFF_USER_ID.eq(user_id))
        .with(SupportGrantRow::REVOKED_AT.is_null())
        .with(SupportGrantRow::STARTS_AT.lte(at))
        .with(SupportGrantRow::EXPIRES_AT.gt(at))
}

/// Lần cấp mới.
pub(crate) struct NewSupportGrant {
    pub tenant_id: Uuid,
    pub staff_user_id: Uuid,
    pub role_id: Uuid,
    pub basis: String,
    pub reason: String,
    pub legal_reference: Option<String>,
    pub hours: u32,
    /// `read` hay `write`.
    pub scope: String,
    /// Chỉ với `legal_request`: giữ kín với khách.
    pub withhold_notice: bool,
}

pub(crate) mod policy;
pub(crate) mod relay;
pub(crate) mod requests;
pub(crate) mod sweep;

pub(crate) const SUPPORT: &str = "support";
/// Phạm vi lần cấp: chỉ permission `risk = read`.
pub(crate) const READ: &str = "read";
/// Phạm vi lần cấp: đủ permission của role.
pub(crate) const WRITE: &str = "write";
pub(crate) const LEGAL_REQUEST: &str = "legal_request";

pub(crate) struct SupportService {
    pub tenants: TenantDirectory,
    pub outbox: Outbox,
    /// `AUTOXIDE_AUTH_SUPPORT_ACCESS_MAX_HOURS`.
    pub max_hours: u32,
    /// Mọi permission của chương trình: mở role toàn quyền khi có role cấm.
    pub catalog: autoxide_kernel::unstable::access::PermissionCatalog,
    /// Hàng job của `auth`: mở yêu cầu duyệt ở khách.
    pub jobs: autoxide_kernel::job::JobQueue,
    /// `auth.require_mfa` của khách nền tảng: bắt mọi nhân sự bật MFA.
    pub mfa_policy: crate::mfa::MfaPolicy,
}

impl SupportService {
    fn platform(&self) -> Result<TenantContext, Error> {
        self.tenants.platform_tenant(&crate::cross_tenant::PLATFORM)
    }

    /// Khách nền tảng (khách của nhân sự nền tảng).
    pub(crate) fn platform_tenant(&self) -> Result<TenantContext, Error> {
        self.platform()
    }

    /// Việc của nhân sự nền tảng: người gọi phải ở chính khách nền tảng (không qua header "vào"
    /// khách khác). Chỉ kiểm permission là chưa đủ — role `admin` của khách nào cũng có mọi
    /// permission, kể cả `auth.support.grant`.
    pub(crate) fn require_platform(&self, principal: &Principal) -> Result<(), Error> {
        if principal.tenant_id() != self.platform()?.id() || principal.operator_from().is_some() {
            return Err(Error::forbidden(
                "auth.support_platform_only",
                "Only platform staff, in the platform tenant, can grant support access.",
            ));
        }
        Ok(())
    }

    /// Chế độ của khách `target` — để màn cấp quyền biết trước, thay vì chỉ biết khi bị từ chối.
    pub(crate) async fn mode_of(&self, target: TenantId) -> Result<policy::Mode, Error> {
        let target = self.tenants.open_other_tenant(target, &crate::cross_tenant::SUPPORT).await?;
        self.mode(&target).await
    }

    /// Cấp quyền vào (người gọi ở khách nền tảng, đã có `auth.support.grant`).
    pub(crate) async fn grant(
        &self,
        principal: &Principal,
        input: NewSupportGrant,
    ) -> Result<SupportGrant, Error> {
        let platform = self.platform()?;
        self.require_platform(principal)?;
        let reason = input.reason.trim().to_owned();
        let mut problems = Vec::new();
        requests::check_reason(&reason, &mut problems);
        requests::check_scope(&input.scope, &mut problems);
        let legal = input.basis == LEGAL_REQUEST;
        if input.withhold_notice && !legal {
            problems.push(FieldError::new(
                "withhold_notice",
                "invalid",
                "can only be set for a request of a competent authority (`legal_request`)",
            ));
        }
        // Giữ kín chỉ với lần cấp chỉ đọc: không ghi được thì không sinh event nghiệp vụ mang tên nhân sự ở khách.
        if input.withhold_notice && input.scope != READ {
            problems.push(FieldError::new(
                "scope",
                "invalid",
                "must be `read` when the grant is kept from the tenant (`withhold_notice`)",
            ));
        }
        if !legal && input.basis != SUPPORT {
            problems.push(FieldError::new(
                "basis",
                "invalid",
                "must be `support` or `legal_request`",
            ));
        }
        let reference = input
            .legal_reference
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty());
        if legal && reference.is_none() {
            problems.push(FieldError::new(
                "legal_reference",
                "required",
                "is required for a request of a competent authority (number of the document)",
            ));
        }
        if input.hours == 0 {
            problems.push(FieldError::new("hours", "range", "must be at least 1"));
        }
        let staff = self.users_staff(&platform, input.staff_user_id).await?;
        if !staff {
            problems.push(FieldError::new(
                "staff_user_id",
                "unknown",
                "is not a staff account of the platform",
            ));
        }
        let approved =
            requests::check_role(&platform, principal, input.role_id, &mut problems).await?;
        // Không tự cấp cho mình: người cấp và người được vào là hai người.
        if crate::role::acts_for(principal, input.staff_user_id) {
            let own = FieldError::new(
                "staff_user_id",
                "self",
                "must be another staff account than yours",
            );
            if input.staff_user_id != principal.user_id() {
                let error = Error::validation(vec![own]);
                return Err(principal.refusal_about(input.staff_user_id, error));
            }
            problems.push(own);
        }
        let target_id = TenantId::from_uuid(input.tenant_id);
        if target_id == platform.id() {
            problems.push(FieldError::new(
                "tenant_id",
                "invalid",
                "must be another tenant than the platform",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        if input.hours > self.max_hours {
            return Err(Error::new(
                ErrorKind::Validation,
                "auth.support_duration_exceeded",
                "Support access lasts at most {max} hours.",
            )
            .with_param("max", self.max_hours));
        }
        let target =
            self.tenants.open_other_tenant(target_id, &crate::cross_tenant::SUPPORT).await?;
        if !legal {
            match self.mode(&target).await? {
                policy::Mode::Disabled => return Err(requests::disabled()),
                policy::Mode::PerRequest => {
                    return Err(Error::conflict(
                        "auth.support_request_required",
                        "This tenant approves each support access itself: send a request \
                         (`POST /api/v1/auth/support-requests`) and wait for its approval.",
                    ));
                }
                policy::Mode::Standing => {}
            }
        }
        let now = Timestamp::now();
        let row = SupportGrantRow {
            tenant_id: TenantKey::new(platform.id()),
            id: Uuid::now_v7(),
            target_tenant_id: input.tenant_id,
            staff_user_id: input.staff_user_id,
            role_id: input.role_id,
            basis: input.basis,
            reason,
            legal_reference: reference,
            granted_by: Some(principal.user_id()),
            starts_at: now,
            expires_at: now + Duration::from_hours(i64::from(input.hours)),
            first_used_at: None,
            revoked_at: None,
            revoked_by: None,
            revoked_by_tenant: false,
            created_at: now,
            scope: input.scope,
            request_id: None,
            withhold_notice: input.withhold_notice,
            expiry_recorded: false,
            permissions: Some(serde_json::to_string(&approved).map_err(Error::internal)?),
        };
        let transaction = platform.db().begin_write().await?;
        transaction.insert(row.clone()).exec().await?;
        let event = events::SupportAccessGranted(Change::created(describe(&row)));
        self.outbox
            .record(&transaction, &platform, Actor::from(principal), subject(row.id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(grant_id = %row.id, tenant_id = %row.target_tenant_id, "support access granted");
        Ok(row)
    }

    async fn users_staff(&self, platform: &TenantContext, user_id: Uuid) -> Result<bool, Error> {
        use crate::user::entity::UserRow;
        let row =
            platform.db().read().find::<UserRow>().filter(UserRow::ID.eq(user_id)).one().await?;
        Ok(row.is_some_and(|row| row.realm == "staff" && row.disabled_at.is_none()))
    }

    /// Tên hiển thị của các tài khoản nhân sự `ids` (ở khách nền tảng) — khách thấy ai được vào dữ
    /// liệu của mình. Chỉ tên, không email.
    pub(crate) async fn staff_names(
        &self,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Result<std::collections::HashMap<Uuid, String>, Error> {
        let ids: std::collections::BTreeSet<Uuid> = ids.into_iter().collect();
        if ids.is_empty() {
            return Ok(std::collections::HashMap::new());
        }
        let platform = self.platform()?;
        use crate::user::entity::UserRow;
        let rows: Vec<(Uuid, String)> = platform
            .db()
            .read()
            .find::<UserRow>()
            .filter(UserRow::ID.is_in(ids))
            .select((UserRow::ID, UserRow::NAME))
            .all()
            .await?;
        Ok(rows.into_iter().collect())
    }

    /// Một trang lần cấp của khách `target` (`None`: mọi khách), mới nhất trước trừ `order=asc`; keyset theo
    /// id trên index (tenant_id, target_tenant_id, id) / khoá chính (tenant_id, id) của khách nền tảng.
    pub(crate) async fn grants_page(
        &self,
        target: Option<TenantId>,
        for_tenant: bool,
        page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<autoxide_kernel::pagination::Page<SupportGrant>, Error> {
        let platform = self.platform()?;
        let read = platform.db().read();
        let mut select = read.find::<SupportGrantRow>();
        if let Some(target) = target {
            select = select.filter(SupportGrantRow::TARGET_TENANT_ID.eq(target.as_uuid()));
        }
        // Khách không thấy lần cấp giữ kín theo văn bản của cơ quan có thẩm quyền.
        if for_tenant {
            select = select.filter(SupportGrantRow::WITHHOLD_NOTICE.eq(false));
        }
        select.page_keyed(SupportGrantRow::ID, |row| row.id, page).await
    }

    /// Thu hồi lần cấp `id` của khách `target`. `by_tenant`: khách tự thu hồi — lần cấp
    /// `legal_request` thì không được. Đã thu hồi: giữ nguyên.
    pub(crate) async fn revoke(
        &self,
        target: TenantId,
        principal: &Principal,
        id: Uuid,
        by_tenant: bool,
    ) -> Result<SupportGrant, Error> {
        let platform = self.platform()?;
        // Bản vừa commit: dẫn tới lần ghi bên dưới (lần cấp vừa tạo, cờ giữ kín vừa gỡ, ảnh "trước" của event).
        let current = platform
            .db()
            .read_latest()
            .find::<SupportGrantRow>()
            .filter(SupportGrantRow::ID.eq(id))
            .filter(SupportGrantRow::TARGET_TENANT_ID.eq(target.as_uuid()))
            .one()
            .await?
            .filter(|row| !(by_tenant && row.withhold_notice))
            .ok_or_else(|| not_found(id))?;
        if current.revoked_at.is_some() {
            return Ok(current);
        }
        if by_tenant && current.basis == LEGAL_REQUEST {
            return Err(Error::forbidden(
                "auth.support_grant_legal_request",
                "Access granted for a request of a competent authority cannot be revoked by the \
                 tenant.",
            ));
        }
        let transaction = platform.db().begin_write().await?;
        let changed = transaction
            .update::<SupportGrantRow>()
            .set(SupportGrantRow::REVOKED_AT, Some(Timestamp::now()))
            .set(SupportGrantRow::REVOKED_BY, Some(principal.user_id()))
            .set(SupportGrantRow::REVOKED_BY_TENANT, by_tenant)
            .filter(SupportGrantRow::ID.eq(id))
            .filter(SupportGrantRow::REVOKED_AT.is_null())
            .exec()
            .await?;
        let after = transaction
            .find::<SupportGrantRow>()
            .filter(SupportGrantRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        // Lần thu hồi khác (hay khách vừa tắt hỗ trợ) đã thu hồi trước: trả dòng hiện tại, không ghi event lần hai.
        if changed == 0 {
            transaction.commit().await?;
            return Ok(after);
        }
        let event =
            events::SupportAccessRevoked(Change::updated(describe(&current), describe(&after)));
        self.outbox
            .record(&transaction, &platform, Actor::from(principal), subject(id), &event)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Gỡ cờ giữ kín của lần cấp `legal_request` (văn bản hết cấm thông báo): từ nay khách thấy lần cấp và nhận event
    /// cấp quyền. Không giữ kín: giữ nguyên.
    pub(crate) async fn disclose(
        &self,
        target: TenantId,
        principal: &Principal,
        id: Uuid,
    ) -> Result<SupportGrant, Error> {
        self.require_platform(principal)?;
        let platform = self.platform()?;
        let transaction = platform.db().begin_write().await?;
        let current = transaction
            .find::<SupportGrantRow>()
            .filter(SupportGrantRow::ID.eq(id))
            .filter(SupportGrantRow::TARGET_TENANT_ID.eq(target.as_uuid()))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        if !current.withhold_notice {
            transaction.rollback().await?;
            return Ok(current);
        }
        transaction
            .update::<SupportGrantRow>()
            .set(SupportGrantRow::WITHHOLD_NOTICE, false)
            .filter(SupportGrantRow::ID.eq(id))
            .exec()
            .await?;
        let after = SupportGrantRow { withhold_notice: false, ..current.clone() };
        let event =
            events::SupportAccessDisclosed(Change::updated(describe(&current), describe(&after)));
        self.outbox
            .record(&transaction, &platform, Actor::from(principal), subject(id), &event)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Lần cấp `grant` có căn cứ `support` (không `legal_request`): chỉ nó mở được phiên "xem như".
    pub(crate) async fn is_support_basis(&self, grant: Uuid) -> Result<bool, Error> {
        let row = self
            .platform()?
            .db()
            .read_latest()
            .find::<SupportGrantRow>()
            .filter(SupportGrantRow::ID.eq(grant))
            .one()
            .await?;
        Ok(row.is_some_and(|row| row.basis == SUPPORT))
    }

    /// Lần cấp còn hiệu lực cho nhân sự `user_id` (mọi khách, hay chỉ `target`).
    pub(crate) async fn live_for(
        &self,
        user_id: Uuid,
        target: Option<TenantId>,
    ) -> Result<Vec<SupportGrant>, Error> {
        let platform = self.platform()?;
        let now = Timestamp::now();
        // Bản vừa commit: lần cấp vừa thu hồi hết hiệu lực ngay ở request kế tiếp.
        let read = platform.db().read_latest();
        let mut select = read.find::<SupportGrantRow>().filter(live_of(user_id, now));
        if let Some(target) = target {
            select = select.filter(SupportGrantRow::TARGET_TENANT_ID.eq(target.as_uuid()));
        }
        select.order_asc(SupportGrantRow::ID).all().await
    }

    /// Role `role_id` của lần cấp hỗ trợ vào `target` bị giữ vì nhân sự `user_id` chưa bật MFA: role đòi MFA, hay
    /// `auth.require_mfa` của khách nền tảng HAY của khách được hỗ trợ — khách đã bắt mọi nhân sự có MFA thì nhân sự nền
    /// tảng vào hỗ trợ cũng phải có MFA. Bị giữ thì không vào được bằng lần cấp đó. Một luật cho `enter` và
    /// `GET /me/tenants`.
    pub(crate) async fn withheld_by_mfa(
        &self,
        user_id: Uuid,
        role_id: Uuid,
        target: &TenantContext,
    ) -> Result<bool, Error> {
        let platform = self.platform()?;
        let all_staff = self.mfa_policy.all_staff(&platform).await?
            || self.mfa_policy.all_staff(target).await?;
        let blocked =
            crate::role::roles_blocked_by_mfa(&platform, user_id, &[role_id], all_staff).await?;
        Ok(!blocked.is_empty())
    }

    /// Nhân sự nền tảng `principal` vào khách `target` bằng lần cấp còn hạn: quyền của role được
    /// cấp, ở nút gốc của khách. Không có: `None`. Lần vào đầu ghi `auth.support_access_started`.
    /// Request `facts` phải thoả điều kiện (dải IP, khung giờ) của mọi membership có điều kiện của họ ở khách nền tảng.
    pub(crate) async fn enter(
        &self,
        principal: &Principal,
        target: &TenantContext,
        facts: &crate::role::conditions::RequestFacts,
    ) -> Result<Option<Principal>, Error> {
        let platform = self.platform()?;
        if principal.tenant_id() != platform.id()
            || principal.realm() == Realm::EndUser
            || !principal.is_session()
            || principal.operator_from().is_some()
        {
            return Ok(None);
        }
        let grants = self.live_for(principal.user_id(), Some(target.id())).await?;
        if grants.is_empty() {
            return Ok(None);
        }
        // Lần cấp hỗ trợ không đi qua membership ở khách được vào, nên điều kiện của membership ở khách nền tảng là
        // giới hạn duy nhất về nơi / lúc nhân sự làm việc: ngoài giới hạn đó thì không vào (kể cả lần cấp trực tiếp).
        if crate::role::conditions::any_unmet(&platform.db().read(), principal.user_id(), facts)
            .await?
        {
            return Ok(None);
        }
        let policy = self.policy(target).await?;
        let Some(grant) = grants.into_iter().find(|grant| policy.admits(grant)) else {
            return Ok(None);
        };
        // Role đòi MFA mà nhân sự chưa bật MFA: không vào được bằng lần cấp này, như role đó không
        // có hiệu lực ở khách nền tảng (rà soát bảo mật 2026-11).
        // `auth.require_mfa` của khách nền tảng HAY của khách được hỗ trợ: khách đã bắt mọi nhân sự có MFA thì nhân sự
        // nền tảng vào hỗ trợ cũng phải có MFA.
        if self.withheld_by_mfa(principal.user_id(), grant.role_id, target).await? {
            return Ok(None);
        }
        // Kiểm TRƯỚC khi đánh dấu lần dùng đầu: bị từ chối thì khách không nhận tin "hỗ trợ đã bắt đầu".
        if grant.first_used_at.is_none() {
            let transaction = platform.db().begin_write().await?;
            let claimed = transaction
                .update::<SupportGrantRow>()
                .set(SupportGrantRow::FIRST_USED_AT, Some(Timestamp::now()))
                .filter(SupportGrantRow::ID.eq(grant.id))
                .filter(SupportGrantRow::FIRST_USED_AT.is_null())
                .exec()
                .await?;
            // Ghi ở khách nền tảng cùng transaction với dấu "đã dùng"; `relay` chuyển sang khách (trừ lần cấp giữ kín).
            if claimed == 1 {
                let event = events::SupportAccessStarted(Change::created(describe(&grant)));
                let actor =
                    Actor::from(&principal.clone().with_access(AccessPath::Support(grant.id)));
                self.outbox
                    .record(&transaction, &platform, actor, subject(grant.id), &event)
                    .await?;
            }
            transaction.commit().await?;
        }
        let access = AccessPath::Support(grant.id);
        let granted = crate::role::role_grants(&platform, &[grant.role_id]).await?;
        let Some((all, rules)) = granted.get(&grant.role_id) else { return Ok(None) };
        let entered = if *all {
            Principal::with_all_permissions(principal.user_id())
        } else {
            let root = root_of(target.id());
            let grants = rules
                .grants
                .iter()
                .map(|(permission, scope)| (permission.clone(), Grant::new(root, *scope)));
            Principal::with_grants(principal.user_id(), grants)
        };
        let entered = entered
            .in_tenant(platform.id())
            .operating(target.id())
            .without(rules.denies.iter().cloned(), &self.catalog)
            // Lệnh cấm của các role khác nhân sự giữ ở khách nền tảng cũng đi theo.
            .without(home_bans(principal, &self.catalog), &self.catalog);
        // Chỉ những gì đã cấp / duyệt; lần cấp sinh từ yêu cầu của chính nhân sự còn giao với quyền họ đang có ở khách
        // nền tảng (bị hạ quyền sau khi xin thì mất phần đó).
        let approved: Option<Vec<String>> =
            grant.permissions.as_deref().and_then(|text| serde_json::from_str(text).ok());
        let everything = approved
            .as_ref()
            .is_none_or(|names| names.iter().any(|name| name == requests::ALL_PERMISSIONS));
        let entered =
            if everything && (grant.request_id.is_none() || principal.has_all_permissions()) {
                entered
            } else {
                // Lần cấp sinh từ yêu cầu: còn giao với quyền nhân sự đang có ở gốc khách nền tảng, cả độ sâu (như lúc
                // xin, `requests::check_role`).
                let root = root_of(platform.id());
                let depth = |name: &str| {
                    rules
                        .grants
                        .iter()
                        .find(|(granted, _)| granted == name)
                        .map_or(autoxide_kernel::access::Scope::Tenant, |(_, scope)| *scope)
                };
                let names: Vec<&str> = self
                    .catalog
                    .iter()
                    .map(autoxide_kernel::access::Permission::name)
                    .filter(|name| {
                        (grant.request_id.is_none()
                            || crate::role::covers_at_root(principal, root, name, depth(name)))
                            && approved.as_ref().is_none_or(|approved| {
                                everything || approved.iter().any(|kept| kept == name)
                            })
                    })
                    .collect();
                entered.only(names)
            };
        // Lần cấp `read`: chỉ permission xem; lệnh ghi bị từ chối với lý do `read_only`.
        let entered = if grant.scope == WRITE { entered } else { entered.read_only(&self.catalog) };
        // Lần cấp giữ kín: nhật ký request của khách không ghi.
        let entered = if grant.withhold_notice { entered.concealed() } else { entered };
        Ok(Some(entered.with_access(access)))
    }
}

pub(super) fn subject(id: Uuid) -> Option<String> {
    Some(format!("auth.support_grant:{id}"))
}

pub(super) fn describe(row: &SupportGrant) -> events::SupportGrantSnapshot {
    events::SupportGrantSnapshot {
        tenant_id: row.target_tenant_id,
        staff_user_id: row.staff_user_id,
        role_id: row.role_id,
        basis: row.basis.clone(),
        reason: row.reason.clone(),
        legal_reference: row.legal_reference.clone(),
        starts_at: row.starts_at,
        expires_at: row.expires_at,
        revoked_at: row.revoked_at,
        revoked_by_tenant: row.revoked_by_tenant,
        scope: row.scope.clone(),
        request_id: row.request_id,
        withhold_notice: row.withhold_notice,
    }
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("auth.support_grant_not_found", "There is no support access grant `{id}`.")
        .with_param("id", id)
}

/// Permission mà một role của người `principal` CẤM ở khách nhà của họ. Cấm thắng mọi role cấp ở mọi đường vào: người vào
/// khách khác mang theo lệnh cấm đó — không thì vào khách khác là đường vòng qua lệnh cấm.
fn home_bans(principal: &Principal, catalog: &PermissionCatalog) -> Vec<String> {
    catalog
        .iter()
        .map(autoxide_kernel::access::Permission::name)
        .filter(|name| principal.is_denied(name))
        .map(str::to_owned)
        .collect()
}
