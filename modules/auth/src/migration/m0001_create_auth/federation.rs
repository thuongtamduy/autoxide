//! Signing in from elsewhere and provisioning: OIDC providers, the OAuth 2.1 server for MCP, SCIM.

use autoxide_kernel::migration::prelude::*;

pub(super) fn create(plan: &mut Plan) {
    plan.create_table(
        Table::new("auth_oidc_provider")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::string_len("slug", 64))
            .column(schema::string_len("kind", 16))
            .column(schema::string_len("name", 100))
            .column(schema::string_len_null("issuer", 255))
            .column(schema::string_len("client_id", 255))
            // `sealed:v1:<key_id>:…` (AEAD); rỗng khi client công khai.
            .column(schema::text("client_secret"))
            .column(schema::string_len("scopes", 255))
            // JSON: mảng chuỗi.
            .column(schema::text("redirect_uris"))
            .column(schema::text_null("allowed_email_domains"))
            .column(schema::boolean("allow_signup"))
            .column(schema::string_len("realm", 16))
            .column(schema::uuid_null("default_org_id"))
            .column(schema::uuid_null("default_role_id"))
            .column(schema::boolean("enabled"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::uuid_null("configured_by"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("auth_oidc_provider_enabled_idx")
            .on("auth_oidc_provider", ["tenant_id", "enabled", "id"]),
    );
    plan.create_index(
        Index::unique("auth_oidc_provider_slug_unique")
            .on("auth_oidc_provider", ["tenant_id", "slug"]),
    );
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
    plan.create_index(
        Index::new("auth_oauth_clients_sweep_idx").on("auth_oauth_clients", ["last_used_at"]),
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
            .column(schema::uuid_null("parent_grant_id"))
            .column(schema::string_len_null("actor_name", 100))
            .primary_key(["tenant_id", "id"]),
    );
    // Thu hồi dây chuyền và đếm grant con còn sống của một grant cha.
    plan.create_index(
        Index::new("auth_oauth_grants_parent_idx")
            .on("auth_oauth_grants", ["tenant_id", "parent_grant_id", "id"]),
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
        Index::new("auth_oauth_tokens_grant_idx")
            .on("auth_oauth_tokens", ["tenant_id", "grant_id"]),
    );
    plan.create_index(
        Index::unique("auth_oauth_tokens_hash_unique")
            .on("auth_oauth_tokens", ["tenant_id", "token_hash"]),
    );
    plan.create_index(
        Index::new("auth_oauth_tokens_sweep_idx").on("auth_oauth_tokens", ["expires_at"]),
    );
    plan.create_table(
        Table::new("auth_scim_tokens")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::string_len("name", 100))
            // Phần nhận diện để người quản trị nhận ra token (`axscim1_…abcd`).
            .column(schema::string_len("prefix", 32))
            // SHA-256 của token: lộ bảng cũng không dùng được token.
            .column(schema::string_len("token_hash", 64))
            .column(schema::uuid("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone_null("last_used_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_tokens_hash_unique")
            .on("auth_scim_tokens", ["tenant_id", "token_hash"]),
    );
    plan.create_table(
        Table::new("auth_scim_users")
            .column(schema::uuid("tenant_id"))
            // Chính ID tài khoản (`auth_user.id`): một tài khoản một liên kết.
            .column(schema::uuid("id"))
            .column(schema::string_len("user_name", 255))
            // `userName` viết thường: unique và lọc không phân biệt hoa thường (RFC 7643).
            .column(schema::string_len("user_name_key", 255))
            .column(schema::string_len_null("external_id", 255))
            // `externalId` viết thường, cho lọc `co` / `sw` / `ew` như nhau trên hai database.
            .column(schema::string_len_null("external_key", 255))
            .column(schema::string_len_null("given_name", 200))
            .column(schema::string_len_null("family_name", 200))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::uuid_null("created_by"))
            .primary_key(["tenant_id", "id"]),
    );
    // NULL không đụng nhau trên cả SQLite và Postgres: nhiều người chưa có `externalId`.
    plan.create_index(
        Index::unique("auth_scim_users_external_id_unique")
            .on("auth_scim_users", ["tenant_id", "external_id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_users_user_name_unique")
            .on("auth_scim_users", ["tenant_id", "user_name_key"]),
    );
    plan.create_table(
        Table::new("auth_scim_groups")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::string_len("display_name", 255))
            // `displayName` viết thường: unique và lọc không phân biệt hoa thường.
            .column(schema::string_len("display_name_key", 255))
            .column(schema::string_len_null("external_id", 255))
            .column(schema::string_len_null("external_key", 255))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_groups_external_id_unique")
            .on("auth_scim_groups", ["tenant_id", "external_id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_groups_name_unique")
            .on("auth_scim_groups", ["tenant_id", "display_name_key"]),
    );
    plan.create_table(
        Table::new("auth_scim_group_members")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::uuid("group_id"))
            .column(schema::uuid("user_id"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::uuid_null("added_by"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_group_members_unique")
            .on("auth_scim_group_members", ["tenant_id", "group_id", "user_id"]),
    );
    // Nhóm của một người (bản `User`, đồng bộ membership).
    plan.create_index(
        Index::new("auth_scim_group_members_user_idx")
            .on("auth_scim_group_members", ["tenant_id", "user_id"]),
    );
    plan.create_table(
        Table::new("auth_scim_group_mappings")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::uuid("group_id"))
            .column(schema::uuid("org_id"))
            .column(schema::uuid("role_id"))
            .column(schema::uuid("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_group_mappings_unique")
            .on("auth_scim_group_mappings", ["tenant_id", "group_id", "org_id", "role_id"]),
    );
    plan.create_table(
        Table::new("auth_scim_grants")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            // Dòng `auth_user_role` SCIM đã tạo: SCIM chỉ gỡ đúng dòng này. Dòng bị thay
            // (gán tay lại) thì dấu này hết hiệu lực.
            .column(schema::uuid("user_role_id"))
            .column(schema::uuid("user_id"))
            .column(schema::uuid("org_id"))
            .column(schema::uuid("role_id"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_grants_unique")
            .on("auth_scim_grants", ["tenant_id", "user_id", "org_id", "role_id"]),
    );
}
