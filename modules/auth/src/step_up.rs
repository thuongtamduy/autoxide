//! Xác nhận lại cho việc nhạy cảm (bước 54 P5, "sudo mode" như GitHub):
//! phiên đăng nhập chỉ dùng được permission `destructive` / `money` (và permission khách đánh dấu ở
//! `auth.step_up_permissions`) trong `AUTOXIDE_AUTH_STEP_UP_MINUTES` phút sau lần đăng nhập hay `POST /me/reauth`
//! gần nhất. Bật mặc định; khách đòi thêm "lần đó phải có passkey / mã MFA" (`auth.step_up = multi_factor`, `acr`
//! của RFC 9470) hay tắt (`false`) — có audit như mọi cấu hình theo khách. API key không bị đòi (theo đặc tả 54:
//! việc nhạy cảm của agent đi đường duyệt).

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings, parsed_setting};
use autoxide_kernel::unstable::access::StepUp;

/// Cấu hình theo khách: đòi xác nhận lại cho việc nhạy cảm, và bằng cách nào.
pub(crate) const STEP_UP: TenantSetting = TenantSetting::new(
    "auth.step_up",
    "`true` (default): sensitive actions (deleting for good, money, and the permissions listed in \
     `auth.step_up_permissions`) need a sign-in or confirmation (`POST /api/v1/auth/me/reauth`) \
     from the last few minutes (`AUTOXIDE_AUTH_STEP_UP_MINUTES`). `multi_factor`: the same, and that \
     sign-in or confirmation must have used a passkey or an authenticator code (RFC 9470 `acr` = \
     `mfa`). `false`: any valid session may do them.",
)
.checked(check_level)
// Đổi chính sách step-up cũng đòi xác nhận lại (theo mức hiện tại): phiên cũ bị đánh cắp không tắt được nó trước.
.needs_step_up();

/// Cấu hình theo khách: permission khách tự đánh dấu là nhạy cảm (đòi xác nhận lại dù `risk` thấp).
pub(crate) const STEP_UP_PERMISSIONS: TenantSetting = TenantSetting::new(
    "auth.step_up_permissions",
    "Permissions this workspace also treats as sensitive, comma-separated (e.g. \
     `customers.export,auth.users.manage`): a signed-in user needs a recent confirmation for them, as \
     for deleting for good. Empty (default): only the built-in sensitive permissions.",
)
.checked(check_permissions)
.needs_step_up();

/// Mức đòi hỏi của khách.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Off,
    Recent,
    MultiFactor,
}

fn check_level(raw: &str) -> Result<(), FieldError> {
    parse_level(raw).map(|_| ())
}

fn parse_level(raw: &str) -> Result<Level, FieldError> {
    match raw.trim() {
        "true" => Ok(Level::Recent),
        "multi_factor" => Ok(Level::MultiFactor),
        "false" => Ok(Level::Off),
        _ => Err(FieldError::new("value", "invalid", "must be `true`, `multi_factor` or `false`")),
    }
}

/// Số permission tối đa khách đánh dấu.
const MAX_MARKED: usize = 100;

fn check_permissions(raw: &str) -> Result<(), FieldError> {
    parse_permissions(raw).map(|_| ())
}

/// Tên permission dạng `<module>.<việc>`: chữ thường, số, `_`, `.`. Tên không có trong chương trình thì vô hại
/// (không permission nào trùng), nên không tra danh mục ở đây.
fn parse_permissions(raw: &str) -> Result<Vec<String>, FieldError> {
    let names: Vec<String> =
        raw.split(',').map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned).collect();
    let valid = |name: &str| {
        name.contains('.')
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.')
    };
    if names.len() > MAX_MARKED || !names.iter().all(|name| valid(name)) {
        return Err(FieldError::new(
            "value",
            "invalid",
            "must be at most {max} permission names like `customers.export`, comma-separated",
        )
        .with_param("max", MAX_MARKED));
    }
    Ok(names)
}

/// Chính sách xác nhận lại của chương trình.
pub(crate) struct StepUpPolicy {
    /// Cửa sổ sau lần xác thực (`AUTOXIDE_AUTH_STEP_UP_MINUTES`).
    pub window: Duration,
    /// Cấu hình theo khách; `None` (chương trình rút gọn): luôn bật, không đòi yếu tố thứ hai.
    pub settings: Option<Arc<dyn TenantSettings>>,
}

impl StepUpPolicy {
    /// Gắn danh sách permission khách đánh dấu (`auth.step_up_permissions`) vào quyền dựng lại không có phiên (người
    /// luật tự động chạy thay, người được giao việc…), không đòi gì (`not_enforced`): để chỗ trao quyền nhận ra
    /// permission khách đánh dấu là nhạy cảm (`Principal::is_sensitive`) cả khi người gọi là luật tự động.
    pub(crate) async fn marked_only(
        &self,
        tenant: &TenantContext,
        principal: Principal,
    ) -> Result<Principal, Error> {
        let Some(settings) = &self.settings else { return Ok(principal) };
        let marked =
            parsed_setting(settings.as_ref(), tenant, &STEP_UP_PERMISSIONS, parse_permissions)
                .await?
                .unwrap_or_default();
        if marked.is_empty() {
            return Ok(principal);
        }
        Ok(principal
            .with_step_up(StepUp::new(None, self.window).with_marked(marked).not_enforced()))
    }

    /// Gắn đòi hỏi xác nhận lại vào người gọi bằng phiên đăng nhập, trừ khi khách đã tắt. `authenticated_at`,
    /// `multi_factor`: lần xác thực gần nhất của phiên và mức của nó (`None`: không có lần nào — client OAuth).
    pub(crate) async fn apply(
        &self,
        tenant: &TenantContext,
        principal: Principal,
        authenticated_at: Option<Timestamp>,
        multi_factor: bool,
    ) -> Result<Principal, Error> {
        let Some(settings) = &self.settings else {
            return Ok(principal.with_step_up(
                StepUp::new(authenticated_at, self.window).with_multi_factor(multi_factor),
            ));
        };
        let level = parsed_setting(settings.as_ref(), tenant, &STEP_UP, parse_level).await?;
        let level = level.unwrap_or(Level::Recent);
        if level == Level::Off {
            // Giữ dữ kiện xác thực (không đòi gì): vào khách khác thì áp chính sách của khách đó.
            return Ok(principal.with_step_up(
                StepUp::new(authenticated_at, self.window)
                    .with_multi_factor(multi_factor)
                    .not_enforced(),
            ));
        }
        let marked =
            parsed_setting(settings.as_ref(), tenant, &STEP_UP_PERMISSIONS, parse_permissions)
                .await?
                .unwrap_or_default();
        Ok(principal.with_step_up(
            StepUp::new(authenticated_at, self.window)
                .with_multi_factor(multi_factor)
                .requiring_multi_factor(level == Level::MultiFactor)
                .with_marked(marked),
        ))
    }
}
