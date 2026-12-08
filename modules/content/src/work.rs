//! Nguồn việc của hộp việc (bước 51 P2): bài, trang đang chờ duyệt (`review_requested_at`), trong
//! phạm vi nút của `content.publish` của người gọi. Đăng hay huỷ yêu cầu duyệt thì việc tự hết.
//! Câu đếm dùng index `(tenant_id, review_requested_at, id)` (migration m0015).

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::work::{Severity, WorkItem, WorkSource};

use crate::entries::Entry;
use crate::permissions::CONTENT_PUBLISH;

/// `content.review`: mục chờ duyệt.
pub(crate) struct Review;

/// Mục chờ duyệt trong phạm vi `content.publish` của người gọi.
fn waiting(principal: &Principal) -> Result<Cond<Entry>, Error> {
    // Có cột chủ: độ sâu `own` chỉ thấy mục của chính mình (như danh sách mục, lịch đăng), không thấy tiêu đề bản nháp
    // của người khác ở nút của grant.
    let scope = principal.scope(&CONTENT_PUBLISH, Entry::ORG_ID, Some(Entry::CREATED_BY))?;
    Ok(scope.with(Entry::REVIEW_REQUESTED_AT.is_not_null()))
}

#[autoxide_kernel::async_trait]
impl WorkSource for Review {
    fn id(&self) -> &'static str {
        "content.review"
    }

    fn permission(&self) -> Permission {
        CONTENT_PUBLISH.permission()
    }

    async fn count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
    ) -> Result<u64, Error> {
        let count = tenant.db().read().find::<Entry>().filter(waiting(principal)?).count().await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    async fn items(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
        limit: u16,
    ) -> Result<Vec<WorkItem>, Error> {
        let rows = tenant
            .db()
            .read()
            .find::<Entry>()
            .filter(waiting(principal)?)
            .order_asc(Entry::REVIEW_REQUESTED_AT)
            .order_asc(Entry::ID)
            .limit(u64::from(limit))
            .all()
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                WorkItem::new(
                    row.id.to_string(),
                    Severity::Attention,
                    "Review and publish “{title}”",
                    "content.entries",
                )
                .param("title", row.title)
            })
            .collect())
    }
}

/// Cùng câu đếm, làm số liệu tóm tắt (bước 51 P4).
#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::summary::SummaryMetric for Review {
    fn info(&self) -> autoxide_kernel::unstable::summary::MetricInfo {
        autoxide_kernel::unstable::summary::MetricInfo::new(
            "content.review",
            "Entries waiting for a review",
            "Posts and pages whose writer asked for a review that was not published or withdrawn yet, in your scope.",
            "content",
        )
    }

    fn permission(&self) -> Permission {
        CONTENT_PUBLISH.permission()
    }

    async fn value(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: OrgTarget,
    ) -> Result<autoxide_kernel::unstable::summary::MetricValue, Error> {
        Ok(autoxide_kernel::unstable::summary::MetricValue::Count(
            WorkSource::count(self, tenant, principal, target).await?,
        ))
    }
}
