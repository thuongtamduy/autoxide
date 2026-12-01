//! Entity của các bảng m0013: bán chạy, đánh giá, thường mua cùng, sản phẩm tương tự.

/// Một sản phẩm trong một đơn hoàn tất (`orders.order_completed`).
pub(crate) mod sold_product {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_sold_products` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_sold_products", scope = tenant)]
    pub(crate) struct SoldProductRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub order_id: Uuid,
        pub product_id: Uuid,
        pub quantity: i64,
        pub completed_at: Timestamp,
    }
}

/// Số bán trong 90 ngày và tổng điểm đánh giá của một sản phẩm.
pub(crate) mod product_stat {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_product_stats` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_product_stats", scope = tenant)]
    pub(crate) struct ProductStatRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub units_sold: i64,
        pub rating_count: i64,
        /// Tổng số sao của mọi đánh giá đang hiện (1–5 mỗi đánh giá).
        pub rating_sum: i64,
        pub updated_at: Timestamp,
    }
}

/// "Thường mua cùng": số đơn chứa cả `product_id` và `other_product_id` trong 90 ngày.
pub(crate) mod co_purchase {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_co_purchases` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_co_purchases", scope = tenant)]
    pub(crate) struct CoPurchaseRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub other_product_id: Uuid,
        pub orders_count: i64,
        pub updated_at: Timestamp,
    }
}

/// Vector ý nghĩa của một sản phẩm ở một ngôn ngữ.
pub(crate) mod embedding {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_embeddings` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_embeddings", scope = tenant)]
    pub(crate) struct EmbeddingRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub locale: String,
        /// SHA-256 (hex) của mô hình + chữ: không đổi thì không tính lại.
        pub content_hash: String,
        pub model: String,
        pub dimensions: i32,
        /// `f32` little-endian nối nhau (`autoxide_kernel::ai::vector::encode`), đã chuẩn hoá.
        pub vector: Vec<u8>,
        pub updated_at: Timestamp,
    }
}

/// Một sản phẩm tương tự của `product_id` ở ngôn ngữ `locale`, tính sẵn lúc lập index.
pub(crate) mod similar_product {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_similar_products` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_similar_products", scope = tenant)]
    pub(crate) struct SimilarProductRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub locale: String,
        pub other_product_id: Uuid,
        /// Cosine × 10 000 (số nguyên để sắp như nhau trên hai database).
        pub score: i32,
        pub updated_at: Timestamp,
    }
}
