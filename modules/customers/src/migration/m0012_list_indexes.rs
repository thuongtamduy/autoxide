//! Index cho danh sách có phân trang (bước 70 P9 mục 3): mỗi danh sách duyệt bằng keyset
//! có index cột lọc + cột sắp + id. Index cũ là tiền tố của index mới thì thừa: xoá (`down` tạo lại). Index theo
//! `effective_from` của hai bảng quy tắc giữ: tìm quy tắc đang hiệu lực dùng nó.

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

/// `(bảng, tên index, cột)` thêm mới.
const ADDED: [(&str, &str, &[&str]); 4] = [
    (
        "customers_recent_views",
        "customers_recent_views_page",
        &["tenant_id", "profile_id", "viewed_at", "product_id"],
    ),
    ("customers_reminder_rules", "customers_reminder_rules_page", &["tenant_id", "id"]),
    ("customers_referral_rules", "customers_referral_rules_page", &["tenant_id", "id"]),
    (
        "customers_gift_cards",
        "customers_gift_cards_owner_page",
        &["tenant_id", "owner_profile_id", "id"],
    ),
];

/// Index cũ là tiền tố của index mới cùng bảng: xoá khi lên, tạo lại khi xuống.
const REPLACED: [(&str, &str, &[&str]); 2] = [
    (
        "customers_recent_views",
        "customers_recent_views_profile",
        &["tenant_id", "profile_id", "viewed_at"],
    ),
    ("customers_gift_cards", "customers_gift_cards_owner", &["tenant_id", "owner_profile_id"]),
];

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str]) {
    plan.create_index((Index::new(name)).on(table, columns));
}

fn drop(plan: &mut Plan, table: &str, name: &str) {
    plan.drop_index(name, table);
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0012_list_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        for (table, name, columns) in ADDED {
            index(plan, table, name, columns);
        }
        for (table, name, _) in REPLACED {
            drop(plan, table, name);
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (table, name, columns) in REPLACED {
            index(plan, table, name, columns);
        }
        for (table, name, _) in ADDED {
            drop(plan, table, name);
        }
    }
}
