//! Chính sách đăng nhập theo khách: độ dài mật khẩu tối thiểu, thời hạn refresh token và hạn tuyệt đối của phiên, tên
//! trong app xác thực. Đọc ở nút gốc của khách (cài đặt của `organizations`: một lần đọc nhỏ, chỉ lúc đăng nhập, làm
//! mới phiên, đặt mật khẩu, bật TOTP); chỉ siết hơn cấu hình của máy chủ — giá trị khách đặt lỏng hơn bị bỏ qua,
//! không lỗi.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Duration;
use autoxide_organizations::api::OrgDirectory;

use crate::settings;

/// Chính sách của từng khách. Rẻ khi clone. Không có `organizations` (test dựng tay): luôn theo máy chủ.
#[derive(Clone, Default)]
pub(crate) struct TenantPolicy {
    orgs: Option<Arc<dyn OrgDirectory>>,
}

// `Debug` viết tay: `dyn OrgDirectory` không có `Debug`.
impl std::fmt::Debug for TenantPolicy {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("TenantPolicy").field("orgs", &self.orgs.is_some()).finish()
    }
}

impl TenantPolicy {
    pub(crate) fn new(orgs: Option<Arc<dyn OrgDirectory>>) -> Self {
        TenantPolicy { orgs }
    }

    /// Độ dài mật khẩu tối thiểu ở khách `tenant`: lớn hơn giữa mức của máy chủ và `auth.password_min_length`.
    pub(crate) async fn password_min_length(&self, tenant: &TenantContext) -> Result<usize, Error> {
        let set =
            settings::value(self.orgs.as_ref(), tenant, &settings::PASSWORD_MIN_LENGTH).await?;
        let set =
            set.and_then(|value| value.as_u64()).and_then(|length| usize::try_from(length).ok());
        Ok(set.map_or(crate::password::MIN_LENGTH, |length| {
            length.clamp(crate::password::MIN_LENGTH, crate::password::MAX_LENGTH)
        }))
    }

    /// Thời hạn mỗi refresh token ở khách `tenant`: ngắn hơn giữa `server` và `auth.session_idle_minutes`.
    pub(crate) async fn session_ttl(
        &self,
        tenant: &TenantContext,
        server: Duration,
    ) -> Result<Duration, Error> {
        let set =
            settings::value(self.orgs.as_ref(), tenant, &settings::SESSION_IDLE_MINUTES).await?;
        // Kẹp vào 5..=525600 dù giá trị lưu đi đường khác (chuyển dữ liệu) không qua kiểm lúc ghi: nhân không tràn; số
        // quá nhỏ (0, âm) thành 5 phút — chặt hơn, không bao giờ rơi về mặc định lỏng của máy chủ.
        let minutes = set.and_then(|value| value.as_i64()).map(|minutes| minutes.clamp(5, 525_600));
        Ok(minutes.map_or(server, |minutes| server.min(Duration::from_mins(minutes))))
    }

    /// Hạn tuyệt đối của phiên ở khách `tenant`: ngắn hơn giữa `server` và `auth.session_max_days`.
    pub(crate) async fn session_max(
        &self,
        tenant: &TenantContext,
        server: Duration,
    ) -> Result<Duration, Error> {
        self.days_at_most(tenant, &settings::SESSION_MAX_DAYS, server).await
    }

    /// Ngắn hơn giữa `server` và số ngày khách đặt ở cài đặt `setting` (chỉ siết, không nới).
    async fn days_at_most(
        &self,
        tenant: &TenantContext,
        setting: &autoxide_kernel::unstable::tenancy::OrgSetting,
        server: Duration,
    ) -> Result<Duration, Error> {
        let set = settings::value(self.orgs.as_ref(), tenant, setting).await?;
        // Kẹp vào 1..=365 dù giá trị lưu đi đường khác (chuyển dữ liệu) không qua kiểm lúc ghi: nhân không tràn.
        let days = set
            .and_then(|value| value.as_i64())
            .filter(|days| *days >= 1)
            .map(|days| days.min(365));
        Ok(days.map_or(server, |days| server.min(Duration::from_days(days))))
    }

    /// Khách `tenant` chỉ cho `user` đăng nhập qua OIDC (`auth.sso_only`): nhân sự là người, không phải tài khoản khẩn
    /// cấp. Đọc lỗi thì lỗi (chính sách chỉ siết: không đọc được thì không mở phiên).
    pub(crate) async fn sso_only_for(
        &self,
        tenant: &TenantContext,
        user: &crate::api::User,
    ) -> Result<bool, Error> {
        if user.realm != autoxide_kernel::access::Realm::Staff || user.service_account {
            return Ok(false);
        }
        if !self.sso_only(tenant).await? {
            return Ok(false);
        }
        Ok(!crate::role::emergency::is_emergency(tenant, user.id).await?)
    }

    /// Khách `tenant` bật `auth.sso_only` (nhân sự mới chưa thể là tài khoản khẩn cấp: luật áp thẳng).
    pub(crate) async fn sso_only(&self, tenant: &TenantContext) -> Result<bool, Error> {
        let set = settings::value(self.orgs.as_ref(), tenant, &settings::SSO_ONLY).await?;
        Ok(set.and_then(|value| value.as_bool()) == Some(true))
    }

    /// Tên trong app xác thực ở khách `tenant`: `auth.totp_issuer`, không thì `server`.
    pub(crate) async fn totp_issuer(
        &self,
        tenant: &TenantContext,
        server: &str,
    ) -> Result<String, Error> {
        let set = settings::value(self.orgs.as_ref(), tenant, &settings::TOTP_ISSUER).await?;
        let name = set.as_ref().and_then(|value| value.as_str()).map(str::trim);
        Ok(match name {
            Some(name) if !name.is_empty() && !name.contains(':') => name.to_owned(),
            _ => server.to_owned(),
        })
    }
}
