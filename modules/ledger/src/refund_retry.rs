//! Lịch `ledger.retry_refunds` (D-20261130-unclaimed-payments, kiểm độc lập #698 N1): lượt hoàn đã giữ chỗ (`pending`)
//! mà đối tác chưa nhận (lỗi tạm: 409 / 429 / 5xx, chưa có `provider_ref`) được gửi lại, không chờ bên gọi gửi lại —
//! bên gọi có thể không bao giờ gửi lại (event đã xong, người bấm đã đi). Đối tác chống trùng theo id lượt hoàn
//! (`RefundIntent`). Quá [`GIVE_UP_AFTER`] vẫn chưa gửi được: lượt `failed`, trả phần giữ chỗ, mở mục `refund_failed`
//! cho người vận hành hoàn tay.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{ScopeExt, TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use jiff::SignedDuration;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use uuid::Uuid;

use crate::entity::refund;
use crate::service::{LedgerService, now};

/// Tên job và lịch.
pub(crate) const RETRY_REFUNDS: &str = "ledger.retry_refunds";

/// Lượt hoàn đứng yên lâu hơn ngần này (kể từ lần gửi gần nhất) mới gửi lại.
const STALE_AFTER: SignedDuration = SignedDuration::from_mins(1);

/// Lượt hoàn tạo quá ngần này mà đối tác vẫn chưa nhận: thôi gửi, mở `refund_failed`.
const GIVE_UP_AFTER: SignedDuration = SignedDuration::from_hours(6);

impl LedgerService {
    /// Lượt hoàn `pending` chưa có mã của đối tác, đứng yên quá [`STALE_AFTER`], trên `database`: gửi lại (hay thôi, khi
    /// quá [`GIVE_UP_AFTER`]). Trả số lượt đã xử lý.
    pub(crate) async fn retry_refunds(
        &self,
        database: &autoxide_kernel::database::Database,
    ) -> Result<u64, Error> {
        let stale = Timestamp::now() - STALE_AFTER;
        // tenant-scope: lịch quét lượt hoàn treo của mọi khách trên database này, rồi xử lý từng lượt trong ngữ cảnh
        // của đúng khách đó.
        let due: Vec<(Uuid, Uuid)> = refund::Entity::find()
            .select_only()
            .column(refund::Column::TenantId)
            .column(refund::Column::Id)
            .filter(refund::Column::Status.eq("pending"))
            .filter(refund::Column::ProviderRef.is_null())
            .filter(refund::Column::UpdatedAt.lt(stale))
            .limit(200)
            .into_tuple()
            .all(database.read())
            .await?;
        let mut done = 0;
        for (tenant, id) in due {
            let tenant = self.databases.tenant(TenantId::from_uuid(tenant)).await?;
            match self.retry_refund(&tenant, id, stale).await {
                Ok(()) => done += 1,
                Err(error) => {
                    tracing::warn!(tenant_id = %tenant.id(), refund_id = %id, code = error.code(), "refund not resent yet");
                }
            }
        }
        Ok(done)
    }

    /// Gửi lại lượt hoàn `id`. Nhận việc bằng một câu cập nhật có điều kiện (`updated_at` còn cũ): hai lượt chạy lịch
    /// cùng lúc chỉ một lượt gửi, trên cả hai database.
    async fn retry_refund(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        stale: Timestamp,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let claimed = refund::Entity::update_many()
            .scoped(tenant)
            .col_expr(refund::Column::UpdatedAt, now().into())
            .filter(refund::Column::Id.eq(id))
            .filter(refund::Column::Status.eq("pending"))
            .filter(refund::Column::ProviderRef.is_null())
            .filter(refund::Column::UpdatedAt.lt(stale))
            .exec(&transaction)
            .await?
            .rows_affected;
        let row = refund::Entity::find_by_id(id).scoped(tenant).one(&transaction).await?;
        transaction.commit().await?;
        let Some(row) = row.filter(|_| claimed == 1) else {
            return Ok(());
        };
        if row.created_at < Timestamp::now() - GIVE_UP_AFTER {
            tracing::warn!(refund_id = %id, "refund still not taken by the partner; left to the reconciliation queue");
            return self.fail_refund(tenant, id).await;
        }
        let read = tenant.db().read();
        let found = Self::find_payment(&read, tenant, row.payment_id)
            .await?
            .ok_or_else(crate::payments::payment_not_found)?;
        let gateway = self.gateway(Some(&found.provider))?;
        self.send_refund(tenant, &found, gateway.as_ref(), row).await.map(|_| ())
    }
}

/// Job `ledger.retry_refunds` (mỗi phút, mọi database).
pub(crate) struct RetryRefundsJob(pub Arc<LedgerService>);

#[async_trait::async_trait]
impl JobHandler for RetryRefundsJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.retry_refunds(&job.database).await.map(|_| ())
    }
}
