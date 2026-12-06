//! Index một phần cho câu "phiên còn sống" chạy ở MỌI request có access token: `auth_refresh_token(tenant_id,
//! family_id)` chỉ gồm dòng chưa dùng, chưa thu hồi — mỗi phiên đúng một dòng.
//!
//! Token đã dùng được giữ tới hết hạn (phát hiện dùng lại cần chúng), nên một phiên làm mới mỗi 15 phút trong 30 ngày
//! có ~2.880 dòng cùng `family_id`. Index `(tenant_id, family_id)` cũ bắt câu kiểm đọc hết chúng rồi lọc: đo trên
//! Postgres 16 (70 phiên × 2.881 dòng) 5,7 ms mỗi request; với index này 0,02 ms (index-only scan, 16 kB). SQLite
//! dùng index một phần khi câu có đúng các điều kiện `IS NULL` này.

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

const LIVE: &str = "auth_refresh_token_live_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0056_live_session_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new(LIVE)
                .on("auth_refresh_token", ["tenant_id", "family_id"])
                .filter(r#""used_at" IS NULL AND "revoked_at" IS NULL"#),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(LIVE, "auth_refresh_token");
    }
}
