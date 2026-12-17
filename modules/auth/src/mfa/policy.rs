//! Cài đặt khách `auth.require_mfa`: bắt MFA cho mọi nhân sự của khách, như thể mọi role họ giữ đều bật
//! `requires_mfa`. Role `admin` tự nó đã đòi MFA (cột `requires_mfa` của role); cài đặt này mở rộng ra mọi role.
//!
//! Đọc qua `TenantSettings` của kernel (có cache theo khách) vì cần ở đường nóng: mọi lần dựng quyền của một người.

use std::sync::Arc;

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings, parsed_setting};

/// Cấu hình theo khách: mọi nhân sự (tài khoản người, không phải người dùng cuối hay tài khoản dịch vụ) phải bật MFA
/// mới dùng được role của mình.
// Mặc định `false`: role `admin` đã đòi MFA sẵn (phần nguy hiểm nhất), còn bắt mọi nhân sự thì khách mới đang mời người
// vào sẽ thấy ai cũng bị chặn tới khi tự bật MFA — khách tự chọn siết. Đổi cần xác nhận lại (`needs_step_up`): phiên cũ
// bị đánh cắp không tắt được nó trước.
pub(crate) const REQUIRE_MFA: TenantSetting = TenantSetting::new(
    "auth.require_mfa",
    "`true`: every staff account of this tenant must turn on two-step sign-in (an authenticator \
     app or a passkey) before its roles give any permission, as if every role had `requires_mfa`; \
     until then requests that need a permission get 403 `mfa_enrollment_required`, and `GET \
     /api/v1/auth/me` shows `mfa_required: true`. End users and service accounts are not \
     affected. It also holds for staff of another tenant entering this one, as does the setting \
     of their own tenant: without two-step sign-in a delegation into this tenant gives no \
     permission here (403 `permission_denied`) and a support grant does not let them in. \
     `false` (default): only roles with `requires_mfa` (the built-in `admin` role has it by \
     default) need it.",
)
.checked(check)
.needs_step_up();

fn check(raw: &str) -> Result<(), FieldError> {
    parse(raw).map(|_| ())
}

fn parse(raw: &str) -> Result<bool, FieldError> {
    match raw.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(FieldError::new("value", "invalid", "must be `true` or `false`")),
    }
}

/// Đọc `auth.require_mfa` của một khách. Rẻ khi clone. Không có `TenantSettings` (chương trình rút gọn, test dựng tay):
/// luôn tắt.
#[derive(Clone, Default)]
pub(crate) struct MfaPolicy {
    settings: Option<Arc<dyn TenantSettings>>,
}

// `Debug` viết tay: `dyn TenantSettings` không có `Debug`.
impl std::fmt::Debug for MfaPolicy {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("MfaPolicy").field("settings", &self.settings.is_some()).finish()
    }
}

impl MfaPolicy {
    pub(crate) fn new(settings: Option<Arc<dyn TenantSettings>>) -> Self {
        MfaPolicy { settings }
    }

    /// Khách `tenant` bắt mọi nhân sự bật MFA.
    pub(crate) async fn all_staff(&self, tenant: &TenantContext) -> Result<bool, Error> {
        let Some(settings) = &self.settings else { return Ok(false) };
        Ok(parsed_setting(settings.as_ref(), tenant, &REQUIRE_MFA, parse).await?.unwrap_or(false))
    }
}
