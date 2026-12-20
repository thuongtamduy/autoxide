//! Chế độ vào hỗ trợ của một khách: `disabled` / `per_request` (mặc định) / `standing`.
//!
//! Lưu ở bảng riêng `auth_support_policy` trong database của khách, không ở cài đặt theo khách của kernel: đường cài
//! đặt chung (`PUT /kernel/settings/…`, cả `…/kernel/tenants/{id}/settings…` của nhân sự nền tảng) không đòi chủ
//! khách — nhân sự nền tảng không được tự mở cửa vào khách bằng cách đổi chế độ hộ khách.

use autoxide_kernel::access::{AccessPath, Principal};
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::SupportService;
use crate::events;
use crate::permissions::SUPPORT_ACCESS_MANAGE;

/// Dòng chế độ của một khách (`auth_support_policy`), một dòng mỗi khách.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_support_policy", scope = tenant)]
pub(crate) struct SupportPolicyRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    /// `disabled`, `per_request` hay `standing`.
    pub mode: String,
    pub updated_by: Option<Uuid>,
    pub updated_at: Timestamp,
}

/// Nhân sự nền tảng vào khách bằng lần cấp `support` thế nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Không vào được (chỉ `legal_request`).
    Disabled,
    /// Chỉ qua yêu cầu vào được khách duyệt.
    PerRequest,
    /// Cấp thẳng có thời hạn; yêu cầu vào vẫn dùng được.
    Standing,
}

impl Mode {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Mode::Disabled => "disabled",
            Mode::PerRequest => "per_request",
            Mode::Standing => "standing",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Mode> {
        match raw {
            "disabled" => Some(Mode::Disabled),
            "per_request" => Some(Mode::PerRequest),
            "standing" => Some(Mode::Standing),
            _ => None,
        }
    }
}

/// Chế độ đang áp dụng, kèm ai đổi lần cuối.
#[derive(Debug, Clone)]
pub(crate) struct Policy {
    pub mode: Mode,
    pub updated_by: Option<Uuid>,
    pub updated_at: Option<Timestamp>,
}

impl Policy {
    /// Lần cấp `grant` còn dùng được dưới chế độ này: `legal_request` luôn được; `support` khi chế độ khác `disabled`,
    /// ở `per_request` chỉ lần sinh từ yêu cầu khách đã duyệt, và chỉ lần bắt đầu từ lần đổi chế độ gần nhất trở đi
    /// — lần cấp thẳng cũ (cả lần cấp trước khi có chế độ) hay lần lọt lại khi khách tắt rồi bật không sống lại.
    pub(crate) fn admits(&self, grant: &super::SupportGrant) -> bool {
        if grant.basis == super::LEGAL_REQUEST {
            return true;
        }
        match self.mode {
            Mode::Disabled => false,
            Mode::PerRequest if grant.request_id.is_none() => false,
            Mode::PerRequest | Mode::Standing => {
                self.updated_at.is_none_or(|changed| grant.starts_at >= changed)
            }
        }
    }
}

impl SupportService {
    /// Chế độ của khách `target`; chưa đặt: `per_request`. Dòng mang giá trị lạ (bản sau thêm chế độ) đọc là
    /// `disabled` — chặt nhất, không bao giờ mở rộng hơn khách đã chọn.
    pub(crate) async fn policy(&self, target: &TenantContext) -> Result<Policy, Error> {
        let row = target.db().read_latest().find::<SupportPolicyRow>().one().await?;
        Ok(match row {
            None => Policy { mode: Mode::PerRequest, updated_by: None, updated_at: None },
            Some(row) => Policy {
                mode: Mode::parse(&row.mode).unwrap_or(Mode::Disabled),
                updated_by: row.updated_by,
                updated_at: Some(row.updated_at),
            },
        })
    }

    pub(crate) async fn mode(&self, target: &TenantContext) -> Result<Mode, Error> {
        Ok(self.policy(target).await?.mode)
    }

    /// Chủ khách đổi chế độ: `auth.support_access.manage` ở nút gốc, bằng phiên đăng nhập của chính người trong khách
    /// (không qua lần cấp hỗ trợ, uỷ quyền hay "vào khách" của nhân sự nền tảng), vừa xác nhận lại danh tính.
    /// Sang `disabled`: thu hồi ngay mọi lần cấp `support` còn hạn và huỷ yêu cầu vào đang chờ của khách.
    pub(crate) async fn set_mode(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        raw: &str,
    ) -> Result<Policy, Error> {
        principal.require_at_root(&SUPPORT_ACCESS_MANAGE)?;
        if principal.access() != AccessPath::Direct
            || principal.operator_from().is_some()
            || !principal.is_session()
        {
            return Err(Error::forbidden(
                "auth.support_owner_only",
                "Only a person of this tenant, signed in themselves, can change how platform staff \
                 may enter it.",
            ));
        }
        principal.require_fresh(&SUPPORT_ACCESS_MANAGE)?;
        let Some(mode) = Mode::parse(raw.trim()) else {
            return Err(Error::validation(vec![FieldError::new(
                "mode",
                "invalid",
                "must be `disabled`, `per_request` or `standing`",
            )]));
        };
        // Hai người đặt chế độ lần đầu cùng lúc: một bên vấp unique index của `tenant_id`; thử lại thì thấy dòng.
        let policy = match self.write_mode(tenant, principal, mode).await {
            Err(_) => self.write_mode(tenant, principal, mode).await?,
            Ok(policy) => policy,
        };
        if mode == Mode::Disabled {
            // Chế độ đã commit nên `enter` và `decided` từ chối ngay; phần này thu hồi lần cấp, huỷ yêu cầu ở database
            // nền tảng rồi rút việc chờ duyệt ở khách. Đặt lại `disabled` chạy lại nó (không hại): transaction nền tảng
            // lỡ lỗi thì được làm nốt; bước rút việc chờ duyệt lỡ lỗi thì không (yêu cầu đã huỷ): việc chờ duyệt sót lại
            // không cấp được gì (xem `close_all_support`) và tự hết hạn theo `expires_at` của nó.
            self.close_all_support(tenant, principal).await?;
        }
        Ok(policy)
    }

    async fn write_mode(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        mode: Mode,
    ) -> Result<Policy, Error> {
        let now = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        let current = transaction.find::<SupportPolicyRow>().for_update().one().await?;
        let from = current
            .as_ref()
            .map_or(Mode::PerRequest, |row| Mode::parse(&row.mode).unwrap_or(Mode::Disabled));
        // Không đổi: giữ nguyên mốc đổi gần nhất (lần cấp đang chạy không bị cắt vì đặt lại cùng chế độ).
        if from == mode {
            transaction.rollback().await?;
            return Ok(Policy {
                mode,
                updated_by: current.as_ref().and_then(|row| row.updated_by),
                updated_at: current.as_ref().map(|row| row.updated_at),
            });
        }
        match &current {
            Some(row) => {
                transaction
                    .update::<SupportPolicyRow>()
                    .set(SupportPolicyRow::MODE, mode.as_str().to_owned())
                    .set(SupportPolicyRow::UPDATED_BY, Some(principal.user_id()))
                    .set(SupportPolicyRow::UPDATED_AT, now)
                    .filter(SupportPolicyRow::ID.eq(row.id))
                    .exec()
                    .await?;
            }
            None => {
                transaction
                    .insert(SupportPolicyRow {
                        tenant_id: TenantKey::new(tenant.id()),
                        id: Uuid::now_v7(),
                        mode: mode.as_str().to_owned(),
                        updated_by: Some(principal.user_id()),
                        updated_at: now,
                    })
                    .exec()
                    .await?;
            }
        }
        if from != mode {
            let event = events::SupportAccessModeChanged(Change::updated(
                events::SupportPolicySnapshot { mode: from.as_str().to_owned() },
                events::SupportPolicySnapshot { mode: mode.as_str().to_owned() },
            ));
            let subject = Some(format!("auth.support_policy:{}", tenant.id()));
            self.outbox
                .record(&transaction, tenant, Actor::from(principal), subject, &event)
                .await?;
        }
        transaction.commit().await?;
        tracing::info!(tenant_id = %tenant.id(), mode = mode.as_str(), "support access mode set");
        Ok(Policy { mode, updated_by: Some(principal.user_id()), updated_at: Some(now) })
    }
}
