//! Luật: tạo, đọc, sửa, xoá, bật, tắt. Luật thuộc một nút của cây tổ chức (bước 34): danh sách lọc
//! theo phạm vi của `automations.read`, ghi kiểm `automations.manage` ở nút của luật TRONG
//! transaction ghi.
//!
//! Luật chạy với quyền HIỆN TẠI của `run_as`: người tạo, hay người bật luật (người bật chịu trách
//! nhiệm — luật do AI agent tạo nằm ở `pending_approval` tới khi một người có quyền bật nó, và từ đó
//! chạy với quyền của người đó).

use autoxide_kernel::access::{ActorKind, OrgTarget, Principal, Scope};
use autoxide_kernel::db::{Col, InTenant, Queries as _, TenantKey, Update};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::{self, Timestamp};
use jiff::tz::TimeZone;
use serde_json::{Value, json};
use uuid::Uuid;

use super::validate::RawBody;
use super::{Automations, human_required, now, rule_not_found};
use crate::definition::RuleBody;
use crate::entity::rule;
use crate::events::{self, Change};
use crate::permissions::{AUTOMATIONS_MANAGE, AUTOMATIONS_READ};

pub(crate) type Rule = rule::Model;

/// Trạng thái của luật.
pub(crate) const ACTIVE: &str = "active";
pub(crate) const DISABLED: &str = "disabled";
pub(crate) const PENDING_APPROVAL: &str = "pending_approval";
pub(crate) const PAUSED: &str = "paused";

/// Dữ liệu để tạo luật (đã qua kiểm độ dài ở REST / MCP).
#[derive(Debug, Clone)]
pub(crate) struct NewRule {
    pub name: String,
    pub description: Option<String>,
    /// Nút của luật; `None`: nút duy nhất người tạo được quản lý luật (gốc khi có quyền toàn khách).
    pub org_id: Option<Uuid>,
    pub body: RawBody,
    /// `false`: lưu ở trạng thái tắt.
    pub enabled: bool,
}

/// Thay đổi cho một luật; trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct RuleChanges {
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub trigger: Option<Value>,
    pub conditions: Option<Value>,
    pub actions: Option<Value>,
}

/// Bộ lọc danh sách luật.
#[derive(Debug, Clone, Default)]
pub(crate) struct RuleFilter {
    pub status: Option<String>,
    pub trigger_type: Option<String>,
}

impl Automations {
    /// Tạo luật. Người gọi là AI agent thì luật chờ một người bật (`pending_approval`).
    pub(crate) async fn create_rule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewRule,
    ) -> Result<Rule, Error> {
        principal.require(&AUTOMATIONS_MANAGE)?;
        check_name(&input.name)?;
        let org = match input.org_id {
            Some(org) => OrgId::from_uuid(org),
            None => default_org(tenant, principal)?,
        };
        let body = self.validate(tenant, principal, &input.body).await?;
        self.authorize_actions(principal, &body)?;
        let zone = self.zone(tenant, org, &body).await;
        let now = now();
        let agent = principal.actor_kind() == ActorKind::Agent;
        let status = match (agent, input.enabled) {
            (true, _) => PENDING_APPROVAL,
            (false, true) => ACTIVE,
            (false, false) => DISABLED,
        };
        let id = Uuid::now_v7();
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        principal
            .require_write_at(&transaction, &AUTOMATIONS_MANAGE, OrgTarget::new(org, None))
            .await?;
        let (key, limit) = super::credential(principal)?;
        let rule = Rule {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org.as_uuid(),
            name: input.name.trim().to_owned(),
            description: input.description.filter(|text| !text.trim().is_empty()),
            trigger_type: body.trigger.kind().to_owned(),
            trigger_ref: body.trigger.reference().map(str::to_owned),
            trigger: input.body.trigger.to_string(),
            conditions: input.body.conditions.to_string(),
            actions: input.body.actions.to_string(),
            status: status.to_owned(),
            status_reason: None,
            timezone: zone_name(&zone),
            run_as: principal.user_id(),
            run_as_api_key: key,
            run_as_limit: limit,
            created_by: principal.user_id(),
            created_by_kind: principal.actor_kind().as_str().to_owned(),
            updated_by: principal.user_id(),
            version: 1,
            next_run_at: next_run(&body, status, &zone, now),
            created_at: now,
            updated_at: now,
        };
        transaction.insert(rule.clone()).exec().await?;
        let event = events::RuleChanged(Change { before: None, after: Some(snapshot(&rule)) });
        self.outbox.record(&transaction, tenant, actor, events::rule_subject(id), &event).await?;
        transaction.commit().await?;
        tracing::info!(rule_id = %id, status, "automation rule created");
        Ok(rule)
    }

    /// Một trang luật trong phạm vi `automations.read` của người gọi, mới tạo trước (mặc định).
    pub(crate) async fn list_rules(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &RuleFilter,
        page: &PageRequest,
    ) -> Result<Page<Rule>, Error> {
        let scope = principal.scope(&AUTOMATIONS_READ, Rule::ORG_ID, None::<Col<Rule, Uuid>>)?;
        let read = tenant.db().read();
        let mut select = read.find::<Rule>().filter(scope);
        if let Some(status) = &filter.status {
            select = select.filter(Rule::STATUS.eq(status.clone()));
        }
        if let Some(kind) = &filter.trigger_type {
            select = select.filter(Rule::TRIGGER_TYPE.eq(kind.clone()));
        }
        select.page(Rule::ID, page).await
    }

    /// Luật `id`. Ngoài phạm vi `automations.read` (hay của khách khác) báo như không có.
    pub(crate) async fn get_rule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Rule, Error> {
        let read = tenant.db().read();
        let rule = read
            .find::<Rule>()
            .filter(Rule::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| rule_not_found(id))?;
        hidden(principal.require_at(&read, &AUTOMATIONS_READ, target(&rule)).await, id)?;
        Ok(rule)
    }

    /// Sửa luật `id`. Thân luật đổi thì kiểm lại cả luật với quyền của người sửa — người sửa thành
    /// `run_as` (họ chịu trách nhiệm cho hành động mới). AI agent sửa thì luật lại chờ duyệt.
    pub(crate) async fn update_rule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: RuleChanges,
        expected: Option<Timestamp>,
    ) -> Result<Rule, Error> {
        if let Some(name) = &changes.name {
            check_name(name)?;
        }
        let current = self.get_rule(tenant, principal, id).await?;
        let body_changed =
            changes.trigger.is_some() || changes.conditions.is_some() || changes.actions.is_some();
        let raw = RawBody {
            trigger: changes.trigger.unwrap_or_else(|| parse_json(&current.trigger)),
            conditions: changes.conditions.unwrap_or_else(|| parse_json(&current.conditions)),
            actions: changes.actions.unwrap_or_else(|| parse_json(&current.actions)),
        };
        let body = self.validate(tenant, principal, &raw).await?;
        self.authorize_actions(principal, &body)?;
        let org = OrgId::from_uuid(current.org_id);
        let zone = self.zone(tenant, org, &body).await;
        let agent = principal.actor_kind() == ActorKind::Agent;
        let now = now();
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        // Khoá luật: hai lần sửa / bật / tắt cùng lúc nối đuôi nhau — bên sau thấy phiên
        // bản bên trước vừa ghi, không cùng ghi `version + 1` từ bản cũ.
        let before = transaction
            .find::<Rule>()
            .for_update()
            .filter(Rule::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| rule_not_found(id))?;
        principal.require_write_at(&transaction, &AUTOMATIONS_MANAGE, target(&before)).await?;
        // Chỉ ghi cột được đổi (như `ActiveModel` trước đây).
        let mut row = transaction.update::<Rule>().filter(Rule::ID.eq(id));
        if let Some(name) = changes.name {
            row = row.set(Rule::NAME, name.trim().to_owned());
        }
        if let Some(description) = changes.description {
            row = row.set(Rule::DESCRIPTION, description.filter(|text| !text.trim().is_empty()));
        }
        let mut status = before.status.clone();
        if body_changed {
            let (key, limit) = super::credential(principal)?;
            row = row
                .set(Rule::TRIGGER_TYPE, body.trigger.kind().to_owned())
                .set(Rule::TRIGGER_REF, body.trigger.reference().map(str::to_owned))
                .set(Rule::TRIGGER, raw.trigger.to_string())
                .set(Rule::CONDITIONS, raw.conditions.to_string())
                .set(Rule::ACTIONS, raw.actions.to_string())
                .set(Rule::RUN_AS, principal.user_id())
                .set(Rule::RUN_AS_API_KEY, key)
                .set(Rule::RUN_AS_LIMIT, limit);
            if agent {
                status = PENDING_APPROVAL.to_owned();
                row = row.set(Rule::STATUS, status.clone()).set(Rule::STATUS_REASON, None);
            }
        }
        let row = row
            .set(Rule::TIMEZONE, zone_name(&zone))
            .set(Rule::NEXT_RUN_AT, next_run(&body, &status, &zone, now))
            .set(Rule::VERSION, before.version + 1)
            .set(Rule::UPDATED_BY, principal.user_id())
            .set(Rule::UPDATED_AT, now);
        let after = save(row, expected).await?;
        // Luật rời `active` (tắt, tạm dừng, chuyển sang chờ duyệt): lần chạy đang chờ kết thúc cùng transaction.
        if after.status != ACTIVE {
            self.close_pending_runs(&transaction, tenant, id, &after.status).await?;
        }
        let change = Change { before: Some(snapshot(&before)), after: Some(snapshot(&after)) };
        self.outbox
            .record(
                &transaction,
                tenant,
                actor,
                events::rule_subject(id),
                &events::RuleChanged(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Bật luật: kiểm lại cả luật với quyền của người bật, người bật thành `run_as`. AI agent không
    /// bật được (luật agent tạo phải có người duyệt).
    pub(crate) async fn enable_rule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Rule, Error> {
        if principal.actor_kind() == ActorKind::Agent {
            return Err(human_required());
        }
        let current = self.get_rule(tenant, principal, id).await?;
        let raw = RawBody {
            trigger: parse_json(&current.trigger),
            conditions: parse_json(&current.conditions),
            actions: parse_json(&current.actions),
        };
        let body = self.validate(tenant, principal, &raw).await?;
        self.authorize_actions(principal, &body)?;
        let zone = self.zone(tenant, OrgId::from_uuid(current.org_id), &body).await;
        let checked = Some((&body, zone, current.version));
        self.set_status(tenant, principal, id, (ACTIVE, checked), expected).await
    }

    /// Tắt luật; lần chạy đang chờ của nó kết thúc cùng lúc (`automations.rule_not_active`), lần chạy đang chạy dừng
    /// trước bước kế tiếp.
    pub(crate) async fn disable_rule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Rule, Error> {
        self.get_rule(tenant, principal, id).await?;
        self.set_status(tenant, principal, id, (DISABLED, None), expected).await
    }

    /// Đổi trạng thái của luật `id` bằng tay; `body` (khi bật): luật đã kiểm lại, múi giờ của nó và
    /// phiên bản đã kiểm.
    async fn set_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        (status, body): (&str, Option<(&RuleBody, TimeZone, i32)>),
        expected: Option<Timestamp>,
    ) -> Result<Rule, Error> {
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        // Khoá luật: hai lần sửa / bật / tắt cùng lúc nối đuôi nhau — bên sau thấy phiên
        // bản bên trước vừa ghi, không cùng ghi `version + 1` từ bản cũ.
        let before = transaction
            .find::<Rule>()
            .for_update()
            .filter(Rule::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| rule_not_found(id))?;
        principal.require_write_at(&transaction, &AUTOMATIONS_MANAGE, target(&before)).await?;
        // Bật luật đúng bản đã kiểm lại với quyền người bật: luật bị sửa chen giữa (vd agent sửa,
        // luật chuyển sang chờ duyệt) thì từ chối — không bật bản chưa ai kiểm dưới quyền người này.
        if let Some((_, _, checked)) = body
            && before.version != checked
        {
            return Err(autoxide_kernel::version::changed());
        }
        let mut row = transaction
            .update::<Rule>()
            .filter(Rule::ID.eq(id))
            .set(Rule::STATUS, status.to_owned())
            .set(Rule::STATUS_REASON, None);
        if let Some((body, zone, _)) = body {
            // Bật lại đổi người chịu trách nhiệm (`run_as`): tăng phiên bản để lần chạy tạo trước đó (định nghĩa và
            // người cũ) không chạy tiếp bằng quyền của người bật.
            let (key, limit) = super::credential(principal)?;
            row = row
                .set(Rule::VERSION, before.version + 1)
                .set(Rule::RUN_AS, principal.user_id())
                .set(Rule::RUN_AS_API_KEY, key)
                .set(Rule::RUN_AS_LIMIT, limit)
                .set(Rule::TIMEZONE, zone_name(&zone))
                .set(Rule::NEXT_RUN_AT, next_run(body, status, &zone, now));
        } else {
            row = row.set(Rule::NEXT_RUN_AT, None);
        }
        let row = row.set(Rule::UPDATED_BY, principal.user_id()).set(Rule::UPDATED_AT, now);
        let after = save(row, expected).await?;
        // Luật rời `active` (tắt, tạm dừng, chuyển sang chờ duyệt): lần chạy đang chờ kết thúc cùng transaction.
        if after.status != ACTIVE {
            self.close_pending_runs(&transaction, tenant, id, &after.status).await?;
        }
        let change = Change { before: Some(snapshot(&before)), after: Some(snapshot(&after)) };
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::rule_subject(id),
                &events::RuleChanged(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá luật. Nhật ký các lần chạy giữ tới hết hạn lưu.
    pub(crate) async fn delete_rule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        self.get_rule(tenant, principal, id).await?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá luật: hai lần sửa / bật / tắt cùng lúc nối đuôi nhau — bên sau thấy phiên
        // bản bên trước vừa ghi, không cùng ghi `version + 1` từ bản cũ.
        let before = transaction
            .find::<Rule>()
            .for_update()
            .filter(Rule::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| rule_not_found(id))?;
        principal.require_write_at(&transaction, &AUTOMATIONS_MANAGE, target(&before)).await?;
        let mut delete = transaction.delete::<Rule>().filter(Rule::ID.eq(id));
        if let Some(expected) = expected {
            delete = delete.filter(Rule::UPDATED_AT.eq(expected));
        }
        if delete.exec().await? == 0 {
            transaction.rollback().await?;
            return Err(autoxide_kernel::version::changed());
        }
        // Lần chạy đang chờ của luật bị xoá kết thúc cùng transaction (không chờ tới hạn mới hỏng).
        self.close_pending_runs(&transaction, tenant, id, "deleted").await?;
        let change = Change { before: Some(snapshot(&before)), after: None };
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::rule_subject(id),
                &events::RuleChanged(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Múi giờ của lịch: khai trong kích hoạt, không thì của nút (`organizations.timezone`, kế
    /// thừa theo cây), không đọc được thì UTC.
    pub(crate) async fn zone(
        &self,
        tenant: &TenantContext,
        org: OrgId,
        body: &RuleBody,
    ) -> TimeZone {
        if let Some(zone) = &body.timezone {
            return zone.clone();
        }
        let Some(orgs) = &self.orgs else { return TimeZone::UTC };
        match orgs.setting(tenant, org, "organizations.timezone").await {
            Ok(found) => found
                .and_then(|setting| setting.value)
                .and_then(|value| value.as_str().and_then(time::zone))
                .unwrap_or(TimeZone::UTC),
            Err(error) => {
                tracing::warn!(%error, "cannot read the time zone of a unit; using UTC");
                TimeZone::UTC
            }
        }
    }
}

/// Ghi lệnh sửa `update` (đã lọc theo id) và trả dòng sau khi ghi; `expected`: chỉ ghi khi luật còn đúng phiên bản
/// đó, không thì `version::changed` (như khi không dòng nào được ghi).
async fn save(
    update: Update<'_, InTenant, Rule>,
    expected: Option<Timestamp>,
) -> Result<Rule, Error> {
    let update = match expected {
        Some(expected) => update.filter(Rule::UPDATED_AT.eq(expected)),
        None => update,
    };
    update.returning().await?.into_iter().next().ok_or_else(autoxide_kernel::version::changed)
}

/// Tên IANA của múi giờ để lưu (`Asia/Ho_Chi_Minh`); múi nào ở đây cũng lấy theo tên nên luôn có tên.
fn zone_name(zone: &TimeZone) -> String {
    zone.iana_name().unwrap_or("UTC").to_owned()
}

/// Lần chạy theo lịch kế tiếp của luật đang bật.
fn next_run(body: &RuleBody, status: &str, zone: &TimeZone, now: Timestamp) -> Option<Timestamp> {
    if status != ACTIVE {
        return None;
    }
    body.trigger.next_run(now, zone)
}

pub(crate) fn parse_json(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}

fn check_name(name: &str) -> Result<(), Error> {
    let length = name.trim().chars().count();
    if (1..=200).contains(&length) {
        return Ok(());
    }
    Err(Error::validation(vec![
        FieldError::new("name", "length", "must have from {min} to {max} characters")
            .with_param("min", 1)
            .with_param("max", 200),
    ]))
}

/// Đích kiểm quyền của luật: nút của nó.
pub(crate) fn target(rule: &Rule) -> OrgTarget {
    OrgTarget::new(OrgId::from_uuid(rule.org_id), None)
}

/// Luật ngoài phạm vi đọc báo như không có.
pub(crate) fn hidden(result: Result<(), Error>, id: Uuid) -> Result<(), Error> {
    result.map_err(
        |error| if error.code() == "org_out_of_scope" { rule_not_found(id) } else { error },
    )
}

/// Nút của luật mới khi người tạo không nêu: gốc nếu họ có `automations.manage` cho cả khách; nút
/// duy nhất nếu mọi grant ở một nút; nhiều nút thì phải chọn (`automations.org_required`).
fn default_org(tenant: &TenantContext, principal: &Principal) -> Result<OrgId, Error> {
    let grants = principal.grants(&AUTOMATIONS_MANAGE);
    if grants.is_empty() || grants.iter().any(|grant| grant.scope == Scope::Tenant) {
        return Ok(root_of(tenant.id()));
    }
    principal.home_org(tenant.id(), &AUTOMATIONS_MANAGE).ok_or_else(|| {
        Error::validation(vec![FieldError::new(
            "org_id",
            "automations.org_required",
            "is required: you manage rules in several units, so name one",
        )])
    })
}

/// Bản chụp của luật cho event (audit "trước / sau").
pub(crate) fn snapshot(rule: &Rule) -> Value {
    json!({
        "id": rule.id,
        "org_id": rule.org_id,
        "name": rule.name,
        "status": rule.status,
        "status_reason": rule.status_reason,
        "trigger": parse_json(&rule.trigger),
        "conditions": parse_json(&rule.conditions),
        "actions": parse_json(&rule.actions),
        "run_as": rule.run_as,
        "version": rule.version,
    })
}
