//! Che dữ liệu cá nhân của ghi chú. Tiêu đề và nội dung do người dùng tự viết nên được phân loại `personal` trong
//! OpenAPI (`x-data-class`). Ai chỉ tới ghi chú của người khác qua PHẠM VI của `notes.read` mà thiếu
//! `notes.read_personal` thì thấy hai trường đó đã che. Không bao giờ che với chủ ghi chú, và không che với người
//! được chia sẻ (chủ chủ động mở cho họ). Service che, nên REST và MCP như nhau.

use autoxide_kernel::access::{OrgTarget, Principal, Scope};
use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::{MASK, mask_text};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::access::RecordAccess;
use uuid::Uuid;

use crate::permissions::{NOTE_SHARES, NOTES_READ, NOTES_READ_PERSONAL};
use crate::service::{Note, target};

/// Một ghi chú đã qua bước che, kèm cờ "đã che" (REST đặt hậu tố `-masked` cho `ETag`).
#[derive(Debug)]
pub(crate) struct Viewed {
    pub(crate) note: Note,
    pub(crate) masked: bool,
}

/// Che `note` tại chỗ.
fn mask(note: &mut Note) {
    note.title = MASK.to_owned();
    note.body = mask_text(&note.body);
}

/// Người gọi có thấy dữ liệu cá nhân của ghi chú người khác không (`Ok(true)`: không che gì). Có quyền mà phiên cũ so
/// với yêu cầu xác nhận lại của khách thì lỗi `step_up_required`, không che lặng lẽ.
pub(crate) fn sees_all(principal: &Principal) -> Result<bool, Error> {
    principal.sees_personal(&NOTES_READ_PERSONAL)
}

/// Người gọi có thể tới ghi chú của người khác qua PHẠM VI (grant `notes.read` sâu hơn `own`, hay mọi quyền)? Người chỉ
/// có độ sâu `own` chỉ thấy ghi chú của mình và ghi chú được chia sẻ, cả hai luôn thấy đủ, nên không có gì để che.
fn reaches_others(principal: &Principal) -> bool {
    match principal.grant_map() {
        None => true,
        Some(map) => map
            .get("notes.read")
            .is_some_and(|grants| grants.iter().any(|grant| grant.scope != Scope::Own)),
    }
}

/// `q` và `sort=title` làm lộ tiêu đề (kết quả và thứ tự cho biết nó chứa gì), nên người thiếu `notes.read_personal` mà
/// với tới ghi chú người khác qua phạm vi chỉ tìm / sắp trên ghi chú của chính mình.
pub(crate) fn title_search_only_own(principal: &Principal) -> Result<bool, Error> {
    Ok(reaches_others(principal) && !sees_all(principal)?)
}

/// Che những ghi chú trong `notes` mà người gọi chỉ tới qua phạm vi. Trả về cờ "đã che" của từng ghi chú, cùng thứ tự.
/// Cả trang tra bằng một số câu cố định (`access_on_many`), không một câu mỗi dòng. Ghi chú vừa tới qua phạm vi vừa
/// được chia sẻ cho người gọi tính là được chia sẻ: thấy đủ.
pub(crate) async fn mask_unless_allowed<D: autoxide_kernel::db::Executor>(
    db: &D,
    principal: &Principal,
    notes: &mut [&mut Note],
) -> Result<Vec<bool>, Error> {
    let mut masked = vec![false; notes.len()];
    // Ghi chú của chính mình không bao giờ che; chỉ ghi chú của người khác mới cần hỏi quyền. Hỏi quyền SAU khi biết có
    // ghi chú của người khác: phiên cũ bị đòi xác nhận lại (`step_up_required`) không được chặn việc đọc ghi chú của mình.
    let me = principal.user_id();
    let others: Vec<usize> = (0..notes.len()).filter(|&at| notes[at].owner_id != me).collect();
    if others.is_empty() || sees_all(principal)? {
        return Ok(masked);
    }
    let records: Vec<(Uuid, OrgTarget)> =
        others.iter().map(|&at| (notes[at].id, target(notes[at]))).collect();
    for (&at, hidden) in others.iter().zip(only_by_scope(db, principal, &records).await?) {
        if hidden {
            mask(notes[at]);
            masked[at] = true;
        }
    }
    Ok(masked)
}

/// Với từng ghi chú CỦA NGƯỜI KHÁC trong `records` (ID, nút và chủ): người gọi chỉ tới nó qua phạm vi, không qua chia sẻ, nên
/// chỉ được thấy bản che nếu thiếu `notes.read_personal`. Cùng thứ tự; một số câu cố định cho cả lô.
pub(crate) async fn only_by_scope<D: autoxide_kernel::db::Executor>(
    db: &D,
    principal: &Principal,
    records: &[(Uuid, OrgTarget)],
) -> Result<Vec<bool>, Error> {
    let access = principal.access_on_many(db, &NOTES_READ, &NOTE_SHARES, records).await?;
    // Chia sẻ thì thấy đủ. Phạm vi thì che. Không đọc được (không xảy ra: ghi chú đã qua bộ lọc phạm vi) cũng che,
    // để lỗi ở đây không bao giờ làm lộ dữ liệu.
    Ok(access.into_iter().map(|access| access != Some(RecordAccess::Share)).collect())
}

/// Che ghi chú của người khác trong thùng rác. Khác [`mask_unless_allowed`]: chia sẻ không bỏ che, vì thùng rác chỉ theo
/// phạm vi (`NoteService::list_trash`).
pub(crate) fn mask_trashed(principal: &Principal, notes: &mut [Note]) -> Result<(), Error> {
    let me = principal.user_id();
    // Hỏi quyền sau khi biết có ghi chú của người khác, như trên.
    if notes.iter().all(|note| note.owner_id == me) || sees_all(principal)? {
        return Ok(());
    }
    notes.iter_mut().filter(|note| note.owner_id != me).for_each(mask);
    Ok(())
}

impl crate::service::NoteService {
    /// Che một ghi chú vừa ghi hay vừa đọc (đọc bản mới nhất: chia sẻ vừa cấp cũng tính).
    pub(crate) async fn view(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        mut note: Note,
    ) -> Result<Viewed, Error> {
        let flags =
            mask_unless_allowed(&tenant.db().read_latest(), principal, &mut [&mut note]).await?;
        Ok(Viewed { masked: flags[0], note })
    }

    /// Che mọi ghi chú của một trang.
    pub(crate) async fn mask_all(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        notes: &mut [Note],
    ) -> Result<(), Error> {
        let mut refs: Vec<&mut Note> = notes.iter_mut().collect();
        // Che hay không là quyết định quyền dẫn ra dữ liệu trả về: đọc bản vừa commit, không bản sao trễ (chia sẻ vừa
        // thu hồi không được còn bỏ che).
        mask_unless_allowed(&tenant.db().read_latest(), principal, &mut refs).await?;
        Ok(())
    }
}
