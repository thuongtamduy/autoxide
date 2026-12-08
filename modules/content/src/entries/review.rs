//! Xin duyệt: bên viết — thường là AI agent chỉ có `content.write_own` — báo rằng bản
//! nháp đã sẵn sàng để một người xem và đăng. Chỉ là một cờ trên bản nháp kèm event
//! `content.review_requested` (website hay hệ thống thông báo nhận qua webhook); không có
//! trạng thái "đã duyệt / từ chối" — quy trình duyệt nhiều bước nằm ngoài phạm vi (bước 17).

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entries::{Entry, summary};
use crate::events::{self, EntrySnapshot};
use crate::permissions;
use crate::service::{ContentService, now};

impl ContentService {
    /// Xin duyệt bản nháp của mục `id` (`withdraw`: rút lại). Cần `content.write`, hoặc
    /// `content.write_own` trên mục của mình. `If-Match` bắt buộc như mọi thay đổi mục.
    pub(crate) async fn set_review_request(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
        withdraw: bool,
    ) -> Result<Entry, Error> {
        permissions::require_create(principal)?;
        let entry = self.load_checked(tenant, id, None).await?;
        permissions::require_write(principal, &entry)?;
        permissions::require_org(principal, tenant, &entry, permissions::Need::Write).await?;
        crate::publishing::check_version(&entry, expected)?;
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        let current = self.reload(&transaction, id, expected.unwrap_or(entry.updated_at)).await?;
        // Kiểm lại luật ghi trong transaction (khoá nút, bản mới nhất; kiểm trên kết nối đọc có thể trễ).
        permissions::require_write_in(
            principal,
            &transaction,
            tenant,
            &current,
            permissions::Need::Write,
        )
        .await?;
        let mut after = current.clone();
        if withdraw {
            after.review_requested_at = None;
            after.review_requested_by = None;
        } else {
            after.review_requested_at = Some(now);
            after.review_requested_by = Some(principal.user_id());
        }
        after.updated_at = now;
        let after = self.save_state(&transaction, &current, &after).await?;
        // `Some(None)`: khoá `review_requested_at` vẫn có, giá trị `null` (không chờ duyệt).
        let with_review = |row: &Entry| EntrySnapshot {
            review_requested_at: Some(row.review_requested_at),
            ..summary(row)
        };
        let change = Change::updated(with_review(&current), with_review(&after));
        let actor = Actor::from(principal);
        let subject = events::entry_subject(id);
        if withdraw {
            self.outbox
                .record(&transaction, tenant, actor, subject, &events::ReviewWithdrawn(change))
                .await?;
        } else {
            self.outbox
                .record(&transaction, tenant, actor, subject, &events::ReviewRequested(change))
                .await?;
        }
        transaction.commit().await?;
        tracing::info!(entry_id = %id, withdraw, "content review request changed");
        Ok(after)
    }
}
