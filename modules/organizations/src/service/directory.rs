//! `OrgService` cài các trait công bố cho module khác và kernel (`OrgDirectory`, `TenantSeed`, `OrgNodes`), cùng bộ
//! đếm hạn mức số nút: tách khỏi `service.rs` cho file ngắn. Module con của `service` nên dùng được hàm riêng tư.

use autoxide_kernel::db::{Queries, count};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};

use super::{OrgService, UnitRow, to_unit};
use crate::api::{OrgDirectory, Unit, UnitStatus};

/// Khách mới bắt đầu với nút gốc (gọi khi tạo khách; chạy lại được).
#[autoxide_kernel::async_trait]
impl autoxide_kernel::tenancy::TenantSeed for OrgService {
    async fn seed(&self, tenant: &TenantContext) -> Result<(), Error> {
        self.ensure_root(tenant).await.map(|_| ())
    }
}

#[autoxide_kernel::async_trait]
impl OrgDirectory for OrgService {
    async fn unit(&self, tenant: &TenantContext, id: OrgId) -> Result<Option<Unit>, Error> {
        let row =
            tenant.db().read().find::<UnitRow>().filter(UnitRow::ID.eq(id.as_uuid())).one().await?;
        // Khách mặc định của bản cài một khách không qua bước tạo khách (seed) nên nút gốc có thể
        // chưa có: module khác hỏi nút gốc (vd `ledger` mở sổ) thì tạo, như `root()`.
        if row.is_none() && id == root_of(tenant.id()) {
            return Ok(Some(to_unit(&self.ensure_root(tenant).await?)));
        }
        Ok(row.map(|row| to_unit(&row)))
    }

    async fn units(&self, tenant: &TenantContext, ids: &[OrgId]) -> Result<Vec<Unit>, Error> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = tenant
            .db()
            .read()
            .find::<UnitRow>()
            .filter(UnitRow::ID.is_in(ids.iter().map(|id| id.as_uuid())))
            .all()
            .await?;
        let mut found: Vec<Unit> = rows.iter().map(to_unit).collect();
        // Như `unit`: nút gốc của khách mặc định tạo khi được hỏi tới lần đầu.
        let root = root_of(tenant.id());
        if ids.contains(&root) && !found.iter().any(|unit| unit.id == root) {
            found.push(to_unit(&self.ensure_root(tenant).await?));
        }
        Ok(found)
    }

    async fn root(&self, tenant: &TenantContext) -> Result<Unit, Error> {
        Ok(to_unit(&self.ensure_root(tenant).await?))
    }

    async fn ancestors(&self, tenant: &TenantContext, id: OrgId) -> Result<Vec<Unit>, Error> {
        Ok(self.lineage(tenant, id).await?.iter().map(to_unit).collect())
    }

    async fn is_within(
        &self,
        tenant: &TenantContext,
        id: OrgId,
        root: OrgId,
    ) -> Result<bool, Error> {
        OrgTree::is_within(&tenant.db().read(), tenant.id(), id, &[root]).await
    }

    async fn setting(
        &self,
        tenant: &TenantContext,
        id: OrgId,
        key: &str,
    ) -> Result<Option<crate::api::EffectiveSetting>, Error> {
        if self.catalog.get(key).is_none() {
            return Err(crate::settings::setting_unknown(key));
        }
        Ok(self.resolve_settings(tenant, id, Some(key)).await?.into_iter().next())
    }

    async fn opening_hours(
        &self,
        tenant: &TenantContext,
        id: OrgId,
    ) -> Result<Option<Vec<crate::api::OpeningRange>>, Error> {
        self.opening_ranges(tenant, id.as_uuid()).await
    }
}

/// Phần hẹp kernel cần về cây tổ chức (`OrgNodes`): vd gắn tên miền với một cửa hàng. Nút lưu trữ
/// không còn dùng được.
#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::tenancy::OrgNodes for OrgService {
    async fn has_node(&self, tenant: &TenantContext, org: OrgId) -> Result<bool, Error> {
        let found = tenant
            .db()
            .read()
            .find::<UnitRow>()
            .filter(UnitRow::ID.eq(org.as_uuid()))
            .one()
            .await?;
        Ok(found.is_some_and(|unit| unit.status != UnitStatus::Archived.as_str()))
    }
}

/// Bộ đếm thật cho job đối soát của `plans`: số nút không lưu trữ, trừ gốc.
pub(crate) struct UnitCounter;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::entitlement::UsageCounter for UnitCounter {
    async fn count(&self, tenant: &TenantContext) -> Result<i64, Error> {
        tenant
            .db()
            .read()
            .find::<UnitRow>()
            .filter(UnitRow::PARENT_ID.is_not_null())
            .filter(UnitRow::STATUS.ne(UnitStatus::Archived.as_str().to_owned()))
            .count()
            .await
    }

    async fn count_parts(
        &self,
        tenant: &TenantContext,
    ) -> Result<std::collections::BTreeMap<String, i64>, Error> {
        // Một câu `GROUP BY` theo loại, không tải từng nút.
        let counts: Vec<(String, i64)> = tenant
            .db()
            .read()
            .find::<UnitRow>()
            .filter(UnitRow::PARENT_ID.is_not_null())
            .filter(UnitRow::STATUS.ne(UnitStatus::Archived.as_str().to_owned()))
            .select((UnitRow::UNIT_TYPE, count()))
            .group_by(UnitRow::UNIT_TYPE)
            .all()
            .await?;
        let parts: std::collections::BTreeMap<String, i64> = counts.into_iter().collect();
        Ok(parts)
    }
}
