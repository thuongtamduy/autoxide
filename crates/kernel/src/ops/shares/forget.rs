// Dọn chia sẻ khi bản ghi hay chủ thể biến mất (xoá bản ghi, xoá người dùng / role / nút / key, xoay key). Tách khỏi
// `shares.rs` theo trách nhiệm.

use uuid::Uuid;

use super::Shares;
use crate::access::share::ShareRow;
use crate::access::{ShareKind, ShareSubject};
use crate::db::Queries as _;
use crate::error::Error;
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

impl Shares {
    /// Removes every share of record `id` of kind `kind` (call it in the transaction that deletes the record).
    pub async fn forget_object(
        transaction: &crate::db::TenantTx,
        _tenant: &TenantContext,
        kind: &ShareKind,
        id: Uuid,
    ) -> Result<(), Error> {
        transaction
            .delete::<ShareRow>()
            .filter(ShareRow::OBJECT_KIND.eq(kind.name().to_owned()))
            .filter(ShareRow::OBJECT_ID.eq(id))
            .exec()
            .await?;
        Ok(())
    }

    /// Shortens every share to subject `subject` so it ends at `until` at the latest (an API key replaced by a
    /// rotation: its records end with it).
    pub async fn expire_subject(
        transaction: &crate::db::TenantTx,
        _tenant: &TenantContext,
        subject: ShareSubject,
        until: Timestamp,
    ) -> Result<(), Error> {
        transaction
            .update::<ShareRow>()
            .set(ShareRow::EXPIRES_AT, Some(until))
            .filter(ShareRow::SUBJECT_KIND.eq(subject.kind().to_owned()))
            .filter(ShareRow::SUBJECT_ID.eq(subject.id()))
            .filter(
                crate::db::Cond::any()
                    .with(ShareRow::EXPIRES_AT.is_null())
                    .with(ShareRow::EXPIRES_AT.gt(Some(until))),
            )
            .exec()
            .await?;
        Ok(())
    }

    /// Removes every share to subject `subject` (a deleted user, role, unit or API key).
    pub async fn forget_subject(
        transaction: &crate::db::TenantTx,
        _tenant: &TenantContext,
        subject: ShareSubject,
    ) -> Result<(), Error> {
        transaction
            .delete::<ShareRow>()
            .filter(ShareRow::SUBJECT_KIND.eq(subject.kind().to_owned()))
            .filter(ShareRow::SUBJECT_ID.eq(subject.id()))
            .exec()
            .await?;
        Ok(())
    }

    /// Withdraws every share `user` made through temporary access (an activated eligible role, see
    /// [`Principal::with_temporary_access`](crate::access::Principal::with_temporary_access)): call it in the
    /// transaction that ends that access before its time (revoked, deactivated). Shares made then already end with the
    /// access, so only an early end needs this. All of them go, also those made while another temporary access of the
    /// same person still runs (which part of their access a share came from is not known: closed rather than open).
    /// Records `kernel.share_revoked` for each, with `actor` (who ended the access). Returns how many were withdrawn.
    pub async fn withdraw_temporary(
        &self,
        transaction: &crate::db::TenantTx,
        tenant: &TenantContext,
        actor: crate::event::Actor,
        user: Uuid,
    ) -> Result<u64, Error> {
        let rows = transaction
            .find::<ShareRow>()
            .filter(ShareRow::GRANTED_BY.eq(user))
            .filter(ShareRow::TEMPORARY_UNTIL.is_not_null())
            .all()
            .await?;
        if rows.is_empty() {
            return Ok(0);
        }
        transaction
            .delete::<ShareRow>()
            .filter(ShareRow::GRANTED_BY.eq(user))
            .filter(ShareRow::TEMPORARY_UNTIL.is_not_null())
            .exec()
            .await?;
        for row in &rows {
            self.outbox
                .record(
                    transaction,
                    tenant,
                    actor,
                    Some(format!("{}:{}", row.object_kind, row.object_id)),
                    &super::Revoked(super::changed(&super::Share::from(row.clone()))),
                )
                .await?;
        }
        Ok(rows.len() as u64)
    }
}
