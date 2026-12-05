//! Trần tin quảng cáo 24 giờ dùng chung (`MarketingLimits`, NĐ 91/2020 Điều 13 khoản 5) với quy tắc đi kèm gói `vn`
//! (`notifications.send_windows`: 3 SMS, 3 email): đếm theo địa chỉ và kênh, gọi lại cùng khoá không đếm hai lần,
//! trả chỗ, chỗ trống mở lại sau 24 giờ tính từ tin cũ nhất, gọi đồng thời không vượt trần. Cả SQLite và Postgres.

use autoxide_kernel::tenancy::DEFAULT_TENANT;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::TestDatabase;

use crate::api::{MarketingAllowance, MarketingLimits};
use crate::tests::app;

#[tokio::test]
async fn ba_thu_moi_24_gio_dem_theo_dia_chi_va_kenh() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let limits = app.api::<dyn MarketingLimits>().unwrap();
        let start = Timestamp::now();
        for index in 0..3 {
            let at = start + Duration::from_mins(index);
            let answer = limits
                .reserve(DEFAULT_TENANT, "email", "Buyer@Example.com", &format!("t:{index}"), at)
                .await
                .unwrap();
            assert_eq!(answer, MarketingAllowance::Allowed);
        }
        // Thư thứ tư (khác hoa thường vẫn là một địa chỉ): đủ trần, chỗ trống mở sau 24 giờ tính từ thư đầu.
        let at = start + Duration::from_mins(10);
        let fourth =
            limits.reserve(DEFAULT_TENANT, "email", " buyer@example.com", "t:3", at).await.unwrap();
        assert_eq!(
            fourth,
            MarketingAllowance::LimitReached { retry_at: start + Duration::from_hours(24) }
        );
        // Gọi lại khoá đã đếm (job thử lại): không đếm thêm, vẫn cho gửi.
        let again = limits.reserve(DEFAULT_TENANT, "email", "buyer@example.com", "t:1", at).await;
        assert_eq!(again.unwrap(), MarketingAllowance::Allowed);
        // Địa chỉ khác, kênh khác: đếm riêng.
        let other = limits.reserve(DEFAULT_TENANT, "email", "other@example.com", "o:1", at).await;
        assert_eq!(other.unwrap(), MarketingAllowance::Allowed);
        let sms = limits.reserve(DEFAULT_TENANT, "sms", "+84912345678", "s:1", at).await;
        assert_eq!(sms.unwrap(), MarketingAllowance::Allowed);
        // Kênh không có trần trong quy tắc: không đếm.
        for index in 0..5 {
            let zns = limits
                .reserve(DEFAULT_TENANT, "zns", "+84912345678", &format!("z:{index}"), at)
                .await;
            assert_eq!(zns.unwrap(), MarketingAllowance::Allowed);
        }
        // Trả một chỗ (thư không gửi được): thư kế tiếp đi được.
        limits.release(DEFAULT_TENANT, "t:2").await.unwrap();
        let after = limits.reserve(DEFAULT_TENANT, "email", "buyer@example.com", "t:3", at).await;
        assert_eq!(after.unwrap(), MarketingAllowance::Allowed);
        // 24 giờ sau thư đầu: thư đầu ra khỏi cửa sổ.
        let full = limits.reserve(DEFAULT_TENANT, "email", "buyer@example.com", "t:4", at).await;
        assert!(matches!(full.unwrap(), MarketingAllowance::LimitReached { .. }));
        let later = start + Duration::from_hours(24) + Duration::from_mins(1);
        let next = limits.reserve(DEFAULT_TENANT, "email", "buyer@example.com", "t:4", later).await;
        assert_eq!(next.unwrap(), MarketingAllowance::Allowed);
        // Số sai dạng: lỗi rõ, không đếm.
        let bad = limits.reserve(DEFAULT_TENANT, "sms", "abc", "s:2", at).await.unwrap_err();
        assert_eq!(bad.code(), "compliance.marketing_address_invalid");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn goi_dong_thoi_khong_vuot_tran() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let limits = app.api::<dyn MarketingLimits>().unwrap();
        let at = Timestamp::now();
        let tasks: Vec<_> = (0..8)
            .map(|index| {
                let limits = limits.clone();
                tokio::spawn(async move {
                    limits
                        .reserve(DEFAULT_TENANT, "sms", "+84987654321", &format!("c:{index}"), at)
                        .await
                        .unwrap()
                })
            })
            .collect();
        let mut allowed = 0;
        for task in tasks {
            if task.await.unwrap() == MarketingAllowance::Allowed {
                allowed += 1;
            }
        }
        assert_eq!(allowed, 3);
    })
    .await
    .unwrap();
}
