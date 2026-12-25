//! Nguồn tìm kiếm chung: nút tổ chức có tên hay mã chứa mọi từ tìm ở đầu một từ, như ô tìm của danh sách nút, chỉ trong
//! phạm vi `organizations.units.read` của người gọi (và đơn vị họ đang chọn).

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::CallerScope;
use uuid::Uuid;

use crate::entity::Unit;
use crate::permissions::UNITS_READ;
use crate::service::UNIT_SEARCH;

pub(crate) struct Units;

#[autoxide_kernel::async_trait]
impl FinderSource for Units {
    fn kind(&self) -> &'static str {
        crate::unit_resource::UNIT
    }

    fn permission(&self) -> Permission {
        UNITS_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        if query.text.trim().is_empty() {
            return Ok(Vec::new());
        }
        // Đơn vị của một đơn vị là chính nó.
        let allowed = scope.filter(Unit::ID, None::<Col<Unit, Uuid>>)?;
        let read = scope.tenant().db().read();
        let units = read.find::<Unit>().filter(allowed);
        let page = PageRequest::first(u32::from(query.limit), Order::Desc);
        let found = UNIT_SEARCH.page(units, Some(&query.text), &page).await?;
        Ok(found
            .data
            .into_iter()
            .map(|unit| {
                Found::new(unit.id, unit.name)
                    .subtitle(unit.code.unwrap_or(unit.unit_type))
                    .screen("organization.tree")
            })
            .collect())
    }
}
