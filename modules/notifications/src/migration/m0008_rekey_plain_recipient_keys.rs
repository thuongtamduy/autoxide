//! Thay khoá người nhận dạng cũ của địa chỉ thô (`email:` / `phone:` + SHA-256 không khoá, base64url 43 ký tự) bằng
//! `purged:<id tin>`. Bản băm không khoá thì người đọc bản xuất khách băm thử được địa chỉ đoán trước (số điện thoại dò
//! ngược được trong vài giây). Khoá mới là HMAC theo khoá của khách (`crate::recipients::address_key`, 48 hex).
//!
//! Chọn bỏ thay vì tính lại: tính lại cần một bước nâng cấp dữ liệu có khoá gốc (`Manifest::upgrades`) và chỉ làm được
//! cho dòng còn cột `address` (dòng kênh bị bỏ qua không có); cái được chỉ là chống trùng cho event cũ giao lại sau nâng
//! cấp. Đổi lại: giao lại event cũ tới địa chỉ thô sau nâng cấp có thể gửi thêm một lần (như job dọn khi quá hạn lưu).
//!
//! `down` không dựng lại được bản băm cũ (không cần: code chỉ so khoá dạng mới).

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use uuid::Uuid;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_rekey_plain_recipient_keys"
    }

    fn up(&self, plan: &mut Plan) {
        plan.data(RekeyPlainRecipientKeys);
    }

    fn down(&self, _plan: &mut Plan) {}
}

/// Số dòng mỗi lô.
const BATCH: usize = 500;

struct RekeyPlainRecipientKeys;

#[autoxide_kernel::async_trait]
impl DataStep for RekeyPlainRecipientKeys {
    // `LIKE` và `LENGTH` cùng cú pháp trên SQLite và Postgres. Dạng cũ dài đúng 49 ký tự (tiền tố 6 + 43), dạng mới 54.
    // Đi tiếp theo `id` (keyset): mỗi lô đọc sau dòng cuối của lô trước, không quét lại dòng đã đổi.
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let mut after = Uuid::nil();
        loop {
            let rows = db
                .sql(
                    "SELECT id FROM notifications_messages \
                     WHERE id > :after AND (recipient_key LIKE 'email:%' OR recipient_key LIKE 'phone:%') \
                     AND LENGTH(recipient_key) = 49 ORDER BY id LIMIT :limit",
                )
                .bind("after", after)
                .bind("limit", BATCH as i64)
                .all::<(Uuid,)>()
                .await?;
            if rows.is_empty() {
                return Ok(());
            }
            // Một câu cho cả lô: `CASE id WHEN :i<n> THEN :k<n>` (như `m0012_user_name_search` của `auth`).
            let mut cases = String::new();
            let mut ids = Vec::with_capacity(rows.len());
            for index in 0..rows.len() {
                cases.push_str(&format!(" WHEN :i{index} THEN :k{index}"));
                ids.push(format!(":i{index}"));
            }
            let sql = format!(
                "UPDATE notifications_messages SET recipient_key = CASE id{cases} END WHERE id IN ({})",
                ids.join(", ")
            );
            let mut update = db.sql(&sql);
            for (index, (id,)) in rows.iter().enumerate() {
                update = update
                    .bind(&format!("i{index}"), *id)
                    .bind(&format!("k{index}"), format!("purged:{id}"));
            }
            update.execute().await?;
            if let Some((last,)) = rows.last() {
                after = *last;
            }
            if rows.len() < BATCH {
                return Ok(());
            }
        }
    }
}
