//! A token in a link of a mail (unsubscribe, confirm an address…) that carries its tenant: one way for every module.
//!
//! The recipient opens the link from a mailbox: the request may arrive at the main domain, without an
//! `Autoxide-Tenant` header, so the request does not say which tenant it is for. A token of a tenant other than the
//! default one therefore writes the tenant ID into itself: `t<32-hex UUID>.<raw part>` ([`link_token`]). The endpoint
//! finds the tenant from the token ([`TenantDirectory::resolve_link_token`]) BEFORE it checks the raw part against
//! that tenant's data. A token of the default tenant is the raw part only: a single-tenant installation has short links.
//!
//! The tenant ID in a token is a hint, not a proof: anyone can write one. What proves the token is the raw part, checked
//! in the tenant found: look up its hash ([`crate::secret::sha256`]) in that tenant's own table, or verify a signature
//! under a key of that tenant ([`SecretKey::derive_for`](crate::secret::SecretKey::derive_for)). The raw part of one
//! tenant put behind the ID of another is looked up in the other tenant and finds nothing, like a wrong token. Expiry
//! and single use are the module's to check, too.
//!
//! After a split or a merge the tenant a token names may no longer have the data: a link meant to outlive that
//! (unsubscribe) goes through [`TenantDirectory::link_tenants`] instead.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use uuid::Uuid;

use super::directory::{CrossTenant, Kind, TenantDirectory};
use super::{DEFAULT_TENANT, DatabaseRegistry, TenantContext, TenantId, ensure_serving};
use crate::error::{Error, ErrorKind};

/// A token longer than this counts as wrong (nobody issues a token that long; nothing to look up).
pub(super) const MAX_TOKEN_LEN: usize = 200;

/// The token to put in a link for tenant `tenant`, from the raw part `raw`: the default tenant keeps `raw` as is, other
/// tenants become `t<tenant ID, 32 hex>.<raw>`.
///
/// `raw` is what the module can verify later: a random value of which it stores the hash
/// ([`crate::secret::random_token`]), or a signed one. It must contain no `.` and be at most 160 characters (base64url or
/// hex); otherwise [`TenantDirectory::resolve_link_token`] refuses the token.
pub fn link_token(tenant: &TenantContext, raw: &str) -> String {
    if tenant.id() == DEFAULT_TENANT {
        raw.to_owned()
    } else {
        format!("t{}.{raw}", tenant.id().as_uuid().simple())
    }
}

/// Splits a link's token into the tenant written in it, if any, and the raw part; `None` when its form is wrong.
///
/// Reads the text only: it opens no tenant and proves nothing. An endpoint takes the tenant from
/// [`TenantDirectory::resolve_link_token`].
pub fn split_link_token(token: &str) -> Option<(Option<TenantId>, &str)> {
    let Some((prefix, raw)) = token.split_once('.') else {
        return Some((None, token));
    };
    let hex = prefix.strip_prefix('t').filter(|hex| hex.len() == 32)?;
    let id = Uuid::try_parse(hex).ok()?;
    (!raw.is_empty() && !raw.contains('.')).then_some((Some(TenantId::from_uuid(id)), raw))
}

/// The tenant and raw part of a token in a link, for the kernel's own endpoints (webhooks of provider connectors); a
/// module goes through [`TenantDirectory::resolve_link_token`], under a declared reason.
pub(crate) async fn resolve_link_token<'t>(
    registry: &DatabaseRegistry,
    request: Option<&TenantContext>,
    token: &'t str,
) -> Result<Option<(TenantContext, &'t str)>, Error> {
    resolve(registry, request, token, |_| Ok(())).await
}

impl TenantDirectory {
    /// The tenant and raw part of a token made with [`link_token`]. `request`: the request's tenant from
    /// [`OptionalTenant`] (`None`: the request does not say, e.g. main domain with no header). `reason` is the
    /// cross-tenant reason the module declares for its link tokens (`Manifest::cross_tenant`): a token may name a tenant
    /// other than the request's.
    ///
    /// - Token that names a tenant: that tenant. A tenant that does not exist or cannot be served (suspended,
    ///   maintenance), a tenant other than the request's when the request came from a page on the request tenant's own
    ///   domain (CORS), or a malformed token → `Ok(None)`. Answer it like a wrong raw part, so that nobody learns which
    ///   tenant exists.
    /// - Token that names none: the request's tenant, else the default tenant.
    ///
    /// The tenant returned is only where to look: the caller is not proven to belong to it until the module has checked
    /// the raw part there (see [`link_token`]). Use nothing but the raw part to find the record. Before writing, call
    /// [`ensure_writable`](Self::ensure_writable).
    ///
    /// A `reason` the module does not declare is refused (`internal_error`) before the token is looked at, whatever
    /// the token. Other errors of the registry (e.g. the control database not answering) are returned as they are.
    ///
    /// ```
    /// use autoxide_kernel::error::Error;
    /// use autoxide_kernel::secret::sha256;
    /// use autoxide_kernel::tenancy::{CrossTenant, TenantContext, TenantDirectory};
    ///
    /// const CONFIRM_LINK: CrossTenant =
    ///     CrossTenant::new("news.confirm_link", "Open the tenant named by the token of a confirmation link.");
    ///
    /// async fn confirm(
    ///     tenants: &TenantDirectory,
    ///     request: Option<&TenantContext>,
    ///     token: &str,
    /// ) -> Result<(), Error> {
    ///     let invalid = || Error::bad_request("news.link_invalid", "This link is not valid; ask for a new one.");
    ///     let (tenant, raw) =
    ///         tenants.resolve_link_token(&CONFIRM_LINK, request, token).await?.ok_or_else(invalid)?;
    ///     let hash = sha256(raw);
    ///     // Find the row with `hash` through `tenant.db()`, not expired and not used, else `invalid()`; then:
    ///     tenants.ensure_writable(&tenant).await?;
    ///     // …write through `tenant.db()`.
    ///     # let _ = hash;
    ///     Ok(())
    /// }
    /// ```
    pub async fn resolve_link_token<'t>(
        &self,
        reason: &CrossTenant,
        request: Option<&TenantContext>,
        token: &'t str,
    ) -> Result<Option<(TenantContext, &'t str)>, Error> {
        // Kiểm lý do trước mọi thứ (quên khai thì test đỏ cả với token không tiền tố); chỉ đếm khi thật sự mở một
        // khách không phải khách của request.
        self.check(reason)?;
        resolve(self.registry(), request, token, |kind| self.admit(reason, kind)).await
    }

    /// Checks that `tenant` accepts writes, when it comes from a credential the request carries (the token of a link)
    /// rather than from the request: read-only by its status or by its plan → `403 tenant_read_only`.
    ///
    /// The kernel refuses writes to a read-only tenant where it takes the request's tenant (`TenantContext`,
    /// [`OptionalTenant`], the plan check of each module's routes); a tenant read from a token passes none of those, so
    /// the endpoint calls this before it writes, and after it has checked the raw part (a made-up token must not
    /// learn which tenant is read-only). Reads the plan: call it before `begin_write()`. An endpoint that must keep
    /// working while the tenant is read-only — withdrawing consent — does not call it, and its route is marked with
    /// [`Routes::allowed_while_read_only`](crate::http::Routes::allowed_while_read_only).
    pub async fn ensure_writable(&self, tenant: &TenantContext) -> Result<(), Error> {
        if tenant.read_only() {
            return Err(super::errors::tenant_read_only());
        }
        let entitlements = self.entitlements();
        if entitlements.is_enforced()
            && entitlements.snapshot(tenant.id()).await?.access
                == crate::entitlement::TenantAccess::ReadOnly
        {
            return Err(super::errors::tenant_read_only());
        }
        Ok(())
    }
}

// Phần chung của hai đường: `admit` được gọi ngay trước khi mở một khách mà request không trao (token nêu khách, hay
// khách mặc định khi request không có khách).
async fn resolve<'t>(
    registry: &DatabaseRegistry,
    request: Option<&TenantContext>,
    token: &'t str,
    admit: impl Fn(Kind) -> Result<(), Error>,
) -> Result<Option<(TenantContext, &'t str)>, Error> {
    let token = token.trim();
    if token.is_empty() || token.len() > MAX_TOKEN_LEN {
        return Ok(None);
    }
    let Some((id, raw)) = split_link_token(token) else {
        return Ok(None);
    };
    let tenant = match id {
        None => match request {
            Some(request) => request.clone(),
            None => {
                admit(Kind::Platform)?;
                registry.default_tenant()
            }
        },
        // Request đến từ trang trên tên miền của khách khác (CORS), dù khách được nêu bằng cách nào: như token sai.
        // Ngoài trang của một khách thì token tự nêu khách như trước — vd người đang đăng nhập ở khách X mở link huỷ
        // nhận thư của khách Y.
        Some(id)
            if request
                .is_some_and(|request| request.is_from_page_origin() && request.id() != id) =>
        {
            return Ok(None);
        }
        Some(id) => {
            // Token nêu đúng khách của request thì không xuyên khách: không đếm.
            if !request.is_some_and(|request| request.id() == id) {
                admit(Kind::Tenant)?;
            }
            match registry.tenant(id).await {
                Ok(tenant) if ensure_serving(&tenant).is_ok() => tenant,
                Ok(_) => return Ok(None),
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            }
        }
    };
    Ok(Some((tenant, raw)))
}

/// Extractor: the request's tenant if the request says one (the tenant's domain, header `Autoxide-Tenant`,
/// credential); `None` when it does not (where `TenantContext` answers `tenant_required`, e.g. main domain with no
/// header). Other errors (tenant suspended, header naming a tenant other than the credential's…) are
/// returned as for `TenantContext`. For endpoints that accept the token of a link: pass it to
/// [`TenantDirectory::resolve_link_token`], which gives the tenant to work on.
#[derive(Clone, Debug, Default)]
pub struct OptionalTenant(pub Option<TenantContext>);

impl OptionalTenant {
    /// The request's tenant, if it can be determined.
    pub fn get(&self) -> Option<&TenantContext> {
        self.0.as_ref()
    }
}

impl<S: Send + Sync> FromRequestParts<S> for OptionalTenant {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        // Credential hỏng trong `Authorization` không chặn endpoint đổi token: token tự nêu khách.
        match Box::pin(super::request::tenant_ignoring_bad_credential(parts)).await {
            Ok(tenant) => Ok(OptionalTenant(Some(tenant))),
            Err(error) if error.code() == "tenant_required" => Ok(OptionalTenant(None)),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::Database;
    use crate::tenancy::{MAIN_PLACEMENT, TenantStatus};

    fn other() -> TenantContext {
        TenantContext::new(
            TenantId::from_uuid(Uuid::now_v7()),
            "other",
            "Other",
            TenantStatus::Active,
            MAIN_PLACEMENT,
            Database::detached(),
        )
    }

    #[test]
    fn tach_token_co_va_khong_tien_to_khach() {
        let id = Uuid::now_v7();
        let prefixed = format!("t{}.abc_-9", id.simple());
        assert_eq!(split_link_token(&prefixed), Some((Some(TenantId::from_uuid(id)), "abc_-9")));
        assert_eq!(split_link_token("abc_-9"), Some((None, "abc_-9")));
        for bad in ["x.abc", "t123.abc", &format!("t{}.", id.simple()), &format!("{prefixed}.x")] {
            assert_eq!(split_link_token(bad), None, "{bad}");
        }
    }

    #[test]
    fn khach_mac_dinh_giu_token_tho_khach_khac_co_tien_to() {
        let default = TenantContext::default_on(Database::detached());
        assert_eq!(link_token(&default, "raw"), "raw");
        let other = other();
        let token = link_token(&other, "raw");
        assert_eq!(token, format!("t{}.raw", other.id().as_uuid().simple()));
        assert_eq!(split_link_token(&token), Some((Some(other.id()), "raw")));
    }

    #[tokio::test]
    async fn tim_khach_tu_token() {
        // Sổ `single` không truy vấn gì: khách mặc định có, khách khác `tenant_not_found`.
        let registry = DatabaseRegistry::single(Database::detached());
        let other = other();
        // Không tiền tố: khách của request, không có thì khách mặc định.
        let (tenant, raw) = resolve_link_token(&registry, None, " raw ").await.unwrap().unwrap();
        assert_eq!((tenant.id(), raw), (DEFAULT_TENANT, "raw"));
        let (tenant, _) =
            resolve_link_token(&registry, Some(&other), "raw").await.unwrap().unwrap();
        assert_eq!(tenant, other);
        // Tiền tố của khách mặc định: tra được dù request là khách khác (header, `Host`, credential)…
        let token = format!("t{}.raw", DEFAULT_TENANT.as_uuid().simple());
        let (tenant, raw) =
            resolve_link_token(&registry, Some(&other), &token).await.unwrap().unwrap();
        assert_eq!((tenant.id(), raw), (DEFAULT_TENANT, "raw"));
        // …trừ khi request đến từ trang trên tên miền của khách khác đó.
        let page = other.clone().reached_from_page();
        assert!(resolve_link_token(&registry, Some(&page), &token).await.unwrap().is_none());
        // Khách không có, sai dạng, rỗng, quá dài: như token sai.
        let forged = link_token(&other, "raw");
        let long = "a".repeat(MAX_TOKEN_LEN + 1);
        for bad in [forged.as_str(), "x.raw", "", "  ", long.as_str()] {
            assert!(resolve_link_token(&registry, None, bad).await.unwrap().is_none(), "{bad}");
        }
    }

    // Đường qua `TenantDirectory`: cùng kết quả như đường cũ với lý do đã khai; lý do chưa khai bị từ chối trước khi
    // nhìn token, kể cả token không tiền tố (quên khai thì test đỏ ngay).
    #[tokio::test]
    async fn tim_khach_qua_so_cua_module() {
        const LINKS: CrossTenant = CrossTenant::new("notes.links", "Open the tenant a link names.");
        let registry = DatabaseRegistry::single(Database::detached());
        let directory = TenantDirectory::new(registry, "notes", [LINKS], Default::default());
        let other = other();
        let (tenant, raw) =
            directory.resolve_link_token(&LINKS, None, " raw ").await.unwrap().unwrap();
        assert_eq!((tenant.id(), raw), (DEFAULT_TENANT, "raw"));
        let (tenant, _) =
            directory.resolve_link_token(&LINKS, Some(&other), "raw").await.unwrap().unwrap();
        assert_eq!(tenant, other);
        let token = format!("t{}.raw", DEFAULT_TENANT.as_uuid().simple());
        let (tenant, _) =
            directory.resolve_link_token(&LINKS, Some(&other), &token).await.unwrap().unwrap();
        assert_eq!(tenant.id(), DEFAULT_TENANT);
        let page = other.clone().reached_from_page();
        assert!(directory.resolve_link_token(&LINKS, Some(&page), &token).await.unwrap().is_none());
        let forged = link_token(&other, "raw");
        assert!(directory.resolve_link_token(&LINKS, None, &forged).await.unwrap().is_none());
        let undeclared = CrossTenant::new("notes.other", "Not declared.");
        for token in ["raw", token.as_str(), forged.as_str(), ""] {
            let refused =
                directory.resolve_link_token(&undeclared, Some(&other), token).await.unwrap_err();
            assert_eq!(refused.code(), "internal_error", "{token}");
        }
    }
}
