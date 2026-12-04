//! Event module `promotions` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module; ghi
//! CÙNG transaction với thay đổi (luật kiến trúc 3). Tên event là hằng trong `api::events`.
//! Payload không chứa `buyer_keys`.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::money::Money;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::api::events as names;

/// Một loại event: tên + payload.
macro_rules! event {
    ($kind:ident, $payload:ty, $name:expr) => {
        /// Payload of this event.
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $kind(pub $payload);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

/// The row of a promotion, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PromotionRow {
    /// The promotion.
    pub id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// The kind of promotion.
    pub kind: String,
    /// What the promotion applies to.
    pub scope: String,
    /// What starts the promotion (automatic, code, voucher…).
    pub trigger: String,
    /// `draft`, `scheduled`, `active`, `paused`, `ended` or `cancelled`.
    pub status: String,
    /// The currency of its amounts.
    pub currency: String,
    /// When it starts.
    pub starts_at: Timestamp,
    /// When it ends.
    pub ends_at: Timestamp,
    /// How many times it was used.
    pub usage_count: i64,
    /// How much of its budget was used, in minor units.
    pub budget_used_minor: i64,
    /// How many vouchers it issued.
    pub issued_count: i64,
    /// The version of the promotion.
    pub version: i32,
    /// When it was first turned on; `null` while it is a draft.
    pub activated_at: Option<Timestamp>,
}

/// A text of a promotion in one locale.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PromotionText {
    /// The locale.
    pub locale: String,
    /// The title.
    pub title: String,
    /// The terms.
    pub terms: String,
}

/// A record a promotion targets.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PromotionTarget {
    /// `product`, `variant` or `category`.
    pub target_type: String,
    /// The record.
    pub target_id: Uuid,
    /// `condition` or `reward`.
    pub role: String,
}

/// A flash sale line of a promotion.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PromotionFlashItem {
    /// The variant.
    pub variant_id: Uuid,
    /// The sale price in minor units, if the line has a fixed price.
    pub sale_price_minor: Option<i64>,
    /// The discount in basis points, if the line has a percentage.
    pub value_bp: Option<i32>,
    /// How many units may be sold at this price.
    pub quantity_limit: Option<i64>,
}

/// Everything needed to rebuild a promotion; also kept as its version history.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PromotionState {
    /// The promotion row.
    pub promotion: PromotionRow,
    /// The texts.
    pub texts: Vec<PromotionText>,
    /// The targets.
    pub targets: Vec<PromotionTarget>,
    /// The flash sale lines.
    pub flash_items: Vec<PromotionFlashItem>,
    /// The rule, limits and window, as the input that would create the promotion.
    pub input: crate::programs::input::PromotionInput,
}

/// A promotion as events tell it: its state plus the owning unit.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PromotionSnapshot {
    /// The state of the promotion.
    #[serde(flatten)]
    pub state: PromotionState,
    /// The organization unit that owns the promotion.
    pub org_id: Uuid,
}

/// A change of status of a promotion.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct PromotionTransition {
    /// The promotion.
    pub id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// The status before; absent when the event does not state it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The status after; absent when the event does not state it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

/// The `after` of `promotions.promotion_updated`: the promotion after an edit, or the change of
/// status that made it count as an update.
#[derive(Debug, Serialize, Schema)]
#[serde(untagged)]
pub(crate) enum PromotionUpdateAfter {
    /// The promotion after an edit.
    Snapshot(Box<PromotionSnapshot>),
    /// A change of status.
    Transition(PromotionTransition),
}

/// Payload of `promotions.promotion_updated`: `before` is stated only after an edit.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PromotionUpdateChange {
    /// The promotion before an edit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<PromotionSnapshot>,
    /// What it became.
    pub after: PromotionUpdateAfter,
}

/// A promotion and its owner.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PromotionRef {
    /// The promotion.
    pub id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
}

/// A batch of codes that was generated.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CodesGeneratedSnapshot {
    /// The promotion.
    pub id: Uuid,
    /// The organization unit that owns it; `null` for a platform promotion.
    pub org_id: Option<Uuid>,
    /// How many codes were generated.
    pub count: usize,
}

/// The usage held for an order, confirmed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RedemptionConfirmedSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The total discount given.
    pub total_discount: Money,
    /// The promotions that applied.
    pub promotions: Vec<Uuid>,
}

/// The usage held for an order, given back.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RedemptionReleasedSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// `released` or `expired`.
    pub status: String,
    /// Whether the usage had been confirmed before.
    pub was_confirmed: bool,
}

/// A promotion notice submitted to an authority.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct NoticeSnapshot {
    /// The promotion.
    pub id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// The authority the notice went to.
    pub authority_code: String,
    /// The status of the notice.
    pub status: String,
    /// The authority's reference for the notice; `null` until it gave one.
    pub reference: Option<String>,
}

/// A voucher put into a wallet.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct VoucherIssuedSnapshot {
    /// The voucher.
    pub id: Uuid,
    /// The promotion.
    pub promotion_id: Uuid,
    /// The organization unit that owns the promotion.
    pub org_id: Uuid,
    /// The user the voucher was issued to.
    pub user_id: Uuid,
    /// Where the voucher came from.
    pub source: String,
    /// The record that caused it (empty when there is none).
    pub source_ref: String,
    /// Why it was issued, if a reason was given.
    pub reason: Option<String>,
}

/// A voucher used for an order.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct VoucherUsedSnapshot {
    /// The voucher.
    pub id: Uuid,
    /// The organization unit that owns the promotion.
    pub org_id: Uuid,
    /// The order.
    pub order_id: Uuid,
}

/// A seller's application to a platform promotion, reviewed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ParticipationSnapshot {
    /// The promotion.
    pub promotion_id: Uuid,
    /// The seller's organization unit (same as `seller_org_id`).
    pub org_id: Uuid,
    /// The organization unit that owns the promotion.
    pub promotion_org_id: Uuid,
    /// The application.
    pub participation_id: Uuid,
    /// The seller.
    pub seller_org_id: Uuid,
    /// `approved` or `rejected`.
    pub status: String,
}

/// Variants whose automatic sale price may have changed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AutomaticPricesSnapshot {
    /// The promotion.
    pub promotion_id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// Variants named directly (targets and flash sale lines).
    pub variant_ids: Vec<Uuid>,
    /// Products targeted.
    pub product_ids: Vec<Uuid>,
    /// Categories targeted.
    pub category_ids: Vec<Uuid>,
    /// `true` when the promotion has no target: it applies to every product of the unit.
    pub whole_store: bool,
}

/// A promotion law data pack that was imported.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct LegalPackSnapshot {
    /// The pack's code.
    pub code: String,
    /// The pack version.
    pub version: i64,
    /// How many limits the pack holds.
    pub limits: usize,
}

event!(PromotionCreated, Change<PromotionSnapshot>, names::PROMOTION_CREATED);
event!(PromotionUpdated, PromotionUpdateChange, names::PROMOTION_UPDATED);
event!(PromotionActivated, Change<PromotionSnapshot>, names::PROMOTION_ACTIVATED);
event!(PromotionStarted, Change<PromotionTransition>, names::PROMOTION_STARTED);
event!(PromotionPaused, Change<PromotionTransition>, names::PROMOTION_PAUSED);
event!(PromotionEnded, Change<PromotionTransition>, names::PROMOTION_ENDED);
event!(PromotionCancelled, Change<PromotionTransition>, names::PROMOTION_CANCELLED);
event!(CodesGenerated, Change<CodesGeneratedSnapshot>, names::CODES_GENERATED);
event!(RedemptionConfirmed, Change<RedemptionConfirmedSnapshot>, names::REDEMPTION_CONFIRMED);
event!(RedemptionReleased, Change<RedemptionReleasedSnapshot>, names::REDEMPTION_RELEASED);
event!(NoticeSubmitted, Change<NoticeSnapshot>, names::NOTICE_SUBMITTED);
event!(VoucherIssued, Change<VoucherIssuedSnapshot>, names::VOUCHER_ISSUED);
event!(VoucherUsed, Change<VoucherUsedSnapshot>, names::VOUCHER_USED);
event!(BudgetExhausted, Change<PromotionRef>, names::BUDGET_EXHAUSTED);
event!(LegalDataImported, Change<LegalPackSnapshot>, "promotions.legal_data_imported");
event!(ParticipationReviewed, Change<ParticipationSnapshot>, names::PARTICIPATION_REVIEWED);
event!(AutomaticPricesChanged, Change<AutomaticPricesSnapshot>, names::AUTOMATIC_PRICES_CHANGED);

/// Event báo giá giảm tự động của chương trình `view` đổi (bắt đầu, dừng, hết hạn, đổi hạn) — để
/// danh sách sản phẩm công khai (catalog) tính lại giá. `None` khi chương trình không tạo giá tự
/// động (có điều kiện theo giỏ, mã, người mua…: giá chỉ biết lúc tính giỏ).
///
/// `variant_ids`: biến thể được nêu thẳng (mục tiêu và giá flash sale). Mục tiêu theo sản phẩm /
/// danh mục nằm ở `product_ids` / `category_ids`; không có mục tiêu nào thì `whole_store` (áp
/// mọi sản phẩm của đơn vị).
pub(crate) fn automatic_prices_changed(
    view: &crate::programs::PromotionView,
) -> Option<AutomaticPricesChanged> {
    let program = crate::compiled::program_of(view);
    if !crate::evaluate::unconditional(&program) {
        return None;
    }
    let mut variants = std::collections::BTreeSet::new();
    let mut products = std::collections::BTreeSet::new();
    let mut categories = std::collections::BTreeSet::new();
    for set in [&program.conditions_targets, &program.reward_targets] {
        variants.extend(set.variants.iter().copied());
        products.extend(set.products.iter().copied());
        categories.extend(set.categories.iter().copied());
    }
    variants.extend(view.flash.iter().map(|item| item.variant_id));
    let whole_store = variants.is_empty() && products.is_empty() && categories.is_empty();
    Some(AutomaticPricesChanged(Change::created(AutomaticPricesSnapshot {
        promotion_id: view.row.id,
        org_id: view.row.org_id,
        variant_ids: variants.into_iter().collect(),
        product_ids: products.into_iter().collect(),
        category_ids: categories.into_iter().collect(),
        whole_store,
    })))
}

/// Mọi event của module. `about_unit`: payload nêu đơn vị (`org_id`) ở `after`; `about_tenant`:
/// cả khách (voucher dùng cho đơn không nêu đơn vị của chương trình; gói dữ liệu luật của nền tảng).
pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<PromotionCreated>("A promotion was created as a draft.").about_unit(),
        EventInfo::of::<PromotionUpdated>("A promotion's rules, texts, targets or limits changed.")
            .about_unit(),
        EventInfo::of::<PromotionActivated>("A promotion was turned on (scheduled or running).")
            .about_unit(),
        EventInfo::of::<PromotionStarted>("A scheduled promotion reached its start time.")
            .about_unit(),
        EventInfo::of::<PromotionPaused>("A running promotion was paused.").about_unit(),
        EventInfo::of::<PromotionEnded>("A promotion ended (end time reached or ended early).")
            .about_unit(),
        EventInfo::of::<PromotionCancelled>("A promotion was cancelled.").about_unit(),
        EventInfo::of::<CodesGenerated>("A batch of coupon or claim codes was generated.")
            .about_unit(),
        EventInfo::of::<RedemptionConfirmed>(
            "The promotion usage held for an order was confirmed.",
        )
        .about_unit(),
        EventInfo::of::<RedemptionReleased>(
            "The promotion usage held for an order was given back.",
        )
        .about_unit(),
        EventInfo::of::<NoticeSubmitted>(
            "A promotion notice was recorded as submitted to an authority.",
        )
        .about_unit(),
        EventInfo::of::<VoucherIssued>("A voucher was put into a user's wallet.").about_unit(),
        EventInfo::of::<VoucherUsed>("A voucher was used for an order.").about_unit(),
        EventInfo::of::<BudgetExhausted>("A promotion used up its budget.").about_unit(),
        EventInfo::of::<ParticipationReviewed>(
            "A seller's application to join a platform promotion was approved or rejected.",
        )
        .about_unit(),
        EventInfo::of::<AutomaticPricesChanged>(
            "The automatic sale price of some variants changed (for public product lists).",
        )
        .about_unit(),
        EventInfo::of::<LegalDataImported>(
            "A promotion law data pack (limits, notice rules) was imported.",
        )
        .about_tenant(),
    ]
}

/// Chủ thể (subject) của event về chương trình `id`.
pub(crate) fn promotion_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("promotions.promotion:{id}"))
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::money::Currency;
    use serde_json::{Value, json};

    use super::*;

    fn value<T: Serialize>(payload: &T) -> Value {
        serde_json::to_value(payload).unwrap()
    }

    #[test]
    fn moi_event_co_schema_payload() {
        for event in all() {
            assert!(event.payload_schema().is_some(), "{} has no payload schema", event.name());
        }
    }

    /// Payload có kiểu phải cho ra đúng JSON như khi còn dựng bằng `json!` (hợp đồng với module khác).
    #[test]
    fn payload_giu_nguyen_json() {
        let (id, org, order, user) =
            (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        // Chuyển trạng thái: `from` / `to` có khi nêu, vắng khi event không nêu (chương trình bắt đầu theo lịch).
        let started = PromotionStarted(Change::created(PromotionTransition {
            id,
            org_id: org,
            from: None,
            to: None,
        }));
        assert_eq!(value(&started), json!({"after": {"id": id, "org_id": org}}));
        let paused = PromotionPaused(Change::created(PromotionTransition {
            id,
            org_id: org,
            from: Some("active".to_owned()),
            to: Some("paused".to_owned()),
        }));
        assert_eq!(
            value(&paused),
            json!({"after": {"id": id, "org_id": org, "from": "active", "to": "paused"}})
        );
        // `promotion_updated` do chuyển trạng thái chỉ có `after`.
        let updated = PromotionUpdated(PromotionUpdateChange {
            before: None,
            after: PromotionUpdateAfter::Transition(PromotionTransition {
                id,
                org_id: org,
                from: Some("draft".to_owned()),
                to: Some("scheduled".to_owned()),
            }),
        });
        assert_eq!(
            value(&updated),
            json!({"after": {"id": id, "org_id": org, "from": "draft", "to": "scheduled"}})
        );
        assert_eq!(
            value(&BudgetExhausted(Change::created(PromotionRef { id, org_id: org }))),
            json!({"after": {"id": id, "org_id": org}})
        );
        assert_eq!(
            value(&CodesGenerated(Change::created(CodesGeneratedSnapshot {
                id,
                org_id: None,
                count: 5
            }))),
            json!({"after": {"id": id, "org_id": null, "count": 5}})
        );
        let confirmed = RedemptionConfirmedSnapshot {
            order_id: order,
            org_id: org,
            total_discount: Money::new(1000, Currency::VND),
            promotions: vec![id],
        };
        assert_eq!(
            value(&RedemptionConfirmed(Change::created(confirmed))),
            json!({"after": {"order_id": order, "org_id": org,
                "total_discount": {"amount": "1000", "currency": "VND"}, "promotions": [id]}})
        );
        let released = RedemptionReleasedSnapshot {
            order_id: order,
            org_id: org,
            status: "expired".to_owned(),
            was_confirmed: false,
        };
        assert_eq!(
            value(&RedemptionReleased(Change::created(released))),
            json!({"after": {"order_id": order, "org_id": org, "status": "expired",
                "was_confirmed": false}})
        );
        let notice = NoticeSnapshot {
            id,
            org_id: org,
            authority_code: "vn.moit".to_owned(),
            status: "submitted".to_owned(),
            reference: None,
        };
        assert_eq!(
            value(&NoticeSubmitted(Change::created(notice))),
            json!({"after": {"id": id, "org_id": org, "authority_code": "vn.moit",
                "status": "submitted", "reference": null}})
        );
        let issued = VoucherIssuedSnapshot {
            id,
            promotion_id: id,
            org_id: org,
            user_id: user,
            source: "claim".to_owned(),
            source_ref: String::new(),
            reason: None,
        };
        assert_eq!(
            value(&VoucherIssued(Change::created(issued))),
            json!({"after": {"id": id, "promotion_id": id, "org_id": org, "user_id": user,
                "source": "claim", "source_ref": "", "reason": null}})
        );
        let used = VoucherUsedSnapshot { id, org_id: org, order_id: order };
        assert_eq!(
            value(&VoucherUsed(Change::created(used))),
            json!({"after": {"id": id, "org_id": org, "order_id": order}})
        );
        let reviewed = ParticipationSnapshot {
            promotion_id: id,
            org_id: user,
            promotion_org_id: org,
            participation_id: order,
            seller_org_id: user,
            status: "approved".to_owned(),
        };
        assert_eq!(
            value(&ParticipationReviewed(Change::created(reviewed))),
            json!({"after": {"promotion_id": id, "org_id": user, "promotion_org_id": org,
                "participation_id": order, "seller_org_id": user, "status": "approved"}})
        );
        let prices = AutomaticPricesSnapshot {
            promotion_id: id,
            org_id: org,
            variant_ids: vec![order],
            product_ids: vec![],
            category_ids: vec![],
            whole_store: false,
        };
        assert_eq!(
            value(&AutomaticPricesChanged(Change::created(prices))),
            json!({"after": {"promotion_id": id, "org_id": org, "variant_ids": [order],
                "product_ids": [], "category_ids": [], "whole_store": false}})
        );
        let pack = LegalPackSnapshot { code: "vn".to_owned(), version: 2, limits: 4 };
        assert_eq!(
            value(&LegalDataImported(Change::created(pack))),
            json!({"after": {"code": "vn", "version": 2, "limits": 4}})
        );
    }
}
