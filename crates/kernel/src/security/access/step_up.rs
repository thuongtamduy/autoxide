//! Re-confirming identity for sensitive actions ("sudo mode" like GitHub; RFC 9470).
//!
//! A permission with `risk` of `destructive` or `money` (high-risk WRITE actions), or one the tenant marked,
//! can be used only when the session's most recent authentication (sign-in, or `POST /api/v1/auth/me/reauth`)
//! is still within the window. The authenticator (module `auth`) attaches that time and the window to the
//! `Principal` with [`Principal::with_step_up`]; a caller without it (API key, job, test, another
//! authenticator) is not asked when USING such a permission: the credential was itself made by a person who
//! confirmed it was them.
//!
//! The actions a service asks for explicitly with [`Principal::require_fresh`] (handing access to someone, changing a
//! security setting such as switching re-confirmation off, taking a copy of all the data) are different: an API key or
//! an OAuth client can never re-confirm, so it is refused (403 `step_up_not_delegable`) instead of let through. The
//! exception is an agent's command a person approved (`x-approval`): the person re-confirmed when approving.
//!
//! `risk = sensitive_data` alone does not ask: most such permissions are for SEEING personal data (user lists,
//! form answers), which a person does all day and an OAuth client (which never has a recent authentication)
//! must still be able to do. The actions under such a permission that hand access to someone else (approving
//! an API key, a support access request, changing the support access mode, viewing as a user) ask explicitly
//! with [`Principal::require_fresh`].

use std::sync::Arc;

use uuid::Uuid;

use super::{AccessPath, Permission, Principal, Risk};
use crate::error::Error;
use crate::time::{Duration, Timestamp};

/// The `acr` value (RFC 9470) of an authentication that used a second factor or a passkey.
pub const ACR_MULTI_FACTOR: &str = "mfa";
/// The `acr` value of an authentication with one factor (password, email link, external sign-in).
pub const ACR_SINGLE_FACTOR: &str = "pwd";

/// Time of the session's most recent authentication and the window for sensitive actions.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StepUp {
    /// Most recent sign-in or re-confirmation; `None`: unknown (an old token), treated as stale.
    pub authenticated_at: Option<Timestamp>,
    /// How long after that time sensitive actions can still be done.
    pub window: Duration,
    /// That authentication used a second factor or a passkey (`acr` = `mfa`).
    pub multi_factor: bool,
    /// The tenant accepts only an authentication with a second factor or a passkey for sensitive actions.
    pub require_multi_factor: bool,
    /// Permissions the tenant marked as sensitive, besides those whose `risk` is `destructive` or `money`.
    marked: Option<Arc<[String]>>,
    /// `false`: the tenant switched re-confirmation off; the authentication facts are kept only so entering
    /// another tenant can apply THAT tenant's policy.
    enforced: bool,
}

impl StepUp {
    /// The time of the session's most recent authentication (`None`: unknown) and the window for sensitive actions.
    pub fn new(authenticated_at: Option<Timestamp>, window: impl Into<Duration>) -> Self {
        Self {
            authenticated_at,
            window: window.into(),
            multi_factor: false,
            require_multi_factor: false,
            marked: None,
            enforced: true,
        }
    }

    /// Keeps the authentication facts but asks nothing (the tenant switched re-confirmation off).
    #[must_use]
    pub fn not_enforced(mut self) -> Self {
        self.enforced = false;
        self
    }

    /// The stricter of two policies over the same authentication: asked when either asks, a second factor when
    /// either wants one, the marked permissions of both. For a person entering another tenant: neither the home
    /// tenant nor the entered one can lower what the other asks.
    #[must_use]
    pub fn strictest(mut self, other: &StepUp) -> Self {
        self.enforced |= other.enforced;
        self.require_multi_factor |= other.require_multi_factor;
        let mut marked: Vec<String> = self.marked.as_deref().unwrap_or_default().to_vec();
        for name in other.marked.as_deref().unwrap_or_default() {
            if !marked.contains(name) {
                marked.push(name.clone());
            }
        }
        self.marked = (!marked.is_empty()).then(|| marked.into());
        self
    }

    /// Whether re-confirmation is asked at all.
    pub fn is_enforced(&self) -> bool {
        self.enforced
    }

    /// The most recent authentication used a second factor or a passkey (`true`) or one factor.
    #[must_use]
    pub fn with_multi_factor(mut self, multi_factor: bool) -> Self {
        self.multi_factor = multi_factor;
        self
    }

    /// Sensitive actions need an authentication with a second factor or a passkey.
    #[must_use]
    pub fn requiring_multi_factor(mut self, required: bool) -> Self {
        self.require_multi_factor = required;
        self
    }

    /// The tenant also marks these permissions as sensitive (they need re-confirmation whatever their risk).
    #[must_use]
    pub fn with_marked(mut self, permissions: impl IntoIterator<Item = String>) -> Self {
        let list: Vec<String> = permissions.into_iter().collect();
        self.marked = (!list.is_empty()).then(|| list.into());
        self
    }

    /// The permission `name` was marked sensitive by the tenant.
    pub fn is_marked(&self, name: &str) -> bool {
        self.marked.as_deref().is_some_and(|marked| marked.iter().any(|item| item == name))
    }

    /// The `acr` value of the most recent authentication.
    pub fn acr(&self) -> &'static str {
        if self.multi_factor { ACR_MULTI_FACTOR } else { ACR_SINGLE_FACTOR }
    }
}

/// The approval an AI agent's command runs with ([`Principal::approval`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CommandApproval {
    /// The approval request (`GET /api/v1/kernel/approvals/{id}`).
    pub id: Uuid,
    /// The person who approved it.
    pub approved_by: Uuid,
    /// When the agent asked: what changed since then, the person who approved may not have known.
    pub requested_at: Timestamp,
}

impl Principal {
    /// Requires re-confirmation for sensitive actions according to `step_up`.
    #[must_use]
    #[autoxide_macros::unstable_pub]
    pub fn with_step_up(mut self, step_up: StepUp) -> Self {
        self.step_up = Some(step_up);
        self
    }

    /// The attached authentication time and window, if any.
    #[autoxide_macros::unstable_pub]
    pub fn step_up(&self) -> Option<StepUp> {
        self.step_up.clone()
    }

    /// Whether `permission` is sensitive for this caller: its `risk` is `destructive` or `money`, or the tenant
    /// marked it (`auth.step_up_permissions`). A service that HANDS such a permission to someone else (giving a
    /// role, sharing a record) asks for re-confirmation with [`require_fresh_named`](Self::require_fresh_named)
    /// when this is `true`, whether or not the caller is asked when using it themselves.
    pub fn is_sensitive(&self, permission: &Permission) -> bool {
        matches!(permission.risk(), Risk::Destructive | Risk::Money)
            || self.step_up.as_ref().is_some_and(|step_up| step_up.is_marked(permission.name()))
    }

    /// Whether HANDING `permission` to someone else (a role, a share) needs re-confirmation: [`is_sensitive`](Self::is_sensitive),
    /// or `risk = sensitive_data` (seeing personal data, and the actions that hand access in under that kind). Wider
    /// than for using it: an accomplice account always passes step-up with its own new session, so the check is at
    /// giving.
    pub fn is_sensitive_to_give(&self, permission: &Permission) -> bool {
        self.is_sensitive(permission) || matches!(permission.risk(), Risk::SensitiveData)
    }

    /// `Ok` when `permission` does not need re-confirmation, or the most recent authentication is still
    /// within the window (and strong enough); otherwise 401 `step_up_required` with a `WWW-Authenticate` header
    /// per RFC 9470.
    pub(super) fn fresh_for(&self, permission: &Permission) -> Result<(), Error> {
        if !self.is_sensitive(permission) {
            return Ok(());
        }
        self.fresh_named(permission.name())
    }

    /// Requires re-confirmation for ONE specific action even though its `permission` is not high-risk, e.g.
    /// setting a provider account (changes where money goes) under `kernel.settings.manage`.
    /// An API key or OAuth client (also in a job it started) is refused (403 `step_up_not_delegable`): it can never
    /// re-confirm, and letting it through would let a credential switch off what protects the people who made it;
    /// an agent's command a person approved passes (the approver re-confirmed). A job a person started (no
    /// credential) passes only when they had confirmed it was them recently when they started it (kept in the
    /// snapshot); otherwise it is refused (403 `step_up_not_at_start`). Someone viewing as another person is refused (403
    /// `step_up_viewing`): they carry no confirmation of their own. An action of an automation rule is refused (403
    /// `step_up_not_automatable`): the rule was checked against the permissions its tools declare when it was
    /// saved, not against this check inside the service, so it must not become a way around it.
    pub fn require_fresh<P: AsRef<Permission> + ?Sized>(
        &self,
        permission: &P,
    ) -> Result<(), Error> {
        self.require_fresh_named(permission.as_ref().name())
    }

    /// `Ok` unless the tenant marked the permission `name` as sensitive and the authentication is not recent (or
    /// strong) enough: the HTTP permission layer checks the tenant's marked permissions this way for every route,
    /// also where the service later decides with `has`.
    pub(super) fn fresh_if_marked(&self, name: &str) -> Result<(), Error> {
        match &self.step_up {
            Some(step_up) if step_up.is_marked(name) => self.fresh_named(name),
            _ => Ok(()),
        }
    }

    /// Like [`require_fresh`](Self::require_fresh), by name: for an action that is not a permission (e.g.
    /// activating an eligible role, `auth.role_activation`), the name shown in the error.
    pub fn require_fresh_named(&self, name: &str) -> Result<(), Error> {
        // Luật tự động chạy bằng `Principal` không gắn `StepUp` (như job) và lúc lưu luật chỉ kiểm permission khai
        // trên tool: việc service đòi xác nhận lại riêng (đổi cấu hình nhạy cảm, trao quyền vào) không bao giờ
        // làm được qua luật, không thì phiên cũ tạo luật là đi vòng được.
        if matches!(self.access, AccessPath::Automation(_)) {
            return Err(Error::forbidden(
                "step_up_not_automatable",
                "`{permission}` needs a person who confirmed it is them a moment ago; an automation rule \
                 cannot do it. Do it yourself over REST or MCP.",
            )
            .with_param("permission", name));
        }
        // "Xem như": người xem nhìn bằng mắt người được xem, không mang lần xác nhận nào của chính họ — cho qua thì việc
        // đòi xác nhận lại mà chỉ đọc (tải bản xuất toàn bộ dữ liệu khách) chạy bằng phiên đã mở từ lâu.
        if self.viewer.is_some() {
            return Err(Error::forbidden(
                "step_up_viewing",
                "`{permission}` needs a person who confirmed it is them a moment ago; it cannot be done while \
                 viewing as someone else. Stop viewing and do it in your own session.",
            )
            .with_param("permission", name));
        }
        // Job dựng lại từ lúc người đó CHƯA vừa xác nhận (phiên cũ, khách bật xác nhận lại): từ chối như lúc xin — không
        // thì bắt đầu một lượt nhập hàng loạt bằng phiên cũ là làm hàng loạt việc đòi xác nhận riêng.
        if self.unconfirmed {
            return Err(Error::forbidden(
                "step_up_not_at_start",
                "`{permission}` needs a person who confirmed it is them a moment ago; this work was started \
                 from a sign-in that was not recent. Confirm it is you again, then start it again.",
            )
            .with_param("permission", name));
        }
        // API key, client OAuth: không bao giờ xác nhận lại được — cho qua thì một key giữ `kernel.settings.manage` tắt
        // được chính việc xác nhận lại của khách. Lệnh agent đã có người duyệt (người duyệt vừa xác nhận) thì qua.
        if matches!(
            self.credential(),
            super::oauth::Credential::ApiKey(_) | super::oauth::Credential::OAuthGrant(_)
        ) && self.approved.is_none()
        {
            return Err(Error::forbidden(
                "step_up_not_delegable",
                "`{permission}` needs a person who confirmed it is them a moment ago; an API key or an OAuth \
                 client cannot do it. Do it yourself in a signed-in session.",
            )
            .with_param("permission", name));
        }
        self.fresh_named(name)
    }

    /// The approval this command runs with: an AI agent asked, a person approved it (`x-approval`). `None`: the
    /// command needed none. Keep who approved with the record the command writes.
    #[autoxide_macros::unstable_pub]
    pub fn approval(&self) -> Option<&CommandApproval> {
        self.approved.as_deref().map(|approved| &approved.approval)
    }

    /// Whether a re-confirmation asked now would pass (recent and strong enough, or not asked at all): kept in a
    /// snapshot, so a job does what the person could do when they started it.
    pub(super) fn fresh_now(&self) -> bool {
        self.fresh_named("").is_ok()
    }

    fn fresh_named(&self, name: &str) -> Result<(), Error> {
        let Some(step_up) = self.step_up.as_ref().filter(|step_up| step_up.enforced) else {
            return Ok(());
        };
        let recent = step_up
            .authenticated_at
            .is_some_and(|at| Duration::from(Timestamp::now() - at) <= step_up.window);
        let strong = !step_up.require_multi_factor || step_up.multi_factor;
        if recent && strong {
            return Ok(());
        }
        let seconds = step_up.window.as_secs().max(0);
        // Một mã lỗi, một câu (khoá i18n): khác nhau chỉ ở danh sách cách xác nhận, là tên `method` của API.
        let (methods, acr_values) = if step_up.require_multi_factor {
            ("passkey, totp", format!(", acr_values=\"{ACR_MULTI_FACTOR}\""))
        } else {
            ("passkey, totp, password, email_link", String::new())
        };
        Err(Error::unauthenticated(
            "step_up_required",
            "`{permission}` is a sensitive permission: confirm it is you again with \
             `POST /api/v1/auth/me/reauth` using one of the `method`s {methods}, then retry with the \
             access token it returns. A confirmation lasts {minutes} minutes.",
        )
        .with_param("permission", name)
        .with_param("methods", methods)
        .with_param("minutes", seconds / 60)
        .with_challenge(format!(
            "Bearer error=\"insufficient_user_authentication\", error_description=\"A recent \
             sign-in is required\"{acr_values}, max_age={seconds}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DROP: Permission =
        Permission::new("demo.drop", "Delete everything.").with_risk(Risk::Destructive);
    const READ: Permission = Permission::new("demo.read", "Read.");

    #[test]
    fn viec_nhay_cam_doi_xac_thuc_lai() {
        let window = Duration::from_mins(15);
        let fresh = Principal::with_all_permissions(uuid::Uuid::now_v7())
            .with_step_up(StepUp::new(Some(Timestamp::now()), window));
        assert!(fresh.require(&DROP).is_ok());

        let stale = Principal::with_all_permissions(uuid::Uuid::now_v7())
            .with_step_up(StepUp::new(Some(Timestamp::now() - Duration::from_mins(16)), window));
        let error = stale.require(&DROP).unwrap_err();
        assert_eq!(error.code(), "step_up_required");
        assert_eq!(error.kind(), crate::error::ErrorKind::Unauthenticated);
        assert!(error.challenge().unwrap().contains("max_age=900"));
        assert!(stale.require(&READ).is_ok(), "việc thường không đòi");
        const PERSONAL: Permission =
            Permission::new("demo.people", "See people.").with_risk(Risk::SensitiveData);
        assert!(stale.require(&PERSONAL).is_ok(), "đọc dữ liệu nhạy cảm không đòi");
        let unknown = Principal::with_all_permissions(uuid::Uuid::now_v7())
            .with_step_up(StepUp::new(None, window));
        assert!(unknown.require(&DROP).is_err());
        // Không gắn (API key, job): không đòi.
        assert!(Principal::with_all_permissions(uuid::Uuid::now_v7()).require(&DROP).is_ok());
        // Thiếu permission vẫn là `permission_denied`, không phải đòi xác nhận lại.
        let none = Principal::new(uuid::Uuid::now_v7(), []).with_step_up(StepUp::new(None, window));
        assert_eq!(none.require(&DROP).unwrap_err().code(), "permission_denied");
    }

    #[test]
    fn luat_tu_dong_khong_lam_viec_doi_xac_nhan_rieng() {
        let window = Duration::from_mins(15);
        let rule = Principal::with_all_permissions(uuid::Uuid::now_v7())
            .with_access(AccessPath::Automation(uuid::Uuid::now_v7()));
        let error = rule.require_fresh(&READ).unwrap_err();
        assert_eq!(error.code(), "step_up_not_automatable");
        assert_eq!(error.kind(), crate::error::ErrorKind::Forbidden);
        assert!(rule.require_fresh_named("demo.thing").is_err());
        // Việc rủi ro cao theo permission vẫn như job: đã kiểm lúc lưu luật.
        assert!(rule.require(&DROP).is_ok());
        // Kể cả khi có gắn lần xác thực mới.
        let fresh = rule.with_step_up(StepUp::new(Some(Timestamp::now()), window));
        assert!(fresh.require_fresh(&READ).is_err());
        // Người gọi không gắn gì (job của một người, test): không đòi.
        assert!(Principal::with_all_permissions(uuid::Uuid::now_v7()).require_fresh(&READ).is_ok());
    }

    // API key / client OAuth không bao giờ xác nhận lại được: việc đòi xác nhận riêng bị từ chối 403, kể cả khi khách
    // tắt xác nhận lại, kể cả trong job nó bắt đầu; lệnh agent đã có người duyệt thì qua. Dùng permission rủi ro cao thì
    // vẫn như trước (key do người đã xác nhận tạo).
    #[test]
    fn api_key_khong_lam_viec_doi_xac_nhan_rieng() {
        let window = Duration::from_mins(15);
        let key =
            Principal::with_all_permissions(uuid::Uuid::now_v7()).via_api_key(uuid::Uuid::now_v7());
        let error = key.require_fresh(&READ).unwrap_err();
        assert_eq!(error.code(), "step_up_not_delegable");
        assert_eq!(error.kind(), crate::error::ErrorKind::Forbidden);
        assert!(key.require_fresh_named("kernel.settings.manage").is_err());
        assert!(
            key.clone()
                .with_step_up(StepUp::new(None, window).not_enforced())
                .require_fresh(&READ)
                .is_err()
        );
        assert!(key.snapshot().restore().require_fresh(&READ).is_err(), "job của key");
        assert!(key.require(&DROP).is_ok(), "dùng permission rủi ro cao: không đòi");
        let approval = CommandApproval {
            id: Uuid::from_u128(5),
            approved_by: Uuid::from_u128(6),
            requested_at: Timestamp::now(),
        };
        let approved = key.approved_by_person(approval);
        assert!(approved.require_fresh(&READ).is_ok(), "lệnh đã duyệt");
        assert!(approved.snapshot().restore().require_fresh(&READ).is_err());
        // Job của một người: qua khi lúc xin người đó vừa xác nhận; phiên cũ thì job cũng bị từ chối.
        let fresh = Principal::with_all_permissions(uuid::Uuid::now_v7())
            .with_step_up(StepUp::new(Some(Timestamp::now()), window));
        assert!(fresh.snapshot().restore().require_fresh(&READ).is_ok());
        assert!(fresh.snapshot().restore().snapshot().restore().require_fresh(&READ).is_ok());
        let stale = Principal::with_all_permissions(uuid::Uuid::now_v7())
            .with_step_up(StepUp::new(None, window));
        let job = stale.snapshot().restore();
        assert_eq!(job.require_fresh(&READ).unwrap_err().code(), "step_up_not_at_start");
        assert!(job.require(&DROP).is_ok(), "dùng permission rủi ro cao trong job: không hỏi");
        assert!(job.snapshot().restore().require_fresh(&READ).is_err());
        let oauth = Principal::with_all_permissions(uuid::Uuid::now_v7()).with_oauth(
            super::super::OAuthAccess::new(
                uuid::Uuid::now_v7(),
                "client".to_owned(),
                String::new(),
            ),
        );
        assert_eq!(oauth.require_fresh(&READ).unwrap_err().code(), "step_up_not_delegable");
        // "Xem như": người xem không mang lần xác nhận của chính họ, dù phiên người được xem vừa xác nhận.
        let viewed = Principal::with_all_permissions(uuid::Uuid::now_v7())
            .with_step_up(StepUp::new(Some(Timestamp::now()), window))
            .viewed_by(uuid::Uuid::now_v7());
        assert_eq!(viewed.require_fresh(&READ).unwrap_err().code(), "step_up_viewing");
        // Phiên của người, khách tắt xác nhận lại: qua (lựa chọn của khách).
        let person = Principal::with_all_permissions(uuid::Uuid::now_v7());
        assert!(
            person
                .with_step_up(StepUp::new(None, window).not_enforced())
                .require_fresh(&READ)
                .is_ok()
        );
    }

    // Client OAuth mang chính sách xác nhận lại của khách: tự gọi thì bị hỏi, lệnh đã có người duyệt thì không ai hỏi nữa —
    // cả từng người đứng sau lệnh —, còn quyền khách đánh dấu vẫn là quyền nhạy cảm.
    #[test]
    fn lenh_da_duyet_cua_client_oauth_khong_bi_hoi_lai() {
        let policy = StepUp::new(None, Duration::from_mins(15))
            .requiring_multi_factor(true)
            .with_marked(["demo.read".to_owned()]);
        let access =
            super::super::OAuthAccess::new(Uuid::now_v7(), "client".to_owned(), String::new());
        let client =
            Principal::with_all_permissions(Uuid::now_v7()).with_oauth(access).with_step_up(policy);
        assert_eq!(client.require(&DROP).unwrap_err().code(), "step_up_required");
        assert_eq!(client.require(&READ).unwrap_err().code(), "step_up_required");
        let approval = CommandApproval {
            id: Uuid::from_u128(5),
            approved_by: Uuid::from_u128(6),
            requested_at: Timestamp::now(),
        };
        let run = client.clone().approved_between(
            approval,
            client.clone(),
            client.clone(),
            Principal::with_all_permissions(Uuid::from_u128(6)),
        );
        let everyone = run.behind().into_iter().chain(run.alone()).chain([&run]);
        for who in everyone {
            assert!(who.require(&DROP).is_ok());
            assert!(who.require(&READ).is_ok());
            assert!(who.fresh_if_marked(READ.name()).is_ok());
            assert!(who.require_fresh(&READ).is_ok());
        }
        assert!(run.is_sensitive(&READ), "quyền khách đánh dấu vẫn nhạy cảm");
    }

    #[test]
    fn khach_doi_yeu_to_thu_hai_va_danh_dau_quyen() {
        let window = Duration::from_mins(15);
        const LIST: Permission = Permission::new("demo.list", "List.");
        let weak = StepUp::new(Some(Timestamp::now()), window).requiring_multi_factor(true);
        let principal = Principal::with_all_permissions(uuid::Uuid::now_v7());
        let error = principal.clone().with_step_up(weak.clone()).require(&DROP).unwrap_err();
        assert_eq!(error.code(), "step_up_required");
        assert!(error.challenge().unwrap().contains("acr_values=\"mfa\""));
        let strong = weak.clone().with_multi_factor(true);
        assert_eq!(strong.acr(), "mfa");
        assert!(principal.clone().with_step_up(strong.clone()).require(&DROP).is_ok());
        // Không đòi yếu tố thứ hai: không có `acr_values`.
        let stale = StepUp::new(None, window);
        let error = principal.clone().with_step_up(stale.clone()).require(&DROP).unwrap_err();
        assert!(!error.challenge().unwrap().contains("acr_values"));
        // Quyền thường khách đánh dấu: đòi như quyền rủi ro cao.
        assert!(principal.clone().with_step_up(stale.clone()).require(&LIST).is_ok());
        let marked = stale.with_marked(["demo.list".to_owned()]);
        assert!(marked.is_marked("demo.list"));
        assert!(!principal.is_sensitive(&LIST) && principal.is_sensitive(&DROP));
        const PEOPLE: Permission =
            Permission::new("demo.people", "See people.").with_risk(Risk::SensitiveData);
        assert!(!principal.is_sensitive(&PEOPLE) && principal.is_sensitive_to_give(&PEOPLE));
        assert!(!principal.is_sensitive_to_give(&LIST));
        assert!(principal.clone().with_step_up(marked.clone()).is_sensitive(&LIST));
        assert!(principal.clone().with_step_up(marked).require(&LIST).is_err());
        assert!(
            principal
                .with_step_up(strong.with_marked(["demo.list".to_owned()]))
                .require(&LIST)
                .is_ok()
        );
    }

    #[test]
    fn khach_tat_va_gop_hai_chinh_sach() {
        let window = Duration::from_mins(15);
        let principal = Principal::with_all_permissions(uuid::Uuid::now_v7());
        // Khách tắt: giữ dữ kiện, không đòi.
        let off = StepUp::new(None, window).not_enforced();
        assert!(!off.is_enforced());
        assert!(principal.clone().with_step_up(off.clone()).require(&DROP).is_ok());
        // Gộp: chặt hơn thắng, danh sách đánh dấu hợp lại.
        let strict = StepUp::new(None, window)
            .requiring_multi_factor(true)
            .with_marked(["demo.list".to_owned()]);
        let both = off.strictest(&strict);
        assert!(both.is_enforced() && both.require_multi_factor && both.is_marked("demo.list"));
        assert!(principal.clone().with_step_up(both.clone()).require(&DROP).is_err());
        // Lớp permission của HTTP cũng đòi cho permission khách đánh dấu (dịch vụ hay quyết bằng `has`).
        let names = ["demo.list".to_owned()];
        assert!(principal.clone().with_step_up(both).require_any_named(&names).is_err());
        let unmarked = StepUp::new(None, window);
        assert!(principal.with_step_up(unmarked).require_any_named(&names).is_ok());
    }
}
