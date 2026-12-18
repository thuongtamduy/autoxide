//! Xoá khỏi nhật ký gửi các tin `privacy` tới địa chỉ thô (loại trong `PRIVATE_ADDRESS_KINDS`, không `user_id`) ghi
//! trước khi các tin này đi đường riêng tư (không ghi dòng). Dòng cũ còn `dedupe_key` mang ID của event
//! (`privacy.request_link_requested:<link>`…) và `recipient_key` là SHA-256 không khoá của địa chỉ: người đọc nhật ký
//! hay bản xuất khách nối được ID event với "địa chỉ này có hồ sơ privacy", hay thử đoán địa chỉ.
//!
//! Xoá cả dòng còn `queued`: job gửi của nó thấy dòng mất thì bỏ qua — thư đó (nếu đúng lúc nâng cấp còn chờ) không
//! đi; giữ lại thì dòng ở lại mãi trong nhật ký. Chấp nhận: cửa sổ chỉ là vài giây quanh lần nâng cấp.
//!
//! `down` không dựng lại được dòng đã xoá (không cần: code không đọc chúng).

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_drop_private_address_messages"
    }

    fn up(&self, plan: &mut Plan) {
        plan.data(DropPrivateAddressMessages);
    }

    fn down(&self, _plan: &mut Plan) {}
}

struct DropPrivateAddressMessages;

#[autoxide_kernel::async_trait]
impl DataStep for DropPrivateAddressMessages {
    // Một câu `DELETE` theo từng loại (bảy loại, chạy một lần lúc nâng cấp): cùng cú pháp trên SQLite và Postgres.
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        use autoxide_kernel::unstable::db::SqlQueries as _;
        for kind in crate::registry::PRIVATE_ADDRESS_KINDS {
            db.sql("DELETE FROM notifications_messages WHERE kind = :kind AND user_id IS NULL")
                .bind("kind", kind.key().to_owned())
                .execute()
                .await?;
        }
        Ok(())
    }
}
