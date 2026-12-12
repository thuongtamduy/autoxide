//! Service accounts: a `kind` on every `auth_user` row (`person` or `service`), an index for the list of service
//! accounts, and the API-key kind `service` kept for keys of service accounts.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_service_accounts"
    }

    // Mỗi thay đổi một câu `ALTER`: SQLite chỉ nhận một thay đổi mỗi câu.
    fn up(&self, plan: &mut Plan) {
        // `person`: người thật (mọi tài khoản đã có); `service`: tài khoản dịch vụ — không đăng nhập, không mật khẩu,
        // không email, chỉ có role được gán và API key của nó.
        plan.alter_table(
            Alter::table("auth_user").add_column(schema::string_len("kind", 16).default("person")),
        );
        // Danh sách tài khoản dịch vụ (`GET /service-accounts`): lọc theo loại, trang theo `id`.
        plan.create_index(
            Index::new("auth_user_kind_list_idx").on("auth_user", ["tenant_id", "kind", "id"]),
        );
        // Từ nay loại key `service` chỉ dành cho key của tài khoản dịch vụ (người gọi bằng key đó là tài khoản dịch vụ).
        // Key `service` cũ của người thật thành `human`: cả hai đều không phải chờ người duyệt lệnh, nên hành vi không đổi;
        // chỉ `actor_kind` trong audit log ghi `human` thay vì `service` cho các key đó từ nay.
        plan.sql("UPDATE auth_api_key SET kind = 'human' WHERE kind = 'service'");
    }

    // Không đảo được bước dữ liệu (không biết key `human` nào từng là `service`): key đã đổi giữ `human`.
    fn down(&self, plan: &mut Plan) {
        plan.drop_index("auth_user_kind_list_idx", "auth_user");
        plan.alter_table(Alter::table("auth_user").drop_column("kind"));
    }
}
