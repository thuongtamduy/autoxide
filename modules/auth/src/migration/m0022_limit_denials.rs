//! A role that denies `kernel.plans.read` / `kernel.plans.manage` denies `kernel.limits.read` / `kernel.limits.manage` from now
//! on: limits per tenant replaced plans, and whoever was kept from changing what a tenant may use still is. `down` puts
//! the old names back.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

/// Permission của bản 0.9 và permission thay nó.
const RENAMED: [(&str, &str); 2] =
    [("kernel.plans.read", "kernel.limits.read"), ("kernel.plans.manage", "kernel.limits.manage")];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0022_limit_denials"
    }

    // Chỉ chuyển dòng CẤM: tên lạ bị bỏ qua lúc tính quyền, nên dòng cấm mang tên cũ không còn cấm gì. Dòng cho phép thì để
    // nguyên (tên cũ không cho gì): ghi chú nâng cấp dặn người vận hành tự trao quyền mới.
    fn up(&self, plan: &mut Plan) {
        for (old, new) in RENAMED {
            rename_denials(plan, old, new);
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (old, new) in RENAMED {
            rename_denials(plan, new, old);
        }
    }
}

/// Mỗi role một dòng cho mỗi permission (index unique): role đã có dòng `to` (nâng, lùi rồi nâng lại; hay dòng cho phép tên
/// cũ còn sót) thì dòng cấm thay nó — cấm luôn thắng cho phép.
fn rename_denials(plan: &mut Plan, from: &str, to: &str) {
    plan.sql(format!(
        "DELETE FROM auth_role_permission WHERE permission = '{to}' AND EXISTS ( \
           SELECT 1 FROM auth_role_permission AS denial \
           WHERE denial.tenant_id = auth_role_permission.tenant_id \
             AND denial.role_id = auth_role_permission.role_id \
             AND denial.permission = '{from}' AND denial.effect = 'deny')"
    ));
    plan.sql(format!(
        "UPDATE auth_role_permission SET permission = '{to}' \
         WHERE permission = '{from}' AND effect = 'deny'"
    ));
}
