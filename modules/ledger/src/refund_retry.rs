//! Lượt hoàn mà đối tác chưa trả lời (D-20261130-unclaimed-payments, kiểm độc lập #698 N1 và vòng 3).
//!
//! - Lịch `ledger.retry_refunds`: lượt hoàn đã giữ chỗ (`pending`) mà đối tác chưa nhận (lỗi tạm: 409 / 429 / 5xx, chưa
//!   có `provider_ref`) được gửi lại, không chờ bên gọi gửi lại — bên gọi có thể không bao giờ gửi lại. Đối tác chống trùng
//!   theo id lượt hoàn (`RefundIntent`).
//! - Kết quả mơ hồ — đối tác có thể đã nhận lệnh mà phản hồi bị mất (`*.refund_already_sent`, hay vẫn lỗi tạm sau
//!   [`GIVE_UP_AFTER`]): lượt hoàn thành `unknown`, **giữ** phần giữ chỗ (không lượt hoàn nào khác đi qua được phần đó),
//!   mở mục `refund_unknown` bảo người vận hành kiểm ở phía đối tác — không bao giờ mời hoàn tay khi chưa rõ (hoàn tay
//!   lúc đối tác đã hoàn là hoàn hai lần). Chỉ đối tác từ chối dứt khoát mới trả phần giữ chỗ và mở `refund_failed`.
//! - Đối tác báo kết quả sau đó (webhook) thì lượt `unknown` được ghi nhận như `pending`, mục tự đóng; báo "đã hoàn" cho
//!   lượt đã ghi hỏng thì mở mục để đối chiếu, không im lặng.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{ScopeExt, TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set};
use serde_json::json;
use uuid::Uuid;

use crate::entity::refund;
use crate::service::{LedgerService, money, now};

/// Tên job và lịch.
pub(crate) const RETRY_REFUNDS: &str = "ledger.retry_refunds";

/// Lượt hoàn đứng yên lâu hơn ngần này (kể từ lần gửi gần nhất) mới gửi lại.
pub(crate) const STALE_AFTER: Duration = Duration::from_mins(1);

/// Lượt hoàn tạo quá ngần này mà đối tác vẫn chưa nhận: gửi lần cuối, vẫn lỗi tạm thì `unknown`.
const GIVE_UP_AFTER: Duration = Duration::from_hours(6);

impl LedgerService {
    /// Lượt hoàn `pending` chưa có mã của đối tác, đứng yên quá [`STALE_AFTER`], trên `database`: gửi lại. Trả số lượt
    /// đã nhận việc.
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
            let Some(row) = Self::claim_refund(&tenant, id, stale).await? else {
                continue;
            };
            done += 1;
            match self.retry_refund(&tenant, row).await {
                Ok(()) => {}
                Err(error) if crate::api::refund_refused(&error) => {
                    tracing::warn!(tenant_id = %tenant.id(), refund_id = %id, code = error.code(), "refund refused by the partner; refund_failed opened");
                }
                Err(error) => {
                    tracing::warn!(tenant_id = %tenant.id(), refund_id = %id, code = error.code(), "refund not taken by the partner yet; sent again later");
                }
            }
        }
        Ok(done)
    }

    /// Nhận việc gửi lại lượt hoàn `id` bằng một câu cập nhật có điều kiện (`updated_at` còn trước `stale`): mỗi lượt
    /// đứng yên chỉ một bên nhận được, kể cả hai lượt chạy lịch cùng lúc, trên cả hai database. Trả lượt hoàn khi nhận
    /// được.
    pub(crate) async fn claim_refund(
        tenant: &TenantContext,
        id: Uuid,
        stale: Timestamp,
    ) -> Result<Option<refund::Model>, Error> {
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
        Ok(row.filter(|_| claimed == 1))
    }

    /// Gửi lại lượt hoàn đã nhận việc `row`. Quá [`GIVE_UP_AFTER`]: lần gửi cuối; vẫn lỗi tạm thì `unknown` (đối tác có
    /// thể đã nhận một lần gửi trước), không bao giờ trả phần giữ chỗ khi chưa rõ.
    async fn retry_refund(&self, tenant: &TenantContext, row: refund::Model) -> Result<(), Error> {
        let id = row.id;
        let last_try = row.created_at < Timestamp::now() - GIVE_UP_AFTER;
        let read = tenant.db().read();
        let found = Self::find_payment(&read, tenant, row.payment_id)
            .await?
            .ok_or_else(crate::payments::payment_not_found)?;
        let sent = match self.gateway(Some(&found.provider)) {
            Ok(gateway) => {
                self.send_refund(tenant, &found, gateway.as_ref(), row).await.map(|_| ())
            }
            Err(error) => Err(error),
        };
        match sent {
            Err(error) if last_try && !crate::api::refund_refused(&error) => {
                tracing::warn!(refund_id = %id, code = error.code(), "refund result unknown after retries; check it at the partner");
                self.mark_refund_unknown(tenant, id, error.code()).await
            }
            other => other,
        }
    }

    /// Lượt hoàn `id` (còn `pending`) thành `unknown`: giữ phần giữ chỗ, mở mục `refund_unknown` (mã lỗi cuối `code`, id
    /// lượt hoàn) bảo người vận hành kiểm ở phía đối tác. Trong một transaction ngắn; gọi lại vô hại.
    pub(crate) async fn mark_refund_unknown(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        code: &str,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let Some(row) = autoxide_kernel::rows::lock_one(
            &transaction,
            refund::Entity::find_by_id(id).scoped(tenant),
        )
        .await?
        else {
            transaction.rollback().await?;
            return Ok(());
        };
        if row.status != "pending" {
            transaction.rollback().await?;
            return Ok(());
        }
        let details = json!({
            "payment_id": row.payment_id, "refund_id": row.id, "reference": row.reference,
            "amount": money(row.amount_minor, &row.amount_currency)?, "reason": row.reason, "code": code,
            "action": "check this refund at the partner before refunding anything by hand",
        });
        let payment = row.payment_id;
        let mut active: refund::ActiveModel = row.into();
        active.status = Set("unknown".to_owned());
        active.updated_at = Set(now());
        // Lọc khách cả khi cập nhật theo khoá chính (chốt chặn lúc chạy của handle, D-20261128-tenant-runtime-guard).
        refund::Entity::update(active).validate()?.scoped(tenant).exec(&transaction).await?;
        crate::reconcile::insert_exception(
            &transaction,
            tenant,
            &self.outbox,
            crate::reconcile::REFUND_UNKNOWN,
            &format!("ledger.payment:{payment}"),
            &details,
            &crate::reconcile::refund_unknown_key(id),
        )
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Đối tác báo đã hoàn lượt `row` mà `ledger` đã ghi hỏng (phần giữ chỗ đã trả, mục `refund_failed` có thể đã khiến
    /// ai đó hoàn tay): mở mục `refund_unknown` để đối chiếu, không tự sửa sổ.
    pub(crate) async fn report_refund_conflict(
        &self,
        tenant: &TenantContext,
        row: &refund::Model,
    ) -> Result<(), Error> {
        let details = json!({
            "payment_id": row.payment_id, "refund_id": row.id, "reference": row.reference,
            "amount": money(row.amount_minor, &row.amount_currency)?,
            "action": "the partner reports this refund succeeded although it was recorded as failed: check whether \
                       the buyer was also refunded by hand",
        });
        let transaction = tenant.db().begin_write().await?;
        crate::reconcile::insert_exception(
            &transaction,
            tenant,
            &self.outbox,
            crate::reconcile::REFUND_UNKNOWN,
            &format!("ledger.payment:{}", row.payment_id),
            &details,
            &crate::reconcile::refund_unknown_key(row.id),
        )
        .await?;
        transaction.commit().await?;
        Ok(())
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
