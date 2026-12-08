//! Nhóm khách (bước 47 mục 2): nhóm `manual` (nhân viên thêm) hay `rule` (quy tắc là dữ liệu JSON có
//! kiểm). Nhóm dùng cho bảng giá của `catalog` (mã `price_group`) và khuyến mại của `promotions` (ID
//! nhóm) qua `BuyerGroups` cắm vào `orders` — ID nhóm là UUID mờ với hai module đó.
//!
//! Quy tắc dịch thẳng thành điều kiện SQL trên bảng hồ sơ ([`GroupRule::condition`]): xem trước,
//! đánh giá một hồ sơ và đánh giá cả nhóm dùng cùng một điều kiện, chạy như nhau trên hai database.

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Col, Cond, Handle, InTenant, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::Duration;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::entity::{group, group_member, profile};
use crate::errors;
use crate::events::{GroupChanged, GroupChangedSnapshot};
use crate::permissions::SEGMENTS_MANAGE;
use crate::service::{CUSTOMER, CustomersService, now};
use autoxide_kernel::event::Change;

pub(crate) const MANUAL: &str = "manual";
pub(crate) const RULE: &str = "rule";

/// Rule of a rule group: a customer belongs when ALL given conditions hold.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = CustomerGroupRule)]
#[serde(deny_unknown_fields)]
pub(crate) struct GroupRule {
    /// Total spent at least this much, in the smallest unit of the shop's currency (e.g. `5000000`
    /// for 5,000,000 VND).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_spent_min: Option<i64>,
    /// At least this many orders (cancelled orders do not count).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orders_count_min: Option<i64>,
    /// Ordered within the last N days (1 to 3650).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_order_within_days: Option<i64>,
    /// Membership tier code is one of these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tier_in: Vec<String>,
    /// Has at least one of these tags (ids from `/api/v1/kernel/tags`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags_any: Vec<Uuid>,
    /// Registered or first bought at one of these units or below them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub org_in: Vec<Uuid>,
}

impl GroupRule {
    /// Kiểm quy tắc; lỗi thêm vào `problems` (trường `rule.<…>`).
    pub(crate) fn check(&self, problems: &mut Vec<FieldError>) {
        let empty = self.total_spent_min.is_none()
            && self.orders_count_min.is_none()
            && self.last_order_within_days.is_none()
            && self.tier_in.is_empty()
            && self.tags_any.is_empty()
            && self.org_in.is_empty();
        if empty {
            problems.push(FieldError::new("rule", "required", "must have at least one condition"));
        }
        if self.total_spent_min.is_some_and(|value| value < 0) {
            problems.push(FieldError::new("rule.total_spent_min", "range", "must not be negative"));
        }
        if self.orders_count_min.is_some_and(|value| value < 0) {
            problems.push(FieldError::new(
                "rule.orders_count_min",
                "range",
                "must not be negative",
            ));
        }
        if self.last_order_within_days.is_some_and(|days| !(1..=3650).contains(&days)) {
            problems.push(FieldError::new(
                "rule.last_order_within_days",
                "range",
                "must be from 1 to 3650",
            ));
        }
        if self.tier_in.len() > 50 || self.tags_any.len() > 50 || self.org_in.len() > 50 {
            problems.push(FieldError::new("rule", "length", "lists hold at most 50 values"));
        }
    }

    /// Điều kiện trên bảng hồ sơ.
    pub(crate) fn condition(&self, tenant: &TenantContext) -> Cond<profile::Model> {
        let mut condition = Cond::all();
        if let Some(min) = self.total_spent_min {
            condition = condition.with(profile::Model::TOTAL_SPENT_MINOR.gte(min));
        }
        if let Some(min) = self.orders_count_min {
            condition = condition.with(profile::Model::ORDERS_COUNT.gte(min));
        }
        if let Some(days) = self.last_order_within_days {
            condition = condition.with(
                profile::Model::LAST_ORDER_AT.gte(Some(now() - Duration::from_hours(24 * days))),
            );
        }
        if !self.tier_in.is_empty() {
            condition = condition
                .with(profile::Model::TIER_CODE.is_in(self.tier_in.iter().cloned().map(Some)));
        }
        if !self.tags_any.is_empty() {
            condition = condition.with(autoxide_kernel::unstable::tags::TagIndex.cond(
                tenant,
                CUSTOMER,
                profile::Model::ID,
                &self.tags_any,
                &[],
            ));
        }
        if !self.org_in.is_empty() {
            let roots: Vec<OrgId> = self.org_in.iter().copied().map(OrgId::from_uuid).collect();
            condition = condition.with(OrgTree::subtree(tenant, &roots, profile::Model::ORG_ID));
        }
        condition
    }
}

/// Nhóm mới hay thay đổi của nhóm (`None`: giữ nguyên khi sửa).
#[derive(Debug, Clone, Default)]
pub(crate) struct GroupInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub kind: Option<String>,
    pub rule: Option<GroupRule>,
    /// `Some("")` xoá mã.
    pub price_group: Option<String>,
    pub org_id: Option<Uuid>,
}

/// Một nhóm và số thành viên.
#[derive(Debug, Clone)]
pub(crate) struct GroupView {
    pub row: group::Model,
    pub members: u64,
}

/// Điều kiện của nhóm `row` trên bảng hồ sơ: quy tắc và nhánh của nhóm. `None`: nhóm tay.
pub(crate) fn group_condition(
    tenant: &TenantContext,
    row: &group::Model,
) -> Option<Cond<profile::Model>> {
    let rule: GroupRule = serde_json::from_str(row.rule.as_deref()?).ok()?;
    let mut condition = rule.condition(tenant);
    if row.org_id != root_of(tenant.id()).as_uuid() {
        condition = condition.with(OrgTree::subtree(
            tenant,
            &[OrgId::from_uuid(row.org_id)],
            profile::Model::ORG_ID,
        ));
    }
    Some(condition)
}

fn check_input(input: &GroupInput, creating: bool, kind: &str, problems: &mut Vec<FieldError>) {
    match &input.name {
        Some(name) if !name.trim().is_empty() && name.trim().chars().count() <= 100 => {}
        Some(_) => problems.push(FieldError::new("name", "length", "must be 1 to 100 characters")),
        None if creating => problems.push(FieldError::new("name", "required", "is required")),
        None => {}
    }
    if input.description.as_ref().is_some_and(|text| text.chars().count() > 500) {
        problems.push(FieldError::new("description", "length", "must be at most 500 characters"));
    }
    if ![MANUAL, RULE].contains(&kind) {
        problems.push(FieldError::new("kind", "invalid", "must be `manual` or `rule`"));
    }
    match (&input.rule, kind) {
        (Some(rule), RULE) => rule.check(problems),
        (None, RULE) if creating => {
            problems.push(FieldError::new("rule", "required", "a rule group needs a rule"));
        }
        (Some(_), MANUAL) => {
            problems.push(FieldError::new("rule", "invalid", "a manual group has no rule"));
        }
        _ => {}
    }
    if let Some(code) = input.price_group.as_deref().filter(|code| !code.is_empty()) {
        let ok = code.len() <= 64
            && code.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !ok {
            problems.push(FieldError::new(
                "price_group",
                "invalid",
                "must be up to 64 characters of `a-z`, `0-9` and `_`",
            ));
        }
    }
}

impl CustomersService {
    async fn group_in_scope(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<group::Model, Error> {
        self.group_visible(tenant, principal, &SEGMENTS_MANAGE, id).await
    }

    /// Nhóm `id` trong phạm vi `permission` của người gọi; ngoài phạm vi: 404.
    async fn group_visible(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &autoxide_kernel::access::ScopedPermission,
        id: Uuid,
    ) -> Result<group::Model, Error> {
        let db = tenant.db();
        let read = db.read();
        let row = read
            .find::<group::Model>()
            .filter(group::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(errors::group_not_found)?;
        principal
            .require_at(&read, permission, OrgTarget::unowned(OrgId::from_uuid(row.org_id)))
            .await
            .map_err(|error| {
                if error.code() == "org_out_of_scope" { errors::group_not_found() } else { error }
            })?;
        Ok(row)
    }

    async fn name_taken<H: Handle<Access = InTenant>>(
        handle: &H,
        name: &str,
        except: Option<Uuid>,
    ) -> Result<bool, Error> {
        let mut select =
            handle.find::<group::Model>().filter(group::Model::NAME.eq(name.to_owned()));
        if let Some(id) = except {
            select = select.filter(group::Model::ID.ne(id));
        }
        select.exists().await
    }

    /// Tạo nhóm ở nút `org_id` (mặc định nút gốc) — `customers.segments.manage` ở đó.
    pub(crate) async fn create_group(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: GroupInput,
    ) -> Result<group::Model, Error> {
        let kind = input.kind.clone().unwrap_or_else(|| MANUAL.to_owned());
        let mut problems = Vec::new();
        check_input(&input, true, &kind, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let name = input.name.clone().unwrap_or_default().trim().to_owned();
        let org = OrgId::from_uuid(input.org_id.unwrap_or_else(|| root_of(tenant.id()).as_uuid()));
        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, &SEGMENTS_MANAGE, OrgTarget::unowned(org)).await?;
        if Self::name_taken(&transaction, &name, None).await? {
            return Err(errors::group_name_taken(&name));
        }
        let at = now();
        let row = group::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org.as_uuid(),
            name,
            description: input.description.filter(|text| !text.trim().is_empty()),
            kind,
            rule: input.rule.map(|rule| json!(rule).to_string()),
            price_group: input.price_group.filter(|code| !code.is_empty()),
            created_at: at,
            updated_at: at,
        };
        transaction.insert(row.clone()).exec().await?;
        self.group_event(&transaction, tenant, principal, &row, "created").await?;
        if row.kind == RULE {
            self.schedule_group_evaluation(&transaction, tenant, row.id).await?;
        }
        transaction.commit().await?;
        Ok(row)
    }

    /// Sửa nhóm `id`. Đổi quy tắc → đánh giá lại thành viên (job).
    pub(crate) async fn update_group(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: GroupInput,
    ) -> Result<group::Model, Error> {
        let current = self.group_in_scope(tenant, principal, id).await?;
        let mut problems = Vec::new();
        if input.kind.as_deref().is_some_and(|kind| kind != current.kind) {
            problems.push(FieldError::new(
                "kind",
                "immutable",
                "cannot change; create a new group instead",
            ));
        }
        check_input(&input, false, &current.kind, &mut problems);
        if input.org_id.is_some_and(|org| org != current.org_id) {
            problems.push(FieldError::new("org_id", "immutable", "cannot change"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = tenant.db().begin_write().await?;
        let mut row = transaction
            .find::<group::Model>()
            .filter(group::Model::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(errors::group_not_found)?;
        // Lệnh ghi: kiểm lại theo luật ghi trong transaction (nút đang khoá, độ sâu `own`).
        principal
            .require_write_at(
                &transaction,
                &SEGMENTS_MANAGE,
                OrgTarget::unowned(OrgId::from_uuid(row.org_id)),
            )
            .await?;
        if let Some(name) = &input.name {
            let name = name.trim().to_owned();
            if Self::name_taken(&transaction, &name, Some(id)).await? {
                return Err(errors::group_name_taken(&name));
            }
            row.name = name;
        }
        if let Some(description) = input.description {
            row.description = (!description.trim().is_empty()).then_some(description);
        }
        let rule_changed = input.rule.is_some();
        if let Some(rule) = input.rule {
            row.rule = Some(json!(rule).to_string());
        }
        if let Some(code) = input.price_group {
            row.price_group = (!code.is_empty()).then_some(code);
        }
        row.updated_at = now();
        // Ghi mọi cột sửa được (cột không đổi ghi lại giá trị cũ — dòng đang khoá).
        let updated = transaction
            .update::<group::Model>()
            .set(group::Model::NAME, row.name)
            .set(group::Model::DESCRIPTION, row.description)
            .set(group::Model::RULE, row.rule)
            .set(group::Model::PRICE_GROUP, row.price_group)
            .set(group::Model::UPDATED_AT, row.updated_at)
            .filter(group::Model::ID.eq(id))
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(errors::group_not_found)?;
        self.group_event(&transaction, tenant, principal, &updated, "updated").await?;
        if rule_changed {
            self.schedule_group_evaluation(&transaction, tenant, id).await?;
        }
        transaction.commit().await?;
        Ok(updated)
    }

    /// Xoá nhóm `id` và mọi thành viên của nó (bảng giá / khuyến mại còn trỏ tới ID nhóm thì không
    /// còn khớp ai nữa).
    pub(crate) async fn delete_group(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let current = self.group_in_scope(tenant, principal, id).await?;
        let transaction = tenant.db().begin_write().await?;
        // Lệnh ghi: kiểm lại theo luật ghi trong transaction (nút đang khoá, độ sâu `own`).
        principal
            .require_write_at(
                &transaction,
                &SEGMENTS_MANAGE,
                OrgTarget::unowned(OrgId::from_uuid(current.org_id)),
            )
            .await?;
        transaction
            .delete::<group_member::Model>()
            .filter(group_member::Model::GROUP_ID.eq(id))
            .exec()
            .await?;
        transaction.delete::<group::Model>().filter(group::Model::ID.eq(id)).exec().await?;
        self.group_event(&transaction, tenant, principal, &current, "deleted").await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn group_event(
        &self,
        connection: &autoxide_kernel::db::TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        row: &group::Model,
        action: &str,
    ) -> Result<(), Error> {
        self.outbox
            .record(
                connection,
                tenant,
                Actor::user(principal.user_id()),
                Some(format!("customers.group:{}", row.id)),
                &GroupChanged(Change::created(GroupChangedSnapshot {
                    group_id: row.id,
                    org_id: row.org_id,
                    name: row.name.clone(),
                    kind: row.kind.clone(),
                    action: action.to_owned(),
                })),
            )
            .await
    }

    /// Một nhóm trong phạm vi, kèm số thành viên.
    pub(crate) async fn group(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<GroupView, Error> {
        let row = self.group_in_scope(tenant, principal, id).await?;
        let members = tenant
            .db()
            .read()
            .find::<group_member::Model>()
            .filter(group_member::Model::GROUP_ID.eq(id))
            .count()
            .await?;
        Ok(GroupView { row, members: u64::try_from(members).unwrap_or_default() })
    }

    /// Một trang nhóm trong phạm vi `customers.segments.manage` (hay `customers.read`: nhân viên
    /// xem hồ sơ cần biết tên nhóm).
    pub(crate) async fn list_groups(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<group::Model>, Error> {
        let permission = if crate::permissions::holds(principal, &SEGMENTS_MANAGE) {
            &SEGMENTS_MANAGE
        } else {
            &crate::permissions::READ
        };
        let scope =
            principal.scope(permission, group::Model::ORG_ID, None::<Col<group::Model, Uuid>>)?;
        tenant.db().read().find::<group::Model>().filter(scope).page(group::Model::ID, page).await
    }

    /// Số hồ sơ khớp quy tắc của nhóm `id` lúc này (xem trước, không ghi gì) — với
    /// `customers.segments.manage` hay `customers.read` ở nút của nhóm.
    pub(crate) async fn preview_group(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<u64, Error> {
        let permission = if crate::permissions::holds(principal, &SEGMENTS_MANAGE) {
            &SEGMENTS_MANAGE
        } else {
            &crate::permissions::READ
        };
        let row = self.group_visible(tenant, principal, permission, id).await?;
        self.count_matching(tenant, &row).await
    }

    /// Số hồ sơ khớp nhóm `row` (nhóm tay: số thành viên).
    pub(crate) async fn count_matching(
        &self,
        tenant: &TenantContext,
        row: &group::Model,
    ) -> Result<u64, Error> {
        let db = tenant.db();
        let read = db.read();
        let count = match group_condition(tenant, row) {
            Some(condition) => read.find::<profile::Model>().filter(condition).count().await?,
            None => {
                read.find::<group_member::Model>()
                    .filter(group_member::Model::GROUP_ID.eq(row.id))
                    .count()
                    .await?
            }
        };
        Ok(u64::try_from(count).unwrap_or_default())
    }
}
