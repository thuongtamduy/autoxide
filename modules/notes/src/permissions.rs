//! Permission của module `notes`: `<module>.<việc>`. Handler REST gọi
//! `principal.may_attempt(&…)` (chốt sớm; service kiểm nút của ghi chú); tool MCP khai `.requires(…)`.

use autoxide_kernel::access::{Permission, ScopedPermission};
// Nâng cao, hạng thử nghiệm (feature `unstable`): chia sẻ ghi chú cho người / nhóm khác (docs/MODULE_GUIDE.md, "Experimental parts of the sample").
use autoxide_kernel::unstable::access::{ShareKind, ShareRelation};

// Theo nút: độ sâu `own` = chỉ ghi chú của mình; `unit` / `subtree` = ghi chú của nút /
// nhánh; `tenant` = mọi ghi chú của khách.
pub(crate) const NOTES_READ: ScopedPermission = ScopedPermission::new(
    "notes.read",
    "See the notes in your scope (with scope `own`: only your own).",
);

pub(crate) const NOTES_WRITE: ScopedPermission = ScopedPermission::new(
    "notes.write",
    "Create, change and delete the notes in your scope (with scope `own`: only your own).",
);

// Dữ liệu cá nhân của ghi chú người khác: thiếu quyền này, ai chỉ tới ghi chú của người khác qua phạm vi `notes.read`
// (không phải chủ, không được chia sẻ) thấy tiêu đề và nội dung đã che, và `q` / `sort=title` chỉ chạy trên ghi chú của
// chính mình. Chủ và người được chia sẻ luôn thấy đủ.
pub(crate) const NOTES_READ_PERSONAL: Permission = Permission::new(
    "notes.read_personal",
    "See the title and text of other people's notes unmasked when you reach them through your scope, and search or \
     sort them by title. Your own notes and notes shared with you are never masked.",
);

// Chia sẻ một ghi chú: `viewer` đọc, `editor` đọc và sửa. Chia sẻ chỉ mở rộng ghi chú nào người nhận
// với tới; người nhận vẫn phải có `notes.read` / `notes.write` ở đâu đó (vd độ sâu `own`). Quản lý chia sẻ của một
// ghi chú cần `notes.write` trên chính ghi chú đó.
//
// `guarded_by`: chia sẻ ghi chú KHÔNG phải của mình (hay chọn nó cho API key "chỉ bản ghi đã chọn") đòi thêm
// `notes.read_personal`. Người nhận chia sẻ thấy bản không che; ai chỉ thấy bản che qua phạm vi thì không được trao bản đủ
// cho người khác. Chủ luôn chia sẻ được.
pub(crate) const NOTE_SHARES: ShareKind = ShareKind::new(
    "notes.note",
    NOTES_WRITE.permission(),
    &[
        ShareRelation::new("viewer", &[NOTES_READ.permission()]),
        ShareRelation::new("editor", &[NOTES_READ.permission(), NOTES_WRITE.permission()]),
    ],
)
.guarded_by(NOTES_READ_PERSONAL);

pub(crate) fn all() -> Vec<Permission> {
    vec![NOTES_READ.permission(), NOTES_WRITE.permission(), NOTES_READ_PERSONAL]
}
