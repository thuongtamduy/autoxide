//! Accounts and how they sign in: users, sessions (refresh tokens), MFA, passkeys, linked identities,
//! invitations, emergency accounts, view-as.

use autoxide_kernel::migration::prelude::*;

pub(super) fn create(plan: &mut Plan) {
    plan.create_table(
        Table::new("auth_user")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            // 254: độ dài tối đa của một địa chỉ email (RFC 5321).
            .column(schema::string_len("email", 254))
            .column(schema::string_len("name", 200))
            // Chuỗi PHC của Argon2id (`$argon2id$v=19$m=…`). `NULL`: tài khoản
            // chưa đặt mật khẩu, không đăng nhập bằng mật khẩu được.
            .column(schema::text_null("password_hash"))
            .column(schema::timestamp_with_time_zone_null("disabled_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::timestamp_with_time_zone_null("email_verified_at"))
            .column(schema::string("search_text").default(""))
            .column(schema::timestamp_with_time_zone_null("last_sign_in_at"))
            .column(schema::string_len_null("locale", 35))
            .column(schema::string_len_null("time_zone", 64))
            .column(schema::string_len("realm", 16).default("staff")),
    );
    // Email đã chuẩn hoá về chữ thường trước khi lưu, nên index thường đủ để
    // chặn trùng không phân biệt hoa thường — trên cả hai database.
    plan.create_index(
        Index::unique("auth_user_email_unique")
            .on("auth_user", ["tenant_id", "realm", "email"])
            .filter(r#""email" <> ''"#),
    );
    plan.create_index(Index::new("auth_user_tenant_list_idx").on("auth_user", ["tenant_id", "id"]));
    // Tìm toàn văn trong danh sách người dùng (`search_text`, dạng `search::word_key`): chỉ mục "chứa" của kernel.
    autoxide_kernel::unstable::search::create_text_index(plan, "auth_user", "search_text");
    plan.create_table(
        Table::new("auth_refresh_token")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            // Mọi token sinh ra từ cùng một lần đăng nhập chung một `family_id`:
            // phát hiện dùng lại thì thu hồi cả họ.
            .column(schema::uuid("family_id"))
            .column(schema::uuid("user_id"))
            // SHA-256 của token (base64url, 43 ký tự). Không lưu token gốc.
            .column(schema::string_len("token_hash", 64))
            .column(schema::timestamp_with_time_zone("expires_at"))
            // Đã đổi lấy token mới lúc nào; dùng lại token đã đổi là dấu hiệu bị lộ.
            .column(schema::timestamp_with_time_zone_null("used_at"))
            .column(schema::timestamp_with_time_zone_null("revoked_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::string_len_null("user_agent", 255))
            .column(schema::timestamp_with_time_zone_null("session_started_at"))
            .column(schema::string_len_null("sign_in_method", 32))
            .column(schema::string_len_null("country", 2))
            .column(schema::timestamp_with_time_zone_null("authenticated_at"))
            .column(schema::string_len_null("authenticated_acr", 8))
            .foreign_key(
                ForeignKey::new("auth_refresh_token_user_fk")
                    .from("auth_refresh_token", ["user_id"])
                    .to("auth_user", ["id"])
                    .on_delete(ForeignKeyAction::Cascade),
            ),
    );
    plan.create_index(
        Index::new("auth_refresh_token_expires_sweep_idx").on("auth_refresh_token", ["expires_at"]),
    );
    plan.create_index(
        Index::new("auth_refresh_token_family_idx")
            .on("auth_refresh_token", ["tenant_id", "family_id"]),
    );
    plan.create_index(
        Index::unique("auth_refresh_token_hash_unique")
            .on("auth_refresh_token", ["tenant_id", "token_hash"]),
    );
    plan.create_index(
        Index::new("auth_refresh_token_live_idx")
            .on("auth_refresh_token", ["tenant_id", "family_id"])
            .filter(r#""used_at" IS NULL AND "revoked_at" IS NULL"#),
    );
    plan.create_index(
        Index::new("auth_refresh_token_revoked_sweep_idx").on("auth_refresh_token", ["revoked_at"]),
    );
    plan.create_index(
        Index::new("auth_refresh_token_user_idx")
            .on("auth_refresh_token", ["tenant_id", "user_id"]),
    );
    plan.create_table(
        Table::new("auth_mfa_challenge")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("user_id"))
            // SHA-256 của `mfa_token` trả cho client. Không lưu token gốc.
            .column(schema::string_len("token_hash", 64))
            .column(schema::integer("attempts"))
            .column(schema::timestamp_with_time_zone("expires_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .foreign_key(
                ForeignKey::new("auth_mfa_challenge_user_fk")
                    .from("auth_mfa_challenge", ["user_id"])
                    .to("auth_user", ["id"])
                    .on_delete(ForeignKeyAction::Cascade),
            ),
    );
    plan.create_index(
        Index::new("auth_mfa_challenge_expires_sweep_idx").on("auth_mfa_challenge", ["expires_at"]),
    );
    plan.create_index(
        Index::unique("auth_mfa_challenge_hash_unique")
            .on("auth_mfa_challenge", ["tenant_id", "token_hash"]),
    );
    plan.create_index(
        Index::new("auth_mfa_challenge_user_idx")
            .on("auth_mfa_challenge", ["tenant_id", "user_id"]),
    );
    plan.create_table(
        Table::new("auth_totp")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("user_id"))
            // Secret dạng base32 (RFC 4648), như ứng dụng authenticator nhận.
            // Secret đã mã hoá (`sealed:v1:…`): dài hơn secret base32 gốc.
            .column(schema::text("secret"))
            // `NULL`: đang bật dở, chưa nhập mã xác nhận — chưa có hiệu lực.
            .column(schema::timestamp_with_time_zone_null("confirmed_at"))
            // Bước thời gian (30 giây) của mã dùng gần nhất: mã của bước này
            // hay bước trước đó không được nhận lại (RFC 6238 mục 5.2).
            .column(schema::big_integer_null("last_used_step"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .foreign_key(
                ForeignKey::new("auth_totp_user_fk")
                    .from("auth_totp", ["user_id"])
                    .to("auth_user", ["id"])
                    .on_delete(ForeignKeyAction::Cascade),
            ),
    );
    plan.create_index(
        Index::unique("auth_totp_user_unique").on("auth_totp", ["tenant_id", "user_id"]),
    );
    plan.create_table(
        Table::new("auth_recovery_code")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("user_id"))
            // SHA-256 của mã đã chuẩn hoá. Không lưu mã gốc.
            .column(schema::string_len("code_hash", 64))
            .column(schema::timestamp_with_time_zone_null("used_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .foreign_key(
                ForeignKey::new("auth_recovery_code_user_fk")
                    .from("auth_recovery_code", ["user_id"])
                    .to("auth_user", ["id"])
                    .on_delete(ForeignKeyAction::Cascade),
            ),
    );
    plan.create_index(
        Index::new("auth_recovery_code_user_idx")
            .on("auth_recovery_code", ["tenant_id", "user_id"]),
    );
    plan.create_table(
        Table::new("auth_passkey")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("user_id"))
            // Credential ID do authenticator đặt (tối đa 1023 byte), duy nhất.
            .column(schema::blob("credential_id"))
            // User handle WebAuthn của người dùng: giống nhau cho mọi passkey của
            // cùng một người.
            .column(schema::blob("user_handle"))
            .column(schema::blob("static_state"))
            .column(schema::blob("dynamic_state"))
            .column(schema::string_len("name", 100))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone_null("last_used_at"))
            .column(schema::uuid_null("aaguid"))
            .foreign_key(
                ForeignKey::new("auth_passkey_user_fk")
                    .from("auth_passkey", ["user_id"])
                    .to("auth_user", ["id"])
                    .on_delete(ForeignKeyAction::Cascade),
            ),
    );
    plan.create_index(
        Index::unique("auth_passkey_credential_unique")
            .on("auth_passkey", ["tenant_id", "credential_id"]),
    );
    plan.create_index(
        Index::new("auth_passkey_user_idx").on("auth_passkey", ["tenant_id", "user_id"]),
    );
    plan.create_table(
        Table::new("auth_passkey_ceremony")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            // Người đăng ký passkey; NULL khi là nghi thức đăng nhập.
            .column(schema::uuid_null("user_id"))
            .column(schema::blob("state"))
            .column(schema::timestamp_with_time_zone("expires_at"))
            .foreign_key(
                ForeignKey::new("auth_passkey_ceremony_user_fk")
                    .from("auth_passkey_ceremony", ["user_id"])
                    .to("auth_user", ["id"])
                    .on_delete(ForeignKeyAction::Cascade),
            ),
    );
    plan.create_index(
        Index::new("auth_passkey_ceremony_expires_sweep_idx")
            .on("auth_passkey_ceremony", ["expires_at"]),
    );
    plan.create_index(
        Index::new("auth_passkey_ceremony_user_idx")
            .on("auth_passkey_ceremony", ["tenant_id", "user_id"]),
    );
    plan.create_table(
        Table::new("auth_identity")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::uuid("user_id"))
            .column(schema::uuid("provider_id"))
            .column(schema::string_len("subject", 255))
            .column(schema::string_len_null("email", 320))
            .column(schema::boolean("email_verified"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone_null("last_login_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("auth_identity_subject_unique")
            .on("auth_identity", ["tenant_id", "provider_id", "subject"]),
    );
    plan.create_index(
        Index::new("auth_identity_user_page_idx")
            .on("auth_identity", ["tenant_id", "user_id", "id"]),
    );
    plan.create_table(
        Table::new("auth_invitation")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::string_len("email", 254))
            .column(schema::string_len("name", 200))
            .column(schema::uuid("org_id"))
            // JSON: mảng ID role.
            .column(schema::text("role_ids"))
            .column(schema::string_len_null("reference", 200))
            .column(schema::uuid_null("invited_by"))
            .column(schema::string_len("status", 16))
            .column(schema::timestamp_with_time_zone("expires_at"))
            .column(schema::uuid_null("accepted_user_id"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("auth_invitation_email_idx").on("auth_invitation", ["tenant_id", "email", "id"]),
    );
    plan.create_index(
        Index::new("auth_invitation_status_idx")
            .on("auth_invitation", ["tenant_id", "status", "created_at"]),
    );
    plan.create_table(
        Table::new("auth_emergency_accounts")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("user_id"))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    plan.create_index(
        Index::unique("auth_emergency_accounts_user_unique")
            .on("auth_emergency_accounts", ["tenant_id", "user_id"]),
    );
    plan.create_table(
        Table::new("auth_view_as_consents")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("user_id"))
            .column(schema::string_len("code_hash", 64))
            .column(schema::integer("failures"))
            .column(schema::timestamp_with_time_zone("expires_at"))
            .column(schema::timestamp_with_time_zone_null("used_at"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    plan.create_index(
        Index::new("auth_view_as_consents_sweep_idx").on("auth_view_as_consents", ["expires_at"]),
    );
    plan.create_index(
        Index::unique("auth_view_as_consents_user_unique")
            .on("auth_view_as_consents", ["tenant_id", "user_id"]),
    );
    plan.create_table(
        Table::new("auth_view_as_sessions")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("actor_id"))
            .column(schema::uuid("actor_tenant_id"))
            .column(schema::uuid("actor_session_id"))
            .column(schema::uuid("target_id"))
            .column(schema::string_len("target_realm", 16))
            .column(schema::uuid_null("support_grant_id"))
            .column(schema::timestamp_with_time_zone("expires_at"))
            .column(schema::timestamp_with_time_zone_null("ended_at"))
            .column(schema::string_len_null("ended_by", 16))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    plan.create_index(
        Index::new("auth_view_as_sessions_sweep_idx").on("auth_view_as_sessions", ["expires_at"]),
    );
    // Người mua rút phép: kết thúc phiên đang mở trên tài khoản đó.
    plan.create_index(
        Index::new("auth_view_as_sessions_target_idx")
            .on("auth_view_as_sessions", ["tenant_id", "target_id", "id"]),
    );
}
