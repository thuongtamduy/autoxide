//! Hạn mức số endpoint webhook của một khách (`webhooks.endpoints`), theo gói của khách.
//!
//! Cơ chế giống hạn mức số nhân sự của `auth`: GIỮ chỗ trước (ngoài transaction ghi — SQLite chỉ có một
//! writer), ghi endpoint, rồi XÁC NHẬN chỗ; ghi hỏng thì trả chỗ; xoá endpoint thì trả chỗ. Mọi endpoint đều tính,
//! kể cả endpoint đang tắt hay tạm dừng (chúng vẫn nằm trong database và có thể bật lại). Việc giữ chỗ nguyên tử
//! nằm ở sổ của kernel nên hai lần tạo đồng thời không vượt trần. Khách không có gói (hay không đặt mức cho khóa
//! này) thì không bị giới hạn — đúng quy ước chung của `plans`.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::entitlement::{Limit, UsageCounter};
use uuid::Uuid;

use crate::entity::EndpointRow;
use crate::service::WebhookService;

/// Hạn mức số endpoint của một khách: mọi endpoint ở mọi nút, đang nhận hay đang tắt.
pub(crate) const ENDPOINTS_LIMIT: Limit = Limit::count(
    "webhooks.endpoints",
    "Webhook endpoints a tenant keeps at once, at every unit; paused and turned-off endpoints count.",
);

/// Mã giữ chỗ của endpoint `id`.
fn reference(id: Uuid) -> String {
    format!("webhooks.endpoint:{id}")
}

/// Hết chỗ → lỗi của module (`webhooks.endpoint_limit_exceeded`) thay cho `limit_exceeded` chung của kernel.
fn endpoint_limit_exceeded(error: Error) -> Error {
    if error.code() != "limit_exceeded" {
        return error;
    }
    let param = |name: &str| {
        error.params().find(|(key, _)| *key == name).map(|(_, value)| value.to_owned())
    };
    Error::forbidden(
        "webhooks.endpoint_limit_exceeded",
        "The tenant already keeps {max} webhook endpoints, the most its plan allows. Delete one (paused and \
         turned-off endpoints count too) or move to a bigger plan.",
    )
    .with_param("limit", ENDPOINTS_LIMIT.key())
    .with_param("used", param("used").unwrap_or_default())
    .with_param("max", param("max").unwrap_or_default())
}

impl WebhookService {
    /// Khách còn dưới trần của máy chủ (`AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS`, áp cho mọi khách, có gói hay không): mỗi
    /// event được xét với mọi endpoint của khách, nên trần này chặn việc một event tốn. Đếm-rồi-chèn TRONG transaction
    /// ghi tạo endpoint, dưới khoá theo tên của khách (`lock_key`): Postgres (READ COMMITTED) không có khoá thì hai lần
    /// tạo đồng thời cùng đếm số cũ và cùng vượt trần; có khoá thì lần sau chờ lần trước commit rồi mới đếm, và câu
    /// đếm (bắt đầu sau khi có khoá) thấy endpoint vừa commit — đúng nhờ READ COMMITTED (mỗi câu một snapshot mới);
    /// transaction ghi mà đổi sang REPEATABLE READ thì khoá này không còn đủ. SQLite: transaction ghi vốn giữ cả
    /// database.
    pub(crate) async fn below_cap(&self, transaction: &TenantTx) -> Result<(), Error> {
        transaction.lock_key("webhooks.endpoint_cap").await?;
        let kept = transaction.find::<EndpointRow>().count().await?;
        if kept < self.max_endpoints {
            return Ok(());
        }
        Err(Error::forbidden(
            "webhooks.endpoint_cap_reached",
            "The tenant already keeps {max} webhook endpoints, the most this server allows \
             (`AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS`). Delete one (paused and turned-off endpoints count too).",
        )
        .with_param("max", self.max_endpoints))
    }

    /// Giữ chỗ cho endpoint sắp tạo `id`. Gọi TRƯỚC transaction ghi.
    pub(crate) async fn reserve_endpoint(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        self.entitlements
            .reserve(tenant.id(), &ENDPOINTS_LIMIT, 1, &reference(id))
            .await
            .map_err(endpoint_limit_exceeded)
    }

    /// Endpoint `id` đã commit: chỗ giữ thành chỗ thật. Chỗ giữ hết hạn trong lúc ghi (hay bị job đối soát trả): giữ
    /// lại rồi xác nhận; hết chỗ lúc đó thì endpoint vẫn có (đã ghi rồi), job đối soát đếm theo số endpoint thật.
    pub(crate) async fn confirm_endpoint(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let reference = reference(id);
        let confirmed = self.entitlements.confirm(tenant.id(), &ENDPOINTS_LIMIT, &reference).await;
        match confirmed {
            Err(error) if error.code() == "limit_hold_missing" => {
                match self.entitlements.reserve(tenant.id(), &ENDPOINTS_LIMIT, 1, &reference).await
                {
                    Ok(()) => {
                        self.entitlements.confirm(tenant.id(), &ENDPOINTS_LIMIT, &reference).await
                    }
                    Err(error) if error.code() == "limit_exceeded" => {
                        tracing::warn!(endpoint_id = %id, "endpoint kept beyond the endpoints limit; reconciliation settles it");
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            other => other,
        }
    }

    /// Trả chỗ của endpoint `id` (ghi hỏng hay đã xoá). Endpoint đã commit xoá rồi: lỗi trả chỗ không làm hỏng lệnh,
    /// job đối soát đếm lại theo số endpoint thật.
    pub(crate) async fn release_endpoint(&self, tenant: &TenantContext, id: Uuid) {
        if let Err(error) =
            self.entitlements.release(tenant.id(), &ENDPOINTS_LIMIT, &reference(id)).await
        {
            tracing::warn!(endpoint_id = %id, %error, "endpoint slot not released; reconciliation settles it");
        }
    }
}

/// Bộ đếm thật cho job đối soát của `plans`: số endpoint của khách.
pub(crate) struct EndpointCounter;

#[autoxide_kernel::async_trait]
impl UsageCounter for EndpointCounter {
    async fn count(&self, tenant: &TenantContext) -> Result<i64, Error> {
        // `read_latest`, không `read`: số này được GHI vào sổ của gói. Bản sao đọc trễ (chưa thấy endpoint vừa tạo)
        // đếm thiếu thì sổ bị hạ dưới số endpoint thật và khách tạo được quá trần.
        Ok(tenant.db().read_latest().find::<EndpointRow>().count().await?)
    }
}
