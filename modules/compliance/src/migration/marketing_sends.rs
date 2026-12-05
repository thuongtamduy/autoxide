//! `m0026_marketing_sends`: sổ đếm tin / thư quảng cáo đã gửi tới một số điện thoại hay địa chỉ email trong 24 giờ
//! trượt (NĐ 91/2020/NĐ-CP Điều 13 khoản 5), dùng chung cho mọi module gửi quảng cáo (`notifications`,
//! `newsletter`). Chỉ giữ khoá của địa chỉ (`SecretKey::phone_key` / `email_key`: HMAC theo khách), không giữ địa chỉ;
//! dòng quá 48 giờ bị job dọn xoá.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

pub(super) struct MarketingSends;

const TABLE: &str = "compliance_marketing_sends";

impl autoxide_kernel::migration::Migration for MarketingSends {
    fn name(&self) -> &'static str {
        "m0026_marketing_sends"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("channel", 16))
                .column(schema::string_len("address_key", 64))
                .column(schema::string_len("reference", 200))
                .column(schema::timestamp_with_time_zone("sent_at")),
        );
        super::index(
            plan,
            TABLE,
            "compliance_marketing_sends_reference_unique",
            &["tenant_id", "reference"],
            true,
        );
        super::index(
            plan,
            TABLE,
            "compliance_marketing_sends_window_idx",
            &["tenant_id", "channel", "address_key", "sent_at"],
            false,
        );
        super::index(plan, TABLE, "compliance_marketing_sends_sweep_idx", &["sent_at"], false);
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(TABLE);
    }
}
