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

/// `tenant_placement_storage_moving` (409): the file storage of a placement cannot change under the unfinished move `run`.
pub(crate) fn tenant_placement_storage_moving(placement: &str, run: uuid::Uuid) -> Error {
    Error::conflict(
        "tenant_placement_storage_moving",
        "The move `{run}` of a tenant to or from the placement `{placement}` is not finished, and it copies files to the \
         storage the placement has now. Finish or abort it first, or add `--force` when the new storage already holds \
         exactly those files (e.g. only the access key changes).",
    )
    .with_param("placement", placement)
    .with_param("run", run.to_string())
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
        "{tenants} tenant(s) keep their data, or a copy of it, on the placement `{placement}`; changing its file \
         storage would hide their files. Move them to another placement first and delete the copies \
         (`{program} tenant purge-copy`), or pass `--force` when the new storage already holds the same files (e.g. a new \
         access key).",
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

pub(crate) fn tenant_moving() -> Error {
    Error::conflict(
        "tenant_moving",
        "The tenant is being moved to another placement. Wait until the move is done, or \
         abort it with `{program} tenant move <tenant> --abort`.",
    )
}

/// A provisioning (or reseeding) of the tenant, or the deletion of its data or of a copy of it, holds it now.
pub(crate) fn tenant_provisioning_busy() -> Error {
    Error::conflict(
        "tenant_provisioning_busy",
        "A provisioning of this tenant, or the deletion of its data or of a copy of it, is running. Try again once it is over; \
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

/// The tenant is deleted for good, merged into another tenant, or set aside to be deleted (`abandoned`): nothing about
/// it changes any more.
pub(crate) fn tenant_status_final(status: &str) -> Error {
    Error::conflict(
        "tenant_status_final",
        "The tenant is `{status}`: that status is final (its data is deleted, now belongs to another \
         tenant, or the tenant was set aside to be deleted), so the tenant cannot be changed, reopened or put \
         on a plan. Create a new tenant instead.",
    )
    .with_param("status", status)
}

/// `tenant_parent_unavailable` (409): the parent asked for a new tenant is not set up yet, deleted, merged or set aside to
/// be deleted.
pub(crate) fn tenant_parent_unavailable(slug: &str, status: &str) -> Error {
    Error::conflict(
        "tenant_parent_unavailable",
        "The parent tenant `{slug}` is `{status}`: a tenant is created only below one that is set up and is neither \
         merged, deleted nor set aside to be deleted. Choose another parent; the tenants below a merged tenant are now \
         below the tenant that received it.",
    )
    .with_param("slug", slug)
    .with_param("status", status)
}

/// `tenant_has_children` (409): a tenant with others below it cannot be erased.
pub(crate) fn tenant_has_children() -> Error {
    Error::conflict(
        "tenant_has_children",
        "Other tenants are below this tenant (`GET /api/v1/kernel/tenants?parent_id=…` lists them). Delete them first, \
         or resume this tenant and merge it into another one, which takes them along.",
    )
}

/// The tenant's status is driven by a process (provisioning, a split / merge) and cannot be set by hand.
pub(crate) fn tenant_status_locked(status: &str, wanted: &str) -> Error {
    Error::conflict(
        "tenant_status_locked",
        "The tenant is `{status}` and cannot be set to `{wanted}` by hand: a provisioning tenant becomes \
         active only once provisioned (`{program} tenant provision <tenant>`), or can be deleted as it is; a \
         tenant in maintenance returns to `active` when its split / merge finishes or fails.",
    )
    .with_param("status", status)
    .with_param("wanted", wanted)
}

pub(crate) fn tenant_move_platform() -> Error {
    Error::conflict(
        "tenant_move_platform",
        "The platform tenant always keeps its data on the placement `main`; it cannot be moved.",
    )
}

pub(crate) fn tenant_move_same_placement(placement: &str) -> Error {
    Error::conflict(
        "tenant_move_same_placement",
        "The tenant already keeps its data on the placement `{placement}`.",
    )
    .with_param("placement", placement)
}

pub(crate) fn tenant_move_not_active(status: &str) -> Error {
    Error::conflict(
        "tenant_move_not_active",
        "Only an active tenant can be moved; this one is `{status}`.",
    )
    .with_param("status", status)
}

pub(crate) fn tenant_move_running(placement: &str) -> Error {
    Error::conflict(
        "tenant_move_running",
        "A move of this tenant to the placement `{placement}` is running now. Follow it with \
         the move status (`GET /api/v1/kernel/tenants/<tenant>/moves/<move>`) and try again when it is done.",
    )
    .with_param("placement", placement)
}

pub(crate) fn tenant_move_unfinished(placement: &str) -> Error {
    Error::conflict(
        "tenant_move_unfinished",
        "A move of this tenant to the placement `{placement}` stopped before the end. Resume \
         it by moving the tenant to `{placement}` again, or abort it with \
         `{program} tenant move <tenant> --abort`.",
    )
    .with_param("placement", placement)
}

pub(crate) fn tenant_move_not_abortable() -> Error {
    Error::conflict(
        "tenant_move_not_abortable",
        "The tenant already uses its new placement; the move only has to clean the old one. \
         Resume it instead of aborting: move the tenant to the same placement again.",
    )
}

pub(crate) fn tenant_move_schema_differs(placement: &str, pending: usize) -> Error {
    Error::conflict(
        "tenant_move_schema_differs",
        "The placement `{placement}` has {pending} migration(s) not applied: run \
         `{program} migrate up --all` so both databases have the same schema.",
    )
    .with_param("placement", placement)
    .with_param("pending", pending)
}

pub(crate) fn tenant_move_same_database(placement: &str) -> Error {
    Error::conflict(
        "tenant_move_same_database",
        "The placement `{placement}` is the same database as the tenant's current one; moving \
         would delete the tenant's data. Give each placement its own database.",
    )
    .with_param("placement", placement)
}

pub(crate) fn tenant_move_rows_refused(placement: &str, table: &str, rows: u64) -> Error {
    Error::conflict(
        "tenant_move_rows_refused",
        "Another tenant of the placement `{placement}` holds the key of {rows} row(s) of `{table}` (ids stay the same when \
         a tenant is split), so the tenant cannot be stored there. Move it to another placement.",
    )
    .with_param("placement", placement)
    .with_param("table", table)
    .with_param("rows", rows)
}

/// `tenant_move_rows_left` (409): the rows in the way are what the failed split `run` could not delete.
pub(crate) fn tenant_move_rows_left(placement: &str, table: &str, run: uuid::Uuid) -> Error {
    Error::conflict(
        "tenant_move_rows_left",
        "Rows that the failed split `{run}` left at the placement `{placement}` hold the keys of rows of `{table}`. \
         Delete them by cancelling that run again (`{program} tenant relocation-cancel {run}`), then move the tenant.",
    )
    .with_param("placement", placement)
    .with_param("table", table)
    .with_param("run", run.to_string())
}

pub(crate) fn tenant_move_unreachable(placement: &str, error: &str) -> Error {
    Error::unavailable(
        "tenant_move_unreachable",
        "Cannot reach the database of the placement `{placement}`: {error}",
    )
    .with_param("placement", placement)
    .with_param("error", error)
}

pub(crate) fn tenant_move_storage_unavailable(placement: &str, error: &str) -> Error {
    Error::unavailable(
        "tenant_move_storage_unavailable",
        "Cannot reach the file storage of the placement `{placement}`: {error}",
    )
    .with_param("placement", placement)
    .with_param("error", error)
}

pub(crate) fn tenant_move_busy(jobs: u64) -> Error {
    Error::unavailable(
        "tenant_move_busy",
        "{jobs} job(s) or event(s) of a tenant being moved, split or merged are still held by a worker. \
         The run is paused; run it again in a few minutes.",
    )
    .with_param("jobs", jobs)
}

pub(crate) fn tenant_move_count_mismatch(table: &str, source: u64, target: u64) -> Error {
    Error::conflict(
        "tenant_move_count_mismatch",
        "After copying, `{table}` has {target} row(s) of the tenant at the new placement and \
         {source} at the old one; the tenant keeps its old placement. Run the move again to \
         copy once more.",
    )
    .with_param("table", table)
    .with_param("source", source)
    .with_param("target", target)
}

pub(crate) fn tenant_move_not_found(id: &str) -> Error {
    Error::not_found("tenant_move_not_found", "The tenant has no move `{id}`.").with_param("id", id)
}

pub(crate) fn tenant_purge_current(placement: &str) -> Error {
    Error::conflict(
        "tenant_purge_current",
        "The placement `{placement}` keeps the tenant's live data; only a copy left on \
         another placement (by `--keep-source`) can be deleted.",
    )
    .with_param("placement", placement)
}
