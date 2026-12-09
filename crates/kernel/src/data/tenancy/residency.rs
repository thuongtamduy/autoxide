//! Per-tenant data residency: a tenant can require its data to stay in one country
//! (`kernel_tenants.data_residency`, e.g. `VN`; Law on Cybersecurity 116/2025/QH15 and its implementing decree; to be
//! checked against the original texts); each placement records the country where its server is
//! (`kernel_placements.country_code`).
//!
//! - Setting a requirement for a tenant whose current placement has an unknown or different country → rejected
//!   (`tenant_residency_violation`), nothing is written.
//! - Moving a tenant to a placement that does not meet it → the move is blocked with the same error code
//!   (`moves.rs`).
//! - Removing the requirement (`None`) is always allowed.
//!
//! Both columns are control plane; country codes are ISO 3166-1 alpha-2, uppercase.

use crate::migration::{Alter, Plan};

use super::admin::{PlacementRow, TenantRow, plane};
use super::{DatabaseRegistry, Placements, TenantId, errors};
use crate::db::Queries as _;
use crate::error::{Error, FieldError};
use uuid::Uuid;

/// Where a tenant's data is stored.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Residency {
    pub tenant: TenantId,
    /// Country where the tenant requires its data to stay (ISO 3166-1 alpha-2), `None` when not required.
    pub required: Option<String>,
    /// Name of the placement that holds the tenant's data.
    pub placement: String,
    /// Country of that placement; `None` when nobody has recorded it.
    pub placement_country: Option<String>,
}

impl Residency {
    /// Meets the requirement: none is required, or the placement is in exactly that country.
    pub fn compliant(&self) -> bool {
        match &self.required {
            None => true,
            Some(required) => self.placement_country.as_deref() == Some(required.as_str()),
        }
    }
}

/// Normalizes a country code: two letters → uppercase; a wrong form → a validation error on field `field`.
pub fn parse_country(raw: &str, field: &str) -> Result<String, Error> {
    let code = raw.trim().to_ascii_uppercase();
    if code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_uppercase()) {
        Ok(code)
    } else {
        Err(Error::validation(vec![FieldError::new(
            field,
            "invalid",
            "must be a two-letter ISO 3166-1 country code, e.g. `VN`",
        )]))
    }
}

/// Whether placement `target` meets the tenant's requirement `required`; if not → an error.
pub(super) fn check_target(
    required: Option<&str>,
    target_country: Option<&str>,
) -> Result<(), Error> {
    match required {
        Some(required) if target_country != Some(required) => {
            Err(errors::tenant_residency_violation(required))
        }
        _ => Ok(()),
    }
}

impl DatabaseRegistry {
    async fn residency_of(&self, row: TenantRow) -> Result<Residency, Error> {
        let placement = plane(self.control())
            .read()
            .find::<PlacementRow>()
            .filter(PlacementRow::ID.eq(row.placement_id))
            .one()
            .await?
            .ok_or_else(|| Error::internal("a tenant points to a missing placement"))?;
        Ok(Residency {
            tenant: TenantId::from_uuid(row.id),
            required: row.data_residency,
            placement: placement.name,
            placement_country: placement.country_code,
        })
    }

    /// Where the data of tenant `tenant` is stored.
    pub async fn residency(&self, tenant: TenantId) -> Result<Residency, Error> {
        let row = plane(self.control())
            .read()
            .find::<TenantRow>()
            .filter(TenantRow::ID.eq(tenant.as_uuid()))
            .one()
            .await?
            .ok_or_else(|| errors::tenant_not_found(&tenant.to_string()))?;
        self.residency_of(row).await
    }

    /// Sets (`Some("VN")`) or removes (`None`) the storage-location requirement of tenant `tenant`. If the
    /// current placement does not meet it → `tenant_residency_violation` (409), nothing is written. The
    /// caller checks permission (platform staff only).
    pub async fn set_residency(
        &self,
        tenant: TenantId,
        country: Option<&str>,
    ) -> Result<Residency, Error> {
        let country = country.map(|raw| parse_country(raw, "data_residency")).transpose()?;
        let current = self.residency(tenant).await?;
        check_target(country.as_deref(), current.placement_country.as_deref())?;
        let plane = plane(self.control());
        let tx = plane.begin_write().await?;
        tx.update::<TenantRow>()
            .set(TenantRow::DATA_RESIDENCY, country.clone())
            .filter(TenantRow::ID.eq(tenant.as_uuid()))
            .exec()
            .await?;
        tx.commit().await?;
        Ok(Residency { required: country, ..current })
    }

    /// The storage location of every tenant that is not deleted and not a sandbox, with or without a requirement
    /// (for `autoxide doctor`: a requirement that is not met, or a tenant under a law that needs one but has
    /// none), by id.
    pub async fn residencies(&self) -> Result<Vec<Residency>, Error> {
        let plane = plane(self.control());
        let read = plane.read();
        let rows = read
            .find::<TenantRow>()
            .filter(TenantRow::STATUS.ne(super::TenantStatus::Deleted.as_str().to_owned()))
            .order_asc(TenantRow::ID)
            .all()
            .await?;
        // Sandbox (bản thử của một khách) không có yêu cầu nơi lưu riêng: bỏ qua.
        let sandboxes: std::collections::HashSet<Uuid> = read
            .find::<super::sandbox::entity::SandboxRow>()
            .filter(super::sandbox::entity::SandboxRow::KIND.eq("sandbox".to_owned()))
            .select((super::sandbox::entity::SandboxRow::ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        // Mọi placement một lần (ít dòng), không hỏi lại theo từng khách.
        let placements: std::collections::HashMap<Uuid, PlacementRow> = read
            .find::<PlacementRow>()
            .all()
            .await?
            .into_iter()
            .map(|placement| (placement.id, placement))
            .collect();
        let mut all = Vec::with_capacity(rows.len());
        for row in rows.into_iter().filter(|row| !sandboxes.contains(&row.id)) {
            let placement = placements
                .get(&row.placement_id)
                .ok_or_else(|| Error::internal("a tenant points to a missing placement"))?;
            all.push(Residency {
                tenant: TenantId::from_uuid(row.id),
                required: row.data_residency,
                placement: placement.name.clone(),
                placement_country: placement.country_code.clone(),
            });
        }
        Ok(all)
    }
}

#[cfg_attr(not(feature = "host"), allow(dead_code))]
impl Placements {
    /// Records the country of placement `name`'s server (`None` = unknown). If a tenant there has a storage
    /// requirement different from the new country → `tenant_residency_violation`, nothing is written.
    pub async fn set_country(&self, name: &str, country: Option<&str>) -> Result<(), Error> {
        let country = country.map(|raw| parse_country(raw, "country")).transpose()?;
        let plane = plane(self.registry().control());
        let row = plane
            .read()
            .find::<PlacementRow>()
            .filter(PlacementRow::NAME.eq(name.to_owned()))
            .one()
            .await?
            .ok_or_else(|| errors::tenant_placement_not_found(name))?;
        let tenants = plane
            .read()
            .find::<TenantRow>()
            .filter(TenantRow::PLACEMENT_ID.eq(row.id))
            .filter(TenantRow::DATA_RESIDENCY.is_not_null())
            .all()
            .await?;
        for found in &tenants {
            check_target(found.data_residency.as_deref(), country.as_deref())?;
        }
        let tx = plane.begin_write().await?;
        tx.update::<PlacementRow>()
            .set(PlacementRow::COUNTRY_CODE, country)
            .filter(PlacementRow::ID.eq(row.id))
            .exec()
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

// --- Migration ------------------------------------------------------------------------------

/// `kernel_placements.country_code`, `kernel_tenants.data_residency` (TEXT NULL). Does not edit the migration
/// that created those tables.
pub(crate) struct AddDataResidency;

impl crate::migration::Migration for AddDataResidency {
    fn name(&self) -> &'static str {
        "m0021_data_residency"
    }

    fn up(&self, plan: &mut Plan) {
        use crate::migration::schema;
        plan.alter_table(
            Alter::table("kernel_placements")
                .add_column(schema::string_len_null("country_code", 2)),
        );
        plan.alter_table(
            Alter::table("kernel_tenants").add_column(schema::string_len_null("data_residency", 2)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("kernel_tenants").drop_column("data_residency"));
        plan.alter_table(Alter::table("kernel_placements").drop_column("country_code"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ma_nuoc_chuan_hoa_va_kiem_noi_luu() {
        assert_eq!(parse_country(" vn ", "x").unwrap(), "VN");
        assert!(parse_country("VNM", "x").is_err());
        assert!(parse_country("V1", "x").is_err());
        assert!(check_target(None, None).is_ok());
        assert!(check_target(Some("VN"), Some("VN")).is_ok());
        let error = check_target(Some("VN"), None).unwrap_err();
        assert_eq!(error.code(), "tenant_residency_violation");
        assert!(check_target(Some("VN"), Some("SG")).is_err());
        let residency = Residency {
            tenant: crate::tenancy::DEFAULT_TENANT,
            required: Some("VN".into()),
            placement: "main".into(),
            placement_country: Some("SG".into()),
        };
        assert!(!residency.compliant());
        assert!(Residency { required: None, ..residency.clone() }.compliant());
    }
}
