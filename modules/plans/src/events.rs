//! Event module `plans` phát. Mọi event ghi ở database điều khiển, dưới khách nền tảng; event về
//! một khách mang `tenant_id` trong thân và chủ thể `plans.subscription:<tenant_id>`.
//!
//! Mỗi event một kiểu payload (`EventInfo::of::<Kiểu>`): schema của kiểu vào `docs/events.json`, outbox từ chối
//! ghi event bằng kiểu khác. JSON trên dây giữ đúng như khi payload còn dựng bằng `json!` (test cuối file).

use std::collections::BTreeMap;

use autoxide_kernel::event::{Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::entity::{grant, subscription};

// Khai hằng `EventInfo` và nối kiểu payload với tên event: `impl Event` cho kiểu đó.
macro_rules! events {
    ($($konst:ident, $kind:ident, $name:literal, $description:literal;)*) => {
        $(
            pub(crate) const $konst: EventInfo = EventInfo::of::<$kind>($description);

            impl Event for $kind {
                const NAME: &'static str = $name;
            }
        )*

        pub(crate) fn all() -> Vec<EventInfo> {
            vec![$($konst),*]
        }
    };
}

events! {
    PLAN_CREATED, PlanCreated, "plans.plan_created", "A plan was created (`plan`).";
    PLAN_UPDATED, PlanUpdated, "plans.plan_updated", "A plan or its prices changed (`before`, `after`). Tenants on the plan get the new entitlements within the cache time.";
    PLAN_RETIRED, PlanRetired, "plans.plan_retired", "A plan is no longer sold (`plan`); tenants on it keep it.";
    SUBSCRIPTION_CREATED, SubscriptionCreated, "plans.subscription_created", "A tenant got its first subscription (`tenant_id`, `subscription`).";
    SUBSCRIPTION_STATUS_CHANGED, SubscriptionStatusChanged, "plans.subscription_status_changed", "The status of a subscription changed (`tenant_id`, `from`, `to`).";
    SUBSCRIPTION_PLAN_CHANGED, SubscriptionPlanChanged, "plans.subscription_plan_changed", "A tenant moved to another plan or price, or changed its add-ons (`tenant_id`, `before`, `after`).";
    OVERRIDE_SET, OverrideSet, "plans.override_set", "An override was set for a tenant (`tenant_id`, `override`).";
    OVERRIDE_REMOVED, OverrideRemoved, "plans.override_removed", "An override of a tenant was removed (`tenant_id`, `override`).";
    BILLING_PERIOD_OPENED, BillingPeriodOpened, "plans.billing_period_opened", "A billing period was opened (`tenant_id`, `kind`, `reference`, `amount`, `currency`, `due_at`).";
    BILLING_PERIOD_PAID, BillingPeriodPaid, "plans.billing_period_paid", "A billing period was paid (`tenant_id`, `reference`, `amount`, `currency`).";
    BILLING_PERIOD_VOIDED, BillingPeriodVoided, "plans.billing_period_voided", "A billing period was voided (`tenant_id`, `reference`).";
    BILLING_PROFILE_UPDATED, BillingProfileUpdated, "plans.billing_profile_updated", "A tenant set its billing profile (`tenant_id`); read it with `GET /api/v1/plans/tenants/{tenant_id}/billing-profile`.";
    SIGNUP_CREATED, SignupCreated, "plans.signup_created", "Someone asked to sign up a new tenant and was sent a confirmation mail (`signup_id`, `plan_id`).";
    SIGNUP_COMPLETED, SignupCompleted, "plans.signup_completed", "A self sign-up ended with its tenant ready (`signup_id`, `plan_id`, `tenant_id`).";
    SIGNUP_REJECTED, SignupRejected, "plans.signup_rejected", "A self sign-up was turned down (`signup_id`, `plan_id`, `reason`: `kyc_rejected`, `tenant_slug_taken`, …).";
    ENTITLEMENTS_CHANGED, EntitlementsChanged, "plans.entitlements_changed", "What a tenant may use changed because of its subscription, add-ons or overrides (`tenant_id`). Read `GET /api/v1/plans/entitlements` again.";
}

// ---- Ảnh chụp bản ghi ------------------------------------------------------------------------

/// A plan, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct PlanSnapshot {
    pub id: Uuid,
    /// The plan's code.
    pub code: String,
    /// The plan's display name.
    pub name: String,
    /// `base` or `addon`.
    pub kind: String,
    /// `draft`, `active` or `retired`.
    pub status: String,
    /// Whether new tenants get this plan when none is chosen.
    pub is_default: bool,
    /// Modules the plan turns on.
    pub modules: Vec<String>,
    /// Features the plan turns on.
    pub features: Vec<String>,
    /// Limits of the plan by key; `null`: unlimited.
    pub limits: BTreeMap<String, Option<i64>>,
}

/// A plan as it was before it was replaced: only its identifying fields.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct PlanSummary {
    /// The plan's code.
    pub code: String,
    /// The plan's display name.
    pub name: String,
    /// `draft`, `active` or `retired`.
    pub status: String,
}

/// A plan named by its id and code.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct PlanRef {
    pub id: Uuid,
    /// The plan's code.
    pub code: String,
}

/// A tenant's subscription, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct SubscriptionSnapshot {
    pub id: Uuid,
    /// The subscribed (base) plan.
    pub plan_id: Uuid,
    /// The price paid; `null`: no price (free plan or billed by an app store).
    pub price_id: Option<Uuid>,
    /// `trialing`, `active`, `past_due`, `suspended`, `canceled` or `deleted`.
    pub status: String,
    /// When the current period ends.
    pub current_period_end: Timestamp,
}

impl SubscriptionSnapshot {
    pub(crate) fn of(row: &subscription::Model) -> Self {
        SubscriptionSnapshot {
            id: row.id,
            plan_id: row.plan_id,
            price_id: row.price_id,
            status: row.status.clone(),
            current_period_end: row.current_period_end,
        }
    }
}

/// An override of a tenant's entitlements, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct OverrideSnapshot {
    pub id: Uuid,
    /// `module`, `feature` or `limit`.
    pub kind: String,
    /// The module, feature or limit overridden.
    pub key: String,
    /// Turned on or off; `null` for a limit.
    pub enabled: Option<bool>,
    /// The limit's new maximum; `null`: unlimited, or not a limit.
    pub max_value: Option<i64>,
    /// Why the override was set.
    pub reason: String,
    /// When the override stops; `null`: never.
    pub expires_at: Option<Timestamp>,
}

impl OverrideSnapshot {
    pub(crate) fn of(row: &grant::Model) -> Self {
        OverrideSnapshot {
            id: row.id,
            kind: row.kind.clone(),
            key: row.key.clone(),
            enabled: row.enabled,
            max_value: row.max_value,
            reason: row.reason.clone(),
            expires_at: row.expires_at,
        }
    }
}

// ---- Payload -----------------------------------------------------------------------------------

/// Payload of `plans.plan_created`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PlanCreated {
    /// The new plan.
    pub plan: PlanSnapshot,
}

// Ba chỗ ghi, ba hình dạng: thay cả gói (`before` gọn, `after` đầy đủ), thêm giá, tắt giá. `untagged`: serde ghi
// thẳng trường của nhánh (không bọc tên nhánh), schema thành `oneOf`.
/// Payload of `plans.plan_updated`: the whole plan was replaced, or a price was added or deactivated.
#[derive(Debug, Serialize, Schema)]
#[serde(untagged)]
pub(crate) enum PlanUpdated {
    /// The plan was replaced.
    Replaced {
        /// The plan before the change (identifying fields only).
        before: PlanSummary,
        /// The plan after the change.
        // `Box`: nhánh này lớn hơn hẳn hai nhánh kia (clippy `large_enum_variant`); serde / schema vẫn như `PlanSnapshot`.
        after: Box<PlanSnapshot>,
    },
    /// A price was added to the plan.
    PriceAdded {
        /// The plan.
        plan_id: Uuid,
        /// The new price.
        price_added: Uuid,
    },
    /// A price of the plan was deactivated.
    PriceDeactivated {
        /// The plan.
        plan_id: Uuid,
        /// The deactivated price.
        price_deactivated: Uuid,
    },
}

/// Payload of `plans.plan_retired`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PlanRetired {
    /// The retired plan.
    pub plan: PlanRef,
}

/// Payload of `plans.subscription_created`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SubscriptionCreated {
    /// The tenant.
    pub tenant_id: Uuid,
    /// The new subscription.
    pub subscription: SubscriptionSnapshot,
    /// The app store that sold the subscription (`app_store` or `google_play`); absent when not bought in a store.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<String>,
}

/// Payload of `plans.subscription_status_changed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SubscriptionStatusChanged {
    /// The tenant.
    pub tenant_id: Uuid,
    /// The status before.
    pub from: String,
    /// The status after.
    pub to: String,
}

/// Payload of `plans.subscription_plan_changed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SubscriptionPlanChanged {
    /// The tenant.
    pub tenant_id: Uuid,
    /// The subscription before the change.
    pub before: SubscriptionSnapshot,
    /// The subscription after the change.
    pub after: SubscriptionSnapshot,
    /// The app store that sold the subscription (`app_store` or `google_play`); absent when not bought in a store.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<String>,
    /// For a change by the tenant or a scheduled change applied at renewal: `true` when the change waits for the end
    /// of the period, `false` when it applies now; absent for other changes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled: Option<bool>,
}

/// Payload of `plans.override_set`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct OverrideSet {
    /// The tenant.
    pub tenant_id: Uuid,
    /// The override.
    // `override` là từ khoá dành riêng của Rust: trường đặt tên khác, serde ghi đúng tên `override`.
    #[serde(rename = "override")]
    pub grant: OverrideSnapshot,
}

/// Payload of `plans.override_removed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct OverrideRemoved {
    /// The tenant.
    pub tenant_id: Uuid,
    /// The removed override.
    #[serde(rename = "override")]
    pub grant: OverrideSnapshot,
}

/// Payload of `plans.billing_period_opened`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BillingPeriodOpened {
    /// The tenant.
    pub tenant_id: Uuid,
    /// `initial`, `renewal` or `proration`.
    pub kind: String,
    /// The period's reference, unique for the tenant.
    pub reference: String,
    /// Amount due in the currency's smallest unit, as a decimal string.
    pub amount: String,
    /// ISO 4217 currency code.
    pub currency: String,
    /// When the period must be paid.
    pub due_at: Timestamp,
}

/// Payload of `plans.billing_period_paid`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BillingPeriodPaid {
    /// The tenant.
    pub tenant_id: Uuid,
    /// The period's reference.
    pub reference: String,
    /// Amount in the currency's smallest unit, as a decimal string.
    pub amount: String,
    /// ISO 4217 currency code.
    pub currency: String,
}

/// Payload of `plans.billing_period_voided`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BillingPeriodVoided {
    /// The tenant.
    pub tenant_id: Uuid,
    /// The period's reference.
    pub reference: String,
}

/// Payload of `plans.billing_profile_updated`: only the tenant, never the profile's personal data.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BillingProfileUpdated {
    /// The tenant.
    pub tenant_id: Uuid,
}

/// Payload of `plans.signup_created`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SignupCreated {
    pub signup_id: Uuid,
    /// The plan asked for.
    pub plan_id: Uuid,
}

/// Payload of `plans.signup_completed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SignupCompleted {
    pub signup_id: Uuid,
    /// The plan asked for.
    pub plan_id: Uuid,
    /// The created tenant; `null` when the provisioning recorded none.
    pub tenant_id: Option<Uuid>,
}

/// Payload of `plans.signup_rejected`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SignupRejected {
    pub signup_id: Uuid,
    /// The plan asked for.
    pub plan_id: Uuid,
    /// Why: `kyc_rejected`, `tenant_slug_taken`, …
    pub reason: String,
}

/// Payload of `plans.entitlements_changed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntitlementsChanged {
    /// The tenant whose entitlements changed.
    pub tenant_id: Uuid,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn subscription() -> SubscriptionSnapshot {
        SubscriptionSnapshot {
            id: Uuid::nil(),
            plan_id: Uuid::max(),
            price_id: None,
            status: "active".into(),
            current_period_end: Timestamp::UNIX_EPOCH,
        }
    }

    // JSON trên dây giữ đúng như khi payload còn dựng bằng `json!`.
    #[test]
    fn json_tren_day_khong_doi() {
        let tenant = Uuid::now_v7();
        let end = Timestamp::UNIX_EPOCH;
        let old_sub = json!({
            "id": Uuid::nil(), "plan_id": Uuid::max(), "price_id": null, "status": "active",
            "current_period_end": end,
        });

        // Thay gói: `before` gọn, `after` đầy đủ; hạn mức không giới hạn là `null`.
        let plan = PlanSnapshot {
            id: tenant,
            code: "pro".into(),
            name: "Pro".into(),
            kind: "base".into(),
            status: "active".into(),
            is_default: false,
            modules: vec!["notes".into()],
            features: vec![],
            limits: BTreeMap::from([("seats".to_owned(), None), ("files".to_owned(), Some(3))]),
        };
        let event = PlanUpdated::Replaced {
            before: PlanSummary { code: "pro".into(), name: "Old".into(), status: "draft".into() },
            after: Box::new(plan),
        };
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            json!({
                "before": {"code": "pro", "name": "Old", "status": "draft"},
                "after": {
                    "id": tenant, "code": "pro", "name": "Pro", "kind": "base", "status": "active",
                    "is_default": false, "modules": ["notes"], "features": [],
                    "limits": {"seats": null, "files": 3},
                },
            })
        );
        let price = Uuid::now_v7();
        assert_eq!(
            serde_json::to_value(PlanUpdated::PriceAdded { plan_id: tenant, price_added: price })
                .unwrap(),
            json!({"plan_id": tenant, "price_added": price})
        );
        assert_eq!(
            serde_json::to_value(PlanUpdated::PriceDeactivated {
                plan_id: tenant,
                price_deactivated: price
            })
            .unwrap(),
            json!({"plan_id": tenant, "price_deactivated": price})
        );

        // Đổi gói: `store` / `scheduled` vắng thì không có khoá.
        let changed = SubscriptionPlanChanged {
            tenant_id: tenant,
            before: subscription(),
            after: subscription(),
            store: None,
            scheduled: Some(false),
        };
        assert_eq!(
            serde_json::to_value(&changed).unwrap(),
            json!({"tenant_id": tenant, "before": old_sub, "after": old_sub, "scheduled": false})
        );
        let created = SubscriptionCreated {
            tenant_id: tenant,
            subscription: subscription(),
            store: Some("app_store".into()),
        };
        assert_eq!(
            serde_json::to_value(&created).unwrap(),
            json!({"tenant_id": tenant, "subscription": old_sub, "store": "app_store"})
        );
        let created = SubscriptionCreated { store: None, ..created };
        assert_eq!(
            serde_json::to_value(&created).unwrap(),
            json!({"tenant_id": tenant, "subscription": old_sub})
        );

        // `override` (từ khoá Rust) vẫn là tên khoá; trường `null` vẫn có.
        let id = Uuid::now_v7();
        let set = OverrideSet {
            tenant_id: tenant,
            grant: OverrideSnapshot {
                id,
                kind: "feature".into(),
                key: "export".into(),
                enabled: Some(true),
                max_value: None,
                reason: "trial".into(),
                expires_at: None,
            },
        };
        assert_eq!(
            serde_json::to_value(&set).unwrap(),
            json!({"tenant_id": tenant, "override": {
                "id": id, "kind": "feature", "key": "export", "enabled": true, "max_value": null,
                "reason": "trial", "expires_at": null,
            }})
        );

        // Số tiền là chuỗi; mã thuê bao `null` vẫn ghi `null`.
        let paid = BillingPeriodPaid {
            tenant_id: tenant,
            reference: "r".into(),
            amount: 1000.to_string(),
            currency: "VND".into(),
        };
        assert_eq!(
            serde_json::to_value(&paid).unwrap(),
            json!({"tenant_id": tenant, "reference": "r", "amount": "1000", "currency": "VND"})
        );
        let completed = SignupCompleted { signup_id: id, plan_id: id, tenant_id: None };
        assert_eq!(
            serde_json::to_value(&completed).unwrap(),
            json!({"signup_id": id, "plan_id": id, "tenant_id": null})
        );
    }

    #[test]
    fn moi_event_co_schema_payload() {
        assert!(all().iter().all(|info| info.payload_schema().is_some()));
        // Schema nêu đúng tên khoá `override` (không phải tên trường Rust `grant`).
        let schema = OVERRIDE_SET.payload_schema().unwrap().to_string();
        assert!(schema.contains("\"override\"") && !schema.contains("\"grant\""));
    }
}
