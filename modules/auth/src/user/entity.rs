//! Bảng `auth_user` trên lớp `db` của kernel. Chỉ dùng trong module này; ra ngoài thì đổi sang
//! [`crate::api::User`], không bao giờ mang theo hash mật khẩu.

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::User;

impl From<UserRow> for User {
    fn from(model: UserRow) -> Self {
        User {
            id: model.id,
            email: model.email,
            name: model.name,
            disabled_at: model.disabled_at,
            email_verified_at: model.email_verified_at,
            created_at: model.created_at,
            updated_at: model.updated_at,
            realm: realm_of(&model.realm),
            locale: model.locale,
            time_zone: model.time_zone,
        }
    }
}

/// `realm` lưu trong database → kiểu của kernel; giá trị lạ coi như nhân sự (mặc định của cột).
pub(crate) fn realm_of(raw: &str) -> autoxide_kernel::access::Realm {
    if raw == "customer" {
        autoxide_kernel::access::Realm::Customer
    } else {
        autoxide_kernel::access::Realm::Staff
    }
}

/// Giá trị cột `realm` của `realm`.
pub(crate) fn realm_str(realm: autoxide_kernel::access::Realm) -> &'static str {
    match realm {
        autoxide_kernel::access::Realm::Customer => "customer",
        autoxide_kernel::access::Realm::Staff => "staff",
    }
}

/// Một dòng của `auth_user` (D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_user", scope = tenant)]
pub(crate) struct UserRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub email: String,
    pub name: String,
    pub password_hash: Option<String>,
    pub disabled_at: Option<Timestamp>,
    pub email_verified_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub last_sign_in_at: Option<Timestamp>,
    pub search_text: String,
    pub locale: Option<String>,
    pub time_zone: Option<String>,
    pub realm: String,
    pub phone_key: Option<String>,
}
