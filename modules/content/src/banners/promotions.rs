//! Banner trỏ tới chương trình khuyến mại tự vào lưu trữ khi chương trình kết thúc hay bị huỷ:
//! quảng cáo không được hứa ưu đãi đã hết (Luật Bảo vệ quyền lợi người tiêu dùng 19/2023/QH15, Luật
//! Quảng cáo 16/2012/QH13 — cần đối chiếu văn bản gốc).
//!
//! Nghe `promotions.promotion_ended` / `promotions.promotion_cancelled` bằng `Subscription::optional`
//! (app có thể không cài `promotions`); chỉ dùng chủ thể của event, không đọc bảng của `promotions`.
//! Nhận lại event không đổi gì thêm: chỉ banner chưa lưu trữ bị đổi. Đọc công khai cũng tự bỏ
//! banner có đích không còn công khai, nên banner vẫn ẩn kể cả trước khi event tới.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler, Subscription};

use crate::entity::banner::BannerRow;
use crate::events::{self, BannerArchived, BannerArchivedStatus, BannerStatus};
use crate::service::{ContentService, now};

/// Loại đối tượng chương trình khuyến mại trong sổ đối tượng.
pub(crate) const PROMOTION: &str = "promotions.promotion";
pub(crate) const PROMOTION_ENDED: &str = "promotions.promotion_ended";
pub(crate) const PROMOTION_CANCELLED: &str = "promotions.promotion_cancelled";

pub(crate) fn subscriptions(service: &Arc<ContentService>) -> Vec<Subscription> {
    let handler = Arc::new(Ended(service.clone()));
    vec![
        Subscription::optional(PROMOTION_ENDED, handler.clone()),
        Subscription::optional(PROMOTION_CANCELLED, handler),
    ]
}

pub(crate) struct Ended(pub Arc<ContentService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Ended {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(id) = event
            .subject
            .as_deref()
            .and_then(|subject| subject.strip_prefix(PROMOTION))
            .and_then(|rest| rest.strip_prefix(':'))
            .filter(|id| !id.is_empty())
        else {
            return Ok(());
        };
        self.0.archive_linked(&event.tenant, PROMOTION, id).await
    }
}

impl ContentService {
    /// Lưu trữ mọi banner chưa lưu trữ có link tới đối tượng `kind:id`.
    pub(crate) async fn archive_linked(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        kind: &str,
        id: &str,
    ) -> Result<(), Error> {
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        let rows = transaction
            .find::<BannerRow>()
            .filter(BannerRow::LINK_KIND.eq(kind.to_owned()))
            .filter(BannerRow::LINK_ID.eq(Some(id.to_owned())))
            .filter(BannerRow::STATUS.ne("archived".to_owned()))
            .all()
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let ids: Vec<uuid::Uuid> = rows.iter().map(|row| row.id).collect();
        transaction
            .update::<BannerRow>()
            .set(BannerRow::STATUS, "archived".to_owned())
            .set(BannerRow::UPDATED_AT, at)
            .filter(BannerRow::ID.is_in(ids))
            .exec()
            .await?;
        for row in &rows {
            let event = events::BannerChanged::Archived(BannerArchived {
                before: BannerStatus { org_id: row.org_id, status: row.status.clone() },
                after: BannerArchivedStatus {
                    org_id: row.org_id,
                    status: "archived".to_owned(),
                    reason: "link_target_ended",
                },
            });
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::system(),
                    events::subject("banner", row.id),
                    &event,
                )
                .await?;
        }
        transaction.commit().await?;
        tracing::info!(banners = rows.len(), kind, "banners archived: their link target ended");
        Ok(())
    }
}
