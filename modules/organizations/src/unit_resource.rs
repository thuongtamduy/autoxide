//! Loại đối tượng `organizations.unit` trong sổ đối tượng của kernel: module khác lấy
//! tên của nút tổ chức theo lô mà không phụ thuộc module `organizations`. Nút luôn riêng tư (`public = false`).
//! Cùng file: tên nút cho người đọc yêu cầu duyệt (`org_id` / `org_ids` trong chi tiết lệnh). Hai đường một luật: chỉ nút
//! trong phạm vi `organizations.units.read` của người hỏi.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::resource::{Resource, ResourceResolver};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::resource::RecordLabels;
use uuid::Uuid;

use crate::entity::Unit;
use crate::permissions::UNITS_READ;

pub(crate) const UNIT: &str = "organizations.unit";

pub(crate) struct UnitResolver;

#[autoxide_kernel::async_trait]
impl ResourceResolver for UnitResolver {
    /// Một câu truy vấn cho mọi id; id không phải UUID, không có nút, hay nút người gọi không đọc được thì vắng.
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        _language: Language,
    ) -> Result<HashMap<String, Resource>, Error> {
        let ids = ids.iter().filter_map(|id| id.parse().ok()).collect();
        let names = names(tenant, caller, ids).await?;
        Ok(names.into_iter().map(|(id, name)| (id.to_string(), Resource::new(name))).collect())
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
        Ok(names(tenant, principal, ids.to_vec()).await?.into_iter().collect())
    }
}

/// Tên những nút trong `ids` mà `caller` thấy trong danh sách nút: cùng điều kiện phạm vi, của đúng khách (`tenant.db()`).
async fn names(
    tenant: &TenantContext,
    caller: &Principal,
    ids: Vec<Uuid>,
) -> Result<Vec<(Uuid, String)>, Error> {
    // Không có `organizations.units.read` ở đâu cả: không thấy nút nào, không phải lỗi.
    let Ok(scope) = caller.scope(&UNITS_READ, Unit::ID, None::<Col<Unit, Uuid>>) else {
        return Ok(Vec::new());
    };
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    // Bản vừa commit: nút vừa dời khỏi phạm vi người gọi thì không còn nêu tên.
    let read = tenant.db().read_latest();
    let found = read.find::<Unit>().filter(scope).filter(Unit::ID.is_in(ids));
    found.select((Unit::ID, Unit::NAME)).all().await
}
