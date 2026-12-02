//! Mục chờ khớp / nhận số thực thu (`match`, `accept_received`) qua ba bước: nhận mục (`open` → `resolving`, ghi
//! cách xử lý và thanh toán của lệnh vào mục), ghi thu thanh toán (`capture`, gọi lại an toàn: thanh toán đã
//! `succeeded` thì không làm gì), đóng mục (`resolving` → `resolved` + event `ledger.exception_resolved`).
//!
//! Hỏng giữa bước 2 và 3 (lỗi ở transaction cuối, tiến trình dừng) để mục kẹt `resolving` với thanh toán có thể đã
//! ghi thu. Mục nhớ lệnh đã nhận nó, nên: gọi lại đúng cách xử lý và đúng thanh toán hoàn tất mục; lịch
//! `ledger.finish_resolving` hoàn tất mục đứng yên quá [`STALE_AFTER`]. Ghi thu và bút toán vẫn đúng một lần (bút
//! toán theo mã `payment:<id>:captured`, đổi trạng thái thanh toán sau khoá dòng), event đóng mục một lần (đóng mục chỉ
//! từ `resolving`, trên dòng đã khoá).

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::Exception;
use crate::events;
use crate::reconcile::{ACCEPT_RECEIVED, RESOLVING, exception_not_found, matchable};
use crate::service::{LedgerService, now};

/// Mục `resolving` đứng yên lâu hơn ngần này (kể từ lúc được nhận) mới được lịch hoàn tất: lệnh đã nhận mục chỉ ghi
/// thu trong database (không gọi đối tác), nên lệnh còn sống xong từ lâu trước mốc này.
pub(crate) const STALE_AFTER: Duration = Duration::from_mins(5);

/// Lệnh khớp / nhận số thực thu đang nhận một mục.
#[derive(Debug, Clone)]
pub(crate) struct Claim {
    /// `match` hay `accept_received`.
    pub label: &'static str,
    pub payment: Uuid,
    pub note: Option<String>,
    pub by: Uuid,
}

impl LedgerService {
    /// Nhận mục `id` cho `claim`: một câu cập nhật có điều kiện `open` → `resolving` (chỉ một lệnh nhận được), ghi
    /// cách xử lý, thanh toán, ghi chú, người xử lý vào mục. `Ok(mục)` khi nhận được; `Err(mục hiện có)` khi lệnh
    /// khác đã nhận hay mục đã xong.
    pub(crate) async fn claim_exception(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        claim: &Claim,
    ) -> Result<Result<Exception, Exception>, Error> {
        let transaction = tenant.db().begin_write().await?;
        let claimed = transaction
            .update::<Exception>()
            .set(Exception::STATUS, RESOLVING.to_owned())
            .set(Exception::RESOLUTION, Some(claim.label.to_owned()))
            .set(Exception::CLAIMED_PAYMENT_ID, Some(claim.payment))
            .set(Exception::NOTE, claim.note.clone())
            .set(Exception::RESOLVED_BY, Some(claim.by))
            .set(Exception::UPDATED_AT, now())
            .filter(Exception::ID.eq(id))
            .filter(Exception::STATUS.eq("open".to_owned()))
            .exec()
            .await?
            == 1;
        let row = transaction
            .find::<Exception>()
            .filter(Exception::ID.eq(id))
            .one()
            .await?
            .ok_or_else(exception_not_found)?;
        transaction.commit().await?;
        Ok(if claimed { Ok(row) } else { Err(row) })
    }

    /// Hoàn tất mục `row` (`resolving`, đã nhận): ghi thu thanh toán đã nhận (gọi lại an toàn) rồi đóng mục — event
    /// mang `actor`. Ghi thu hỏng: trả mục về `open` (xoá phần đã nhận) để xử lý lại, rồi trả lỗi.
    pub(crate) async fn finish_claim(
        &self,
        tenant: &TenantContext,
        row: Exception,
        actor: Actor,
    ) -> Result<Exception, Error> {
        let db = tenant.db();
        let id = row.id;
        let captured = match self.capture_claimed(tenant, &row).await {
            Ok(()) => Ok(()),
            Err(error) => {
                let transaction = db.begin_write().await?;
                transaction
                    .update::<Exception>()
                    .set(Exception::STATUS, "open".to_owned())
                    .set(Exception::RESOLUTION, None::<String>)
                    .set(Exception::CLAIMED_PAYMENT_ID, None::<Uuid>)
                    .set(Exception::NOTE, None::<String>)
                    .set(Exception::RESOLVED_BY, None::<Uuid>)
                    .set(Exception::UPDATED_AT, now())
                    .filter(Exception::ID.eq(id))
                    .filter(Exception::STATUS.eq(RESOLVING.to_owned()))
                    .exec()
                    .await?;
                transaction.commit().await?;
                Err(error)
            }
        };
        captured?;
        let outbox = &self.outbox;
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let row = transaction
                .find::<Exception>()
                .filter(Exception::ID.eq(id))
                .for_update()
                .one()
                .await?
                .ok_or_else(exception_not_found)?;
            // Lệnh khác (gọi lại, lịch) đã đóng mục: trả như hiện có.
            if row.status != RESOLVING {
                return Ok(row);
            }
            let label = row.resolution.clone().unwrap_or_default();
            let saved = transaction
                .update::<Exception>()
                .set(Exception::STATUS, "resolved".to_owned())
                .set(Exception::UPDATED_AT, now())
                .filter(Exception::ID.eq(row.id))
                .returning()
                .await?
                .pop()
                .ok_or_else(exception_not_found)?;
            let event = events::ExceptionResolved(json!({
                "exception_id": saved.id, "kind": saved.kind, "subject": saved.subject,
                "resolution": label,
            }));
            outbox
                .record(
                    &transaction,
                    tenant,
                    actor,
                    Some(format!("ledger.exception:{}", saved.id)),
                    &event,
                )
                .await?;
            transaction.commit().await?;
            Ok(saved)
        })
        .await
    }

    /// Ghi thu thanh toán mà mục `row` đã nhận, đúng số mục nêu (gọi lại an toàn).
    async fn capture_claimed(&self, tenant: &TenantContext, row: &Exception) -> Result<(), Error> {
        let payment = row
            .claimed_payment_id
            .ok_or_else(|| Error::internal("a claimed exception has no payment"))?;
        let found = Self::find_payment(&tenant.db().read(), payment)
            .await?
            .ok_or_else(crate::payments::payment_not_found)?;
        let details: Value = serde_json::from_str(&row.details).unwrap_or_default();
        let received = matchable(row, &details, &found)?;
        let accept = row.resolution.as_deref() == Some(ACCEPT_RECEIVED);
        let via = if accept { crate::payments::VIA_ACCEPTED } else { "manual" };
        self.capture(tenant, found.id, received, via).await.map(|_| ())
    }

    /// Lịch `ledger.finish_resolving`: mục `resolving` đứng yên quá [`STALE_AFTER`] trên `database` (mọi khách) →
    /// hoàn tất lệnh đã nhận mục. Trả số mục đã nhận việc.
    pub(crate) async fn finish_resolving(
        &self,
        database: &autoxide_kernel::database::Database,
    ) -> Result<u64, Error> {
        let stale = Timestamp::now() - STALE_AFTER;
        // Lịch quét mục kẹt của MỌI khách trên database này, rồi xử lý từng mục trong ngữ cảnh của đúng khách đó.
        let all = self.control.all_tenants_in(database, "finish stalled exception resolutions");
        let due: Vec<(TenantKey, Uuid)> = all
            .read()
            .find::<Exception>()
            .filter(Exception::STATUS.eq(RESOLVING.to_owned()))
            .filter(Exception::UPDATED_AT.lt(stale))
            .select((Exception::TENANT_ID, Exception::ID))
            .limit(200)
            .all()
            .await?;
        let mut done = 0;
        for (tenant, id) in due {
            let tenant = self.databases.tenant(TenantId::from_uuid(tenant.as_uuid())).await?;
            // Nhận việc bằng một câu cập nhật có điều kiện: hai lượt lịch cùng lúc không cùng làm một mục.
            let transaction = tenant.db().begin_write().await?;
            let claimed = transaction
                .update::<Exception>()
                .set(Exception::UPDATED_AT, now())
                .filter(Exception::ID.eq(id))
                .filter(Exception::STATUS.eq(RESOLVING.to_owned()))
                .filter(Exception::UPDATED_AT.lt(stale))
                .exec()
                .await?;
            let row = transaction.find::<Exception>().filter(Exception::ID.eq(id)).one().await?;
            transaction.commit().await?;
            let Some(row) = row.filter(|_| claimed == 1) else { continue };
            done += 1;
            let actor = row.resolved_by.map_or_else(Actor::system, Actor::user);
            if let Err(error) = self.finish_claim(&tenant, row, actor).await {
                tracing::warn!(tenant_id = %tenant.id(), exception_id = %id, code = error.code(), "stalled exception resolution reopened");
            }
        }
        Ok(done)
    }
}

/// Job của lịch `ledger.finish_resolving`.
pub(crate) struct FinishResolvingJob(pub Arc<LedgerService>);

#[autoxide_kernel::async_trait]
impl JobHandler for FinishResolvingJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.finish_resolving(&job.database).await.map(|_| ())
    }
}
