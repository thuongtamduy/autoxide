//! Hộp việc (bước 51): mỗi yêu cầu gọi lại đang mở là MỘT mục, đếm thẳng từ bảng yêu cầu — không có
//! bảng việc riêng để lệch.

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::work::{Severity, WorkItem, WorkSource};

use crate::entity::callback;
use crate::permissions::CALL;

pub(crate) struct Callbacks;

impl Callbacks {
    fn condition(principal: &Principal) -> Result<Cond<callback::Model>, Error> {
        let scope = principal.scope(
            &CALL,
            callback::Model::ORG_ID,
            Some(callback::Model::ASSIGNED_USER_ID),
        )?;
        Ok(scope.with(callback::Model::STATUS.eq("open".to_owned())))
    }
}

#[autoxide_kernel::async_trait]
impl WorkSource for Callbacks {
    fn id(&self) -> &'static str {
        "conversations.callbacks"
    }

    fn permission(&self) -> Permission {
        CALL.permission()
    }

    async fn count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
    ) -> Result<u64, Error> {
        let count = tenant
            .db()
            .read()
            .find::<callback::Model>()
            .filter(Self::condition(principal)?)
            .count()
            .await?;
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
            .find::<callback::Model>()
            .filter(Self::condition(principal)?)
            .page(callback::Model::ID, &page)
            .await?
            .data;
        Ok(rows
            .into_iter()
            .map(|row| {
                WorkItem::new(
                    row.id.to_string(),
                    Severity::Attention,
                    "Call back customer {phone}",
                    "conversations.callbacks",
                )
                .param("phone", row.phone_masked)
                .due_at(Some(row.window_end))
            })
            .collect())
    }
}
