//! Permission của module `invoices`, theo phạm vi nút.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const READ: ScopedPermission = ScopedPermission::new(
    "invoices.read",
    "See the documents, series and mandates of the units in your scope.",
);

pub(crate) const WRITE: ScopedPermission = ScopedPermission::new(
    "invoices.write",
    "Write, change and delete draft documents for the units in your scope.",
);

pub(crate) const ISSUE: ScopedPermission = ScopedPermission::new(
    "invoices.issue",
    "Issue documents (gives them their number and sends e-invoices) for the units in your scope.",
)
.with_risk(Risk::Money);

pub(crate) const CORRECT: ScopedPermission = ScopedPermission::new(
    "invoices.correct",
    "Cancel, adjust and replace issued documents of the units in your scope.",
)
.with_risk(Risk::Money);

pub(crate) const SERIES_MANAGE: ScopedPermission = ScopedPermission::new(
    "invoices.series_manage",
    "Create and retire document series (symbols) for the units in your scope.",
);

pub(crate) const MANDATES_MANAGE: ScopedPermission = ScopedPermission::new(
    "invoices.mandates_manage",
    "Record and revoke mandates to issue invoices on behalf of sellers in your scope.",
)
.with_risk(Risk::Money);

pub(crate) const TEMPLATES_MANAGE: ScopedPermission = ScopedPermission::new(
    "invoices.templates_manage",
    "Write and change the print templates of documents for the units in your scope.",
);

pub(crate) const EXPORT: Permission = Permission::new(
    "invoices.export",
    "Export the general journal and documents of a period for accounting software.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const ARCHIVE: Permission = Permission::new(
    "invoices.archive",
    "Make an archive copy of the tenant's accounting records (journal and documents).",
)
.with_risk(Risk::SensitiveData);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        READ.permission(),
        WRITE.permission(),
        ISSUE.permission(),
        CORRECT.permission(),
        SERIES_MANAGE.permission(),
        MANDATES_MANAGE.permission(),
        TEMPLATES_MANAGE.permission(),
        EXPORT,
        ARCHIVE,
    ]
}
