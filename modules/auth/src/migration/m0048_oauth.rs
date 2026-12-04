//! Máy chủ uỷ quyền OAuth 2.1 cho MCP (bước 71 G4): client đăng ký động, grant (một lần người
//! dùng duyệt cho một client), access / refresh token của grant. Bảng cấp khách: khoá chính `(tenant_id, id)`. Không
//! foreign key — token xoá cùng grant trong transaction của lệnh thu hồi.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0048_oauth"
    }

    fn up(&self, plan: &mut Plan) {
        // Client đăng ký động (RFC 7591). Client nhận diện bằng tài liệu metadata (CIMD) không lưu ở đây.
        plan.create_table(
            Table::new("auth_oauth_clients")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                // `client_id` cấp cho client (`axdc_<id>`).
                .column(schema::string_len("client_id", 64))
                .column(schema::string_len("client_name", 200))
                // Danh sách `redirect_uris`, JSON.
                .column(schema::text("redirect_uris"))
                .column(schema::timestamp_with_time_zone("created_at"))
                // Lần gần nhất client mở `/authorize` (ghi thưa, mỗi ngày một lần): dọn client bỏ rơi.
                .column(schema::timestamp_with_time_zone_null("last_used_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("auth_oauth_clients_client_id_unique")
                .on("auth_oauth_clients", ["tenant_id", "client_id"]),
        );
        // Dọn client chưa từng có grant: theo thời điểm tạo.
        plan.create_index(
            Index::new("auth_oauth_clients_created_idx")
                .on("auth_oauth_clients", ["tenant_id", "created_at", "id"]),
        );
        plan.create_table(
            Table::new("auth_oauth_grants")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("user_id"))
                .column(schema::string_len("client_id", 2048))
                // Tên client lúc duyệt (dữ liệu chưa tin, chỉ để hiển thị) và cách đăng ký (`cimd`, `dynamic`).
                .column(schema::string_len("client_name", 200))
                .column(schema::string_len("registration", 16))
                .column(schema::string_len("redirect_uri", 2048))
                .column(schema::string_len("resource", 2048))
                // PKCE `code_challenge` (S256) của lần duyệt: kiểm khi đổi mã lấy token.
                .column(schema::string_len("code_challenge", 128))
                // Permission người dùng đã chọn, cách nhau bằng dấu cách (dạng `scope` của OAuth).
                .column(schema::text("scope"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone_null("last_used_at"))
                .column(schema::timestamp_with_time_zone_null("revoked_at"))
                .primary_key(["tenant_id", "id"]),
        );
        // Danh sách grant của một người, mới nhất trước (keyset theo `id` UUIDv7). Danh sách mọi grant của khách
        // dùng khoá chính `(tenant_id, id)`.
        plan.create_index(
            Index::new("auth_oauth_grants_user_idx")
                .on("auth_oauth_grants", ["tenant_id", "user_id", "id"]),
        );
        plan.create_table(
            Table::new("auth_oauth_tokens")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("grant_id"))
                // `code` (mã uỷ quyền, sống 60 giây), `access` hay `refresh`.
                .column(schema::string_len("kind", 16))
                // SHA-256 của token: lộ bảng cũng không dùng được token.
                .column(schema::string_len("token_hash", 64))
                .column(schema::timestamp_with_time_zone("expires_at"))
                // Refresh token đã đổi lấy token mới (xoay vòng).
                .column(schema::timestamp_with_time_zone_null("used_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("auth_oauth_tokens_hash_unique")
                .on("auth_oauth_tokens", ["tenant_id", "token_hash"]),
        );
        plan.create_index(
            Index::new("auth_oauth_tokens_sweep_idx").on("auth_oauth_tokens", ["expires_at"]),
        );
        plan.create_index(
            Index::new("auth_oauth_clients_sweep_idx").on("auth_oauth_clients", ["last_used_at"]),
        );
        plan.create_index(
            Index::new("auth_oauth_tokens_grant_idx")
                .on("auth_oauth_tokens", ["tenant_id", "grant_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_oauth_tokens");
        plan.drop_table("auth_oauth_grants");
        plan.drop_table("auth_oauth_clients");
    }
}
