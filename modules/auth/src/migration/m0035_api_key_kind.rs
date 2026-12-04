//! Loại API key (bước 51 P12): `human` (mặc định, key của chính người dùng), `agent` (AI
//! agent) hay `service` (chương trình khác). Audit ghi loại bên làm theo đó; lệnh rủi ro buộc duyệt
//! khi agent gọi. Key có từ trước là `human`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0035_api_key_kind"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_api_key")
                .add_column(schema::string_len("kind", 16).default("human")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_api_key").drop_column("kind"));
    }
}
