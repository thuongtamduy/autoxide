//! Index cho "đang dùng ở đâu" (bước 70 P9 mục 3): mục menu trỏ tới một bản ghi
//! — đích của mục (`ref_kind`, `ref_id`) hay ô gợi ý (`feature_kind`, `feature_id`) — đọc theo trang keyset
//! trên `id`. Mỗi nhánh của điều kiện `OR` có index (tenant_id, cột loại, cột id, id) để database không quét
//! mọi mục của khách. Không index cũ nào là tiền tố của hai index này.

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

/// `(tên index, cột)` thêm vào `menus_items`.
const ADDED: [(&str, [&str; 4]); 2] = [
    ("menus_items_ref_idx", ["tenant_id", "ref_kind", "ref_id", "id"]),
    ("menus_items_feature_idx", ["tenant_id", "feature_kind", "feature_id", "id"]),
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_usage_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        for (name, columns) in ADDED {
            plan.create_index((Index::new(name)).on("menus_items", columns));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (name, _) in ADDED {
            plan.drop_index(name, "menus_items");
        }
    }
}
