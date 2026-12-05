//! Bảng của module `tax` (lớp `db` của kernel). Sáu bảng đầu là **mặt điều khiển**
//! (dữ liệu luật dùng chung mọi khách; không có `tenant_id`); `tax_profiles` là bảng cấp khách hàng.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một gói dữ liệu đã nhập.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "tax_packs", scope = global)]
pub(crate) struct Pack {
    #[record(primary_key)]
    pub id: Uuid,
    pub code: String,
    pub version: i64,
    pub checked_on: String,
    pub source_note: String,
    pub content_sha256: String,
    pub imported_by: Option<Uuid>,
    pub imported_at: Timestamp,
}

/// Một vùng thuế; khoá chính `code`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "tax_jurisdictions", scope = global)]
pub(crate) struct Jurisdiction {
    #[record(primary_key)]
    pub code: String,
    pub name: String,
    pub default_currency: String,
    pub pack_code: String,
    pub pack_version: i64,
}

/// Một nhóm thuế của một vùng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "tax_categories", scope = global)]
pub(crate) struct Category {
    #[record(primary_key)]
    pub id: Uuid,
    pub jurisdiction: String,
    pub code: String,
    pub name_en: String,
    pub name_vi: String,
    pub tax_kind: String,
    pub pack_version: i64,
}

/// Một thuế suất trong một khoảng hiệu lực.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "tax_rates", scope = global)]
pub(crate) struct Rate {
    #[record(primary_key)]
    pub id: Uuid,
    pub jurisdiction: String,
    pub category_code: String,
    pub tax_kind: String,
    /// `percent`, `per_unit` hay `exempt` (không chịu thuế).
    pub basis: String,
    /// Chữ thập phân chuẩn hoá (`decimal::to_column`), vd "8".
    pub rate_percent: String,
    pub per_unit_minor: Option<i64>,
    pub per_unit_currency: Option<String>,
    pub stage: i32,
    /// `YYYY-MM-DD`, gồm.
    pub effective_from: String,
    /// `YYYY-MM-DD`, không gồm; `None`: chưa hết.
    pub effective_to: Option<String>,
    pub legal_basis: String,
    pub pack_version: i64,
}

/// Một mức khấu trừ thay của sàn / bên trả tiền.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "tax_withholding_rates", scope = global)]
pub(crate) struct Withholding {
    #[record(primary_key)]
    pub id: Uuid,
    pub jurisdiction: String,
    pub payer_kind: String,
    pub payee_regime: String,
    pub business_line: String,
    pub tax_kind: String,
    pub rate_percent: String,
    pub threshold_minor: Option<i64>,
    pub threshold_currency: Option<String>,
    pub effective_from: String,
    pub effective_to: Option<String>,
    pub legal_basis: String,
    pub pack_version: i64,
}

/// Một quy tắc có ngày hiệu lực (giá trị JSON).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "tax_rules", scope = global)]
pub(crate) struct Rule {
    #[record(primary_key)]
    pub id: Uuid,
    pub jurisdiction: String,
    pub code: String,
    /// JSON.
    pub value: String,
    pub effective_from: String,
    pub effective_to: Option<String>,
    pub legal_basis: String,
    pub pack_version: i64,
}

/// Hồ sơ thuế của một nút; khoá chính (`tenant_id`, `org_id`).
// Không ghi `#[record(primary_key)]`: khoá chính ghép hai cột, `Record` chỉ nhận một cột khoá (như các bảng khoá
// ghép của `organizations`); upsert nêu rõ hai cột ở `on_conflict_update`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "tax_profiles", scope = tenant)]
pub(crate) struct Profile {
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub jurisdiction: String,
    pub tax_code: Option<String>,
    /// `vat_credit`, `vat_direct`, `household`, `exempt`.
    pub regime: String,
    /// JSON: `["goods", "services"]`.
    pub business_lines: String,
    pub annual_revenue_minor: Option<i64>,
    pub annual_revenue_currency: Option<String>,
    /// Cư trú thuế (mặc định `true`): một số mức giảm chỉ cho người cư trú.
    pub tax_resident: bool,
    pub legal_name: Option<String>,
    /// JSON `Address`, hay `None`.
    pub address: Option<String>,
    pub updated_by: Option<Uuid>,
    pub updated_at: Timestamp,
}
