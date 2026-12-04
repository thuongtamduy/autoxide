//! Tài nguyên SCIM `Group`: nhóm của hệ thống danh tính và thành viên của nó. Nhóm tự nó không cấp
//! quyền gì; luật ánh xạ của khách (`auth_scim_group_mappings`, [`super::mappings`]) biến "ở trong
//! nhóm X" thành "giữ role R ở nút N".
//!
//! Ghi nhóm và thành viên trong một transaction; sau khi commit, membership của từng người có thành
//! viên đổi được đồng bộ ([`ScimService::sync_users`]) — mỗi người một transaction, vì hạn mức số
//! nhân sự của gói giữ chỗ ngoài transaction. Đồng bộ lỗi (vượt hạn mức, gỡ admin cuối cùng) thì
//! trả lỗi để hệ thống danh tính gửi lại; gửi lại không đổi nhóm thêm lần nữa, chỉ đồng bộ lại.

use autoxide_kernel::time::Timestamp;
use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::db::{
    Cond, Handle, InTenant, Queries as _, TenantKey, TenantTx, is_unique_violation,
};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use super::entity::{ScimGroupRow, ScimMappingRow, ScimMemberRow, ScimUserRow};
use super::error::ScimError;
use super::filter::{self, Filter, Literal, Op};
use super::group_sync::named_users;
use super::users::{always, never, text_condition};
use super::{BASE_PATH, GROUP_SCHEMA, LIST_SCHEMA, ScimCaller, ScimService, patch};
use crate::events;
use crate::user::entity::UserRow;

const NAME_MAX_LENGTH: usize = 255;
/// Nhiều thành viên nhất trong một lần ghi nhóm.
const MAX_MEMBERS: usize = 10_000;

fn now() -> Timestamp {
    Timestamp::now()
}

fn group_not_found(id: &str) -> ScimError {
    ScimError::not_found("Group", id)
}

/// Thân `Group` đã đọc và kiểm.
#[derive(Debug, Clone, PartialEq)]
struct GroupInput {
    display_name: String,
    external_id: Option<String>,
    members: BTreeSet<Uuid>,
}

fn parse_group(body: &Value) -> Result<GroupInput, ScimError> {
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let mut problems = Vec::new();
    let display_name = text("displayname").unwrap_or_default();
    if display_name.is_empty() || display_name.chars().count() > NAME_MAX_LENGTH {
        problems.push(format!("`displayName` must be 1 to {NAME_MAX_LENGTH} characters"));
    }
    let external_id = text("externalid");
    if external_id.as_ref().is_some_and(|id| id.chars().count() > NAME_MAX_LENGTH) {
        problems.push(format!("`externalId` must be at most {NAME_MAX_LENGTH} characters"));
    }
    let mut members = BTreeSet::new();
    match body.get("members") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for item in items {
                match item
                    .get("value")
                    .and_then(Value::as_str)
                    .and_then(|id| Uuid::try_parse(id.trim()).ok())
                {
                    Some(id) => {
                        members.insert(id);
                    }
                    None => problems
                        .push("every `members` entry needs the `value` of a User id".to_owned()),
                }
            }
        }
        Some(_) => problems.push("`members` must be a list".to_owned()),
    }
    if members.len() > MAX_MEMBERS {
        problems.push(format!("a group may have at most {MAX_MEMBERS} members"));
    }
    if !problems.is_empty() {
        problems.dedup();
        return Err(ScimError::invalid_value(problems.join("; ")));
    }
    Ok(GroupInput { display_name, external_id, members })
}

/// Thành viên của các nhóm `ids`: nhóm → [(ID người, tên)].
async fn members_of<H: Handle<Access = InTenant>>(
    handle: &H,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<(Uuid, String)>>, ScimError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = handle
        .find::<ScimMemberRow>()
        .filter(ScimMemberRow::GROUP_ID.is_in(ids.iter().copied()))
        .order_asc(ScimMemberRow::ID)
        .all()
        .await?;
    let names: HashMap<Uuid, String> = handle
        .find::<UserRow>()
        .filter(UserRow::ID.is_in(rows.iter().map(|row| row.user_id)))
        .all()
        .await?
        .into_iter()
        .map(|account| (account.id, account.name))
        .collect();
    let mut found: HashMap<Uuid, Vec<(Uuid, String)>> = HashMap::new();
    for row in rows {
        let name = names.get(&row.user_id).cloned().unwrap_or_default();
        found.entry(row.group_id).or_default().push((row.user_id, name));
    }
    Ok(found)
}

fn render(row: &ScimGroupRow, members: Option<&[(Uuid, String)]>) -> Value {
    let mut body = json!({
        "schemas": [GROUP_SCHEMA],
        "id": row.id,
        "displayName": row.display_name,
        "meta": {
            "resourceType": "Group",
            "created": row.created_at,
            "lastModified": row.updated_at,
            "location": format!("{BASE_PATH}/Groups/{}", row.id),
        },
    });
    if let Some(members) = members {
        body["members"] = members
            .iter()
            .map(|(id, name)| {
                json!({"value": id, "display": name, "type": "User", "$ref": format!("{BASE_PATH}/Users/{id}")})
            })
            .collect();
    }
    if let Some(external) = &row.external_id {
        body["externalId"] = json!(external);
    }
    body
}

impl ScimService {
    /// Nhóm của các người `ids` (thuộc tính `groups` của `User`): người → `[{value, display, $ref}]`.
    pub(crate) async fn groups_of(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<Value>>, ScimError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let read = tenant.db().read();
        let rows = read
            .find::<ScimMemberRow>()
            .filter(ScimMemberRow::USER_ID.is_in(ids.iter().copied()))
            .all()
            .await?;
        let groups: HashMap<Uuid, String> = read
            .find::<ScimGroupRow>()
            .filter(ScimGroupRow::ID.is_in(rows.iter().map(|row| row.group_id)))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.id, row.display_name))
            .collect();
        let mut found: HashMap<Uuid, Vec<Value>> = HashMap::new();
        for row in rows {
            let Some(name) = groups.get(&row.group_id) else { continue };
            found.entry(row.user_id).or_default().push(json!({
                "value": row.group_id,
                "display": name,
                "$ref": format!("{BASE_PATH}/Groups/{}", row.group_id),
            }));
        }
        Ok(found)
    }

    pub(crate) async fn get_group(
        &self,
        caller: &ScimCaller,
        id: &str,
        with_members: bool,
    ) -> Result<Value, ScimError> {
        let tenant = &caller.tenant;
        let group_id = Uuid::try_parse(id).map_err(|_| group_not_found(id))?;
        let read = tenant.db().read();
        let row = read
            .find::<ScimGroupRow>()
            .filter(ScimGroupRow::ID.eq(group_id))
            .one()
            .await?
            .ok_or_else(|| group_not_found(id))?;
        let members = if with_members { Some(members_of(&read, &[group_id]).await?) } else { None };
        let list = members
            .as_ref()
            .map(|members| members.get(&group_id).map(Vec::as_slice).unwrap_or_default());
        Ok(render(&row, list))
    }

    /// Một trang `Group`.
    pub(crate) async fn list_groups(
        &self,
        caller: &ScimCaller,
        filter: Option<&str>,
        start_index: u64,
        count: u64,
        with_members: bool,
    ) -> Result<Value, ScimError> {
        let tenant = &caller.tenant;
        let read = tenant.db().read();
        let condition = match filter.map(str::trim).filter(|filter| !filter.is_empty()) {
            Some(filter) => Some(group_condition(&read, &filter::parse(filter)?)?),
            None => None,
        };
        let matching = || {
            let select = read.find::<ScimGroupRow>();
            match &condition {
                Some(condition) => select.filter(condition.clone()),
                None => select,
            }
        };
        let total = matching().count().await?.unsigned_abs();
        // Phân trang theo chỉ số có chủ đích, như `Users`: đọc ID tới hết trang rồi bỏ phần trước.
        // Trang nằm hẳn sau dòng cuối: trang rỗng, không đọc gì thêm (như `Users`).
        let skip = start_index.saturating_sub(1);
        let rows = if count == 0 || skip >= total {
            Vec::new()
        } else {
            let ids: Vec<Uuid> = matching()
                .order_asc(ScimGroupRow::ID)
                .limit(skip.saturating_add(count))
                .select((ScimGroupRow::ID,))
                .all()
                .await?
                .into_iter()
                .skip(usize::try_from(skip).unwrap_or(usize::MAX))
                .map(|(id,)| id)
                .collect();
            read.find::<ScimGroupRow>()
                .filter(ScimGroupRow::ID.is_in(ids))
                .order_asc(ScimGroupRow::ID)
                .all()
                .await?
        };
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let members = if with_members { Some(members_of(&read, &ids).await?) } else { None };
        let resources: Vec<Value> = rows
            .iter()
            .map(|row| {
                let list = members
                    .as_ref()
                    .map(|members| members.get(&row.id).map(Vec::as_slice).unwrap_or_default());
                render(row, list)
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

    pub(crate) async fn create_group(
        &self,
        caller: &ScimCaller,
        body: &Value,
    ) -> Result<Value, ScimError> {
        let input = parse_group(&patch::lowercase_keys(body.clone()))?;
        let named = input.members.clone();
        let tenant = &caller.tenant;
        let transaction = tenant.db().begin_write().await?;
        let saved = self.save_group(&transaction, caller, None, &input).await;
        let (row, changed) = match saved {
            Ok(saved) => saved,
            Err(error) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
        transaction.commit().await?;
        // `Box::pin`: đồng bộ role của thành viên là future lớn, đặt trên heap.
        Box::pin(self.sync_group_members(caller, row.id, changed, &named)).await?;
        let members = fresh_members(tenant, row.id).await?;
        Ok(render(&row, Some(members.get(&row.id).map(Vec::as_slice).unwrap_or_default())))
    }

    pub(crate) async fn replace_group(
        &self,
        caller: &ScimCaller,
        id: &str,
        body: &Value,
    ) -> Result<Value, ScimError> {
        let body = patch::lowercase_keys(body.clone());
        self.update_group(caller, id, named_users(&body), |_| parse_group(&body)).await
    }

    pub(crate) async fn patch_group(
        &self,
        caller: &ScimCaller,
        id: &str,
        body: &Value,
    ) -> Result<Value, ScimError> {
        self.update_group(caller, id, named_users(body), |current| {
            let mut resource = patch::lowercase_keys(current);
            patch::apply(&mut resource, body, &["id"])?;
            parse_group(&resource)
        })
        .await
    }

    async fn update_group(
        &self,
        caller: &ScimCaller,
        id: &str,
        named: BTreeSet<Uuid>,
        change: impl FnOnce(Value) -> Result<GroupInput, ScimError>,
    ) -> Result<Value, ScimError> {
        let tenant = &caller.tenant;
        let group_id = Uuid::try_parse(id).map_err(|_| group_not_found(id))?;
        let transaction = tenant.db().begin_write().await?;
        let result = async {
            // Khoá dòng nhóm: hai PATCH thành viên cùng lúc nối đuôi nhau.
            let row = transaction
                .find::<ScimGroupRow>()
                .filter(ScimGroupRow::ID.eq(group_id))
                .for_update()
                .one()
                .await?
                .ok_or_else(|| group_not_found(id))?;
            let members = members_of(&transaction, &[group_id]).await?;
            let current =
                render(&row, Some(members.get(&group_id).map(Vec::as_slice).unwrap_or_default()));
            let input = change(current)?;
            self.save_group(&transaction, caller, Some(row), &input).await
        }
        .await;
        let (row, changed) = match result {
            Ok(saved) => saved,
            Err(error) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
        transaction.commit().await?;
        // `Box::pin`: đồng bộ role của thành viên là future lớn, đặt trên heap.
        Box::pin(self.sync_group_members(caller, row.id, changed, &named)).await?;
        let members = fresh_members(tenant, row.id).await?;
        Ok(render(&row, Some(members.get(&row.id).map(Vec::as_slice).unwrap_or_default())))
    }

    /// `DELETE /Groups/{id}`: xoá nhóm, thành viên và luật ánh xạ của nó; membership do nhóm cấp
    /// bị gỡ.
    pub(crate) async fn delete_group(
        &self,
        caller: &ScimCaller,
        id: &str,
    ) -> Result<(), ScimError> {
        let tenant = &caller.tenant;
        let group_id = Uuid::try_parse(id).map_err(|_| group_not_found(id))?;
        let transaction = tenant.db().begin_write().await?;
        let Some(row) = transaction
            .find::<ScimGroupRow>()
            .filter(ScimGroupRow::ID.eq(group_id))
            .for_update()
            .one()
            .await?
        else {
            transaction.rollback().await?;
            return Err(group_not_found(id));
        };
        // Xoá nhóm gỡ mọi luật của nó và role nó đã cấp: người tạo token phải gỡ được từng role.
        if let Err(error) =
            self.require_group_grantable(&transaction, caller, group_id, false).await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        let former: BTreeSet<Uuid> = transaction
            .find::<ScimMemberRow>()
            .filter(ScimMemberRow::GROUP_ID.eq(group_id))
            .all()
            .await?
            .into_iter()
            .map(|row| row.user_id)
            .collect();
        transaction
            .delete::<ScimMemberRow>()
            .filter(ScimMemberRow::GROUP_ID.eq(group_id))
            .exec()
            .await?;
        transaction
            .delete::<ScimMappingRow>()
            .filter(ScimMappingRow::GROUP_ID.eq(group_id))
            .exec()
            .await?;
        transaction.delete::<ScimGroupRow>().filter(ScimGroupRow::ID.eq(group_id)).exec().await?;
        let event = events::ScimGroupDeleted {
            before: events::DeletedScimGroup {
                id: group_id,
                display_name: row.display_name.clone(),
                members: former.len(),
            },
        };
        self.outbox
            .record(&transaction, tenant, caller.actor(), group_subject(group_id), &event)
            .await?;
        transaction.commit().await?;
        self.sync_users(caller, &former).await
    }

    /// Ghi nhóm trong `transaction`; trả dòng nhóm và những người có thành viên đổi.
    async fn save_group(
        &self,
        transaction: &TenantTx,
        caller: &ScimCaller,
        existing: Option<ScimGroupRow>,
        input: &GroupInput,
    ) -> Result<(ScimGroupRow, BTreeSet<Uuid>), ScimError> {
        let tenant = &caller.tenant;
        let own_id = existing.as_ref().map(|row| row.id);
        let key = input.display_name.to_lowercase();
        let mut taken = transaction
            .find::<ScimGroupRow>()
            .filter(ScimGroupRow::DISPLAY_NAME_KEY.eq(key.clone()));
        if let Some(own) = own_id {
            taken = taken.filter(ScimGroupRow::ID.ne(own));
        }
        if taken.exists().await? {
            return Err(ScimError::uniqueness(format!(
                "displayName `{}` is already used by another Group.",
                input.display_name
            )));
        }
        if let Some(external) = &input.external_id {
            let mut taken = transaction
                .find::<ScimGroupRow>()
                .filter(ScimGroupRow::EXTERNAL_ID.eq(Some(external.clone())));
            if let Some(own) = own_id {
                taken = taken.filter(ScimGroupRow::ID.ne(own));
            }
            if taken.exists().await? {
                return Err(ScimError::uniqueness(format!(
                    "externalId `{external}` is already used by another Group."
                )));
            }
        }
        // Thành viên phải là User SCIM của khách này.
        if !input.members.is_empty() {
            let known: BTreeSet<Uuid> = transaction
                .find::<ScimUserRow>()
                .filter(ScimUserRow::ID.is_in(input.members.iter().copied()))
                .all()
                .await?
                .into_iter()
                .map(|row| row.id)
                .collect();
            if let Some(unknown) = input.members.difference(&known).next() {
                return Err(ScimError::invalid_value(format!(
                    "`members`: no User of this tenant has the id `{unknown}`."
                )));
            }
        }
        let now = now();
        let row = ScimGroupRow {
            tenant_id: TenantKey::new(tenant.id()),
            id: own_id.unwrap_or_else(Uuid::now_v7),
            display_name: input.display_name.clone(),
            display_name_key: key,
            external_id: input.external_id.clone(),
            external_key: input.external_id.as_ref().map(|external| external.to_lowercase()),
            created_at: existing.as_ref().map_or(now, |row| row.created_at),
            updated_at: now,
        };
        match &existing {
            Some(_) => {
                transaction
                    .update::<ScimGroupRow>()
                    .set(ScimGroupRow::DISPLAY_NAME, row.display_name.clone())
                    .set(ScimGroupRow::DISPLAY_NAME_KEY, row.display_name_key.clone())
                    .set(ScimGroupRow::EXTERNAL_ID, row.external_id.clone())
                    .set(ScimGroupRow::EXTERNAL_KEY, row.external_key.clone())
                    .set(ScimGroupRow::CREATED_AT, row.created_at)
                    .set(ScimGroupRow::UPDATED_AT, row.updated_at)
                    .filter(ScimGroupRow::ID.eq(row.id))
                    .exec()
                    .await
                    .map_err(unique_to_scim)?;
            }
            None => {
                transaction.insert(row.clone()).exec().await.map_err(unique_to_scim)?;
            }
        }
        let before: BTreeSet<Uuid> = transaction
            .find::<ScimMemberRow>()
            .filter(ScimMemberRow::GROUP_ID.eq(row.id))
            .all()
            .await?
            .into_iter()
            .map(|row| row.user_id)
            .collect();
        let added: Vec<Uuid> = input.members.difference(&before).copied().collect();
        let removed: Vec<Uuid> = before.difference(&input.members).copied().collect();
        // Thêm / bớt thành viên là cấp / gỡ role theo luật của nhóm: kiểm TRƯỚC khi ghi, để token
        // quyền thấp không để lại thành viên "chờ" mà lần đồng bộ sau (của người khác) biến thành
        // quyền. Đổi tên nhóm không đổi gì (luật gắn ID nhóm).
        if !added.is_empty() {
            self.require_group_grantable(transaction, caller, row.id, true).await?;
        }
        if !removed.is_empty() {
            self.require_group_grantable(transaction, caller, row.id, false).await?;
        }
        if !removed.is_empty() {
            transaction
                .delete::<ScimMemberRow>()
                .filter(ScimMemberRow::GROUP_ID.eq(row.id))
                .filter(ScimMemberRow::USER_ID.is_in(removed.iter().copied()))
                .exec()
                .await?;
        }
        for user_id in &added {
            let member = ScimMemberRow {
                tenant_id: TenantKey::new(tenant.id()),
                id: Uuid::now_v7(),
                group_id: row.id,
                user_id: *user_id,
                // Luật của nhóm chỉ cấp cho thành viên mà người này cấp được role.
                added_by: Some(caller.created_by),
                created_at: now,
            };
            transaction.insert(member).exec().await.map_err(unique_to_scim)?;
        }
        let subject = group_subject(row.id);
        match &existing {
            None => {
                let event = events::ScimGroupCreated {
                    after: events::CreatedScimGroup {
                        id: row.id,
                        display_name: row.display_name.clone(),
                        members: added.clone(),
                    },
                };
                self.outbox.record(transaction, tenant, caller.actor(), subject, &event).await?;
            }
            Some(previous)
                if previous.display_name != row.display_name
                    || previous.external_id != row.external_id
                    || !added.is_empty()
                    || !removed.is_empty() =>
            {
                let event = events::ScimGroupUpdated::Synced(events::ScimGroupSynced {
                    before: events::ScimGroupName { display_name: previous.display_name.clone() },
                    after: events::ScimGroupSync {
                        display_name: row.display_name.clone(),
                        added: added.clone(),
                        removed: removed.clone(),
                    },
                });
                self.outbox.record(transaction, tenant, caller.actor(), subject, &event).await?;
            }
            Some(_) => {}
        }
        let changed = added.into_iter().chain(removed).collect();
        Ok((row, changed))
    }

    /// Người tạo token của `caller` cấp (`give`) hay gỡ được mọi (nút, role) mà luật ánh xạ của
    /// nhóm `group_id` cấp không; không thì 403.
    async fn require_group_grantable(
        &self,
        transaction: &TenantTx,
        caller: &ScimCaller,
        group_id: Uuid,
        give: bool,
    ) -> Result<(), ScimError> {
        let tenant = &caller.tenant;
        let pairs: Vec<(Uuid, Uuid)> = transaction
            .find::<ScimMappingRow>()
            .filter(ScimMappingRow::GROUP_ID.eq(group_id))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.org_id, row.role_id))
            .collect();
        if pairs.is_empty() {
            return Ok(());
        }
        let authority = self.authority(caller).await?;
        let (given, taken) = if give { (pairs, Vec::new()) } else { (Vec::new(), pairs) };
        crate::role::require_grantable(transaction, tenant, &authority, &given, &taken).await?;
        Ok(())
    }
}

impl ScimService {
    /// Duyệt thành viên `user_id` của nhóm `group_id`: `principal` thành người chịu trách nhiệm cho thành viên đó
    /// (`added_by`), nên phải cấp được MỌI luật của nhóm (403 `auth.role_beyond_you`), rồi đồng bộ người đó. Gọi lại
    /// được (duyệt lại chỉ ghi lại người duyệt và đồng bộ lại).
    pub(crate) async fn approve_member(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        group_id: Uuid,
        user_id: Uuid,
        email: &str,
    ) -> Result<super::group_sync::SyncReport, autoxide_kernel::error::Error> {
        // Người duyệt bảo lãnh đúng email của tài khoản: phải xem được email đầy đủ (bước 54 P8), không thì 409 / 200
        // thành cách dò email.
        principal.require(&crate::permissions::READ_PERSONAL)?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng nhóm như khi ghi thành viên hay luật: mọi lần đổi của một nhóm nối đuôi nhau.
        let found = transaction
            .find::<ScimGroupRow>()
            .filter(ScimGroupRow::ID.eq(group_id))
            .for_update()
            .one()
            .await?;
        if found.is_none() {
            transaction.rollback().await?;
            return Err(super::mappings::group_not_found(group_id));
        }
        // Tự duyệt mình vào nhóm cấp role mà đang có membership có điều kiện (bước 54 P5): như tự cấp role.
        if principal.user_id() == user_id
            && crate::role::conditions::holds_conditions(&transaction, user_id).await?
        {
            transaction.rollback().await?;
            return Err(crate::role::conditions::own_conditions());
        }
        // Khoá dòng người dùng NGAY sau dòng nhóm, trước mọi dòng khác của người đó (thứ tự khoá cố định, tránh
        // deadlock với xoá tài khoản trên Postgres), rồi so email người duyệt đã thấy với email hiện tại: người duyệt
        // bảo lãnh đúng email đó — token khác đổi email ngay trước khi duyệt thì từ chối.
        let account = transaction
            .find::<UserRow>()
            .filter(UserRow::ID.eq(user_id))
            .for_update()
            .one()
            .await?;
        if let Some(account) = &account
            && !account.email.eq_ignore_ascii_case(email.trim())
        {
            transaction.rollback().await?;
            return Err(super::owners::member_email_changed(user_id));
        }
        let Some(row) = transaction
            .find::<ScimMemberRow>()
            .filter(ScimMemberRow::GROUP_ID.eq(group_id))
            .filter(ScimMemberRow::USER_ID.eq(user_id))
            .one()
            .await?
        else {
            transaction.rollback().await?;
            return Err(super::owners::member_not_found(group_id, user_id));
        };
        let pairs: Vec<(Uuid, Uuid)> = transaction
            .find::<ScimMappingRow>()
            .filter(ScimMappingRow::GROUP_ID.eq(group_id))
            .all()
            .await?
            .into_iter()
            .map(|rule| (rule.org_id, rule.role_id))
            .collect();
        if let Err(error) =
            crate::role::require_grantable(&transaction, tenant, principal, &pairs, &[]).await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        transaction
            .update::<ScimMemberRow>()
            .set(ScimMemberRow::ADDED_BY, Some(principal.user_id()))
            .filter(ScimMemberRow::ID.eq(row.id))
            .exec()
            .await?;
        // Người bảo lãnh tài khoản (và email của nó) cũ không cấp được role của nhóm: người duyệt nhận bảo lãnh, và mọi
        // cửa vào cũ — kể cả do email người cũ đặt — bị thu hồi trong CÙNG transaction, dưới khoá dòng người dùng (đổi
        // email qua SCIM cũng khoá dòng này).
        let vouched = self.take_vouch(&transaction, tenant, principal, user_id, &pairs).await?;
        let event = events::ScimGroupUpdated::MemberApproved(events::ScimMemberApproved {
            before: events::WaitingScimMember { member: user_id, added_by: row.added_by },
            after: events::ApprovedScimMember {
                member: user_id,
                added_by: principal.user_id(),
                approved: true,
                vouched,
            },
        });
        self.outbox
            .record(
                &transaction,
                tenant,
                autoxide_kernel::event::Actor::from(principal),
                group_subject(group_id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(%group_id, %user_id, "SCIM group member approved");
        let users = BTreeSet::from([user_id]);
        Ok(self
            .sync_in(tenant, autoxide_kernel::event::Actor::from(principal), principal, &users)
            .await)
    }

    /// Khi duyệt người `user_id` cho các (nút, role) `pairs`: người bảo lãnh liên kết SCIM hiện tại không cấp được một
    /// cặp thì `principal` nhận bảo lãnh và mọi cửa vào cũ của tài khoản bị thu hồi (`lock_out_in`), trong
    /// `transaction` (bên gọi đã khoá dòng người dùng). Trả `true` khi đã chuyển bảo lãnh.
    async fn take_vouch(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        user_id: Uuid,
        pairs: &[(Uuid, Uuid)],
    ) -> Result<bool, autoxide_kernel::error::Error> {
        // Dòng người dùng đã khoá ở `approve_member`.
        let Some(link) =
            transaction.find::<ScimUserRow>().filter(ScimUserRow::ID.eq(user_id)).one().await?
        else {
            return Ok(false);
        };
        if link.created_by == Some(principal.user_id()) {
            return Ok(false);
        }
        let voucher = self.authority_of(tenant, link.created_by).await?;
        let mut covered = true;
        for pair in pairs {
            if !crate::role::grantable(transaction, tenant, &voucher, *pair, true).await? {
                covered = false;
                break;
            }
        }
        if covered {
            return Ok(false);
        }
        let actor = autoxide_kernel::event::Actor::from(principal);
        self.users.lock_out_in(tenant, transaction, actor, user_id).await?;
        transaction
            .update::<ScimUserRow>()
            .set(ScimUserRow::CREATED_BY, Some(principal.user_id()))
            .filter(ScimUserRow::ID.eq(user_id))
            .exec()
            .await?;
        tracing::warn!(%user_id, "SCIM approval vouches for an account: sign-in credentials revoked");
        Ok(true)
    }
}

pub(crate) fn group_subject(id: Uuid) -> Option<String> {
    Some(format!("auth.scim_group:{id}"))
}

fn unique_to_scim(error: autoxide_kernel::error::Error) -> ScimError {
    if is_unique_violation(&error) {
        return ScimError::uniqueness(
            "displayName or externalId is already used by another Group.",
        );
    }
    ScimError::from(error)
}

/// Thành viên của nhóm `group_id`, đọc trên kết nối ghi (transaction ngắn chỉ đọc): ngay sau commit và đồng bộ,
/// read replica có thể trễ.
async fn fresh_members(
    tenant: &TenantContext,
    group_id: Uuid,
) -> Result<HashMap<Uuid, Vec<(Uuid, String)>>, ScimError> {
    let transaction = tenant.db().begin_write().await?;
    let members = members_of(&transaction, &[group_id]).await?;
    transaction.commit().await?;
    Ok(members)
}

/// Điều kiện SQL cho bộ lọc `Group`: `displayName`, `externalId`, `id`, `members` (`members.value`,
/// chỉ `eq`).
fn group_condition<H: Handle<Access = InTenant>>(
    handle: &H,
    filter: &Filter,
) -> Result<Cond<ScimGroupRow>, ScimError> {
    let text = |attribute: &str, value: &Literal| match value {
        Literal::Text(text) => Ok(text.clone()),
        _ => {
            Err(ScimError::invalid_filter(format!("`{attribute}` compares with a quoted string.")))
        }
    };
    Ok(match filter {
        Filter::And(left, right) => {
            Cond::all().with(group_condition(handle, left)?).with(group_condition(handle, right)?)
        }
        Filter::Or(left, right) => {
            Cond::any().with(group_condition(handle, left)?).with(group_condition(handle, right)?)
        }
        Filter::Present { attribute } => match attribute.as_str() {
            "externalid" => ScimGroupRow::EXTERNAL_ID.is_not_null(),
            "displayname" | "id" => always(ScimGroupRow::ID),
            other => return Err(unknown_attribute(other)),
        },
        Filter::Compare { attribute, op, value } => match attribute.as_str() {
            "displayname" => text_condition(
                ScimGroupRow::DISPLAY_NAME_KEY,
                *op,
                &text(attribute, value)?.to_lowercase(),
            ),
            "externalid" => {
                let wanted = text(attribute, value)?;
                match op {
                    Op::Eq => ScimGroupRow::EXTERNAL_ID.eq(Some(wanted)),
                    Op::Ne => ScimGroupRow::EXTERNAL_ID.ne(Some(wanted)),
                    _ => text_condition(ScimGroupRow::EXTERNAL_KEY, *op, &wanted.to_lowercase()),
                }
            }
            "id" => match (Uuid::try_parse(&text(attribute, value)?), op) {
                (Ok(id), Op::Eq) => ScimGroupRow::ID.eq(id),
                (Ok(id), Op::Ne) => ScimGroupRow::ID.ne(id),
                (Err(_), Op::Ne) => always(ScimGroupRow::ID),
                (_, Op::Eq) => never(ScimGroupRow::ID),
                _ => return Err(ScimError::invalid_filter("`id` supports eq and ne only.")),
            },
            "members" | "members.value" => {
                if *op != Op::Eq {
                    return Err(ScimError::invalid_filter("`members` supports eq only."));
                }
                let Ok(user_id) = Uuid::try_parse(&text(attribute, value)?) else {
                    return Ok(never(ScimGroupRow::ID));
                };
                let groups =
                    handle.sub(ScimMemberRow::GROUP_ID).filter(ScimMemberRow::USER_ID.eq(user_id));
                ScimGroupRow::ID.in_sub(groups)
            }
            other => return Err(unknown_attribute(other)),
        },
    })
}

fn unknown_attribute(attribute: &str) -> ScimError {
    ScimError::invalid_filter(format!(
        "Cannot filter Groups by `{attribute}`; use displayName, externalId, id or members."
    ))
}
