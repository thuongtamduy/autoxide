//! Event module `promotions` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module; ghi
//! CÙNG transaction với thay đổi (luật kiến trúc 3). Tên event là hằng trong `api::events`.
//! Payload không chứa `buyer_keys`.

use autoxide_kernel::event::{Event, EventInfo};
use serde::Serialize;
use serde_json::Value;

use crate::api::events as names;

/// Dữ liệu chung của mọi event của module.
#[derive(Debug, Default, Serialize)]
pub(crate) struct Change {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<Value>,
}

impl Change {
    pub(crate) fn after(after: Value) -> Self {
        Change { before: None, after: Some(after) }
    }
}

/// Một loại event: tên + dữ liệu `Change`.
macro_rules! event {
    ($kind:ident, $name:expr) => {
        #[derive(Debug, Serialize)]
        #[serde(transparent)]
        pub(crate) struct $kind(pub Change);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

event!(PromotionCreated, names::PROMOTION_CREATED);
event!(PromotionUpdated, names::PROMOTION_UPDATED);
event!(PromotionActivated, names::PROMOTION_ACTIVATED);
event!(PromotionStarted, names::PROMOTION_STARTED);
event!(PromotionPaused, names::PROMOTION_PAUSED);
event!(PromotionEnded, names::PROMOTION_ENDED);
event!(PromotionCancelled, names::PROMOTION_CANCELLED);
event!(CodesGenerated, names::CODES_GENERATED);
event!(RedemptionConfirmed, names::REDEMPTION_CONFIRMED);
event!(RedemptionReleased, names::REDEMPTION_RELEASED);
event!(NoticeSubmitted, names::NOTICE_SUBMITTED);
event!(VoucherIssued, names::VOUCHER_ISSUED);
event!(VoucherUsed, names::VOUCHER_USED);
event!(BudgetExhausted, names::BUDGET_EXHAUSTED);
event!(LegalDataImported, "promotions.legal_data_imported");
event!(ParticipationReviewed, names::PARTICIPATION_REVIEWED);
event!(AutomaticPricesChanged, names::AUTOMATIC_PRICES_CHANGED);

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
    Some(AutomaticPricesChanged(Change::after(serde_json::json!({
        "promotion_id": view.row.id,
        "org_id": view.row.org_id,
        "variant_ids": variants,
        "product_ids": products,
        "category_ids": categories,
        "whole_store": whole_store,
    }))))
}

/// Mọi event của module. `about_unit`: payload nêu đơn vị (`org_id`) ở `after`; `about_tenant`:
/// cả khách (voucher dùng cho đơn không nêu đơn vị của chương trình; gói dữ liệu luật của nền tảng).
pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::new(names::PROMOTION_CREATED, "A promotion was created as a draft.")
            .about_unit(),
        EventInfo::new(
            names::PROMOTION_UPDATED,
            "A promotion's rules, texts, targets or limits changed.",
        )
        .about_unit(),
        EventInfo::new(
            names::PROMOTION_ACTIVATED,
            "A promotion was turned on (scheduled or running).",
        )
        .about_unit(),
        EventInfo::new(names::PROMOTION_STARTED, "A scheduled promotion reached its start time.")
            .about_unit(),
        EventInfo::new(names::PROMOTION_PAUSED, "A running promotion was paused.").about_unit(),
        EventInfo::new(
            names::PROMOTION_ENDED,
            "A promotion ended (end time reached or ended early).",
        )
        .about_unit(),
        EventInfo::new(names::PROMOTION_CANCELLED, "A promotion was cancelled.").about_unit(),
        EventInfo::new(names::CODES_GENERATED, "A batch of coupon or claim codes was generated.")
            .about_unit(),
        EventInfo::new(
            names::REDEMPTION_CONFIRMED,
            "The promotion usage held for an order was confirmed.",
        )
        .about_unit(),
        EventInfo::new(
            names::REDEMPTION_RELEASED,
            "The promotion usage held for an order was given back.",
        )
        .about_unit(),
        EventInfo::new(
            names::NOTICE_SUBMITTED,
            "A promotion notice was recorded as submitted to an authority.",
        )
        .about_unit(),
        EventInfo::new(names::VOUCHER_ISSUED, "A voucher was put into a user's wallet.")
            .about_unit(),
        EventInfo::new(names::VOUCHER_USED, "A voucher was used for an order.").about_unit(),
        EventInfo::new(names::BUDGET_EXHAUSTED, "A promotion used up its budget.").about_unit(),
        EventInfo::new(
            names::PARTICIPATION_REVIEWED,
            "A seller's application to join a platform promotion was approved or rejected.",
        )
        .about_unit(),
        EventInfo::new(
            names::AUTOMATIC_PRICES_CHANGED,
            "The automatic sale price of some variants changed (for public product lists).",
        )
        .about_unit(),
        EventInfo::new(
            "promotions.legal_data_imported",
            "A promotion law data pack (limits, notice rules) was imported.",
        )
        .about_tenant(),
    ]
}

/// Chủ thể (subject) của event về chương trình `id`.
pub(crate) fn promotion_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("promotions.promotion:{id}"))
}
