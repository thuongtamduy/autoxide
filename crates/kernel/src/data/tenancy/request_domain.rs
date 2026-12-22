//! The tenant's own domain a request came through ([`RequestDomain`]), for modules whose public pages differ per
//! branch (one site per store).

use axum::extract::FromRequestParts;
use axum::http::request::Parts;

use super::{DatabaseRegistry, OrgId, TenantHint};
use crate::error::Error;

/// The verified domain of the request's tenant that the request came through, and the organization unit the domain
/// is attached to (`PATCH /api/v1/kernel/domains/{id}`). A handler gets it by declaring `domain: RequestDomain`,
/// next to `tenant: TenantContext`; it works on `public` routes.
///
/// Empty (both methods answer `None`) when the request came through the server's common address, through a domain of
/// another tenant (the `Autoxide-Tenant` header or a platform operator chose this one), or when the server runs in
/// `single` tenancy mode, where own domains have no effect. The domain is the one of the address the request was
/// sent to (`Host`, or what a trusted proxy forwards), never the page it was sent from (`Origin`).
///
/// Fails like [`TenantContext`](super::TenantContext) when the tenant of the request cannot be told
/// (`tenant_required`, a bad credential…).
///
/// It says which site the caller is looking at, **not** what they may do: anyone can send any `Host`. Use it to
/// choose which public data to show; keep checking permissions with
/// [`Principal`](crate::access::Principal). A change to a domain reaches every server within
/// `AUTOXIDE_TENANCY_CACHE_SECONDS`.
///
/// ```
/// use autoxide_kernel::error::Error;
/// use autoxide_kernel::http::NoContent;
/// use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
///
/// async fn storefront(tenant: TenantContext, domain: RequestDomain) -> Result<NoContent, Error> {
///     match domain.org() {
///         Some(store) => tracing::debug!(tenant = %tenant.id(), %store, "the site of one store"),
///         None => tracing::debug!(tenant = %tenant.id(), "the site of the whole tenant"),
///     }
///     Ok(NoContent)
/// }
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestDomain(Option<Own>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Own {
    name: String,
    org: Option<OrgId>,
}

impl RequestDomain {
    /// The domain, in lower case without port (`shop.example`); `None`: the request did not come through a domain of
    /// its tenant.
    pub fn name(&self) -> Option<&str> {
        self.0.as_ref().map(|own| own.name.as_str())
    }

    /// The organization unit the domain is attached to; `None`: it belongs to the tenant as a whole, or there is no
    /// domain ([`name`](Self::name) tells which). It may be the root unit (all of the tenant),
    /// and may have been suspended or archived since.
    pub fn org(&self) -> Option<OrgId> {
        self.0.as_ref().and_then(|own| own.org)
    }
}

impl<S: Send + Sync> FromRequestParts<S> for RequestDomain {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        // Giải khách trước (đã giải thì lấy lại, không truy vấn): tên miền chỉ có nghĩa khi thuộc đúng khách đó.
        let tenant = Box::pin(super::request::tenant(parts)).await?;
        let Some(registry) = parts.extensions.get::<DatabaseRegistry>() else {
            return Ok(RequestDomain::default());
        };
        let hint = TenantHint::of_request(&parts.headers, &parts.extensions);
        let Some(host) = hint.host() else {
            return Ok(RequestDomain::default());
        };
        // Chủ và nút đọc từ CÙNG một dòng của ảnh chụp, rồi so với khách của request: khách chọn bằng header, hay tên
        // miền vừa đổi chủ giữa hai lần tra, không bao giờ nhận nút của khách khác.
        let own = registry.domain_owner(host).await?.filter(|owner| owner.tenant == tenant.id());
        Ok(RequestDomain(own.map(|owner| Own { name: host.to_owned(), org: owner.org })))
    }
}
