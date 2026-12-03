//! Index cho danh sách có phân trang (bước 70 P9 mục 3): mỗi danh sách duyệt bằng keyset
//! có index cột lọc + cột sắp + id, để database nhảy thẳng tới điểm bắt đầu trang.
//!
//! - Lịch của một mục (`GET /entries/{id}/schedules`): `(tenant_id, entry_id, id)`. Index cũ
//!   `content_schedules_entry_idx` (`tenant_id, entry_id, status`) không phải tiền tố: giữ (job tìm lịch chờ).
//! - Menu theo khoá: `(tenant_id, key, id)`. Index duy nhất `(tenant_id, key, locale)` giữ (ràng buộc).
//! - Vị trí hiển thị theo khoá: không thêm — khoá duy nhất trong khách (`content_placements_key_unique`,
//!   `tenant_id, key`), nên hai dòng không bao giờ cùng khoá và index duy nhất đã cho đúng thứ tự trang.
//! - Feed công khai dùng `content_published_list_idx` sẵn có (`tenant_id, locale, kind, published_at, entry_id`).

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

/// `(bảng, tên index, cột)` thêm mới.
const ADDED: [(&str, &str, &[&str]); 2] = [
    ("content_schedules", "content_schedules_entry_page_idx", &["tenant_id", "entry_id", "id"]),
    ("content_menus", "content_menus_page_idx", &["tenant_id", "key", "id"]),
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0035_list_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        for (table, name, columns) in ADDED {
            plan.create_index((Index::new(name)).on(table, columns));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (table, name, _) in ADDED {
            plan.drop_index(name, table);
        }
    }
}
