//! Copying configuration into a sandbox (step 38).
//!
//! - A module declares [`SandboxCopy`] through `contribute::<dyn SandboxCopy>`: the `kernel.sandbox_copy` job calls them
//!   in registration order, after seeding the new tenant's data for the sandbox and before staff can enter. It
//!   copies CONFIGURATION only; never users, buyers, orders, accounting documents, notifications, private
//!   files, or secrets. A copy gets a new ID; it is linked to the original by [`link_copy`] (table
//!   `kernel_sandbox_links`), so a rerun creates no duplicate and references between records follow the
//!   original ([`copied`]).

use crate::time::Timestamp;
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

use crate::access::Principal;
use crate::db::{Queries as _, TenantKey};
use crate::error::Error;
use crate::tenancy::TenantContext;

/// A row of the table `kernel_sandbox_links` (migration `m0038_create_sandbox_tables`).
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_sandbox_links", scope = tenant)]
pub(crate) struct LinkRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// The sandbox that owns the row.
    pub tenant_id: TenantKey,
    /// Record kind `<module>.<kind>`.
    pub kind: String,
    /// The record in the sandbox.
    pub record_id: Uuid,
    /// The original record at the real tenant it was copied from.
    pub source_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Options when creating a sandbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SandboxOptions {
    /// Maximum number of products to copy (0 when not given).
    pub products: u32,
}

/// What one copy receives.
#[non_exhaustive]
pub struct CopyContext<'a> {
    /// The real tenant (read).
    pub source: &'a TenantContext,
    /// The sandbox (write, through the module's service).
    pub sandbox: &'a TenantContext,
    pub options: SandboxOptions,
    /// The actor of the copy job: every permission inside the sandbox (the sandbox belongs to the tenant
    /// itself, and the job was created by the tenant owner). Never used at the real tenant.
    pub principal: &'a Principal,
}

/// A module copies its configuration into the sandbox.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait SandboxCopy: Send + Sync {
    /// Copies configuration from `context.source` to `context.sandbox`; returns the number of records copied
    /// this time. Must be re-runnable: a record already copied ([`copied`]) is skipped. Never copies personal
    /// data, transactions or secrets.
    async fn copy(&self, context: &CopyContext<'_>) -> Result<u64, Error>;
}

/// Registry of the copies of every module, filled once after every module starts. Cheap to clone.
#[derive(Clone, Default)]
pub(crate) struct SandboxCatalog(Arc<OnceLock<CatalogInner>>);

struct CatalogInner {
    copies: Vec<(&'static str, Arc<dyn SandboxCopy>)>,
    /// The published authenticator: says whether a chosen `role_id` is a role of the tenant.
    authenticator: Option<Arc<dyn crate::access::Authenticator>>,
}

impl SandboxCatalog {
    pub(crate) fn fill(
        &self,
        copies: Vec<(&'static str, Arc<dyn SandboxCopy>)>,
        authenticator: Option<Arc<dyn crate::access::Authenticator>>,
    ) {
        let _ = self.0.set(CatalogInner { copies, authenticator });
    }

    pub(crate) fn authenticator(&self) -> Option<Arc<dyn crate::access::Authenticator>> {
        self.0.get().and_then(|inner| inner.authenticator.clone())
    }

    pub(crate) fn copies(&self) -> Vec<(&'static str, Arc<dyn SandboxCopy>)> {
        self.0.get().map(|inner| inner.copies.clone()).unwrap_or_default()
    }
}

fn now() -> Timestamp {
    Timestamp::now()
}

/// Records that sandbox record `record_id` is a copy of `source_id` (kind `kind`). Calling again adds no
/// second row.
pub async fn link_copy(
    sandbox: &TenantContext,
    kind: &str,
    record_id: Uuid,
    source_id: Uuid,
) -> Result<(), Error> {
    let at = now();
    let row = LinkRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(sandbox.id()),
        kind: kind.to_owned(),
        record_id,
        source_id: Some(source_id),
        created_at: at,
        updated_at: at,
    };
    let write = sandbox.db().begin_write().await?;
    write
        .insert(row)
        .on_conflict_do_nothing([
            LinkRow::TENANT_ID.key(),
            LinkRow::KIND.key(),
            LinkRow::RECORD_ID.key(),
        ])
        .exec()
        .await?;
    write.commit().await?;
    Ok(())
}

/// The copy in the sandbox of the original record `source_id` (kind `kind`), if already copied.
pub async fn copied(
    sandbox: &TenantContext,
    kind: &str,
    source_id: Uuid,
) -> Result<Option<Uuid>, Error> {
    Ok(sandbox
        .db()
        .read()
        .find::<LinkRow>()
        .filter(LinkRow::KIND.eq(kind.to_owned()))
        .filter(LinkRow::SOURCE_ID.eq(Some(source_id)))
        .one()
        .await?
        .map(|row| row.record_id))
}

impl super::service::TenantSandboxes {
    /// Copies the kernel's configuration and then every module's from `source` to `sandbox`.
    pub(super) async fn copy_configuration(
        &self,
        source: &TenantContext,
        sandbox: &TenantContext,
        options: SandboxOptions,
    ) -> Result<(), Error> {
        let mut copied = crate::tenancy::settings::copy_plain(source, sandbox).await?;
        // Bên làm của job: mọi permission, chỉ ở sandbox (bản sao của chính khách).
        // `in_tenant`: quyết định quyền theo đơn vị tra cây của sandbox.
        let principal = Principal::with_all_permissions(Uuid::nil()).in_tenant(sandbox.id());
        let context = CopyContext { source, sandbox, options, principal: &principal };
        for (module, copy) in self.catalog.copies() {
            let count = copy.copy(&context).await.inspect_err(|error| {
                tracing::warn!(module, sandbox_id = %sandbox.id(), code = error.code(), "sandbox copy failed");
            })?;
            copied += count;
        }
        tracing::info!(sandbox_id = %sandbox.id(), copied, "sandbox configuration copied");
        Ok(())
    }
}
