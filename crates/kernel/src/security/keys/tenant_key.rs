//! The tenant key as each database records it (`kernel_tenant_keys`): created and recorded, checked against the key
//! provider.

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, OnConflict, Query};

use super::errors;
use super::provider::KeyCheck;
use super::schema::TENANT_KEYS;
use super::store::{DataKeys, TenantKeyState, lock};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::TenantId;
use crate::time::Timestamp;

impl DataKeys {
    /// Creates the key of `tenant` in the provider (if missing) and records its check value on `database`;
    /// never replaces a recorded key. The caller holds the tenant, so that no erasure runs meanwhile
    /// (`TenantAdmin::init_key`, a provisioning).
    pub async fn init_tenant(
        &self,
        database: &Database,
        tenant: TenantId,
    ) -> Result<KeyCheck, Error> {
        let provider = self.provider().await?;
        if let Some((_, check, destroyed)) = read_tenant_key(database, tenant).await? {
            if destroyed {
                return Err(errors::tenant_key_missing(tenant));
            }
            return match provider.tenant_key_check(tenant).await? {
                Some(found) if found.matches(&check) => Ok(check),
                _ => Err(errors::tenant_key_missing(tenant)),
            };
        }
        // Khoá bền trên đĩa (hay đã có trong KMS) trước khi database ghi nhận dấu vân tay.
        let check = provider.create_tenant_key(tenant).await?;
        let insert = Query::insert()
            .into_table(Alias::new(TENANT_KEYS))
            .columns(["tenant_id", "provider", "check_value", "created_at"].map(Alias::new))
            .values([
                tenant.as_uuid().into(),
                provider.name().into(),
                check.as_str().into(),
                Timestamp::now().into(),
            ])
            .map_err(|error| Error::internal(error.to_string()))?
            .on_conflict(OnConflict::column(Alias::new("tenant_id")).do_nothing().to_owned())
            .to_owned();
        database.write().execute(&insert).await?;
        match read_tenant_key(database, tenant).await? {
            Some((_, recorded, false)) if recorded.matches(&check) => Ok(check),
            _ => Err(errors::tenant_key_missing(tenant)),
        }
    }

    /// State of the key of `tenant` (for `autoxide keys status` and `autoxide doctor`).
    pub async fn tenant_key_state(
        &self,
        database: &Database,
        tenant: TenantId,
    ) -> Result<TenantKeyState, Error> {
        let Some((_, check, destroyed)) = read_tenant_key(database, tenant).await? else {
            return Ok(TenantKeyState::None);
        };
        if destroyed {
            return Ok(TenantKeyState::Destroyed);
        }
        Ok(match self.provider().await?.tenant_key_check(tenant).await {
            Ok(Some(found)) if found.matches(&check) => TenantKeyState::Ready,
            _ => TenantKeyState::Missing,
        })
    }

    /// Drops what this process keeps in memory about the keys of `tenant`.
    pub(super) fn forget(&self, tenant: TenantId) {
        lock(&self.0.verified).remove(&tenant);
        lock(&self.0.opened).retain(|(_, (owner, _, _), _, _), _| *owner != tenant);
        lock(&self.0.active).retain(|(owner, _, _), _| *owner != tenant);
    }

    /// The tenant key recorded on `database` must be the one the provider holds; checked once per process.
    pub(super) async fn verify_tenant_key(
        &self,
        database: &Database,
        tenant: TenantId,
    ) -> Result<(), Error> {
        if lock(&self.0.verified).contains(&tenant) {
            return Ok(());
        }
        self.confirm_tenant_key(database, tenant).await.map(|_| ())
    }

    /// As [`verify_tenant_key`](Self::verify_tenant_key), asked again whatever this process remembers; returns the check
    /// value of the key.
    pub(super) async fn confirm_tenant_key(
        &self,
        database: &Database,
        tenant: TenantId,
    ) -> Result<KeyCheck, Error> {
        let Some((_, recorded, destroyed)) = read_tenant_key(database, tenant).await? else {
            return Err(errors::tenant_key_not_initialized(tenant));
        };
        let found = match destroyed {
            false => self.provider().await?.tenant_key_check(tenant).await.unwrap_or_default(),
            true => None,
        };
        if found.is_some_and(|found| found.matches(&recorded)) {
            lock(&self.0.verified).insert(tenant);
            return Ok(recorded);
        }
        lock(&self.0.verified).remove(&tenant);
        Err(errors::tenant_key_missing(tenant))
    }
}

/// (provider, check value, destroyed) of the key of `tenant` recorded on `database`.
async fn read_tenant_key(
    database: &Database,
    tenant: TenantId,
) -> Result<Option<(String, KeyCheck, bool)>, Error> {
    let query = Query::select()
        .columns(["provider", "check_value", "destroyed_at"].map(Alias::new))
        .from(Alias::new(TENANT_KEYS))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .to_owned();
    let Some(row) = database.write().query_one(&query).await? else { return Ok(None) };
    Ok(Some((
        row.try_get("", "provider")?,
        KeyCheck::new(row.try_get::<String>("", "check_value")?),
        row.try_get::<Option<Timestamp>>("", "destroyed_at")?.is_some(),
    )))
}
