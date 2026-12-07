//! API key chi tiết (bước 54 P4): dải IP được gọi (`allowed_ips`, danh sách CIDR cách nhau bằng dấu
//! phẩy; NULL là mọi địa chỉ) và hạn bắt buộc — key cũ chưa có hạn được đặt hạn 365 ngày kể từ lúc
//! nâng cấp (CHANGELOG báo trước), để không key nào sống mãi.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, DataStep, Plan};
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;

pub(crate) struct Migration;

/// Hạn đặt cho key cũ không có hạn: trùng mặc định của `AUTOXIDE_AUTH_API_KEY_MAX_DAYS`.
const LEGACY_KEY_DAYS: i64 = 365;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0038_api_key_networks"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_api_key").add_column(schema::text_null("allowed_ips")));
        plan.data(ExpireLegacyKeys);
    }

    // Hạn đã đặt cho key cũ giữ nguyên: bản cũ đọc được cột này như mọi hạn khác.
    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_api_key").drop_column("allowed_ips"));
    }
}

/// Đặt hạn cho key cũ chưa có hạn.
struct ExpireLegacyKeys;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[autoxide_kernel::async_trait]
impl DataStep for ExpireLegacyKeys {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // Giá trị tính trong ứng dụng (UTC), không dùng hàm thời gian của database: hai database
        // viết khác nhau.
        let expires_at = Timestamp::now() + Duration::from_days(LEGACY_KEY_DAYS);
        // tenant-scope: migration đặt hạn cho key cũ của mọi khách.
        db.sql("UPDATE auth_api_key SET expires_at = :expires_at WHERE expires_at IS NULL")
            .bind("expires_at", expires_at)
            .execute()
            .await?;
        Ok(())
    }
}
