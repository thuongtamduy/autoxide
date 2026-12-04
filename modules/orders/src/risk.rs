//! Chống "bom hàng" COD (đặc tả 45 "Chỗ dễ sai — Chống bom hàng"):
//!
//! - **Dữ liệu chỉ trong khách:** người mua nhận diện bằng khoá liên hệ theo khách
//!   (`SecretKey::phone_key` — HMAC của số E.164 bằng khoá riêng của khách), không lưu số; hai khách
//!   ra hai khoá khác nhau, nên không so được và không chia sẻ danh sách giữa các khách.
//! - **Kết quả giao** (`orders_delivery_outcomes`, một dòng mỗi đơn có khoá): `delivered`, `failed`
//!   (giao không thành), `refused` (huỷ sau khi đã đi giao / hoàn về). Ghi bằng `INSERT … ON
//!   CONFLICT DO UPDATE` theo đơn: event nhận lại không đếm hai lần.
//! - **Quy tắc** (`orders_cod_rules`, có ngày hiệu lực — dữ liệu, không viết cứng): đủ `min_orders`
//!   đơn đã có kết quả mà tỉ lệ không thành ≥ `max_fail_ratio_bp`, hay đơn lớn hơn
//!   `max_order_value` → đơn này phải trả trước (`orders.cod_not_allowed`). Mặc định không có quy tắc
//!   nào (khách tự đặt).
//! - **Danh sách chặn** (`orders_cod_blocks`): có lý do (danh sách `orders.cod_block`) và LUÔN có hạn
//!   (tối đa 365 ngày); gỡ được.
//!
//! Căn cứ xử lý dữ liệu cá nhân (Luật 91/2025/QH15, NĐ 356/2025): thực hiện hợp đồng / lợi ích hợp
//! pháp của người bán — **cần người có chuyên môn xác nhận** và khách ghi vào sổ căn cứ xử lý của
//! `compliance`.

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Queries as _, TenantKey, count};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Delivered, EventHandler, Subscription};
use autoxide_kernel::money::Money;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::phone::PhoneNumber;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use serde_json::json;
use uuid::Uuid;

use crate::api::{OrderStatus, events as names};
use crate::entity::cod_block::Model as CodBlock;
use crate::entity::cod_rule::Model as CodRule;
use crate::entity::delivery_outcome::Model as Outcome;
use crate::errors;
use crate::events::{CodBlockChanged, CodBlockSnapshot};
use crate::guests::DEFAULT_COUNTRY;
use crate::permissions::RISK_MANAGE;
use crate::reasons::COD_BLOCK;
use crate::service::{OrdersService, now};

pub(crate) const DELIVERED: &str = "delivered";
pub(crate) const FAILED: &str = "failed";
pub(crate) const REFUSED: &str = "refused";

/// Thống kê giao hàng của một người mua trong khách.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BuyerStats {
    pub delivered: i64,
    pub failed: i64,
    pub refused: i64,
}

impl BuyerStats {
    pub(crate) fn total(self) -> i64 {
        self.delivered + self.failed + self.refused
    }

    /// Tỉ lệ không thành, phần vạn (0 khi chưa có đơn nào).
    pub(crate) fn fail_ratio_bp(self) -> i64 {
        let total = self.total();
        if total == 0 { 0 } else { (self.failed + self.refused) * 10_000 / total }
    }
}

/// Quy tắc mới.
#[derive(Debug, Clone)]
pub(crate) struct NewRule {
    pub org_id: OrgId,
    pub min_orders: i32,
    pub max_fail_ratio_bp: i32,
    pub max_order_value: Option<Money>,
    pub effective_from: Option<Timestamp>,
    pub effective_to: Option<Timestamp>,
}

pub(crate) fn subscriptions(service: &Arc<OrdersService>) -> Vec<Subscription> {
    vec![Subscription::new(names::ORDER_STATUS_CHANGED, Arc::new(Outcomes(service.clone())))]
}

struct Outcomes(Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Outcomes {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let after = &event.payload["after"];
        let Some(id) = after["order_id"].as_str().and_then(|id| id.parse::<Uuid>().ok()) else {
            return Ok(());
        };
        let before = event.payload["before"]["status"].as_str().and_then(OrderStatus::parse);
        let status = after["status"].as_str().and_then(OrderStatus::parse);
        let outcome = match (before, status) {
            (_, Some(OrderStatus::Delivered)) => DELIVERED,
            (_, Some(OrderStatus::DeliveryFailed)) => FAILED,
            // Huỷ khi hàng đã đi giao: người nhận không nhận / hàng hoàn về.
            (
                Some(OrderStatus::Shipping | OrderStatus::DeliveryFailed),
                Some(OrderStatus::Cancelled),
            ) => REFUSED,
            _ => return Ok(()),
        };
        self.0.record_outcome(&event.tenant, id, outcome).await
    }
}

impl OrdersService {
    /// Ghi (hay đổi) kết quả giao của đơn `id`. Đơn không có khoá liên hệ (quầy) thì bỏ qua.
    async fn record_outcome(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        outcome: &str,
    ) -> Result<(), Error> {
        let row = self.order(tenant, id).await?;
        let Some(key) = row.buyer_key else { return Ok(()) };
        // Đọc và ghi trong một transaction ghi ngắn (trước đây hai câu tự commit riêng).
        let transaction = tenant.db().begin_write().await?;
        // Đơn đã giao thành công không bị kết quả cũ hơn ghi đè (event tới sai thứ tự).
        let existing = transaction.find::<Outcome>().filter(Outcome::ORDER_ID.eq(id)).one().await?;
        if existing.is_some_and(|found| found.outcome == DELIVERED && outcome == FAILED) {
            transaction.rollback().await?;
            return Ok(());
        }
        transaction
            .insert(Outcome {
                tenant_id: TenantKey::new(tenant.id()),
                order_id: id,
                buyer_key: key,
                outcome: outcome.to_owned(),
                recorded_at: now(),
            })
            .on_conflict_update(
                [Outcome::TENANT_ID.key(), Outcome::ORDER_ID.key()],
                [Outcome::OUTCOME.updated(), Outcome::RECORDED_AT.updated()],
            )
            .exec()
            .await?;
        transaction.commit().await
    }

    /// Thống kê giao hàng của khoá liên hệ `key` (một câu, có index).
    pub(crate) async fn buyer_stats(
        &self,
        tenant: &TenantContext,
        key: &str,
    ) -> Result<BuyerStats, Error> {
        // `order_id` là khoá chính (không NULL): `COUNT(*)` bằng `COUNT(order_id)` cũ.
        let rows: Vec<(String, i64)> = tenant
            .db()
            .read()
            .find::<Outcome>()
            .filter(Outcome::BUYER_KEY.eq(key.to_owned()))
            .select((Outcome::OUTCOME, count::<Outcome>()))
            .group_by(Outcome::OUTCOME)
            .all()
            .await?;
        let mut stats = BuyerStats::default();
        for (outcome, count) in rows {
            match outcome.as_str() {
                DELIVERED => stats.delivered = count,
                FAILED => stats.failed = count,
                REFUSED => stats.refused = count,
                _ => {}
            }
        }
        Ok(stats)
    }

    async fn active_block(
        &self,
        tenant: &TenantContext,
        key: &str,
    ) -> Result<Option<CodBlock>, Error> {
        tenant
            .db()
            .read()
            .find::<CodBlock>()
            .filter(CodBlock::BUYER_KEY.eq(key.to_owned()))
            .filter(CodBlock::EXPIRES_AT.gt(now()))
            .filter(CodBlock::LIFTED_AT.is_null())
            .order_desc(CodBlock::EXPIRES_AT)
            .one()
            .await
    }

    /// Lúc đặt hàng COD: người mua bị chặn hay rơi vào quy tắc của nút bán (hay của cả khách) đang
    /// hiệu lực → `orders.cod_not_allowed` (phải trả trước).
    pub(crate) async fn check_cod_risk(
        &self,
        tenant: &TenantContext,
        org: OrgId,
        phone: &str,
        total: Money,
    ) -> Result<(), Error> {
        let Some(key) = self.buyer_key(tenant, phone).await? else { return Ok(()) };
        if self.active_block(tenant, &key).await?.is_some() {
            return Err(errors::cod_not_allowed());
        }
        let at = now();
        let root = autoxide_kernel::tenancy::root_of(tenant.id());
        let rules = tenant
            .db()
            .read()
            .find::<CodRule>()
            .filter(CodRule::ORG_ID.is_in([org.as_uuid(), root.as_uuid()]))
            .filter(CodRule::EFFECTIVE_FROM.lte(at))
            .filter(
                Cond::any()
                    .with(CodRule::EFFECTIVE_TO.is_null())
                    .with(CodRule::EFFECTIVE_TO.gt(Some(at))),
            )
            .all()
            .await?;
        if rules.is_empty() {
            return Ok(());
        }
        let stats = self.buyer_stats(tenant, &key).await?;
        for rule in rules {
            let too_big = rule.max_order_value_minor.is_some_and(|max| {
                rule.currency.as_deref() == Some(total.currency().code()) && total.minor() > max
            });
            let risky = stats.total() >= i64::from(rule.min_orders)
                && stats.fail_ratio_bp() >= i64::from(rule.max_fail_ratio_bp);
            if too_big || risky {
                return Err(errors::cod_not_allowed());
            }
        }
        Ok(())
    }

    fn require_risk(principal: &Principal) -> Result<(), Error> {
        principal.require(&RISK_MANAGE)
    }

    /// Khoá liên hệ của `phone` (422 khi không phải số điện thoại).
    async fn key_of_phone(&self, tenant: &TenantContext, phone: &str) -> Result<String, Error> {
        match PhoneNumber::parse(phone, DEFAULT_COUNTRY) {
            Some(parsed) => self.secret.phone_key(tenant.id(), &parsed).await,
            None => Err(Error::validation(vec![FieldError::new(
                "phone",
                "invalid",
                "is not a phone number",
            )])),
        }
    }

    /// `GET /risk/buyers?phone=`: thống kê giao hàng và lần chặn còn hiệu lực của một số điện thoại.
    pub(crate) async fn risk_of_phone(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        phone: &str,
    ) -> Result<(BuyerStats, Option<CodBlock>), Error> {
        Self::require_risk(principal)?;
        let key = self.key_of_phone(tenant, phone).await?;
        let stats = self.buyer_stats(tenant, &key).await?;
        Ok((stats, self.active_block(tenant, &key).await?))
    }

    /// `GET /risk/cod-rules`: quy tắc của khách, mới trước.
    pub(crate) async fn cod_rules(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<CodRule>, Error> {
        Self::require_risk(principal)?;
        let scope = principal.scope(&RISK_MANAGE, CodRule::ORG_ID, None::<Col<CodRule, Uuid>>)?;
        // Theo thứ tự tạo (id UUIDv7), keyset trong database (index `orders_cod_rules_page_idx`).
        tenant.db().read().find::<CodRule>().filter(scope).page(CodRule::ID, page).await
    }

    /// `POST /risk/cod-rules`: thêm quy tắc (không sửa quy tắc cũ — kết thúc nó rồi thêm mới).
    pub(crate) async fn add_cod_rule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        rule: NewRule,
    ) -> Result<CodRule, Error> {
        Self::require_risk(principal)?;
        let target = autoxide_kernel::access::OrgTarget::new(rule.org_id, None);
        principal.require_at(&tenant.db().read(), &RISK_MANAGE, target).await?;
        let mut problems = Vec::new();
        if !(1..=1000).contains(&rule.min_orders) {
            problems.push(FieldError::new("min_orders", "range", "must be 1 to 1000"));
        }
        if !(1..=10_000).contains(&rule.max_fail_ratio_bp) {
            problems.push(FieldError::new("max_fail_ratio_bp", "range", "must be 1 to 10000"));
        }
        if rule.max_order_value.is_some_and(|value| !value.is_positive()) {
            problems.push(FieldError::new("max_order_value", "range", "must be more than 0"));
        }
        let from = rule.effective_from.unwrap_or_else(now);
        if rule.effective_to.is_some_and(|to| to <= from) {
            problems.push(FieldError::new(
                "effective_to",
                "range",
                "must be after `effective_from`",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let row = CodRule {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: rule.org_id.as_uuid(),
            min_orders: rule.min_orders,
            max_fail_ratio_bp: rule.max_fail_ratio_bp,
            max_order_value_minor: rule.max_order_value.map(Money::minor),
            currency: rule.max_order_value.map(|value| value.currency().code().to_owned()),
            action: "require_prepayment".to_owned(),
            effective_from: from,
            effective_to: rule.effective_to,
            created_by: principal.user_id(),
            created_at: now(),
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(row.clone()).exec().await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// `DELETE /risk/cod-rules/{id}`: kết thúc quy tắc từ bây giờ (giữ lịch sử, không xoá).
    pub(crate) async fn end_cod_rule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<CodRule, Error> {
        Self::require_risk(principal)?;
        let db = tenant.db();
        let found = db
            .read()
            .find::<CodRule>()
            .filter(CodRule::ID.eq(id))
            .one()
            .await?
            .ok_or_else(errors::cod_rule_not_found)?;
        let target = autoxide_kernel::access::OrgTarget::new(OrgId::from_uuid(found.org_id), None);
        principal.require_at(&db.read(), &RISK_MANAGE, target).await?;
        let at = now();
        if found.effective_to.is_some_and(|to| to <= at) {
            return Ok(found);
        }
        // Chỉ ghi `effective_to` (như ActiveModel cũ chỉ `Set` cột đó).
        let transaction = db.begin_write().await?;
        let saved = transaction
            .update::<CodRule>()
            .set(CodRule::EFFECTIVE_TO, Some(at))
            .filter(CodRule::ID.eq(id))
            .returning()
            .await?;
        transaction.commit().await?;
        saved.into_iter().next().ok_or_else(errors::cod_rule_not_found)
    }

    /// `GET /risk/cod-blocks`: lần chặn còn hiệu lực, hết hạn sớm trước.
    pub(crate) async fn cod_blocks(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<CodBlock>, Error> {
        Self::require_risk(principal)?;
        // Hết hạn sớm nhất trước: keyset theo (`expires_at`, id) trong database (index
        // `orders_cod_blocks_page_idx`).
        tenant
            .db()
            .read()
            .find::<CodBlock>()
            .filter(CodBlock::EXPIRES_AT.gt(now()))
            .filter(CodBlock::LIFTED_AT.is_null())
            .page_by(CodBlock::EXPIRES_AT, |row| row.expires_at, CodBlock::ID, page)
            .await
    }

    /// `POST /risk/cod-blocks`: chặn COD của một số điện thoại, có lý do và hạn (tối đa 365 ngày).
    pub(crate) async fn block_cod(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        phone: &str,
        reason: &str,
        note: Option<String>,
        expires_at: Timestamp,
    ) -> Result<CodBlock, Error> {
        Self::require_risk(principal)?;
        let mut problems = Vec::new();
        let key = match PhoneNumber::parse(phone, DEFAULT_COUNTRY) {
            Some(parsed) => Some(self.secret.phone_key(tenant.id(), &parsed).await?),
            None => {
                problems.push(FieldError::new("phone", "invalid", "is not a phone number"));
                None
            }
        };
        if self.reasons.ensure(tenant, COD_BLOCK, reason).await.is_err() {
            problems.push(FieldError::new(
                "reason_code",
                "invalid",
                "is not a reason of the list `orders.cod_block`",
            ));
        }
        let at = now();
        if expires_at <= at || expires_at > at + Duration::from_hours(24 * 365) {
            problems.push(FieldError::new(
                "expires_at",
                "range",
                "must be in the future, at most 365 days from now",
            ));
        }
        if note.as_ref().is_some_and(|note| note.chars().count() > 1000) {
            problems.push(
                FieldError::new("note", "length", "must be at most {max} characters")
                    .with_param("max", 1000),
            );
        }
        let Some(key) = key.filter(|_| problems.is_empty()) else {
            return Err(Error::validation(problems));
        };
        let actor = Actor::user(principal.user_id());
        let saved = CodBlock {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            buyer_key: key,
            reason_code: reason.to_owned(),
            note,
            expires_at,
            created_by: principal.user_id(),
            created_at: at,
            lifted_by: None,
            lifted_at: None,
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(saved.clone()).exec().await?;
        let event = CodBlockChanged(Change::created(CodBlockSnapshot::Blocked {
            block_id: saved.id,
            tenant_id: saved.tenant_id.as_uuid(),
            action: "blocked".to_owned(),
            reason_code: saved.reason_code.clone(),
            expires_at: saved.expires_at,
        }));
        self.outbox
            .record(
                &transaction,
                tenant,
                actor,
                Some(format!("orders.cod_block:{}", saved.id)),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(saved)
    }

    /// `DELETE /risk/cod-blocks/{id}`: gỡ chặn sớm.
    pub(crate) async fn lift_cod_block(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<CodBlock, Error> {
        Self::require_risk(principal)?;
        let db = tenant.db();
        let found = db
            .read()
            .find::<CodBlock>()
            .filter(CodBlock::ID.eq(id))
            .one()
            .await?
            .ok_or_else(errors::cod_block_not_found)?;
        if found.lifted_at.is_some() {
            return Ok(found);
        }
        let transaction = db.begin_write().await?;
        let at = now();
        let lifted = transaction
            .update::<CodBlock>()
            .set(CodBlock::LIFTED_AT, Some(at))
            .set(CodBlock::LIFTED_BY, Some(principal.user_id()))
            .filter(CodBlock::ID.eq(id))
            .filter(CodBlock::LIFTED_AT.is_null())
            .exec()
            .await?;
        if lifted > 0 {
            let event = CodBlockChanged(Change::created(CodBlockSnapshot::Lifted {
                block_id: id,
                tenant_id: tenant.id().as_uuid(),
                action: "lifted".to_owned(),
            }));
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::user(principal.user_id()),
                    Some(format!("orders.cod_block:{id}")),
                    &event,
                )
                .await?;
        }
        let saved = transaction.find::<CodBlock>().filter(CodBlock::ID.eq(id)).one().await?;
        transaction.commit().await?;
        saved.ok_or_else(errors::cod_block_not_found)
    }
}
