//! Dòng (`#[derive(Record)]`, lớp `db` của kernel) của các bảng `catalog_…`: mọi bảng là cấp khách hàng (`tenant_id`),
//! trừ `catalog_restriction_rules` (dữ liệu luật dùng chung ở mặt điều khiển). Chỉ dùng trong module này.

/// `UPDATE` đặt từng trường của `row` vào cột cùng tên (`update.set(Rec::COL, row.field.clone())` cho mỗi cặp):
/// thay cả dòng mà không viết lặp. `set_fields!(update, row, Rec { title => TITLE, … })`.
macro_rules! set_fields {
    ($update:expr, $row:expr, $record:ident { $($field:ident => $column:ident),* $(,)? }) => {{
        let update = $update;
        $(let update = update.set($record::$column, $row.$field.clone());)*
        update
    }};
}
pub(crate) use set_fields;

/// Như [`set_fields!`], nhưng chỉ đặt cột mà `after` khác `before` (`changed_fields!(update, before, after, Rec { … })`):
/// cột không đổi giữ nguyên giá trị trong database — một cột dẫn xuất vừa tính lại trong cùng transaction (vd
/// `readiness`) không bị bản đọc trước đó ghi đè.
macro_rules! changed_fields {
    ($update:expr, $before:expr, $after:expr, $record:ident { $($field:ident => $column:ident),* $(,)? }) => {{
        let update = $update;
        $(let update = if $before.$field != $after.$field {
            update.set($record::$column, $after.$field.clone())
        } else {
            update
        };)*
        update
    }};
}
pub(crate) use changed_fields;

pub(crate) mod product {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_products` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_products", scope = tenant)]
    pub(crate) struct ProductRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub org_id: Uuid,
        pub kind: String,
        pub status: String,
        pub tax_category: String,
        pub primary_category_id: Option<Uuid>,
        pub track_inventory: bool,
        /// Cờ cũ (D-204): `true` khi biến thể đầu bán theo `backorder`.
        pub allow_backorder: bool,
        pub lot_tracked: bool,
        pub serial_tracked: bool,
        pub warranty_months: Option<i32>,
        /// Dẫn xuất: `ready`, `missing_attributes`, `missing_documents`, `restricted`.
        pub readiness: String,
        pub default_locale: String,
        pub ai_assisted: bool,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
        pub activated_at: Option<Timestamp>,
        pub ever_active: bool,
    }
}

pub(crate) mod translation {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_product_translations` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_product_translations", scope = tenant)]
    pub(crate) struct TranslationRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub locale: String,
        pub name: String,
        pub slug: String,
        pub short_description: String,
        pub description: String,
        pub meta_title: Option<String>,
        pub meta_description: Option<String>,
        pub search_key: String,
        pub name_key: String,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod option {
    use uuid::Uuid;

    /// Dòng của `catalog_options` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_options", scope = tenant)]
    pub(crate) struct OptionRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub position: i32,
        /// JSON `{locale: tên}`.
        pub names: String,
    }
}

pub(crate) mod option_value {
    use uuid::Uuid;

    /// Dòng của `catalog_option_values` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_option_values", scope = tenant)]
    pub(crate) struct OptionValueRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub option_id: Uuid,
        pub position: i32,
        /// JSON `{locale: nhãn}`.
        pub labels: String,
    }
}

pub(crate) mod variant {
    use autoxide_kernel::time::Date;
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_variants` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_variants", scope = tenant)]
    pub(crate) struct VariantRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub sku: String,
        pub sku_key: String,
        pub barcode: Option<String>,
        pub option_key: String,
        pub position: i32,
        pub active: bool,
        pub sale_mode: String,
        pub preorder_available_on: Option<Date>,
        pub preorder_limit: Option<i64>,
        pub preorder_ends_at: Option<Timestamp>,
        /// JSON `{locale: lời nhắn}`.
        pub preorder_messages: Option<String>,
        pub weight_grams: Option<i64>,
        pub length_mm: Option<i64>,
        pub width_mm: Option<i64>,
        pub height_mm: Option<i64>,
        pub image_media_id: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
        /// Lượng tịnh (m0012).
        pub net_quantity: Option<i64>,
        pub net_unit: Option<String>,
    }
}

pub(crate) mod product_media {
    use uuid::Uuid;

    /// Dòng của `catalog_product_media` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_product_media", scope = tenant)]
    pub(crate) struct ProductMediaRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub media_id: Uuid,
        pub variant_id: Option<Uuid>,
        pub position: i32,
        pub alt: String,
    }
}

pub(crate) mod category {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_categories` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_categories", scope = tenant)]
    pub(crate) struct CategoryRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub parent_id: Option<Uuid>,
        pub depth: i32,
        pub position: i32,
        pub visible: bool,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod category_path {
    use uuid::Uuid;

    /// Dòng của `catalog_category_paths` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_category_paths", scope = tenant)]
    pub(crate) struct CategoryPathRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub ancestor_id: Uuid,
        pub descendant_id: Uuid,
        pub depth: i32,
    }
}

pub(crate) mod category_translation {
    use uuid::Uuid;

    /// Dòng của `catalog_category_translations` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_category_translations", scope = tenant)]
    pub(crate) struct CategoryTranslationRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub category_id: Uuid,
        pub locale: String,
        pub name: String,
        pub slug: String,
    }
}

pub(crate) mod product_category {
    use uuid::Uuid;

    /// Dòng của `catalog_product_categories` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_product_categories", scope = tenant)]
    pub(crate) struct ProductCategoryRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub category_id: Uuid,
    }
}

pub(crate) mod bundle_component {
    use uuid::Uuid;

    /// Dòng của `catalog_bundle_components` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_bundle_components", scope = tenant)]
    pub(crate) struct BundleComponentRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub bundle_variant_id: Uuid,
        pub component_variant_id: Uuid,
        pub quantity: i64,
    }
}

pub(crate) mod price_list {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_price_lists` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_price_lists", scope = tenant)]
    pub(crate) struct PriceListRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub org_id: Uuid,
        pub name: String,
        pub currency: String,
        pub tax_inclusive: bool,
        /// `consumer` hay `business`.
        pub audience: String,
        pub company_id: Option<Uuid>,
        pub customer_group: Option<String>,
        pub channel: Option<String>,
        pub market: Option<String>,
        pub derived_from: Option<Uuid>,
        /// Điều chỉnh của bảng suy ra theo phần vạn, có dấu (−1500 = −15%).
        pub adjust_bp: i64,
        pub adjust_minor: Option<i64>,
        pub rounding_rule_id: Option<Uuid>,
        pub priority: i32,
        pub active: bool,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod price {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_prices` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_prices", scope = tenant)]
    pub(crate) struct PriceRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub price_list_id: Uuid,
        pub variant_id: Uuid,
        pub amount_minor: i64,
        pub amount_currency: String,
        pub compare_at_minor: Option<i64>,
        pub valid_from: Timestamp,
        pub valid_to: Option<Timestamp>,
        /// `manual`, `derived`, `bulk`, `import` (D-222).
        pub source: String,
        pub reference: Option<String>,
        pub reference_fingerprint: Option<String>,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
    }
}

pub(crate) mod price_guard {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_price_guards` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_price_guards", scope = tenant)]
    pub(crate) struct PriceGuardRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub org_id: Uuid,
        pub category_id: Option<Uuid>,
        pub currency: String,
        pub min_price_minor: Option<i64>,
        pub min_margin_bp: Option<i64>,
        /// `warn` hay `block`.
        pub action: String,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod variant_cost {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_variant_costs` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_variant_costs", scope = tenant)]
    pub(crate) struct VariantCostRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub org_id: Uuid,
        pub variant_id: Uuid,
        pub unit_cost_minor: i64,
        pub currency: String,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod attribute {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_attributes` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_attributes", scope = tenant)]
    pub(crate) struct AttributeRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub code: String,
        /// `text`, `integer`, `decimal`, `boolean`, `date`, `option`, `options`.
        pub data_type: String,
        pub scale: i32,
        pub unit: Option<String>,
        /// JSON `{locale: tên}`.
        pub names: String,
        pub filterable: bool,
        pub legal_basis: Option<String>,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod attribute_option {
    use uuid::Uuid;

    /// Dòng của `catalog_attribute_options` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_attribute_options", scope = tenant)]
    pub(crate) struct AttributeOptionRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub attribute_id: Uuid,
        pub code: String,
        /// JSON `{locale: nhãn}`.
        pub labels: String,
        pub position: i32,
    }
}

pub(crate) mod category_attribute {
    use autoxide_kernel::time::Date;
    use uuid::Uuid;

    /// Dòng của `catalog_category_attributes` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_category_attributes", scope = tenant)]
    pub(crate) struct CategoryAttributeRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub category_id: Uuid,
        pub attribute_id: Uuid,
        pub required: bool,
        pub applies_to_descendants: bool,
        pub effective_from: Date,
        pub effective_to: Option<Date>,
        pub legal_basis: Option<String>,
    }
}

pub(crate) mod product_attribute {
    use autoxide_kernel::time::Date;
    use uuid::Uuid;

    /// Dòng của `catalog_product_attributes` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_product_attributes", scope = tenant)]
    pub(crate) struct ProductAttributeRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub attribute_id: Uuid,
        pub value_text: Option<String>,
        /// Số nguyên, hay số thập phân nhân theo `scale` của thuộc tính.
        pub value_integer: Option<i64>,
        pub value_boolean: Option<bool>,
        pub value_date: Option<Date>,
        pub option_id: Option<Uuid>,
    }
}

/// Dữ liệu luật dùng chung mọi khách (mặt điều khiển, D-198): không có `tenant_id`, đọc ở database
/// điều khiển.
pub(crate) mod restriction_rule {
    use autoxide_kernel::time::Date;
    use uuid::Uuid;

    /// Dòng của `catalog_restriction_rules` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_restriction_rules", scope = global)]
    pub(crate) struct RestrictionRuleRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub jurisdiction: String,
        pub code: String,
        /// `prohibited` hay `conditional`.
        pub level: String,
        /// JSON `{locale: tên}`.
        pub names: String,
        /// JSON: mã loại giấy tờ phải có.
        pub required_documents: String,
        pub legal_basis: String,
        pub source_url: String,
        pub effective_from: Date,
        pub effective_to: Option<Date>,
        pub pack_version: String,
    }
}

pub(crate) mod category_restriction {
    use uuid::Uuid;

    /// Dòng của `catalog_category_restrictions` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_category_restrictions", scope = tenant)]
    pub(crate) struct CategoryRestrictionRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub category_id: Uuid,
        pub rule_code: String,
    }
}

pub(crate) mod product_document {
    use autoxide_kernel::time::Date;
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_product_documents` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_product_documents", scope = tenant)]
    pub(crate) struct ProductDocumentRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub product_id: Uuid,
        pub org_id: Uuid,
        pub document_type: String,
        pub number: String,
        pub issued_by: String,
        pub issued_on: Date,
        pub expires_on: Option<Date>,
        pub file_key: Option<String>,
        pub created_at: Timestamp,
    }
}

pub(crate) mod rounding_rule {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_rounding_rules` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_rounding_rules", scope = tenant)]
    pub(crate) struct RoundingRuleRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub name: String,
        pub step_minor: i64,
        /// `up`, `down`, `nearest`.
        pub mode: String,
        pub ending_minor: Option<i64>,
        pub created_at: Timestamp,
    }
}

pub(crate) mod price_change {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_price_changes` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_price_changes", scope = tenant)]
    pub(crate) struct PriceChangeRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub price_list_id: Uuid,
        /// JSON: danh mục, sản phẩm, biến thể.
        pub filter: String,
        /// `set`, `percent`, `amount`.
        pub operation: String,
        pub value: i64,
        pub rounding_rule_id: Option<Uuid>,
        pub valid_from: Timestamp,
        pub valid_to: Option<Timestamp>,
        /// `draft`, `previewed`, `approved`, `applied`, `cancelled`.
        pub status: String,
        pub affected: i64,
        /// JSON của bản xem trước.
        pub preview: Option<String>,
        pub created_by: Option<Uuid>,
        pub approved_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod storefront_entry {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_storefront_entries` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_storefront_entries", scope = tenant)]
    pub(crate) struct StorefrontEntryRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        /// Nút bán có giá riêng (gốc, hay nút có bảng giá / tuỳ biến riêng).
        pub org_id: Uuid,
        pub product_id: Uuid,
        /// Nút sở hữu sản phẩm (người bán khi là sàn).
        pub owner_org_id: Uuid,
        pub visible: bool,
        pub currency: String,
        pub min_price_minor: i64,
        pub max_price_minor: i64,
        pub compare_at_minor: Option<i64>,
        pub sale_price_minor: Option<i64>,
        pub sale_ends_at: Option<Timestamp>,
        pub best_selling: i64,
        /// Điểm đánh giá × 100 (0 = chưa có).
        pub rating_x100: i32,
        pub rating_count: i64,
        pub variant_count: i32,
        pub published_at: Timestamp,
        pub refreshed_at: Timestamp,
        /// Đơn giá theo đơn vị cơ sở của biến thể rẻ nhất có lượng tịnh (m0012).
        pub unit_price_minor: Option<i64>,
        pub unit_price_unit: Option<String>,
    }
}

pub(crate) mod store_override {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_store_overrides` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_store_overrides", scope = tenant)]
    pub(crate) struct StoreOverrideRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub org_id: Uuid,
        pub product_id: Uuid,
        pub hidden: bool,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod synonym {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_synonyms` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_synonyms", scope = tenant)]
    pub(crate) struct SynonymRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub position: i32,
        /// JSON danh sách từ đã bỏ dấu, chữ thường (`search::fold`).
        pub terms: String,
        pub updated_at: Timestamp,
    }
}

/// Bộ sưu tập sản phẩm (bước 55).
pub(crate) mod collection {
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Dòng của `catalog_collections` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_collections", scope = tenant)]
    pub(crate) struct CollectionRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        /// Nút sở hữu; gốc (= ID khách) cho cả khách.
        pub org_id: Uuid,
        /// `manual` hay `rule`.
        pub kind: String,
        /// JSON quy tắc đã kiểm (`{}` với `manual`).
        pub rules: String,
        /// `manual`, `newest`, `price_asc`, `price_desc`, `best_selling`.
        pub sort: String,
        pub media_id: Option<Uuid>,
        /// `draft`, `active`, `archived`.
        pub status: String,
        pub starts_at: Option<Timestamp>,
        pub ends_at: Option<Timestamp>,
        pub created_at: Timestamp,
        /// Phiên bản (`ETag`).
        pub updated_at: Timestamp,
        /// Chữ soạn từ gợi ý của AI (nhãn khi công khai).
        pub ai_assisted: bool,
    }
}

pub(crate) mod collection_text {
    use uuid::Uuid;

    /// Dòng của `catalog_collection_texts` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_collection_texts", scope = tenant)]
    pub(crate) struct CollectionTextRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub collection_id: Uuid,
        pub locale: String,
        pub title: String,
        pub slug: String,
        pub description: String,
        pub meta_title: String,
        pub meta_description: String,
    }
}

pub(crate) mod collection_item {
    use uuid::Uuid;

    /// Dòng của `catalog_collection_items` qua lớp `db` của kernel (D-20261126-kernel-data-layer).
    #[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "catalog_collection_items", scope = tenant)]
    pub(crate) struct CollectionItemRow {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: autoxide_kernel::db::TenantKey,
        pub collection_id: Uuid,
        pub product_id: Uuid,
        pub position: i32,
    }
}

// Bán chạy, đánh giá, gợi ý sản phẩm (m0013) — file riêng để `entity.rs` không quá dài.
pub(crate) mod recommend;
pub(crate) use recommend::{co_purchase, embedding, product_stat, similar_product, sold_product};

// Nhập / xuất CSV (m0014).
pub(crate) mod transfer_entity;
pub(crate) use transfer_entity::{media_alt, suggestion, transfer, variant_attribute};

// Hàng số (m0019).
pub(crate) mod digital;
pub(crate) use digital::{digital_asset, download_grant};
// Tạo sản phẩm nháp từ ảnh (m0020).
pub(crate) mod image_draft_entity;
pub(crate) use image_draft_entity::image_draft;
