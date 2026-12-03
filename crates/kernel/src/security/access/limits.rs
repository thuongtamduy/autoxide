//! Limits on what a caller who entered another tenant may do (step 54): read-only access, and access kept from the
//! tenant (a request of a competent authority whose document forbids telling it).

use std::collections::BTreeSet;

use super::{PermissionCatalog, Principal, Risk};

/// Reason of `permission_denied`: the caller entered under a read-only grant (platform staff, step 54 P12).
const READ_ONLY: &str = "read_only";

impl Principal {
    /// Keeps only the permissions of risk `read` in `catalog` (platform staff entering a tenant under a read-only
    /// support grant): any other permission is refused with `permission_denied` and the reason `read_only`.
    #[must_use]
    pub fn read_only(self, catalog: &PermissionCatalog) -> Self {
        let readable: BTreeSet<&'static str> = catalog
            .iter()
            .filter(|permission| permission.risk() == Risk::Read)
            .map(|permission| permission.name)
            .collect();
        let mut principal = self.remove(|name| !readable.contains(name), READ_ONLY, catalog);
        principal.read_only = true;
        principal
    }

    /// Whether the caller has read-only access ([`read_only`](Self::read_only)).
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// 403 `read_only_access` for a change (any method but `GET`, `HEAD`, `OPTIONS`) by a caller with read-only
    /// access: also endpoints that need only a permission to view (a note on a record, a saved view) refuse it.
    pub(crate) fn ensure_may_write(
        &self,
        method: &axum::http::Method,
    ) -> Result<(), crate::error::Error> {
        use axum::http::Method;
        if !self.read_only || [Method::GET, Method::HEAD, Method::OPTIONS].contains(method) {
            return Ok(());
        }
        Err(read_only_access())
    }
}

/// 403 `read_only_access`: the caller entered with read-only access.
pub(crate) fn read_only_access() -> crate::error::Error {
    crate::error::Error::forbidden(
        "read_only_access",
        "You entered this workspace with read-only access; changes are refused. Ask for access \
         that allows changes if you need to make one.",
    )
}

impl Principal {
    /// Marks access kept from the tenant: the tenant's request log does not record the caller's requests.
    #[must_use]
    pub fn concealed(mut self) -> Self {
        self.concealed = true;
        self
    }

    /// Whether the caller's access is kept from the tenant ([`concealed`](Self::concealed)).
    pub fn is_concealed(&self) -> bool {
        self.concealed
    }
}
