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
        // Lần gửi lại: từ chối (kể cả không còn cổng — `ledger.gateway_not_configured`) không chứng minh lần trước chưa
        // tới đối tác → `unknown` (kiểm độc lập #698, B1 / M1); lỗi tạm thì gửi lại tới khi bỏ cuộc → `unknown`.
        let sent = match self.gateway(Some(&found.provider)) {
            Ok(gateway) => {
                self.send_refund(tenant, &found, gateway.as_ref(), row, true).await.map(|_| ())
            }
            Err(error) => Err(error),
        };
        match sent {
            Err(error) if last_try || crate::api::refund_refused(&error) => {
                tracing::warn!(refund_id = %id, code = error.code(), "refund result unknown; check it at the partner");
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
    /// ai đó hoàn tay): mở mục `refund_conflict` (khoá riêng — mục cũ đã đóng không nuốt nó) để đối chiếu, không tự sửa
    /// sổ.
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
            crate::reconcile::REFUND_CONFLICT,
            &format!("ledger.payment:{}", row.payment_id),
            &details,
            &crate::reconcile::refund_conflict_key(row.id),
        )
        .await?;
        transaction.commit().await?;
        Ok(())
    }
}

/// Kết quả người vận hành đã kiểm ở phía đối tác cho một lượt hoàn `unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PartnerOutcome {
    /// Đối tác đã hoàn: ghi như đối tác báo hoàn xong (bút toán, `succeeded`, event `ledger.payment_refunded`).
    Refunded,
    /// Đối tác không hoàn: ghi như đối tác từ chối (`failed`, trả phần giữ chỗ, mở `refund_failed` để hoàn cách khác).
    NotRefunded,
}

impl PartnerOutcome {
    /// `partner_refunded` / `partner_not_refunded` (ô `outcome` của REST và tool MCP); giá trị khác → lỗi của ô.
    pub(crate) fn parse(raw: &str) -> Result<PartnerOutcome, Error> {
        match raw {
            "partner_refunded" => Ok(PartnerOutcome::Refunded),
            "partner_not_refunded" => Ok(PartnerOutcome::NotRefunded),
            _ => Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
                "outcome",
                "invalid",
                "must be `partner_refunded` or `partner_not_refunded`",
            )])),
        }
    }
}

/// `ledger.exception_not_unknown_refund` (409): lệnh chỉ dành cho mục `refund_unknown`.
fn not_unknown_refund() -> Error {
    Error::conflict(
        "ledger.exception_not_unknown_refund",
        "Only a `refund_unknown` item can be settled with the partner's result; resolve this item with \
         `POST /api/v1/ledger/exceptions/{id}/resolve`.",
    )
}

impl LedgerService {
    /// Người vận hành đã kiểm ở phía đối tác lượt hoàn của mục `refund_unknown` `id` và ghi kết quả `outcome` — cách giải
    /// mục khi đối tác không gửi kết quả về (vd MoMo không báo kết quả hoàn qua webhook). Cần `ledger.refunds_create` ở
    /// nút nhận tiền (như tạo lượt hoàn). Mục đã đóng → trả lại như cũ (gọi lại an toàn); REST và MCP gọi chung hàm này.
    pub(crate) async fn settle_unknown_refund(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        id: Uuid,
        outcome: &str,
        note: Option<String>,
    ) -> Result<crate::entity::exception::Model, Error> {
        use crate::entity::exception;
        // Quyền trước mọi kiểm đầu vào: người không có quyền nhận 403, không biết giá trị nào hợp lệ.
        principal.require(&crate::permissions::REFUNDS_CREATE)?;
        let outcome = PartnerOutcome::parse(outcome)?;
        if note.as_ref().is_some_and(|note| note.chars().count() > 500) {
            return Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
                "note",
                "length",
                "must be at most 500 characters long",
            )]));
        }
        let read = tenant.db().read();
        let item = exception::Entity::find_by_id(id)
            .scoped(tenant)
            .one(&read)
            .await?
            .ok_or_else(crate::reconcile::exception_not_found)?;
        if item.kind != crate::reconcile::REFUND_UNKNOWN {
            return Err(not_unknown_refund());
        }
        let details: serde_json::Value = serde_json::from_str(&item.details).unwrap_or_default();
        let payment = details["payment_id"].as_str().and_then(|raw| raw.parse::<Uuid>().ok());
        let refund = details["refund_id"].as_str().and_then(|raw| raw.parse::<Uuid>().ok());
        let (Some(payment), Some(refund)) = (payment, refund) else {
            return Err(not_unknown_refund());
        };
        // Phạm vi như tạo lượt hoàn: permission ở nút nhận tiền của thanh toán.
        self.payment_for(tenant, principal, &crate::permissions::REFUNDS_CREATE, payment).await?;
        if item.status == "open" {
            match outcome {
                PartnerOutcome::Refunded => self.complete_refund(tenant, refund).await?,
                PartnerOutcome::NotRefunded => self.fail_refund(tenant, refund).await?,
            }
            // Ghi người kiểm và ghi chú lên mục vừa đóng (đã đóng trong cùng transaction với lượt hoàn).
            let transaction = tenant.db().begin_write().await?;
            let mut update = exception::Entity::update_many()
                .col_expr(exception::Column::ResolvedBy, Some(principal.user_id()).into())
                .col_expr(exception::Column::UpdatedAt, now().into())
                .filter(exception::Column::Id.eq(id))
                .filter(exception::Column::Status.ne("open"))
                .scoped(tenant);
            if let Some(note) = &note {
                update = update.col_expr(exception::Column::Note, Some(note.clone()).into());
            }
            update.exec(&transaction).await?;
            transaction.commit().await?;
        }
        let transaction = tenant.db().begin_write().await?;
        let saved = exception::Entity::find_by_id(id).scoped(tenant).one(&transaction).await?;
        transaction.rollback().await?;
        saved.ok_or_else(crate::reconcile::exception_not_found)
    }
}

/// Job `ledger.retry_refunds` (mỗi phút, mọi database).
pub(crate) struct RetryRefundsJob(pub Arc<LedgerService>);

#[autoxide_kernel::async_trait]
impl JobHandler for RetryRefundsJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.retry_refunds(&job.database).await.map(|_| ())
    }
}
