//! The tenant of a request.
//!
//! 1. `single` mode: always the default tenant; ignores the domain and header; runs no extra query.
//! 2. With a credential (`Authorization`): the tenant is taken **from the credential itself** (the `auth`
//!    authenticator sets [`Principal::in_tenant`]).
//! 3. Header `Autoxide-Tenant: <slug | id>`: platform-tenant staff with the permission
//!    `kernel.tenants.operate` can enter that tenant ([`Principal::operator_from`]); a credential of one
//!    tenant that points at another tenant, or at a tenant that does not exist → `tenant_mismatch` (the same
//!    answer: a credential tells nothing more about which tenants exist than a public route does; only
//!    platform staff with `kernel.tenants.read` get `tenant_not_found`);
//!    with no credential → selects the tenant for public routes (none → `tenant_not_found`).
//! 4. A verified domain (`Host`) of a tenant → that tenant; different from the credential's tenant →
//!    `tenant_mismatch`.
//! 5. Cannot be determined → a handler that needs [`TenantContext`] gets `tenant_required`.
//!
//! The resolved tenant: suspended / maintenance → error ([`ensure_serving`]); read-only while the request
//! writes (not `GET` / `HEAD` / `OPTIONS`, route not marked `AllowedWhileReadOnly`) → `tenant_read_only`
//! ([`ensure_writable`]). One place checks both flags for every handler that touches tenant data.
//!
//! The authentication result is kept in the request's extensions: a handler that takes both `Principal` and
//! `TenantContext` authenticates only once.

use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{Extensions, HeaderMap, header};
use uuid::Uuid;

use super::{
    DatabaseRegistry, TenancyMode, TenantContext, ensure_serving, ensure_writable, errors,
};
use crate::access::{Authenticator, Principal};
use crate::error::Error;

/// Header that selects the tenant: `Autoxide-Tenant: <slug | id>`.
pub const TENANT_HEADER: &str = "autoxide-tenant";

/// Permission for platform staff to enter another tenant with the header (declared in the `kernel` module).
pub(crate) const OPERATE: &str = "kernel.tenants.operate";

/// Permission to read the list of tenants (declared in the `kernel` module): its holders may learn that a tenant
/// named in the header does not exist.
const READ: &str = "kernel.tenants.read";

/// The tenant the request targets, read from the domain and header, with nothing checked yet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TenantHint {
    host: Option<String>,
    tenant: Option<String>,
    /// Address of the caller (behind trusted proxies, the forwarded one); `None` outside HTTP.
    client: Option<std::net::IpAddr>,
}

impl TenantHint {
    /// No hint (CLI command, job, test).
    pub fn none() -> Self {
        TenantHint::default()
    }

    /// A hint from the domain `host` (no port) and the value of the `Autoxide-Tenant` header.
    pub fn new(host: Option<String>, tenant: Option<String>) -> Self {
        TenantHint {
            host: host.map(|host| normalize_host(&host)).filter(|host| !host.is_empty()),
            tenant: tenant
                .map(|tenant| tenant.trim().to_owned())
                .filter(|tenant| !tenant.is_empty()),
            client: None,
        }
    }

    /// The same hint, from the caller's address `client` (conditions by network on a role).
    #[must_use]
    pub fn with_client(mut self, client: Option<std::net::IpAddr>) -> Self {
        self.client = client;
        self
    }

    /// Address of the caller; `None` when unknown (not over HTTP).
    pub fn client(&self) -> Option<std::net::IpAddr> {
        self.client
    }

    /// A hint from the request's `Host` and `Autoxide-Tenant` headers.
    fn from_headers(headers: &HeaderMap) -> Self {
        let text =
            |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).map(str::to_owned);
        TenantHint::new(text(header::HOST.as_str()), text(TENANT_HEADER))
    }

    /// The request's hint: the domain a trusted proxy forwards (`X-Forwarded-Host`, layer
    /// `client::attach`) or the `Host` header, and the `Autoxide-Tenant` header.
    pub(crate) fn of_request(headers: &HeaderMap, extensions: &Extensions) -> Self {
        let client = extensions.get::<crate::http::ClientIp>().and_then(|ip| ip.0);
        let hint = match extensions.get::<crate::http::ForwardedHost>() {
            Some(forwarded) => {
                let tenant = headers.get(TENANT_HEADER).and_then(|value| value.to_str().ok());
                TenantHint::new(Some(forwarded.0.clone()), tenant.map(str::to_owned))
            }
            None => TenantHint::from_headers(headers),
        };
        hint.with_client(client)
    }

    /// Domain (lowercase, no port, no trailing dot).
    pub fn host(&self) -> Option<&str> {
        self.host.as_deref()
    }

    /// Value of the `Autoxide-Tenant` header: the tenant's slug or ID.
    pub fn tenant(&self) -> Option<&str> {
        self.tenant.as_deref()
    }
}

/// The tenant whose budget a request uses — the rate limit per tenant and the `kernel.api_requests` quota.
/// Built only from an authenticated caller ([`SignedInTenant::of`]), never from [`TenantHint`]: a request
/// without a credential that names a tenant (`Autoxide-Tenant`, `Host`) can neither drain that tenant's budget
/// nor be refused because that tenant is at its limit. The quota functions take this type, so a tenant read from a hint cannot be
/// passed to them by mistake. It guards against mistakes only, not against hostile code: anyone can build a
/// `Principal` (tests do), so build this from the request's authenticated caller, never from a hand-made one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SignedInTenant(super::TenantId);

impl SignedInTenant {
    /// The tenant `principal` acts in; `None` for platform staff
    /// operating in another tenant and for support access, which never use the tenant's budget (so support
    /// can help a tenant that is at its limit).
    pub fn of(principal: &Principal) -> Option<Self> {
        if principal.operator_from().is_some()
            || matches!(principal.access(), crate::access::AccessPath::Support(_))
        {
            return None;
        }
        Some(SignedInTenant(principal.tenant_id()))
    }

    /// The tenant's id.
    pub fn id(self) -> super::TenantId {
        self.0
    }
}

/// `Shop.Example.:8443` → `shop.example`.
fn normalize_host(host: &str) -> String {
    let host = host.trim();
    // IPv6 trong ngoặc vuông: giữ nguyên phần trong ngoặc.
    let without_port = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or_default()
    } else {
        host.rsplit_once(':').map_or(host, |(name, port)| {
            if port.chars().all(|c| c.is_ascii_digit()) { name } else { host }
        })
    };
    without_port.trim_end_matches('.').to_ascii_lowercase()
}

/// The authenticated caller, kept in extensions so authentication does not run twice.
#[derive(Clone)]
pub(crate) struct Authenticated(pub(crate) Principal);

/// The failure of authenticating this request, kept so the layers and the handler do not authenticate (and count
/// against the API key's limit) again.
#[derive(Clone)]
pub(crate) struct AuthenticationFailed(Arc<Error>);

/// Authenticates the request of `parts` again, ignoring the result kept from before — an open event stream
/// re-checking its caller (token revoked, account locked, roles or membership conditions changed).
pub(crate) async fn authenticate_again(parts: &Parts) -> Result<Principal, Error> {
    use axum::extract::FromRequestParts as _;
    let mut parts = parts.clone();
    parts.extensions.remove::<Authenticated>();
    parts.extensions.remove::<AuthenticationFailed>();
    Principal::from_request_parts(&mut parts, &()).await
}

/// Authenticates the request with `authenticator` then checks the tenant (`multi` mode). The result, success or
/// failure, is kept in the request's extensions.
pub(crate) async fn authenticate(
    authenticator: &Arc<dyn Authenticator>,
    parts: &mut Parts,
) -> Result<Principal, Error> {
    if let Some(Authenticated(principal)) = parts.extensions.get::<Authenticated>() {
        return Ok(principal.clone());
    }
    if let Some(AuthenticationFailed(error)) = parts.extensions.get::<AuthenticationFailed>() {
        return Err(error.replay());
    }
    match authenticate_once(authenticator, parts).await {
        Ok(principal) => Ok(principal),
        Err(error) => {
            parts.extensions.insert(AuthenticationFailed(Arc::new(error.replay())));
            Err(error)
        }
    }
}

async fn authenticate_once(
    authenticator: &Arc<dyn Authenticator>,
    parts: &mut Parts,
) -> Result<Principal, Error> {
    let hint = TenantHint::of_request(&parts.headers, &parts.extensions);
    let authorization =
        parts.headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());
    let principal = authenticator.authenticate(authorization, &hint).await?;
    // API key giới hạn dải IP: kiểm ở một chỗ cho mọi endpoint REST và MCP.
    let client = parts.extensions.get::<crate::http::ClientIp>().and_then(|ip| ip.0);
    principal.admits(client)?;
    // Token OAuth chỉ dùng được ở đúng resource nó được cấp (RFC 8707).
    crate::http::admit_audience(parts, &principal)?;
    let principal = match parts.extensions.get::<DatabaseRegistry>() {
        Some(registry) if registry.mode() == TenancyMode::Multi => {
            check(registry, authenticator.as_ref(), principal, &hint).await?
        }
        _ => principal,
    };
    ensure_origin(&parts.extensions, principal.tenant_id())?;
    parts.extensions.insert(Authenticated(principal.clone()));
    if let Some(slot) = parts.extensions.get::<crate::ops::request_log::CallerSlot>() {
        slot.note_principal(&principal);
    }
    crate::http::RequestSpan::note_tenant(&parts.extensions, principal.tenant_id());
    Ok(principal)
}

/// The credential's tenant matching the domain / header; platform staff entering another tenant.
async fn check(
    registry: &DatabaseRegistry,
    authenticator: &dyn Authenticator,
    principal: Principal,
    hint: &TenantHint,
) -> Result<Principal, Error> {
    if let Some(raw) = hint.tenant() {
        let home = registry.tenant(principal.tenant_id()).await?;
        // Header nêu chính khách của credential (client thường gửi kèm mọi request): không tra thêm.
        if raw == home.slug() || raw.parse::<Uuid>().ok() == Some(home.id().as_uuid()) {
            return Ok(principal);
        }
        // Khách không có, khách không mở được và khách người gọi không vào được trả CÙNG lỗi `tenant_mismatch`:
        // credential không cho biết thêm gì về khách nào tồn tại hay tình trạng của nó. Chỉ nhân sự nền tảng xem được
        // sổ khách (`kernel.tenants.read`) mới nghe lỗi thật (`tenant_not_found`…).
        let sees_registry = home.is_platform() && principal.allows(READ);
        // Tra ID luôn đọc thẳng database (không cache): khách có và khách không có cùng tốn câu này. Dựng ngữ cảnh
        // khách có thật (`registry.tenant`) có thể tốn thêm câu khi cache trượt — chấp nhận, xem DECISIONS.
        let found = match target_id(registry, raw).await? {
            Some(id) => registry.tenant(id).await,
            None => Err(errors::tenant_not_found(raw)),
        };
        let target = match found {
            Ok(target) => target,
            Err(error) if sees_registry => return Err(error),
            Err(_) => {
                // Vẫn chạy bước tra đường vào (lần cấp hỗ trợ) như với khách có thật, trên một khách không thể tồn
                // tại (ID mới sinh, nên không có lần cấp nào trỏ tới nó): số lần gọi `enter` như nhau.
                // Kết quả bỏ đi, nhưng lỗi thì trả ra như nhánh khách có thật: khi người gọi không có lần cấp nào
                // trỏ tới khách đích, lỗi của `enter` chỉ đến từ database nhà / nền tảng (hợp đồng ở doc của
                // `Authenticator::enter`), nên hai nhánh lỗi giống nhau, không dò được khách.
                let probe = TenantContext::new(
                    super::TenantId::from_uuid(Uuid::now_v7()),
                    "",
                    "",
                    super::TenantStatus::Active,
                    home.database().clone(),
                );
                authenticator.enter(&principal, &probe, hint).await?;
                return Err(errors::tenant_mismatch());
            }
        };
        // Đường vào do module xác thực quyết (lần cấp hỗ trợ).
        if let Some(entered) = authenticator.enter(&principal, &target, hint).await? {
            tracing::info!(
                user_id = %principal.user_id(),
                tenant_id = %target.id(),
                access = entered.access().as_str(),
                "tenancy entered"
            );
            return Ok(entered);
        }
        if !authenticator.decides_entry() && home.is_platform() && principal.allows(OPERATE) {
            tracing::info!(
                user_id = %principal.user_id(),
                tenant_id = %target.id(),
                "tenancy entered"
            );
            return Ok(principal.operating(target.id()));
        }
        return Err(errors::tenant_mismatch());
    }
    if let Some(host) = hint.host()
        && let Some(owner) = registry.tenant_by_domain(host).await?
        && owner.id() != principal.tenant_id()
    {
        return Err(errors::tenant_mismatch());
    }
    Ok(principal)
}

/// Id of the tenant named by header value `raw` (ID or slug), read from the control database every time (never
/// from the cache): an existing and a missing tenant cost the same one query.
async fn target_id(
    registry: &DatabaseRegistry,
    raw: &str,
) -> Result<Option<super::TenantId>, Error> {
    use sea_orm::ConnectionTrait as _;
    use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
    let column = |name: &str| Expr::col((Alias::new("kernel_tenants"), Alias::new(name)));
    let condition = match raw.parse::<Uuid>() {
        Ok(id) => column("id").eq(id),
        Err(_) => column("slug").eq(raw),
    };
    let select = Query::select()
        .column((Alias::new("kernel_tenants"), Alias::new("id")))
        .from(Alias::new("kernel_tenants"))
        .and_where(condition)
        .to_owned();
    let row = registry.control().read().query_one(&select).await?;
    match row {
        Some(row) => Ok(Some(super::TenantId::from_uuid(row.try_get::<Uuid>("", "id")?))),
        None => Ok(None),
    }
}

/// The tenant by header value: ID (UUID) or slug.
async fn lookup(registry: &DatabaseRegistry, raw: &str) -> Result<TenantContext, Error> {
    match raw.parse::<Uuid>() {
        Ok(id) => registry.tenant(super::TenantId::from_uuid(id)).await,
        Err(_) => registry.tenant_by_slug(raw).await,
    }
}

/// The request's tenant (see the top of the file). `single` mode: the default tenant, no query.
pub(crate) async fn tenant(parts: &mut Parts) -> Result<TenantContext, Error> {
    if let Some(tenant) = parts.extensions.get::<TenantContext>() {
        return Ok(tenant.clone());
    }
    let tenant = resolve_tenant(parts).await?;
    if let Some(slot) = parts.extensions.get::<crate::ops::request_log::CallerSlot>() {
        slot.note_tenant(&tenant);
    }
    crate::http::RequestSpan::note_tenant(&parts.extensions, tenant.id());
    Ok(tenant)
}

async fn resolve_tenant(parts: &mut Parts) -> Result<TenantContext, Error> {
    let registry = parts.extensions.get::<DatabaseRegistry>().cloned().ok_or_else(|| {
        Error::internal(
            "an endpoint needs the tenant of the request, but no tenancy registry is set",
        )
    })?;
    if registry.mode() == TenancyMode::Single {
        let tenant = registry.default_tenant().counting();
        parts.extensions.insert(tenant.clone());
        return Ok(tenant);
    }
    let tenant = if parts.headers.contains_key(header::AUTHORIZATION) {
        let authenticator =
            parts.extensions.get::<Arc<dyn Authenticator>>().cloned().ok_or_else(|| {
                Error::internal(
                    "no module provides `dyn Authenticator`; register the `auth` module",
                )
            })?;
        let principal = authenticate(&authenticator, parts).await?;
        registry.tenant(principal.tenant_id()).await?
    } else {
        unverified_tenant(&registry, parts).await?
    };
    let tenant = bind_origin(&parts.extensions, tenant)?.counting();
    ensure_serving(&tenant)?;
    ensure_writable(&tenant, &parts.method, &parts.extensions)?;
    parts.extensions.insert(Admitted(tenant.id()));
    parts.extensions.insert(tenant.clone());
    Ok(tenant)
}

/// The tenant a request was admitted to before its body was read (`multi` mode), for [`after_body`].
#[derive(Clone, Copy)]
struct Admitted(super::TenantId);

/// Makes [`after_body`] look at `tenant` instead of the tenant of the request: an endpoint whose tenant comes from a token
/// (a link) works on that one, whatever tenant the request names, if any.
pub(crate) fn admit_to(extensions: &mut Extensions, tenant: &TenantContext) {
    extensions.insert(Admitted(tenant.id()));
}

/// Opens the tenant of the request once more, after its body was read, and checks it like [`tenant`] did: it may have been
/// suspended, made read-only or erased while the server waited for the body, and nothing may be written for it then.
/// `None`: the request was not admitted to a tenant before (or `single` mode, whose tenant never changes).
///
/// Everything that reads a body to the end calls it before going on: the body extractors, and the layers that read the
/// body themselves.
//
// Extractor của khách chạy TRƯỚC extractor của thân (axum: thân đọc sau cùng), nên handler giữ `TenantContext` từ trước
// lúc chờ mạng. Mở lại lấy từ bản nhớ của sổ khách (đổi khách trên máy này thì bản nhớ bị bỏ ngay): không thêm truy vấn.
pub(crate) async fn after_body(
    method: &axum::http::Method,
    extensions: &Extensions,
) -> Result<Option<TenantContext>, Error> {
    let (Some(Admitted(id)), Some(registry)) =
        (extensions.get::<Admitted>().copied(), extensions.get::<DatabaseRegistry>())
    else {
        return Ok(None);
    };
    let tenant = bind_origin(extensions, registry.tenant(id).await?)?.counting();
    ensure_serving(&tenant)?;
    ensure_writable(&tenant, method, extensions)?;
    Ok(Some(tenant))
}

/// A request from the web origin of tenant `owner`'s verified domain (CORS, `http::cors`) may only act as
/// `owner`: a page on tenant A's domain cannot call the API as tenant B. Checked before any handler runs, so
/// a refused request has no effect. Origins of `AUTOXIDE_HTTP_CORS_ORIGINS` are not bound to a tenant.
fn ensure_origin(extensions: &Extensions, tenant: super::TenantId) -> Result<(), Error> {
    match extensions.get::<crate::http::OriginGrant>() {
        Some(crate::http::OriginGrant::Tenant(owner)) if *owner != tenant => {
            Err(errors::tenant_origin_mismatch())
        }
        _ => Ok(()),
    }
}

/// Like [`ensure_origin`] for a resolved tenant; when the request comes from that tenant's own page the tenant
/// is marked so (`TenantContext::reached_from_page`): `resolve_link_token` then refuses a token of another
/// tenant, so a page on tenant A's domain cannot redeem tenant B's refresh token or email link.
fn bind_origin(extensions: &Extensions, tenant: TenantContext) -> Result<TenantContext, Error> {
    ensure_origin(extensions, tenant.id())?;
    Ok(match extensions.get::<crate::http::OriginGrant>() {
        Some(crate::http::OriginGrant::Tenant(_)) => tenant.reached_from_page(),
        _ => tenant,
    })
}

/// The tenant a request that is not signed in names, by the `autoxide-tenant` header / domain / page origin:
/// **not verified** — anyone can send any header. Good for choosing whose public data a public route shows;
/// never for a budget, quota or policy that protects the tenant (those take [`SignedInTenant`]).
async fn unverified_tenant(
    registry: &DatabaseRegistry,
    parts: &Parts,
) -> Result<TenantContext, Error> {
    let hint = TenantHint::of_request(&parts.headers, &parts.extensions);
    match (hint.tenant(), hint.host()) {
        (Some(target), _) => lookup(registry, target).await,
        (None, host) => {
            if let Some(host) = host
                && let Some(tenant) = registry.tenant_by_domain(host).await?
            {
                return Ok(tenant);
            }
            // Không header, `Host` không thuộc khách nào (thường là `api.<nền tảng>`) nhưng đến từ trang trên tên
            // miền của khách A: khách là A. Nhờ vậy endpoint lấy khách từ token trong thân (`OptionalTenant` +
            // `resolve_link_token`, vd `/auth/refresh`) cũng gắn với A.
            match parts.extensions.get::<crate::http::OriginGrant>() {
                Some(crate::http::OriginGrant::Tenant(owner)) => registry.tenant(*owner).await,
                _ => Err(errors::tenant_required()),
            }
        }
    }
}

/// The request's tenant for an endpoint that accepts a token that carries the tenant itself
/// (`OptionalTenant`): like [`tenant`], but an invalid credential in `Authorization` (e.g. an expired
/// access token that the client still sends along when calling `/refresh`) is ignored and the tenant is
/// chosen by header / domain. If the tenant cannot be determined: `tenant_required`.
pub(crate) async fn tenant_ignoring_bad_credential(
    parts: &mut Parts,
) -> Result<TenantContext, Error> {
    match tenant(parts).await {
        Err(error) if error.kind() == crate::error::ErrorKind::Unauthenticated => {
            let registry = parts.extensions.get::<DatabaseRegistry>().cloned().ok_or_else(|| {
                Error::internal(
                    "an endpoint needs the tenant of the request, but no tenancy registry is set",
                )
            })?;
            let tenant = unverified_tenant(&registry, parts).await?;
            let tenant = bind_origin(&parts.extensions, tenant)?.counting();
            ensure_serving(&tenant)?;
            ensure_writable(&tenant, &parts.method, &parts.extensions)?;
            parts.extensions.insert(Admitted(tenant.id()));
            Ok(tenant)
        }
        other => other,
    }
}

// Handler viết `tenant: TenantContext` thì axum giải khách của request trước khi chạy handler.
impl<S: Send + Sync> FromRequestParts<S> for TenantContext {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        // `Box::pin`: như extractor `Principal` — future của handler không phình theo.
        Box::pin(tenant(parts)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_mien_bo_cong_chu_hoa_dau_cham() {
        assert_eq!(normalize_host("Shop.Example.:8443"), "shop.example");
        assert_eq!(normalize_host("shop.example"), "shop.example");
        assert_eq!(normalize_host("[::1]:8080"), "::1");
        let hint = TenantHint::new(Some(" ".to_owned()), Some(" acme ".to_owned()));
        assert_eq!((hint.host(), hint.tenant()), (None, Some("acme")));
        assert_eq!(OPERATE, crate::builtin::TENANTS_OPERATE.name());
        assert_eq!(READ, crate::tenancy::TENANTS_READ.name());
    }

    // Đếm số lần được gọi; luôn từ chối.
    struct Refuses(std::sync::atomic::AtomicUsize);

    #[async_trait::async_trait]
    impl Authenticator for Refuses {
        async fn authenticate(&self, _: Option<&str>, _: &TenantHint) -> Result<Principal, Error> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err(Error::unauthenticated("wrong", "The token is wrong."))
        }
    }

    // Xác thực thất bại được nhớ trong request: lớp và handler gọi lại không xác thực lần nữa (không đếm lại vào
    // giới hạn theo API key), và nhận cùng lỗi.
    #[tokio::test]
    async fn xac_thuc_that_bai_duoc_nho_trong_request() {
        let refuses = Arc::new(Refuses(std::sync::atomic::AtomicUsize::new(0)));
        let authenticator: Arc<dyn Authenticator> = refuses.clone();
        let (mut parts, ()) = axum::http::Request::get("/")
            .header(header::AUTHORIZATION, "Bearer x")
            .body(())
            .unwrap()
            .into_parts();
        for _ in 0..3 {
            let error = authenticate(&authenticator, &mut parts).await.err();
            assert_eq!(error.map(|error| error.code().to_owned()).as_deref(), Some("wrong"));
        }
        assert_eq!(refuses.0.load(std::sync::atomic::Ordering::Relaxed), 1);
    }
}
