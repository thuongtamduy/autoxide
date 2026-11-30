//! Loại đối tượng `organizations.unit` trong sổ đối tượng của kernel (D-123, D-20261118-ui-debt-batch-3): module khác lấy
//! tên của nút tổ chức theo lô — vd `compliance` hiện tên người bán trên hồ sơ định danh trước khi
//! xác minh — mà không phụ thuộc module `organizations`. Nút luôn riêng tư (`public = false`): hồ sơ
//! công khai của cửa hàng là loại khác (`organizations.store`).

use std::collections::HashMap;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::resource::{Resource, ResourceResolver};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::Unit;

pub(crate) const UNIT: &str = "organizations.unit";

pub(crate) struct UnitResolver;

#[autoxide_kernel::async_trait]
impl ResourceResolver for UnitResolver {
    async fn resolve(&self, tenant: &TenantContext, id: &str) -> Result<Option<Resource>, Error> {
        Ok(self.resolve_many(tenant, &[id.to_owned()], None).await?.remove(id))
    }

    /// Một câu truy vấn cho mọi id; id không phải UUID hay không có nút thì vắng.
    async fn resolve_many(
        &self,
        tenant: &TenantContext,
        ids: &[String],
        _locale: Option<&str>,
    ) -> Result<HashMap<String, Resource>, Error> {
        let ids: Vec<Uuid> = ids.iter().filter_map(|id| id.parse().ok()).collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, String)> = tenant
            .db()
            .read()
            .find::<Unit>()
            .filter(Unit::ID.is_in(ids))
            .select((Unit::ID, Unit::NAME))
            .all()
            .await?;
        Ok(rows.into_iter().map(|(id, name)| (id.to_string(), Resource::new(name))).collect())
    }
}
