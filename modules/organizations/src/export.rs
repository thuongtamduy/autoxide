//! Xuất nút tổ chức ra CSV: mỗi dòng một nút người xuất xem được, đúng bằng danh sách REST (`OrgService::list`). Khung
//! chạy nền, kiểm lại quyền, giữ file là của kernel (`/api/v1/kernel/exports`).

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::exports::{
    ExportColumn, ExportContext, ExportFilter, ExportHandler, ExportRow, Exporter,
};
use autoxide_kernel::imports::ColumnKind;
use autoxide_kernel::pagination::{Page, PageRequest};

use crate::api::UnitStatus;
use crate::permissions::UNITS_READ;
use crate::service::{OrgService, UnitFilter, stored_address};

const COLUMNS: [ExportColumn; 14] = [
    ExportColumn::new("id", ColumnKind::Uuid, "Id of the unit."),
    ExportColumn::new("parent_id", ColumnKind::Uuid, "The unit above; empty for the root."),
    ExportColumn::text("unit_type", "Code of the unit type."),
    ExportColumn::text("name", "Name of the unit."),
    ExportColumn::text("code", "Internal code of the unit."),
    ExportColumn::text("status", "`pending`, `active`, `suspended` or `archived`."),
    ExportColumn::text("status_reason", "Why the status was last changed, when given."),
    ExportColumn::text("address_line", "House number, street, village…"),
    ExportColumn::text("commune_code", "Code of the commune of the address."),
    ExportColumn::text("commune_name", "Name of the commune when the address was written."),
    ExportColumn::text("province_code", "Code of the province of the address."),
    ExportColumn::text("province_name", "Name of the province when the address was written."),
    ExportColumn::new("created_at", ColumnKind::Timestamp, "When the unit was created."),
    ExportColumn::new("updated_at", ColumnKind::Timestamp, "When the unit last changed."),
];

const STATUSES: [&str; 4] = [
    UnitStatus::Pending.as_str(),
    UnitStatus::Active.as_str(),
    UnitStatus::Suspended.as_str(),
    UnitStatus::Archived.as_str(),
];

/// Cùng nghĩa với tham số cùng tên của `GET /units`.
const FILTERS: [ExportFilter; 3] = [
    ExportFilter::uuid(
        "under",
        "Only units below this one, at any depth; the unit itself is left out.",
    ),
    ExportFilter::text("unit_type", "Only units of this type (its code)."),
    ExportFilter::choice("status", &STATUSES, "Only units in this status."),
];

pub(crate) const UNITS_EXPORT: Exporter = Exporter::new(
    "organizations.units",
    "The organization units in your scope, one per row, oldest first.",
    UNITS_READ.permission(),
    &COLUMNS,
)
.filters(&FILTERS);

pub(crate) struct UnitsExport(pub(crate) Arc<OrgService>);

#[autoxide_kernel::async_trait]
impl ExportHandler for UnitsExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let given = context.filters();
        let filter = UnitFilter {
            under: given.uuid("under")?,
            unit_type: given.text("unit_type")?.map(str::to_owned),
            status: given.text("status")?.map(str::to_owned),
            ..UnitFilter::default()
        };
        let units = self.0.list(context.tenant(), context.principal(), &filter, page).await?;
        Ok(units.map(|unit| {
            let row = ExportRow::new()
                .with("id", unit.id)
                .with("parent_id", unit.parent_id)
                .with("unit_type", unit.unit_type)
                .with("name", unit.name)
                .with("code", unit.code)
                .with("status", unit.status)
                .with("status_reason", unit.status_reason)
                .with("created_at", unit.created_at)
                .with("updated_at", unit.updated_at);
            match stored_address(unit.address.as_deref()) {
                None => row,
                Some(address) => row
                    .with("address_line", address.line)
                    .with("commune_code", address.commune_code)
                    .with("commune_name", address.commune_name)
                    .with("province_code", address.province_code)
                    .with("province_name", address.province_name),
            }
        }))
    }
}
