//! Lần kích hoạt role: nghe kết quả duyệt của kernel và job ghi `expired` (tách từ `activation.rs`, chỉ di chuyển
//! code).

use super::*;

/// Nghe `kernel.approval_decided`: lần kích hoạt cần duyệt.
pub(crate) struct ActivationDecisions {
    pub roles: Arc<RoleService>,
    pub guardrails: Arc<crate::guardrail::GuardrailService>,
}

#[autoxide_kernel::async_trait]
impl EventHandler for ActivationDecisions {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Ok(decision) = serde_json::from_value::<ApprovalDecided>(event.payload.clone()) else {
            return Ok(());
        };
        if decision.kind.as_deref() != Some(APPROVAL_KIND) {
            return Ok(());
        }
        let via_mcp = event.actor.via_mcp;
        self.roles.decided(&event.tenant, &decision, &self.guardrails, via_mcp).await
    }
}

/// Đăng ký nghe kết quả duyệt.
pub(crate) fn subscriptions(
    roles: Arc<RoleService>,
    guardrails: Arc<crate::guardrail::GuardrailService>,
) -> Vec<Subscription> {
    let decisions = ActivationDecisions { roles, guardrails };
    vec![Subscription::new("kernel.approval_decided", Arc::new(decisions))]
}

/// Loại job (cũng là tên lịch) ghi `expired` cho lần kích hoạt hết hạn.
pub(crate) const SWEEP: &str = "auth.role_activation_sweep";

/// Chạy 5 phút một lần.
pub(crate) fn sweep_schedule() -> Schedule {
    Schedule::new(SWEEP, SWEEP, std::time::Duration::from_secs(300))
}

/// Quét mọi khách trên một database (index `auth_role_activations_sweep_idx`), rồi ghi từng lần ở khách của nó.
pub(crate) struct ActivationSweep {
    pub roles: Arc<RoleService>,
    pub tenants: TenantDirectory,
}

/// Số lần kích hoạt tối đa mỗi lượt quét; còn thì lượt sau.
const SWEEP_LIMIT: u64 = 500;

#[autoxide_kernel::async_trait]
impl JobHandler for ActivationSweep {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep: AllTenants<'_> =
            job.sweep_all_tenants(&crate::cross_tenant::ROLE_ACTIVATIONS)?;
        // tenant-scope: job định kỳ của cả database, ghi từng dòng ở đúng khách của nó.
        let now = Timestamp::now();
        let mut due = sweep
            .read()
            .find::<ActivationRow>()
            .filter(ActivationRow::STATUS.eq(ACTIVE.to_owned()))
            .filter(ActivationRow::EXPIRES_AT.lte(Some(now)))
            .limit(SWEEP_LIMIT)
            .all()
            .await?;
        // Chờ duyệt quá hạn: hết hạn như yêu cầu duyệt của kernel.
        due.extend(
            sweep
                .read()
                .find::<ActivationRow>()
                .filter(ActivationRow::STATUS.eq(PENDING.to_owned()))
                .filter(ActivationRow::CREATED_AT.lte(now - Duration::from_hours(PENDING_HOURS)))
                .limit(SWEEP_LIMIT)
                .all()
                .await?,
        );
        let mut by_tenant: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for row in due {
            by_tenant.entry(row.tenant_id.as_uuid()).or_default().push(row.id);
        }
        let mut orphans = Vec::new();
        for (tenant, ids) in by_tenant {
            let id = autoxide_kernel::tenancy::TenantId::from_uuid(tenant);
            let reason = &crate::cross_tenant::ROLE_ACTIVATIONS;
            let tenant = match self.tenants.open_other_tenant(id, reason).await {
                Ok(tenant) => tenant,
                // Khách không có trong sổ (vd dòng sót của khách khác trên database một khách): không dừng lượt quét
                // của các khách khác; dòng được ghi hết hạn dưới đây.
                Err(error) if error.kind() == autoxide_kernel::error::ErrorKind::NotFound => {
                    tracing::warn!(tenant = %id, "role activations of a tenant missing from the registry expired");
                    orphans.extend(ids);
                    continue;
                }
                Err(error) => return Err(error),
            };
            self.roles.expire(&tenant, &ids).await?;
        }
        expire_orphans(&sweep, orphans, now).await?;
        Ok(())
    }
}

/// Dòng `ids` của khách không có trong sổ: ghi `expired` qua chính handle quét (không event — không có khách nào để ghi
/// vào), để chúng không nằm mãi đầu hàng quét và che lần kích hoạt của các khách khác. Chỉ dòng còn tới hạn lúc `now`
/// (kiểm lại trong lệnh ghi: `ids` đọc từ bản có thể trễ). Trả số dòng đã ghi.
pub(crate) async fn expire_orphans(
    sweep: &AllTenants<'_>,
    ids: Vec<Uuid>,
    now: Timestamp,
) -> Result<u64, Error> {
    if ids.is_empty() {
        return Ok(0);
    }
    let write = sweep.begin_write().await?;
    let expired = write
        .update::<ActivationRow>()
        .set(ActivationRow::STATUS, EXPIRED.to_owned())
        .set(ActivationRow::ENDED_AT, Some(now))
        .filter(ActivationRow::ID.is_in(ids))
        .filter(super::due(now))
        .exec()
        .await?;
    write.commit().await?;
    Ok(expired)
}
