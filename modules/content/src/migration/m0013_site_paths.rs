//! Đường dẫn công khai riêng theo website (bước 34): hai cửa hàng cùng có `/about`. Khoá
//! unique của bản công khai (đường dẫn) và của bản nháp (slug cùng chỗ) thêm `org_id`; website giải
//! đường dẫn theo nút gần nhất trên chuỗi website → gốc (`ContentService::resolve`).

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

/// (bảng, tên khoá unique, cột sau `org_id` ở bản mới).
const UNIQUES: [(&str, &str, &[&str]); 2] = [
    ("content_published", "content_published_path_unique", &["locale", "path"]),
    ("content_entries", "content_entries_slug_unique", &["locale", "kind", "parent_key", "slug"]),
];

/// Dựng lại từng khoá unique với `lead` đứng trước cột còn lại.
fn rebuild(plan: &mut Plan, lead: &[&'static str]) {
    for (table, name, rest) in UNIQUES {
        plan.drop_index(name, table);
        let columns: Vec<&str> = lead.iter().chain(rest.iter()).copied().collect();
        plan.create_index(Index::unique(name).on(table, columns));
    }
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0013_site_paths"
    }

    fn up(&self, plan: &mut Plan) {
        rebuild(plan, &["tenant_id", "org_id"]);
    }

    // Lùi lại khi hai website đã cùng dùng một slug / đường dẫn thì vấp unique: đổi một bên trước.
    fn down(&self, plan: &mut Plan) {
        rebuild(plan, &["tenant_id"]);
    }
}
