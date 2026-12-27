//! Hạn cập nhật hồ sơ đánh giá tác động đã nộp (Luật 91/2025/QH15 Điều 22; Nghị định 356/2025/NĐ-CP Điều 20): core
//! đặt hạn khi chính nó thấy một thay đổi luật bắt cập nhật, rồi job `privacy.remind` nhắc (`privacy.dossier_deadline`).
//!
//! - Mục đích mới (`POST /purposes`): cập nhật định kỳ 06 tháng kể từ lần đầu nộp — hạn là mốc 6, 12, 18… tháng kế
//!   tiếp sau lúc thay đổi (`update_months` của `rules/vn.json`).
//! - Đổi bộ phận / nhân sự phụ trách bảo vệ dữ liệu trong hồ sơ pháp nhân: cập nhật trong 10 ngày (`update_days`).
//!
//! Hạn đang chờ sớm hơn thì giữ (hạn đã qua thì thay bằng hạn mới). Mục đích khai sát mốc 6 tháng thì hạn là chính
//! mốc đó, dù chỉ còn ít ngày: luật tính định kỳ từ lần nộp đầu, không từ lúc thay đổi. Đổi bộ phận / nhân sự phụ trách
//! nội bộ cũng tính là "thay đổi thông tin tổ chức, cá nhân cung cấp dịch vụ bảo vệ dữ liệu" (chặt hơn chữ luật: hồ
//! sơ nêu liên lạc đó). Hạn gắn với bản đã nộp còn hiệu lực của mỗi hồ sơ; lập xong bản mới (bản cũ có
//! `superseded_by`) thì thôi nhắc. Tổ chức lại, đổi ngành nghề, đổi bên xử lý trong sổ của kernel: core không thấy —
//! nhân sự tự theo dõi (`obligations` của quy định).

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::dossiers::SUBMITTED;
use crate::entity::Dossier;
use crate::events::{self, DossierSnapshot};
use crate::service::{Due, PrivacyService, keep_due, next_reminder};

/// Thay đổi đặt hạn cập nhật.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpdateReason {
    /// Phát sinh mục đích xử lý mới (Nghị định 356/2025/NĐ-CP Điều 20 khoản 1 điểm a).
    NewPurpose,
    /// Thay đổi thông tin tổ chức, cá nhân cung cấp dịch vụ bảo vệ dữ liệu cá nhân (Điều 20 khoản 2 điểm b).
    ProtectionContact,
}

impl UpdateReason {
    fn as_str(self) -> &'static str {
        match self {
            UpdateReason::NewPurpose => "new_purpose",
            UpdateReason::ProtectionContact => "protection_contact",
        }
    }
}

impl PrivacyService {
    /// Đặt hạn cập nhật cho mọi bản đã nộp còn hiệu lực của khách, trong `transaction` của thay đổi (khoá dòng hồ sơ).
    pub(crate) async fn dossiers_need_update(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        reason: UpdateReason,
        at: Timestamp,
    ) -> Result<(), Error> {
        let live = transaction
            .find::<Dossier>()
            .filter(Dossier::STATUS.eq(SUBMITTED.to_owned()))
            .filter(Dossier::SUPERSEDED_BY.is_null())
            .for_update()
            .all()
            .await?;
        let rules = self.rules.at(at);
        for before in live {
            let Some(rule) = rules.dossiers.get(&before.kind) else { continue };
            let due = match reason {
                UpdateReason::NewPurpose => match rule.update_months {
                    Some(months) => next_period(transaction, &before, months, at).await?,
                    None => None,
                },
                UpdateReason::ProtectionContact => {
                    rule.update_days.map(|days| at + Duration::from_days(days))
                }
            };
            let Some(due) = due else { continue };
            // Hạn đang chờ sớm hơn thì giữ; hạn đã qua (chưa cập nhật) không chặn hạn của thay đổi mới.
            if before.update_due_at.is_some_and(|current| current <= due && current > at) {
                continue;
            }
            let mut after = before.clone();
            after.update_due_at = Some(due);
            after.update_reason = Some(reason.as_str().to_owned());
            let lead = Duration::from_hours(rules.reminders.dossier_hours_before);
            let first = next_reminder(&[Due::new("update", at, due, lead)], at);
            after.remind_at = keep_due(before.remind_at, first, at);
            after.updated_at = at;
            transaction
                .update::<Dossier>()
                .set(Dossier::UPDATE_DUE_AT, after.update_due_at)
                .set(Dossier::UPDATE_REASON, after.update_reason.clone())
                .set(Dossier::REMIND_AT, after.remind_at)
                .set(Dossier::UPDATED_AT, after.updated_at)
                .filter(Dossier::ID.eq(after.id))
                .exec()
                .await?;
            let change =
                Change::updated(DossierSnapshot::from(&before), DossierSnapshot::from(&after));
            let event = events::DossierUpdated(change);
            let subject = events::dossier_subject(after.series_id);
            self.outbox.record(transaction, tenant, actor, subject, &event).await?;
        }
        Ok(())
    }

    /// Nhắc hạn cập nhật của hồ sơ `id` nếu tới mốc; `true` khi đã ghi event.
    pub(crate) async fn remind_dossier(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let dossier = transaction
            .find::<Dossier>()
            .filter(Dossier::ID.eq(id))
            .filter(Dossier::REMIND_AT.lte(Some(at)))
            .for_update()
            .one()
            .await?;
        let Some(dossier) = dossier else {
            transaction.rollback().await?;
            return Ok(false);
        };
        // Đã có bản mới thay: thôi nhắc.
        let due = dossier.update_due_at.filter(|_| dossier.superseded_by.is_none());
        // Lần này có thể là lời nhắc còn chờ của hạn trước (`keep_due`): hạn mới vẫn được nhắc trước như thường.
        let lead = Duration::from_hours(self.rules.at(at).reminders.dossier_hours_before);
        let next = due.and_then(|due| {
            next_reminder(&[Due { task: "update", at: due, warn_at: due - lead }], at)
        });
        transaction
            .update::<Dossier>()
            .set(Dossier::REMIND_AT, next)
            .filter(Dossier::ID.eq(id))
            .exec()
            .await?;
        let fired = match due {
            Some(due) => {
                let deadline = events::Deadline { id, due_at: due, overdue: due <= at };
                let event = events::DossierDeadline(deadline);
                let subject = events::dossier_subject(dossier.series_id);
                self.outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
                true
            }
            None => false,
        };
        transaction.commit().await?;
        Ok(fired)
    }
}

/// Mốc định kỳ kế tiếp sau `at`: lần nộp đầu của hồ sơ (bản sớm nhất có `submitted_at`) cộng bội của `months` tháng.
async fn next_period(
    transaction: &TenantTx,
    dossier: &Dossier,
    months: i64,
    at: Timestamp,
) -> Result<Option<Timestamp>, Error> {
    let versions = transaction
        .find::<Dossier>()
        .filter(Dossier::SERIES_ID.eq(dossier.series_id))
        .all()
        .await?;
    let Some(first) = versions.iter().filter_map(|version| version.submitted_at).min() else {
        return Ok(None);
    };
    let Ok(months) = i32::try_from(months) else { return Ok(None) };
    // Tối đa 100 năm mốc định kỳ: đủ cho mọi hồ sơ thật, và vòng lặp luôn dừng.
    Ok((1..=1200 / months.max(1))
        .map(|period| crate::rules::add_months(first, period * months))
        .find(|due| *due > at))
}
