//! Who may do what: roles, memberships, API keys, guardrails of child tenants, delegations, support access.

use autoxide_kernel::migration::prelude::*;

pub(super) fn create(plan: &mut Plan) {
    plan.create_table(
        Table::new("auth_role")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("name", 64))
            .column(schema::string_len("description", 500))
            // `true`: role có mọi permission, kể cả permission thêm sau. Chỉ
            // role `admin` dựng sẵn mang cờ này; API không cho đặt.
            .column(schema::boolean("all_permissions"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::boolean("requires_mfa").default(false)),
    );
    plan.create_index(
        Index::unique("auth_role_name_unique").on("auth_role", ["tenant_id", "name"]),
    );
    plan.create_index(Index::new("auth_role_tenant_list_idx").on("auth_role", ["tenant_id", "id"]));
    plan.create_table(
        Table::new("auth_role_permission")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("role_id"))
            .column(schema::string_len("permission", 200))
            .column(schema::string_len("scope", 16).default("tenant"))
            .column(schema::string_len("effect", 8).default("allow"))
            .foreign_key(
                ForeignKey::new("auth_role_permission_role_fk")
                    .from("auth_role_permission", ["role_id"])
                    .to("auth_role", ["id"])
                    .on_delete(ForeignKeyAction::Cascade),
            ),
    );
    plan.create_index(
        Index::unique("auth_role_permission_unique")
            .on("auth_role_permission", ["tenant_id", "role_id", "permission"]),
    );
    plan.create_table(
        Table::new("auth_user_role")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("user_id"))
            .column(schema::uuid("role_id"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::uuid_null("org_id"))
            .column(schema::text_null("conditions"))
            .column(schema::boolean("eligible").default(false))
            .foreign_key(
                ForeignKey::new("auth_user_role_role_fk")
                    .from("auth_user_role", ["role_id"])
                    .to("auth_role", ["id"])
                    .on_delete(ForeignKeyAction::Cascade),
            )
            .foreign_key(
                ForeignKey::new("auth_user_role_user_fk")
                    .from("auth_user_role", ["user_id"])
                    .to("auth_user", ["id"])
                    .on_delete(ForeignKeyAction::Cascade),
            ),
    );
    plan.create_index(
        Index::new("auth_user_role_org_idx").on("auth_user_role", ["tenant_id", "org_id"]),
    );
    // Tra "ai có role này" (đếm admin) mà không quét cả bảng.
    plan.create_index(
        Index::new("auth_user_role_role_idx").on("auth_user_role", ["tenant_id", "role_id"]),
    );
    plan.create_index(
        Index::unique("auth_user_role_unique")
            .on("auth_user_role", ["tenant_id", "user_id", "org_id", "role_id"]),
    );
    plan.create_table(
        Table::new("auth_role_activation_rules")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("role_id"))
            .column(schema::integer("max_minutes"))
            .column(schema::boolean("requires_approval"))
            .column(schema::uuid_null("updated_by"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("auth_role_activation_rules_role_unique")
            .on("auth_role_activation_rules", ["tenant_id", "role_id"]),
    );
    plan.create_table(
        Table::new("auth_role_activations")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("user_id"))
            .column(schema::uuid("role_id"))
            .column(schema::uuid("org_id"))
            .column(schema::string_len("reason", 500))
            .column(schema::integer("minutes"))
            .column(schema::string_len("status", 16))
            .column(schema::uuid_null("approval_id"))
            .column(schema::uuid_null("decided_by"))
            .column(schema::timestamp_with_time_zone_null("starts_at"))
            .column(schema::timestamp_with_time_zone_null("expires_at"))
            .column(schema::timestamp_with_time_zone_null("ended_at"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    // Danh sách của quản trị (keyset theo id) và job quét hết hạn.
    plan.create_index(
        Index::new("auth_role_activations_list_idx")
            .on("auth_role_activations", ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("auth_role_activations_sweep_idx")
            .on("auth_role_activations", ["status", "expires_at"]),
    );
    // Đường nóng (nạp quyền): lần kích hoạt đang có hiệu lực của một người.
    plan.create_index(
        Index::new("auth_role_activations_user_idx")
            .on("auth_role_activations", ["tenant_id", "user_id", "status", "id"]),
    );
    plan.create_table(
        Table::new("auth_api_key")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("user_id"))
            .column(schema::string_len("name", 100))
            // Vài ký tự đầu của key (`axk_` + 8 ký tự) để người dùng nhận ra key nào
            // là key nào; không đủ để đoán phần còn lại.
            .column(schema::string_len("prefix", 16))
            // SHA-256 của key (base64url). Không lưu key gốc.
            .column(schema::string_len("key_hash", 64))
            .column(schema::timestamp_with_time_zone_null("expires_at"))
            .column(schema::timestamp_with_time_zone_null("last_used_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::uuid_null("org_id"))
            .column(schema::string_len("kind", 16).default("human"))
            .column(schema::text_null("allowed_ips"))
            .column(schema::uuid_null("rotated_from"))
            .column(schema::string_len("status", 16).default("active"))
            .column(schema::uuid_null("approved_by"))
            .column(schema::timestamp_with_time_zone_null("approved_at"))
            .column(schema::boolean("records_only").default(false))
            .foreign_key(
                ForeignKey::new("auth_api_key_user_fk")
                    .from("auth_api_key", ["user_id"])
                    .to("auth_user", ["id"])
                    .on_delete(ForeignKeyAction::Cascade),
            ),
    );
    plan.create_index(
        Index::unique("auth_api_key_hash_unique").on("auth_api_key", ["tenant_id", "key_hash"]),
    );
    plan.create_index(
        Index::new("auth_api_key_user_idx").on("auth_api_key", ["tenant_id", "user_id"]),
    );
    plan.create_table(
        Table::new("auth_api_key_permission")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("api_key_id"))
            .column(schema::string_len("permission", 200))
            .foreign_key(
                ForeignKey::new("auth_api_key_permission_key_fk")
                    .from("auth_api_key_permission", ["api_key_id"])
                    .to("auth_api_key", ["id"])
                    .on_delete(ForeignKeyAction::Cascade),
            ),
    );
    plan.create_index(
        Index::unique("auth_api_key_permission_unique")
            .on("auth_api_key_permission", ["tenant_id", "api_key_id", "permission"]),
    );
    plan.create_table(
        Table::new("auth_tenant_guardrails")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("set_by_tenant_id"))
            .column(schema::text("max_permissions"))
            .column(schema::uuid("updated_by"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("auth_tenant_guardrails_pair_idx")
            .on("auth_tenant_guardrails", ["tenant_id", "set_by_tenant_id"]),
    );
    plan.create_table(
        Table::new("auth_delegation")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::uuid("child_tenant_id"))
            .column(schema::uuid("role_id"))
            .column(schema::uuid("org_id"))
            .column(schema::string_len("reason", 500))
            .column(schema::uuid_null("granted_by"))
            .column(schema::timestamp_with_time_zone_null("expires_at"))
            .column(schema::timestamp_with_time_zone_null("revoked_at"))
            .column(schema::uuid_null("revoked_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("auth_delegation_child_idx")
            .on("auth_delegation", ["tenant_id", "child_tenant_id", "revoked_at"]),
    );
    plan.create_index(
        Index::new("auth_delegation_child_page_idx")
            .on("auth_delegation", ["tenant_id", "child_tenant_id", "id"]),
    );
    plan.create_table(
        Table::new("auth_support_grant")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::uuid("target_tenant_id"))
            .column(schema::uuid("staff_user_id"))
            .column(schema::uuid("role_id"))
            .column(schema::string_len("basis", 16))
            .column(schema::string_len("reason", 500))
            .column(schema::string_len_null("legal_reference", 200))
            .column(schema::uuid_null("granted_by"))
            .column(schema::timestamp_with_time_zone("starts_at"))
            .column(schema::timestamp_with_time_zone("expires_at"))
            .column(schema::timestamp_with_time_zone_null("first_used_at"))
            .column(schema::timestamp_with_time_zone_null("revoked_at"))
            .column(schema::uuid_null("revoked_by"))
            .column(schema::boolean("revoked_by_tenant").default(false))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::string_len("scope", 8).default("write"))
            .column(schema::uuid_null("request_id"))
            .column(schema::boolean("withhold_notice").default(false))
            // Dòng cũ coi như đã ghi: lượt quét đầu không bắn event hết hạn cho mọi lần cấp cũ.
            .column(schema::boolean("expiry_recorded").default(true))
            .column(schema::text_null("permissions"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("auth_support_grant_expiry_sweep_idx")
            .on("auth_support_grant", ["expiry_recorded", "expires_at"]),
    );
    // Nhận lại event duyệt không tạo lần cấp thứ hai.
    plan.create_index(
        Index::unique("auth_support_grant_request_unique")
            .on("auth_support_grant", ["tenant_id", "request_id"]),
    );
    plan.create_index(
        Index::new("auth_support_grant_staff_idx")
            .on("auth_support_grant", ["tenant_id", "staff_user_id", "expires_at"]),
    );
    plan.create_index(
        Index::new("auth_support_grant_target_idx")
            .on("auth_support_grant", ["tenant_id", "target_tenant_id", "id"]),
    );
    plan.create_table(
        Table::new("auth_support_policy")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("mode", 16))
            .column(schema::uuid_null("updated_by"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("auth_support_policy_tenant_unique").on("auth_support_policy", ["tenant_id"]),
    );
    plan.create_table(
        Table::new("auth_support_requests")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("target_tenant_id"))
            .column(schema::uuid("staff_user_id"))
            .column(schema::uuid("role_id"))
            .column(schema::string_len("scope", 8))
            .column(schema::integer("hours"))
            .column(schema::string_len("reason", 500))
            .column(schema::string_len_null("ticket_reference", 64))
            .column(schema::string_len("status", 16))
            .column(schema::uuid_null("approval_id"))
            .column(schema::uuid_null("decided_by"))
            .column(schema::string_len_null("reject_reason", 500))
            .column(schema::uuid_null("grant_id"))
            .column(schema::timestamp_with_time_zone("expires_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::text("permissions")),
    );
    plan.create_index(
        Index::new("auth_support_requests_status_idx")
            .on("auth_support_requests", ["tenant_id", "status", "id"]),
    );
    plan.create_index(
        Index::new("auth_support_requests_sweep_idx")
            .on("auth_support_requests", ["status", "expires_at"]),
    );
    plan.create_index(
        Index::new("auth_support_requests_target_idx")
            .on("auth_support_requests", ["tenant_id", "target_tenant_id", "id"]),
    );
}
