//! Loại đối tượng `auth.user` trong sổ đối tượng của kernel: module khác lấy tên hiển
//! thị của người dùng theo lô — vd `audit` trả tên người làm (`include=actor`, đề bài giao diện
//! B2) — mà không phụ thuộc module `auth`. Tài khoản luôn riêng tư; chủ của nó
//! là chính người đó.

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
    /// đơn vị cũng vậy: cùng luật với danh sách người dùng và nhãn trong yêu cầu duyệt.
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
        Ok(rows.into_iter().map(|(id, name)| (id.to_string(), account(id, name))).collect())
    }
}

fn account(id: Uuid, name: String) -> Resource {
    Resource::new(name).owner_user_ids(vec![id])
}
