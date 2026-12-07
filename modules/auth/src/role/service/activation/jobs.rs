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
        self.roles.decided(&event.tenant, &decision, &self.guardrails).await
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
    pub databases: DatabaseRegistry,
}

/// Số lần kích hoạt tối đa mỗi lượt quét; còn thì lượt sau.
const SWEEP_LIMIT: u64 = 500;

#[autoxide_kernel::async_trait]
impl JobHandler for ActivationSweep {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep: AllTenants<'_> =
            job.sweep_all_tenants(&crate::cross_tenant::ROLE_ACTIVATIONS)?;
        // tenant-scope: job định kỳ của cả database, ghi từng dòng ở đúng khách của nó.
        let now = now();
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
        for (tenant, ids) in by_tenant {
            let tenant = self
                .databases
                .tenant(autoxide_kernel::tenancy::TenantId::from_uuid(tenant))
                .await?;
            self.roles.expire(&tenant, &ids).await?;
        }
        Ok(())
    }
}
