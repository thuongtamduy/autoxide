//! Danh tính hai lớp (bước 34 mục 8): `auth_user.realm` — `staff` (nhân sự, có role) hay
//! `customer` (người mua của khách, không permission nào). Cùng một email có thể là nhân sự và
//! người mua ở cùng khách: unique email thành `(tenant_id, realm, email)`. Tài khoản cũ là nhân sự.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan};

pub(crate) struct Migration;

const UNIQUE: &str = "auth_user_email_unique";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0031_realm"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_user").add_column(schema::string_len("realm", 16).default("staff")),
        );
        plan.drop_index(UNIQUE, "auth_user");
        plan.create_index(Index::unique(UNIQUE).on("auth_user", ["tenant_id", "realm", "email"]));
    }

    // Lùi lại khi một email đã có cả hai realm trong một khách thì vấp unique: xoá một bên trước.
    fn down(&self, plan: &mut Plan) {
        plan.drop_index(UNIQUE, "auth_user");
        plan.create_index(Index::unique(UNIQUE).on("auth_user", ["tenant_id", "email"]));
        plan.alter_table(Alter::table("auth_user").drop_column("realm"));
    }
}
