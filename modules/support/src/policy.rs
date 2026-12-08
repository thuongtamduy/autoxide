//! Chính sách hỗ trợ theo nút (bước 53 mục 3), kế thừa theo cây: nút không có chính sách riêng
//! dùng của tổ tiên gần nhất, không có thì mặc định. Chính sách là dữ liệu: loại phiếu, hạn trả
//! lời theo ưu tiên (phút làm việc), giờ làm, ngày nghỉ, múi giờ, số ngày tự đóng, cho khách vãng
//! lai mở phiếu, cài đặt trả lời tự động.

use autoxide_kernel::time::{Date, TimeZone};
use std::collections::BTreeMap;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::policy;
use crate::hours::{Calendar, WorkingHours, default_hours, parse_time};
use crate::permissions::SETTINGS_MANAGE;
use crate::service::{SupportService, finish, now, org_exists};
use crate::status::Priority;
use crate::tickets::DEFAULT_CATEGORIES;

fn utc() -> TimeZone {
    TimeZone::UTC
}

/// Support policy of an organization unit. Units without their own policy use the nearest unit
/// above that has one, else the defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = SupportPolicy)]
pub(crate) struct Policy {
    /// Ticket categories customers choose from (codes; labels are translated by the website).
    pub categories: Vec<String>,
    /// Business minutes to the first answer, per priority (`low`, `normal`, `high`, `urgent`).
    #[schema(value_type = Object, example = json!({"low": 960, "normal": 480, "high": 240, "urgent": 60}))]
    pub first_response_minutes: BTreeMap<String, i64>,
    /// Business minutes to solve the ticket, per priority; time waiting for the customer does not
    /// count.
    #[schema(value_type = Object, example = json!({"low": 2700, "normal": 1620, "high": 960, "urgent": 480}))]
    pub resolve_minutes: BTreeMap<String, i64>,
    /// When staff work.
    pub business_hours: Vec<WorkingHours>,
    /// Days off (`YYYY-MM-DD`, local date).
    #[schema(value_type = Vec<String>, example = json!(["2026-09-02"]))]
    pub holidays: Vec<Date>,
    /// Time zone of the unit (the setting `organizations.timezone`, inherited down the tree): working hours and
    /// `holidays` are local to it. Filled in when the policy is read; never stored here.
    #[serde(skip, default = "utc")]
    pub(crate) zone: TimeZone,
    /// A solved ticket closes after this many days without a new message (1 to 90).
    pub auto_close_days: i32,
    /// Guests (no account) may open tickets.
    pub guest_tickets: bool,
    /// Email replies to ticket notifications go back into the ticket (needs an inbound mail module).
    pub inbound_email: bool,
    /// Automatic answers to simple questions (off by default).
    pub auto_reply: bool,
    /// Lowest confidence (basis points, 0 to 10000) of the classification to answer automatically.
    pub auto_reply_min_confidence_bp: i32,
    /// At most this many automatic answers in a row on one ticket, then a person takes over.
    pub auto_reply_max_per_thread: i32,
    /// Words that always stop an automatic answer.
    pub auto_reply_blocked_terms: Vec<String>,
}

impl Default for Policy {
    fn default() -> Self {
        let minutes = |values: [i64; 4]| {
            Priority::ORDER
                .iter()
                .zip(values)
                .map(|(priority, value)| (priority.as_str().to_owned(), value))
                .collect()
        };
        Policy {
            categories: DEFAULT_CATEGORIES.iter().map(|code| (*code).to_owned()).collect(),
            // Khuyến nghị của đặc tả: phản hồi đầu 8 giờ làm việc, giải quyết 3 ngày làm việc.
            first_response_minutes: minutes([960, 480, 240, 60]),
            resolve_minutes: minutes([2700, 1620, 960, 480]),
            business_hours: default_hours(),
            holidays: Vec::new(),
            zone: TimeZone::UTC,
            auto_close_days: 7,
            guest_tickets: true,
            inbound_email: false,
            auto_reply: false,
            auto_reply_min_confidence_bp: 9000,
            auto_reply_max_per_thread: 2,
            auto_reply_blocked_terms: Vec::new(),
        }
    }
}

impl Policy {
    pub(crate) fn calendar(&self) -> Option<Calendar> {
        Calendar::new(&self.business_hours, &self.holidays, self.zone.clone())
    }

    pub(crate) fn first_response(&self, priority: Priority) -> Option<i64> {
        self.first_response_minutes.get(priority.as_str()).copied()
    }

    pub(crate) fn resolve(&self, priority: Priority) -> Option<i64> {
        self.resolve_minutes.get(priority.as_str()).copied()
    }

    /// Mọi lỗi của chính sách, báo một lần.
    fn problems(&self) -> Vec<FieldError> {
        let mut problems = Vec::new();
        let code_ok = |code: &str| {
            !code.is_empty()
                && code.len() <= 64
                && code.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        };
        if self.categories.is_empty()
            || self.categories.len() > 50
            || !self.categories.iter().all(|code| code_ok(code))
        {
            problems.push(FieldError::new(
                "categories",
                "invalid",
                "list 1 to 50 codes of lower-case letters, digits and `_`",
            ));
        }
        for (field, map) in [
            ("first_response_minutes", &self.first_response_minutes),
            ("resolve_minutes", &self.resolve_minutes),
        ] {
            let complete = Priority::ORDER.iter().all(|priority| {
                map.get(priority.as_str()).is_some_and(|minutes| (1..=525_600).contains(minutes))
            }) && map.len() == Priority::ORDER.len();
            if !complete {
                problems.push(FieldError::new(
                    field,
                    "invalid",
                    "give minutes (1 to 525600) for each of low, normal, high, urgent",
                ));
            }
        }
        let hours_ok = self.business_hours.len() <= 50
            && self.business_hours.iter().all(|range| {
                (1..=7).contains(&range.day)
                    && matches!((parse_time(&range.opens), parse_time(&range.closes)), (Some(o), Some(c)) if c > o)
            });
        if !hours_ok {
            problems.push(FieldError::new(
                "business_hours",
                "invalid",
                "list at most 50 ranges: day 1 (Monday) to 7, times HH:MM, closing after opening",
            ));
        }
        if self.holidays.len() > 400 {
            problems.push(FieldError::new("holidays", "invalid", "list at most 400 days"));
        }
        if !(1..=90).contains(&self.auto_close_days) {
            problems.push(FieldError::new(
                "auto_close_days",
                "invalid",
                "must be between 1 and 90",
            ));
        }
        if !(0..=10_000).contains(&self.auto_reply_min_confidence_bp) {
            problems.push(FieldError::new(
                "auto_reply_min_confidence_bp",
                "invalid",
                "must be between 0 and 10000",
            ));
        }
        if !(1..=10).contains(&self.auto_reply_max_per_thread) {
            problems.push(FieldError::new(
                "auto_reply_max_per_thread",
                "invalid",
                "must be between 1 and 10",
            ));
        }
        if self.auto_reply_blocked_terms.len() > 200
            || self
                .auto_reply_blocked_terms
                .iter()
                .any(|term| term.trim().is_empty() || term.chars().count() > 100)
        {
            problems.push(FieldError::new(
                "auto_reply_blocked_terms",
                "invalid",
                "list at most 200 words of 1 to 100 characters",
            ));
        }
        problems
    }
}

/// Chính sách đang hiệu lực của một nút và nơi nó được khai.
#[derive(Debug, Clone)]
pub(crate) struct Effective {
    pub policy: Policy,
    /// Nút khai chính sách; `None`: mặc định.
    pub from: Option<Uuid>,
}

impl SupportService {
    /// Chính sách của nút `org` cho nhân viên: cần `support.settings.manage` hay `support.tickets.reply` phủ nút đó.
    /// Giữ một trong hai mà nút ngoài phạm vi: `org_out_of_scope`; không giữ cái nào: `permission_denied`.
    pub(crate) async fn policy_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
    ) -> Result<Effective, Error> {
        let read = tenant.db().read();
        let target = OrgTarget::unowned(OrgId::from_uuid(org));
        let settings = principal.require_at(&read, &SETTINGS_MANAGE, target).await;
        if settings.is_err()
            && let Err(reply) =
                principal.require_at(&read, &crate::permissions::TICKETS_REPLY, target).await
        {
            // Lỗi "ngoài phạm vi" thắng "thiếu permission": người có quyền ở nút khác biết vì sao bị từ chối.
            return Err(match settings {
                Err(error) if error.code() == "org_out_of_scope" => error,
                _ => reply,
            });
        }
        self.policy(tenant, org).await
    }

    /// Chính sách đang hiệu lực ở nút `org` (của nút, của tổ tiên gần nhất, hay mặc định), kèm múi giờ của nút.
    pub(crate) async fn policy(
        &self,
        tenant: &TenantContext,
        org: Uuid,
    ) -> Result<Effective, Error> {
        let mut effective = self.stored_policy(tenant, org).await?;
        effective.policy.zone = self.zone_of(tenant, org).await;
        Ok(effective)
    }

    /// Múi giờ của nút `org`: cài đặt `organizations.timezone` (kế thừa theo cây). Chưa đặt, không đọc được, hay
    /// không cài `organizations` thì UTC.
    async fn zone_of(&self, tenant: &TenantContext, org: Uuid) -> TimeZone {
        let Some(orgs) = &self.parts.orgs else {
            return TimeZone::UTC;
        };
        match orgs.setting(tenant, OrgId::from_uuid(org), "organizations.timezone").await {
            Ok(found) => found
                .and_then(|found| found.value)
                .and_then(|value| value.as_str().and_then(TimeZone::get))
                .unwrap_or(TimeZone::UTC),
            Err(error) => {
                tracing::warn!(%error, %org, "cannot read the unit time zone; using UTC");
                TimeZone::UTC
            }
        }
    }

    /// Chính sách đã lưu (hay mặc định), chưa gắn múi giờ.
    async fn stored_policy(&self, tenant: &TenantContext, org: Uuid) -> Result<Effective, Error> {
        let read = tenant.db().read();
        let node = OrgId::from_uuid(org);
        let mut lineage = OrgTree::ancestors(&read, tenant.id(), node).await?;
        if lineage.is_empty() {
            lineage.push(node);
        }
        let root = root_of(tenant.id());
        if !lineage.contains(&root) {
            lineage.push(root);
        }
        let rows = read
            .find::<policy::Model>()
            .filter(policy::Model::ORG_ID.is_in(lineage.iter().map(OrgId::as_uuid)))
            .all()
            .await?;
        for node in &lineage {
            if let Some(row) = rows.iter().find(|row| row.org_id == node.as_uuid()) {
                let policy = serde_json::from_str::<Policy>(&row.body).map_err(|error| {
                    Error::internal(format!("support policy of {}: {error}", row.org_id))
                })?;
                return Ok(Effective { policy, from: Some(row.org_id) });
            }
        }
        Ok(Effective { policy: Policy::default(), from: None })
    }

    /// Ghi chính sách riêng của nút `org` (`support.settings.manage` ở nút đó).
    pub(crate) async fn set_policy(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
        policy: Policy,
    ) -> Result<Effective, Error> {
        let mut policy = policy;
        policy.categories = policy.categories.iter().map(|code| code.trim().to_owned()).collect();
        policy.categories.dedup();
        policy.holidays.sort();
        policy.holidays.dedup();
        let mut problems = policy.problems();
        if !org_exists(tenant, OrgId::from_uuid(org)).await? {
            problems.push(FieldError::new("org_id", "unknown", "is not a unit of this shop"));
        }
        finish(problems)?;
        let body = serde_json::to_string(&policy).map_err(Error::internal)?;
        let transaction = tenant.db().begin_write().await?;
        let target = OrgTarget::unowned(OrgId::from_uuid(org));
        principal.require_write_at(&transaction, &SETTINGS_MANAGE, target).await?;
        let existing = transaction
            .find::<policy::Model>()
            .filter(policy::Model::ORG_ID.eq(org))
            .exists()
            .await?;
        if existing {
            transaction
                .update::<policy::Model>()
                .set(policy::Model::BODY, body)
                .set(policy::Model::UPDATED_AT, now())
                .filter(policy::Model::ORG_ID.eq(org))
                .exec()
                .await?;
        } else {
            let row = policy::Model {
                tenant_id: TenantKey::new(tenant.id()),
                org_id: org,
                body,
                updated_at: now(),
            };
            transaction.insert(row).exec().await?;
        }
        self.settings_event(
            &transaction,
            tenant,
            principal,
            org,
            crate::events::SettingsDetails { policy: Some(org), ..Default::default() },
        )
        .await?;
        transaction.commit().await?;
        let mut policy = policy;
        policy.zone = self.zone_of(tenant, org).await;
        Ok(Effective { policy, from: Some(org) })
    }

    /// Bỏ chính sách riêng của nút `org`: nút về dùng chính sách kế thừa.
    pub(crate) async fn reset_policy(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
    ) -> Result<Effective, Error> {
        let transaction = tenant.db().begin_write().await?;
        let target = OrgTarget::unowned(OrgId::from_uuid(org));
        principal.require_write_at(&transaction, &SETTINGS_MANAGE, target).await?;
        transaction.delete::<policy::Model>().filter(policy::Model::ORG_ID.eq(org)).exec().await?;
        self.settings_event(
            &transaction,
            tenant,
            principal,
            org,
            crate::events::SettingsDetails {
                policy: Some(org),
                reset: Some(true),
                ..Default::default()
            },
        )
        .await?;
        transaction.commit().await?;
        self.policy(tenant, org).await
    }
}
