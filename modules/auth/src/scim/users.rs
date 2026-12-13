//! Tài nguyên SCIM `User` ↔ tài khoản nhân sự của khách.
//!
//! Mọi lệnh ghi (POST, PUT, PATCH) đi qua [`ScimService::save`] trong MỘT transaction: khoá dòng
//! tài khoản, kiểm trùng, ghi `auth_user` + `auth_scim_users`, và khi chuyển sang `active = false`
//! thì khoá tài khoản, thu hồi phiên, refresh token, API key và ghi event — không có lúc nào tài
//! khoản đã khoá mà phiên còn sống.

use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;

use autoxide_kernel::access::Realm;
use autoxide_kernel::db::{
    Col, Cond, Executor, Handle, InTenant, Queries as _, Record, TenantKey, TenantTx, Text,
    is_unique_violation,
};
use autoxide_kernel::event::Change;
use serde_json::{Value, json};
use uuid::Uuid;

use super::entity::ScimUserRow;
use super::error::ScimError;
use super::filter::{Filter, Literal, Op};
use super::patch;
use super::{BASE_PATH, LIST_SCHEMA, ScimCaller, ScimService, USER_SCHEMA};
use crate::events;
use crate::user::entity::{self as user, UserRow};

/// Độ dài tối đa của `userName`, `externalId`.
const ID_MAX_LENGTH: usize = 255;
/// Độ dài tối đa của tên (như `auth_user.name`).
const NAME_MAX_LENGTH: usize = 200;
/// Trần phần tử của PATCH `/Users`: tài khoản giữ một email (email chính), client gửi vài email mỗi người.
const USER_LIMITS: &[patch::ItemLimit] =
    &[patch::ItemLimit { attribute: "emails", per_request: 100, total: 100 }];

fn now() -> Timestamp {
    Timestamp::now()
}

/// Thân `User` đã đọc và kiểm.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct UserInput {
    pub user_name: String,
    pub external_id: Option<String>,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    /// Tên hiển thị trong Autoxide (`auth_user.name`).
    pub name: String,
    pub email: String,
    pub active: bool,
}

/// Chuỗi đã cắt khoảng trắng hai đầu; rỗng là không có.
fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
}

/// `true` / `false`, kể cả dạng chuỗi `"True"` / `"False"` mà Entra ID gửi.
fn boolean(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::String(text) if text.eq_ignore_ascii_case("true") => Some(true),
        Value::String(text) if text.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

/// Đọc thân `User` (khoá đã chữ thường). Thuộc tính Autoxide không lưu (`title`, số điện thoại,
/// lược đồ mở rộng…) bị bỏ qua (RFC 7644 §3.3).
pub(crate) fn parse_user(body: &Value) -> Result<UserInput, ScimError> {
    let mut problems = Vec::new();
    let user_name = text(body.get("username")).unwrap_or_default();
    if user_name.is_empty() {
        problems.push("`userName` is required".to_owned());
    } else if user_name.chars().count() > ID_MAX_LENGTH {
        problems.push(format!("`userName` must be at most {ID_MAX_LENGTH} characters"));
    }
    let external_id = text(body.get("externalid"));
    if external_id.as_ref().is_some_and(|id| id.chars().count() > ID_MAX_LENGTH) {
        problems.push(format!("`externalId` must be at most {ID_MAX_LENGTH} characters"));
    }
    let name = body.get("name");
    let given_name = text(name.and_then(|name| name.get("givenname")));
    let family_name = text(name.and_then(|name| name.get("familyname")));
    let formatted = text(name.and_then(|name| name.get("formatted")));
    let joined = [given_name.as_deref(), family_name.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    // Tên hiển thị không che (đồng nghiệp đều thấy) nên không bao giờ là email: Entra / Okta hay để `userName` (và
    // đôi khi `displayName`) là email — lấy phần trước `@` (`display_name`).
    let given = text(body.get("displayname"))
        .or(formatted)
        .or((!joined.is_empty()).then_some(joined))
        .unwrap_or_else(|| user_name.clone());
    let display = crate::user::display_name(Some(&given), &user_name);
    for (field, value) in [
        ("displayName", Some(&display)),
        ("name.givenName", given_name.as_ref()),
        ("name.familyName", family_name.as_ref()),
    ] {
        if value.is_some_and(|value| value.chars().count() > NAME_MAX_LENGTH) {
            problems.push(format!("`{field}` must be at most {NAME_MAX_LENGTH} characters"));
        }
    }
    // Email chính: phần tử `primary`, không thì phần tử đầu; không có email thì `userName` khi
    // nó là email (Entra ID, Okta mặc định dùng email làm `userName`).
    let emails = body.get("emails").and_then(Value::as_array);
    let email = emails
        .and_then(|emails| {
            emails
                .iter()
                .find(|email| email.get("primary").and_then(boolean) == Some(true))
                .or_else(|| emails.first())
        })
        .and_then(|email| text(email.get("value")))
        .unwrap_or_else(|| user_name.clone());
    let email = autoxide_kernel::unstable::email::normalize(&email);
    if !user_name.is_empty() && crate::user::check_email_field("emails", &email).is_some() {
        problems
            .push("`emails` must hold a valid work email (or `userName` must be one)".to_owned());
    }
    let active = match body.get("active") {
        None | Some(Value::Null) => true,
        Some(value) => match boolean(value) {
            Some(flag) => flag,
            None => {
                problems.push("`active` must be true or false".to_owned());
                true
            }
        },
    };
    if !problems.is_empty() {
        return Err(ScimError::invalid_value(problems.join("; ")));
    }
    Ok(UserInput { user_name, external_id, given_name, family_name, name: display, email, active })
}

/// Bản JSON của một `User`.
pub(crate) fn render(account: &UserRow, link: &ScimUserRow, groups: &[Value]) -> Value {
    let mut name = json!({"formatted": account.name});
    if let Some(given) = &link.given_name {
        name["givenName"] = json!(given);
    }
    if let Some(family) = &link.family_name {
        name["familyName"] = json!(family);
    }
    let mut body = json!({
        "schemas": [USER_SCHEMA],
        "id": account.id,
        "userName": link.user_name,
        "displayName": account.name,
        "name": name,
        "emails": [{"value": account.email, "type": "work", "primary": true}],
        "active": account.disabled_at.is_none(),
        "groups": groups,
        "meta": {
            "resourceType": "User",
            "created": link.created_at,
            "lastModified": std::cmp::max(account.updated_at, link.updated_at),
            "location": format!("{BASE_PATH}/Users/{}", account.id),
        },
    });
    if let Some(external) = &link.external_id {
        body["externalId"] = json!(external);
    }
    body
}

/// Lỗi "không có User này".
fn user_not_found(id: &str) -> ScimError {
    ScimError::not_found("User", id)
}

impl ScimService {
    /// Một `User` theo ID.
    pub(crate) async fn get_user(&self, caller: &ScimCaller, id: &str) -> Result<Value, ScimError> {
        let tenant = &caller.tenant;
        let user_id = Uuid::try_parse(id).map_err(|_| user_not_found(id))?;
        let read = tenant.db().read();
        let link = read
            .find::<ScimUserRow>()
            .filter(ScimUserRow::ID.eq(user_id))
            .one()
            .await?
            .ok_or_else(|| user_not_found(id))?;
        let account = read
            .find::<UserRow>()
            .filter(UserRow::ID.eq(user_id))
            .one()
            .await?
            .ok_or_else(|| user_not_found(id))?;
        let groups = self.groups_of(tenant, &[user_id]).await?;
        Ok(render(&account, &link, groups.get(&user_id).map(Vec::as_slice).unwrap_or_default()))
    }

    /// Một trang `User` (RFC 7644 §3.4.2): `filter`, `startIndex` (từ 1), `count`.
    pub(crate) async fn list_users(
        &self,
        caller: &ScimCaller,
        filter: Option<&str>,
        start_index: u64,
        count: u64,
    ) -> Result<Value, ScimError> {
        let tenant = &caller.tenant;
        let read = tenant.db().read();
        let condition = match filter.map(str::trim).filter(|filter| !filter.is_empty()) {
            Some(filter) => Some(user_condition(&read, &super::filter::parse(filter)?)?),
            None => None,
        };
        let matching = || {
            let select = read.find::<ScimUserRow>();
            match &condition {
                Some(condition) => select.filter(condition.clone()),
                None => select,
            }
        };
        let total = matching().count().await?.unsigned_abs();
        // Phân trang theo chỉ số có chủ đích: SCIM chỉ có `startIndex`. Danh sách nhân viên một
        // khách nhỏ; thứ tự theo ID (UUIDv7) ổn định giữa các trang. Lớp `db` không có `OFFSET`: đọc ID tới hết
        // trang (chỉ một cột) rồi bỏ phần trước `startIndex`.
        // Trang nằm hẳn sau dòng cuối (`startIndex` vượt tổng): trang rỗng, không đọc gì thêm. Còn lại chi phí tỉ lệ với
        // `startIndex + count` ID (một cột), đã chặn ở trên bởi tổng số dòng khớp.
        let skip = start_index.saturating_sub(1);
        let links = if count == 0 || skip >= total {
            Vec::new()
        } else {
            let ids: Vec<Uuid> = matching()
                .order_asc(ScimUserRow::ID)
                .limit(skip.saturating_add(count))
                .select((ScimUserRow::ID,))
                .all()
                .await?
                .into_iter()
                .skip(usize::try_from(skip).unwrap_or(usize::MAX))
                .map(|(id,)| id)
                .collect();
            read.find::<ScimUserRow>()
                .filter(ScimUserRow::ID.is_in(ids))
                .order_asc(ScimUserRow::ID)
                .all()
                .await?
        };
        let ids: Vec<Uuid> = links.iter().map(|link| link.id).collect();
        let accounts: HashMap<Uuid, UserRow> = read
            .find::<UserRow>()
            .filter(UserRow::ID.is_in(ids.iter().copied()))
            .all()
            .await?
            .into_iter()
            .map(|account| (account.id, account))
            .collect();
        let groups = self.groups_of(tenant, &ids).await?;
        let resources: Vec<Value> = links
            .iter()
            .filter_map(|link| {
                let account = accounts.get(&link.id)?;
                let groups = groups.get(&link.id).map(Vec::as_slice).unwrap_or_default();
                Some(render(account, link, groups))
            })
            .collect();
        Ok(json!({
            "schemas": [LIST_SCHEMA],
            "totalResults": total,
            "startIndex": start_index,
            "itemsPerPage": resources.len(),
            "Resources": resources,
        }))
    }

    /// `POST /Users`: tạo tài khoản nhân sự, hay nhận tài khoản nhân sự có sẵn cùng email chưa
    /// liên kết SCIM (tài khoản tạo trước khi khách bật SCIM).
    pub(crate) async fn create_user(
        &self,
        caller: &ScimCaller,
        body: &Value,
    ) -> Result<Value, ScimError> {
        let input = parse_user(&patch::lowercase_keys(body.clone()))?;
        let tenant = &caller.tenant;
        let transaction = tenant.db().begin_write().await?;
        let result = self.save(&transaction, caller, None, &input).await;
        let (account, link) = match result {
            Ok(saved) => saved,
            Err(error) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
        transaction.commit().await?;
        tracing::info!(user_id = %account.id, "SCIM user provisioned");
        Ok(render(&account, &link, &[]))
    }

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
    /// chừng thì dựng lại, và lần thử cuối ([`patch::ATTEMPTS`]) dựng ngay dưới khoá (CPU đã có trần), nên ghi đồng thời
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

impl ScimService {
    /// `DELETE /Users/{id}`: quy trình xoá tài khoản sẵn có (event `auth.user_deleted` để module
    /// khác xoá phần của họ; không xoá được admin cuối cùng). Người tạo token phải bao trùm quyền
    /// của tài khoản (như khi khoá — xoá còn nặng hơn khoá).
    pub(crate) async fn delete_user(&self, caller: &ScimCaller, id: &str) -> Result<(), ScimError> {
        let tenant = &caller.tenant;
        let user_id = Uuid::try_parse(id).map_err(|_| user_not_found(id))?;
        let read = tenant.db().read();
        read.find::<ScimUserRow>()
            .filter(ScimUserRow::ID.eq(user_id))
            .one()
            .await?
            .ok_or_else(|| user_not_found(id))?;
        // Xoá chỉ làm yếu: permission ngoài rào coi như có.
        self.require_creator_covers(&read, caller, user_id, crate::role::Reach::Hold).await?;
        self.users.delete(tenant, caller.actor(), user_id).await.map_err(|error| {
            if error.code() == "auth.user_not_found" { user_not_found(id) } else { error.into() }
        })?;
        tracing::info!(user_id = %user_id, "SCIM user deleted");
        Ok(())
    }

    /// `Ok` nếu người tạo token SCIM của `caller` bao trùm mọi permission của tài khoản `target`:
    /// token do người quyền thấp tạo không nhận về, khoá hay đổi email tài khoản quyền cao
    /// hơn. Người tạo đã bị xoá hay khoá coi như không có permission nào.
    ///
    /// `reach`: [`Reach::Hold`](crate::role::Reach) cho việc chỉ làm yếu tài khoản (xoá, khoá) — permission ngoài rào của
    /// khách coi như có; [`Reach::Give`](crate::role::Reach) cho việc trao quyền điều khiển nó (nhận về, đổi email, mở
    /// khoá, đổi khoá khớp người).
    async fn require_creator_covers<H: Handle<Access = InTenant> + Executor>(
        &self,
        connection: &H,
        caller: &ScimCaller,
        target: Uuid,
        reach: crate::role::Reach,
    ) -> Result<(), ScimError> {
        let creator = self.authority(caller).await?;
        let tenant = &caller.tenant;
        self.roles.require_covers_as(tenant, &creator, target, reach).await?;
        // `require_covers` so từng grant (nút, độ sâu) của tài khoản. Thêm luật "giữ được"
        // của membership (PT-19): người tạo phải cấp được từng (nút, role) tài khoản đang giữ — cùng luật với nhóm SCIM
        // và luật ánh xạ; nó còn kiểm role `admin` và lệnh cấm của role.
        use crate::role::entity::UserRoleRow;
        let root = autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid();
        let held: Vec<(Uuid, Uuid)> = connection
            .find::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.eq(target))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.org_id.unwrap_or(root), row.role_id))
            .collect();
        let catalog = self.roles.catalog();
        match reach {
            crate::role::Reach::Hold => {
                crate::role::require_held_covered(connection, tenant, catalog, &creator, &held)
                    .await?;
            }
            crate::role::Reach::Give => {
                crate::role::require_grantable(connection, tenant, catalog, &creator, &held, &[])
                    .await?;
            }
        }
        Ok(())
    }

    /// Ghi `input` cho tài khoản `existing` (đã khoá dòng; `None`: tạo / nhận tài khoản) trong
    /// `transaction`.
    async fn save(
        &self,
        transaction: &TenantTx,
        caller: &ScimCaller,
        existing: Option<(UserRow, ScimUserRow)>,
        input: &UserInput,
    ) -> Result<(UserRow, ScimUserRow), ScimError> {
        let tenant = &caller.tenant;
        let actor = caller.actor();
        let own_id = existing.as_ref().map(|(account, _)| account.id);
        let user_name_key = input.user_name.to_lowercase();
        // Trùng `userName` / `externalId` với User khác: `uniqueness` (RFC 7644 §3.3). Index unique
        // vẫn chặn khi hai request đua nhau (bắt ở dưới).
        let mut taken = transaction
            .find::<ScimUserRow>()
            .filter(ScimUserRow::USER_NAME_KEY.eq(user_name_key.clone()));
        if let Some(own) = own_id {
            taken = taken.filter(ScimUserRow::ID.ne(own));
        }
        if taken.exists().await? {
            return Err(ScimError::uniqueness(format!(
                "userName `{}` is already used by another User.",
                input.user_name
            )));
        }
        if let Some(external) = &input.external_id {
            let mut taken = transaction
                .find::<ScimUserRow>()
                .filter(ScimUserRow::EXTERNAL_ID.eq(Some(external.clone())));
            if let Some(own) = own_id {
                taken = taken.filter(ScimUserRow::ID.ne(own));
            }
            if taken.exists().await? {
                return Err(ScimError::uniqueness(format!(
                    "externalId `{external}` is already used by another User."
                )));
            }
        }
        // Tài khoản nhân sự khác đang dùng email này.
        let mut same_email = transaction
            .find::<UserRow>()
            .filter(UserRow::REALM.eq("staff".to_owned()))
            // Tài khoản dịch vụ không bao giờ là User SCIM: không ghép, không nhận về (email rỗng của nó không là ai).
            .filter(UserRow::KIND.eq(user::PERSON.to_owned()))
            .filter(UserRow::EMAIL.eq(input.email.clone()));
        if let Some(own) = own_id {
            same_email = same_email.filter(UserRow::ID.ne(own));
        }
        let now = now();
        let (before, account, link_before) = match existing {
            Some((account, link)) => {
                if same_email.exists().await? {
                    return Err(ScimError::uniqueness(format!(
                        "The email `{}` belongs to another account.",
                        input.email
                    )));
                }
                (Some(snapshot(&account)), account, Some(link))
            }
            None => match same_email.for_update().one().await? {
                // Tài khoản có sẵn: nhận về, trừ khi nó đã thuộc User SCIM khác.
                Some(account) => {
                    let linked = transaction
                        .find::<ScimUserRow>()
                        .filter(ScimUserRow::ID.eq(account.id))
                        .exists()
                        .await?;
                    if linked {
                        return Err(ScimError::uniqueness(format!(
                            "The email `{}` belongs to another User.",
                            input.email
                        )));
                    }
                    // Nhận về tài khoản có sẵn: người tạo token phải bao trùm quyền của nó.
                    let give = crate::role::Reach::Give;
                    self.require_creator_covers(transaction, caller, account.id, give).await?;
                    (Some(snapshot(&account)), account, None)
                }
                None => {
                    let account = UserRow {
                        id: Uuid::now_v7(),
                        tenant_id: TenantKey::new(tenant.id()),
                        email: input.email.clone(),
                        search_text: crate::user::search_text(&input.email, &input.name),
                        name: input.name.clone(),
                        password_hash: None,
                        disabled_at: None,
                        // Hệ thống danh tính của khách là nguồn của email nhân viên.
                        email_verified_at: Some(now),
                        created_at: now,
                        updated_at: now,
                        last_sign_in_at: None,
                        locale: None,
                        time_zone: None,
                        realm: user::realm_str(Realm::Staff).to_owned(),
                        kind: user::PERSON.to_owned(),
                    };
                    transaction.insert(account.clone()).exec().await.map_err(unique_to_scim)?;
                    (None, account, None)
                }
            },
        };
        let id = account.id;
        let was_active = account.disabled_at.is_none();
        // Khoá tài khoản có thể lấy đi admin cuối cùng: đếm trước (sau khi đã khoá dòng người
        // dùng — cùng thứ tự khoá với `UserService::update`).
        let admins_before = if was_active && !input.active {
            crate::role::count_active_admins(transaction).await?
        } else {
            0
        };
        let email_changed = account.email != input.email;
        // Mọi thay đổi trên tài khoản đã liên kết — không chỉ email và `active` — cần người tạo token
        // bao trùm quyền của tài khoản: `userName` / `externalId` là khoá hệ thống danh tính dùng để
        // khớp người; đổi chúng trên tài khoản quyền cao thì lần đẩy sau (bằng token của người quyền
        // cao) có thể ghi hồ sơ của người khác, kể cả email, vào tài khoản đó (PT-19). PUT / PATCH không đổi gì thì không kiểm.
        let changed = link_before.as_ref().is_some_and(|link| {
            email_changed
                || was_active != input.active
                || account.name != input.name
                || link.user_name != input.user_name
                || link.external_id != input.external_id
                || link.given_name != input.given_name
                || link.family_name != input.family_name
        });
        if changed {
            // Chỉ khoá (không đổi gì khác) là làm yếu; mọi thay đổi khác trao quyền điều khiển hay khớp người: chặt.
            let only_disabling = was_active
                && !input.active
                && !email_changed
                && link_before.as_ref().is_some_and(|link| {
                    account.name == input.name
                        && link.user_name == input.user_name
                        && link.external_id == input.external_id
                        && link.given_name == input.given_name
                        && link.family_name == input.family_name
                });
            let reach =
                if only_disabling { crate::role::Reach::Hold } else { crate::role::Reach::Give };
            self.require_creator_covers(transaction, caller, id, reach).await?;
        }
        let mut update = transaction
            .update::<UserRow>()
            .set(UserRow::UPDATED_AT, now)
            .set(UserRow::NAME, input.name.clone())
            .set(UserRow::EMAIL, input.email.clone())
            .set(UserRow::SEARCH_TEXT, crate::user::search_text(&input.email, &input.name));
        if email_changed {
            // Tài khoản do SCIM tạo (liên kết và tài khoản sinh cùng lúc): hệ thống danh tính là
            // nguồn của email. Tài khoản có sẵn được nhận về: email mới chưa ai
            // xác nhận — để chủ tài khoản xác minh lại.
            let created_by_scim =
                link_before.as_ref().is_some_and(|link| link.created_at == account.created_at);
            let verified = created_by_scim.then_some(now);
            update = update.set(UserRow::EMAIL_VERIFIED_AT, verified);
        }
        update = match (was_active, input.active) {
            (true, false) => update.set(UserRow::DISABLED_AT, Some(now)),
            (false, true) => update.set(UserRow::DISABLED_AT, None::<Timestamp>),
            _ => update,
        };
        update.filter(UserRow::ID.eq(id)).exec().await.map_err(unique_to_scim)?;
        if email_changed {
            // Hệ thống danh tính nắm email từ nay: tài khoản không còn là đăng ký tự làm chờ xác minh.
            crate::pending_registration::clear_pending_in(transaction, id).await?;
        }
        if email_changed && link_before.is_some() {
            // Email đổi qua SCIM: mọi cách vào tài khoản gắn với email cũ đóng lại trong CÙNG
            // transaction — mật khẩu, phiên, refresh token, API key, passkey, TOTP, link đăng nhập /
            // đặt lại đang chờ, liên kết đăng nhập ngoài. Không thì người đã giữ tài khoản dưới email
            // cũ (vd kẻ chiếm trước `userName` mà hệ thống danh tính sẽ khớp, rồi đặt mật khẩu qua
            // email của mình) vẫn đăng nhập được sau khi hệ thống danh tính trao tài khoản cho người
            // thật; chủ mới đăng nhập bằng nhà cung cấp danh tính hay đặt lại mật khẩu qua email mới.
            self.users.lock_out_in(tenant, transaction, actor, id).await?;
            tracing::info!(user_id = %id, "SCIM email change: sign-in credentials revoked");
        }
        if was_active && !input.active {
            // Nhân viên nghỉ: mọi đường vào đóng ngay, cùng transaction với việc khoá.
            crate::session::SessionService::revoke_user(transaction, id).await?;
            crate::user::revoke_pending_in(transaction, tenant, id).await?;
            crate::api_key::revoke_all_in(transaction, tenant, &self.outbox, actor, id).await?;
            // Token SCIM và vai người cấu hình nhà cung cấp đăng nhập của nhân viên nghỉ: thu hồi như
            // API key — bật lại tài khoản không làm chúng sống lại.
            crate::user::revoke_durable_grants_in(
                transaction,
                tenant,
                &self.outbox,
                actor,
                id,
                "disabled",
            )
            .await?;
            if admins_before > 0 && crate::role::count_active_admins(transaction).await? == 0 {
                return Err(ScimError::from(crate::role::last_admin()));
            }
        }
        let link = ScimUserRow {
            tenant_id: TenantKey::new(tenant.id()),
            id,
            user_name: input.user_name.clone(),
            user_name_key,
            external_id: input.external_id.clone(),
            external_key: input.external_id.as_ref().map(|external| external.to_lowercase()),
            given_name: input.given_name.clone(),
            family_name: input.family_name.clone(),
            // Người chịu trách nhiệm cho liên kết: người tạo token tạo hay nhận về
            // liên kết; đổi email vừa thu hồi mọi cách vào cũ ở trên nên người đổi thành người chịu trách nhiệm.
            // Nhận về tài khoản có sẵn (không do SCIM tạo): mật khẩu, phiên, API key cũ của nó còn nguyên, nên
            // không ai bảo lãnh — role mới qua SCIM phải được duyệt, duyệt thu hồi cửa vào cũ.
            created_by: match &link_before {
                Some(link) if !email_changed => link.created_by,
                None if before.is_some() => None,
                _ => Some(caller.created_by),
            },
            created_at: link_before.as_ref().map_or(now, |link| link.created_at),
            updated_at: now,
        };
        if link_before.is_some() {
            transaction
                .update::<ScimUserRow>()
                .set(ScimUserRow::USER_NAME, link.user_name.clone())
                .set(ScimUserRow::USER_NAME_KEY, link.user_name_key.clone())
                .set(ScimUserRow::EXTERNAL_ID, link.external_id.clone())
                .set(ScimUserRow::EXTERNAL_KEY, link.external_key.clone())
                .set(ScimUserRow::GIVEN_NAME, link.given_name.clone())
                .set(ScimUserRow::FAMILY_NAME, link.family_name.clone())
                .set(ScimUserRow::CREATED_BY, link.created_by)
                .set(ScimUserRow::CREATED_AT, link.created_at)
                .set(ScimUserRow::UPDATED_AT, link.updated_at)
                .filter(ScimUserRow::ID.eq(id))
                .exec()
                .await
                .map_err(unique_to_scim)?;
        } else {
            transaction.insert(link.clone()).exec().await.map_err(unique_to_scim)?;
        }
        let account = transaction
            .find::<UserRow>()
            .filter(UserRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| user_not_found(&id.to_string()))?;
        let after = snapshot(&account);
        let subject = events::user_subject(id);
        match before {
            None => {
                let event = events::UserCreated {
                    after: events::CreatedUser::Scim(events::ScimCreatedAccount {
                        user: after,
                        scim: true,
                    }),
                };
                self.outbox.record(transaction, tenant, actor, subject, &event).await?;
            }
            Some(before) if before != snapshot(&account) || link_before.is_none() => {
                let event = events::UserUpdated(Change::updated(before, after));
                self.outbox.record(transaction, tenant, actor, subject, &event).await?;
            }
            Some(_) => {}
        }
        Ok((account, link))
    }
}

/// Ảnh chụp cho audit (như `UserService`): không có hash mật khẩu.
fn snapshot(account: &UserRow) -> events::UserSnapshot {
    events::UserSnapshot {
        email: account.email.clone(),
        name: account.name.clone(),
        disabled_at: account.disabled_at,
        locale: None,
        time_zone: None,
    }
}

/// Vi phạm index unique (hai request đua nhau) thành `uniqueness`.
fn unique_to_scim(error: autoxide_kernel::error::Error) -> ScimError {
    if is_unique_violation(&error) {
        return ScimError::uniqueness(
            "userName, externalId or email is already used by another account.",
        );
    }
    ScimError::from(error)
}

/// Điều kiện SQL cho bộ lọc `User`. Thuộc tính lọc được: `userName`, `externalId`, `emails`
/// (`emails.value`), `active`, `id`. Chuỗi so không phân biệt hoa thường, trừ `externalId eq`
/// (caseExact theo RFC 7643).
fn user_condition<H: Handle<Access = InTenant>>(
    handle: &H,
    filter: &Filter,
) -> Result<Cond<ScimUserRow>, ScimError> {
    Ok(match filter {
        Filter::And(left, right) => {
            Cond::all().with(user_condition(handle, left)?).with(user_condition(handle, right)?)
        }
        Filter::Or(left, right) => {
            Cond::any().with(user_condition(handle, left)?).with(user_condition(handle, right)?)
        }
        Filter::Present { attribute } => match attribute.as_str() {
            "externalid" => ScimUserRow::EXTERNAL_ID.is_not_null(),
            "username" | "id" | "emails" | "emails.value" | "active" => always(ScimUserRow::ID),
            other => return Err(unknown_attribute(other)),
        },
        Filter::Compare { attribute, op, value } => match attribute.as_str() {
            "username" => {
                text_condition(ScimUserRow::USER_NAME_KEY, *op, &lower_text(attribute, value)?)
            }
            "externalid" => {
                let wanted = expect_text(attribute, value)?;
                match op {
                    Op::Eq => ScimUserRow::EXTERNAL_ID.eq(Some(wanted)),
                    Op::Ne => ScimUserRow::EXTERNAL_ID.ne(Some(wanted)),
                    _ => text_condition(ScimUserRow::EXTERNAL_KEY, *op, &wanted.to_lowercase()),
                }
            }
            "emails" | "emails.value" => {
                let wanted = lower_text(attribute, value)?;
                accounts_where(handle, text_condition(UserRow::EMAIL, *op, &wanted))
            }
            "active" => {
                let Literal::Bool(wanted) = value else {
                    return Err(ScimError::invalid_filter("`active` compares with true or false."));
                };
                let active = match op {
                    Op::Eq => *wanted,
                    Op::Ne => !*wanted,
                    _ => {
                        return Err(ScimError::invalid_filter("`active` supports eq and ne only."));
                    }
                };
                let condition = if active {
                    UserRow::DISABLED_AT.is_null()
                } else {
                    UserRow::DISABLED_AT.is_not_null()
                };
                accounts_where(handle, condition)
            }
            "id" => {
                let wanted = expect_text(attribute, value)?;
                match (Uuid::try_parse(&wanted), op) {
                    (Ok(id), Op::Eq) => ScimUserRow::ID.eq(id),
                    (Ok(id), Op::Ne) => ScimUserRow::ID.ne(id),
                    (Err(_), Op::Ne) => always(ScimUserRow::ID),
                    (_, Op::Eq) => never(ScimUserRow::ID),
                    _ => return Err(ScimError::invalid_filter("`id` supports eq and ne only.")),
                }
            }
            other => return Err(unknown_attribute(other)),
        },
    })
}

fn unknown_attribute(attribute: &str) -> ScimError {
    ScimError::invalid_filter(format!(
        "Cannot filter Users by `{attribute}`; use userName, externalId, emails, active or id."
    ))
}

fn expect_text(attribute: &str, value: &Literal) -> Result<String, ScimError> {
    match value {
        Literal::Text(text) => Ok(text.clone()),
        _ => {
            Err(ScimError::invalid_filter(format!("`{attribute}` compares with a quoted string.")))
        }
    }
}

fn lower_text(attribute: &str, value: &Literal) -> Result<String, ScimError> {
    expect_text(attribute, value).map(|text| text.to_lowercase())
}

/// So cột (đã lưu chữ thường) với `wanted` (đã chữ thường): so đúng từng ký tự, như `LIKE` của Postgres.
pub(crate) fn text_condition<R, T>(column: Col<R, T>, op: Op, wanted: &str) -> Cond<R>
where
    R: Record,
    T: Text + From<String>,
{
    match op {
        Op::Co => column.contains_verbatim(wanted),
        Op::Sw => column.starts_with_verbatim(wanted),
        Op::Ew => column.ends_with_verbatim(wanted),
        Op::Ne => column.ne(T::from(wanted.to_owned())),
        Op::Eq => column.eq(T::from(wanted.to_owned())),
    }
}

/// Điều kiện luôn đúng: `id` (khoá, không bao giờ NULL) có giá trị.
pub(crate) fn always<R: Record>(id: Col<R, Uuid>) -> Cond<R> {
    id.is_not_null()
}

/// Điều kiện luôn sai.
pub(crate) fn never<R: Record>(id: Col<R, Uuid>) -> Cond<R> {
    id.is_null()
}

/// `auth_scim_users.id IN (SELECT id FROM auth_user WHERE <condition>)` (cùng khách: subquery dựng từ cùng handle).
fn accounts_where<H: Handle<Access = InTenant>>(
    handle: &H,
    condition: Cond<UserRow>,
) -> Cond<ScimUserRow> {
    ScimUserRow::ID.in_sub(handle.sub(UserRow::ID).filter(condition))
}
