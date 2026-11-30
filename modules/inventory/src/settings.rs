//! Kho phục vụ một cửa hàng (`inventory_sources`) và cách cửa hàng chọn kho
//! (`inventory_settings`); quản trị chỗ giữ (xem, gỡ kẹt bằng tay).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::api::{ReleaseReason, Reservation, ReservationStatus};
use crate::entity::{reservation, settings, source};
use crate::permissions::{ADJUST, RESERVATIONS_READ, SETTINGS_MANAGE};
use crate::reservations::{load, not_found};
use crate::service::{InventoryService, fail_if_any, now, readable, writable};

/// Số kho tối đa phục vụ một cửa hàng.
const MAX_SOURCES: usize = 100;

/// Một kho phục vụ cửa hàng.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceInput {
    pub warehouse_org_id: Uuid,
    pub priority: i32,
    pub active: bool,
}

/// Cách cửa hàng chọn kho.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct StoreSettings {
    pub prefer_nearby: bool,
    pub allow_split: bool,
}

impl InventoryService {
    pub(crate) async fn sources(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        selling: Uuid,
    ) -> Result<Vec<SourceInput>, Error> {
        let db = tenant.db();
        let read = db.read();
        principal.require_at(&read, &SETTINGS_MANAGE, crate::service::at(selling)).await?;
        let rows = read
            .find::<source::Model>()
            .filter(source::Model::SELLING_ORG_ID.eq(selling))
            .order_asc(source::Model::PRIORITY)
            .order_asc(source::Model::ID)
            .all()
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| SourceInput {
                warehouse_org_id: row.warehouse_org_id,
                priority: row.priority,
                active: row.active,
            })
            .collect())
    }

    pub(crate) async fn set_sources(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        selling: Uuid,
        sources: Vec<SourceInput>,
    ) -> Result<Vec<SourceInput>, Error> {
        let mut problems = Vec::new();
        if sources.len() > MAX_SOURCES {
            problems.push(
                FieldError::new("sources", "length", "must hold at most {max} warehouses")
                    .with_param("max", MAX_SOURCES),
            );
        }
        let mut seen = std::collections::BTreeSet::new();
        for (index, item) in sources.iter().enumerate() {
            if !seen.insert(item.warehouse_org_id) {
                problems.push(FieldError::new(
                    format!("sources[{index}].warehouse_org_id"),
                    "duplicate",
                    "lists the same warehouse twice",
                ));
            }
        }
        fail_if_any(problems)?;
        for item in &sources {
            self.check_stock_unit(tenant, item.warehouse_org_id).await?;
        }
        let transaction = tenant.db().begin_write().await?;
        writable(principal, &transaction, &SETTINGS_MANAGE, selling).await?;
        transaction
            .delete::<source::Model>()
            .filter(source::Model::SELLING_ORG_ID.eq(selling))
            .exec()
            .await?;
        for item in &sources {
            transaction
                .insert(source::Model {
                    id: Uuid::now_v7(),
                    tenant_id: tenant.id().into(),
                    selling_org_id: selling,
                    warehouse_org_id: item.warehouse_org_id,
                    priority: item.priority,
                    active: item.active,
                })
                .exec()
                .await?;
        }
        transaction.commit().await?;
        self.sources(tenant, principal, selling).await
    }

    pub(crate) async fn store_settings(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
    ) -> Result<StoreSettings, Error> {
        let db = tenant.db();
        let read = db.read();
        principal.require_at(&read, &SETTINGS_MANAGE, crate::service::at(org)).await?;
        let row =
            read.find::<settings::Model>().filter(settings::Model::ORG_ID.eq(org)).one().await?;
        Ok(row.map_or_else(StoreSettings::default, |row| StoreSettings {
            prefer_nearby: row.prefer_nearby,
            allow_split: row.allow_split,
        }))
    }

    pub(crate) async fn set_store_settings(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
        input: StoreSettings,
    ) -> Result<StoreSettings, Error> {
        let transaction = tenant.db().begin_write().await?;
        writable(principal, &transaction, &SETTINGS_MANAGE, org).await?;
        transaction
            .insert(settings::Model {
                id: Uuid::now_v7(),
                tenant_id: tenant.id().into(),
                org_id: org,
                prefer_nearby: input.prefer_nearby,
                allow_split: input.allow_split,
                province_code: None,
                pickup: false,
                updated_at: now(),
            })
            .on_conflict_update(
                [settings::Model::TENANT_ID.key(), settings::Model::ORG_ID.key()],
                [
                    settings::Model::PREFER_NEARBY.updated(),
                    settings::Model::ALLOW_SPLIT.updated(),
                    settings::Model::UPDATED_AT.updated(),
                ],
            )
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(input)
    }

    pub(crate) async fn list_reservations(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        order: Option<Uuid>,
        status: Option<ReservationStatus>,
        page: &PageRequest,
    ) -> Result<Page<Reservation>, Error> {
        let scope = principal.scope(
            &RESERVATIONS_READ,
            reservation::Model::SELLING_ORG_ID,
            None::<Col<reservation::Model, Uuid>>,
        )?;
        let db = tenant.db();
        let read = db.read();
        let mut select = read.find::<reservation::Model>().filter(scope);
        if let Some(order) = order {
            select = select.filter(reservation::Model::ORDER_ID.eq(order));
        }
        if let Some(status) = status {
            select = select.filter(reservation::Model::STATUS.eq(status.as_str().to_owned()));
        }
        let found = select.page(reservation::Model::ID, page).await?;
        let mut data = Vec::with_capacity(found.data.len());
        for row in found.data {
            data.push(load(&read, row).await?);
        }
        Ok(Page { data, pagination: found.pagination })
    }

    /// Gỡ chỗ giữ `id` bằng tay (cần `inventory.adjust` ở nút bán); event ghi người gỡ.
    pub(crate) async fn release_by_hand(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Reservation, Error> {
        let db = tenant.db();
        let read = db.read();
        let row = read
            .find::<reservation::Model>()
            .filter(reservation::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        readable(principal, &read, &ADJUST, row.selling_org_id, || not_found(id)).await?;
        {
            let transaction = db.begin_write().await?;
            writable(principal, &transaction, &ADJUST, row.selling_org_id).await?;
        }
        let order = row.order_id;
        self.release(tenant, order, ReleaseReason::Manual, &Actor::from(principal))
            .await?
            .ok_or_else(|| not_found(id))
    }
}
