//! Index cho danh sách có phân trang (bước 70 P9 mục 3): cuộc gọi của một cuộc trò
//! chuyện theo id (`tenant_id, thread_id, id`). Index cũ `conversations_calls_thread_idx`
//! (`tenant_id, thread_id, created_at`) không phải tiền tố của nó: giữ.

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

/// `(bảng, tên index, cột)` thêm mới.
const ADDED: [(&str, &str, &[&str]); 1] = [(
    "conversations_calls",
    "conversations_calls_thread_page_idx",
    &["tenant_id", "thread_id", "id"],
)];

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str]) {
    plan.create_index((Index::new(name)).on(table, columns));
}

fn drop(plan: &mut Plan, table: &str, name: &str) {
    plan.drop_index(name, table);
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_list_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        for (table, name, columns) in ADDED {
            index(plan, table, name, columns);
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (table, name, _) in ADDED {
            drop(plan, table, name);
        }
    }
}
