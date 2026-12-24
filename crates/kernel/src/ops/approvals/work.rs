//! The work inbox source: pending approval requests the caller can decide.

use super::*;

/// Work inbox: pending requests the caller can decide.
pub(crate) struct ApprovalsWork(pub(crate) ApprovalsState);

#[async_trait::async_trait]
impl crate::ops::work::WorkSource for ApprovalsWork {
    fn id(&self) -> &'static str {
        "kernel.approvals"
    }

    // Không dùng (nguồn cho mọi người đã đăng nhập, tự lọc theo quyền duyệt).
    fn permission(&self) -> crate::access::Permission {
        crate::ops::module_catalog::MODULES_READ
    }

    fn for_any_signed_in(&self) -> bool {
        true
    }

    async fn count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _target: crate::access::OrgTarget,
    ) -> Result<u64, Error> {
        let mine = decidable(&self.0, tenant, principal).await?;
        Ok(<u64 as TryFrom<usize>>::try_from(mine.len()).unwrap_or(u64::MAX))
    }

    async fn items(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _target: crate::access::OrgTarget,
        limit: u16,
    ) -> Result<Vec<crate::ops::work::WorkItem>, Error> {
        let mine = decidable(&self.0, tenant, principal).await?;
        Ok(mine
            .into_iter()
            .take(usize::from(limit))
            .map(|approval| {
                let id = approval.id.to_string();
                let severity = crate::ops::work::Severity::Attention;
                let item = if approval.kind.is_some() {
                    crate::ops::work::WorkItem::new(
                        id,
                        severity,
                        "Approval asked: {command}",
                        "home.work",
                    )
                } else {
                    crate::ops::work::WorkItem::new(
                        id,
                        severity,
                        "An AI agent asks to run {command}",
                        "home.work",
                    )
                };
                item.param("command", approval.summary).due_at(Some(approval.expires_at))
            })
            .collect())
    }
}
