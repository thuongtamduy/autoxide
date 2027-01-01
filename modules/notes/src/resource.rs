//! Loại bản ghi `notes.note` cho phần còn lại của chương trình: module khác chỉ giữ khoá `notes.note:<id>` (vd file gắn vào
//! ghi chú, dòng hoạt động) hỏi tên ghi chú qua kernel, không đọc bảng của `notes`. Đăng ký ở `start`.
//!
//! Chép file này cho bản ghi của module bạn: một câu cho cả lô, lọc đúng như danh sách của module. Kernel không tự biết ai
//! xem được bản ghi nào, nên lọc thiếu ở đây là lộ tên (và việc bản ghi có tồn tại).

use std::collections::HashMap;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::privacy::MASK;
use autoxide_kernel::resource::{Resource, ResourceResolver};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use uuid::Uuid;

use crate::permissions::{NOTE_SHARES, NOTES_READ};
use crate::service::{Note, at};

/// `<module>.<loại>`, cũng là đầu khoá bản ghi của file gắn vào ghi chú.
pub(crate) const NOTE: &str = "notes.note";

pub(crate) struct NoteResolver;

#[autoxide_kernel::async_trait]
impl ResourceResolver for NoteResolver {
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        _language: Language,
    ) -> Result<HashMap<String, Resource>, Error> {
        // ID do người gọi gõ: sai dạng thì bỏ qua như ghi chú không có, không báo lỗi.
        let ids: Vec<Uuid> = ids.iter().filter_map(|id| id.parse().ok()).collect();
        // Cùng điều kiện với danh sách ghi chú: phạm vi của `notes.read` (kể cả đơn vị mà API key gắn vào) cộng ghi chú được
        // chia. Không có `notes.read` ở đâu cả thì không thấy ghi chú nào. Module không có chia sẻ thì dùng
        // `caller.scope(&NOTES_READ, Note::ORG_ID, Some(Note::OWNER_ID))`.
        let Ok(allowed) = caller.scope_on(
            tenant,
            &NOTES_READ,
            &NOTE_SHARES,
            Note::ID,
            Note::ORG_ID,
            Some(Note::OWNER_ID),
        ) else {
            return Ok(HashMap::new());
        };
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        // Bản vừa commit: chia sẻ vừa thu hồi thì không còn nêu tên. Ghi chú trong thùng rác tự vắng (`soft_delete`).
        let read = tenant.db().read_latest();
        let found = read.find::<Note>().filter(allowed).filter(Note::ID.is_in(ids));
        let mut notes: Vec<(Uuid, Uuid, Uuid, String)> =
            found.select((Note::ID, Note::ORG_ID, Note::OWNER_ID, Note::TITLE)).all().await?;
        // Tên ở đây che như ở danh sách. Phiên phải xác nhận lại thì coi như chưa có quyền xem bản đủ (`unwrap_or`): chỗ hỏi
        // tên không có cách đòi, và câu trả lời không được là lỗi.
        if !crate::personal::sees_all(caller).unwrap_or(false) {
            let others: Vec<usize> =
                (0..notes.len()).filter(|&i| notes[i].2 != caller.user_id()).collect();
            let records: Vec<(Uuid, OrgTarget)> = others
                .iter()
                .map(|&i| (notes[i].0, at(OrgId::from_uuid(notes[i].1), notes[i].2)))
                .collect();
            let hidden = crate::personal::only_by_scope(&read, caller, &records).await?;
            for (i, _) in others.into_iter().zip(hidden).filter(|(_, hidden)| *hidden) {
                MASK.clone_into(&mut notes[i].3);
            }
        }
        Ok(notes
            .into_iter()
            .map(|(id, _, _, title)| (id.to_string(), Resource::new(title)))
            .collect())
    }
}
