//! Gộp khách không đưa khách nhận vượt trần số endpoint của máy chủ (`AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS`) hay hạn mức
//! `webhooks.endpoints` trong gói của khách nhận.
//!
//! Gộp chuyển MỌI endpoint của khách bị gộp sang khách nhận (bảng `webhooks_endpoint` là `stay`: ở lại khi tách, đi theo
//! khi gộp). Bỏ bớt endpoint lặng lẽ thì khách mất cấu hình mà không ai biết; nên kernel hỏi module trước (kế hoạch, lúc
//! bắt đầu, và cuối bước đóng băng — khách nhận vẫn tạo được endpoint giữa các lần đó) và module từ chối cả lượt với
//! số endpoint phải xoá bớt. Module tắt (chế độ nghỉ) đăng ký cùng check trong `dormant`: endpoint của nó vẫn đi theo
//! khi gộp, nên trần vẫn giữ; kernel chỉ hỏi khi database của khách bị gộp có bảng của webhooks.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::tenancy::{
    Narrowed, NarrowedValue, RelocationCheck, RelocationContext, RelocationKind,
};
use uuid::Uuid;

use crate::endpoint_limit::ENDPOINTS_LIMIT;
use crate::entity::EndpointRow;

/// Kiểm trần endpoint của lượt gộp: `max` là `AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS`; hạn mức gói `webhooks.endpoints` của
/// khách nhận đọc qua `entitlements` (khách không có gói / không đặt mức: không giới hạn).
pub(crate) struct MergeCap {
    pub(crate) max: i64,
    pub(crate) entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
}

#[autoxide_kernel::async_trait]
impl RelocationCheck for MergeCap {
    fn applies(&self, kind: RelocationKind) -> bool {
        // Tách: endpoint ở lại khách nguồn, khách mới bắt đầu không có endpoint nào.
        kind == RelocationKind::Merge
    }

    async fn refusals(&self, context: &RelocationContext) -> Result<Vec<Error>, Error> {
        if !self.applies(context.kind()) {
            return Ok(Vec::new());
        }
        let source = TenantKey::new(context.source_tenant());
        let snapshot = context.source_snapshot().await?;
        let incoming =
            snapshot.find::<EndpointRow>().filter(EndpointRow::TENANT_ID.eq(source)).count().await;
        snapshot.finish().await?;
        let incoming = incoming?;
        // Khách bị gộp không mang endpoint nào: lượt gộp không làm khách nhận nhiều hơn, kể cả khi nó đã vượt mức (trần
        // vừa hạ xuống, gói vừa đổi) — không chặn.
        if incoming == 0 {
            return Ok(Vec::new());
        }
        // Module đang nghỉ: database của khách nhận có thể chưa từng có bảng của webhooks — khi đó nó không giữ endpoint
        // nào (kernel dựng bảng ở đó trước khi chép).
        let kept = if context.target_has_module("webhooks").await? {
            let target = TenantKey::new(context.target_tenant());
            let snapshot = context.target_snapshot().await?;
            let kept = snapshot
                .find::<EndpointRow>()
                .filter(EndpointRow::TENANT_ID.eq(target))
                .count()
                .await;
            snapshot.finish().await?;
            kept?
        } else {
            0
        };
        let total = incoming + kept;
        let mut refusals = Vec::new();
        if total > self.max {
            refusals.push(
                Error::conflict(
                    "webhooks.merge_endpoint_cap",
                    "After the merge the receiving tenant would keep {total} webhook endpoints, more than the \
                     {max} this server allows (`AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS`). Delete {excess} endpoints of \
                     either tenant first (paused and turned-off endpoints count too), then plan the merge again.",
                )
                .with_param("total", total)
                .with_param("max", self.max)
                .with_param("excess", total - self.max),
            );
        }
        let plan = self.entitlements.snapshot(context.target_tenant()).await?;
        if let Some(max) = plan.limit(ENDPOINTS_LIMIT.key())
            && total > max
        {
            refusals.push(
                Error::conflict(
                    "webhooks.merge_endpoint_limit",
                    "After the merge the receiving tenant would keep {total} webhook endpoints, more than the \
                     {max} its plan allows (limit `webhooks.endpoints`). Delete {excess} endpoints of either \
                     tenant first (paused and turned-off endpoints count too) or move the receiving tenant to a \
                     bigger plan, then plan the merge again.",
                )
                .with_param("total", total)
                .with_param("max", max)
                .with_param("excess", total - max),
            );
        }
        Ok(refusals)
    }

    // Endpoint cả khách (`org_id` NULL) của khách bị gộp nhận event của khách đó, không phải của khách nhận: sang thành
    // endpoint của nhánh mới (nút gốc cũ), như tên miền không gắn nút. Bản chụp quyền của chủ mang ID khách bị gộp nên
    // endpoint nào cũng tự tạm dừng ở event đầu (`scope::Owners`) tới khi có người của khách nhận nhận lại nó: giữ vậy,
    // không sửa bản chụp — người trả lời cho nơi nhận event phải là người khách nhận đã trao quyền.
    async fn narrow(&self, context: &RelocationContext) -> Result<Narrowed, Error> {
        if !self.applies(context.kind()) {
            return Ok(Narrowed::new());
        }
        let endpoints = context
            .source_latest()
            .find::<EndpointRow>()
            .select((EndpointRow::ID, EndpointRow::ORG_ID))
            .all()
            .await?;
        if endpoints.is_empty() {
            return Ok(Narrowed::new());
        }
        let whole_tenant: Vec<Uuid> =
            endpoints.iter().filter(|(_, org)| org.is_none()).map(|(id, _)| *id).collect();
        let root = Some(context.merged_root().as_uuid());
        let at_root = endpoints.iter().filter(|(_, org)| *org == root).count();
        let branch = NarrowedValue::Uuid(context.merged_root().as_uuid());
        let message = format!(
            "{} webhook endpoint(s) come; {} of them watched the whole merged tenant and now watch its branch. All of \
             them pause at the next event, until someone of the receiving tenant who can manage webhooks in the unit \
             turns each one on again.",
            endpoints.len(),
            whole_tenant.len() + at_root
        );
        Ok(Narrowed::new()
            .warn("webhooks_endpoint", "webhooks.merge_endpoints_narrowed", message)
            .write("webhooks_endpoint", "org_id", branch, whole_tenant))
    }
}
