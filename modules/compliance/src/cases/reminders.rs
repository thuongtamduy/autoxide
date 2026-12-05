//! Nhắc hạn: lịch hằng giờ báo vụ còn mở đã quá hạn xác nhận hay hạn quyết định.

use super::*;
use autoxide_kernel::time::Timestamp;

impl ComplianceService {
    /// Nhắc mọi vụ còn mở đã quá hạn xác nhận hay hạn quyết định trong `database` (lịch hằng giờ):
    /// mỗi mốc một lần (`UPDATE … WHERE overdue_notified = <cũ>` đổi đúng một dòng). Trả số lần nhắc.
    pub(crate) async fn remind_cases(&self, database: &AllTenants<'_>) -> Result<u64, Error> {
        let at = Timestamp::now();
        // tenant-scope: việc nền quét mọi khách của database; mỗi vụ sau đó xử lý qua `TenantContext` của đúng khách.
        // Nhóm OR là một điều kiện riêng, nối với các điều kiện khác bằng `filter` (AND).
        let due: Vec<(TenantKey, Uuid)> = database
            .read()
            .find::<case::Model>()
            .filter(case::Model::STATUS.is_in(open_statuses()))
            .filter(case::Model::SPAM_REASON.is_null())
            .filter(
                Cond::any()
                    .with(
                        Cond::all()
                            .with(case::Model::OVERDUE_NOTIFIED.eq(String::new()))
                            .with(case::Model::ACKNOWLEDGED_AT.is_null())
                            .with(case::Model::ACK_DUE_AT.lt(at)),
                    )
                    .with(
                        Cond::all()
                            .with(case::Model::OVERDUE_NOTIFIED.ne("decide".to_owned()))
                            .with(case::Model::DECIDE_BY.lt(at)),
                    ),
            )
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
            let db = tenant.db();
            let Some(row) =
                db.read().find::<case::Model>().filter(case::Model::ID.eq(id)).one().await?
            else {
                continue;
            };
            let (step, due_at) = if row.decide_by < at {
                ("decide", row.decide_by)
            } else {
                ("ack", row.ack_due_at)
            };
            if row.overdue_notified == step {
                continue;
            }
            let transaction = db.begin_write().await?;
            let claimed = transaction
                .update::<case::Model>()
                .set(case::Model::OVERDUE_NOTIFIED, step.to_owned())
                .filter(case::Model::ID.eq(id))
                .filter(case::Model::OVERDUE_NOTIFIED.eq(row.overdue_notified.clone()))
                .exec()
                .await?;
            if claimed != 1 {
                continue;
            }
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
