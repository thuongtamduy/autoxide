//! Kết quả duyệt một lần kích hoạt role (event `kernel.approval_decided`; duyệt theo quyền người duyệt, trong rào) và
//! kết thúc các lần kích hoạt hết hạn.

use super::*;

impl RoleService {
    /// Kết quả duyệt (event `kernel.approval_decided` loại [`APPROVAL_KIND`]): duyệt → có hiệu lực từ lúc duyệt; từ
    /// chối → `rejected`. Chỉ đổi lần kích hoạt còn `pending` (nhận lại event, người xin đã huỷ: không làm gì).
    pub(super) async fn decided(
        &self,
        tenant: &TenantContext,
        decision: &ApprovalDecided,
        guardrails: &crate::guardrail::GuardrailService,
    ) -> Result<(), Error> {
        let Some(id) = decision.reference.as_deref().and_then(|raw| raw.parse::<Uuid>().ok())
        else {
            return Ok(());
        };
        // Rào của khách đọc TRƯỚC transaction ghi (database nền tảng, kết nối khác): không chờ nó trong lúc giữ khoá.
        let rail = guardrails.allowed(tenant.id()).await?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<ActivationRow>()
            .filter(ActivationRow::ID.eq(id))
            .filter(ActivationRow::STATUS.eq(PENDING.to_owned()))
            .filter(ActivationRow::APPROVAL_ID.eq(Some(decision.approval_id)))
            .for_update()
            .one()
            .await?;
        let Some(mut row) = row else {
            transaction.rollback().await?;
            return Ok(());
        };
        let now = now();
        let mut approved = decision.status == "approved";
        row.decided_by = decision.decided_by;
        // Người duyệt phải cấp được đúng role đó ở đúng nút (như gán role): quản lý một chi nhánh không mở được admin
        // ở nút gốc. Không cấp được → coi như từ chối (kernel không biết role nào đang được xin). Quyền của người duyệt
        // là quyền LÚC BẤM DUYỆT, kernel giữ lại (đã qua rào của khách cha, điều kiện membership của request đó) — không
        // dựng lại ở đây, ngoài request (điều kiện IP coi như thoả, không có rào). Yêu cầu quyết trước khi kernel giữ:
        // dựng như một request không biết địa chỉ (điều kiện IP không thoả — phía chặt), rồi áp rào.
        let mut out_of_scope = false;
        if approved {
            let kept = autoxide_kernel::unstable::approvals::decider(
                &transaction,
                tenant,
                APPROVAL_KIND,
                decision.approval_id,
            )
            .await?;
            let decider = match (kept, decision.decided_by) {
                (Some(kept), Some(id)) if kept.user_id() == id => Some(kept),
                (Some(_), _) => None,
                (None, Some(id)) => {
                    let facts = crate::role::conditions::RequestFacts::new(None);
                    match self.user_principal_at(tenant, id, &facts).await? {
                        Some((_, principal)) => {
                            Some(principal.within(rail.as_deref(), &self.catalog))
                        }
                        None => None,
                    }
                }
                (None, None) => None,
            };
            let pair = [(row.org_id, row.role_id)];
            let allowed = match &decider {
                Some(decider) => {
                    require_grantable(&transaction, tenant, &self.catalog, decider, &pair, &[])
                        .await
                        .is_ok()
                }
                None => false,
            };
            if !allowed {
                approved = false;
                out_of_scope = true;
            }
        }
        if approved {
            row.status = ACTIVE.to_owned();
            row.starts_at = Some(now);
            row.expires_at = Some(now + Duration::from_mins(i64::from(row.minutes)));
        } else {
            row.status = REJECTED.to_owned();
            row.ended_at = Some(now);
        }
        transaction
            .update::<ActivationRow>()
            .set(ActivationRow::STATUS, row.status.clone())
            .set(ActivationRow::DECIDED_BY, row.decided_by)
            .set(ActivationRow::STARTS_AT, row.starts_at)
            .set(ActivationRow::EXPIRES_AT, row.expires_at)
            .set(ActivationRow::ENDED_AT, row.ended_at)
            .filter(ActivationRow::ID.eq(id))
            .exec()
            .await?;
        let mut after = summary(&row, "");
        after.approved_by = Some(row.decided_by);
        if out_of_scope {
            after.reason = "approver_out_of_scope".to_owned();
        }
        let actor = row.decided_by.map_or_else(Actor::system, Actor::user);
        let subject = events::user_subject(row.user_id);
        if approved {
            let event = events::RoleActivated(Change::created(after));
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        } else {
            let event = events::RoleActivationEnded(Change::created(after));
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        }
        transaction.commit().await
    }

    /// Ghi `expired` cho lần kích hoạt đã hết hạn của khách `tenant` (tối đa `limit` lần), kèm event. Quyền đã mất từ
    /// lúc hết hạn; đây chỉ là mốc cho audit.
    pub(super) async fn expire(&self, tenant: &TenantContext, ids: &[Uuid]) -> Result<(), Error> {
        let now = now();
        for id in ids {
            let transaction = tenant.db().begin_write().await?;
            let row = transaction
                .find::<ActivationRow>()
                .filter(ActivationRow::ID.eq(*id))
                .filter(due(now))
                .for_update()
                .one()
                .await?;
            let Some(mut row) = row else {
                transaction.rollback().await?;
                continue;
            };
            row.status = EXPIRED.to_owned();
            row.ended_at = row.expires_at.or(Some(now));
            transaction
                .update::<ActivationRow>()
                .set(ActivationRow::STATUS, row.status.clone())
                .set(ActivationRow::ENDED_AT, row.ended_at)
                .filter(ActivationRow::ID.eq(*id))
                .exec()
                .await?;
            let event = events::RoleActivationEnded(Change::created(summary(&row, "")));
            let subject = events::user_subject(row.user_id);
            self.outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
            transaction.commit().await?;
        }
        Ok(())
    }
}
