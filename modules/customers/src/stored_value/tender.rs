//! `Tender` thẻ quà tặng / số dư cắm vào `orders`, và kiểm tra của `autoxide doctor`.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_orders::api::Tender;
use serde_json::Value;
use uuid::Uuid;

use crate::service::{CustomersService, now};

use super::{
    CREDIT, GIFT_CARD, STORE_CREDIT, card_inactive, card_not_found, insufficient, need_account,
};

/// `Tender` loại `gift_card`: `input = {"code": "…"}`.
pub(crate) struct GiftCardTender(pub Arc<CustomersService>);

#[autoxide_kernel::async_trait]
impl Tender for GiftCardTender {
    fn kind(&self) -> &'static str {
        GIFT_CARD
    }

    async fn hold(
        &self,
        tenant: &TenantContext,
        reference: &str,
        buyer: Option<Uuid>,
        input: &Value,
        max: Money,
        expires_at: Timestamp,
    ) -> Result<Money, Error> {
        // Cần tài khoản: bộ đếm tra sai theo người; khách vãng lai dùng chung một bộ đếm thì người
        // đoán mã sẽ chặn mọi khách vãng lai khác.
        let who = buyer.ok_or_else(need_account)?;
        let code = input["code"].as_str().unwrap_or_default();
        let card = self.0.lookup_gift_card(tenant, who, code).await?;
        // Thẻ đã gắn chủ: chỉ chủ dùng được; người khác biết mã cũng nhận cùng lỗi như mã sai.
        if let Some(owner) = card.owner_profile_id
            && self.0.me(tenant, who).await?.id != owner
        {
            return Err(card_not_found());
        }
        let expired = card.expires_at.is_some_and(|at| at <= now());
        if card.status != "active" || expired {
            return Err(card_inactive());
        }
        if card.currency != max.currency().code() {
            return Err(card_inactive());
        }
        let wanted = Money::new(Ord::min(card.balance_minor, max.minor()), max.currency());
        self.0.hold_value(tenant, GIFT_CARD, card.id, reference, wanted, expires_at).await
    }

    async fn release(&self, tenant: &TenantContext, reference: &str) -> Result<(), Error> {
        self.0.settle_value_holds(tenant, reference, false).await
    }
}

/// `Tender` loại `store_credit`: số dư của chính người mua; `input = {"amount": <tối đa>}` (tuỳ chọn).
pub(crate) struct StoreCreditTender(pub Arc<CustomersService>);

#[autoxide_kernel::async_trait]
impl Tender for StoreCreditTender {
    fn kind(&self) -> &'static str {
        CREDIT
    }

    async fn hold(
        &self,
        tenant: &TenantContext,
        reference: &str,
        buyer: Option<Uuid>,
        input: &Value,
        max: Money,
        expires_at: Timestamp,
    ) -> Result<Money, Error> {
        self.0.stored_value_allowed(tenant, &STORE_CREDIT).await?;
        let buyer = buyer.ok_or_else(need_account)?;
        let profile = self.0.me(tenant, buyer).await?;
        let db = tenant.db();
        let read = db.read();
        // Số dư của tiền tệ khác (vd VND cho đơn USD) không trả được, không quy đổi theo đơn vị nhỏ (PT-6).
        let credit_currency = self.0.credit_currency(&read, profile.id).await?;
        if credit_currency.as_deref().is_some_and(|code| code != max.currency().code()) {
            return Err(insufficient(0));
        }
        let balance = self.0.credit_balance(&read, profile.id).await?;
        let cap = input["amount"].as_i64().unwrap_or(i64::MAX);
        let wanted =
            Money::new(Ord::max(Ord::min(Ord::min(balance, max.minor()), cap), 0), max.currency());
        if !wanted.is_positive() {
            return Err(insufficient(balance));
        }
        self.0.hold_value(tenant, CREDIT, profile.id, reference, wanted, expires_at).await
    }

    async fn release(&self, tenant: &TenantContext, reference: &str) -> Result<(), Error> {
        self.0.settle_value_holds(tenant, reference, false).await
    }
}

/// `autoxide doctor`: cảnh báo khi thẻ quà tặng / số dư đã bật (cần đối chiếu NĐ 52/2024).
pub(crate) struct StoredValueCheck(pub bool);

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::doctor::Probe for StoredValueCheck {
    async fn probe(&self) -> autoxide_kernel::unstable::doctor::Finding {
        if self.0 {
            autoxide_kernel::unstable::doctor::Finding::warning(
                "gift cards and store credit are turned on (AUTOXIDE_CUSTOMERS_STORED_VALUE_ENABLED)",
            )
            .with_hint(
                "Keep them only after a qualified person checked Decree 52/2024/ND-CP on prepaid cards and e-wallets: \
                 usable only in the issuing shop, no cash out, no transfer.",
            )
        } else {
            autoxide_kernel::unstable::doctor::Finding::ok("gift cards and store credit are off")
        }
    }
}
