//! The hold of an erasure on its tenant: its lease ([`lease`]), kept until the erasure is over.

use jiff::SignedDuration;
use sea_orm::{ConnectionTrait, DatabaseTransaction};
use uuid::Uuid;

use super::pending::{status_of, tenant_erase_provisioning};
use super::tenant_not_suspended;
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::admin::{TenantAdmin, TenantRow};
use crate::tenancy::fence::Fence;
use crate::tenancy::hold::Holder;
use crate::tenancy::lease;
use crate::time::Timestamp;
use crate::transfer::same_database;

/// How old an answer of [`Erasing::check`] may be when it is acted on: half of what the check extends the lease by.
const FRESH: SignedDuration = SignedDuration::from_secs(lease::LEASE.as_secs() as i64 / 2);

/// The erasure of tenant `tenant` (as read when it began) by the party `holder` of its lease.
pub(super) struct Erasing<'a> {
    pub(super) admin: &'a TenantAdmin,
    pub(super) tenant: &'a TenantRow,
    pub(super) holder: Uuid,
}

impl Erasing<'_> {
    /// Extends the lease; an error once another party took it or the tenant is served again. A database that does not
    /// answer is only logged: the next one tries again.
    pub(super) async fn keep(&self) -> Result<(), Error> {
        let control = self.admin.registry().control().write();
        match self.renew(control).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(self.lost(control).await?),
            Err(error) => {
                tracing::warn!(tenant_id = %self.tenant.id, error = %error, "cannot extend the tenant lease");
                Ok(())
            }
        }
    }

    async fn renew<C: ConnectionTrait>(&self, control: &C) -> Result<bool, Error> {
        lease::renew(control, self.tenant.id, self.holder, &[&self.tenant.status]).await
    }

    /// Why the lease is not this party's any more.
    async fn lost<C: ConnectionTrait>(&self, control: &C) -> Result<Error, Error> {
        let status = status_of(control, self.tenant.id).await?;
        Ok(if status.as_ref() == Some(&self.tenant.status) {
            tenant_erase_provisioning("provisioning")
        } else {
            tenant_not_suspended()
        })
    }

    /// Refused once this party lost the lease, or the tenant is not as it was when the erasure began. The row of the tenant stays locked until the end of the transaction of `control`.
    pub(super) async fn check<C: ConnectionTrait>(&self, control: &C) -> Result<(), Error> {
        if !self.renew(control).await? {
            return Err(self.lost(control).await?);
        }
        Ok(())
    }

    /// Commits `transaction`, which deletes rows of the tenant, only while [`check`](Self::check) passes. `at_control`: it is
    /// on the control database ([`TenantAdmin::at_control`]).
    pub(super) async fn commit(
        &self,
        transaction: DatabaseTransaction,
        at_control: bool,
    ) -> Result<(), Error> {
        let control = self.admin.registry().control();
        let fence = Fence::open(control, transaction, at_control).await?;
        self.check(fence.at_control()).await?;
        fence.commit().await
    }
}

#[async_trait::async_trait]
impl Holder for Erasing<'_> {
    async fn still_held(&self) -> Result<(), Error> {
        let asked = Timestamp::now();
        self.check(self.admin.registry().control().write()).await?;
        // Câu trả lời đọc muộn (máy đứng lâu ngay sau khi hỏi) không còn đúng: lease vừa gia hạn có thể đã hết và bên khác đã
        // nhận khách. Còn trong nửa hạn thì chắc chắn chưa ai nhận được.
        let late = Timestamp::now().duration_since(asked);
        if (SignedDuration::ZERO..FRESH).contains(&late) {
            Ok(())
        } else {
            Err(tenant_erase_provisioning("provisioning"))
        }
    }
}

impl TenantAdmin {
    /// Whether `database` is the control database; asked before a write transaction opens there (SQLite has one write
    /// connection).
    pub(super) async fn at_control(&self, database: &Database) -> Result<bool, Error> {
        same_database(self.registry().control(), database)
            .await
            .map_err(|error| Error::internal(error.to_string()))
    }
}
