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
    // `kernel_saved_views`: View đã lưu của danh sách.
    plan.create_table(
        Table::new("kernel_saved_views")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("resource", 200))
            .column(schema::string_len("name", 400))
            .column(schema::string_len("scope", 16))
            .column(schema::uuid_null("org_id"))
            .column(schema::uuid("owner_id"))
            .column(schema::text("params"))
            .column(schema::text("columns"))
            .column(schema::string_len_null("group_by", 64))
            .column(schema::string_len_null("density", 16))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::new("kernel_saved_views_owner_idx")
            .on("kernel_saved_views", ["tenant_id", "owner_id", "id"]),
    );
    plan.create_index(
        Index::new("kernel_saved_views_page_idx").on("kernel_saved_views", ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("kernel_saved_views_resource_page_idx")
            .on("kernel_saved_views", ["tenant_id", "resource", "id"]),
    );
    // `kernel_work_states`: Hoãn / giao việc của hộp việc.
    plan.create_table(
        Table::new("kernel_work_states")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("key", 300))
            .column(schema::uuid("user_id"))
            .column(schema::timestamp_with_time_zone_null("snoozed_until"))
            .column(schema::uuid_null("assignee_id"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("kernel_work_states_key")
            .on("kernel_work_states", ["tenant_id", "key", "user_id"]),
    );
    // Dọn dòng hoãn hết hạn của một khách.
    plan.create_index(
        Index::new("kernel_work_states_snooze_idx")
            .on("kernel_work_states", ["tenant_id", "snoozed_until"]),
    );
    // `kernel_record_notes`: Ghi chú trên mọi bản ghi.
    plan.create_table(
        Table::new("kernel_record_notes")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("kind", 128))
            .column(schema::string_len("record_id", 200))
            .column(schema::uuid("author_id"))
            .column(schema::text("body"))
            .column(schema::text("mentions"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    plan.create_index(
        Index::new("kernel_record_notes_record_idx")
            .on("kernel_record_notes", ["tenant_id", "kind", "record_id", "id"]),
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
    // `kernel_dual_control_thresholds`: Ngưỡng của lệnh hai người theo khách, có ngày hiệu lực.
    plan.create_table(
        Table::new("kernel_dual_control_thresholds")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("command", 128))
            .column(schema::string_len("currency", 3))
            .column(schema::big_integer("amount_minor"))
            .column(schema::timestamp_with_time_zone("effective_from"))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    plan.create_index(Index::new("kernel_dual_control_thresholds_lookup_idx").on(
        "kernel_dual_control_thresholds",
        ["tenant_id", "command", "currency", "effective_from"],
    ));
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
    // `kernel_pins`: Ghim của người dùng.
    plan.create_table(
        Table::new("kernel_pins")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("user_id"))
            .column(schema::string_len("kind", 16))
            .column(schema::string_len("target", 200))
            .column(schema::string_len_null("label", 800))
            .column(schema::integer("position"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    plan.create_index(
        Index::new("kernel_pins_page_idx")
            .on("kernel_pins", ["tenant_id", "user_id", "position", "id"]),
    );
    plan.create_index(
        Index::unique("kernel_pins_user_target")
            .on("kernel_pins", ["tenant_id", "user_id", "target"]),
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
    // `kernel_search_docs`: Chỉ mục tìm kiếm mặc định; chỉ mục "chứa" của `fold_key` tạo riêng (`search::database::create_text_index`).
    plan.create_table(
        Table::new("kernel_search_docs")
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("kind", 64))
            .column(schema::uuid("id"))
            .column(schema::uuid("org_id"))
            .column(schema::string_len("locale", 16))
            .column(schema::text("primary_exact"))
            .column(schema::text("primary_fold"))
            .column(schema::text("exact_key"))
            .column(schema::text("fold_key"))
            .column(schema::text("fields"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["tenant_id", "kind", "id"]),
    );
    plan.create_index(
        Index::new("kernel_search_docs_org_idx")
            .on("kernel_search_docs", ["tenant_id", "kind", "org_id"]),
    );
    // `kernel_search_filters`: Giá trị lọc của tài liệu trong chỉ mục tìm kiếm.
    plan.create_table(
        Table::new("kernel_search_filters")
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("kind", 64))
            .column(schema::uuid("doc_id"))
            .column(schema::string_len("name", 64))
            .column(schema::string_len("value", 200))
            .primary_key(["tenant_id", "kind", "doc_id", "name"]),
    );
    plan.create_index(
        Index::new("kernel_search_filters_value_idx")
            .on("kernel_search_filters", ["tenant_id", "kind", "name", "value"]),
    );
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

pub(super) fn drop(plan: &mut Plan) {
    for table in [
        "kernel_data_keys",
        "kernel_tenant_keys",
        "kernel_shares",
        "kernel_sandbox_links",
        "kernel_sandbox_messages",
        "kernel_search_filters",
        "kernel_search_docs",
        "kernel_request_log",
        "kernel_pins",
        "kernel_connection_status",
        "kernel_dual_control_thresholds",
        "kernel_approval_requests",
        "kernel_record_notes",
        "kernel_work_states",
        "kernel_saved_views",
        "kernel_job_runs",
        "kernel_event_deliveries",
        "kernel_org_closure",
        "kernel_org_units",
        "kernel_tenant_settings",
        "kernel_user_flags",
    ] {
        plan.drop_table(table);
    }
}
