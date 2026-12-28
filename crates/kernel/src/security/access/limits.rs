//! Limits on what a caller who entered another tenant may do: read-only access, and access kept from the
//! tenant (a request of a competent authority whose document forbids telling it).

use std::collections::BTreeSet;

use uuid::Uuid;

use super::{PermissionCatalog, Principal, Risk};

/// Reason of `permission_denied`: the caller entered under a read-only grant (platform staff).
const READ_ONLY: &str = "read_only";

/// On a request to a route marked with `Routes::reads_only`: it changes nothing although its method says it may.
//
// Chỉ lớp `http::route_marks` gắn, theo bảng route module khai: client không gửi được phần mở rộng của request.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReadsOnly;

impl Principal {
    /// Keeps only the permissions of risk `read` in `catalog` (platform staff entering a tenant under a read-only
    /// support grant): any other permission is refused with `permission_denied` and the reason `read_only`.
    //
    // Chỉ `risk = read`, bỏ cả `sensitive_data`: xem dữ liệu cá nhân cần khách đồng ý rõ hơn một lần cấp chỉ đọc.
    #[must_use]
    #[autoxide_macros::unstable_pub]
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

    /// Whether the caller has read-only access (`read_only`).
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// 403 `read_only_access` when the caller has read-only access and the request is a change: any method but a reading
    /// one, unless the route declares that it changes nothing ([`ReadsOnly`]).
    pub(super) fn ensure_may_send(
        &self,
        request: &axum::http::request::Parts,
    ) -> Result<(), crate::error::Error> {
        if request.extensions.get::<ReadsOnly>().is_some() {
            return Ok(());
        }
        self.ensure_may_write(&request.method)
    }

    /// 403 `read_only_access` for a change (any method but `GET`, `HEAD`, `OPTIONS`) by a caller with read-only
    /// access: also endpoints that need only a permission to view (a note on a record, a saved view) refuse it.
    //
    // Gọi ở extractor `Principal`, không ở `authenticate`: GraphQL gửi truy vấn bằng POST rồi chạy từng handler bên
    // trong theo method của chính nó, nên chỉ method của handler mới nói đúng là đọc hay ghi.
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
//
// Mã chung của kernel, không riêng của `auth`: lần cấp hỗ trợ phạm vi `read` và phiên "xem như" cùng dùng.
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

impl Principal {
    /// "View as": `viewer` sees what this caller sees, never acts — every change is refused
    /// (`read_only_access`), the request log and events name `viewer` as the person.
    #[must_use]
    pub fn viewed_by(mut self, viewer: Uuid) -> Self {
        self.read_only = true;
        self.viewer = Some(viewer);
        self
    }

    /// The person looking through this caller's eyes ([`viewed_by`](Self::viewed_by)).
    pub fn viewer(&self) -> Option<Uuid> {
        self.viewer
    }

    /// Whether someone is viewing as this caller ([`viewed_by`](Self::viewed_by)). Services skip writes that only
    /// follow from a person looking (marking as read, last seen, presence): the viewer must leave no trace in the
    /// viewed person's data. Requests that change data are already refused (`read_only_access`).
    pub fn is_viewing(&self) -> bool {
        self.viewer.is_some()
    }

    /// Names the "view as" session of this request: the request log records it (`view_session_id`) and the response
    /// carries `Autoxide-View-As: <session>`. Has effect only together with [`viewed_by`](Self::viewed_by).
    #[must_use]
    pub fn in_view_session(mut self, session: Uuid) -> Self {
        self.view_session = Some(session);
        self
    }

    /// The "view as" session ([`in_view_session`](Self::in_view_session)); `None` when nobody is viewing.
    pub fn view_session(&self) -> Option<Uuid> {
        self.view_session.filter(|_| self.viewer.is_some())
    }
}
