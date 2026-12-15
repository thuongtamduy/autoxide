//! Permission của module `files`.

use autoxide_kernel::access::{Permission, Risk};

pub(crate) const FILES_UPLOAD: Permission = Permission::new(
    "files.upload",
    "Upload files, and see, download and delete the files you uploaded.",
);

pub(crate) const FILES_MANAGE: Permission =
    Permission::new("files.manage", "See, download and delete the files of every user.")
        .with_risk(Risk::SensitiveData);

pub(crate) const FILES_SHARE: Permission = Permission::new(
    "files.share",
    "Create public download links to the files you may see (your own; with `files.manage`, anyone's), with an \
     end date; a link with no end date also needs `files.share_permanent`.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const FILES_SHARE_PERMANENT: Permission = Permission::new(
    "files.share_permanent",
    "Create public download links with no end date (profile pictures, product images) to the files you may share; \
     also needs `files.share`. Such a link works until it is revoked.",
)
.with_risk(Risk::SensitiveData);

pub(crate) fn all() -> Vec<Permission> {
    vec![FILES_UPLOAD, FILES_MANAGE, FILES_SHARE, FILES_SHARE_PERMANENT]
}
