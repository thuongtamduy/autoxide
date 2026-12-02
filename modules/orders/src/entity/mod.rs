//! Bản ghi (lớp `db` của kernel) của các bảng `orders_…`: mỗi bảng một file. Chỉ module `orders` đọc / ghi các bảng này.

pub(crate) mod advance_plan;
pub(crate) mod cart;
pub(crate) mod cart_line;
pub(crate) mod checkout;
pub(crate) mod cod_block;
pub(crate) mod cod_rule;
pub(crate) mod completion_hold;
pub(crate) mod delivery_outcome;
pub(crate) mod fulfillment;
pub(crate) mod guest_request;
pub(crate) mod invoice_link;
pub(crate) mod line;
pub(crate) mod line_serial;
pub(crate) mod line_tax;
pub(crate) mod lookup_code;
pub(crate) mod lookup_token;
pub(crate) mod order;
pub(crate) mod payment;
pub(crate) mod pickup;
pub(crate) mod pos_sale;
pub(crate) mod pos_shift;
pub(crate) mod refund;
pub(crate) mod return_request;
pub(crate) mod review;
pub(crate) mod review_stat;
pub(crate) mod review_summary;
pub(crate) mod review_vote;
pub(crate) mod status_history;
pub(crate) mod warranty;
pub(crate) mod warranty_claim;

/// Mọi bản ghi của module, khai cho kernel kiểm với schema thật lúc khởi động.
pub(crate) fn records() -> Vec<autoxide_kernel::db::RecordInfo> {
    use autoxide_kernel::db::RecordInfo;
    vec![
        RecordInfo::of::<advance_plan::Model>(),
        RecordInfo::of::<cart::Model>(),
        RecordInfo::of::<cart_line::Model>(),
        RecordInfo::of::<checkout::Model>(),
        RecordInfo::of::<cod_block::Model>(),
        RecordInfo::of::<cod_rule::Model>(),
        RecordInfo::of::<completion_hold::Model>(),
        RecordInfo::of::<delivery_outcome::Model>(),
        RecordInfo::of::<fulfillment::Model>(),
        RecordInfo::of::<guest_request::Model>(),
        RecordInfo::of::<invoice_link::Model>(),
        RecordInfo::of::<line::Model>(),
        RecordInfo::of::<line_serial::Model>(),
        RecordInfo::of::<line_tax::Model>(),
        RecordInfo::of::<lookup_code::Model>(),
        RecordInfo::of::<lookup_token::Model>(),
        RecordInfo::of::<order::Model>(),
        RecordInfo::of::<payment::Model>(),
        RecordInfo::of::<pickup::Model>(),
        RecordInfo::of::<pos_sale::Model>(),
        RecordInfo::of::<pos_shift::Model>(),
        RecordInfo::of::<refund::Model>(),
        RecordInfo::of::<return_request::Model>(),
        RecordInfo::of::<review::Model>(),
        RecordInfo::of::<review_stat::Model>(),
        RecordInfo::of::<review_summary::Model>(),
        RecordInfo::of::<review_vote::Model>(),
        RecordInfo::of::<status_history::Model>(),
        RecordInfo::of::<warranty::Model>(),
        RecordInfo::of::<warranty_claim::Model>(),
    ]
}
