//! Nhắc hạn: lịch hằng giờ báo vụ còn mở đã quá hạn xác nhận hay hạn quyết định.

use super::*;
use autoxide_kernel::time::Timestamp;

impl ComplianceService {
    /// Nhắc mọi vụ còn mở đã quá hạn xác nhận hay hạn quyết định trong `database` (lịch hằng giờ):
    /// mỗi mốc một lần (`UPDATE … WHERE <còn phải nhắc>` đổi đúng một dòng). Trả số lần nhắc.
    pub(crate) async fn remind_cases(&self, database: &AllTenants<'_>) -> Result<u64, Error> {
        let at = Timestamp::now();
        // tenant-scope: việc nền quét mọi khách của database; mỗi vụ sau đó xử lý qua `TenantContext` của đúng khách.
        // Nhóm OR là một điều kiện riêng, nối với các điều kiện khác bằng `filter` (AND).
        let due: Vec<(TenantKey, Uuid)> = database
            .read()
            .find::<case::Model>()
            .filter(Cond::any().with(ack_due(at)).with(decide_due(at)))
            .order_asc(case::Model::ID)
            .select((case::Model::TENANT_ID, case::Model::ID))
            .limit(500)
            .all()
            .await?;
        let mut sent = 0;
        for (tenant_id, id) in due {
            let Ok(tenant) = self.tenant(TenantId::from_uuid(tenant_id.as_uuid())).await else {
                continue;
            };
            let transaction = tenant.db().begin_write().await?;
            // Hạn quyết định trước, rồi hạn xác nhận. Điều kiện "còn phải nhắc mốc này" nằm ngay trong
            // `UPDATE … WHERE` (nguyên tử trên cả hai database): hai lượt quét cùng lúc thì đúng một lượt đổi được
            // dòng. Không so với giá trị vừa đọc — bản đọc sau khi lượt kia commit đã mang giá trị mới, "claim"
            // lại được chính nó và nhắc hai lần.
            let mut step = "decide";
            let mut claimed = claim(&transaction, id, step, decide_due(at)).await?;
            if claimed == 0 {
                step = "ack";
                claimed = claim(&transaction, id, step, ack_due(at)).await?;
            }
            // Đọc lại trong cùng transaction ghi: thấy đúng dòng vừa đổi.
            let row = if claimed == 1 {
                transaction.find::<case::Model>().filter(case::Model::ID.eq(id)).one().await?
            } else {
                None
            };
            let Some(row) = row else {
                transaction.rollback().await?;
                continue;
            };
            let due_at = if step == "decide" { row.decide_by } else { row.ack_due_at };
            let event = events::CaseOverdue {
                case_id: row.id,
                kind: row.kind.clone(),
                status: row.status.clone(),
                step: step.to_owned(),
                due_at,
            };
            self.outbox
                .record(
                    &transaction,
                    &tenant,
                    Actor::system(),
                    Some(format!("compliance.case:{id}")),
                    &event,
                )
                .await?;
            transaction.commit().await?;
            sent += 1;
            self.mail_overdue(&tenant, &row, step, due_at).await;
        }
        Ok(sent)
    }

    pub(super) async fn mail_overdue(
        &self,
        tenant: &TenantContext,
        row: &case::Model,
        step: &str,
        due_at: Timestamp,
    ) {
        let (Some(mailer), Some(email)) = (self.mailer.clone(), self.staff_email(tenant).await)
        else {
            return;
        };
        let language = self.language(tenant).await;
        let step_text = match step {
            "ack" => "acknowledge",
            "restrict" => "temporarily remove the target",
            _ => "decide",
        };
        let (reference, due, id) =
            (reference(row.id), due_at.format("%Y-%m-%d %H:%M").to_string(), row.id.to_string());
        let mut mail = OVERDUE_MAIL.mail(
            &email,
            &self.translations,
            language,
            &[
                ("reference", &reference),
                ("kind", &row.kind),
                ("step", step_text),
                ("due", &due),
                ("id", &id),
            ],
        );
        mail.dedupe_key = Some(format!("compliance.case:{}:overdue:{step}", row.id));
        if let Err(error) = mailer.send(tenant, mail).await {
            tracing::warn!(case_id = %row.id, error = %error, "cannot queue the case reminder mail");
        }
    }
}

/// Vụ còn mở, không phải spam, quá hạn xác nhận mà chưa nhắc gì.
fn ack_due(at: Timestamp) -> Cond<case::Model> {
    Cond::all()
        .with(case::Model::STATUS.is_in(open_statuses()))
        .with(case::Model::SPAM_REASON.is_null())
        .with(case::Model::OVERDUE_NOTIFIED.eq(String::new()))
        .with(case::Model::ACKNOWLEDGED_AT.is_null())
        .with(case::Model::ACK_DUE_AT.lt(at))
}

/// Vụ còn mở, không phải spam, quá hạn quyết định mà chưa nhắc mốc này.
fn decide_due(at: Timestamp) -> Cond<case::Model> {
    Cond::all()
        .with(case::Model::STATUS.is_in(open_statuses()))
        .with(case::Model::SPAM_REASON.is_null())
        .with(case::Model::OVERDUE_NOTIFIED.ne("decide".to_owned()))
        .with(case::Model::DECIDE_BY.lt(at))
}

/// Đánh dấu vụ `id` đã nhắc mốc `step` nếu còn khớp `due`; trả số dòng đã đổi (0 hay 1).
async fn claim(
    transaction: &TenantTx,
    id: Uuid,
    step: &str,
    due: Cond<case::Model>,
) -> Result<u64, Error> {
    transaction
        .update::<case::Model>()
        .set(case::Model::OVERDUE_NOTIFIED, step.to_owned())
        .filter(case::Model::ID.eq(id))
        .filter(due)
        .exec()
        .await
}
