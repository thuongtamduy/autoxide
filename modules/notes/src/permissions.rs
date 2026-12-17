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

// Chia sẻ một ghi chú: `viewer` đọc, `editor` đọc và sửa. Chia sẻ chỉ mở rộng ghi chú nào người nhận
// với tới; người nhận vẫn phải có `notes.read` / `notes.write` ở đâu đó (vd độ sâu `own`). Quản lý chia sẻ của một
// ghi chú cần `notes.write` trên chính ghi chú đó.
pub(crate) const NOTE_SHARES: ShareKind = ShareKind::new(
    "notes.note",
    NOTES_WRITE.permission(),
    &[
        ShareRelation::new("viewer", &[NOTES_READ.permission()]),
        ShareRelation::new("editor", &[NOTES_READ.permission(), NOTES_WRITE.permission()]),
    ],
);

pub(crate) fn all() -> Vec<Permission> {
    vec![NOTES_READ.permission(), NOTES_WRITE.permission()]
}
