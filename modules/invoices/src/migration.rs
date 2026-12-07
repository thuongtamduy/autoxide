//! Migration của module `invoices`. Đã commit thì không sửa — thêm migration mới vào cuối [`all`].

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, ForeignKey, Index, Plan, Table};

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(CreateInvoices),
        autoxide_kernel::event::outbox_migration("m0002_create_events", "invoices"),
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "invoices"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0004_tenancy_events",
            vec![autoxide_kernel::event::tenant_table("invoices")],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "invoices"),
        autoxide_kernel::job::jobs_migration("m0005_create_jobs", "invoices"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0006_tenancy_jobs",
            vec![autoxide_kernel::job::tenant_table("invoices")],
        ),
        Box::new(AddPrintExportArchive),
        Box::new(AddBookedBySource),
        Box::new(AddLinePriceMode),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "invoices",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
        Box::new(AddLineNotDeclared),
        Box::new(AddLineExcise),
    ]
}

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

struct CreateInvoices;

const TABLES: [&str; 4] =
    ["invoices_mandates", "invoices_lines", "invoices_documents", "invoices_series"];

impl autoxide_kernel::migration::Migration for CreateInvoices {
    fn name(&self) -> &'static str {
        "m0001_create_invoices"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("invoices_series")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("kind", 32))
                .column(schema::string_len("symbol", 16))
                .column(schema::integer("year"))
                .column(schema::string_len_null("einvoice_provider", 32))
                .column(schema::string_len("status", 16))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "invoices_series",
            "invoices_series_key_idx",
            &["tenant_id", "org_id", "kind", "symbol", "year"],
            true,
        );
        plan.create_table(
            Table::new("invoices_documents")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid_null("on_behalf_of_org_id"))
                .column(schema::string_len("kind", 32))
                .column(schema::string_len_null("relation", 16))
                .column(schema::uuid_null("related_document_id"))
                .column(schema::string_len("direction", 16))
                .column(schema::uuid_null("series_id"))
                .column(schema::big_integer_null("number"))
                .column(schema::string_len("status", 16))
                .column(schema::date_null("issue_date"))
                .column(schema::boolean("prices_include_tax"))
                .column(schema::string_len("currency", 3))
                .column(schema::big_integer("subtotal_minor"))
                .column(schema::big_integer("tax_minor"))
                .column(schema::big_integer("total_minor"))
                .column(schema::text("buyer"))
                .column(schema::text("seller"))
                .column(schema::text("tax_snapshot"))
                .column(schema::string_len_null("provider_ref", 100))
                .column(schema::big_integer_null("provider_number"))
                .column(schema::string_len_null("authority_code", 100))
                .column(schema::string_len_null("lookup_code", 100))
                .column(schema::text_null("rejection_reason"))
                .column(schema::date_null("retention_until"))
                .column(schema::string_len("source_module", 64))
                .column(schema::string_len_null("source_id", 100))
                .column(schema::string_len("reference", 100))
                .column(schema::string_len("reference_fingerprint", 64))
                .column(schema::uuid_null("issued_by"))
                .column(schema::timestamp_with_time_zone_null("issued_at"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .foreign_key(
                    ForeignKey::new("invoices_documents_series_fk")
                        .from("invoices_documents", ["series_id"])
                        .to("invoices_series", ["id"]),
                ),
        );
        // Số trong một ký hiệu không trùng; nháp (`NULL`) không đụng nhau trên cả hai database.
        index(
            plan,
            "invoices_documents",
            "invoices_documents_number_idx",
            &["tenant_id", "series_id", "number"],
            true,
        );
        index(
            plan,
            "invoices_documents",
            "invoices_documents_reference_idx",
            &["tenant_id", "source_module", "reference"],
            true,
        );
        index(
            plan,
            "invoices_documents",
            "invoices_documents_org_idx",
            &["tenant_id", "org_id", "issue_date", "id"],
            false,
        );
        index(
            plan,
            "invoices_documents",
            "invoices_documents_status_sweep_idx",
            &["status", "updated_at"],
            false,
        );
        plan.create_table(
            Table::new("invoices_lines")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("document_id"))
                .column(schema::integer("line_no"))
                .column(schema::string_len("kind", 16))
                .column(schema::string_len_null("item_ref", 100))
                .column(schema::string_len("description", 500))
                .column(schema::string_len_null("unit", 32))
                .column(schema::string_len("quantity", 40))
                .column(schema::big_integer("unit_price_minor"))
                .column(schema::big_integer("discount_minor"))
                .column(schema::big_integer("net_minor"))
                .column(schema::string_len_null("tax_category", 64))
                .column(schema::string_len_null("rate_percent", 16))
                .column(schema::big_integer("tax_minor"))
                .column(schema::big_integer("total_minor"))
                .foreign_key(
                    ForeignKey::new("invoices_lines_document_fk")
                        .from("invoices_lines", ["document_id"])
                        .to("invoices_documents", ["id"]),
                ),
        );
        index(
            plan,
            "invoices_lines",
            "invoices_lines_document_idx",
            &["tenant_id", "document_id", "line_no"],
            false,
        );
        plan.create_table(
            Table::new("invoices_mandates")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("principal_org_id"))
                .column(schema::uuid("agent_org_id"))
                .column(schema::text("kinds"))
                .column(schema::date("valid_from"))
                .column(schema::date_null("valid_to"))
                .column(schema::uuid_null("document_file_id"))
                .column(schema::string_len("status", 16))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("revoked_at")),
        );
        index(
            plan,
            "invoices_mandates",
            "invoices_mandates_principal_idx",
            &["tenant_id", "principal_org_id", "status"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}

/// Bước 36 mục 7, 10, 11, 12: ảnh chụp tỉ giá trên chứng từ ngoại tệ, ẩn danh người mua
/// khi hết hạn lưu, mẫu in theo khách, bản xuất kế toán, bản lưu trữ.
struct AddPrintExportArchive;

const DOCUMENT_COLUMNS: [&str; 5] =
    ["exchange_rate", "exchange_rate_id", "base_currency", "base_total_minor", "buyer_purged_at"];

impl autoxide_kernel::migration::Migration for AddPrintExportArchive {
    fn name(&self) -> &'static str {
        "m0007_print_export_archive"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chỉ thêm được một cột mỗi câu `ALTER TABLE`.
        let columns = [
            schema::string_len_null("exchange_rate", 40),
            schema::uuid_null("exchange_rate_id"),
            schema::string_len_null("base_currency", 3),
            schema::big_integer_null("base_total_minor"),
            schema::timestamp_with_time_zone_null("buyer_purged_at"),
        ];
        for column in columns {
            plan.alter_table(Alter::table("invoices_documents").add_column(column));
        }
        // Quét chứng từ hết hạn lưu (job hằng ngày, mọi khách của database).
        index(
            plan,
            "invoices_documents",
            "invoices_documents_retention_sweep_idx",
            &["retention_until", "buyer_purged_at"],
            false,
        );
        plan.create_table(
            Table::new("invoices_templates")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // UUID nil = cả khách (cột trong khoá unique không để null: hai database xử lý
                // null khác nhau).
                .column(schema::uuid("org_id"))
                .column(schema::string_len("kind", 32))
                .column(schema::string_len("locale", 8))
                .column(schema::integer("version"))
                .column(schema::text("body"))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "invoices_templates",
            "invoices_templates_key_idx",
            &["tenant_id", "org_id", "kind", "locale"],
            true,
        );
        plan.create_table(
            Table::new("invoices_exports")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("profile", 32))
                .column(schema::string_len("format", 8))
                .column(schema::date("period_from"))
                .column(schema::date("period_to"))
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("file_key", 300))
                .column(schema::big_integer_null("size"))
                .column(schema::big_integer_null("row_count"))
                .column(schema::text_null("error"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "invoices_exports",
            "invoices_exports_created_idx",
            &["tenant_id", "created_at"],
            false,
        );
        plan.create_table(
            Table::new("invoices_archives")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("status", 16))
                .column(schema::string_len("reason", 32))
                .column(schema::string_len("storage_prefix", 300))
                .column(schema::string_len_null("manifest_sha256", 64))
                .column(schema::text_null("files"))
                .column(schema::date_null("retain_until"))
                .column(schema::text_null("error"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "invoices_archives",
            "invoices_archives_tenant_idx",
            &["tenant_id", "created_at"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["invoices_archives", "invoices_exports", "invoices_templates"] {
            plan.drop_table(table);
        }
        plan.drop_index("invoices_documents_retention_sweep_idx", "invoices_documents");
        for column in DOCUMENT_COLUMNS {
            plan.alter_table(Alter::table("invoices_documents").drop_column(column));
        }
    }
}

/// Cờ `booked_by_source`: chứng từ do module khác lập mà module đó đã tự ghi doanh thu (vd `orders`
/// ghi khi giao xong) — phát hành không ghi bút toán lần hai.
struct AddBookedBySource;

impl autoxide_kernel::migration::Migration for AddBookedBySource {
    fn name(&self) -> &'static str {
        "m0008_booked_by_source"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("invoices_documents")
                .add_column(schema::boolean("booked_by_source").default(false)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("invoices_documents").drop_column("booked_by_source"));
    }
}

/// Chế độ giá theo dòng và thuế cố định của dòng. Hai cột cho phép null (dòng cũ:
/// theo chứng từ, không thuế cố định), nên bản đang chạy không bị ảnh hưởng. Mỗi cột một lệnh `ALTER`: SQLite chỉ thêm
/// được một cột mỗi lệnh.
struct AddLinePriceMode;

impl autoxide_kernel::migration::Migration for AddLinePriceMode {
    fn name(&self) -> &'static str {
        "m0009_line_price_mode"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("invoices_lines").add_column(schema::boolean_null("tax_inclusive")),
        );
        plan.alter_table(
            Alter::table("invoices_lines").add_column(schema::big_integer_null("fixed_tax_minor")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for column in ["fixed_tax_minor", "tax_inclusive"] {
            plan.alter_table(Alter::table("invoices_lines").drop_column(column));
        }
    }
}

/// Cờ "không kê khai, tính nộp" GTGT của dòng (nông sản thô doanh nghiệp bán cho doanh nghiệp từ 01/01/2026): dòng thuế
/// 0, không có thuế suất, khác dòng không chịu thuế. Mặc định `false` nên dòng cũ và bản đang chạy không đổi.
struct AddLineNotDeclared;

impl autoxide_kernel::migration::Migration for AddLineNotDeclared {
    fn name(&self) -> &'static str {
        "m0010_line_not_declared"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("invoices_lines")
                .add_column(schema::boolean("vat_not_declared").default(false)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("invoices_lines").drop_column("vat_not_declared"));
    }
}

/// Index các điều chỉnh của một chứng từ gốc, và thuế tiêu thụ đặc biệt của dòng (`excise_minor`), đã nằm trong
/// `net_minor`: trên hoá đơn GTGT, thành tiền chưa thuế
/// của hàng chịu TTĐB là giá đã có TTĐB, tiền thuế chỉ là GTGT (Luật Thuế GTGT 48/2024/QH15 Điều 7 khoản 1 — do AI rà
/// 06/12/2026); cột này để ghi sổ TTĐB riêng (`tax.excise_payable`). Mặc định 0 nên dòng cũ và bản đang chạy không đổi.
struct AddLineExcise;

impl autoxide_kernel::migration::Migration for AddLineExcise {
    fn name(&self) -> &'static str {
        "m0011_line_excise"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("invoices_lines")
                .add_column(schema::big_integer("excise_minor").default(0)),
        );
        // Các điều chỉnh của một chứng từ gốc (trần cộng dồn của điều chỉnh giảm, mỗi lần lập / phát hành điều chỉnh):
        // không có index thì mỗi lần quét mọi chứng từ của khách — bảng giữ ít nhất 10 năm.
        index(
            plan,
            "invoices_documents",
            "invoices_documents_related_idx",
            &["tenant_id", "related_document_id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("invoices_documents_related_idx", "invoices_documents");
        plan.alter_table(Alter::table("invoices_lines").drop_column("excise_minor"));
    }
}
