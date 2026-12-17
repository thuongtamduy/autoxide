//! The built-in `admin` role (every role with `all_permissions`) requires two-step sign-in in every tenant.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

// Role `admin` của khách mặc định do m0001 tạo với `requires_mfa = false`, khách tạo trước bản này cũng vậy; khách mới
// từ nay được gieo `requires_mfa = true` (`AdminRoleSeed`). Bước này đưa mọi khách về cùng mặc định: quản trị viên chưa bật
// MFA vẫn đăng nhập, xem mình, bật MFA, đăng xuất được, chỉ chưa dùng được permission (403 `mfa_enrollment_required`).
// Khách muốn bỏ thì tắt lại bằng `PATCH /api/v1/auth/roles/{id}` sau khi bật MFA.
impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0011_admin_requires_mfa"
    }

    fn up(&self, plan: &mut Plan) {
        // Mọi khách cùng lúc: migration chạy trên cả database, không theo khách.
        plan.sql("UPDATE auth_role SET requires_mfa = TRUE WHERE all_permissions = TRUE");
    }

    // `down` không đảo: sau `up` không còn biết khách nào đã tự bật `requires_mfa` cho role `admin` trước đó (đặt lại
    // `false` cho mọi khách là tắt MFA mà khách đã chọn). Giữ `true` sau khi lùi bản vẫn chạy đúng với code cũ (cột có từ
    // m0001), chỉ chặt hơn.
    fn down(&self, _plan: &mut Plan) {}
}
