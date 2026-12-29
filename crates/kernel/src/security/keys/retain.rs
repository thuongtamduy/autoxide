//! Data keys of retained tables when their tenant is erased (`Manifest::retained_keys`).
//!
//! Erasing a tenant destroys its tenant key, which makes every data key it wrapped unreadable. Rows the law requires
//! to keep (accounting documents: Accounting Law 88/2015/QH13 Article 41) may hold values sealed with such keys; before
//! the tenant key is destroyed, the keys of the declared purposes are wrapped again with the installation key
//! (`kernel_data_keys.wrapped_with = 'installation'`, the same associated data), and only they stay in
//! `kernel_data_keys`. Every other key of the tenant is deleted.

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{
    Alias, DeleteStatement, Expr, ExprTrait as _, Order, Query, UpdateStatement,
};
use uuid::Uuid;

use super::provider::WrapKey;
use super::schema::DATA_KEYS;
use super::sealing::{INSTALLATION, Sealing};
use super::store::{DataKeys, DataKeysOn, KeyKind, lock};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::TenantId;

impl DataKeys {
    /// Wraps again with the installation key every data key of `tenant` on `database` whose purpose is in `purposes`
    /// and that the tenant key wraps; returns how many. Run before the tenant key is destroyed. Safe to run again:
    /// keys already wrapped again are left alone. The provider is called outside any write transaction.
    pub(crate) async fn retain(
        &self,
        database: &Database,
        tenant: TenantId,
        purposes: &[&str],
    ) -> Result<u64, Error> {
        if purposes.is_empty() {
            return Ok(0);
        }
        let query = Query::select()
            .columns(
                [
                    "id",
                    "purpose",
                    "kind",
                    "sealed_key",
                    "retired_at",
                    "retired_sequence",
                    "wrapped_with",
                ]
                .map(Alias::new),
            )
            .from(Alias::new(DATA_KEYS))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
            .and_where(Expr::col(Alias::new("purpose")).is_in(purposes.iter().copied()))
            .and_where(Expr::col(Alias::new("wrapped_with")).is_null())
            .order_by(Alias::new("id"), Order::Asc)
            .to_owned();
        let rows = database.write().query_all(&query).await?;
        let mut count = 0;
        for row in rows {
            let id: Uuid = row.try_get("", "id")?;
            let purpose: String = row.try_get("", "purpose")?;
            let kind_name: String = row.try_get("", "kind")?;
            let kind = KeyKind::parse(&kind_name)
                .ok_or_else(|| Error::internal(format!("unknown data key kind `{kind_name}`")))?;
            // Khoá đã bọc bằng khoá bản cài theo loại (`chain`, `sign`): giữ dòng là đủ.
            let with = Sealing::wrap_of(&row, kind, tenant)?;
            if with == WrapKey::Installation {
                continue;
            }
            // Khoá của khách mất hay bị thay: không bọc lại được — dừng, không huỷ khoá (dữ liệu phải giữ sẽ mất).
            self.verify_tenant_key(database, tenant).await?;
            let sealing = Sealing::of_row(&row)?;
            let sealed: String = row.try_get("", "sealed_key")?;
            let (key, aad) =
                self.unseal(id, tenant, &purpose, kind, sealing, (with, &sealed)).await?;
            let provider = self.provider().await?;
            let fresh = provider.wrap(WrapKey::Installation, &aad, &key).await?;
            // Mở lại trước khi ghi: giá trị mới phải mở ra đúng khoá cũ.
            let reopened = provider.unwrap(WrapKey::Installation, &aad, &fresh).await?;
            if reopened.as_slice() != key.as_slice() {
                return Err(Error::internal("wrapping a retained data key again changed the key"));
            }
            let update = Query::update()
                .table(Alias::new(DATA_KEYS))
                .value(Alias::new("sealed_key"), fresh)
                .value(Alias::new("wrapped_with"), INSTALLATION)
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .and_where(Expr::col(Alias::new("sealed_key")).eq(sealed))
                .and_where(Expr::col(Alias::new("wrapped_with")).is_null())
                .to_owned();
            // Dòng vừa đổi (`rotate-kek` bọc lại, máy chủ khác cho nghỉ): dừng, xoá lại thì làm lại — không để sót khoá
            // còn bọc bằng khoá của khách (huỷ khoá sau đó làm mất dữ liệu phải giữ).
            if database.write().execute(&update).await?.rows_affected() == 0 {
                return Err(super::errors::data_key_changed());
            }
            count += 1;
        }
        if count > 0 {
            tracing::info!(tenant_id = %tenant, keys = count, "data keys of retained tables wrapped with the installation key");
        }
        Ok(count)
    }

    /// Destroys the key of `tenant` (crypto-shredding): data keys it wrapped cannot be opened any more, also
    /// in backups of the database. Keys wrapped with the installation key (the audit chain) stay usable. Writes nothing to
    /// the database: the erasure of the tenant deletes the row of its key together with its other rows.
    ///
    /// `allowed` is asked, after the version of the key was read, whether it is still the caller's to destroy. Once
    /// another party may take the tenant over, that party gets the key with a new version
    /// ([`KeyProvider::create_tenant_key`]), so however late the deletion runs it never destroys a key in use.
    pub async fn destroy_tenant<F: Future<Output = Result<(), Error>> + Send>(
        &self,
        tenant: TenantId,
        allowed: impl Fn() -> F + Send,
    ) -> Result<(), Error> {
        let provider = self.provider().await?;
        // Phiên bản đổi mà vẫn được phép huỷ: `keys rotate-kek` vừa bọc lại khoá. Đọc lại rồi hỏi lại.
        let mut tries = 0;
        while let Some(version) = provider.tenant_key_version(tenant).await? {
            allowed().await?;
            if provider.destroy_tenant_key(tenant, &version).await? {
                break;
            }
            tries += 1;
            if tries == 5 {
                return Err(super::errors::data_key_changed());
            }
        }
        lock(&self.0.verified).remove(&tenant);
        lock(&self.0.opened).clear();
        lock(&self.0.active).retain(|(owner, _, _), _| *owner != tenant);
        Ok(())
    }
}

/// Number of data keys of `tenant` of the purposes in `retained` still wrapped with the tenant key: checked in the
/// erasure transaction (must be 0, else a key created or changed after [`DataKeys::retain`] would be lost).
pub(crate) fn unretained_count(
    tenant: TenantId,
    retained: &[&str],
) -> sea_orm::sea_query::SelectStatement {
    Query::select()
        .expr(Expr::col(Alias::new("id")).count())
        .from(Alias::new(DATA_KEYS))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .and_where(Expr::col(Alias::new("purpose")).is_in(retained.iter().copied()))
        .and_where(Expr::col(Alias::new("wrapped_with")).is_null())
        .and_where(
            Expr::col(Alias::new("kind"))
                .is_in([KeyKind::Data, KeyKind::Lock, KeyKind::Index].map(KeyKind::as_str)),
        )
        .to_owned()
}

/// Records the key of `tenant` as destroyed (`kernel_tenant_keys.destroyed_at`), in the erasure transaction before
/// [`unretained_count`]: creating a data key wrapped with the tenant key updates the same row in its own transaction
/// and needs it not destroyed (`DataKeys` key creation), so the two run one after the other on both databases — a
/// key created first is seen by the count, one created after is refused. The erasure then deletes the row itself in the
/// same transaction (the mark only matters while it is open, as the row lock), and removes the key from the key provider
/// after the commit ([`DataKeys::destroy_tenant`]).
pub(crate) fn mark_tenant_key_destroyed(tenant: TenantId) -> UpdateStatement {
    Query::update()
        .table(Alias::new(super::schema::TENANT_KEYS))
        .value(Alias::new("destroyed_at"), crate::time::Timestamp::now())
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .and_where(Expr::col(Alias::new("destroyed_at")).is_null())
        .to_owned()
}

/// Holds the key row of `tenant` (an update that changes nothing) while it is not destroyed: the first statement of the
/// transaction that creates a data key wrapped with the tenant key, which fails when it changes no row. Same row, same
/// order as [`mark_tenant_key_destroyed`] in the erasure (Postgres READ COMMITTED: the update waits for the row lock,
/// then checks its condition on the newest row), so no such key is created after the erasure counted the keys to keep,
/// and the two cannot deadlock.
pub(crate) fn hold_tenant_key(tenant: TenantId) -> UpdateStatement {
    Query::update()
        .table(Alias::new(super::schema::TENANT_KEYS))
        .value(Alias::new("tenant_id"), Expr::col(Alias::new("tenant_id")))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .and_where(Expr::col(Alias::new("destroyed_at")).is_null())
        .to_owned()
}

/// Deletes every data key of `tenant` except the purposes in `retained` (run in the erasure transaction, after
/// [`DataKeys::retain`]).
pub(crate) fn delete_unretained(tenant: TenantId, retained: &[&str]) -> DeleteStatement {
    let mut delete = Query::delete();
    delete
        .from_table(Alias::new(DATA_KEYS))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()));
    if !retained.is_empty() {
        delete.and_where(Expr::col(Alias::new("purpose")).is_not_in(retained.iter().copied()));
    }
    delete.to_owned()
}

impl DataKeysOn {
    /// Deletes every key of (`purpose`, `kind`) of this tenant, retired ones included; returns how many. What they
    /// protected can no longer be opened, also in backups of the database. For a module whose retained rows of an
    /// erased tenant reached the end of their retention period (`Manifest::retained_keys`); never for data still kept.
    pub async fn discard(&self, purpose: &str, kind: KeyKind) -> Result<u64, Error> {
        super::store::check_purpose(purpose)?;
        let delete = Query::delete()
            .from_table(Alias::new(DATA_KEYS))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(self.tenant.as_uuid()))
            .and_where(Expr::col(Alias::new("purpose")).eq(purpose))
            .and_where(Expr::col(Alias::new("kind")).eq(kind.as_str()))
            .to_owned();
        let deleted = self.database.write().execute(&delete).await?.rows_affected();
        let inner = &self.keys.0;
        lock(&inner.active).remove(&(self.tenant, purpose.to_owned(), kind));
        lock(&inner.opened).retain(|(_, (tenant, held, held_kind), _, _), _| {
            !(*tenant == self.tenant && held == purpose && *held_kind == kind)
        });
        Ok(deleted)
    }
}
