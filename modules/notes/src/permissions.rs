//! Permission của module `notes`: `<module>.<việc>`. Handler REST gọi
//! `principal.require(&…)`; tool MCP khai `.requires(…)`.

use autoxide_kernel::access::Permission;
use autoxide_kernel::unstable::access::{ShareKind, ShareRelation};

// Theo nút (bước 34): độ sâu `own` = chỉ ghi chú của mình; `unit` / `subtree` = ghi chú của nút /
// nhánh; `tenant` = mọi ghi chú của khách.
pub(crate) const NOTES_READ: Permission =
    Permission::new("notes.read", "See the notes in your scope (with scope `own`: only your own).")
        .scoped();

pub(crate) const NOTES_WRITE: Permission = Permission::new(
    "notes.write",
    "Create, change and delete the notes in your scope (with scope `own`: only your own).",
)
.scoped();

// Chia sẻ một ghi chú (bước 54): `viewer` đọc, `editor` đọc và sửa. Chia sẻ chỉ mở rộng ghi chú nào người nhận
// với tới; người nhận vẫn phải có `notes.read` / `notes.write` ở đâu đó (vd độ sâu `own`). Quản lý chia sẻ của một
// ghi chú cần `notes.write` trên chính ghi chú đó.
pub(crate) const NOTE_SHARES: ShareKind = ShareKind::new(
    "notes.note",
    NOTES_WRITE,
    &[
        ShareRelation::new("viewer", &[NOTES_READ]),
        ShareRelation::new("editor", &[NOTES_READ, NOTES_WRITE]),
    ],
);

pub(crate) fn all() -> Vec<Permission> {
    vec![NOTES_READ, NOTES_WRITE]
}
