//! Sổ sự cố vi phạm / lộ lọt dữ liệu cá nhân (Luật 91/2025/QH15 Điều 23; Nghị định 356/2025/NĐ-CP Điều 28, 29): ghi
//! nhận, mức độ, hạn báo cơ quan chuyên trách (luôn có) và hạn báo chủ thể (khi có dữ liệu vị trí / sinh trắc học),
//! ghi lại lúc đã báo. Thời hạn lấy từ bảng `rules/vn.json` theo ngày phát hiện.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::entity::Breach;
use crate::events::{self, BreachSnapshot};
use crate::permissions::{BREACHES_MANAGE, BREACHES_READ};
use crate::rules::RuleVersion;
use crate::service::{
    PrivacyService, data_kinds, first_reminder, invalid, keep_due, next_reminder, one_of,
    past_moment, staff, text,
};

pub(crate) const SEVERITIES: [&str; 4] = ["low", "medium", "high", "critical"];
pub(crate) const OPEN: &str = "open";
pub(crate) const CONTAINED: &str = "contained";
pub(crate) const CLOSED: &str = "closed";
pub(crate) const STATUSES: [&str; 3] = [OPEN, CONTAINED, CLOSED];
/// Ai được báo.
pub(crate) const TARGETS: [&str; 2] = ["authority", "subjects"];
/// Cách báo chủ thể: từng người, hay công khai khi không gửi kịp (Nghị định 356/2025 Điều 29 khoản 3).
pub(crate) const METHODS: [&str; 2] = ["individual", "public"];

/// Nội dung của một sự cố (Nghị định 356/2025 Điều 28 khoản 1).
#[derive(Debug, Clone, Default)]
pub(crate) struct BreachInput {
    pub title: String,
    pub description: String,
    pub severity: String,
    pub data_kinds: Vec<String>,
    pub sensitive: bool,
    pub special_data: bool,
    pub subjects_affected: Option<i64>,
    pub records_affected: Option<i64>,
    pub occurred_at: Option<Timestamp>,
    pub detected_at: Option<Timestamp>,
    pub consequences: String,
    pub measures: String,
    pub contact: String,
}

/// Thay đổi một sự cố; trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct BreachChanges {
    pub title: Option<String>,
    pub description: Option<String>,
    pub severity: Option<String>,
    pub data_kinds: Option<Vec<String>>,
    pub sensitive: Option<bool>,
    pub special_data: Option<bool>,
    pub subjects_affected: Option<i64>,
    pub records_affected: Option<i64>,
    pub consequences: Option<String>,
    pub measures: Option<String>,
    pub contact: Option<String>,
    pub status: Option<String>,
    /// Số / ký hiệu biên bản xác nhận vi phạm; đặt cùng `confirmed_at`.
    pub confirmation_reference: Option<String>,
    /// Lúc lập biên bản; không ở tương lai.
    pub confirmed_at: Option<Timestamp>,
}

/// Một lần báo.
#[derive(Debug, Clone)]
pub(crate) struct NotificationInput {
    pub target: String,
    pub notified_at: Option<Timestamp>,
    pub reference: Option<String>,
    pub method: Option<String>,
}

impl PrivacyService {
    /// Ghi một sự cố. Cần `privacy.breaches.manage` ở nút gốc.
    pub(crate) async fn record_breach(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: BreachInput,
    ) -> Result<Breach, Error> {
        staff(principal, &BREACHES_MANAGE)?;
        let at = Timestamp::now();
        let mut problems = Vec::new();
        let title = text(&mut problems, "title", &input.title, 1, 200);
        let description = text(&mut problems, "description", &input.description, 1, 20_000);
        one_of(&mut problems, "severity", &input.severity, &SEVERITIES);
        let kinds = data_kinds(&mut problems, &input.data_kinds);
        counts(&mut problems, input.subjects_affected, input.records_affected);
        let detected_at = past_moment(&mut problems, "detected_at", input.detected_at, at);
        if input.occurred_at.is_some_and(|occurred| occurred > detected_at) {
            problems.push(FieldError::new(
                "occurred_at",
                "range",
                "must not be after `detected_at`",
            ));
        }
        let consequences = text(&mut problems, "consequences", &input.consequences, 0, 20_000);
        let measures = text(&mut problems, "measures", &input.measures, 0, 20_000);
        let contact = text(&mut problems, "contact", &input.contact, 1, 500);
        invalid(problems)?;
        let rules = self.rules.at(detected_at);
        let mut breach = Breach {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            title,
            description,
            severity: input.severity,
            data_kinds: kinds,
            sensitive: input.sensitive,
            special_data: input.special_data,
            subjects_affected: input.subjects_affected,
            records_affected: input.records_affected,
            occurred_at: input.occurred_at,
            detected_at,
            consequences,
            measures,
            contact,
            status: OPEN.to_owned(),
            authority_due_at: detected_at,
            authority_notified_at: None,
            authority_reference: None,
            subjects_due_at: None,
            subjects_notified_at: None,
            subjects_notice_method: None,
            subjects_individually_notified_at: None,
            remind_at: None,
            rule_version: rules.effective_from.clone(),
            created_by: Some(principal.user_id()),
            created_at: at,
            updated_at: at,
            closed_at: None,
            confirmation_reference: None,
            confirmed_at: None,
        };
        plan(&mut breach, rules, at);
        let lead = Duration::from_hours(rules.reminders.breach_hours_before);
        breach.remind_at = first_reminder(&pending(&breach), lead, at);
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(breach.clone()).exec().await?;
        let event = events::BreachRecorded(Change::created(BreachSnapshot::from(&breach)));
        let subject = events::breach_subject(breach.id);
        self.outbox.record(&transaction, tenant, Actor::from(principal), subject, &event).await?;
        transaction.commit().await?;
        tracing::warn!(breach_id = %breach.id, severity = %breach.severity, "personal data breach recorded");
        Ok(breach)
    }

    /// Một trang sự cố, mới trước theo mặc định; lọc theo trạng thái. Cần `privacy.breaches.read` ở nút gốc.
    pub(crate) async fn list_breaches(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        status: Option<String>,
        page: &PageRequest,
    ) -> Result<Page<Breach>, Error> {
        staff(principal, &BREACHES_READ)?;
        let read = tenant.db().read();
        let mut find = read.find::<Breach>();
        if let Some(status) = status {
            let mut problems = Vec::new();
            one_of(&mut problems, "status", &status, &STATUSES);
            invalid(problems)?;
            find = find.filter(Breach::STATUS.eq(status));
        }
        find.page(Breach::ID, page).await
    }

    /// Sự cố `id`. Cần `privacy.breaches.read` ở nút gốc.
    pub(crate) async fn get_breach(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Breach, Error> {
        staff(principal, &BREACHES_READ)?;
        tenant
            .db()
            .read()
            .find::<Breach>()
            .filter(Breach::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| breach_not_found(id))
    }

    /// Sửa nội dung, mức độ, trạng thái (`open` → `contained` → `closed`). Đóng khi chưa báo đủ bị từ chối
    /// (`privacy.breach_notification_pending`); sự cố đã đóng không sửa được. Cần `privacy.breaches.manage` ở nút
    /// gốc.
    pub(crate) async fn update_breach(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: BreachChanges,
    ) -> Result<Breach, Error> {
        staff(principal, &BREACHES_MANAGE)?;
        let mut problems = Vec::new();
        let title = changes.title.map(|value| text(&mut problems, "title", &value, 1, 200));
        let description =
            changes.description.map(|value| text(&mut problems, "description", &value, 1, 20_000));
        if let Some(severity) = &changes.severity {
            one_of(&mut problems, "severity", severity, &SEVERITIES);
        }
        if let Some(status) = &changes.status {
            one_of(&mut problems, "status", status, &STATUSES);
        }
        let kinds = changes.data_kinds.map(|kinds| data_kinds(&mut problems, &kinds));
        counts(&mut problems, changes.subjects_affected, changes.records_affected);
        let consequences = changes
            .consequences
            .map(|value| text(&mut problems, "consequences", &value, 0, 20_000));
        let measures =
            changes.measures.map(|value| text(&mut problems, "measures", &value, 0, 20_000));
        let contact = changes.contact.map(|value| text(&mut problems, "contact", &value, 1, 500));
        let confirmation =
            check_confirmation(&mut problems, changes.confirmation_reference, changes.confirmed_at);
        invalid(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let before = open_breach(&transaction, id).await?;
        let mut after = before.clone();
        let at = Timestamp::now();
        after.title = title.unwrap_or(after.title);
        after.description = description.unwrap_or(after.description);
        after.severity = changes.severity.unwrap_or(after.severity);
        after.data_kinds = kinds.unwrap_or(after.data_kinds);
        after.sensitive = changes.sensitive.unwrap_or(after.sensitive);
        after.special_data = changes.special_data.unwrap_or(after.special_data);
        // Bỏ cờ dữ liệu vị trí / sinh trắc học sau khi hạn báo chủ thể đã qua mà chưa báo: sẽ xoá nghĩa vụ đã trễ.
        if before.special_data
            && !after.special_data
            && before.subjects_notified_at.is_none()
            && before.subjects_due_at.is_some_and(|due| due <= at)
        {
            return Err(Error::conflict(
                "privacy.breach_notification_overdue",
                "The subjects of breach `{id}` were due to be notified already; record that notification first.",
            )
            .with_param("id", id));
        }
        after.subjects_affected = changes.subjects_affected.or(after.subjects_affected);
        after.records_affected = changes.records_affected.or(after.records_affected);
        after.consequences = consequences.unwrap_or(after.consequences);
        after.measures = measures.unwrap_or(after.measures);
        after.contact = contact.unwrap_or(after.contact);
        after.status = changes.status.unwrap_or(after.status);
        if let Some((reference, confirmed_at)) = confirmation {
            if confirmed_at < after.detected_at {
                return Err(Error::validation(vec![FieldError::new(
                    "confirmed_at",
                    "range",
                    "must not be before `detected_at`",
                )]));
            }
            after.confirmation_reference = Some(reference);
            after.confirmed_at = Some(confirmed_at);
        }
        // Hạn báo chủ thể đổi theo `special_data`: tính lại TRƯỚC khi xem còn hạn nào chưa báo.
        let rules = self.rules.at(after.detected_at);
        plan(&mut after, rules, at);
        // Vừa bật `special_data` mà hạn báo chủ thể đã qua (phát hiện từ lâu): nhắc ngay ở lượt job kế.
        if after.special_data && !before.special_data {
            let lead = Duration::from_hours(rules.reminders.breach_hours_before);
            let first = first_reminder(&pending(&after), lead, at);
            after.remind_at = keep_due(after.remind_at, first, at).or(first);
        }
        if after.status == CLOSED {
            if !pending(&after).is_empty() || awaiting_individual(&after) {
                return Err(Error::conflict(
                    "privacy.breach_notification_pending",
                    "Breach `{id}` cannot be closed before the authority (and the subjects, when required) are notified, \
                     and after a public notice, before each subject is notified too.",
                )
                .with_param("id", id));
            }
            // Bên kiểm soát phải lập biên bản xác nhận vi phạm (Luật 91/2025/QH15 Điều 23 khoản 2).
            if after.confirmed_at.is_none() {
                return Err(Error::conflict(
                    "privacy.breach_confirmation_missing",
                    "Breach `{id}` cannot be closed before the report confirming it is recorded \
                     (`confirmation_reference`, `confirmed_at`).",
                )
                .with_param("id", id));
            }
            after.closed_at = Some(at);
        }
        after.updated_at = at;
        if after.closed_at.is_some() {
            after.remind_at = None;
        }
        self.save_breach(&transaction, tenant, principal, &before, &after).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Ghi đã báo cơ quan chuyên trách (`authority`, kèm số tiếp nhận nếu có) hay chủ thể (`subjects`, từng người hay
    /// công khai; sau công khai thì thêm một lần từng người). Cần `privacy.breaches.manage` ở nút gốc.
    pub(crate) async fn record_notification(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: NotificationInput,
    ) -> Result<Breach, Error> {
        staff(principal, &BREACHES_MANAGE)?;
        let at = Timestamp::now();
        let mut problems = Vec::new();
        one_of(&mut problems, "target", &input.target, &TARGETS);
        let notified_at = past_moment(&mut problems, "notified_at", input.notified_at, at);
        let reference =
            input.reference.map(|value| text(&mut problems, "reference", &value, 1, 200));
        match (input.target.as_str(), &input.method) {
            ("subjects", Some(method)) => one_of(&mut problems, "method", method, &METHODS),
            ("subjects", None) => problems.push(FieldError::new(
                "method",
                "required",
                "is required when notifying the subjects: `individual` or `public`",
            )),
            (_, Some(_)) => problems.push(FieldError::new(
                "method",
                "not_allowed",
                "is only for notifications to the subjects",
            )),
            _ => {}
        }
        invalid(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let before = open_breach(&transaction, id).await?;
        if notified_at < before.detected_at {
            return Err(Error::validation(vec![FieldError::new(
                "notified_at",
                "range",
                "must not be before `detected_at`",
            )]));
        }
        // Báo chủ thể: lần đầu (đúng hạn) từng người hay công khai; sau công khai vẫn phải gửi từng người (Nghị định
        // 356/2025 Điều 29 khoản 3) — lần đó ghi riêng, không ghi đè lần công khai.
        let already = match (input.target.as_str(), input.method.as_deref()) {
            ("authority", _) => before.authority_notified_at.is_some(),
            (_, Some("individual")) => before.subjects_individually_notified_at.is_some(),
            _ => before.subjects_notified_at.is_some(),
        };
        if already {
            return Err(Error::conflict(
                "privacy.breach_already_notified",
                "The `{target}` notification of breach `{id}` is already recorded; it cannot be overwritten.",
            )
            .with_param("target", &input.target)
            .with_param("id", id));
        }
        if input.target != "authority"
            && before.subjects_notified_at.is_some_and(|public| notified_at < public)
        {
            return Err(Error::validation(vec![FieldError::new(
                "notified_at",
                "range",
                "must not be before the public notice to the subjects",
            )]));
        }
        let mut after = before.clone();
        if input.target == "authority" {
            after.authority_notified_at = Some(notified_at);
            after.authority_reference = reference.or(after.authority_reference);
        } else {
            if after.subjects_notified_at.is_none() {
                after.subjects_notified_at = Some(notified_at);
                after.subjects_notice_method.clone_from(&input.method);
            }
            if input.method.as_deref() == Some("individual") {
                after.subjects_individually_notified_at = Some(notified_at);
            }
        }
        after.updated_at = at;
        let rules = self.rules.at(after.detected_at);
        plan(&mut after, rules, at);
        self.save_breach(&transaction, tenant, principal, &before, &after).await?;
        transaction.commit().await?;
        Ok(after)
    }

    async fn save_breach(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        before: &Breach,
        after: &Breach,
    ) -> Result<(), Error> {
        transaction
            .update::<Breach>()
            .set(Breach::TITLE, after.title.clone())
            .set(Breach::DESCRIPTION, after.description.clone())
            .set(Breach::SEVERITY, after.severity.clone())
            .set(Breach::DATA_KINDS, after.data_kinds.clone())
            .set(Breach::SENSITIVE, after.sensitive)
            .set(Breach::SPECIAL_DATA, after.special_data)
            .set(Breach::SUBJECTS_AFFECTED, after.subjects_affected)
            .set(Breach::RECORDS_AFFECTED, after.records_affected)
            .set(Breach::CONSEQUENCES, after.consequences.clone())
            .set(Breach::MEASURES, after.measures.clone())
            .set(Breach::CONTACT, after.contact.clone())
            .set(Breach::STATUS, after.status.clone())
            .set(Breach::AUTHORITY_NOTIFIED_AT, after.authority_notified_at)
            .set(Breach::AUTHORITY_REFERENCE, after.authority_reference.clone())
            .set(Breach::SUBJECTS_DUE_AT, after.subjects_due_at)
            .set(Breach::SUBJECTS_NOTIFIED_AT, after.subjects_notified_at)
            .set(Breach::SUBJECTS_NOTICE_METHOD, after.subjects_notice_method.clone())
            .set(Breach::SUBJECTS_INDIVIDUALLY_NOTIFIED_AT, after.subjects_individually_notified_at)
            .set(Breach::REMIND_AT, after.remind_at)
            .set(Breach::UPDATED_AT, after.updated_at)
            .set(Breach::CLOSED_AT, after.closed_at)
            .set(Breach::CONFIRMATION_REFERENCE, after.confirmation_reference.clone())
            .set(Breach::CONFIRMED_AT, after.confirmed_at)
            .filter(Breach::ID.eq(after.id))
            .exec()
            .await?;
        let change = Change::updated(BreachSnapshot::from(before), BreachSnapshot::from(after));
        let event = events::BreachUpdated(change);
        let subject = events::breach_subject(after.id);
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, &event).await
    }
}

/// Đặt hạn báo (cơ quan: luôn; chủ thể: khi có dữ liệu vị trí / sinh trắc học) và lần nhắc kế tiếp.
pub(crate) fn plan(breach: &mut Breach, rules: &RuleVersion, now: Timestamp) {
    breach.authority_due_at =
        breach.detected_at + Duration::from_hours(rules.breach.authority_hours);
    breach.subjects_due_at = breach.special_data.then(|| {
        breach.detected_at + Duration::from_hours(rules.breach.special_data_subjects_hours)
    });
    breach.remind_at = if breach.closed_at.is_some() {
        None
    } else {
        let lead = Duration::from_hours(rules.reminders.breach_hours_before);
        keep_due(breach.remind_at, next_reminder(&pending(breach), lead, now), now)
    };
}

/// Hạn báo chưa xong.
pub(crate) fn pending(breach: &Breach) -> Vec<Timestamp> {
    let mut deadlines = Vec::new();
    if breach.authority_notified_at.is_none() {
        deadlines.push(breach.authority_due_at);
    }
    if let (Some(due), None) = (breach.subjects_due_at, breach.subjects_notified_at) {
        deadlines.push(due);
    }
    deadlines
}

/// Đã báo chủ thể công khai mà chưa gửi từng người (Nghị định 356/2025 Điều 29 khoản 3 điểm b: gửi ngay khi điều kiện
/// kỹ thuật cho phép). Không có hạn cố định nên không nhắc theo hạn; chỉ chặn đóng sự cố.
pub(crate) fn awaiting_individual(breach: &Breach) -> bool {
    breach.subjects_notice_method.as_deref() == Some("public")
        && breach.subjects_individually_notified_at.is_none()
}

/// Biên bản xác nhận: số / ký hiệu (1 tới 200 ký tự) và lúc lập (không ở tương lai) đi cùng nhau.
fn check_confirmation(
    problems: &mut Vec<FieldError>,
    reference: Option<String>,
    confirmed_at: Option<Timestamp>,
) -> Option<(String, Timestamp)> {
    match (reference, confirmed_at) {
        (None, None) => None,
        (Some(reference), Some(confirmed_at)) => {
            let reference = text(problems, "confirmation_reference", &reference, 1, 200);
            // Cho lệch đồng hồ 5 phút như các mốc khác.
            if confirmed_at > Timestamp::now() + Duration::from_mins(5) {
                problems.push(FieldError::new(
                    "confirmed_at",
                    "range",
                    "must not be in the future",
                ));
            }
            Some((reference, confirmed_at))
        }
        (reference, _) => {
            let field = if reference.is_some() { "confirmed_at" } else { "confirmation_reference" };
            problems.push(FieldError::new(
                field,
                "required",
                "is required with the other field of the confirmation report",
            ));
            None
        }
    }
}

/// Xoá hồ sơ sự cố đã đóng quá hạn lưu, ở mọi khách (cả khách đã xoá hẳn: sổ sự cố được giữ lại sau khi xoá khách).
/// Hạn: [`crate::rules::Rules::breach_keep_days`]. Trả số dòng đã xoá.
pub(crate) async fn purge_expired(
    sweep: &autoxide_kernel::db::AllTenants<'_>,
    rules: &crate::rules::Rules,
) -> Result<u64, Error> {
    let cutoff = Timestamp::now() - Duration::from_days(i64::from(rules.breach_keep_days()));
    let transaction = sweep.begin_write().await?;
    let deleted =
        transaction.delete::<Breach>().filter(Breach::CLOSED_AT.lte(Some(cutoff))).exec().await?;
    transaction.commit().await?;
    Ok(deleted)
}

fn counts(problems: &mut Vec<FieldError>, subjects: Option<i64>, records: Option<i64>) {
    for (field, value) in [("subjects_affected", subjects), ("records_affected", records)] {
        if value.is_some_and(|value| value < 0) {
            problems.push(FieldError::new(field, "range", "must not be negative"));
        }
    }
}

/// Sự cố chưa đóng, khoá dòng tới hết transaction.
async fn open_breach(transaction: &TenantTx, id: Uuid) -> Result<Breach, Error> {
    let breach = transaction
        .find::<Breach>()
        .filter(Breach::ID.eq(id))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| breach_not_found(id))?;
    if breach.closed_at.is_some() {
        return Err(Error::conflict(
            "privacy.breach_closed",
            "Breach `{id}` is closed and cannot change.",
        )
        .with_param("id", id));
    }
    Ok(breach)
}

pub(crate) fn breach_not_found(id: Uuid) -> Error {
    Error::not_found("privacy.breach_not_found", "There is no breach record `{id}`.")
        .with_param("id", id)
}
