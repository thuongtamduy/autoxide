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
