//! Nguồn tìm xuyên phân hệ (bước 51 P3): tệp trong thư viện media (ngoài thùng rác) có tên chứa từ
//! tìm (cột `name_key`, không dấu), trong phạm vi của `media.read` của người gọi.

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::find::{FinderSource, Found};

use crate::entity::item::Model as Item;
use crate::permissions::MEDIA_READ;

pub(crate) struct Items;

#[autoxide_kernel::async_trait]
impl FinderSource for Items {
    fn kind(&self) -> &'static str {
        "media.item"
    }

    fn permission(&self) -> Permission {
        MEDIA_READ.permission()
    }

    async fn find(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
        query: &str,
        limit: u16,
    ) -> Result<Vec<Found>, Error> {
        let scope = principal.scope(&MEDIA_READ, Item::ORG_ID, Some(Item::UPLOADED_BY))?;
        let rows = tenant
            .db()
            .read()
            .find::<Item>()
            .filter(scope)
            .filter(Item::TRASHED_AT.is_null())
            .filter(Item::NAME_KEY.contains(&autoxide_kernel::unstable::search::fold(query)))
            .order_desc(Item::ID)
            .limit(u64::from(limit))
            .all()
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                Found::new(row.id.to_string(), row.name, "content.media").subtitle(row.content_type)
            })
            .collect())
    }
}
