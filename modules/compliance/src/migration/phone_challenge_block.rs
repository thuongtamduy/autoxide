//! `m0021_phone_challenge_block`: client (một IPv4 hay một khối /64 IPv6) của người xin mã đăng nhập (PT-7).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

/// Cột `requester_block`: dấu (HMAC, 22 ký tự, `ip_hash::client_fingerprint`) của client xin mã — một địa chỉ IPv4
/// hay một khối /64 IPv6; trống khi
/// không biết địa chỉ và với mã xác thực số của người đã đăng nhập. Lần nhập sai của một số đếm theo khối
/// này, nên người lạ đoán sai trên mã họ xin không khoá chủ số ở địa chỉ khác.
pub(super) struct PhoneChallengeBlock;

const TABLE: &str = "compliance_phone_challenges";

impl autoxide_kernel::migration::Migration for PhoneChallengeBlock {
    fn name(&self) -> &'static str {
        "m0021_phone_challenge_block"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table(TABLE).add_column(schema::string_len_null("requester_block", 32)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).drop_column("requester_block"));
    }
}
