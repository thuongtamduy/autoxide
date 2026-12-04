//! Cột `aaguid` của `auth_passkey` (đề bài giao diện D): mã loại authenticator do nó tự
//! khai lúc đăng ký (vd Windows Hello, Apple Passwords), để hiện tên loại cạnh tên người dùng đặt.
//! `NULL`: passkey đăng ký trước cột này, hay authenticator không khai (mã toàn số 0).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0025_passkey_aaguid"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_passkey").add_column(schema::uuid_null("aaguid")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_passkey").drop_column("aaguid"));
    }
}
