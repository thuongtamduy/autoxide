//! Luồng thay đổi cho sync ngoại tuyến của ghi chú.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::sync::{ChangesQuery, SyncChange};

use super::{NOTES_SYNC, Note, NoteService};
use crate::permissions::{NOTE_SHARES, NOTES_READ};
use crate::personal;

impl NoteService {
    /// Ghi chú đã đổi (hay bị xoá) sau con trỏ của `query`, trong phạm vi `notes.read` của người
    /// gọi. Ghi chú nay ngoài phạm vi (cả khi chia sẻ tới người gọi đã kết thúc) thành dấu xoá.
    pub(crate) async fn changes(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        query: &ChangesQuery,
    ) -> Result<Page<SyncChange<Note>>, Error> {
        let scope = principal.scope_on(
            tenant,
            &NOTES_READ,
            &NOTE_SHARES,
            Note::ID,
            Note::ORG_ID,
            Some(Note::OWNER_ID),
        )?;
        let mut page = self
            .sync
            .changes(tenant, principal, &NOTES_SYNC, query, |ids| {
                let scope = scope.clone();
                async move {
                    // Bản vừa commit: quyết bản ghi còn đọc được hay thành dấu xoá (chia sẻ vừa kết thúc).
                    let notes = tenant
                        .db()
                        .read_latest()
                        .find::<Note>()
                        .filter(Note::ID.is_in(ids))
                        .filter(scope)
                        .all()
                        .await?;
                    Ok(notes.into_iter().map(|note| (note.id, note.updated_at, note)).collect())
                }
            })
            .await?;
        let mut notes: Vec<&mut Note> =
            page.data.iter_mut().filter_map(|change| change.data.as_mut()).collect();
        // Như `mask_all`: quyết che đọc bản vừa commit (chia sẻ vừa thu hồi không còn bỏ che).
        personal::mask_unless_allowed(&tenant.db().read_latest(), principal, &mut notes).await?;
        Ok(page)
    }
}
