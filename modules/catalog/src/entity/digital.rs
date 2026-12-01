//! Entity của các bảng m0019: hàng số.

/// Một file của biến thể hàng số. Nội dung là bản chép của file người bán tải lên qua `files`,
/// nằm ở `storage_key` trong nơi lưu của khách.
pub(crate) mod digital_asset {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_digital_assets` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_digital_assets", scope = tenant)]
    pub(crate) struct DigitalAssetRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub variant_id: Uuid,
        pub file_name: String,
        pub content_type: String,
        pub size: i64,
        pub sha256: String,
        pub storage_key: String,
        /// Số lượt tải của mỗi quyền phát cho dòng đơn.
        pub download_limit: i64,
        /// Quyền tải còn hiệu lực bao nhiêu ngày kể từ lúc phát.
        pub grant_days: i64,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
    }
}

/// Quyền tải một file cho một dòng đơn đã trả tiền.
pub(crate) mod download_grant {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_download_grants` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_download_grants", scope = tenant)]
    pub(crate) struct DownloadGrantRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub order_id: Uuid,
        pub order_line_id: Uuid,
        /// Người mua có tài khoản; `None` với khách vãng lai hay khi tài khoản đã xoá.
        pub buyer_id: Option<Uuid>,
        pub org_id: Uuid,
        pub asset_id: Uuid,
        pub variant_id: Uuid,
        /// SHA-256 (hex) của token trong link tải; token dạng đọc được không lưu.
        pub token_hash: String,
        pub remaining: i64,
        pub expires_at: Timestamp,
        pub revoked_at: Option<Timestamp>,
        pub created_at: Timestamp,
    }
}
