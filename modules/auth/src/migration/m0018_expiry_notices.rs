//! `expiry_noticed_at` on `auth_api_key` and `auth_scim_tokens`: when the event that a credential stops working soon was
//! recorded, so that it is recorded once; and the indexes the job that looks for them reads.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const COLUMN: &str = "expiry_noticed_at";
const KEYS: &str = "auth_api_key_expiry_sweep_idx";
const TOKENS: &str = "auth_scim_tokens_expiry_sweep_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0018_expiry_notices"
    }

    fn up(&self, plan: &mut Plan) {
        for table in ["auth_api_key", "auth_scim_tokens"] {
            plan.alter_table(
                Alter::table(table).add_column(schema::timestamp_with_time_zone_null(COLUMN)),
            );
        }
        // Job quét mọi khách trên database theo hạn; key: chỉ key của tài khoản dịch vụ.
        plan.create_index(Index::new(KEYS).on("auth_api_key", ["kind", "expires_at"]));
        plan.create_index(Index::new(TOKENS).on("auth_scim_tokens", ["expires_at"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(TOKENS, "auth_scim_tokens");
        plan.drop_index(KEYS, "auth_api_key");
        for table in ["auth_scim_tokens", "auth_api_key"] {
            plan.alter_table(Alter::table(table).drop_column(COLUMN));
        }
    }
}
