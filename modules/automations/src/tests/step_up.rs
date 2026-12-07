//! Luật tự động và xác nhận lại danh tính (step-up, bước 54 P5): việc service đòi xác nhận lại riêng
//! (`Principal::require_fresh`: đổi cấu hình nhạy cảm, trao quyền vào) không làm được qua luật — lúc lưu luật chỉ
//! kiểm permission khai trên tool, nên phiên cũ không được dùng luật để đi vòng.

use autoxide_testkit::TestDatabase;
use serde_json::json;

use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::access::StepUp;

use super::{Harness, OWNER, on_order, person};
use crate::runner::{AWAITING_APPROVAL, FAILED, SUCCEEDED};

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

/// Tool đòi permission `money` mà module quên gắn cờ duyệt: bước của luật vẫn chờ người duyệt ở mỗi lần chạy (luật đã
/// lưu không có phiên để xác nhận lại).
#[tokio::test]
async fn tool_tien_khong_gan_co_van_cho_duyet() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let mut permissions = OWNER.to_vec();
        permissions.push("shop.refund");
        let owner = person(7, &permissions);
        harness.people.set(owner.clone());
        let rule = harness
            .rule_by(&owner, on_order(), json!(null), json!([{"tool": "shop.charge"}]))
            .await
            .unwrap();
        harness.shop.place(&harness.tenant, 100).await;
        harness.settle().await;
        let run = harness.runs(rule.id).await.remove(0);
        assert_eq!(run.status, AWAITING_APPROVAL);
        assert_eq!(run.approval_step, Some(0));
        harness.service.approve_run(&harness.tenant, &owner, run.id).await.unwrap();
        harness.settle().await;
        let run = harness.service.get_run(&harness.tenant, &owner, run.id).await.unwrap();
        assert_eq!(run.status, SUCCEEDED, "{:?}", run.error_message);
    })
    .await
    .unwrap();
}

/// Khách đánh dấu permission của tool là nhạy cảm (`auth.step_up_permissions`, mang theo quyền dựng lại của người luật
/// chạy thay ở dạng không đòi): bước cũng chờ người duyệt.
#[tokio::test]
async fn tool_khach_danh_dau_cho_duyet() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let marked = StepUp::new(None, Duration::from_mins(15))
            .with_marked(["shop.write".to_owned()])
            .not_enforced();
        harness.people.set(person(1, &OWNER).with_step_up(marked));
        let rule = harness
            .rule(
                on_order(),
                json!(null),
                json!([{"tool": "shop.tag_order", "arguments": {"order_id": "1", "tag": "x"}}]),
            )
            .await;
        harness.shop.place(&harness.tenant, 100).await;
        harness.settle().await;
        let run = harness.runs(rule.id).await.remove(0);
        assert_eq!(run.status, AWAITING_APPROVAL);
    })
    .await
    .unwrap();
}

/// Tool chỉ cho phiên đăng nhập của chính người (`not_for_api_keys`): lưu luật bị từ chối ngay, không phải lưu được rồi
/// lần chạy nào cũng hỏng — luật chạy với dấu `Automation`, không phải phiên của người lưu.
#[tokio::test]
async fn luat_khong_dung_tool_chi_cho_phien() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let refused = harness
            .rule_by(&harness.owner, on_order(), json!(null), json!([{"tool": "shop.rotate_key"}]))
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "validation_failed", "{refused:?}");
        assert_eq!(refused.fields()[0].code, "automations.session_only", "{refused:?}");
        // Danh mục việc của luật không liệt kê nó.
        let catalog = harness.service.catalog(&harness.tenant, &harness.owner).await.unwrap();
        assert!(catalog.tools.iter().all(|action| action.tool != "shop.rotate_key"));
    })
    .await
    .unwrap();
}
