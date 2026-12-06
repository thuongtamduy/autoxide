//! What a call the server makes to its own routes, inside one request, keeps of that request: a GraphQL field and a
//! write of an offline sync batch each run like a REST request of their own.

use std::sync::Arc;

use axum::http::Extensions;

/// The extensions of the outer request an inner call keeps — an ALLOW LIST of what the outer layers attach and the
/// REST handlers need: database registry, authenticator, client address, host, origin decision, OAuth resources,
/// sandbox slot, connection. The authentication result, the resolved tenant, the matched path and the marks of the
/// layers that counted the outer request do not travel: each inner call authenticates and resolves its tenant again,
/// and the limits per address, per API key and per tenant count it as one request.
pub(crate) fn kept_extensions(from: &Extensions) -> Extensions {
    let mut kept = Extensions::new();
    copy::<crate::tenancy::DatabaseRegistry>(from, &mut kept);
    copy::<Arc<dyn crate::access::Authenticator>>(from, &mut kept);
    copy::<super::ClientIp>(from, &mut kept);
    copy::<super::ForwardedHost>(from, &mut kept);
    copy::<super::OriginGrant>(from, &mut kept);
    copy::<super::OAuthResources>(from, &mut kept);
    copy::<crate::tenancy::sandbox::headers::SandboxSlot>(from, &mut kept);
    copy::<axum::extract::ConnectInfo<std::net::SocketAddr>>(from, &mut kept);
    // Lệnh bên trong một lệnh đã giữ chỗ chạy tách ra (lô đồng bộ có `Idempotency-Key`): không lấy thêm chỗ.
    copy::<super::detached::SlotHeld>(from, &mut kept);
    kept
}

fn copy<T: Clone + Send + Sync + 'static>(from: &Extensions, to: &mut Extensions) {
    if let Some(value) = from.get::<T>() {
        to.insert(value.clone());
    }
}
