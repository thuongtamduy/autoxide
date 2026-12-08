//! Permission của module `media`.

// Theo nút (bước 34): người của một cửa hàng / người bán chỉ thấy và sửa media của nhánh
// mình; độ sâu `own` = media mình tải lên.
use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const MEDIA_READ: ScopedPermission = ScopedPermission::new(
    "media.read",
    "See the media library: every item (private ones too), folders and the trash.",
);
pub(crate) const MEDIA_WRITE: ScopedPermission = ScopedPermission::new(
    "media.write",
    "Upload, edit, replace, move, publish and trash media items; manage folders. Includes seeing \
     any item it changes (a writer can make a private item public), so give it only to people \
     who may also read the library.",
);
pub(crate) const MEDIA_PURGE: ScopedPermission =
    ScopedPermission::new("media.purge", "Delete media items in the trash for good.")
        .with_risk(Risk::Destructive);

pub(crate) fn all() -> Vec<Permission> {
    vec![MEDIA_READ.permission(), MEDIA_WRITE.permission(), MEDIA_PURGE.permission()]
}
