//! Bảng `content_embeddings`: vector của từng đoạn của mục, cho tìm theo ý nghĩa.

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_embeddings", scope = tenant)]
pub(crate) struct EmbeddingRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub entry_id: Uuid,
    /// `draft` (bản nháp, cho người biên tập) hoặc `published` (bản công khai, cho người đọc).
    pub scope: String,
    pub locale: String,
    pub chunk_index: i32,
    /// SHA-256 (hex) của chữ của đoạn: không đổi thì không tính lại embedding.
    pub content_hash: String,
    pub model: String,
    pub dimensions: i32,
    /// `f32` little-endian nối nhau (`autoxide_kernel::unstable::ai::vector::encode`), đã chuẩn hoá.
    pub vector: Vec<u8>,
    pub updated_at: Timestamp,
}
