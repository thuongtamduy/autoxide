//! Index cho các danh sách của `auth` có phân trang keyset (bước 70 P9 mục 3): cột lọc +
//! cột sắp + id. Uỷ quyền nhận từ khách cấp trên (lọc theo khách con), liên kết đăng nhập của một người, nhà
//! cung cấp đăng nhập đang bật. `auth_identity_user_idx` (tenant_id, user_id) là tiền tố của index mới nên bỏ
//! (`down` tạo lại). Các danh sách khác đã có index khớp: khoá chính (tenant_id, id); role theo tên — unique
//! (tenant_id, name); nút của membership — unique (tenant_id, user_id, org_id, role_id); lần cấp hỗ trợ theo
//! khách — (tenant_id, target_tenant_id, id).
//!
//! Trước khi thêm index: dòng membership có `org_id` NULL (dữ liệu cũ hay sửa tay — m0029 để cột NULL được) được
//! gắn về nút gốc (= id của khách), đúng nghĩa mọi chỗ đọc đã dùng (`org_id` NULL = nút gốc), để trang
//! membership theo nút (keyset trên `org_id`) không giấu một quyền đang có hiệu lực. Dòng NULL trùng một dòng
//! đã có ở nút gốc (hay trùng nhau) bị bỏ trước để không vi phạm unique (tenant_id, user_id, org_id, role_id).
//! Chạy lại không đổi gì; `down` không đặt lại NULL (sửa dữ liệu, không có trạng thái cũ để quay về).

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

/// `(bảng, tên index, cột)` thêm.
const ADDED: [(&str, &str, &[&str]); 3] = [
    ("auth_delegation", "auth_delegation_child_page_idx", &["tenant_id", "child_tenant_id", "id"]),
    ("auth_identity", "auth_identity_user_page_idx", &["tenant_id", "user_id", "id"]),
    ("auth_oidc_provider", "auth_oidc_provider_enabled_idx", &["tenant_id", "enabled", "id"]),
];

/// Bỏ dòng NULL đã có bản ở nút gốc hay trùng một dòng NULL id nhỏ hơn, rồi gắn phần còn lại về nút gốc.
pub(crate) const ROOT_NULL_MEMBERSHIPS: [&str; 3] = [
    "DELETE FROM auth_user_role WHERE org_id IS NULL AND EXISTS (SELECT 1 FROM auth_user_role kept \
     WHERE kept.tenant_id = auth_user_role.tenant_id AND kept.user_id = auth_user_role.user_id \
     AND kept.role_id = auth_user_role.role_id AND kept.org_id = auth_user_role.tenant_id)",
    "DELETE FROM auth_user_role WHERE org_id IS NULL AND EXISTS (SELECT 1 FROM auth_user_role kept \
     WHERE kept.org_id IS NULL AND kept.tenant_id = auth_user_role.tenant_id \
     AND kept.user_id = auth_user_role.user_id AND kept.role_id = auth_user_role.role_id \
     AND kept.id < auth_user_role.id)",
    "UPDATE auth_user_role SET org_id = tenant_id WHERE org_id IS NULL",
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0047_list_page_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        // Gắn membership `org_id` NULL về nút gốc (xem đầu file); chạy lại không đổi gì.
        for sql in ROOT_NULL_MEMBERSHIPS {
            plan.sql(sql);
        }
        for (table, name, columns) in ADDED {
            plan.create_index(Index::new(name).on(table, columns.iter().copied()));
        }
        plan.drop_index("auth_identity_user_idx", "auth_identity");
    }

    fn down(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("auth_identity_user_idx").on("auth_identity", ["tenant_id", "user_id"]),
        );
        for (table, name, _) in ADDED {
            plan.drop_index(name, table);
        }
    }
}
