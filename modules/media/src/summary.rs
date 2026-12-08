//! Số liệu tóm tắt của thư viện media (bước 51 P4).

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::summary::{MetricInfo, MetricValue, SummaryMetric};

use crate::entity::item::Model as Item;
use crate::permissions::MEDIA_READ;

/// `media.items`: tệp trong thư viện (ngoài thùng rác), trong phạm vi của người gọi.
pub(crate) struct Items;

#[autoxide_kernel::async_trait]
impl SummaryMetric for Items {
    fn info(&self) -> MetricInfo {
        MetricInfo::new(
            "media.items",
            "Media items",
            "Files in the media library you may see, not counting the trash.",
            "content",
        )
    }

    fn permission(&self) -> Permission {
        MEDIA_READ.permission()
    }

    async fn value(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
    ) -> Result<MetricValue, Error> {
        let scope = principal.scope(&MEDIA_READ, Item::ORG_ID, Some(Item::UPLOADED_BY))?;
        let count = tenant
            .db()
            .read()
            .find::<Item>()
            .filter(scope)
            .filter(Item::TRASHED_AT.is_null())
            .count()
            .await?;
        Ok(MetricValue::Count(u64::try_from(count).map_err(Error::internal)?))
    }
}
