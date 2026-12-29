//! Setting levels: the default ones and a tenant's own. Both are one row of `kernel_tenant_limits`, written under the
//! lock of the tenant's row in `kernel_tenants`, with an event under the platform tenant in the same transaction.

use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::LimitService;
use super::rows::TenantLimitsRow;
use super::view::{DefaultLimits, Levels, TenantLimits, decode_levels, encode_levels};
use crate::db::{Queries as _, TenantKey};
use crate::error::{Error, FieldError};
use crate::event::{Actor, Event, EventInfo};
use crate::tenancy::admin::TenantRow;
use crate::tenancy::{DEFAULT_TENANT, TenantId, TenantStatus};
use crate::time::Timestamp;

pub(crate) const LIMITS_CHANGED: EventInfo = EventInfo::of::<LimitsChanged>(
    "The default limit levels, or a tenant's own, changed (`before`, `after`).",
);

/// Most limit keys in one map of levels.
const MAX_LEVELS: usize = 500;

/// Payload of `kernel.limits_changed`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct LimitsChanged {
    /// The tenant whose own levels changed; `null`: the default levels.
    tenant_id: Option<Uuid>,
    /// The levels before the change; empty: none were set.
    #[schema(value_type = std::collections::BTreeMap<String, Option<i64>>)]
    before: Levels,
    /// The levels after the change; empty: none is set any more.
    #[schema(value_type = std::collections::BTreeMap<String, Option<i64>>)]
    after: Levels,
}

impl Event for LimitsChanged {
    const NAME: &'static str = "kernel.limits_changed";
}

/// `limits_platform_tenant` (409).
fn platform_tenant() -> Error {
    Error::conflict(
        "limits_platform_tenant",
        "The platform tenant is never limited. Set the default levels with `PUT /api/v1/kernel/limits`.",
    )
}

impl LimitService {
    /// Problems of limit levels (`limits`).
    fn check_levels(&self, levels: &Levels) -> Result<(), Error> {
        let mut problems = Vec::new();
        if levels.len() > MAX_LEVELS {
            problems.push(FieldError::new("limits", "length", "must set at most 500 limits"));
        }
        for (key, level) in levels {
            if self.catalog.limit(key).is_none() {
                problems.push(
                    FieldError::new(
                        "limits",
                        "unknown",
                        "`{key}` is not a limit this installation declares; see `GET /api/v1/kernel/modules`",
                    )
                    .with_param("key", key),
                );
            }
            if level.is_some_and(|level| level < 0) {
                problems.push(
                    FieldError::new(
                        "limits",
                        "range",
                        "the level of `{key}` must be 0 or more, or `null` for unlimited",
                    )
                    .with_param("key", key),
                );
            }
        }
        if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
    }

    /// Tenant `id_or_slug`, which must exist and be neither deleted nor merged into another tenant.
    pub(crate) async fn tenant(&self, id_or_slug: &str) -> Result<TenantId, Error> {
        let plane = self.plane();
        let read = plane.read();
        let query = read.find::<TenantRow>();
        let found = match id_or_slug.parse::<Uuid>() {
            Ok(id) => query.filter(TenantRow::ID.eq(id)).one().await?,
            Err(_) => query.filter(TenantRow::SLUG.eq(id_or_slug.to_owned())).one().await?,
        };
        match found {
            Some(row)
                if row.status != TenantStatus::Deleted.as_str()
                    && row.status != TenantStatus::Merged.as_str() =>
            {
                Ok(TenantId::from_uuid(row.id))
            }
            _ => Err(crate::tenancy::errors::tenant_not_found(id_or_slug)),
        }
    }

    /// The default levels.
    pub(crate) async fn defaults(&self) -> Result<DefaultLimits, Error> {
        let plane = self.plane();
        let row =
            plane.tenant(DEFAULT_TENANT).read_latest().find::<TenantLimitsRow>().one().await?;
        Ok(match row {
            Some(row) => DefaultLimits {
                limits: decode_levels(&row.limits)?,
                version: Some(crate::version::etag(row.updated_at)),
            },
            None => DefaultLimits { limits: Levels::new(), version: None },
        })
    }

    /// Replaces the default levels; `expected`: the version read (`If-Match`).
    pub(crate) async fn set_defaults(
        &self,
        actor: Actor,
        levels: Levels,
        expected: Option<Timestamp>,
    ) -> Result<DefaultLimits, Error> {
        self.write(actor, DEFAULT_TENANT, levels, expected).await?;
        // Khách vốn không bị giới hạn chưa có sổ: đếm lại ở nền (có thể rất nhiều khách).
        self.reconcile_soon();
        self.defaults().await
    }

    /// Replaces the own levels of `tenant`, then reconciles its usage (a tenant that was unlimited had no ledger).
    /// `expected`: the version read (`If-Match`).
    pub(crate) async fn set_tenant(
        &self,
        actor: Actor,
        tenant: TenantId,
        levels: Levels,
        expected: Option<Timestamp>,
    ) -> Result<TenantLimits, Error> {
        if tenant == DEFAULT_TENANT {
            return Err(platform_tenant());
        }
        self.write(actor, tenant, levels, expected).await?;
        // Lỗi đối soát chỉ ghi log, job định kỳ làm lại.
        if let Err(error) = self.reconcile_tenant(tenant).await {
            tracing::warn!(tenant_id = %tenant, code = error.code(), error = %error, "usage not reconciled after a limit change; the upkeep job retries");
        }
        self.status(tenant).await
    }

    /// Writes the row of `tenant` (removed when `levels` is empty) and records the event.
    async fn write(
        &self,
        actor: Actor,
        tenant: TenantId,
        levels: Levels,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        self.check_levels(&levels)?;
        let now = Timestamp::now();
        let plane = self.plane();
        let db = plane.tenant(tenant);
        let tx = db.begin_write().await?;
        // Khoá dòng khách tới hết transaction: hai lần đặt mức cho cùng một khách xếp hàng, và lượt xoá hẳn khách không
        // chen giữa để lại dòng mồ côi. SQLite: transaction ghi đã giữ cả database.
        let row = tx
            .find::<TenantRow>()
            .for_update()
            .filter(TenantRow::ID.eq(tenant.as_uuid()))
            .one()
            .await?;
        still_live(row.as_ref(), tenant)?;
        let before = tx.find::<TenantLimitsRow>().one().await?;
        if expected.is_some() && expected != before.as_ref().map(|row| row.updated_at) {
            return Err(crate::version::changed());
        }
        let previous = match &before {
            Some(row) => decode_levels(&row.limits)?,
            None => Levels::new(),
        };
        if previous == levels {
            return Ok(());
        }
        match &before {
            Some(row) if levels.is_empty() => {
                tx.delete::<TenantLimitsRow>()
                    .filter(TenantLimitsRow::ID.eq(row.id))
                    .exec()
                    .await?;
            }
            Some(row) => {
                tx.update::<TenantLimitsRow>()
                    .set(TenantLimitsRow::LIMITS, encode_levels(&levels)?)
                    .set(TenantLimitsRow::UPDATED_AT, now)
                    .filter(TenantLimitsRow::ID.eq(row.id))
                    .exec()
                    .await?;
            }
            None => {
                tx.insert(TenantLimitsRow {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant),
                    limits: encode_levels(&levels)?,
                    created_at: now,
                    updated_at: now,
                })
                .exec()
                .await?;
            }
        }
        let own = (tenant != DEFAULT_TENANT).then(|| tenant.as_uuid());
        let event = LimitsChanged { tenant_id: own, before: previous, after: levels };
        let subject = format!("kernel.tenant:{}", tenant.as_uuid());
        self.outbox
            .record(
                &crate::db::Raw::of(&tx.transaction),
                &self.registry.default_tenant(),
                actor,
                Some(subject),
                &event,
            )
            .await?;
        tx.commit().await?;
        self.cache.clear();
        tracing::info!(tenant_id = %tenant, "limit levels changed");
        Ok(())
    }
}

/// Refuses a tenant that is gone (deleted or merged: `tenant_not_found`) or set aside to be deleted
/// (`tenant_status_final`).
fn still_live(row: Option<&TenantRow>, tenant: TenantId) -> Result<(), Error> {
    let status = row.map(|row| (TenantStatus::parse(&row.status), &row.status));
    match status {
        None | Some((Some(TenantStatus::Deleted | TenantStatus::Merged), _)) => {
            Err(crate::tenancy::errors::tenant_not_found(&tenant.to_string()))
        }
        Some((Some(found), status)) if found.is_final() => {
            Err(crate::tenancy::errors::tenant_status_final(status))
        }
        Some(_) => Ok(()),
    }
}
