//! Bảng `customers_profiles`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Date;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_profiles", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub user_id: Option<Uuid>,
    pub phone_key: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub email_lower: Option<String>,
    pub full_name: Option<String>,
    pub full_name_search: Option<String>,
    pub birthday: Option<Date>,
    pub gender: Option<String>,
    pub tier_code: Option<String>,
    pub currency: Option<String>,
    pub total_spent_minor: i64,
    pub orders_count: i64,
    pub first_order_at: Option<Timestamp>,
    pub last_order_at: Option<Timestamp>,
    pub custom_fields: String,
    pub birthday_md: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
