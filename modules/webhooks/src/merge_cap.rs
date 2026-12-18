//! Gộp khách không đưa khách nhận vượt trần số endpoint của máy chủ (`AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS`).
//!
//! Gộp chuyển MỌI endpoint của khách bị gộp sang khách nhận (bảng `webhooks_endpoint` là `stay`: ở lại khi tách, đi theo
//! khi gộp). Bỏ bớt endpoint lặng lẽ thì khách mất cấu hình mà không ai biết; nên kernel hỏi module trước (kế hoạch, lúc
//! bắt đầu, và ngay trước bước chép — khách nhận vẫn tạo được endpoint giữa các lần đó) và module từ chối cả lượt với
//! số endpoint phải xoá bớt.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::tenancy::{RelocationCheck, RelocationContext, RelocationKind};

use crate::entity::EndpointRow;

/// Kiểm trần endpoint của lượt gộp; `max`: `AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS`.
pub(crate) struct MergeCap {
    pub(crate) max: i64,
}

#[autoxide_kernel::async_trait]
impl RelocationCheck for MergeCap {
    async fn refusals(&self, context: &RelocationContext) -> Result<Vec<Error>, Error> {
        // Tách: endpoint ở lại khách nguồn, khách mới bắt đầu không có endpoint nào.
        if context.kind() != RelocationKind::Merge {
            return Ok(Vec::new());
        }
        let source = TenantKey::new(context.source_tenant());
        let snapshot = context.source_snapshot().await?;
        let incoming =
            snapshot.find::<EndpointRow>().filter(EndpointRow::TENANT_ID.eq(source)).count().await;
        snapshot.finish().await?;
        let target = TenantKey::new(context.target_tenant());
        let snapshot = context.target_snapshot().await?;
        let kept =
            snapshot.find::<EndpointRow>().filter(EndpointRow::TENANT_ID.eq(target)).count().await;
        snapshot.finish().await?;
        let total = incoming? + kept?;
        if total <= self.max {
            return Ok(Vec::new());
        }
        Ok(vec![
            Error::conflict(
                "webhooks.merge_endpoint_cap",
                "After the merge the receiving tenant would keep {total} webhook endpoints, more than the {max} \
                 this server allows (`AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS`). Delete {excess} endpoints of either \
                 tenant first (paused and turned-off endpoints count too), then plan the merge again.",
            )
            .with_param("total", total)
            .with_param("max", self.max)
            .with_param("excess", total - self.max),
        ])
    }
}
