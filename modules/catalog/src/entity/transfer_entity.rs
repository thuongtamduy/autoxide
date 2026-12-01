//! Entity của bảng m0014: lần nhập / xuất CSV.

pub(crate) mod transfer {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_transfers` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_transfers", scope = tenant)]
    pub(crate) struct TransferRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        /// `import` hay `export`.
        pub kind: String,
        /// `queued`, `running`, `succeeded`, `succeeded_with_errors`, `rejected`, `failed`.
        pub status: String,
        /// Nút nhận sản phẩm mới (nhập) hay nhánh được xuất; `None`: theo quyền của người tạo.
        pub org_id: Option<Uuid>,
        /// Khoá file trong `dyn Storage` của khách; `None` khi đã dọn.
        pub file_key: Option<String>,
        pub total_rows: i64,
        pub ok_rows: i64,
        /// JSON: lỗi theo dòng `[{row, field, code, message}]`, tối đa 1 000.
        pub errors: String,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub finished_at: Option<Timestamp>,
    }
}

/// Bản nháp AI cho mô tả và SEO của một sản phẩm ở một ngôn ngữ (m0015).
pub(crate) mod suggestion {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_suggestions` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_suggestions", scope = tenant)]
    pub(crate) struct SuggestionRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub locale: String,
        /// JSON: `short_description`, `description`, `meta_title`, `meta_description`.
        pub fields: String,
        /// `pending`, `applied` hay `discarded`.
        pub status: String,
        pub model: String,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub decided_at: Option<Timestamp>,
    }
}

/// `alt` của một ảnh sản phẩm ở một ngôn ngữ (m0017, D-202).
pub(crate) mod media_alt {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_product_media_alts` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_product_media_alts", scope = tenant)]
    pub(crate) struct MediaAltRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub media_id: Uuid,
        pub locale: String,
        pub alt: String,
        pub updated_at: Timestamp,
    }
}

/// Giá trị thuộc tính của một biến thể (m0018); `options` thành nhiều dòng như của sản phẩm.
pub(crate) mod variant_attribute {
    use autoxide_kernel::time::Date;
    use uuid::Uuid;

    /// Dòng của `catalog_variant_attributes` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_variant_attributes", scope = tenant)]
    pub(crate) struct VariantAttributeRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub variant_id: Uuid,
        pub attribute_id: Uuid,
        pub value_text: Option<String>,
        pub value_integer: Option<i64>,
        pub value_boolean: Option<bool>,
        pub value_date: Option<Date>,
        pub option_id: Option<Uuid>,
        /// JSON `{ngôn ngữ: chữ}` cho thuộc tính kiểu chữ.
        pub texts: Option<String>,
    }
}
