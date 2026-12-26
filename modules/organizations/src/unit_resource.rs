//! Loại đối tượng `organizations.unit` trong sổ đối tượng của kernel: module khác lấy
//! tên của nút tổ chức theo lô — vd `compliance` hiện tên người bán trên hồ sơ định danh trước khi
//! xác minh — mà không phụ thuộc module `organizations`. Nút luôn riêng tư (`public = false`).
//! Cùng file: tên nút cho người đọc yêu cầu duyệt (`org_id` / `org_ids` trong chi tiết lệnh), theo phạm vi của họ.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::resource::{RecordLabels, Resource, ResourceResolver};
use uuid::Uuid;

use crate::entity::Unit;
use crate::permissions::UNITS_READ;

pub(crate) const UNIT: &str = "organizations.unit";

pub(crate) struct UnitResolver;

#[autoxide_kernel::async_trait]
impl ResourceResolver for UnitResolver {
    async fn resolve(&self, tenant: &TenantContext, id: &str) -> Result<Option<Resource>, Error> {
        // Bản vừa commit, như hợp đồng `ResourceResolver::resolve` đòi: bên hỏi MỘT đối tượng thường quyết theo câu trả lời.
        let Ok(unit) = id.parse::<Uuid>() else { return Ok(None) };
        let read = tenant.db().read_latest();
        let found = read.find::<Unit>().filter(Unit::ID.eq(unit));
        let mut names: Vec<(String,)> = found.select((Unit::NAME,)).all().await?;
        Ok(names.pop().map(|(name,)| Resource::new(name)))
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

/// Fields whose values are IDs of units: an approval request shows the unit's name next to them.
pub(crate) const UNIT_FIELDS: &[&str] = &["org_id", "org_ids"];

/// Names of the units a person may see (`organizations.units.read` reaching the unit), for approval requests.
pub(crate) struct UnitLabels;

#[autoxide_kernel::async_trait]
impl RecordLabels for UnitLabels {
    async fn labels(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, Error> {
        // Không có `organizations.units.read` ở đâu cả: không thấy nút nào, không phải lỗi.
        let Ok(scope) = principal.scope(&UNITS_READ, Unit::ID, None::<Col<Unit, Uuid>>) else {
            return Ok(HashMap::new());
        };
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        // Cùng điều kiện phạm vi với danh sách nút: chỉ tên nút người đọc được thấy, của đúng khách (`tenant.db()`).
        let rows: Vec<(Uuid, String)> = tenant
            .db()
            .read()
            .find::<Unit>()
            .filter(scope)
            .filter(Unit::ID.is_in(ids.to_vec()))
            .select((Unit::ID, Unit::NAME))
            .all()
            .await?;
        Ok(rows.into_iter().collect())
    }
}
