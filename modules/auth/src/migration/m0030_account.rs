//! Tài khoản (bước 34 mục 9): ngôn ngữ và múi giờ ưa thích của người dùng (mail gửi chậm
//! dùng chúng thay ngôn ngữ của request gốc), role bắt buộc MFA (quyền của role chỉ có hiệu lực
//! khi tài khoản đã bật MFA).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0030_account"
    }

    fn up(&self, plan: &mut Plan) {
        for column in
            [schema::string_len_null("locale", 35), schema::string_len_null("time_zone", 64)]
        {
            plan.alter_table(Alter::table("auth_user").add_column(column));
        }
        plan.alter_table(
            Alter::table("auth_role").add_column(schema::boolean("requires_mfa").default(false)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_role").drop_column("requires_mfa"));
        for column in ["locale", "time_zone"] {
            plan.alter_table(Alter::table("auth_user").drop_column(column));
        }
    }
}
