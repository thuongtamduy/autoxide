//! `m0023_phone_otp_state`: trạng thái chống đoán mã đăng nhập SMS theo số (PT-7). Cả hai bảng chỉ
//! giữ khoá của số (`SecretKey::phone_key`: HMAC-SHA256 theo khách), không giữ số.
//!
//! - `compliance_phone_known_clients`: client (`ip_hash::client_fingerprint`, như
//!   `compliance_phone_challenges.requester_block`) đã đăng nhập đúng bằng mã của số, lần đúng cuối; giữ
//!   [`KNOWN_CLIENT_DAYS`](crate::sign_in_codes::KNOWN_CLIENT_DAYS) ngày.
//! - `compliance_phone_failures`: số lần nhập sai liên tiếp của số kể từ lần đúng gần nhất — không theo cửa sổ thời
//!   gian; đủ [`MAX_CONSECUTIVE_FAILURES`](crate::sign_in_codes::MAX_CONSECUTIVE_FAILURES) thì số bị khoá với mọi
//!   client tới khi chủ số xác thực lại số từ tài khoản đã đăng nhập, hay quản trị viên mở khoá (`unlocked_at`: lúc mở
//!   khoá gần nhất, đếm như một lần đúng cho giới hạn mã sai mỗi ngày).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

pub(super) struct PhoneOtpState;

const KNOWN: &str = "compliance_phone_known_clients";
const FAILURES: &str = "compliance_phone_failures";

impl autoxide_kernel::migration::Migration for PhoneOtpState {
    fn name(&self) -> &'static str {
        "m0023_phone_otp_state"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(KNOWN)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("phone_key", 64))
                .column(schema::string_len("requester_block", 32))
                .column(schema::timestamp_with_time_zone("last_success_at")),
        );
        super::index(
            plan,
            KNOWN,
            "compliance_phone_known_clients_unique",
            &["tenant_id", "phone_key", "requester_block"],
            true,
        );
        super::index(
            plan,
            KNOWN,
            "compliance_phone_known_clients_sweep_idx",
            &["last_success_at"],
            false,
        );
        plan.create_table(
            Table::new(FAILURES)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("phone_key", 64))
                .column(schema::integer("failures"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .column(schema::timestamp_with_time_zone_null("unlocked_at")),
        );
        super::index(
            plan,
            FAILURES,
            "compliance_phone_failures_unique",
            &["tenant_id", "phone_key"],
            true,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(FAILURES);
        plan.drop_table(KNOWN);
    }
}
