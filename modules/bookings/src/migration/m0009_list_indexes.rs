//! Index cho danh sách có phân trang (bước 70 P9 mục 3): mỗi danh sách duyệt bằng keyset
//! có index cột lọc + cột sắp + id, để database nhảy thẳng tới điểm bắt đầu trang. Index cũ là tiền tố của index
//! mới thì thừa: xoá (`down` tạo lại).

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

/// `(bảng, tên index, cột)` thêm mới.
const ADDED: [(&str, &str, &[&str]); 3] = [
    (
        "bookings_exceptions",
        "bookings_exceptions_page_idx",
        &["tenant_id", "resource_id", "starts_at", "id"],
    ),
    // Dịch vụ công khai theo tên: không lọc nút, và lọc một nút.
    (
        "bookings_services",
        "bookings_services_public_page_idx",
        &["tenant_id", "active", "name", "id"],
    ),
    (
        "bookings_services",
        "bookings_services_public_org_page_idx",
        &["tenant_id", "org_id", "active", "name", "id"],
    ),
];

/// Index cũ là tiền tố của index mới cùng bảng: xoá khi lên, tạo lại khi xuống.
const REPLACED: [(&str, &str, &[&str]); 1] = [(
    "bookings_exceptions",
    "bookings_exceptions_resource_idx",
    &["tenant_id", "resource_id", "starts_at"],
)];

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str]) {
    plan.create_index((Index::new(name)).on(table, columns));
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_list_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        for (table, name, columns) in ADDED {
            index(plan, table, name, columns);
        }
        for (table, name, _) in REPLACED {
            plan.drop_index(name, table);
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (table, name, columns) in REPLACED {
            index(plan, table, name, columns);
        }
        for (table, name, _) in ADDED {
            plan.drop_index(name, table);
        }
    }
}
