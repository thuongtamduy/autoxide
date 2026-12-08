//! Lượt hoàn mà đối tác chưa trả lời (kiểm độc lập #698 N1 và vòng 3).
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

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use serde_json::json;
use uuid::Uuid;

use crate::entity::{Exception, Refund as RefundRow};
use crate::payments::fresh;
use crate::service::{LedgerService, money, now};

/// Tên job và lịch.
pub(crate) const RETRY_REFUNDS: &str = "ledger.retry_refunds";

/// Lượt hoàn đứng yên lâu hơn ngần này (kể từ lần gửi gần nhất) mới gửi lại. Lớn hơn hẳn thời gian một lần gửi tệ nhất
/// của cổng (MoMo: 30 giây tra + 30 giây hoàn), để lịch không gửi lại lúc lần gửi trước còn đang chờ đối tác (kiểm độc
/// lập #698 vòng 5, N2); `claim_refund` đóng dấu `updated_at` ngay trước khi gửi.
pub(crate) const STALE_AFTER: Duration = Duration::from_mins(5);

/// Lượt hoàn tạo quá ngần này mà đối tác vẫn chưa nhận: gửi lần cuối, vẫn lỗi tạm thì `unknown`.
const GIVE_UP_AFTER: Duration = Duration::from_hours(6);

/// Lý do xuyên khách của lịch `ledger.retry_refunds`: lịch chạy theo database (không có khách), việc tới hạn nằm rải ở mọi khách trên
/// database đó — quét mọi khách để tìm, rồi làm từng việc trong ngữ cảnh của đúng khách (`open_other_tenant`, cùng lý do).
pub(crate) const SWEEP_REFUNDS: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "ledger.retry_refunds",
        "Send again the refunds of every tenant that the payment partner has not taken yet.",
    );

impl LedgerService {
    /// Lượt hoàn `pending` chưa có mã của đối tác, đứng yên quá [`STALE_AFTER`], trên database của `all`: gửi lại. Trả số lượt
    /// đã nhận việc.
    pub(crate) async fn retry_refunds(
        &self,
        all: autoxide_kernel::db::AllTenants<'_>,
    ) -> Result<u64, Error> {
        let stale = Timestamp::now() - STALE_AFTER;
        // Lịch quét lượt hoàn treo của MỌI khách trên database này (handle quét mọi khách, có lý do), rồi xử lý từng
        // lượt trong ngữ cảnh của đúng khách đó.
        let due: Vec<(TenantKey, Uuid)> = all
            .read()
            .find::<RefundRow>()
            .filter(RefundRow::STATUS.eq("pending".to_owned()))
            .filter(RefundRow::PROVIDER_REF.is_null())
            .filter(RefundRow::UPDATED_AT.lt(stale))
            .select((RefundRow::TENANT_ID, RefundRow::ID))
            .limit(200)
            .all()
            .await?;
        let mut done = 0;
        for (tenant, id) in due {
            let tenant = self
                .tenants
                .open_other_tenant(TenantId::from_uuid(tenant.as_uuid()), &SWEEP_REFUNDS)
                .await?;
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
    ) -> Result<Option<RefundRow>, Error> {
        let transaction = tenant.db().begin_write().await?;
        let claimed = transaction
            .update::<RefundRow>()
            .set(RefundRow::UPDATED_AT, now())
            .filter(RefundRow::ID.eq(id))
            .filter(RefundRow::STATUS.eq("pending".to_owned()))
            .filter(RefundRow::PROVIDER_REF.is_null())
            .filter(RefundRow::UPDATED_AT.lt(stale))
            .exec()
            .await?;
        let row = transaction.find::<RefundRow>().filter(RefundRow::ID.eq(id)).one().await?;
        transaction.commit().await?;
        Ok(row.filter(|_| claimed == 1))
    }

    /// Gửi lại lượt hoàn đã nhận việc `row`. Quá [`GIVE_UP_AFTER`]: lần gửi cuối; vẫn lỗi tạm thì `unknown` (đối tác có
    /// thể đã nhận một lần gửi trước), không bao giờ trả phần giữ chỗ khi chưa rõ.
    async fn retry_refund(&self, tenant: &TenantContext, row: RefundRow) -> Result<(), Error> {
        let id = row.id;
        let last_try = row.created_at < Timestamp::now() - GIVE_UP_AFTER;
        let read = tenant.db().read();
        let found = Self::find_payment(&read, row.payment_id)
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
        let Some(row) =
            transaction.find::<RefundRow>().filter(RefundRow::ID.eq(id)).for_update().one().await?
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
        // Handle của khách tự lọc theo khách cả khi cập nhật theo khoá chính.
        let changed = transaction
            .update::<RefundRow>()
            .set(RefundRow::STATUS, "unknown".to_owned())
            .set(RefundRow::UPDATED_AT, now())
            .filter(RefundRow::ID.eq(row.id))
            .exec()
            .await?;
        // Dòng đã khoá ở trên trong cùng transaction nên luôn có; không có thì huỷ cả transaction (như SeaORM báo
        // `RecordNotUpdated` trước đây).
        if changed == 0 {
            return Err(Error::internal("a locked refund vanished"));
        }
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
        row: &RefundRow,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        crate::payment_refunds::insert_conflict(&transaction, tenant, &self.outbox, row).await?;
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
    ) -> Result<Exception, Error> {
        // Quyền trước mọi kiểm đầu vào: người không có quyền nhận 403, không biết giá trị nào hợp lệ.
        principal.may_attempt(&crate::permissions::REFUNDS_CREATE)?;
        let outcome = PartnerOutcome::parse(outcome)?;
        if note.as_ref().is_some_and(|note| note.chars().count() > 500) {
            return Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
                "note",
                "length",
                "must be at most 500 characters long",
            )]));
        }
        let read = tenant.db().read();
        let item = read
            .find::<Exception>()
            .filter(Exception::ID.eq(id))
            .one()
            .await?
            .ok_or_else(crate::reconcile::exception_not_found)?;
        let details: serde_json::Value = serde_json::from_str(&item.details).unwrap_or_default();
        let payment = details["payment_id"].as_str().and_then(|raw| raw.parse::<Uuid>().ok());
        let refund = details["refund_id"].as_str().and_then(|raw| raw.parse::<Uuid>().ok());
        // Phạm vi (permission ở nút nhận tiền của thanh toán, như tạo lượt hoàn) trước loại mục: người ngoài phạm vi
        // không biết mục thuộc loại nào.
        if let Some(payment) = payment {
            self.payment_for(tenant, principal, &crate::permissions::REFUNDS_CREATE, payment)
                .await?;
        }
        let (Some(_), Some(refund)) = (payment, refund) else {
            return Err(not_unknown_refund());
        };
        if item.kind != crate::reconcile::REFUND_UNKNOWN {
            return Err(not_unknown_refund());
        }
        if item.status == "open" {
            let resolver =
                Some(crate::payment_refunds::Resolver { user: principal.user_id(), note });
            match outcome {
                PartnerOutcome::Refunded => {
                    self.complete_refund_by(tenant, refund, resolver).await?
                }
                PartnerOutcome::NotRefunded => {
                    self.fail_refund_with(tenant, refund, true, resolver).await?;
                }
            }
        }
        fresh(tenant, Exception::ID.eq(id)).await?.ok_or_else(crate::reconcile::exception_not_found)
    }
}

/// Job `ledger.retry_refunds` (mỗi phút, mọi database).
pub(crate) struct RetryRefundsJob(pub Arc<LedgerService>);

#[autoxide_kernel::async_trait]
impl JobHandler for RetryRefundsJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.retry_refunds(job.sweep_all_tenants(&SWEEP_REFUNDS)?).await.map(|_| ())
    }
}
