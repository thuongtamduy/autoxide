//! Job của module `bookings`: trả chỗ giữ tạm quá hạn, hoàn cọc qua `ledger`. Mọi job chạy lại được
//! (job chạy ít nhất một lần).

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::job::{Job, JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::{TenantContext, TenantId};

use crate::cross_tenant;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::booking::{CONFIRMED, HELD, refund_reference, snapshot};
use crate::entity::booking;
use crate::events;
use crate::service::{BookingsService, now};
use autoxide_kernel::event::Change;

pub(crate) const EXPIRE_HOLDS: &str = "bookings.expire_holds";
pub(crate) const REFUND_DEPOSIT: &str = "bookings.refund_deposit";

/// Hoàn phần cọc đang chờ của một lịch.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RefundDeposit {
    pub booking_id: Uuid,
}

impl Job for RefundDeposit {
    const KIND: &'static str = REFUND_DEPOSIT;
}

pub(crate) fn registrations(service: &Arc<BookingsService>) -> Vec<JobRegistration> {
    vec![
        JobRegistration::new(EXPIRE_HOLDS, Arc::new(ExpireHolds(service.clone()))),
        JobRegistration::new(REFUND_DEPOSIT, Arc::new(Refund(service.clone()))),
    ]
}

pub(crate) fn schedules() -> Vec<Schedule> {
    vec![Schedule::new(EXPIRE_HOLDS, EXPIRE_HOLDS, Duration::from_secs(60))]
}

impl BookingsService {
    /// Trả chỗ của mọi lịch `held` quá hạn trong `database` (tối đa 500 một lượt).
    pub(crate) async fn expire_due_holds(&self, database: &AllTenants<'_>) -> Result<u64, Error> {
        // Việc nền quét mọi khách của database; mỗi lịch sau đó xử lý qua `TenantContext` của đúng khách. Đọc bản vừa
        // commit (`read_latest`): danh sách này dẫn tới lệnh ghi.
        let due: Vec<(TenantKey, Uuid)> = database
            .read_latest()
            .find::<booking::Model>()
            .filter(booking::Model::STATUS.eq(HELD.to_owned()))
            .filter(booking::Model::HOLD_EXPIRES_AT.lte(Some(now())))
            .select((booking::Model::TENANT_ID, booking::Model::ID))
            .limit(500)
            .all()
            .await?;
        let mut expired = 0;
        for (tenant, id) in due {
            let tenant = self
                .tenants
                .open_other_tenant(
                    TenantId::from_uuid(tenant.as_uuid()),
                    &cross_tenant::EXPIRE_HOLDS,
                )
                .await?;
            match self.expire(&tenant, id).await {
                Ok(true) => expired += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(booking_id = %id, error = %error, "cannot release a held booking")
                }
            }
        }
        Ok(expired)
    }

    /// Hoàn phần cọc đang chờ của lịch `id` qua `ledger`; đã hoàn (hay không còn chờ) thì thôi.
    pub(crate) async fn refund_deposit(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let row = Self::booking_row(&tenant.db().read(), id).await?;
        if row.deposit_status != "refund_pending" || row.refund_minor <= 0 {
            return Ok(());
        }
        let (Some(ledger), Some(payment)) = (&self.ledger, row.payment_id) else {
            return Err(Error::internal(
                "a deposit waits for a refund but there is no payment to refund",
            ));
        };
        let amount = Money::from_columns(row.refund_minor, &row.currency)?;
        let refund = autoxide_ledger::api::NewRefund::new(
            payment,
            amount,
            "Booking deposit refund",
            refund_reference(id),
        );
        ledger.refund(tenant, Actor::system(), refund).await?;
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<booking::Model>()
            .set(booking::Model::DEPOSIT_STATUS, "refunded".to_owned())
            .set(booking::Model::UPDATED_AT, now())
            .filter(booking::Model::ID.eq(id))
            .filter(booking::Model::DEPOSIT_STATUS.eq("refund_pending".to_owned()))
            .exec()
            .await?;
        transaction.commit().await?;
        tracing::info!(booking_id = %id, "booking deposit refunded");
        Ok(())
    }

    /// `ledger` báo đã thu cọc của lịch `id` với số thực thu `received` (`None`: đủ cọc): lịch còn
    /// giữ và thu đủ → `confirmed`; lịch đã hết hạn / huỷ (tiền về muộn), hay thu thiếu cọc → không
    /// xác nhận, hoàn lại đúng số đã thu (lịch thu thiếu vẫn `held` tới khi hết hạn giữ). Đã xử lý
    /// rồi thì thôi (event đến lại).
    ///
    /// Trả khoản `payment_id` được xử lý thế nào: tính làm cọc (kể cả event đến lại sau khi đã tính — bên gọi báo
    /// `ledger` giữ khoản), đã xếp hoàn qua lịch (cọc về muộn / thu thiếu), hay không thuộc lịch nào (lịch không còn,
    /// không có cọc, đã có cọc bằng khoản khác, khác loại tiền — bên gọi hoàn khoản đó).
    pub(crate) async fn deposit_paid(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        payment_id: Uuid,
        received: Option<Money>,
    ) -> Result<DepositClaim, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá lịch: lịch đang bị `expire` (held → expired, trả chỗ) thì chờ nó xong rồi đi
        // nhánh hoàn cọc — không ghi đè `expired` thành `confirmed` trên chỗ đã nhả cho người khác.
        let Some(before) = transaction
            .find::<booking::Model>()
            .for_update()
            .filter(booking::Model::ID.eq(id))
            .one()
            .await?
        else {
            return Ok(DepositClaim::Unclaimed("booking_not_found"));
        };
        if before.payment_id == Some(payment_id)
            && !matches!(before.deposit_status.as_str(), "pending" | "none")
        {
            // Event đến lại của khoản đã xử lý: đã tính làm cọc thì báo giữ lại (lần trước có thể lỗi ở bước đó);
            // đã xếp hoàn qua lịch thì thôi.
            return Ok(if before.deposit_status == "paid" {
                DepositClaim::Counted
            } else {
                DepositClaim::Handled
            });
        }
        if before.deposit_minor <= 0 {
            return Ok(DepositClaim::Unclaimed("no_deposit"));
        }
        if !matches!(before.deposit_status.as_str(), "pending" | "none") {
            // Cọc đã trả (hay đang hoàn) bằng một khoản khác: khoản này trả hai lần.
            return Ok(DepositClaim::Unclaimed("already_paid"));
        }
        let deposit = Money::from_columns(before.deposit_minor, &before.currency)?;
        if received.is_some_and(|money| money.currency() != deposit.currency()) {
            // Lượt thu `bookings` tự tạo luôn cùng loại tiền với cọc: khác thì không xác nhận theo số đó, hoàn
            // đúng khoản đã nhận.
            tracing::error!(booking_id = %id, "deposit payment in another currency; refunding it");
            return Ok(DepositClaim::Unclaimed("other_currency"));
        }
        let covered = received.is_none_or(|money| money.compare(deposit).is_ok_and(|o| o.is_ge()));
        let mut after = before.clone();
        after.payment_id = Some(payment_id);
        after.updated_at = now();
        if before.status == HELD && covered {
            after.status = CONFIRMED.to_owned();
            after.deposit_status = "paid".to_owned();
            after.hold_expires_at = None;
        } else {
            if before.status == HELD {
                tracing::warn!(booking_id = %id, "deposit payment does not cover the deposit");
            }
            after.deposit_status = "refund_pending".to_owned();
            // Hoàn đúng số đã thu (thu thiếu hay thừa), không phải số cọc.
            after.refund_minor = received.map_or(before.deposit_minor, Money::minor);
        }
        let guard = booking::Model::DEPOSIT_STATUS.eq(before.deposit_status.clone());
        let saved = booking::save(&transaction, &after, guard)
            .await?
            .ok_or_else(|| crate::actions::invalid_status("changed"))?;
        if saved.status == CONFIRMED && before.status == HELD {
            let event =
                events::BookingConfirmed(Change::updated(snapshot(&before), snapshot(&saved)));
            self.outbox
                .record(&transaction, tenant, Actor::system(), events::booking_subject(id), &event)
                .await?;
        }
        self.queue_refund(&transaction, tenant, &saved).await?;
        transaction.commit().await?;
        Ok(if saved.deposit_status == "paid" {
            DepositClaim::Counted
        } else {
            DepositClaim::Handled
        })
    }
}

/// Một khoản `ledger` báo đã thu cho cọc của một lịch được xử lý thế nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DepositClaim {
    /// Tính làm cọc của lịch.
    Counted,
    /// Đã xếp hoàn qua lịch (`refund_pending`): tiền về muộn hay thu thiếu.
    Handled,
    /// Không thuộc lịch nào (lý do): bên gọi hoàn khoản đó.
    Unclaimed(&'static str),
}

struct ExpireHolds(Arc<BookingsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ExpireHolds {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&cross_tenant::EXPIRE_HOLDS)?;
        self.0.expire_due_holds(&sweep).await.map(|_| ())
    }
}

struct Refund(Arc<BookingsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Refund {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: RefundDeposit =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant =
            job.tenant.as_ref().ok_or_else(|| Error::internal("refund job without a tenant"))?;
        self.0.refund_deposit(tenant, payload.booking_id).await
    }
}

/// Nghe `ledger.payment_succeeded` của lượt thu cọc (`source_module = bookings`).
pub(crate) struct PaymentListener(pub Arc<BookingsService>);

#[autoxide_kernel::async_trait]
impl EventHandler for PaymentListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        if event.payload["source_module"] != "bookings" {
            return Ok(());
        }
        let parse = |key: &str| event.payload[key].as_str().and_then(|id| id.parse::<Uuid>().ok());
        let (Some(id), Some(payment)) = (parse("source_id"), parse("payment_id")) else {
            return Ok(());
        };
        // Số thực thu (`ledger` ghi cả khoản thiếu khi đối soát `accept_received`). Event không mang
        // số (bản cũ) thì coi như thu đủ cọc — như trước.
        let received = match event.payload.get("amount") {
            Some(amount) if !amount.is_null() => {
                Some(serde_json::from_value::<Money>(amount.clone()).map_err(Error::internal)?)
            }
            _ => None,
        };
        let claim = self.0.deposit_paid(&event.tenant, id, payment, received).await?;
        let Some(ledger) = &self.0.ledger else {
            return Ok(());
        };
        match claim {
            // Một luật "muộn" như `orders` (rà #591 C1): `bookings` quyết giữ hay hoàn. Đã tính làm cọc (lịch được
            // xác nhận) thì báo `ledger` giữ khoản — mục `late_payment` (nếu `ledger` thấy tiền về sau hạn hay sau
            // khi đối tác báo hỏng) đóng `kept`. Lỗi thì event thử lại.
            DepositClaim::Counted => ledger.keep_late_payment(&event.tenant, payment).await,
            // Lịch đã hết hạn, thu thiếu: `bookings` tự hoàn qua job của lịch, mục tự đóng khi hoàn đủ.
            DepositClaim::Handled => Ok(()),
            // Khoản không thuộc lịch nào (trả hai lần, lịch không còn…): hoàn đúng số đã nhận, mã cố định.
            DepositClaim::Unclaimed(why) => {
                tracing::warn!(booking_id = %id, payment_id = %payment, reason = why, "deposit payment not counted; refunding it");
                autoxide_ledger::api::refund_unclaimed(
                    ledger.as_ref(),
                    &event.tenant,
                    payment,
                    received,
                    "Booking payment not counted",
                    format!("bookings:{id}:unclaimed:{payment}"),
                )
                .await
            }
        }
    }
}
