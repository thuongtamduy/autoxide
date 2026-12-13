//! `PUT` / `PATCH /Users/{id}`: dựng thân mới (ngoài transaction ghi khi có thể) rồi ghi qua `save` của `users`.

use autoxide_kernel::db::{Handle, InTenant, Queries as _, TenantTx};
use serde_json::Value;
use uuid::Uuid;

use super::entity::ScimUserRow;
use super::error::ScimError;
use super::patch;
use super::users::{UserInput, parse_user, render, user_not_found};
use super::{ScimCaller, ScimService};
use crate::user::entity::UserRow;

/// Trần phần tử của PATCH `/Users`: tài khoản giữ một email (email chính), client gửi vài email mỗi người.
const USER_LIMITS: &[patch::ItemLimit] =
    &[patch::ItemLimit { attribute: "emails", per_request: 100, total: 100 }];

impl ScimService {
    /// `PUT /Users/{id}`: thay toàn bộ thuộc tính.
    pub(crate) async fn replace_user(
        &self,
        caller: &ScimCaller,
        id: &str,
        body: &Value,
    ) -> Result<Value, ScimError> {
        let body = patch::lowercase_keys(body.clone());
        self.update_user(caller, id, false, |_| parse_user(&body)).await
    }

    /// `PATCH /Users/{id}` (RFC 7644 §3.5.2).
    pub(crate) async fn patch_user(
        &self,
        caller: &ScimCaller,
        id: &str,
        body: &Value,
    ) -> Result<Value, ScimError> {
        // Thân kiểm trước khi đọc tài khoản: vượt trần thì không chạm database.
        let body = patch::PatchBody::parse(body, USER_LIMITS)?;
        self.update_user(caller, id, true, |current| {
            let mut resource = patch::lowercase_keys(current);
            patch::apply(&mut resource, &body, &["id"], USER_LIMITS)?;
            parse_user(&resource)
        })
        .await
    }

    /// Ghi thân mới do `change` dựng, trong transaction khoá dòng tài khoản. `uses_current` (PATCH): `change` dựng từ bản
    /// hiện tại — dựng NGOÀI transaction trên bản vừa commit, trong transaction chỉ so bản đó còn đúng rồi ghi; đổi giữa
    /// chừng thì dựng lại, và lần thử cuối ([`patch::ATTEMPTS`]) dựng ngay dưới khoá (CPU và bộ nhớ của PATCH đã có trần trong `patch`), nên ghi đồng thời
    /// không làm request thất bại. Không `uses_current` (PUT): dựng một lần, ghi thẳng.
    async fn update_user(
        &self,
        caller: &ScimCaller,
        id: &str,
        uses_current: bool,
        change: impl Fn(Value) -> Result<UserInput, ScimError>,
    ) -> Result<Value, ScimError> {
        let tenant = &caller.tenant;
        let user_id = Uuid::try_parse(id).map_err(|_| user_not_found(id))?;
        let whole = if uses_current { None } else { Some(change(Value::Null)?) };
        let mut attempt = 0;
        let (account, link) = loop {
            attempt += 1;
            let prepared = if whole.is_none() && attempt < patch::ATTEMPTS {
                // Bản vừa commit: dữ liệu dẫn tới lần ghi.
                let (account, link) =
                    user_and_link(&tenant.db().read_latest(), user_id, id).await?;
                let before = render(&account, &link, &[]);
                let input = change(before.clone())?;
                Some((before, input))
            } else {
                None
            };
            let transaction = tenant.db().begin_write().await?;
            let result = async {
                let (account, link) = user_and_link_locked(&transaction, user_id, id).await?;
                let built;
                let input = match (&whole, &prepared) {
                    (Some(input), _) => input,
                    (None, Some((before, input))) => {
                        if render(&account, &link, &[]) != *before {
                            return Ok(None);
                        }
                        input
                    }
                    (None, None) => {
                        built = change(render(&account, &link, &[]))?;
                        &built
                    }
                };
                self.save(&transaction, caller, Some((account, link)), input).await.map(Some)
            }
            .await;
            match result {
                Ok(Some(rows)) => {
                    transaction.commit().await?;
                    break rows;
                }
                Ok(None) => transaction.rollback().await?,
                Err(error) => {
                    transaction.rollback().await?;
                    return Err(error);
                }
            }
        };
        let groups = self.groups_of(tenant, &[user_id]).await?;
        Ok(render(&account, &link, groups.get(&user_id).map(Vec::as_slice).unwrap_or_default()))
    }
}

/// Dòng tài khoản `user_id` và liên kết SCIM của nó, đọc trên `handle`; không có (hay không do SCIM quản lý): 404.
async fn user_and_link<H: Handle<Access = InTenant>>(
    handle: &H,
    user_id: Uuid,
    id: &str,
) -> Result<(UserRow, ScimUserRow), ScimError> {
    let account = handle
        .find::<UserRow>()
        .filter(UserRow::ID.eq(user_id))
        .one()
        .await?
        .ok_or_else(|| user_not_found(id))?;
    let link = handle
        .find::<ScimUserRow>()
        .filter(ScimUserRow::ID.eq(user_id))
        .one()
        .await?
        .ok_or_else(|| user_not_found(id))?;
    Ok((account, link))
}

/// Như [`user_and_link`], trong transaction ghi, khoá dòng tài khoản (hai lần ghi cùng tài khoản nối đuôi).
async fn user_and_link_locked(
    transaction: &TenantTx,
    user_id: Uuid,
    id: &str,
) -> Result<(UserRow, ScimUserRow), ScimError> {
    let account = transaction
        .find::<UserRow>()
        .filter(UserRow::ID.eq(user_id))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| user_not_found(id))?;
    let link = transaction
        .find::<ScimUserRow>()
        .filter(ScimUserRow::ID.eq(user_id))
        .one()
        .await?
        .ok_or_else(|| user_not_found(id))?;
    Ok((account, link))
}
