//! Bảng của module `customers` (lớp `db` của kernel, D-20261126-kernel-data-layer): mỗi bảng một file, record
//! tên `Model` trong module của bảng.

pub(crate) mod cart_reminder;
pub(crate) mod gift_card;
pub(crate) mod group;
pub(crate) mod group_member;
pub(crate) mod loyalty_rule;
pub(crate) mod order_fact;
pub(crate) mod point_hold;
pub(crate) mod points_balance;
pub(crate) mod points_entry;
pub(crate) mod points_lot;
pub(crate) mod profile;
pub(crate) mod recent_view;
pub(crate) mod referral;
pub(crate) mod referral_code;
pub(crate) mod referral_rule;
pub(crate) mod refund_fact;
pub(crate) mod reminder_rule;
pub(crate) mod store_credit;
pub(crate) mod stored_value_entry;
pub(crate) mod stored_value_hold;
pub(crate) mod tier;
pub(crate) mod voucher_program;
pub(crate) mod wishlist_alert_batch;
pub(crate) mod wishlist_alert_queue;
pub(crate) mod wishlist_alert_setting;
pub(crate) mod wishlist_item;

/// Mọi record của module, cho `Manifest::records`.
pub(crate) fn all() -> [autoxide_kernel::db::RecordInfo; 26] {
    use autoxide_kernel::db::RecordInfo;
    [
        RecordInfo::of::<cart_reminder::Model>(),
        RecordInfo::of::<gift_card::Model>(),
        RecordInfo::of::<group::Model>(),
        RecordInfo::of::<group_member::Model>(),
        RecordInfo::of::<loyalty_rule::Model>(),
        RecordInfo::of::<order_fact::Model>(),
        RecordInfo::of::<point_hold::Model>(),
        RecordInfo::of::<points_balance::Model>(),
        RecordInfo::of::<points_entry::Model>(),
        RecordInfo::of::<points_lot::Model>(),
        RecordInfo::of::<profile::Model>(),
        RecordInfo::of::<recent_view::Model>(),
        RecordInfo::of::<referral::Model>(),
        RecordInfo::of::<referral_code::Model>(),
        RecordInfo::of::<referral_rule::Model>(),
        RecordInfo::of::<refund_fact::Model>(),
        RecordInfo::of::<reminder_rule::Model>(),
        RecordInfo::of::<store_credit::Model>(),
        RecordInfo::of::<stored_value_entry::Model>(),
        RecordInfo::of::<stored_value_hold::Model>(),
        RecordInfo::of::<tier::Model>(),
        RecordInfo::of::<voucher_program::Model>(),
        RecordInfo::of::<wishlist_alert_batch::Model>(),
        RecordInfo::of::<wishlist_alert_queue::Model>(),
        RecordInfo::of::<wishlist_alert_setting::Model>(),
        RecordInfo::of::<wishlist_item::Model>(),
    ]
}
