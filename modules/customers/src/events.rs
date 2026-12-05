//! Event module `customers` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module; ghi CÙNG
//! transaction với thay đổi (luật kiến trúc 3). Payload không mang số điện thoại hay email rõ.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::money::Money;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(crate) const PROFILE_CREATED: &str = "customers.profile_created";
pub(crate) const PROFILE_UPDATED: &str = "customers.profile_updated";
pub(crate) const PROFILE_LINKED: &str = "customers.profile_linked";
pub(crate) const CONTACT_REVEALED: &str = "customers.contact_revealed";
pub(crate) const GROUP_CHANGED: &str = "customers.group_changed";
pub(crate) const GROUP_MEMBERSHIP_CHANGED: &str = "customers.group_membership_changed";
pub(crate) const POINTS_EARNED: &str = "customers.points_earned";
pub(crate) const POINTS_REDEEMED: &str = "customers.points_redeemed";
pub(crate) const POINTS_EXPIRED: &str = "customers.points_expired";
pub(crate) const POINTS_ADJUSTED: &str = "customers.points_adjusted";
pub(crate) const TIER_CHANGED: &str = "customers.tier_changed";
pub(crate) const CART_REMINDER_SENT: &str = "customers.cart_reminder_sent";
pub(crate) const REFERRAL_REWARDED: &str = "customers.referral_rewarded";
pub(crate) const WISHLIST_ALERT_SENT: &str = "customers.wishlist_alert_sent";

/// Một loại event: tên + `Change<Snapshot>`.
macro_rules! event {
    ($kind:ident, $snapshot:ident, $name:expr) => {
        /// Payload of this event: the record before and after the change.
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $kind(pub Change<$snapshot>);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

/// A customer profile that was created.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ProfileCreatedSnapshot {
    /// The customer profile.
    pub profile_id: Uuid,
    /// The organization unit of the profile.
    pub org_id: Uuid,
    /// The buyer's account; `null` for a profile kept by phone number.
    pub user_id: Option<Uuid>,
    /// How the profile came to exist (e.g. `order`, `counter`).
    pub source: String,
}

/// A customer profile that was changed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ProfileUpdatedSnapshot {
    /// The customer profile.
    pub profile_id: Uuid,
    /// The organization unit of the profile.
    pub org_id: Uuid,
    /// The names of the fields that changed.
    pub changed: Vec<String>,
}

/// A customer profile that was linked to a buyer's account.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ProfileLinkedSnapshot {
    /// The customer profile.
    pub profile_id: Uuid,
    /// The organization unit of the profile.
    pub org_id: Uuid,
    /// The buyer's account the profile was linked to.
    pub user_id: Uuid,
}

/// A look at the full contact details of a customer.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ContactRevealedSnapshot {
    /// The customer profile.
    pub profile_id: Uuid,
    /// The organization unit of the profile.
    pub org_id: Uuid,
    /// The staff member who looked.
    pub viewer_id: Uuid,
    /// The reason the staff member gave, if any (at most 200 characters).
    pub reason: Option<String>,
}

/// A customer group that was created, changed or deleted.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct GroupChangedSnapshot {
    /// The group.
    pub group_id: Uuid,
    /// The organization unit of the group.
    pub org_id: Uuid,
    /// The name of the group.
    pub name: String,
    /// The kind of group (`manual` or `rule`).
    pub kind: String,
    /// What happened: `created`, `updated` or `deleted`.
    pub action: String,
}

/// Customer groups a customer joined or left.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct GroupMembershipSnapshot {
    /// The customer profile.
    pub profile_id: Uuid,
    /// The organization unit of the profile; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The groups the customer joined.
    pub joined: Vec<Uuid>,
    /// The groups the customer left.
    pub left: Vec<Uuid>,
}

/// Loyalty points that were earned or adjusted.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PointsSnapshot {
    /// The customer profile.
    pub profile_id: Uuid,
    /// The organization unit of the profile; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The points; negative when points were taken away.
    pub points: i64,
    /// Where the points came from (e.g. `order`, `adjust`, `refund`).
    pub source: String,
}

/// Loyalty points that paid part of an order.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PointsRedeemedSnapshot {
    /// The customer profile.
    pub profile_id: Uuid,
    /// The organization unit of the profile; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The points redeemed.
    pub points: i64,
    /// The reference of the payment the points were part of.
    pub reference: String,
    /// The value the points paid.
    pub amount: Money,
}

/// Loyalty points of a lot that expired.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PointsExpiredSnapshot {
    /// The customer profile.
    pub profile_id: Uuid,
    /// The organization unit of the profile; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The points that expired.
    pub points: i64,
    /// The lot they belonged to.
    pub lot_id: Uuid,
}

/// The membership tier of a customer.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TierSnapshot {
    /// The customer profile.
    pub profile_id: Uuid,
    /// The organization unit of the profile.
    pub org_id: Uuid,
    /// The tier code; `null`: no tier.
    pub tier: Option<String>,
}

/// An abandoned cart reminder that was sent.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CartReminderSnapshot {
    /// The customer profile.
    pub profile_id: Uuid,
    /// The organization unit of the profile; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The cart.
    pub cart_id: Uuid,
    /// Which reminder of the schedule it was (1-based).
    pub step: i32,
}

/// A referral that was rewarded.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ReferralSnapshot {
    /// The referral.
    pub referral_id: Uuid,
    /// The organization unit of the referrer; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The buyer who referred.
    pub referrer_profile_id: Uuid,
    /// The buyer who was referred.
    pub referee_profile_id: Uuid,
    /// The order that completed the referral.
    pub order_id: Uuid,
}

/// The price of a wishlist alert item.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct WishlistAlertPrice {
    /// Amount in minor units, as an integer string.
    pub amount: String,
    /// The currency code.
    pub currency: String,
}

/// One item of a wishlist alert.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct WishlistAlertItem {
    /// `back_in_stock` or `price_drop`.
    pub kind: String,
    /// The product.
    pub product_id: Uuid,
    /// The variant; `null` for a product without variants.
    pub variant_id: Option<Uuid>,
    /// The new price; `null` when the alert is not about price.
    pub price: Option<WishlistAlertPrice>,
}

/// A wishlist alert that was sent.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct WishlistAlertSnapshot {
    /// The customer profile.
    pub profile_id: Uuid,
    /// The organization unit of the profile; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The batch of alerts that was sent.
    pub batch_id: Uuid,
    /// The items the alert was about.
    pub items: Vec<WishlistAlertItem>,
}

event!(ProfileCreated, ProfileCreatedSnapshot, PROFILE_CREATED);
event!(ProfileUpdated, ProfileUpdatedSnapshot, PROFILE_UPDATED);
event!(ProfileLinked, ProfileLinkedSnapshot, PROFILE_LINKED);
event!(ContactRevealed, ContactRevealedSnapshot, CONTACT_REVEALED);
event!(GroupChanged, GroupChangedSnapshot, GROUP_CHANGED);
event!(GroupMembershipChanged, GroupMembershipSnapshot, GROUP_MEMBERSHIP_CHANGED);
event!(PointsEarned, PointsSnapshot, POINTS_EARNED);
event!(PointsRedeemed, PointsRedeemedSnapshot, POINTS_REDEEMED);
event!(PointsExpired, PointsExpiredSnapshot, POINTS_EXPIRED);
event!(PointsAdjusted, PointsSnapshot, POINTS_ADJUSTED);
event!(TierChanged, TierSnapshot, TIER_CHANGED);
event!(CartReminderSent, CartReminderSnapshot, CART_REMINDER_SENT);
event!(WishlistAlertSent, WishlistAlertSnapshot, WISHLIST_ALERT_SENT);
event!(ReferralRewarded, ReferralSnapshot, REFERRAL_REWARDED);

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<ProfileCreated>(
            "A customer profile was created (first order, registration at the counter or the \
             buyer's first visit).",
        )
        .about_unit(),
        EventInfo::of::<ProfileUpdated>("A customer profile was changed.").about_unit(),
        EventInfo::of::<ProfileLinked>(
            "A customer profile kept by phone number was linked to the buyer's account after the \
             buyer proved the number.",
        )
        .about_unit(),
        EventInfo::of::<ContactRevealed>(
            "A staff member looked at the full phone number and email of a customer (audit).",
        )
        .about_unit(),
        EventInfo::of::<GroupChanged>("A customer group was created, changed or deleted.")
            .about_unit(),
        EventInfo::of::<GroupMembershipChanged>("A customer joined or left customer groups.")
            .about_unit(),
        EventInfo::of::<PointsEarned>(
            "A customer earned loyalty points (a new lot with its own expiry).",
        )
        .about_unit(),
        EventInfo::of::<PointsRedeemed>("Loyalty points paid part of a confirmed order.")
            .about_unit(),
        EventInfo::of::<PointsExpired>("Unused loyalty points of a lot expired.").about_unit(),
        EventInfo::of::<PointsAdjusted>(
            "Loyalty points were added or removed by staff or taken back after a refund.",
        )
        .about_unit(),
        EventInfo::of::<TierChanged>("A customer moved to another membership tier (or lost it).")
            .about_unit(),
        EventInfo::of::<WishlistAlertSent>(
            "A wishlist alert (back in stock or cheaper) was sent to a consenting buyer.",
        )
        .about_unit(),
        EventInfo::of::<CartReminderSent>(
            "An abandoned cart reminder was sent to a consenting buyer.",
        )
        .about_unit(),
        EventInfo::of::<ReferralRewarded>(
            "A referred buyer's first order completed; both buyers were rewarded.",
        )
        .about_unit(),
    ]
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
        let (profile, org, user, lot) =
            (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let created = ProfileCreated(Change::created(ProfileCreatedSnapshot {
            profile_id: profile,
            org_id: org,
            user_id: None,
            source: "counter".to_owned(),
        }));
        assert_eq!(
            value(&created),
            json!({"after": {"profile_id": profile, "org_id": org, "user_id": null, "source": "counter"}})
        );
        let updated = ProfileUpdated(Change::created(ProfileUpdatedSnapshot {
            profile_id: profile,
            org_id: org,
            changed: vec!["email".to_owned()],
        }));
        assert_eq!(
            value(&updated),
            json!({"after": {"profile_id": profile, "org_id": org, "changed": ["email"]}})
        );
        let revealed = ContactRevealed(Change::created(ContactRevealedSnapshot {
            profile_id: profile,
            org_id: org,
            viewer_id: user,
            reason: None,
        }));
        assert_eq!(
            value(&revealed),
            json!({"after": {"profile_id": profile, "org_id": org, "viewer_id": user, "reason": null}})
        );
        // `org_id` của điểm thưởng có thể `null` (cả khách).
        let earned = PointsEarned(Change::created(PointsSnapshot {
            profile_id: profile,
            org_id: None,
            points: -3,
            source: "refund".to_owned(),
        }));
        assert_eq!(
            value(&earned),
            json!({"after": {"profile_id": profile, "org_id": null, "points": -3, "source": "refund"}})
        );
        let redeemed = PointsRedeemed(Change::created(PointsRedeemedSnapshot {
            profile_id: profile,
            org_id: Some(org),
            points: 10,
            reference: "r".to_owned(),
            amount: Money::new(1000, Currency::VND),
        }));
        assert_eq!(
            value(&redeemed),
            json!({"after": {"profile_id": profile, "org_id": org, "points": 10, "reference": "r",
                "amount": {"amount": "1000", "currency": "VND"}}})
        );
        let expired = PointsExpired(Change::created(PointsExpiredSnapshot {
            profile_id: profile,
            org_id: Some(org),
            points: 4,
            lot_id: lot,
        }));
        assert_eq!(
            value(&expired),
            json!({"after": {"profile_id": profile, "org_id": org, "points": 4, "lot_id": lot}})
        );
        // Đổi hạng: có cả `before` và `after`; hạng mất → `tier: null`.
        let tier = |tier: Option<&str>| TierSnapshot {
            profile_id: profile,
            org_id: org,
            tier: tier.map(str::to_owned),
        };
        let changed = TierChanged(Change::updated(tier(Some("gold")), tier(None)));
        assert_eq!(
            value(&changed),
            json!({"before": {"profile_id": profile, "org_id": org, "tier": "gold"},
                   "after": {"profile_id": profile, "org_id": org, "tier": null}})
        );
        let joined = Uuid::now_v7();
        let membership = GroupMembershipChanged(Change::created(GroupMembershipSnapshot {
            profile_id: profile,
            org_id: None,
            joined: vec![joined],
            left: vec![],
        }));
        assert_eq!(
            value(&membership),
            json!({"after": {"profile_id": profile, "org_id": null, "joined": [joined], "left": []}})
        );
        // Mục báo giá yêu thích đọc từ JSON đã lưu rồi ghi lại, không đổi.
        let stored = json!([{"kind": "price_drop", "product_id": lot, "variant_id": null,
            "price": {"amount": "900", "currency": "VND"}},
            {"kind": "back_in_stock", "product_id": lot, "variant_id": joined, "price": null}]);
        let items: Vec<WishlistAlertItem> = serde_json::from_value(stored.clone()).unwrap();
        assert_eq!(value(&items), stored);
    }
}
