//! Có quyền rộng (`bookings.manage`) mà phiên cần xác nhận lại: danh sách lịch hỏi xác nhận lại, không lặng lẽ rơi
//! xuống quyền hẹp hơn (`bookings.staff`: chỉ lịch của mình).

use autoxide_kernel::access::Principal;
use autoxide_kernel::unstable::access::StepUp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use uuid::Uuid;

use super::{app_with, call};

#[tokio::test]
async fn quyen_rong_can_xac_nhan_lai_thi_hoi_khong_roi_xuong_quyen_hep() {
    TestDatabase::run(async |test| {
        let permissions = ["bookings.manage".to_owned(), "bookings.staff".to_owned()];
        let step_up = StepUp::new(None, autoxide_kernel::time::Duration::from_mins(15))
            .with_marked(["bookings.manage".to_owned()]);
        let stale = Principal::new(Uuid::from_u128(0x57a1e), permissions).with_step_up(step_up);
        let shop = app_with(test, |builder| builder.principal("stale", stale)).await;
        let (status, problem) = call(&shop, "GET", "/bookings/bookings", Some("stale"), None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("step_up_required")),
            "{problem}"
        );
        let (status, _) = call(&shop, "GET", "/bookings/bookings", Some("reader"), None).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}
