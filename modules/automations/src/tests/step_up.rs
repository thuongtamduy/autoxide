//! Luật tự động và xác nhận lại danh tính (step-up, bước 54 P5): việc service đòi xác nhận lại riêng
//! (`Principal::require_fresh`: đổi cấu hình nhạy cảm, trao quyền vào) không làm được qua luật — lúc lưu luật chỉ
//! kiểm permission khai trên tool, nên phiên cũ không được dùng luật để đi vòng.

use autoxide_testkit::TestDatabase;
use serde_json::json;

use super::{Harness, on_order};
use crate::runner::FAILED;

#[tokio::test]
async fn luat_khong_lam_viec_doi_xac_nhan_lai_rieng() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let rule =
            harness.rule(on_order(), json!(null), json!([{"tool": "shop.reconfigure"}])).await;
        harness.shop.place(&harness.tenant, 100).await;
        harness.settle().await;
        let run = harness.runs(rule.id).await.remove(0);
        assert_eq!(run.status, FAILED);
        assert_eq!(
            run.error_code.as_deref(),
            Some("step_up_not_automatable"),
            "{:?}",
            run.error_message
        );
        assert_eq!(harness.count(|c| &c.reconfigured), 0);
    })
    .await
    .unwrap();
}
