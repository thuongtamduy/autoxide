//! Tenant-level tables of the kernel, on every database of data: every key and index of a tenant starts with
//! `tenant_id` (an index that scans every tenant is named `…_sweep_idx`).

use crate::migration::schema;
use crate::migration::{Index, Plan, Table};

pub(super) fn create(plan: &mut Plan) {
    // `kernel_user_flags`: Cờ của người dùng (đã xem hướng dẫn, đã đóng thông báo…).
    plan.create_table(
        Table::new("kernel_user_flags")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("user_id"))
            .column(schema::string_len("key", 100))
            .column(schema::string_len("value", 200))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("kernel_user_flags_user_key")
            .on("kernel_user_flags", ["tenant_id", "user_id", "key"]),
    );
    // `kernel_tenant_settings`: Cấu hình theo khách.
    plan.create_table(
        Table::new("kernel_tenant_settings")
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("name", 100))
            .column(schema::text("value"))
            .column(schema::boolean("secret"))
            .column(schema::uuid_null("updated_by"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["tenant_id", "name"]),
    );
    // `kernel_tenant_flags`: Khách tự bật / tắt một feature flag cho mình (ghi đè rollout toàn hệ thống).
    plan.create_table(
        Table::new("kernel_tenant_flags")
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("key", 128))
            .column(schema::boolean("enabled"))
            .column(schema::uuid_null("updated_by"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["tenant_id", "key"]),
    );
    imports(plan);
    // `kernel_org_units`: Nút của cây tổ chức trong mỗi khách.
    plan.create_table(
        Table::new("kernel_org_units")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::uuid_null("parent_id"))
            .column(schema::integer("depth"))
            .column(schema::boolean("writable"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("kernel_org_units_parent_idx")
            .on("kernel_org_units", ["tenant_id", "parent_id"]),
    );
    // `kernel_org_closure`: Bảng tổ tiên – con cháu của cây tổ chức (closure table).
    plan.create_table(
        Table::new("kernel_org_closure")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("ancestor_id"))
            .column(schema::uuid("descendant_id"))
            .column(schema::integer("depth"))
            .primary_key(["tenant_id", "ancestor_id", "descendant_id"]),
    );
    plan.create_index(
        Index::new("kernel_org_closure_descendant_idx")
            .on("kernel_org_closure", ["tenant_id", "descendant_id", "depth"]),
    );
    // `kernel_event_deliveries`: Trạng thái giao event theo từng bên nhận: bên lỗi thử lại riêng.
    plan.create_table(
        Table::new("kernel_event_deliveries")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("module", 64))
            .column(schema::uuid("event_id"))
            .column(schema::string_len("subscriber", 64))
            .column(schema::integer("attempts"))
            .column(schema::timestamp_with_time_zone("next_attempt_at"))
            .column(schema::timestamp_with_time_zone_null("claimed_until"))
            .column(schema::timestamp_with_time_zone_null("delivered_at"))
            .column(schema::timestamp_with_time_zone_null("failed_at"))
            .column(schema::text_null("last_error"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    // Dọn event và đếm tồn đọng theo module phát.
    plan.create_index(
        Index::new("kernel_event_deliveries_module_sweep_idx")
            .on("kernel_event_deliveries", ["module", "delivered_at", "event_id"]),
    );
    // Bộ phát quét mọi khách tìm dòng tới hạn, như bảng event (`…_pending_sweep_idx`).
    plan.create_index(
        Index::new("kernel_event_deliveries_pending_sweep_idx")
            .on("kernel_event_deliveries", ["delivered_at", "failed_at", "next_attempt_at"]),
    );
    // Mỗi bên nhận một dòng cho một event (chặn hai tiến trình cùng ghi).
    plan.create_index(
        Index::unique("kernel_event_deliveries_subscriber_idx")
            .on("kernel_event_deliveries", ["tenant_id", "module", "event_id", "subscriber"]),
    );
    // `kernel_job_runs`: Job người dùng theo dõi được (tiến độ, kết quả).
    plan.create_table(
        Table::new("kernel_job_runs")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("module", 64))
            .column(schema::string_len("kind", 128))
            .column(schema::string_len("label", 500))
            .column(schema::uuid_null("requested_by"))
            .column(schema::uuid_null("org_id"))
            .column(schema::string_len("status", 16))
            .column(schema::big_integer_null("progress_done"))
            .column(schema::big_integer_null("progress_total"))
            .column(schema::text_null("result"))
            .column(schema::text_null("error"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::timestamp_with_time_zone_null("finished_at")),
    );
    plan.create_index(
        Index::new("kernel_job_runs_finished_sweep_idx").on("kernel_job_runs", ["finished_at"]),
    );
    plan.create_index(
        Index::new("kernel_job_runs_kind_page_idx")
            .on("kernel_job_runs", ["tenant_id", "kind", "id"]),
    );
    plan.create_index(
        Index::new("kernel_job_runs_page_idx").on("kernel_job_runs", ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("kernel_job_runs_requester_idx")
            .on("kernel_job_runs", ["tenant_id", "requested_by", "id"]),
    );
    plan.create_index(
        Index::new("kernel_job_runs_status_idx")
            .on("kernel_job_runs", ["tenant_id", "status", "id"]),
    );
    // `kernel_approval_requests`: Yêu cầu duyệt lệnh của agent hay do module tạo.
    plan.create_table(
        Table::new("kernel_approval_requests")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("requested_by"))
            .column(schema::uuid_null("api_key_id"))
            .column(schema::string_len("summary", 600))
            .column(schema::string_len("body_hash", 64))
            .column(schema::text("permissions"))
            .column(schema::string_len("status", 16))
            .column(schema::uuid_null("decided_by"))
            .column(schema::timestamp_with_time_zone_null("decided_at"))
            .column(schema::string_len_null("reason", 2000))
            .column(schema::timestamp_with_time_zone("expires_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::text_null("requester"))
            .column(schema::string_len_null("kind", 64))
            .column(schema::string_len_null("reference", 128))
            .column(schema::text_null("decider")),
    );
    plan.create_index(
        Index::new("kernel_approval_requests_list_idx")
            .on("kernel_approval_requests", ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("kernel_approval_requests_reference_idx")
            .on("kernel_approval_requests", ["tenant_id", "kind", "reference", "status"]),
    );
    plan.create_index(
        Index::new("kernel_approval_requests_status_page_idx")
            .on("kernel_approval_requests", ["tenant_id", "status", "id"]),
    );
    // `kernel_connection_status`: Lần dùng / lỗi cuối của kết nối ra ngoài.
    plan.create_table(
        Table::new("kernel_connection_status")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("connection", 128))
            .column(schema::timestamp_with_time_zone_null("last_used_at"))
            .column(schema::string_len_null("last_error", 2000))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("kernel_connection_status_connection")
            .on("kernel_connection_status", ["tenant_id", "connection"]),
    );
    // `kernel_request_log`: Nhật ký request theo khách.
    plan.create_table(
        Table::new("kernel_request_log")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::timestamp_with_time_zone("at"))
            .column(schema::timestamp_with_time_zone("expires_at"))
            .column(schema::string_len("actor_kind", 16))
            .column(schema::uuid_null("user_id"))
            .column(schema::uuid_null("api_key_id"))
            .column(schema::string_len("method", 8))
            .column(schema::string_len("path", 300))
            .column(schema::integer("status"))
            .column(schema::string_len_null("code", 200))
            .column(schema::big_integer("duration_ms"))
            .column(schema::string_len_null("idempotency_key", 255))
            .column(schema::uuid_null("approval_id"))
            .column(schema::string_len_null("request_id", 128))
            .column(schema::string_len_null("trace_id", 32)),
    );
    plan.create_index(
        Index::new("kernel_request_log_actor_idx")
            .on("kernel_request_log", ["tenant_id", "actor_kind", "id"]),
    );
    plan.create_index(
        Index::new("kernel_request_log_expires_sweep_idx").on("kernel_request_log", ["expires_at"]),
    );
    plan.create_index(
        Index::new("kernel_request_log_key_idx")
            .on("kernel_request_log", ["tenant_id", "api_key_id", "id"]),
    );
    plan.create_index(
        Index::new("kernel_request_log_tenant_idx").on("kernel_request_log", ["tenant_id", "id"]),
    );
    sandboxes(plan);
    // `kernel_shares`: Chia sẻ bản ghi có hạn.
    plan.create_table(
        Table::new("kernel_shares")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("object_kind", 100))
            .column(schema::uuid("object_id"))
            .column(schema::string_len("subject_kind", 16))
            .column(schema::uuid("subject_id"))
            .column(schema::string_len("relation", 50))
            .column(schema::timestamp_with_time_zone_null("expires_at"))
            .column(schema::uuid("granted_by"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    plan.create_index(
        Index::new("kernel_shares_page_idx")
            .on("kernel_shares", ["tenant_id", "object_kind", "object_id", "id"]),
    );
    plan.create_index(Index::new("kernel_shares_subject_idx").on(
        "kernel_shares",
        ["tenant_id", "subject_kind", "subject_id", "object_kind", "object_id"],
    ));
    plan.create_index(Index::unique("kernel_shares_unique").on(
        "kernel_shares",
        ["tenant_id", "object_kind", "object_id", "subject_kind", "subject_id", "relation"],
    ));
    // `kernel_tenant_keys`: Khoá của khách: nhà cung cấp và giá trị kiểm, không bao giờ là khoá.
    plan.create_table(
        Table::new("kernel_tenant_keys")
            .column(schema::pk_uuid("tenant_id"))
            .column(schema::string_len("provider", 32))
            .column(schema::string_len("check_value", 64))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone_null("destroyed_at")),
    );
    // `kernel_data_keys`: Khoá dữ liệu, bọc bằng khoá của khách hay khoá bản cài; mỗi (khách, mục đích, loại) nhiều nhất một khoá đang dùng.
    plan.create_table(
        Table::new("kernel_data_keys")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("purpose", 120))
            .column(schema::string_len("kind", 16))
            // Tên cột có `sealed`: bản xuất dữ liệu khách bỏ cột này (`transfer::is_secret_column`).
            .column(schema::text("sealed_key"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone_null("retired_at"))
            .column(schema::big_integer_null("retired_sequence")),
    );
    plan.create_index(
        Index::unique("kernel_data_keys_active")
            .on("kernel_data_keys", ["tenant_id", "purpose", "kind"])
            .filter(r#""retired_at" IS NULL"#),
    );
    plan.create_index(
        Index::new("kernel_data_keys_lookup")
            .on("kernel_data_keys", ["tenant_id", "purpose", "kind", "id"]),
    );
}

/// Bulk import (`ops::imports`): the runs, the uploaded file in pieces, the errors of rows.
fn imports(plan: &mut Plan) {
    // `kernel_imports`: Lượt nhập dữ liệu hàng loạt (một importer, một file): trạng thái và tiến độ, ghi cùng mỗi lô.
    plan.create_table(
        Table::new("kernel_imports")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("importer", 128))
            .column(schema::string_len("status", 16))
            .column(schema::boolean("dry_run"))
            .column(schema::string_len("format", 8))
            .column(schema::string_len_null("file_name", 255))
            .column(schema::big_integer("file_size"))
            .column(schema::text("mapping"))
            .column(schema::uuid("created_by"))
            .column(schema::big_integer_null("total_rows"))
            .column(schema::big_integer("rows_read"))
            .column(schema::big_integer("rows_valid"))
            .column(schema::big_integer("rows_failed"))
            .column(schema::big_integer("rows_written"))
            .column(schema::big_integer("errors_stored"))
            .column(schema::string_len_null("error_code", 128))
            .column(schema::text_null("error_message"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::timestamp_with_time_zone_null("started_at"))
            .column(schema::timestamp_with_time_zone_null("finished_at")),
    );
    // Danh sách lượt của khách (quản trị) và của một người, mới trước.
    plan.create_index(
        Index::new("kernel_imports_tenant_idx").on("kernel_imports", ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("kernel_imports_creator_idx")
            .on("kernel_imports", ["tenant_id", "created_by", "id"]),
    );
    // Job dọn của khách tìm lượt quá hạn lưu.
    plan.create_index(
        Index::new("kernel_imports_updated_idx")
            .on("kernel_imports", ["tenant_id", "updated_at", "id"]),
    );
    // `kernel_import_chunks`: File của lượt nhập, cắt thành khối; xoá khi lượt kết thúc.
    plan.create_table(
        Table::new("kernel_import_chunks")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("import_id"))
            .column(schema::integer("seq"))
            .column(schema::blob("data"))
            .primary_key(["tenant_id", "import_id", "seq"]),
    );
    // `kernel_import_errors`: Lỗi của từng dòng trong file nhập (có trần số lỗi lưu mỗi lượt).
    plan.create_table(
        Table::new("kernel_import_errors")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("import_id"))
            .column(schema::big_integer("seq"))
            .column(schema::big_integer("row_number"))
            .column(schema::string_len_null("column_name", 128))
            .column(schema::string_len("code", 128))
            .column(schema::text("message"))
            .primary_key(["tenant_id", "import_id", "seq"]),
    );
}

pub(super) fn drop(plan: &mut Plan) {
    for table in [
        "kernel_import_errors",
        "kernel_import_chunks",
        "kernel_imports",
        "kernel_data_keys",
        "kernel_tenant_keys",
        "kernel_shares",
        "kernel_sandbox_links",
        "kernel_sandbox_messages",
        "kernel_request_log",
        "kernel_connection_status",
        "kernel_approval_requests",
        "kernel_job_runs",
        "kernel_event_deliveries",
        "kernel_org_closure",
        "kernel_org_units",
        "kernel_tenant_flags",
        "kernel_tenant_settings",
        "kernel_user_flags",
    ] {
        plan.drop_table(table);
    }
}

/// `kernel_sandbox_messages` and `kernel_sandbox_links`: created here, dropped by `m0014_flat_tenants`, whose `down` creates
/// them again.
pub(super) fn sandboxes(plan: &mut Plan) {
    // `kernel_sandbox_messages`: Hộp thư giả của khách thử nghiệm.
    plan.create_table(
        Table::new("kernel_sandbox_messages")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("channel", 16))
            .column(schema::string_len("provider", 64))
            .column(schema::string_len("reason", 32))
            .column(schema::string_len_null("recipient", 320))
            .column(schema::string_len_null("subject", 320))
            .column(schema::text("body"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    plan.create_index(
        Index::new("kernel_sandbox_messages_tenant")
            .on("kernel_sandbox_messages", ["tenant_id", "id"]),
    );
    // `kernel_sandbox_links`: Bản ghi chép sang khách thử nghiệm và bản gốc của nó.
    plan.create_table(
        Table::new("kernel_sandbox_links")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("kind", 64))
            .column(schema::uuid("record_id"))
            .column(schema::uuid_null("source_id"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("kernel_sandbox_links_record")
            .on("kernel_sandbox_links", ["tenant_id", "kind", "record_id"]),
    );
    plan.create_index(
        Index::new("kernel_sandbox_links_source")
            .on("kernel_sandbox_links", ["tenant_id", "kind", "source_id"]),
    );
}
