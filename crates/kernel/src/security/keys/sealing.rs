//! How a data key row is sealed: the associated data (AAD) of a retired key also binds its retirement (and the last
//! sequence number it protected), so someone who can write to the database cannot un-retire a key or move its
//! retirement point by editing `retired_at` / `retired_sequence` — the key would no longer open.
//!
//! Keys retired before this binding were sealed like active keys: when the retired AAD does not open one whose
//! `retired_sequence` is empty, the active AAD is tried (only for those).

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query, UpdateStatement};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::aead::framed;
use super::provider::WrapKey;
use super::schema::DATA_KEYS;
use super::store::{DataKeys, KeyKind, data_key_aad, select};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::TenantId;
use crate::time::Timestamp;

/// Whether a key row is active, or retired (with the last sequence number it protected, if recorded).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Sealing {
    Active,
    Retired(Option<i64>),
}

impl Sealing {
    /// The sealing a row of `kernel_data_keys` claims (`retired_at`, `retired_sequence`).
    pub(super) fn of_row(row: &sea_orm::QueryResult) -> Result<Self, Error> {
        let retired = row.try_get::<Option<Timestamp>>("", "retired_at")?.is_some();
        let sequence = row.try_get::<Option<i64>>("", "retired_sequence")?;
        Ok(if retired { Sealing::Retired(sequence) } else { Sealing::Active })
    }

    /// The key that wraps a row of `kernel_data_keys` of `tenant` and `kind`: the installation key when the row says so
    /// (`wrapped_with`, a key of a retained table wrapped again when its tenant was erased), else the one `kind`
    /// decides. Editing the column only makes the key unreadable: the other key cannot open what one wrapped.
    pub(super) fn wrap_of(
        row: &sea_orm::QueryResult,
        kind: KeyKind,
        tenant: TenantId,
    ) -> Result<WrapKey, Error> {
        match row.try_get::<Option<String>>("", "wrapped_with")?.as_deref() {
            None => Ok(kind.wrapped_with(tenant)),
            Some(INSTALLATION) => Ok(WrapKey::Installation),
            Some(other) => Err(Error::internal(format!("unknown data key wrapping `{other}`"))),
        }
    }
}

/// `kernel_data_keys.wrapped_with` of a key wrapped again with the installation key (see [`Sealing::wrap_of`]).
pub(super) const INSTALLATION: &str = "installation";

/// AAD of a data key sealed as `sealing`.
pub(super) fn aad(
    id: Uuid,
    tenant: TenantId,
    purpose: &str,
    kind: KeyKind,
    sealing: Sealing,
) -> Vec<u8> {
    match sealing {
        Sealing::Active => data_key_aad(id, tenant, purpose, kind),
        Sealing::Retired(sequence) => {
            let sequence = sequence.map(|sequence| sequence.to_string()).unwrap_or_default();
            framed(&[&data_key_aad(id, tenant, purpose, kind), b"retired", sequence.as_bytes()])
        }
    }
}

impl DataKeys {
    /// Opens the sealed key of row `id` claiming `sealing`; `wrapped`: the key that wrapped it and the wrapped value.
    /// Returns the key and the AAD it was sealed with.
    pub(super) async fn unseal(
        &self,
        id: Uuid,
        tenant: TenantId,
        purpose: &str,
        kind: KeyKind,
        sealing: Sealing,
        wrapped: (WrapKey, &str),
    ) -> Result<(Zeroizing<Vec<u8>>, Vec<u8>), Error> {
        let (with, sealed) = wrapped;
        let provider = self.provider().await?;
        let claimed = aad(id, tenant, purpose, kind, sealing);
        match provider.unwrap(with, &claimed, sealed).await {
            Ok(key) => Ok((key, claimed)),
            // Khoá nghỉ trước khi có ràng buộc này (không ghi số thứ tự) được bọc như khoá đang hoạt động.
            Err(error) if sealing == Sealing::Retired(None) => {
                let legacy = aad(id, tenant, purpose, kind, Sealing::Active);
                match provider.unwrap(with, &legacy, sealed).await {
                    Ok(key) => Ok((key, legacy)),
                    Err(_) => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }

    /// The statements that retire the active key of (`tenant`, `purpose`, `kind`) on `database`, sealing it again
    /// with its retirement (`last_sequence`) in the AAD. The provider is called here, before any write transaction;
    /// each statement changes the row only if it is still active and unchanged.
    pub(super) async fn retirement(
        &self,
        database: &Database,
        tenant: TenantId,
        purpose: &str,
        kind: KeyKind,
        last_sequence: Option<i64>,
    ) -> Result<Vec<UpdateStatement>, Error> {
        let rows = database.write().query_all(&select(tenant, purpose, kind, true)).await?;
        let provider = self.provider().await?;
        let mut updates = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("", "id")?;
            let sealed: String = row.try_get("", "sealed_key")?;
            let with = Sealing::wrap_of(&row, kind, tenant)?;
            let (key, _) =
                self.unseal(id, tenant, purpose, kind, Sealing::Active, (with, &sealed)).await?;
            let retired = aad(id, tenant, purpose, kind, Sealing::Retired(last_sequence));
            let resealed = provider.wrap(with, &retired, &key).await?;
            updates.push(
                Query::update()
                    .table(Alias::new(DATA_KEYS))
                    .value(Alias::new("retired_at"), Timestamp::now())
                    .value(Alias::new("retired_sequence"), last_sequence)
                    .value(Alias::new("sealed_key"), resealed)
                    .and_where(Expr::col(Alias::new("id")).eq(id))
                    .and_where(Expr::col(Alias::new("sealed_key")).eq(sealed))
                    .and_where(Expr::col(Alias::new("retired_at")).is_null())
                    .to_owned(),
            );
        }
        Ok(updates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aad_rang_buoc_viec_nghi_va_so_thu_tu() {
        let (id, tenant) = (Uuid::now_v7(), TenantId::from_uuid(Uuid::now_v7()));
        let of = |sealing| aad(id, tenant, "audit.chain", KeyKind::Chain, sealing);
        assert_eq!(of(Sealing::Active), data_key_aad(id, tenant, "audit.chain", KeyKind::Chain));
        assert_ne!(of(Sealing::Active), of(Sealing::Retired(None)));
        assert_ne!(of(Sealing::Retired(None)), of(Sealing::Retired(Some(2))));
        assert_ne!(of(Sealing::Retired(Some(2))), of(Sealing::Retired(Some(3))));
    }
}
