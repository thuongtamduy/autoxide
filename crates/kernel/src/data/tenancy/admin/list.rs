//! Listing tenants: filters, `expand`, and the keyset page.
//! Moved out of `admin.rs` unchanged.

use super::*;

impl TenantAdmin {
    /// One page of tenants, newest first (unless `order=asc`).
    pub async fn list(
        &self,
        filter: &TenantFilter,
        page: &PageRequest,
    ) -> Result<Page<Tenant>, Error> {
        let mut problems = Vec::new();
        let plane = plane(self.control());
        let read = plane.read();
        let mut select = read.find::<TenantRow>();
        if let Some(status) = &filter.status {
            if TenantStatus::parse(status).is_none() {
                problems.push(FieldError::new(
                    "status",
                    "invalid",
                    "must be one of provisioning, active, suspended, abandoned, deleted",
                ));
            }
            select = select.filter(TenantRow::STATUS.eq(status.clone()));
        }
        if let Some(read_only) = filter.read_only {
            select = select.filter(TenantRow::READ_ONLY.eq(read_only));
        }
        if filter
            .subscription_status
            .as_deref()
            .is_some_and(|state| !SUBSCRIPTION_STATES.contains(&state))
        {
            problems.push(FieldError::new(
                "subscription_status",
                "invalid",
                "must be one of trialing, active, past_due, suspended, canceled, deleted",
            ));
        }
        let mut expand = Vec::new();
        for item in filter.expand.as_deref().unwrap_or_default().split(',').map(str::trim) {
            if item.is_empty() || expand.contains(&item) {
                continue;
            }
            if EXPANSIONS.contains(&item) {
                expand.push(item);
            } else {
                problems.push(FieldError::new(
                    "expand",
                    "invalid",
                    "can only list subscription and usage",
                ));
                break;
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        // Thuê bao và hạn mức là của bên cung cấp quyền dùng (gói có sẵn của kernel, hay module tính tiền), hỏi qua
        // tay cầm: gói có sẵn không có thuê bao, nên lọc theo trạng thái thuê bao ra trang rỗng.
        if let Some(status) = &filter.subscription_status {
            let ids = self.entitlements.tenants_with_status(status).await?;
            select = select.filter(TenantRow::ID.is_in(ids.into_iter().map(|id| id.as_uuid())));
        }
        if filter.near_limit == Some(true) {
            let ids = self.entitlements.tenants_near_limit().await?;
            select = select.filter(TenantRow::ID.is_in(ids.into_iter().map(|id| id.as_uuid())));
        }
        let rows = select.page(TenantRow::ID, page).await?;
        // Gói và lượng dùng: hỏi bên cung cấp quyền dùng (qua tay cầm) cho cả trang một lần.
        let ids: Vec<TenantId> = rows.data.iter().map(|row| TenantId::from_uuid(row.id)).collect();
        let mut plans = self
            .entitlements
            .describe_tenants(&ids, expand.contains(&"subscription"), expand.contains(&"usage"))
            .await?;
        Ok(rows.map(|row| {
            let view = plans.remove(&TenantId::from_uuid(row.id)).unwrap_or_default();
            let mut tenant = describe(row);
            if !expand.is_empty() {
                tenant.expanded =
                    Some(TenantExpanded { subscription: view.subscription, usage: view.usage });
            }
            tenant
        }))
    }
}
