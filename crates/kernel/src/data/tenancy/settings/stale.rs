//! Stored tenant settings that nothing declares any more: the module that declared them was removed from the
//! program, or renamed / dropped the setting. They cannot be read, changed or removed through the API (every
//! route answers `tenant_setting_unknown`), yet they stay in the database — secrets included. This finds them in
//! every tenant and removes them (`autoxide tenant settings prune`), recording `kernel.setting_changed` like a
//! `DELETE` does (actor: the system, since an operator runs it on the server), so the audit log shows what was
//! removed and when.

// Cài đặt của module ĐANG TẮT (có trong chương trình, chế độ "nghỉ") không bao giờ bị coi là thừa: bật lại module thì
// nó dùng lại được. Sổ khai báo (`Catalog`) chỉ có module đang bật, nên bên gọi truyền tên module đang tắt vào `keep`.

use super::*;
use sea_orm::sea_query::ExprTrait as _;

/// A stored setting of one tenant that no running module declares.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StaleSetting {
    /// The tenant that stores it.
    pub tenant_id: TenantId,
    /// Short name of the tenant.
    pub tenant: String,
    /// Name of the setting (`<module>.<key>`).
    pub name: String,
    /// The stored value is a secret (encrypted); it is never returned.
    pub secret: bool,
}

/// What [`StaleTenantSettings::find`] / [`StaleTenantSettings::prune`] found or removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct StaleReport {
    /// The stale settings, by tenant then name.
    pub settings: Vec<StaleSetting>,
    /// Tenants that could not be opened (a placement out of reach…) and were NOT looked at: run again once they
    /// can be.
    pub skipped_tenants: u64,
}

/// Finds and removes stored tenant settings that no module declares (platform operators, through the CLI).
pub struct StaleTenantSettings {
    service: Arc<SettingsService>,
    registry: DatabaseRegistry,
}

impl std::fmt::Debug for StaleTenantSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StaleTenantSettings").finish_non_exhaustive()
    }
}

impl StaleTenantSettings {
    pub(crate) fn new(service: Arc<SettingsService>, registry: DatabaseRegistry) -> Self {
        StaleTenantSettings { service, registry }
    }

    /// The stale settings of every tenant, by tenant then name. `keep`: names of modules that are in the program
    /// but turned off — their settings are kept. Changes nothing.
    pub async fn find(&self, keep: &[&str]) -> Result<StaleReport, Error> {
        let tenants = self.tenants().await?;
        let mut found = Vec::new();
        for tenant in tenants.settings_of {
            // Bản mới nhất, không bản sao đọc trễ: danh sách này dẫn tới lần xoá ngay sau.
            let rows = tenant.db().read_latest().find::<SettingRow>().all().await?;
            found.extend(self.stale_of(&tenant, &rows, keep));
        }
        Ok(StaleReport { settings: found, skipped_tenants: tenants.skipped })
    }

    /// Removes the stale settings of every tenant (see [`find`](Self::find)) and returns what was removed. Each
    /// tenant in one write transaction, which also records `kernel.setting_changed` (`set: false`) per setting. On
    /// an error the tenants before it stay pruned; running again is safe.
    pub async fn prune(&self, keep: &[&str]) -> Result<StaleReport, Error> {
        let tenants = self.tenants().await?;
        let mut removed = Vec::new();
        for tenant in tenants.settings_of {
            // Đọc lại trong transaction ghi: một lần đặt cài đặt xen giữa không bị xoá nhầm theo danh sách cũ.
            let transaction = tenant.db().begin_write().await?;
            let rows = transaction.find::<SettingRow>().all().await?;
            let stale = self.stale_of(&tenant, &rows, keep);
            if stale.is_empty() {
                continue;
            }
            for setting in &stale {
                transaction
                    .delete::<SettingRow>()
                    .filter(SettingRow::NAME.eq(setting.name.clone()))
                    .exec()
                    .await?;
                let event = SettingChanged { name: setting.name.clone(), set: false };
                self.service
                    .outbox
                    .record(
                        &transaction,
                        &tenant,
                        Actor::system(),
                        Some(subject(&setting.name)),
                        &event,
                    )
                    .await?;
            }
            transaction.commit().await?;
            self.service.forget(tenant.id());
            tracing::info!(
                tenant_id = %tenant.id(),
                settings = stale.len(),
                "removed tenant settings no module declares"
            );
            removed.extend(stale);
        }
        Ok(StaleReport { settings: removed, skipped_tenants: tenants.skipped })
    }

    /// Every tenant that still has data, and how many of them could not be opened (`all_tenants` skips those with
    /// only a log line: a report saying "nothing left" must not hide them).
    async fn tenants(&self) -> Result<Tenants, Error> {
        let opened = self.registry.all_tenants().await?;
        if self.registry.mode() != crate::tenancy::TenancyMode::Multi {
            return Ok(Tenants { settings_of: opened, skipped: 0 });
        }
        // tenant-scope: đếm mọi khách của sổ khách (bảng control plane), để biết bao nhiêu khách không mở được.
        let count = sea_orm::sea_query::Query::select()
            .expr_as(
                sea_orm::sea_query::Expr::cust("COUNT(*)"),
                sea_orm::sea_query::Alias::new("n"),
            )
            .from(sea_orm::sea_query::Alias::new("kernel_tenants"))
            .and_where(
                sea_orm::sea_query::Expr::col(sea_orm::sea_query::Alias::new("status"))
                    .is_not_in(["deleted", "merged"]),
            )
            .to_owned();
        let row =
            sea_orm::ConnectionTrait::query_one(self.registry.control().fresh_connection(), &count)
                .await?;
        let total: i64 = match row {
            Some(row) => row.try_get("", "n")?,
            None => 0,
        };
        let skipped = u64::try_from(total).unwrap_or_default().saturating_sub(opened.len() as u64);
        Ok(Tenants { settings_of: opened, skipped })
    }

    fn stale_of(
        &self,
        tenant: &TenantContext,
        rows: &[SettingRow],
        keep: &[&str],
    ) -> Vec<StaleSetting> {
        let declared = self.service.catalog.all();
        let mut stale: Vec<StaleSetting> = rows
            .iter()
            .filter(|row| !declared.iter().any(|setting| setting.name == row.name))
            .filter(|row| {
                let module = row.name.split('.').next().unwrap_or_default();
                !keep.contains(&module)
            })
            .map(|row| StaleSetting {
                tenant_id: tenant.id(),
                tenant: tenant.slug().to_owned(),
                name: row.name.clone(),
                secret: row.secret,
            })
            .collect();
        stale.sort_by(|a, b| a.name.cmp(&b.name));
        stale
    }
}

/// The tenants a run looks at.
struct Tenants {
    settings_of: Vec<TenantContext>,
    skipped: u64,
}
