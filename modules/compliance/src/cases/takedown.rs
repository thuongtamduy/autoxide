//! Luồng thông báo – phản đối khi chủ thể quyền tác giả yêu cầu gỡ nội dung trên dịch vụ lưu trữ nội dung (NĐ
//! 17/2023/NĐ-CP Điều 114 khoản 1, sửa bởi NĐ 134/2026/NĐ-CP — hạn là dữ liệu của quy tắc `cases.deadlines`,
//! khoá `notice_and_takedown`):
//!
//! 1. Vụ `ip_infringement` của người báo `rights_holder` có đích: hạn tạm gỡ (`restrict_due_at`, 72 giờ). Người xử
//!    lý xem chứng cứ rồi tạm gỡ (`restrict`); quá hạn chưa gỡ thì lịch hằng giờ nhắc một lần (`step = restrict`).
//! 2. Tạm gỡ: mở hạn phản đối (`objection_due_at`, 10 ngày làm việc). Bên bị yêu cầu thấy vụ qua
//!    `GET /respondent/cases` (event `compliance.case_updated`).
//! 3. Bên bị yêu cầu phản đối (`POST /cases/{id}/objections`) trước hạn: đích được khôi phục ngay (luật cho 72 giờ),
//!    văn bản phản đối được chuyển cho người báo qua mail; vụ ở lại cho người xử lý — tranh chấp tiếp do hai bên tự
//!    giải quyết hay cơ quan có thẩm quyền.
//! 4. Hết hạn không bị phản đối: lịch hằng giờ quyết `upheld` (gỡ hẳn), ghi lý do và mail người báo.
//!
//! Yêu cầu của cơ quan có thẩm quyền (Điều 113, 24 giờ) đi đường `authority` sẵn có, không qua luồng này.

use super::*;

pub(crate) const OBJECTION_MAIL: MailTemplate = MailTemplate::new(
    "compliance.mail.case_objection",
    "The reported party objects to your report {reference}",
    "The reported party objected to the removal requested in {reference}; the content is shown again, as \
     the law requires. Their objection:\n\n{objection}\n\nYou may take the dispute to a competent authority \
     or a court.\n",
);

pub(crate) const TAKEDOWN_RESPONDENT_MAIL: MailTemplate = MailTemplate::new(
    "compliance.mail.case_takedown_respondent",
    "Your content {target} was temporarily removed ({reference})",
    "Your content {target} was temporarily removed at the request of a copyright holder (case {reference}). \
     You may object until {due} (UTC) with your reasons and evidence: POST /api/v1/compliance/cases/{id}/\
     objections, or from your list of cases. Without an objection by then it is removed for good.\n",
);

pub(crate) const TAKEDOWN_REPORTER_MAIL: MailTemplate = MailTemplate::new(
    "compliance.mail.case_takedown_reporter",
    "The content you reported was temporarily removed ({reference})",
    "The content of your report {reference} was temporarily removed. The other party may object until {due} \
     (UTC); without an objection it is removed for good.\n",
);

/// Vụ theo luồng thông báo – phản đối: người báo là chủ thể quyền, có đích, và quyền nêu ra là quyền tác giả / quyền
/// liên quan (`rights[].kind` thuộc `right_kinds`) — nhãn hiệu, sáng chế không theo Điều 114.
pub(super) fn applies(
    flow: &Takedown,
    reporter_kind: &str,
    target: &str,
    rights: &[Value],
) -> bool {
    reporter_kind == "rights_holder"
        && !target.is_empty()
        && rights.iter().any(|item| {
            item.get("kind")
                .and_then(Value::as_str)
                .is_some_and(|kind| flow.right_kinds.iter().any(|allowed| allowed == kind))
        })
}

fn objection_closed() -> Error {
    Error::conflict(
        "compliance.objection_closed",
        "This case takes no objection now: the content is not temporarily removed at the request of a rights \
         holder, the objection period is over, or an objection was already made.",
    )
}

impl ComplianceService {
    /// Hạn phản đối của vụ `row` khi tạm gỡ đích lúc `at`; `None`: vụ không theo luồng thông báo – phản đối, hay
    /// bên bị yêu cầu đã phản đối (tạm gỡ lại sau đó không mở hạn mới).
    pub(super) async fn objection_due(
        &self,
        tenant: &TenantContext,
        row: &case::Model,
        at: Timestamp,
    ) -> Result<Option<Timestamp>, Error> {
        if row.objected_at.is_some() {
            return Ok(None);
        }
        let rules = self.case_deadlines(tenant, &row.kind, at).await?;
        let rights: Vec<Value> = serde_json::from_str(&row.rights).unwrap_or_default();
        Ok(rules
            .takedown
            .filter(|flow| applies(flow, &row.reporter_kind, &row.target, &rights))
            .map(|flow| {
                add_working_days(
                    at,
                    flow.objection_working_days,
                    &rules.holidays,
                    rules.utc_offset_minutes,
                )
            }))
    }

    /// Chặn việc làm mất quyền phản đối của bên bị yêu cầu (NĐ 17/2023 Điều 114): quyết vi phạm hay ẩn lại đích
    /// khi hạn phản đối còn mở, hay sau khi họ đã phản đối (tranh chấp tiếp do cơ quan có thẩm quyền / toà án —
    /// yêu cầu của cơ quan là vụ `authority` riêng).
    pub(super) fn check_objection_right(row: &case::Model, hides: bool) -> Result<(), Error> {
        if !hides {
            return Ok(());
        }
        if row.objection_due_at.is_some_and(|due| now() <= due) {
            return Err(Error::conflict(
                "compliance.objection_pending",
                "The reported party may still object until {due}; decide after that, or on a request of a \
                 competent authority.",
            )
            .with_param("due", row.objection_due_at.map(|due| due.to_string()).unwrap_or_default()));
        }
        if row.objected_at.is_some() {
            return Err(Error::conflict(
                "compliance.objection_made",
                "The reported party objected; the content stays shown unless a competent authority or a court \
                 decides otherwise (open a case of the authority).",
            ));
        }
        Ok(())
    }

    /// Báo bên bị yêu cầu (chủ đối tượng) và người báo rằng đích đã bị tạm gỡ, kèm hạn phản đối (NĐ 17/2023 Điều
    /// 114: thông báo cho bên yêu cầu và bên bị yêu cầu). Lỗi gửi chỉ ghi log.
    pub(super) async fn mail_takedown(&self, tenant: &TenantContext, row: &case::Model) {
        let (Some(mailer), Some(due)) = (self.mailer.clone(), row.objection_due_at) else {
            return;
        };
        let language = self.language(tenant).await;
        let (reference, due) = (reference(row.id), due.format("%Y-%m-%d %H:%M").to_string());
        let mut to: Vec<String> = Vec::new();
        if let Some(users) = &self.users {
            let listed = tenant
                .db()
                .read()
                .find::<case_respondent::Model>()
                .filter(case_respondent::Model::CASE_ID.eq(row.id))
                .all()
                .await
                .unwrap_or_default();
            for item in listed {
                if let Ok(Some(user)) = users.find(tenant, item.user_id).await {
                    to.push(user.email);
                }
            }
        }
        for email in to {
            let mut mail = TAKEDOWN_RESPONDENT_MAIL.mail(
                &email,
                &self.translations,
                language,
                &[
                    ("reference", &reference),
                    ("target", &row.target),
                    ("due", &due),
                    ("id", &row.id.to_string()),
                ],
            );
            mail.dedupe_key = Some(format!("compliance.case:{}:takedown:{email}", row.id));
            if let Err(error) = mailer.send(tenant, mail).await {
                tracing::warn!(case_id = %row.id, error = %error, "cannot queue the takedown mail");
            }
        }
        if let Some(email) = row.reporter_email.as_deref() {
            let mut mail = TAKEDOWN_REPORTER_MAIL.mail(
                email,
                &self.translations,
                language,
                &[("reference", &reference), ("due", &due)],
            );
            mail.dedupe_key = Some(format!("compliance.case:{}:takedown", row.id));
            if let Err(error) = mailer.send(tenant, mail).await {
                tracing::warn!(case_id = %row.id, error = %error, "cannot queue the takedown mail");
            }
        }
    }

    /// Phản đối của bên bị yêu cầu (chủ đối tượng, người có `compliance.cases.respond` trên nút bị phản ánh)
    /// trong hạn: ghi văn bản phản đối, khôi phục đích, chuyển phản đối cho người báo.
    pub(crate) async fn object_case(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        body: &str,
        files: &[Uuid],
    ) -> Result<case_entry::Model, Error> {
        let before = self.find_case(tenant, id).await?;
        // Không phải bên bị phản ánh: như không có vụ này (không lộ vụ việc của người khác).
        if before.spam_reason.is_some() || !self.is_respondent(tenant, principal, &before).await? {
            return Err(case_not_found());
        }
        check_body(body, files)?;
        let at = now();
        let open = OPEN.contains(&before.status.as_str());
        let in_time = before.objection_due_at.is_some_and(|due| at <= due);
        if !open || !before.restricted || !in_time || before.objected_at.is_some() {
            return Err(objection_closed());
        }
        let line =
            entry(tenant, id, "objection", "respondent", Some(principal.user_id()), body, files);
        let mut after = before.clone();
        after.objected_at = Some(at);
        after.objection_due_at = None;
        after.restricted = false;
        let mut entries = vec![line.clone()];
        entries.push(entry(
            tenant,
            id,
            "restriction",
            "system",
            None,
            "restored: objection of the reported party (Decree 17/2023/ND-CP Article 114)",
            &[],
        ));
        if after.status == "awaiting_response" {
            after.status = "under_review".to_owned();
            entries.push(entry(tenant, id, "status", "system", None, "under_review", &[]));
        }
        let saved = self
            .save_case(tenant, Actor::from(principal), &before, after, entries, Some(false), false)
            .await?;
        self.mail_objection(tenant, &saved, body.trim()).await;
        Ok(line)
    }

    /// Lịch hằng giờ: nhắc vụ quá hạn tạm gỡ (một lần), gỡ hẳn vụ hết hạn phản đối mà không bị phản đối. Trả số
    /// vụ đã xử lý.
    pub(crate) async fn run_takedowns(&self, database: &AllTenants<'_>) -> Result<u64, Error> {
        let at = now();
        let mut done = 0;
        // tenant-scope: việc nền quét mọi khách của database; mỗi vụ sau đó xử lý qua `TenantContext` của đúng khách.
        let expired: Vec<(TenantKey, Uuid)> = database
            .read()
            .find::<case::Model>()
            .filter(case::Model::OBJECTION_DUE_AT.lt(Some(at)))
            .filter(case::Model::STATUS.is_in(open_statuses()))
            .filter(case::Model::RESTRICTED.eq(true))
            .filter(case::Model::OBJECTED_AT.is_null())
            .order_asc(case::Model::ID)
            .select((case::Model::TENANT_ID, case::Model::ID))
            .limit(500)
            .all()
            .await?;
        for (tenant_id, id) in expired {
            let Ok(tenant) = self.tenant(TenantId::from_uuid(tenant_id.as_uuid())).await else {
                continue;
            };
            if self.remove_for_good(&tenant, id, at).await? {
                done += 1;
            }
        }
        // tenant-scope: như trên.
        let late: Vec<(TenantKey, Uuid)> = database
            .read()
            .find::<case::Model>()
            .filter(case::Model::RESTRICT_DUE_AT.lt(Some(at)))
            .filter(case::Model::STATUS.is_in(open_statuses()))
            .filter(case::Model::RESTRICTED.eq(false))
            .filter(case::Model::OBJECTED_AT.is_null())
            .filter(case::Model::SPAM_REASON.is_null())
            .filter(case::Model::OVERDUE_NOTIFIED.is_in(["".to_owned(), "ack".to_owned()]))
            .order_asc(case::Model::ID)
            .select((case::Model::TENANT_ID, case::Model::ID))
            .limit(500)
            .all()
            .await?;
        for (tenant_id, id) in late {
            let Ok(tenant) = self.tenant(TenantId::from_uuid(tenant_id.as_uuid())).await else {
                continue;
            };
            if self.remind_restrict(&tenant, id, at).await? {
                done += 1;
            }
        }
        Ok(done)
    }

    /// Gỡ hẳn vụ `id` hết hạn phản đối: quyết `upheld`, giữ ẩn đích. `false`: vụ đã đổi (job khác làm rồi).
    async fn remove_for_good(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let before = self.find_case(tenant, id).await?;
        let due = before.objection_due_at.filter(|due| *due < at);
        if !OPEN.contains(&before.status.as_str())
            || !before.restricted
            || before.objected_at.is_some()
            || due.is_none()
        {
            return Ok(false);
        }
        // Không ai phản đối được (đích không có chủ, vụ không nêu nút bị phản ánh): để người xử lý quyết.
        let listed = tenant
            .db()
            .read()
            .find::<case_respondent::Model>()
            .filter(case_respondent::Model::CASE_ID.eq(id))
            .exists()
            .await?;
        if !listed && before.respondent_org_id.is_none() {
            return Ok(false);
        }
        let reason = "No objection from the reported party within the objection period after the temporary \
                      removal: removed for good (Decree 17/2023/ND-CP Article 114).";
        let mut after = before.clone();
        let mut entries = Vec::new();
        self.acknowledge(&mut after, &mut entries, tenant);
        after.objection_due_at = None;
        after.status = "decided".to_owned();
        after.decision = "upheld".to_owned();
        after.decision_reason = Some(reason.to_owned());
        after.decided_at = Some(at);
        after.decided_by = None;
        entries.push(entry(
            tenant,
            id,
            "decision",
            "system",
            None,
            format!("upheld: {reason}"),
            &[],
        ));
        let saved = match self
            .save_case(tenant, Actor::system(), &before, after, entries, None, true)
            .await
        {
            Ok(saved) => saved,
            // Người xử lý vừa đổi vụ: lượt sau xét lại.
            Err(error) if error.code() == "precondition_failed" => return Ok(false),
            Err(error) => return Err(error),
        };
        self.mail_decided(tenant, &saved).await;
        Ok(true)
    }

    /// Nhắc một lần vụ quá hạn tạm gỡ (`overdue_notified = restrict`). Điều kiện "còn phải nhắc" nằm ngay trong
    /// `UPDATE … WHERE` (nguyên tử trên cả SQLite và Postgres): hai lượt quét cùng lúc thì đúng một lượt đổi được
    /// dòng. Không so với giá trị vừa đọc — lượt đọc sau khi lượt kia đã commit sẽ thấy `restrict` và từng "claim"
    /// lại được chính giá trị đó, nhắc hai lần.
    async fn remind_restrict(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let claimed = transaction
            .update::<case::Model>()
            .set(case::Model::OVERDUE_NOTIFIED, "restrict".to_owned())
            .filter(case::Model::ID.eq(id))
            .filter(case::Model::OVERDUE_NOTIFIED.is_in(["".to_owned(), "ack".to_owned()]))
            .filter(case::Model::RESTRICTED.eq(false))
            .filter(case::Model::RESTRICT_DUE_AT.lt(Some(at)))
            .filter(case::Model::STATUS.is_in(open_statuses()))
            .filter(case::Model::OBJECTED_AT.is_null())
            .filter(case::Model::SPAM_REASON.is_null())
            .exec()
            .await?;
        // Đọc lại trong cùng transaction ghi: thấy đúng dòng vừa đổi, không phải bản đọc có thể cũ.
        let row = if claimed == 1 {
            transaction.find::<case::Model>().filter(case::Model::ID.eq(id)).one().await?
        } else {
            None
        };
        let Some((row, due_at)) = row.and_then(|row| row.restrict_due_at.map(|due| (row, due)))
        else {
            transaction.rollback().await?;
            return Ok(false);
        };
        let event = events::CaseOverdue {
            case_id: row.id,
            kind: row.kind.clone(),
            status: row.status.clone(),
            step: "restrict".to_owned(),
            due_at,
        };
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::system(),
                Some(format!("compliance.case:{id}")),
                &event,
            )
            .await?;
        transaction.commit().await?;
        self.mail_overdue(tenant, &row, "restrict", due_at).await;
        Ok(true)
    }

    /// Chuyển văn bản phản đối cho người báo (NĐ 17/2023 Điều 114). Lỗi gửi chỉ ghi log.
    async fn mail_objection(&self, tenant: &TenantContext, row: &case::Model, objection: &str) {
        let (Some(mailer), Some(email)) = (self.mailer.clone(), row.reporter_email.as_deref())
        else {
            return;
        };
        let language = self.language(tenant).await;
        let mut mail = OBJECTION_MAIL.mail(
            email,
            &self.translations,
            language,
            &[("reference", &reference(row.id)), ("objection", objection)],
        );
        mail.dedupe_key = Some(format!("compliance.case:{}:objection", row.id));
        if let Err(error) = mailer.send(tenant, mail).await {
            tracing::warn!(case_id = %row.id, error = %error, "cannot queue the objection mail");
        }
    }
}
