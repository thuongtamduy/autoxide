//! Xem như người dùng, chỉ đọc — thay cho "đăng nhập thay": người có `auth.view_as` thấy đúng như một
//! người dùng khác thấy, **không bao giờ làm thay**.
//!
//! - Mở phiên `POST /view-as` (step-up): không xem chính mình; nhân viên — người xem phải bao trùm mọi quyền của
//!   người bị xem (`require_covers`) và không bao giờ xem người giữ `admin` ở nút gốc (chủ khách); người dùng cuối — chỉ
//!   khi người dùng cuối đã cấp mã đồng ý 6 chữ số (30 phút, một lần, sai 5 lần thì mã bị thu hồi); nhân sự nền tảng — chỉ
//!   khi đang vào bằng lần cấp `support` (không `legal_request`).
//! - Token riêng (JWT như access token, `sub` = người bị xem, `act.sub` = người xem, `vas` = phiên, ≤ 30 phút, không
//!   gia hạn). Mỗi request đọc dòng phiên theo khoá chính và kiểm lại người xem còn được xem; `Principal` là của
//!   người bị xem, đánh dấu `viewed_by(người xem).in_view_session(phiên)`: kernel từ chối mọi lệnh ghi REST / MCP
//!   (`read_only_access`), nhật ký request và event ghi người xem là người thật; mỗi request vào nhật ký request với
//!   `view_session_id` = phiên và response mang header `Autoxide-View-As: <phiên>`.
//! - Ghi phụ: lần đọc của `auth` không ghi gì (không đánh dấu đã đọc, không "lần thấy cuối"), nên không có nhánh
//!   `Principal::is_viewing()` nào trong `auth`; ghi duy nhất lúc xác thực là event kiểm toán lần đầu dùng lần cấp hỗ
//!   trợ (`support`), cố ý giữ.
//! - Kết thúc: `DELETE /view-as/current` (người xem), người dùng cuối rút phép, hay hết hạn.
//! - Người bị xem nhận thư bảo mật lúc phiên mở (`security_mail.rs`, event `auth.view_as_started`), kèm mã phiên để
//!   quản trị viên lọc nhật ký request (`GET /api/v1/kernel/devtools/requests?view_session_id=…`) xem từng thao tác —
//!   không thư cho mỗi request.

use autoxide_kernel::access::{AccessPath, Principal, Realm};
use autoxide_kernel::db::{Cond, Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use std::sync::Arc;
use uuid::Uuid;

use crate::events;
use crate::permissions::VIEW_AS;
use crate::role::RoleService;
use crate::role::conditions::RequestFacts;
use crate::session::SessionService;
use crate::support::SupportService;
use crate::token::ViewAsClaim;

/// Một phiên dài tối đa chừng này phút.
pub(crate) const SESSION_MINUTES: i64 = 30;
/// Mã đồng ý của người dùng cuối sống chừng này phút.
const CONSENT_MINUTES: i64 = 30;
/// Nhập sai chừng này lần thì mã bị thu hồi.
const CONSENT_FAILURES: i32 = 5;

/// Một phiên (`auth_view_as_sessions`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_view_as_sessions", scope = tenant)]
pub(crate) struct ViewAsSessionRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    /// Người xem (người thật).
    pub actor_id: Uuid,
    /// Khách của người xem: khách này, hay khách nền tảng với nhân sự vào hỗ trợ.
    pub actor_tenant_id: Uuid,
    /// Phiên đăng nhập của người xem (ở khách của người xem) mở phiên xem này.
    pub actor_session_id: Uuid,
    pub target_id: Uuid,
    /// `staff` hay `end_user`.
    pub target_realm: String,
    /// Lần cấp hỗ trợ nhân sự nền tảng vào bằng.
    pub support_grant_id: Option<Uuid>,
    pub expires_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    /// `actor`, `target` (người dùng cuối rút phép) hay `revoked`.
    pub ended_by: Option<String>,
    pub created_at: Timestamp,
}

/// Mã đồng ý của người dùng cuối (`auth_view_as_consents`), một dòng mỗi người dùng cuối.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_view_as_consents", scope = tenant)]
pub(crate) struct ViewAsConsentRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub user_id: Uuid,
    /// SHA-256 của `<user_id>:<mã>`.
    pub code_hash: String,
    pub failures: i32,
    pub expires_at: Timestamp,
    pub used_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

/// Phiên vừa mở.
pub(crate) struct Opened {
    pub token: String,
    pub session: ViewAsSessionRow,
    pub target_name: String,
}

/// Mã đồng ý vừa cấp.
pub(crate) struct Consent {
    pub code: String,
    pub expires_at: Timestamp,
}

pub(crate) struct ViewAsService {
    pub roles: Arc<RoleService>,
    pub sessions: Arc<SessionService>,
    pub support: Arc<SupportService>,
    /// Rào của khách cha: áp cả cho lần kiểm lại người xem mỗi request (rào áp cho mọi đường vào).
    pub guardrails: Arc<crate::guardrail::GuardrailService>,
    pub outbox: Outbox,
}

impl ViewAsService {
    /// Mở phiên xem như `target` cho người gọi `principal` ở khách `tenant`.
    pub(crate) async fn open(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: Uuid,
        consent_code: Option<&str>,
        actor_session: Option<Uuid>,
    ) -> Result<Opened, Error> {
        principal.require(&VIEW_AS)?;
        crate::access::require_session(principal)?;
        // Phiên xem gắn với phiên đăng nhập của người xem: đăng xuất, thu hồi phiên, đổi mật khẩu thì phiên xem dừng.
        let Some(actor_session) = actor_session else { return Err(not_allowed()) };
        principal.require_fresh(&VIEW_AS)?;
        // Đã ở trong phiên xem như, hay lần cấp chỉ đọc: không mở phiên mới (cũng là lệnh ghi).
        if principal.is_read_only() {
            return Err(not_allowed());
        }
        let support_grant_id = match principal.access() {
            AccessPath::Direct if principal.operator_from().is_none() => None,
            AccessPath::Support(grant) => {
                // Lần cấp `legal_request` không mở được phiên xem như.
                if !self.support.is_support_basis(grant).await? {
                    return Err(Error::forbidden(
                        "auth.view_as_legal_request",
                        "Access granted for a request of a competent authority cannot view as \
                         another user.",
                    ));
                }
                Some(grant)
            }
            _ => return Err(not_allowed()),
        };
        if target == principal.user_id() {
            return Err(Error::forbidden(
                "auth.view_as_self",
                "You cannot view as yourself; you already see what you see.",
            ));
        }
        let user = self.target_user(tenant, target).await?;
        let mut problems = Vec::new();
        if user.realm == Realm::EndUser {
            if consent_code.is_none_or(|code| code.trim().is_empty()) {
                return Err(Error::forbidden(
                    "auth.view_as_consent_required",
                    "Viewing as an end user needs the 6-digit code they made in their account \
                     (\"Allow support to view my account\"); send it as `consent_code`.",
                ));
            }
        } else {
            self.require_viewable_staff(tenant, principal, target).await?;
            if consent_code.is_some() {
                problems.push(FieldError::new(
                    "consent_code",
                    "invalid",
                    "is only for viewing as an end user",
                ));
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let now = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        if let Some(code) = consent_code.filter(|_| user.realm == Realm::EndUser) {
            let hash = consent_hash(target, code.trim());
            let used = transaction
                .update::<ViewAsConsentRow>()
                .set(ViewAsConsentRow::USED_AT, Some(now))
                .filter(ViewAsConsentRow::USER_ID.eq(target))
                .filter(ViewAsConsentRow::CODE_HASH.eq(hash))
                .filter(ViewAsConsentRow::USED_AT.is_null())
                .filter(ViewAsConsentRow::EXPIRES_AT.gt(now))
                .filter(ViewAsConsentRow::FAILURES.lt(CONSENT_FAILURES))
                .exec()
                .await?;
            if used != 1 {
                // Sai: đếm vào mã còn sống của người dùng cuối; đủ 5 lần thì mã không dùng được nữa.
                // Khoá dòng (`FOR UPDATE`): các lần đoán song song xếp hàng, mỗi lần sai đều được đếm.
                let current = transaction
                    .find::<ViewAsConsentRow>()
                    .filter(ViewAsConsentRow::USER_ID.eq(target))
                    .for_update()
                    .one()
                    .await?;
                if let Some(current) = current {
                    transaction
                        .update::<ViewAsConsentRow>()
                        .set(ViewAsConsentRow::FAILURES, current.failures.saturating_add(1))
                        .filter(ViewAsConsentRow::ID.eq(current.id))
                        .exec()
                        .await?;
                }
                transaction.commit().await?;
                return Err(Error::forbidden(
                    "auth.view_as_consent_invalid",
                    "The consent code is wrong, used or expired. Ask the end user for a new one.",
                ));
            }
        }
        let session = ViewAsSessionRow {
            tenant_id: TenantKey::new(tenant.id()),
            id: Uuid::now_v7(),
            actor_id: principal.user_id(),
            actor_tenant_id: principal
                .operator_from()
                .unwrap_or_else(|| principal.tenant_id())
                .as_uuid(),
            actor_session_id: actor_session,
            target_id: target,
            target_realm: realm_name(user.realm).to_owned(),
            support_grant_id,
            expires_at: now + Duration::from_mins(SESSION_MINUTES),
            ended_at: None,
            ended_by: None,
            created_at: now,
        };
        transaction.insert(session.clone()).exec().await?;
        let event = events::ViewAsStarted {
            after: events::ViewAsSession {
                session_id: session.id,
                actor_id: session.actor_id,
                target_id: session.target_id,
                target_realm: session.target_realm.clone(),
                support_grant_id: session.support_grant_id,
                expires_at: session.expires_at,
            },
        };
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::user_subject(target),
                &event,
            )
            .await?;
        transaction.commit().await?;
        let token = self
            .sessions
            .issue_view_as(
                tenant.id(),
                target,
                principal.user_id(),
                session.id,
                now,
                session.expires_at,
            )
            .await?;
        tracing::info!(session_id = %session.id, "view as started");
        Ok(Opened { token, session, target_name: user.name })
    }

    /// Người bị xem `target` (cùng khách, còn hoạt động); không có thì 404 như mọi người dùng không có.
    async fn target_user(
        &self,
        tenant: &TenantContext,
        target: Uuid,
    ) -> Result<crate::api::User, Error> {
        use crate::user::entity::UserRow;
        let row = tenant
            .db()
            .read_latest()
            .find::<UserRow>()
            .filter(UserRow::ID.eq(target))
            .one()
            .await?;
        let user =
            row.map(crate::api::User::from).ok_or_else(|| crate::user::user_not_found(target))?;
        if !user.is_active() {
            return Err(crate::user::user_not_found(target));
        }
        // Tài khoản dịch vụ không có phiên, giao diện hay dữ liệu cá nhân để xem: xem quyền của nó ở role và key của nó.
        if user.service_account {
            return Err(crate::user::not_a_person(target));
        }
        Ok(user)
    }

    /// Nhân viên `target` xem được: không giữ `admin` ở nút gốc (kể cả đủ điều kiện), và người xem bao trùm mọi quyền
    /// của họ.
    async fn require_viewable_staff(
        &self,
        tenant: &TenantContext,
        viewer: &Principal,
        target: Uuid,
    ) -> Result<(), Error> {
        if holds_admin_at_root(tenant, target).await? {
            return Err(Error::forbidden(
                "auth.view_as_owner",
                "Nobody views as an owner of the workspace (role `admin` at the root unit).",
            ));
        }
        self.roles.require_covers(tenant, viewer, target).await
    }

    /// Token "xem như" `claim` cho người dùng `user` ở khách `tenant`: phiên còn mở, người xem còn được xem; trả
    /// `Principal` của người bị xem, chỉ đọc, mang người xem.
    pub(crate) async fn authenticate(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        claim: ViewAsClaim,
        facts: &RequestFacts,
    ) -> Result<Principal, Error> {
        let now = Timestamp::now();
        let session = tenant
            .db()
            .read_latest()
            .find::<ViewAsSessionRow>()
            .filter(ViewAsSessionRow::ID.eq(claim.session))
            .one()
            .await?
            .filter(|row| {
                row.ended_at.is_none()
                    && row.expires_at > now
                    && row.target_id == user
                    && row.actor_id == claim.actor
            })
            .ok_or_else(session_ended)?;
        // Kiểm lại người xem mỗi request: mất quyền, mất lần cấp hỗ trợ thì phiên thôi dùng được ngay.
        // Người xem lúc này: phiên đăng nhập của họ còn sống, tài khoản còn hoạt động; nhân sự nền tảng thì dựng lại
        // đúng quyền vào bằng lần cấp như mọi request vào khách (role, cấm, MFA, chế độ của khách).
        let viewer = match session.support_grant_id {
            Some(grant) => {
                let home_tenant = self.support.platform_tenant()?;
                match self
                    .roles
                    .session_principal(&home_tenant, claim.actor, session.actor_session_id, facts)
                    .await?
                {
                    Some((actor, home, true)) if actor.is_active() => self
                        .support
                        .enter(&home, tenant, facts)
                        .await?
                        .filter(|entered| entered.access() == AccessPath::Support(grant)),
                    _ => None,
                }
            }
            None => match self
                .roles
                .session_principal(tenant, claim.actor, session.actor_session_id, facts)
                .await?
            {
                Some((actor, viewer, true)) if actor.is_active() => Some(viewer),
                _ => None,
            },
        };
        // Như mọi request: quyền của người xem đã trừ phần nằm ngoài rào của khách (đặt rào giữa phiên thì phiên dừng).
        let viewer = match viewer {
            Some(viewer) => Some(self.guardrails.apply(viewer).await?),
            None => None,
        };
        // Rồi đúng luật lúc mở: còn `auth.view_as`; người bị xem là nhân viên thì không phải chủ khách, người xem còn
        // bao trùm họ — nâng quyền người bị xem giữa phiên thì phiên dừng.
        let still = match viewer {
            Some(viewer) if viewer.allows(VIEW_AS.name()) => {
                session.target_realm == realm_name(Realm::EndUser)
                    || self.require_viewable_staff(tenant, &viewer, user).await.is_ok()
            }
            _ => false,
        };
        if !still {
            return Err(session_ended());
        }
        let target = self.target_user(tenant, user).await.map_err(|_| session_ended())?;
        let principal = if target.realm == Realm::EndUser {
            Principal::end_user(user).in_tenant(tenant.id())
        } else {
            let (_, principal) = self
                .roles
                .user_principal_at(tenant, user, facts)
                .await?
                .ok_or_else(session_ended)?;
            principal
        };
        // `in_view_session`: kernel ghi `view_session_id` vào nhật ký request và trả header `Autoxide-View-As`.
        let principal = principal.viewed_by(claim.actor).in_view_session(session.id);
        Ok(match session.support_grant_id {
            Some(grant) => principal.with_access(AccessPath::Support(grant)),
            None => principal,
        })
    }

    /// Người xem kết thúc phiên của token `claim` (`DELETE /view-as/current`). Đã kết thúc: giữ nguyên.
    pub(crate) async fn end(
        &self,
        tenant: &TenantContext,
        claim: ViewAsClaim,
    ) -> Result<(), Error> {
        self.close(tenant, Some(claim.session), None, "actor", Actor::user(claim.actor)).await
    }

    /// Đóng phiên `session` (hay mọi phiên còn mở trên người bị xem `target`), ghi `auth.view_as_ended`.
    async fn close(
        &self,
        tenant: &TenantContext,
        session: Option<Uuid>,
        target: Option<Uuid>,
        ended_by: &str,
        actor: Actor,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let mut which = Cond::all();
        if let Some(session) = session {
            which = which.with(ViewAsSessionRow::ID.eq(session));
        }
        if let Some(target) = target {
            which = which.with(ViewAsSessionRow::TARGET_ID.eq(target));
        }
        close_in(&transaction, tenant, &self.outbox, which, ended_by, actor).await?;
        transaction.commit().await
    }

    /// Người dùng cuối cấp mã đồng ý (thay mã cũ).
    pub(crate) async fn issue_consent(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Consent, Error> {
        require_end_user(principal)?;
        // Hai lần cấp cùng lúc: một bên vấp unique index của người dùng cuối; thử lại thì thay mã của bên kia.
        match self.write_consent(tenant, principal).await {
            Err(_) => self.write_consent(tenant, principal).await,
            done => done,
        }
    }

    async fn write_consent(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Consent, Error> {
        let user = principal.user_id();
        let code = six_digits()?;
        let now = Timestamp::now();
        let expires_at = now + Duration::from_mins(CONSENT_MINUTES);
        let transaction = tenant.db().begin_write().await?;
        transaction
            .delete::<ViewAsConsentRow>()
            .filter(ViewAsConsentRow::USER_ID.eq(user))
            .exec()
            .await?;
        transaction
            .insert(ViewAsConsentRow {
                tenant_id: TenantKey::new(tenant.id()),
                id: Uuid::now_v7(),
                user_id: user,
                code_hash: consent_hash(user, &code),
                failures: 0,
                expires_at,
                used_at: None,
                created_at: now,
            })
            .exec()
            .await?;
        let event = events::ViewAsConsentIssued {
            after: events::ViewAsConsent { user_id: user, expires_at },
        };
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::user_subject(user),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(Consent { code, expires_at })
    }

    /// Người dùng cuối rút phép: thu hồi mã chưa dùng và kết thúc phiên đang mở trên tài khoản.
    pub(crate) async fn revoke_consent(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<(), Error> {
        require_end_user(principal)?;
        let user = principal.user_id();
        let transaction = tenant.db().begin_write().await?;
        transaction
            .delete::<ViewAsConsentRow>()
            .filter(ViewAsConsentRow::USER_ID.eq(user))
            .exec()
            .await?;
        transaction.commit().await?;
        self.close(tenant, None, Some(user), "target", Actor::from(principal)).await
    }
}

/// Đóng trong `transaction` mọi phiên còn mở khớp `which`, mỗi phiên một event `auth.view_as_ended`.
async fn close_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    which: Cond<ViewAsSessionRow>,
    ended_by: &str,
    actor: Actor,
) -> Result<(), Error> {
    let now = Timestamp::now();
    let rows = transaction
        .find::<ViewAsSessionRow>()
        .filter(which)
        .filter(ViewAsSessionRow::ENDED_AT.is_null())
        .filter(ViewAsSessionRow::EXPIRES_AT.gt(now))
        .all()
        .await?;
    for row in rows {
        let closed = transaction
            .update::<ViewAsSessionRow>()
            .set(ViewAsSessionRow::ENDED_AT, Some(now))
            .set(ViewAsSessionRow::ENDED_BY, Some(ended_by.to_owned()))
            .filter(ViewAsSessionRow::ID.eq(row.id))
            .filter(ViewAsSessionRow::ENDED_AT.is_null())
            .exec()
            .await?;
        if closed == 1 {
            let event = events::ViewAsEnded {
                after: events::EndedViewAs { session_id: row.id, ended_by: ended_by.to_owned() },
            };
            let subject = events::user_subject(row.target_id);
            outbox.record(transaction, tenant, actor, subject, &event).await?;
        }
    }
    Ok(())
}

/// Tài khoản `user_id` bị xoá: xoá mọi mã đồng ý của họ, đóng phiên người khác đang xem họ và phiên họ đang xem người
/// khác. Dòng phiên đã đóng ở lại tới hạn dọn, chỉ mang ID.
pub(crate) async fn forget_user_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
) -> Result<(), Error> {
    transaction
        .delete::<ViewAsConsentRow>()
        .filter(ViewAsConsentRow::USER_ID.eq(user_id))
        .exec()
        .await?;
    // ID người dùng là UUIDv7: ID người xem ở khách khác (nhân sự nền tảng) không trùng.
    let which = Cond::any()
        .with(ViewAsSessionRow::TARGET_ID.eq(user_id))
        .with(ViewAsSessionRow::ACTOR_ID.eq(user_id));
    close_in(transaction, tenant, outbox, which, "revoked", actor).await
}

/// Xoá mã đồng ý chưa dùng của `user_id` trong `transaction` (đổi / đặt lại mật khẩu, khoá tài khoản): mã phát trước
/// lúc đó không còn mở được phiên "xem như".
pub(crate) async fn drop_consents_in(transaction: &TenantTx, user_id: Uuid) -> Result<(), Error> {
    transaction
        .delete::<ViewAsConsentRow>()
        .filter(ViewAsConsentRow::USER_ID.eq(user_id))
        .filter(ViewAsConsentRow::USED_AT.is_null())
        .exec()
        .await?;
    Ok(())
}

/// Người `user_id` giữ role toàn quyền ở nút gốc (kể cả đủ điều kiện): chủ khách.
async fn holds_admin_at_root(tenant: &TenantContext, user_id: Uuid) -> Result<bool, Error> {
    use crate::role::entity::{RoleRow, UserRoleRow};
    let read = tenant.db().read_latest();
    let admin = read.sub(RoleRow::ID).filter(RoleRow::ALL_PERMISSIONS.eq(true));
    read.find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.eq(user_id))
        .filter(UserRoleRow::ORG_ID.eq(Some(root_of(tenant.id()).as_uuid())))
        .filter(UserRoleRow::ROLE_ID.in_sub(admin))
        .exists()
        .await
}

fn realm_name(realm: Realm) -> &'static str {
    if realm == Realm::EndUser { "end_user" } else { "staff" }
}

fn require_end_user(principal: &Principal) -> Result<(), Error> {
    if principal.realm() != Realm::EndUser || principal.viewer().is_some() {
        return Err(Error::forbidden(
            "auth.view_as_consent_end_user_only",
            "Only an end user allows support to view their own account.",
        ));
    }
    Ok(())
}

fn consent_hash(user: Uuid, code: &str) -> String {
    autoxide_kernel::secret::sha256(&format!("{user}:{code}"))
}

/// Mã 6 chữ số đều (loại phần dư để không lệch về số nhỏ).
pub(crate) fn six_digits() -> Result<String, Error> {
    const LIMIT: u32 = 4_294_000_000; // bội của 1 000 000, nhỏ hơn u32::MAX
    loop {
        let mut bytes = [0u8; 4];
        getrandom::fill(&mut bytes)
            .map_err(|error| Error::internal(format!("random number generator: {error}")))?;
        let value = u32::from_le_bytes(bytes);
        if value < LIMIT {
            return Ok(format!("{:06}", value % 1_000_000));
        }
    }
}

fn not_allowed() -> Error {
    Error::forbidden(
        "auth.view_as_not_allowed",
        "View as is opened by a person signed in to this workspace (or platform staff under a \
         support grant), not from inside another view-as session, a read-only grant or a \
         delegation.",
    )
}

pub(crate) fn session_ended() -> Error {
    Error::unauthenticated(
        "auth.view_as_session_ended",
        "This view-as session has ended or expired. Open a new one if you still need it.",
    )
}
