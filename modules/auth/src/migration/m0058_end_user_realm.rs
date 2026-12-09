//! Đổi tên trung lập cho tài khoản không có permission của một khách: realm `customer` thành
//! `end_user`, permission `auth.customers.*` thành `auth.end_users.*` (mô hình B2B2C: khách phục vụ
//! người dùng của chính họ, không chỉ "người mua" của một cửa hàng).
//!
//! Chỉ đổi dữ liệu trong bảng của `auth`. `REPLACE` và `LIKE` có cùng nghĩa trên SQLite và
//! Postgres; cột chứa danh sách permission (JSON hay cách nhau bằng dấu cách) được thay chuỗi con.

use autoxide_kernel::migration::Plan;

pub(crate) struct Migration;

/// Cột lưu realm: (bảng, cột).
const REALM_COLUMNS: [(&str, &str); 3] = [
    ("auth_user", "realm"),
    ("auth_oidc_provider", "realm"),
    ("auth_view_as_sessions", "target_realm"),
];

/// Cột chứa tên permission (một tên, hay một danh sách): (bảng, cột).
const PERMISSION_COLUMNS: [(&str, &str); 6] = [
    ("auth_role_permission", "permission"),
    ("auth_api_key_permission", "permission"),
    ("auth_tenant_guardrails", "max_permissions"),
    ("auth_support_requests", "permissions"),
    ("auth_support_grant", "permissions"),
    ("auth_oauth_grants", "scope"),
];

fn rename(plan: &mut Plan, (old_realm, new_realm): (&str, &str), (old, new): (&str, &str)) {
    for (table, column) in REALM_COLUMNS {
        plan.sql(format!(
            "UPDATE {table} SET {column} = '{new_realm}' WHERE {column} = '{old_realm}'"
        ));
    }
    for (table, column) in PERMISSION_COLUMNS {
        plan.sql(format!(
            "UPDATE {table} SET {column} = REPLACE({column}, '{old}', '{new}') \
             WHERE {column} LIKE '%{old}%'"
        ));
    }
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0058_end_user_realm"
    }

    fn up(&self, plan: &mut Plan) {
        rename(plan, ("customer", "end_user"), ("auth.customers.", "auth.end_users."));
    }

    fn down(&self, plan: &mut Plan) {
        rename(plan, ("end_user", "customer"), ("auth.end_users.", "auth.customers."));
    }
}
