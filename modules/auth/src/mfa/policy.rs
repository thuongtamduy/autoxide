//! Cài đặt khách `auth.require_mfa`: bắt MFA cho mọi nhân sự của khách, như thể mọi role họ giữ đều bật
//! `requires_mfa`. Role `admin` tự nó đã đòi MFA (cột `requires_mfa` của role); cài đặt này mở rộng ra mọi role.
//!
//! Đọc qua `TenantSettings` của kernel (có cache theo khách) vì cần ở đường nóng: mọi lần dựng quyền của một người.

use std::sync::Arc;

use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{
    ProposedSetting, SettingGuard, TenantContext, TenantSetting, TenantSettings, parsed_setting,
};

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
     affected. It also holds for platform staff entering this tenant, as does the setting of the \
     platform tenant: without two-step sign-in a support grant does not let them in. \
     Turning it on needs one active administrator with two-step sign-in and no conditions on their \
     `admin` membership, or every administrator would lose their permissions (409 \
     `auth.admin_needs_second_factor`). \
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

    /// Như [`all_staff`](Self::all_staff) nhưng đọc thẳng dưới khoá cài đặt của khách tới hết `transaction`: lệnh đổi cài đặt
    /// này chạy song song xong hẳn trước, hay chờ tới sau. Gọi SAU mọi khoá khác của transaction.
    pub(crate) async fn all_staff_locked(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
    ) -> Result<bool, Error> {
        let Some(settings) = &self.settings else { return Ok(false) };
        let value = settings.get_locked(transaction, tenant, &REQUIRE_MFA).await?;
        // Giá trị đọc không ra: như chưa đặt, cùng nghĩa với `all_staff`.
        Ok(value.is_some_and(|value| parse(value.as_str()).unwrap_or(false)))
    }
}

/// Bật `auth.require_mfa` khi chưa quản trị viên nào có yếu tố thứ hai là mọi quản trị viên mất quyền cùng lúc, kể cả quyền tắt
/// lại: từ chối, nói rõ phải bật đăng nhập hai bước cho ai trước — như bật `requires_mfa` của role `admin`.
pub(crate) struct RequireMfaGuard;

#[autoxide_kernel::async_trait]
impl SettingGuard for RequireMfaGuard {
    fn settings(&self) -> Vec<&'static str> {
        vec![REQUIRE_MFA.name()]
    }

    async fn check(
        &self,
        transaction: &TenantTx,
        _tenant: &TenantContext,
        proposed: &ProposedSetting<'_>,
    ) -> Result<(), Error> {
        if proposed.text().is_some_and(|raw| parse(raw).unwrap_or(false)) {
            crate::role::refuse_mfa_without_admin(transaction).await?;
        }
        Ok(())
    }
}
