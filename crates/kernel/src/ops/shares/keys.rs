// Chia sẻ cho API key "chỉ bản ghi đã chọn": kiểm lúc tạo key, ghi trong transaction của key, đọc lại. Tách khỏi
// `shares.rs` theo trách nhiệm; là module con nên dùng được phần riêng của `Shares`.

use uuid::Uuid;

use super::{Granted, Shares, changed, require_guard, upsert};
use crate::access::share::ShareRow;
use crate::access::{Principal, ShareKind, ShareSubject};
use crate::db::Queries as _;
use crate::error::{Error, FieldError};
use crate::event::Actor;
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

/// The records an API key "for selected records only" will reach, checked against its owner's access by
/// [`Shares::prepare_for_key`]; written by [`Shares::grant_to_key`] in the key's transaction.
#[derive(Debug, Clone, Default)]
pub struct KeyShares(Vec<(ShareKind, Uuid, &'static str, crate::access::OrgTarget)>);

impl KeyShares {
    /// How many records were chosen.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether no record was chosen.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Shares {
    /// Checks the records `records` (`(kind, id, relation)`) an API key "for selected records only" will reach:
    /// the key's owner `owner` must be able to share each one with that relation (through their own scope).
    /// Problems are reported together, on fields `records[<index>]`.
    pub async fn prepare_for_key(
        &self,
        tenant: &TenantContext,
        owner: &Principal,
        records: &[(String, Uuid, String)],
    ) -> Result<KeyShares, Error> {
        let mut problems = Vec::new();
        let mut chosen: Vec<(ShareKind, Uuid, &str, crate::access::OrgTarget)> =
            Vec::with_capacity(records.len());
        for (index, (kind, id, relation)) in records.iter().enumerate() {
            let field = format!("records[{index}]");
            let Some((declared, _, _)) = self.kinds.get(kind) else {
                problems.push(FieldError::new(
                    &field,
                    "kind_unknown",
                    "is a record kind that cannot be shared",
                ));
                continue;
            };
            let Some(relation) = declared.relation(relation) else {
                problems.push(FieldError::new(
                    &field,
                    "relation_unknown",
                    "names a relation the kind does not have",
                ));
                continue;
            };
            let allowed = match self.require_manage(tenant, owner, &declared, *id).await {
                Ok(target) => match match require_guard(owner, &declared, target) {
                    Ok(()) => self.require_relation(tenant, owner, target, relation).await,
                    Err(error) => Err(error),
                } {
                    Ok(()) => Some(target),
                    Err(error) if error.kind() == crate::error::ErrorKind::Forbidden => None,
                    Err(error) => return Err(error),
                },
                Err(error)
                    if matches!(
                        error.kind(),
                        crate::error::ErrorKind::NotFound | crate::error::ErrorKind::Forbidden
                    ) =>
                {
                    None
                }
                Err(error) => return Err(error),
            };
            let Some(target) = allowed else {
                problems.push(FieldError::new(
                    &field,
                    "not_shareable",
                    "is a record you cannot share with this relation (missing, or beyond your own access)",
                ));
                continue;
            };
            if !chosen
                .iter()
                .any(|(k, i, r, _)| k.name() == declared.name() && i == id && *r == relation.name())
            {
                chosen.push((declared, *id, relation.name(), target));
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        Ok(KeyShares(chosen))
    }

    /// Writes the records of API key `key` (from [`prepare_for_key`](Self::prepare_for_key)) in the key's write
    /// transaction, until `expires_at` (the key's expiry) — and no later than the temporary access `granted_by` holds
    /// now (an activated role), like any share; such shares are withdrawn when that access ends early
    /// ([`withdraw_temporary`](Self::withdraw_temporary)). 409 `kernel.share_access_ended` when that access ended or
    /// changed since `granted_by` was let in.
    pub async fn grant_to_key(
        &self,
        transaction: &crate::db::TenantTx,
        tenant: &TenantContext,
        key: Uuid,
        granted_by: &Principal,
        shares: &KeyShares,
        expires_at: Option<Timestamp>,
    ) -> Result<(), Error> {
        if !shares.is_empty() {
            self.keep_temporary_access(transaction, tenant, granted_by).await?;
        }
        let temporary_until = granted_by.temporary_until();
        let expires_at = match (expires_at, temporary_until) {
            (Some(at), Some(until)) => Some(Ord::min(at, until)),
            (at, until) => at.or(until),
        };
        let granting = super::Granting { expires_at, by: granted_by.user_id(), temporary_until };
        for (kind, id, relation, target) in &shares.0 {
            let super::Upserted { share, changed: wrote, .. } = upsert(
                transaction,
                tenant,
                kind,
                *id,
                ShareSubject::ApiKey(key),
                relation,
                granting,
            )
            .await?;
            if !wrote {
                continue;
            }
            self.outbox
                .record(
                    transaction,
                    tenant,
                    Actor::from(granted_by),
                    Some(format!("{}:{id}", kind.name())),
                    &Granted(changed(&share)),
                )
                .await?;
            // Như `grant`: loại đồng bộ ngoại tuyến thì một dòng thay đổi để thiết bị dùng key nhận bản ghi ngay.
            if let Some((log, resource)) = self.kinds.synced(kind.name()) {
                log.changed(transaction, tenant, &resource, *id, *target).await?;
            }
        }
        Ok(())
    }

    /// The records shared with API key `key`, as `(kind, id, relation)`, by kind then id.
    pub async fn of_key(
        &self,
        tenant: &TenantContext,
        key: Uuid,
    ) -> Result<Vec<(String, Uuid, String)>, Error> {
        // `read_latest()`: xoay key chép danh sách này sang key mới (một lần ghi): bản sao đọc trễ còn thấy chia sẻ vừa thu
        // hồi khỏi key cũ và chép nó sống lại trên key mới.
        let rows = tenant
            .db()
            .read_latest()
            .find::<ShareRow>()
            .filter(ShareRow::SUBJECT_KIND.eq("api_key".to_owned()))
            .filter(ShareRow::SUBJECT_ID.eq(key))
            .filter(ShareRow::ENDED_AT.is_null())
            .all()
            .await?;
        let mut records: Vec<_> =
            rows.into_iter().map(|row| (row.object_kind, row.object_id, row.relation)).collect();
        records.sort();
        Ok(records)
    }
}
