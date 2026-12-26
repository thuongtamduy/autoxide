//! Loại đối tượng `auth.user` trong sổ đối tượng của kernel: module khác lấy tên hiển
//! thị của người dùng theo lô — vd `audit` trả tên người làm (`include=actor`, đề bài giao diện
//! B2) — mà không phụ thuộc module `auth`. Tài khoản luôn riêng tư; chủ của nó
//! là chính người đó.

use std::collections::HashMap;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::resource::{Resource, ResourceResolver};
use uuid::Uuid;

use crate::user::entity::UserRow;

pub(crate) const USER: &str = "auth.user";

pub(crate) struct UserResolver;

#[autoxide_kernel::async_trait]
impl ResourceResolver for UserResolver {
    async fn resolve(&self, tenant: &TenantContext, id: &str) -> Result<Option<Resource>, Error> {
        // Bản vừa commit: bên hỏi MỘT đối tượng để quyết ghi hay không (`privacy` ghi lần rút của tài khoản vừa tạo), bản sao
        // đọc trễ sẽ trả lời "không có người này".
        let Ok(user) = id.parse::<Uuid>() else { return Ok(None) };
        let read = tenant.db().read_latest();
        let found = read.find::<UserRow>().filter(UserRow::ID.eq(user));
        let mut names: Vec<(String,)> = found.select((UserRow::NAME,)).all().await?;
        Ok(names.pop().map(|(name,)| account(user, name)))
    }

    /// Một câu truy vấn cho mọi id, để hiện tên (`read()`); id không phải UUID hay không có tài khoản thì vắng.
    async fn resolve_many(
        &self,
        tenant: &TenantContext,
        ids: &[String],
        _locale: Option<&str>,
    ) -> Result<HashMap<String, Resource>, Error> {
        let ids: Vec<Uuid> = ids.iter().filter_map(|id| id.parse().ok()).collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, String)> = tenant
            .db()
            .read()
            .find::<UserRow>()
            .filter(UserRow::ID.is_in(ids))
            .select((UserRow::ID, UserRow::NAME))
            .all()
            .await?;
        Ok(rows.into_iter().map(|(id, name)| (id.to_string(), account(id, name))).collect())
    }
}

fn account(id: Uuid, name: String) -> Resource {
    Resource::new(name).owner_user_ids(vec![id])
}
