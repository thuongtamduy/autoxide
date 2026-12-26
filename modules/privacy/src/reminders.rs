//! Job `privacy.remind` (mỗi giờ, một lần mỗi database): nhắc khi yêu cầu của chủ thể dữ liệu, việc báo sự cố hay việc
//! cập nhật hồ sơ đã nộp (`dossier_updates.rs`) sắp tới hạn luật định, và khi đã quá hạn. Nhắc là một event (`privacy.request_deadline`, `privacy.breach_deadline`) ghi
//! vào outbox của đúng khách: audit log, webhook, thông báo… nhận qua đường event chung.
//!
//! Mỗi dòng mang `remind_at` (lần nhắc kế tiếp, tính sẵn khi dòng đổi). Job quét `remind_at <= bây giờ` của mọi khách
//! bằng index riêng, rồi xử lý từng dòng ở khách của nó: đọc lại và khoá dòng trong transaction ghi, ghi event, đặt
//! `remind_at` kế tiếp — chạy lại hay hai máy cùng chạy cũng không nhắc hai lần cùng một mốc.
//!
//! Cùng lượt, job xoá email thô của các lần xin link yêu cầu đã quá một ngày (`request_links.rs`) và hồ sơ sự cố đã
//! đóng quá hạn lưu (`breaches::purge_expired`).

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::tenancy::{CrossTenant, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::TenantStatus;
use uuid::Uuid;

use crate::entity::{Breach, Dossier, Request};
use crate::events::{self, Deadline};
use crate::service::{Due, PrivacyService, next_reminder};

/// Loại job (cũng là tên lịch).
pub(crate) const REMIND: &str = "privacy.remind";

/// Job nhắc quét dòng tới hạn nhắc của mọi khách trên một database, rồi ghi event ở đúng khách của từng dòng.
pub(crate) const REMIND_REASON: CrossTenant = CrossTenant::new(
    "privacy.remind",
    "The deadline reminder (one job per database) finds the data subject requests, breach notifications and dossier \
     updates of every tenant that are near or past their legal deadline, then records the reminder in the tenant each \
     belongs to; it also deletes, across tenants, the email addresses kept for request-link mails once they are a day \
     old, the addresses kept to tell a person how a request stands once it closed a day ago or once they were not \
     confirmed in time, the proof kept with the consents of people erased longer ago than the keeping period, and \
     the breach records closed longer ago than theirs.",
);

/// Số dòng mỗi loại mỗi lượt; còn thì lượt sau.
const BATCH: u64 = 500;

pub(crate) fn schedule() -> Schedule {
    Schedule::new(REMIND, REMIND, std::time::Duration::from_secs(3600))
}

pub(crate) struct Reminders {
    pub service: Arc<PrivacyService>,
    pub tenants: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Reminders {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let at = Timestamp::now();
        let sweep = job.sweep_all_tenants(&REMIND_REASON)?;
        let read = sweep.read();
        let requests: Vec<(Uuid, autoxide_kernel::db::TenantKey)> = read
            .find::<Request>()
            .filter(Request::REMIND_AT.lte(Some(at)))
            .order_asc(Request::REMIND_AT)
            .limit(BATCH)
            .select((Request::ID, Request::TENANT_ID))
            .all()
            .await?;
        let breaches: Vec<(Uuid, autoxide_kernel::db::TenantKey)> = read
            .find::<Breach>()
            .filter(Breach::REMIND_AT.lte(Some(at)))
            .order_asc(Breach::REMIND_AT)
            .limit(BATCH)
            .select((Breach::ID, Breach::TENANT_ID))
            .all()
            .await?;
        let dossiers: Vec<(Uuid, autoxide_kernel::db::TenantKey)> = read
            .find::<Dossier>()
            .filter(Dossier::REMIND_AT.lte(Some(at)))
            .order_asc(Dossier::REMIND_AT)
            .limit(BATCH)
            .select((Dossier::ID, Dossier::TENANT_ID))
            .all()
            .await?;
        // Mỗi dòng xử lý riêng: một dòng lỗi (khách đang dời, database tạm lỗi) chỉ ghi cảnh báo và để lượt sau, không
        // chặn lời nhắc của mọi khách khác.
        let (mut sent, mut failed) = (0, 0);
        for (id, tenant) in requests {
            match self.open(&sweep, tenant, id, Kind::Request).await {
                Some(context) => match self.service.remind_request(&context, id, at).await {
                    Ok(fired) => sent += usize::from(fired),
                    Err(error) => {
                        failed += 1;
                        tracing::warn!(request_id = %id, %error, "privacy request reminder failed; retried next run");
                    }
                },
                None => failed += 1,
            }
        }
        for (id, tenant) in breaches {
            match self.open(&sweep, tenant, id, Kind::Breach).await {
                Some(context) => match self.service.remind_breach(&context, id, at).await {
                    Ok(fired) => sent += usize::from(fired),
                    Err(error) => {
                        failed += 1;
                        tracing::warn!(breach_id = %id, %error, "privacy breach reminder failed; retried next run");
                    }
                },
                None => failed += 1,
            }
        }
        for (id, tenant) in dossiers {
            match self.open(&sweep, tenant, id, Kind::Dossier).await {
                Some(context) => match self.service.remind_dossier(&context, id, at).await {
                    Ok(fired) => sent += usize::from(fired),
                    Err(error) => {
                        failed += 1;
                        tracing::warn!(dossier_id = %id, %error, "privacy dossier reminder failed; retried next run");
                    }
                },
                None => failed += 1,
            }
        }
        if sent > 0 || failed > 0 {
            tracing::info!(sent, failed, "privacy deadline reminders recorded");
        }
        // Hồ sơ sự cố đã đóng quá hạn lưu (`rules/vn.json`, `keep_years_after_closed`): xoá. Lỗi thì lượt sau.
        match crate::breaches::purge_expired(&sweep, &self.service.rules).await {
            Ok(0) => {}
            Ok(deleted) => {
                tracing::info!(deleted, "privacy breach records past their keeping period deleted")
            }
            Err(error) => {
                tracing::warn!(%error, "privacy breach record clean-up failed; retried next run")
            }
        }
        // Email thô của lần xin link yêu cầu: xoá khi quá hạn giữ (`request_links::KEEP_HOURS`). Lỗi thì lượt sau.
        match crate::request_links::purge(&sweep).await {
            Ok(0) => {}
            Ok(deleted) => tracing::info!(deleted, "privacy request-link addresses deleted"),
            Err(error) => {
                tracing::warn!(%error, "privacy request-link clean-up failed; retried next run")
            }
        }
        // Bằng chứng kèm sổ đồng ý của người đã xoá, quá hạn giữ (`consent_proof.rs`). Lỗi thì lượt sau.
        match crate::consent_proof::purge(&sweep).await {
            Ok(0) => {}
            Ok(cleared) => {
                tracing::info!(cleared, "privacy consent proof of erased people cleared")
            }
            Err(error) => {
                tracing::warn!(%error, "privacy consent proof clean-up failed; retried next run")
            }
        }
        // Địa chỉ nhận tin của yêu cầu đã đóng quá hạn giữ (`request_contact::CONTACT_KEEP_HOURS`). Lỗi thì lượt sau.
        match crate::service::PrivacyService::purge_contacts(&sweep).await {
            Ok(0) => {}
            Ok(cleared) => tracing::info!(cleared, "privacy request contact addresses deleted"),
            Err(error) => {
                tracing::warn!(%error, "privacy request contact clean-up failed; retried next run")
            }
        }
        Ok(())
    }
}

/// Job dọn khi module đang tắt (chế độ nghỉ): địa chỉ email giữ cho thư link và địa chỉ nhận tin của yêu cầu đã đóng quá
/// hạn giữ không được nằm lại chỉ vì module tắt. Không nhắc hạn, không xoá hồ sơ sự cố (cần bảng thời hạn của module).
pub(crate) struct DormantSweep;

#[autoxide_kernel::async_trait]
impl JobHandler for DormantSweep {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&REMIND_REASON)?;
        let links = crate::request_links::purge(&sweep).await?;
        let contacts = PrivacyService::purge_contacts(&sweep).await?;
        let proofs = crate::consent_proof::purge(&sweep).await?;
        tracing::info!(links, contacts, proofs, "privacy addresses purged (module turned off)");
        Ok(())
    }
}

/// Loại dòng được nhắc.
#[derive(Clone, Copy)]
enum Kind {
    Request,
    Breach,
    Dossier,
}

impl Reminders {
    /// Ngữ cảnh khách của dòng `id`. Khách không còn (đã xoá hẳn — sổ sự cố được giữ lại sau khi xoá khách): bỏ lịch
    /// nhắc của dòng đó, không ghi event vào khách không còn. Lỗi khác: để lượt sau.
    async fn open(
        &self,
        sweep: &autoxide_kernel::db::AllTenants<'_>,
        tenant: autoxide_kernel::db::TenantKey,
        id: Uuid,
        kind: Kind,
    ) -> Option<autoxide_kernel::tenancy::TenantContext> {
        let opened = self
            .tenants
            .open_other_tenant(TenantId::from_uuid(tenant.as_uuid()), &REMIND_REASON)
            .await;
        let error = match opened {
            Ok(context) => match action(context.status()) {
                Action::Remind => return Some(context),
                Action::Later => return None,
                Action::Forget => {
                    if let Err(error) = forget(sweep, id, kind).await {
                        tracing::warn!(%id, %error, "cannot stop reminders of a merged or deleted tenant's row");
                    }
                    return None;
                }
            },
            Err(error) => error,
        };
        if error.code() == "tenant_not_found" {
            if let Err(error) = forget(sweep, id, kind).await {
                tracing::warn!(%id, %error, "cannot stop reminders of a deleted tenant's row");
            }
        } else {
            tracing::warn!(%id, %error, "cannot open the tenant of a privacy reminder; retried next run");
        }
        None
    }
}

/// Việc với một dòng tới hạn nhắc, theo trạng thái khách của nó.
#[derive(Debug, PartialEq, Eq)]
enum Action {
    /// Ghi lời nhắc.
    Remind,
    /// Để lượt sau.
    Later,
    /// Bỏ lịch nhắc của dòng.
    Forget,
}

fn action(status: TenantStatus) -> Action {
    match status {
        // Khách đang dời / đang tách gộp (đóng băng là bảo trì), hay đang khởi tạo: không ghi gì vào khách đó lúc này
        // (event ghi trong lúc chép sẽ ở lại khách nguồn), để lượt sau.
        TenantStatus::Moving | TenantStatus::Provisioning | TenantStatus::Maintenance => {
            Action::Later
        }
        // Khách đã gộp vào khách khác hay đã xoá hẳn: dòng ở đây không còn là của khách nào đang chạy (bản ở khách nhận
        // có lịch nhắc riêng) — bỏ lịch nhắc của dòng. Khách dựng dở bị bỏ (`abandoned`) chỉ còn chờ xoá hẳn.
        TenantStatus::Merged | TenantStatus::Deleted | TenantStatus::Abandoned => Action::Forget,
        // Đang chạy hay bị tạm khoá: hạn luật định vẫn chạy, vẫn nhắc.
        _ => Action::Remind,
    }
}

/// Bỏ lịch nhắc của một dòng (khách của nó không còn).
async fn forget(
    sweep: &autoxide_kernel::db::AllTenants<'_>,
    id: Uuid,
    kind: Kind,
) -> Result<(), Error> {
    let transaction = sweep.begin_write().await?;
    match kind {
        Kind::Request => {
            transaction
                .update::<Request>()
                .set(Request::REMIND_AT, None::<Timestamp>)
                .filter(Request::ID.eq(id))
                .exec()
                .await?;
        }
        Kind::Breach => {
            transaction
                .update::<Breach>()
                .set(Breach::REMIND_AT, None::<Timestamp>)
                .filter(Breach::ID.eq(id))
                .exec()
                .await?;
        }
        Kind::Dossier => {
            transaction
                .update::<Dossier>()
                .set(Dossier::REMIND_AT, None::<Timestamp>)
                .filter(Dossier::ID.eq(id))
                .exec()
                .await?;
        }
    }
    transaction.commit().await
}

impl PrivacyService {
    /// Nhắc yêu cầu `id` nếu tới mốc; `true` khi đã ghi event.
    pub(crate) async fn remind_request(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        id: Uuid,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let request = transaction
            .find::<Request>()
            .filter(Request::ID.eq(id))
            .filter(Request::REMIND_AT.lte(Some(at)))
            .for_update()
            .one()
            .await?;
        let Some(request) = request else {
            transaction.rollback().await?;
            return Ok(false);
        };
        let fired_at = request.remind_at;
        let deadlines =
            crate::request_deadlines::pending(&request, self.rules.at(request.received_at));
        let next = next_reminder(&deadlines, at);
        transaction
            .update::<Request>()
            .set(Request::REMIND_AT, next)
            .filter(Request::ID.eq(id))
            .exec()
            .await?;
        let fired = match deadline(id, &deadlines, fired_at, at) {
            Some(deadline) => {
                let event = events::RequestDeadline(deadline);
                let subject = events::request_subject(id);
                self.outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
                true
            }
            None => false,
        };
        transaction.commit().await?;
        Ok(fired)
    }

    /// Nhắc việc báo sự cố `id` nếu tới mốc; `true` khi đã ghi event.
    pub(crate) async fn remind_breach(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        id: Uuid,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let breach = transaction
            .find::<Breach>()
            .filter(Breach::ID.eq(id))
            .filter(Breach::REMIND_AT.lte(Some(at)))
            .for_update()
            .one()
            .await?;
        let Some(breach) = breach else {
            transaction.rollback().await?;
            return Ok(false);
        };
        let fired_at = breach.remind_at;
        let deadlines = if breach.closed_at.is_some() {
            Vec::new()
        } else {
            crate::breaches::pending(&breach, self.rules.at(breach.detected_at))
        };
        let next = next_reminder(&deadlines, at);
        transaction
            .update::<Breach>()
            .set(Breach::REMIND_AT, next)
            .filter(Breach::ID.eq(id))
            .exec()
            .await?;
        let fired = match deadline(id, &deadlines, fired_at, at) {
            Some(deadline) => {
                let event = events::BreachDeadline(deadline);
                let subject = events::breach_subject(id);
                self.outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
                true
            }
            None => false,
        };
        transaction.commit().await?;
        Ok(fired)
    }
}

/// Nội dung lời nhắc: hạn ứng với mốc vừa tới (sắp tới hạn, hay đúng hạn); mốc không ứng với hạn nào (nhắc ngay khi ghi
/// trễ, hạn bị rút ngắn, mốc bản cũ đặt) thì hạn đã qua muộn nhất, hay hạn gần nhất chưa tới. Không còn hạn nào thì không nhắc.
fn deadline(
    id: Uuid,
    deadlines: &[Due],
    fired_at: Option<Timestamp>,
    at: Timestamp,
) -> Option<Deadline> {
    let matched = fired_at
        .and_then(|point| deadlines.iter().find(|due| due.at == point || due.warn_at == point));
    // Không ứng với mốc nào: hạn muộn nhất đã qua (việc phải làm đã trễ, không chỉ câu trả lời đầu), chưa hạn nào qua thì hạn gần nhất.
    let passed = || deadlines.iter().filter(|due| due.at <= at).max_by_key(|due| due.at);
    let due_at = matched.or_else(passed).or_else(|| deadlines.iter().min_by_key(|due| due.at))?.at;
    Some(Deadline { id, due_at, overdue: due_at <= at })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viec_theo_trang_thai_khach() {
        assert_eq!(action(TenantStatus::Active), Action::Remind);
        assert_eq!(action(TenantStatus::Suspended), Action::Remind);
        for status in [TenantStatus::Moving, TenantStatus::Provisioning, TenantStatus::Maintenance]
        {
            assert_eq!(action(status), Action::Later, "{status:?}");
        }
        for status in [TenantStatus::Merged, TenantStatus::Deleted] {
            assert_eq!(action(status), Action::Forget, "{status:?}");
        }
    }
}
