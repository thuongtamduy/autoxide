//! Migration của module `catalog`. Đã commit thì không sửa — thêm migration mới vào cuối [`all`].
//!
//! Mọi bảng là cấp khách hàng: có `tenant_id`, unique và index bắt đầu bằng `tenant_id` (bước 33).
//! Kiểu cột dùng được trên cả SQLite và Postgres: tiền là `*_minor` (`big_integer`) + mã tiền tệ,
//! JSON lưu trong `text`, không `jsonb`, mảng hay enum của Postgres.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

mod collection_ai;
mod collections;
mod digital;
mod image_drafts;
mod list_indexes;
mod media_alts;
mod net_content;
mod recommend;
mod rule_changed_on;
mod search;
mod suggestions;
mod transfers;
mod variant_attributes;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(CreateCatalog),
        // Bảng `catalog_events` (transactional outbox) và `catalog_jobs`, định nghĩa ở kernel.
        autoxide_kernel::event::outbox_migration("m0002_create_events", "catalog"),
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "catalog"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0004_tenancy_events",
            vec![autoxide_kernel::event::tenant_table("catalog")],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "catalog"),
        autoxide_kernel::job::jobs_migration("m0005_create_jobs", "catalog"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0006_tenancy_jobs",
            vec![autoxide_kernel::job::tenant_table("catalog")],
        ),
        Box::new(CreateAttributes),
        Box::new(CreatePriceChanges),
        Box::new(CreateStorefront),
        Box::new(search::CreateSearch),
        // Bộ sưu tập sản phẩm (bước 55).
        Box::new(collections::CreateCollections),
        Box::new(net_content::AddNetContent),
        // Bán chạy, điểm đánh giá, thường mua cùng, sản phẩm tương tự.
        Box::new(recommend::CreateRecommendations),
        // Dấu `ai_assisted` của bộ sưu tập (bước 55).
        Box::new(collection_ai::AddCollectionAiAssisted),
        // Nhập / xuất CSV bằng job.
        Box::new(transfers::CreateTransfers),
        // Bản nháp AI cho mô tả và SEO.
        Box::new(suggestions::CreateSuggestions),
        // `alt` của ảnh sản phẩm theo ngôn ngữ.
        Box::new(media_alts::CreateMediaAlts),
        // Thuộc tính theo biến thể cho trang sản phẩm.
        Box::new(variant_attributes::CreateVariantAttributes),
        // Hàng số: file của biến thể, quyền tải theo dòng đơn.
        Box::new(digital::CreateDigital),
        // Tạo sản phẩm nháp từ ảnh bằng AI.
        Box::new(image_drafts::CreateImageDrafts),
        // Index cho danh sách có phân trang (bước 70 P9 mục 3).
        Box::new(list_indexes::CreateListIndexes),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "catalog",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
        // Ngày nạp gói đổi quy tắc: job hằng ngày tính lại danh mục gắn mã vừa đổi.
        Box::new(rule_changed_on::AddRuleChangedOn),
    ]
}

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

/// Bảng có khoá chính `id` (UUIDv7 sinh trong ứng dụng) và `tenant_id`.
fn table(name: &str) -> Table {
    Table::new(name).column(schema::pk_uuid("id")).column(schema::uuid("tenant_id"))
}

struct CreateCatalog;

/// Bảng của [`CreateCatalog`], theo thứ tự tạo (xoá theo thứ tự ngược).
const TABLES: [&str; 17] = [
    "catalog_products",
    "catalog_product_translations",
    "catalog_options",
    "catalog_option_values",
    "catalog_variants",
    "catalog_product_media",
    "catalog_categories",
    "catalog_category_paths",
    "catalog_category_translations",
    "catalog_product_categories",
    "catalog_bundle_components",
    "catalog_price_lists",
    "catalog_prices",
    "catalog_rounding_rules",
    "catalog_price_guards",
    "catalog_variant_costs",
    "catalog_store_overrides",
];

impl autoxide_kernel::migration::Migration for CreateCatalog {
    fn name(&self) -> &'static str {
        "m0001_create_catalog"
    }

    fn up(&self, plan: &mut Plan) {
        // Sản phẩm. `readiness` là cột dẫn xuất; `ever_active`: đã từng mở bán thì
        // không xoá được, chỉ lưu trữ.
        let mut products = table("catalog_products");
        products = products
            .column(schema::uuid("org_id"))
            .column(schema::string_len("kind", 16))
            .column(schema::string_len("status", 16))
            .column(schema::string_len("tax_category", 64))
            .column(schema::uuid_null("primary_category_id"))
            .column(schema::boolean("track_inventory"))
            .column(schema::boolean("allow_backorder"))
            .column(schema::boolean("lot_tracked"))
            .column(schema::boolean("serial_tracked"))
            .column(schema::integer_null("warranty_months"))
            .column(schema::string_len("readiness", 24))
            .column(schema::string_len("default_locale", 16))
            .column(schema::boolean("ai_assisted"))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::timestamp_with_time_zone_null("activated_at"))
            .column(schema::boolean("ever_active"));
        plan.create_table(products);
        let t = "catalog_products";
        index(plan, t, "catalog_products_org_idx", &["tenant_id", "org_id", "status", "id"], false);
        index(plan, t, "catalog_products_updated_idx", &["tenant_id", "updated_at", "id"], false);
        index(
            plan,
            t,
            "catalog_products_readiness_idx",
            &["tenant_id", "org_id", "readiness"],
            false,
        );
        // Nội dung theo ngôn ngữ. `search_key` = `search::fold` của tên + SKU + mô tả ngắn;
        // `name_key` = `search::exact_key` của tên (xếp khớp đúng dấu trước).
        let mut translations = table("catalog_product_translations");
        translations = translations
            .column(schema::uuid("product_id"))
            .column(schema::string_len("locale", 16))
            .column(schema::string_len("name", 200))
            .column(schema::string_len("slug", 100))
            .column(schema::text("short_description"))
            .column(schema::text("description"))
            .column(schema::string_len_null("meta_title", 200))
            .column(schema::string_len_null("meta_description", 500))
            .column(schema::text("search_key"))
            .column(schema::string_len("name_key", 200))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(translations);
        let t = "catalog_product_translations";
        index(plan, t, "catalog_product_tr_slug_unique", &["tenant_id", "locale", "slug"], true);
        index(plan, t, "catalog_product_tr_unique", &["tenant_id", "product_id", "locale"], true);
        // Tuỳ chọn (màu, cỡ…) và giá trị; tên theo ngôn ngữ là JSON `{locale: tên}`.
        let mut options = table("catalog_options");
        options = options
            .column(schema::uuid("product_id"))
            .column(schema::integer("position"))
            .column(schema::text("names"));
        plan.create_table(options);
        index(
            plan,
            "catalog_options",
            "catalog_options_product_idx",
            &["tenant_id", "product_id"],
            false,
        );
        let mut values = table("catalog_option_values");
        values = values
            .column(schema::uuid("product_id"))
            .column(schema::uuid("option_id"))
            .column(schema::integer("position"))
            .column(schema::text("labels"));
        plan.create_table(values);
        index(
            plan,
            "catalog_option_values",
            "catalog_option_values_product_idx",
            &["tenant_id", "product_id"],
            false,
        );
        // Biến thể. `sku_key`: SKU viết hoa, bỏ khoảng trắng; `option_key`: ID giá trị tuỳ chọn
        // sắp tăng, nối `,` (rỗng khi sản phẩm không có tuỳ chọn). `barcode` NULL lặp được ở cả
        // hai database (chuỗi rỗng chuẩn hoá thành NULL).
        let mut variants = table("catalog_variants");
        variants = variants
            .column(schema::uuid("product_id"))
            .column(schema::string_len("sku", 64))
            .column(schema::string_len("sku_key", 64))
            .column(schema::string_len_null("barcode", 32))
            .column(schema::string_len("option_key", 400))
            .column(schema::integer("position"))
            .column(schema::boolean("active"))
            .column(schema::string_len("sale_mode", 16))
            .column(schema::date_null("preorder_available_on"))
            .column(schema::big_integer_null("preorder_limit"))
            .column(schema::timestamp_with_time_zone_null("preorder_ends_at"))
            .column(schema::text_null("preorder_messages"))
            .column(schema::big_integer_null("weight_grams"))
            .column(schema::big_integer_null("length_mm"))
            .column(schema::big_integer_null("width_mm"))
            .column(schema::big_integer_null("height_mm"))
            .column(schema::uuid_null("image_media_id"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(variants);
        let t = "catalog_variants";
        index(plan, t, "catalog_variants_sku_unique", &["tenant_id", "sku_key"], true);
        index(plan, t, "catalog_variants_barcode_unique", &["tenant_id", "barcode"], true);
        index(
            plan,
            t,
            "catalog_variants_options_unique",
            &["tenant_id", "product_id", "option_key"],
            true,
        );
        // Ảnh của sản phẩm (media của module `media`, chỉ giữ ID).
        let mut media = table("catalog_product_media");
        media = media
            .column(schema::uuid("product_id"))
            .column(schema::uuid("media_id"))
            .column(schema::uuid_null("variant_id"))
            .column(schema::integer("position"))
            .column(schema::string_len("alt", 500));
        plan.create_table(media);
        index(
            plan,
            "catalog_product_media",
            "catalog_product_media_idx",
            &["tenant_id", "product_id", "position"],
            false,
        );
        // Danh mục dạng cây: bảng tổ tiên – con cháu (`catalog_category_paths`, gồm chính nó).
        let mut categories = table("catalog_categories");
        categories = categories
            .column(schema::uuid_null("parent_id"))
            .column(schema::integer("depth"))
            .column(schema::integer("position"))
            .column(schema::boolean("visible"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(categories);
        index(
            plan,
            "catalog_categories",
            "catalog_categories_parent_idx",
            &["tenant_id", "parent_id", "position"],
            false,
        );
        let mut paths = table("catalog_category_paths");
        paths = paths
            .column(schema::uuid("ancestor_id"))
            .column(schema::uuid("descendant_id"))
            .column(schema::integer("depth"));
        plan.create_table(paths);
        let t = "catalog_category_paths";
        index(
            plan,
            t,
            "catalog_category_paths_unique",
            &["tenant_id", "ancestor_id", "descendant_id"],
            true,
        );
        index(plan, t, "catalog_category_paths_desc_idx", &["tenant_id", "descendant_id"], false);
        let mut category_texts = table("catalog_category_translations");
        category_texts = category_texts
            .column(schema::uuid("category_id"))
            .column(schema::string_len("locale", 16))
            .column(schema::string_len("name", 200))
            .column(schema::string_len("slug", 100));
        plan.create_table(category_texts);
        let t = "catalog_category_translations";
        index(plan, t, "catalog_category_tr_slug_unique", &["tenant_id", "locale", "slug"], true);
        index(plan, t, "catalog_category_tr_unique", &["tenant_id", "category_id", "locale"], true);
        let mut product_categories = table("catalog_product_categories");
        product_categories = product_categories
            .column(schema::uuid("product_id"))
            .column(schema::uuid("category_id"));
        plan.create_table(product_categories);
        let t = "catalog_product_categories";
        index(
            plan,
            t,
            "catalog_product_cat_unique",
            &["tenant_id", "product_id", "category_id"],
            true,
        );
        index(
            plan,
            t,
            "catalog_product_cat_cat_idx",
            &["tenant_id", "category_id", "product_id"],
            false,
        );
        // Thành phần của combo.
        let mut components = table("catalog_bundle_components");
        components = components
            .column(schema::uuid("bundle_variant_id"))
            .column(schema::uuid("component_variant_id"))
            .column(schema::big_integer("quantity"));
        plan.create_table(components);
        index(
            plan,
            "catalog_bundle_components",
            "catalog_bundle_components_unique",
            &["tenant_id", "bundle_variant_id", "component_variant_id"],
            true,
        );
        // Bảng giá: mọi cột lọc và cột suy ra có ngay từ đầu; chưa dùng thì NULL.
        let mut lists = table("catalog_price_lists");
        lists = lists
            .column(schema::uuid("org_id"))
            .column(schema::string_len("name", 200))
            .column(schema::string_len("currency", 3))
            .column(schema::boolean("tax_inclusive"))
            .column(schema::string_len("audience", 16))
            .column(schema::uuid_null("company_id"))
            .column(schema::string_len_null("customer_group", 64))
            .column(schema::string_len_null("channel", 64))
            .column(schema::string_len_null("market", 16))
            .column(schema::uuid_null("derived_from"))
            .column(schema::big_integer("adjust_bp"))
            .column(schema::big_integer_null("adjust_minor"))
            .column(schema::uuid_null("rounding_rule_id"))
            .column(schema::integer("priority"))
            .column(schema::boolean("active"))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(lists);
        index(
            plan,
            "catalog_price_lists",
            "catalog_price_lists_org_idx",
            &["tenant_id", "org_id", "active"],
            false,
        );
        // Dòng giá: CHỈ THÊM, không sửa, không xoá. Giá hiệu lực lúc `t` = dòng có `valid_from`
        // lớn nhất ≤ `t` và (`valid_to` NULL hay > `t`).
        let mut prices = table("catalog_prices");
        prices = prices
            .column(schema::uuid("price_list_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::big_integer("amount_minor"))
            .column(schema::string_len("amount_currency", 3))
            .column(schema::big_integer_null("compare_at_minor"))
            .column(schema::timestamp_with_time_zone("valid_from"))
            .column(schema::timestamp_with_time_zone_null("valid_to"))
            .column(schema::string_len("source", 16))
            .column(schema::string_len_null("reference", 160))
            .column(schema::string_len_null("reference_fingerprint", 64))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"));
        plan.create_table(prices);
        let t = "catalog_prices";
        index(
            plan,
            t,
            "catalog_prices_lookup_idx",
            &["tenant_id", "price_list_id", "variant_id", "valid_from"],
            false,
        );
        index(
            plan,
            t,
            "catalog_prices_reference_unique",
            &["tenant_id", "price_list_id", "reference"],
            true,
        );
        // Quy tắc làm tròn giá đẹp.
        let mut rounding = table("catalog_rounding_rules");
        rounding = rounding
            .column(schema::string_len("name", 200))
            .column(schema::big_integer("step_minor"))
            .column(schema::string_len("mode", 8))
            .column(schema::big_integer_null("ending_minor"))
            .column(schema::timestamp_with_time_zone("created_at"));
        plan.create_table(rounding);
        index(
            plan,
            "catalog_rounding_rules",
            "catalog_rounding_rules_idx",
            &["tenant_id", "id"],
            false,
        );
        // Sàn giá.
        let mut guards = table("catalog_price_guards");
        guards = guards
            .column(schema::uuid("org_id"))
            .column(schema::uuid_null("category_id"))
            .column(schema::string_len("currency", 3))
            .column(schema::big_integer_null("min_price_minor"))
            .column(schema::big_integer_null("min_margin_bp"))
            .column(schema::string_len("action", 8))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(guards);
        index(
            plan,
            "catalog_price_guards",
            "catalog_price_guards_org_idx",
            &["tenant_id", "org_id"],
            false,
        );
        // Giá vốn dẫn xuất từ event `inventory.cost_changed`.
        let mut costs = table("catalog_variant_costs");
        costs = costs
            .column(schema::uuid("org_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::big_integer("unit_cost_minor"))
            .column(schema::string_len("currency", 3))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(costs);
        index(
            plan,
            "catalog_variant_costs",
            "catalog_variant_costs_unique",
            &["tenant_id", "variant_id", "org_id", "currency"],
            true,
        );
        // Cửa hàng ẩn sản phẩm của chuỗi.
        let mut overrides = table("catalog_store_overrides");
        overrides = overrides
            .column(schema::uuid("org_id"))
            .column(schema::uuid("product_id"))
            .column(schema::boolean("hidden"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(overrides);
        index(
            plan,
            "catalog_store_overrides",
            "catalog_store_overrides_unique",
            &["tenant_id", "org_id", "product_id"],
            true,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for name in TABLES.iter().rev() {
            plan.drop_table(*name);
        }
    }
}

struct CreateAttributes;

const ATTRIBUTE_TABLES: [&str; 7] = [
    "catalog_attributes",
    "catalog_attribute_options",
    "catalog_category_attributes",
    "catalog_product_attributes",
    "catalog_restriction_rules",
    "catalog_category_restrictions",
    "catalog_product_documents",
];

impl autoxide_kernel::migration::Migration for CreateAttributes {
    fn name(&self) -> &'static str {
        "m0007_attributes_restrictions"
    }

    fn up(&self, plan: &mut Plan) {
        // Thuộc tính của khách (xuất xứ, chất liệu…). `decimal` lưu nguyên theo `scale`.
        let mut attributes = table("catalog_attributes");
        attributes = attributes
            .column(schema::string_len("code", 64))
            .column(schema::string_len("data_type", 16))
            .column(schema::integer("scale"))
            .column(schema::string_len_null("unit", 16))
            .column(schema::text("names"))
            .column(schema::boolean("filterable"))
            .column(schema::string_len_null("legal_basis", 300))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(attributes);
        index(
            plan,
            "catalog_attributes",
            "catalog_attributes_code_unique",
            &["tenant_id", "code"],
            true,
        );
        let mut options = table("catalog_attribute_options");
        options = options
            .column(schema::uuid("attribute_id"))
            .column(schema::string_len("code", 64))
            .column(schema::text("labels"))
            .column(schema::integer("position"));
        plan.create_table(options);
        index(
            plan,
            "catalog_attribute_options",
            "catalog_attribute_options_unique",
            &["tenant_id", "attribute_id", "code"],
            true,
        );
        // Thuộc tính của danh mục; bắt buộc là dữ liệu có ngày hiệu lực.
        let mut category_attributes = table("catalog_category_attributes");
        category_attributes = category_attributes
            .column(schema::uuid("category_id"))
            .column(schema::uuid("attribute_id"))
            .column(schema::boolean("required"))
            .column(schema::boolean("applies_to_descendants"))
            .column(schema::date("effective_from"))
            .column(schema::date_null("effective_to"))
            .column(schema::string_len_null("legal_basis", 300));
        plan.create_table(category_attributes);
        index(
            plan,
            "catalog_category_attributes",
            "catalog_category_attributes_idx",
            &["tenant_id", "category_id"],
            false,
        );
        let mut values = table("catalog_product_attributes");
        values = values
            .column(schema::uuid("product_id"))
            .column(schema::uuid("attribute_id"))
            .column(schema::text_null("value_text"))
            .column(schema::big_integer_null("value_integer"))
            .column(schema::boolean_null("value_boolean"))
            .column(schema::date_null("value_date"))
            .column(schema::uuid_null("option_id"));
        plan.create_table(values);
        let t = "catalog_product_attributes";
        index(
            plan,
            t,
            "catalog_product_attr_option_idx",
            &["tenant_id", "attribute_id", "option_id", "product_id"],
            false,
        );
        index(
            plan,
            t,
            "catalog_product_attr_integer_idx",
            &["tenant_id", "attribute_id", "value_integer"],
            false,
        );
        index(plan, t, "catalog_product_attr_product_idx", &["tenant_id", "product_id"], false);
        // Dữ liệu luật dùng chung mọi khách (mặt điều khiển): không có `tenant_id`.
        plan.create_table(
            Table::new("catalog_restriction_rules")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("jurisdiction", 8))
                .column(schema::string_len("code", 64))
                .column(schema::string_len("level", 16))
                .column(schema::text("names"))
                .column(schema::text("required_documents"))
                .column(schema::string_len("legal_basis", 300))
                .column(schema::string_len("source_url", 300))
                .column(schema::date("effective_from"))
                .column(schema::date_null("effective_to"))
                .column(schema::string_len("pack_version", 32)),
        );
        index(
            plan,
            "catalog_restriction_rules",
            "catalog_restriction_rules_unique",
            &["jurisdiction", "code", "effective_from"],
            true,
        );
        let mut links = table("catalog_category_restrictions");
        links =
            links.column(schema::uuid("category_id")).column(schema::string_len("rule_code", 64));
        plan.create_table(links);
        index(
            plan,
            "catalog_category_restrictions",
            "catalog_category_restrictions_unique",
            &["tenant_id", "category_id", "rule_code"],
            true,
        );
        let mut documents = table("catalog_product_documents");
        documents = documents
            .column(schema::uuid("product_id"))
            .column(schema::uuid("org_id"))
            .column(schema::string_len("document_type", 64))
            .column(schema::string_len("number", 100))
            .column(schema::string_len("issued_by", 200))
            .column(schema::date("issued_on"))
            .column(schema::date_null("expires_on"))
            .column(schema::string_len_null("file_key", 300))
            .column(schema::timestamp_with_time_zone("created_at"));
        plan.create_table(documents);
        index(
            plan,
            "catalog_product_documents",
            "catalog_product_documents_idx",
            &["tenant_id", "product_id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for name in ATTRIBUTE_TABLES.iter().rev() {
            plan.drop_table(*name);
        }
    }
}

struct CreatePriceChanges;

impl autoxide_kernel::migration::Migration for CreatePriceChanges {
    fn name(&self) -> &'static str {
        "m0008_price_changes"
    }

    fn up(&self, plan: &mut Plan) {
        // Đổi giá hàng loạt: nháp → xem trước → duyệt → job ghi dòng giá `bulk`.
        let mut changes = table("catalog_price_changes");
        changes = changes
            .column(schema::uuid("price_list_id"))
            .column(schema::text("filter"))
            .column(schema::string_len("operation", 16))
            .column(schema::big_integer("value"))
            .column(schema::uuid_null("rounding_rule_id"))
            .column(schema::timestamp_with_time_zone("valid_from"))
            .column(schema::timestamp_with_time_zone_null("valid_to"))
            .column(schema::string_len("status", 16))
            .column(schema::big_integer("affected"))
            .column(schema::text_null("preview"))
            .column(schema::uuid_null("created_by"))
            .column(schema::uuid_null("approved_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(changes);
        index(
            plan,
            "catalog_price_changes",
            "catalog_price_changes_list_idx",
            &["tenant_id", "price_list_id", "id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_price_changes");
    }
}

struct CreateStorefront;

impl autoxide_kernel::migration::Migration for CreateStorefront {
    fn name(&self) -> &'static str {
        "m0009_storefront"
    }

    fn up(&self, plan: &mut Plan) {
        // Bảng dẫn xuất cho đọc công khai: một dòng mỗi (nút bán có giá riêng, sản phẩm). Giá,
        // hiện / ẩn và cột sắp xếp ghi sẵn để lọc và sắp có index; job dựng lại (chạy lại được).
        let mut entries = table("catalog_storefront_entries");
        entries = entries
            .column(schema::uuid("org_id"))
            .column(schema::uuid("product_id"))
            .column(schema::uuid("owner_org_id"))
            .column(schema::boolean("visible"))
            .column(schema::string_len("currency", 3))
            .column(schema::big_integer("min_price_minor"))
            .column(schema::big_integer("max_price_minor"))
            .column(schema::big_integer_null("compare_at_minor"))
            .column(schema::big_integer_null("sale_price_minor"))
            .column(schema::timestamp_with_time_zone_null("sale_ends_at"))
            .column(schema::big_integer("best_selling"))
            .column(schema::integer("rating_x100"))
            .column(schema::big_integer("rating_count"))
            .column(schema::integer("variant_count"))
            .column(schema::timestamp_with_time_zone("published_at"))
            .column(schema::timestamp_with_time_zone("refreshed_at"));
        plan.create_table(entries);
        let t = "catalog_storefront_entries";
        index(plan, t, "catalog_storefront_unique", &["tenant_id", "org_id", "product_id"], true);
        index(
            plan,
            t,
            "catalog_storefront_price_idx",
            &["tenant_id", "org_id", "visible", "min_price_minor", "id"],
            false,
        );
        index(
            plan,
            t,
            "catalog_storefront_newest_idx",
            &["tenant_id", "org_id", "visible", "published_at", "id"],
            false,
        );
        index(
            plan,
            t,
            "catalog_storefront_selling_idx",
            &["tenant_id", "org_id", "visible", "best_selling", "id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_storefront_entries");
    }
}
