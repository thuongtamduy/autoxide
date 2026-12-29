//! What the tenant API takes (`NewTenant`, `TenantChanges`, `TenantFilter`) and returns (`Tenant`),
//! and how a row of the register becomes it. Moved out of `admin.rs` unchanged (split by responsibility).

use super::*;

/// A customer (tenant) of the platform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct Tenant {
    pub id: Uuid,
    /// Short name: lower-case letters, digits and `-`; unique on the platform.
    #[schema(example = "acme")]
    pub slug: String,
    pub name: String,
    /// `provisioning`, `active`, `suspended` (every request is refused with
    /// `403 tenant_suspended`), `abandoned` (provisioning never finished and the tenant
    /// is waiting to be deleted: it can only be deleted) or `deleted` (its data was deleted; every
    /// request answers `404 tenant_not_found`).
    #[schema(example = "active")]
    pub status: String,
    /// Read-only: its data can be read (and its users can sign in, export, withdraw consent and have their data
    /// deleted), but other changes are refused with `403 tenant_read_only`. Independent of `status`. Always present.
    #[serde(default)]
    #[schema(required = true)]
    pub read_only: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Related records asked for with `expand` in `GET /api/v1/kernel/tenants`; absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expanded: Option<TenantExpanded>,
}

/// Related records of a tenant, asked for with `expand`. Both fields are always present
/// (`null` when not asked for or when there is nothing).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct TenantExpanded {
    /// The tenant's plan (`expand=subscription`): with the built-in plans, `source` (`assigned`,
    /// `default`, `none`), `plan` (`id`, `code`, `name`) and `overrides`; a billing module of your own
    /// describes its subscription its own way. `null` when not asked for.
    #[schema(value_type = Option<Object>, required = true)]
    pub subscription: Option<serde_json::Value>,
    /// The tenant's use of every limit (`expand=usage`): with the built-in plans, the list of limits
    /// with `key`, `max` and `used`, as `GET /api/v1/kernel/tenants/{id}/plan` gives it. `null` when not
    /// asked for.
    #[schema(value_type = Option<Vec<Object>>, required = true)]
    pub usage: Option<serde_json::Value>,
}

pub(super) fn describe(row: TenantRow) -> Tenant {
    Tenant {
        id: row.id,
        slug: row.slug,
        name: row.name,
        status: row.status,
        read_only: row.read_only,
        created_at: row.created_at,
        updated_at: row.updated_at,
        expanded: None,
    }
}

/// A new tenant.
#[derive(Debug, Clone, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct NewTenant {
    /// 1 to 63 lower-case letters, digits and `-`, not starting or ending with `-`.
    #[schema(example = "acme")]
    pub slug: String,
    /// 1 to 200 characters.
    #[schema(example = "Acme Ltd")]
    pub name: String,
}

impl NewTenant {
    /// A tenant with a slug and a name.
    pub fn new(slug: impl Into<String>, name: impl Into<String>) -> Self {
        Self { slug: slug.into(), name: name.into() }
    }
}

/// Changes to a tenant; omitted fields stay as they are.
#[derive(Debug, Clone, Default, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct TenantChanges {
    pub name: Option<String>,
    /// `active` or `suspended`. A suspended tenant refuses every request, reads included.
    #[schema(example = "suspended")]
    pub status: Option<String>,
    /// `true`: the tenant can only read (its users still sign in, export their data, withdraw consent and have their
    /// data deleted), other changes are refused with `403 tenant_read_only`; `false`: writable again. Independent of
    /// `status`. The platform tenant cannot be made read-only.
    pub read_only: Option<bool>,
    /// Why (1 to 500 characters), kept with the change in the audit log (event
    /// `kernel.tenant_updated`) — e.g. why a tenant was suspended.
    #[schema(example = "Unpaid invoices after the grace period")]
    pub reason: Option<String>,
}

impl TenantChanges {
    /// No changes yet; set what to change with the setters below (each one sets the field of the same name).
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets [`name`](Self::name).
    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Sets [`status`](Self::status).
    #[must_use]
    pub fn status(mut self, status: impl Into<String>) -> Self {
        self.status = Some(status.into());
        self
    }

    /// Sets [`read_only`](Self::read_only).
    #[must_use]
    pub const fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = Some(read_only);
        self
    }

    /// Sets [`reason`](Self::reason).
    #[must_use]
    pub fn reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

/// Which tenants to list, and what to add to each.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[non_exhaustive]
pub struct TenantFilter {
    /// Only tenants in this state: `provisioning`, `active`, `suspended`, `abandoned` or
    /// `deleted`.
    pub status: Option<String>,
    /// Only read-only tenants (`true`) or writable ones (`false`).
    pub read_only: Option<bool>,
    /// Only tenants whose subscription is in this state: `trialing`, `active`, `past_due`,
    /// `suspended`, `canceled` or `deleted`. Subscriptions come with a billing module of your own;
    /// the built-in plans have none, so without such a module the page is empty.
    #[param(example = "past_due")]
    pub subscription_status: Option<String>,
    /// `true`: only tenants using 80% or more of a limit of their plan (`count`, `amount`, or this
    /// month's `metered`). `false` filters nothing.
    pub near_limit: Option<bool>,
    /// Related records to add to each tenant under `expanded`, comma-separated: `subscription`,
    /// `usage`. Fetched for the whole page at once.
    #[param(example = "subscription,usage")]
    pub expand: Option<String>,
}

impl TenantFilter {
    /// A filter that matches every tenant; narrow it with the setters below (each one sets the field of the same
    /// name).
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets [`status`](Self::status).
    #[must_use]
    pub fn status(mut self, status: impl Into<String>) -> Self {
        self.status = Some(status.into());
        self
    }

    /// Sets [`read_only`](Self::read_only).
    #[must_use]
    pub const fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = Some(read_only);
        self
    }

    /// Sets [`subscription_status`](Self::subscription_status).
    #[must_use]
    pub fn subscription_status(mut self, subscription_status: impl Into<String>) -> Self {
        self.subscription_status = Some(subscription_status.into());
        self
    }

    /// Sets [`near_limit`](Self::near_limit).
    #[must_use]
    pub const fn near_limit(mut self, near_limit: bool) -> Self {
        self.near_limit = Some(near_limit);
        self
    }

    /// Sets [`expand`](Self::expand).
    #[must_use]
    pub fn expand(mut self, expand: impl Into<String>) -> Self {
        self.expand = Some(expand.into());
        self
    }
}
