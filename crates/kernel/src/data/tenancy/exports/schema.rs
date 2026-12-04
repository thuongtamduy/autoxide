//! The `kernel_tenant_exports` table (control plane) and its migrations.

use crate::migration::schema;
use crate::migration::{Index, Migration, Plan, Table};

/// The `kernel_tenant_exports` table.
pub(crate) struct CreateTenantExports;

impl Migration for CreateTenantExports {
    fn name(&self) -> &'static str {
        "m0015_create_tenant_exports"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("kernel_tenant_exports")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("status", 16))
                .column(schema::string_len("reason", 32))
                .column(schema::uuid_null("requested_by"))
                .column(schema::text("tables"))
                .column(schema::big_integer_null("size"))
                .column(schema::text_null("error"))
                .column(schema::string_len_null("link_hash", 64))
                .column(schema::timestamp_with_time_zone_null("link_expires_at"))
                .column(schema::timestamp_with_time_zone_null("expires_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        for (name, columns) in [
            ("kernel_tenant_exports_tenant_idx", &["tenant_id", "id"][..]),
            ("kernel_tenant_exports_expiry_idx", &["status", "expires_at"][..]),
        ] {
            plan.create_index((Index::new(name)).on("kernel_tenant_exports", columns));
        }
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("kernel_tenant_exports");
    }
}

/// At most one unfinished (`pending` / `running`) export per tenant: a partial unique index, so two requests at the
/// same moment (Postgres runs them side by side) make one run, not two. Runs left over from before, more than one
/// unfinished for a tenant, keep the oldest and fail the others first.
pub(crate) struct AddTenantExportUnfinished;

/// The partial unique index: one unfinished export per tenant.
pub(super) const UNFINISHED_INDEX: &str = "kernel_tenant_exports_unfinished_unique";

impl Migration for AddTenantExportUnfinished {
    fn name(&self) -> &'static str {
        "k0009_tenant_export_unfinished"
    }

    fn up(&self, plan: &mut Plan) {
        // `updated_at = created_at`: giá trị thời gian có sẵn, không cần hàm "bây giờ" (mỗi database lưu một dạng).
        // Câu con tương quan chạy được trên cả hai database: lượt chưa xong có lượt chưa xong cũ hơn của cùng khách
        // thì thất bại (job của nó thấy `failed` và không làm gì).
        plan.sql(
            "UPDATE kernel_tenant_exports SET status = 'failed', \
             error = 'another export of the tenant was already unfinished', updated_at = created_at \
             WHERE status IN ('pending', 'running') AND EXISTS (SELECT 1 FROM kernel_tenant_exports older \
             WHERE older.tenant_id = kernel_tenant_exports.tenant_id \
             AND older.status IN ('pending', 'running') AND older.id < kernel_tenant_exports.id)",
        );
        plan.create_index(
            Index::unique(UNFINISHED_INDEX)
                .on("kernel_tenant_exports", ["tenant_id"])
                .filter("\"status\" IN ('pending', 'running')"),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(UNFINISHED_INDEX, "kernel_tenant_exports");
    }
}
