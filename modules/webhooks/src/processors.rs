//! Bên xử lý dữ liệu (G22 mục 5): mỗi endpoint đang bật của khách là một bên nhận event, có thể mang dữ liệu cá nhân.
//! Module không biết endpoint ở nước nào (khách tự chọn địa chỉ) nên để `country` trống; khách khai nước qua
//! `compliance` (`PUT /api/v1/compliance/processors/{key}`).

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::{DataProcessors, Processor, ProcessorService, data_kind};
use autoxide_kernel::tenancy::TenantContext;

use crate::entity::EndpointRow;

/// Bên xử lý của module `webhooks`.
pub(crate) struct WebhookProcessors;

#[autoxide_kernel::async_trait]
impl DataProcessors for WebhookProcessors {
    async fn processors(&self, tenant: &TenantContext) -> Result<Vec<Processor>, Error> {
        // Bảng endpoint của một khách nhỏ (vài chục dòng); đọc bản sao được vì chỉ để báo cáo.
        let rows = tenant
            .db()
            .read()
            .find::<EndpointRow>()
            .filter(EndpointRow::DISABLED_AT.is_null())
            .order_asc(EndpointRow::ID)
            .all()
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                // Chỉ tên máy (không đường dẫn, không query): đường dẫn hay mang token.
                let host = reqwest::Url::parse(&row.url)
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_owned))
                    .unwrap_or_else(|| "webhook endpoint".to_owned());
                Processor::new(
                    format!("webhooks.endpoint_{}", row.id.simple()),
                    host,
                    ProcessorService::Webhook,
                )
                .data([data_kind::NAME, data_kind::EMAIL, data_kind::PHONE, data_kind::FREE_TEXT])
                .subjects(["customers", "staff"])
                .purpose("Delivering events to an address the tenant chose")
            })
            .collect())
    }
}
