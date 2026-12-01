//! Ẩn tạm / hiện lại mục vì vụ việc (bước 37, D-363): nghe event `compliance.target_restricted` /
//! `compliance.target_restored` (hợp đồng `autoxide_kernel::unstable::moderation`) cho đích `content.entry:<id>`.
//! Không đọc bảng của `compliance`: chỉ dùng payload của event.
//!
//! Idempotent: ẩn mục đã ẩn, hiện mục không ẩn đều không đổi gì (event có thể tới lại). Ẩn ghi
//! `restricted_at` ở bản nháp và bản công khai: trang công khai trả 451 `content.restricted`, sitemap,
//! feed, danh sách và tìm kiếm bỏ qua; đăng lại vẫn giữ ẩn.

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::moderation::{RestrictionChange, restriction};
use uuid::Uuid;

use crate::entity::entry::EntryRow;
use crate::entity::published::PublishedRow;
use crate::service::now;

/// Lỗi của trang công khai đang bị ẩn.
pub(crate) fn restricted() -> Error {
    Error::new(
        autoxide_kernel::error::ErrorKind::UnavailableForLegalReasons,
        "content.restricted",
        "This content is hidden for now while a report of an infringement is handled.",
    )
}

pub(crate) struct Listener;

#[autoxide_kernel::async_trait]
impl EventHandler for Listener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some((change, notice)) = restriction(event) else {
            return Ok(());
        };
        let Some(id) = notice.id_in(crate::resource::ENTRY).and_then(|id| id.parse::<Uuid>().ok())
        else {
            return Ok(());
        };
        let value: Option<Timestamp> = match change {
            RestrictionChange::Restricted => Some(now()),
            RestrictionChange::Restored => None,
            _ => return Ok(()),
        };
        let tenant = &event.tenant;
        let transaction = tenant.db().begin_write().await?;
        // Chỉ đổi dòng đang ở trạng thái ngược lại: nhận lại event không dời mốc đã ghi.
        let (entry_state, live_state) = if value.is_some() {
            (EntryRow::RESTRICTED_AT.is_null(), PublishedRow::RESTRICTED_AT.is_null())
        } else {
            (EntryRow::RESTRICTED_AT.is_not_null(), PublishedRow::RESTRICTED_AT.is_not_null())
        };
        let changed = transaction
            .update::<EntryRow>()
            .set(EntryRow::RESTRICTED_AT, value)
            .filter(EntryRow::ID.eq(id))
            .filter(entry_state)
            .exec()
            .await?;
        transaction
            .update::<PublishedRow>()
            .set(PublishedRow::RESTRICTED_AT, value)
            .filter(PublishedRow::ENTRY_ID.eq(id))
            .filter(live_state)
            .exec()
            .await?;
        transaction.commit().await?;
        if changed > 0 {
            tracing::info!(entry_id = %id, case_id = %notice.case_id, restricted = value.is_some(), "entry restriction changed");
        }
        Ok(())
    }
}
