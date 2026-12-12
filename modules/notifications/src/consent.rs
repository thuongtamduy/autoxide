//! Loại tin cần đồng ý (`NotificationKind::requires_consent`): hỏi module `privacy` qua trait
//! `autoxide_privacy::api::Consents`, không đọc bảng của nó.
//!
//! Kiểm hai lần: lúc ghi tin (không xếp hàng tin chắc chắn không được gửi) và ngay trước khi gửi từng tin (người nhận
//! có thể rút đồng ý trong lúc tin chờ: giờ yên lặng, gom tin, thử lại). `has_consent` đọc bản vừa commit, không đọc bản
//! sao trễ, nên rút đồng ý có hiệu lực ngay.
//!
//! Mặc định an toàn — không gửi (`skipped`, lý do `no_consent`) khi:
//! - người nhận chưa đồng ý, đã rút, mục đích tắt hay thông báo đã thay (quy tắc của `privacy`);
//! - khách chưa khai mục đích đó (`privacy.purpose_not_found`): chưa từng xin được đồng ý thì không có đồng ý;
//! - người nhận là địa chỉ email / số điện thoại thô: không có tài khoản giữ sổ đồng ý, không kiểm chứng được;
//! - máy chủ không chạy module `privacy`: không có sổ đồng ý thì không chứng minh được đồng ý.
//!
//! Căn cứ: `docs/DECISIONS.md`, mục `notifications`.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::api::{Channel, NotificationKind};
use crate::entity::Message;
use crate::service::NotificationsService;

/// Mã lỗi của `privacy` khi khách chưa khai mục đích.
pub(crate) const PURPOSE_NOT_FOUND: &str = "privacy.purpose_not_found";

impl NotificationsService {
    /// `true` khi được gửi tin loại `kind` tới `user` (`None`: địa chỉ thô) NGAY BÂY GIỜ về mặt đồng ý. Loại không cần
    /// đồng ý luôn `true`. Lỗi tạm thời của `privacy` (database) trả lỗi để bên gọi thử lại, không đoán.
    pub(crate) async fn consent_allows(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        user: Option<Uuid>,
    ) -> Result<bool, Error> {
        let Some(purpose) = kind.consent else {
            return Ok(true);
        };
        let Some(user) = user else {
            return Ok(false);
        };
        // `Later`: `privacy` đăng ký sau `notifications`; ô được điền khi mọi module đã khởi động.
        let Some(consents) = self.consents.get()? else {
            tracing::warn!(
                kind = kind.key(),
                purpose,
                "notification needs consent but the privacy module is not running; skipped"
            );
            return Ok(false);
        };
        match consents.has_consent(tenant, user, purpose).await {
            Ok(allowed) => Ok(allowed),
            Err(error) if error.code() == PURPOSE_NOT_FOUND => {
                tracing::warn!(
                    kind = kind.key(),
                    purpose,
                    "notification needs consent to a purpose this tenant has not declared; skipped"
                );
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    /// Loại tin cần đồng ý trong các email đang gom của `user` mà đồng ý của người đó không còn tính: mail tổng hợp bỏ
    /// chúng (`no_consent`). Hỏi `privacy` NGOÀI transaction ghi của mail tổng hợp.
    pub(crate) async fn kinds_without_consent(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<Vec<String>, Error> {
        let rows = tenant
            .db()
            .read_latest()
            .find::<Message>()
            .filter(Message::USER_ID.eq(Some(user)))
            .filter(Message::STATUS.eq("batched".to_owned()))
            .filter(Message::CHANNEL.eq(Channel::Email.as_str().to_owned()))
            .all()
            .await?;
        let mut keys: Vec<String> = rows.into_iter().map(|row| row.kind).collect();
        keys.sort();
        keys.dedup();
        let mut blocked = Vec::new();
        for key in keys {
            if let Some(kind) = self.kinds.get(&key)
                && !self.consent_allows(tenant, &kind, Some(user)).await?
            {
                blocked.push(key);
            }
        }
        Ok(blocked)
    }
}
