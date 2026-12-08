//! Hộp việc (bước 51 P2): lần chạy có bước rủi ro chờ người duyệt, luật tự tạm dừng.

use std::sync::Arc;

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::work::{Severity, WorkItem, WorkSource};
use uuid::Uuid;

use crate::entity::{rule, run};
use crate::permissions::{AUTOMATIONS_MANAGE, AUTOMATIONS_RUN};
use crate::runner::AWAITING_APPROVAL;
use crate::service::rules::PAUSED;

/// Màn hình của module trong sổ điều hướng.
pub(crate) const SCREEN: &str = "settings.automations";

/// Lần chạy chờ duyệt, trong phạm vi `automations.run` của người gọi.
pub(crate) struct Approvals;

#[autoxide_kernel::async_trait]
impl WorkSource for Approvals {
    fn id(&self) -> &'static str {
        "automations.approvals"
    }

    fn permission(&self) -> Permission {
        AUTOMATIONS_RUN.permission()
    }

    async fn count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
    ) -> Result<u64, Error> {
        let count =
            tenant.db().read().find::<run::Model>().filter(awaiting(principal)?).count().await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    async fn items(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
        limit: u16,
    ) -> Result<Vec<WorkItem>, Error> {
        // Cũ nhất trước: chờ lâu nhất.
        let page = PageRequest::first(u32::from(limit), Order::Asc);
        let rows = tenant
            .db()
            .read()
            .find::<run::Model>()
            .filter(awaiting(principal)?)
            .page(run::Model::ID, &page)
            .await?
            .data;
        Ok(rows
            .into_iter()
            .map(|row| {
                WorkItem::new(
                    row.id.to_string(),
                    Severity::Attention,
                    "Approve or reject a step of an automation run",
                    SCREEN,
                )
            })
            .collect())
    }
}

/// Luật tự tạm dừng (chạy quá nhiều, người chạy mất quyền), trong phạm vi `automations.manage`.
pub(crate) struct Paused;

#[autoxide_kernel::async_trait]
impl WorkSource for Paused {
    fn id(&self) -> &'static str {
        "automations.paused"
    }

    fn permission(&self) -> Permission {
        AUTOMATIONS_MANAGE.permission()
    }

    async fn count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
    ) -> Result<u64, Error> {
        let count =
            tenant.db().read().find::<rule::Model>().filter(paused(principal)?).count().await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    async fn items(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
        limit: u16,
    ) -> Result<Vec<WorkItem>, Error> {
        let page = PageRequest::first(u32::from(limit), Order::Asc);
        let rows = tenant
            .db()
            .read()
            .find::<rule::Model>()
            .filter(paused(principal)?)
            .page(rule::Model::ID, &page)
            .await?
            .data;
        Ok(rows
            .into_iter()
            .map(|row| {
                WorkItem::new(
                    row.id.to_string(),
                    Severity::Attention,
                    "The automation rule {name} paused itself",
                    SCREEN,
                )
                .param("name", row.name)
            })
            .collect())
    }
}

/// Lần chạy chờ duyệt trong phạm vi `automations.run` của người gọi.
fn awaiting(principal: &Principal) -> Result<autoxide_kernel::db::Cond<run::Model>, Error> {
    let scope =
        principal.scope(&AUTOMATIONS_RUN, run::Model::ORG_ID, None::<Col<run::Model, Uuid>>)?;
    Ok(scope.with(run::Model::STATUS.eq(AWAITING_APPROVAL.to_owned())))
}

/// Luật tự tạm dừng trong phạm vi `automations.manage` của người gọi.
fn paused(principal: &Principal) -> Result<autoxide_kernel::db::Cond<rule::Model>, Error> {
    let scope = principal.scope(
        &AUTOMATIONS_MANAGE,
        rule::Model::ORG_ID,
        None::<Col<rule::Model, Uuid>>,
    )?;
    Ok(scope.with(rule::Model::STATUS.eq(PAUSED.to_owned())))
}

pub(crate) fn sources() -> Vec<Arc<dyn WorkSource>> {
    vec![Arc::new(Approvals), Arc::new(Paused)]
}
