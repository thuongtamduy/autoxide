//! Bảng `content_embedding_state`: một dòng mỗi (`scope`, `locale`) với số `version` tăng mỗi lần
//! vector đổi — mỗi máy chủ giữ vector trong bộ nhớ và chỉ nạp lại khi số này đổi.

use uuid::Uuid;

#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_embedding_state", scope = tenant)]
pub(crate) struct EmbeddingStateRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub scope: String,
    pub locale: String,
    pub version: i64,
}
