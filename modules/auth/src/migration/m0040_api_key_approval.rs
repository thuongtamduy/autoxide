//! Quản trị duyệt API key (bước 54 P4): khách bật `auth.api_keys.require_approval` thì key mới ở
//! `pending` tới khi người có `auth.api_keys.approve` duyệt. Key có từ trước là `active`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0040_api_key_approval"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chỉ thêm được một cột mỗi câu `ALTER TABLE`.
        let columns = [
            schema::string_len("status", 16).default("active").to_owned(),
            schema::uuid_null("approved_by"),
            schema::timestamp_with_time_zone_null("approved_at"),
        ];
        for column in columns {
            plan.alter_table(Alter::table("auth_api_key").add_column(column));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for column in ["approved_at", "approved_by", "status"] {
            plan.alter_table(Alter::table("auth_api_key").drop_column(column));
        }
    }
}
