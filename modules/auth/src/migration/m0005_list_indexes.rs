//! Indexes that let every paginated list of the module read its first page straight from an index (filters, then the
//! keyset column, then `id`) instead of reading the whole filtered range and sorting it.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

// Index đổi cột (cùng tên): (bảng, tên, cột cũ, cột mới).
const REPLACED: &[(&str, &str, &[&str], &[&str])] = &[
    // Key của một người (`GET /api-keys`, key của tài khoản dịch vụ, `GET /all-api-keys?user_id=`): trang theo `id`.
    (
        "auth_api_key",
        "auth_api_key_user_idx",
        &["tenant_id", "user_id"],
        &["tenant_id", "user_id", "id"],
    ),
    // Passkey của một người: trang theo `id`.
    (
        "auth_passkey",
        "auth_passkey_user_idx",
        &["tenant_id", "user_id"],
        &["tenant_id", "user_id", "id"],
    ),
    // `GET /memberships?org_id=` / `?role_id=`: trang theo `id`.
    (
        "auth_user_role",
        "auth_user_role_org_idx",
        &["tenant_id", "org_id"],
        &["tenant_id", "org_id", "id"],
    ),
    (
        "auth_user_role",
        "auth_user_role_role_idx",
        &["tenant_id", "role_id"],
        &["tenant_id", "role_id", "id"],
    ),
    // `GET /invitations?status=`: trang theo `id` (không truy vấn nào sắp theo `created_at`).
    (
        "auth_invitation",
        "auth_invitation_status_idx",
        &["tenant_id", "status", "created_at"],
        &["tenant_id", "status", "id"],
    ),
];

// Index mới: (bảng, tên, cột).
const ADDED: &[(&str, &str, &[&str])] = &[
    // `GET /users` (nhân viên) và `GET /end-users` (người dùng cuối): lọc vùng + loại, trang theo `id`.
    ("auth_user", "auth_user_realm_list_idx", &["tenant_id", "realm", "kind", "id"]),
    // `GET /all-api-keys`: cả khách, hay lọc trạng thái (người duyệt chỉ thấy key chờ duyệt).
    ("auth_api_key", "auth_api_key_list_idx", &["tenant_id", "id"]),
    ("auth_api_key", "auth_api_key_status_idx", &["tenant_id", "status", "id"]),
    // `GET /memberships`: cả khách, hay của một người.
    ("auth_user_role", "auth_user_role_list_idx", &["tenant_id", "id"]),
    ("auth_user_role", "auth_user_role_user_list_idx", &["tenant_id", "user_id", "id"]),
    // `GET /invitations` của người quản lý một nhánh: lời mời của các nút trong nhánh.
    ("auth_invitation", "auth_invitation_org_idx", &["tenant_id", "org_id", "id"]),
    // `GET /guardrails`: quét mọi khách theo khách đặt rào (nên tên `…_sweep_idx`, luật index không bắt đầu bằng `tenant_id`).
    (
        "auth_tenant_guardrails",
        "auth_tenant_guardrails_setter_sweep_idx",
        &["set_by_tenant_id", "id"],
    ),
    // `GET /me/role-activations`, `GET /role-activations?user_id=`: mọi trạng thái, trang theo `id`.
    (
        "auth_role_activations",
        "auth_role_activations_user_list_idx",
        &["tenant_id", "user_id", "id"],
    ),
    // `GET /emergency-accounts`, `GET /support-requests` không lọc: khoá chính chỉ có `id`.
    ("auth_emergency_accounts", "auth_emergency_accounts_list_idx", &["tenant_id", "id"]),
    ("auth_support_requests", "auth_support_requests_list_idx", &["tenant_id", "id"]),
];

// Phiên còn sống của một người (`GET /me/sessions`): lọc người + còn sống, trang theo `family_id`.
const SESSIONS: &str = "auth_refresh_token_user_live_idx";
const LIVE: &str = r#""used_at" IS NULL AND "revoked_at" IS NULL"#;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_list_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        for (table, name, _, new) in REPLACED {
            plan.drop_index(name, table);
            plan.create_index(Index::new(name).on(table, new.iter().copied()));
        }
        for (table, name, columns) in ADDED {
            plan.create_index(Index::new(name).on(table, columns.iter().copied()));
        }
        plan.create_index(
            Index::new(SESSIONS)
                .on("auth_refresh_token", ["tenant_id", "user_id", "family_id"])
                .filter(LIVE),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(SESSIONS, "auth_refresh_token");
        for (table, name, _) in ADDED.iter().rev() {
            plan.drop_index(name, table);
        }
        for (table, name, old, _) in REPLACED.iter().rev() {
            plan.drop_index(name, table);
            plan.create_index(Index::new(name).on(table, old.iter().copied()));
        }
    }
}
