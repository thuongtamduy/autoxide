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
            service_account: model.kind == SERVICE,
        }
    }
}

/// Giá trị cột `kind`: người thật (mặc định của cột, mọi tài khoản trước khi có tài khoản dịch vụ).
pub(crate) const PERSON: &str = "person";
/// Giá trị cột `kind`: tài khoản dịch vụ — không đăng nhập, không mật khẩu, không email; chỉ có role và API key.
pub(crate) const SERVICE: &str = "service";

/// `realm` lưu trong database → kiểu của kernel; giá trị lạ coi như nhân sự (mặc định của cột).
pub(crate) fn realm_of(raw: &str) -> autoxide_kernel::access::Realm {
    if raw == "end_user" {
        autoxide_kernel::access::Realm::EndUser
    } else {
        autoxide_kernel::access::Realm::Staff
    }
}

/// Giá trị cột `realm` của `realm`.
pub(crate) fn realm_str(realm: autoxide_kernel::access::Realm) -> &'static str {
    match realm {
        autoxide_kernel::access::Realm::EndUser => "end_user",
        autoxide_kernel::access::Realm::Staff => "staff",
    }
}

/// Một dòng của `auth_user`.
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
    /// `name` qua `search::fold` (viết thường, bỏ dấu), ghi cùng lúc với `name`: tìm theo tên khi không được tìm theo
    /// email (`find`), cùng kết quả trên SQLite và Postgres (`LOWER` của SQLite chỉ hạ ASCII).
    pub name_folded: String,
    pub locale: Option<String>,
    pub time_zone: Option<String>,
    pub realm: String,
    /// [`PERSON`] hay [`SERVICE`].
    pub kind: String,
}
