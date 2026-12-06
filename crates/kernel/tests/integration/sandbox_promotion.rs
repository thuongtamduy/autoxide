//! `record_promotion` ghi kết quả đẩy một bản ghi sandbox về khách thật bằng MỘT lệnh upsert: nhiều lượt promote
//! đồng thời cùng bản ghi không đụng khoá duy nhất (không 500), và dòng cuối giữ kết quả của một lượt trong số đó.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::unstable::tenancy::sandbox::{
    link_copy, promoted_target, record_promotion_for_tests,
};
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

#[tokio::test]
async fn nhieu_luot_promote_dong_thoi_khong_dung_khoa_duy_nhat() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).build().await.unwrap();
        let tenant = app.default_tenant();
        let (kind, fresh, copied) = ("shop.item", Uuid::now_v7(), Uuid::now_v7());
        link_copy(&tenant, kind, copied, Uuid::now_v7()).await.unwrap();

        // Bản ghi chưa có dòng liên kết (tạo mới ở sandbox) và bản ghi đã có: cả hai nhánh, mỗi nhánh 8 lượt cùng lúc.
        let targets: Vec<Uuid> = (0..8).map(|_| Uuid::now_v7()).collect();
        for record in [fresh, copied] {
            let runs = targets.iter().map(|target| {
                record_promotion_for_tests(&tenant, kind, record, *target, Some("fp".to_owned()))
            });
            for result in futures_util::future::join_all(runs).await {
                result.unwrap();
            }
            let stored = promoted_target(&tenant, kind, record).await.unwrap().unwrap();
            assert!(targets.contains(&stored), "{stored}");
        }
    })
    .await
    .unwrap();
}
