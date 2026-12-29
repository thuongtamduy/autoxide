//! What a call the server makes to its own routes, inside one request, keeps of that request: each
//! write of an offline sync batch runs like a REST request of its own.

use std::sync::Arc;

use axum::http::Extensions;

/// The extensions of the outer request an inner call keeps — an ALLOW LIST of what the outer layers attach and the
/// REST handlers need: database registry, authenticator, client address, host, origin decision, OAuth resources,
/// sandbox slot, connection. The authentication result, the resolved tenant and the matched path do not travel: each inner call authenticates and resolves its tenant again,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{ClientIp, ForwardedHost, OAuthResources, OriginGrant};
    use crate::tenancy::sandbox::headers::SandboxSlot;

    // Mỗi thứ lớp ngoài gắn mà lời gọi bên trong cần: mất một cái thì lệnh trong lô đồng bộ tra sai khách (host sau
    // proxy), mất quyết định về origin, không báo sandbox hay tự chờ chỗ chính lô đang giữ.
    #[test]
    fn giu_phan_cua_lop_ngoai_va_bo_thu_khong_khai() {
        #[derive(Clone)]
        struct Unlisted;

        let mut outer = Extensions::new();
        let address = std::net::SocketAddr::from(([192, 0, 2, 7], 4711));
        outer.insert(ForwardedHost("shop.example".to_owned()));
        outer.insert(OriginGrant::Listed);
        outer.insert(OAuthResources(Arc::new(crate::http::oauth::ProtectedResources::new(
            None,
            None,
            Vec::new(),
        ))));
        outer.insert(SandboxSlot::default());
        outer.insert(crate::http::detached::SlotHeld);
        outer.insert(axum::extract::ConnectInfo(address));
        outer.insert(ClientIp(Some(address.ip())));
        outer.insert(Unlisted);

        let kept = kept_extensions(&outer);

        assert_eq!(kept.get::<ForwardedHost>().unwrap().0, "shop.example");
        assert!(matches!(kept.get::<OriginGrant>(), Some(OriginGrant::Listed)));
        assert!(kept.get::<OAuthResources>().is_some());
        assert!(kept.get::<SandboxSlot>().is_some());
        assert!(kept.get::<crate::http::detached::SlotHeld>().is_some());
        let connection = kept.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>();
        assert_eq!(connection.unwrap().0, address);
        assert!(kept.get::<Unlisted>().is_none());
        assert_eq!(kept.get::<ClientIp>().unwrap().0, Some(address.ip()));
    }
}
