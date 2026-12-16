//! `auth_oauth_revoked_tokens`: what is left of the refresh tokens of a revoked OAuth approval, so that an already
//! used (rotated) one sent again after the revocation is still recognized as a reuse.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TABLE: &str = "auth_oauth_revoked_tokens";

// Thu hồi grant thì xoá dòng token (`auth_oauth_tokens`), nên lần gửi lại một refresh token đã xoay vòng sau đó trông
// như token lạ, mất dấu hiệu bị đánh cắp. Bảng này giữ dấu vết tối thiểu của refresh token của grant bị thu hồi: băm
// SHA-256 (không bao giờ token thô), grant, đã dùng hay chưa; giữ tới hạn sống còn lại của token (job dọn xoá theo
// `expires_at`).
impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0010_oauth_revoked_tokens"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("grant_id"))
                // Băm SHA-256 của refresh token, như `auth_oauth_tokens.token_hash`.
                .column(schema::string_len("token_hash", 64))
                // Token đã đổi lấy token mới (xoay vòng) trước khi grant bị thu hồi: gửi lại là đáng ngờ.
                .column(schema::boolean("used"))
                // Hạn của chính token: hết hạn thì dấu vết vô ích, job dọn xoá.
                .column(schema::timestamp_with_time_zone("expires_at"))
                .primary_key(["tenant_id", "id"]),
        );
        // Tra theo băm khi một refresh token lạ được gửi tới (trong khách của token).
        plan.create_index(
            Index::unique("auth_oauth_revoked_tokens_hash_unique")
                .on(TABLE, ["tenant_id", "token_hash"]),
        );
        // Xoá mọi dấu vết của một grant sau lần cảnh báo đầu.
        plan.create_index(
            Index::new("auth_oauth_revoked_tokens_grant_idx").on(TABLE, ["tenant_id", "grant_id"]),
        );
        // Job dọn quét mọi khách theo hạn.
        plan.create_index(
            Index::new("auth_oauth_revoked_tokens_sweep_idx").on(TABLE, ["expires_at"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("auth_oauth_revoked_tokens_sweep_idx", TABLE);
        plan.drop_index("auth_oauth_revoked_tokens_grant_idx", TABLE);
        plan.drop_index("auth_oauth_revoked_tokens_hash_unique", TABLE);
        plan.drop_table(TABLE);
    }
}
