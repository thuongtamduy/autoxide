//! Hỏi lại nhà cung cấp về lượt xác thực còn `pending` (job định kỳ `compliance.kyc_reconcile`).
//!
//! Vì sao cần: callback tới TRƯỚC khi mã lượt kịp lưu (ngay sau `start`) bị từ chối 404
//! (`compliance.kyc_callback_unknown`); nhà cung cấp coi 4xx là vĩnh viễn nên không gửi lại, lượt đứng `pending`
//! mãi. Job này hỏi chủ động thay cho callback đã mất, qua đúng đường của callback
//! ([`ComplianceService::refresh_attempt`]): một logic duy nhất để áp kết quả.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{CrossTenant, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use super::Attempt;
use crate::service::ComplianceService;

pub(crate) const KYC_RECONCILE: &str = "compliance.kyc_reconcile";

/// Lý do quét mọi khách (khai ở `Manifest::cross_tenant`): lịch của job là của cả database, mà lượt `pending` nằm ở
/// bảng của từng khách; job chỉ ĐỌC khoá (khách, lượt) ở bước quét rồi làm việc từng khách qua `tenant.db()`.
pub(crate) const PENDING_ATTEMPTS: CrossTenant = CrossTenant::new(
    "compliance.kyc_pending_attempts",
    "find identity verification attempts still pending in every tenant, then ask the provider about each one \
     inside its own tenant",
);

/// Lượt `pending` quá chừng này mới hỏi: callback bình thường tới trước đó, khỏi hỏi thừa.
const GRACE: Duration = Duration::from_secs(10 * 60);
/// Quá chừng này thì thôi hỏi: phiên ở nhà cung cấp đã hết hạn từ lâu, hỏi nữa chỉ tốn lượt gọi.
const GIVE_UP: Duration = Duration::from_secs(3 * 24 * 3600);
/// Số lượt hỏi tối đa mỗi lần chạy; phần còn lại để lần sau (lịch chạy 10 phút một lần).
const PER_RUN: u64 = 200;

impl ComplianceService {
    /// Hỏi lại mọi lượt `pending` đủ cũ (và chưa quá cũ) của nhà cung cấp đang cấu hình. Lượt nào hỏi lỗi thì ghi
    /// log và để lần sau — một lượt hỏng không chặn các lượt khác. Trả số lượt đã hỏi.
    pub(crate) async fn reconcile_pending(&self, job: &JobContext) -> Result<u64, Error> {
        let Some(verifier) = self.verifier.clone() else {
            return Ok(0);
        };
        let provider = verifier.provider();
        let now = Timestamp::now();
        let every = job.sweep_all_tenants(&PENDING_ATTEMPTS)?;
        // Duyệt theo trang bằng con trỏ `created_at` (cũ trước), lọc lượt chưa có mã thật ở Rust: lượt loại đó không
        // chiếm hết trang đầu làm lượt mới hơn không bao giờ được hỏi.
        let mut due: Vec<(Uuid, Uuid, String)> = Vec::new();
        let mut cursor: Option<Timestamp> = None;
        while (due.len() as u64) < PER_RUN {
            let from = cursor.unwrap_or(now - GIVE_UP);
            let page = every
                .read()
                .find::<Attempt>()
                .filter(Attempt::STATUS.eq("pending".to_owned()))
                .filter(Attempt::PROVIDER.eq(provider.to_owned()))
                .filter(Attempt::CREATED_AT.lt(now - GRACE))
                .filter(Attempt::CREATED_AT.gt(from))
                .order_asc(Attempt::CREATED_AT)
                .limit(PER_RUN)
                .all()
                .await?;
            let full = page.len() as u64 == PER_RUN;
            cursor = page.last().map(|row| row.created_at);
            due.extend(
                page.into_iter()
                    // Mã còn là ID lượt thử: `start` chưa gọi xong nhà cung cấp (hay chết giữa chừng) — chưa có
                    // mã thật để hỏi.
                    .filter(|row| row.provider_reference != row.id.to_string())
                    .map(|row| (row.tenant_id.as_uuid(), row.id, row.provider_reference)),
            );
            if !full {
                break;
            }
        }
        due.truncate(PER_RUN as usize);
        let mut asked = 0;
        for (tenant_id, attempt, reference) in due {
            let tenant = match self.tenant(TenantId::from_uuid(tenant_id)).await {
                Ok(tenant) => tenant,
                Err(error) => {
                    tracing::warn!(%tenant_id, %attempt, %error, "KYC reconcile: tenant not opened");
                    continue;
                }
            };
            match self.refresh_attempt(&tenant, provider, &reference).await {
                Ok(()) => asked += 1,
                Err(error) => {
                    tracing::warn!(%tenant_id, %attempt, %error, "KYC reconcile: provider not asked");
                }
            }
        }
        Ok(asked)
    }
}

/// Job `compliance.kyc_reconcile` (lịch, mọi database).
pub(crate) struct ReconcileJob(pub Arc<ComplianceService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ReconcileJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.reconcile_pending(job).await.map(|_| ())
    }
}
