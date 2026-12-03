//! Bài, trang thuộc một nút của cây tổ chức (bước 34): website của cửa hàng / người bán có
//! nội dung riêng. `org_id` ở `content_entries` (nút sở hữu) và chép sang `content_published` (đọc
//! công khai lọc theo website không cần nối bảng). Dòng cũ ở nút gốc (= ID của khách). Cột NULL
//! được ở database, điền ngay ở đây và service luôn ghi.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan};

pub(crate) struct Migration;

const TABLES: [(&str, &str, &str); 2] = [
    ("content_entries", "content_entries_org_idx", "id"),
    ("content_published", "content_published_org_idx", "entry_id"),
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0012_org"
    }

    fn up(&self, plan: &mut Plan) {
        for (table, index, id) in TABLES {
            plan.alter_table(Alter::table(table).add_column(schema::uuid_null("org_id")));
            plan.sql(format!("UPDATE {table} SET org_id = tenant_id"));
            plan.create_index(Index::new(index).on(table, ["tenant_id", "org_id", id]));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (table, index, _) in TABLES {
            plan.drop_index(index, table);
            plan.alter_table(Alter::table(table).drop_column("org_id"));
        }
    }
}
