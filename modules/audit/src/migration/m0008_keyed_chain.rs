//! Chuỗi băm có khoá `audit-v2` (bước 71 G16): mỗi dòng mới ghi id khoá đã ký (`audit_entry.chain_key_id`);
//! đầu chuỗi giữ điểm chuyển (`v2_from`: số thứ tự đầu tiên ký bằng khoá), id khoá và chữ ký của chính nó
//! (`audit_chain.key_id`, `audit_chain.mac`). Dòng `v1` giữ nguyên. Ký đầu chuỗi có sẵn là việc của data upgrade
//! `u0001_sign_chain_heads` chạy ngay sau.

use autoxide_kernel::migration::{Alter, Plan, schema};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_keyed_chain"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("audit_entry").add_column(schema::uuid_null("chain_key_id")));
        // SQLite chỉ thêm được một cột mỗi câu `ALTER TABLE`.
        for column in [
            schema::big_integer_null("v2_from"),
            schema::uuid_null("key_id"),
            schema::string_len_null("mac", 64),
        ] {
            plan.alter_table(Alter::table("audit_chain").add_column(column));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for column in ["mac", "key_id", "v2_from"] {
            plan.alter_table(Alter::table("audit_chain").drop_column(column));
        }
        plan.alter_table(Alter::table("audit_entry").drop_column("chain_key_id"));
    }
}
