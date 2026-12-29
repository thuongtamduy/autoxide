//! Shared errors of the multi-tenancy part (stable codes, translations in `crates/kernel/locales/vi.json`).
//! Moved out of `tenancy.rs` unchanged.

use crate::error::Error;

/// The request's tenant cannot be determined.
pub(crate) fn tenant_required() -> Error {
    Error::bad_request(
        "tenant_required",
        "No customer (tenant) could be told for this request. Send it to the tenant's domain, \
         add the header `Autoxide-Tenant: <slug>`, or sign in.",
    )
}

pub(crate) fn tenant_not_found(tenant: &str) -> Error {
    Error::not_found("tenant_not_found", "There is no tenant `{tenant}`.")
        .with_param("tenant", tenant)
}

pub(crate) fn tenant_suspended() -> Error {
    Error::forbidden("tenant_suspended", "This tenant is suspended. Contact the service provider.")
}

pub(crate) fn tenant_read_only() -> Error {
    Error::forbidden(
        "tenant_read_only",
        "This tenant is read-only for now: its data can be read and exported, but not \
         changed. Contact the service provider.",
    )
}

pub(crate) fn tenant_maintenance(seconds: u64) -> Error {
    Error::unavailable(
        "tenant_maintenance",
        "The data of this tenant is under maintenance. Retry in {seconds} seconds.",
    )
    .with_param("seconds", seconds)
    .with_retry_after(seconds)
}

pub(crate) fn tenant_mismatch() -> Error {
    Error::forbidden(
        "tenant_mismatch",
        "These credentials cannot act in the tenant this request names (header `Autoxide-Tenant` or \
         the domain): it is not their tenant, or there is no such tenant. Name your own tenant, or \
         drop the header.",
    )
}

/// The request came from the web origin (`Origin`) of one tenant's verified domain but acts for another
/// tenant: a page on a tenant's domain may only call the API as that tenant.
pub(crate) fn tenant_origin_mismatch() -> Error {
    Error::forbidden(
        "tenant_origin_mismatch",
        "This request comes from a web page on another tenant's domain. A page on a tenant's \
         domain may only call the API for that tenant: call from that tenant's own page, or add \
         the page's origin to AUTOXIDE_HTTP_CORS_ORIGINS.",
    )
}

pub(crate) fn tenant_platform_only() -> Error {
    Error::forbidden("tenant_platform_only", "Only administrators of the platform can do this.")
}

pub(crate) fn tenant_single_mode() -> Error {
    Error::conflict(
        "tenant_single_mode",
        "This installation runs in single-tenant mode; set AUTOXIDE_TENANCY_MODE=multi to add \
         tenants.",
    )
}

pub(crate) fn tenant_placement_taken(placement: &str) -> Error {
    Error::conflict("tenant_placement_taken", "There is already a placement named `{placement}`.")
        .with_param("placement", placement)
}

pub(crate) fn tenant_placement_behind(placement: &str) -> Error {
    Error::conflict(
        "tenant_placement_behind",
        "The placement `{placement}` has migrations to apply: run `{program} migrate up --all` \
         first.",
    )
    .with_param("placement", placement)
}

/// `tenant_too_deep` (409): the change would put a tenant below the deepest level of the tenant tree.
pub(crate) fn tenant_too_deep(max: usize) -> Error {
    Error::conflict(
        "tenant_too_deep",
        "The tenant tree is at most {max} levels deep, and this change would go deeper. Choose a parent tenant \
         higher up the tree.",
    )
    .with_param("max", max)
}

pub fn tenant_slug_taken(slug: &str) -> Error {
    Error::conflict("tenant_slug_taken", "Another tenant already uses the slug `{slug}`.")
        .with_param("slug", slug)
}

pub(crate) fn tenant_setting_unknown(name: &str) -> Error {
    Error::new(
        crate::error::ErrorKind::Validation,
        "tenant_setting_unknown",
        "No module takes the setting `{name}`. List them with `GET /api/v1/kernel/settings`.",
    )
    .with_param("name", name)
}

pub(crate) fn tenant_placement_not_found(placement: &str) -> Error {
    Error::not_found("tenant_placement_not_found", "There is no placement `{placement}`.")
        .with_param("placement", placement)
}

pub(crate) fn tenant_placement_storage_in_use(placement: &str, tenants: u64) -> Error {
    Error::conflict(
        "tenant_placement_storage_in_use",
        "{tenants} tenant(s) keep their data on the placement `{placement}`; changing its file storage would hide their \
         files. Copy the files to the new storage first, then pass `--force`: it says that the new storage already \
         holds the same files (also when only the access key changes).",
    )
    .with_param("placement", placement)
    .with_param("tenants", tenants)
}

pub(crate) fn tenant_domain_invalid(domain: &str) -> Error {
    // Giá trị do client gửi: chỉ nhắc lại phần đầu.
    let shown: String = domain.chars().take(100).collect();
    Error::new(
        crate::error::ErrorKind::Validation,
        "tenant_domain_invalid",
        "`{domain}` is not a domain that can be used: send a name such as `shop.example` \
         (punycode for international names), not an IP address, `localhost` or the \
         platform's own domain.",
    )
    .with_param("domain", shown)
}

pub(crate) fn tenant_domain_taken(domain: &str) -> Error {
    Error::conflict("tenant_domain_taken", "The domain `{domain}` belongs to another tenant.")
        .with_param("domain", domain)
}

pub(crate) fn tenant_domain_pending_limit(limit: i64) -> Error {
    Error::conflict(
        "tenant_domain_pending_limit",
        "The tenant already has {limit} domains waiting for their DNS record. Verify or remove one of them, then \
         add this domain again.",
    )
    .with_param("limit", limit)
}

pub(crate) fn tenant_domain_not_found() -> Error {
    Error::not_found(
        "tenant_domain_not_found",
        "This domain is not one of the current tenant's domains.",
    )
}

pub(crate) fn tenant_domain_revoked() -> Error {
    Error::conflict(
        "tenant_domain_revoked",
        "This domain was removed from the tenant and cannot be changed. Add it again with \
         `POST /api/v1/kernel/domains`.",
    )
}

pub fn tenant_domain_dns_failed(error: &str) -> Error {
    Error::unavailable("tenant_domain_dns_failed", "The DNS lookup failed: {error}")
        .with_param("error", error)
}

/// A provisioning (or reseeding) of the tenant, or the deletion of its data, holds it now.
pub(crate) fn tenant_provisioning_busy() -> Error {
    Error::conflict(
        "tenant_provisioning_busy",
        "A provisioning of this tenant, or the deletion of its data, is running. Try again once it is over; \
         one that stopped half-way gives the tenant up 10 minutes after it last made progress.",
    )
}

/// A provisioning could not keep its hold on the tenant (renewing it kept failing), so it stopped: another
/// provisioning or an erasure may have taken over.
pub(crate) fn tenant_provisioning_lost() -> Error {
    Error::unavailable(
        "tenant_provisioning_lost",
        "The provisioning lost its hold on the tenant (the database could not be reached to renew it \
         in time) and stopped. Run it again: provisioning is safe to repeat.",
    )
}

/// The tenant is deleted for good, or set aside to be deleted (`abandoned`): nothing about
/// it changes any more.
pub(crate) fn tenant_status_final(status: &str) -> Error {
    Error::conflict(
        "tenant_status_final",
        "The tenant is `{status}`: that status is final (its data is deleted, or the tenant was set aside to be deleted), \
         so the tenant cannot be changed, reopened or put on a plan. Create a new tenant instead.",
    )
    .with_param("status", status)
}

/// `tenant_parent_unavailable` (409): the parent asked for a new tenant is not set up yet, deleted or set aside to be
/// deleted.
pub(crate) fn tenant_parent_unavailable(slug: &str, status: &str) -> Error {
    Error::conflict(
        "tenant_parent_unavailable",
        "The parent tenant `{slug}` is `{status}`: a tenant is created only below one that is set up and is neither \
         deleted nor set aside to be deleted. Choose another parent.",
    )
    .with_param("slug", slug)
    .with_param("status", status)
}

/// `tenant_has_children` (409): a tenant with others below it cannot be erased.
pub(crate) fn tenant_has_children() -> Error {
    Error::conflict(
        "tenant_has_children",
        "Other tenants are below this tenant (`GET /api/v1/kernel/tenants?parent_id=…` lists them). Delete them first.",
    )
}

/// The tenant's status is driven by a process (provisioning) and cannot be set by hand.
pub(crate) fn tenant_status_locked(status: &str, wanted: &str) -> Error {
    Error::conflict(
        "tenant_status_locked",
        "The tenant is `{status}` and cannot be set to `{wanted}` by hand: a provisioning tenant becomes \
         active only once provisioned (`{program} tenant provision <tenant>`), or can be deleted as it is.",
    )
    .with_param("status", status)
    .with_param("wanted", wanted)
}
