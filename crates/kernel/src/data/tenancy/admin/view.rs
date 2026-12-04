//! What the tenant API takes (`NewTenant`, `TenantChanges`, `TenantFilter`) and returns (`Tenant`, `Placement`),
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
    /// `403 tenant_suspended`), `maintenance`, `moving` or `deleted` (its data was deleted; every
    /// request answers `404 tenant_not_found`).
    #[schema(example = "active")]
    pub status: String,
    /// Read-only: its data can be read (and its users can sign in and export), but every change
    /// is refused with `403 tenant_read_only`. Independent of `status`. Always present.
    #[serde(default)]
    #[schema(required = true)]
    pub read_only: bool,
    /// Parent tenant, when the tenant belongs to a chain.
    pub parent_id: Option<Uuid>,
    /// Name of the placement (database) that keeps its data.
    #[schema(example = "main")]
    pub placement: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Related records asked for with `expand` in `GET /api/v1/kernel/tenants`; absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expanded: Option<TenantExpanded>,
}

/// Related records of a tenant, asked for with `expand`. All three fields are always present
/// (`null` when not asked for or when there is nothing).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct TenantExpanded {
    /// The placement that keeps the tenant's data (`expand=placement`); `null` when not asked for.
    #[schema(required = true)]
    pub placement: Option<Placement>,
    /// The tenant's subscription (`expand=subscription`), shaped like `GET
    /// /api/v1/plans/tenants/{tenant_id}/subscription` (`PlanSubscription`, with the plan's code
    /// and name, without add-ons). `null` when not asked for, when the tenant has no subscription,
    /// or without the plans module.
    #[schema(value_type = Option<Object>, required = true)]
    pub subscription: Option<serde_json::Value>,
    /// The tenant's use of every limit (`expand=usage`), shaped like `GET
    /// /api/v1/plans/tenants/{tenant_id}/usage` (a list of `LimitUse`). `null` when not asked for
    /// or without the plans module.
    #[schema(value_type = Option<Vec<Object>>, required = true)]
    pub usage: Option<serde_json::Value>,
}

/// Where tenants' data is kept: one database. Connection URLs are never shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct Placement {
    pub id: Uuid,
    #[schema(example = "main")]
    pub name: String,
    /// `shared` (many tenants) or `dedicated` (one tenant).
    pub kind: String,
    /// `sqlite` or `postgres`.
    pub backend: String,
    /// `ready`, `behind` (migrations pending: its tenants answer `503`) or `migrating`.
    pub schema_state: String,
    /// The placement's own file storage; `null` when its tenants' files are kept in the
    /// platform's storage (the `files` module settings). Set with `autoxide placement storage`.
    pub storage: Option<PlacementStorage>,
    /// Country of the servers (ISO 3166-1 alpha-2), for tenants that must keep their data in one
    /// country; `null` when unknown. Set with `autoxide placement country`.
    #[serde(default)]
    pub country_code: Option<String>,
    pub created_at: Timestamp,
}

/// Where a placement keeps its tenants' files. Access keys are never shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct PlacementStorage {
    /// `local` (a directory on the server), `s3` (an S3 or S3-compatible bucket), or
    /// `unreadable` (the stored settings cannot be decrypted with the configured secret key).
    #[schema(example = "s3")]
    pub kind: String,
    /// Directory on the server (`local`).
    pub dir: Option<String>,
    /// Bucket (`s3`).
    #[schema(example = "acme-files")]
    pub bucket: Option<String>,
    /// Folder inside the bucket (`s3`).
    pub prefix: Option<String>,
    /// Region of the bucket (`s3`).
    pub region: Option<String>,
    /// Address of the S3-compatible service (`s3`); `null` for Amazon S3.
    pub endpoint: Option<String>,
    /// Whether an access key is stored (`s3`); its value is never shown.
    pub credentials: bool,
}

/// A placement for the API: never carries the URL or secret key of the store.
pub(crate) async fn describe_placement(
    registry: &DatabaseRegistry,
    row: PlacementRow,
) -> Placement {
    let storage = match &row.storage_sealed {
        None => None,
        Some(sealed) => {
            let id = PlacementId::from_uuid(row.id);
            Some(match registry.storage_location(id, sealed).await {
                Ok(location) => describe_storage(&location),
                Err(error) => {
                    tracing::warn!(placement = %row.name, error = %error, "cannot read the placement's file storage settings");
                    PlacementStorage {
                        kind: "unreadable".to_owned(),
                        dir: None,
                        bucket: None,
                        prefix: None,
                        region: None,
                        endpoint: None,
                        credentials: false,
                    }
                }
            })
        }
    };
    Placement {
        id: row.id,
        name: row.name,
        kind: row.kind,
        backend: row.backend,
        schema_state: row.schema_state,
        storage,
        country_code: row.country_code,
        created_at: row.created_at,
    }
}

/// The non-secret part of a dedicated store.
fn describe_storage(location: &crate::storage::StorageLocation) -> PlacementStorage {
    use crate::storage::StorageLocation;
    match location {
        StorageLocation::Local { dir } => PlacementStorage {
            kind: "local".to_owned(),
            dir: Some(dir.clone()),
            bucket: None,
            prefix: None,
            region: None,
            endpoint: None,
            credentials: false,
        },
        StorageLocation::S3(s3) => PlacementStorage {
            kind: "s3".to_owned(),
            dir: None,
            bucket: Some(s3.bucket.clone()),
            prefix: s3.prefix.clone(),
            region: Some(s3.region.clone()),
            endpoint: s3.endpoint.clone(),
            credentials: s3.access_key_id.is_some(),
        },
    }
}

pub(super) fn describe(row: TenantRow, placements: &[PlacementRow]) -> Tenant {
    let placement = placements
        .iter()
        .find(|placement| placement.id == row.placement_id)
        .map_or_else(|| PlacementId::from_uuid(row.placement_id).to_string(), |p| p.name.clone());
    Tenant {
        id: row.id,
        slug: row.slug,
        name: row.name,
        status: row.status,
        read_only: row.read_only,
        parent_id: row.parent_id,
        placement,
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
    /// Parent tenant, for chains.
    pub parent_id: Option<Uuid>,
    /// Name of the placement for its data; `main` (the platform's database) when omitted.
    pub placement: Option<String>,
}

impl NewTenant {
    /// A tenant with a slug and a name, in the platform's own database and without a parent.
    pub fn new(slug: impl Into<String>, name: impl Into<String>) -> Self {
        Self { slug: slug.into(), name: name.into(), parent_id: None, placement: None }
    }

    /// Sets [`parent_id`](Self::parent_id).
    #[must_use]
    pub const fn parent_id(mut self, parent_id: Option<Uuid>) -> Self {
        self.parent_id = parent_id;
        self
    }

    /// Sets [`placement`](Self::placement).
    #[must_use]
    pub fn placement(mut self, placement: Option<String>) -> Self {
        self.placement = placement;
        self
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
    /// `true`: the tenant can only read (its users still sign in and export their data), every
    /// change is refused with `403 tenant_read_only`; `false`: writable again. Independent of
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
    /// Only tenants in this state: `provisioning`, `active`, `suspended`, `maintenance` or
    /// `moving`.
    pub status: Option<String>,
    /// Only children of this tenant.
    pub parent_id: Option<Uuid>,
    /// Only read-only tenants (`true`) or writable ones (`false`).
    pub read_only: Option<bool>,
    /// Only tenants whose placement is of this kind: `shared` or `dedicated`.
    #[param(example = "dedicated")]
    pub placement_kind: Option<String>,
    /// Only tenants whose placement is in this state: `ready`, `behind` (migrations pending) or
    /// `migrating`.
    #[param(example = "behind")]
    pub schema_state: Option<String>,
    /// Only tenants whose subscription is in this state: `trialing`, `active`, `past_due`,
    /// `suspended`, `canceled` or `deleted`. Subscriptions come with the plans module (step 35);
    /// without it no tenant has one, so the page is empty.
    #[param(example = "past_due")]
    pub subscription_status: Option<String>,
    /// `true`: only tenants close to a limit of their plan. Limits come with the plans module
    /// (step 35); without it no tenant has limits, so the page is empty. `false` filters nothing.
    pub near_limit: Option<bool>,
    /// Related records to add to each tenant under `expanded`, comma-separated: `placement`,
    /// `subscription`, `usage`. Fetched for the whole page at once.
    #[param(example = "placement,subscription")]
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

    /// Sets [`parent_id`](Self::parent_id).
    #[must_use]
    pub const fn parent_id(mut self, parent_id: Uuid) -> Self {
        self.parent_id = Some(parent_id);
        self
    }

    /// Sets [`read_only`](Self::read_only).
    #[must_use]
    pub const fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = Some(read_only);
        self
    }

    /// Sets [`placement_kind`](Self::placement_kind).
    #[must_use]
    pub fn placement_kind(mut self, placement_kind: impl Into<String>) -> Self {
        self.placement_kind = Some(placement_kind.into());
        self
    }

    /// Sets [`schema_state`](Self::schema_state).
    #[must_use]
    pub fn schema_state(mut self, schema_state: impl Into<String>) -> Self {
        self.schema_state = Some(schema_state.into());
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
