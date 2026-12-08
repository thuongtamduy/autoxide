//! Mục chờ khớp / nhận số thực thu (`match`, `accept_received`) qua ba bước: nhận mục (`open` → `resolving`, ghi
//! cách xử lý và thanh toán của lệnh vào mục), ghi thu thanh toán (`capture`, gọi lại an toàn: thanh toán đã
//! `succeeded` thì không làm gì), đóng mục (`resolving` → `resolved` + event `ledger.exception_resolved`).
//!
//! Hỏng giữa bước 2 và 3 (lỗi ở transaction cuối, tiến trình dừng) để mục kẹt `resolving` với thanh toán có thể đã
//! ghi thu. Mục nhớ lệnh đã nhận nó (và cờ `claim_captured`, đặt cùng transaction ghi thu), nên: gọi lại đúng cách xử lý và đúng thanh toán hoàn tất mục; lịch
//! `ledger.finish_resolving` hoàn tất mục đứng yên quá [`STALE_AFTER`]. Mục đã nhận không bao giờ mở lại (ghi thu
//! lỗi thì giữ `resolving` và làm tiếp sau): mở lại thì khớp được sang thanh toán khác trong khi bút toán của thanh
//! toán đầu có thể đã ghi. Ngoại lệ duy nhất: thanh toán đã được thu bằng đường khác (webhook, sao kê, mục khác cùng
//! thanh toán) mà mục chưa đánh dấu — tiền của mục chưa vào sổ — thì mục về `open`. Ghi thu và bút toán vẫn đúng một lần (bút
//! toán theo mã `payment:<id>:captured`, đổi trạng thái thanh toán sau khoá dòng), event đóng mục một lần (đóng mục chỉ
//! từ `resolving`, trên dòng đã khoá).

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use serde_json::Value;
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

/// Lý do xuyên khách của lịch `ledger.finish_resolving`: lịch chạy theo database (không có khách), việc tới hạn nằm rải ở mọi khách trên
/// database đó — quét mọi khách để tìm, rồi làm từng việc trong ngữ cảnh của đúng khách (`open_other_tenant`, cùng lý do).
pub(crate) const SWEEP_RESOLVING: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "ledger.finish_resolving",
        "Finish the reconciliation exception resolutions of every tenant that stalled midway.",
    );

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
            .set(Exception::CLAIM_CAPTURED, false)
            .set(Exception::CLAIM_ID, Some(Uuid::now_v7()))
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

    /// Hoàn tất mục `row` (`resolving`, đã nhận): ghi thu thanh toán đã nhận (gọi lại an toàn; đã thu thì không làm
    /// gì) rồi đóng mục — event mang `actor`. Ghi thu lỗi: mục GIỮ `resolving` (không bao giờ mở lại — bút toán có thể
    /// đã ghi, mở lại thì khớp được sang thanh toán khác: một khoản tiền tính cho hai đơn); gọi lại hay lịch
    /// `ledger.finish_resolving` làm tiếp, lỗi trả về bên gọi.
    pub(crate) async fn finish_claim(
        &self,
        tenant: &TenantContext,
        row: Exception,
        actor: Actor,
    ) -> Result<Exception, Error> {
        let db = tenant.db();
        let (id, claim) = (row.id, row.claim_id);
        if !self.capture_claimed(tenant, &row).await?
            && let Some(reopened) = Self::reopen_if_taken(tenant, id, claim).await?
        {
            return Ok(reopened);
        }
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
            // Lệnh khác (gọi lại, lịch) đã đóng mục: trả như hiện có. Chưa chắc tiền của mục đã vào sổ: không đóng.
            // … hay mục đã là lần nhận khác (mở lại rồi nhận lại): lần đó tự hoàn tất.
            if row.status != RESOLVING || !row.claim_captured || row.claim_id != claim {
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
            let event = events::ExceptionResolved {
                exception_id: saved.id,
                kind: saved.kind.clone(),
                subject: saved.subject.clone(),
                resolution: label,
                resolved_by: saved.resolved_by,
            };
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

    /// Ghi thu thanh toán mà mục `row` đã nhận, đúng số mục nêu (gọi lại an toàn), đánh dấu mục cùng transaction. Trả
    /// `true` khi chính lệnh của mục đã ghi thu (lần này hay lần trước); `false` khi thanh toán đã được thu bằng đường
    /// khác (webhook, sao kê, mục khác) — tiền của mục chưa vào sổ.
    async fn capture_claimed(
        &self,
        tenant: &TenantContext,
        row: &Exception,
    ) -> Result<bool, Error> {
        if row.claim_captured {
            return Ok(true);
        }
        let payment = row
            .claimed_payment_id
            .ok_or_else(|| Error::internal("a claimed exception has no payment"))?;
        // Đọc trên kết nối ghi: lần ghi thu trước có thể vừa xong.
        let found = Self::fresh_payment(tenant, payment)
            .await?
            .ok_or_else(crate::payments::payment_not_found)?;
        if found.status != "succeeded" {
            let details: Value = serde_json::from_str(&row.details).unwrap_or_default();
            let received = matchable(row, &details, &found)?;
            let accept = row.resolution.as_deref() == Some(ACCEPT_RECEIVED);
            let via = if accept { crate::payments::VIA_ACCEPTED } else { "manual" };
            self.capture_for(tenant, found.id, received, via, Some(row.id)).await?;
        }
        // Đánh dấu nằm cùng transaction chuyển `succeeded`: đọc lại mục sau khi thấy thanh toán đã thu là đủ biết ai
        // đã thu.
        let marked = tenant
            .db()
            .read_latest()
            .find::<Exception>()
            .filter(Exception::ID.eq(row.id))
            .one()
            .await?
            .is_some_and(|stored| stored.claim_captured && stored.claim_id == row.claim_id);
        Ok(marked)
    }

    /// Thanh toán của mục `id` đã được thu bằng đường khác (không phải lệnh của mục): tiền của mục chưa vào sổ, chưa
    /// bút toán nào của mục — trả mục về `open` (xoá phần đã nhận) để người vận hành khớp đúng. Quyết trên dòng đã
    /// khoá; mục đã được đánh dấu ghi thu trong lúc đó thì không mở (trả `None`, đi tiếp tới đóng mục).
    pub(crate) async fn reopen_if_taken(
        tenant: &TenantContext,
        id: Uuid,
        claim: Option<Uuid>,
    ) -> Result<Option<Exception>, Error> {
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<Exception>()
            .filter(Exception::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(exception_not_found)?;
        // Chỉ mở lại đúng lần nhận của mình: mục đã được mở lại rồi nhận lại (lần nhận khác) thì không đụng.
        if row.status != RESOLVING || row.claim_captured || row.claim_id != claim {
            transaction.rollback().await?;
            return Ok(Some(row).filter(|row| row.claim_id != claim));
        }
        let reopened = transaction
            .update::<Exception>()
            .set(Exception::STATUS, "open".to_owned())
            .set(Exception::RESOLUTION, None::<String>)
            .set(Exception::CLAIMED_PAYMENT_ID, None::<Uuid>)
            .set(Exception::CLAIM_ID, None::<Uuid>)
            .set(Exception::NOTE, None::<String>)
            .set(Exception::RESOLVED_BY, None::<Uuid>)
            .set(Exception::UPDATED_AT, now())
            .filter(Exception::ID.eq(id))
            .returning()
            .await?
            .pop()
            .ok_or_else(exception_not_found)?;
        transaction.commit().await?;
        metrics::counter!("ledger_exception_claims_taken_total").increment(1);
        tracing::warn!(tenant_id = %tenant.id(), exception_id = %id, "the claimed payment was collected another way; the item is open again");
        Ok(Some(reopened))
    }

    /// Lịch `ledger.finish_resolving`: mục `resolving` đứng yên quá [`STALE_AFTER`] trên database của `all` (mọi khách) →
    /// hoàn tất lệnh đã nhận mục. Trả số mục đã nhận việc.
    pub(crate) async fn finish_resolving(
        &self,
        all: autoxide_kernel::db::AllTenants<'_>,
    ) -> Result<u64, Error> {
        let stale = Timestamp::now() - STALE_AFTER;
        // Lịch quét mục kẹt của MỌI khách trên database này, rồi xử lý từng mục trong ngữ cảnh của đúng khách đó.
        let due: Vec<(TenantKey, Uuid)> = all
            .read()
            .find::<Exception>()
            .filter(Exception::STATUS.eq(RESOLVING.to_owned()))
            // Mục kẹt từ trước khi mục nhớ thanh toán đã nhận: không biết lệnh nào — để người vận hành xem.
            .filter(Exception::CLAIMED_PAYMENT_ID.is_not_null())
            .filter(Exception::UPDATED_AT.lt(stale))
            .select((Exception::TENANT_ID, Exception::ID))
            .limit(200)
            .all()
            .await?;
        let mut done = 0;
        for (tenant, id) in due {
            // Một khách lỗi không chặn cả lượt quét.
            let tenant = match self
                .tenants
                .open_other_tenant(TenantId::from_uuid(tenant.as_uuid()), &SWEEP_RESOLVING)
                .await
            {
                Ok(tenant) => tenant,
                Err(error) => {
                    tracing::warn!(exception_id = %id, code = error.code(), "exception's tenant not available; skipped");
                    continue;
                }
            };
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
            // Lịch tự làm: event ghi `system` (người đã nhận mục nằm ở `resolved_by` của mục và trong event).
            if let Err(error) = self.finish_claim(&tenant, row, Actor::system()).await {
                metrics::counter!("ledger_exception_resolutions_stalled_total").increment(1);
                tracing::error!(tenant_id = %tenant.id(), exception_id = %id, code = error.code(), "a claimed exception resolution still cannot finish; retried later");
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
        self.0.finish_resolving(job.sweep_all_tenants(&SWEEP_RESOLVING)?).await.map(|_| ())
    }
}
