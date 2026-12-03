//! Bảng `orders_line_taxes`: một loại thuế của một dòng đơn.

use autoxide_kernel::db::{Record, TenantKey};
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_line_taxes", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub line_id: Uuid,
    pub tax_code: String,
    pub rate: String,
    pub exempt: bool,
    /// Thuế "không kê khai, tính nộp" (`TaxComponent::not_declared`): số thuế 0, khác `exempt`.
    pub not_declared: bool,
    pub base_minor: i64,
    pub amount_minor: i64,
}
