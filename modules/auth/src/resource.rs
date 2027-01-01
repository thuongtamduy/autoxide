//! Loại đối tượng `auth.user` trong sổ đối tượng của kernel: module khác lấy tên hiển
//! thị của người dùng theo lô — vd `audit` trả tên người làm (`include=actor`, đề bài giao diện
//! B2) — mà không phụ thuộc module `auth`. Tài khoản luôn riêng tư.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::resource::{Resource, ResourceResolver};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::user::entity::UserRow;

pub(crate) const USER: &str = "auth.user";

pub(crate) struct UserResolver;

#[autoxide_kernel::async_trait]
impl ResourceResolver for UserResolver {
    /// Một câu truy vấn cho mọi id; id không phải UUID hay không có tài khoản thì vắng — và tài khoản ngoài nhánh của key gắn
    /// đơn vị cũng vậy.
    //
    // Ngoại lệ có chủ ý của hợp đồng "lọc như danh sách của module": KHÔNG xét `auth.users.read`, vì người đọc nhật ký cần tên người
    // làm mà không cần quyền xem tài khoản. An toàn vì trong core chỉ `audit` hỏi được loại này, với ID nó đã ghi: route file và trang hoạt động
    // (nơi người gọi tự gõ ID) đòi permission `auth.read`, mà module không khai. Khai permission tên đó thì phải xét quyền ở đây.
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        _language: Language,
    ) -> Result<HashMap<String, Resource>, Error> {
        let ids: Vec<Uuid> = ids.iter().filter_map(|id| id.parse().ok()).collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        // Bản vừa commit: người vừa rời nhánh của key thì key không còn được biết tên, mà bản sao đọc trễ vẫn nói là được.
        let read = tenant.db().read_latest();
        let rows: Vec<(Uuid, String)> = read
            .find::<UserRow>()
            .filter(UserRow::ID.is_in(ids))
            .filter(crate::role::visible_accounts(&read, tenant, caller, UserRow::ID))
            .select((UserRow::ID, UserRow::NAME))
            .all()
            .await?;
        Ok(rows.into_iter().map(|(id, name)| (id.to_string(), Resource::new(name))).collect())
    }
}
