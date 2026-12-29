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
        let mut expand = Vec::new();
        for item in filter.expand.as_deref().unwrap_or_default().split(',').map(str::trim) {
            if item.is_empty() || expand.contains(&item) {
                continue;
            }
            if EXPANSIONS.contains(&item) {
                expand.push(item);
            } else {
                problems.push(FieldError::new("expand", "invalid", "can only list usage"));
                break;
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        if filter.near_limit == Some(true) {
            let ids = self.entitlements.tenants_near_limit().await?;
            select = select.filter(TenantRow::ID.is_in(ids.into_iter().map(|id| id.as_uuid())));
        }
        let rows = select.page(TenantRow::ID, page).await?;
        // Hạn mức và lượng dùng: hỏi bên cung cấp (qua tay cầm) cho cả trang một lần.
        let ids: Vec<TenantId> = rows.data.iter().map(|row| TenantId::from_uuid(row.id)).collect();
        let mut usage = if expand.contains(&"usage") {
            self.entitlements.describe_usage(&ids).await?
        } else {
            Default::default()
        };
        Ok(rows.map(|row| {
            let usage = usage.remove(&TenantId::from_uuid(row.id));
            let mut tenant = describe(row);
            if !expand.is_empty() {
                tenant.expanded = Some(TenantExpanded { usage });
            }
            tenant
        }))
    }
}
