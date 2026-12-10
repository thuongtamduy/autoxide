//! The table `kernel_saved_views` as a record of the `db` layer, for the paged list `GET /api/v1/me/views` (keyset
//! on the ID). The writes of `views.rs` build their statements by hand; the columns here are the same.

use uuid::Uuid;

use crate::db::TenantKey;
use crate::time::Timestamp;

/// A saved view.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_saved_views", scope = tenant)]
pub(crate) struct ViewRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub resource: String,
    pub name: String,
    pub scope: String,
    pub org_id: Option<Uuid>,
    pub owner_id: Uuid,
    pub params: String,
    pub columns: String,
    pub group_by: Option<String>,
    pub density: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
