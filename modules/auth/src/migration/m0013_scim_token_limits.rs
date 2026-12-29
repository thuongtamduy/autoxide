//! `expires_at` and `allowed_ips` on `auth_scim_tokens`: a SCIM token expires (like an API key) and may be limited to
//! the identity provider's addresses. A data step gives every token already stored the longest lifetime, counted from
//! its creation.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0013_scim_token_limits"
    }

    // Cột cho phép NULL chỉ để thêm được vào bảng đã có dòng; bước dữ liệu điền ngay, và mọi token mới ghi hạn. Code
    // coi token không có hạn là đã hết hạn (không có đường "token cũ sống mãi").
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_scim_tokens")
                .add_column(schema::timestamp_with_time_zone_null("expires_at")),
        );
        plan.alter_table(
            Alter::table("auth_scim_tokens").add_column(schema::text_null("allowed_ips")),
        );
        plan.data(FillExpiry);
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_scim_tokens").drop_column("allowed_ips"));
        plan.alter_table(Alter::table("auth_scim_tokens").drop_column("expires_at"));
    }
}

/// Token có sẵn: hết hạn [`TOKEN_MAX_DAYS`] ngày sau lúc tạo, nhưng không sớm hơn [`GRACE_DAYS`] ngày sau
/// lúc nâng cấp — token cũ không ngừng đồng bộ ngay lúc nâng cấp, người quản trị kịp xoay. Mỗi khách tối đa 5 token nên
/// đọc hết một lượt; ngày tính trong Rust (cộng thời gian khác nhau giữa SQLite và Postgres).
struct FillExpiry;

/// Tuổi thọ dài nhất của token.
const TOKEN_MAX_DAYS: i64 = 365;

/// Ân hạn của token có sẵn, tính từ lúc nâng cấp.
const GRACE_DAYS: i64 = 30;

#[autoxide_kernel::async_trait]
impl DataStep for FillExpiry {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let rows = db
            .sql("SELECT id, created_at FROM auth_scim_tokens WHERE expires_at IS NULL")
            .all::<(Uuid, Timestamp)>()
            .await?;
        let grace = Timestamp::now() + Duration::from_days(GRACE_DAYS);
        for (id, created_at) in rows {
            let expires = (created_at + Duration::from_days(TOKEN_MAX_DAYS)).max(grace);
            db.sql("UPDATE auth_scim_tokens SET expires_at = :expires WHERE id = :id")
                .bind("expires", expires)
                .bind("id", id)
                .execute()
                .await?;
        }
        Ok(())
    }
}
