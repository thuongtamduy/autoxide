//! Luật tự động chạy với quyền người tạo CÓ LÚC CHẠY (`Authenticator::acting_principal_of`): ngoài khung giờ làm việc
//! của họ thì luật không có quyền, lượt chạy lỗi `permission_missing` — không dùng quyền thường trực (`principal_of`).
//! Cả SQLite và Postgres.

use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use super::{Harness, on_order};
use crate::runner::FAILED;

#[tokio::test]
async fn luat_chay_ngoai_gio_cua_nguoi_tao_thi_khong_co_quyen() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let action =
            json!([{"tool": "shop.tag_order", "arguments": {"order_id": "{{ event.code }}", "tag": "vip"}}]);
        let rule = harness.rule(on_order(), json!(null), action).await;
        harness.people.off_hours(Uuid::from_u128(1));
        harness.shop.place(&harness.tenant, 100).await;
        harness.settle().await;
        let run = harness.runs(rule.id).await.remove(0);
        assert_eq!(run.status, FAILED);
        assert_eq!(run.error_code.as_deref(), Some("automations.permission_missing"));
        assert_eq!(harness.count(|c| &c.tagged), 0);
    })
    .await
    .unwrap();
}
