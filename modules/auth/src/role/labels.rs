//! Nhãn đọc được của role cho người duyệt một yêu cầu (`RecordLabels` của kernel): trường `role_id` / `role_ids` của
//! lệnh chờ duyệt hiện tên role. Chỉ cho người có `auth.roles.read` (cùng luật với `GET /roles`, không giới hạn theo
//! nút), chỉ role của đúng khách; id không phải role thì vắng.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::resource::RecordLabels;
use uuid::Uuid;

use super::entity::RoleRow;
use crate::permissions::ROLES_READ;

/// Trường mang id role.
pub(crate) const ROLE_FIELDS: &[&str] = &["role_id", "role_ids"];

pub(crate) struct RoleLabels;

#[autoxide_kernel::async_trait]
impl RecordLabels for RoleLabels {
    async fn labels(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, Error> {
        if ids.is_empty() || !principal.has(&ROLES_READ) {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, String)> = tenant
            .db()
            .read()
            .find::<RoleRow>()
            .filter(RoleRow::ID.is_in(ids.to_vec()))
            .select((RoleRow::ID, RoleRow::NAME))
            .all()
            .await?;
        Ok(rows.into_iter().collect())
    }
}
