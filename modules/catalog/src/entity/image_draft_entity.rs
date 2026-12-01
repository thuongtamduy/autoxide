//! Entity của bảng m0020: lần tạo sản phẩm nháp từ ảnh bằng AI.

pub(crate) mod image_draft {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_image_drafts` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_image_drafts", scope = tenant)]
    pub(crate) struct ImageDraftRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        /// Nút nhận sản phẩm nháp.
        pub org_id: Uuid,
        /// JSON: ID ảnh trong `media`.
        pub media_ids: String,
        pub locale: String,
        /// Danh mục người yêu cầu chọn sẵn; `None`: AI gợi ý trong cây của khách.
        pub category_id: Option<Uuid>,
        pub tax_category: String,
        /// `queued`, `running`, `succeeded`, `failed`.
        pub status: String,
        pub product_id: Option<Uuid>,
        pub error_code: Option<String>,
        /// Mô hình đã trả lời.
        pub model: Option<String>,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub finished_at: Option<Timestamp>,
    }
}
