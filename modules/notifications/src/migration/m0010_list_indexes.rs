//! Index cho danh sách có phân trang (bước 70 P9 mục 3): thiết bị của một người theo id
//! (`tenant_id, user_id, id`); index cũ `notifications_device_tokens_user_idx` (`tenant_id, user_id`) là tiền tố
//! của nó: xoá (`down` tạo lại). Phiên bản mẫu dùng index duy nhất sẵn có
//! (`tenant_id, kind, channel, locale, version`): `version` duy nhất trong một mẫu nên không cần thêm `id`.

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

/// `(bảng, tên index, cột)` thêm mới.
const ADDED: [(&str, &str, &[&str]); 1] = [(
    "notifications_device_tokens",
    "notifications_device_tokens_user_page_idx",
    &["tenant_id", "user_id", "id"],
)];

/// Index cũ là tiền tố của index mới cùng bảng: xoá khi lên, tạo lại khi xuống.
const REPLACED: [(&str, &str, &[&str]); 1] = [(
    "notifications_device_tokens",
    "notifications_device_tokens_user_idx",
    &["tenant_id", "user_id"],
)];

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str]) {
    plan.create_index((Index::new(name)).on(table, columns));
}

fn drop(plan: &mut Plan, table: &str, name: &str) {
    plan.drop_index(name, table);
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0010_list_indexes"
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
